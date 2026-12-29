//! Everything that starts by itself, in the spirit of Microsoft's Autoruns, inside FerroTune:
//! sign-in programs, scheduled tasks, services, drivers, Explorer extensions and the places
//! viruses like to hide in. Written from scratch (Autoruns is closed source).
//!
//! Switching off never deletes anything and is always reversible:
//! - sign-in programs: Explorer\StartupApproved, the same bytes Task Manager writes;
//! - scheduled tasks: `schtasks /change /disable`;
//! - services: startup type "Disabled", the previous type is remembered;
//! - Store apps: the same switch as Settings → Apps → Startup;
//! - Explorer extensions: Windows' own "Shell Extensions\Blocked" list.
//!
//! Windows' own entries and drivers are shown but cannot be switched off here: a wrong click
//! there can leave Windows unable to start.

use std::path::{Path, PathBuf};

use crate::autostart::{self, expand_env};
use crate::reg::{Hive, Key, Value};
use crate::svc::{self, Start};
use crate::sys::l;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cat {
    Logon = 0,
    Tasks = 1,
    Services = 2,
    Drivers = 3,
    Explorer = 4,
    Checks = 5,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Approved(autostart::Entry),
    Task(String),
    Service(String),
    ShellExt(String),
    /// A Store app's startup task: its key under HKCU, the value is `State`.
    StoreTask(String),
    /// Autoruns' way: the value / key lives in `parent` when on and in `parent\AutorunsDisabled` when off.
    Moved { hive: Hive, parent: String, name: String, key: bool },
    ReadOnly,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub cat: Cat,
    pub name: String,
    /// Command line, image path or what was found.
    pub detail: String,
    pub location: String,
    pub image: Option<PathBuf>,
    pub enabled: bool,
    /// Part of Windows itself: hidden unless "show Windows entries" is on, never switchable.
    pub windows: bool,
    /// What it is: the task's or service's own description, else the file's description.
    pub desc: String,
    /// Shown publisher: the company in the file's version info, else the signer; "" = not checked yet.
    pub publisher: String,
    pub signed: bool,
    /// Something to look at: file missing, unsigned, a changed system value.
    pub flag: String,
    pub kind: Kind,
}

impl Item {
    fn new(cat: Cat, name: String, detail: String, location: &str, image: Option<PathBuf>, enabled: bool, kind: Kind) -> Item {
        Item {
            cat,
            name,
            detail,
            location: location.to_string(),
            image,
            enabled,
            windows: false,
            desc: String::new(),
            publisher: String::new(),
            signed: false,
            flag: String::new(),
            kind,
        }
    }

    pub fn can_toggle(&self) -> bool {
        !self.windows && !matches!(self.kind, Kind::ReadOnly)
    }
}

fn win_dir() -> PathBuf {
    PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
}

/// Program or driver file from a command line / ImagePath:
/// `"C:\x\a.exe" -arg`, `C:\x\a.exe -arg`, `\SystemRoot\System32\drivers\x.sys`, `\??\C:\x.sys`, `system32\x.sys`.
pub fn image_of(raw: &str) -> Option<PathBuf> {
    split_command(raw).map(|(p, _)| p)
}

/// The program of a command line (full path) and its arguments.
pub(crate) fn split_command(raw: &str) -> Option<(PathBuf, String)> {
    const EXT: &[&str] = &[".exe", ".sys", ".dll", ".com", ".scr", ".bat", ".cmd", ".vbs", ".vbe", ".js", ".jse", ".wsf", ".ps1", ".hta", ".cpl", ".pif"];
    let s = expand_env(raw.trim());
    let s = s.strip_prefix(r"\??\").unwrap_or(&s).to_string();
    let (path, rest) = if let Some(r) = s.strip_prefix('"') {
        let (p, rest) = r.split_once('"').unwrap_or((r, ""));
        (p.to_string(), rest.to_string())
    } else {
        // The first extension that ends a word: "C:\foo.company\a b.exe -x" is a b.exe, not "C:\foo.com".
        let low = s.to_ascii_lowercase();
        let end = EXT
            .iter()
            .flat_map(|e| low.match_indices(e).map(|(i, m)| i + m.len()))
            .filter(|&e| low[e..].chars().next().is_none_or(|c| c.is_whitespace() || c == ',' || c == '"'))
            .min()
            // No extension ("cmd /c ..."): the first word, unless it is a path with spaces.
            .unwrap_or_else(|| if low.contains('\\') { s.len() } else { low.find(char::is_whitespace).unwrap_or(s.len()) });
        (s[..end].trim().to_string(), s[end..].to_string())
    };
    if path.is_empty() {
        return None;
    }
    let low = path.to_ascii_lowercase();
    let p = if low.starts_with(r"\systemroot\") {
        win_dir().join(&path[r"\systemroot\".len()..])
    } else if low.starts_with(r"system32\") || low.starts_with(r"syswow64\") {
        win_dir().join(&path)
    } else {
        PathBuf::from(&path)
    };
    let p = if p.is_absolute() { p } else { find_program(&path) };
    Some((p, rest.trim().to_string()))
}

/// A bare name ("explorer.exe", "cmd") the way Windows looks it up: System32, Windows, PATH.
fn find_program(name: &str) -> PathBuf {
    let sys = win_dir().join("System32");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs = [sys.clone(), win_dir()].into_iter().chain(std::env::split_paths(&path));
    for d in dirs {
        for n in [name.to_string(), format!("{name}.exe")] {
            let p = d.join(&n);
            if p.is_file() {
                return p;
            }
        }
    }
    sys.join(name)
}

/// Windows programs that only run something else: what matters is their argument.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Host {
    /// rundll32, regsvr32: load a DLL.
    Dll,
    /// cmd, PowerShell, script hosts: run a command or a script.
    Script,
}

fn host_of(img: &Path) -> Option<Host> {
    let name = img.file_stem()?.to_string_lossy().to_ascii_lowercase();
    match name.as_str() {
        "rundll32" | "regsvr32" => Some(Host::Dll),
        "cmd" | "powershell" | "pwsh" | "wscript" | "cscript" | "mshta" | "conhost" | "forfiles" => Some(Host::Script),
        _ => None,
    }
}

/// The DLL in `rundll32 /d "C:\x\a.dll",Entry` (switches skipped).
fn hosted_dll(args: &str) -> Option<PathBuf> {
    let mut rest = args.trim_start();
    while rest.starts_with('/') || rest.starts_with('-') {
        rest = rest.split_once(char::is_whitespace)?.1.trim_start();
    }
    let dll = match rest.strip_prefix('"') {
        Some(r) => r.split('"').next()?,
        None => rest.split(',').next()?.trim(),
    };
    let dll = expand_env(dll);
    if dll.is_empty() {
        return None;
    }
    let p = PathBuf::from(&dll);
    Some(if p.is_absolute() {
        p
    } else {
        let p = find_program(&dll);
        if p.extension().is_none() { p.with_extension("dll") } else { p }
    })
}

/// The program a .lnk shortcut starts (from its LinkInfo block; None for shell items and Store apps).
pub(crate) fn lnk_target(p: &Path) -> Option<PathBuf> {
    let b = std::fs::read(p).ok()?;
    let u16_at = |i: usize| b.get(i..i + 2).map(|x| u16::from_le_bytes([x[0], x[1]]) as usize);
    let u32_at = |i: usize| b.get(i..i + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize);
    if u32_at(0)? != 0x4C {
        return None;
    }
    let flags = u32_at(0x14)?;
    let mut at = 0x4C;
    if flags & 1 != 0 {
        at += 2 + u16_at(at)?; // the shell item list
    }
    if flags & 2 == 0 {
        return None;
    }
    let (header, info_flags) = (u32_at(at + 4)?, u32_at(at + 8)?);
    if info_flags & 1 == 0 {
        return None; // on a network share
    }
    let text = if header >= 0x24 {
        let start = at + u32_at(at + 0x1C)?;
        let w: Vec<u16> = b.get(start..)?.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&c| c != 0).collect();
        String::from_utf16_lossy(&w)
    } else {
        let start = at + u32_at(at + 0x10)?;
        let raw: Vec<u8> = b.get(start..)?.iter().copied().take_while(|&c| c != 0).collect();
        ansi(&raw)
    };
    let p = PathBuf::from(text);
    p.is_absolute().then_some(p)
}

fn ansi(b: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{MultiByteToWideChar, CP_ACP};
    if b.is_empty() {
        return String::new();
    }
    let mut w = vec![0u16; b.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), w.len() as i32) };
    String::from_utf16_lossy(&w[..n.max(0) as usize])
}

