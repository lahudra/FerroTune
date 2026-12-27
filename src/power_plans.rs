//! Built-in plans use stable IDs. User schemes are identified by GUID, never by display name.
use super::{active_scheme, guid, guid_in, l, prepare_ferrotune, run, tool, PLAN};
use crate::{
    reg::{self, Hive, Value},
    AppWindow, PowerRow,
};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::{fs, io::Write, os::windows::fs::OpenOptionsExt};

const HISTORY: &str = "PowerPlanSwitch";
const PLANS: [(&str, &str, &[u8]); 5] = [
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
];

fn parse(line: &str) -> Option<(String, String)> {
    let id = guid_in(line)?;
    guid(&id)?;
    let (_, name) = line.split_once('(')?;
    Some((id, name.rsplit_once(')')?.0.to_owned()))
}

struct Plans {
    installed: Vec<(String, String)>,
    active: String,
    history: Option<Value>,
}

impl Plans {
    fn read() -> Result<Self, String> {
        let output = tool("powercfg.exe")
            .arg("/list")
            .output()
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err("powercfg /list".into());
        }
        let installed: Vec<_> = crate::sys::console_text(&output.stdout)
            .lines()
            .filter_map(parse)
            .collect();
        let active = active_scheme().ok_or("powercfg /getactivescheme")?;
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
                import(target, name, data)?;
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

fn import(id: &str, name: &str, data: &[u8]) -> Result<(), String> {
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
        if let Err(e) = run(tool("powercfg.exe").args(["/changename", id, name, name])) {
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
                    if let Err(e) = plans.switch(&action, laptop) {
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
        let line = format!("GUID: {a}  (План (1)) *");
        let mut plans = Plans {
            installed: vec![parse(&line).unwrap(), (b.clone(), "План (1)".into())],
            active: b.clone(),
            history: Some(Value::MultiSz(vec![a.clone(), b])),
        };
        assert_eq!(plans.previous(), Some(a.as_str()));
        let rows = plans.rows(false);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[5].name, "План (1)");
        plans.active = a;
        assert!(plans.previous().is_none());
        assert!(plans.switch("unknown", false).is_err());
    }
    #[test]
    fn list_windows_plans() {
        let plans = Plans::read().unwrap();
        assert_eq!(plans.rows(false).iter().filter(|row| row.active).count(), 1);
    }
}
