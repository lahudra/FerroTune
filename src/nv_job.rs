//! Clean driver install job: (optional DDU clean + reboot) → install → driver tweaks.
//!
//! The job is saved in the admin-only work folder. With DDU, a one-shot logon task runs
//! `ferrotune --nv-finish` after the reboot DDU does; without DDU the window starts it
//! right away. Either way the install itself runs in a console window, step by step.

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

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
    pub hdcp: bool,
    pub hda_sleep: bool,
    pub ansel: bool,
    pub auto_reboot: bool,
    /// DDU was installed by FerroTune for this job (removed again at the end).
    #[serde(default)]
    pub ddu_ours: bool,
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
    if !job.ddu {
        save(&root, &job)?;
        use std::os::windows::process::CommandExt;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        Command::new(exe).arg(FLAG).creation_flags(CREATE_NEW_CONSOLE).spawn().map_err(|e| e.to_string())?;
        return Ok(l("Установка идёт в отдельном окне.", "The install runs in its own window.").into());
    }
    // On battery Windows does not start the task that installs the new driver after the restart.
    let mut power: windows_sys::Win32::System::Power::SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { windows_sys::Win32::System::Power::GetSystemPowerStatus(&mut power) } != 0 && power.ACLineStatus == 0 {
        return Err(l("Подключи зарядку: с DDU драйвер ставится после перезагрузки, от батареи Windows её не продолжит.", "Plug in the charger: with DDU the driver is installed after a restart, and Windows will not continue on battery.").into());
    }
    // Windows must not put its own driver on the card between the clean and our install.
    if let Some(t) = no_wu_tweak() {
        tweaks::apply(&t, &Journal::default())?;
    }
    save(&root, &job)?;
    create_task()?;
    let r = (|| {
        job.ddu_ours = crate::ddu::ensure(&root)?;
        save(&root, &job)?;
        crate::ddu::clean_nvidia_and_restart()
    })();
    if let Err(e) = r {
        delete_task();
        let _ = std::fs::remove_file(job_path(&root));
        return Err(e);
    }
    Ok(l(
        "DDU удаляет старый драйвер, потом ПК перезагрузится сам. После входа в Windows FerroTune поставит новый драйвер.",
        "DDU is removing the old driver; the PC will then restart by itself. After you sign in, FerroTune installs the new driver.",
    )
    .into())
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
    let st = Command::new(&tool).arg("off").creation_flags(CREATE_NO_WINDOW).status().map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("NvCameraEnable: {st}"))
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
    if let Err(e) = crate::trust::require_signer(&setup, nvidia::SIGNER) {
        say(&e);
        pause();
        return 1;
    }

    let mut reboot = false;
    if job.official {
        say(&format!("{} {}…", l("Открываю официальный установщик NVIDIA", "Opening NVIDIA's official installer"), job.version));
        let ok = Command::new(&setup).current_dir(&job.folder).status().map(|s| s.success()).unwrap_or(false);
        step(l("Установщик NVIDIA закрыт", "NVIDIA installer closed"), if ok { Ok(()) } else { Err(l("с ошибкой или отменён", "with an error or cancelled").into()) });
    } else {
        say(&format!(
            "{} {} {}",
            l("Ставлю драйвер", "Installing driver"),
            job.version,
            l("тихо, начисто (5-10 минут, экран может мигать)…", "silently, clean (5-10 minutes, the screen may flicker)…")
        ));
        let code = Command::new(&setup).args(["-s", "-clean", "-noreboot"]).current_dir(&job.folder).status().map(|s| s.code().unwrap_or(-1)).unwrap_or(-1);
        // NVIDIA's installer: 0 = done, 1 = done, reboot needed.
        if !step(l("Драйвер установлен", "Driver installed"), if code == 0 || code == 1 { Ok(()) } else { Err(format!("setup.exe {code}")) }) {
            if job.ddu_ours {
                crate::ddu::uninstall();
            }
            pause();
            return 1;
        }
        reboot |= code == 1;

        say(l("\nТвики драйвера:", "\nDriver tweaks:"));
        let j = Journal::default();
        if job.mpo {
            if let Some(t) = tweaks::catalog().into_iter().find(|t| t.id == "mpo_off") {
                reboot |= step("Multiplane Overlay (MPO) off", tweaks::apply(&t, &j));
            }
        }
        if job.hdcp {
            let r = hdcp_tweak().ok_or_else(|| l("видеокарта NVIDIA не найдена в реестре", "NVIDIA adapter not found in the registry").to_string());
            reboot |= step("HDCP off", r.and_then(|t| tweaks::apply(&t, &j)));
        }
        if job.hda_sleep {
            match hda_sleep_tweak() {
                Some(t) => reboot |= step(l("HD Audio NVIDIA без сна", "NVIDIA HD Audio no sleep"), tweaks::apply(&t, &j)),
                None => say(l("  · HD Audio NVIDIA не установлен, пропускаю", "  · NVIDIA HD Audio is not installed, skipped")),
            }
        }
        if job.ansel {
            step("Ansel off", ansel_off());
        }
        let ras = PathBuf::from(std::env::var("ProgramW6432").unwrap_or_else(|_| r"C:\Program Files".into())).join(r"NVIDIA Corporation\DisplayDriverRAS");
        step(
            l("Телеметрия драйвера (плагин RAS) не установлена", "Driver telemetry (RAS plugin) not installed"),
            if ras.exists() { Err(l("папка DisplayDriverRAS есть", "the DisplayDriverRAS folder exists").into()) } else { Ok(()) },
        );
    }
    if job.ddu_ours {
        crate::ddu::uninstall();
        say(l("  ✓ DDU удалён", "  ✓ DDU removed"));
    }

    say("");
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
    fn job_roundtrip() {
        let j = Job { version: "617.42".into(), official: false, folder: "x".into(), ddu: true, mpo: true, hdcp: true, hda_sleep: true, ansel: true, auto_reboot: true, ddu_ours: false };
        let back: Job = serde_json::from_str(&serde_json::to_string(&j).unwrap()).unwrap();
        assert_eq!(back.version, "617.42");
        assert!(back.ddu && !back.official);
    }
}
