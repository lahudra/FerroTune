//! Is Windows forced onto a slow motherboard timer?
//!
//! Old "FPS boost" guides tell people to run `bcdedit /set useplatformclock true` (and
//! `useplatformtick yes`). Windows then reads the time from a timer on the motherboard (HPET)
//! instead of the one inside the CPU. Games ask for the time thousands of times per second, so
//! FPS drops and stutters appear. Microsoft documents both as debugging options.
//!
//! Reading is done straight from the boot store's registry hive, changes go through `bcdedit`.

use std::process::Command;

use crate::reg::{self, Hive, Value};

/// (name for bcdedit, element id in the boot store). Microsoft: BcdOSLoaderElementTypes.
const FLAGS: &[(&str, &str)] = &[("useplatformclock", "260000a2"), ("useplatformtick", "260000a4")];

/// What was removed, so undo can put it back: names separated by "|".
pub(crate) const NOTE: (&str, &str) = (r"SOFTWARE\FerroTune", "ClockFlagsBefore");

/// Boot entry of the running Windows: `{guid}`.
fn current_entry() -> Option<String> {
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(class: u32, info: *mut std::ffi::c_void, len: u32, ret: *mut u32) -> i32;
    }
    const SYSTEM_BOOT_ENVIRONMENT_INFORMATION: u32 = 90;
    #[repr(C)]
    struct Raw {
        d1: u32,
        d2: u16,
        d3: u16,
        d4: [u8; 8],
        firmware: u32,
        flags: u64,
    }
    let mut r = Raw { d1: 0, d2: 0, d3: 0, d4: [0; 8], firmware: 0, flags: 0 };
    let mut got = 0u32;
    let size = std::mem::size_of::<Raw>() as u32;
    if unsafe { NtQuerySystemInformation(SYSTEM_BOOT_ENVIRONMENT_INFORMATION, (&mut r as *mut Raw).cast(), size, &mut got) } < 0 {
        return None;
    }
    let tail: String = r.d4[2..].iter().map(|b| format!("{b:02x}")).collect();
    Some(format!("{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{tail}}}", r.d1, r.d2, r.d3, r.d4[0], r.d4[1]))
}

fn is_yes(v: Option<Value>) -> Result<bool, String> {
    match v {
        None => Ok(false),
        Some(Value::Binary(b)) if !b.is_empty() => Ok(b[0] != 0),
        _ => Err("Invalid BCD timer value".into()),
    }
}

fn read_flags() -> Result<Vec<&'static str>, String> {
    let entry = current_entry().ok_or("Boot entry unavailable")?;
    let base = format!(r"BCD00000000\Objects\{entry}\Elements");
    let _elements = reg::Key::open(Hive::Hklm, &base, false)?.ok_or("BCD unavailable")?;
    let mut on = Vec::new();
    for &(n, id) in FLAGS {
        if is_yes(reg::read_exact(Hive::Hklm, &format!(r"{base}\{id}"), "Element")?)? {
            on.push(n);
        }
    }
    Ok(on)
}

/// Harmful timer options switched on in this Windows.
pub fn forced() -> Result<Vec<&'static str>, String> {
    if cfg!(debug_assertions) && std::env::var("FERROTUNE_FAKE_CLOCK").is_ok() {
        return Ok(vec![FLAGS[0].0]);
    }
    read_flags()
}

fn parse_note(value: Option<Value>) -> Result<Vec<&'static str>, String> {
    let Some(value) = value else { return Ok(Vec::new()) };
    let Value::Sz(s) = value else { return Err("Invalid timer journal".into()) };
    s.split('|').map(|flag| FLAGS.iter().find(|(n, _)| flag == *n)
        .map(|(n, _)| *n).ok_or_else(|| "Invalid timer flag".to_string())).collect()
}

fn removed() -> Result<Vec<&'static str>, String> {
    parse_note(reg::read_exact(Hive::Hklm, NOTE.0, NOTE.1)?)
}

fn save_note(flags: &[&str]) -> Result<(), String> {
    let value = (!flags.is_empty()).then(|| Value::Sz(flags.join("|")));
    crate::tweaks::write_checked(Hive::Hklm, NOTE.0, NOTE.1, value.as_ref())
}

/// FerroTune repaired this PC's timer (so the repair can be undone).
pub fn repaired() -> bool {
    removed().is_ok_and(|v| !v.is_empty())
}

fn bcdedit(args: &[&str]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new(crate::nvidia::system_tool("bcdedit.exe")).args(args).creation_flags(0x0800_0000).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let text = [crate::sys::console_text(&out.stdout), crate::sys::console_text(&out.stderr)].join(" ");
    Err(format!("bcdedit: {}", text.split_whitespace().collect::<Vec<_>>().join(" ")))
}

fn restore_flags(flags: &[&str]) -> Result<(), String> {
    if flags.is_empty() { return Ok(()); }
    let current = read_flags()?;
    for n in flags.iter().filter(|n| !current.contains(n)) {
        bcdedit(&["/set", "{current}", n, "yes"])?;
    }
    let now = read_flags()?;
    if flags.iter().any(|n| !now.contains(n)) { return Err("BCD restore verification failed".into()); }
    Ok(())
}

pub fn repair() -> Result<(), String> {
    let on = read_flags()?;
    if on.is_empty() { return Ok(()); }
    let previous = removed()?;
    let mut note = previous.clone();
    note.extend(on.iter().filter(|n| !previous.contains(n)));
    save_note(&note)?;
    let result = (|| {
        for n in &on { bcdedit(&["/deletevalue", "{current}", n])?; }
        if !read_flags()?.is_empty() {
            return Err(crate::sys::l("Windows не дала вернуть таймер", "Windows did not let the timer change").to_string());
        }
        Ok(())
    })();
    if let Err(e) = result {
        restore_flags(&on).and_then(|_| save_note(&previous)).map_err(|r| format!("{e} | BCD: {r}"))?;
        return Err(e);
    }
    Ok(())
}

pub fn unrepair() -> Result<(), String> {
    restore_flags(&removed()?)?;
    save_note(&[])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_and_no() {
        assert!(is_yes(Some(Value::Binary(vec![1]))).unwrap());
        assert!(!is_yes(Some(Value::Binary(vec![0]))).unwrap() && !is_yes(None).unwrap());
        assert!(is_yes(Some(Value::Binary(vec![]))).is_err());
        assert!(is_yes(Some(Value::Dword(1))).is_err());
    }

    #[test]
    fn reject_unknown_or_damaged_timer_journal() {
        assert!(parse_note(None).unwrap().is_empty());
        assert!(parse_note(Some(Value::Dword(0))).is_err());
        assert!(parse_note(Some(Value::Sz("useplatformtick|other".into()))).is_err());
        assert_eq!(parse_note(Some(Value::Sz("useplatformtick|useplatformclock".into()))).unwrap().len(), 2);
    }

    /// Read-only: the running Windows is found in the boot store.
    #[test]
    fn finds_the_boot_entry() {
        let e = current_entry().expect("boot entry");
        eprintln!("{e} forced: {:?}", forced());
        assert_eq!(e.len(), 38);
        if reg::key_exists(Hive::Hklm, r"BCD00000000\Objects") {
            assert!(reg::key_exists(Hive::Hklm, &format!(r"BCD00000000\Objects\{e}\Elements")), "{e}");
        }
    }
}
