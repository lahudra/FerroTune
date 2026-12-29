//! Tweaks that need code on top of registry values and services.
//!
//! - Power plan: inherit user preferences and override performance settings.
//! - Device power and IPv4 bindings use the current hardware inventory.
//! - `timer`: 0.5 ms timer resolution from a tiny background copy of FerroTune.
//! - `hibernate`: `powercfg /h off|on`, so hiberfil.sys goes away at once.
//! - `defender`: refuses to start while Tamper Protection is on (Windows would block it).
//! - `dxprefs`: windowed games optimization inside DirectX's shared settings string.
//! - `shadercache`: shader cache folders added to (and removed from) Defender exclusions.
//! - `nicpower`, `nicflow`, `nicmod`: options of the network adapter's driver, then an adapter restart (`nic.rs`).
//! - `wifi`, `bluetooth`: plain services, refused while the radio is in use (`radio.rs`).
//! - `xbox`: plain services, the description says whether they run now.
//! - `browser`: built by `browser.rs`; undo also removes the policy keys it left empty.
//! - `clock`: Windows forced onto the motherboard's slow timer by an old guide (`clock.rs`).
//! - `wpbt`, `hags`, `vbs`: plain registry values, but the status also looks at the hardware: a BIOS
//!   without a WPBT table, a driver with HAGS on by default, a PC without a hypervisor.

use std::process::Command;

use crate::reg::{self, Hive, Value};
use crate::sys::l;
use crate::tweaks::{Status, Tweak};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn tool(name: &str) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(crate::nvidia::system_tool(name));
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

fn kind(t: &Tweak) -> &str {
    t.special.as_deref().unwrap_or("")
}

