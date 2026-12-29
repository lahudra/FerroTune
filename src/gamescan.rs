//! "Where does the game run": while the user plays, measure how busy every CPU is, and find the
//! physical cores the game's main and render threads live on. AutoAffinity keeps interrupts off them.
//! Read-only: nothing on the system changes.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::sys::l;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct GameScan {
    /// The game's exe name, e.g. "cs2.exe".
    pub exe: String,
    /// (physical core index, load = average busy % of its threads, 0-100), heaviest first.
    /// Interrupt and DPC time (GPU, mouse, keyboard drivers) is not counted: only threads.
    pub core_load: Vec<(usize, f64)>,
    /// Physical cores the game keeps busy: interrupts stay off them.
    pub game_cores: Vec<usize>,
}

/// The last scan (kept for the precise search).
pub static LAST: Mutex<Option<GameScan>> = Mutex::new(None);

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct PerfInfo {
    idle: i64,
    kernel: i64, // includes idle
    user: i64,
    dpc: i64,
    interrupt: i64,
    count: u32,
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(class: u32, info: *mut std::ffi::c_void, len: u32, ret: *mut u32) -> i32;
}

/// Per-logical-CPU (idle, total, interrupt + DPC) times, 100 ns units.
pub fn cpu_times() -> Vec<(i64, i64, i64)> {
    const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
    let n = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).max(1);
    let mut buf = vec![PerfInfo::default(); n.max(64)];
    let mut ret = 0u32;
    let size = (buf.len() * std::mem::size_of::<PerfInfo>()) as u32;
    if unsafe { NtQuerySystemInformation(SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION, buf.as_mut_ptr().cast(), size, &mut ret) } < 0 {
        return Vec::new();
    }
    let got = ret as usize / std::mem::size_of::<PerfInfo>();
    buf[..got.min(n)].iter().map(|p| (p.idle, p.kernel + p.user, p.dpc + p.interrupt)).collect()
}

/// The foreground window's process exe name.
fn foreground_exe() -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let w = GetForegroundWindow();
        if w.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        if pid == 0 || pid == std::process::id() {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let mut buf = [0u16; 512];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0;
        CloseHandle(h);
        ok.then(|| {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            full.rsplit('\\').next().unwrap_or(&full).to_string()
        })
    }
}

/// Windows' own windows, launchers and chat: never "the game".
fn not_a_game(exe: &str) -> bool {
    const SKIP: &[&str] = &[
        "explorer.exe", "searchhost.exe", "startmenuexperiencehost.exe", "shellexperiencehost.exe", "applicationframehost.exe",
        "textinputhost.exe", "lockapp.exe", "taskmgr.exe", "systemsettings.exe", "ferrotune.exe", "steam.exe", "steamwebhelper.exe",
        "discord.exe", "firefox.exe", "chrome.exe", "msedge.exe", "opera.exe", "librewolf.exe", "telegram.exe", "windowsterminal.exe",
        "cmd.exe", "powershell.exe", "conhost.exe", "epicgameslauncher.exe", "battle.net.exe", "obs64.exe",
    ];
    SKIP.contains(&exe.to_ascii_lowercase().as_str())
}

/// Thread busy share of every CPU between two samples, percent; interrupt and DPC time left out.
pub fn busy(t0: &[(i64, i64, i64)], t1: &[(i64, i64, i64)]) -> Vec<f64> {
    t0.iter()
        .zip(t1)
        .map(|((i0, a0, q0), (i1, a1, q1))| {
            let total = (a1 - a0) as f64;
            let threads = total - (i1 - i0) as f64 - (q1 - q0) as f64;
            if total <= 0.0 { 0.0 } else { (threads / total).clamp(0.0, 1.0) * 100.0 }
        })
        .collect()
}

/// Physical cores the game keeps busy: within 60% of the busiest core and at least 20% loaded
/// (per-core average of its threads).
pub fn pick_game_cores(core_load: &[(usize, f64)]) -> Vec<usize> {
    let top = core_load.iter().map(|c| c.1).fold(0.0, f64::max);
    if top < 20.0 {
        return Vec::new();
    }
    core_load.iter().filter(|c| c.1 >= (top * 0.6).max(20.0)).map(|c| c.0).collect()
}

