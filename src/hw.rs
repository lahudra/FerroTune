//! Hardware and OS detection. Read-only, works without admin rights.

use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::SystemInformation::{
    GetLogicalProcessorInformation, GetPhysicallyInstalledSystemMemory, GlobalMemoryStatusEx, RelationProcessorCore, MEMORYSTATUSEX,
    SYSTEM_LOGICAL_PROCESSOR_INFORMATION,
};

use crate::reg::{self, Hive};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vendor {
    Amd,
    Intel,
    Nvidia,
    Other,
}

#[derive(Clone, Debug)]
pub struct Gpu {
    pub name: String,
    pub vendor: Vendor,
    /// Driver version as the vendor shows it (e.g. NVIDIA "566.36"), else the Windows one.
    pub driver: String,
}

#[derive(Clone, Debug)]
pub struct HwInfo {
    pub cpu: String,
    pub cpu_vendor: Vendor,
    pub cores: u32,
    pub threads: u32,
    pub ram_gb: f64,
    pub gpus: Vec<Gpu>,
    pub board: String,
    pub bios: String,
    pub windows: String,
    pub build: u32,
    pub laptop: bool,
}

impl HwInfo {
    pub fn win11(&self) -> bool {
        self.build >= 22000
    }

    pub fn has_gpu(&self, v: Vendor) -> bool {
        self.gpus.iter().any(|g| g.vendor == v)
    }
}

fn vendor_of(s: &str) -> Vendor {
    let s = s.to_ascii_lowercase();
    if s.contains("nvidia") || s.contains("geforce") {
        Vendor::Nvidia
    } else if s.contains("amd") || s.contains("radeon") || s.contains("advanced micro") {
        Vendor::Amd
    } else if s.contains("intel") {
        Vendor::Intel
    } else {
        Vendor::Other
    }
}

fn cpu_brand() -> (String, Vendor) {
    use std::arch::x86_64::__cpuid;
    {
        let v = __cpuid(0);
        let vendor_bytes: Vec<u8> = [v.ebx, v.edx, v.ecx].iter().flat_map(|r| r.to_le_bytes()).collect();
        let vendor = match &vendor_bytes[..] {
            b"AuthenticAMD" => Vendor::Amd,
            b"GenuineIntel" => Vendor::Intel,
            _ => Vendor::Other,
        };
        let mut brand = Vec::with_capacity(48);
        if __cpuid(0x8000_0000).eax >= 0x8000_0004 {
            for leaf in 0x8000_0002u32..=0x8000_0004 {
                let r = __cpuid(leaf);
                for reg in [r.eax, r.ebx, r.ecx, r.edx] {
                    brand.extend_from_slice(&reg.to_le_bytes());
                }
            }
        }
        let mut name = String::from_utf8_lossy(&brand).trim_matches(char::from(0)).trim().to_string();
        // "AMD Ryzen 5 7500F 6-Core Processor" -> "AMD Ryzen 5 7500F": core count is shown separately.
        if let Some(i) = name.find("-Core Processor") {
            if let Some(sp) = name[..i].rfind(' ') {
                name.truncate(sp);
            }
        }
        (name, vendor)
    }
}

fn core_count() -> u32 {
    unsafe {
        let mut len = 0u32;
        GetLogicalProcessorInformation(std::ptr::null_mut(), &mut len);
        let n = len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>();
        if n == 0 {
            return 0;
        }
        let mut buf: Vec<SYSTEM_LOGICAL_PROCESSOR_INFORMATION> = Vec::with_capacity(n);
        if GetLogicalProcessorInformation(buf.as_mut_ptr(), &mut len) == 0 {
            return 0;
        }
        buf.set_len(len as usize / std::mem::size_of::<SYSTEM_LOGICAL_PROCESSOR_INFORMATION>());
        buf.iter().filter(|i| i.Relationship == RelationProcessorCore).count() as u32
    }
}

fn ram_gb() -> f64 {
    unsafe {
        // Installed modules (32 GB), not what Windows can use after reservations (31.6 GB).
        let mut kb = 0u64;
        if GetPhysicallyInstalledSystemMemory(&mut kb) != 0 && kb > 0 {
            return kb as f64 / (1u64 << 20) as f64;
        }
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) == 0 {
            return 0.0;
        }
        m.ullTotalPhys as f64 / (1u64 << 30) as f64
    }
}

/// NVIDIA's Windows driver version 32.0.15.6636 is "566.36" on their site: last five digits.
pub(crate) fn nvidia_version(win: &str) -> Option<String> {
    let digits: String = win.split('.').skip(2).collect();
    if digits.len() < 5 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let d = &digits[digits.len() - 5..];
    Some(format!("{}.{}", &d[..3], &d[3..]))
}

