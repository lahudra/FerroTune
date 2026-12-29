//! Debloat permanently deletes verified leftovers. Only the Uninstaller keeps backups.
mod extras;
use super::quarantine::{safe, stamp, Object};
use crate::{
    autoruns, debloat,
    reg::{Hive, Key, Value},
    sys::{self, l},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};
use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
static CANCEL: AtomicBool = AtomicBool::new(false);

pub(super) fn delete_permanently(obj: &Object, cancel: &AtomicBool) -> Result<(), String> {
    let target = match obj {
        Object::Path(p, _) => p.display().to_string(),
        Object::Registry { hive, key, .. } => format!(r"{hive:?}\{key}"),
    };
    logged_delete(target, || erase(obj, cancel))
}

// Log the attempt without retaining any file contents or registry value data.
fn logged_delete(
    target: String,
    action: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let time = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let id = format!("residue-{}-{time}", std::process::id());
    let log = Key::create(
        super::quarantine::journal_hive(),
        r"SOFTWARE\FerroTune\AppRemoval",
    )?;
    let record =
        |status: &str| Value::Sz(serde_json::json!({"target":target,"status":status}).to_string());
    log.set(&id, &record("deleting"))?;
    let result = action();
    log.set(
        &id,
        &record(if result.is_ok() {
            "deleted"
        } else {
            "incomplete"
        }),
    )?;
    result.map_err(|e| format!("{target}: {e}"))
}

fn erase(obj: &Object, cancel: &AtomicBool) -> Result<(), String> {
    match obj {
        Object::Path(path, expected) => {
            if stamp(path, cancel)? != *expected {
                return Err(l("Содержимое изменилось", "Files changed").into());
            }
            let meta = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
            super::quarantine::check(cancel)?;
            if meta.is_dir() {
                fs::remove_dir_all(path)
            } else {
                fs::remove_file(path)
            }
            .map_err(|e| e.to_string())
        }
        Object::Registry {
            hive, key, leaf, ..
        } => {
            // The registry branch rechecks exact values and deletes them. Only put() takes a backup.
            super::quarantine::apply(obj, "", false, cancel)?;
            if *leaf && Key::open(*hive, key, false)?.is_some() {
                return Err(l("Ключ изменился или занят", "Key changed or busy").into());
            }
            Ok(())
        }
    }
}

fn base(var: &str) -> Result<PathBuf, String> {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| super::quarantine::local(p))
        .ok_or_else(|| format!("Invalid {var}"))
}

pub(crate) fn package_name(family: &str) -> Result<&str, String> {
    let (name, publisher) = family.split_once('_').ok_or("Invalid Appx family")?;
    if !(3..=50).contains(&name.len())
        || name.starts_with('.')
        || name.ends_with('.')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        || publisher.len() != 13
        || !publisher.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return Err("Invalid Appx family".into());
    }
    Ok(name)
}

fn present(family: &str) -> Result<bool, String> {
    let (mut count, mut len) = (0, 0);
    let code = unsafe {
        GetPackagesByPackageFamily(
            sys::wide(family).as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
        )
    };
    match code {
        0 => Ok(count != 0),
        windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER => Ok(true),
        _ => Err(format!("Appx {family}: {code}")),
    }
}

pub(crate) fn absent(family: &str) -> Result<(), String> {
    if present(family)? {
        return Err(format!("Appx: {family}"));
    }
    Ok(())
}

// Store uninstall itself can discard private app state before the residual scan runs.
pub(crate) fn protect_data(family: &str) -> Result<(), String> {
    let name = package_name(family)?;
    if absent(family).is_ok() {
        return Ok(());
    }
    let root = base("LOCALAPPDATA")?.join("Packages").join(family);
    check_data(name, &root).map(|_| ())
}

