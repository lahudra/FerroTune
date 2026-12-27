//! Clean driver install job: (optional DDU clean + reboot) → install → driver tweaks.
//!
//! The job is saved in the admin-only work folder. With DDU, a one-shot logon task runs
//! `ferrotune --nv-finish` after the reboot DDU does; without DDU the window starts it
//! right away. Either way the install itself runs in a console window, step by step.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::irq;
use crate::nvidia;
use crate::reg::{self, Hive, Key, Value};
use crate::sys::l;
use crate::tweaks::{self, Category, Journal, Level, RegOp, Restart, Tweak};

pub const FLAG: &str = "--nv-finish";
const TASK: &str = "FerroTune Driver Install";
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Job {
    pub version: String,
    /// Full official package with NVIDIA's own installer window; else optimized + silent.
    pub official: bool,
    pub folder: PathBuf,
    pub ddu: bool,
    pub mpo: bool,
    #[serde(default)]
    pub components: Option<Vec<String>>,
    #[serde(default)]
    pub mpo_before: Option<MpoState>,
    #[serde(default)]
    pub restore_wu: bool,
    pub hdcp: bool,
    pub hda_sleep: bool,
    pub ansel: bool,
    pub auto_reboot: bool,
    /// DDU was installed by FerroTune for this job (removed again at the end).
    #[serde(default)]
    pub ddu_ours: bool,
    /// Interrupt settings made with FerroTune on NVIDIA devices (instance, settings). DDU removes the
    /// card from Windows together with them, so they are put back after the install.
    #[serde(default)]
    pub irq: Vec<(String, irq::Settings)>,
}

const DWM: &str = r"SOFTWARE\Microsoft\Windows\Dwm";
const MPO: &str = "OverlayTestMode";

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
// Keep an absent value distinct from old jobs without a snapshot.
pub struct MpoState {
    value: Option<Value>,
}

impl MpoState {
    fn read(hive: Hive, path: &str) -> Result<Self, String> {
        Ok(Self { value: match Key::open(hive, path, false)? {
            Some(key) => key.exact(MPO)?,
            None => None,
        }})
    }

    fn restore(&self, hive: Hive, path: &str) -> Result<bool, String> {
        if Self::read(hive, path)? == *self { return Ok(false); }
        reg::write(hive, path, MPO, self.value.as_ref())?;
        if Self::read(hive, path)? != *self { return Err("MPO verification failed".into()); }
        Ok(true)
    }
}

impl Job {
    fn verify(&self, root: &Path) -> Result<(), String> {
        if !nvidia::valid_version(&self.version) || self.folder != nvidia::prepared_dir(root, &self.version, self.official) {
            return Err("Invalid NVIDIA package path".into());
        }
        if let Some(components) = &self.components {
            let parts: Vec<_> = components.iter().map(String::as_str).collect();
            if !nvidia::is_ready(&self.folder, &parts, self.official) {
                return Err(l("Состав пакета изменился. Подготовь драйвер заново.", "Package changed. Prepare the driver again.").into());
            }
        }
        crate::trust::require_signer(&self.folder.join("setup.exe"), nvidia::SIGNER)
    }

    fn restore_preferences(&self) -> Result<bool,String> {
        let mut errors = Vec::new();
        let mut changed = false;
        if let Some(before) = &self.mpo_before {
            match before.restore(Hive::Hklm, DWM) {
                Ok(wrote) => changed = wrote,
                Err(e) => errors.push(format!("MPO: {e}")),
            }
        }
        if self.restore_wu {
            let journal = Journal::default();
            if let Some(t) = no_wu_tweak().filter(|t| journal.has(&t.id)) {
                if let Err(e) = tweaks::undo(&t, &journal) { errors.push(format!("Windows Update: {e}")); }
            }
        }
        if errors.is_empty() { Ok(changed) } else { Err(errors.join("\n")) }
    }
}

fn job_path(root: &Path) -> PathBuf {
    root.join("job.json")
}

fn save(root: &Path, job: &Job) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(job).map_err(|e| e.to_string())?;
    std::fs::write(job_path(root), data).map_err(|e| e.to_string())
}

