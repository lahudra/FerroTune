//! Interrupt settings per PCI device: MSI mode, interrupt priority and CPU affinity
//! (what MSI Utility / IRQ Policy tools do), plus which USB devices hang off each controller.
//!
//! Settings live under
//! `HKLM\SYSTEM\CurrentControlSet\Enum\<instance>\Device Parameters\Interrupt Management`
//! and take effect after a reboot. Changes go through the tweak engine, so they are
//! journaled and can be undone exactly.

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::*;
use windows_sys::Win32::Devices::Properties::DEVPROPKEY;

use crate::reg::{self, Hive, Value};
use crate::sys::from_wide;
use crate::tweaks::{RegOp, Tweak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gpu,
    Net,
    Usb,
    Storage,
    Audio,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct Settings {
    /// MSISupported: None = not set (driver default).
    pub msi: Option<bool>,
    /// DevicePriority: 0 undefined, 1 low, 2 normal, 3 high.
    pub priority: u32,
    /// Logical CPUs from AssignmentSetOverride when DevicePolicy = 4 (specified processors), else 0.
    pub cpus: u64,
}

#[derive(Clone, Debug)]
pub struct Device {
    pub instance: String,
    pub name: String,
    pub kind: Kind,
    pub msi_capable: bool,
    pub msix_capable: bool,
    pub max_messages: u32,
    /// What the device uses right now (after the last boot).
    pub msi_active: bool,
    pub irq_count: usize,
    /// CPUs its interrupts may use since the last start: what Windows really made of `settings.cpus`. 0 = not known.
    pub live_cpus: u64,
    pub usb_children: Vec<String>,
    /// A mouse / keyboard hangs somewhere under this (USB) controller.
    pub has_mouse: bool,
    pub has_keyboard: bool,
    pub settings: Settings,
}

const DEVPKEY_NAME: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 14 };
const DEVPKEY_DESC: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 2 };
const DEVPKEY_CLASS: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 9 };
const DEVPKEY_DRIVER: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 11 };
const DEVPKEY_COMPATIBLE: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0), pid: 4 };
const DEVPKEY_BUS_DESC: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x540b947e_8b40_45bc_a8a2_6a0b894cbda2), pid: 4 };
/// Bluetooth devices: is the link up.
const DEVPKEY_CONNECTED: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29), pid: 15 };
const DEVPKEY_INT_SUPPORT: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62), pid: 14 };
const DEVPKEY_INT_MAX: DEVPROPKEY = DEVPROPKEY { fmtid: GUID::from_u128(0x3ab22e31_8264_4b4e_9af5_a8d2d8e33e62), pid: 15 };

fn prop_bytes(dev: u32, key: &DEVPROPKEY) -> Option<Vec<u8>> {
    unsafe {
        let mut ty = 0u32;
        let mut size = 0u32;
        CM_Get_DevNode_PropertyW(dev, key, &mut ty, std::ptr::null_mut(), &mut size, 0);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        if CM_Get_DevNode_PropertyW(dev, key, &mut ty, buf.as_mut_ptr(), &mut size, 0) != CR_SUCCESS {
            return None;
        }
        Some(buf)
    }
}

fn prop_string(dev: u32, key: &DEVPROPKEY) -> Option<String> {
    let b = prop_bytes(dev, key)?;
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let s = from_wide(&w).trim().to_string();
    (!s.is_empty()).then_some(s)
}

fn prop_u32(dev: u32, key: &DEVPROPKEY) -> Option<u32> {
    let b = prop_bytes(dev, key)?;
    Some(u32::from_le_bytes(b.get(..4)?.try_into().ok()?))
}

/// A device that is in the PC right now (removed cards and boards leave entries in the registry).
#[derive(Clone, Debug)]
pub struct Node {
    pub instance: String,
    pub name: String,
    pub class: String,
    /// Driver key under Control\Class: "{4d36e968-...}\0000".
    pub driver: String,
}