// Only match paths relative to LocalState / RoamingState, never to saves or documents.
fn service_state(name: &str, relative: &Path) -> bool {
    let Some(relative) = relative.to_str() else {
        return false;
    };
    let relative = relative.to_ascii_lowercase();
    let (dir, file) = relative.rsplit_once('\\').unwrap_or(("", &relative));
    let ext = file.rsplit_once('.').map_or("", |(_, ext)| ext);
    match dir {
        "" => {
            matches!(
                file,
                "settings.txt"
                    | "settings.json"
                    | "config.txt"
                    | "config.json"
                    | "version.txt"
                    | "log.txt"
                    | "debug.log"
            ) || (name.eq_ignore_ascii_case("Microsoft.XboxGamingOverlay")
                && file == "profiledatasettings.txt")
        }
        "logs" | "log" | "diagnostics" | "diagoutputdir" => {
            matches!(ext, "log" | "txt" | "etl" | "trace" | "dmp")
        }
        "cache" | "caches" => matches!(ext, "cache" | "tmp" | "log" | "etl"),
        "settings" | "config" => matches!(
            file,
            "settings.txt" | "settings.json" | "config.txt" | "config.json"
        ),
        _ => {
            dir.starts_with(r"diagoutputdir\")
                && (matches!(ext, "log" | "etl" | "trace" | "dmp")
                    || file == "log.txt"
                    || file.ends_with("_log.txt"))
        }
    }
}

// An unknown file need not prevent Windows uninstalling the package, but it rules
// out deleting the leftover directory ourselves.
fn check_data(name: &str, root: &Path) -> Result<bool, String> {
    let mut service_only = true;
    let game_or_notes = matches!(
        name.to_ascii_lowercase().as_str(),
        "microsoft.minecraftuwp"
            | "microsoft.microsoftsolitairecollection"
            | "microsoft.microsoftstickynotes"
            | "microsoft.microsoftjournal"
            | "microsoft.office.onenote"
            | "microsoft.windowsnotepad"
            | "a278ab0d.disneymagickingdoms"
            | "a278ab0d.marchofempires"
            | "828b5831.hiddencitymysteryofshadows"
    ) || name.to_ascii_lowercase().starts_with("king.com.");
    for sub in [
        r"SystemAppData\wgs",
        "LocalState",
        "RoamingState",
        r"LocalCache\Local\games",
        r"LocalCache\Roaming\games",
    ] {
        let path = root.join(sub);
        if !path.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        safe(&path)?;
        let state = matches!(sub, "LocalState" | "RoamingState");
        let mut todo = vec![path.clone()];
        while let Some(dir) = todo.pop() {
            for item in fs::read_dir(&dir).map_err(|e| e.to_string())? {
                let item = item.map_err(|e| e.to_string())?;
                let p = item.path();
                safe(&p)?;
                if item.file_type().map_err(|e| e.to_string())?.is_dir() {
                    todo.push(p);
                    continue;
                }
                if state && service_state(name, p.strip_prefix(&path).map_err(|e| e.to_string())?) {
                    continue;
                }
                service_only = false;
                let ext = p
                    .extension()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .to_ascii_lowercase();
                if game_or_notes
                    || !state
                    || matches!(
                        ext.as_str(),
                        "doc"
                            | "docx"
                            | "xls"
                            | "xlsx"
                            | "ppt"
                            | "pptx"
                            | "pdf"
                            | "odt"
                            | "rtf"
                            | "one"
                            | "sav"
                            | "mcworld"
                            | "snt"
                            | "psd"
                            | "txt"
                            | "md"
                    )
                {
                    return Err(format!(
                        "{name} · {} {}",
                        l(
                            "Сначала перенеси личные данные",
                            "Move your personal data first"
                        ),
                        p.display()
                    ));
                }
            }
        }
    }
    Ok(service_only)
}

fn sandbox(name: &str, path: &Path) -> Result<Object, String> {
    let state = stamp(path, &CANCEL)?;
    let service_only = check_data(name, path)?;
    for item in fs::read_dir(path).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let known_state = service_only
            && matches!(
                item.file_name().to_str(),
                Some("LocalState" | "RoamingState")
            );
        if !item.file_type().map_err(|e| e.to_string())?.is_dir()
            || (!known_state
                && item.file_name() != "TempState"
                && fs::read_dir(item.path())
                    .map_err(|e| e.to_string())?
                    .next()
                    .is_some())
            || !matches!(
                item.file_name().to_str(),
                Some(
                    "AC" | "AppData"
                        | "LocalCache"
                        | "LocalState"
                        | "RoamingState"
                        | "Settings"
                        | "SystemAppData"
                        | "TempState"
                        | "VFS"
                )
            )
        {
            return Err(format!(
                "{} · {}",
                l("Неизвестные данные", "Unknown data"),
                item.path().display()
            ));
        }
    }
    Ok(Object::Path(path.to_owned(), state))
}