pub fn pending() -> Option<Job> {
    let root = PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune").join("nvidia");
    serde_json::from_slice(&std::fs::read(job_path(&root)).ok()?).ok()
}

fn schtasks() -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(crate::nvidia::system_tool("schtasks.exe"));
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

fn create_task() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let tr = format!("\"{}\" {FLAG}", exe.display());
    let out = schtasks()
        .args(["/Create", "/F", "/TN", TASK, "/SC", "ONLOGON", "/RL", "HIGHEST", "/DELAY", "0000:20", "/TR", &tr])
        .output()
        .map_err(|e| format!("schtasks: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{} {}", l("Не удалось создать задачу автозапуска:", "Could not create the autostart task:"), crate::sys::console_text(&out.stderr).trim()))
    }
}

fn delete_task() {
    let _ = schtasks().args(["/Delete", "/F", "/TN", TASK]).output();
}

fn no_wu_tweak() -> Option<Tweak> {
    tweaks::catalog().into_iter().find(|t| t.id == "no_wu_drivers")
}

/// Start the job from the window (elevated). With DDU this ends with DDU restarting the PC.
pub fn start(mut job: Job) -> Result<String, String> {
    let root = nvidia::work_root()?;
    if !job.folder.join("setup.exe").exists() {
        return Err(l("Сначала подготовь драйвер.", "Prepare the driver first.").into());
    }
    if crate::ddu::running() {
        return Err(l("DDU уже открыт. Дождись перезагрузки или закрой его.", "DDU is already open. Wait for the restart or close it.").into());
    }
    if job_path(&root).exists() {return Err("NVIDIA install pending".into());}
    job.verify(&root)?;
    job.mpo_before = Some(MpoState::read(Hive::Hklm, DWM)?);
    job.irq = saved_irq();
    if !job.ddu {
        save(&root, &job)?;
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        if let Err(e) = Command::new(exe).arg(FLAG).creation_flags(CREATE_NEW_CONSOLE).spawn() {
            let _ = std::fs::remove_file(job_path(&root));
            return Err(e.to_string());
        }
        return Ok(l("Установка идёт в отдельном окне.", "The install runs in its own window.").into());
    }
    // On battery Windows does not start the task that installs the new driver after the restart.
    let mut power: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut power) } != 0 && power.ACLineStatus == 0 {
        return Err(l("Подключи зарядку: с DDU драйвер ставится после перезагрузки, от батареи Windows её не продолжит.", "Plug in the charger: with DDU the driver is installed after a restart, and Windows will not continue on battery.").into());
    }
    let j = Journal::default();
    // Windows must not put its own driver on the card between the clean and our install.
    let no_wu = no_wu_tweak();
    let no_wu_was_on = no_wu.as_ref().is_some_and(|t| j.has(&t.id));
    let r = (|| {
        if let Some(t) = no_wu.as_ref().filter(|_| !no_wu_was_on) {
            tweaks::apply(t, &j)?;
            job.restore_wu = true;
        }
        save(&root, &job)?;
        create_task()?;
        job.ddu_ours = crate::ddu::ensure(&root)?;
        save(&root, &job)?;
        crate::ddu::clean_nvidia_and_restart()
    })();
    if let Err(e) = r {
        // Nothing was removed yet: leave the PC as it was.
        delete_task();
        let _ = std::fs::remove_file(job_path(&root));
        if job.ddu_ours {
            crate::ddu::uninstall();
        }
        if let Some(t) = no_wu.filter(|t| !no_wu_was_on && j.has(&t.id)) {
            tweaks::undo(&t, &j).map_err(|err|format!("{e} · Windows Update: {err}"))?;
        }
        return Err(e);
    }
    Ok(l(
        "DDU удаляет старый драйвер, потом ПК перезагрузится сам. После входа в Windows FerroTune поставит новый драйвер.",
        "DDU is removing the old driver; the PC will then restart by itself. After you sign in, FerroTune installs the new driver.",
    )
    .into())
}

