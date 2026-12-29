//! System Restore: status for the safety score on the Overview, and a restore
//! point created only when the user presses the button. FerroTune never makes
//! one on its own: the user decides (see PLAN.md, "user controls system changes").

use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::ERROR_SUCCESS;
use windows_sys::Win32::System::Restore::{
    SRSetRestorePointW, BEGIN_SYSTEM_CHANGE, END_SYSTEM_CHANGE, MODIFY_SETTINGS, RESTOREPOINTINFOW, STATEMGRSTATUS,
};

use crate::reg::{self, Hive, Value};
use crate::sys::l;

const SR_KEY: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore";
const SR_POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\SystemRestore";
const FREQ: &str = "SystemRestorePointCreationFrequency";

/// A restore point younger than this counts as fresh.
pub const FRESH_HOURS: f64 = 24.0;

/// Score parts. Protection on = 50, fresh point = +50, older point = +20.
const PTS_PROTECTION: u8 = 50;
const PTS_FRESH: u8 = 50;
const PTS_OLD: u8 = 20;

#[derive(Clone, Debug, Default)]
pub struct Safety {
    /// System Protection is on (restore points can be made).
    pub protection: bool,
    /// Age of the newest restore point in hours; `None` = there is none.
    pub newest_hours: Option<f64>,
    /// The list of restore points could not be read (no admin rights, WMI error).
    pub unknown: bool,
}

impl Safety {
    pub fn score(&self) -> u8 {
        if !self.protection {
            return 0;
        }
        PTS_PROTECTION
            + match self.newest_hours {
                Some(h) if h < FRESH_HOURS => PTS_FRESH,
                Some(_) => PTS_OLD,
                None => 0,
            }
    }

    pub fn fresh(&self) -> bool {
        self.newest_hours.is_some_and(|h| h < FRESH_HOURS)
    }
}

fn protection_on() -> bool {
    let off = |path| reg::read(Hive::Hklm, path, "DisableSR") == Some(Value::Dword(1));
    if off(SR_POLICY) || off(SR_KEY) {
        return false;
    }
    // Windows sets this to 1 while protection is on for at least one drive.
    reg::read(Hive::Hklm, SR_KEY, "RPSessionInterval") == Some(Value::Dword(1))
}

/// Read the current state. Slow (WMI, up to a second or two): call it off the UI thread.
pub fn check() -> Safety {
    let protection = protection_on();
    match newest_point_hours() {
        Ok(newest_hours) => Safety { protection, newest_hours, unknown: false },
        Err(_) => Safety { protection, newest_hours: None, unknown: true },
    }
}

fn newest_point_hours() -> Result<Option<f64>, String> {
    #[derive(serde::Deserialize)]
    #[serde(rename = "SystemRestore", rename_all = "PascalCase")]
    struct Point {
        creation_time: String,
    }
    let con = wmi::WMIConnection::with_namespace_path(r"ROOT\DEFAULT").map_err(|e| e.to_string())?;
    let points: Vec<Point> = con.query().map_err(|e| e.to_string())?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs() as i64;
    Ok(points
        .iter()
        .filter_map(|p| parse_wmi_time(&p.creation_time))
        .filter(|&stamp| stamp <= now)
        .max()
        .map(|t| (now - t).max(0) as f64 / 3600.0))
}

/// WMI datetime "yyyymmddHHMMSS.ffffff±UUU" (UUU = offset from UTC in minutes) → Unix seconds.
fn parse_wmi_time(s: &str) -> Option<i64> {
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(4..6)?, num(6..8)?);
    let (h, mi, sec) = (num(8..10)?, num(10..12)?, num(12..14)?);
    if s.len() != 25 || s.get(14..15) != Some(".") || !(1..=12).contains(&mo) || !(0..24).contains(&h)
        || !(0..60).contains(&mi) || !(0..60).contains(&sec) { return None; }
    let last = match mo {
        4 | 6 | 9 | 11 => 30,
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    };
    if !(1..=last).contains(&d) { return None; }
    let offset_min = match s.get(21..22) {
        Some("+") => num(22..25)?,
        Some("-") => -num(22..25)?,
        _ => return None,
    };
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y2 = if mo <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * (if mo > 2 { mo - 3 } else { mo + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days * 86400 + h * 3600 + mi * 60 + sec - offset_min * 60)
}

/// Create a restore point now. Only ever called from the user's button. Takes 10-60 seconds.
pub fn create_now() -> Result<(), String> {
    if !protection_on() {
        return Err(off_message());
    }
    // Windows silently skips a new point if another was made in the last 24 h.
    // The user asked for one, so lift that limit for this one call and put the old setting back.
    let _lock = crate::sys::exclusive(r"Global\FerroTune-RestorePoint")?;
    with_frequency(Hive::Hklm, SR_KEY, r"SOFTWARE\FerroTune", || create(l("FerroTune: перед изменениями", "FerroTune: before changes")))
}

