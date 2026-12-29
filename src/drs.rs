//! NVAPI DRS V1. Active global NVIDIA driver profile.
use crate::{
    reg::{self, Hive, Value},
    sys::{l, wide},
};
use std::{
    ffi::c_void,
    mem::{size_of, zeroed},
    ptr::null_mut,
};
use windows_sys::Win32::System::LibraryLoader::{
    GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
};

use std::collections::BTreeMap;
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum Data {
    Number(u32),
    Text(String),
}
type Snapshot = BTreeMap<u32, Option<Data>>;
const NIP: &str = include_str!("../assets/nvidia/FerroTune-Global.nip");

fn preset() -> Result<Snapshot, String> {
    let doc = roxmltree::Document::parse(NIP.trim_start_matches('\u{feff}'))
        .map_err(|e| e.to_string())?;
    let mut profiles = doc.descendants().filter(|n| n.has_tag_name("Profile"));
    let profile = profiles.next().ok_or("Missing profile")?;
    if profiles.next().is_some()
        || ["ProfileName", "Executeables"].iter().any(|tag| {
            !profile
                .children()
                .any(|n| n.has_tag_name(*tag) && !n.has_children())
        })
    {
        return Err("Expected one global NVIDIA profile".into());
    }
    let mut values = Snapshot::new();
    for node in profile
        .descendants()
        .filter(|n| n.has_tag_name("ProfileSetting"))
    {
        let field = |name: &str| {
            node.children()
                .find(|n| n.has_tag_name(name))
                .and_then(|n| n.text())
                .ok_or("Missing NIP field")
        };
        let id = field("SettingID")?
            .parse()
            .map_err(|_| "Invalid setting ID")?;
        let raw = field("SettingValue")?;
        let value = match field("ValueType")? {
            "Dword" => Data::Number(raw.parse().map_err(|_| "Invalid DWORD")?),
            "String" => Data::Text(raw.into()),
            _ => return Err("Unsupported NIP type".into()),
        };
        if values.insert(id, Some(value)).is_some() {
            return Err("Duplicate NIP ID".into());
        }
    }
    if values.is_empty() {
        return Err("Empty NIP".into());
    }
    Ok(values)
}

// Use a private process name so Inspector cannot forward the file to another open window.
fn import_nip() -> Result<std::process::ExitStatus, String> {
    use std::{fs, process::Command};
    let root = crate::nvidia::work_root()?;
    let id = std::process::id();
    let dir = root.join(format!(
        "npi-{id}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    fs::create_dir(&dir).map_err(|e| e.to_string())?;
    let exe = format!("FerroTuneInspector-{id}.exe");
    let config = format!("{exe}.config");
    let files: [(&str, &[u8]); 5] = [
        (
            &exe,
            include_bytes!("../assets/nvidia/nvidiaProfileInspector.exe"),
        ),
        (
            &config,
            include_bytes!("../assets/nvidia/nvidiaProfileInspector.exe.config"),
        ),
        (
            "Reference.xml",
            include_bytes!("../assets/nvidia/Reference.xml"),
        ),
        (
            "LICENSE.txt",
            include_bytes!("../assets/nvidia/Inspector-LICENSE.txt"),
        ),
        ("FerroTune-Global.nip", NIP.as_bytes()),
    ];
    let result = (|| {
        for (name, bytes) in files {
            fs::write(dir.join(name), bytes)?;
        }
        Command::new(dir.join(&exe))
            .current_dir(&dir)
            .args(["-silentImport", "-mergeImport"])
            .arg(dir.join("FerroTune-Global.nip"))
            .status()
    })();
    for (name, _) in files {
        let _ = fs::remove_file(dir.join(name));
    }
    let _ = fs::remove_dir(dir);
    result.map_err(|e| format!("Inspector: {e}"))
}
impl Setting {
    fn new(id: u32) -> Self {
        let mut st: Self = unsafe { zeroed() };
        st.version = size_of::<Self>() as u32 | 1 << 16;
        st.id = id;
        st
    }
    fn encode(id: u32, value: &Data) -> Result<Self, String> {
        let mut st = Self::new(id);
        match value {
            Data::Number(n) => st.current[0] = *n,
            Data::Text(s) => {
                let words = wide(s);
                if words.len() > 2048 || s.contains(char::from(0)) {
                    return Err("Invalid DRS string".into());
                }
                st.kind = 3;
                for (i, w) in words.iter().enumerate() {
                    st.current[i / 2] |= (*w as u32) << ((i % 2) * 16);
                }
            }
        }
        Ok(st)
    }
    fn decode(&self) -> Result<Data, String> {
        match self.kind {
            0 => Ok(Data::Number(self.current[0])),
            3 => {
                let words: Vec<_> = self
                    .current
                    .iter()
                    .flat_map(|v| [*v as u16, (*v >> 16) as u16])
                    .take(2048)
                    .take_while(|v| *v != 0)
                    .collect();
                if words.len() == 2048 {
                    return Err("Unterminated DRS string".into());
                }
                String::from_utf16(&words)
                    .map(Data::Text)
                    .map_err(|e| e.to_string())
            }
            _ => Err(format!("Unsupported DRS type {}", self.kind)),
        }
    }
}
#[test]
fn nip_roundtrip() {
    let values = preset().unwrap();
    assert_eq!(values.len(), 92);
    assert_eq!(
        values,
        serde_json::from_str::<Snapshot>(include_str!("nvidia_global.json")).unwrap()
    );
    use sha2::Digest;
    assert_eq!(
        format!("{:x}", sha2::Sha256::digest(NIP.as_bytes())),
        "4908b586f8c2c614a56c21d65ca8785ae4a0a8d8cb5e1b7140f0a551e1fd5a4f"
    );
    for (id, v) in values {
        let data = v.unwrap();
        assert_eq!(Setting::encode(id, &data).unwrap().decode().unwrap(), data);
    }
}

const JOURNAL: &str = r"SOFTWARE\FerroTune\DRS\Global";
type Handle = *mut c_void;
type Query = unsafe extern "C" fn(u32) -> *const c_void;
type SessionFn = unsafe extern "C" fn(Handle) -> i32;
#[repr(C, packed(4))]
struct Setting {
    version: u32,
    name: [u16; 2048],
    id: u32,
    kind: u32,
    location: u32,
    predefined: u32,
    valid: u32,
    default: [u32; 1025],
    current: [u32; 1025],
}
fn check(status: i32) -> Result<(), String> {
    if status == 0 {
        Ok(())
    } else {
        Err(format!("NVAPI DRS {status}"))
    }
}
struct Session {
    h: Handle,
    destroy: SessionFn,
    unload: unsafe extern "C" fn() -> i32,
}
impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            (self.destroy)(self.h);
            (self.unload)();
        }
    }
}
use crate::sys::Library;
enum Action {
    Apply,
    Undo,
    #[cfg(test)]
    Stage,
    #[cfg(test)]
    ProbePower,
}

