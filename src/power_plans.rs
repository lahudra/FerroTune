//! Built-in plans use stable IDs. User schemes are identified by GUID, never by display name.
use super::{guid, l, prepare_ferrotune, run, tool, PLAN};
use crate::{
    reg::{self, Hive, Value},
    AppWindow, PowerRow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{fs, io::Write, path::Path};

const HISTORY: &str = "PowerPlanSwitch";
const PLANS: [(&str, &str, &[u8]); 6] = [
    (PLAN, "FerroTune", &[]),
    (
        "fe770e11-7ab0-4c1d-9e5a-0fe2707e0002",
        "FerroTune Performance",
        include_bytes!("../assets/plans/FerroTune Performance.pow"),
    ),
    (
        "fe770e11-7ab0-4c1d-9e5a-0fe2707e0003",
        "FerroTune 2026 AMD",
        include_bytes!("../assets/plans/FerroTune 2026 AMD.pow"),
    ),
    (
        "fe770e11-7ab0-4c1d-9e5a-0fe2707e0004",
        "FerroTune 2026 Intel",
        include_bytes!("../assets/plans/FerroTune 2026 Intel.pow"),
    ),
    (
        "fe770e11-7ab0-4c1d-9e5a-0fe2707e0005",
        "FerroTune 2026",
        include_bytes!("../assets/plans/FerroTune 2026.pow"),
    ),
    (
        "fe770e11-7ab0-4c1d-9e5a-0fe2707e0006",
        "FerroTune Balanced Performance",
        include_bytes!("../assets/plans/FerroTune Balanced Performance.pow"),
    ),
];

use std::ptr::{null, null_mut};
use windows_sys::{
    core::GUID,
    Win32::{System::Power::*, UI::Controls::Dialogs::*},
};

fn id_text(id: GUID) -> String {
    format!(
        "{:?}",
        windows::core::GUID::from_values(id.data1, id.data2, id.data3, id.data4)
    )
    .to_ascii_lowercase()
}
pub(super) fn active_scheme() -> Option<String> {
    let mut ptr = null_mut();
    unsafe {
        if PowerGetActiveScheme(null_mut(), &mut ptr) != 0 || ptr.is_null() {
            return None;
        }
        let id = *ptr;
        windows_sys::Win32::Foundation::LocalFree(ptr.cast());
        Some(id_text(id))
    }
}
pub(super) fn enumerate() -> Result<Vec<(String, String)>, String> {
    let mut list = vec![];
    for index in 0.. {
        let mut id = GUID::from_u128(0);
        let mut size = std::mem::size_of::<GUID>() as u32;
        let code = unsafe {
            PowerEnumerate(
                null_mut(),
                null(),
                null(),
                ACCESS_SCHEME,
                index,
                (&mut id as *mut GUID).cast(),
                &mut size,
            )
        };
        if code == 259 {
            break;
        }
        if code != 0 {
            return Err(format!("PowerEnumerate: {code}"));
        }
        let mut name = [0u16; 1024];
        size = std::mem::size_of_val(&name) as u32;
        let code = unsafe {
            PowerReadFriendlyName(
                null_mut(),
                &id,
                null(),
                null(),
                name.as_mut_ptr().cast(),
                &mut size,
            )
        };
        let key = id_text(id);
        list.push((
            key.clone(),
            if code == 0 {
                crate::sys::from_wide(&name)
            } else {
                key
            },
        ));
    }
    Ok(list)
}

fn custom(id: &str) -> bool {
    !PLANS.iter().any(|p| p.0 == id)
        && !matches!(
            id,
            super::BALANCED
                | "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c"
                | "a1841308-3541-4fab-bc81-f71556f20b4a"
                | "e9a42b02-d5df-448d-aa00-03f14749eb61"
        )
}

fn export(id: &str, path: &std::path::Path) -> Result<(), String> {
    if path.try_exists().map_err(|e| e.to_string())? {
        return Err(l("Выбери новое имя файла", "Choose a new file name").into());
    }
    run(tool("powercfg.exe").arg("/export").arg(path).arg(id))?;
    if fs::metadata(path).map_err(|e| e.to_string())?.len() < 4096 {
        return Err("Incomplete .pow".into());
    }
    Ok(())
}
fn choose_file(save: bool) -> Result<Option<std::path::PathBuf>, String> {
    use std::os::windows::ffi::OsStringExt;
    let mut path = vec![0u16; 32768];
    let filter = crate::sys::wide("Power plan (*.pow)\0*.pow\0");
    let ext = crate::sys::wide("pow");
    let mut d: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    d.lStructSize = std::mem::size_of_val(&d) as u32;
    d.lpstrFilter = filter.as_ptr();
    d.lpstrDefExt = ext.as_ptr();
    d.lpstrFile = path.as_mut_ptr();
    d.nMaxFile = path.len() as u32;
    d.Flags = OFN_EXPLORER
        | OFN_PATHMUSTEXIST
        | OFN_NOCHANGEDIR
        | OFN_HIDEREADONLY
        | if save {
            OFN_NOTESTFILECREATE
        } else {
            OFN_FILEMUSTEXIST
        };
    let ok = unsafe {
        if save {
            GetSaveFileNameW(&mut d)
        } else {
            GetOpenFileNameW(&mut d)
        }
    };
    if ok == 0 {
        let code = unsafe { CommDlgExtendedError() };
        return if code == 0 {
            Ok(None)
        } else {
            Err(format!("File dialog: {code}"))
        };
    }
    let n = path.iter().position(|&c| c == 0).ok_or("Invalid path")?;
    let path = std::path::PathBuf::from(std::ffi::OsString::from_wide(&path[..n]));
    if !path
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case("pow"))
    {
        return Err("Expected .pow".into());
    }
    Ok(Some(path))
}

