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
fn preset() -> Result<Snapshot, String> {
    serde_json::from_str(include_str!("nvidia_global.json")).map_err(|e| e.to_string())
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
struct Library(*mut c_void);
impl Drop for Library {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::FreeLibrary(self.0);
        }
    }
}
fn profile(action: Option<bool>) -> Result<String, String> {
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
        let get = api!(0x73bf8338, Get);
        let set = api!(0x577dd202, Set);
        let reset = api!(0x53f0381e, Reset);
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
        let desired = preset()?;
        let Some(undo) = action else {
            let mut count = 0;
            for &id in desired.keys() {
                if read(p, id)?.is_some() {
                    count += 1
                }
            }
            return Ok(format!("{} settings queried, {count} local", desired.len()));
        };
        let key = reg::Key::open(Hive::Hklm, JOURNAL, false)?;
        let saved = |name: &str| match &key {
            Some(k) => k.exact(name),
            None => Ok(None),
        };
        let name = "NvidiaGlobalV1";
        let mut original: Snapshot = match saved(name)? {
            Some(Value::Sz(s)) => serde_json::from_str(&s).map_err(|e| e.to_string())?,
            Some(_) => return Err("Invalid DRS journal".into()),
            None => Snapshot::new(),
        };
        if original.keys().any(|id| !desired.contains_key(id)) {
            return Err("Unknown journal ID".into());
        }
        let mut changes = Snapshot::new();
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
            changes.insert(id, target.clone());
            original.entry(id).or_insert(current);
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
        if !changes.is_empty() {
            for (&id, target) in &changes {
                let status = match target {
                    Some(data) => set(h, p, &mut Setting::encode(id, data)?),
                    None => reset(h, p, id),
                };
                check(status).map_err(|e| format!("{id:#010x}: {e}"))?;
            }
            verify(p)?;
            if !undo {
                let backup = serde_json::to_string(&original).map_err(|e| e.to_string())?;
                reg::write(Hive::Hklm, JOURNAL, name, Some(&Value::Sz(backup)))?;
            }
            check(save(h))?;
            check(load(h))?;
            let p = current_global()?;
            verify(p)?;
        }
        if undo && !original.is_empty() {
            reg::write(Hive::Hklm, JOURNAL, name, None)?
        }
        Ok(format!(
            "NVIDIA · {} {}",
            if undo {
                l("Восстановлено", "Restored")
            } else {
                l("FerroTune-Global.nip · изменено", "FerroTune-Global.nip · changed")
            },
            changes.len()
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
        ui.set_nv_status(profile(Some(undo)).unwrap_or_else(|e| e).into());
    });
}

#[test]
fn drs_v1_layout() {
    assert_eq!(size_of::<Setting>(), 12320);
}

#[cfg(test)]
#[test]
#[ignore = "requires NVIDIA DRS, read only"]
fn inspect_global() {
    eprintln!("{}", profile(None).unwrap());
}
