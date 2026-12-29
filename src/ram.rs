//! RAM: installed modules (any PC, from Windows) and the live timings of the memory controller
//! (AMD Ryzen, read through PawnIO, read-only).
//!
//! The register addresses and bit fields of the Zen memory controller (UMC) are hardware facts,
//! public in AMD's PPR documents and used by ZenTimings / ZenStates-Core (irusanov); this code is
//! FerroTune's own. Channel n lives at SMN offset n << 20.

use crate::sys::l;

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub slot: String,
    pub maker: String,
    pub part: String,
    pub gb: u64,
    /// MT/s the module runs at now (Windows' ConfiguredClockSpeed).
    pub running: u32,
    /// 26 = DDR4, 34 = DDR5 (SMBIOS).
    pub smbios_type: u32,
}

/// Installed modules, from Windows (no driver needed).
pub fn modules() -> Vec<Module> {
    use std::os::windows::process::CommandExt;
    let ps = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let cmd = "Get-CimInstance Win32_PhysicalMemory | Select-Object DeviceLocator,BankLabel,Manufacturer,PartNumber,Capacity,ConfiguredClockSpeed,SMBIOSMemoryType | ConvertTo-Json -Compress";
    let Ok(out) = std::process::Command::new(ps).args(["-NoProfile", "-NonInteractive", "-Command", cmd]).creation_flags(0x0800_0000).output() else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let v: serde_json::Value = serde_json::from_str(text.trim()).unwrap_or(serde_json::Value::Null);
    let arr = match v {
        serde_json::Value::Array(a) => a,
        serde_json::Value::Object(_) => vec![v],
        _ => Vec::new(),
    };
    arr.iter()
        .map(|m| {
            let s = |k: &str| m[k].as_str().unwrap_or("").trim().to_string();
            Module {
                slot: [s("BankLabel"), s("DeviceLocator")].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · "),
                maker: maker_name(&s("Manufacturer")),
                part: s("PartNumber"),
                gb: m["Capacity"].as_u64().unwrap_or(0) >> 30,
                running: m["ConfiguredClockSpeed"].as_u64().unwrap_or(0) as u32,
                smbios_type: m["SMBIOSMemoryType"].as_u64().unwrap_or(0) as u32,
            }
        })
        .collect()
}

/// Windows often reports the JEDEC id instead of the name.
fn maker_name(raw: &str) -> String {
    let known = [
        ("04CD", "G.Skill"),
        ("029E", "Corsair"),
        ("9E02", "Corsair"),
        ("CE00", "Samsung"),
        ("80CE", "Samsung"),
        ("AD00", "SK hynix"),
        ("80AD", "SK hynix"),
        ("2C00", "Micron"),
        ("802C", "Micron"),
        ("859B", "Crucial"),
        ("0198", "Kingston"),
        ("9801", "Kingston"),
        ("04CB", "ADATA"),
        ("CB04", "ADATA"),
        ("0B03", "Patriot"),
        ("8551", "Netac"),
        ("0A86", "Kingbank"),
        ("0710", "TeamGroup"),
        ("04EF", "TeamGroup"),
        ("EF04", "TeamGroup"),
    ];
    let up = raw.to_ascii_uppercase();
    known.iter().find(|(id, _)| up.starts_with(id) || up.contains(id)).map(|(_, n)| n.to_string()).unwrap_or_else(|| raw.to_string())
}

/// The speed written in the kit's part number ("F5-6000J3038F16G" → 6000), if there is one.
/// Only real kit speeds count: "8266" in Crucial's CT8G4DFS8266 is not one.
pub fn rated_from_part(part: &str, ddr5: bool) -> Option<u32> {
    const DDR4: &[u32] = &[2133, 2400, 2666, 2800, 2933, 3000, 3200, 3333, 3400, 3466, 3600, 3733, 3800, 3866, 4000, 4133, 4266, 4400, 4600, 4800, 5000];
    const DDR5: &[u32] = &[4800, 5200, 5600, 6000, 6200, 6400, 6600, 6800, 7000, 7200, 7600, 7800, 8000, 8200, 8400];
    let digits: Vec<u32> = part
        .split(|c: char| !c.is_ascii_digit())
        .filter(|d| d.len() == 4)
        .filter_map(|d| d.parse().ok())
        .filter(|v| if ddr5 { DDR5 } else { DDR4 }.contains(v))
        .collect();
    digits.into_iter().max()
}