const SLEEP: &str = "238c9fa8-0aad-41ed-83f4-97be242c8f20";
const DISPLAY: &str = "7516b95f-f776-4464-8c53-06167f40cc99";
const TIMERS: [(&str, &str); 5] = [
    (SLEEP, "29f6c1db-86da-48c5-9fdb-f2b67b1f44da"),
    (SLEEP, "9d7815a6-7ee4-497e-8888-515a05f02364"),
    (SLEEP, "7bc4a2f9-d8fc-4469-b07b-33eb785aaca0"),
    (DISPLAY, "3c0bc021-c8a8-4e07-a973-6b14cbcb2b7e"),
    (DISPLAY, "8ec4b3a5-6868-48c2-be75-4f3044be88a7"),
];
fn timers(id: &str) -> Result<Vec<Option<u32>>, String> {
    let scheme = guid(id).ok_or("Invalid GUID")?;
    let mut values = vec![];
    for (group, key) in TIMERS {
        for read in [PowerReadACValueIndex, PowerReadDCValueIndex] {
            let mut value = 0;
            match unsafe {
                read(
                    null_mut(),
                    &scheme,
                    &guid(group).unwrap(),
                    &guid(key).unwrap(),
                    &mut value,
                )
            } {
                0 => values.push(Some(value)),
                2 | 3 | 50 | 1168 => values.push(None),
                code => return Err(format!("PowerRead {key}: {code}")),
            }
        }
    }
    Ok(values)
}
fn write_timers(id: &str, values: &[Option<u32>]) -> Result<(), String> {
    let scheme = guid(id).ok_or("Invalid GUID")?;
    let before = timers(id)?;
    if values.len() != before.len() {
        return Err("Invalid power timer count".into());
    }
    for (i, (&value, &old)) in values.iter().zip(&before).enumerate() {
        if value == old || old.is_none() {
            continue;
        }
        let Some(value) = value else { continue };
        let (group, key) = TIMERS[i / 2];
        let write = if i % 2 == 0 {
            PowerWriteACValueIndex
        } else {
            PowerWriteDCValueIndex
        };
        let code = unsafe {
            write(
                null_mut(),
                &scheme,
                &guid(group).unwrap(),
                &guid(key).unwrap(),
                value,
            )
        };
        if code != 0 {
            return Err(format!("PowerWrite {key}: {code}"));
        }
    }
    if timers(id)?
        .iter()
        .zip(values)
        .zip(&before)
        .any(|((a, b), old)| old.is_some() && b.is_some() && a != b)
    {
        return Err("Timer verification failed".into());
    }
    Ok(())
}

