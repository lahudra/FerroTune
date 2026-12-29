//! One key that works from inside a game: it starts and stops the latency meter.
//!
//! `RegisterHotKey`: Windows wakes us when the key is pressed. Nothing is polled and no hook sits in the keyboard's way,
//! so the key itself does not disturb the measurement. The price: while FerroTune is open, no other program gets that
//! key. That is why keys people type with are only allowed together with Ctrl or Alt.

use serde::{Deserialize, Serialize};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::sys::l;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Key {
    /// MOD_ALT, MOD_CONTROL, MOD_SHIFT
    mods: u32,
    vk: u32,
}

/// Keys that are not a letter, a digit or F1-F24, and whether people type with them.
const NAMED: &[(u32, &str, bool)] = &[
    (0x13, "Pause", false),
    (0x21, "Page Up", false),
    (0x22, "Page Down", false),
    (0x23, "End", false),
    (0x24, "Home", false),
    (0x2D, "Insert", false),
    (0x6A, "Num *", false),
    (0x6B, "Num +", false),
    (0x6D, "Num -", false),
    (0x6E, "Num .", false),
    (0x6F, "Num /", false),
    (0x91, "Scroll Lock", false),
    (0x25, "←", true),
    (0x26, "↑", true),
    (0x27, "→", true),
    (0x28, "↓", true),
    (0xBA, ";", true),
    (0xBB, "=", true),
    (0xBC, ",", true),
    (0xBD, "-", true),
    (0xBE, ".", true),
    (0xBF, "/", true),
    (0xC0, "`", true),
    (0xDB, "[", true),
    (0xDC, "\\", true),
    (0xDD, "]", true),
    (0xDE, "'", true),
];

/// Ctrl with these is select all, copy, paste, cut and undo in every program.
const EDITING: &[u8] = b"ACVXZ";

const F1: u32 = 0x70;
const F4: u32 = 0x73;
const F12: u32 = 0x7B;
const F24: u32 = 0x87;
const ESC: u32 = 0x1B;

/// Its name, and whether people type with it. None = not offered.
fn base(vk: u32) -> Option<(String, bool)> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some((char::from(vk as u8).to_string(), true)),
        0x60..=0x69 => Some((format!("Num {}", vk - 0x60), false)),
        // Windows keeps F12 for debuggers.
        F1..=F24 if vk != F12 => Some((format!("F{}", vk - F1 + 1), false)),
        _ => NAMED.iter().find(|n| n.0 == vk).map(|n| (n.1.to_string(), n.2)),
    }
}

impl Key {
    pub fn name(&self) -> String {
        let mods = [(MOD_CONTROL, "Ctrl + "), (MOD_ALT, "Alt + "), (MOD_SHIFT, "Shift + ")];
        let mods: String = mods.iter().filter(|m| self.mods & m.0 != 0).map(|m| m.1).collect();
        mods + &base(self.vk).map(|b| b.0).unwrap_or_default()
    }

    pub fn allowed(&self) -> Result<(), String> {
        let closes_windows = self.vk == F4 && self.mods & MOD_ALT != 0;
        match base(self.vk) {
            Some((_, typed)) if !closes_windows && self.mods & !(MOD_ALT | MOD_CONTROL | MOD_SHIFT) == 0 => {
                if typed && self.mods & (MOD_CONTROL | MOD_ALT) == 0 {
                    return Err(l(
                        "Эту кнопку зажми вместе с Ctrl или Alt, например Alt + 1. Одну её нельзя: ею станет не напечатать и не сыграть.",
                        "Hold Ctrl or Alt with this key, for example Alt + 1. Not on its own: you could no longer type or play with it.",
                    )
                    .into());
                }
                if self.mods == MOD_CONTROL && EDITING.iter().any(|&k| k as u32 == self.vk) {
                    return Err(l("Это сочетание занято под копирование и вставку. Возьми другое, например Alt + 1.", "This one is used for copying and pasting. Take another, for example Alt + 1.").into());
                }
                Ok(())
            }
            _ => Err(l(
                "Эта кнопка не подходит. Возьми F1-F11, Num 0-9, Insert, Home, End или сочетание вроде Alt + 1.",
                "This key cannot be used. Take F1-F11, Num 0-9, Insert, Home, End or a combination like Alt + 1.",
            )
            .into()),
        }
    }
}

/// Works as long as it lives.
pub struct Bound {
    thread: u32,
    join: Option<std::thread::JoinHandle<()>>,
}

