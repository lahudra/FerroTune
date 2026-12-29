//! Is Wi-Fi or Bluetooth in use right now? Switching off their services must not leave somebody
//! without internet or without a mouse, so the tweaks refuse while the radio is needed.

use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetAdaptersAddresses, GetIfTable2, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER, GAA_FLAG_SKIP_MULTICAST, GAA_FLAG_SKIP_UNICAST,
    IP_ADAPTER_ADDRESSES_LH, MIB_IF_TABLE2,
};

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::irq::Node;
use crate::reg::{self, Hive, Value};
use crate::sys::l;

const IF_WIFI: u32 = 71;
/// Dial-up style connections (PPPoE): they have no gateway of their own.
const IF_PPP: u32 = 23;
const IF_LOOPBACK: u32 = 24;
const IF_UP: i32 = 1;

/// A network connection that is up.
#[derive(Clone, Debug)]
struct Link {
    kind: u32,
    name: String,
    /// Leads somewhere: there is a router behind it.
    gateway: bool,
}

impl Link {
    /// The PC can be online through this without Wi-Fi. VPN and virtual machine adapters are up all
    /// the time and some even name a gateway, but they need a real connection under them.
    fn carries_internet(&self) -> bool {
        const VIRTUAL: &[&str] = &["vpn", "tap-", "wintun", "wireguard", "hamachi", "zerotier", "tailscale", "virtualbox", "vmware"];
        let n = self.name.to_lowercase();
        match self.kind {
            IF_WIFI | IF_LOOPBACK => false,
            IF_PPP => true,
            _ => self.gateway && !VIRTUAL.iter().any(|v| n.contains(v)),
        }
    }
}

fn links_up() -> Option<Vec<Link>> {
    let flags = GAA_FLAG_SKIP_UNICAST | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER | GAA_FLAG_INCLUDE_GATEWAYS;
    let mut size = 32 * 1024u32;
    for _ in 0..4 {
        let mut buf = vec![0u64; (size as usize).div_ceil(8)];
        let first = buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH;
        match unsafe { GetAdaptersAddresses(0, flags, std::ptr::null(), first, &mut size) } {
            0 => {
                let mut out = Vec::new();
                let mut p = first as *const IP_ADAPTER_ADDRESSES_LH;
                while !p.is_null() {
                    let a = unsafe { &*p };
                    if a.OperStatus == IF_UP {
                        out.push(Link { kind: a.IfType, name: unsafe { wide_ptr(a.Description) }, gateway: !a.FirstGatewayAddress.is_null() });
                    }
                    p = a.Next;
                }
                return Some(out);
            }
            111 => continue, // ERROR_BUFFER_OVERFLOW: `size` now holds what is needed
            232 => return Some(Vec::new()), // ERROR_NO_DATA: no adapters
            _ => return None,
        }
    }
    None
}

