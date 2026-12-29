//! Clean NVIDIA driver install (an NVCleanstall-like tool).
//!
//! Rules: the official package is downloaded from NVIDIA's servers on the user's PC and is
//! never redistributed. Nothing inside NVIDIA's files is modified (the display driver is
//! catalog-signed): FerroTune only *extracts* the parts the user wants. Components that are
//! not extracted (NVIDIA App, telemetry, overlay, FrameView...) have no manifest in the
//! folder, so NVIDIA's own installer simply does not see them.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::sys::l;
use crate::trust;

pub const SIGNER: &str = "NVIDIA Corporation";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Blackwell,
    Ada,
    Ampere,
    Turing,
    Pascal,
    Maxwell,
    Unknown,
}

impl Family {
    pub fn key(self) -> &'static str {
        match self {
            Family::Blackwell => "blackwell",
            Family::Ada => "ada",
            Family::Ampere => "ampere",
            Family::Turing => "turing",
            Family::Pascal => "pascal",
            Family::Maxwell => "maxwell",
            Family::Unknown => "unknown",
        }
    }
}

/// GPU family from the marketing name ("NVIDIA GeForce RTX 5060 Laptop GPU").
pub fn family(name: &str) -> Family {
    let n = name.to_ascii_uppercase();
    // "NVIDIA RTX 4000 Ada" is a workstation card: GeForce drivers do not support it.
    if !n.contains("GEFORCE") {
        return Family::Unknown;
    }
    let model = |prefix: &str| -> Option<u32> {
        let i = n.find(prefix)? + prefix.len();
        let digits: String = n[i..].trim_start().chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    };
    if let Some(m) = model("RTX") {
        return match m / 1000 {
            // The RTX 2050 (laptops) is an Ampere chip, GA107, despite its name.
            _ if m == 2050 => Family::Ampere,
            5 => Family::Blackwell,
            4 => Family::Ada,
            3 => Family::Ampere,
            2 => Family::Turing,
            _ => Family::Unknown,
        };
    }
    if let Some(m) = model("GTX") {
        return match m {
            1600..=1699 => Family::Turing,
            1000..=1099 => Family::Pascal,
            900..=999 | 750 | 745 => Family::Maxwell,
            _ => Family::Unknown,
        };
    }
    Family::Unknown
}

#[derive(Deserialize, Clone)]
pub struct Recommend {
    pub families: Vec<String>,
    pub version: String,
    /// The pick for new games (a newer driver), or "newest".
    #[serde(default)]
    pub alt: Option<String>,
    pub note_en: String,
    pub note_ru: String,
}

#[derive(Deserialize)]
struct List {
    recommend: Vec<Recommend>,
}

static LIST_TOML: &str = include_str!("../catalog/nvidia.toml");

pub fn recommend(f: Family) -> Option<Recommend> {
    let list: List = toml::from_str(LIST_TOML).expect("built-in nvidia.toml is invalid");
    list.recommend.into_iter().find(|r| r.families.iter().any(|x| x == f.key()))
}

/// One driver release from NVIDIA's own driver search.
#[derive(Clone, Debug)]
pub struct DriverEntry {
    pub version: String,
    /// "Dec 01, 2026"
    pub date: String,
}

/// Every Game Ready driver NVIDIA lists for this card, newest first, down to the first one that
/// supported it. The same lookup the driver search on nvidia.com uses: card name → product ids → list.
/// "NVIDIA GeForce RTX 4060 Laptop GPU" and "GeForce RTX 4060" both become "geforce rtx 4060".
fn norm_name(n: &str) -> String {
    let n = n.trim().to_ascii_lowercase();
    let n = n.strip_prefix("nvidia ").unwrap_or(&n);
    n.trim_end_matches(" laptop gpu").trim().to_string()
}