pub(super) fn legacy_previous() -> Result<Option<String>, String> {
    Ok(
        match reg::read_exact(Hive::Hklm, super::PREV.0, super::PREV.1)? {
            Some(Value::Sz(s)) if guid(&s).is_some() && !s.eq_ignore_ascii_case(PLAN) => {
                Some(s.to_ascii_lowercase())
            }
            _ => None,
        },
    )
}

struct Plans {
    installed: Vec<(String, String)>,
    active: String,
    history: Option<Value>,
    legacy: Option<String>,
}

impl Plans {
    fn read() -> Result<Self, String> {
        let installed = enumerate()?;
        let active = active_scheme().ok_or("PowerGetActiveScheme")?;
        if !installed.iter().any(|(id, _)| id == &active) {
            return Err(l(
                "Не удалось прочитать планы Windows",
                "Cannot read Windows plans",
            )
            .into());
        }
        let history = reg::read_exact(Hive::Hklm, super::PREV.0, HISTORY)?;
        Ok(Self {
            installed,
            active,
            history,
            legacy: legacy_previous()?,
        })
    }
    fn has(&self, id: &str) -> bool {
        self.installed.iter().any(|(key, _)| key == id)
    }
    fn previous(&self) -> Option<&str> {
        let Some(Value::MultiSz(ids)) = &self.history else {
            return None;
        };
        let [from, to] = ids.as_slice() else {
            return None;
        };
        (to == &self.active && self.has(from) && from != to).then_some(from)
    }
    fn removable(&self, id: &str) -> bool {
        custom(id)
            && id != self.active
            && self.previous() != Some(id)
            && self.legacy.as_deref() != Some(id)
    }
    fn rows(&self, laptop: bool) -> Vec<PowerRow> {
        let row = |id: &str, name: &str| PowerRow {
            guid: id.into(),
            name: name.into(),
            active: id == self.active,
            installed: self.has(id),
            custom: custom(id),
            removable: self.removable(id),
            bundled: PLANS.iter().any(|p| p.0 == id),
            available: id != PLAN || !laptop || self.has(id),
        };
        let mut rows: Vec<_> = PLANS.iter().map(|(id, name, _)| row(id, name)).collect();
        for (id, name) in &self.installed {
            if !PLANS.iter().any(|(known, _, _)| id == known) {
                rows.push(row(id, name))
            }
        }
        rows
    }
    fn manage(&self, action: &str, laptop: bool) -> Result<(), String> {
        if action == "import" {
            let Some(path) = choose_file(false)? else {
                return Ok(());
            };
            if active_scheme().as_deref() != Some(&self.active) {
                return Err(l("Активная схема изменилась", "Active plan changed").into());
            }
            let file = fs::File::open(path).map_err(|e| e.to_string())?;
            use std::io::Read;
            let mut data = Vec::new();
            file.take(16 * 1024 * 1024 + 1)
                .read_to_end(&mut data)
                .map_err(|e| e.to_string())?;
            if data.len() > 16 * 1024 * 1024 {
                return Err("Invalid .pow size".into());
            }
            if let Some(plan) = PLANS
                .iter()
                .find(|p| !p.2.is_empty() && p.2 == data.as_slice())
            {
                if self.has(plan.0) {
                    return Err(l("План уже установлен", "Already installed").into());
                }
                return import(plan.0, Some(plan.1), &data, &self.active);
            }
            let id = format!(
                "{:?}",
                windows::core::GUID::new().map_err(|e| e.to_string())?
            )
            .to_ascii_lowercase();
            return import(&id, None, &data, &self.active);
        }
        let Some((op, args)) = action.split_once(':') else {
            return self.switch(action, laptop);
        };
        let (id, name) = args.split_once(':').unwrap_or((args, ""));
        if !self.has(id) {
            return Err("Plan unavailable".into());
        }
        match op {
            "export" => {
                let Some(path) = choose_file(true)? else {
                    return Ok(());
                };
                export(id, &path)
            }
            "rename" if custom(id) => {
                let name = name.trim();
                if name.is_empty()
                    || name.encode_utf16().count() > 255
                    || name.chars().any(char::is_control)
                {
                    return Err(l("Проверь название", "Invalid name").into());
                }
                run(tool("powercfg.exe").args(["/changename", id, name]))?;
                if !enumerate()?.iter().any(|(k, n)| k == id && n == name) {
                    return Err("Plan rename not confirmed".into());
                }
                Ok(())
            }
            "delete"
                if self.removable(id)
                    && active_scheme().as_deref() == Some(self.active.as_str()) =>
            {
                super::delete_inactive(id)
            }
            _ => Err(l("Схема защищена", "Protected plan").into()),
        }
    }
    fn switch(&self, action: &str, laptop: bool) -> Result<(), String> {
        let undo = action == "undo";
        let target = if undo {
            self.previous().ok_or("Previous plan unavailable")?
        } else {
            action
        };
        if target == self.active {
            return Ok(());
        }
        if !self.has(target) {
            let (_, name, data) = PLANS
                .iter()
                .find(|(id, _, _)| *id == target)
                .ok_or("Plan unavailable")?;
            if super::scheme_exists(target)? {
                return Err("Plan list changed".into());
            }
            if target == PLAN {
                if laptop {
                    return Err("Desktop only".into());
                }
                prepare_ferrotune(&self.active)?;
            } else {
                import(target, Some(name), data, &self.active)?;
            }
        }
        if active_scheme().as_deref() != Some(self.active.as_str()) {
            return Err(l(
                "План уже изменён в Windows",
                "Active plan changed in Windows",
            )
            .into());
        }
        let write =
            |v: Option<&Value>| crate::tweaks::write_checked(Hive::Hklm, super::PREV.0, HISTORY, v);
        if !undo {
            write(Some(&Value::MultiSz(vec![
                self.active.clone(),
                target.into(),
            ])))?;
        }
        let result = run(tool("powercfg.exe").args(["/setactive", target]));
        let now = active_scheme();
        if now.as_deref() != Some(target) {
            if !undo && now.as_deref() == Some(self.active.as_str()) {
                write(self.history.as_ref())?
            }
            result?;
            return Err(l(
                "Windows не подтвердила смену плана",
                "Plan change was not confirmed",
            )
            .into());
        }
        if undo {
            write(None)?
        }
        Ok(())
    }
}