/// Called once per catalog load: fill in values that depend on this PC.
pub fn adjust(t: &mut Tweak) {
    match kind(t) {
        "usbpower" => t.reg = crate::nic::usb_power_ops(),
        "dxprefs" => {
            let cur = reg::read_string(Hive::Hkcu, DX_PATH, DX_NAME).unwrap_or_default();
            // (dx_with leaves the string alone when the entry is already there, whatever its position.)
            if let Some(op) = t.reg.iter_mut().find(|o| o.name == DX_NAME) {
                op.value = Some(Value::Sz(dx_with(&cur, "SwapEffectUpgradeEnable", "1")));
            }
        }
        // Only the hotkey bit (4) matters: the other bits are the user's own Sticky Keys settings.
        "sticky" => {
            for op in &mut t.reg {
                if let Some(cur) = reg::read_string(op.hive, &op.path, &op.name).and_then(|s| s.parse::<u32>().ok()) {
                    op.value = Some(Value::Sz((cur & !4).to_string()));
                }
            }
        }
        // Switch off only the animation bits of the mask, keep the rest as the user has it.
        "animations" => {
            for op in t.reg.iter_mut().filter(|o| o.name == "UserPreferencesMask") {
                if let (Some(Value::Binary(cur)), Some(Value::Binary(want)), Some(Value::Binary(default))) = (reg::read(op.hive, &op.path, &op.name), &op.value, &op.undo) {
                    if cur.len() == want.len() && cur.len() == default.len() {
                        op.value = Some(Value::Binary(mask_without(&cur, want, default)));
                    }
                }
            }
        }
        // Defender's service keys differ between Windows builds: never create missing ones.
        "defender" => t.reg.retain(|o| !o.path.starts_with(r"SYSTEM\CurrentControlSet\Services\") || reg::key_exists(o.hive, &o.path)),
        "shadercache" => {
            let names: Vec<String> = shader_dirs().iter().map(|p| short_dir(p)).collect();
            if !names.is_empty() {
                t.desc_ru.push_str(&format!(" Папки на этом ПК: {}.", names.join(", ")));
                t.desc_en.push_str(&format!(" Folders on this PC: {}.", names.join(", ")));
            }
        }
        "nicpower" | "nicflow" | "nicmod" => {
            t.reg = crate::nic::off_ops(match kind(t) {
                "nicpower" => crate::nic::POWER,
                "nicflow" => crate::nic::FLOW_CONTROL,
                _ => crate::nic::MODERATION,
            });
            let names = crate::nic::names(t);
            if !names.is_empty() {
                t.desc_ru.push_str(&format!(" На этом ПК: {names}."));
                t.desc_en.push_str(&format!(" On this PC: {names}."));
            }
        }
        "wifi" if crate::tweaks::status(t) != Status::Applied => {
            let now = crate::radio::wifi_now(crate::svc::running("WlanSvc"));
            t.desc_ru.push_str(now.0);
            t.desc_en.push_str(now.1);
        }
        "bluetooth" if crate::tweaks::status(t) != Status::Applied => {
            let now = crate::radio::bluetooth_now(t.svc.iter().any(|s| crate::svc::running(&s.name)));
            t.desc_ru.push_str(now.0);
            t.desc_en.push_str(now.1);
            let names = crate::radio::paired();
            if !names.is_empty() {
                t.desc_ru.push_str(&format!(" Перестанут подключаться: {}.", names.join(", ")));
                t.desc_en.push_str(&format!(" These will stop connecting: {}.", names.join(", ")));
            }
        }
        // Stopped is not the same as off: people see nothing running and wonder why the switch is off.
        "xbox" if crate::tweaks::status(t) != Status::Applied && !t.svc.iter().any(|s| crate::svc::running(&s.name)) => {
            t.desc_ru.push_str(" Сейчас: службы не работают, но Windows может их запустить. Твик запретит это совсем.");
            t.desc_en.push_str(" Now: the services are not running, but Windows may start them. The tweak forbids that completely.");
        }
        "clock" => {
            let on = crate::clock::forced().unwrap_or_default();
            if !on.is_empty() {
                t.desc_ru.push_str(&format!(" Сейчас таймер испорчен: включено {}.", on.join(", ")));
                t.desc_en.push_str(&format!(" The timer is broken now: {} is on.", on.join(", ")));
            }
        }
        "wpbt" if !firmware_has_wpbt() => {
            t.desc_ru.push_str(" На этом ПК BIOS ничего не подсовывает (таблицы WPBT в нём нет), поэтому твик уже не нужен.");
            t.desc_en.push_str(" On this PC the BIOS has nothing to hand over (it has no WPBT table), so the tweak is not needed.");
        }
        "hags" if t.reg.iter().all(|o| reg::read(o.hive, &o.path, &o.name).is_none()) => match hags_runtime() {
            Some(true) => {
                t.desc_ru.push_str(" Сейчас: включено (драйвер видеокарты включает его сам по умолчанию).");
                t.desc_en.push_str(" Now: on (the graphics driver turns it on by default).");
            }
            Some(false) => {
                t.desc_ru.push_str(" Сейчас: выключено.");
                t.desc_en.push_str(" Now: off.");
            }
            None => {}
        },
        "delivery" if sharing_off_in_settings(t) => {
            t.desc_ru.push_str(" Сейчас: раздача уже выключена в Параметрах Windows, твик не нужен.");
            t.desc_en.push_str(" Now: sharing is already off in Windows Settings, the tweak is not needed.");
        }
        "vbs" if !hypervisor_present() => {
            t.desc_ru.push_str(" Сейчас VBS не работает: виртуализация выключена в BIOS или не запущена.");
            t.desc_en.push_str(" VBS is not running now: virtualization is off in the BIOS or not started.");
        }
        "timer" => {
            // Retain an existing enabled StartupApproved entry byte-for-byte.
            if !crate::autostart::user_run_off(TIMER_RUN) {
                if let Some(op) = t.reg.iter_mut().find(|o| o.extra && o.name == TIMER_RUN) {
                    op.value = reg::read(op.hive, &op.path, &op.name);
                }
            }
            if let (Some(ms), Some(who)) = (crate::timer::current_ms(), other_holder_only()) {
                let (ru, en) = (
                    format!(" Сейчас {ms:.3} мс: таймер уже держит {who}, поэтому своя копия FerroTune не нужна."),
                    format!(" Now {ms:.3} ms: {who} already holds the timer, so FerroTune's own copy is not needed."),
                );
                t.desc_ru.push_str(&ru);
                t.desc_en.push_str(&en);
            } else if let Some(ms) = crate::timer::current_ms() {
                let (ru, en) = (format!(" Сейчас: {ms:.3} мс."), format!(" Now: {ms:.3} ms."));
                t.desc_ru.push_str(&ru);
                t.desc_en.push_str(&en);
            }
        }
        _ => {}
    }
}

const KERNEL: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

/// Another tool holds 0.5 ms (and FerroTune's own timer is not set up): its exe name.
fn other_holder_only() -> Option<String> {
    if reg::read(Hive::Hkcu, RUN, "FerroTune Timer").is_some() {
        return None;
    }
    let global = reg::read(Hive::Hklm, KERNEL, "GlobalTimerResolutionRequests") == Some(Value::Dword(1));
    let fine = crate::timer::current_ms().is_some_and(|ms| ms <= 0.55);
    if global && fine {
        crate::timer::other_holder()
    } else {
        None
    }
}

pub fn status(t: &Tweak) -> Option<Status> {
    match kind(t) {
        "ipv4only" => Some(crate::nic::ipv4_status().unwrap_or(Status::NotApplied)),
        "usbpower" | "nicpower" | "nicflow" | "nicmod" if t.reg.is_empty() => Some(Status::NotApplied),
        "clock" => Some(if crate::clock::forced().is_ok_and(|on| on.is_empty()) { Status::Applied } else { Status::NotApplied }),
        // SetTimerResolution and the like count: the timer really is at 0.5 ms for every program.
        "timer" if other_holder_only().is_some() => Some(Status::Applied),
        // The autostart entry is there but switched off in Task Manager: after a reboot nothing holds the timer.
        "timer" if reg::read(Hive::Hkcu, RUN, TIMER_RUN).is_some()
            && (crate::autostart::user_run_off(TIMER_RUN) || crate::timer::running() == Ok(false)) => Some(Status::Partial),
        "shadercache" => {
            let Ok(have) = excluded() else { return Some(Status::NotApplied); };
            let dirs = shader_dirs();
            let n = dirs.iter().filter(|d| covered(&d.to_string_lossy(), &have)).count();
            Some(if n > 0 && n == dirs.len() { Status::Applied } else if n == 0 { Status::NotApplied } else { Status::Partial })
        }
        // FerroTune's plan, or the user's own plan with the very same values.
        "power" => Some(if active_scheme().is_some_and(|s| plan_matches(&s)) { Status::Applied } else { Status::NotApplied }),
        // Nothing in the firmware for Windows to run: the same as blocked.
        "wpbt" if !firmware_has_wpbt() => Some(Status::Applied),
        // No HwSchMode value: the driver decides. Once the value is there it wins (even before a reboot).
        "hags" if t.reg.iter().all(|o| reg::read(o.hive, &o.path, &o.name).is_none()) => {
            hags_runtime().map(|on| if on { Status::Applied } else { Status::NotApplied })
        }
        // VBS runs on the Windows hypervisor: without one it is off, whatever the registry says.
        "vbs" if !hypervisor_present() => Some(Status::Applied),
        // The switch in Windows Settings does the same; the policy, when set, wins over it.
        "delivery" if sharing_off_in_settings(t) => Some(Status::Applied),
        _ => None,
    }
}

/// Values that count as "on" although they are not the exact bytes FerroTune writes.
pub fn value_ok(op: &crate::tweaks::RegOp, cur: Option<&Value>) -> bool {
    // The timer's autostart entry of another FerroTune copy works as long as that copy is still there.
    if op.name == TIMER_RUN {
        let Some(Value::Sz(cmd)) = cur else { return false };
        return cmd.ends_with("--timer") && crate::autoruns::image_of(cmd).is_some_and(|p| p.is_file());
    }
    false
}

const TIMER_RUN: &str = "FerroTune Timer";

/// Why a tweak has nothing to do on this PC right now.
pub fn unavailable(t: &Tweak) -> Option<String> {
    match kind(t) {
        // Switched on earlier: the way back must stay open whatever is connected now.
        "wifi" | "bluetooth" if crate::tweaks::Journal::default().has(&t.id) => None,
        "wifi" | "bluetooth" => radio_needed(t),
        "usbpower" if t.reg.is_empty() => Some(l("нет доступных устройств USB, HID, PCI или ACPI", "no available USB, HID, PCI or ACPI devices").into()),
        "nicpower" if t.reg.is_empty() => Some(l("нет подходящего адаптера Ethernet или Wi-Fi", "no eligible Ethernet or Wi-Fi adapter").into()),
        "nicflow" | "nicmod" if t.reg.is_empty() => Some(l("нет проводной сетевой карты с такой настройкой", "no wired network adapter with this option").into()),
        "clock" if crate::clock::forced().is_err() => Some(l("проверить таймер можно только с правами администратора", "the timer can only be checked with administrator rights").into()),
        "clock" if crate::clock::forced().is_ok_and(|on| on.is_empty()) && !crate::clock::repaired() => Some(l("таймер Windows в порядке, чинить нечего", "the Windows timer is fine, nothing to repair").into()),
        "shadercache" if shader_dirs().is_empty() && !crate::tweaks::Journal::default().has(&t.id) => Some(l("Нет папок кэша", "No shader cache folders").into()),
        "shadercache" if !defender_running() => Some(l("Microsoft Defender не работает: исключения не нужны", "Microsoft Defender is not running: no exclusions needed").into()),
        _ => None,
    }
}

fn radio_needed(t: &Tweak) -> Option<String> {
    if crate::tweaks::status(t) == Status::Applied {
        return None;
    }
    if kind(t) == "wifi" { crate::radio::wifi_needed() } else { crate::radio::bluetooth_needed() }
}

/// `cur` with the bits switched off that the tweak switches off (on in `default`, off in `want`).
fn mask_without(cur: &[u8], want: &[u8], default: &[u8]) -> Vec<u8> {
    cur.iter().zip(want).zip(default).map(|((c, w), d)| c & !(d & !w)).collect()
}

// ───────────────────────────── hardware facts ─────────────────────────────

/// "Allow downloads from other PCs" is off in Windows Settings and no policy overrides it.
/// The switch is stored for the NetworkService account, readable by administrators only.
fn sharing_off_in_settings(t: &Tweak) -> bool {
    const PATH: &str = r"S-1-5-20\Software\Microsoft\Windows\CurrentVersion\DeliveryOptimization\Settings";
    t.reg.iter().all(|o| reg::read(o.hive, &o.path, &o.name).is_none()) && reg::read_users_number(PATH, "DownloadMode").is_some_and(no_peers)
}

/// Delivery Optimization modes without other PCs: 0 HTTP only, 99 simple, 100 bypass.
fn no_peers(mode: u32) -> bool {
    matches!(mode, 0 | 99 | 100)
}

/// Does the motherboard firmware publish a WPBT ACPI table (a program for Windows to run at boot)?
pub fn firmware_has_wpbt() -> bool {
    use windows_sys::Win32::System::SystemInformation::EnumSystemFirmwareTables;
    const ACPI: u32 = u32::from_be_bytes(*b"ACPI");
    let n = unsafe { EnumSystemFirmwareTables(ACPI, std::ptr::null_mut(), 0) };
    if n == 0 {
        return true; // unknown: keep the registry check
    }
    let mut buf = vec![0u8; n as usize];
    let got = unsafe { EnumSystemFirmwareTables(ACPI, buf.as_mut_ptr(), n) } as usize;
    buf[..got.min(buf.len())].chunks_exact(4).any(|c| c == b"WPBT")
}

/// CPUID leaf 1, ECX bit 31: Windows runs on a hypervisor (Hyper-V, which VBS needs).
fn hypervisor_present() -> bool {
    #[cfg(target_arch = "x86_64")]
    {
        (std::arch::x86_64::__cpuid(1).ecx >> 31) & 1 == 1
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        true
    }
}

/// Is hardware-accelerated GPU scheduling on right now, by the driver's own report (D3DKMT WDDM 2.7 caps)?
/// Some(true) if any adapter has it on, Some(false) if one supports it but has it off, None if unknown.
pub fn hags_runtime() -> Option<bool> {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct AdapterInfo {
        h: u32,
        luid_low: u32,
        luid_high: i32,
        sources: u32,
        precise: i32,
    }
    #[repr(C)]
    struct Enum2 {
        n: u32,
        p: *mut AdapterInfo,
    }
    #[repr(C)]
    struct Query {
        h: u32,
        kind: u32,
        data: *mut std::ffi::c_void,
        size: u32,
    }
    #[link(name = "gdi32")]
    unsafe extern "system" {
        fn D3DKMTEnumAdapters2(p: *mut Enum2) -> i32;
        fn D3DKMTQueryAdapterInfo(p: *const Query) -> i32;
        fn D3DKMTCloseAdapter(p: *const u32) -> i32;
    }
    const WDDM_2_7_CAPS: u32 = 70;
    let mut e = Enum2 { n: 0, p: std::ptr::null_mut() };
    if unsafe { D3DKMTEnumAdapters2(&mut e) } < 0 || e.n == 0 {
        return None;
    }
    let mut list = vec![AdapterInfo::default(); e.n as usize];
    e.p = list.as_mut_ptr();
    if unsafe { D3DKMTEnumAdapters2(&mut e) } < 0 {
        return None;
    }
    let mut seen: Option<bool> = None;
    for a in &list[..e.n as usize] {
        let mut caps: u32 = 0;
        let q = Query { h: a.h, kind: WDDM_2_7_CAPS, data: &mut caps as *mut u32 as *mut _, size: 4 };
        if unsafe { D3DKMTQueryAdapterInfo(&q) } >= 0 && caps & 1 != 0 {
            let on = caps & 2 != 0;
            seen = Some(seen.unwrap_or(false) || on);
        }
        unsafe { D3DKMTCloseAdapter(&a.h) };
    }
    seen
}

pub fn before_apply(t: &Tweak) -> Result<(), String> {
    match kind(t) {
        "power" => Err(l("Открой вкладку «Повер планы»", "Open Power plans").into()),
        // Looked at again: the cable may have been pulled since the list was drawn, or the service put
        // back by hand after an earlier apply.
        "wifi" | "bluetooth" => radio_needed(t).map_or(Ok(()), Err),
        "nicpower" | "nicflow" | "nicmod" => {
            crate::nic::before(t);
            Ok(())
        }
        "shadercache" if !defender_running() => Err(l(
            "Microsoft Defender не работает (выключен или стоит другой антивирус): исключения не нужны.",
            "Microsoft Defender is not running (turned off, or another antivirus is installed): no exclusions needed.",
        )
        .into()),
        _ => Ok(()),
    }
}

/// "On" without FerroTune: the user's own power plan, a PC without a hypervisor, the driver's default.
/// Undo would change nothing (or write values nobody asked for) and the switch would jump back.
fn on_by_itself(t: &Tweak) -> bool {
    let untouched = match kind(t) {
        "ipv4only" => no_external_backup(t),
        "power" => active_scheme().is_some_and(|s| s != PLAN),
        "wpbt" | "hags" | "vbs" | "delivery" => t.reg.iter().all(|o| reg::read(o.hive, &o.path, &o.name).is_none()),
        _ => return false,
    };
    untouched && status(t) == Some(Status::Applied) && !crate::tweaks::Journal::default().has(&t.id)
}

pub fn before_undo(t: &Tweak) -> Result<(), String> {
    if on_by_itself(t) {
        return Err(l(
            "FerroTune этого не менял: на этом ПК так уже настроено, возвращать нечего.",
            "FerroTune did not change this: the PC is already set up this way, there is nothing to undo.",
        )
        .into());
    }
    match kind(t) {
        "nicpower" | "nicflow" | "nicmod" => {
            crate::nic::before(t);
            Ok(())
        }
        // Switching off would only remove GlobalTimerResolutionRequests and break the other tool.
        "timer" => match other_holder_only() {
            Some(who) => Err(format!(
                "{} {who}. {}",
                l("таймер держит не FerroTune, а", "the timer is held by"),
                l(
                    "Чтобы выключить, отключи его во вкладке «Автозагрузка».",
                    "To turn it off, disable that program on the Startup page.",
                )
            )),
            None => Ok(()),
        },
        _ => Ok(()),
    }
}

/// These operations have no generic registry/service snapshot. A failed read keeps the undo entry.
pub(crate) fn no_external_backup(t: &Tweak) -> bool {
    let (path, name) = match kind(t) {
        "ipv4only" => (r"SOFTWARE\FerroTune", "IPv4OnlyBindings"),
        "clock" => crate::clock::NOTE,
        "shadercache" => SC_NOTE,
        _ => return false,
    };
    matches!(reg::read_exact(Hive::Hklm, path, name), Ok(None))
}

pub fn after_apply(t: &Tweak) -> Result<(), String> {
    match kind(t) {
        "ipv4only" => crate::nic::ipv4_only(false),
        "nicpower" | "nicflow" | "nicmod" => crate::nic::restart_changed(t),
        "clock" => crate::clock::repair(),
        "timer" => crate::timer::spawn(),
        "hibernate" => run(tool("powercfg.exe").args(["/hibernate", "off"])),
        "shadercache" => {
            let have = excluded()?;
            let add: Vec<String> = shader_dirs()
                .iter()
                .map(|d| d.to_string_lossy().to_string())
                .filter(|d| !covered(d, &have))
                .collect();
            if add.is_empty() {
                return Ok(());
            }
            // A failed or interrupted operation must never leave an untracked exception.
            let old = added_by_us()?;
            let mut mine = old.clone();
            for path in &add {
                if !mine.iter().any(|s| s.eq_ignore_ascii_case(path)) { mine.push(path.clone()); }
            }
            save_exclusions(&mine)?;
            let result = mp("Add-MpPreference", &add).and_then(|()| {
                if matching_exclusions(&add, &excluded()?).len() != add.len() { return Err("Defender verification failed".into()); }
                Ok(())
            });
            if let Err(e) = result {
                remove_exclusions(&add).and_then(|()| save_exclusions(&old))
                    .map_err(|err| format!("{e} | {}: {err}", l("Откат не завершён", "Rollback incomplete")))?;
                return Err(e);
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn after_undo(t: &Tweak) -> Result<(), String> {
    if t.id == "edge_debloat" { return crate::browser::forget_edge_note(); }
    match kind(t) {
        "ipv4only" => crate::nic::ipv4_only(true),
        "power" => power_undo(),
        "nicpower" | "nicflow" | "nicmod" => crate::nic::restart_changed(t),
        "clock" => crate::clock::unrepair(),
        "timer" => crate::timer::stop(),
        "shadercache" => {
            // Without a receipt no exclusion belongs to this tweak.
            remove_exclusions(&added_by_us()?)?;
            save_exclusions(&[])
        }
        "hibernate" if reg::read(Hive::Hklm, POWER_KEY, "HibernateEnabled") == Some(Value::Dword(1)) => {
            run(tool("powercfg.exe").args(["/hibernate", "on"]))
        }
        _ => Ok(()),
    }
}

fn run(c: &mut Command) -> Result<(), String> {
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let op = c.get_args().next().unwrap_or_default().to_string_lossy();
        let detail = [&out.stderr, &out.stdout].into_iter()
            .map(|s| crate::sys::console_text(s).trim().to_owned())
            .find(|s| !s.is_empty()).unwrap_or_else(|| out.status.to_string());
        Err(format!("powercfg {op}: {detail}"))
    }
}

// ───────────────────────────── power plan ─────────────────────────────

#[path = "power_plans.rs"]
pub mod power_plans;

/// FerroTune's power plan GUID (fixed, so it is recognised later).
pub const PLAN: &str = "fe770e11-7ab0-4c1d-9e5a-0fe2707e0001";
const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const POWER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Power";
const PREV: (&str, &str) = (r"SOFTWARE\FerroTune", "PowerPlanBefore");

#[cfg(test)]
fn guid_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|w| w.len() == 36 && w.matches('-').count() == 4)
        .map(str::to_lowercase)
}

use power_plans::active_scheme;

fn scheme_exists(id: &str) -> Result<bool, String> {
    Ok(power_plans::enumerate()?.iter().any(|(key, _)| key == id))
}

fn delete_inactive(id: &str) -> Result<(), String> {
    if active_scheme().is_none_or(|active| active == id) {
        return Err(l("Не удалось подтвердить, что схема не используется", "Cannot verify inactive plan").into());
    }
    run(tool("powercfg.exe").args(["/delete", id]))?;
    if scheme_exists(id)? { return Err("Power plan deletion not confirmed".into()); }
    Ok(())
}

#[path = "plan_settings.rs"]
mod plan_settings;
use plan_settings::VALUES as PLAN_SETTINGS;

fn guid(s: &str) -> Option<windows_sys::core::GUID> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).map(windows_sys::core::GUID::from_u128)
}

// Copy both power sources, without creating unsupported settings on other hardware.
fn check_plan(scheme: &str, write: bool) -> Result<bool, String> {
    use windows_sys::Win32::System::Power::{PowerReadACValueIndex, PowerReadDCValueIndex, PowerWriteACValueIndex, PowerWriteDCValueIndex};
    let scheme = guid(scheme).ok_or("Invalid plan GUID")?;
    let mut known = false;
    for &(group, key, ac, dc) in PLAN_SETTINGS {
        let sub = guid(group).ok_or("Invalid power subgroup")?;
        let setting = guid(key).ok_or("Invalid power setting")?;
        for (on_ac, target) in [(true, ac), (false, dc)] {
            let read = if on_ac { PowerReadACValueIndex } else { PowerReadDCValueIndex };
            let set = if on_ac { PowerWriteACValueIndex } else { PowerWriteDCValueIndex };
            let mut value = 0;
            let root = std::ptr::null_mut();
            let code = unsafe { read(root, &scheme, &sub, &setting, &mut value) };
            if matches!(code, 2 | 3 | 50 | 1168) {
                continue;
            }
            if code != 0 {
                return Err(format!("PowerRead {key}: {code}"));
            }
            known = true;
            if value == target {
                continue;
            }
            if !write {
                return Ok(false);
            }
            let code = unsafe { set(root, &scheme, &sub, &setting, target) };
            if code != 0 {
                return Err(format!("PowerWrite {key}: {code}"));
            }
        }
    }
    Ok(known)
}

fn plan_matches(scheme: &str) -> bool {
    check_plan(scheme, false).unwrap_or(false)
}

fn prepare_ferrotune(cur: &str) -> Result<(), String> {
    // Start with the user's sleep, display and battery preferences.
    run(tool("powercfg.exe").args(["/duplicatescheme", cur, PLAN]))?;
    let prepared = (|| {
        run(tool("powercfg.exe").args(["/changename", PLAN, "FerroTune", "FerroTune: no core parking, no PCIe/USB power saving"]))?;
        if !check_plan(PLAN, true)? || !plan_matches(PLAN) {
            return Err(l("Не удалось проверить параметры плана", "Could not verify power plan settings").into());
        }
        Ok(())
    })();
    if prepared.is_err() {
        delete_inactive(PLAN)?;
    }
    prepared
}

fn power_undo() -> Result<(), String> {
    if scheme_exists(PLAN)? {
        let prev = power_plans::legacy_previous()?
            .ok_or_else(|| l("Исходная схема неизвестна", "Original plan unknown").to_string())?;
        if active_scheme().as_deref() == Some(PLAN) {
            if !scheme_exists(&prev)? { return Err(l("Исходная схема недоступна", "Original plan unavailable").into()); }
            run(tool("powercfg.exe").args(["/setactive", &prev]))?;
            if active_scheme().as_deref() != Some(&prev) { return Err("Power plan restore not confirmed".into()); }
        }
        delete_inactive(PLAN)?;
    }
    crate::tweaks::write_checked(Hive::Hklm, PREV.0, PREV.1, None)
}

// ───────────────────────────── DirectX settings ─────────────────────────────

const DX_PATH: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const DX_NAME: &str = "DirectXUserGlobalSettings";

/// Set `key=value;` inside DirectX's `a=1;b=0;` string, keeping every other entry.
fn dx_with(cur: &str, key: &str, value: &str) -> String {
    let entry = format!("{key}={value}");
    if cur.split(';').any(|p| p.trim() == entry) {
        return cur.to_string();
    }
    let mut out: Vec<String> = cur
        .split(';')
        .filter(|p| !p.is_empty() && p.split('=').next() != Some(key))
        .map(str::to_string)
        .collect();
    out.push(format!("{key}={value}"));
    out.join(";") + ";"
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dx_string_keeps_other_entries() {
        assert_eq!(dx_with("", "SwapEffectUpgradeEnable", "1"), "SwapEffectUpgradeEnable=1;");
        assert_eq!(dx_with("VRROptimizeEnable=0;SwapEffectUpgradeEnable=0;", "SwapEffectUpgradeEnable", "1"), "VRROptimizeEnable=0;SwapEffectUpgradeEnable=1;");
    }

    #[test]
    fn dx_string_already_set() {
        // Windows Settings may keep the entry first: that is "on", not a change to make.
        let s = "SwapEffectUpgradeEnable=1;VRROptimizeEnable=0;";
        assert_eq!(dx_with(s, "SwapEffectUpgradeEnable", "1"), s);
    }

    #[test]
    fn mask_keeps_other_bits() {
        let (want, default) = ([144, 18, 3, 128, 16, 0, 0, 0], [158, 30, 7, 128, 18, 0, 0, 0]);
        assert_eq!(mask_without(&default, &want, &default), want);
        // Bit 0 (active window tracking) is the user's: it stays.
        assert_eq!(mask_without(&[159, 30, 7, 128, 18, 0, 0, 0], &want, &default)[0], 145);
        assert_eq!(mask_without(&want, &want, &default), want);
    }

    #[test]
    fn exclusions_cover_subfolders() {
        let have = vec![r"C:\Users\a\AppData\Local\NVIDIA".to_string(), r"D:\Games\".to_string()];
        assert!(covered(r"c:\users\a\appdata\local\nvidia\DXCache", &have));
        assert!(covered(r"D:\Games", &have));
        assert!(!covered(r"C:\Users\a\AppData\Local\NVIDIA Corporation", &have));
        // Parent paths count for detection but must not be removed on undo.
        let receipt = vec![r"D:\Games\Cache".into()];
        assert!(matching_exclusions(&receipt, &have).is_empty());
        assert_eq!(matching_exclusions(&receipt, &[r"d:\games\cache".into()]), receipt);
    }

    #[test]
    fn plan_values() {
        assert!(PLAN_SETTINGS.iter().all(|(a, b, _, _)| guid(a).is_some() && guid(b).is_some()));
        let keys: std::collections::HashSet<_> = PLAN_SETTINGS.iter().map(|(a, b, _, _)| (a, b)).collect();
        assert_eq!(keys.len(), PLAN_SETTINGS.len());
        assert!(PLAN_SETTINGS.iter().all(|(group, _, _, _)| !["7516b95f", "238c9fa8", "4f971e89", "e73a048d"].iter().any(|g| group.starts_with(g))));
        assert!(PLAN_SETTINGS.iter().any(|(_, _, ac, dc)| ac != dc));
        assert!(!plan_matches(BALANCED));
        let g = guid(BALANCED).unwrap();
        assert_eq!((g.data1, g.data4[7]), (0x381b4222, 0x2e));
    }

    #[test]
    fn guid_parsing() {
        let s = "Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)";
        assert_eq!(guid_in(s).as_deref(), Some(BALANCED));
        assert!(active_scheme().is_some());
    }
}

// ───────────────────────────── shader caches in Defender exclusions ─────────────────────────────

const SC_NOTE: (&str, &str) = (r"SOFTWARE\FerroTune", "ShaderExclusionsAdded");
const EXCL: &str = r"SOFTWARE\Microsoft\Windows Defender\Exclusions\Paths";

fn added_by_us() -> Result<Vec<String>, String> {
    match reg::read_exact(Hive::Hklm, SC_NOTE.0, SC_NOTE.1)? {
        Some(Value::Sz(s)) => Ok(s.split('|').filter(|x| !x.is_empty()).map(str::to_string).collect()),
        None => Ok(Vec::new()),
        _ => Err("Invalid exclusions journal".into()),
    }
}

fn save_exclusions(paths: &[String]) -> Result<(), String> {
    let note = (!paths.is_empty()).then(|| Value::Sz(paths.join("|")));
    crate::tweaks::write_checked(Hive::Hklm, SC_NOTE.0, SC_NOTE.1, note.as_ref())
}

fn excluded() -> Result<Vec<String>, String> {
    let mut paths = Vec::new();
    if let Some(k) = reg::Key::open(Hive::Hklm, EXCL, false)? {
        k.collect_names(&mut paths)?;
    }
    Ok(paths)
}

fn matching_exclusions(paths: &[String], current: &[String]) -> Vec<String> {
    paths.iter().filter(|p| current.iter().any(|x| x.eq_ignore_ascii_case(p))).cloned().collect()
}

fn remove_exclusions(paths: &[String]) -> Result<(), String> {
    if paths.is_empty() { return Ok(()); }
    let list = matching_exclusions(paths, &excluded()?);
    if !list.is_empty() {
        mp("Remove-MpPreference", &list)?;
        if !matching_exclusions(&list, &excluded()?).is_empty() { return Err("Defender restore verification failed".into()); }
    }
    Ok(())
}

/// Is this folder excluded, by itself or through a folder above it?
fn covered(dir: &str, have: &[String]) -> bool {
    let d = dir.to_lowercase();
    have.iter().any(|h| {
        let h = h.trim_end_matches('\\').to_lowercase();
        !h.is_empty() && (d == h || d.strip_prefix(&h).is_some_and(|rest| rest.starts_with('\\')))
    })
}

fn defender_running() -> bool {
    crate::sys::process_names().iter().any(|n| n.eq_ignore_ascii_case("MsMpEng.exe"))
}

/// "NVIDIA\DXCache", "steamapps\shadercache" ...: last two parts, for the description.
fn short_dir(p: &std::path::Path) -> String {
    let parts: Vec<String> = p.components().rev().take(2).map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    parts.into_iter().rev().collect::<Vec<_>>().join("\\")
}

/// Shader cache folders that exist on this PC (DirectX, GPU drivers, Steam libraries).
pub fn shader_dirs() -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    let local = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default());
    let data = PathBuf::from(std::env::var("ProgramData").unwrap_or_default());
    let mut v: Vec<PathBuf> = [
        r"D3DSCache",
        r"NVIDIA\DXCache",
        r"NVIDIA\GLCache",
        r"AMD\DxCache",
        r"AMD\DxcCache",
        r"AMD\Dx9Cache",
        r"AMD\VkCache",
        r"AMD\GLCache",
        r"AMD\OglCache",
        r"Intel\ShaderCache",
    ]
    .iter()
    .map(|d| local.join(d))
    .collect();
    v.push(data.join(r"NVIDIA Corporation\NV_Cache"));
    v.extend(steam_libraries().into_iter().map(|l| l.join(r"steamapps\shadercache")));
    let mut out: Vec<PathBuf> = Vec::new();
    for p in v {
        if crate::sys::safe_path(&p).is_ok() && p.is_dir() && !out.iter().any(|o| o.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
            out.push(p);
        }
    }
    out
}