/// (ParentID, Name, Value) entries of NVIDIA's lookup XML.
fn lookup(type_id: u32) -> Result<Vec<(String, String, String)>, String> {
    let url = format!("https://www.nvidia.com/Download/API/lookupValueSearch.aspx?TypeID={type_id}");
    let xml = crate::net::get_text_h(&url, &format!("{}\r\n", crate::net::BROWSER_UA))?;
    let mut out = Vec::new();
    for chunk in xml.split("<LookupValue ").skip(1) {
        let attr = |a: &str| chunk.split(&format!("{a}=\"")).nth(1).and_then(|r| r.split('"').next()).map(str::to_string);
        let tag = |t: &str| chunk.split(&format!("<{t}>")).nth(1).and_then(|r| r.split(&format!("</{t}>")).next()).map(|v| v.trim().to_string());
        if let (Some(name), Some(value)) = (tag("Name"), tag("Value")) {
            out.push((attr("ParentID").unwrap_or_default(), name, value));
        }
    }
    Ok(out)
}

/// Official download link per version, from the last driver list (old drivers use other file names).
static URLS: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

pub fn driver_list(gpu_name: &str, laptop: bool) -> Result<Vec<DriverEntry>, String> {
    let want = norm_name(gpu_name);
    let laptop = laptop || gpu_name.to_ascii_lowercase().contains("laptop");
    // Series names say which ids are notebook series ("GeForce 10 Series (Notebooks)").
    let notebook: Vec<String> =
        lookup(2)?.into_iter().filter(|(_, n, _)| n.to_ascii_lowercase().contains("notebook")).map(|(_, _, v)| v).collect();
    let matches: Vec<(String, String)> =
        lookup(3)?.into_iter().filter(|(_, n, _)| norm_name(n) == want).map(|(p, _, v)| (p, v)).collect();
    let ids = matches.iter().find(|(p, _)| notebook.contains(p) == laptop).or(matches.first()).cloned();
    let (psid, pfid) = ids.ok_or_else(|| format!("{gpu_name}: {}", crate::sys::l("нет в справочнике NVIDIA", "not in NVIDIA's product list")))?;
    let url = format!(
        "https://gfwsl.geforce.com/services_toolkit/services/com/nvidia/services/AjaxDriverService.php?func=DriverManualLookup&psid={psid}&pfid={pfid}&osID=57&languageCode=1033&isWHQL=1&dch=1&sort1=0&numberOfResults=100"
    );
    let text = crate::net::get_text_h(&url, &format!("{}\r\n", crate::net::BROWSER_UA))?;
    let v: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let list: Vec<DriverEntry> = v["IDS"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| {
                    let i = &x["downloadInfo"];
                    let version = i["Version"].as_str()?.to_string();
                    let date = i["ReleaseDateTime"].as_str().unwrap_or("").splitn(2, ' ').nth(1).unwrap_or("").to_string();
                    if let Some(u) = i["DownloadURL"].as_str().filter(|u| official_url(u, &version)) {
                        let mut m = URLS.lock().unwrap();
                        m.retain(|(v, _)| v != &version);
                        m.push((version.clone(), u.to_string()));
                    }
                    valid_version(&version).then_some(DriverEntry { version, date })
                })
                .collect()
        })
        .unwrap_or_default();
    if list.is_empty() {
        return Err(crate::sys::l("NVIDIA не вернула ни одного драйвера.", "NVIDIA returned no drivers.").into());
    }
    Ok(list)
}

/// "617.42": three digits, dot, two digits.
pub fn valid_version(v: &str) -> bool {
    let b = v.as_bytes();
    b.len() == 6 && b[3] == b'.' && b.iter().enumerate().all(|(i, c)| i == 3 || c.is_ascii_digit())
}

/// Only NVIDIA's own download server, and a file for exactly this version.
fn official_url(u: &str, version: &str) -> bool {
    u.starts_with(&format!("https://us.download.nvidia.com/Windows/{version}/{version}-")) && u.ends_with(".exe") && !u.contains("..")
}

