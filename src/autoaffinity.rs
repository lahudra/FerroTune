//! AutoAffinity: find the best CPU cores and give them the GPU's and the mouse's interrupts.
//!
//! 1. Every physical core runs the same short benchmark, pinned to it, in several
//!    interleaved rounds (so heat and boost drift hit every core equally). With a per-core
//!    Curve Optimizer (CoTuner) the cores really do differ.
//! 2. The latency meter measures how much DPC/ISR work each core already carries.
//! 3. Score = speed, minus a penalty for existing interrupt load; differences within the noise are
//!    ignored, so repeated runs agree. Core 0 is skipped:
//!    Windows does most of its own work there.
//! 4. Only physical cores are used: the first thread of each core (CPU 2, 4, 6...), never the
//!    SMT sibling. GPU → best core; if the second best is just as good (a tie), the GPU gets
//!    both. Each USB controller with a mouse/keyboard → its own next best core.
//!    Priority High, MSI on where supported (what the author runs by hand: GPU 4+6, USB 8 and 10).
//!
//! Applied through the interrupt engine (`irq::as_tweak`): journaled, exact undo, reboot.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::irq::{self, Device, Kind, Settings};
use crate::latency::{self, Report};
use crate::reserve;
use crate::sys::l;
use crate::tweaks::{self, Journal};

#[derive(Clone, Debug)]
pub struct Core {
    pub index: usize,
    /// Logical CPU numbers of this core (1 or 2).
    pub logical: Vec<u32>,
    /// Windows' preferred-core ranking (CPPC): higher = better.
    pub sched_class: u8,
    pub efficiency: u8,
    /// Benchmark result, million iterations per second.
    pub score: f64,
    /// Share of this core's time already spent in DPC + ISR, percent.
    pub irq_load: f64,
    pub rank: f64,
}

impl Core {
    /// Where interrupts go: the core's first (physical) thread, never the SMT sibling.
    pub fn target(&self) -> u32 {
        self.logical[0]
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub cores: Vec<Core>,
    pub gpu: Option<(Device, Vec<u32>)>,
    /// USB controllers with the mouse / keyboard, each on its own core when there are enough.
    pub mice: Vec<(Device, Vec<u32>)>,
    /// Cores Windows keeps for the game (its preferred cores): devices stay off them.
    pub game: Vec<usize>,
    /// The fastest core of all except core 0, the game's included: where the GPU goes when that core
    /// is reserved for it.
    pub fastest: Option<u32>,
    pub latency: Report,
}

impl Plan {
    /// The same plan with the GPU alone on the fastest core. Windows moves the game off a reserved core,
    /// so it does not matter that the game runs there now.
    pub fn reserved(&self) -> Option<Plan> {
        let best = self.fastest?;
        let mut p = self.clone();
        let (_, gpu) = p.gpu.as_mut()?;
        let left = std::mem::replace(gpu, vec![best]);
        // A controller that was to sit there takes the core the GPU gives up.
        for (_, cpus) in p.mice.iter_mut().filter(|(_, c)| c.contains(&best)) {
            *cpus = left.iter().copied().filter(|&c| c != best).take(1).collect();
            if cpus.is_empty() {
                return None;
            }
        }
        let core = p.cores.iter().find(|c| c.logical.contains(&best))?.index;
        p.game.retain(|&g| g != core);
        Some(p)
    }
}

/// One logical CPU as Windows' scheduler sees it.
pub struct CpuSet {
    pub cpu: u32,
    core: usize,
    sched: u8,
    efficiency: u8,
    /// Reserved at boot (`ReservedCpuSets`): kept free of ordinary threads.
    pub real_time: bool,
}

/// Every logical CPU of the first processor group.
pub fn cpu_sets() -> Vec<CpuSet> {
    use windows_sys::Win32::System::SystemInformation::*;
    let mut len = 0u32;
    unsafe { GetSystemCpuSetInformation(std::ptr::null_mut(), 0, &mut len, std::ptr::null_mut(), 0) };
    if len == 0 {
        return vec![];
    }
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if unsafe { GetSystemCpuSetInformation(buf.as_mut_ptr() as *mut _, len, &mut len, std::ptr::null_mut(), 0) } == 0 {
        return vec![];
    }
    let mut out = Vec::new();
    let mut off = 0usize;
    let base = buf.as_ptr() as *const u8;
    while off + 8 <= len as usize {
        let item = unsafe { &*(base.add(off) as *const SYSTEM_CPU_SET_INFORMATION) };
        if item.Size == 0 {
            break;
        }
        if item.Type == CpuSetInformation {
            let cs = unsafe { &item.Anonymous.CpuSet };
            if cs.Group == 0 {
                out.push(CpuSet {
                    cpu: cs.LogicalProcessorIndex as u32,
                    core: cs.CoreIndex as usize,
                    sched: unsafe { cs.Anonymous2.SchedulingClass },
                    efficiency: cs.EfficiencyClass,
                    // AllFlags: Parked 1, Allocated 2, AllocatedToTargetProcess 4, RealTime 8.
                    real_time: unsafe { cs.Anonymous1.AllFlags } & 8 != 0,
                });
            }
        }
        off += item.Size as usize;
    }
    out
}

pub fn topology() -> Vec<Core> {
    let mut cores: Vec<Core> = Vec::new();
    for s in cpu_sets() {
        match cores.iter_mut().find(|c| c.index == s.core) {
            Some(c) => c.logical.push(s.cpu),
            None => cores.push(Core {
                index: s.core,
                logical: vec![s.cpu],
                sched_class: s.sched,
                efficiency: s.efficiency,
                score: 0.0,
                irq_load: 0.0,
                rank: 0.0,
            }),
        }
    }
    for c in &mut cores {
        c.logical.sort();
    }
    cores.sort_by_key(|c| c.logical[0]);
    for (i, c) in cores.iter_mut().enumerate() {
        c.index = i;
    }
    cores
}

/// Integer + small-array work that lives in the core (L1/L2), so the result follows the
/// core's clock. Returns million iterations per second.
fn bench_on(cpu: u32, ms: u64) -> f64 {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
    std::thread::spawn(move || {
        unsafe {
            SetThreadAffinityMask(GetCurrentThread(), 1usize << cpu);
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        }
        std::thread::sleep(Duration::from_millis(5)); // let the scheduler move us
        let mut table = [0u32; 4096];
        let mut x: u64 = 0x9e37_79b9_7f4a_7c15 ^ cpu as u64;
        let mut iters = 0u64;
        let start = Instant::now();
        let limit = Duration::from_millis(ms);
        while start.elapsed() < limit {
            for _ in 0..20_000 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let i = (x as usize) & 4095;
                table[i] = table[i].wrapping_mul(31).wrapping_add(x as u32);
            }
            iters += 20_000;
        }
        std::hint::black_box(&table);
        iters as f64 / start.elapsed().as_secs_f64() / 1e6
    })
    .join()
    .unwrap_or(0.0)
}