/// `pressed` runs on a thread of its own, once per press.
pub fn bind(key: Key, pressed: impl Fn() + Send + 'static) -> Result<Bound, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    key.allowed()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let join = std::thread::spawn(move || unsafe {
        let mut m: MSG = std::mem::zeroed();
        PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE); // the thread gets its message queue
        let ok = RegisterHotKey(std::ptr::null_mut(), 1, key.mods | MOD_NOREPEAT, key.vk) != 0;
        let _ = tx.send(if ok { Ok(windows_sys::Win32::System::Threading::GetCurrentThreadId()) } else { Err(GetLastError()) });
        if !ok {
            return;
        }
        while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {
            if m.message == WM_HOTKEY {
                pressed();
            }
        }
        UnregisterHotKey(std::ptr::null_mut(), 1);
    });
    match rx.recv() {
        Ok(Ok(thread)) => Ok(Bound { thread, join: Some(join) }),
        Ok(Err(1409)) => Err(format!("{}: {}", key.name(), l("эту кнопку уже заняла другая программа, выбери другую.", "another program has taken this key, choose a different one."))),
        Ok(Err(e)) => Err(format!("{}: RegisterHotKey, Win32 error {e}", key.name())),
        Err(_) => Err("RegisterHotKey".into()),
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Waits for the user to press the key they want. Only used while FerroTune's own window is in front.
pub struct Capture {
    /// Down since before we asked (the Enter or Space that pressed the button).
    held: Vec<u32>,
    /// Picked, but not let go yet: bound right away, the key still held down would start the meter.
    picked: Option<Key>,
}

pub enum Caught {
    Nothing,
    Cancelled,
    Key(Key),
}

fn down(vk: u32) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

impl Capture {
    pub fn new() -> Capture {
        Capture { held: (0x08..=0xFE).filter(|&vk| down(vk)).collect(), picked: None }
    }

    pub fn poll(&mut self) -> Caught {
        if ours_in_front() { self.poll_keys() } else { Caught::Cancelled }
    }

    fn poll_keys(&mut self) -> Caught {
        if let Some(k) = self.picked {
            return if down(k.vk) { Caught::Nothing } else { Caught::Key(k) };
        }
        self.held.retain(|&vk| down(vk));
        // Not Shift, Ctrl, Alt, the Windows keys and the locks by themselves.
        let alone = |vk: &u32| matches!(*vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0xA0..=0xA5);
        match (0x08..=0xFE).find(|vk| !alone(vk) && !self.held.contains(vk) && down(*vk)) {
            None => Caught::Nothing,
            Some(ESC) => Caught::Cancelled,
            Some(vk) => {
                let mods = [(0x11, MOD_CONTROL), (0x12, MOD_ALT), (0x10, MOD_SHIFT)].iter().filter(|m| down(m.0)).fold(0, |a, m| a | m.1);
                let key = Key { mods, vk };
                if key.allowed().is_ok() {
                    self.picked = Some(key);
                    return Caught::Nothing;
                }
                Caught::Key(key)
            }
        }
    }
}

/// FerroTune's window is the active one.
pub fn ours_in_front() -> bool {
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == std::process::id()
    }
}

fn file() -> Option<std::path::PathBuf> {
    crate::autoaffinity::data_file("hotkey.json")
}

pub fn load() -> Option<Key> {
    let k: Key = serde_json::from_str(&std::fs::read_to_string(file()?).ok()?).ok()?;
    k.allowed().ok().map(|_| k)
}

pub fn save(key: Option<Key>) -> Result<(), String> {
    let p = file().ok_or("hotkey.json")?;
    match key {
        Some(k) => std::fs::write(p, serde_json::to_vec(&k).map_err(|e| e.to_string())?),
        None => match std::fs::remove_file(p) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }.map_err(|e| e.to_string())
}

/// Heard in a game, where the window is not seen: higher = started, lower = stopped. Blocks while it sounds.
pub fn beep(start: bool) {
    unsafe { windows_sys::Win32::System::Diagnostics::Debug::Beep(if start { 1200 } else { 700 }, 130) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Presses F24, a key no keyboard has. `cargo test hotkey_live -- --ignored`
    #[test]
    #[ignore]
    fn hotkey_live() {
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::sync::Arc;
        let press = || unsafe {
            for flags in [0, KEYEVENTF_KEYUP] {
                let ki = KEYBDINPUT { wVk: F24 as u16, wScan: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 };
                SendInput(1, &INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki } }, std::mem::size_of::<INPUT>() as i32);
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        };
        let (key, n) = (Key { mods: 0, vk: F24 }, Arc::new(AtomicU32::new(0)));
        let count = n.clone();
        let bound = bind(key, move || { count.fetch_add(1, Ordering::SeqCst); }).unwrap();
        press();
        press();
        assert_eq!(n.load(Ordering::SeqCst), 2);
        assert!(bind(key, || ()).is_err(), "taken");
        drop(bound);
        press();
        assert_eq!(n.load(Ordering::SeqCst), 2, "free again");
        drop(bind(key, || ()).unwrap());
    }

    #[test]
    fn keys_that_would_break_the_keyboard_are_refused() {
        let key = |mods, vk| Key { mods, vk };
        for (k, name) in [
            (key(0, 0x78), "F9"),
            (key(0, 0x65), "Num 5"),
            (key(MOD_SHIFT, 0x2D), "Shift + Insert"),
            (key(MOD_CONTROL | MOD_SHIFT, 0x4C), "Ctrl + Shift + L"),
            (key(MOD_ALT, 0x78), "Alt + F9"),
            (key(MOD_ALT, 0x31), "Alt + 1"),
            (key(MOD_CONTROL, 0x31), "Ctrl + 1"),
            (key(MOD_ALT, 0x43), "Alt + C"),
            (key(MOD_ALT, 0xC0), "Alt + `"),
            (key(MOD_CONTROL | MOD_ALT, 0x25), "Ctrl + Alt + ←"),
        ] {
            assert_eq!((k.name().as_str(), k.allowed()), (name, Ok(())));
        }
        // W, 1, Shift+1, Ctrl+C, Space, Enter, Tab, an arrow, Alt+F4, F12, the Windows key, nothing.
        for k in [key(0, 0x57), key(0, 0x31), key(MOD_SHIFT, 0x31), key(MOD_CONTROL, 0x43), key(0, 0x20), key(0, 0x0D), key(0, 0x09), key(0, 0x25), key(MOD_ALT, F4), key(0, F12), key(MOD_WIN, 0x78), key(0, 0)] {
            assert!(k.allowed().is_err(), "{k:?}");
        }
    }
}