unsafe fn wide_ptr(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let len = (0..256).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Is any Wi-Fi adapter connected? Asked below the IP level: a Wi-Fi adapter bridged with a virtual
/// network has no address of its own and is missing from `links_up`.
fn wifi_link_up() -> Option<bool> {
    const FILTER_INTERFACE: u8 = 2;
    unsafe {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        if GetIfTable2(&mut table) != 0 || table.is_null() {
            return None;
        }
        let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
        let up = rows.iter().any(|r| r.Type == IF_WIFI && r.OperStatus == IF_UP && r.InterfaceAndOperStatusFlags._bitfield & FILTER_INTERFACE == 0);
        FreeMibTable(table as *const _);
        Some(up)
    }
}

/// Screenshots of the blocked cards: pretend both radios are in use.
fn fake() -> bool {
    cfg!(debug_assertions) && std::env::var_os("FERROTUNE_FAKE_RADIO").is_some()
}

/// Why Wi-Fi must stay on, or None when the PC is online some other way.
pub fn wifi_needed() -> Option<String> {
    if fake() {
        return wifi_reason(Some(true), Some(&[]), Radio::On);
    }
    // Without its service Wi-Fi cannot connect, yet the idle adapter reports "up" then (seen after the
    // tweak and a restart).
    let wifi_up = match crate::svc::inspect("WlanSvc") {
        Ok(Some((_, windows_sys::Win32::System::Services::SERVICE_STOPPED))) | Ok(None) => Some(false),
        Ok(Some(_)) => wifi_link_up(),
        Err(_) => None,
    };
    wifi_reason(wifi_up, links_up().as_deref(), wifi())
}

fn wifi_reason(wifi_up: Option<bool>, up: Option<&[Link]>, adapter: Radio) -> Option<String> {
    let (Some(wifi_up), Some(up)) = (wifi_up, up) else {
        return Some(l("не вышло проверить, нужен ли сейчас Wi-Fi", "could not check whether Wi-Fi is in use").into());
    };
    // A running mobile hotspot shows up as a Wi-Fi adapter too.
    if wifi_up || up.iter().any(|x| x.kind == IF_WIFI && x.gateway) {
        return Some(l("сейчас работает Wi-Fi. Подключи кабель, отключись от Wi-Fi и открой FerroTune заново", "Wi-Fi is in use. Plug in a cable, disconnect from Wi-Fi and reopen FerroTune").into());
    }
    if adapter != Radio::Missing && !up.iter().any(Link::carries_internet) {
        return Some(l("интернета по кабелю сейчас нет, без Wi-Fi ПК останется без сети", "there is no cable internet now, without Wi-Fi this PC would be offline").into());
    }
    None
}

/// The device tree, walked once for the several questions the catalog asks in a row. Whether a device
/// is connected or disabled is always read live.
fn nodes() -> Vec<Node> {
    static CACHE: Mutex<Option<(Instant, Vec<Node>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap();
    match cache.as_ref() {
        Some((at, list)) if at.elapsed() < Duration::from_secs(3) => list.clone(),
        _ => {
            let list = crate::irq::present();
            *cache = Some((Instant::now(), list.clone()));
            list
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Radio {
    Missing,
    /// Switched off in Device Manager.
    Disabled,
    On,
}

fn state(adapters: Vec<bool>) -> Radio {
    match adapters.as_slice() {
        [] => Radio::Missing,
        a if a.iter().all(|&off| off) => Radio::Disabled,
        _ => Radio::On,
    }
}

/// Adapters themselves, without what Windows builds on top of them (protocols, Wi-Fi Direct, paired devices).
fn real_adapters(class: &str) -> Vec<Node> {
    nodes()
        .into_iter()
        .filter(|n| {
            let id = n.instance.to_ascii_uppercase();
            n.class.eq_ignore_ascii_case(class) && !["BTH", "{", r"ROOT\", r"SWD\"].iter().any(|p| id.starts_with(p))
        })
        .collect()
}

pub fn wifi() -> Radio {
    let is_wifi = |n: &Node| {
        let key = format!(r"SYSTEM\CurrentControlSet\Control\Class\{}", n.driver);
        matches!(reg::read(Hive::Hklm, &key, "*IfType"), Some(Value::Dword(IF_WIFI)))
    };
    state(real_adapters("net").iter().filter(|n| is_wifi(n)).map(|n| crate::irq::is_disabled(&n.instance)).collect())
}

pub fn bluetooth() -> Radio {
    state(real_adapters("bluetooth").iter().map(|n| crate::irq::is_disabled(&n.instance)).collect())
}

/// What is going on right now, for the tweak's description: "nothing works anyway" and "switched off
/// for good" are different things, and people wonder why the switch is off. (Russian, English.)
pub fn wifi_now(service_runs: bool) -> (&'static str, &'static str) {
    match (wifi(), service_runs) {
        (Radio::Missing, true) => (" Сейчас: Wi-Fi-адаптер не найден, но служба всё равно работает в фоне.", " Now: no Wi-Fi adapter found, but the service still runs in the background."),
        (Radio::Disabled, true) => (" Сейчас: адаптер отключён в Диспетчере устройств, но служба всё равно работает в фоне.", " Now: the adapter is disabled in Device Manager, but the service still runs in the background."),
        (Radio::On, true) => (" Сейчас: адаптер включён, служба работает в фоне.", " Now: the adapter is on and the service runs in the background."),
        (_, false) => (" Сейчас: служба не работает, но Windows может её запустить. Твик запретит это совсем.", " Now: the service is not running, but Windows may start it. The tweak forbids that completely."),
    }
}

pub fn bluetooth_now(service_runs: bool) -> (&'static str, &'static str) {
    match (bluetooth(), service_runs) {
        (Radio::Missing, false) => (" Сейчас: Bluetooth-адаптер не найден, службы и так не работают, твик почти ничего не изменит.", " Now: no Bluetooth adapter found and the services are not running anyway, the tweak changes almost nothing."),
        (Radio::Disabled, false) => (" Сейчас: адаптер отключён в Диспетчере устройств, службы и так не работают. Твик запретит и сами службы, но разницы почти не будет.", " Now: the adapter is disabled in Device Manager and the services are not running anyway. The tweak forbids the services too, but it changes almost nothing."),
        (_, false) => (" Сейчас: службы не работают, но Windows может их запустить. Твик запретит это совсем.", " Now: the services are not running, but Windows may start them. The tweak forbids that completely."),
        (_, true) => (" Сейчас: службы работают в фоне.", " Now: the services run in the background."),
    }
}

/// Names of the devices paired with this PC over Bluetooth, for the tweak's description.
pub fn paired() -> Vec<String> {
    if fake() {
        return vec!["Test Headphones".into()];
    }
    let mut names: Vec<String> = paired_nodes(&nodes()).map(|n| n.name.clone()).filter(|n| !n.is_empty()).collect();
    names.sort();
    names.dedup();
    names
}

/// The devices themselves; their functions (audio, keyboard...) are separate nodes.
fn paired_nodes(nodes: &[Node]) -> impl Iterator<Item = &Node> {
    nodes.iter().filter(|n| {
        let id = n.instance.to_ascii_uppercase();
        id.starts_with(r"BTHENUM\DEV_") || id.starts_with(r"BTHLE\DEV_")
    })
}

/// A mouse or keyboard that works over Bluetooth: HID nodes of the classic (1124) and the low energy
/// (1812) input profiles.
fn bluetooth_input(nodes: &[Node]) -> bool {
    nodes.iter().any(|n| {
        let id = n.instance.to_ascii_uppercase();
        (id.starts_with(r"HID\{00001124-") || id.starts_with(r"HID\{00001812-")) && ["mouse", "keyboard"].iter().any(|c| n.class.eq_ignore_ascii_case(c))
    })
}

/// Connected classic Bluetooth devices, from the documented API. Loaded by hand: the DLL is missing on
/// some editions of Windows, and a fixed link to it would keep FerroTune from starting there.
///
/// Windows starts the Bluetooth service to answer this call. A check must not wake up what the user
/// wants gone, so it is only asked when the adapter is on and the service already runs.
fn classic_connected() -> Vec<String> {
    if bluetooth() != Radio::On || !crate::svc::running("bthserv") {
        return Vec::new();
    }
    use windows_sys::Win32::Devices::Bluetooth::{BLUETOOTH_DEVICE_INFO, BLUETOOTH_DEVICE_SEARCH_PARAMS};
    use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
    type First = unsafe extern "system" fn(*const BLUETOOTH_DEVICE_SEARCH_PARAMS, *mut BLUETOOTH_DEVICE_INFO) -> isize;
    type Next = unsafe extern "system" fn(isize, *mut BLUETOOTH_DEVICE_INFO) -> i32;
    type Close = unsafe extern "system" fn(isize) -> i32;
    let mut out = Vec::new();
    unsafe {
        let dll = LoadLibraryExW(crate::sys::wide("bluetoothapis.dll").as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32);
        if dll.is_null() {
            return out;
        }
        let _library = crate::sys::Library(dll);
        let (Some(first), Some(next), Some(close)) = (
            GetProcAddress(dll, c"BluetoothFindFirstDevice".as_ptr().cast()),
            GetProcAddress(dll, c"BluetoothFindNextDevice".as_ptr().cast()),
            GetProcAddress(dll, c"BluetoothFindDeviceClose".as_ptr().cast()),
        ) else {
            return out;
        };
        let first: First = std::mem::transmute(first);
        let next: Next = std::mem::transmute(next);
        let close: Close = std::mem::transmute(close);
        let mut ask: BLUETOOTH_DEVICE_SEARCH_PARAMS = std::mem::zeroed();
        ask.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_SEARCH_PARAMS>() as u32;
        ask.fReturnConnected = 1; // no search over the air: only what Windows already knows
        let mut info: BLUETOOTH_DEVICE_INFO = std::mem::zeroed();
        info.dwSize = std::mem::size_of::<BLUETOOTH_DEVICE_INFO>() as u32;
        let h = first(&ask, &mut info);
        if h == 0 {
            return out;
        }
        loop {
            if info.fConnected != 0 {
                out.push(crate::sys::from_wide(&info.szName));
            }
            if next(h, &mut info) == 0 {
                break;
            }
        }
        close(h);
    }
    out
}

/// Why Bluetooth must stay on, or None when nothing needs it.
pub fn bluetooth_needed() -> Option<String> {
    if fake() {
        return bluetooth_reason(&[], vec!["Test Headphones".into()], |_| None);
    }
    bluetooth_reason(&nodes(), classic_connected(), |n| crate::irq::is_connected(&n.instance))
}

/// The reason is one line on the card: the first name, cut if long, and how many more.
fn short_list(names: &[String]) -> String {
    const MAX: usize = 24;
    let Some(first) = names.first() else { return String::new() };
    let mut out: String = first.chars().take(MAX).collect();
    if first.chars().count() > MAX {
        out = format!("{}…", out.trim_end());
    }
    if names.len() > 1 {
        out.push_str(&format!(" {} {}", l("и ещё", "and"), names.len() - 1));
        out.push_str(l("", " more"));
    }
    out
}

/// Two independent sources for "connected", and no answer counts as connected. A paired mouse or
/// keyboard blocks even while it sleeps: losing it would leave nothing to undo the tweak with.
fn bluetooth_reason(nodes: &[Node], mut connected: Vec<String>, state: impl Fn(&Node) -> Option<bool>) -> Option<String> {
    connected.extend(paired_nodes(nodes).filter(|n| state(n).unwrap_or(true)).map(|n| n.name.clone()));
    connected.iter_mut().filter(|n| n.trim().is_empty()).for_each(|n| *n = l("устройство без имени", "unnamed device").into());
    connected.sort();
    connected.dedup();
    if !connected.is_empty() {
        return Some(format!(
            "{} ({}). {}",
            l("сейчас работает Bluetooth", "Bluetooth is in use"),
            short_list(&connected),
            l("Отключи и открой FerroTune заново", "Disconnect it and reopen FerroTune")
        ));
    }
    bluetooth_input(nodes).then(|| {
        l(
            "привязана Bluetooth-мышь или клавиатура. Не нужна? Удали и открой FerroTune заново",
            "a Bluetooth mouse or keyboard is paired. Not needed? Remove it and reopen FerroTune",
        )
        .into()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wifi_rules() {
        let link = |kind: u32, name: &str, gateway: bool| Link { kind, name: name.into(), gateway };
        let lo = || link(IF_LOOPBACK, "Software Loopback Interface 1", false);
        let lan = || link(6, "Realtek Gaming 2.5GbE Family Controller", true);
        let wifi = || link(IF_WIFI, "Intel Wi-Fi 6", true);
        let blocked = |v: &[Link]| wifi_reason(Some(false), Some(v), Radio::On).is_some();
        assert!(wifi_reason(Some(false), None, Radio::On).is_some() && wifi_reason(None, Some(&[lan()]), Radio::On).is_some());
        // Wi-Fi bridged into a virtual switch: only the switch has an address.
        let switch = link(6, "Hyper-V Virtual Ethernet Adapter", true);
        assert!(wifi_reason(Some(true), Some(&[switch.clone()]), Radio::On).is_some() && !blocked(&[switch]));
        // An idle Wi-Fi adapter next to the cable, its service off: no router behind it.
        assert!(!blocked(&[lan(), link(IF_WIFI, "Realtek 8821CE", false)]));
        // No Wi-Fi adapter and no cable: there is nothing to lose.
        assert!(wifi_reason(Some(false), Some(&[lo()]), Radio::Missing).is_none());
        assert!(blocked(&[]) && blocked(&[lo()])); // nothing but Wi-Fi to go online with
        assert!(blocked(&[lo(), wifi()]) && blocked(&[lan(), wifi()]));
        // Always-on virtual adapters are no internet, and neither is a cable that leads nowhere.
        assert!(blocked(&[lo(), link(6, "Famatech Radmin VPN Ethernet Adapter", true)]));
        assert!(blocked(&[lo(), link(6, "Hyper-V Virtual Ethernet Adapter", false)]));
        assert!(blocked(&[link(6, "Realtek Gaming 2.5GbE Family Controller", false)]));
        assert!(!blocked(&[lo(), lan()]));
        assert!(!blocked(&[lan(), link(6, "Famatech Radmin VPN Ethernet Adapter", true)]));
        assert!(!blocked(&[link(6, "Realtek PCIe GbE", false), link(IF_PPP, "PPPoE", false)]));
    }

    #[test]
    fn adapter_states() {
        assert_eq!(state(vec![]), Radio::Missing);
        assert_eq!(state(vec![true]), Radio::Disabled);
        assert_eq!(state(vec![true, false]), Radio::On); // a second adapter (USB stick) still works
    }

    #[test]
    fn bluetooth_rules() {
        let node = |instance: &str, name: &str, class: &str| Node { instance: instance.into(), name: name.into(), class: class.into(), driver: String::new() };
        let buds = || node(r"BTHENUM\DEV_AABBCCDDEEFF\7&1&0&BLUETOOTHDEVICE_AABBCCDDEEFF", "Buds", "Bluetooth");
        let pad = || node(r"BTHLE\DEV_112233445566\7&1&0&112233445566", "Xbox Wireless Controller", "Bluetooth");
        let mouse = || node(r"HID\{00001812-0000-1000-8000-00805F9B34FB}_DEV_VID&02046D_PID&B023\9&1&0&0000", "HID-compliant mouse", "Mouse");
        let usb_mouse = || node(r"HID\VID_046D&PID_C547&MI_00\8&1&0&0000", "HID-compliant mouse", "Mouse");
        let why = |n: &[Node], classic: Vec<String>, s: Option<bool>| bluetooth_reason(n, classic, |_| s);
        assert!(why(&[], vec![], None).is_none());
        assert!(why(&[usb_mouse()], vec![], None).is_none()); // a USB receiver is not Bluetooth
        assert!(why(&[buds(), pad()], vec![], Some(false)).is_none()); // paired, not connected
        assert!(why(&[pad()], vec![], Some(true)).unwrap().contains("Xbox Wireless Controller"));
        assert!(why(&[pad()], vec![], None).is_some()); // no answer: assume it is in use
        assert_eq!(why(&[buds()], vec!["Buds".into()], Some(true)).unwrap().matches("Buds").count(), 1);
        assert!(why(&[buds()], vec!["Buds".into()], Some(false)).is_some()); // one source is enough
        assert!(why(&[mouse()], vec![], Some(false)).is_some()); // asleep, still needed
        let long = vec!["Наушники с очень длинным названием от производителя".to_string(), "Z".into()];
        assert!(why(&[], long, None).unwrap().chars().count() < 100);
        assert!(why(&[], vec![String::new()], None).unwrap().contains(l("без имени", "unnamed")));
    }

    /// Read-only look at this PC.
    #[test]
    fn this_pc() {
        eprintln!("links up: {:?}\nwifi: {:?}, blocked: {:?}\nbluetooth: {:?}, paired: {:?}, classic connected: {:?}, blocked: {:?}", links_up(), wifi(), wifi_needed(), bluetooth(), paired(), classic_connected(), bluetooth_needed());
        // The service is off and a cable carries the internet: nothing may claim that Wi-Fi is in use.
        if !crate::svc::running("WlanSvc") && links_up().unwrap().iter().any(Link::carries_internet) {
            assert_eq!(wifi_needed(), None);
        }
        assert!(links_up().is_some());
        for name in ["present", "catalog", "catalog again"] {
            let t = Instant::now();
            if name == "present" { drop(crate::irq::present()) } else { drop(crate::tweaks::catalog()) }
            eprintln!("{name}: {:?}", t.elapsed());
        }
    }
}
