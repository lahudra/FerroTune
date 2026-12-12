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

/// Devices in the PC now whose name contains `what` (PCI, HD Audio, USB).
fn devices_named(what: &str) -> Vec<String> {
    let mut out = Vec::new();
    for n in crate::irq::present() {
        let id = n.instance.to_ascii_uppercase();
        if ["PCI\\", "HDAUDIO\\", "USB\\"].iter().any(|b| id.starts_with(b)) && n.name.to_ascii_lowercase().contains(what) && !out.contains(&n.name) {
            out.push(n.name);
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

/// URL path form of a board name: runs of anything but letters and digits become one `sep`.
fn slug(model: &str, sep: &str) -> String {
    model.split(|c: char| !c.is_ascii_alphanumeric()).filter(|p| !p.is_empty()).collect::<Vec<_>>().join(sep)
}

fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Gigabyte's page address for a board. Their site search is no use: opened from outside it answers
/// "under maintenance". Firmware does not tell the revision, but the site redirects "rev-10" to the
/// closest one it has. Boards of the 800 series often have no revision at all, and the ones up to
/// the 200 series (and AMD 300) carry a "GA-" the firmware leaves out.
fn gigabyte_path(model: &str) -> String {
    let m = slug(model, "-");
    let m = m.strip_suffix("-CF").unwrap_or(&m);
    let chipset = m.strip_prefix("GA-").unwrap_or(m);
    let letters: String = chipset.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
    let digits: String = chipset[letters.len()..].chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.len() == 3 && digits.starts_with('8') {
        return format!("{m}/support");
    }
    let old = match digits.as_str() {
        "110" | "150" | "170" | "250" | "270" | "320" | "350" => true,
        "370" => letters != "Z",
        d => d.len() == 2 && d != "99",
    };
    let ga = if old && !m.starts_with("GA-") { "GA-" } else { "" };
    format!("{ga}{m}-rev-10/support")
}

/// The board's own page on its maker's site (drivers, BIOS).
pub fn board_url(board: &str, cpu: Vendor) -> String {
    let (maker, model) = board.split_once(' ').unwrap_or(("", board));
    // MSI's firmware adds the internal number: "MAG B550 TOMAHAWK (MS-7C91)".
    let model = model.split(" (MS-").next().unwrap_or(model).trim();
    match maker.to_ascii_lowercase().as_str() {
        "gigabyte" => format!("https://www.gigabyte.com/Motherboard/{}", gigabyte_path(model)),
        "asus" => format!("https://www.asus.com/searchresult?searchType=support&searchKey={}", percent(model)),
        "msi" => format!("https://www.msi.com/search/{}", percent(model)),
        // "B650M-HDV/M.2" is at ".../B650M-HDVM.2/": the slash is dropped.
        "asrock" => format!(
            "https://www.asrock.com/mb/{}/{}/index.asp#Download",
            if cpu == Vendor::Intel { "Intel" } else { "AMD" },
            percent(&model.replace('/', ""))
        ),
        _ => format!("https://www.bing.com/search?q={}%20support%20drivers", percent(board)),
    }
}

/// Where to pick the board by hand when its own page is not found.
pub fn board_fallback(board: &str) -> Option<&'static str> {
    let maker = board.split(' ').next().unwrap_or_default().to_ascii_lowercase();
    Some(match maker.as_str() {
        "gigabyte" => "https://www.gigabyte.com/Support/Consumer/Download",
        "asus" => "https://www.asus.com/support/download-center/",
        "msi" => "https://www.msi.com/support/download",
        "asrock" => "https://www.asrock.com/support/index.asp",
        _ => return None,
    })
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
    let (url, headers, file) = match kind {
        Kind::Amd => {
            let url = amd_installer_url()?;
            let name = url.rsplit('/').next().unwrap_or("amd-setup.exe").to_string();
            (url, format!("{}\r\nReferer: https://www.amd.com/\r\n", crate::net::BROWSER_UA), name)
        }
        Kind::Intel => (INTEL_DSA.to_string(), format!("{}\r\n", crate::net::BROWSER_UA), "Intel-Driver-and-Support-Assistant-Installer.exe".to_string()),
        _ => return Err("not an installer".into()),
    };
    let exe = dir.join(file);
    // AMD's file name carries the version; Intel's is always the same, so get the current one every time.
    if kind == Kind::Intel || !exe.exists() {
        crate::net::download_h(&url, &headers, &exe, progress)?;
    }
    let signed = if kind == Kind::Amd { crate::amd::signed_by_amd(&exe) } else { crate::trust::require_signer(&exe, "Intel Corporation") };
    if let Err(e) = signed {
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
        // Every address here was opened in a browser (2026-12-12) and shows the board's page.
        let amd = |b: &str| board_url(b, Vendor::Amd);
        let gb = |m: &str| amd(&format!("Gigabyte {m}")).replace("https://www.gigabyte.com/Motherboard/", "");
        assert_eq!(gb("B650M GAMING WIFI"), "B650M-GAMING-WIFI-rev-10/support");
        assert_eq!(gb("B450M DS3H"), "B450M-DS3H-rev-10/support");
        assert_eq!(gb("B550M AORUS PRO-P"), "B550M-AORUS-PRO-P-rev-10/support");
        assert_eq!(gb("Z370 HD3"), "Z370-HD3-rev-10/support");
        assert_eq!(gb("X870E AORUS MASTER"), "X870E-AORUS-MASTER/support");
        assert_eq!(gb("B860M GAMING X"), "B860M-GAMING-X/support");
        assert_eq!(gb("AB350-Gaming 3"), "GA-AB350-Gaming-3-rev-10/support");
        assert_eq!(gb("AX370-Gaming K7"), "GA-AX370-Gaming-K7-rev-10/support");
        assert_eq!(gb("A320M-S2H-CF"), "GA-A320M-S2H-rev-10/support");
        assert_eq!(gb("H81M-S2PV"), "GA-H81M-S2PV-rev-10/support");
        assert_eq!(gb("GA-Z97X-Gaming 5"), "GA-Z97X-Gaming-5-rev-10/support");
        assert_eq!(amd("MSI MAG B550 TOMAHAWK (MS-7C91)"), "https://www.msi.com/search/MAG%20B550%20TOMAHAWK");
        assert_eq!(amd("ASUS TUF GAMING B650-PLUS WIFI"), "https://www.asus.com/searchresult?searchType=support&searchKey=TUF%20GAMING%20B650-PLUS%20WIFI");
        assert_eq!(amd("ASRock B650M-HDV/M.2"), "https://www.asrock.com/mb/AMD/B650M-HDVM.2/index.asp#Download");
        assert_eq!(board_url("ASRock B760M Pro RS/D4", Vendor::Intel), "https://www.asrock.com/mb/Intel/B760M%20Pro%20RSD4/index.asp#Download");
        assert!(amd("").starts_with("https://www.bing.com/") && board_fallback("Biostar B450MH").is_none());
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