fn profile(action: Action) -> Result<String, String> {
    unsafe {
        let dll = Library(LoadLibraryExW(
            wide("nvapi64.dll").as_ptr(),
            null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        ));
        if dll.0.is_null() {
            return Err("nvapi64.dll".into());
        }
        let query: Query = std::mem::transmute(
            GetProcAddress(dll.0, c"nvapi_QueryInterface".as_ptr().cast()).ok_or("NVAPI")?,
        );
        macro_rules! api {
            ($id:expr,$ty:ty) => {{
                let addr = query($id);
                if addr.is_null() {
                    return Err(format!("NVAPI {:x}", $id as u32));
                }
                std::mem::transmute::<*const c_void, $ty>(addr)
            }};
        }
        type Simple = unsafe extern "C" fn() -> i32;
        type Open = unsafe extern "C" fn(*mut Handle) -> i32;
        type Lookup = unsafe extern "C" fn(Handle, *mut Handle) -> i32;
        type Get = unsafe extern "C" fn(Handle, Handle, u32, *mut Setting) -> i32;
        type Set = unsafe extern "C" fn(Handle, Handle, *mut Setting) -> i32;
        type Reset = unsafe extern "C" fn(Handle, Handle, u32) -> i32;
        let open = api!(0x0694d52e, Open);
        let destroy = api!(0xdad9cff8, SessionFn);
        let unload = api!(0xd22bdd7e, Simple);
        let load = api!(0x375dbd6b, SessionFn);
        let save = api!(0xfcbc7e14, SessionFn);
        // Match Inspector's DRS entry points. The legacy calls miss some global overrides.
        type InspectorGet =
            unsafe extern "C" fn(Handle, Handle, u32, *mut Setting, *mut u32) -> i32;
        type InspectorSet = unsafe extern "C" fn(Handle, Handle, *mut Setting, u32, u32) -> i32;
        let legacy_get = api!(0x73bf8338, Get);
        let legacy_set = api!(0x577dd202, Set);
        let ext_get = if query(0xea99498d).is_null() {
            None
        } else {
            Some(api!(0xea99498d, InspectorGet))
        };
        let ext_set = if query(0x8a2cf5f5).is_null() {
            None
        } else {
            Some(api!(0x8a2cf5f5, InspectorSet))
        };
        let get = |h, p, id, st: *mut Setting| match ext_get {
            Some(f) => f(h, p, id, st, &mut 0),
            None => legacy_get(h, p, id, st),
        };
        let set = |h, p, st: *mut Setting| match ext_set {
            Some(f) => f(h, p, st, 0, 0),
            None => legacy_set(h, p, st),
        };
        let reset = if query(0x7dd5b261).is_null() {
            api!(0x53f0381e, Reset)
        } else {
            api!(0x7dd5b261, Reset)
        };
        let global = api!(0x617bff9f, Lookup);
        check(api!(0x0150e828, Simple)())?;
        let mut h = null_mut();
        let code = open(&mut h);
        if code != 0 {
            unload();
            return Err(format!("DRS {code}"));
        }
        let _session = Session { h, destroy, unload };
        check(load(h))?;
        let current_global = || -> Result<Handle, String> {
            let mut profile = null_mut();
            check(global(h, &mut profile))?;
            if profile.is_null() {
                return Err("Missing NVIDIA global profile".into());
            }
            Ok(profile)
        };
        let p = current_global()?;
        let read = |p: Handle, id: u32| -> Result<Option<Data>, String> {
            let mut st = Setting::new(id);
            let status = get(h, p, id, &mut st);
            if status == -160 {
                return Ok(None);
            }
            check(status).map_err(|e| format!("{id:#010x}: {e}"))?;
            if st.id != id {
                return Err("Unexpected DRS ID".into());
            }
            if st.location != 0 || st.predefined != 0 {
                return Ok(None);
            }
            st.decode().map(Some)
        };
        let mut desired = preset()?;
        #[cfg(test)]
        if matches!(action, Action::ProbePower) {
            // Exercise a real write and restore in a disposable session even if all supported IDs match.
            let id = 0x1057eb71;
            let next = if read(p, id)? == Some(Data::Number(1)) {
                5
            } else {
                1
            };
            desired.insert(id, Some(Data::Number(next)));
        }
        let undo = matches!(action, Action::Undo);
        let key = reg::Key::open(Hive::Hklm, JOURNAL, false)?;
        let saved = |name: &str| match &key {
            Some(k) => k.exact(name),
            None => Ok(None),
        };
        // Recognize the retired registry name by fingerprint so existing undo records remain usable.
        use sha2::Digest;
        let legacy = key.as_ref().and_then(|k| k.value_names().into_iter().find(|n|
            format!("{:x}",sha2::Sha256::digest(n.as_bytes())) == "b81ae7e019c9abdbda17c8ef2e7a0b449273d3aecf1c6b337245928f16d07e7e"));
        let name = legacy.as_deref().unwrap_or("NvidiaGlobalV1");
        let mut original: Snapshot = match saved(name)? {
            Some(Value::Sz(s)) => serde_json::from_str(&s).map_err(|e| e.to_string())?,
            Some(_) => return Err("Invalid DRS journal".into()),
            None => Snapshot::new(),
        };
        if original.keys().any(|id| !desired.contains_key(id)) {
            return Err("Unknown journal ID".into());
        }
        let mut pending = Vec::new();
        let mut changes = Vec::new();
        let mut skipped = Vec::new();
        for (&id, value) in &desired {
            if undo && !original.contains_key(&id) {
                continue;
            }
            let current = read(p, id)?;
            let target = if undo { &original[&id] } else { value };
            if &current == target {
                continue;
            }
            if let Some(old) = original.get(&id) {
                if &current != old && &current != value {
                    return Err(format!(
                        "NVIDIA · {id:#010x} · {}",
                        l("изменён извне", "changed externally")
                    ));
                }
            }
            pending.push((id, current, target.clone()));
        }
        if matches!(action, Action::Apply) {
            if pending.is_empty() {
                return Ok(format!("NVIDIA · {} {}/{}", l("уже настроено", "already configured"), desired.len(), desired.len()));
            }
            let mut backup = original.clone();
            for (id, prior, _) in &pending {
                backup.entry(*id).or_insert_with(|| prior.clone());
            }
            let persist = |values: &Snapshot| {
                let value = if values.is_empty() {
                    None
                } else {
                    Some(Value::Sz(
                        serde_json::to_string(values).map_err(|e| e.to_string())?,
                    ))
                };
                reg::write(Hive::Hklm, JOURNAL, name, value.as_ref())?;
                if reg::read_exact(Hive::Hklm, JOURNAL, name)? != value {
                    return Err("DRS backup verification failed".into());
                }
                Ok::<(), String>(())
            };
            if backup != original {
                persist(&backup)?;
            }
            let status = import_nip();
            // Inspector may silently ignore unknown IDs even on a successful exit.
            check(load(h))?;
            let p = current_global()?;
            let mut matched = 0;
            for (&id, target) in &desired {
                let after = read(p, id)?;
                if &after == target {
                    matched += 1;
                } else if !original.contains_key(&id) && backup.get(&id) == Some(&after) {
                    backup.remove(&id);
                }
            }
            persist(&backup)?;
            let status = status?;
            let report = format!(
                "FerroTune-Global.nip · {} {matched}/{} · {} {}",
                l("подтверждено", "verified"),
                desired.len(),
                l("не подтверждено", "unverified"),
                desired.len() - matched
            );
            return if !status.success() {
                Err(format!("Inspector · {status} · {report}"))
            } else if matched == desired.len() {
                Ok(report)
            } else {
                Err(report)
            };
        }
        // Take every snapshot before staging dependent settings.
        for (id, current, target) in pending {
            let status = match &target {
                Some(data) => set(h, p, &mut Setting::encode(id, data)?),
                None => reset(h, p, id),
            };
            // Unsupported IDs may differ between drivers. Never skip an undo.
            if !undo && matches!(status, -160 | -158) && read(p, id)? == current {
                #[cfg(test)]
                if matches!(action, Action::Stage) {
                    eprintln!("Skipped {id:#010x}: {status}");
                }
                skipped.push(id);
                continue;
            }
            check(status).map_err(|e| format!("{id:#010x}: {e}"))?;
            changes.push(id);
            original.entry(id).or_insert(current);
        }
        for id in &skipped {
            desired.remove(id);
        }
        // Stage and verify in the private DRS session before committing once.
        let verify = |p: Handle| -> Result<(), String> {
            for (&id, value) in if undo { &original } else { &desired } {
                if &read(p, id)? != value {
                    return Err(format!("DRS verification: {id:#010x}"));
                }
            }
            Ok(())
        };
        verify(p)?;
        #[cfg(test)]
        if matches!(action, Action::Stage | Action::ProbePower) {
            if matches!(action, Action::ProbePower) {
                assert!(changes.contains(&0x1057eb71));
            }
            for &id in changes.iter().rev() {
                let status = match &original[&id] {
                    Some(data) => set(h, p, &mut Setting::encode(id, data)?),
                    None => reset(h, p, id),
                };
                check(status).map_err(|e| format!("restore {id:#010x}: {e}"))?;
                if read(p, id)? != original[&id] {
                    return Err(format!("restore {id:#010x}"));
                }
            }
            return Ok(format!(
                "{} verified, {} staged and restored, skipped {skipped:x?}",
                desired.len(),
                changes.len()
            ));
        }
        if !changes.is_empty() {
            debug_assert!(undo);
            check(save(h))?;
            check(load(h))?;
            let p = current_global()?;
            verify(p)?;
        }
        if undo && !original.is_empty() {
            crate::tweaks::write_checked(Hive::Hklm, JOURNAL, name, None)?
        }
        Ok(format!(
            "NVIDIA · {} {} · {} {}",
            if undo {
                l("Восстановлено", "Restored")
            } else {
                l("FerroTune-Global.nip · изменено", "FerroTune-Global.nip · changed")
            },
            changes.len(),
            l("драйвер отклонил", "driver rejected"),
            skipped.len()
        ))
    }
}
pub fn setup(ui: &crate::AppWindow) {
    use slint::ComponentHandle;
    let weak = ui.as_weak();
    ui.on_nv_panel(move |undo| {
        let ui = weak.unwrap();
        if ui.get_nv_busy() || !ui.get_elevated() || !ui.get_nv_has_gpu() {
            return;
        }
        if crate::nv_job::pending() {
            ui.set_nv_status(l("Дождись установки драйвера NVIDIA", "Wait for the NVIDIA installation").into());
            return;
        }
        ui.set_nv_panel_busy(true);
        ui.set_nv_busy(true);
        ui.set_nv_status(l("Проверка глобального профиля…", "Checking global profile…").into());
        let weak = weak.clone();
        std::thread::spawn(move || {
            let message = crate::nvidia::work_root()
                .and_then(|root| crate::nv_job::lock_idle(&root))
                .and_then(|_guard| profile(if undo { Action::Undo } else { Action::Apply }))
                .unwrap_or_else(|e| e);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_nv_busy(false);
                ui.set_nv_panel_busy(false);
                ui.set_nv_status(message.into());
            });
        });
    });
}

#[test]
fn drs_v1_layout() {
    assert_eq!(size_of::<Setting>(), 12320);
}

#[cfg(test)]
#[test]
#[ignore = "requires NVIDIA DRS, private session without SaveSettings"]
fn inspect_global() {
    eprintln!("{}", profile(Action::Stage).unwrap());
    eprintln!("{}", profile(Action::ProbePower).unwrap());
}