/// CPUs the GPU's interrupts are already pinned to (by FerroTune or by hand), if any.
pub fn gpu_pinned() -> Option<Vec<u32>> {
    let gpu = pick_gpu(&irq::devices())?;
    let m = gpu.settings.cpus;
    (m != 0).then(|| (0..64).filter(|c| m & (1u64 << c) != 0).collect())
}

fn pick_gpu(devs: &[Device]) -> Option<Device> {
    // Equal ones: the first in the list.
    devs.iter().filter(|d| d.kind == Kind::Gpu).rev().max_by_key(|d| gpu_class(&d.name)).cloned()
}

/// Which graphics adapter games run on: higher wins. Laptops have two, and the one inside the CPU may be
/// called "Intel(R) Arc(TM) Graphics" or "AMD Radeon RX Vega 10 Graphics" too.
fn gpu_class(name: &str) -> u8 {
    let n = name.to_lowercase();
    let word = |w: &str| n.split(|c: char| !c.is_alphanumeric()).any(|x| x == w);
    if n.contains("nvidia") || n.contains("geforce") {
        4
    } else if (n.contains("radeon rx") && !n.ends_with("graphics")) || n.contains("radeon pro") {
        3
    } else if word("arc") {
        // A card has a model: A770, B580. The built-in one is "Arc Graphics" or "Arc 140V GPU".
        let card = n.split(|c: char| !c.is_alphanumeric()).any(|x| x.len() >= 4 && x.starts_with(['a', 'b']) && x[1..4].bytes().all(|c| c.is_ascii_digit()));
        if card { 3 } else { 1 }
    } else {
        u8::from(n.contains("radeon"))
    }
}

/// Speed gaps below this (percent) are measurement noise.
const SPEED_NOISE: f64 = 2.0;
/// DPC/ISR load below this (percent of a core) is background noise.
const LOAD_NOISE: f64 = 0.5;

/// Rank the measured cores. The same PC must get the same answer every time, also when the devices
/// already sit on their new cores, so only differences above the noise count.
fn rank(cores: &mut [Core], latency: &Report) {
    let top = cores.iter().map(|c| c.score).fold(0.0, f64::max).max(1e-9);
    for c in cores.iter_mut() {
        let first = c.logical[0] as usize;
        // Load from the devices being moved does not count: it leaves with them.
        c.irq_load = c.logical.iter().map(|&cpu| latency.cpu_percent_without(cpu as usize, MOVED)).sum();
        // Their interrupts also cut into the speed test on the core they sit on now: give that time back,
        // but no more than the fastest core has (the two measurements are not taken at the same moment).
        let moved = (latency.cpu_percent(first) - latency.cpu_percent_without(first, MOVED)).clamp(0.0, 20.0);
        c.score = (c.score / (1.0 - moved / 100.0)).min(top);
        let slower = ((1.0 - c.score / top) * 100.0 - SPEED_NOISE).max(0.0);
        // Equal cores: Windows' own preferred-core ranking (CPPC, the factory per-core quality)
        // decides, 0.5 per class step. Every 1% of existing DPC/ISR load above the noise costs 2.
        c.rank = 100.0 - slower + c.sched_class as f64 * 0.5 - (c.irq_load - LOAD_NOISE).max(0.0) * 2.0;
    }
}

/// Measure and decide. `progress(text, 0..1)`. Does not change anything.
pub fn plan(latency_secs: u64, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<Plan, String> {
    let mut cores = topology();
    if cores.len() < 2 {
        return Err(l("Нужно хотя бы 2 ядра.", "Needs at least 2 cores.").into());
    }
    // Interleaved rounds: every core gets measured early, middle and late.
    const ROUNDS: usize = 3;
    let total = ROUNDS * cores.len();
    let mut best = vec![0f64; cores.len()];
    for r in 0..ROUNDS {
        for (i, c) in cores.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            let done = r * cores.len() + i;
            progress(format!("{} {} ({}/{total})", l("Тест скорости ядра", "Speed test, core"), c.index, done + 1), 0.6 * done as f32 / total as f32);
            best[i] = best[i].max(bench_on(c.logical[0], 400));
        }
    }
    for (c, s) in cores.iter_mut().zip(best) {
        c.score = s;
    }
    progress(format!("{} ({latency_secs} {})…", l("Замер прерываний на ядрах", "Measuring interrupt load per core"), l("сек", "s")), 0.65);
    // Without the interrupt measurement (another tool holds the kernel trace) speed alone decides.
    let latency = match latency::measure(latency_secs, cancel) {
        Ok(r) => r,
        Err(_) if cancel.load(Ordering::SeqCst) => return Err(l("Отменено", "Cancelled").into()),
        Err(e) => {
            progress(format!("{}: {e}", l("Замер прерываний не удался, решаю только по скорости", "Interrupt measurement failed, deciding by speed only")), 0.9);
            Report::default()
        }
    };
    rank(&mut cores, &latency);
    let mut order: Vec<usize> = (0..cores.len()).filter(|&i| cores[i].index != cores[0].index).collect();
    // Hybrid Intel: only performance cores (highest efficiency class) are candidates.
    let pclass = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    order.retain(|&i| cores[i].efficiency == pclass);
    order.sort_by(|&a, &b| cores[b].rank.total_cmp(&cores[a].rank));
    let devs = irq::devices();
    // Windows runs the game's main threads on its preferred cores (highest CPPC class). Measured
    // with the precise mode: GPU interrupts on those cores cost ~1-2% 1% low and ~2-3% avg FPS,
    // so they are kept for the game when there are other cores (only when CPPC tells them apart).
    let top_class = order.iter().map(|&i| cores[i].sched_class).max().unwrap_or(0);
    let game: Vec<usize> = order.iter().copied().filter(|&i| cores[i].sched_class == top_class).collect();
    let game = if game.len() < order.len() && cores.iter().any(|c| c.sched_class != top_class) { game } else { vec![] };
    let devices_order: Vec<usize> = order.iter().copied().filter(|i| !game.contains(i)).collect();
    let n_inputs = devs.iter().filter(|d| is_input(d)).count();
    // GPU: best free core, plus the second when it is a tie (within 1 point) and the input
    // controllers still get cores of their own.
    let gpu_cores = match devices_order.as_slice() {
        [a, b, rest @ ..] if cores[*a].rank - cores[*b].rank < TIE && rest.len() >= n_inputs.max(1) => vec![*a, *b],
        [a, ..] => vec![*a],
        [] => order.first().map(|&i| vec![i]).unwrap_or_default(),
    };
    let gpu = pick_gpu(&devs).filter(|_| !gpu_cores.is_empty()).map(|d| (d, gpu_cores.iter().map(|&i| cores[i].target()).collect()));
    // Input controllers: the next cores in order, one each; share the last one if they run out.
    let free: Vec<usize> = devices_order.iter().chain(game.iter()).copied().filter(|i| !gpu_cores.contains(i)).collect();
    let mice: Vec<(Device, Vec<u32>)> = devs
        .iter()
        .filter(|d| is_input(d))
        .enumerate()
        .filter_map(|(n, d)| free.get(n).or(free.last()).or(order.last()).map(|&i| (d.clone(), vec![cores[i].target()])))
        .collect();
    progress(l("Готово", "Done").into(), 1.0);
    let game = game.iter().map(|&i| cores[i].index).collect();
    let fastest = order.first().map(|&i| cores[i].target());
    Ok(Plan { cores, gpu, mice, game, fastest, latency })
}