const BACKGROUND: &str = r"Software\Microsoft\Windows\CurrentVersion\BackgroundAccessApplications";
const NOTIFICATIONS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";

#[derive(Clone)]
pub(crate) struct AppRemnant {
    family: Option<String>,
    object: Object,
}

impl AppRemnant {
    pub(crate) fn remove(&self) -> Result<(), String> {
        if sys::other_account() {
            return Err("Different profile".into());
        }
        if let Some(family) = &self.family {
            absent(family)?;
        } else if !extras::xbox(&debloat::local_history()?)?.contains(&self.object) {
            return Err("Xbox: state changed".into());
        }
        if self.family.is_none() {
            return extras::remove_and_prune(&self.object);
        }
        delete_permanently(&self.object, &CANCEL)
    }
}

fn own_notification(family: &str, id: &str) -> bool {
    id.split_once('!').is_some_and(|(p, app)| {
        p.eq_ignore_ascii_case(family)
            && !app.is_empty()
            && app
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    })
}

// Old journal entries are machine-wide. Don't infer ownership of files or personal preferences from them.
fn app_keys(family: &str, history: bool) -> Result<Vec<AppRemnant>, String> {
    package_name(family)?;
    absent(family)?;
    let mut candidates = vec![(format!(r"{BACKGROUND}\{family}"), false)];
    if let Some(parent) = Key::open(Hive::Hkcu, NOTIFICATIONS, false)? {
        for id in parent
            .checked_subkeys()?
            .into_iter()
            .filter(|id| own_notification(family, id))
        {
            candidates.push((format!(r"{NOTIFICATIONS}\{id}"), true));
        }
    }
    let mut out = Vec::new();
    for (key, notification) in candidates {
        let Some(k) = Key::open(Hive::Hkcu, &key, false)? else {
            continue;
        };
        if !k.checked_subkeys()?.is_empty() {
            continue;
        }
        let mut names = Vec::new();
        k.collect_names(&mut names)?;
        let mut values = Vec::new();
        for name in &names {
            let Some(value) = k.exact(name)? else { break };
            let known = match (notification, name.as_str(), &value) {
                (true, "LastNotificationAddedTime", Value::Qword(_))
                | (true, "PeriodicNotificationCount", Value::Dword(_)) => true,
                (false, "Disabled" | "DisabledByUser" | "SleepDisabled", Value::Dword(_)) => {
                    !history
                }
                _ => false,
            };
            if !known {
                break;
            }
            values.push((name.clone(), value));
        }
        if values.len() == names.len() {
            out.push(AppRemnant {
                family: Some(family.into()),
                object: Object::Registry {
                    hive: Hive::Hkcu,
                    key,
                    values,
                    leaf: true,
                },
            });
        }
    }
    Ok(out)
}

fn package_folder(family: &str) -> Result<Option<Object>, String> {
    let name = package_name(family)?;
    let path = base("LOCALAPPDATA")?.join("Packages").join(family);
    if path.try_exists().map_err(|e| e.to_string())? {
        return sandbox(name, &path).map(Some);
    }
    Ok(None)
}

