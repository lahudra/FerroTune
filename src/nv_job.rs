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
use crate::tweaks::{self, dyn_tweak, Journal, RegOp, Tweak};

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
    #[serde(default)]
    pub restoring: bool,
    pub hdcp: bool,
    pub hda_sleep: bool,
    pub ansel: bool,
    pub auto_reboot: bool,
    // Jobs queued before the checkbox existed must not gain a new deletion step.
    #[serde(default)]
    pub clear_shaders: bool,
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
        crate::sys::safe_path(&self.folder.join("setup.exe"))?;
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
            let t = no_wu_tweak().ok_or("Windows Update tweak missing")?;
            if journal.checked_has(&t.id)? {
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
    use std::io::Write;
    let data = serde_json::to_vec_pretty(job).map_err(|e| e.to_string())?;
    let tmp = root.join(format!("job-{}.tmp", std::process::id()));
    let mut file = std::fs::File::create_new(&tmp).map_err(|e| e.to_string())?;
    let r = file.write_all(&data).and_then(|_| file.sync_all());
    drop(file);
    r.and_then(|_| std::fs::rename(&tmp, job_path(root))).map_err(|e| {
        let _ = std::fs::remove_file(tmp);
        e.to_string()
    })
}

fn read_job(root: &Path) -> Result<Job, String> {
    let file = job_path(root);
    crate::sys::safe_path(&file)?;
    serde_json::from_slice(&std::fs::read(file).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn lock(root: &Path) -> Result<std::fs::File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_DELETE_ON_CLOSE;
    std::fs::OpenOptions::new().write(true).create_new(true).share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE).open(root.join("install.lock"))
        .map_err(|e| format!("NVIDIA · {} ({e})", l("Папка занята или недоступна", "Work folder busy or inaccessible")))
}

pub(crate) fn lock_idle(root: &Path) -> Result<std::fs::File, String> {
    let guard = lock(root)?;
    if job_path(root).try_exists().map_err(|e| e.to_string())? {
        return Err(l("Есть незаконченная установка NVIDIA", "NVIDIA install pending").into());
    }
    Ok(guard)
}

fn pending_in(root: &Path) -> bool {
    [job_path(root), root.join("install.lock")].iter().any(|p| p.try_exists().unwrap_or(true))
}

pub fn pending() -> bool {
    std::env::var_os("ProgramData").is_some_and(|p| pending_in(&PathBuf::from(p).join("FerroTune").join("nvidia")))
}

// DDU removes all NVIDIA GPUs. Require an exact entry for each present card before doing so.
fn supports(list: &str, instance: &str) -> bool {
    let upper = instance.to_ascii_uppercase();
    let Some(id) = upper.strip_prefix(r"PCI\VEN_10DE&").and_then(|p| p.split('\\').next()) else { return false; };
    let mut fields = id.split('&');
    let Some(device) = fields.next().filter(|s| s.len() == 8 && s.starts_with("DEV_")
        && s[4..].bytes().all(|b| b.is_ascii_hexdigit())) else { return false; };
    let subsystem = fields.find(|p| p.starts_with("SUBSYS_")).map(|s| format!("{device}&{s}"));
    list.lines().filter_map(|line| line.split_whitespace().next()).any(|entry|
        entry.eq_ignore_ascii_case(device) || subsystem.as_deref().is_some_and(|s| entry.eq_ignore_ascii_case(s)))
}

fn adapters() -> Vec<irq::Node> {
    irq::present().into_iter().filter(|node|
        node.class.eq_ignore_ascii_case("display") && node.instance.to_ascii_uppercase().starts_with(r"PCI\VEN_10DE&")).collect()
}

fn check_adapters(folder: &Path) -> Result<(), String> {
    let file = folder.join("ListDevices.txt");
    crate::sys::safe_path(&file)?;
    let bytes = std::fs::read(file).map_err(|e| e.to_string())?;
    let list = String::from_utf8_lossy(&bytes);
    let cards = adapters();
    if cards.is_empty() || cards.iter().any(|card| !supports(&list, &card.instance)) {
        return Err(l("Не подтверждена поддержка всех видеокарт NVIDIA. DDU не запущен.",
            "Package support for all NVIDIA adapters could not be verified. DDU was not started.").into());
    }
    Ok(())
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
        .stdin(std::process::Stdio::null())
        .args(["/Create", "/TN", TASK, "/SC", "ONLOGON", "/RL", "HIGHEST", "/DELAY", "0000:20", "/TR", &tr])
        .output()
        .map_err(|e| format!("schtasks: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{} {}", l("Не удалось создать задачу автозапуска:", "Could not create the autostart task:"), crate::sys::console_text(&out.stderr).trim()))
    }
}

