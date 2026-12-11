//! AMD Radeon driver: the recommended AMD Software (Adrenalin) version per GPU family, downloaded from
//! AMD's own servers, checked for AMD's signature and installed through AMD's installer window.
//! Nothing is redistributed or modified.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use crate::reg::{self, Hive};
use crate::sys::l;
use crate::trust;

/// AMD signs its packages under either name.
const SIGNERS: &[&str] = &["Advanced Micro Devices, Inc.", "Advanced Micro Devices"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Family {
    Rdna4,
    Rdna3,
    Rdna2,
    Rdna1,
    /// Integrated graphics, Vega, Polaris, Radeon PRO and anything else: no pick, newest from AMD.
    Other,
}

impl Family {
    fn key(self) -> &'static str {
        match self {
            Family::Rdna4 => "rdna4",
            Family::Rdna3 => "rdna3",
            Family::Rdna2 => "rdna2",
            Family::Rdna1 => "rdna1",
            Family::Other => "",
        }
    }
}

/// "AMD Radeon RX 7800 XT" -> Rdna3, "Radeon RX 6600M" -> Rdna2, "AMD Radeon(TM) Graphics" -> Other.
pub fn family(name: &str) -> Family {
    let up = name.to_ascii_uppercase();
    let Some(i) = up.find("RX ") else { return Family::Other };
    let digits: String = up[i + 3..].chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() != 4 {
        return Family::Other; // RX 580, RX Vega 64...
    }
    match digits.as_bytes()[0] {
        b'9' => Family::Rdna4,
        b'7' => Family::Rdna3,
        b'6' => Family::Rdna2,
        b'5' => Family::Rdna1,
        _ => Family::Other,
    }
}

#[derive(Deserialize, Clone, Debug)]
pub struct Driver {
    pub version: String,
    pub month_ru: String,
    pub month_en: String,
    pub url: String,
    pub families: Vec<String>,
}

#[derive(Deserialize, Clone, Debug)]
pub struct Recommend {
    pub families: Vec<String>,
    pub versions: Vec<String>,
    #[serde(default)]
    pub alt: Option<String>,
    pub note_ru: String,
    pub note_en: String,
}

#[derive(Deserialize)]
struct Catalog {
    driver: Vec<Driver>,
    recommend: Vec<Recommend>,
}

static CATALOG: &str = include_str!("../catalog/amd.toml");

fn catalog() -> Catalog {
    toml::from_str(CATALOG).expect("built-in amd.toml is invalid")
}

/// Drivers that support this family, newest first.
pub fn drivers(f: Family) -> Vec<Driver> {
    catalog().driver.into_iter().filter(|d| d.families.iter().any(|x| x == f.key())).collect()
}

pub fn recommend(f: Family) -> Option<Recommend> {
    catalog().recommend.into_iter().find(|r| r.families.iter().any(|x| x == f.key()))
}

/// The pseudo-version for AMD's auto-detect installer (always the current release).
pub const NEWEST: &str = "newest";

/// Installed AMD Software version ("24.12.1") from the display adapter's registry key, if any.
pub fn installed_version() -> Option<String> {
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let class = reg::Key::open(Hive::Hklm, CLASS, false).ok()??;
    class
        .subkeys()
        .into_iter()
        .filter(|s| s.chars().all(|c| c.is_ascii_digit()))
        .find_map(|s| reg::read_string(Hive::Hklm, &format!(r"{CLASS}\{s}"), "RadeonSoftwareVersion"))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// %ProgramData%\FerroTune\amd, writable only by administrators.
pub fn work_root() -> Result<PathBuf, String> {
    let root = crate::nvidia::work_root()?.parent().ok_or("work root")?.join("amd");
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    Ok(root)
}

/// The same folder without creating it (works without admin rights).
pub fn root_guess() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune").join("amd"))
}

fn file_name(version: &str) -> String {
    format!("amd-{version}.exe")
}

fn signed_by_amd(p: &Path) -> Result<(), String> {
    let who = trust::signer(p)?;
    if SIGNERS.contains(&who.as_str()) {
        Ok(())
    } else {
        Err(format!("{}: {} «{who}», {} AMD", p.display(), l("подписан", "signed by"), l("а нужна подпись", "expected")))
    }
}

