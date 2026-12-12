//! Wired network adapters: the driver's own options ("Advanced" tab in Device Manager).
//!
//! Only options the installed driver declares (Ndi\Params) and that have an "off" choice are
//! touched. A driver reads them when it starts, so the adapter is restarted after a change:
//! the connection drops for a few seconds.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::reg::{self, Hive, Value};
use crate::sys::l;
use crate::tweaks::{RegOp, Tweak};

const CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class";

/// Power saving between packets: Energy-Efficient Ethernet and the makers' own variants.
/// Wake-on-LAN and the offloads for a sleeping PC are left alone.
pub const POWER: &[&str] = &["*EEE", "AdvancedEEE", "EEELinkAdvertisement", "EnableGreenEthernet", "PowerSavingMode", "SipsEnabled", "*SelectiveSuspend"];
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
        .filter(|n| number(reg::read(Hive::Hklm, &n.key, "*IfType")) == Some(6)) // Ethernet
        .collect();
    *cache = Some((Instant::now(), list.clone()));
    list
}

/// "Off" for each of `names` the drivers of this PC's adapters know.
pub fn off_ops(names: &[&str]) -> Vec<RegOp> {
    let mut out = Vec::new();
    for nic in adapters() {
        for name in names {
            let param = format!(r"{}\Ndi\Params\{name}", nic.key);
            if reg::read(Hive::Hklm, &format!(r"{param}\enum"), "0").is_none() {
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

/// Names of the adapters a tweak changes, for its description.
pub fn names(t: &Tweak) -> String {
    let list: Vec<String> = adapters().into_iter().filter(|n| t.reg.iter().any(|o| o.path == n.key)).map(|n| n.name).collect();
    list.join(", ")
}

type Seen = Vec<(String, String, Option<Value>)>;

fn values(t: &Tweak) -> Seen {
    t.reg.iter().map(|o| (o.path.clone(), o.name.clone(), reg::read(o.hive, &o.path, &o.name))).collect()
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
    for nic in adapters().iter().filter(|n| keys.contains(&n.key)) {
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
    Err(format!("{}: {}", nic.name, l("настройка записана, но сетевая карта не перезапустилась. Перезагрузи ПК", "the setting is saved, but the adapter did not restart. Restart the PC")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: only wired adapters, only options their driver declares, an "off" value for each.
    #[test]
    fn ops_fit_the_driver() {
        for n in adapters() {
            eprintln!("{} | {}", n.name, n.key);
            assert_eq!(number(reg::read(Hive::Hklm, &n.key, "*IfType")), Some(6));
        }
        for o in off_ops(POWER).iter().chain(&off_ops(MODERATION)) {
            eprintln!("{} now {:?}, driver default {:?}", o.name, reg::read(o.hive, &o.path, &o.name), o.undo);
            assert!(o.path.starts_with(CLASS) && o.value == Some(Value::Sz("0".into())));
            assert!(reg::key_exists(o.hive, &format!(r"{}\Ndi\Params\{}", o.path, o.name)));
        }
        assert!(off_ops(&["FerroTuneNothing"]).is_empty());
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