pub(crate) fn leftovers(gone: &[(usize, String)], issues: &mut Vec<String>) -> Vec<AppRemnant> {
    let mut out = Vec::new();
    let local = debloat::local_history().unwrap_or_else(|e| {
        issues.push(e);
        Vec::new()
    });
    let mut seen = std::collections::HashSet::new();
    for family in local.iter().chain(gone.iter().map(|(_, f)| f)) {
        if !seen.insert(family.to_ascii_lowercase()) {
            continue;
        }
        match present(family) {
            Ok(true) => continue,
            Err(e) => {
                issues.push(e);
                continue;
            }
            Ok(false) => (),
        }
        let mine = local.iter().any(|f| f.eq_ignore_ascii_case(family));
        match app_keys(family, !mine) {
            Ok(keys) => out.extend(keys),
            Err(e) => issues.push(format!("{family}: {e}")),
        }
        if mine {
            match package_folder(family) {
                Ok(Some(object)) => out.push(AppRemnant {
                    family: Some(family.clone()),
                    object,
                }),
                Ok(None) => (),
                Err(e) => issues.push(format!("{family}: {e}")),
            }
        }
    }
    match extras::xbox(&local) {
        Ok(objects) => out.extend(objects.into_iter().map(|object| AppRemnant {
            family: None,
            object,
        })),
        Err(e) => issues.push(format!("Xbox: {e}")),
    }
    out
}

// Called only for a family registered for this user before a successful uninstall.
pub(crate) fn package(family: &str) -> Result<(), String> {
    if let Some(obj) = package_folder(family)? {
        absent(family)?;
        delete_permanently(&obj, &CANCEL)?;
    }
    for entry in app_keys(family, false)? {
        entry.remove()?;
    }
    Ok(())
}

fn setup_log(name: &str) -> bool {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if !matches!(ext, "log" | "odl" | "aodl") {
        return false;
    }
    let Some(i) = stem.find(|c: char| c.is_ascii_digit()) else {
        return false;
    };
    let prefix = stem[..i].trim_end_matches(['-', '_']);
    matches!(
        prefix,
        "Install"
            | "Uninstall"
            | "Update"
            | "StandaloneUpdate"
            | "Install-PerUser"
            | "Install-PerMachine"
            | "Uninstall-PerUser"
            | "Uninstall-PerMachine"
    ) && stem[i..].len() >= 8
        && stem[i..]
            .bytes()
            .all(|c| c.is_ascii_digit() || matches!(c, b'.' | b'-' | b'_'))
}

fn setup_leftover(root: &Path) -> Result<Option<Object>, String> {
    let setup = root.join("setup");
    let logs = setup.join("logs");
    if !logs.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    safe(&logs)?;
    let entries = |p: &Path| -> Result<Vec<PathBuf>, String> {
        fs::read_dir(p)
            .and_then(|d| d.map(|e| e.map(|v| v.path())).collect())
            .map_err(|e| e.to_string())
    };
    let mut target = setup.clone();
    let mut state = stamp(&setup, &CANCEL)?;
    let mut marker = false;
    for path in entries(&logs)? {
        let name = path.file_name().unwrap().to_string_lossy();
        if !path.is_file() || !setup_log(&name) {
            return Ok(None);
        }
        marker |= name.starts_with("Uninstall");
    }
    if !marker
        || entries(&setup)?
            .iter()
            .any(|p| *p != logs && (*p != setup.join("ECSConfig.json") || !p.is_file()))
    {
        return Ok(None);
    }
    // Only include the enclosing directory when nothing else lives there.
    let empty = root.join("logs");
    if entries(root)?.iter().all(|p| {
        *p == setup || (*p == empty && safe(p).is_ok() && entries(p).is_ok_and(|v| v.is_empty()))
    }) {
        let tree = stamp(root, &CANCEL)?;
        if stamp(&setup, &CANCEL)? != state
            || entries(root)?
                .iter()
                .any(|p| *p != setup && (*p != empty || !entries(p).is_ok_and(|v| v.is_empty())))
        {
            return Err("OneDrive changed".into());
        }
        target = root.to_owned();
        state = tree;
    }
    Ok(Some(Object::Path(target, state)))
}

