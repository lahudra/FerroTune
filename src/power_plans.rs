//! Built-in plans use stable IDs. User schemes are identified by GUID, never by display name.
use super::{guid, l, prepare_ferrotune, run, tool, PLAN};
use crate::{
    reg::{self, Hive, Value},
    AppWindow, PowerRow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{fs, io::Write, os::windows::fs::OpenOptionsExt};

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
fn active_scheme() -> Option<String> {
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
fn enumerate() -> Result<Vec<(String, String)>, String> {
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
        .any(|(a, b)| a.is_some() && b.is_some() && a != b)
    {
        return Err("Timer verification failed".into());
    }
    Ok(())
}

struct Plans {
    installed: Vec<(String, String)>,
    active: String,
    history: Option<Value>,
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
        let history = match reg::Key::open(Hive::Hklm, super::PREV.0, false)? {
            Some(k) => k.exact(HISTORY)?,
            None => None,
        };
        Ok(Self {
            installed,
            active,
            history,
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
    fn rows(&self, laptop: bool) -> Vec<PowerRow> {
        let row = |id: &str, name: &str| PowerRow {
            guid: id.into(),
            name: name.into(),
            active: id == self.active,
            installed: self.has(id),
            custom: custom(id),
            removable: custom(id) && id != self.active && self.previous() != Some(id),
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
                run(tool("powercfg.exe").args(["/changename", id, name]))
            }
            "delete"
                if custom(id)
                    && self.previous() != Some(id)
                    && self.active != id
                    && active_scheme().as_deref() == Some(self.active.as_str()) =>
            {
                run(tool("powercfg.exe").args(["/delete", id]))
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
            if super::scheme_exists(target) {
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
        let write = |v: Option<&Value>| reg::write(Hive::Hklm, super::PREV.0, HISTORY, v);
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

fn import(id: &str, name: Option<&str>, data: &[u8], active: &str) -> Result<(), String> {
    if !data.starts_with(b"regf") || data.len() < 4096 {
        return Err("Invalid .pow".into());
    }
    let source = timers(active)?;
    let path = std::env::temp_dir().join(format!("FerroTune-{}-{id}.pow", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(1)
        .open(&path)
        .map_err(|e| e.to_string())?;
    let result = file.write_all(data).and_then(|_| file.sync_all());
    drop(file);
    let imported = (|| {
        result.map_err(|e| e.to_string())?;
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .map_err(|e| e.to_string())?;
        if fs::read(&path).map_err(|e| e.to_string())? != data {
            return Err("Plan file changed".into());
        }
        run(tool("powercfg.exe").arg("/import").arg(&path).arg(id))?;
        drop(locked);
        let prepare = || {
            if let Some(name) = name {
                run(tool("powercfg.exe").args(["/changename", id, name, name]))?;
            }
            write_timers(id, &source)
        };
        if let Err(e) = prepare() {
            if active_scheme().as_deref() == Some(id) {
                return Err(e);
            }
            run(tool("powercfg.exe").args(["/delete", id]))?;
            return Err(e);
        }
        Ok(())
    })();
    let removed = fs::remove_file(path);
    imported?;
    removed.map_err(|e| e.to_string())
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
        assert_eq!(Some(plans.active.clone()), super::super::active_scheme());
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
        };
        assert!(plans.rows(false).iter().all(|p| !p.removable));
        assert!(plans
            .rows(false)
            .iter()
            .take(PLANS.len())
            .all(|p| p.bundled && !p.custom));
        assert!(TIMERS
            .iter()
            .all(|(_, id)| !super::super::PLAN_SETTINGS.iter().any(|t| t.1 == *id)));
    }

    #[test]
    #[ignore = "Admin: round trip with a temporary inactive power scheme"]
    fn disposable_plan_roundtrip() {
        assert!(crate::sys::is_elevated());
        let active = active_scheme().unwrap();
        let id = format!("{:?}", windows::core::GUID::new().unwrap()).to_ascii_lowercase();
        let path = std::env::temp_dir().join(format!("{id}.pow"));
        let generated = format!("Test {id}");
        let (_, _, bytes) = PLANS.last().unwrap();
        assert!(!Plans::read().unwrap().has(&id));
        import(&id, Some(&generated), bytes, &active).unwrap();
        let test = (|| -> Result<(), String> {
            let list = Plans::read()?;
            if !list.installed.contains(&(id.clone(), generated.clone()))
                || timers(&id)? != timers(&active)?
            {
                return Err("Import or timer mismatch".into());
            }
            list.manage(&format!("rename:{id}:Проверка {id}"), false)?;
            if !enumerate()?.contains(&(id.clone(), format!("Проверка {id}"))) {
                return Err("Rename mismatch".into());
            }
            export(&id, &path)?;
            let data = fs::read(&path).map_err(|e| e.to_string())?;
            fs::remove_file(&path).map_err(|e| e.to_string())?;
            if !data.starts_with(b"regf") {
                return Err("Export mismatch".into());
            }
            Ok(())
        })();
        Plans::read()
            .unwrap()
            .manage(&format!("delete:{id}"), false)
            .unwrap();
        assert!(!Plans::read().unwrap().has(&id));
        assert_eq!(Some(active), active_scheme());
        test.unwrap();
    }
}