pub fn present() -> Vec<Node> {
    let mut root = 0u32;
    if unsafe { CM_Locate_DevNodeW(&mut root, std::ptr::null(), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return Vec::new();
    }
    let mut out = Vec::new();
    walk(root, &mut |dev| {
        out.push(Node {
            instance: instance_id(dev),
            name: prop_string(dev, &DEVPKEY_NAME).or_else(|| prop_string(dev, &DEVPKEY_DESC)).unwrap_or_default(),
            class: prop_string(dev, &DEVPKEY_CLASS).unwrap_or_default(),
            driver: prop_string(dev, &DEVPKEY_DRIVER).unwrap_or_default(),
        })
    });
    out
}

/// Class subkeys ("0000") of the graphics cards in the PC right now.
pub fn display_keys() -> Vec<String> {
    present()
        .into_iter()
        .filter(|n| n.class.eq_ignore_ascii_case("display"))
        .filter_map(|n| n.driver.rsplit_once('\\').map(|(_, k)| k.to_string()))
        .collect()
}

/// The interrupt tweak of a device that is not connected any more, to put its values back.
/// None when Windows has no trace of it: nothing to restore.
pub fn gone_tweak(instance: &str) -> Option<Tweak> {
    bare_device(instance).map(|d| as_tweak(&d, &Settings::default()))
}

/// A device known to Windows by its registry key only (not started yet, or unplugged).
pub fn bare_device(instance: &str) -> Option<Device> {
    if !reg::key_exists(Hive::Hklm, &format!(r"SYSTEM\CurrentControlSet\Enum\{instance}")) {
        return None;
    }
    Some(Device {
        instance: instance.to_string(),
        name: instance.to_string(),
        kind: Kind::Other,
        msi_capable: false,
        msix_capable: false,
        max_messages: 0,
        msi_active: false,
        irq_count: 0,
        live_cpus: 0,
        usb_children: vec![],
        has_mouse: false,
        has_keyboard: false,
        settings: read_settings(instance),
    })
}

fn instance_id(dev: u32) -> String {
    let mut buf = [0u16; 512];
    unsafe {
        if CM_Get_Device_IDW(dev, buf.as_mut_ptr(), buf.len() as u32, 0) != CR_SUCCESS {
            return String::new();
        }
    }
    from_wide(&buf)
}

fn children(dev: u32) -> Vec<u32> {
    let mut out = Vec::new();
    unsafe {
        let mut c = 0u32;
        if CM_Get_Child(&mut c, dev, 0) != CR_SUCCESS {
            return out;
        }
        out.push(c);
        let mut s = c;
        while CM_Get_Sibling(&mut s, s, 0) == CR_SUCCESS {
            out.push(s);
        }
    }
    out
}

fn walk(dev: u32, f: &mut impl FnMut(u32)) {
    for c in children(dev) {
        f(c);
        walk(c, f);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Input {
    Mouse = 0,
    Keyboard = 1,
}

/// Is this USB device a mouse or a keyboard? Windows often says both: gaming keyboards have a mouse interface for
/// macros and gaming mice a keyboard one.
fn input_of(dev: u32, name: &str) -> Option<Input> {
    let (mut mouse, mut keyboard) = (false, false);
    // (interface number, HID boot protocol: 1 = keyboard, 2 = mouse)
    let mut first: Option<(String, u8)> = None;
    let mut look = |x: u32| {
        match prop_string(x, &DEVPKEY_CLASS).unwrap_or_default().to_ascii_lowercase().as_str() {
            "mouse" => mouse = true,
            "keyboard" => keyboard = true,
            _ => {}
        }
        let id = instance_id(x).to_ascii_uppercase();
        if !id.starts_with("USB\\VID_") {
            return;
        }
        let part = id.split_once("&MI_").map(|p| p.1.chars().take(2).collect()).unwrap_or_default();
        let ids = prop_bytes(x, &DEVPKEY_COMPATIBLE).map(|b| from_list(&b)).unwrap_or_default();
        let protocol = |n: u8| ids.contains(&format!("Class_03&SubClass_01&Prot_0{n}"));
        if let Some(p) = [1, 2].into_iter().find(|&n| protocol(n)) {
            if first.as_ref().is_none_or(|f| part < f.0) {
                first = Some((part, p));
            }
        }
    };
    look(dev);
    walk(dev, &mut look);
    input_kind(name, first.map(|f| f.1), mouse, keyboard)
}

/// A list of strings as one text.
fn from_list(b: &[u8]) -> String {
    let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).map(|c| if c == 0 { 32 } else { c }).collect();
    String::from_utf16_lossy(&w)
}

/// The name decides, then the device's first interface: that is what the device is for.
fn input_kind(name: &str, first: Option<u8>, mouse: bool, keyboard: bool) -> Option<Input> {
    if !mouse && !keyboard {
        return None;
    }
    let n = name.to_ascii_lowercase();
    let says = |words: &[&str]| words.iter().any(|w| n.contains(w));
    Some(if says(&["mouse", "mice"]) {
        Input::Mouse
    } else if says(&["keyboard", "keybd", "kbd", "keypad"]) {
        Input::Keyboard
    } else if mouse && says(&["receiver", "dongle", "lightspeed"]) {
        Input::Mouse // these introduce themselves as a keyboard first
    } else {
        match first {
            Some(1) => Input::Keyboard,
            Some(2) => Input::Mouse,
            _ if mouse => Input::Mouse,
            _ => Input::Keyboard,
        }
    })
}

/// (number of allocated interrupts, any of them message-signaled, CPUs Windows gave them since the last start).
fn interrupts(dev: u32) -> (usize, bool, u64) {
    let (mut count, mut msi, mut cpus) = (0usize, false, 0u64);
    unsafe {
        let mut lc = 0usize;
        if CM_Get_First_Log_Conf(&mut lc, dev, ALLOC_LOG_CONF) != CR_SUCCESS {
            return (0, false, 0);
        }
        let mut cur = lc;
        let mut rd = 0usize;
        while CM_Get_Next_Res_Des(&mut rd, cur, ResType_IRQ, std::ptr::null_mut(), 0) == CR_SUCCESS {
            let mut size = 0u32;
            if CM_Get_Res_Des_Data_Size(&mut size, rd, 0) == CR_SUCCESS && size as usize >= std::mem::size_of::<IRQ_DES_64>() {
                let mut buf = vec![0u8; size as usize];
                if CM_Get_Res_Des_Data(rd, buf.as_mut_ptr() as *mut _, size, 0) == CR_SUCCESS {
                    let d = std::ptr::read_unaligned(buf.as_ptr() as *const IRQ_DES_64);
                    count += 1;
                    cpus |= d.IRQD_Affinity;
                    // Message-signaled interrupts get "negative" vector numbers.
                    if (d.IRQD_Alloc_Num as i32) < 0 {
                        msi = true;
                    }
                }
            }
            if cur != lc {
                CM_Free_Res_Des_Handle(cur);
            }
            cur = rd;
        }
        if cur != lc {
            CM_Free_Res_Des_Handle(cur);
        }
        CM_Free_Log_Conf_Handle(lc);
    }
    (count, msi, cpus)
}

fn kind_of(class: &str) -> Kind {
    match class.to_ascii_lowercase().as_str() {
        "display" => Kind::Gpu,
        "net" => Kind::Net,
        "usb" => Kind::Usb,
        "scsiadapter" | "hdc" => Kind::Storage,
        "media" => Kind::Audio,
        _ => Kind::Other,
    }
}

fn base(instance: &str) -> String {
    format!(r"SYSTEM\CurrentControlSet\Enum\{instance}\Device Parameters\Interrupt Management")
}
fn msi_path(instance: &str) -> String {
    format!(r"{}\MessageSignaledInterruptProperties", base(instance))
}
fn aff_path(instance: &str) -> String {
    format!(r"{}\Affinity Policy", base(instance))
}

pub fn read_settings(instance: &str) -> Settings {
    let dw = |p: &str, n: &str| match reg::read(Hive::Hklm, p, n) {
        Some(Value::Dword(v)) => Some(v),
        _ => None,
    };
    let msi = dw(&msi_path(instance), "MSISupported").map(|v| v != 0);
    let priority = dw(&aff_path(instance), "DevicePriority").unwrap_or(0).min(3);
    let cpus = if dw(&aff_path(instance), "DevicePolicy") == Some(4) {
        match reg::read(Hive::Hklm, &aff_path(instance), "AssignmentSetOverride") {
            Some(Value::Binary(b)) => {
                let mut x = [0u8; 8];
                for (d, s) in x.iter_mut().zip(b.iter()) {
                    *d = *s;
                }
                u64::from_le_bytes(x)
            }
            Some(Value::Qword(v)) => v,
            Some(Value::Dword(v)) => v as u64,
            _ => 0,
        }
    } else {
        0
    };
    Settings { msi, priority, cpus }
}

/// PnP driver version and last installation time for the same device instance.
pub fn driver_info(instance: &str) -> Option<(String, Option<u64>)> {
    use windows_sys::Win32::Devices::Properties::{DEVPKEY_Device_DriverVersion, DEVPKEY_Device_InstallDate};
    let mut dev = 0;
    if unsafe { CM_Locate_DevNodeW(&mut dev, crate::sys::wide(instance).as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return None;
    }
    let version = prop_string(dev, &DEVPKEY_Device_DriverVersion)?;
    let date = prop_bytes(dev, &DEVPKEY_Device_InstallDate)
        .and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).filter(|d| *d != 0);
    Some((version, date))
}

/// True when the device is present, started and has no problem code.
pub fn is_started(instance: &str) -> bool {
    let id = crate::sys::wide(instance);
    let mut dev = 0u32;
    unsafe {
        if CM_Locate_DevNodeW(&mut dev, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return false;
        }
        let (mut status, mut problem) = (0u32, 0u32);
        if CM_Get_DevNode_Status(&mut status, &mut problem, dev, 0) != CR_SUCCESS {
            return false;
        }
        status & DN_STARTED != 0 && problem == 0
    }
}

/// Switched off by hand in Device Manager.
pub fn is_disabled(instance: &str) -> bool {
    let id = crate::sys::wide(instance);
    let (mut dev, mut status, mut problem) = (0u32, 0u32, 0u32);
    unsafe {
        CM_Locate_DevNodeW(&mut dev, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) == CR_SUCCESS
            && CM_Get_DevNode_Status(&mut status, &mut problem, dev, 0) == CR_SUCCESS
            && status & DN_HAS_PROBLEM != 0
            && problem == CM_PROB_DISABLED
    }
}

/// Is a paired Bluetooth device connected right now? None = Windows does not say.
pub fn is_connected(instance: &str) -> Option<bool> {
    let id = crate::sys::wide(instance);
    let mut dev = 0u32;
    if unsafe { CM_Locate_DevNodeW(&mut dev, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } != CR_SUCCESS {
        return Some(false); // gone in the meantime
    }
    prop_bytes(dev, &DEVPKEY_CONNECTED)?.first().map(|&x| x != 0)
}

/// Restart a device so new interrupt settings take effect without a reboot
/// (Windows' own `pnputil /restart-device`), then wait until it runs again.
pub fn restart_device(instance: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let out = std::process::Command::new(crate::nvidia::system_tool("pnputil.exe"))
        .args(["/restart-device", instance])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("pnputil {}: {} {}", out.status, crate::sys::console_text(&out.stdout).trim(), crate::sys::console_text(&out.stderr).trim()));
    }
    for _ in 0..60 {
        std::thread::sleep(std::time::Duration::from_millis(500));
        if is_started(instance) {
            std::thread::sleep(std::time::Duration::from_secs(2)); // let the driver settle
            if is_started(instance) { return Ok(()); }
        }
    }
    Err(format!("{instance}: {} ({})", crate::sys::l("устройство не запустилось после перезапуска", "device did not start again after the restart"), crate::sys::console_text(&out.stdout).trim()))
}

/// All PCI devices that use interrupts, plus the USB devices under each controller.
pub fn devices() -> Vec<Device> {
    let mut root = 0u32;
    unsafe {
        if CM_Locate_DevNodeW(&mut root, std::ptr::null(), CM_LOCATE_DEVNODE_NORMAL) != CR_SUCCESS {
            return Vec::new();
        }
    }
    let mut out = Vec::new();
    walk(root, &mut |dev| {
        let instance = instance_id(dev);
        if !instance.to_ascii_uppercase().starts_with("PCI\\") {
            return;
        }
        let (irq_count, msi_active, live_cpus) = interrupts(dev);
        if irq_count == 0 {
            return;
        }
        let class = prop_string(dev, &DEVPKEY_CLASS).unwrap_or_default();
        let name = prop_string(dev, &DEVPKEY_NAME)
            .or_else(|| prop_string(dev, &DEVPKEY_DESC))
            .unwrap_or_else(|| instance.clone());
        let support = prop_u32(dev, &DEVPKEY_INT_SUPPORT).unwrap_or(0);
        let kind = kind_of(&class);
        let mut usb_children: Vec<(Option<Input>, String)> = Vec::new();
        let (mut has_mouse, mut has_keyboard) = (false, false);
        if kind == Kind::Usb {
            walk(dev, &mut |c| {
                let id = instance_id(c).to_ascii_uppercase();
                if !id.starts_with("USB\\VID_") || id.contains("&MI_") {
                    return;
                }
                let n = prop_string(c, &DEVPKEY_BUS_DESC).or_else(|| prop_string(c, &DEVPKEY_DESC)).unwrap_or_default();
                // What is plugged into a hub comes up by itself.
                if n.to_ascii_lowercase().contains("hub") {
                    return;
                }
                let input = input_of(c, &n);
                has_mouse |= input == Some(Input::Mouse);
                has_keyboard |= input == Some(Input::Keyboard);
                if n.is_empty() || usb_children.iter().any(|x| x.1 == n) {
                    return;
                }
                usb_children.push((input, n));
            });
            // The mouse first, then the keyboard, then everything else.
            usb_children.sort_by_key(|x| x.0.map_or(2, |i| i as u8));
        }
        out.push(Device {
            settings: read_settings(&instance),
            instance,
            name,
            kind,
            msi_capable: support & 0x2 != 0,
            msix_capable: support & 0x4 != 0,
            max_messages: prop_u32(dev, &DEVPKEY_INT_MAX).unwrap_or(0),
            msi_active,
            irq_count,
            live_cpus,
            usb_children: usb_children.into_iter().map(|x| x.1).collect(),
            has_mouse,
            has_keyboard,
        });
    });
    out
}

/// A one-off tweak that sets this device's interrupt settings to `want`.
/// It always lists all four values, so the first snapshot covers everything later changes touch. A network card's
/// receive queues go where its interrupts go (`nic::rss_ops`), so they are part of it.
pub fn as_tweak(dev: &Device, want: &Settings) -> Tweak {
    let (mp, ap) = (msi_path(&dev.instance), aff_path(&dev.instance));
    let cur = |p: &str, n: &str| reg::read(Hive::Hklm, p, n);
    let msi = match want.msi {
        Some(on) => Some(Value::Dword(on as u32)),
        None => cur(&mp, "MSISupported"),
    };
    let priority = if want.priority == 0 { None } else { Some(Value::Dword(want.priority)) };
    let (policy, mask) = if want.cpus != 0 {
        (Some(Value::Dword(4)), Some(Value::Binary(want.cpus.to_le_bytes().to_vec())))
    } else if cur(&ap, "DevicePolicy") == Some(Value::Dword(4)) {
        (None, None)
    } else {
        (cur(&ap, "DevicePolicy"), cur(&ap, "AssignmentSetOverride"))
    };
    let op = |path: &str, name: &str, value: Option<Value>| RegOp {
        hive: Hive::Hklm,
        path: path.to_string(),
        name: name.into(),
        value,
        undo: None,
        extra: false,
        absent_ok: false,
        same_as: Vec::new(),
    };
    let id = format!("irq:{}", dev.instance);
    let mut reg = vec![
        op(&mp, "MSISupported", msi),
        op(&ap, "DevicePriority", priority),
        op(&ap, "DevicePolicy", policy),
        op(&ap, "AssignmentSetOverride", mask),
    ];
    let journal = crate::tweaks::Journal::default();
    reg.extend(crate::nic::rss_ops(&dev.instance, want.cpus, |path, name| journal.before(&id, path, name)));
    crate::tweaks::dyn_tweak(&id, &dev.name, reg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn present_cards() {
        let keys = display_keys();
        assert!(!keys.is_empty() && keys.iter().all(|k| k.len() == 4), "{keys:?}");
        assert!(gone_tweak(r"PCI\VEN_DEAD&DEV_BEEF\0").is_none());
    }

    #[test]
    fn mouse_or_keyboard() {
        use Input::*;
        for (name, first, mouse, keyboard, want) in [
            ("Rapoo Gaming Device", Some(2), true, true, Some(Mouse)),
            ("AK820 MAX Lightles", Some(1), true, true, Some(Keyboard)),
            ("USB Gaming Keyboard", Some(1), true, true, Some(Keyboard)),
            ("USB Receiver", Some(1), true, true, Some(Mouse)),
            ("USB Receiver", Some(1), false, true, Some(Keyboard)),
            ("Optical Mouse", None, true, false, Some(Mouse)),
            ("Bluetooth Radio", None, true, true, Some(Mouse)),
            ("HyperX Cloud III", None, false, false, None),
            ("", None, false, true, Some(Keyboard)),
        ] {
            assert_eq!(input_kind(name, first, mouse, keyboard), want, "{name}");
        }
    }

    #[test]
    fn list_devices() {
        let d = devices();
        assert!(!d.is_empty());
        for x in &d {
            eprintln!(
                "{:?} | {} | msi_cap={} msix={} max={} active_msi={} irqs={} live={:#x} | {:?} | mouse {} keyboard {} usb={:?}\n    {}",
                x.kind, x.name, x.msi_capable, x.msix_capable, x.max_messages, x.msi_active, x.irq_count, x.live_cpus, x.settings, x.has_mouse, x.has_keyboard, x.usb_children, x.instance
            );
        }
    }

    #[test]
    fn device_parameters_are_writable_by_admin() {
        // Opens with write access only; nothing is written.
        if !crate::sys::is_elevated() {
            return;
        }
        for x in devices() {
            let p = format!(r"SYSTEM\CurrentControlSet\Enum\{}\Device Parameters", x.instance);
            let r = reg::Key::open(Hive::Hklm, &p, true);
            eprintln!("{} -> {}", x.name, match &r { Ok(Some(_)) => "writable".to_string(), Ok(None) => "missing".into(), Err(e) => e.clone() });
        }
    }
}