// Rebuild only rejected bundled plans. Both hives are private and the source is read-only.
fn compatible_copy(path: &Path, dest: &Path, active: &str) -> Result<(), String> {
    let source = guid(active).ok_or("Invalid plan GUID")?;
    let root = reg::Key::private_file(path, false)?;
    let output = reg::Key::private_file(dest, true)?;
    for field in ["Description", "FriendlyName"] {
        if let Some(value) = root.exact(field)? {
            output.set(field, &value)?;
        }
    }
    let mut count = 0;
    for parent in root.checked_subkeys()? {
        let group = root.child(&parent)?;
        let parent_guid = guid(&parent).ok_or("Invalid power subgroup")?;
        let mut leaves = group.checked_subkeys()?;
        if leaves.is_empty() {
            leaves.push(parent.clone());
        }
        for id in leaves {
            let setting = guid(&id).ok_or("Invalid setting GUID")?;
            let (sub, group_id, key_path) = if id == parent {
                (None, null(), parent.clone())
            } else {
                (
                    Some(group.child(&id)?),
                    &parent_guid as *const GUID,
                    format!(r"{parent}\{id}"),
                )
            };
            let key = sub.as_ref().unwrap_or(&group);
            for (name, read) in ["ACSettingIndex", "DCSettingIndex"]
                .into_iter()
                .zip([PowerReadACValueIndex, PowerReadDCValueIndex])
            {
                let Some(value) = key.exact(name)? else {
                    continue;
                };
                match unsafe { read(null_mut(), &source, group_id, &setting, &mut 0) } {
                    0 => (),
                    2 | 3 | 50 | 1168 => continue,
                    code => return Err(format!("PowerRead {id}: {code}")),
                }
                let index = match value {
                    Value::Dword(v) => v,
                    Value::Binary(bytes) if bytes.len() == 4 => {
                        u32::from_le_bytes(bytes.try_into().unwrap())
                    }
                    _ => return Err(format!("Invalid {name} {id}")),
                };
                output
                    .create_child(&key_path)?
                    .set(name, &Value::Dword(index))?;
                count += 1;
            }
        }
    }
    if count == 0 {
        return Err("No supported power settings".into());
    }
    Ok(())
}