pub fn package_url(version: &str, laptop: bool) -> String {
    if let Some((_, u)) = URLS.lock().unwrap().iter().find(|(v, _)| v == version) {
        let ok = if laptop { u.contains("-notebook-") } else { !u.contains("-notebook-") };
        if ok {
            return u.clone();
        }
    }
    let kind = if laptop { "notebook" } else { "desktop" };
    format!("https://us.download.nvidia.com/Windows/{version}/{version}-{kind}-win10-win11-64bit-international-dch-whql.exe")
}

/// Optional parts of the package. Everything not listed here and not in [`ALWAYS`] is never extracted.
pub struct Component {
    /// Folder name inside the package.
    pub dir: &'static str,
    pub title_ru: &'static str,
    pub title_en: &'static str,
    pub desc_ru: &'static str,
    pub desc_en: &'static str,
    pub default_desktop: bool,
    pub default_laptop: bool,
    pub laptop_only: bool,
}

pub const OPTIONAL: &[Component] = &[
    Component {
        dir: "HDAudio",
        title_ru: "Звук через HDMI / DisplayPort",
        title_en: "HDMI / DisplayPort audio",
        desc_ru: "Нужен, если звук идёт в монитор или телевизор по кабелю видеокарты.",
        desc_en: "Needed if sound goes to a monitor or TV through the graphics card cable.",
        default_desktop: false,
        default_laptop: false,
        laptop_only: false,
    },
    Component {
        dir: "PhysX",
        title_ru: "PhysX",
        title_en: "PhysX",
        desc_ru: "Физика в некоторых старых играх (Batman: Arkham, Borderlands 2, Mirror's Edge). Новым играм не нужен.",
        desc_en: "Physics in some older games (Batman: Arkham, Borderlands 2, Mirror's Edge). New games don't need it.",
        default_desktop: false,
        default_laptop: false,
        laptop_only: false,
    },
    Component {
        dir: "NvDLISR",
        title_ru: "DLDSR и RTX Video",
        title_en: "DLDSR and RTX Video",
        desc_ru: "ИИ-масштабирование: DLDSR в панели NVIDIA и улучшение видео в браузере.",
        desc_en: "AI scaling: DLDSR in the NVIDIA Control Panel and video enhancement in the browser.",
        default_desktop: false,
        default_laptop: false,
        laptop_only: false,
    },
    Component {
        dir: "NVPCF",
        title_ru: "Dynamic Boost (ноутбуки)",
        title_en: "Dynamic Boost (laptops)",
        desc_ru: "Перераспределяет питание между CPU и видеокартой. На ноутбуке без него видеокарта может работать медленнее.",
        desc_en: "Shares power between the CPU and GPU. Without it a laptop GPU may run slower.",
        default_desktop: false,
        default_laptop: true,
        laptop_only: true,
    },
];

/// Always extracted: the display driver (with the NVIDIA Control Panel inside), the installer,
/// and the license texts setup.cfg points to (they live in the NvApp folder, but without
/// NvApp.nvi the NVIDIA App itself is not installed).
const ALWAYS: &[&str] = &[
    "Display.Driver",
    "NVI2",
    "setup.exe",
    "setup.cfg",
    "EULA.txt",
    "ListDevices.txt",
    "NvApp/Unified_EULA",
    "NvApp/PrivacyPolicy",
    "NvApp/FunctionalConsent_*",
];

/// %ProgramData%\FerroTune\nvidia, writable only by administrators.
pub fn work_root() -> Result<PathBuf, String> {
    trust::work_dir("nvidia")
}

pub fn system_tool(name: &str) -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) } as usize;
    if n == 0 || n >= buf.len() { return PathBuf::new(); }
    PathBuf::from(String::from_utf16_lossy(&buf[..n])).join(name)
}

/// Downloaded package for this version, if it is there and signed by NVIDIA.
pub fn cached_package(root: &Path, version: &str) -> Option<PathBuf> {
    let p = root.join(format!("{version}.exe"));
    (p.exists() && trust::admin_only(&p).is_ok() && trust::require_signer(&p, SIGNER).is_ok()).then_some(p)
}