/// USB controller with a mouse or keyboard behind it.
pub fn is_input(d: &Device) -> bool {
    d.kind == Kind::Usb && (d.has_mouse || d.has_keyboard)
}

/// Drivers of the devices AutoAffinity moves (GPU, USB input), lower-case prefixes.
const MOVED: &[&str] = &["nvlddmkm", "amdkmdag", "atikmdag", "igdkmd", "dxgkrnl", "usbxhci", "ucx01000", "wdf01000", "usbport", "hidclass", "hidusb", "mouclass", "kbdclass"];

/// Rank points within which two cores count as equally good.
const TIE: f64 = 1.0;

fn want(dev: &Device, cpus: &[u32]) -> Settings {
    Settings {
        msi: if dev.msi_capable { Some(true) } else { dev.settings.msi },
        priority: 3, // high
        cpus: cpus.iter().fold(0u64, |m, &c| m | 1u64 << c),
    }
}

/// Apply the plan (journaled; takes effect after a reboot).
pub fn apply(p: &Plan) -> Result<usize, String> {
    let j = Journal::default();
    let mut n = 0;
    // First, so a failure below cannot leave a core reserved that the GPU no longer uses. Without the
    // checkbox nothing stays reserved, even if the GPU got the same core again.
    reserve::release()?;
    for (dev, cpus) in p.gpu.iter().chain(p.mice.iter()) {
        tweaks::apply(&irq::as_tweak(dev, &want(dev, cpus)), &j).map_err(|e| format!("{}: {e}", dev.name))?;
        n += 1;
    }
    Ok(n)
}

/// Apply `Plan::reserved` and keep the game off the GPU's core (see `reserve`).
pub fn apply_reserved(p: &Plan) -> Result<usize, String> {
    let p = p.reserved().ok_or(l("Видеокарта не найдена", "No GPU found"))?;
    let cpus = p.gpu.as_ref().map(|(_, c)| c.clone()).unwrap_or_default();
    let mask = reserve::check(&p.cores, &cpus)?; // refuse before anything is written
    let n = apply(&p)?;
    reserve::apply(mask).map_err(|e| format!("{}: {e}", l("Прерывания сохранены, а ядро зарезервировать не вышло", "Interrupts are saved, but the core could not be reserved")))?;
    Ok(n)
}

/// Undo AutoAffinity: restore the GPU's and mouse controllers' interrupt settings exactly.
pub fn undo() -> Result<usize, String> {
    let j = Journal::default();
    let devs = irq::devices();
    let mut n = 0;
    // One failure must not keep the rest from coming back.
    let mut errors = Vec::new();
    let released = reserve::release().unwrap_or_else(|e| {
        errors.push(e);
        false
    });
    for dev in devs.iter().filter(|d| d.kind == Kind::Gpu || is_input(d)) {
        let t = irq::as_tweak(dev, &dev.settings);
        if j.has(&t.id) {
            match tweaks::undo(&t, &j) {
                Ok(()) => n += 1,
                Err(e) => errors.push(format!("{}: {e}", dev.name)),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors.join(" | "));
    }
    Ok(if released { n.max(1) } else { n })
}

// ───────────────────────────── precise mode ─────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CoreBench {
    /// None = the settings the PC had before (reference run).
    pub core: Option<usize>,
    pub cpu: Option<u32>,
    /// Second core when a pair was tested (the two best single cores together).
    pub cpu2: Option<u32>,
    pub result: crate::bench::Result,
}

/// The search compares cores by FPS: one that the game may not use would spoil the comparison.
pub fn search_blocked() -> Option<&'static str> {
    if reserve::foreign() {
        return Some(l(
            "Ядра резервирует другая программа (ReservedCpuSets), сравнение будет нечестным. Убери резервацию в ней, перезагрузись и запусти подбор.",
            "Another tool reserves cores (ReservedCpuSets), so comparing them would be unfair. Undo it there, restart the PC and run the search.",
        ));
    }
    reserve::active().then(|| {
        l(
            "Сейчас одно ядро зарезервировано под видеокарту, сравнение ядер будет нечестным. Нажми «Откатить» в автоаффинити, перезагрузись и запусти подбор.",
            "One core is reserved for the GPU now, so comparing cores would be unfair. Press Undo in AutoAffinity, restart the PC and run the search.",
        )
    })
}

