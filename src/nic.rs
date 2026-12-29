//! Ethernet interrupt settings and Ethernet/Wi-Fi power and protocol settings.
//! Restart only adapters whose driver options changed.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::reg::{self, Hive, Value};
use crate::sys::l;
use crate::tweaks::{RegOp, Tweak};

const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class";

pub const POWER: &[&str] = &[
    "*EEE", "AdvancedEEE", "EEELinkAdvertisement", "EnableGreenEthernet", "PowerSavingMode",
    "SipsEnabled", "*SelectiveSuspend", "ULPMode", "GigaLite", "S5WakeOnLan", "*WakeOnMagicPacket",
    "*ModernStandbyWoLMagicPacket", "*WakeOnPattern", "WakeOnLink",
];
pub const FLOW_CONTROL: &[&str] = &["*FlowControl"];
pub const MODERATION: &[&str] = &["*InterruptModeration"];

#[derive(Clone, Debug)]
pub struct Nic {
    pub instance: String,
    pub name: String,
    /// The driver's key under HKLM.
    pub key: String,
}

fn number(v: Option<Value>) -> Option<u32> {
    match v? {
        Value::Dword(n) => Some(n),
        Value::Sz(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// Real wired adapters in the PC now (no Wi-Fi, VPN or virtual machine adapters).
pub fn adapters() -> Vec<Nic> {
    physical().into_iter().filter(|n| number(reg::read(Hive::Hklm, &n.key, "*IfType")) == Some(6)).collect()
}

fn physical() -> Vec<Nic> {
    // The catalog asks several times in a row; walking the device tree once is enough.
    static CACHE: Mutex<Option<(Instant, Vec<Nic>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    if let Some((at, list)) = cache.as_ref() {
        if at.elapsed() < Duration::from_secs(10) {
            return list.clone();
        }
    }
    let list: Vec<Nic> = crate::irq::present()
        .into_iter()
        .filter(|n| n.class.eq_ignore_ascii_case("net") && !n.driver.is_empty())
        .filter(|n| {
            let id = n.instance.to_ascii_uppercase();
            id.starts_with(r"PCI\") || id.starts_with(r"USB\")
        })
        .map(|n| Nic { key: format!(r"{CLASS}\{}", n.driver), instance: n.instance, name: n.name })
        .filter(|n| matches!(number(reg::read(Hive::Hklm, &n.key, "*IfType")), Some(6 | 71)))
        .collect();
    *cache = Some((Instant::now(), list.clone()));
    list
}

/// Receive-side scaling: which CPUs a card's receive queues do their work on. A card with several queues does it
/// there whatever its interrupt affinity says, so pinning such a card means setting both.
/// (Microsoft, "Standardized INF Keywords for RSS")
const RSS_BASE: &[&str] = &["*RssBaseProcGroup", "*RssMaxProcGroup"];
const RSS_FIRST: &str = "*RssBaseProcNumber";
const RSS_LAST: &str = "*RssMaxProcNumber";
const RSS_COUNT: &str = "*MaxRssProcessors";
const NET_CLASS: &str = "{4d36e972-e325-11ce-bfc1-08002be10318}";

/// The driver key of a network card. None for everything else.
fn driver_key(instance: &str) -> Option<String> {
    let driver = reg::read_string(Hive::Hklm, &format!(r"SYSTEM\CurrentControlSet\Enum\{instance}"), "Driver")?;
    driver.to_ascii_lowercase().starts_with(NET_CLASS).then(|| format!(r"{CLASS}\{driver}"))
}

/// Does this card have receive queues whose place can be set?
fn has_rss(key: &str) -> bool {
    // Switched off, or balanced by Windows itself (profile 6 ignores these values): nothing to set.
    let off = number(reg::read(Hive::Hklm, key, "*RSS")) == Some(0) || number(reg::read(Hive::Hklm, key, "*RSSProfile")) == Some(6);
    !off && reg::key_exists(Hive::Hklm, &format!(r"{key}\Ndi\Params\*RSS"))
}

/// What the queue settings must be for a card whose interrupts go to `cpus`.
fn rss_want(cpus: u64) -> Vec<(&'static str, u32)> {
    let mut v: Vec<(&str, u32)> = RSS_BASE.iter().map(|n| (*n, 0)).collect();
    v.extend([(RSS_FIRST, cpus.trailing_zeros()), (RSS_LAST, 63 - cpus.leading_zeros()), (RSS_COUNT, cpus.count_ones())]);
    v
}

/// Part of a card's interrupt tweak (`irq::as_tweak`): its receive queues follow its interrupts. `before` = the value
/// FerroTune found when it first changed the card; with `cpus` = 0 (automatic) that comes back.
pub fn rss_ops(instance: &str, cpus: u64, before: impl Fn(&str, &str) -> Option<Option<Value>>) -> Vec<RegOp> {
    let Some(key) = driver_key(instance) else { return vec![] };
    let names = rss_want(1);
    let want = if cpus != 0 && has_rss(&key) {
        rss_want(cpus)
    } else if before(&key, RSS_FIRST).is_some() {
        vec![] // changed earlier: list them, or they would never come back
    } else {
        return vec![];
    };
    names
        .iter()
        .map(|(name, _)| {
            let value = match want.iter().find(|w| w.0 == *name) {
                Some(w) => Some(Value::Sz(w.1.to_string())),
                None => before(&key, name).unwrap_or_else(|| reg::read(Hive::Hklm, &key, name)),
            };
            RegOp { hive: Hive::Hklm, path: key.clone(), name: name.to_string(), value, undo: None, extra: false, absent_ok: false, same_as: Vec::new() }
        })
        .collect()
}

/// Do the receive queues of a pinned card sit where its interrupts go? Also true for a card without such queues.
pub fn rss_follows(instance: &str, cpus: u64) -> bool {
    let Some(key) = driver_key(instance).filter(|k| has_rss(k)) else { return true };
    cpus == 0 || rss_want(cpus).iter().all(|(n, v)| number(reg::read(Hive::Hklm, &key, n)).unwrap_or(0) == *v)
}

/// Faster than this, one core is too little for a card's receive work.
const ONE_CORE_BPS: u64 = 5_000_000_000;

/// The PCI adapter the PC's network runs on (wired or Wi-Fi), as a device instance, and whether one core is enough
/// for it. None = nothing connected, or something that has no interrupt of its own (USB).
pub fn in_use() -> Option<(String, bool)> {
    let links = links();
    crate::irq::present()
        .into_iter()
        .filter(|n| n.class.eq_ignore_ascii_case("net") && n.instance.to_ascii_uppercase().starts_with(r"PCI\") && !n.driver.is_empty())
        .filter_map(|n| {
            let id = reg::read_string(Hive::Hklm, &format!(r"{CLASS}\{}", n.driver), "NetCfgInstanceId")?;
            let link = links.iter().find(|l| l.0.eq_ignore_ascii_case(&id))?;
            Some((link.1, n.instance, link.2 <= ONE_CORE_BPS))
        })
        .max_by_key(|x| x.0)
        .map(|x| (x.1, x.2))
}

/// Adapters that are connected: (id, 1 = connected, 2 = also the way to the internet, speed in bits per second).
/// A virtual switch (Hyper-V) takes the gateway away from the card behind it, so a card without one still counts.
fn links() -> Vec<(String, u8, u64)> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, IP_ADAPTER_ADDRESSES_LH};
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    const UP: i32 = 1; // IfOperStatusUp
    let mut size = 32 * 1024u32;
    for _ in 0..4 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        match unsafe { GetAdaptersAddresses(0, GAA_FLAG_INCLUDE_GATEWAYS, std::ptr::null(), first, &mut size) } {
            0 => {}
            ERROR_BUFFER_OVERFLOW => continue, // `size` now says how much it needs
            _ => return vec![],
        }
        let mut out = Vec::new();
        let mut p = first as *const IP_ADAPTER_ADDRESSES_LH;
        while let Some(a) = unsafe { p.as_ref() } {
            if a.OperStatus == UP && !a.AdapterName.is_null() {
                let id = unsafe { std::ffi::CStr::from_ptr(a.AdapterName.cast()) }.to_string_lossy().into_owned();
                // u64::MAX = the driver does not say.
                let speed = if a.ReceiveLinkSpeed == u64::MAX { 0 } else { a.ReceiveLinkSpeed };
                out.push((id, if a.FirstGatewayAddress.is_null() { 1 } else { 2 }, speed));
            }
            p = a.Next;
        }
        return out;
    }
    vec![]
}

fn zero_like(value: Value) -> Option<Value> {
    match value {
        Value::Dword(_) => Some(Value::Dword(0)),
        Value::Sz(_) => Some(Value::Sz("0".into())),
        Value::Binary(bytes) if !bytes.is_empty() => Some(Value::Binary(vec![0; bytes.len()])),
        _ => None,
    }
}

fn device_op(path: &str, name: &str, value: Value) -> RegOp {
    RegOp {
        hive: Hive::Hklm, path: path.into(), name: name.into(), value: Some(value), undo: None,
        extra: false, absent_ok: false, same_as: Vec::new(),
    }
}

pub fn usb_description(t: &Tweak) -> String {
    let mut text = t.desc().to_owned();
    let pending: Vec<_> = t.reg.iter().filter(|op| reg::read(op.hive, &op.path, &op.name) != op.value).collect();
    if pending.is_empty() { return text; }
    text.push_str(&format!(" {} {}/{}.", l("Не совпадает", "Mismatched settings"), pending.len(), t.reg.len()));
    for op in pending.iter().take(3) {
        let key = op.path.split(r"\Device Parameters").next().unwrap_or("");
        let name = reg::read_string(op.hive, key, "FriendlyName")
            .or_else(|| reg::read_string(op.hive, key, "DeviceDesc"))
            .unwrap_or_default();
        let id = key.rsplit('\\').nth(1).unwrap_or("");
        text.push_str(&format!(" {} · {id} · {}.", name.rsplit(';').next().unwrap_or("Device"), op.name));
    }
    text
}

fn power_device(id: &str, class: &str) -> bool {
    matches!(id.split('\\').next(), Some("USB" | "HID" | "PCI" | "ACPI"))
        || class.eq_ignore_ascii_case("USB")
}

// FR33THY Device Manager Power Savings & Wake, limited to present devices.
pub fn usb_power_ops() -> Vec<RegOp> {
    let mut ops = Vec::new();
    for node in crate::irq::present() {
        if !power_device(&node.instance.to_ascii_uppercase(), &node.class) {
            continue;
        }
        let key = format!(r"SYSTEM\CurrentControlSet\Enum\{}", node.instance);
        let base = format!(r"{key}\Device Parameters");
        for (path, names) in [
            (base.clone(), &["EnhancedPowerManagementEnabled", "SelectiveSuspendEnabled", "SelectiveSuspendOn", "WaitWakeEnabled"][..]),
            (format!(r"{base}\WDF"), &["IdleInWorkingState"][..]),
        ] {
            if !reg::key_exists(Hive::Hklm, &path) {
                continue;
            }
            for &name in names {
                let target = match reg::read(Hive::Hklm, &path, name) {
                    Some(current) => match zero_like(current) {
                        Some(value) => value,
                        None => continue,
                    },
                    None if name == "SelectiveSuspendEnabled" => Value::Binary(vec![0]),
                    None => Value::Dword(0),
                };
                ops.push(device_op(&path, name, target));
            }
        }
    }
    ops
}

/// "Off" for each of `names` the drivers of this PC's adapters know.
pub fn off_ops(names: &[&str]) -> Vec<RegOp> {
    let mut out = Vec::new();
    let power = names == POWER;
    for nic in if power { physical() } else { adapters() } {
        if power {
            // Preserve unrelated capability flags when disabling legacy power-down and wake.
            let bits = number(reg::read(Hive::Hklm, &nic.key, "PnPCapabilities")).unwrap_or_default();
            out.push(device_op(&nic.key, "PnPCapabilities", Value::Dword(bits | 0x18)));
        }
        for name in names {
            let param = format!(r"{}\Ndi\Params\{name}", nic.key);
            if reg::read(Hive::Hklm, &format!(r"{param}\enum"), "0").is_none() {
                if power && !reg::key_exists(Hive::Hklm, &format!(r"{param}\enum")) {
                    if let Some(v) = reg::read(Hive::Hklm, &nic.key, name).and_then(zero_like) {
                        out.push(device_op(&nic.key, name, v));
                    }
                }
                continue;
            }
            let default = reg::read_string(Hive::Hklm, &param, "default");
            out.push(RegOp {
                hive: Hive::Hklm,
                path: nic.key.clone(),
                name: name.to_string(),
                value: Some(Value::Sz("0".into())),
                absent_ok: default.as_deref() == Some("0"),
                undo: default.map(Value::Sz),
                extra: false,
                same_as: Vec::new(),
            });
        }
    }
    out
}

const BINDINGS: &[&str] = &["ms_lldp", "ms_lltdio", "ms_implat", "ms_rspndr", "ms_tcpip6", "ms_server", "ms_msclient", "ms_pacer"];

#[derive(serde::Deserialize)]
#[serde(rename = "MSFT_NetAdapter", rename_all = "PascalCase")]
struct PhysicalAdapter {
    name: String,
    hardware_interface: bool,
    hidden: bool,
    interface_type: u32,
}

#[derive(serde::Deserialize)]
#[serde(rename = "MSFT_NetAdapterBindingSettingData", rename_all = "PascalCase")]
struct Binding {
    name: String,
    #[serde(rename = "ComponentID")]
    component: String,
    enabled: bool,
}

pub fn ipv4_status() -> Option<crate::tweaks::Status> {
    use crate::tweaks::Status;
    let con = wmi::WMIConnection::with_namespace_path(r"ROOT\StandardCimv2").ok()?;
    let adapters: Vec<PhysicalAdapter> = con.query().ok()?;
    let bindings: Vec<Binding> = con.query().ok()?;
    let mut seen = false;
    for a in adapters.iter().filter(|a| a.hardware_interface && !a.hidden && matches!(a.interface_type, 6 | 71)) {
        let enabled = |id: &str| bindings.iter().any(|b| b.name == a.name && b.component.eq_ignore_ascii_case(id) && b.enabled);
        if enabled("ms_tcpip") {
            seen = true;
            if BINDINGS.iter().any(|id| enabled(id)) {
                return Some(Status::NotApplied);
            }
        }
    }
    seen.then_some(Status::Applied)
}

pub fn ipv4_only(undo: bool) -> Result<(), String> {
    binding_command(if undo { "undo" } else { "apply" }).map(|_| ())
}

fn binding_command(mode: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(crate::nvidia::system_tool(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", include_str!("ipv4.ps1")])
        .env("FERROTUNE_BINDINGS", mode)
        .env("FERROTUNE_COMPONENTS", BINDINGS.join(","))
        .creation_flags(0x0800_0000)
        .output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_owned())
    }
}

/// Names of the adapters a tweak changes, for its description.
pub fn names(t: &Tweak) -> String {
    let list: Vec<String> = physical().into_iter().filter(|n| t.reg.iter().any(|o| o.path == n.key)).map(|n| n.name).collect();
    list.join(", ")
}

type Seen = Vec<(String, String, Option<Value>)>;

fn values(t: &Tweak) -> Seen {
    t.reg.iter().filter(|o| o.hive == Hive::Hklm && o.path.starts_with(CLASS))
        .map(|o| (o.path.clone(), o.name.clone(), reg::read(o.hive, &o.path, &o.name))).collect()
}

static BEFORE: Mutex<Seen> = Mutex::new(Vec::new());

/// Remember the values before a change, to restart only the adapters it really touches.
pub fn before(t: &Tweak) {
    *BEFORE.lock().unwrap() = values(t);
}

/// Driver keys whose values differ between the two readings.
fn changed(old: &Seen, new: &Seen) -> Vec<String> {
    let mut keys: Vec<String> = new.iter().filter(|n| !old.contains(n)).map(|n| n.0.clone()).collect();
    keys.dedup();
    keys
}

pub fn restart_changed(t: &Tweak) -> Result<(), String> {
    let keys = changed(&BEFORE.lock().unwrap(), &values(t));
    if keys.is_empty() { return Ok(()); }
    let adapters = physical();
    for key in keys {
        let nic = adapters.iter().find(|n| n.key == key)
            .ok_or_else(|| format!("{}: {key}", l("Сетевой адаптер недоступен", "Network adapter unavailable")))?;
        restart(nic)?;
    }
    Ok(())
}

fn restart(nic: &Nic) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(crate::nvidia::system_tool("pnputil.exe"))
        .args(["/restart-device", &nic.instance])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    let start = Instant::now();
    while out.status.success() && start.elapsed() < Duration::from_secs(15) {
        if crate::irq::is_started(&nic.instance) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(format!("{}: {}", nic.name, l("сетевая карта не перезапустилась. Перезагрузи ПК", "network adapter did not restart. Restart the PC")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usb_targets_and_types() {
        assert_eq!(zero_like(Value::Binary(vec![1])), Some(Value::Binary(vec![0])));
        assert_eq!(zero_like(Value::Dword(1)), Some(Value::Dword(0)));
        for id in [r"USB\VID_1234&PID_5678", r"USB\ROOT_HUB30\1", r"HID\DEVICE", r"PCI\VEN_1234", r"ACPI\PNP"] {
            assert!(power_device(id, ""));
        }
        assert!(!power_device(r"ROOT\VIRTUAL", ""));
        for op in usb_power_ops() {
            assert!(op.path.starts_with(r"SYSTEM\CurrentControlSet\Enum\"));
            assert!(op.path.ends_with(r"\Device Parameters") || op.path.ends_with(r"\Device Parameters\WDF"));
            assert_eq!(op.value.clone().and_then(zero_like), op.value);
        }
    }

    #[test]
    fn binding_journal_reapply_and_denied_write() {
        let script = format!("$source = @'\n{}\n'@\n{}", include_str!("ipv4.ps1"), include_str!("../tests/ipv4-bindings.ps1"));
        let out = std::process::Command::new(crate::nvidia::system_tool(r"WindowsPowerShell\v1.0\powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", &script])
            .env("FERROTUNE_COMPONENTS", BINDINGS.join(","))
            .output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }

    #[test]
    fn ipv4_scope() {
        assert!(!BINDINGS.contains(&"ms_tcpip"));
        assert!(BINDINGS.contains(&"ms_server") && BINDINGS.contains(&"ms_tcpip6"));
    }

    #[test]
    #[ignore = "read-only Windows NetAdapter integration"]
    fn binding_preview() {
        let pending: usize = binding_command("preview").unwrap().parse().unwrap();
        if let Some(status) = ipv4_status() {
            assert_eq!(status == crate::tweaks::Status::Applied, pending == 0);
        }
    }

    /// Read-only: moderation and flow control are limited to wired adapters.
    #[test]
    fn ops_fit_the_driver() {
        for n in adapters() {
            eprintln!("{} | {}", n.name, n.key);
            assert_eq!(number(reg::read(Hive::Hklm, &n.key, "*IfType")), Some(6));
        }
        for o in off_ops(POWER) {
            assert!(o.path.starts_with(CLASS));
            if o.name == "PnPCapabilities" {
                assert_eq!(number(o.value).unwrap() & 0x18, 0x18);
            } else {
                assert!(POWER.contains(&o.name.as_str()));
                assert_eq!(o.value.clone().and_then(zero_like), o.value);
            }
        }
        for o in off_ops(MODERATION).into_iter().chain(off_ops(FLOW_CONTROL)) {
            eprintln!("{} now {:?}, driver default {:?}", o.name, reg::read(o.hive, &o.path, &o.name), o.undo);
            assert!(o.path.starts_with(CLASS) && o.value == Some(Value::Sz("0".into())));
            assert!(reg::key_exists(o.hive, &format!(r"{}\Ndi\Params\{}", o.path, o.name)));
        }
        assert!(off_ops(&["FerroTuneNothing"]).is_empty());
    }

    /// Read-only: the adapter found is one that has interrupts to move.
    #[test]
    fn finds_the_adapter_in_use() {
        eprintln!("links {:?}, in use {:?}", links(), in_use());
        if let Some((i, one_core)) = in_use() {
            assert!(one_core || links().iter().any(|l| l.2 > ONE_CORE_BPS));
            // Nothing pinned, nothing changed before: the card's queues are left out.
            if crate::tweaks::Journal::default().before(&format!("irq:{i}"), &driver_key(&i).unwrap(), RSS_FIRST).is_none() {
                assert!(rss_ops(&i, 0, |_, _| None).is_empty());
            }
            eprintln!("queues {}, pinned to CPU 8: {:?}", has_rss(&driver_key(&i).unwrap()), rss_ops(&i, 1 << 8, |_, _| None).iter().map(|o| (&o.name, &o.value)).collect::<Vec<_>>());
            assert!(crate::irq::present().iter().any(|n| n.instance == i));
            assert!(i.to_ascii_uppercase().starts_with(r"PCI\"));
        }
    }

    #[test]
    fn queues_follow_the_interrupts() {
        let get = |cpus: u64, n: &str| rss_want(cpus).into_iter().find(|x| x.0 == n).unwrap().1;
        assert_eq!((get(1 << 8, RSS_FIRST), get(1 << 8, RSS_LAST), get(1 << 8, RSS_COUNT)), (8, 8, 1));
        assert_eq!((get(0b101 << 8, RSS_FIRST), get(0b101 << 8, RSS_LAST), get(0b101 << 8, RSS_COUNT)), (8, 10, 2));
        assert_eq!((get(1 << 63, RSS_FIRST), get(1 << 63, RSS_LAST)), (63, 63));
        // Both groups are always set with them: Microsoft asks for the pair.
        assert!(rss_want(1).iter().filter(|x| x.0.ends_with("Group")).all(|x| x.1 == 0));
        // Not a network card.
        assert!(rss_ops(r"PCI\VEN_DEAD&DEV_BEEF\0", 1, |_, _| None).is_empty() && rss_follows(r"PCI\VEN_DEAD&DEV_BEEF\0", 1));
    }

    /// Nothing changed = no restart, so the connection does not drop for nothing.
    #[test]
    fn restarts_only_what_changed() {
        let v = |k: &str, n: &str, x: &str| (k.to_string(), n.to_string(), Some(Value::Sz(x.into())));
        let old = vec![v("a", "*EEE", "1"), v("a", "PowerSavingMode", "1"), v("b", "*EEE", "0")];
        assert!(changed(&old, &old).is_empty());
        let new = vec![v("a", "*EEE", "0"), v("a", "PowerSavingMode", "0"), v("b", "*EEE", "0")];
        assert_eq!(changed(&old, &new), vec!["a".to_string()]);
    }
}