/// Download the official package (about 1 GB). Checks the NVIDIA signature before returning.
pub fn download(root: &Path, version: &str, laptop: bool, progress: impl FnMut(u64, u64) -> bool) -> Result<PathBuf, String> {
    if !valid_version(version) {
        return Err(format!("{} {version}", l("Неверный номер версии:", "Invalid version number:")));
    }
    let dest = root.join(format!("{version}.exe"));
    crate::net::download(&package_url(version, laptop), &dest, progress).map_err(|e| {
        if e.contains("HTTP 404") {
            format!("{} {version} {}", l("Версии", "Version"), l("нет на серверах NVIDIA", "is not on NVIDIA's servers"))
        } else {
            e
        }
    })?;
    trust::admin_only(&dest)?;
    if let Err(e) = trust::require_signer(&dest, SIGNER) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

/// Where a prepared driver lives.
pub fn prepared_dir(root: &Path, version: &str, official: bool) -> PathBuf {
    root.join(format!("{version}-{}", if official { "official" } else { "optimized" }))
}

/// Note next to a prepared folder: written last, says which parts are inside.
fn ready_file(out: &Path) -> PathBuf {
    let mut n = out.file_name().unwrap_or_default().to_os_string();
    n.push(".ok");
    out.with_file_name(n)
}

fn parts(extras: &[&str], official: bool) -> String {
    let mut v = if official { vec!["official"] } else { extras.to_vec() };
    v.sort();
    // "2": without the installer's online ads (folders from FerroTune 0.2.0 are prepared again).
    format!("driver2 {}", v.join(" "))
}

/// Is this folder fully extracted, with exactly these parts?
pub fn is_ready(out: &Path, extras: &[&str], official: bool) -> bool {
    std::fs::read_to_string(ready_file(out)).is_ok_and(|s| s == parts(extras, official))
        && validate_parts(out, extras, official).is_ok()
}

fn validate_parts(out: &Path, extras: &[&str], official: bool) -> Result<(), String> {
    for file in ["setup.exe", "setup.cfg", "Display.Driver/DisplayDriver.nvi", "NVI2"] {
        crate::sys::safe_path(&out.join(file))?;
        if file != "NVI2" && !out.join(file).is_file() {
            return Err(format!("Missing {file}"));
        }
    }
    if !out.join("NVI2").is_dir() { return Err("Missing NVI2".into()); }
    if official { return Ok(()); }
    for &extra in extras {
        if !OPTIONAL.iter().any(|c| c.dir == extra) { return Err(format!("Unknown component: {extra}")); }
        if !out.join(extra).join(format!("{extra}.nvi")).is_file() { return Err(format!("Missing {extra}.nvi")); }
    }
    let runtime = out.join("MSVCRT");
    if extras.contains(&"PhysX") && !std::fs::read_dir(&runtime).is_ok_and(|mut files|
        files.any(|e| e.is_ok_and(|f| f.path().extension().is_some_and(|ext| ext.eq_ignore_ascii_case("nvi"))))) {
        return Err("PhysX: missing MSVCRT".into());
    }
    for entry in std::fs::read_dir(out).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let dir = name.to_string_lossy();
        if entry.path().is_dir() && !matches!(&*dir, "Display.Driver" | "NVI2" | "NvApp")
            && !(dir == "MSVCRT" && extras.contains(&"PhysX")) && !extras.contains(&dir.as_ref()) {
            return Err(format!("Unexpected component: {dir}"));
        }
    }
    // NVIDIA App's license texts are required by setup.cfg, its installer is not.
    if out.join("NvApp/NvApp.nvi").exists() { return Err("Unexpected NVIDIA App".into()); }
    Ok(())
}

