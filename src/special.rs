//! Tweaks that need code on top of registry values and services.
//!
//! - `power`: FerroTune's own power plan: a copy of the active one with the author's tuned values
//!   (EPP 0, full boost, no core parking, USB/PCIe/SATA/NVMe power saving off).
//! - `timer`: 0.5 ms timer resolution from a tiny background copy of FerroTune.
//! - `hibernate`: `powercfg /h off|on`, so hiberfil.sys goes away at once.
//! - `defender`: refuses to start while Tamper Protection is on (Windows would block it).
//! - `dxprefs`: windowed games optimization inside DirectX's shared settings string.
//! - `shadercache`: shader cache folders added to (and removed from) Defender exclusions.
//! - `nicpower`, `nicmod`: options of the wired network adapter's driver, then an adapter restart (`nic.rs`).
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
        "nicpower" | "nicmod" => {
            t.reg = crate::nic::off_ops(if kind(t) == "nicpower" { crate::nic::POWER } else { crate::nic::MODERATION });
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
            let on = crate::clock::forced();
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
        "nicpower" | "nicmod" if t.reg.is_empty() => Some(Status::NotApplied),
        "clock" => Some(if crate::clock::readable() && crate::clock::forced().is_empty() { Status::Applied } else { Status::NotApplied }),
        // SetTimerResolution and the like count: the timer really is at 0.5 ms for every program.
        "timer" if other_holder_only().is_some() => Some(Status::Applied),
        // The autostart entry is there but switched off in Task Manager: after a reboot nothing holds the timer.
        "timer" if reg::read(Hive::Hkcu, RUN, TIMER_RUN).is_some() && crate::autostart::user_run_off(TIMER_RUN) => Some(Status::Partial),
        "shadercache" => {
            let have = excluded();
            let dirs = shader_dirs();
            let n = dirs.iter().filter(|d| covered(&d.to_string_lossy(), &have)).count();
            Some(if n == dirs.len() { Status::Applied } else if n == 0 { Status::NotApplied } else { Status::Partial })
        }
        // FerroTune's plan, or the user's own plan with the very same values.
        "power" => Some(if active_scheme().is_some_and(|s| s == PLAN || plan_matches(&s)) { Status::Applied } else { Status::NotApplied }),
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
        "nicpower" | "nicmod" if t.reg.is_empty() => Some(l("нет проводной сетевой карты с такой настройкой", "no wired network adapter with this option").into()),
        "clock" if !crate::clock::readable() => Some(l("проверить таймер можно только с правами администратора", "the timer can only be checked with administrator rights").into()),
        "clock" if crate::clock::forced().is_empty() && !crate::clock::repaired() => Some(l("таймер Windows в порядке, чинить нечего", "the Windows timer is fine, nothing to repair").into()),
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
        // Looked at again: the cable may have been pulled since the list was drawn, or the service put
        // back by hand after an earlier apply.
        "wifi" | "bluetooth" => radio_needed(t).map_or(Ok(()), Err),
        "nicpower" | "nicmod" => {
            crate::nic::before(t);
            Ok(())
        }
        "shadercache" if !defender_running() => Err(l(
            "Microsoft Defender не работает (выключен или стоит другой антивирус): исключения не нужны.",
            "Microsoft Defender is not running (turned off, or another antivirus is installed): no exclusions needed.",
        )
        .into()),
        "defender" if tamper_protection_on() => {
            let _ = Command::new("explorer.exe").arg("windowsdefender://threatsettings").spawn();
            Err(l(
                "сначала выключи «Защиту от подделки»: Безопасность Windows → Защита от вирусов и угроз → Управление настройками (окно открыто). Потом снова «Применить».",
                "turn off Tamper Protection first: Windows Security → Virus & threat protection → Manage settings (opened for you). Then press Apply again.",
            )
            .into())
        }
        _ => Ok(()),
    }
}