#[derive(Clone, Debug)]
pub struct Timings {
    pub ddr5: bool,
    /// MT/s ("DDR5-6000").
    pub rate: u32,
    pub channels: usize,
    pub gdm: bool,
    pub cmd2t: bool,
    /// (name, clocks) in the order people read them.
    pub primary: Vec<(&'static str, u32)>,
    pub secondary: Vec<(&'static str, u32)>,
    pub tertiary: Vec<(&'static str, u32)>,
    pub rfc_ns: f32,
}

fn bits(v: u32, hi: u32, lo: u32) -> u32 {
    (v >> lo) & ((1u64 << (hi - lo + 1)) - 1) as u32
}

/// Live timings of the first populated channel (all channels run the same settings).
pub fn read(ddr5: bool) -> Result<Timings, String> {
    let rd = |a: &[u32]| cotuner::api::read_smn(a);
    // Find a populated channel: not disabled (0x50DF0 bit 19) and a chip select enabled.
    let mut base = None;
    let mut channels = 0;
    for ch in 0..12u32 {
        let off = ch << 20;
        let v = rd(&[off | 0x50DF0, off | 0x50000, off | 0x50008])?;
        if v[0] == u32::MAX {
            continue;
        }
        if bits(v[0], 19, 19) == 0 && (v[1] & 1 == 1 || v[2] & 1 == 1) {
            channels += 1;
            base.get_or_insert(off);
        }
    }
    let off = base.ok_or_else(|| l("не нашёл ни одного канала памяти", "no memory channel found").to_string())?;
    // DDR5 controllers keep timing sets per memory P-state; desktops run set 0.
    let mut ps = 0u32;
    if ddr5 {
        let dbg = rd(&[off | 0x50D6C])?[0];
        let p = bits(dbg, 2, 0);
        if (1..=3).contains(&p) && bits(rd(&[off | (0x50200 + p * 0x100)])?[0], 15, 0) != 0 {
            ps = p * 0x100;
        }
    }
    let regs: Vec<u32> = (0..0x70u32).step_by(4).map(|r| off | (0x50200 + ps + r)).collect();
    let v = rd(&regs)?;
    let r = |a: u32| v[((a - 0x200) / 4) as usize];
    let cfg = r(0x200);
    let mclk = if ddr5 { bits(cfg, 15, 0) as f32 / 100.0 * 100.0 } else { bits(cfg, 6, 0) as f32 / 3.0 * 100.0 };
    if !(400.0..=6000.0).contains(&mclk) || cfg == u32::MAX {
        return Err(l("контроллер памяти вернул странную частоту", "the memory controller reported an odd clock").into());
    }
    let (t204, t208, t20c, t210, t214, t218, t220, t224, t228, t230) =
        (r(0x204), r(0x208), r(0x20C), r(0x210), r(0x214), r(0x218), r(0x220), r(0x224), r(0x228), r(0x230));
    // tRFC: one register per DIMM / chip select; the first one that is set.
    let rfc_regs = rd(&[off | 0x50260, off | 0x50264, off | 0x50268, off | 0x5026C])?;
    let default = if ddr5 { 0x00C0_0138 } else { 0x2106_0138 };
    let rfc_raw = rfc_regs.iter().copied().find(|&x| x != 0 && x != default).unwrap_or(rfc_regs[0]);
    let rfc = if ddr5 { bits(rfc_raw, 15, 0) } else { bits(rfc_raw, 10, 0) };
    let (gdm, cmd2t) = if ddr5 { (bits(cfg, 18, 18) == 1, bits(cfg, 17, 17) == 1) } else { (bits(cfg, 11, 11) == 1, bits(cfg, 10, 10) == 1) };
    Ok(Timings {
        ddr5,
        rate: (mclk * 2.0).round() as u32,
        channels,
        gdm,
        cmd2t,
        primary: vec![
            ("tCL", bits(t204, 5, 0)),
            ("tRCD", bits(t204, 21, 16)),
            ("tRP", bits(t208, 21, 16)),
            ("tRAS", bits(t204, 14, 8)),
            ("tRC", bits(t208, 7, 0)),
            ("tCWL", bits(t214, 5, 0)),
        ],
        secondary: vec![
            ("tRCDWR", bits(t204, 29, 24)),
            ("tRRDS", bits(t20c, 4, 0)),
            ("tRRDL", bits(t20c, 12, 8)),
            ("tFAW", if ddr5 { bits(t210, 7, 0) } else { bits(t210, 6, 0) }),
            ("tWTRS", bits(t214, 12, 8)),
            ("tWTRL", bits(t214, 22, 16)),
            ("tWR", if ddr5 { bits(t218, 7, 0) } else { bits(t218, 6, 0) }),
            ("tRTP", bits(t20c, 28, 24)),
            ("tRFC", rfc),
            ("tREFI", bits(t230, 15, 0)),
        ],
        tertiary: vec![
            ("tRDRDSCL", if ddr5 { bits(t220, 29, 24) } else { bits(t220, 27, 24) }),
            ("tWRWRSCL", bits(t224, 29, 24)),
            ("tRDWR", if ddr5 { bits(t228, 13, 8) } else { bits(t228, 12, 8) }),
            ("tWRRD", bits(t228, 3, 0)),
        ],
        rfc_ns: rfc as f32 / mclk * 1000.0,
    })
}

/// Clocks and voltages from the SMU power table (Ryzen 7000/9000).
#[derive(Clone, Debug)]
pub struct Power {
    pub fclk: f32,
    pub uclk: f32,
    pub mclk: f32,
    pub vsoc: f32,
    pub vddp: Option<f32>,
    pub vmisc: Option<f32>,
}

/// Byte offsets per power table version: size, FCLK, UCLK, MCLK, VDDCR_SOC, CLDO_VDDP, VDD_MISC.
/// Table layouts as documented by ZenStates-Core (irusanov); FerroTune's own reader.
fn layout(v: u32) -> Option<(usize, usize, usize, usize, usize, Option<usize>, Option<usize>)> {
    Some(match v {
        // Raphael / Dragon Range (Ryzen 7000)
        0x540100 => (0x618, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540101 => (0x61C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540102 => (0x66C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540103 => (0x68C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540104 => (0x6A8, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540105 => (0x6B4, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540108 => (0x6BC, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540000 => (0x828, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540001 => (0x82C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540002 => (0x87C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540003 => (0x89C, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540004 => (0x8BC, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540005 => (0x8C8, 0x118, 0x128, 0x138, 0xD0, Some(0x430), Some(0xE4)),
        0x540208 => (0x8D0, 0x11C, 0x12C, 0x13C, 0xD4, Some(0x434), Some(0xE8)),
        // Granite Ridge and relatives (Ryzen 9000)
        0x5C0002 | 0x5C0003 | 0x5C0102 | 0x5C0103 | 0x5C0202 | 0x5C0302 => (0x1E48, 0x194, 0x1A8, 0x1BC, 0x120, None, Some(0x134)),
        0x5C0203 | 0x5C0303 => (0x1E48, 0x19C, 0x1B0, 0x1C4, 0x128, None, Some(0x13C)),
        _ => return None,
    })
}

pub fn power() -> Result<Power, String> {
    let (v, f) = cotuner::api::pm_table(|v| layout(v).map(|x| x.0))?;
    let (_, fc, uc, mc, soc, vddp, misc) = layout(v).ok_or("layout")?;
    let at = |off: usize| f.get(off / 4).copied().unwrap_or(0.0);
    let p = Power { fclk: at(fc), uclk: at(uc), mclk: at(mc), vsoc: at(soc), vddp: vddp.map(at), vmisc: misc.map(at) };
    if !(300.0..4000.0).contains(&p.fclk) || !(300.0..6000.0).contains(&p.mclk)
        || !(100.0..6000.0).contains(&p.uclk) || !p.vsoc.is_finite() || p.vsoc <= 0.0 {
        return Err(format!("power table 0x{v:X}: {:.0}/{:.0} MHz", p.fclk, p.mclk));
    }
    Ok(p)
}

// ───────────────────────────── DDR5 SPD (module EEPROM) ─────────────────────────────

/// What the module's own SPD says.
#[derive(Clone, Debug)]
pub struct Spd {
    pub module_maker: String,
    pub chip_maker: String,
    pub part: String,
}

/// JEDEC JEP106 maker from (continuation count, code): the ones found on gaming memory.
pub fn jedec_name(bank: u8, code: u8) -> String {
    let n = match (bank & 0x7F, code) {
        (0, 0x2C) => "Micron",
        (0, 0xAD) => "SK hynix",
        (0, 0xCE) => "Samsung",
        (0, 0x97) => "Texas Instruments",
        (1, 0x98) => "Kingston",
        (1, 0xBA) => "PNY",
        (1, 0x4F) => "Transcend",
        (1, 0x7A) => "Apacer",
        (2, 0x9E) => "Corsair",
        (3, 0x0B) => "Nanya",
        (4, 0x23) => "Renesas",
        (4, 0xCB) => "ADATA",
        (4, 0xCD) => "G.Skill",
        (4, 0xEF) => "TeamGroup",
        (5, 0x02) => "Patriot",
        (5, 0x9B) => "Crucial",
        (6, 0x32) => "Montage",
        (6, 0x9D) => "Rambus",
        (6, 0xD3) => "Silicon Power",
        (6, 0x6D) => "V-Color",
        (8, 0x13) => "Gloway",
        (8, 0x98) => "Essencore (KLEVV)",
        (8, 0xF1) => "Asgard",
        (9, 0xCD) | (10, 0xD6) => "Longsys",
        (9, 0xF7) => "Netac",
        (10, 0x8C) => "Richtek",
        (10, 0x91) => "CXMT",
        (10, 0x31) => "Biwin",
        (10, 0xC2) => "Thermaltake",
        (10, 0x76) => "Lexar",
        (10, 0x6B) => "Acer",
        (11, 0x92) => "Kingbank",
        (12, 0xAB) => "Biwin",
        _ => return format!("JEDEC {}:{code:02X}", bank & 0x7F),
    };
    n.to_string()
}

const MR11: u8 = 0x0B;

/// Read bytes 512..555 (makers and part number) of one SPD5118 hub, then put the page back.
/// The only write is the page pointer MR11[2:0]; its previous value is restored in every case.
fn read_hub(bus: &cotuner::api::Smbus, addr: u8) -> Result<Option<Spd>, String> {
    // A DDR5 SPD hub says 0x51 0x18 in MR0/MR1; anything else on the bus is left alone.
    let (Ok(mr0), Ok(mr1)) = (bus.read_byte(addr, 0x00), bus.read_byte(addr, 0x01)) else { return Ok(None) };
    if (mr0, mr1) != (0x51, 0x18) {
        return Ok(None);
    }
    let orig = bus.read_byte(addr, MR11)?;
    if orig & 0x08 != 0 || orig & !0x0F != 0 {
        return Ok(None); // 2-byte addressing or odd bits: not touching it
    }
    let page4 = (orig & !0x07) | 4;
    let mut buf = [0u8; 44];
    let result = (|| -> Result<(), String> {
        bus.write_byte(addr, MR11, page4)?;
        if bus.read_byte(addr, MR11)? & 0x0F != page4 & 0x0F {
            return Err(format!("SPD 0x{addr:02X}: page did not switch"));
        }
        // NVM bytes are at commands 0x80 | (offset % 128) on the selected page.
        for (i, b) in buf.iter_mut().enumerate() {
            *b = bus.read_byte(addr, 0x80 | i as u8)?;
        }
        Ok(())
    })();
    // Always put the original page back.
    let restored = bus.write_byte(addr, MR11, orig).and_then(|_| bus.read_byte(addr, MR11)).map(|v| v == orig);
    if restored != Ok(true) {
        return Err(format!("SPD 0x{addr:02X}: {}", l("не удалось вернуть исходную страницу", "page not restored")));
    }
    result?;
    let part: String = buf[9..39].iter().map(|&c| c as char).filter(|c| c.is_ascii_graphic() || *c == ' ').collect::<String>().trim().to_string();
    Ok(Some(Spd { module_maker: jedec_name(buf[0], buf[1]), chip_maker: jedec_name(buf[40], buf[41]), part }))
}

/// DDR5 modules' SPD: who made the module and the memory chips. Loads the SmbusPIIX4 module
/// only for this call (unloaded when done).
pub fn spd() -> Result<Vec<Spd>, String> {
    let bus = cotuner::api::Smbus::open()?;
    let mut out = Vec::new();
    for addr in 0x50..=0x57u8 {
        if let Some(s) = read_hub(&bus, addr)? {
            out.push(s);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    #[test]
    fn part_numbers() {
        assert_eq!(super::rated_from_part("F5-6000J3038F16G", true), Some(6000));
        assert_eq!(super::rated_from_part("CMK32GX5M2B5600C36", true), Some(5600));
        assert_eq!(super::rated_from_part("CMK16GX4M2B3200C16", false), Some(3200));
        assert_eq!(super::rated_from_part("KF436C16BB/8", false), None);
        // Common kits whose names hold other four-digit numbers.
        assert_eq!(super::rated_from_part("CT8G4DFS8266", false), None);
        assert_eq!(super::rated_from_part("M471A5244CB0-CTD", false), None);
        assert_eq!(super::bits(0xABCD_1234, 15, 0), 0x1234);
        assert_eq!(super::bits(0x8000_0000, 31, 31), 1);
        assert_eq!(super::jedec_name(0x80, 0x2C), "Micron");
        assert_eq!(super::jedec_name(0x04, 0xCD), "G.Skill");
    }

    /// Reads the real controller (read-only): FERROTUNE_RAM_TEST=1, needs admin and PawnIO.
    #[test]
    fn live_read() {
        if std::env::var("FERROTUNE_RAM_TEST").is_err() {
            return;
        }
        let m = super::modules();
        eprintln!("{m:#?}");
        let ddr5 = m.iter().any(|x| x.smbios_type == 34);
        eprintln!("{:#?}", super::read(ddr5).map(|t| (t.rate, t.primary)));
        eprintln!("{:#?}", super::power());
        eprintln!("{:#?}", super::spd());
    }
}