/// Interrupt settings FerroTune made on NVIDIA devices, as they are now.
fn saved_irq() -> Vec<(String, irq::Settings)> {
    let j = Journal::default();
    irq::devices()
        .into_iter()
        .filter(|d| d.instance.to_ascii_uppercase().starts_with(r"PCI\VEN_10DE") && j.has(&format!("irq:{}", d.instance)))
        .map(|d| (d.instance, d.settings))
        .collect()
}

/// Put them back if the install lost them. Returns true if something was written (needs a restart).
fn restore_irq(saved: &[(String, irq::Settings)], j: &Journal) -> bool {
    if saved.is_empty() {
        return false;
    }
    let devs = irq::devices();
    let mut changed = false;
    for (instance, want) in saved {
        // A card that waits for the restart has no interrupts yet, but its key is already there.
        let Some(d) = devs.iter().find(|d| d.instance.eq_ignore_ascii_case(instance)).cloned().or_else(|| irq::bare_device(instance)) else {
            continue; // Windows has no such device any more
        };
        if d.settings != *want {
            let name = format!("{} ({})", l("Прерывания как были", "Interrupt settings put back"), d.name);
            changed |= step(&name, tweaks::apply(&irq::as_tweak(&d, want), j));
        }
    }
    changed
}

/// Version of the NVIDIA driver Windows uses now, "617.42".
fn installed_version() -> Option<String> {
    crate::hw::detect().gpus.into_iter().find(|g| g.vendor == crate::hw::Vendor::Nvidia).map(|g| g.driver)
}

// ───────────────────────────── driver tweaks ─────────────────────────────

const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
const MEDIA_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e96c-e325-11ce-bfc1-08002be10318}";

fn read_s(k: &Key, name: &str) -> String {
    match k.get(name) {
        Ok(Some(Value::Sz(s))) | Ok(Some(Value::ExpandSz(s))) => s,
        _ => String::new(),
    }
}

/// Device subkeys ("0000", "0001"...) of a device class that pass `pick`.
fn class_keys(class: &str, pick: impl Fn(&Key) -> bool) -> Vec<String> {
    let Ok(Some(root)) = Key::open(Hive::Hklm, class, false) else { return vec![] };
    root.subkeys()
        .into_iter()
        .filter(|s| s.len() == 4 && s.chars().all(|c| c.is_ascii_digit()))
        .filter(|s| matches!(Key::open(Hive::Hklm, &format!(r"{class}\{s}"), false), Ok(Some(k)) if pick(&k)))
        .collect()
}

fn dyn_tweak(id: &str, title: &str, reg: Vec<RegOp>) -> Tweak {
    Tweak {
        id: id.into(),
        category: Category::System,
        level: Level::Advanced,
        common: false,
        oneclick: false,
        restart: Restart::Reboot,
        requires: vec![],
        tags: vec![],
        title_en: title.into(),
        title_ru: title.into(),
        desc_en: String::new(),
        desc_ru: String::new(),
        reg,
        svc: vec![],
        special: None,
        with: vec![],
    }
}

fn op(path: String, name: &str, value: Value) -> RegOp {
    RegOp { hive: Hive::Hklm, path, name: name.into(), value: Some(value), undo: None, extra: false, absent_ok: false, same_as: Vec::new() }
}

/// HDCP off: `RMHdcpKeyglobZero = 1` in the NVIDIA display adapter's driver key
/// (the same value NVCleanstall writes, seen on a PC tuned with it).
pub fn hdcp_tweak() -> Option<Tweak> {
    let keys = class_keys(DISPLAY_CLASS, |k| read_s(k, "ProviderName").contains("NVIDIA"));
    (!keys.is_empty()).then(|| {
        dyn_tweak("nv_hdcp", "NVIDIA HDCP off", keys.iter().map(|s| op(format!(r"{DISPLAY_CLASS}\{s}"), "RMHdcpKeyglobZero", Value::Dword(1))).collect())
    })
}

