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

/// Program path from a command line: `"C:\x\a.exe" -arg` or `C:\x\a.exe -arg`.
fn target_of(cmd: &str) -> Option<PathBuf> {
    let cmd = cmd.trim();
    let raw = if let Some(r) = cmd.strip_prefix('"') {
        r.split('"').next()?.to_string()
    } else {
        // Longest prefix that ends in .exe
        let low = cmd.to_lowercase();
        let end = low.find(".exe").map(|i| i + 4).unwrap_or(cmd.len());
        cmd[..end].to_string()
    };
    let expanded = expand_env(&raw);
    let p = PathBuf::from(&expanded);
    if p.is_absolute() {
        Some(p)
    } else {
        Some(PathBuf::from(std::env::var("SystemRoot").unwrap_or_default()).join("System32").join(p))
    }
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
                target: target_of(&command),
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
    let mut data = vec![0u8; 12];
    data[0] = if on { 2 } else { 3 };
    if !on {
        let ft: u64 = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64 / 100 + 116_444_736_000_000_000)
            .unwrap_or(0);
        data[4..].copy_from_slice(&ft.to_le_bytes());
    }
    crate::reg::write(e.hive, &format!(r"{APPROVED}\{}", e.approved), &e.name, Some(&Value::Binary(data)))
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets() {
        assert_eq!(target_of(r#""C:\A B\x.exe" --min"#), Some(PathBuf::from(r"C:\A B\x.exe")));
        assert_eq!(target_of(r"C:\Prog\y.exe /bg"), Some(PathBuf::from(r"C:\Prog\y.exe")));
        assert!(expand_env("%SystemRoot%\\x").to_lowercase().contains("windows"));
    }

    #[test]
    fn list_runs() {
        let l = list();
        assert!(l.iter().all(|e| !e.name.is_empty()));
    }
}