/// Precise search: GPU interrupts on each physical core (except core 0) in turn, device restart,
/// smoothness benchmark. The original setting is restored at the end, whatever happens.
/// Returns runs sorted best first (1% low, then 0.1% low).
pub fn precise(secs: u64, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<Vec<CoreBench>, String> {
    if let Some(why) = search_blocked() {
        return Err(why.into());
    }
    let devs = irq::devices();
    let gpu = pick_gpu(&devs).ok_or(l("Видеокарта не найдена", "No GPU found"))?;
    let cores: Vec<Core> = topology().into_iter().filter(|c| c.index != 0).collect();
    if cores.is_empty() {
        return Err(l("Нужно хотя бы 2 ядра.", "Needs at least 2 cores.").into());
    }
    let j = Journal::default();
    let original = gpu.settings.clone();
    let had_journal = j.has(&irq::as_tweak(&gpu, &original).id);
    let total = cores.len() + 2;
    let mut runs = Vec::new();

    progress(l("Замер с текущей настройкой…", "Measuring the current setting…").into(), 0.0);
    runs.push(CoreBench { core: None, cpu: None, cpu2: None, result: crate::bench::run_child(secs)? });

    let result = (|| -> Result<(), String> {
        for (n, c) in cores.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            let cpu = c.target();
            progress(format!("{} {} (CPU {cpu}): {}", l("Ядро", "Core"), c.index, l("перезапуск видеодрайвера…", "restarting the graphics driver…")), (n + 1) as f32 / total as f32);
            tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &[cpu])), &j)?;
            irq::restart_device(&gpu.instance)?;
            progress(format!("{} {} (CPU {cpu}): {}", l("Ядро", "Core"), c.index, l("бенчмарк…", "benchmark…")), (n + 1) as f32 / total as f32);
            runs.push(CoreBench { core: Some(c.index), cpu: Some(cpu), cpu2: None, result: crate::bench::run_child(secs)? });
        }
        // The two best single cores together: answers "one core or two" by measurement.
        let mut singles: Vec<&CoreBench> = runs.iter().filter(|r| r.cpu.is_some()).collect();
        singles.sort_by(|a, b| b.result.low1.total_cmp(&a.result.low1));
        if let [a, b, ..] = singles.as_slice() {
            let (c1, c2) = (a.cpu.unwrap_or(0), b.cpu.unwrap_or(0));
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            progress(format!("CPU {c1} + CPU {c2}: {}", l("перезапуск видеодрайвера…", "restarting the graphics driver…")), (total - 1) as f32 / total as f32);
            tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &[c1, c2])), &j)?;
            irq::restart_device(&gpu.instance)?;
            progress(format!("CPU {c1} + CPU {c2}: {}", l("бенчмарк…", "benchmark…")), (total - 1) as f32 / total as f32);
            let result = crate::bench::run_child(secs)?;
            runs.push(CoreBench { core: None, cpu: Some(c1), cpu2: Some(c2), result });
        }
        Ok(())
    })();

    // Always put the original setting back.
    progress(l("Возвращаю исходную настройку…", "Restoring the original setting…").into(), 0.98);
    let restore = if had_journal {
        tweaks::apply(&irq::as_tweak(&gpu, &original), &j)
    } else {
        tweaks::undo(&irq::as_tweak(&gpu, &original), &j)
    };
    let restart = irq::restart_device(&gpu.instance);
    result?;
    restore?;
    restart.map_err(|e| format!("{e}. {}", l("Перезагрузи ПК.", "Restart the PC.")))?;
    // Second reference run at the end: shows whether the PC drifted during the test.
    progress(l("Контрольный замер с исходной настройкой…", "Control run with the original setting…").into(), 0.99);
    runs.push(CoreBench { core: None, cpu: None, cpu2: None, result: crate::bench::run_child(secs)? });
    runs.sort_by(|a, b| b.result.low1.total_cmp(&a.result.low1).then(b.result.low01.total_cmp(&a.result.low01)));
    progress(l("Готово", "Done").into(), 1.0);
    Ok(runs)
}

impl CoreBench {
    /// CPUs this run put the GPU on (empty for the reference run).
    pub fn cpus(&self) -> Vec<u32> {
        self.cpu.into_iter().chain(self.cpu2).collect()
    }
    pub fn label(&self) -> String {
        match (self.cpu, self.cpu2) {
            (Some(a), Some(b)) => format!("CPU {a} + CPU {b}"),
            (Some(a), None) => format!("CPU {a}"),
            _ => String::new(),
        }
    }
}

/// Human verdict on a finished precise search (runs sorted best first).
pub fn precise_verdict(runs: &[CoreBench]) -> String {
    let refs: Vec<f64> = runs.iter().filter(|r| r.cpu.is_none()).map(|r| r.result.low1).collect();
    let best = runs.iter().find(|r| r.cpu.is_some());
    let Some(b) = best else { return String::new() };
    if refs.is_empty() {
        return String::new();
    }
    let ref_low1 = refs.iter().sum::<f64>() / refs.len() as f64;
    let drift = if refs.len() > 1 { (refs[0] - refs[1]).abs() / ref_low1 * 100.0 } else { 0.0 };
    let gain = (b.result.low1 / ref_low1 - 1.0) * 100.0;
    // Run-to-run repeatability of the benchmark is ~0.1-0.2%; three times the measured drift,
    // at least 0.5%, counts as noise.
    let noise = (drift * 3.0).max(0.5);
    let game = format!(
        "{} CPU {} ({:.0}%).",
        l("Поток игры в тесте работал в основном на", "The game thread in the test ran mostly on"),
        b.result.main_cpu,
        b.result.main_cpu_share
    );
    let drift_note = format!("{} {:.1}%.", l("Дрейф системы за время теста:", "System drift during the test:"), drift);
    let game = format!("{game} {drift_note}");
    if gain < noise {
        format!(
            "{} {:+.1}% {} {game}",
            l("Лучшее ядро против текущей настройки:", "Best core vs the current setting:"),
            gain,
            l("по 1% low, это в пределах погрешности: менять ничего не нужно.", "in 1% low, within the noise: no need to change anything.")
        )
    } else {
        format!(
            "{}: {:+.1}% {} {game}",
            b.label(),
            gain,
            l("по 1% low к текущей настройке.", "in 1% low over the current setting."),
        )
    }
}

// ───────────────────────────── full precise search ─────────────────────────────
//
// It restarts the graphics driver, which takes down any window drawn on the GPU, FerroTune's own
// included. So it runs as `ferrotune --aa-search` in a console window (drawn without the GPU), the
// main window closes meanwhile, and the result is handed over in a file.

/// %ProgramData%\FerroTune\<name> (admin-only folder).
fn data_file(name: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune");
    let _ = std::fs::create_dir_all(&dir);
    Some(dir.join(name))
}