/// NVIDIA HD Audio never sleeps: idle timeouts 0 and idle power state D0 in PowerSettings.
pub fn hda_sleep_tweak() -> Option<Tweak> {
    let keys = class_keys(MEDIA_CLASS, |k| {
        let d = read_s(k, "DriverDesc");
        read_s(k, "ProviderName").contains("NVIDIA") || (d.contains("NVIDIA") && d.contains("Audio"))
    });
    let mut ops = Vec::new();
    for s in keys {
        let path = format!(r"{MEDIA_CLASS}\{s}\PowerSettings");
        for name in ["ConservationIdleTime", "PerformanceIdleTime", "IdlePowerState"] {
            // Keep the value type the driver used (normally 4-byte binary).
            let zero = match reg::read(Hive::Hklm, &path, name) {
                Some(Value::Dword(_)) => Value::Dword(0),
                _ => Value::Binary(vec![0; 4]),
            };
            ops.push(op(path.clone(), name, zero));
        }
    }
    (!ops.is_empty()).then(|| dyn_tweak("nv_hda_sleep", "NVIDIA HD Audio no sleep", ops))
}

const CONTAINER: &str = r"SYSTEM\CurrentControlSet\Services\NVDisplay.ContainerLocalSystem\Parameters\LocalSystem";

/// Driver telemetry off: NVIDIA's display service loads the plugin `_DisplayDriverRAS.dll` (it sends
/// data about the PC and the card). `DisableLoad = 1` is the service's own switch for a plugin, so no
/// driver file changes. The service clears only the value 2, which the driver's INF sets for a moment.
pub fn telemetry_tweak() -> Option<Tweak> {
    reg::key_exists(Hive::Hklm, CONTAINER)
        .then(|| dyn_tweak("nv_telemetry", "NVIDIA driver telemetry off", vec![op(format!(r"{CONTAINER}\_DisplayDriverRAS"), "DisableLoad", Value::Dword(1))]))
}

/// The NVIDIA Control Panel package and its license, shipped inside the driver folder.
fn control_panel_files(folder: &Path) -> Option<(PathBuf, PathBuf)> {
    let (mut app, mut license) = (None, None);
    for e in std::fs::read_dir(folder.join("Display.Driver").join("NVCPL")).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        if name.ends_with(".appx") || name.ends_with(".msix") || name.ends_with(".appxbundle") || name.ends_with(".msixbundle") {
            app = Some(e.path());
        } else if name.contains("license") && name.ends_with(".xml") {
            license = Some(e.path());
        }
    }
    Some((app?, license?))
}

/// The driver leaves its Control Panel to the Microsoft Store, and Windows skips that when apps for
/// devices are not allowed to download (our own tweaks do that) or the Store is gone. So add it from
/// the package, with the same command NVIDIA's installer has for PC makers. Windows checks the
/// package's signature and license; the app appears after the next sign-in.
fn install_control_panel(folder: &Path) -> Result<(), String> {
    let (app, license) = control_panel_files(folder)
        .ok_or_else(|| l("в этом драйвере её нет, поставь «NVIDIA Control Panel» из Microsoft Store", "not in this driver, get \"NVIDIA Control Panel\" from the Microsoft Store").to_string())?;
    use std::os::windows::process::CommandExt;
    let out = Command::new(nvidia::system_tool("Dism.exe"))
        .args(["/English", "/Online", "/Add-ProvisionedAppxPackage"])
        .arg(format!("/PackagePath:{}", app.display()))
        .arg(format!("/LicensePath:{}", license.display()))
        .arg("/Region:all")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("DISM: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let text = crate::sys::console_text(&out.stdout);
    let why = text.lines().map(str::trim).find(|x| x.starts_with("Error")).unwrap_or("").to_string();
    Err(format!("DISM {} {why}. {}", out.status, l("Поставь «NVIDIA Control Panel» из Microsoft Store.", "Get \"NVIDIA Control Panel\" from the Microsoft Store.")))
}

/// NVIDIA's own tool from the installed driver: `NvCameraEnable.exe off` (Ansel).
fn ansel_off() -> Result<(), String> {
    let store = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())).join(r"System32\DriverStore\FileRepository");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    for e in std::fs::read_dir(&store).map_err(|e| e.to_string())?.flatten() {
        let name = e.file_name().to_string_lossy().to_lowercase();
        let tool = e.path().join(r"NvCamera\NvCameraEnable.exe");
        if name.starts_with("nv_dispi.inf_amd64_") && tool.exists() {
            let t = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
            if best.as_ref().map_or(true, |(bt, _)| t > *bt) {
                best = Some((t, tool));
            }
        }
    }
    let (_, tool) = best.ok_or("NvCameraEnable.exe not found")?;
    crate::trust::require_signer(&tool, nvidia::SIGNER)?;
    use std::os::windows::process::CommandExt;
    let out = Command::new(&tool).arg("off").creation_flags(CREATE_NO_WINDOW).output().map_err(|e| e.to_string())?;
    // The tool prints its errors ("NVAPI Error: ...", "NvAPI_DRS_... -1"): do not trust the exit code alone.
    let text = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    let lower = text.to_lowercase();
    if out.status.success() && !lower.contains("error") && !lower.contains("nvapi") {
        Ok(())
    } else {
        Err(format!("NvCameraEnable: {} {}", out.status, text.trim()))
    }
}

