//! Thin, safe wrapper over the Win32 registry API (64-bit view).

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::*;

use crate::sys::{from_wide, wide};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hive {
    #[serde(rename = "HKLM")]
    Hklm,
    #[serde(rename = "HKCU")]
    Hkcu,
}

impl Hive {
    fn raw(self) -> HKEY {
        match self {
            Hive::Hklm => HKEY_LOCAL_MACHINE,
            Hive::Hkcu => HKEY_CURRENT_USER,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data")]
pub enum Value {
    Dword(u32),
    Qword(u64),
    Sz(String),
    ExpandSz(String),
    MultiSz(Vec<String>),
    Binary(Vec<u8>),
}

impl Value {
    pub(crate) fn encode(&self) -> (REG_VALUE_TYPE, Vec<u8>) {
        let wide_bytes = |s: &str| wide(s).iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<u8>>();
        match self {
            Value::Dword(v) => (REG_DWORD, v.to_le_bytes().to_vec()),
            Value::Qword(v) => (REG_QWORD, v.to_le_bytes().to_vec()),
            Value::Sz(s) => (REG_SZ, wide_bytes(s)),
            Value::ExpandSz(s) => (REG_EXPAND_SZ, wide_bytes(s)),
            Value::MultiSz(list) => {
                let mut w: Vec<u16> = Vec::new();
                for s in list {
                    w.extend(s.encode_utf16());
                    w.push(0);
                }
                w.push(0);
                (REG_MULTI_SZ, w.iter().flat_map(|c| c.to_le_bytes()).collect())
            }
            Value::Binary(b) => (REG_BINARY, b.clone()),
        }
    }

    fn decode(ty: REG_VALUE_TYPE, data: &[u8]) -> Option<Value> {
        let words = || -> Vec<u16> { data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect() };
        Some(match ty {
            REG_DWORD if data.len() >= 4 => Value::Dword(u32::from_le_bytes(data[..4].try_into().ok()?)),
            REG_QWORD if data.len() >= 8 => Value::Qword(u64::from_le_bytes(data[..8].try_into().ok()?)),
            REG_SZ => Value::Sz(from_wide(&words())),
            REG_EXPAND_SZ => Value::ExpandSz(from_wide(&words())),
            REG_MULTI_SZ => Value::MultiSz(
                String::from_utf16_lossy(&words())
                    .split('\0')
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect(),
            ),
            _ => Value::Binary(data.to_vec()),
        })
    }
}

pub struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn err(code: u32, what: &str) -> String {
    format!("{what}: Win32 error {code}")
}

impl Key {
    // Private application hive, never mounted under HKLM or HKCU.
    pub(crate) fn private_file(path: &std::path::Path, write: bool) -> Result<Key, String> {
        let mut h = std::ptr::null_mut();
        let access = if write { KEY_READ | KEY_WRITE } else { KEY_READ };
        let file = wide(path.to_str().ok_or("Invalid hive path")?);
        let code = unsafe { RegLoadAppKeyW(file.as_ptr(), &mut h, access, REG_PROCESS_APPKEY, 0) };
        if code == ERROR_SUCCESS { Ok(Key(h)) } else { Err(err(code, "RegLoadAppKeyW")) }
    }

    pub(crate) fn child(&self, name: &str) -> Result<Key, String> {
        Self::open_raw(self.0, name, KEY_READ)?.ok_or_else(|| format!("Missing key {name}"))
    }

    pub(crate) fn create_child(&self, path: &str) -> Result<Key, String> {
        Self::create_raw(self.0, path)
    }

    pub fn open(hive: Hive, path: &str, write: bool) -> Result<Option<Key>, String> {
        Self::open_raw(hive.raw(), path, if write { KEY_READ | KEY_WRITE } else { KEY_READ } | KEY_WOW64_64KEY)
    }

    // None selects loaded HKEY_USERS profiles for read-only inspection.
    pub(crate) fn inspect(hive: Option<Hive>, path: &str, wow: bool) -> Result<Option<Key>, String> {
        let view = if wow { KEY_WOW64_32KEY } else { KEY_WOW64_64KEY };
        Self::open_raw(hive.map_or(HKEY_USERS, Hive::raw), path, KEY_READ | view)
    }

    fn open_raw(root: HKEY, path: &str, sam: u32) -> Result<Option<Key>, String> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = wide(path);
        let r = unsafe { RegOpenKeyExW(root, p.as_ptr(), 0, sam, &mut h) };
        match r {
            ERROR_SUCCESS => Ok(Some(Key(h))),
            ERROR_FILE_NOT_FOUND => Ok(None),
            e => Err(err(e, path)),
        }
    }

    pub fn create(hive: Hive, path: &str) -> Result<Key, String> {
        Self::create_raw(hive.raw(), path)
    }

    fn create_raw(root: HKEY, path: &str) -> Result<Key, String> {
        let mut h: HKEY = std::ptr::null_mut();
        let p = wide(path);
        let r = unsafe {
            RegCreateKeyExW(
                root,
                p.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_READ | KEY_WRITE | KEY_WOW64_64KEY,
                std::ptr::null(),
                &mut h,
                std::ptr::null_mut(),
            )
        };
        if r == ERROR_SUCCESS { Ok(Key(h)) } else { Err(err(r, path)) }
    }

    pub fn get(&self, name: &str) -> Result<Option<Value>, String> {
        self.query(name, false)
    }

    pub fn exact(&self, name: &str) -> Result<Option<Value>, String> {
        self.query(name, true)
    }

    fn query(&self, name: &str, exact: bool) -> Result<Option<Value>, String> {
        let n = wide(name);
        let mut buf = vec![0u8; 256];
        loop {
            let mut ty: REG_VALUE_TYPE = 0;
            let mut len = buf.len() as u32;
            let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut ty, buf.as_mut_ptr(), &mut len) };
            match r {
                ERROR_SUCCESS => {
                    buf.truncate(len as usize);
                    let value = Value::decode(ty, &buf);
                    if exact && value.as_ref().map(Value::encode) != Some((ty, buf)) {
                        return Err(format!("{name}: unsupported registry encoding"));
                    }
                    return Ok(value);
                }
                ERROR_FILE_NOT_FOUND => return Ok(None),
                ERROR_MORE_DATA => buf.resize(len as usize + 2, 0),
                e => return Err(err(e, name)),
            }
        }
    }

