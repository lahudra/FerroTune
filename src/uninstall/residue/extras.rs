//! Known caches outside Appx sandboxes. Only run for confirmed removals.
use super::*;
use std::io::Read;

const OD: &str = r"Software\Microsoft\OneDrive";
const XBOX_LIVE: &str = r"Software\Microsoft\XboxLive";
const GAME_BAR: &str = r"Software\Microsoft\GameBar";

fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    safe(dir)?;
    fs::read_dir(dir)
        .and_then(|d| d.map(|e| e.map(|v| v.path())).collect())
        .map_err(|e| e.to_string())
}

fn only(dir: &Path, expected: &Path) -> Result<bool, String> {
    Ok(files(dir)? == [expected])
}

fn exists(p: &Path) -> Result<bool, String> {
    p.try_exists().map_err(|e| e.to_string())
}

// Check the structure before stamping. Never crawl an arbitrary sync folder.
fn shell_icon(dir: &Path, images: &[PathBuf]) -> Result<Option<Object>, String> {
    let ini = dir.join("desktop.ini");
    if !exists(&ini)? || !only(dir, &ini)? {
        return Ok(None);
    }
    let state = stamp(&ini, &CANCEL)?;
    if !ini.is_file() || state.bytes > 2048 {
        return Ok(None);
    }
    let data = fs::read(&ini).map_err(|e| e.to_string())?;
    let matches = images.iter().any(|image| {
        let line = format!(
            "[.ShellClassInfo]\r\nIconResource={},5\r\n",
            image.display()
        );
        data.eq_ignore_ascii_case(line.as_bytes())
    });
    Ok(matches.then_some(Object::Path(ini, state)))
}

fn qml_cache(root: &Path) -> Result<Option<Object>, String> {
    let cache = root.join("cache");
    let dir = cache.join("qmlcache");
    if !exists(&dir)? {
        return Ok(None);
    }
    let target = if !only(&cache, &dir)? {
        &dir
    } else if only(root, &cache)? {
        root
    } else {
        &cache
    };
    let before = stamp(target, &CANCEL)?;
    let entries = files(&dir)?;
    if entries.is_empty() {
        return Ok(None);
    }
    for path in entries {
        let mut magic = [0; 8];
        if !path.is_file()
            || path.extension().is_none_or(|ext| ext != "qmlc")
            || !path
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Ok(None);
        }
        safe(&path)?;
        if fs::File::open(&path)
            .and_then(|mut f| f.read(&mut magic))
            .map_err(|e| e.to_string())?
            != 8
            || &magic != b"qv4cdata"
        {
            return Ok(None);
        }
    }
    if (target != dir && !only(&cache, &dir)?) || (target == root && !only(root, &cache)?) {
        return Err("OneDrive cache changed".into());
    }
    Ok(Some(Object::Path(target.to_owned(), before)))
}

fn known_keys(root: &str, allowed: &[(&str, &[&str])]) -> Result<Vec<Object>, String> {
    let mut out = Vec::new();
    // Children precede parents. apply() rechecks child absence and exact values at deletion.
    for &(suffix, names) in allowed {
        let key = format!("{root}{suffix}");
        let Some(k) = Key::open(Hive::Hkcu, &key, false)? else {
            continue;
        };
        for child in k.checked_subkeys()? {
            let sub = format!(r"{suffix}\{child}");
            if !allowed.iter().any(|(s, _)| sub == *s) {
                return Ok(Vec::new());
            }
        }
        let mut present = Vec::new();
        k.collect_names(&mut present)?;
        let mut values = Vec::new();
        for name in present {
            if !names.contains(&name.as_str()) {
                return Ok(Vec::new());
            }
            let value = k.exact(&name)?.ok_or("Key changed")?;
            values.push((name, value));
        }
        values.sort_by_key(|(name, _)| name == "UserInitiatedUninstall");
        out.push(Object::Registry {
            hive: Hive::Hkcu,
            key,
            values,
            leaf: true,
        });
    }
    Ok(out)
}