fn our_task(xml: &str, exe: &Path) -> bool {
    let Ok(doc) = roxmltree::Document::parse(xml) else { return false };
    let mut actions = doc.root_element().children().filter(|n| n.has_tag_name("Actions"))
        .flat_map(|n| n.children().filter(|a| a.is_element()));
    let Some(exec) = actions.next() else { return false };
    let text = |tag: &str| exec.children().find(|n| n.has_tag_name(tag)).and_then(|n| n.text()).unwrap_or("").trim();
    actions.next().is_none() && exec.has_tag_name("Exec") && text("Arguments") == FLAG
        && text("Command").trim_matches('"').eq_ignore_ascii_case(&exe.to_string_lossy())
}

fn delete_task() -> Result<(), String> {
    let path = nvidia::system_tool("Tasks").join(TASK);
    if !path.try_exists().map_err(|e| e.to_string())? { return Ok(()); }
    crate::sys::safe_path(&path)?;
    let xml = crate::autoruns::read_xml(&path).ok_or_else(|| format!("Cannot read {TASK}"))?;
    if !our_task(&xml, &std::env::current_exe().map_err(|e| e.to_string())?) {
        return Err(format!("{TASK}: {}", l("Содержимое задачи изменилось, она сохранена", "Task changed, left intact")));
    }
    let out = schtasks().args(["/Delete", "/F", "/TN", TASK]).output().map_err(|e| e.to_string())?;
    if !out.status.success() { return Err(format!("{TASK}: {}", crate::sys::console_text(&out.stderr).trim())); }
    Ok(())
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
    let guard = lock(&root)?;
    if job_path(&root).try_exists().map_err(|e| e.to_string())? {
        let previous = read_job(&root)?;
        if !previous.restoring { return Err("NVIDIA install pending".into()); }
        previous.restore_preferences()?;
        std::fs::remove_file(job_path(&root)).map_err(|e| e.to_string())?;
        return Err(l("После прерванной установки восстановлены настройки. Проверь драйвер перед повтором.",
            "Restored settings from an interrupted install. Check the driver before retrying.").into());
    }
    job.verify(&root)?;
    if job.ddu { check_adapters(&job.folder)?; }
    job.mpo_before = Some(MpoState::read(Hive::Hklm, DWM)?);
    job.irq = saved_irq();
    if !job.ddu {
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        save(&root, &job)?;
        drop(guard);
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
    let no_wu = no_wu_tweak().ok_or("Windows Update tweak missing")?;
    job.restore_wu = !j.checked_has(&no_wu.id)? && tweaks::status(&no_wu) != tweaks::Status::Applied;
    job.ddu_ours = crate::ddu::ensure(&root)?;
    let mut task_created = false;
    let r = (|| {
        job.restoring = true;
        save(&root, &job)?;
        if job.restore_wu { tweaks::apply(&no_wu, &j)?; }
        create_task()?;
        task_created = true;
        job.restoring = false;
        save(&root, &job)?;
        crate::ddu::clean_nvidia_and_restart()
    })();
    if let Err(e) = r {
        // Nothing was removed yet: leave the PC as it was.
        let mut errors = vec![e];
        if task_created {
            if let Err(err) = delete_task() { errors.push(err); }
        }
        if job.ddu_ours {
            if let Err(err) = crate::ddu::uninstall() { errors.push(err); }
        }
        if let Err(err) = job.restore_preferences() {
            errors.push(err);
            job.restoring = true;
            if let Err(err) = save(&root, &job) { errors.push(err); }
        } else if let Err(err) = std::fs::remove_file(job_path(&root)) {
            if err.kind() != std::io::ErrorKind::NotFound { errors.push(err.to_string()); }
        }
        return Err(errors.join("\n"));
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
fn restore_irq(saved: &[(String, irq::Settings)], j: &Journal) -> Result<bool, String> {
    if saved.is_empty() {
        return Ok(false);
    }
    let mut errors = Vec::new();
    let devs = irq::devices();
    let mut changed = false;
    for (instance, want) in saved {
        if !instance.to_ascii_uppercase().starts_with(r"PCI\VEN_10DE&") || !j.checked_has(&format!("irq:{instance}"))? {
            errors.push(format!("IRQ: {instance}"));
            continue;
        }
        // A card that waits for the restart has no interrupts yet, but its key is already there.
        let Some(d) = devs.iter().find(|d| d.instance.eq_ignore_ascii_case(instance)).cloned().or_else(|| irq::bare_device(instance)) else {
            errors.push(format!("IRQ: {instance}"));
            continue;
        };
        if d.settings != *want {
            let name = format!("{} ({})", l("Прерывания как были", "Interrupt settings put back"), d.name);
            match tweaks::apply(&irq::as_tweak(&d, want), j) {
                Ok(()) if irq::read_settings(instance) == *want => {
                    changed = true;
                    say(&format!("  ✓ {name}"));
                }
                Ok(()) => errors.push(format!("IRQ: {instance}")),
                Err(e) => errors.push(format!("{name}: {e}")),
            }
        }
    }
    if errors.is_empty() { Ok(changed) } else { Err(errors.join("\n")) }
}

struct DriverState {
    instance: String,
    version: String,
    installed: Option<u64>,
}

fn driver_state() -> Vec<DriverState> {
    adapters().into_iter().filter_map(|card| {
        let (win, installed) = irq::driver_info(&card.instance)?;
        // After DDU Windows can be using the generic display driver.
        let version = crate::hw::nvidia_version(&win).unwrap_or(win);
        Some(DriverState { instance: card.instance, version, installed })
    }).collect()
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

fn driver_installed(code: i32, official: bool, requested: &str, before: &[DriverState], after: &[DriverState]) -> bool {
    if !matches!(code, 0 | 1) { return false; }
    // Silent setup can leave the previous version active until reboot.
    if !official { return true; }
    // Closing the wizard can return a restart code even without reinstalling anything.
    after.iter().any(|new| new.version == requested && before.iter().any(|old| {
        old.instance.eq_ignore_ascii_case(&new.instance) && (old.version != new.version
            || matches!((old.installed, new.installed), (Some(a), Some(b)) if b > a))
    }))
}

/// `ferrotune --nv-finish`: install the prepared driver and apply the driver tweaks.
pub fn finish() -> i32 {
    say(l("FerroTune · установка драйвера NVIDIA\n", "FerroTune · NVIDIA driver install\n"));
    if !crate::sys::is_elevated() {
        say(l("Нужны права администратора", "Administrator rights required"));
        return 1;
    }
    let root = match nvidia::work_root() {
        Ok(r) => r,
        Err(e) => {
            say(&e);
            pause();
            return 1;
        }
    };
    let _guard = match lock(&root) {
        Ok(guard) => guard,
        Err(e) => { say(&e); return 1; }
    };
    let mut job = match read_job(&root) {
        Ok(job) => job,
        Err(e) => { say(&e); pause(); return 1; }
    };
    let recovery_only = job.restoring;
    job.restoring = true;
    let staged = save(&root, &job);
    let task_ok = !job.ddu || step(TASK, delete_task());
    let restore = || {
        let result = job.restore_preferences().and_then(|changed| {
            std::fs::remove_file(job_path(&root)).map_err(|e| e.to_string())?;
            Ok(changed)
        });
        match result {
            Ok(changed) => {
                if !job.mpo && job.mpo_before.is_some() { say(l("  ✓ Исходная настройка MPO сохранена", "  ✓ Original MPO setting preserved")); }
                (changed, task_ok)
            }
            Err(e) => {say(&format!("  ✕ {e}")); (false,false)}
        }
    };
    if recovery_only {
        let (_, ok) = restore();
        say(l("Повторный запуск установщика пропущен", "Installer was not repeated"));
        pause();
        return i32::from(!ok);
    }
    let setup = job.folder.join("setup.exe");
    if let Err(e) = staged.and_then(|_| job.verify(&root)) {
        restore();
        if job.ddu_ours { step("DDU", crate::ddu::uninstall()); }
        say(&e);
        pause();
        return 1;
    }

    let mut installer = Command::new(&setup);
    installer.current_dir(&job.folder);
    if job.official {
        say(&format!("{} {}…", l("Открываю официальный установщик NVIDIA", "Opening NVIDIA's official installer"), job.version));
    } else {
        say(&format!(
            "{} {} {}",
            l("Ставлю драйвер", "Installing driver"),
            job.version,
            l("тихо, начисто (5-10 минут, экран может мигать)…", "silently, clean (5-10 minutes, the screen may flicker)…")
        ));
        installer.args(["-s", "-clean"]);
    }
    if !job.official || job.clear_shaders { installer.arg("-noreboot"); }
    let before = if job.official { driver_state() } else { Vec::new() };
    let code = installer.status().ok().and_then(|s| s.code()).unwrap_or(-1);
    let (changed, restored) = restore();
    let current = if matches!(code, 0 | 1) { driver_state() } else { Vec::new() };
    let installed = driver_installed(code, job.official, &job.version, &before, &current);
    if !installed {
        let error = if matches!(code, 0 | 1) {
            l("Установка выбранной версии не подтверждена", "Driver version not confirmed").into()
        } else { format!("setup.exe {code}") };
        step(l("Драйвер установлен", "Driver installed"), Err(error));
        if job.ddu_ours { step("DDU", crate::ddu::uninstall()); }
        say(retry_hint());
        pause();
        return 1;
    }
    step(l("Драйвер установлен", "Driver installed"), Ok(()));
    if job.clear_shaders {
        if crate::sys::other_account() {
            say(l("Кэш шейдеров пропущен: другой профиль Windows", "Shader cleanup skipped: different Windows profile"));
        } else {
            say(l("Очищаю кэш шейдеров NVIDIA и DirectX…", "Clearing NVIDIA and DirectX shader caches…"));
            let freed = crate::cleanup::clean("nvidia_shaders");
            say(&format!("  ✓ {} {}", l("Освобождено", "Freed"), crate::cleanup::human(freed)));
        }
    }
    let mut success = restored;
    let mut reboot = changed || job.official || code == 1;
    let j = Journal::default();
    if !job.official {
        if let Some(v) = current.iter().map(|card| card.version.as_str()).find(|v| *v != job.version) {
            say(&format!("  · {} {v}", l("Windows пока показывает версию", "Windows still shows version")));
            reboot = true;
        }
    }
    match restore_irq(&job.irq, &j) {
        Ok(changed) => reboot |= changed,
        Err(e) => { success = false; say(&e); }
    }
    let panel = step(l("Панель управления NVIDIA (появится после перезагрузки)", "NVIDIA Control Panel (appears after the restart)"), install_control_panel(&job.folder));
    reboot |= panel;
    success &= panel;

    if !job.official {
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
        success &= step(l("Удаление DDU", "Remove DDU"), crate::ddu::uninstall());
    }

    say("");
    if !success {
        say(l("Не все операции выполнены. Проверь сообщения выше.", "Some steps failed. Check the messages above."));
        pause();
        return 1;
    }
    if reboot && job.auto_reboot && !job.official {
        say(l("Готово. ПК перезагрузится через 60 секунд (отменить: Win+R → shutdown /a).", "Done. The PC restarts in 60 seconds (cancel: Win+R → shutdown /a)."));
        let status = Command::new(nvidia::system_tool("shutdown.exe")).args(["/r", "/t", "60", "/c", "FerroTune: NVIDIA driver installed"]).status();
        if !status.is_ok_and(|s| s.success()) {
            say(l("Не удалось запланировать перезагрузку. Перезагрузи вручную.", "Restart scheduling failed. Restart manually."));
            pause();
            return 1;
        }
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

    #[test]
    #[ignore = "read-only check on a machine with an installed NVIDIA driver"]
    fn inspect_driver_state() {
        let drivers = driver_state();
        assert!(!drivers.is_empty());
        for card in drivers {
            println!("NVIDIA {} installed {:?}", card.version, card.installed);
            assert!(card.installed.is_some());
        }
    }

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
        let root = std::env::temp_dir().join(format!("ferrotune-cpl-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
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
    fn check_local_device_list_read_only() {
        if let Ok(dir) = std::env::var("FERROTUNE_NV_LIST") {
            check_adapters(Path::new(&dir)).unwrap();
        }
    }

    #[test]
    fn ddu_cleanup_checks_the_task_action() {
        let exe = Path::new(r"C:\A & B\FerroTune.exe");
        let xml = r#"<Task xmlns="urn:task"><Actions><Exec><Command>"C:\A &amp; B\FerroTune.exe"</Command><Arguments>--nv-finish</Arguments></Exec></Actions></Task>"#;
        assert!(our_task(xml, exe));
        assert!(!our_task(xml, Path::new(r"C:\other\FerroTune.exe")));
        assert!(!our_task(&xml.replace(FLAG, "--timer"), exe));
        assert!(!our_task(&xml.replace("</Actions>", "<Exec/></Actions>"), exe));
        assert!(!our_task("<broken", exe));
    }

    #[test]
    fn ddu_checks_exact_hardware_and_subsystem() {
        let card = r"PCI\VEN_10DE&DEV_1E07&SUBSYS_143510DE&REV_A1\123";
        assert!(supports("\tDEV_1E07  \"GPU\"", card));
        assert!(supports("dev_1e07&subsys_143510de", card));
        for other in ["DEV_1E070", "DEV_1E07&SUBSYS_123410DE", "comment DEV_1E07", ""] {
            assert!(!supports(other, card));
        }
    }

    #[test]
    fn driver_success_before_shader_cleanup() {
        let card = |id: &str, version: &str, installed| DriverState { instance: id.into(), version: version.into(), installed };
        let old = [card("A", "617.42", Some(10))];
        let new = [card("A", "617.42", Some(20))];
        let other = [card("A", "616.00", None)];
        for code in [0, 1] {
            assert!(driver_installed(code, true, "617.42", &old, &new));
            assert!(driver_installed(code, true, "617.42", &other, &new));
            assert!(!driver_installed(code, true, "617.42", &old, &old));
            assert!(!driver_installed(code, true, "617.42", &old, &other));
            assert!(!driver_installed(code, true, "617.42", &old, &[card("A","617.42",None)]));
            assert!(!driver_installed(code, true, "617.42", &old, &[card("B","617.42",Some(30))]));
            assert!(!driver_installed(code, true, "617.42", &old, &[]));
            assert!(driver_installed(code, false, "617.42", &[], &[]));
        }
        for code in [-1, 2, 1602] {
            for official in [true, false] {
                assert!(!driver_installed(code, official, "617.42", &old, &new));
            }
        }
    }

    #[test]
    fn job_roundtrip() {
        let j = Job { version: "617.42".into(), official: false, folder: "x".into(), ddu: true, components: Some(vec!["HDAudio".into()]), restore_wu: true, restoring: false, mpo_before: None, mpo: true, hdcp: true, hda_sleep: true, ansel: true, auto_reboot: true, clear_shaders: true, ddu_ours: false, irq: vec![("PCI\\VEN_10DE".into(), irq::Settings { msi: Some(true), priority: 3, cpus: 64 })] };
        let dir = std::env::temp_dir().join(format!("ft-job-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        assert!(!pending_in(&dir));
        let lock = lock_idle(&dir).unwrap();
        assert!(pending_in(&dir));
        assert!(lock_idle(&dir).is_err());
        save(&dir, &j).unwrap();
        drop(lock);
        assert!(lock_idle(&dir).is_err());
        let mut previous = read_job(&dir).unwrap();
        assert!(!previous.restoring && previous.clear_shaders);
        previous.restoring = true;
        save(&dir, &previous).unwrap();
        assert!(read_job(&dir).unwrap().restoring);
        std::fs::remove_file(job_path(&dir)).unwrap();
        assert!(!pending_in(&dir));
        std::fs::remove_dir(&dir).unwrap();
        let back: Job = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        assert_eq!(back.version, "617.42");
        assert!(back.ddu && !back.official);
        assert_eq!(back.irq, j.irq);
        assert_eq!(back.components, j.components);
        assert!(back.mpo && back.restore_wu);
        let mut unchecked = j.clone();
        unchecked.clear_shaders=false;
        unchecked.mpo=false;
        unchecked.mpo_before=Some(MpoState {value:None});
        let back:Job=serde_json::from_slice(&serde_json::to_vec(&unchecked).unwrap()).unwrap();
        assert!(!back.clear_shaders && !back.mpo && back.mpo_before==Some(MpoState {value:None}));
        // A job saved by 0.2.0 has no "irq": it must still load after the restart.
        let mut old = serde_json::to_value(&j).unwrap();
        for field in ["irq","components","restore_wu","restoring","mpo_before","clear_shaders"] {
            old.as_object_mut().unwrap().remove(field);
        }
        let legacy = serde_json::from_value::<Job>(old).unwrap();
        assert!(legacy.irq.is_empty() && !legacy.clear_shaders);
    }

    /// Read-only: only NVIDIA devices with a journal entry are remembered, with their live settings.
    #[test]
    fn saved_irq_matches_the_devices() {
        let devs = irq::devices();
        for (id, s) in saved_irq() {
            eprintln!("{id}: {s:?}");
            assert!(devs.iter().any(|d| d.instance == id && d.settings == s));
        }
        assert!(restore_irq(&[], &Journal::default()).is_ok());
    }
}
