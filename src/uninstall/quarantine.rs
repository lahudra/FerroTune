use super::*;
use crate::sys::wide;
use serde::{Deserialize, Serialize};
use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    os::windows::fs::MetadataExt,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::Storage::FileSystem::MoveFileW;

const STORE: &str = r"SOFTWARE\FerroTune\UninstallQuarantine";
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) enum Object {
    Path(PathBuf, Stamp),
    Registry {
        hive: Hive,
        key: String,
        values: Vec<(String, Value)>,
        leaf: bool,
    },
}
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Stamp {
    pub bytes: u64,
    digest: u64,
}

pub(super) fn check(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err(l("Отменено", "Cancelled").into())
    } else {
        Ok(())
    }
}
pub(super) use crate::sys::{local_path as local, safe_path as safe};
// Compare the complete tree metadata again immediately before quarantine and restore.
pub(super) fn stamp(root: &Path, cancel: &AtomicBool) -> Result<Stamp, String> {
    check(cancel)?;
    safe(root)?;
    let mut todo = vec![root.to_owned()];
    let mut bytes = 0;
    let mut digest = 0;
    while let Some(path) = todo.pop() {
        check(cancel)?;
        let m = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
        if m.file_attributes() & 0x400 != 0 {
            return Err(format!("Reparse point: {}", path.display()));
        }
        let rel = path.strip_prefix(root).unwrap();
        if rel
            .file_name()
            .is_some_and(|s| s.to_string_lossy().ends_with(".quarantine"))
        {
            return Err("Contains an earlier quarantine".into());
        }
        let mut hash = DefaultHasher::new();
        (
            rel,
            m.file_size(),
            m.last_write_time(),
            m.creation_time(),
            m.file_attributes(),
        )
            .hash(&mut hash);
        digest ^= hash.finish();
        if m.is_dir() {
            for item in fs::read_dir(&path).map_err(|e| e.to_string())? {
                check(cancel)?;
                todo.push(item.map_err(|e| e.to_string())?.path());
            }
        } else {
            if path
                .extension()
                .is_some_and(|s| s.eq_ignore_ascii_case("sys"))
            {
                return Err("Driver".into());
            }
            bytes += m.len();
        }
    }
    Ok(Stamp { bytes, digest })
}
fn move_only(from: &Path, to: &Path) -> Result<(), String> {
    // MoveFileW never replaces a concurrently created destination.
    if unsafe {
        MoveFileW(
            wide(&from.to_string_lossy()).as_ptr(),
            wide(&to.to_string_lossy()).as_ptr(),
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}
pub(super) fn journal_hive() -> Hive {
    if crate::sys::is_elevated() {
        Hive::Hklm
    } else {
        Hive::Hkcu
    }
}
pub(super) fn apply(obj: &Object, id: &str, undo: bool, cancel: &AtomicBool) -> Result<(), String> {
    check(cancel)?;
    match obj {
        Object::Path(path, expected) => {
            let backup = path.with_file_name(format!(".ferrotune-{id}.quarantine"));
            let (from, to) = if undo {
                (&backup, path)
            } else {
                (path, &backup)
            };
            if !local(to) || from.parent() != to.parent() {
                return Err("Invalid backup path".into());
            }
            if undo
                && !from.try_exists().map_err(|e| e.to_string())?
                && stamp(to, cancel)? == *expected
            {
                return Ok(());
            }
            if stamp(from, cancel)? != *expected {
                return Err("Files changed".into());
            }
            move_only(from, to)
        }
        Object::Registry {
            hive,
            key,
            values,
            leaf,
        } => {
            let k = match reg::Key::open(*hive, key, true)? {
                Some(k) => k,
                None if undo && *leaf => reg::Key::create(*hive, key)?,
                None => return Err("Registration missing".into()),
            };
            if *leaf {
                let mut names = Vec::new();
                k.collect_names(&mut names)?;
                if !k.checked_subkeys()?.is_empty()
                    || names
                        .iter()
                        .any(|n| !values.iter().any(|(name, _)| n == name))
                {
                    return Err("Registration changed".into());
                }
            }
            for (name, v) in values {
                let current = k.exact(name)?;
                if !(undo && current.is_none()) && current.as_ref() != Some(v) {
                    return Err(format!("Changed: {key}\\{name}"));
                }
            }
            for (name, v) in values {
                if undo {
                    if k.exact(name)?.is_none() {
                        k.set(name, v)?
                    }
                    if k.exact(name)?.as_ref() != Some(v) {
                        return Err("Restore failed".into());
                    }
                } else {
                    if k.exact(name)?.as_ref() != Some(v) {
                        return Err("Registration changed".into());
                    }
                    k.delete_value(name)?;
                }
            }
            drop(k);
            if *leaf && !undo {
                reg::delete_key_if_empty(*hive, key)?
            }
            Ok(())
        }
    }
}
// Elevated quarantine is machine-wide. Never restore another account's HKCU into the current one.
fn decode_record(raw: &str, user: Option<&[u8]>) -> Result<Object, String> {
    if raw.trim_start().starts_with('{') {
        // Versions before owner tracking stored just the object.
        return serde_json::from_str(raw).map_err(|e| e.to_string());
    }
    let (owner, obj): (Vec<u8>, Object) = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    if Some(owner.as_slice()) != user {
        return Err(l("Карантин другой учётной записи", "Quarantine belongs to another user").into());
    }
    Ok(obj)
}

pub(super) fn put(obj: &Object, cancel: &AtomicBool) -> Result<(), String> {
    check(cancel)?;
    let id = format!(
        "{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let journal = reg::Key::create(journal_hive(), STORE)?;
    if journal.exact(&id)?.is_some() {
        return Err("Backup exists".into());
    }
    let user = crate::sys::current_user_sid().ok_or("Cannot identify quarantine owner")?;
    let record = Value::Sz(serde_json::to_string(&(user, obj)).map_err(|e| e.to_string())?);
    journal.set(&id, &record)?;
    if journal.exact(&id)? != Some(record) {
        return Err("Backup verification failed".into());
    }
    if let Err(e) = apply(obj, &id, false, cancel) {
        if let Object::Path(path, _) = obj {
            if path.try_exists().unwrap_or(false) {
                journal.delete_value(&id)?
            }
        }
        return Err(e);
    }
    Ok(())
}
pub(super) fn restore(cancel: &AtomicBool) -> Result<String, String> {
    if crate::sys::other_account() {
        return Err("Different account".into());
    }
    let mut report = Vec::new();
    let user = crate::sys::current_user_sid();
    if let Some(k) = reg::Key::open(journal_hive(), STORE, true)? {
        let mut ids = Vec::new();
        k.collect_names(&mut ids)?;
        for id in ids {
            check(cancel)?;
            let recover_item = || -> Result<(), String> {
                if id.is_empty() || !id.bytes().all(|c| c.is_ascii_digit() || c == b'-') {
                    return Err("Invalid backup ID".into());
                }
                let Some(Value::Sz(raw)) = k.exact(&id)? else {
                    return Err("Invalid backup".into());
                };
                let item = decode_record(&raw, user.as_deref())?;
                apply(&item, &id, true, cancel)
            };
            match recover_item() {
                Ok(()) => {
                    k.delete_value(&id)?;
                    report.push(format!("{id} OK"))
                }
                Err(e) => report.push(format!("{id}: {e}")),
            }
        }
    }
    if !crate::sys::is_elevated() && reg::key_exists(Hive::Hkcu, BACKUP) {
        report.push(recover()?)
    }
    if report.is_empty() {
        return Ok(l("Карантин пуст", "Quarantine empty").into());
    }
    Ok(report.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::windows::fs::OpenOptionsExt;
    #[test]
    fn file_restore_checks_locks_changes_and_collisions() {
        let root = std::env::temp_dir().join(format!("FerroQuarantine-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("app.bin");
        fs::write(&path, b"original").unwrap();
        let cancel = AtomicBool::new(false);
        let obj = Object::Path(path.clone(), stamp(&path, &cancel).unwrap());
        let file = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(apply(&obj, "1", false, &cancel).is_err());
        drop(file);
        apply(&obj, "1", false, &cancel).unwrap();
        assert!(!path.exists());
        fs::write(&path, b"replacement").unwrap();
        assert!(apply(&obj, "1", true, &cancel).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"replacement");
        fs::remove_file(&path).unwrap();
        apply(&obj, "1", true, &cancel).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"original");
        fs::write(&path, b"modified since preview").unwrap();
        assert!(apply(&obj, "1", false, &cancel).is_err());
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn folder_restore_includes_nested_files() {
        let root = std::env::temp_dir().join(format!("FerroFolder-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let path = root.join("TestApp");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("app.exe"), b"fixture").unwrap();
        let cancel = AtomicBool::new(false);
        let item = Object::Path(path.clone(), stamp(&path, &cancel).unwrap());
        apply(&item, "2", false, &cancel).unwrap();
        assert!(!path.exists());
        apply(&item, "2", true, &cancel).unwrap();
        assert_eq!(fs::read(path.join("app.exe")).unwrap(), b"fixture");
        fs::remove_file(path.join("app.exe")).unwrap();
        fs::remove_dir(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
    #[test]
    fn quarantine_preserves_legacy_records_and_rejects_other_accounts() {
        let obj = Object::Registry { hive: Hive::Hkcu, key: "Example".into(), values: Vec::new(), leaf: false };
        let old = serde_json::to_string(&obj).unwrap();
        let new = serde_json::to_string(&([1u8, 2], &obj)).unwrap();
        assert_eq!(decode_record(&old, Some(&[1, 2])).unwrap(), obj);
        assert_eq!(decode_record(&new, Some(&[1, 2])).unwrap(), obj);
        assert!(decode_record(&new, Some(&[3])).is_err());
        assert!(decode_record(&new, None).is_err());
        assert!(decode_record("[[1,2]]", Some(&[1, 2])).is_err());
    }
    #[test]
    fn registry_backup_preserves_types_and_unrelated_values() {
        let hive = Hive::Hkcu;
        let key = format!(r"Software\FerroTuneTests-{}-Uninstall", std::process::id());
        assert!(reg::Key::open(hive, &key, false).unwrap().is_none());
        let k = reg::Key::create(hive, &key).unwrap();
        let data = Value::ExpandSz(r"%LOCALAPPDATA%\Example.exe".into());
        k.set("Command", &data).unwrap();
        k.set("Other", &Value::Dword(5)).unwrap();
        let readonly = reg::Key::open(hive, &key, false).unwrap().unwrap();
        assert!(readonly.delete_value("Command").is_err());
        let cancel = AtomicBool::new(false);
        let item = Object::Registry {
            hive,
            key: key.clone(),
            values: vec![("Command".into(), data.clone())],
            leaf: false,
        };
        apply(&item, "1", false, &cancel).unwrap();
        assert_eq!(k.exact("Command").unwrap(), None);
        assert_eq!(k.exact("Other").unwrap(), Some(Value::Dword(5)));
        k.set("Command", &Value::Dword(7)).unwrap();
        assert!(apply(&item, "1", true, &cancel).is_err());
        k.delete_value("Command").unwrap();
        apply(&item, "1", true, &cancel).unwrap();
        assert_eq!(k.exact("Command").unwrap(), Some(data));
        k.delete_value("Command").unwrap();
        k.delete_value("Other").unwrap();
        drop(readonly);
        drop(k);
        reg::delete_key_if_empty(hive, &key).unwrap();
    }
}