fn import(id: &str, name: Option<&str>, data: &[u8], active: &str) -> Result<(), String> {
    if !data.starts_with(b"regf") || data.len() < 4096 {
        return Err("Invalid .pow".into());
    }
    let source = timers(active)?;
    let mut target = guid(id).ok_or("Invalid plan GUID")?;
    let dir = crate::trust::work_dir("plans")?;
    let mut created = false;
    let mut load = |path: &Path| -> Result<u32, String> {
        if super::scheme_exists(id)? || active_scheme().as_deref() != Some(active) {
            return Err("Plan list changed".into());
        }
        let file = crate::sys::wide(path.to_str().ok_or("Invalid plan path")?);
        let mut dest = &mut target as *mut GUID;
        let code = unsafe { PowerImportPowerScheme(null_mut(), file.as_ptr(), &mut dest) };
        created = code == 0;
        Ok(code)
    };
    let result = with_plan_file(&dir, data, |path| {
        let mut code = load(path)?;
        if matches!(code, 2 | 13 | 50) && PLANS.iter().any(|p| p.2 == data) {
            with_plan_file(&dir, &[], |dest| {
                compatible_copy(path, dest, active)?;
                code = load(dest)?;
                Ok(())
            })?;
        }
        if code != 0 {
            return Err(format!(
                "PowerImportPowerScheme: {}",
                std::io::Error::from_raw_os_error(code as i32)
            ));
        }
        if !super::scheme_exists(id)? {
            return Err(l(
                "Windows не подтвердила импорт плана",
                "Plan import not confirmed",
            )
            .into());
        }
        if let Some(name) = name {
            run(tool("powercfg.exe").args(["/changename", id, name, name]))?;
            if !enumerate()?.iter().any(|(k, n)| k == id && n == name) {
                return Err("Plan rename not confirmed".into());
            }
        }
        write_timers(id, &source)
    });
    if let Err(e) = &result {
        if created {
            super::delete_inactive(id).map_err(|undo| format!("{e} · {undo}"))?;
        }
    }
    result
}