/// Downloaded package for this version, if it is there and signed by AMD.
pub fn cached(root: &Path, version: &str) -> Option<PathBuf> {
    let p = root.join(file_name(version));
    (p.exists() && signed_by_amd(&p).is_ok()).then_some(p)
}

/// Download a package from AMD's servers (or the auto-detect installer for NEWEST) and check AMD's signature.
pub fn download(root: &Path, version: &str, progress: impl FnMut(u64, u64) -> bool) -> Result<PathBuf, String> {
    let url = if version == NEWEST {
        crate::drivers::amd_installer_url()?
    } else {
        catalog()
            .driver
            .into_iter()
            .find(|d| d.version == version)
            .map(|d| d.url)
            .ok_or_else(|| format!("{} {version}", l("Нет такой версии:", "No such version:")))?
    };
    // The auto-detect installer changes with every release: never reuse an old copy.
    let dest = root.join(file_name(version));
    if version == NEWEST {
        let _ = std::fs::remove_file(&dest);
    }
    let headers = format!("{}\r\nReferer: https://www.amd.com/\r\n", crate::net::BROWSER_UA);
    crate::net::download_h(&url, &headers, &dest, progress)?;
    trust::admin_only(&dest)?;
    if let Err(e) = signed_by_amd(&dest) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

/// Start AMD's installer (its own window).
pub fn launch(exe: &Path) -> Result<(), String> {
    std::process::Command::new(exe).current_dir(exe.parent().unwrap_or(Path::new("."))).spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn used_bytes(root: &Path) -> u64 {
    std::fs::read_dir(root).map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

pub fn cleanup(root: &Path) -> Result<(), String> {
    for e in std::fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
        std::fs::remove_file(e.path()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn families() {
        assert_eq!(family("AMD Radeon RX 9070 XT"), Family::Rdna4);
        assert_eq!(family("AMD Radeon RX 9060 XT"), Family::Rdna4);
        assert_eq!(family("AMD Radeon RX 7800 XT"), Family::Rdna3);
        assert_eq!(family("AMD Radeon RX 7600M XT"), Family::Rdna3);
        assert_eq!(family("AMD Radeon RX 6700 XT"), Family::Rdna2);
        assert_eq!(family("AMD Radeon RX 5700 XT"), Family::Rdna1);
        assert_eq!(family("Radeon RX 580 Series"), Family::Other);
        assert_eq!(family("Radeon RX Vega 64"), Family::Other);
        assert_eq!(family("AMD Radeon(TM) Graphics"), Family::Other);
        assert_eq!(family("AMD Radeon 780M Graphics"), Family::Other);
    }

    #[test]
    fn catalog_sane() {
        let c = catalog();
        for d in &c.driver {
            assert!(d.url.starts_with("https://drivers.amd.com/drivers/") && d.url.ends_with(".exe"), "{}", d.url);
            assert!(d.url.contains(&format!("-{}-", d.version)), "{}", d.url);
        }
        for f in [Family::Rdna4, Family::Rdna3, Family::Rdna2] {
            let r = recommend(f).expect("every RDNA 2-4 family has a pick");
            let list: Vec<String> = drivers(f).into_iter().map(|d| d.version).collect();
            for v in r.versions.iter().chain(r.alt.iter().filter(|a| *a != NEWEST)) {
                assert!(list.contains(v), "{v} is not offered for {f:?}");
            }
        }
        assert!(recommend(Family::Rdna1).is_none());
    }

    /// Network: every package is on AMD's servers (HEAD-like: only the first bytes).
    #[test]
    fn packages_online() {
        if std::env::var("FERROTUNE_NET_TEST").is_err() {
            return;
        }
        let headers = format!("{}\r\nReferer: https://www.amd.com/\r\n", crate::net::BROWSER_UA);
        let tmp = std::env::temp_dir().join("ferrotune-amd-probe.bin");
        for d in catalog().driver {
            let mut got = 0u64;
            let r = crate::net::download_h(&d.url, &headers, &tmp, |done, total| {
                got = total;
                done < (1 << 20)
            });
            let _ = std::fs::remove_file(tmp.with_extension("part"));
            assert!(got > 500_000_000, "{}: {r:?} size {got}", d.version);
        }
    }
}
