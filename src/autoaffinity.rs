//! AutoAffinity: find the best CPU cores and give them the GPU's and the mouse's interrupts.
//!
//! 1. Every physical core runs the same short benchmark, pinned to it, in several
//!    interleaved rounds (so heat and boost drift hit every core equally). With a per-core
//!    Curve Optimizer (CoTuner) the cores really do differ.
//! 2. The latency meter measures how much DPC/ISR work each core already carries.
//! 3. Score = speed, minus a penalty for existing interrupt load. Core 0 is skipped:
//!    Windows does most of its own work there.
//! 4. Only physical cores are used: the first thread of each core (CPU 2, 4, 6...), never the
//!    SMT sibling. GPU → best core; if the second best is just as good (a tie), the GPU gets
//!    both. Each USB controller with a mouse/keyboard → its own next best core.
//!    Priority High, MSI on where supported (what the author runs by hand: GPU 4+6, USB 8 and 10).
//!
//! Applied through the interrupt engine (`irq::as_tweak`): journaled, exact undo, reboot.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::irq::{self, Device, Kind, Settings};
use crate::latency::{self, Report};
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
    pub latency: Report,
}

pub fn topology() -> Vec<Core> {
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
    let mut cores: Vec<Core> = Vec::new();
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
                let idx = cs.CoreIndex as usize;
                let sched = unsafe { cs.Anonymous2.SchedulingClass };
                match cores.iter_mut().find(|c| c.index == idx) {
                    Some(c) => c.logical.push(cs.LogicalProcessorIndex as u32),
                    None => cores.push(Core {
                        index: idx,
                        logical: vec![cs.LogicalProcessorIndex as u32],
                        sched_class: sched,
                        efficiency: cs.EfficiencyClass,
                        score: 0.0,
                        irq_load: 0.0,
                        rank: 0.0,
                    }),
                }
            }
        }
        off += item.Size as usize;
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
    let gpus: Vec<&Device> = devs.iter().filter(|d| d.kind == Kind::Gpu).collect();
    let discrete = |d: &Device| {
        let n = d.name.to_lowercase();
        n.contains("nvidia") || n.contains("radeon rx") || n.contains("arc")
    };
    gpus.iter().copied().find(|d| discrete(d)).or(gpus.first().copied()).cloned()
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
    let top = cores.iter().map(|c| c.score).fold(0.0, f64::max).max(1e-9);
    for c in &mut cores {
        // Load from the devices being moved does not count: it leaves with them.
        c.irq_load = c.logical.iter().map(|&cpu| latency.cpu_percent_without(cpu as usize, MOVED)).sum();
        // Speed differences between cores are small (1-3%), so Windows' own preferred-core
        // ranking (CPPC, from the factory per-core quality) breaks ties: +0.5% per class step.
        // Every 1% of existing DPC/ISR load costs 2%.
        c.rank = c.score / top * 100.0 + c.sched_class as f64 * 0.5 - c.irq_load * 2.0;
    }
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
    Ok(Plan { cores, gpu, mice, game, latency })
}

/// USB controller with a mouse or keyboard behind it.
pub fn is_input(d: &Device) -> bool {
    d.kind == Kind::Usb && (d.has_mouse || d.has_keyboard)
}

/// Drivers of the devices AutoAffinity moves (GPU, USB input), lower-case prefixes.
const MOVED: &[&str] = &["nvlddmkm", "amdkmdag", "atikmdag", "igdkmd", "dxgkrnl", "usbxhci", "ucx01000", "usbport", "hidclass", "hidusb", "mouclass", "kbdclass"];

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
    for (dev, cpus) in p.gpu.iter().chain(p.mice.iter()) {
        tweaks::apply(&irq::as_tweak(dev, &want(dev, cpus)), &j).map_err(|e| format!("{}: {e}", dev.name))?;
        n += 1;
    }
    Ok(n)
}

/// Undo AutoAffinity: restore the GPU's and mouse controllers' interrupt settings exactly.
pub fn undo() -> Result<usize, String> {
    let j = Journal::default();
    let devs = irq::devices();
    let mut n = 0;
    for dev in devs.iter().filter(|d| d.kind == Kind::Gpu || is_input(d)) {
        let t = irq::as_tweak(dev, &dev.settings);
        if j.has(&t.id) {
            tweaks::undo(&t, &j)?;
            n += 1;
        }
    }
    Ok(n)
}

// ───────────────────────────── precise mode ─────────────────────────────

#[derive(Clone, Debug)]
pub struct CoreBench {
    /// None = the settings the PC had before (reference run).
    pub core: Option<usize>,
    pub cpu: Option<u32>,
    /// Second core when a pair was tested (the two best single cores together).
    pub cpu2: Option<u32>,
    pub result: crate::bench::Result,
}

/// Precise search: GPU interrupts on each physical core (except core 0) in turn, device restart,
/// smoothness benchmark. The original setting is restored at the end, whatever happens.
/// Returns runs sorted best first (1% low, then 0.1% low).
pub fn precise(secs: u64, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<Vec<CoreBench>, String> {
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

/// Put the GPU's interrupts on the given cores (from the precise search). Journaled, needs a reboot.
pub fn apply_gpu(cpus: &[u32]) -> Result<(), String> {
    let gpu = pick_gpu(&irq::devices()).ok_or(l("Видеокарта не найдена", "No GPU found"))?;
    tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, cpus)), &Journal::default())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