/// "On" without FerroTune: the user's own power plan, a PC without a hypervisor, the driver's default.
/// Undo would change nothing (or write values nobody asked for) and the switch would jump back.
fn on_by_itself(t: &Tweak) -> bool {
    let untouched = match kind(t) {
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
        "nicpower" | "nicmod" => {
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

pub fn after_apply(t: &Tweak) -> Result<(), String> {
    match kind(t) {
        "power" => power_apply(),
        "nicpower" | "nicmod" => crate::nic::restart_changed(t),
        "clock" => crate::clock::repair(),
        "timer" => {
            if crate::autostart::user_run_off(TIMER_RUN) {
                crate::autostart::user_run_allow(TIMER_RUN)?;
            }
            crate::timer::spawn()
        }
        "hibernate" => run(tool("powercfg.exe").args(["/hibernate", "off"])),
        "shadercache" => {
            let have = excluded();
            let add: Vec<String> = shader_dirs()
                .iter()
                .map(|d| d.to_string_lossy().to_string())
                .filter(|d| !covered(d, &have))
                .collect();
            if add.is_empty() {
                return Ok(());
            }
            mp("Add-MpPreference", &add)?;
            // Remember only what FerroTune added, so switching off leaves the user's own exclusions alone.
            let mut mine = added_by_us();
            mine.extend(add);
            reg::write(Hive::Hklm, SC_NOTE.0, SC_NOTE.1, Some(&Value::Sz(mine.join("|"))))
        }
        _ => Ok(()),
    }
}

pub fn after_undo(t: &Tweak) -> Result<(), String> {
    match kind(t) {
        "power" => power_undo(),
        "browser" => {
            crate::browser::clean_keys(t);
            Ok(())
        }
        "nicpower" | "nicmod" => crate::nic::restart_changed(t),
        "clock" => crate::clock::unrepair(),
        "timer" => {
            crate::timer::stop();
            Ok(())
        }
        "shadercache" => {
            let mut list = added_by_us();
            if list.is_empty() {
                // Excluded by someone else: switching off means taking the shader folders out.
                let have = excluded();
                list = shader_dirs()
                    .iter()
                    .map(|d| d.to_string_lossy().to_string())
                    .filter(|d| have.iter().any(|h| h.eq_ignore_ascii_case(d)))
                    .collect();
            }
            if !list.is_empty() {
                mp("Remove-MpPreference", &list)?;
            }
            reg::write(Hive::Hklm, SC_NOTE.0, SC_NOTE.1, None)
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
        let msg = crate::sys::console_text(&out.stdout).trim().to_string();
        Err(if msg.is_empty() { format!("{:?}: {}", c.get_program(), out.status) } else { msg })
    }
}

// ───────────────────────────── power plan ─────────────────────────────

/// FerroTune's power plan GUID (fixed, so it is recognised later).
pub const PLAN: &str = "fe770e11-7ab0-4c1d-9e5a-0fe2707e0001";
const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
const POWER_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Power";
const PREV: (&str, &str) = (r"SOFTWARE\FerroTune", "PowerPlanBefore");

fn guid_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|w| w.len() == 36 && w.matches('-').count() == 4)
        .map(str::to_lowercase)
}

fn active_scheme() -> Option<String> {
    let out = tool("powercfg.exe").arg("/getactivescheme").output().ok()?;
    guid_in(&String::from_utf8_lossy(&out.stdout))
}

fn scheme_exists(guid: &str) -> bool {
    tool("powercfg.exe").args(["/query", guid]).output().is_ok_and(|o| o.status.success())
}

const CPU: &str = "54533251-82be-4824-96c1-47b60b740d00";
const DISK: &str = "0012ee47-9041-4b5d-9b77-535fba8b1442";
const USB: &str = "2a737441-1930-4402-8d77-b2bebba308a3";
const PCIE: &str = "501a4d13-42af-4429-9fd1-a8218c268e20";
const SLEEP: &str = "238c9fa8-0aad-41ed-83f4-97be242c8f20";

/// (subgroup, setting, value on mains power).
const PLAN_SETTINGS: &[(&str, &str, u32)] = &[
    (CPU, "0cc5b647-c1df-4637-891a-dec35c318583", 100), // core parking: min cores 100% (no parking)
    (CPU, "36687f9e-e3a5-4dbf-b1dc-15eb381c6863", 0),   // energy performance preference 0 (Balanced: 25)
    (CPU, "36687f9e-e3a5-4dbf-b1dc-15eb381c6864", 0),   //   same, efficiency class 1
    (CPU, "36687f9e-e3a5-4dbf-b1dc-15eb381c6865", 0),   //   same, efficiency class 2
    (CPU, "45bcc044-d885-43e2-8605-ee0ec6e96b59", 100), // boost policy 100
    (CPU, "be337238-0d82-4146-a960-4f3749d470c7", 2),   // boost mode aggressive
    (CPU, "893dee8e-2bef-41e0-89c6-b55d0929964c", 5),   // minimum processor state 5%
    (CPU, "893dee8e-2bef-41e0-89c6-b55d0929964d", 100), //   efficiency class 1 minimum 100%
    (CPU, "893dee8e-2bef-41e0-89c6-b55d0929964e", 100), //   efficiency class 2 minimum 100%
    (CPU, "4d2b0152-7d5c-498b-88e2-34345392a2c5", 10),  // performance time check interval 10 ms
    (CPU, "943c8cb6-6f93-4227-ad87-e9a3feec08d1", 60),  // core parking over-utilisation threshold
    (CPU, "2ddd5a84-5a71-437e-912a-db0b8c788732", 7),   // core parking increase time
    (CPU, "dfd10d17-d5eb-45dd-877a-9a34ddd15c82", 20),  // core parking decrease time
    (DISK, "6738e2c4-e8a5-4a42-b16a-e040e769756e", 0),  // turn off hard disk: never
    (DISK, "dab60367-53fe-4fbc-825e-521d069d2456", 0),  // AHCI link power management: adaptive 0
    (DISK, "0b2d69d7-a2a1-449c-9680-f91c70521c60", 0),  // AHCI HIPM/DIPM: active
    (DISK, "d639518a-e56d-4345-8af2-b9f32fb26109", 0),  // primary NVMe idle timeout 0
    (DISK, "fc95af4d-40e7-4b6d-835a-56d131dbc80e", 0),  // primary NVMe latency tolerance 0
    (DISK, "dbc9e238-6de9-49e3-92cd-8c2b4946b472", 0),  // secondary NVMe latency tolerance 0
    (USB, "48e6b7a6-50f5-4782-a5d4-53bb8f07e226", 0),   // USB selective suspend off
    (USB, "0853a681-27c8-4100-a2fd-82013e970683", 0),   // hub selective suspend timeout 0
    (USB, "d4e98f31-5ffe-4ce1-be31-1b38b384c009", 0),   // USB 3 link power management off
    (PCIE, "ee12f906-d277-404b-b6da-e5fa1a576df5", 0),  // PCIe link state power management off
    (SLEEP, "d4c1d4c8-d5cc-43d3-b83e-fc51215cb04d", 0), // no sleep with remote opens
];

fn guid(s: &str) -> Option<windows_sys::core::GUID> {
    let hex: String = s.chars().filter(|c| *c != '-').collect();
    u128::from_str_radix(&hex, 16).ok().filter(|_| hex.len() == 32).map(windows_sys::core::GUID::from_u128)
}

/// Does another plan already hold every value FerroTune's plan would set? Settings this PC
/// does not have are skipped.
fn plan_matches(scheme: &str) -> bool {
    use windows_sys::core::GUID;
    #[link(name = "powrprof")]
    unsafe extern "system" {
        fn PowerReadACValueIndex(root: *mut std::ffi::c_void, scheme: *const GUID, sub: *const GUID, setting: *const GUID, value: *mut u32) -> u32;
    }
    let Some(scheme) = guid(scheme) else { return false };
    let mut known = 0;
    for (sub, setting, want) in PLAN_SETTINGS {
        let (Some(sub), Some(setting)) = (guid(sub), guid(setting)) else { return false };
        let mut v = 0u32;
        if unsafe { PowerReadACValueIndex(std::ptr::null_mut(), &scheme, &sub, &setting, &mut v) } != 0 {
            continue;
        }
        if v != *want {
            return false;
        }
        known += 1;
    }
    known >= 8
}

fn power_apply() -> Result<(), String> {
    let cur = active_scheme().ok_or("powercfg /getactivescheme")?;
    if cur != PLAN {
        reg::write(Hive::Hklm, PREV.0, PREV.1, Some(&Value::Sz(cur.clone())))?;
        if !scheme_exists(PLAN) {
            // A copy of the current plan keeps the user's sleep and screen timeouts.
            run(tool("powercfg.exe").args(["/duplicatescheme", &cur, PLAN]))?;
        }
    }
    let _ = run(tool("powercfg.exe").args(["/changename", PLAN, "FerroTune", "FerroTune: no core parking, no PCIe/USB power saving"]));
    // Values from the author's tuned "Ryzen 7500F Pro" plan (sleep, screen and brightness left as the user had them).
    for (sub, setting, value) in PLAN_SETTINGS {
        // Some settings do not exist on every PC (hybrid classes, NVMe): ignore single failures.
        let _ = run(tool("powercfg.exe").args(["/setacvalueindex", PLAN, sub, setting, &value.to_string()]));
    }
    run(tool("powercfg.exe").args(["/setactive", PLAN]))
}

fn power_undo() -> Result<(), String> {
    let prev = reg::read_string(Hive::Hklm, PREV.0, PREV.1).filter(|g| g != PLAN && scheme_exists(g)).unwrap_or_else(|| BALANCED.into());
    if active_scheme().as_deref() == Some(PLAN) {
        run(tool("powercfg.exe").args(["/setactive", &prev]))?;
    }
    if scheme_exists(PLAN) {
        run(tool("powercfg.exe").args(["/delete", PLAN]))?;
    }
    reg::write(Hive::Hklm, PREV.0, PREV.1, None)
}

// ───────────────────────────── defender ─────────────────────────────

/// Tamper Protection: 1 or 5 = on, 0 or 4 = off.
pub fn tamper_protection_on() -> bool {
    matches!(reg::read(Hive::Hklm, r"SOFTWARE\Microsoft\Windows Defender\Features", "TamperProtection"), Some(Value::Dword(v)) if v & 1 == 1)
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
    }

    #[test]
    fn plan_values() {
        assert!(PLAN_SETTINGS.iter().all(|(a, b, _)| guid(a).is_some() && guid(b).is_some()));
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

fn added_by_us() -> Vec<String> {
    reg::read_string(Hive::Hklm, SC_NOTE.0, SC_NOTE.1)
        .map(|s| s.split('|').filter(|x| !x.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// Paths currently excluded from Defender scanning (readable by administrators).
fn excluded() -> Vec<String> {
    match reg::Key::open(Hive::Hklm, EXCL, false) {
        Ok(Some(k)) => k.value_names(),
        _ => Vec::new(),
    }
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
        if p.is_dir() && !out.iter().any(|o| o.to_string_lossy().eq_ignore_ascii_case(&p.to_string_lossy())) {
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
    let list: Vec<String> = paths.iter().map(|p| format!("'{}'", p.replace('\'', "''"))).collect();
    let ps = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()))
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    use std::os::windows::process::CommandExt;
    let out = Command::new(ps)
        .args(["-NoProfile", "-NonInteractive", "-Command", &format!("{cmdlet} -ExclusionPath {} -ErrorAction Stop", list.join(","))])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{cmdlet}: {}", crate::sys::console_text(&out.stderr).lines().next().unwrap_or("").trim()))
    }
}