const OD_SETTINGS: &[(&str, &[&str])] = &[
    (r"\Accounts", &["LastUpdate"]),
    (r"\Installer\BITS", &[]),
    (r"\Installer", &[]),
    (r"\QoS", &["UMID", "UUID"]),
    (
        "",
        &[
            "EnableDownlevelInstallOnBluePlus",
            "EnableTHDFFeatures",
            "MultiAccountRegMigrationComplete",
            "DownloadURSFromOneDriveLauncherSafe",
            "LastRunKeyDisabledTime",
            "SCOOBEOptIn",
            "CrashCountLimitToDelayInitializationForTelemetry",
            "CrashLoopDelayMsToSendTelemetry",
            "ExpressSignInUnrecoverableFailureTimestamp",
            "CommonStringUtilUseUnicodeStr",
            "NucleusUpdateRingConfigTimestamp",
            "PreSignInSettingsConfigTimestamp",
            "UpdateRingSettingsLastSuccess",
            "FileSyncShellKillSwitchFlag",
            "FileCoAuthTelemetryRampStatus",
            "FileCoAuthFeatureRampStatusFlags",
            "DeviceIdChangeTrackWinV2",
            "MachineGuidCollection",
            "HostNameCollection",
            "UserNameCollection",
            "UserDomainCollection",
            "SilentBusinessConfigByDefaultRamp",
            "ClientConfigTelemetryTimeStamp",
            "OOBERedirection",
            "AutoStartEnabled",
            "LastRunKeyEnabledTime",
            "EmailHRDHostname",
            "UpdateXMLRescanTime",
            "ECSDownloadEnabledSafe",
            "InstallerType",
            "ReuseLogger.OneDrive.Sync.Service.exe",
            "NucleusECSConfigTimestamp",
            "StandaloneUpdaterSafeMode",
            "LastOneDriveLauncherRunTime",
            "UserInitiatedUninstall",
            "EnablePerMachineARPCheck",
        ],
    ),
];

pub(super) fn uninstalled() -> Result<bool, String> {
    let Some(k) = Key::open(Hive::Hkcu, OD, false)? else {
        return Ok(false);
    };
    Ok(k.exact("UserInitiatedUninstall")? == Some(Value::Dword(1)))
}

pub(super) fn onedrive(images: &[PathBuf], out: &mut Vec<Object>) -> Result<(), String> {
    if !uninstalled()? {
        return Ok(());
    }
    out.extend(qml_cache(&base("LOCALAPPDATA")?.join("OneDrive"))?);
    let settings = known_keys(OD, OD_SETTINGS)?;
    if !settings.is_empty() {
        out.extend(shell_icon(&base("USERPROFILE")?.join("OneDrive"), images)?);
        out.extend(settings);
    }
    Ok(())
}

const XBOX: &[&str] = &[
    "Microsoft.XboxApp",
    "Microsoft.GamingApp",
    "Microsoft.GamingServices",
    "Microsoft.XboxGamingOverlay",
    "Microsoft.XboxGameOverlay",
    "Microsoft.XboxIdentityProvider",
    "Microsoft.XboxSpeechToTextOverlay",
    "Microsoft.Xbox.TCUI",
];

fn owned(history: &[String], name: &str) -> bool {
    let family = format!("{name}_8wekyb3d8bbwe");
    history.iter().any(|f| f.eq_ignore_ascii_case(&family))
}

