//! Startup programs: Run keys and Startup folders, switched on/off exactly like
//! Task Manager does it (Explorer\StartupApproved). Nothing is deleted.
//! Scheduled tasks, services, drivers and the rest: see autoruns.rs.

use std::path::PathBuf;

use crate::reg::{Hive, Key, Value};
use crate::sys::l;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN32: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub command: String,
    pub location: String,
    pub enabled: bool,
    hive: Hive,
    /// StartupApproved subkey: Run, Run32 or StartupFolder.
    approved: &'static str,
    /// Target program, for the publisher check.
    pub target: Option<PathBuf>,
}

fn startup_dir(common: bool) -> PathBuf {
    let base = if common { std::env::var("ProgramData") } else { std::env::var("APPDATA") }.unwrap_or_default();
    PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup")
}

fn approved_state(hive: Hive, sub: &str, name: &str) -> bool {
    match crate::reg::read(hive, &format!(r"{APPROVED}\{sub}"), name) {
        // First byte: even = enabled (02, 06), odd = disabled (03, 07). Absent = enabled.
        Some(Value::Binary(b)) => b.first().is_none_or(|x| x & 1 == 0),
        _ => true,
    }
}

/// Is this entry of the user's Run key switched off in Task Manager or on the Startup page?
pub fn user_run_off(name: &str) -> bool {
    !approved_state(Hive::Hkcu, "Run", name)
}

pub fn expand_env(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        match after.find('%') {
            Some(j) => {
                let var = &after[..j];
                out.push_str(&std::env::var(var).unwrap_or_else(|_| format!("%{var}%")));
                rest = &after[j + 1..];
            }
            None => {
                out.push_str(&rest[i..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn list() -> Vec<Entry> {
    let mut out = Vec::new();
    for (hive, path, approved, loc) in [
        (Hive::Hkcu, RUN, "Run", l("Реестр · пользователь", "Registry · user")),
        (Hive::Hklm, RUN, "Run", l("Реестр · все пользователи", "Registry · all users")),
        (Hive::Hklm, RUN32, "Run32", l("Реестр · все пользователи (32-бит)", "Registry · all users (32-bit)")),
    ] {
        let Ok(Some(k)) = Key::open(hive, path, false) else { continue };
        for name in k.value_names() {
            let command = match k.get(&name) {
                Ok(Some(Value::Sz(s))) | Ok(Some(Value::ExpandSz(s))) => s,
                _ => continue,
            };
            if name.is_empty() || command.trim().is_empty() {
                continue;
            }
            out.push(Entry {
                enabled: approved_state(hive, approved, &name),
                target: crate::autoruns::image_of(&command),
                name,
                command,
                location: loc.to_string(),
                hive,
                approved,
            });
        }
    }
    for (common, hive, loc) in [(false, Hive::Hkcu, l("Папка автозагрузки · пользователь", "Startup folder · user")), (true, Hive::Hklm, l("Папка автозагрузки · все", "Startup folder · all users"))] {
        let dir = startup_dir(common);
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            let p = e.path();
            out.push(Entry {
                enabled: approved_state(hive, "StartupFolder", &name),
                target: (!name.to_lowercase().ends_with(".lnk")).then(|| p.clone()),
                command: p.display().to_string(),
                name,
                location: loc.to_string(),
                hive,
                approved: "StartupFolder",
            });
        }
    }
    out
}

/// Switch an entry on or off (same bytes Task Manager writes).
pub fn set_enabled(e: &Entry, on: bool) -> Result<(), String> {
    let present = match e.approved {
        "StartupFolder" => std::path::Path::new(&e.command).is_file(),
        sub => matches!(crate::reg::read_exact(e.hive, if sub == "Run32" { RUN32 } else { RUN }, &e.name)?,
            Some(Value::Sz(cmd) | Value::ExpandSz(cmd)) if cmd == e.command),
    };
    if !present { return Err(l("Запись изменилась. Обнови список.", "Entry changed. Refresh the list.").into()); }
    set_approval(e.hive, &format!(r"{APPROVED}\{}", e.approved), &e.name, on)
}

fn set_approval(hive: Hive, path: &str, name: &str, on: bool) -> Result<(), String> {
    let mut data = vec![0u8; 12];
    data[0] = if on { 2 } else { 3 };
    if !on {
        let ft: u64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000)
            .unwrap_or(0);
        data[4..].copy_from_slice(&ft.to_le_bytes());
    }
    crate::tweaks::startup_switch(hive, path, on, &[(name, Some(Value::Binary(data)))], |v| match v {
        None => Some(true),
        Some(Value::Binary(b)) => b.first().map(|x| x & 1 == 0),
        _ => None,
    })
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_approval_roundtrip() {
        let path = format!(r"Software\FerroTune\TestStartup{}", std::process::id());
        for original in [None, Some(Value::Binary(vec![6; 12])), Some(Value::Binary(vec![7; 12]))] {
            let enabled = !matches!(&original, Some(Value::Binary(b)) if b[0] == 7);
            crate::reg::write(Hive::Hkcu, &path, "app", original.as_ref()).unwrap();
            for _ in 0..2 { set_approval(Hive::Hkcu, &path, "app", !enabled).unwrap(); }
            set_approval(Hive::Hkcu, &path, "app", enabled).unwrap();
            assert_eq!(crate::reg::read_exact(Hive::Hkcu, &path, "app").unwrap(), original);
        }
        crate::reg::delete_tree(Hive::Hkcu, &path).unwrap();
    }

    #[test]
    fn targets() {
        assert!(expand_env("%SystemRoot%\\x").to_lowercase().contains("windows"));
    }

    #[test]
    fn list_runs() {
        let l = list();
        assert!(l.iter().all(|e| !e.name.is_empty()));
    }
}
