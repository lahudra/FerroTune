//! Driver updates from the vendors' own sites, matched to the user's hardware:
//! AMD (Radeon + Ryzen chipset, AMD's auto-detect installer), Intel (Driver & Support Assistant),
//! NVIDIA (our own page), and the motherboard maker's support page for Realtek audio / LAN / Wi-Fi.
//! Nothing is bundled: installers come from the vendor at click time and must carry its signature.

use std::path::PathBuf;

use crate::hw::{HwInfo, Vendor};
use crate::sys::l;

const AMD_PAGE: &str = "https://www.amd.com/en/support/download/drivers.html";
const AMD_PREFIX: &str = "https://drivers.amd.com/drivers/installer/";
const INTEL_DSA: &str = "https://dsadata.intel.com/installer";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// AMD Software auto-detect installer: Radeon graphics and Ryzen chipset.
    Amd,
    /// Intel Driver & Support Assistant: finds drivers for Intel CPU / graphics / Wi-Fi.
    Intel,
    /// Motherboard maker's support page: Realtek audio, LAN, Wi-Fi, BIOS.
    Board,
}

#[derive(Clone, Debug)]
pub struct Offer {
    pub kind: Kind,
    pub title: String,
    pub detail: String,
    pub button: String,
}

/// Devices whose name contains `what` (PCI, HD Audio, USB), from the device tree in the registry.
fn devices_named(what: &str) -> Vec<String> {
    let mut out = Vec::new();
    for bus in ["PCI", "HDAUDIO", "USB"] {
        let base = format!(r"SYSTEM\CurrentControlSet\Enum\{bus}");
        let Ok(Some(k)) = crate::reg::Key::open(crate::reg::Hive::Hklm, &base, false) else { continue };
        for id in k.subkeys() {
            let Ok(Some(dk)) = crate::reg::Key::open(crate::reg::Hive::Hklm, &format!(r"{base}\{id}"), false) else { continue };
            for inst in dk.subkeys() {
                let p = format!(r"{base}\{id}\{inst}");
                let name = crate::reg::read_string(crate::reg::Hive::Hklm, &p, "FriendlyName")
                    .or_else(|| crate::reg::read_string(crate::reg::Hive::Hklm, &p, "DeviceDesc"))
                    .unwrap_or_default();
                let name = name.rsplit(';').next().unwrap_or("").trim().to_string();
                if name.to_ascii_lowercase().contains(what) && !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// What to offer on this PC. AMD and Intel never mix: only the vendors actually present.
pub fn offers(hw: &HwInfo) -> Vec<Offer> {
    let mut v = Vec::new();
    let gpu_of = |vendor: Vendor| hw.gpus.iter().find(|g| g.vendor == vendor).map(|g| g.name.clone());
    // NVIDIA has its own page (exact driver, official or optimized, DDU): not repeated here.
    // The Radeon itself is on the "AMD driver" page (a tested version): here only the Ryzen chipset.
    let own_page = hw.has_gpu(Vendor::Amd) && !hw.has_gpu(Vendor::Nvidia);
    let amd_gpu = gpu_of(Vendor::Amd).filter(|_| !own_page);
    if hw.cpu_vendor == Vendor::Amd || amd_gpu.is_some() {
        let what = match (hw.cpu_vendor == Vendor::Amd, &amd_gpu) {
            (true, Some(g)) => format!("{} + {g}", l("чипсет Ryzen", "Ryzen chipset")),
            (true, None) => l("чипсет Ryzen (драйвер платформы, питание ядер)", "Ryzen chipset (platform driver, core power)").into(),
            (false, Some(g)) => g.clone(),
            _ => String::new(),
        };
        v.push(Offer {
            kind: Kind::Amd,
            title: format!("AMD · {what}"),
            detail: l(
                "Официальный установщик AMD с автоопределением: сам находит нужные драйверы для твоего железа. Скачивается с amd.com, подпись AMD проверяется. Дальше в нём только «Далее».",
                "AMD's official auto-detect installer finds the right drivers for your hardware. Downloaded from amd.com, AMD's signature is checked. Then just click Next.",
            )
            .to_string()
                + if own_page {
                    l(
                        " Видеокарту в нём не ставь (сними с неё галочку): для неё проверенная версия на вкладке «Драйвер AMD».",
                        " Skip the graphics driver in it (untick it): the tested version for your card is on the AMD driver page.",
                    )
                } else {
                    ""
                },
            button: l("Скачать и запустить", "Download and run").into(),
        });
    }
    let intel_gpu = gpu_of(Vendor::Intel);
    if hw.cpu_vendor == Vendor::Intel || intel_gpu.is_some() {
        v.push(Offer {
            kind: Kind::Intel,
            title: format!("Intel · {}", intel_gpu.unwrap_or_else(|| hw.cpu.clone())),
            detail: l(
                "Intel Driver & Support Assistant: официальная программа Intel, сама подбирает драйверы чипсета, графики, Wi-Fi и сети. Скачивается с intel.com, подпись Intel проверяется.",
                "Intel Driver & Support Assistant: Intel's official app finds chipset, graphics, Wi-Fi and network drivers itself. Downloaded from intel.com, Intel's signature is checked.",
            )
            .into(),
            button: l("Скачать и запустить", "Download and run").into(),
        });
    }
    if !hw.board.is_empty() && !hw.laptop {
        let realtek = devices_named("realtek");
        let detail = if realtek.is_empty() {
            l("Звук, сеть, Wi-Fi и BIOS: на официальной странице производителя платы.", "Audio, network, Wi-Fi and BIOS: on the board maker's official page.").to_string()
        } else {
            format!(
                "{} {}. {}",
                l("Найдено:", "Found:"),
                realtek.join(", "),
                l("Их драйверы (звук, сеть) берутся со страницы твоей материнской платы у производителя: там версия под эту плату.", "Their drivers (audio, network) come from your board's page at its maker: that version is made for this board.")
            )
        };
        v.push(Offer {
            kind: Kind::Board,
            title: format!("{} · {}", l("Материнская плата", "Motherboard"), hw.board),
            detail,
            button: l("Открыть сайт производителя", "Open the maker's site").into(),
        });
    }
    v
}

/// Official support search for the board on its maker's site.
pub fn board_url(board: &str) -> String {
    let lower = board.to_ascii_lowercase();
    let model = board.split_once(' ').map(|(_, m)| m).unwrap_or(board).trim();
    let q: String = model.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_string() } else { "%20".into() }).collect();
    if lower.starts_with("gigabyte") {
        format!("https://www.gigabyte.com/Search?kw={q}")
    } else if lower.starts_with("asus") {
        format!("https://www.asus.com/searchresult?searchType=support&searchKey={q}")
    } else if lower.starts_with("msi") {
        format!("https://www.msi.com/search/{q}")
    } else if lower.starts_with("asrock") {
        format!("https://www.asrock.com/search/index.asp?Model={q}")
    } else {
        format!("https://www.bing.com/search?q={}%20support%20drivers", q)
    }
}

fn work_dir() -> Result<PathBuf, String> {
    let d = crate::nvidia::work_root()?.parent().ok_or("work root")?.join("drivers");
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    Ok(d)
}

/// The current auto-detect installer link from AMD's driver page.
pub fn amd_installer_url() -> Result<String, String> {
    let page = crate::net::get_text_h(AMD_PAGE, &format!("{}\r\n", crate::net::BROWSER_UA))?;
    page.split('"')
        .find(|s| s.starts_with(AMD_PREFIX) && s.contains("minimalsetup") && s.ends_with(".exe"))
        .map(str::to_string)
        .ok_or_else(|| l("На странице AMD не нашлась ссылка на установщик.", "No installer link on AMD's page.").into())
}

/// Download the vendor's installer, check its signature, start it (it shows its own window).
pub fn run_installer(kind: Kind, progress: impl FnMut(u64, u64) -> bool) -> Result<(), String> {
    let dir = work_dir()?;
    let (url, headers, file, signer) = match kind {
        Kind::Amd => {
            let url = amd_installer_url()?;
            let name = url.rsplit('/').next().unwrap_or("amd-setup.exe").to_string();
            (url, format!("{}\r\nReferer: https://www.amd.com/\r\n", crate::net::BROWSER_UA), name, "Advanced Micro Devices")
        }
        Kind::Intel => (INTEL_DSA.to_string(), format!("{}\r\n", crate::net::BROWSER_UA), "Intel-Driver-and-Support-Assistant-Installer.exe".to_string(), "Intel Corporation"),
        _ => return Err("not an installer".into()),
    };
    let exe = dir.join(file);
    if !exe.exists() {
        crate::net::download_h(&url, &headers, &exe, progress)?;
    }
    if let Err(e) = crate::trust::require_signer(&exe, signer) {
        let _ = std::fs::remove_file(&exe);
        return Err(e);
    }
    std::process::Command::new(&exe).current_dir(&dir).spawn().map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_urls() {
        assert_eq!(board_url("Gigabyte B650M GAMING WIFI"), "https://www.gigabyte.com/Search?kw=B650M%20GAMING%20WIFI");
        assert!(board_url("MSI MAG B550 TOMAHAWK").starts_with("https://www.msi.com/search/MAG%20B550"));
    }

    /// Network test, only with FERROTUNE_NET_TEST=1.
    #[test]
    fn amd_link_found() {
        if std::env::var("FERROTUNE_NET_TEST").is_err() {
            return;
        }
        let u = amd_installer_url().unwrap();
        assert!(u.starts_with(AMD_PREFIX), "{u}");
    }
}