fn with_frequency(hive: Hive, path: &str, journal: &str, make: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    use crate::tweaks::write_checked;
    const BACKUP: &str = "RestorePointFrequencyBefore";
    let current = reg::read_exact(hive, path, FREQ)?;
    let temporary = Value::Dword(0);
    let old = match reg::read_exact(hive, journal, BACKUP)? {
        Some(Value::Sz(saved)) if current.as_ref() == Some(&temporary) => serde_json::from_str(&saved).map_err(|e| e.to_string())?,
        _ => current,
    };
    let backup = Value::Sz(serde_json::to_string(&old).map_err(|e| e.to_string())?);
    write_checked(hive, journal, BACKUP, Some(&backup))?;
    let result = write_checked(hive, path, FREQ, Some(&temporary)).and_then(|_| make());
    if reg::read_exact(hive, path, FREQ)?.as_ref() == Some(&temporary) {
        write_checked(hive, path, FREQ, old.as_ref()).map_err(|e| format!("{FREQ}: {e}"))?;
    }
    write_checked(hive, journal, BACKUP, None)?;
    result
}

/// Open the Windows "System Protection" dialog, where the user turns protection on themselves.
pub fn open_settings() {
    let _ = std::process::Command::new(crate::nvidia::system_tool("SystemPropertiesProtection.exe")).spawn();
}

fn off_message() -> String {
    l(
        "Защита системы выключена. Включи её: «Открыть настройки» → диск C: → Configure → Turn on system protection.",
        "System Protection is off. Turn it on: Open settings → drive C: → Configure → Turn on system protection.",
    )
    .to_string()
}

fn create(desc: &str) -> Result<(), String> {
    let mut text = [0u16; 256];
    for (d, s) in text.iter_mut().zip(desc.encode_utf16().take(255)) {
        *d = s;
    }
    // The Win32 structs are packed: build them whole and copy fields out, never borrow them.
    let mut info = RESTOREPOINTINFOW {
        dwEventType: BEGIN_SYSTEM_CHANGE,
        dwRestorePtType: MODIFY_SETTINGS,
        llSequenceNumber: 0,
        szDescription: text,
    };
    let mut st = STATEMGRSTATUS { nStatus: 0, llSequenceNumber: 0 };
    let ok = unsafe { SRSetRestorePointW(&info, &mut st) };
    let status = st.nStatus;
    if ok == 0 || status != ERROR_SUCCESS {
        // 1058 = service disabled: System Protection is off for the system drive.
        return Err(if status == 1058 { off_message() } else { format!("SRSetRestorePoint error {status}") });
    }
    info.dwEventType = END_SYSTEM_CHANGE;
    info.llSequenceNumber = st.llSequenceNumber;
    let ok = unsafe { SRSetRestorePointW(&info, &mut st) };
    let status = st.nStatus;
    if ok == 0 || status != ERROR_SUCCESS { return Err(format!("SRSetRestorePoint (end): {status}")); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wmi_time_parses_with_offset() {
        assert_eq!(parse_wmi_time("19700101000000.000000+000"), Some(0));
        assert_eq!(parse_wmi_time("20000301000000.000000+000"), Some(951868800));
        // 03:00 at UTC+180 is 00:00 UTC.
        assert_eq!(parse_wmi_time("19700101030000.000000+180"), Some(0));
        assert_eq!(parse_wmi_time("garbage"), None);
        assert_eq!(parse_wmi_time("20250229010000.000000+000"), None);
        assert_eq!(parse_wmi_time("20240301120000.000000+***"), None);
        assert!(parse_wmi_time("20240229010000.000000-060").is_some());
    }

    #[test]
    fn frequency_restores_missing_existing_and_interrupted_values_on_failure() {
        let h = Hive::Hkcu;
        let path = &format!(r"Software\FerroTune\RestoreTest-{}", std::process::id());
        for old in [None, Some(Value::Dword(60)), Some(Value::Dword(0))] {
            reg::write(h, path, FREQ, old.as_ref()).unwrap();
            assert!(with_frequency(h, path, path, || {
                assert_eq!(reg::read_exact(h, path, FREQ)?, Some(Value::Dword(0)));
                Err("denied".into())
            }).is_err());
            assert_eq!(reg::read_exact(h, path, FREQ).unwrap(), old);
        }
        reg::write(h, path, "RestorePointFrequencyBefore", Some(&Value::Sz("null".into()))).unwrap();
        with_frequency(h, path, path, || Ok(())).unwrap();
        assert_eq!(reg::read_exact(h, path, FREQ).unwrap(), None);
        reg::delete_key_if_empty(h, path).unwrap();
    }

    #[test]
    fn score_parts() {
        let s = |protection, newest_hours| Safety { protection, newest_hours, unknown: false }.score();
        assert_eq!(s(false, Some(1.0)), 0);
        assert_eq!(s(true, None), 50);
        assert_eq!(s(true, Some(100.0)), 70);
        assert_eq!(s(true, Some(2.0)), 100);
    }
}