// ───────────────────────────── console part ─────────────────────────────

fn say(s: &str) {
    println!("{s}");
}

fn step(name: &str, r: Result<(), String>) -> bool {
    match r {
        Ok(()) => {
            say(&format!("  ✓ {name}"));
            true
        }
        Err(e) => {
            say(&format!("  ✕ {name}: {e}"));
            false
        }
    }
}

fn pause() {
    say(l("\nНажми Enter, чтобы закрыть окно...", "\nPress Enter to close this window..."));
    let mut s = String::new();
    let _ = std::io::stdin().read_line(&mut s);
}

fn retry_hint() -> &'static str {
    l(
        "\nПодготовленный драйвер на месте: открой FerroTune → «Драйвер NVIDIA» и нажми «Установить» ещё раз, можно без DDU.",
        "\nThe prepared driver is still there: open FerroTune → \"NVIDIA driver\" and press Install again, DDU is not needed this time.",
    )
}

/// `ferrotune --nv-finish`: install the prepared driver and apply the driver tweaks.
pub fn finish() -> i32 {
    say(l("FerroTune · установка драйвера NVIDIA\n", "FerroTune · NVIDIA driver install\n"));
    // The task is one-shot: remove it first, so a failure never repeats at every sign-in.
    delete_task();
    let root = match nvidia::work_root() {
        Ok(r) => r,
        Err(e) => {
            say(&e);
            pause();
            return 1;
        }
    };
    let Some(job) = std::fs::read(job_path(&root)).ok().and_then(|d| serde_json::from_slice::<Job>(&d).ok()) else {
        say(l("Задания на установку нет.", "There is no install job."));
        pause();
        return 1;
    };
    let _ = std::fs::remove_file(job_path(&root));
    let setup = job.folder.join("setup.exe");
    if let Err(e) = job.verify(&root) {
        if let Err(err) = job.restore_preferences() { say(&err); }
        say(&e);
        pause();
        return 1;
    }

    let restore = || match job.restore_preferences() {
        Ok(changed) => {
            if !job.mpo && job.mpo_before.is_some() {say(l("  ✓ Исходная настройка MPO сохранена", "  ✓ Original MPO setting preserved"));}
            (changed, true)
        }
        Err(e) => {say(&format!("  ✕ {e}")); (false,false)}
    };
    let mut reboot = false;
    let mut success;
    let j = Journal::default();
    if job.official {
        say(&format!("{} {}…", l("Открываю официальный установщик NVIDIA", "Opening NVIDIA's official installer"), job.version));
        // Its exit code does not tell "cancelled" from "restart needed": look at the driver itself.
        let launched = Command::new(&setup).current_dir(&job.folder).status();
        let (changed, restored) = restore();
        reboot |= changed;
        let ok = launched.is_ok_and(|s| matches!(s.code(),Some(0|1))) && installed_version().as_deref() == Some(&job.version);
        step(l("Драйвер установлен", "Driver installed"), if ok { Ok(()) } else { Err(l("установщик закрыт, но этой версии в системе нет", "the installer was closed, but this version is not in the system").into()) });
        success = ok && restored;
        if ok {
            reboot = true;
            restore_irq(&job.irq, &j);
            step(l("Панель управления NVIDIA (появится после перезагрузки)", "NVIDIA Control Panel (appears after the restart)"), install_control_panel(&job.folder));
        } else {
            say(retry_hint());
        }
    } else {
        say(&format!(
            "{} {} {}",
            l("Ставлю драйвер", "Installing driver"),
            job.version,
            l("тихо, начисто (5-10 минут, экран может мигать)…", "silently, clean (5-10 minutes, the screen may flicker)…")
        ));
        let code = Command::new(&setup).args(["-s", "-clean", "-noreboot"]).current_dir(&job.folder).status().map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
        let (changed, restored) = restore();
        reboot |= changed;
        success = restored;
        // NVIDIA's installer: 0 = done, 1 = done, reboot needed.
        if !step(l("Драйвер установлен", "Driver installed"), if code == 0 || code == 1 { Ok(()) } else { Err(format!("setup.exe {code}")) }) {
            if job.ddu_ours {
                crate::ddu::uninstall();
            }
            say(retry_hint());
            pause();
            return 1;
        }
        reboot |= code == 1;
        if let Some(v) = installed_version().filter(|v| *v != job.version) {
            say(&format!("  · {} {v}", l("Windows пока показывает версию", "Windows still shows version")));
            reboot = true;
        }
        reboot |= restore_irq(&job.irq, &j);
        reboot |= step(l("Панель управления NVIDIA (появится после перезагрузки)", "NVIDIA Control Panel (appears after the restart)"), install_control_panel(&job.folder));

        say(l("\nТвики драйвера:", "\nDriver tweaks:"));
        let mut apply = |label: &str, t: Option<Tweak>| {
            let result = t.ok_or_else(|| l("Компонент не найден", "Component unavailable").to_string()).and_then(|t| {
                tweaks::apply(&t, &j)?;
                if tweaks::status(&t) != tweaks::Status::Applied {
                    return Err(l("Значения не подтверждены", "Verification failed").into());
                }
                Ok(())
            });
            let applied = step(label, result);
            success &= applied;
            reboot |= applied;
        };
        if job.mpo && restored {
            apply("Multiplane Overlay (MPO) off", tweaks::catalog().into_iter().find(|t| t.id == "mpo_off"));
        }
        if job.hdcp {
            apply("HDCP off", hdcp_tweak());
        }
        if job.hda_sleep {
            apply(l("HD Audio NVIDIA без сна", "NVIDIA HD Audio no sleep"), hda_sleep_tweak());
        }
        apply(l("Телеметрия драйвера выключена", "Driver telemetry off"), telemetry_tweak());
        if job.ansel {
            success &= step("Ansel off", ansel_off());
        }
    }
    if job.ddu_ours {
        crate::ddu::uninstall();
        say(l("  ✓ DDU удалён", "  ✓ DDU removed"));
    }

    say("");
    if !success {
        say(l("Не все операции выполнены. Проверь сообщения выше.", "Some steps failed. Check the messages above."));
        pause();
        return 1;
    }
    if reboot && job.auto_reboot && !job.official {
        say(l("Готово. ПК перезагрузится через 60 секунд (отменить: Win+R → shutdown /a).", "Done. The PC restarts in 60 seconds (cancel: Win+R → shutdown /a)."));
        let _ = Command::new(nvidia::system_tool("shutdown.exe")).args(["/r", "/t", "60", "/c", "FerroTune: NVIDIA driver installed"]).status();
    } else if reboot {
        say(l("Готово. Перезагрузи ПК, чтобы всё заработало.", "Done. Restart the PC for everything to take effect."));
    } else {
        say(l("Готово.", "Done."));
    }
    pause();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Read-only: on a PC with an NVIDIA card the HDCP tweak finds its driver key.
    #[test]
    fn hdcp_tweak_finds_nvidia_adapter() {
        let hw = crate::hw::detect();
        if !hw.has_gpu(crate::hw::Vendor::Nvidia) {
            return;
        }
        let t = hdcp_tweak().expect("NVIDIA display key");
        assert!(t.reg.iter().all(|o| o.path.starts_with(DISPLAY_CLASS) && o.name == "RMHdcpKeyglobZero"));
    }

    #[test]
    fn control_panel_needs_package_and_license() {
        let root = std::env::temp_dir().join("ferrotune-cpl-test");
        let _ = std::fs::remove_dir_all(&root);
        let dir = root.join("Display.Driver").join("NVCPL");
        assert!(control_panel_files(&root).is_none());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("7e01.appx"), b"x").unwrap();
        assert!(control_panel_files(&root).is_none());
        std::fs::write(dir.join("7e01_License1.xml"), b"x").unwrap();
        std::fs::write(dir.join("AUMIDs.txt"), b"x").unwrap();
        let (a, b) = control_panel_files(&root).unwrap();
        assert!(a.ends_with("7e01.appx") && b.ends_with("7e01_License1.xml"));
        std::fs::remove_dir_all(&root).unwrap();
        // The package prepared on this PC, if there is one.
        if let Ok(rd) = std::fs::read_dir(r"C:\ProgramData\FerroTune\nvidia") {
            for d in rd.flatten().filter(|d| d.path().join("setup.exe").exists()) {
                eprintln!("{:?}", control_panel_files(&d.path()));
            }
        }
    }

    /// Read-only: the switch sits next to the plugin settings NVIDIA's INF writes.
    #[test]
    fn telemetry_tweak_uses_the_service_key() {
        if let Some(t) = telemetry_tweak() {
            assert!(t.reg[0].path.ends_with(r"Parameters\LocalSystem\_DisplayDriverRAS") && t.reg[0].value == Some(Value::Dword(1)));
        }
    }

    #[test]
    fn preserves_mpo_across_installer_changes() {
        let path=format!(r"Software\FerroTune\TestMpo-{}",std::process::id());
        assert!(!reg::key_exists(Hive::Hkcu,&path));
        for state in [None,Some(Value::Dword(0)),Some(Value::Dword(5))] {
            let before=MpoState { value: state };
            let other=if before.value.is_some(){None}else{Some(Value::Dword(5))};
            reg::write(Hive::Hkcu,&path,MPO,other.as_ref()).unwrap();
            assert!(before.restore(Hive::Hkcu,&path).unwrap());
            assert!(!before.restore(Hive::Hkcu,&path).unwrap());
        }
        reg::write(Hive::Hkcu,&path,MPO,None).unwrap();
        reg::delete_key_if_empty(Hive::Hkcu,&path).unwrap();
    }

    #[test]
    fn job_roundtrip() {
        let j = Job { version: "617.42".into(), official: false, folder: "x".into(), ddu: true, components: Some(vec!["HDAudio".into()]), restore_wu: true, mpo_before: None, mpo: true, hdcp: true, hda_sleep: true, ansel: true, auto_reboot: true, ddu_ours: false, irq: vec![("PCI\\VEN_10DE".into(), irq::Settings { msi: Some(true), priority: 3, cpus: 64 })] };
        let back: Job = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        assert_eq!(back.version, "617.42");
        assert!(back.ddu && !back.official);
        assert_eq!(back.irq, j.irq);
        assert_eq!(back.components, j.components);
        assert!(back.mpo && back.restore_wu);
        let mut unchecked = j.clone();
        unchecked.mpo=false;
        unchecked.mpo_before=Some(MpoState {value:None});
        let back:Job=serde_json::from_slice(&serde_json::to_vec(&unchecked).unwrap()).unwrap();
        assert!(!back.mpo && back.mpo_before==Some(MpoState {value:None}));
        // A job saved by 0.2.0 has no "irq": it must still load after the restart.
        let mut old = serde_json::to_value(&j).unwrap();
        for field in ["irq","components","restore_wu","mpo_before"] {
            old.as_object_mut().unwrap().remove(field);
        }
        assert!(serde_json::from_value::<Job>(old).unwrap().irq.is_empty());
    }

    /// Read-only: only NVIDIA devices with a journal entry are remembered, with their live settings.
    #[test]
    fn saved_irq_matches_the_devices() {
        let devs = irq::devices();
        for (id, s) in saved_irq() {
            eprintln!("{id}: {s:?}");
            assert!(devs.iter().any(|d| d.instance == id && d.settings == s));
        }
        assert!(!restore_irq(&saved_irq(), &Journal::default())); // nothing lost, nothing written
    }
}
