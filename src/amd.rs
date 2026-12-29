//! AMD Radeon driver: the recommended AMD Software (Adrenalin) version per GPU family, downloaded from
//! AMD's own servers, checked for AMD's signature and installed through AMD's installer window.
//! Optional staging keeps original driver folders and exports the active INF.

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

pub(crate) fn mobile_rx(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("LAPTOP") || upper.split_once("RX ").is_some_and(|(_, model)| {
        let model = model.trim_start();
        let suffix = model.trim_start_matches(|c: char| c.is_ascii_digit());
        suffix.len() < model.len() && suffix.starts_with(['M', 'S'])
    })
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
    crate::irq::display_keys()
        .into_iter()
        .find_map(|s| reg::read_string(Hive::Hklm, &format!(r"{CLASS}\{s}"), "RadeonSoftwareVersion"))
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// %ProgramData%\FerroTune\amd, writable only by administrators.
pub fn work_root() -> Result<PathBuf, String> {
    trust::work_dir("amd")
}

/// The same folder without creating it (works without admin rights).
pub fn root_guess() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune").join("amd"))
}

fn file_name(version: &str) -> String {
    format!("amd-{version}.exe")
}

pub fn signed_by_amd(p: &Path) -> Result<(), String> {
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
    (crate::sys::safe_path(&p).is_ok() && signed_by_amd(&p).is_ok()).then_some(p)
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
    let headers = format!("{}\r\nReferer: https://www.amd.com/\r\n", crate::net::BROWSER_UA);
    crate::net::download_h(&url, &headers, &dest, progress)?;
    trust::admin_only(&dest)?;
    if let Err(e) = signed_by_amd(&dest) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

fn package_part(path:&str,audio:bool)->bool {
    let lower=path.to_ascii_lowercase();
    if lower.contains(':') || lower.contains('\\') || lower.starts_with('/') || lower.split('/').any(|s|s==".." || s.ends_with('.') && s!="." || s.ends_with(' ')) {
        return false
    }
    let path=lower.strip_prefix("./").unwrap_or(&lower);
    path.starts_with("packages/drivers/display/") || audio && path.starts_with("packages/drivers/audio/")
}

// A VEN/DEV prefix alone would also accept another board's SUBSYS-only entry.
const INF_IDS: &str = r#"
    $ids = @((@($pnp.HardwareID) + @($pnp.CompatibleID)) |
        Where-Object { $_ -match '^PCI\\VEN_1002&DEV_[0-9a-f]{4}(&|$)' } |
        ForEach-Object { [regex]::Escape($_) })
    if (!$ids.Count) { throw 'No Radeon hardware IDs' }
    $modelPattern = '^\s*[^;=]+=[^;]*,\s*"?(?:' + ($ids -join '|') + ')"?\s*(?:[,;]|$)'
"#;

// Keep complete signed driver directories and let Windows decide which INFs match.
pub fn prepare_driver(exe:&Path,audio:bool)->Result<String,String>{
    use std::os::windows::process::CommandExt;
    use std::os::windows::fs::OpenOptionsExt;
    let root=work_root()?;
    trust::admin_only(exe)?;
    let locked=std::fs::OpenOptions::new().read(true).share_mode(1).open(exe).map_err(|e|e.to_string())?;
    signed_by_amd(exe)?;
    let token=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|e|e.to_string())?.as_nanos();
    let dir=root.join(format!("driver-{token}"));
    let tar=||{
        let mut c=std::process::Command::new(crate::nvidia::system_tool("tar.exe"));
        c.creation_flags(0x08000000);
        c
    };
    let listing=tar().arg("-tf").arg(exe).output().map_err(|e|e.to_string())?;
    if !listing.status.success(){return Err("Unsupported AMD archive".into())}
    let files=std::str::from_utf8(&listing.stdout).map_err(|e|e.to_string())?;
    if files.lines().any(|path|path.contains([':', '\\']) || path.starts_with('/') || path.split('/').any(|s|s==".."||s.ends_with(' '))){
        return Err("Unsafe archive path".into())
    }
    let mut folders=std::collections::BTreeSet::new();
    for path in files.lines().filter(|path|package_part(path,audio)){
        if path.to_ascii_lowercase().ends_with(".inf"){
            folders.insert(path.split('/').take(if path.starts_with("./"){4}else{3}).collect::<Vec<_>>().join("/"));
        }
    }
    if !folders.iter().any(|s|s.to_ascii_lowercase().ends_with("/display")){return Err("No AMD display INF".into())}
    if audio && !folders.iter().any(|s| s.to_ascii_lowercase().ends_with("/audio")) {
        return Err(l("В пакете нет выбранного аудиодрайвера HDMI", "Selected HDMI audio driver missing in package").into());
    }
    std::fs::create_dir(&dir).map_err(|e|e.to_string())?;
    trust::admin_only(&dir)?;
    if !tar().arg("-xf").arg(exe).arg("-C").arg(&dir).args(&folders).status().map_err(|e|e.to_string())?.success(){
        return Err("AMD extraction failed".into())
    }
    let out=dir.to_str().ok_or("Invalid path")?.replace('\'',"''");
    let audit=crate::debloat::powershell(&format!(r#"
        $ErrorActionPreference='Stop'
        $root='{out}'
        $gpu=@(Get-CimInstance Win32_PnPSignedDriver | Where-Object {{ $_.DeviceClass -eq 'DISPLAY' -and $_.DeviceID -like 'PCI\VEN_1002*' }})
        if ($gpu.Count -ne 1 -or $gpu[0].InfName -notmatch '^oem\d+\.inf$') {{throw 'Expected one AMD display adapter and an OEM driver'}}
        $inf=@(Get-ChildItem -LiteralPath "$root\Packages\Drivers\Display" -Filter '*.inf' -File -Recurse)
        $pnp = Get-CimInstance Win32_PnPEntity -Filter "PNPClass='Display'" | Where-Object DeviceID -eq $gpu[0].DeviceID
        {INF_IDS}
        $candidates=@($inf | Where-Object {{Select-String -LiteralPath $_.FullName -Pattern $modelPattern -Quiet}})
        if (!$candidates.Count) {{throw 'GPU hardware ID missing in INF'}}
        foreach($pkg in $candidates) {{
            $cat=Select-String -LiteralPath $pkg.FullName -Pattern '^\s*CatalogFile(?:\.NTamd64)?\s*=\s*"?([\w.-]+\.cat)"?\s*(?:;.*)?$' | Select-Object -First 1
            if(!$cat -or (Get-AuthenticodeSignature -LiteralPath (Join-Path $pkg.DirectoryName $cat.Matches[0].Groups[1].Value)).Status -ne 'Valid') {{throw 'Missing valid driver catalog'}}
        }}
        $candidates.FullName | Set-Content "$root\matching-inf.txt"
        $backup=New-Item -ItemType Directory -Path "$root\Previous"
        $gpu[0]|Select-Object DeviceID,DriverVersion,InfName|ConvertTo-Json|Set-Content "$root\before.json"
        & "$env:SystemRoot\System32\pnputil.exe" /export-driver $gpu[0].InfName $backup.FullName | Out-Null
        if ($LASTEXITCODE -ne 0 -or !(Get-ChildItem $backup.FullName -Recurse -Filter '*.inf')) {{throw 'Driver export failed'}}
        $gpu[0].DriverVersion
    "#))?;
    drop(locked);
    crate::sys::open_url(&dir.join("Packages").join("Drivers").to_string_lossy());
    Ok(format!("{} {} · {} {}",l("INF подготовлены. Установка вручную через диспетчер устройств. Резервная копия","INFs staged. Install via Device Manager. Backup"),audit.trim(),dir.display(),l("Выбери Previous для отката.","Select Previous to roll back.")))
}

#[test]
fn driver_layout(){
    assert!(package_part("Packages/Drivers/Display/WT6A_INF/a.inf",false));
    assert!(!package_part("Packages/Drivers/Audio/x.inf",false));
    assert!(package_part("Packages/Drivers/Audio/x.inf",true));
    for p in ["Packages/Drivers/Display/../a","Setup.exe","Packages/Apps/Telemetry/app.exe","C:/Packages/Drivers/Display/x"] {
        assert!(!package_part(p,true));
    }
}

/// Start AMD's installer (its own window).
pub fn launch(exe: &Path) -> Result<(), String> {
    crate::sys::safe_path(exe)?;
    signed_by_amd(exe)?;
    std::process::Command::new(exe).current_dir(exe.parent().unwrap_or(Path::new("."))).spawn().map(|_| ()).map_err(|e| e.to_string())
}

fn downloads(root: &Path) -> Result<Vec<PathBuf>, String> {
    crate::sys::safe_path(root)?;
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(root).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let Some(v) = name.to_str().and_then(|s| s.strip_prefix("amd-")).and_then(|s| s.strip_suffix(".exe")) else { continue; };
        if (v == NEWEST || v.split('.').count() == 3 && v.split('.').all(|s| s.parse::<u32>().is_ok()))
            && entry.file_type().map_err(|e| e.to_string())?.is_file() && crate::sys::safe_path(&entry.path()).is_ok() {
            paths.push(entry.path());
        }
    }
    Ok(paths)
}

pub fn used_bytes(root: &Path) -> u64 {
    downloads(root).unwrap_or_default().iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum()
}

pub fn cleanup(root: &Path) -> Result<(), String> {
    for p in downloads(root)? {
        std::fs::remove_file(p).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_keeps_unrelated_files_and_inf_backups() {
        let dir = std::env::temp_dir().join(format!("ft-amd-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::create_dir(dir.join("Previous")).unwrap();
        for name in ["amd-newest.exe", "amd-26.1.1.exe", "amd-notes.exe", "Previous/driver.inf"] {
            std::fs::write(dir.join(name), b"xyz").unwrap();
        }
        assert_eq!(used_bytes(&dir), 6);
        cleanup(&dir).unwrap();
        assert_eq!(used_bytes(&dir), 0);
        assert!(dir.join("Previous/driver.inf").exists() && dir.join("amd-notes.exe").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn radeon_inf_requires_a_whole_device_id() {
        crate::debloat::powershell(&format!(r#"
            $ErrorActionPreference = 'Stop'
            $pnp = [pscustomobject]@{{
                HardwareID = @('PCI\VEN_1002&DEV_ABCD&SUBSYS_12345678')
                CompatibleID = @('PCI\VEN_1002&DEV_ABCD','PCI\CC_0300')
            }}
            {INF_IDS}
            foreach ($line in @('GPU=Install,PCI\VEN_1002&DEV_ABCD&SUBSYS_12345678','GPU=Install, pci\ven_1002&dev_abcd ;ok')) {{
                if ($line -notmatch $modelPattern) {{throw $line}}
            }}
            foreach ($line in @('GPU=Install,PCI\VEN_1002&DEV_ABCD&SUBSYS_87654321','GPU=Install,PCI\VEN_1002&DEV_ABCDE',
                                ';GPU=Install,PCI\VEN_1002&DEV_ABCD','GPU=Install,PCI\CC_0300')) {{
                if ($line -match $modelPattern) {{throw $line}}
            }}
        "#)).unwrap();
    }

    #[test]
    fn families() {
        assert!(mobile_rx("AMD Radeon RX 7600M XT"));
        assert!(mobile_rx("AMD Radeon RX 7600S"));
        assert!(!mobile_rx("AMD Radeon RX 7600 XT"));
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
        let tmp = std::env::temp_dir().join(format!("ferrotune-amd-probe-{}.bin", std::process::id()));
        for d in catalog().driver {
            let mut got = 0u64;
            let r = crate::net::download_h(&d.url, &headers, &tmp, |done, total| {
                got = total;
                done < (1 << 20)
            });
            assert!(!tmp.with_extension(format!("{}.part", std::process::id())).exists());
            assert!(got > 500_000_000, "{}: {r:?} size {got}", d.version);
        }
    }
}