// RegLoadAppKeyW needs exclusive access, so use a unique file in the protected directory.
fn with_plan_file(
    dir: &Path,
    data: &[u8],
    load: impl FnOnce(&Path) -> Result<(), String>,
) -> Result<(), String> {
    let token = windows::core::GUID::new().map_err(|e| e.to_string())?;
    let path = dir.join(format!("{token:?}.pow"));
    let file = if data.is_empty() {
        // RegLoadAppKeyW creates a fresh application hive only when the file does not exist.
        if path.try_exists().map_err(|e| e.to_string())? {
            return Err("Temporary file already exists".into());
        }
        None
    } else {
        Some(fs::File::create_new(&path).map_err(|e| e.to_string())?)
    };
    let result = (|| {
        if let Some(mut file) = file {
            file.write_all(data)
                .and_then(|_| file.sync_all())
                .map_err(|e| e.to_string())?;
            drop(file);
            if fs::read(&path).map_err(|e| e.to_string())? != data {
                return Err("Plan file changed".into());
            }
        }
        load(&path)
    })();
    // Loading a hive can also create transaction logs alongside it.
    let mut cleanup = Ok(());
    for ext in ["pow", "pow.LOG1", "pow.LOG2"] {
        let file = path.with_extension(ext);
        if let Err(e) = fs::remove_file(&file) {
            if e.kind() != std::io::ErrorKind::NotFound {
                cleanup = Err(format!("{}: {e}", file.display()));
            }
        }
    }
    match (result, cleanup) {
        (Err(e), Err(cleanup)) => Err(format!("{e} · {cleanup}")),
        (outcome, cleanup) => outcome.and(cleanup),
    }
}