/// What the background search hands to the window.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchOut {
    pub error: String,
    pub runs: Vec<CoreBench>,
    pub note: String,
    /// The advice is to leave the current setting. (Results saved without this field are ignored.)
    pub keep: bool,
    /// (device instance, what it is, CPUs)
    pub assign: Vec<(String, String, Vec<u32>)>,
}

pub fn search_path() -> Option<PathBuf> {
    data_file("aa-search.json")
}

pub fn save_search(out: &SearchOut) {
    if let (Some(p), Ok(s)) = (search_path(), serde_json::to_string(out)) {
        let _ = std::fs::write(p, s);
    }
}

pub fn load_search() -> Option<SearchOut> {
    serde_json::from_slice(&std::fs::read(search_path()?).ok()?).ok()
}

impl SearchOut {
    pub fn from_full(r: &FullResult) -> SearchOut {
        let mut assign = Vec::new();
        if let Some((d, c)) = &r.plan.gpu {
            assign.push((d.instance.clone(), format!("{} ({})", l("Видеокарта", "GPU"), d.name), c.clone()));
        }
        for (d, c) in &r.plan.mice {
            let what = if d.usb_children.is_empty() { d.name.clone() } else { d.usb_children.join(", ") };
            assign.push((d.instance.clone(), format!("{}: {what}", l("USB-контроллер", "USB controller")), c.clone()));
        }
        SearchOut { error: String::new(), runs: r.runs.clone(), note: r.note.clone(), keep: r.keep, assign }
    }
}

/// Apply a search result (journaled; takes effect after a reboot).
pub fn apply_assign(assign: &[(String, String, Vec<u32>)]) -> Result<usize, String> {
    let devs = irq::devices();
    let j = Journal::default();
    let mut n = 0;
    reserve::release()?;
    for (inst, what, cpus) in assign {
        let dev = devs.iter().find(|d| &d.instance == inst).ok_or_else(|| format!("{what}: {}", l("устройство не найдено", "device not found")))?;
        tweaks::apply(&irq::as_tweak(dev, &want(dev, cpus)), &j).map_err(|e| format!("{what}: {e}"))?;
        n += 1;
    }
    Ok(n)
}

pub const SEARCH_FLAG: &str = "--aa-search";

static CANCEL: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
    CANCEL.store(true, Ordering::SeqCst);
    1 // handled: the search stops at the next step and puts the GPU back
}

/// Body of `ferrotune --aa-search <secs>`: run, hand the result over, reopen the window.
pub fn run_search(secs: u64) -> i32 {
    unsafe { windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1) };
    println!("{}", l(
        "Точный подбор аффинити. Окно FerroTune закрыто, чтобы не упасть при перезапуске видеодрайвера; когда подбор закончится, оно откроется само с результатом.\nЭкран будет мигать. Остановить: Ctrl+C (исходная настройка вернётся).\n",
        "Precise affinity search. The FerroTune window is closed so a graphics driver restart cannot take it down; it reopens with the result when the search ends.\nThe screen will blink. Stop: Ctrl+C (the original setting comes back).\n",
    ));
    let game = crate::gamescan::load().map(|g| g.game_cores).unwrap_or_default();
    let mut last = String::new();
    let r = precise_full(secs, &game, &CANCEL, |t, p| {
        if t != last {
            println!("[{:>3.0}%] {t}", p * 100.0);
            last = t;
        }
    });
    let out = match &r {
        Ok(full) => SearchOut::from_full(full),
        Err(e) => SearchOut { error: e.clone(), ..Default::default() },
    };
    save_search(&out);
    match &r {
        Ok(full) => println!("\n{}\n", full.note),
        Err(e) => println!("\n{e}\n"),
    }
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--page", "10"]).spawn();
    }
    println!("{}", l("Результат открыт в FerroTune. Это окно закроется через 15 секунд.", "The result is open in FerroTune. This window closes in 15 seconds."));
    std::thread::sleep(Duration::from_secs(15));
    if r.is_ok() { 0 } else { 1 }
}

/// The GPU's setting from before a search, until the search has put it back.
#[derive(Serialize, Deserialize)]
struct Marker {
    pid: u32,
    instance: String,
    msi: Option<bool>,
    priority: u32,
    cpus: u64,
    had_journal: bool,
}

fn save_marker(m: &Marker) {
    if let (Some(p), Ok(s)) = (data_file("aa-restore.json"), serde_json::to_string(m)) {
        let _ = std::fs::write(p, s);
    }
}

fn clear_marker() {
    if let Some(p) = data_file("aa-restore.json") {
        let _ = std::fs::remove_file(p);
    }
}

fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        ok && code == 259 // STILL_ACTIVE
    }
}

/// A search that was cut off (console closed, power loss) left the GPU on a test core: put it back.
pub fn recover_interrupted() -> Option<String> {
    let p = data_file("aa-restore.json")?;
    let m: Marker = serde_json::from_slice(&std::fs::read(&p).ok()?).ok()?;
    if process_alive(m.pid) {
        return None; // still running
    }
    let devs = irq::devices();
    let gpu = devs.iter().find(|d| d.instance == m.instance)?;
    let original = Settings { msi: m.msi, priority: m.priority, cpus: m.cpus };
    let t = irq::as_tweak(gpu, &original);
    let j = Journal::default();
    if !m.had_journal && !j.has(&t.id) {
        // Cut off before the first test core: the setting was never touched.
        let _ = std::fs::remove_file(&p);
        return None;
    }
    let r = if m.had_journal { tweaks::apply(&t, &j) } else { tweaks::undo(&t, &j) };
    if r.is_ok() {
        let _ = std::fs::remove_file(&p); // otherwise the next start tries again
    }
    Some(match r {
        Ok(()) => l(
            "Прошлый подбор прервался: исходная настройка видеокарты возвращена, заработает после перезагрузки.",
            "The last search was cut off: the GPU's original setting is back, after a reboot.",
        )
        .into(),
        Err(e) => format!("{}: {e}", l("Прошлый подбор прервался, вернуть настройку не вышло", "The last search was cut off and the setting could not be restored")),
    })
}

/// Result of the full search: the plan to apply, the GPU benchmark runs (best first) and why.
pub struct FullResult {
    pub plan: Plan,
    pub runs: Vec<CoreBench>,
    pub note: String,
    /// Nothing beat the current setting by more than the noise.
    pub keep: bool,
}