/// Extract `pkg` into `out` (recreated from scratch). Official: the whole package, as NVIDIA
/// ships it. Optimized: only the wanted parts; `extras` are [`Component::dir`] names the user
/// ticked. Returns the folder size in bytes.
pub fn prepare(pkg: &Path, out: &Path, extras: &[&str], official: bool) -> Result<u64, String> {
    use std::os::windows::process::CommandExt;
    use std::os::windows::fs::OpenOptionsExt;
    crate::sys::safe_path(pkg)?;
    let _locked = std::fs::OpenOptions::new().read(true).share_mode(1).open(pkg).map_err(|e| e.to_string())?;
    trust::require_signer(pkg, SIGNER)?;
    if let Err(e) = std::fs::remove_file(ready_file(out)) {
        if e.kind() != std::io::ErrorKind::NotFound { return Err(e.to_string()); }
    }
    if out.try_exists().map_err(|e| e.to_string())? {
        crate::sys::safe_path(out)?;
        std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    }
    std::fs::create_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut members: Vec<&str> = if official { vec![] } else { ALWAYS.to_vec() };
    for e in extras.iter().filter(|_| !official) {
        if OPTIONAL.iter().any(|c| c.dir == *e) {
            members.push(e);
        }
    }
    if !official && extras.contains(&"PhysX") {
        members.push("MSVCRT"); // the PhysX installer wants the VC++ runtime
    }
    // Windows' own tar (libarchive) reads NVIDIA's 7-Zip self-extracting package.
    let st = std::process::Command::new(system_tool("tar.exe"))
        .arg("-xf")
        .arg(pkg)
        .arg("-C")
        .arg(out)
        .args(&members)
        .creation_flags(0x0800_0000) // no console window over FerroTune
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if !st.status.success() {
        return Err(format!("tar: {}", String::from_utf8_lossy(&st.stderr).trim()));
    }
    validate_parts(out, extras, official)?;
    if !official {
        no_installer_ads(&out.join("NVI2").join("presentations.cfg"))?;
    }
    trust::require_signer(&out.join("setup.exe"), SIGNER)?;
    std::fs::write(ready_file(out), parts(extras, official)).map_err(|e| e.to_string())?;
    Ok(crate::debloat::dir_size(out))
}

/// The installer's own settings file has two NVIDIA links: ads shown while installing, and a report
/// of the parts that were picked. Both are emptied (NVCleanstall does the same). The file is plain
/// text without a signature; the driver itself is not touched.
fn no_installer_ads(cfg: &Path) -> Result<(), String> {
    let err = |e: std::io::Error| format!("{}: {e}", cfg.display());
    if !cfg.exists() {
        return Ok(());
    }
    let text = String::from_utf8(std::fs::read(cfg).map_err(err)?).map_err(|e| format!("{}: {e}", cfg.display()))?;
    std::fs::write(cfg, without_ads(&text)).map_err(err)
}

fn without_ads(text: &str) -> String {
    let mut out = text.to_string();
    for name in ["ProgressPresentationUrl", "ProgressPresentationSelectedPackageUrl"] {
        let key = format!("name=\"{name}\" value=\"");
        if let Some(from) = out.find(&key).map(|i| i + key.len()) {
            if let Some(len) = out[from..].find('"') {
                out.replace_range(from..from + len, "");
            }
        }
    }
    out
}

// Installer jobs and Inspector temporary files share the work folder with downloads.
fn cache_entry(name: &str, directory: bool) -> bool {
    if directory {
        return ["-optimized", "-official"].iter()
            .any(|s| name.strip_suffix(s).is_some_and(valid_version));
    }
    name.strip_suffix(".ok").is_some_and(|n| cache_entry(n, true))
        || name.strip_suffix(".exe").is_some_and(valid_version)
        || name.strip_suffix(".part").is_some_and(|n| valid_version(n)
            || n.rsplit_once('.').is_some_and(|(v, pid)| valid_version(v) && pid.parse::<u32>().is_ok()))
}

fn cache_files(root: &Path) -> Result<Vec<PathBuf>, String> {
    crate::sys::safe_path(root)?;
    let mut files = Vec::new();
    for e in std::fs::read_dir(root).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let m = e.metadata().map_err(|e| e.to_string())?;
        if !crate::cleanup::is_link(&m) && cache_entry(&e.file_name().to_string_lossy(), m.is_dir()) {
            files.push(e.path());
        }
    }
    Ok(files)
}