pub fn setup(ui: &AppWindow, laptop: bool) {
    let weak = ui.as_weak();
    ui.on_plan_action(move |action| {
        let ui = weak.unwrap();
        if ui.get_plans_busy() || (!action.is_empty() && (!ui.get_elevated() || ui.get_ua_busy())) {
            return;
        }
        ui.set_plans_busy(true);
        ui.set_plans_status(l("Проверка планов…", "Checking plans…").into());
        let weak = weak.clone();
        let action = action.to_string();
        std::thread::spawn(move || {
            let mut list = Plans::read();
            let mut status = String::new();
            if !action.is_empty() {
                if let Ok(plans) = &list {
                    if let Err(e) = plans.manage(&action, laptop) {
                        status = e
                    }
                    list = Plans::read();
                }
            }
            let _ = weak.upgrade_in_event_loop(move |ui| {
                match list {
                    Ok(plans) => {
                        ui.set_plans_undo(plans.previous().is_some());
                        ui.set_plans(ModelRc::new(VecModel::from(plans.rows(laptop))));
                    }
                    Err(e) => {
                        status = e;
                        ui.set_plans_undo(false);
                        ui.set_plans(ModelRc::default());
                    }
                }
                ui.set_plans_busy(false);
                ui.set_plans_status(status.into());
            });
        });
    });
    if ui.get_page() == 16 {
        ui.invoke_plan_action("".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bundled_plans() {
        for (i, (id, name, bytes)) in PLANS.iter().enumerate() {
            assert!(guid(id).is_some() && name.starts_with("FerroTune"));
            assert!(!PLANS[..i].iter().any(|p| p.0 == *id));
            if i != 0 {
                assert!(bytes.starts_with(b"regf"))
            }
        }
    }
    #[test]
    fn staged_plans_allow_windows_to_open_the_hive_without_installing_it() {
        let dir =
            std::env::temp_dir().join(format!("ft-plan-{:?}", windows::core::GUID::new().unwrap()));
        fs::create_dir(&dir).unwrap();
        let active = active_scheme().unwrap();
        for (_, _, bytes) in &PLANS[1..] {
            with_plan_file(&dir, bytes, |path| {
                with_plan_file(&dir, &[], |dest| {
                    compatible_copy(path, dest, &active)?;
                    let root = reg::Key::private_file(dest, false)?;
                    assert!(root.checked_subkeys()?.len() >= 6);
                    assert!(root.exact("FriendlyName")?.is_some());
                    let personality = root.child("245d8541-3943-4422-b025-13a784f679b7")?;
                    assert!(matches!(
                        personality.exact("ACSettingIndex")?,
                        Some(Value::Dword(_))
                    ));
                    Ok(())
                })
            })
            .unwrap();
        }
        let fail = with_plan_file(&dir, PLANS[1].2, |_| Err("denied".into()));
        assert_eq!(fail.unwrap_err(), "denied");
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn invalid_powercfg_query_reports_the_failing_step() {
        let err = run(tool("powercfg.exe").args(["/query", "invalid-guid"])).unwrap_err();
        assert!(
            err.starts_with("powercfg /query: ") && !err.ends_with("exit code: 1"),
            "{err}"
        );
    }

    #[test]
    fn duplicates_and_external_changes() {
        let a = super::super::BALANCED.to_string();
        let b = PLAN.to_string();

        let mut plans = Plans {
            installed: vec![
                (a.clone(), "План (1)".into()),
                (b.clone(), "План (1)".into()),
            ],
            active: b.clone(),
            history: Some(Value::MultiSz(vec![a.clone(), b])),
            legacy: None,
        };
        assert_eq!(plans.previous(), Some(a.as_str()));
        let rows = plans.rows(false);
        assert_eq!(rows.len(), PLANS.len() + 1);
        assert_eq!(rows[PLANS.len()].name, "План (1)");
        plans.active = a;
        assert!(plans.previous().is_none());
        assert!(plans.switch("unknown", false).is_err());
    }
    #[test]
    fn list_windows_plans() {
        let plans = Plans::read().unwrap();
        let check = tool("powercfg.exe")
            .arg("/getactivescheme")
            .output()
            .unwrap();
        assert_eq!(
            Some(plans.active.clone()),
            super::super::guid_in(&String::from_utf8_lossy(&check.stdout))
        );
        assert!(super::super::scheme_exists(&plans.active).unwrap());
        assert!(timers(&plans.active).unwrap().iter().flatten().count() >= 4);
        assert_eq!(plans.rows(false).iter().filter(|row| row.active).count(), 1);
    }
    #[test]
    fn protect_system_active_and_undo_plans() {
        let active = "12345678-1111-2222-3333-000000000001".to_owned();
        let prev = "12345678-1111-2222-3333-000000000002".to_owned();
        let plans = Plans {
            installed: vec![
                (active.clone(), "A".into()),
                (prev.clone(), "B".into()),
                (super::super::BALANCED.into(), "Windows".into()),
            ],
            active: active.clone(),
            history: Some(Value::MultiSz(vec![prev, active])),
            legacy: Some("12345678-1111-2222-3333-000000000003".into()),
        };
        assert!(plans.rows(false).iter().all(|p| !p.removable));
        assert!(!plans.removable(plans.legacy.as_deref().unwrap()));
        assert!(plans.removable("12345678-1111-2222-3333-000000000004"));
        assert!(import(PLAN, None, b"bad", &plans.active).is_err());
        assert!(plans
            .rows(false)
            .iter()
            .take(PLANS.len())
            .all(|p| p.bundled && !p.custom));
        assert!(TIMERS
            .iter()
            .all(|(_, id)| !super::super::PLAN_SETTINGS.iter().any(|t| t.1 == *id)));
    }

    fn verify_indices(
        dir: &Path,
        bytes: &[u8],
        active: &str,
        installed: &str,
    ) -> Result<(), String> {
        let src = guid(active).unwrap();
        let dst = guid(installed).unwrap();
        with_plan_file(dir, bytes, |file| {
            let root = reg::Key::private_file(file, false)?;
            let (mut verified, mut unsupported) = (0, 0);
            for parent in root.checked_subkeys()? {
                let group = root.child(&parent)?;
                let parent_guid = guid(&parent).unwrap();
                let mut leaves = group.checked_subkeys()?;
                if leaves.is_empty() {
                    leaves.push(parent.clone());
                }
                for id in leaves {
                    let setting = guid(&id).unwrap();
                    let group_id = if id == parent {
                        null()
                    } else {
                        &parent_guid as *const GUID
                    };
                    let sub = if id == parent {
                        None
                    } else {
                        Some(group.child(&id)?)
                    };
                    let key = sub.as_ref().unwrap_or(&group);
                    for (name, read) in ["ACSettingIndex", "DCSettingIndex"]
                        .into_iter()
                        .zip([PowerReadACValueIndex, PowerReadDCValueIndex])
                    {
                        let Some(value) = key.exact(name)? else {
                            continue;
                        };
                        let mut expected = match value {
                            Value::Dword(v) => v,
                            Value::Binary(b) if b.len() == 4 => {
                                u32::from_le_bytes(b.try_into().unwrap())
                            }
                            _ => return Err("Unexpected index".into()),
                        };
                        let (mut original, mut actual) = (0, 0);
                        let from =
                            unsafe { read(null_mut(), &src, group_id, &setting, &mut original) };
                        if matches!(from, 2 | 3 | 50 | 1168) {
                            unsupported += 1;
                            continue;
                        }
                        if TIMERS.iter().any(|(g, k)| *g == parent && *k == id) {
                            expected = original;
                        }
                        let code =
                            unsafe { read(null_mut(), &dst, group_id, &setting, &mut actual) };
                        if from != 0 || code != 0 || expected != actual {
                            return Err(format!("{name} {id}: expected {expected} read {actual}, codes {from} {code}"));
                        }
                        verified += 1;
                    }
                }
            }
            println!("Verified {verified} values. Unsupported here: {unsupported}.");
            Ok(())
        })
    }

    #[test]
    #[ignore = "Admin: round trip with a temporary inactive power scheme"]
    fn disposable_plan_roundtrip() {
        assert!(crate::sys::is_elevated());
        let active = active_scheme().unwrap();
        let id = format!("{:?}", windows::core::GUID::new().unwrap()).to_ascii_lowercase();
        let dir = crate::trust::work_dir("plans").unwrap();
        let path = dir.join(format!("{id}.pow"));
        let before = timers(&active).unwrap();
        println!("Test GUID {id}, active {active}");
        let mut errors = vec![];
        for &(_, name, bytes) in &PLANS[1..] {
            assert!(!Plans::read().unwrap().has(&id));
            assert_eq!(Some(active.as_str()), active_scheme().as_deref());
            let test = (|| -> Result<(), String> {
                import(&id, Some(name), bytes, &active)?;
                verify_indices(&dir, bytes, &active, &id)?;
                let list = Plans::read()?;
                let values = timers(&id)?;
                if !list.installed.contains(&(id.clone(), name.to_owned())) || values != before {
                    return Err(format!("Import or timer mismatch {values:?}"));
                }
                list.manage(&format!("rename:{id}:Проверка {id}"), false)?;
                if !enumerate()?.contains(&(id.clone(), format!("Проверка {id}"))) {
                    return Err("Rename mismatch".into());
                }
                export(&id, &path)?;
                let data = fs::read(&path).map_err(|e| e.to_string())?;
                if !data.starts_with(b"regf") {
                    return Err("Export mismatch".into());
                }
                println!("{name} verified, renamed, exported {} bytes", data.len());
                Ok(())
            })();
            if super::super::scheme_exists(&id).unwrap() {
                super::super::delete_inactive(&id).unwrap();
            }
            if path.exists() {
                fs::remove_file(&path).unwrap();
            }
            assert!(!Plans::read().unwrap().has(&id));
            assert_eq!(Some(active.as_str()), active_scheme().as_deref());
            assert_eq!(timers(&active).unwrap(), before);
            if let Err(e) = test {
                println!("{name}: {e}");
                errors.push(e);
            }
        }
        println!("Test scheme absent. Active scheme and timers unchanged.");
        assert!(errors.is_empty(), "{errors:?}");
    }
}