/// Control runs further apart than this (percent) mean the conditions changed during the search.
const UNSTABLE: f64 = 3.0;

/// (gain of `low1` over the current setting, noise), percent. The better control run is the reference:
/// the other one can only be lower because something got in the way.
fn compare(refs: &[f64], low1: f64) -> (f64, f64) {
    let hi = refs.iter().copied().fold(0.0, f64::max).max(1e-9);
    let lo = refs.iter().copied().fold(hi, f64::min);
    ((low1 / hi - 1.0) * 100.0, ((1.0 - lo / hi) * 100.0).max(1.0))
}

/// Rank cores like `plan` does, but with more speed rounds (the precise search can afford them).
fn rank_cores(latency_secs: u64, cancel: &AtomicBool, progress: &mut impl FnMut(String, f32), share: f32) -> Result<(Vec<Core>, Report), String> {
    let mut cores = topology();
    const ROUNDS: usize = 5;
    let total = ROUNDS * cores.len();
    let mut best = vec![0f64; cores.len()];
    for r in 0..ROUNDS {
        for (i, c) in cores.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            let done = r * cores.len() + i;
            progress(format!("{} {} ({}/{total})", l("Скан ядер: скорость ядра", "Core scan: speed of core"), c.index, done + 1), share * 0.6 * done as f32 / total as f32);
            best[i] = best[i].max(bench_on(c.logical[0], 400));
        }
    }
    for (c, s) in cores.iter_mut().zip(best) {
        c.score = s;
    }
    progress(format!("{} ({latency_secs} {})…", l("Скан ядер: фоновые прерывания", "Core scan: background interrupts"), l("сек", "s")), share * 0.7);
    let latency = match latency::measure(latency_secs, cancel) {
        Ok(r) => r,
        Err(_) if cancel.load(Ordering::SeqCst) => return Err(l("Отменено", "Cancelled").into()),
        Err(_) => Report::default(),
    };
    rank(&mut cores, &latency);
    Ok((cores, latency))
}