    pub fn set(&self, name: &str, v: &Value) -> Result<(), String> {
        let n = wide(name);
        let (ty, data) = v.encode();
        let r = unsafe { RegSetValueExW(self.0, n.as_ptr(), 0, ty, data.as_ptr(), data.len() as u32) };
        if r == ERROR_SUCCESS { Ok(()) } else { Err(err(r, name)) }
    }

    pub fn delete_value(&self, name: &str) -> Result<(), String> {
        let n = wide(name);
        match unsafe { RegDeleteValueW(self.0, n.as_ptr()) } {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            e => Err(err(e, name)),
        }
    }

    pub fn subkeys(&self) -> Vec<String> {
        self.checked_subkeys().unwrap_or_default()
    }

    pub fn checked_subkeys(&self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for i in 0.. {
            let mut buf = [0u16; 256];
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegEnumKeyExW(
                    self.0,
                    i,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r != ERROR_SUCCESS {
                return Err(err(r, "RegEnumKeyExW"));
            }
            out.push(String::from_utf16(&buf[..len as usize]).map_err(|e| e.to_string())?);
        }
        Ok(out)
    }

    /// Names of all values in this key.
    pub fn value_names(&self) -> Vec<String> {
        let mut out = Vec::new();
        let _ = self.collect_names(&mut out);
        out
    }

    pub fn collect_names(&self, out: &mut Vec<String>) -> Result<(), String> {
        for i in 0.. {
            let mut buf = [0u16; 16384];
            let mut len = buf.len() as u32;
            let r = unsafe {
                RegEnumValueW(
                    self.0,
                    i,
                    buf.as_mut_ptr(),
                    &mut len,
                    std::ptr::null(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                break;
            }
            if r != ERROR_SUCCESS {
                return Err(err(r, "RegEnumValueW"));
            }
            out.push(String::from_utf16(&buf[..len as usize]).map_err(|e| e.to_string())?);
        }
        Ok(())
    }

    /// True when the key has no values and no subkeys.
    pub fn is_empty(&self) -> bool {
        let (mut subkeys, mut values) = (0u32, 0u32);
        let r = unsafe {
            RegQueryInfoKeyW(
                self.0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
                &mut subkeys,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut values,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        r == ERROR_SUCCESS && subkeys == 0 && values == 0
    }
}

/// Move a key with all its values and subkeys to `to` (how Autoruns disables BHOs and similar).
pub fn move_key(hive: Hive, from: &str, to: &str) -> Result<(), String> {
    let src = Key::open(hive, from, false)?.ok_or_else(|| format!("{from}: not found"))?;
    // RegCopyTree copies the security descriptor too: the target needs full access, not just KEY_WRITE.
    let mut d: HKEY = std::ptr::null_mut();
    let tw = wide(to);
    let mut disposition = 0;
    let r = unsafe {
        RegCreateKeyExW(hive.raw(), tw.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS | KEY_WOW64_64KEY, std::ptr::null(), &mut d, &mut disposition)
    };
    if r != ERROR_SUCCESS {
        return Err(err(r, to));
    }
    let dst = Key(d);
    if disposition != REG_CREATED_NEW_KEY {
        return Err(format!("{to}: destination already exists"));
    }
    let r = unsafe { RegCopyTreeW(src.0, std::ptr::null(), dst.0) };
    if r != ERROR_SUCCESS {
        return Err(err(r, to));
    }
    drop(src);
    let (parent, name) = from.rsplit_once('\\').ok_or("bad key path")?;
    let mut h: HKEY = std::ptr::null_mut();
    let p = wide(parent);
    let r = unsafe { RegOpenKeyExW(hive.raw(), p.as_ptr(), 0, KEY_ALL_ACCESS | KEY_WOW64_64KEY, &mut h) };
    if r != ERROR_SUCCESS {
        return Err(err(r, parent));
    }
    let parent_key = Key(h);
    let n = wide(name);
    match unsafe { RegDeleteTreeW(parent_key.0, n.as_ptr()) } {
        ERROR_SUCCESS => Ok(()),
        e => Err(err(e, from)),
    }
}

/// Delete a key and everything under it (tests clean up their scratch keys with it).
#[cfg(test)]
pub fn delete_tree(hive: Hive, path: &str) -> Result<(), String> {
    let (parent, name) = path.rsplit_once('\\').ok_or("bad key path")?;
    let mut h: HKEY = std::ptr::null_mut();
    let p = wide(parent);
    let r = unsafe { RegOpenKeyExW(hive.raw(), p.as_ptr(), 0, KEY_ALL_ACCESS | KEY_WOW64_64KEY, &mut h) };
    if r != ERROR_SUCCESS {
        return Err(err(r, parent));
    }
    let k = Key(h);
    let n = wide(name);
    match unsafe { RegDeleteTreeW(k.0, n.as_ptr()) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(err(e, path)),
    }
}

pub fn key_exists(hive: Hive, path: &str) -> bool {
    matches!(Key::open(hive, path, false), Ok(Some(_)))
}

/// A failed or lossy read must never authorize a write or be journaled as absence.
pub fn read_exact(hive: Hive, path: &str, name: &str) -> Result<Option<Value>, String> {
    match Key::open(hive, path, false)? {
        Some(k) => k.exact(name),
        None => Ok(None),
    }
}

/// Read one value; missing key or value gives `None`.
pub fn read(hive: Hive, path: &str, name: &str) -> Option<Value> {
    Key::open(hive, path, false).ok().flatten()?.get(name).ok().flatten()
}

pub fn read_string(hive: Hive, path: &str, name: &str) -> Option<String> {
    match read(hive, path, name)? {
        Value::Sz(s) | Value::ExpandSz(s) => Some(s.trim().to_string()),
        Value::Dword(v) => Some(v.to_string()),
        _ => None,
    }
}

/// Read a number (REG_DWORD or a string with one) under HKEY_USERS, e.g. a service account's settings.
pub fn read_users_number(path: &str, name: &str) -> Option<u32> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_USERS, RRF_RT_REG_DWORD, RRF_RT_REG_SZ};
    let (p, n) = (wide(path), wide(name));
    let mut buf = [0u16; 32];
    let mut kind = 0u32;
    let mut len = std::mem::size_of_val(&buf) as u32;
    let rc = unsafe { RegGetValueW(HKEY_USERS, p.as_ptr(), n.as_ptr(), RRF_RT_REG_DWORD | RRF_RT_REG_SZ, &mut kind, buf.as_mut_ptr().cast(), &mut len) };
    if rc != 0 {
        return None;
    }
    if kind == REG_DWORD {
        Some(buf[0] as u32 | (buf[1] as u32) << 16)
    } else {
        String::from_utf16_lossy(&buf[..len as usize / 2]).trim_end_matches('\0').trim().parse().ok()
    }
}

/// Write `v`, or delete the value when `v` is `None`. Creates the key when needed.
pub fn write(hive: Hive, path: &str, name: &str, v: Option<&Value>) -> Result<(), String> {
    match v {
        Some(v) => Key::create(hive, path)?.set(name, v),
        None => match Key::open(hive, path, true)? {
            Some(k) => k.delete_value(name),
            None => Ok(()),
        },
    }
}

/// Delete `path` only if it is empty (used to undo keys we created).
pub fn delete_key_if_empty(hive: Hive, path: &str) -> Result<(), String> {
    let empty = match Key::open(hive, path, false)? {
        Some(k) => k.is_empty(),
        None => return Ok(()),
    };
    if !empty {
        return Ok(());
    }
    let p = wide(path);
    match unsafe { RegDeleteKeyExW(hive.raw(), p.as_ptr(), KEY_WOW64_64KEY, 0) } {
        ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
        e => Err(err(e, path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_number() {
        // A string value Windows always has for the default profile; a missing one gives None.
        assert!(read_users_number(r".DEFAULT\Control Panel\Keyboard", "KeyboardSpeed").is_some_and(|v| v <= 31));
        assert_eq!(read_users_number(r".DEFAULT\Control Panel\Keyboard", "FerroTuneNothing"), None);
    }

    const T: &str = r"Software\FerroTune\UnitTest";

    #[test]
    fn lossy_registry_data_is_not_absence_or_binary() {
        let path = format!(r"{T}Exact");
        let key = Key::create(Hive::Hkcu, &path).unwrap();
        let bytes = [42u8];
        let name = wide("unsupported");
        let rc = unsafe { RegSetValueExW(key.0, name.as_ptr(), 0, REG_NONE, bytes.as_ptr(), 1) };
        assert_eq!(rc, ERROR_SUCCESS);
        assert!(read_exact(Hive::Hkcu, &path, "unsupported").is_err());
        assert_eq!(read_exact(Hive::Hkcu, &path, "missing").unwrap(), None);
        key.delete_value("unsupported").unwrap();
        drop(key);
        delete_key_if_empty(Hive::Hkcu, &path).unwrap();
    }

    #[test]
    fn roundtrip_all_types() {
        let vals = [
            ("d", Value::Dword(42)),
            ("q", Value::Qword(1 << 40)),
            ("s", Value::Sz("привет".into())),
            ("e", Value::ExpandSz("%TEMP%\\x".into())),
            ("m", Value::MultiSz(vec!["a".into(), "bc".into()])),
            ("b", Value::Binary(vec![1, 2, 3])),
        ];
        for (n, v) in &vals {
            write(Hive::Hkcu, T, n, Some(v)).unwrap();
            assert_eq!(read(Hive::Hkcu, T, n).as_ref(), Some(v), "{n}");
            write(Hive::Hkcu, T, n, None).unwrap();
            assert_eq!(read(Hive::Hkcu, T, n), None);
        }
        delete_key_if_empty(Hive::Hkcu, T).unwrap();
        assert!(!key_exists(Hive::Hkcu, T));
        let _ = delete_key_if_empty(Hive::Hkcu, r"Software\FerroTune");
    }
}