fn installer_counter(root: &Path) -> Result<Option<Object>, String> {
    let setup = root.join("setup");
    let ini = setup.join("refcount.ini");
    if !ini.try_exists().map_err(|e| e.to_string())? {
        return Ok(None);
    }
    safe(&ini)?;
    let only = |dir: &Path, expected: &Path| -> Result<bool, String> {
        let mut entries = fs::read_dir(dir).map_err(|e| e.to_string())?;
        Ok(matches!(entries.next(),Some(Ok(e)) if e.path()==expected) && entries.next().is_none())
    };
    if !ini.is_file() || !only(root, &setup)? || !only(&setup, &ini)? {
        return Ok(None);
    }
    let state = stamp(root, &CANCEL)?;
    if state.bytes > 64
        || !only(root, &setup)?
        || !only(&setup, &ini)?
        || !fs::read_to_string(&ini)
            .map_err(|e| e.to_string())?
            .lines()
            .eq(["[installer]", "refcount=0"])
    {
        return Ok(None);
    }
    Ok(Some(Object::Path(root.to_owned(), state)))
}

fn check_onedrive(images: &[PathBuf]) -> Result<(), String> {
    if sys::other_account()
        || debloat::onedrive_installed()
        || images.iter().any(|p| p.try_exists().unwrap_or(true))
        || sys::process_names().iter().any(|n| {
            n.eq_ignore_ascii_case("OneDrive.exe") || n.eq_ignore_ascii_case("OneDriveSetup.exe")
        })
    {
        return Err(l(
            "Проверь, что OneDrive удалён",
            "Check that OneDrive is uninstalled",
        )
        .into());
    }
    Ok(())
}

fn onedrive_objects(images: &[PathBuf]) -> Result<Vec<Object>, String> {
    check_onedrive(images)?;
    let mut out = Vec::new();
    if let Some(obj) = setup_leftover(images[0].parent().unwrap())? {
        out.push(obj)
    }
    if extras::uninstalled()? {
        if let Some(obj) = installer_counter(&base("ProgramData")?.join("Microsoft OneDrive"))? {
            out.push(obj)
        }
    }
    let owned = |path: &Path| {
        images
            .iter()
            .any(|p| p.as_os_str().eq_ignore_ascii_case(path.as_os_str()))
    };
    if let Some(k) = Key::open(Hive::Hkcu, RUN, false)? {
        if let Some(Value::Sz(raw)) = k.exact("OneDrive")? {
            if autoruns::split_command(&raw).is_some_and(|(p, args)| {
                owned(&p)
                    && (args.trim().is_empty() || args.trim().eq_ignore_ascii_case("/background"))
            }) {
                out.push(Object::Registry {
                    hive: Hive::Hkcu,
                    key: RUN.into(),
                    values: vec![("OneDrive".into(), Value::Sz(raw))],
                    leaf: false,
                });
            }
        }
    }
    let link = base("APPDATA")?.join(r"Microsoft\Windows\Start Menu\Programs\OneDrive.lnk");
    if link.try_exists().map_err(|e| e.to_string())? {
        let st = stamp(&link, &CANCEL)?;
        if st.bytes <= 1024 * 1024
            && link.is_file()
            && autoruns::lnk_target(&link).is_some_and(|p| owned(&p))
        {
            out.push(Object::Path(link, st));
        }
    }
    // Keep the uninstall marker until every file and child key has been processed.
    extras::onedrive(images, &mut out)?;
    Ok(out)
}

fn images() -> Result<[PathBuf; 3], String> {
    Ok([
        base("LOCALAPPDATA")?.join(r"Microsoft\OneDrive\OneDrive.exe"),
        base("ProgramFiles")?.join(r"Microsoft OneDrive\OneDrive.exe"),
        base("ProgramFiles(x86)")?.join(r"Microsoft OneDrive\OneDrive.exe"),
    ])
}

