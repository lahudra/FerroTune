//! Small Win32 helpers: wide strings, elevation, UI language.

use std::ffi::c_void;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub(crate) struct Library(pub(crate) *mut c_void);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() { windows_sys::Win32::Foundation::FreeLibrary(self.0); }
        }
    }
}

/// The kernel releases this handle even when the worker process is interrupted.
pub(crate) fn exclusive(name: &str) -> Result<std::os::windows::io::OwnedHandle, String> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{Foundation::{GetLastError, ERROR_ALREADY_EXISTS}, System::Threading::CreateMutexW};
    unsafe {
        let name = wide(name);
        let raw = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if raw.is_null() { return Err(std::io::Error::last_os_error().to_string()); }
        let busy = GetLastError() == ERROR_ALREADY_EXISTS;
        let handle = OwnedHandle::from_raw_handle(raw);
        if busy { return Err(l("Эта операция уже выполняется.", "This operation is already running.").into()); }
        Ok(handle)
    }
}

pub(crate) fn local_path(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && parts.next()==Some(Component::RootDir)
        && parts.all(|c|matches!(c,Component::Normal(v) if v.to_str().is_some_and(|s|!s.ends_with(['.',' '])&&!s.contains(':'))))
}
pub(crate) fn safe_path(path: &Path) -> Result<(), String> {
    use std::{fs, os::windows::fs::MetadataExt};
    if !local_path(path) {
        return Err("Invalid local path".into());
    }
    for p in path.ancestors() {
        let meta = fs::symlink_metadata(p).map_err(|e| e.to_string())?;
        if meta.file_attributes() & 0x400 != 0 {
            return Err(format!("Reparse point: {}", p.display()));
        }
    }
    Ok(())
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            &mut elev as *mut _ as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(tok);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// The user SID of a process, as raw bytes.
unsafe fn process_user(h: HANDLE) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::{GetLengthSid, TokenUser, TOKEN_USER};
    let mut tok: HANDLE = std::ptr::null_mut();
    if OpenProcessToken(h, TOKEN_QUERY, &mut tok) == 0 {
        return None;
    }
    let mut buf = [0u64; 32];
    let mut len = 0u32;
    let ok = GetTokenInformation(tok, TokenUser, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32, &mut len);
    CloseHandle(tok);
    if ok == 0 {
        return None;
    }
    let sid = (*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;
    Some(std::slice::from_raw_parts(sid as *const u8, GetLengthSid(sid) as usize).to_vec())
}

pub(crate) fn current_user_sid() -> Option<Vec<u8>> {
    unsafe { process_user(GetCurrentProcess()) }
}

/// Is FerroTune running under another account than the one at the desktop? Happens when a standard
/// user types an administrator's password: per-user settings would go to the administrator's account.
pub fn other_account() -> bool {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetShellWindow(), &mut pid);
        if pid == 0 {
            return false;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let shell = process_user(h);
        CloseHandle(h);
        matches!((shell, process_user(GetCurrentProcess())), (Some(a), Some(b)) if a != b)
    }
}

/// The right word form for a number: 1 канал, 2 канала, 5 каналов / 1 channel, 2 channels.
pub fn plural(n: usize, ru3: [&'static str; 3], en2: [&'static str; 2]) -> &'static str {
    if !ru() {
        return en2[(n != 1) as usize];
    }
    ru3[match (n % 10, n % 100) {
        (_, 11..=14) => 2,
        (1, _) => 0,
        (2..=4, _) => 1,
        _ => 2,
    }]
}

/// Output of a Windows console tool: UTF-8 if it is, else the system's console (OEM) code page.
pub fn console_text(b: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_OEMCP};
    if let Ok(s) = std::str::from_utf8(b) {
        return s.to_string();
    }
    unsafe {
        let n = MultiByteToWideChar(CP_OEMCP, 0, b.as_ptr(), b.len() as i32, std::ptr::null_mut(), 0);
        let mut w = vec![0u16; n.max(0) as usize];
        MultiByteToWideChar(CP_OEMCP, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), n);
        String::from_utf16_lossy(&w)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_worker_cannot_replace_owner() {
        let id = format!(r"Local\FerroTune-Test-{}", std::process::id());
        let first = exclusive(&id).unwrap();
        assert!(exclusive(&id).is_err());
        drop(first);
        assert!(exclusive(&id).is_ok());
    }

    #[test]
    fn same_account_here() {
        assert!(!other_account());
    }

    #[test]
    fn console_text_keeps_utf8() {
        assert_eq!(console_text("Ошибка".as_bytes()), "Ошибка");
        // Not valid UTF-8: decoded with the OEM page, never lost as U+FFFD.
        assert!(!console_text(&[0x8E, 0xE8, 0xA8]).contains('\u{FFFD}'));
    }
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    let (verb, target) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// Start this exe again with a UAC prompt. Returns true if the elevated copy launched.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a })
        .collect();
    let exe_w = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    let params = wide(&args.join(" "));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            exe_w.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    r as isize > 32
}

static RU: AtomicBool = AtomicBool::new(false);

pub fn ru() -> bool {
    RU.load(Ordering::Relaxed)
}

/// Pick RU or EN: `--lang ru|en`, FERROTUNE_LANG, or the system UI language and keyboard layouts.
pub fn init_lang() {
    let arg = std::env::args().skip_while(|a| a != "--lang").nth(1);
    let env = std::env::var("FERROTUNE_LANG").ok();
    let ru = match arg.or(env).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("ru") => true,
        Some("en") => false,
        _ => system_is_russian(),
    };
    RU.store(ru, Ordering::Relaxed);
}

fn system_is_russian() -> bool {
    // Primary language ids: 0x19 Russian, 0x22 Ukrainian, 0x23 Belarusian.
    let slavic = |lang: u16| matches!(lang & 0x3FF, 0x19 | 0x22 | 0x23);
    unsafe {
        if slavic(windows_sys::Win32::Globalization::GetUserDefaultUILanguage()) {
            return true;
        }
        let mut hkl = [std::ptr::null_mut(); 32];
        let n = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList(32, hkl.as_mut_ptr());
        hkl[..n.max(0) as usize].iter().any(|&h| slavic((h as usize & 0xFFFF) as u16))
    }
}

/// Pick the Russian or English variant of a string.
pub fn l<'a>(ru_s: &'a str, en_s: &'a str) -> &'a str {
    if ru() { ru_s } else { en_s }
}

/// In `--cotuner` mode the release build (a GUI program) has no console: make one.
pub fn ensure_console(title: &str) {
    use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleWindow, SetConsoleTitleW};
    unsafe {
        if GetConsoleWindow().is_null() {
            AllocConsole();
        }
        SetConsoleTitleW(wide(title).as_ptr());
    }
}

/// Exe names of all running processes ("chrome.exe", ...).
pub fn process_names() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            out.push(from_wide(&e.szExeFile));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