/// (CompanyName, FileDescription) from a file's version resource.
pub fn version_info(p: &Path) -> (String, String) {
    use windows_sys::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
    let w = crate::sys::wide(&p.to_string_lossy());
    unsafe {
        let size = GetFileVersionInfoSizeW(w.as_ptr(), std::ptr::null_mut());
        if size == 0 {
            return Default::default();
        }
        let mut buf = vec![0u8; size as usize];
        if GetFileVersionInfoW(w.as_ptr(), 0, size, buf.as_mut_ptr() as *mut _) == 0 {
            return Default::default();
        }
        let mut langs: Vec<(u16, u16)> = Vec::new();
        let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
        if VerQueryValueW(buf.as_ptr() as *const _, crate::sys::wide(r"\VarFileInfo\Translation").as_ptr(), &mut ptr, &mut len) != 0 && len >= 4 {
            let pairs = std::slice::from_raw_parts(ptr as *const u16, len as usize / 2);
            langs.extend(pairs.chunks_exact(2).map(|c| (c[0], c[1])));
        }
        langs.extend([(0x0409, 0x04B0), (0x0409, 0x04E4), (0x0000, 0x04B0)]);
        let get = |name: &str| -> String {
            for (lang, cp) in &langs {
                let q = crate::sys::wide(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\{name}"));
                let (mut p, mut n) = (std::ptr::null_mut(), 0u32);
                if VerQueryValueW(buf.as_ptr() as *const _, q.as_ptr(), &mut p, &mut n) != 0 && n > 1 {
                    let s = String::from_utf16_lossy(std::slice::from_raw_parts(p as *const u16, n as usize)).trim_end_matches('\0').trim().to_string();
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
            String::new()
        };
        (get("CompanyName"), get("FileDescription"))
    }
}

/// Signed by Windows itself (not a WHQL driver vendor, not another Microsoft product).
fn is_os_signer(who: &str) -> bool {
    who == "Microsoft Windows" || who == "Microsoft Windows Publisher"
}

/// "@%SystemRoot%\system32\x.dll,-100" → the real text.
fn indirect(s: &str) -> String {
    // Task XML wraps resource strings as $(@file,-id).
    let s = s.strip_prefix("$(").and_then(|r| r.strip_suffix(')')).unwrap_or(s);
    if !s.starts_with('@') {
        return s.to_string();
    }
    let src = crate::sys::wide(s);
    let mut buf = [0u16; 512];
    let hr = unsafe { windows_sys::Win32::UI::Shell::SHLoadIndirectString(src.as_ptr(), buf.as_mut_ptr(), buf.len() as u32, std::ptr::null()) };
    if hr >= 0 {
        crate::sys::from_wide(&buf)
    } else {
        String::new()
    }
}

fn read_str(k: &Key, name: &str) -> Option<String> {
    match k.get(name) {
        Ok(Some(Value::Sz(s))) | Ok(Some(Value::ExpandSz(s))) => Some(s),
        _ => None,
    }
}

fn read_dword(k: &Key, name: &str) -> Option<u32> {
    match k.get(name) {
        Ok(Some(Value::Dword(v))) => Some(v),
        _ => None,
    }
}

// ───────────────────────────── sign-in ─────────────────────────────

const AR_OFF: &str = "AutorunsDisabled";

fn logon() -> Vec<Item> {
    let mut out: Vec<Item> = autostart::list()
        .into_iter()
        .map(|e| {
            let image = match &e.target {
                Some(t) => Some(t.clone()),
                None => lnk_target(Path::new(&e.command)),
            };
            Item::new(Cat::Logon, e.name.clone(), e.command.clone(), &e.location.clone(), image, e.enabled, Kind::Approved(e))
        })
        .collect();
    // Run entries switched off in Sysinternals Autoruns (moved to Run\AutorunsDisabled).
    for (hive, path, loc) in [
        (Hive::Hkcu, r"Software\Microsoft\Windows\CurrentVersion\Run", l("Реестр · пользователь · выключено в Autoruns", "Registry · user · off in Autoruns")),
        (Hive::Hklm, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run", l("Реестр · все пользователи · выключено в Autoruns", "Registry · all users · off in Autoruns")),
        (Hive::Hklm, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run", l("Реестр · 32-бит · выключено в Autoruns", "Registry · 32-bit · off in Autoruns")),
    ] {
        let Ok(Some(k)) = Key::open(hive, &format!(r"{path}\{AR_OFF}"), false) else { continue };
        for name in k.value_names() {
            let cmd = read_str(&k, &name).unwrap_or_default();
            let image = image_of(&expand_env(&cmd));
            out.push(Item::new(Cat::Logon, name.clone(), cmd, loc, image, false, Kind::Moved { hive, parent: path.into(), name, key: false }));
        }
    }
    // Rarer places with the same effect. Switched off the same way: moved to AutorunsDisabled.
    const RUN_ONCE: &str = r"Software\Microsoft\Windows\CurrentVersion\RunOnce";
    const POLICY_RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer\Run";
    for (hive, path, loc) in [
        (Hive::Hkcu, RUN_ONCE, l("Реестр · один раз при следующем входе", "Registry · once at the next sign-in")),
        (Hive::Hklm, RUN_ONCE, l("Реестр · один раз при следующем входе · все", "Registry · once at the next sign-in · all users")),
        (Hive::Hklm, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\RunOnce", l("Реестр · один раз при следующем входе · 32-бит", "Registry · once at the next sign-in · 32-bit")),
        (Hive::Hkcu, POLICY_RUN, l("Реестр · политика · пользователь", "Registry · policy · user")),
        (Hive::Hklm, POLICY_RUN, l("Реестр · политика · все пользователи", "Registry · policy · all users")),
    ] {
        for (key, enabled) in [(path.to_string(), true), (format!(r"{path}\{AR_OFF}"), false)] {
            let Ok(Some(k)) = Key::open(hive, &key, false) else { continue };
            for name in k.value_names().into_iter().filter(|n| !n.is_empty()) {
                let cmd = read_str(&k, &name).unwrap_or_default();
                let image = image_of(&cmd);
                out.push(Item::new(Cat::Logon, name.clone(), cmd, loc, image, enabled, Kind::Moved { hive, parent: path.into(), name, key: false }));
            }
        }
    }
    out.extend(store_tasks());
    // Active Setup: runs once for every new user at sign-in. View only.
    for base in [r"SOFTWARE\Microsoft\Active Setup\Installed Components", r"SOFTWARE\WOW6432Node\Microsoft\Active Setup\Installed Components"] {
        let Ok(Some(root)) = Key::open(Hive::Hklm, base, false) else { continue };
        for id in root.subkeys() {
            let Ok(Some(k)) = Key::open(Hive::Hklm, &format!(r"{base}\{id}"), false) else { continue };
            let Some(stub) = read_str(&k, "StubPath").filter(|s| !s.trim().is_empty()) else { continue };
            if read_dword(&k, "IsInstalled") == Some(0) {
                continue;
            }
            // Legacy entries hold just switches ("/UserInstall", "U"): they start no file of their own.
            if !stub.contains('\\') {
                continue;
            }
            let name = read_str(&k, "").map(|d| indirect(&d)).filter(|d| !d.is_empty()).unwrap_or(id.clone());
            let image = image_of(&expand_env(&stub));
            out.push(Item::new(
                Cat::Logon,
                name,
                stub,
                l("Active Setup · один раз для каждого нового пользователя", "Active Setup · once for every new user"),
                image,
                true,
                Kind::ReadOnly,
            ));
        }
    }
    out
}

const APP_MODEL: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel";

/// Startup tasks of Microsoft Store apps (Settings → Apps → Startup shows them too).
fn store_tasks() -> Vec<Item> {
    let mut out = Vec::new();
    let data = format!(r"{APP_MODEL}\SystemAppData");
    let Ok(Some(root)) = Key::open(Hive::Hkcu, &data, false) else { return out };
    // Names of the installed packages: Repository\Packages\<full name>\DisplayName.
    let repo = format!(r"{APP_MODEL}\Repository\Packages");
    let packages = Key::open(Hive::Hkcu, &repo, false).ok().flatten().map(|k| k.subkeys()).unwrap_or_default();
    for family in root.subkeys() {
        let Ok(Some(app)) = Key::open(Hive::Hkcu, &format!(r"{data}\{family}"), false) else { continue };
        for task in app.subkeys() {
            let path = format!(r"{data}\{family}\{task}");
            let Some(state) = Key::open(Hive::Hkcu, &path, false).ok().flatten().and_then(|k| read_dword(&k, "State")) else { continue };
            let Some((base, publisher)) = family.rsplit_once('_') else { continue };
            // Left over from an app that is gone: nothing to start.
            let Some(full) = packages.iter().find(|p| p.starts_with(&format!("{base}_")) && p.ends_with(&format!("_{publisher}"))) else { continue };
            let title = crate::reg::read_string(Hive::Hkcu, &format!(r"{repo}\{full}"), "DisplayName").map(|d| indirect(&d)).filter(|d| !d.is_empty() && !d.starts_with("ms-resource")).unwrap_or_else(|| base.rsplit('.').next().unwrap_or(base).to_string());
            // 0 off, 1 off by the user, 2 on, 3 off by policy, 4 on by policy.
            let policy = state > 2;
            let mut it = Item::new(
                Cat::Logon,
                title,
                format!("{full} · {task}"),
                if policy { l("Приложение Microsoft Store · задано политикой", "Microsoft Store app · set by policy") } else { l("Приложение Microsoft Store", "Microsoft Store app") },
                None,
                matches!(state, 2 | 4),
                if policy { Kind::ReadOnly } else { Kind::StoreTask(path) },
            );
            it.publisher = "Microsoft Store".into();
            it.signed = true; // Store packages are always signed, Windows does not install others
            out.push(it);
        }
    }
    out
}

fn set_store_task(path: &str, on: bool) -> Result<(), String> {
    // What the switch in Settings writes: 2 = on, 1 = switched off by the user.
    let once = if on { Some(Value::Dword(1)) } else { crate::reg::read_exact(Hive::Hkcu, path, "UserEnabledStartupOnce")? };
    crate::tweaks::startup_switch(Hive::Hkcu, path, on, &[
        ("State", Some(Value::Dword(if on { 2 } else { 1 }))),
        ("UserEnabledStartupOnce", once),
    ], |v| match v {
        Some(Value::Dword(n @ 0..=2)) => Some(*n == 2),
        _ => None,
    })
}

fn set_moved(hive: Hive, parent: &str, name: &str, key: bool, on: bool) -> Result<(), String> {
    let off = format!(r"{parent}\{AR_OFF}");
    let (from, to) = if on { (off.as_str(), parent) } else { (parent, off.as_str()) };
    if key {
        crate::reg::move_key(hive, &format!(r"{from}\{name}"), &format!(r"{to}\{name}"))
    } else {
        let src = Key::open(hive, from, true)?.ok_or_else(|| format!("{from}: not found"))?;
        let v = src.exact(name)?.ok_or_else(|| format!("{name}: not found"))?;
        let dst = Key::create(hive, to)?;
        if dst.exact(name)?.is_some() {
            return Err(format!("{to}: {name} already exists"));
        }
        dst.set(name, &v)?;
        if src.exact(name)?.as_ref() != Some(&v) {
            return Err(format!("{name}: source changed"));
        }
        if let Err(e) = src.delete_value(name) {
            if dst.exact(name)?.as_ref() == Some(&v) {
                dst.delete_value(name)?;
            }
            return Err(e);
        }
        Ok(())
    }
}

// ───────────────────────────── Internet Explorer add-ons ─────────────────────────────

/// Browser Helper Objects: DLLs Internet Explorer (and IE mode) loads, e.g. Microsoft's IEToEdge.
fn bhos() -> Vec<Item> {
    let mut out = Vec::new();
    for (base, wow) in [
        (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\Browser Helper Objects", false),
        (r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Explorer\Browser Helper Objects", true),
    ] {
        for (parent, enabled) in [(base.to_string(), true), (format!(r"{base}\{AR_OFF}"), false)] {
            let Ok(Some(root)) = Key::open(Hive::Hklm, &parent, false) else { continue };
            for id in root.subkeys().into_iter().filter(|s| s != AR_OFF) {
                let title = Key::open(Hive::Hklm, &format!(r"{parent}\{id}"), false)
                    .ok()
                    .flatten()
                    .and_then(|k| read_str(&k, ""))
                    .or_else(|| Key::open(Hive::Hklm, &format!(r"SOFTWARE\Classes\CLSID\{id}"), false).ok().flatten().and_then(|k| read_str(&k, "")))
                    .filter(|t| !t.is_empty())
                    .unwrap_or(id.clone());
                let dll = if wow { clsid_dll_wow(&id).or_else(|| clsid_dll(&id)) } else { clsid_dll(&id) };
                let loc = if wow { l("Надстройка Internet Explorer · 32-бит", "Internet Explorer add-on · 32-bit") } else { l("Надстройка Internet Explorer", "Internet Explorer add-on") };
                let detail = dll.as_ref().map(|d| d.display().to_string()).unwrap_or(id.clone());
                out.push(Item::new(Cat::Explorer, title, detail, loc, dll, enabled, Kind::Moved { hive: Hive::Hklm, parent: base.into(), name: id, key: true }));
            }
        }
    }
    out
}

fn clsid_dll_wow(clsid: &str) -> Option<PathBuf> {
    let k = Key::open(Hive::Hklm, &format!(r"SOFTWARE\WOW6432Node\Classes\CLSID\{clsid}\InprocServer32"), false).ok().flatten()?;
    read_str(&k, "").and_then(|d| image_of(&format!("\"{}\"", expand_env(d.trim_matches('"')))))
}

// ───────────────────────────── scheduled tasks ─────────────────────────────

fn tag<'a>(xml: &'a str, t: &str) -> Option<&'a str> {
    // <Exec> or <Exec id="...">, but not <Executable>.
    let open = format!("<{t}");
    let i = xml.match_indices(&open).find_map(|(i, m)| {
        let rest = &xml[i + m.len()..];
        let end = rest.find('>')?;
        (rest.starts_with('>') || rest.starts_with(char::is_whitespace)).then_some(i + m.len() + end + 1)
    })?;
    let j = xml[i..].find(&format!("</{t}>"))?;
    Some(&xml[i..i + j])
}

fn unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

pub(crate) fn read_xml(p: &Path) -> Option<String> {
    let b = std::fs::read(p).ok()?;
    if b.len() >= 2 && b[0] == 0xFF && b[1] == 0xFE {
        let w: Vec<u16> = b[2..].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Some(String::from_utf16_lossy(&w))
    } else {
        Some(String::from_utf8_lossy(&b).trim_start_matches('\u{feff}').to_string())
    }
}

fn trigger_text(xml: &str) -> String {
    let mut t = Vec::new();
    for (k, ru, en) in [
        ("<LogonTrigger", "при входе", "at sign-in"),
        ("<BootTrigger", "при запуске Windows", "at boot"),
        ("<CalendarTrigger", "по расписанию", "on a schedule"),
        ("<TimeTrigger", "в заданное время", "at a set time"),
        ("<IdleTrigger", "при простое", "when idle"),
        ("<EventTrigger", "по событию", "on an event"),
        ("<SessionStateChangeTrigger", "при входе/разблокировке", "on unlock/connect"),
        ("<RegistrationTrigger", "при создании", "when created"),
    ] {
        if xml.contains(k) {
            t.push(l(ru, en));
        }
    }
    if t.is_empty() {
        l("вручную", "manually").to_string()
    } else {
        t.join(", ")
    }
}

fn task_enabled(xml: &str) -> bool {
    !matches!(tag(xml, "Settings").and_then(|s| tag(s, "Enabled")).map(str::trim), Some("false" | "0"))
}

pub(crate) fn tasks() -> Vec<Item> {
    use std::os::windows::fs::MetadataExt;
    let root = crate::nvidia::system_tool("Tasks");
    if crate::sys::safe_path(&root).is_err() { return Vec::new(); }
    let mut out = Vec::new();
    let mut stack = vec![root.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(meta) = e.metadata() else { continue };
            if meta.file_attributes() & 0x400 != 0 { continue; }
            let p = e.path();
            if meta.is_dir() {
                stack.push(p);
                continue;
            }
            let Some(xml) = read_xml(&p) else { continue };
            let rel = p.strip_prefix(&root).map(|r| format!(r"\{}", r.display())).unwrap_or_default();
            let enabled = task_enabled(&xml);
            let (detail, image) = match tag(&xml, "Exec") {
                Some(exec) => {
                    let cmd = unescape(tag(exec, "Command").unwrap_or("").trim());
                    let args = unescape(tag(exec, "Arguments").unwrap_or("").trim());
                    let quoted = if cmd.starts_with('"') { cmd.clone() } else { format!("\"{cmd}\"") };
                    (format!("{cmd} {args}").trim().to_string(), image_of(&quoted))
                }
                None if xml.contains("<ComHandler") => {
                    let id = tag(&xml, "ClassId").unwrap_or("").trim().to_string();
                    let dll = clsid_dll(&id);
                    match (&dll, packaged_com(&id)) {
                        (Some(d), _) => (d.display().to_string(), dll.clone()),
                        (None, Some(pkg)) => (pkg, None),
                        (None, None) => (id, None),
                    }
                }
                None => (String::new(), None),
            };
            let short = rel.rsplit('\\').next().unwrap_or(&rel).to_string();
            let folder = rel[..rel.len() - short.len()].trim_end_matches('\\');
            let loc = if folder.is_empty() { trigger_text(&xml) } else { format!("{} · {folder}", trigger_text(&xml)) };
            let lower = rel.to_lowercase();
            // Handlers without a file of their own: Windows' when they live in a system package or Windows' task folders.
            let windows = image.is_none()
                && (lower.starts_with(r"\microsoft\windows\") || lower.starts_with(r"\softlanding\") || detail.starts_with("MicrosoftWindows.") || detail.starts_with("Microsoft.Windows."));
            let mut it = Item::new(Cat::Tasks, short, detail, &loc, image, enabled, Kind::Task(rel.clone()));
            it.windows = windows;
            it.desc = tag(&xml, "Description").map(|d| indirect(&unescape(d.trim()))).unwrap_or_default();
            out.push(it);
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

fn set_task(path: &str, on: bool) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(crate::nvidia::system_tool("schtasks.exe"))
        .args(["/change", "/tn", path, if on { "/enable" } else { "/disable" }])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("schtasks: {}", String::from_utf8_lossy(&out.stderr).trim()))
    }
}

// ───────────────────────────── services and drivers ─────────────────────────────

const SERVICES: &str = r"SYSTEM\CurrentControlSet\Services";
const SVC_NOTE: &str = r"SOFTWARE\FerroTune\StartupServices";

pub(crate) fn services_and_drivers() -> Vec<Item> {
    let mut out = Vec::new();
    let Ok(Some(root)) = Key::open(Hive::Hklm, SERVICES, false) else { return out };
    for name in root.subkeys() {
        let Ok(Some(k)) = Key::open(Hive::Hklm, &format!(r"{SERVICES}\{name}"), false) else { continue };
        let (Some(ty), Some(start)) = (read_dword(&k, "Type"), read_dword(&k, "Start")) else { continue };
        let display = read_str(&k, "DisplayName").map(|d| indirect(&d)).filter(|d| !d.is_empty()).unwrap_or_else(|| name.clone());
        let image_path = read_str(&k, "ImagePath").unwrap_or_default();
        if ty & 0x30 != 0 && ty & 0x40 == 0 {
            // Win32 services (not per-user templates): automatic ones, plus ones someone switched off.
            let delayed = read_dword(&k, "DelayedAutostart") == Some(1);
            if start < 2 {
                continue;
            }
            let dll = Key::open(Hive::Hklm, &format!(r"{SERVICES}\{name}\Parameters"), false)
                .ok()
                .flatten()
                .and_then(|p| read_str(&p, "ServiceDll"))
                .or_else(|| read_str(&k, "ServiceDll"));
            let image = dll.as_deref().map(|d| image_of(&format!("\"{}\"", expand_env(d)))).unwrap_or_else(|| image_of(&image_path));
            let loc = if start == 4 {
                l("служба · выключена", "service · disabled")
            } else if start == 3 {
                l("служба · вручную (запускается по требованию)", "service · manual (starts on demand)")
            } else if delayed {
                l("служба · автоматически (отложенный запуск)", "service · automatic (delayed)")
            } else {
                l("служба · автоматически", "service · automatic")
            };
            let mut it = Item::new(Cat::Services, display, image_path.clone(), &format!("{loc} · {name}"), image, start != 4, Kind::Service(name.clone()));
            it.desc = read_str(&k, "Description").map(|d| indirect(&d)).unwrap_or_default();
            // Disabled Windows services are someone's tweak, not interesting here unless shown with Windows entries.
            it.windows = image_path.to_lowercase().contains(r"\system32\svchost.exe") && dll.is_some();
            out.push(it);
        } else if ty & 0x3 != 0 {
            let raw = if image_path.is_empty() { format!(r"System32\drivers\{name}.sys") } else { image_path.clone() };
            let when = match start {
                0 => l("драйвер · при загрузке", "driver · boot"),
                1 => l("драйвер · системный", "driver · system"),
                2 => l("драйвер · автоматически", "driver · automatic"),
                3 => l("драйвер · по требованию", "driver · on demand"),
                _ => l("драйвер · выключен", "driver · disabled"),
            };
            let mut it = Item::new(Cat::Drivers, display, raw.clone(), &format!("{when} · {name}"), image_of(&raw), start != 4, Kind::ReadOnly);
            it.desc = read_str(&k, "Description").map(|d| indirect(&d)).unwrap_or_default();
            out.push(it);
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

fn set_service(name: &str, on: bool) -> Result<(), String> {
    let cur = svc::get(name)?.ok_or_else(|| format!("{name}: not installed"))?;
    if matches!(cur, Start::Other(_)) {
        return Err(format!("{name}: unsupported startup type"));
    }
    if (cur != Start::Disabled) == on { return Ok(()); }
    if on {
        let prev = match crate::reg::read_exact(Hive::Hklm, SVC_NOTE, name)? {
            Some(Value::Sz(v)) => Some(v),
            None => None,
            _ => return Err(format!("{name}: invalid startup backup")),
        };
        let start = match prev.as_deref() {
            Some("AutomaticDelayed") => Start::AutomaticDelayed,
            Some("Manual") => Start::Manual,
            Some("Automatic") | None => Start::Automatic,
            _ => return Err(format!("{name}: invalid startup backup")),
        };
        if let Err(e) = svc::set(name, start) {
            // The base type can change before the delayed-start flag fails.
            if matches!(svc::get(name), Ok(Some(now)) if now != cur) {
                svc::set(name, cur).map_err(|restore| format!("{e} | {restore}"))?;
            }
            return Err(e);
        }
        crate::tweaks::write_checked(Hive::Hklm, SVC_NOTE, name, None)
    } else {
        let word = match cur {
            Start::AutomaticDelayed => "AutomaticDelayed",
            Start::Manual => "Manual",
            _ => "Automatic",
        };
        crate::tweaks::write_checked(Hive::Hklm, SVC_NOTE, name, Some(&Value::Sz(word.into())))?;
        svc::set(name, Start::Disabled)
    }
}

// ───────────────────────────── Explorer extensions ─────────────────────────────

const BLOCKED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Shell Extensions\Blocked";

fn clsid_dll(clsid: &str) -> Option<PathBuf> {
    for hive in [Hive::Hklm, Hive::Hkcu] {
        for server in ["InprocServer32", "LocalServer32"] {
            let Ok(Some(k)) = Key::open(hive, &format!(r"SOFTWARE\Classes\CLSID\{clsid}\{server}"), false) else { continue };
            if let Some(d) = read_str(&k, "").filter(|d| !d.trim().is_empty()) {
                // A library is the whole value; a program may have arguments.
                let raw = if server == "InprocServer32" { format!("\"{}\"", d.trim_matches('"')) } else { d };
                return image_of(&raw);
            }
        }
    }
    None
}

/// The package that serves a packaged COM class (Windows 11 shell parts live in such packages).
fn packaged_com(clsid: &str) -> Option<String> {
    let k = Key::open(Hive::Hklm, &format!(r"SOFTWARE\Classes\PackagedCom\ClassIndex\{clsid}"), false).ok().flatten()?;
    k.subkeys().into_iter().next().map(|full| full.split('_').next().unwrap_or(&full).to_string())
}

fn explorer() -> Vec<Item> {
    let mut out: Vec<Item> = Vec::new();
    let blocked: Vec<String> = Key::open(Hive::Hklm, BLOCKED, false).ok().flatten().map(|k| k.value_names()).unwrap_or_default();
    let spots = [
        (r"SOFTWARE\Classes\*\shellex\ContextMenuHandlers", l("меню по правой кнопке · файлы", "right-click menu · files")),
        (r"SOFTWARE\Classes\AllFilesystemObjects\shellex\ContextMenuHandlers", l("меню по правой кнопке · всё", "right-click menu · everything")),
        (r"SOFTWARE\Classes\Directory\shellex\ContextMenuHandlers", l("меню по правой кнопке · папки", "right-click menu · folders")),
        (r"SOFTWARE\Classes\Directory\Background\shellex\ContextMenuHandlers", l("меню по правой кнопке · фон папки", "right-click menu · folder background")),
        (r"SOFTWARE\Classes\Folder\shellex\ContextMenuHandlers", l("меню по правой кнопке · папки", "right-click menu · folders")),
        (r"SOFTWARE\Classes\Drive\shellex\ContextMenuHandlers", l("меню по правой кнопке · диски", "right-click menu · drives")),
        (r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\ShellIconOverlayIdentifiers", l("значки поверх файлов", "icon overlays")),
    ];
    for (hive, path, loc) in spots.into_iter().flat_map(|(p, loc)| [(Hive::Hklm, p, loc), (Hive::Hkcu, p, loc)]) {
        let Ok(Some(k)) = Key::open(hive, path, false) else { continue };
        for sub in k.subkeys() {
            let clsid = if sub.starts_with('{') {
                sub.clone()
            } else {
                match Key::open(hive, &format!(r"{path}\{sub}"), false).ok().flatten().and_then(|s| read_str(&s, "")) {
                    Some(c) if c.starts_with('{') => c,
                    _ => continue,
                }
            };
            if out.iter().any(|i| matches!(&i.kind, Kind::ShellExt(c) if c.eq_ignore_ascii_case(&clsid))) {
                continue;
            }
            let Some(dll) = clsid_dll(&clsid) else { continue };
            let enabled = !blocked.iter().any(|b| b.eq_ignore_ascii_case(&clsid));
            let name = sub.trim().trim_start_matches(' ').to_string();
            out.push(Item::new(Cat::Explorer, name, dll.display().to_string(), loc, Some(dll), enabled, Kind::ShellExt(clsid)));
        }
    }
    out.sort_by_key(|i| i.name.to_lowercase());
    out
}

fn set_shell_ext(clsid: &str, on: bool) -> Result<(), String> {
    crate::tweaks::startup_switch(Hive::Hklm, BLOCKED, on, &[(clsid, (!on).then(|| Value::Sz(String::new())))], |v| Some(v.is_none()))
}

// ───────────────────────────── places viruses use ─────────────────────────────

fn checks() -> Vec<Item> {
    let mut out = Vec::new();
    let ok = |name: &str, detail: String, flag: Option<&str>| {
        let mut it = Item::new(Cat::Checks, name.to_string(), detail, "", None, true, Kind::ReadOnly);
        it.flag = flag.unwrap_or("").to_string();
        it
    };
    const WL: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon";
    let shell = crate::reg::read_string(Hive::Hklm, WL, "Shell").unwrap_or_default();
    let bad_shell = !shell.trim().eq_ignore_ascii_case("explorer.exe");
    out.push(ok(
        l("Оболочка Windows (Winlogon Shell)", "Windows shell (Winlogon Shell)"),
        shell.clone(),
        bad_shell.then_some(l("ожидалось explorer.exe: проверь, что запускается вместо Проводника", "expected explorer.exe: check what starts instead of Explorer")),
    ));
    let user_shell = crate::reg::read_string(Hive::Hkcu, WL, "Shell");
    if let Some(s) = user_shell.filter(|s| !s.trim().is_empty()) {
        out.push(ok(l("Оболочка для пользователя", "Per-user shell"), s, Some(l("здесь обычно пусто", "this is normally empty"))));
    }
    let userinit = crate::reg::read_string(Hive::Hklm, WL, "Userinit").unwrap_or_default();
    let parts: Vec<&str> = userinit.split(',').map(str::trim).filter(|p| !p.is_empty()).collect();
    let bad_ui = parts.len() != 1 || !parts[0].to_lowercase().ends_with(r"\system32\userinit.exe");
    out.push(ok(
        "Userinit",
        userinit.clone(),
        bad_ui.then_some(l("ожидался только userinit.exe: лишняя программа стартует при каждом входе", "expected only userinit.exe: an extra program starts at every sign-in")),
    ));
    const AI: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Windows";
    let dlls = crate::reg::read_string(Hive::Hklm, AI, "AppInit_DLLs").unwrap_or_default();
    let load = crate::reg::read(Hive::Hklm, AI, "LoadAppInit_DLLs") == Some(Value::Dword(1));
    out.push(ok(
        "AppInit_DLLs",
        if dlls.trim().is_empty() { l("пусто", "empty").to_string() } else { dlls.clone() },
        (load && !dlls.trim().is_empty()).then_some(l("эти библиотеки грузятся в каждую программу", "these libraries load into every program")),
    ));
    const SM: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
    if let Some(Value::MultiSz(boot)) = crate::reg::read(Hive::Hklm, SM, "BootExecute") {
        let odd = boot.iter().map(|b| b.trim()).any(|b| !b.is_empty() && !b.to_lowercase().starts_with("autocheck autochk"));
        out.push(ok(
            "BootExecute",
            boot.join(" · "),
            odd.then_some(l("программа запускается ещё до Windows: обычно здесь только проверка диска autochk", "a program runs before Windows itself: normally only the autochk disk check is here")),
        ));
    }
    if let Ok(Some(k)) = Key::open(Hive::Hklm, &format!(r"{SM}\AppCertDlls"), false) {
        for name in k.value_names() {
            out.push(ok("AppCertDlls", read_str(&k, &name).unwrap_or(name), Some(l("эта библиотека грузится в программы, которые запускают другие программы", "this library loads into every program that starts other programs"))));
        }
    }
    for name in ["Load", "Run"] {
        if let Some(v) = crate::reg::read_string(Hive::Hkcu, AI, name).filter(|v| !v.trim().is_empty()) {
            out.push(ok(&format!("Windows\\{name}"), v, Some(l("старый способ автозапуска, сейчас им пользуются в основном вирусы", "an old way to start programs, today used mostly by malware"))));
        }
    }
    const IFEO: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
    if let Ok(Some(k)) = Key::open(Hive::Hklm, IFEO, false) {
        for exe in k.subkeys() {
            let Ok(Some(s)) = Key::open(Hive::Hklm, &format!(r"{IFEO}\{exe}"), false) else { continue };
            if let Some(dbg) = read_str(&s, "Debugger").filter(|d| !d.trim().is_empty()) {
                out.push(ok(
                    &format!("{} {exe}", l("Подмена запуска:", "Launch redirect:")),
                    dbg,
                    Some(l("вместо этой программы запускается другая", "another program runs instead of this one")),
                ));
            }
        }
    }
    out
}

// ───────────────────────────── all together ─────────────────────────────

/// Everything, without signature checks (fast).
pub fn scan() -> Vec<Item> {
    let mut v = logon();
    v.extend(tasks());
    v.extend(services_and_drivers());
    v.extend(explorer());
    v.extend(bhos());
    v.extend(checks());
    v
}

/// Check the signature of the item's file and decide whether it belongs to Windows itself.
pub fn verify(it: &mut Item) {
    // rundll32 and the like are Windows' own, what they run may not be.
    let host = it.image.as_deref().and_then(host_of).filter(|_| matches!(it.cat, Cat::Logon | Cat::Tasks));
    if host == Some(Host::Dll) {
        if let Some(dll) = split_command(&it.detail).and_then(|(_, args)| hosted_dll(&args)) {
            it.image = Some(dll);
        }
    }
    verify_file(it);
    // Libraries in the Windows folder signed "Microsoft Corporation" (.NET) are part of Windows too.
    if host == Some(Host::Dll) && it.signed && it.publisher.starts_with("Microsoft") && it.image.as_deref().is_some_and(in_windows) {
        it.windows = true;
    }
    if host == Some(Host::Script) && it.windows && !windows_script(it) {
        it.windows = false;
        if it.enabled {
            it.flag = l("системная программа запускает чужую команду: посмотри, какую", "a system program runs someone's command here: check which one").into();
        }
    }
}

/// Is this file inside the Windows folder? %SystemRoot% may be "C:\WINDOWS": compare without case.
fn in_windows(p: &Path) -> bool {
    let (p, w) = (p.to_string_lossy().to_lowercase(), win_dir().to_string_lossy().to_lowercase());
    p.strip_prefix(&w).is_some_and(|rest| rest.starts_with('\\'))
}

/// One of Windows' own tasks that runs a script from the Windows folder and nothing else.
fn windows_script(it: &Item) -> bool {
    let cmd = expand_env(&it.detail).to_lowercase();
    let win = win_dir().to_string_lossy().to_lowercase();
    let odd = ["-enc", "http", r"\users\", r"\temp", "programdata", "frombase64"].iter().any(|w| cmd.contains(w));
    matches!(&it.kind, Kind::Task(p) if p.to_lowercase().starts_with(r"\microsoft\windows\")) && cmd.contains(&win) && !odd
}

fn verify_file(it: &mut Item) {
    let Some(img) = it.image.clone() else {
        if it.cat == Cat::Tasks && it.detail.is_empty() {
            it.publisher = String::new();
        }
        return;
    };
    if !img.exists() {
        it.publisher = l("файл не найден", "file not found").into();
        it.signed = false;
        // Windows itself leaves such tasks and drivers (WinSetupMon is on every PC): harmless, not worth a look.
        let windows_task = matches!(&it.kind, Kind::Task(p) if p.to_lowercase().starts_with(r"\microsoft\windows\")) && in_windows(&img);
        if windows_task || (it.cat == Cat::Drivers && it.name.eq_ignore_ascii_case("WinSetupMon")) {
            it.windows = true;
        }
        if it.flag.is_empty() && it.enabled && !it.windows && it.cat != Cat::Drivers {
            it.flag = l("файла нет на диске: запись ничего не запускает, скорее всего осталась от удалённой программы", "the file is not on disk: the entry starts nothing, most likely left from a removed program").into();
        }
        return;
    }
    let (company, file_desc) = version_info(&img);
    if it.desc.is_empty() || it.desc == it.name {
        it.desc = file_desc;
    }
    match crate::trust::signer_any(&img) {
        Ok(who) => {
            // OS files are signed "Microsoft Windows" (or "Microsoft Windows Publisher"). WHQL drivers are
            // signed "Microsoft Windows Hardware Compatibility Publisher" but belong to their vendor.
            // Inbox drivers Microsoft ships through its other Windows certificates (ELAM, WHQL) count as Windows too.
            let os = is_os_signer(&who) || (who.starts_with("Microsoft Windows") && company.starts_with("Microsoft"));
            it.windows = match it.cat {
                Cat::Checks => false,
                // A svchost service is Windows' own only if its library is Microsoft's too.
                Cat::Services => os || (it.windows && who.starts_with("Microsoft")),
                _ => os,
            };
            it.publisher = if !company.is_empty() && !(company.starts_with("Microsoft") && !who.starts_with("Microsoft")) {
                company
            } else if who.starts_with("Microsoft Windows Hardware") {
                l("драйвер с подписью Microsoft (WHQL)", "Microsoft-signed driver (WHQL)").into()
            } else {
                who
            };
            it.signed = true;
        }
        Err(_) => {
            it.windows = false;
            it.publisher = if company.is_empty() { l("без подписи", "unsigned").into() } else { format!("{company} · {}", l("без подписи", "unsigned")) };
            it.signed = false;
        }
    }
}

pub fn set_enabled(it: &Item, on: bool) -> Result<(), String> {
    if it.windows {
        return Err(l("это часть Windows: здесь её не выключить", "this is part of Windows: it cannot be switched off here").into());
    }
    match &it.kind {
        Kind::Approved(e) => autostart::set_enabled(e, on),
        Kind::Task(p) => set_task(p, on),
        Kind::Service(n) => set_service(n, on),
        Kind::ShellExt(c) => set_shell_ext(c, on),
        Kind::StoreTask(p) => set_store_task(p, on),
        Kind::Moved { hive, parent, name, key } => set_moved(*hive, parent, name, *key, on),
        Kind::ReadOnly => Err(l("эту запись можно только посмотреть", "this entry is view-only").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_task_respects_policy_and_restores_both_values() {
        let path = format!(r"Software\FerroTune\TestStoreTask{}", std::process::id());
        assert!(set_store_task(&path, true).is_err());
        let key = Key::create(Hive::Hkcu, &path).unwrap();
        for state in 0..=4 {
            key.set("State", &Value::Dword(state)).unwrap();
            if state > 2 {
                assert!(set_store_task(&path, state != 4).is_err());
            } else {
                set_store_task(&path, state != 2).unwrap();
                set_store_task(&path, state == 2).unwrap();
            }
            assert_eq!(key.exact("State").unwrap(), Some(Value::Dword(state)));
            assert_eq!(key.exact("UserEnabledStartupOnce").unwrap(), None);
        }
        drop(key);
        crate::reg::delete_tree(Hive::Hkcu, &path).unwrap();
    }

    #[test]
    fn images() {
        let w = win_dir();
        assert_eq!(image_of(r"\SystemRoot\System32\drivers\acpi.sys"), Some(w.join(r"System32\drivers\acpi.sys")));
        assert_eq!(image_of(r"System32\drivers\x.sys"), Some(w.join(r"System32\drivers\x.sys")));
        assert_eq!(image_of(r"\??\C:\Tools\d.sys"), Some(PathBuf::from(r"C:\Tools\d.sys")));
        assert_eq!(image_of(r#""C:\A B\x.exe" -k"#), Some(PathBuf::from(r"C:\A B\x.exe")));
        assert_eq!(image_of(r"C:\Windows\system32\svchost.exe -k netsvcs -p"), Some(PathBuf::from(r"C:\Windows\system32\svchost.exe")));
        // Folder names that look like extensions, scripts with arguments, bare names.
        assert_eq!(image_of(r"C:\foo.company\a b.exe -x"), Some(PathBuf::from(r"C:\foo.company\a b.exe")));
        assert_eq!(image_of(r"C:\my.exe.d\run.bat /q"), Some(PathBuf::from(r"C:\my.exe.d\run.bat")));
        assert_eq!(image_of("explorer.exe /x"), Some(w.join("explorer.exe")));
        assert_eq!(image_of("cmd /c echo"), Some(w.join(r"System32\cmd.exe")));
    }

    #[test]
    fn hosts() {
        let sys = win_dir().join("System32");
        assert_eq!(hosted_dll(r"/d acproxy.dll,PerformAutochkOperations"), Some(sys.join("acproxy.dll")));
        assert_eq!(hosted_dll(r#""C:\A B\x.dll",Run 1"#), Some(PathBuf::from(r"C:\A B\x.dll")));
        let check = |detail: &str, kind: Kind| {
            let mut it = Item::new(Cat::Tasks, "t".into(), detail.into(), "", image_of(detail), true, kind);
            verify(&mut it);
            it
        };
        // A script started through PowerShell is never hidden as "part of Windows".
        let it = check(r"powershell.exe -enc AAAA", Kind::Task(r"\Microsoft\Windows\Fake".into()));
        assert!(!it.windows && !it.flag.is_empty() && it.can_toggle());
        // A DLL through rundll32 is judged by the DLL.
        let it = check(r"rundll32.exe C:\NoSuch\evil.dll,Run", Kind::Task(r"\Evil".into()));
        assert!(!it.windows && it.image.unwrap().ends_with("evil.dll"));
        let it = check(r"%windir%\system32\rundll32.exe shell32.dll,Control_RunDLL", Kind::Task(r"\X".into()));
        assert!(it.windows, "{}", it.publisher);
    }

    /// Real shortcuts from the Start menu: most point at a program, and that program exists.
    #[test]
    fn shortcuts() {
        let dir = PathBuf::from(std::env::var("ProgramData").unwrap()).join(r"Microsoft\Windows\Start Menu\Programs");
        let (mut stack, mut found, mut alive) = (vec![dir], 0, 0);
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).into_iter().flatten().flatten() {
                let p = e.path();
                if e.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lnk")) {
                    if let Some(t) = lnk_target(&p) {
                        found += 1;
                        alive += t.exists() as i32;
                        if std::env::var("FERROTUNE_AUTORUNS_DUMP").is_ok() {
                            eprintln!("lnk {} -> {}", p.file_name().unwrap().to_string_lossy(), t.display());
                        }
                    }
                }
            }
        }
        assert!(alive * 2 >= found, "{alive} of {found}");
    }

    #[test]
    fn windows_folder_any_case() {
        let w = win_dir().to_string_lossy().to_string();
        assert!(in_windows(Path::new(&format!(r"{}\System32\a.dll", w.to_uppercase()))));
        assert!(in_windows(Path::new(&format!(r"{}\system32\a.dll", w.to_lowercase()))));
        assert!(!in_windows(Path::new(&format!(r"{w}2\a.dll"))));
    }

    #[test]
    fn task_tags() {
        assert_eq!(tag(r#"<Actions><Exec id="a"><Command>x</Command></Exec></Actions>"#, "Exec"), Some("<Command>x</Command>"));
        assert_eq!(tag("<Executable>no</Executable>", "Exec"), None);
        assert!(task_enabled("<Triggers><Enabled>false</Enabled></Triggers><Settings/>"));
        assert!(!task_enabled(r#"<Settings id="s"><Enabled> false </Enabled></Settings>"#));
        assert!(!task_enabled("<Settings><Enabled>0</Enabled></Settings>"));
    }

    #[test]
    fn scan_finds_things() {
        let v = scan();
        assert!(v.iter().any(|i| i.cat == Cat::Services));
        assert!(v.iter().any(|i| i.cat == Cat::Drivers));
        assert!(v.iter().any(|i| i.cat == Cat::Checks));
    }

    /// `FERROTUNE_AUTORUNS_DUMP=1 cargo test autoruns_dump -- --nocapture`: what the page shows (read-only).
    #[test]
    fn autoruns_dump() {
        if std::env::var("FERROTUNE_AUTORUNS_DUMP").is_err() {
            return;
        }
        let mut v = scan();
        v.iter_mut().for_each(verify);
        for it in v.iter().filter(|i| !i.windows && i.cat != Cat::Checks) {
            eprintln!("{:?} | {} | {} | {} | on={} | {}", it.cat, it.name, it.desc, it.publisher, it.enabled, it.flag);
        }
        eprintln!("total {} windows {}", v.len(), v.iter().filter(|i| i.windows).count());
    }

    #[test]
    fn existing_destinations_are_never_merged_or_replaced() {
        let base = format!(r"Software\FerroTune\TestCollision{}",std::process::id());
        let off = format!(r"{base}\{AR_OFF}");
        for (key, value) in [(&base, 7), (&off, 8)] {
            Key::create(Hive::Hkcu, key).unwrap().set("Prog", &Value::Dword(value)).unwrap();
            Key::create(Hive::Hkcu, &format!(r"{key}\Sub")).unwrap().set("", &Value::Dword(value)).unwrap();
        }
        for on in [false, true] {
            assert!(set_moved(Hive::Hkcu, &base, "Prog", false, on).is_err());
            assert!(set_moved(Hive::Hkcu, &base, "Sub", true, on).is_err());
        }
        for (key, value) in [(&base, 7), (&off, 8)] {
            assert_eq!(crate::reg::read(Hive::Hkcu, key,"Prog"), Some(Value::Dword(value)));
            assert_eq!(crate::reg::read(Hive::Hkcu, &format!(r"{key}\Sub"),""), Some(Value::Dword(value)));
        }
        crate::reg::delete_tree(Hive::Hkcu, &base).unwrap();
    }

    /// Moving keys / values to AutorunsDisabled and back, on a scratch key of our own (HKCU\Software\FerroTuneTest).
    #[test]
    fn moved_roundtrip() {
        if std::env::var("FERROTUNE_REG_TEST").is_err() {
            return;
        }
        let path = format!(r"Software\FerroTuneTest-Moved-{}", std::process::id());
        let base = path.as_str();
        assert!(Key::open(Hive::Hkcu, base, false).unwrap().is_none());
        Key::create(Hive::Hkcu, &format!(r"{base}\{{1111}}")).unwrap().set("", &Value::Sz("bho".into())).unwrap();
        Key::create(Hive::Hkcu, base).unwrap().set("Prog", &Value::Sz(r"C:\x.exe".into())).unwrap();
        let r = (|| -> Result<(), String> {
            set_moved(Hive::Hkcu, base, "{1111}", true, false)?;
            assert!(Key::open(Hive::Hkcu, &format!(r"{base}\AutorunsDisabled\{{1111}}"), false)?.is_some());
            assert!(Key::open(Hive::Hkcu, &format!(r"{base}\{{1111}}"), false)?.is_none());
            set_moved(Hive::Hkcu, base, "{1111}", true, true)?;
            assert!(Key::open(Hive::Hkcu, &format!(r"{base}\{{1111}}"), false)?.unwrap().get("")?.is_some());
            set_moved(Hive::Hkcu, base, "Prog", false, false)?;
            assert!(Key::open(Hive::Hkcu, base, false)?.unwrap().get("Prog")?.is_none());
            set_moved(Hive::Hkcu, base, "Prog", false, true)?;
            assert!(Key::open(Hive::Hkcu, base, false)?.unwrap().get("Prog")?.is_some());
            Ok(())
        })();
        crate::reg::delete_tree(Hive::Hkcu, base).unwrap();
        r.unwrap();
    }
}