pub fn cleanup(root: &Path) -> Result<(), String> {
    let _lock = crate::nv_job::lock_idle(root)?;
    for p in cache_files(root)? {
        crate::sys::safe_path(&p)?;
        let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        r.map_err(|err| format!("{}: {err}", p.display()))?;
    }
    Ok(())
}

pub fn used_bytes(root: &Path) -> u64 {
    cache_files(root).unwrap_or_default().iter().map(|p| {
        if p.is_dir() { crate::debloat::dir_size(p) } else { p.metadata().map_or(0, |m| m.len()) }
    }).sum()
}

#[test]
fn download_cleanup_excludes_jobs_and_foreign_files() {
    assert!(cache_entry("617.42-optimized", true));
    assert!(cache_entry("617.42-official.ok", false));
    assert!(cache_entry("617.42.exe", false));
    for n in ["job.json", "job.tmp", "npi-123", "my.exe", "617.42-optimized.bak", "617.42-myfiles.ok"] {
        assert!(!cache_entry(n, false) && !cache_entry(n, true));
    }
}

#[cfg(test)]
mod tests {
    /// Network test, only with FERROTUNE_NET_TEST=1.
    #[test]
    fn driver_list_for_rtx_5060() {
        if std::env::var("FERROTUNE_NET_TEST").is_err() {
            return;
        }
        let l = super::driver_list("NVIDIA GeForce RTX 5060", false).unwrap();
        assert!(l.len() > 10, "{}", l.len());
        assert!(super::valid_version(&l[0].version));
        // Older cards are listed without the "NVIDIA" prefix; old drivers have other file names.
        let p = super::driver_list("NVIDIA GeForce GTX 1050 Ti", false).unwrap();
        assert!(p[0].version.starts_with("58"), "{}", p[0].version);
        let last = &p[p.len() - 1].version;
        assert!(!super::package_url(last, false).contains("win11"), "{}", super::package_url(last, false));
        // Laptop card: notebook package, and the recommended version is really offered for it.
        let n = super::driver_list("NVIDIA GeForce RTX 2050", true).unwrap();
        let rec = super::recommend(super::family("NVIDIA GeForce RTX 2050")).unwrap().version;
        eprintln!("RTX 2050: {} drivers, {} .. {}, recommended {rec}", n.len(), n[0].version, n[n.len() - 1].version);
        assert!(n.iter().any(|d| d.version == rec));
        assert!(super::package_url(&rec, true).contains("-notebook-"), "{}", super::package_url(&rec, true));
    }

    use super::*;

    #[test]
    fn families() {
        assert_eq!(family("NVIDIA GeForce RTX 5060"), Family::Blackwell);
        assert_eq!(family("NVIDIA GeForce RTX 4090 Laptop GPU"), Family::Ada);
        assert_eq!(family("NVIDIA GeForce RTX 3060 Ti"), Family::Ampere);
        assert_eq!(family("NVIDIA GeForce RTX 2080 SUPER"), Family::Turing);
        assert_eq!(family("NVIDIA GeForce RTX 2050"), Family::Ampere);
        assert_eq!(family("NVIDIA GeForce GTX 1660 SUPER"), Family::Turing);
        assert_eq!(family("NVIDIA GeForce GTX 1080 Ti"), Family::Pascal);
        assert_eq!(family("NVIDIA GeForce GTX 970"), Family::Maxwell);
        assert_eq!(family("NVIDIA Quadro P2000"), Family::Unknown);
        assert_eq!(family("NVIDIA RTX 4000 Ada Generation"), Family::Unknown);
    }