/// Steam library folders from Steam's own libraryfolders.vdf.
fn steam_libraries() -> Vec<std::path::PathBuf> {
    let Some(root) = reg::read_string(Hive::Hkcu, r"Software\Valve\Steam", "SteamPath") else { return Vec::new() };
    let root = std::path::PathBuf::from(root.replace('/', "\\"));
    let mut libs = vec![root.clone()];
    if let Ok(text) = std::fs::read_to_string(root.join(r"steamapps\libraryfolders.vdf")) {
        for line in text.lines() {
            let parts: Vec<&str> = line.split('"').collect();
            // 	"path"		"D:\\SteamLibrary"
            if parts.len() >= 4 && parts[1] == "path" {
                libs.push(std::path::PathBuf::from(parts[3].replace("\\\\", "\\")));
            }
        }
    }
    libs
}

/// Add-MpPreference / Remove-MpPreference -ExclusionPath for these folders.
fn mp(cmdlet: &str, paths: &[String]) -> Result<(), String> {
    let ps = crate::nvidia::system_tool(r"WindowsPowerShell\v1.0\powershell.exe");
    use std::os::windows::process::CommandExt;
    let out = Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", &format!(r"{cmdlet} -ExclusionPath ($env:FERROTUNE_PATHS -split '\|') -ErrorAction Stop")])
        .env("FERROTUNE_PATHS", paths.join("|"))
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{cmdlet}: {}", crate::sys::console_text(&out.stderr).lines().next().unwrap_or("").trim()))
    }
}