pub(crate) fn has_onedrive_remnants() -> Result<bool, String> {
    images()
        .and_then(|paths| onedrive_objects(&paths))
        .map(|v| !v.is_empty())
}

pub(crate) fn clean_onedrive() -> Result<String, String> {
    let paths = images()?;
    for obj in onedrive_objects(&paths)? {
        if !onedrive_objects(&paths)?.contains(&obj) {
            return Err("OneDrive changed".into());
        }
        if matches!(&obj,Object::Path(p,_) if p.ends_with("desktop.ini")) {
            extras::remove_and_prune(&obj)?;
        } else {
            delete_permanently(&obj, &CANCEL)?;
        }
    }
    if paths[0]
        .parent()
        .unwrap()
        .try_exists()
        .map_err(|e| e.to_string())?
    {
        return Ok(l(
            "OneDrive: неподтверждённые данные сохранены",
            "OneDrive: unverified data retained",
        )
        .into());
    }
    Ok(String::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_identity_requires_exact_family_and_app() {
        let p = "Test.App_8wekyb3d8bbwe";
        assert!(own_notification(p, "Test.App_8wekyb3d8bbwe!App"));
        for id in [
            "Test.App_8wekyb3d8bbwe2!App",
            "Test.App_other!App",
            "Test.App_8wekyb3d8bbwe!",
            r"Test.App_8wekyb3d8bbwe!App\Other",
        ] {
            assert!(!own_notification(p, id));
        }
    }

    #[test]
    fn permanent_key_removal_and_late_value_protection() {
        let key = format!(r"Software\FerroTuneTests-{}-Background", std::process::id());
        let hive = Hive::Hkcu;
        assert!(Key::open(hive, &key, false).unwrap().is_none());
        drop(Key::create(hive, &key).unwrap());
        let obj = Object::Registry {
            hive,
            key: key.clone(),
            values: vec![],
            leaf: true,
        };
        erase(&obj, &CANCEL).unwrap();
        assert!(Key::open(hive, &key, false).unwrap().is_none());
        let k = Key::create(hive, &key).unwrap();
        k.set("Other", &Value::Dword(1)).unwrap();
        assert!(erase(&obj, &CANCEL).is_err());
        assert_eq!(k.exact("Other").unwrap(), Some(Value::Dword(1)));
        k.delete_value("Other").unwrap();
        drop(k);
        crate::reg::delete_key_if_empty(hive, &key).unwrap();
    }

    #[test]
    fn locked_file_reports_failure_then_deletes_without_backup() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("Ferro-locked-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("OneDrive.lnk");
        fs::write(&path, b"test").unwrap();
        let obj = Object::Path(path.clone(), stamp(&path, &CANCEL).unwrap());
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        assert!(erase(&obj, &CANCEL).is_err());
        drop(lock);
        assert_eq!(fs::read(&path).unwrap(), b"test");
        erase(&obj, &CANCEL).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn shared_onedrive_counter_requires_zero_and_no_other_data() {
        let dir = std::env::temp_dir().join(format!("Ferro-counter-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("setup")).unwrap();
        let ini = dir.join(r"setup\refcount.ini");
        fs::write(&ini, b"[installer]\r\nrefcount=1\r\n").unwrap();
        assert!(installer_counter(&dir).unwrap().is_none());
        fs::write(&ini, b"[installer]\r\nrefcount=0\r\n").unwrap();
        assert!(installer_counter(&dir).unwrap().is_some());
        fs::write(dir.join("unrelated.bin"), b"").unwrap();
        assert!(installer_counter(&dir).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn redirected_cache_is_never_deleted() {
        let dir = std::env::temp_dir().join(format!("Ferro-Junction-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let other = dir.join("Other");
        let root = dir.join("App");
        let link = root.join("LocalCache");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&other).unwrap();
        fs::write(other.join("private.txt"), b"mine").unwrap();
        debloat::powershell(&format!(
            "$ErrorActionPreference='Stop'; New-Item -ItemType Junction -Path '{}' -Target '{}' | Out-Null",
            link.display().to_string().replace('\'',"''"),other.display().to_string().replace('\'',"''")
        )).unwrap();
        assert!(sandbox("FerroTune.Test", &root)
            .unwrap_err()
            .contains("Reparse point"));
        fs::remove_dir(&link).unwrap();
        assert_eq!(fs::read(other.join("private.txt")).unwrap(), b"mine");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn xbox_logs_and_preferences_do_not_impersonate_documents() {
        let dir = std::env::temp_dir().join(format!(
            "Ferro-AppState-{:?}",
            windows::core::GUID::new().unwrap()
        ));
        for (name, file) in [
            (
                "Microsoft.GamingApp",
                r"LocalState\DiagOutputDir\XboxAppServices\ftc_log.txt",
            ),
            (
                "Microsoft.XboxGamingOverlay",
                r"LocalState\profileDataSettings.txt",
            ),
            ("Microsoft.Xbox.TCUI", r"RoamingState\Logs\Service.TXT"),
            ("Microsoft.MinecraftUWP", r"LocalState\logs\debug.log"),
            (
                "Microsoft.WindowsNotepad",
                r"LocalState\Settings\settings.json",
            ),
        ] {
            let root = dir.join(name);
            let log = root.join(file);
            fs::create_dir_all(log.parent().unwrap()).unwrap();
            fs::write(&log, b"test").unwrap();
            assert_eq!(check_data(name, &root), Ok(true), "{file}");
            let obj = sandbox(name, &root).unwrap();
            let note = root.join(r"LocalState\Documents\settings.txt");
            fs::create_dir_all(note.parent().unwrap()).unwrap();
            fs::write(&note, b"personal").unwrap();
            assert!(check_data(name, &root).is_err());
            assert!(sandbox(name, &root).is_err());
            assert!(erase(&obj, &CANCEL).is_err());
            assert_eq!(fs::read(note).unwrap(), b"personal");
        }
        assert!(!service_state(
            "Other.App",
            Path::new("profileDataSettings.txt")
        ));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saves_notes_and_unknown_leftovers_survive() {
        let dir = std::env::temp_dir().join(format!(
            "Ferro-Saves-{:?}",
            windows::core::GUID::new().unwrap()
        ));
        for (name, file) in [
            (
                "Microsoft.GamingApp",
                r"SystemAppData\wgs\account\slot\config.txt",
            ),
            ("Microsoft.GamingApp", r"LocalState\logs\progress.sav"),
            ("Microsoft.XboxGamingOverlay", r"RoamingState\notes.md"),
            (
                "Microsoft.MinecraftUWP",
                r"LocalCache\Local\games\world\log.txt",
            ),
            ("Microsoft.MicrosoftStickyNotes", r"LocalState\plum.sqlite"),
            (
                "Microsoft.WindowsNotepad",
                r"LocalState\TabState\unsaved.bin",
            ),
        ] {
            let p = dir.join(file);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, b"data").unwrap();
            assert!(check_data(name, &dir).is_err(), "{file}");
            assert!(sandbox(name, &dir).is_err());
            fs::remove_file(p).unwrap();
        }
        fs::write(dir.join(r"LocalState\unknown.bin"), b"data").unwrap();
        assert_eq!(check_data("Microsoft.GamingApp", &dir), Ok(false));
        assert!(sandbox("Microsoft.GamingApp", &dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn appx_deletion_is_scoped_and_leaves_no_backup() {
        for bad in [
            r"..\App_123456789abcd",
            "App_test",
            "App_123456789abcd:alt",
            "A'pp_123456789abcd",
            "App_*",
            "a_b_123456789abcd",
        ] {
            assert!(package_name(bad).is_err());
        }
        let family = "FerroTune.Test_8wekyb3d8bbwe";
        assert_eq!(package_name(family).unwrap(), "FerroTune.Test");
        absent(family).unwrap();
        let dir = std::env::temp_dir().join(format!("Ferro-Appx-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let root = dir.join(family);
        fs::create_dir_all(root.join("LocalState")).unwrap();
        let unrelated = dir.join("FerroTune.Test_otherpublisher");
        fs::write(&unrelated, b"other").unwrap();
        fs::write(root.join("personal.txt"), b"protect").unwrap();
        assert!(sandbox("FerroTune.Test", &root).is_err());
        fs::remove_file(root.join("personal.txt")).unwrap();
        let before = sandbox("FerroTune.Test", &root).unwrap();
        fs::write(root.join(r"LocalState\test.bin"), b"test").unwrap();
        assert!(erase(&before, &CANCEL).is_err());
        assert!(sandbox("FerroTune.Test", &root).is_err());
        assert!(check_data("Microsoft.MinecraftUWP", &root).is_err());
        assert!(check_data("Microsoft.MicrosoftStickyNotes", &root).is_err());
        fs::create_dir(root.join("TempState")).unwrap();
        fs::rename(
            root.join(r"LocalState\test.bin"),
            root.join(r"TempState\test.bin"),
        )
        .unwrap();
        let item = sandbox("FerroTune.Test", &root).unwrap();
        assert!(erase(&item, &AtomicBool::new(true)).is_err());
        assert!(root.exists());
        erase(&item, &CANCEL).unwrap();
        assert!(!root.exists() && unrelated.exists());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(fs::read(&unrelated).unwrap(), b"other");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn onedrive_requires_uninstall_evidence_and_preserves_unknown_files() {
        let dir = std::env::temp_dir().join(format!("Ferro-OD-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let root = dir.join("OneDrive");
        let logs = root.join(r"setup\logs");
        fs::create_dir_all(&logs).unwrap();
        fs::create_dir(root.join("logs")).unwrap();
        fs::write(logs.join("Install_2026-03-05_100000.log"), b"log").unwrap();
        assert!(setup_leftover(&root).unwrap().is_none());
        fs::write(
            logs.join("Uninstall-PerMachine-2026-03-05.0840.1212.1.odl"),
            b"log",
        )
        .unwrap();
        let obj = setup_leftover(&root).unwrap().unwrap();
        assert!(matches!(&obj,Object::Path(p,_) if p==&root));
        fs::write(root.join("personal.txt"), b"mine").unwrap();
        assert!(erase(&obj, &CANCEL).is_err());
        let setup = setup_leftover(&root).unwrap().unwrap();
        erase(&setup, &CANCEL).unwrap();
        assert_eq!(fs::read(root.join("personal.txt")).unwrap(), b"mine");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
        assert!(!logs.exists());
        fs::create_dir_all(&logs).unwrap();
        fs::write(logs.join("Uninstall_2026-03-05_100000.log"), b"log").unwrap();
        fs::write(logs.join("Uninstall_2026-private.log"), b"mine").unwrap();
        assert!(setup_leftover(&root).unwrap().is_none());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[ignore = "read-only local inspection"]
    fn inspect_remnants_only() {
        let paths = images().unwrap();
        let drive = onedrive_objects(&paths).unwrap();
        println!("OneDrive candidates: {}", drive.len());
        let rows = debloat::installed().unwrap();
        for f in &rows {
            for family in &f.families {
                package_name(family).unwrap();
            }
        }
        let mut issues = Vec::new();
        let apps = leftovers(&debloat::removed(&rows), &mut issues);
        for obj in drive.iter().chain(apps.iter().map(|a| &a.object)) {
            match obj {
                Object::Path(path, st) => println!("{} ({} bytes)", path.display(), st.bytes),
                Object::Registry { key, values, .. } => println!("{key} ({} values)", values.len()),
            }
        }
        println!(
            "{} listed groups, {} remnants, {issues:?}",
            rows.len(),
            apps.len()
        );
    }
}