    /// "Ready" means finished and with the ticked parts, not just "setup.exe is there".
    #[test]
    fn ready_matches_choice() {
        let root = std::env::temp_dir().join(format!("ferrotune-ready-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let out = prepared_dir(&root, "617.42", false);
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(out.join("setup.exe"), b"x").unwrap();
        assert!(!is_ready(&out, &[], false)); // extraction was cut off
        std::fs::write(ready_file(&out), parts(&["PhysX", "HDAudio"], false)).unwrap();
        assert!(!is_ready(&out, &["HDAudio", "PhysX"], false));
        for file in ["setup.cfg", "Display.Driver/DisplayDriver.nvi", "NVI2/file", "HDAudio/HDAudio.nvi", "PhysX/PhysX.nvi", "MSVCRT/runtime.nvi"] {
            let path=out.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path,b"fixture").unwrap();
        }
        assert!(is_ready(&out, &["HDAudio", "PhysX"], false));
        std::fs::create_dir(out.join("ShadowPlay")).unwrap();
        assert!(!is_ready(&out, &["HDAudio", "PhysX"], false));
        assert!(!is_ready(&out, &["HDAudio"], false));
        assert!(ready_file(&out).ends_with("617.42-optimized.ok"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn versions_and_urls() {
        assert!(valid_version("617.42"));
        assert!(!valid_version("617.4"));
        assert!(!valid_version("61a.42"));
        assert!(!valid_version("617.42/../x"));
        assert!(package_url("617.42", false).ends_with("617.42-desktop-win10-win11-64bit-international-dch-whql.exe"));
        assert!(valid_version(&recommend(Family::Blackwell).unwrap().version));
        assert_eq!(recommend(Family::Pascal).unwrap().version, "537.58");
        for f in [Family::Blackwell, Family::Ada, Family::Ampere, Family::Turing, Family::Pascal, Family::Maxwell] {
            let r = recommend(f).unwrap();
            assert!(valid_version(&r.version), "{}", r.version);
            assert!(r.alt.as_deref().is_none_or(|a| a == "newest" || valid_version(a)));
        }
        assert_eq!(norm_name("NVIDIA GeForce RTX 4060 Laptop GPU"), "geforce rtx 4060");
        assert!(official_url("https://us.download.nvidia.com/Windows/466.47/466.47-desktop-win10-64bit-international-dch-whql.exe", "466.47"));
        assert!(!official_url("https://evil.com/Windows/466.47/466.47-x.exe", "466.47"));
    }

    #[test]
    fn installer_links_are_emptied() {
        let a = r#"<string name="ProgressPresentationUrl" value="https://a/b?c"/><string name="X" value="y"/><string name="ProgressPresentationSelectedPackageUrl" value="https://d/"/>"#;
        let b = r#"<string name="ProgressPresentationUrl" value=""/><string name="X" value="y"/><string name="ProgressPresentationSelectedPackageUrl" value=""/>"#;
        assert_eq!(without_ads(a), b);
        assert_eq!(without_ads(b), b);
        assert_eq!(without_ads("<x/>"), "<x/>");
    }

    /// Runs only when a real package is given: FERROTUNE_NV_PKG=path\to\617.42.exe
    #[test]
    fn prepare_real_package() {
        let Ok(pkg) = std::env::var("FERROTUNE_NV_PKG") else { return };
        let out = std::env::temp_dir().join(format!("ferrotune-nv-test-{}", std::process::id()));
        assert!(!out.exists());
        let size = prepare(Path::new(&pkg), &out, &["HDAudio"], false).unwrap();
        assert!(out.join("HDAudio/HDAudio.nvi").exists());
        assert!(!out.join("PhysX").exists());
        assert!(!out.join("NvApp/NvApp.nvi").exists());
        assert!(out.join("NvApp/Unified_EULA").exists());
        let cfg = std::fs::read_to_string(out.join("NVI2/presentations.cfg")).unwrap();
        assert!(!cfg.contains("http") && cfg.contains("ProgressPresentationUrl"), "{cfg}");
        assert!(size > 1 << 30);
        assert!(is_ready(&out, &["HDAudio"], false));
        let all=["PhysX","HDAudio","NvDLISR","NVPCF"];
        prepare(Path::new(&pkg), &out, &all, false).unwrap();
        assert!(is_ready(&out, &all, false));
        assert!(!is_ready(&out, &[], false));
        std::fs::remove_file(ready_file(&out)).unwrap();
        std::fs::remove_dir_all(&out).unwrap();
    }
}