/// Full precise search: core scan, the game's own cores kept free (from `gamescan`), the GPU benchmarked
/// on every free core and on the best pair (at most 2 cores), then one core each for the USB controllers
/// with the mouse / keyboard. The GPU's original setting is restored at the end; nothing is applied.
pub fn precise_full(secs: u64, game_cores: &[usize], cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<FullResult, String> {
    if let Some(why) = search_blocked() {
        return Err(why.into());
    }
    let devs = irq::devices();
    let gpu = pick_gpu(&devs).ok_or(l("Видеокарта не найдена", "No GPU found"))?;
    let inputs: Vec<Device> = devs.iter().filter(|d| is_input(d)).cloned().collect();
    let (cores, latency) = rank_cores(10, cancel, &mut progress, 0.2)?;
    if cores.len() < 3 {
        return Err(l("Нужно хотя бы 3 ядра.", "Needs at least 3 cores.").into());
    }
    // Candidates: physical cores except core 0 (Windows' own) and, on hybrid CPUs, only performance cores.
    let pclass = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    let mut free: Vec<usize> = (0..cores.len()).filter(|&i| cores[i].index != 0 && cores[i].efficiency == pclass).collect();
    // The game's cores stay free, unless that leaves too few for the GPU and the controllers:
    // then the least loaded game cores come back.
    let need = 1 + inputs.len();
    let mut kept_for_game: Vec<usize> = game_cores.to_vec();
    while free.iter().filter(|i| !kept_for_game.contains(&cores[**i].index)).count() < need && !kept_for_game.is_empty() {
        kept_for_game.pop();
    }
    free.retain(|i| !kept_for_game.contains(&cores[*i].index));
    free.sort_by(|&a, &b| cores[b].rank.total_cmp(&cores[a].rank));

    // GPU: every free core in turn, then the two best together.
    let j = Journal::default();
    let original = gpu.settings.clone();
    let had_journal = j.has(&irq::as_tweak(&gpu, &original).id);
    let total = free.len() + 3;
    let mut runs = Vec::new();
    progress(l("Видеокарта: замер с текущей настройкой…", "GPU: measuring the current setting…").into(), 0.25);
    runs.push(CoreBench { core: None, cpu: None, cpu2: None, result: crate::bench::run_child(secs)? });
    // If this process dies mid-test, the next FerroTune start puts the GPU back from this note.
    save_marker(&Marker { pid: std::process::id(), instance: gpu.instance.clone(), msi: original.msi, priority: original.priority, cpus: original.cpus, had_journal });
    let step = |n: usize| 0.25 + 0.7 * n as f32 / total as f32;
    let result = (|| -> Result<(), String> {
        for (n, &i) in free.iter().enumerate() {
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            let (idx, cpu) = (cores[i].index, cores[i].target());
            progress(format!("{} {idx} (CPU {cpu}): {}", l("Видеокарта на ядре", "GPU on core"), l("перезапуск видеодрайвера…", "restarting the graphics driver…")), step(n + 1));
            tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &[cpu])), &j)?;
            irq::restart_device(&gpu.instance)?;
            progress(format!("{} {idx} (CPU {cpu}): {}", l("Видеокарта на ядре", "GPU on core"), l("бенчмарк…", "benchmark…")), step(n + 1));
            runs.push(CoreBench { core: Some(idx), cpu: Some(cpu), cpu2: None, result: crate::bench::run_child(secs)? });
        }
        let mut singles: Vec<&CoreBench> = runs.iter().filter(|r| r.cpu.is_some()).collect();
        singles.sort_by(|a, b| b.result.low1.total_cmp(&a.result.low1));
        if let [a, b, ..] = singles.as_slice() {
            let (c1, c2) = (a.cpu.unwrap_or(0), b.cpu.unwrap_or(0));
            if cancel.load(Ordering::SeqCst) {
                return Err(l("Отменено", "Cancelled").into());
            }
            progress(format!("CPU {c1} + CPU {c2}: {}", l("перезапуск видеодрайвера…", "restarting the graphics driver…")), step(total - 1));
            tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &[c1, c2])), &j)?;
            irq::restart_device(&gpu.instance)?;
            progress(format!("CPU {c1} + CPU {c2}: {}", l("бенчмарк…", "benchmark…")), step(total - 1));
            let result = crate::bench::run_child(secs)?;
            runs.push(CoreBench { core: None, cpu: Some(c1), cpu2: Some(c2), result });
        }
        Ok(())
    })();
    progress(l("Возвращаю исходную настройку видеокарты…", "Restoring the GPU's original setting…").into(), 0.96);
    let restore = if had_journal { tweaks::apply(&irq::as_tweak(&gpu, &original), &j) } else { tweaks::undo(&irq::as_tweak(&gpu, &original), &j) };
    let restart = irq::restart_device(&gpu.instance);
    if restore.is_ok() {
        clear_marker();
    }
    result?;
    restore?;
    restart.map_err(|e| format!("{e}. {}", l("Перезагрузи ПК.", "Restart the PC.")))?;
    progress(l("Контрольный замер с исходной настройкой…", "Control run with the original setting…").into(), 0.98);
    runs.push(CoreBench { core: None, cpu: None, cpu2: None, result: crate::bench::run_child(secs)? });

    // A pair has to beat the best single by more than the noise seen in the control runs.
    let refs: Vec<f64> = runs.iter().filter(|r| r.cpu.is_none()).map(|r| r.result.low1).collect();
    let (_, noise) = compare(&refs, 0.0);
    let best_single = runs.iter().filter(|r| r.cpu.is_some() && r.cpu2.is_none()).max_by(|a, b| a.result.low1.total_cmp(&b.result.low1));
    let pair = runs.iter().find(|r| r.cpu2.is_some());
    let chosen = match (best_single, pair) {
        (Some(s), Some(p)) if p.result.low1 > s.result.low1 * (1.0 + noise / 100.0) => p,
        (Some(s), _) => s,
        _ => return Err(l("Замеры не получились.", "The runs failed.").into()),
    };
    let gpu_cpus = chosen.cpus();
    let (gain, _) = compare(&refs, chosen.result.low1);
    let keep = gain <= noise;

    // USB controllers with the mouse / keyboard: one core each, the best free ones not taken by the GPU.
    let rest: Vec<usize> = free.iter().copied().filter(|&i| !gpu_cpus.contains(&cores[i].target())).collect();
    let mice: Vec<(Device, Vec<u32>)> = inputs
        .iter()
        .enumerate()
        .filter_map(|(n, d)| rest.get(n).or(rest.last()).or(free.last()).map(|&i| (d.clone(), vec![cores[i].target()])))
        .collect();

    let game_txt = if kept_for_game.is_empty() {
        l("Ядра игры не заданы: сначала можно сделать скан игры.", "No game cores given: you can scan the game first.").to_string()
    } else {
        format!(
            "{} {}.",
            l("Ядра игры не трогаем:", "The game's cores are left alone:"),
            kept_for_game.iter().map(|i| format!("{} {i}", l("ядро", "core"))).collect::<Vec<_>>().join(", ")
        )
    };
    let numbers = format!(
        "{} {}: {gain:+.1}% {}, {} {noise:.1}%.",
        l("Лучший вариант для видеокарты,", "Best option for the GPU,"),
        chosen.label(),
        l("по 1% low к нынешней настройке", "in 1% low over the current setting"),
        l("погрешность", "noise")
    );
    let advice = if keep {
        l("Разница в пределах погрешности: оставь как есть.", "The difference is within the noise: leave it as it is.")
    } else {
        l("Разница больше погрешности: можно применять.", "The difference is above the noise: worth applying.")
    };
    let shaky = if noise > UNSTABLE {
        l(
            " Контрольные замеры до и после сильно разошлись: мешал прогрев или что-то в фоне. Закрой лишнее и повтори.",
            " The control runs before and after differ a lot: heat or something in the background got in the way. Close everything else and repeat.",
        )
    } else {
        ""
    };
    let note = format!("{advice} {numbers}{shaky} {game_txt}");
    runs.sort_by(|a, b| b.result.low1.total_cmp(&a.result.low1).then(b.result.low01.total_cmp(&a.result.low01)));
    progress(l("Готово", "Done").into(), 1.0);
    let game = kept_for_game;
    Ok(FullResult { plan: Plan { cores, gpu: Some((gpu, gpu_cpus)), mice, game, fastest: None, latency }, runs, note, keep })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_numbers() {
        // A real search: every core alike, the last control run 8% lower on the same setting.
        let (gain, noise) = compare(&[218.86, 200.67], 219.51);
        assert!((gain - 0.3).abs() < 0.05 && (noise - 8.3).abs() < 0.1, "{gain} {noise}");
        let (gain, noise) = compare(&[200.0, 199.8], 210.0);
        assert!(gain > noise && noise == 1.0, "{gain} {noise}");
    }

    #[test]
    fn games_run_on_the_discrete_gpu() {
        let dev = |name: &str| Device { name: name.into(), kind: Kind::Gpu, ..blank() };
        for (list, want) in [
            (vec!["Intel(R) UHD Graphics", "NVIDIA GeForce RTX 2050"], 1),
            (vec!["Intel(R) Arc(TM) Graphics", "NVIDIA GeForce RTX 5070 Laptop GPU"], 1),
            (vec!["AMD Radeon RX Vega 10 Graphics", "NVIDIA GeForce GTX 1650"], 1),
            (vec!["AMD Radeon(TM) Graphics", "AMD Radeon RX 7900 XTX"], 1),
            (vec!["Intel(R) Arc(TM) Graphics", "Intel(R) Arc(TM) A370M Graphics"], 1),
            (vec!["Intel(R) UHD Graphics 770", "Intel(R) Arc(TM) B580 Graphics"], 1),
            (vec!["Intel(R) Arc(TM) 140V GPU (16GB)", "AMD Radeon RX 9070 XT"], 1),
            (vec!["NVIDIA GeForce RTX 5060", "AMD Radeon(TM) Graphics"], 0),
            (vec!["Intel(R) UHD Graphics"], 0),
        ] {
            let devs: Vec<Device> = list.iter().map(|n| dev(n)).collect();
            assert_eq!(pick_gpu(&devs).unwrap().name, list[want]);
        }
        assert!(pick_gpu(&[]).is_none());
    }

    fn blank() -> Device {
        Device {
            instance: String::new(),
            name: String::new(),
            kind: Kind::Other,
            msi_capable: false,
            msix_capable: false,
            max_messages: 0,
            msi_active: false,
            irq_count: 0,
            usb_children: vec![],
            has_mouse: false,
            has_keyboard: false,
            settings: Settings::default(),
        }
    }

    #[test]
    fn topology_and_bench() {
        let cores = topology();
        assert!(!cores.is_empty());
        let threads = std::thread::available_parallelism().unwrap().get();
        assert_eq!(cores.iter().map(|c| c.logical.len()).sum::<usize>(), threads);
        for c in &cores {
            eprintln!("core {} cpus {:?} class {} eff {}", c.index, c.logical, c.sched_class, c.efficiency);
        }
        let s = bench_on(cores[0].logical[0], 150);
        assert!(s > 1.0, "{s}");
        let devs = irq::devices();
        eprintln!("gpu: {:?}", pick_gpu(&devs).map(|d| d.name));
        for d in devs.iter().filter(|d| is_input(d)) {
            eprintln!("mouse on: {} ({:?})", d.name, d.usb_children);
        }
    }

    /// With a reserved core the GPU takes the fastest one, and no controller is left sharing it.
    #[test]
    fn reserved_plan_takes_the_fastest_core() {
        let dev = |kind| Device {
            instance: String::new(),
            name: String::new(),
            kind,
            msi_capable: true,
            msix_capable: false,
            max_messages: 1,
            msi_active: true,
            irq_count: 1,
            usb_children: vec![],
            has_mouse: kind == Kind::Usb,
            has_keyboard: false,
            settings: Settings::default(),
        };
        let cores: Vec<Core> = (0..6).map(|i| Core { index: i as usize, logical: vec![i * 2, i * 2 + 1], sched_class: 0, efficiency: 0, score: 0.0, irq_load: 0.0, rank: 0.0 }).collect();
        let plan = |gpu: Vec<u32>, mice: Vec<u32>, fastest: u32| Plan {
            cores: cores.clone(),
            gpu: Some((dev(Kind::Gpu), gpu)),
            mice: mice.into_iter().map(|m| (dev(Kind::Usb), vec![m])).collect(),
            game: vec![2, 5],
            fastest: Some(fastest),
            latency: Report::default(),
        };
        let cpus = |p: &Plan| (p.gpu.as_ref().unwrap().1.clone(), p.mice.iter().map(|m| m.1[0]).collect::<Vec<_>>());
        // The fastest core (CPU 4) belonged to the game: it becomes the GPU's.
        let r = plan(vec![6], vec![8, 10], 4).reserved().unwrap();
        assert_eq!(cpus(&r), (vec![4], vec![8, 10]));
        assert_eq!(r.game, [5]);
        // A controller sat there: it takes the GPU's old core.
        assert_eq!(cpus(&plan(vec![6], vec![8, 4], 4).reserved().unwrap()), (vec![4], vec![8, 6]));
        // Two equal cores: the GPU keeps only the fastest.
        assert_eq!(cpus(&plan(vec![6, 8], vec![10], 6).reserved().unwrap()), (vec![6], vec![10]));
        assert!(Plan { gpu: None, ..plan(vec![6], vec![], 4) }.reserved().is_none());
    }

    /// Noise and the place where the GPU sits now must not change the ranking.
    #[test]
    fn rank_is_stable() {
        // (first CPU, class, speed, GPU load %, other load %): numbers from real runs.
        let order = |v: &[(u32, u8, f64, f64, f64)]| -> Vec<u32> {
            let mut cores: Vec<Core> = v
                .iter()
                .enumerate()
                .map(|(i, &(cpu, class, speed, _, _))| Core { index: i, logical: vec![cpu], sched_class: class, efficiency: 0, score: speed, irq_load: 0.0, rank: 0.0 })
                .collect();
            let n = v.iter().map(|x| x.0).max().unwrap() as usize + 1;
            let mut r = Report { secs: 10.0, cpus: vec![Default::default(); n], cpu_modules: vec![Default::default(); n], ..Default::default() };
            for &(cpu, _, _, gpu, other) in v {
                r.cpus[cpu as usize].dpc_ms = (gpu + other) * 100.0;
                r.cpu_modules[cpu as usize].insert("nvlddmkm.sys".into(), gpu * 100.0);
                r.cpu_modules[cpu as usize].insert("storport.sys".into(), other * 100.0);
            }
            rank(&mut cores, &r);
            cores.sort_by(|a, b| b.rank.total_cmp(&a.rank));
            cores.iter().map(|c| c.logical[0]).collect()
        };
        let on6 = order(&[(6, 3, 155.8, 2.2, 0.04), (8, 0, 158.9, 0.0, 0.0), (10, 2, 158.9, 0.0, 0.01)]);
        let on10 = order(&[(6, 3, 158.9, 0.0, 0.04), (8, 0, 158.8, 0.0, 0.0), (10, 2, 155.4, 2.4, 0.02)]);
        assert_eq!(on6, [6, 10, 8]);
        assert_eq!(on6, on10);
        // A really slower or really busy core still loses.
        assert_eq!(order(&[(2, 1, 150.0, 0.0, 0.0), (4, 1, 158.0, 0.0, 0.0)]), [4, 2]);
        assert_eq!(order(&[(2, 1, 158.0, 0.0, 3.0), (4, 1, 157.0, 0.0, 0.0)]), [4, 2]);
    }

    /// Read-only: how much the quick plan changes from run to run. `cargo test plan_repeat -- --ignored --nocapture` as administrator.
    #[test]
    #[ignore]
    fn plan_repeat() {
        for n in 0..5 {
            let p = plan(10, &AtomicBool::new(false), |_, _| {}).unwrap();
            eprintln!("run {n}: gpu {:?} usb {:?} game {:?}", p.gpu.as_ref().map(|g| &g.1), p.mice.iter().map(|m| &m.1).collect::<Vec<_>>(), p.game);
            let r = p.reserved().unwrap();
            let g = &r.gpu.as_ref().unwrap().1;
            eprintln!("  reserved: gpu {g:?} usb {:?} game {:?} mask {:?}", r.mice.iter().map(|m| &m.1).collect::<Vec<_>>(), r.game, reserve::check(&r.cores, g));
            for c in &p.cores {
                let mut m: Vec<(String, f64)> = c.logical.iter().flat_map(|&i| p.latency.cpu_modules.get(i as usize).into_iter().flatten()).map(|(k, v)| (k.clone(), *v)).collect();
                m.sort_by(|a, b| b.1.total_cmp(&a.1));
                m.truncate(5);
                eprintln!("  cpu {:>2} class {} speed {:.1} irq {:.3}% rank {:.2} {m:.1?}", c.target(), c.sched_class, c.score, c.irq_load, c.rank);
            }
        }
    }
}