fn gpus() -> Vec<Gpu> {
    const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
    let Ok(Some(class)) = reg::Key::open(Hive::Hklm, CLASS, false) else { return Vec::new() };
    let mut out: Vec<Gpu> = Vec::new();
    // A card that was swapped out keeps its key here: only the ones in the PC now count.
    let present = crate::irq::display_keys();
    for sub in class.subkeys() {
        if !sub.chars().all(|c| c.is_ascii_digit()) || !present.contains(&sub) {
            continue;
        }
        let path = format!(r"{CLASS}\{sub}");
        let Some(name) = reg::read_string(Hive::Hklm, &path, "DriverDesc") else { continue };
        let lower = name.to_ascii_lowercase();
        if ["basic display", "basic render", "remote display", "virtual"].iter().any(|k| lower.contains(k)) {
            continue;
        }
        let provider = reg::read_string(Hive::Hklm, &path, "ProviderName").unwrap_or_default();
        let vendor = match vendor_of(&name) {
            Vendor::Other => vendor_of(&provider),
            v => v,
        };
        let win = reg::read_string(Hive::Hklm, &path, "DriverVersion").unwrap_or_default();
        let driver = match vendor {
            Vendor::Nvidia => nvidia_version(&win).unwrap_or(win),
            _ => win,
        };
        if !out.iter().any(|g| g.name == name) {
            out.push(Gpu { name, vendor, driver });
        }
    }
    out
}

/// "Gigabyte Technology Co., Ltd." -> "Gigabyte", "ASUSTeK COMPUTER INC." -> "ASUS".
fn short_vendor(s: &str) -> String {
    let l = s.to_ascii_lowercase();
    for (k, v) in [("asustek", "ASUS"), ("gigabyte", "Gigabyte"), ("micro-star", "MSI"), ("asrock", "ASRock"), ("biostar", "Biostar")] {
        if l.contains(k) {
            return v.to_string();
        }
    }
    s.to_string()
}

/// A battery alone is not enough: a desktop with a USB-connected UPS reports one too.
fn laptop() -> bool {
    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn PowerDeterminePlatformRoleEx(version: u32) -> i32;
    }
    unsafe {
        // 1 desktop, 3 workstation, 4-5 and 7 servers (what the board's firmware says about itself).
        match PowerDeterminePlatformRoleEx(2) {
            2 | 8 => return true, // Mobile or slate, also when the battery is absent.
            1 | 3 | 4 | 5 | 7 => return false,
            _ => (),
        }
        let mut s: SYSTEM_POWER_STATUS = std::mem::zeroed();
        // BatteryFlag 128 = no system battery; 255 = unknown.
        GetSystemPowerStatus(&mut s) != 0 && s.BatteryFlag != 128 && s.BatteryFlag != 255
    }
}

pub fn detect() -> HwInfo {
    let (cpu, cpu_vendor) = cpu_brand();
    let threads = std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(0);
    const BIOS: &str = r"HARDWARE\DESCRIPTION\System\BIOS";
    let r = |k: &str| reg::read_string(Hive::Hklm, BIOS, k).unwrap_or_default();
    let board = format!("{} {}", short_vendor(&r("BaseBoardManufacturer")), r("BaseBoardProduct")).trim().to_string();
    let bios = format!("{} ({})", r("BIOSVersion"), r("BIOSReleaseDate"));

    const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build: u32 = reg::read_string(Hive::Hklm, NT, "CurrentBuild").and_then(|s| s.parse().ok()).unwrap_or(0);
    let ubr = reg::read_string(Hive::Hklm, NT, "UBR").unwrap_or_default();
    let display = reg::read_string(Hive::Hklm, NT, "DisplayVersion").unwrap_or_default();
    let edition = match reg::read_string(Hive::Hklm, NT, "EditionID").unwrap_or_default().as_str() {
        "Professional" => "Pro".to_string(),
        "Core" => "Home".to_string(),
        other => other.to_string(),
    };
    // ProductName still says "Windows 10" on Windows 11, so derive the major from the build.
    let major = if build >= 22000 { "11" } else { "10" };
    let windows = format!("Windows {major} {edition} {display} (build {build}.{ubr})");

    let gpus = match cfg!(debug_assertions).then(|| std::env::var("FERROTUNE_FAKE_GPU")) {
        // FERROTUNE_FAKE_GPU="AMD Radeon RX 7800 XT": preview another card's pages (screenshots).
        Some(Ok(name)) => vec![Gpu { vendor: vendor_of(&name), name, driver: "32.0.21045.11001".into() }],
        _ => gpus(),
    };
    // Some laptops call themselves a desktop: the graphics card's name tells.
    let laptop = laptop() || gpus.iter().any(|g| g.name.to_ascii_lowercase().contains("laptop"));
    HwInfo {
        cpu,
        cpu_vendor,
        cores: core_count(),
        threads,
        ram_gb: ram_gb(),
        gpus,
        board,
        bios,
        windows,
        build,
        laptop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nvidia_version_format() {
        assert_eq!(nvidia_version("32.0.15.6636").as_deref(), Some("566.36"));
        assert_eq!(nvidia_version("32.0.16.1742").as_deref(), Some("617.42"));
        assert_eq!(nvidia_version("32.0.版本.999"), None);
    }

    #[test]
    fn detect_runs() {
        let h = detect();
        assert!(h.threads > 0 && h.cores > 0 && h.cores <= h.threads);
        assert!(!h.cpu.is_empty() && h.build > 0);
        eprintln!("{h:#?}");
    }
}