/// Wait (up to `wait_secs`) until a game is in the foreground, then measure `secs` of play.
pub fn scan(wait_secs: u64, secs: u64, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<GameScan, String> {
    let start = Instant::now();
    let exe = loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(l("Отменено", "Cancelled").into());
        }
        if let Some(e) = foreground_exe().filter(|e| !not_a_game(e)) {
            break e;
        }
        let left = wait_secs.saturating_sub(start.elapsed().as_secs());
        if left == 0 {
            return Err(l(
                "Игра так и не появилась на экране. Запусти игру, нажми «Сканировать» и сразу переключись в неё.",
                "No game came to the foreground. Start the game, press Scan and switch to it right away.",
            )
            .into());
        }
        progress(format!("{} ({left} {})", l("Переключись в игру и играй как обычно…", "Switch to the game and play as usual…"), l("сек", "s")), 0.0);
        std::thread::sleep(Duration::from_millis(300));
    };
    // A moment for the game to get going after the switch.
    std::thread::sleep(Duration::from_secs(2));
    let t0 = cpu_times();
    let s0 = Instant::now();
    let mut away = 0u32;
    while s0.elapsed() < Duration::from_secs(secs) {
        if cancel.load(Ordering::SeqCst) {
            return Err(l("Отменено", "Cancelled").into());
        }
        if foreground_exe().as_deref() != Some(exe.as_str()) {
            away += 1;
        }
        let done = s0.elapsed().as_secs_f32() / secs as f32;
        progress(format!("{} {exe}: {}…", l("Смотрю, на каких ядрах работает", "Watching which cores run"), l("играй дальше", "keep playing")), done.min(1.0));
        std::thread::sleep(Duration::from_millis(500));
    }
    let t1 = cpu_times();
    if away > (secs as u32 * 2) / 3 {
        return Err(format!("{exe} {}", l("большую часть замера был не на экране. Повтори и не сворачивай игру.", "was not on screen for most of the scan. Repeat it without leaving the game.")));
    }
    if t0.len() != t1.len() || t0.is_empty() {
        return Err(l("Не удалось прочитать загрузку ядер.", "Could not read the per-core load.").into());
    }
    let cpu_busy = busy(&t0, &t1);
    let cores = crate::autoaffinity::topology();
    if cores.is_empty() || cores.iter().flat_map(|c| &c.logical).any(|&i| i as usize >= cpu_busy.len()) {
        return Err(l("Не удалось определить все ядра.", "Incomplete CPU topology.").into());
    }
    let mut core_load: Vec<(usize, f64)> = cores.iter()
        .map(|c| (c.index, c.logical.iter().map(|&x| cpu_busy.get(x as usize).copied().unwrap_or(0.0)).sum::<f64>() / c.logical.len().max(1) as f64))
        .collect();
    core_load.sort_by(|a, b| b.1.total_cmp(&a.1));
    let game_cores = pick_game_cores(&core_load);
    let r = GameScan { exe, core_load, game_cores };
    *LAST.lock().unwrap() = Some(r.clone());
    if let (Some(p), Ok(s)) = (path(), serde_json::to_string(&r)) {
        let _ = std::fs::write(p, s);
    }
    progress(l("Готово", "Done").into(), 1.0);
    Ok(r)
}

fn path() -> Option<std::path::PathBuf> {
    crate::autoaffinity::data_file("game-scan.json")
}

/// The last scan, also from an earlier FerroTune run.
pub fn load() -> Option<GameScan> {
    if let Some(g) = LAST.lock().unwrap().clone() {
        return Some(g);
    }
    let g: GameScan = serde_json::from_slice(&std::fs::read(path()?).ok()?).ok()?;
    let count = crate::autoaffinity::topology().len();
    if g.core_load.len() != count || g.game_cores.iter().any(|&i| i >= count) { return None; }
    *LAST.lock().unwrap() = Some(g.clone());
    Some(g)
}

impl GameScan {
    /// "cs2.exe: core 2 (CPU 4) 92%, core 3 (CPU 6) 71%".
    pub fn summary(&self) -> String {
        let topo = crate::autoaffinity::topology();
        let cpu_of = |i: usize| topo.iter().find(|c| c.index == i).map(|c| c.target()).unwrap_or(0);
        let busy: Vec<String> = self
            .game_cores
            .iter()
            .filter_map(|i| self.core_load.iter().find(|c| c.0 == *i))
            .map(|(i, load)| format!("{} {i} (CPU {}) {load:.0}%", l("ядро", "core"), cpu_of(*i)))
            .collect();
        let mut all = self.core_load.clone();
        all.sort_by_key(|c| c.0);
        let all = all.iter().map(|(i, load)| format!("{i}: {load:.0}%")).collect::<Vec<_>>().join(" · ");
        let head = if busy.is_empty() {
            format!("{}: {}", self.exe, l("игра почти не грузила процессор, ядра игры не выделяются.", "the game barely loaded the CPU, no game cores stand out."))
        } else {
            format!("{}: {} {}", self.exe, l("основная нагрузка на", "main load on"), busy.join(", "))
        };
        format!("{head}\n{} {all}", l("Все ядра (без прерываний и DPC):", "All cores (interrupts and DPC excluded):"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_cores_rule() {
        assert_eq!(pick_game_cores(&[(2, 95.0), (3, 70.0), (4, 40.0), (1, 10.0)]), vec![2, 3]);
        assert_eq!(pick_game_cores(&[(2, 15.0), (3, 10.0)]), Vec::<usize>::new());
        assert_eq!(pick_game_cores(&[(5, 50.0), (1, 31.0)]), vec![5, 1]);
    }

    #[test]
    fn reads_cpu_times() {
        let t = cpu_times();
        assert_eq!(t.len(), std::thread::available_parallelism().unwrap().get());
        assert!(t.iter().all(|(idle, total, irq)| *total >= *idle + *irq && *total > 0));
    }

    /// A busy thread pinned to CPU 4 must show up as the busiest physical core (core 2 on SMT CPUs).
    #[test]
    fn sees_a_busy_core() {
        if std::env::var("FERROTUNE_SCAN_TEST").is_err() {
            return;
        }
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
        let t0 = cpu_times();
        let h = std::thread::spawn(|| {
            unsafe { SetThreadAffinityMask(GetCurrentThread(), 1 << 4) };
            let s = Instant::now();
            let mut x = 1u64;
            while s.elapsed() < Duration::from_secs(3) {
                x = x.wrapping_mul(6364136223846793005).wrapping_add(1);
            }
            std::hint::black_box(x);
        });
        h.join().unwrap();
        let t1 = cpu_times();
        let busy = busy(&t0, &t1);
        eprintln!("busy per CPU: {:?}", busy.iter().map(|b| format!("{b:.0}")).collect::<Vec<_>>());
        let top = busy.iter().enumerate().max_by(|a, b| a.1.total_cmp(b.1)).unwrap().0;
        assert_eq!(top, 4);
    }
}
