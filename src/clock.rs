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
const NOTE: (&str, &str) = (r"SOFTWARE\FerroTune", "ClockFlagsBefore");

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

fn flag_on(entry: &str, id: &str) -> bool {
    is_yes(reg::read(Hive::Hklm, &format!(r"BCD00000000\Objects\{entry}\Elements\{id}"), "Element"))
}

/// "no" is stored too and means the same as a missing value: healthy.
fn is_yes(v: Option<Value>) -> bool {
    matches!(v, Some(Value::Binary(b)) if b.first().is_some_and(|x| *x != 0))
}

/// Can the boot store be read at all (administrators only)?
pub fn readable() -> bool {
    current_entry().is_some_and(|e| reg::key_exists(Hive::Hklm, &format!(r"BCD00000000\Objects\{e}\Elements")))
}

/// Harmful timer options switched on in this Windows. Empty = the timer is fine.
pub fn forced() -> Vec<&'static str> {
    if std::env::var("FERROTUNE_FAKE_CLOCK").is_ok() {
        return vec![FLAGS[0].0]; // preview of the warning (screenshots)
    }
    let Some(entry) = current_entry() else { return vec![] };
    FLAGS.iter().filter(|(_, id)| flag_on(&entry, id)).map(|(n, _)| *n).collect()
}

/// Flags FerroTune removed earlier (only known names).
fn removed() -> Vec<&'static str> {
    let s = reg::read_string(Hive::Hklm, NOTE.0, NOTE.1).unwrap_or_default();
    FLAGS.iter().map(|(n, _)| *n).filter(|n| s.split('|').any(|x| x == *n)).collect()
}

/// FerroTune repaired this PC's timer (so the repair can be undone).
pub fn repaired() -> bool {
    !removed().is_empty()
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

pub fn repair() -> Result<(), String> {
    let on = forced();
    if on.is_empty() {
        return Ok(());
    }
    let mut note = removed();
    note.extend(on.iter().filter(|n| !removed().contains(n)));
    reg::write(Hive::Hklm, NOTE.0, NOTE.1, Some(&Value::Sz(note.join("|"))))?;
    for n in on {
        bcdedit(&["/deletevalue", "{current}", n])?;
    }
    if !forced().is_empty() {
        return Err(crate::sys::l("Windows не дала вернуть таймер", "Windows did not let the timer change").into());
    }
    Ok(())
}

/// Exact undo: the flags that were there come back.
pub fn unrepair() -> Result<(), String> {
    for n in removed() {
        bcdedit(&["/set", "{current}", n, "yes"])?;
    }
    reg::write(Hive::Hklm, NOTE.0, NOTE.1, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yes_and_no() {
        assert!(is_yes(Some(Value::Binary(vec![1]))));
        assert!(!is_yes(Some(Value::Binary(vec![0]))) && !is_yes(None));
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