fn xbox_idle() -> Result<bool, String> {
    use crate::svc::{inspect, Start};
    for name in XBOX {
        if present(&format!("{name}_8wekyb3d8bbwe"))? {
            return Ok(false);
        }
    }
    for name in [
        "XblAuthManager",
        "XblGameSave",
        "GamingServices",
        "GamingServicesNet",
    ] {
        if let Some((start, state)) = inspect(name)? {
            if start != Start::Disabled
                || state != windows_sys::Win32::System::Services::SERVICE_STOPPED
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

// Game Mode and Game DVR are independent Windows settings, even on a PC without Game Bar.
fn flags(key: &str, names: &[&str]) -> Result<Option<Object>, String> {
    let Some(k) = Key::open(Hive::Hkcu, key, false)? else {
        return Ok(None);
    };
    let mut present = Vec::new();
    k.collect_names(&mut present)?;
    let mut values = Vec::new();
    for &name in names {
        if let Some(v @ Value::Dword(0 | 1)) = k.exact(name)? {
            values.push((name.to_string(), v));
        }
    }
    let leaf = values.len() == present.len() && k.checked_subkeys()?.is_empty();
    Ok((!values.is_empty()).then(|| Object::Registry {
        hive: Hive::Hkcu,
        key: key.into(),
        values,
        leaf,
    }))
}

fn xbox_cache(local: &Path, shared: &Path) -> Result<Vec<Object>, String> {
    let mut out = Vec::new();
    let auth = local.join("AuthStateCache.dat");
    if exists(&auth)? && auth.is_file() {
        out.push(Object::Path(auth.clone(), stamp(&auth, &CANCEL)?));
    }
    // Never remove machine-wide cache contents, even if this user uninstalled Xbox.
    let empty = shared.join("NSALCache");
    if exists(&empty)? && files(&empty)?.is_empty() {
        let state = stamp(&empty, &CANCEL)?;
        if files(&empty)?.is_empty() {
            out.push(Object::Path(empty, state));
        }
    }
    Ok(out)
}

// Only offered by the explicit leftovers checkbox. The controller shortcuts are preferences.
pub(super) fn xbox(history: &[String]) -> Result<Vec<Object>, String> {
    let live =
        owned(history, "Microsoft.XboxIdentityProvider") || owned(history, "Microsoft.GamingApp");
    let bar = owned(history, "Microsoft.XboxGamingOverlay");
    if !(live || bar) || !xbox_idle()? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    if live {
        out.extend(xbox_cache(
            &base("LOCALAPPDATA")?.join(r"Microsoft\XboxLive"),
            &base("ProgramData")?.join(r"Microsoft\XboxLive"),
        )?);
        out.extend(flags(XBOX_LIVE, &["HasFiredSignInEvent"])?);
    }
    if bar {
        out.extend(flags(
            GAME_BAR,
            &["UseNexusForGameBarEnabled", "GamepadNexusChordEnabled"],
        )?);
    }
    Ok(out)
}

// Explorer marks custom icons read-only. Delete only the empty directory, never change its ACL.
fn remove_directory(path: &Path) -> Result<(), String> {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::*;
    safe(path)?;
    let dir = fs::OpenOptions::new()
        .access_mode(DELETE | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| e.to_string())?;
    let meta = dir.metadata().map_err(|e| e.to_string())?;
    if !meta.is_dir() || meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err("Directory changed".into());
    }
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    };
    if unsafe {
        SetFileInformationByHandle(
            dir.as_raw_handle(),
            FileDispositionInfoEx,
            std::ptr::from_ref(&info).cast(),
            std::mem::size_of_val(&info) as u32,
        )
    } == 0
    {
        return Err(std::io::Error::last_os_error().to_string());
    }
    drop(dir);
    if exists(path)? {
        return Err("Directory still present".into());
    }
    Ok(())
}

fn remove_empty(parent: &Path) -> Result<(), String> {
    logged_delete(parent.display().to_string(), || remove_directory(parent))
}

pub(super) fn remove_and_prune(obj: &Object) -> Result<(), String> {
    let Object::Path(path, _) = obj else {
        return delete_permanently(obj, &CANCEL);
    };
    if path.ends_with("NSALCache") {
        remove_empty(path)?;
    } else {
        delete_permanently(obj, &CANCEL)?;
    }
    if let Some(parent) = path.parent() {
        if files(parent)?.is_empty() {
            remove_empty(parent)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "FerroTune-{:?}",
            windows::core::GUID::new().unwrap()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn qml_cache_needs_both_signature_and_exact_layout() {
        let root = temp();
        let dir = root.join(r"cache\qmlcache");
        fs::create_dir_all(&dir).unwrap();
        let item = dir.join(format!("{}.qmlc", "a".repeat(40)));
        fs::write(&item, b"personal").unwrap();
        assert!(qml_cache(&root).unwrap().is_none());
        fs::write(&item, b"qv4cdata...").unwrap();
        let initial = qml_cache(&root).unwrap().unwrap();
        assert!(matches!(&initial,Object::Path(p,_) if p==&root));
        let note = dir.join("note.txt");
        fs::write(&note, b"mine").unwrap();
        assert!(erase(&initial, &CANCEL).is_err());
        assert!(qml_cache(&root).unwrap().is_none());
        fs::rename(&note, root.join("note.txt")).unwrap();
        let target = qml_cache(&root).unwrap().unwrap();
        erase(&target, &CANCEL).unwrap();
        assert!(qml_cache(&root).unwrap().is_none());
        assert_eq!(fs::read(root.join("note.txt")).unwrap(), b"mine");
        fs::remove_file(root.join("note.txt")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn shell_folder_requires_only_the_original_icon() {
        let dir = temp();
        let ini = dir.join("desktop.ini");
        let images = [dir.join(r"AppData\Local\Microsoft\OneDrive\OneDrive.exe")];
        fs::write(&ini, "[.ShellClassInfo]\r\nIconResource=Other.exe,5\r\n").unwrap();
        assert!(shell_icon(&dir, &images).unwrap().is_none());
        fs::write(
            &ini,
            format!(
                "[.ShellClassInfo]\r\nIconResource={},5\r\n",
                images[0].display()
            ),
        )
        .unwrap();
        let obj = shell_icon(&dir, &images).unwrap().unwrap();
        let note = dir.join("keep.docx");
        fs::write(&note, "user").unwrap();
        assert!(shell_icon(&dir, &images).unwrap().is_none());
        assert!(remove_directory(&dir).is_err());
        assert!(remove_directory(&note).is_err());
        assert_eq!(fs::read(&note).unwrap(), b"user");
        fs::remove_file(note).unwrap();
        erase(&obj, &CANCEL).unwrap();
        assert!(shell_icon(&dir, &images).unwrap().is_none());
        let mut attr = fs::metadata(&dir).unwrap().permissions();
        attr.set_readonly(true);
        fs::set_permissions(&dir, attr).unwrap();
        remove_directory(&dir).unwrap();
        assert!(!dir.exists());
    }

    #[test]
    fn xbox_never_takes_other_games_or_shared_data() {
        let local = temp();
        let shared = temp();
        let cache = shared.join("NSALCache");
        fs::create_dir(&cache).unwrap();
        let auth = local.join("AuthStateCache.dat");
        let game = local.join("progress.sav");
        fs::write(&game, b"save").unwrap();
        fs::write(&auth, b"test").unwrap();
        assert_eq!(xbox_cache(&local, &shared).unwrap().len(), 2);
        fs::write(cache.join("other"), b"data").unwrap();
        let objects = xbox_cache(&local, &shared).unwrap();
        assert_eq!(objects.len(), 1);
        erase(&objects[0], &CANCEL).unwrap();
        assert!(xbox_cache(&local, &shared).unwrap().is_empty());
        assert_eq!(fs::read(&game).unwrap(), b"save");
        assert_eq!(fs::read(cache.join("other")).unwrap(), b"data");
        assert!(!owned(
            &["Microsoft.XboxGamingOverlay_other20260000".into()],
            "Microsoft.XboxGamingOverlay"
        ));
        assert!(XBOX
            .iter()
            .all(|name| debloat::family_app(&format!("{name}_8wekyb3d8bbwe")).is_some()));
        fs::remove_file(cache.join("other")).unwrap();
        fs::remove_file(game).unwrap();
        fs::remove_dir(cache).unwrap();
        fs::remove_dir(shared).unwrap();
        fs::remove_dir(local).unwrap();
    }

    #[test]
    fn xbox_settings_preserve_game_mode_and_reject_late_edits() {
        let name = format!(
            r"Software\FerroTuneTest-{:?}",
            windows::core::GUID::new().unwrap()
        );
        let k = Key::create(Hive::Hkcu, &name).unwrap();
        let flags_to_remove = ["UseNexusForGameBarEnabled", "GamepadNexusChordEnabled"];
        for n in flags_to_remove {
            k.set(n, &Value::Dword(0)).unwrap();
        }
        k.set("AutoGameModeEnabled", &Value::Dword(1)).unwrap();
        let old = flags(&name, &flags_to_remove).unwrap().unwrap();
        k.set(flags_to_remove[1], &Value::Dword(1)).unwrap();
        assert!(erase(&old, &CANCEL).is_err());
        assert_eq!(k.exact(flags_to_remove[0]).unwrap(), Some(Value::Dword(0)));
        erase(&flags(&name, &flags_to_remove).unwrap().unwrap(), &CANCEL).unwrap();
        assert!(flags(&name, &flags_to_remove).unwrap().is_none());
        assert_eq!(
            k.exact("AutoGameModeEnabled").unwrap(),
            Some(Value::Dword(1))
        );
        k.delete_value("AutoGameModeEnabled").unwrap();
        drop(k);
        crate::reg::delete_key_if_empty(Hive::Hkcu, &name).unwrap();
    }

    #[test]
    fn onedrive_registry_detects_accounts_and_cleans_bottom_up() {
        let name = format!(
            r"Software\FerroTuneTest-{:?}",
            windows::core::GUID::new().unwrap()
        );
        let k = Key::create(Hive::Hkcu, &name).unwrap();
        k.set("UserInitiatedUninstall", &Value::Dword(1)).unwrap();
        for (suffix, _) in OD_SETTINGS {
            drop(Key::create(Hive::Hkcu, &format!("{name}{suffix}")).unwrap());
        }
        let live = format!(r"{name}\Accounts\Personal");
        drop(Key::create(Hive::Hkcu, &live).unwrap());
        assert!(known_keys(&name, OD_SETTINGS).unwrap().is_empty());
        crate::reg::delete_key_if_empty(Hive::Hkcu, &live).unwrap();
        k.set("Unknown", &Value::Sz("protect".into())).unwrap();
        assert!(known_keys(&name, OD_SETTINGS).unwrap().is_empty());
        k.delete_value("Unknown").unwrap();
        drop(k);
        let objects = known_keys(&name, OD_SETTINGS).unwrap();
        assert_eq!(objects.len(), 5);
        for obj in objects {
            assert!(known_keys(&name, OD_SETTINGS).unwrap().contains(&obj));
            erase(&obj, &CANCEL).unwrap();
        }
        assert!(known_keys(&name, OD_SETTINGS).unwrap().is_empty());
        assert!(Key::open(Hive::Hkcu, &name, false).unwrap().is_none());
    }
}
