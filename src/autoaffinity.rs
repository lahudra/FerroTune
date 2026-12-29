//! AutoAffinity: give the GPU, the mouse, the keyboard and the network card the CPU cores that suit them.
//!
//! There is one set of rules and two ways to pick the GPU's core:
//! - the scan (half a minute, nothing is touched): speed of every core, the interrupt work it already carries,
//!   Windows' own ranking;
//! - the benchmark (`precise`, minutes, the screen blinks): the GPU really moves from core to core and a game-like
//!   test is measured on each (`coresearch`). What it found is remembered, and the scan uses it later.
//!
//! The rules (`decide`, `game_cores`, `place`):
//! 1. Core 0 (both its threads, CPU 0 and 1) is never used: Windows does its own work there.
//! 2. The game's cores are left alone: the chiplet games run on (the one with 3D V-Cache, if there is one), the cores
//!    the benchmark's main thread really ran on, or else the ones Windows prefers.
//! 3. Only the first thread of a core, on hybrid CPUs only performance cores. The network card may take an
//!    efficiency core: it needs little and the fast ones stay with the game.
//! 4. GPU first, then the mouse, the keyboard, and the network card last: without a core to spare it stays automatic.
//! 5. What already sits well stays: equal cores are no reason to move anything.
//! 6. The GPU's CPU is closed to programs (`reserve`) only if the user allows it and the benchmark has shown that it helps
//!    (`worth_closing`), and never on a core of the game.
//!
//! Applied through the interrupt engine (`irq::as_tweak`): journaled, exact undo, reboot.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::coresearch::{self, Sample, Variant};
use crate::irq::{self, Device, Kind, Settings};
use crate::latency::{self, Report};
use crate::reserve;
use crate::sys::l;
use crate::tweaks::{self, Journal};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Core {
    pub index: usize,
    /// Logical CPU numbers of this core (1 or 2).
    pub logical: Vec<u32>,
    /// Windows' preferred-core ranking (CPPC): higher = better.
    pub sched_class: u8,
    pub efficiency: u8,
    /// Which L3 cache it sits on (two-chiplet Ryzens have two) and how big that is, KB. 0 = none (the low-power
    /// cores of some Intel CPUs, far away from everything) or not known.
    pub l3: u8,
    pub l3_kb: u32,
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

/// What the scan came to.
#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub cores: Vec<Core>,
    /// Where the GPU's interrupts go.
    pub gpu: Vec<u32>,
    /// That core was found by the benchmark earlier.
    pub measured: bool,
    /// What the benchmark said about closing it.
    pub closed: Option<Closed>,
    /// See `SearchOut`.
    pub spare: Vec<u32>,
    pub avoid: Vec<u32>,
    pub latency: Report,
}

impl Plan {
    /// What "Apply" sets.
    pub fn assign(&self, pc: &Live) -> Assign {
        let mut out = Assign::default();
        if let Some(card) = pc.gpu.as_ref().filter(|_| !self.gpu.is_empty()) {
            out.put(card, gpu_label(card), want(card, &self.gpu));
        }
        out.seat_rest(&self.gpu, &self.spare, &self.avoid, pc);
        out
    }

    /// Where nobody is asked: a CPU that is closed for the GPU already stays closed if that has proved right.
    pub fn stays_closed(&self) -> Option<u64> {
        let &[cpu] = self.gpu.as_slice() else { return None };
        let mask = reserve::check(&self.cores, cpu).ok().filter(|_| self.closed.is_some() && reserve::follows_gpu())?;
        worth_closing(&self.cores, &self.gpu, &self.avoid, Ok(()), self.closed).0.map(|_| mask)
    }

    /// The answer in one line.
    pub fn verdict(&self, pc: &Live) -> String {
        let Some(card) = &pc.gpu else { return l("Видеокарта не найдена.", "No GPU found.").into() };
        let at = cpu_list(&self.gpu);
        if card.settings.cpus == mask(&self.gpu) {
            format!("{} {at}. {}", l("Видеокарта уже стоит хорошо:", "The GPU already sits well:"), l("Лучше ядра нет.", "No core is better."))
        } else {
            format!("{} {at}.", l("Лучшее ядро для видеокарты:", "The best core for the GPU:"))
        }
    }

    /// Why these cores.
    pub fn reason(&self) -> String {
        let mut s = String::new();
        if self.measured {
            s += l("Ядро видеокарты выбрал твой прошлый тест в 3D. ", "The GPU's core comes from your earlier 3D test. ");
        }
        s + &game_reason(&self.cores, &self.avoid)
    }
}

/// What the benchmark measured about closing the GPU's CPU to programs: how much better (percent) it ran without that
/// CPU, and how far off that may be.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Closed {
    pub cpu: u32,
    pub gain: f64,
    pub margin: f64,
}

/// Should the CPU with the GPU's interrupts be closed to programs? A closed thread is one the game does not have, so only
/// if the benchmark has shown that it pays off. The CPU, if so, and the reason either way. `possible`: `reserve::check`.
pub fn worth_closing(cores: &[Core], gpu: &[u32], game: &[u32], possible: Result<(), String>, tested: Option<Closed>) -> (Option<u32>, String) {
    let &[cpu] = gpu else {
        return (None, l("Закрывать от программ нечего: видеокарта не на одном ядре.", "Nothing to close to programs: the GPU is not on one core.").into());
    };
    let no = |why: String| (None, format!("CPU {cpu} {} {why}", l("не закрываю от программ:", "stays open to programs:")));
    if let Some(why) = closing_is_pointless(cores, cpu, game) {
        return no(why.into());
    }
    if let Err(e) = possible {
        return no(format!("{e}."));
    }
    let Some(t) = tested.filter(|t| t.cpu == cpu) else {
        return no(l("пока не проверено, станет ли лучше. Это покажет тест в 3D с этой галочкой.", "not tested yet whether it helps. The 3D test with this box ticked will show it.").into());
    };
    let num = format!("{:+.1}% ± {:.1}%", t.gain, t.margin);
    if coresearch::clear((t.gain, t.margin)) {
        (Some(cpu), format!("CPU {cpu} {} ({num}).", l("закрываю от программ: в тесте в 3D так лучше", "gets closed to programs: the 3D test ran better that way")))
    } else if coresearch::clear((-t.gain, t.margin)) {
        no(format!("{} ({num}).", l("в тесте в 3D так хуже", "the 3D test ran worse that way")))
    } else {
        no(format!("{} ({num}), {}", l("тест в 3D разницы не увидел", "the 3D test saw no difference"), l("а поток пригодится игре.", "and the game can use the thread.")))
    }
}

/// Closing this CPU cannot be right, whatever the numbers say.
fn closing_is_pointless(cores: &[Core], cpu: u32, game: &[u32]) -> Option<&'static str> {
    if game.contains(&cpu) {
        Some(l("это ядро нужно игре.", "the game needs this core."))
    } else if vcache(cores).is_some_and(|l3| cores.iter().any(|c| c.target() == cpu && c.l3 != l3)) {
        Some(l("игра живёт на другом кристалле и туда не попадает.", "the game lives on the other chiplet and does not get there."))
    } else {
        None
    }
}

/// Which cores are kept for the game, and why those.
fn game_reason(cores: &[Core], game: &[u32]) -> String {
    if game.is_empty() {
        return String::new();
    }
    let list = cpu_list(game).replace(" + ", ", ");
    let why = match chiplet(cores) {
        Some(l3) => {
            let kb = |same: bool| cores.iter().filter(|c| (c.l3 == l3) == same && c.l3_kb > 0).map(|c| c.l3_kb).max().unwrap_or(0);
            if bigger(kb(true), kb(false)) {
                l("это кристалл с большим кэшем (3D V-Cache), игры живут там", "that is the chiplet with the big cache (3D V-Cache), games live there")
            } else {
                l("это кристалл, который Windows отдаёт играм", "that is the chiplet Windows gives to games")
            }
        }
        None => l("там Windows держит главные потоки игры", "Windows keeps a game's main threads there"),
    };
    format!("{} {list}: {why}.", l("Ядра игры не трогаем,", "The game's cores are left alone,"))
}

/// CPUs whose cores are not all alike (several chiplets, performance and efficiency cores): there the benchmark can
/// see what the scan only guesses.
pub fn benchmark_helps(cores: &[Core]) -> bool {
    let free = fast_cores(cores);
    cores.iter().any(|c| c.efficiency != cores[0].efficiency) || free.iter().any(|&i| cores[i].l3 != cores[free[0]].l3)
}

/// One logical CPU as Windows' scheduler sees it.
pub struct CpuSet {
    pub cpu: u32,
    id: u32,
    core: usize,
    sched: u8,
    efficiency: u8,
    l3: u8,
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
    let len = (len as usize).min(buf.len() * 8);
    let size = std::mem::size_of::<SYSTEM_CPU_SET_INFORMATION>();
    while off + size <= len {
        let item = unsafe { base.add(off).cast::<SYSTEM_CPU_SET_INFORMATION>().read_unaligned() };
        if (item.Size as usize) < size || off + item.Size as usize > len {
            break;
        }
        if item.Type == CpuSetInformation {
            let cs = unsafe { &item.Anonymous.CpuSet };
            if cs.Group == 0 {
                out.push(CpuSet {
                    cpu: cs.LogicalProcessorIndex as u32,
                    id: cs.Id,
                    core: cs.CoreIndex as usize,
                    sched: unsafe { cs.Anonymous2.SchedulingClass },
                    efficiency: cs.EfficiencyClass,
                    l3: cs.LastLevelCacheIndex,
                    // AllFlags: Parked 1, Allocated 2, AllocatedToTargetProcess 4, RealTime 8.
                    real_time: unsafe { cs.Anonymous1.AllFlags } & 8 != 0,
                });
            }
        }
        off += item.Size as usize;
    }
    out
}

/// The L3 caches: (CPUs of the first processor group, KB).
fn l3_caches() -> Vec<(u64, u32)> {
    use windows_sys::Win32::System::SystemInformation::*;
    let mut len = 0u32;
    unsafe { GetLogicalProcessorInformationEx(RelationCache, std::ptr::null_mut(), &mut len) };
    let mut buf = vec![0u64; (len as usize).div_ceil(8)];
    if len == 0 || unsafe { GetLogicalProcessorInformationEx(RelationCache, buf.as_mut_ptr().cast(), &mut len) } == 0 {
        return vec![];
    }
    let (mut out, mut off, base) = (Vec::new(), 0usize, buf.as_ptr() as *const u8);
    let len = (len as usize).min(buf.len() * 8);
    while off + 8 <= len {
        // The records have different lengths: only the header is certain to be there.
        let item = unsafe { base.add(off) as *const SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX };
        let size = unsafe { std::ptr::addr_of!((*item).Size).read_unaligned() } as usize;
        if size < 8 || off + size > len {
            break;
        }
        if size >= 8 + std::mem::size_of::<CACHE_RELATIONSHIP>() {
            let c = unsafe { std::ptr::addr_of!((*item).Anonymous.Cache).read_unaligned() };
            let m = unsafe { c.Anonymous.GroupMask };
            if c.Level == 3 && m.Group == 0 {
                out.push((m.Mask as u64, c.CacheSize / 1024));
            }
        }
        off += size;
    }
    out
}

pub fn topology() -> Vec<Core> {
    let mut cores: Vec<Core> = Vec::new();
    let caches = l3_caches();
    for s in cpu_sets() {
        match cores.iter_mut().find(|c| c.index == s.core) {
            Some(c) => c.logical.push(s.cpu),
            None => cores.push(Core {
                index: s.core,
                logical: vec![s.cpu],
                sched_class: s.sched,
                efficiency: s.efficiency,
                l3: s.l3,
                l3_kb: caches.iter().find(|c| s.cpu < 64 && c.0 >> s.cpu & 1 == 1).map_or(0, |c| c.1),
                ..Default::default()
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
            if cpu >= usize::BITS || SetThreadAffinityMask(GetCurrentThread(), 1usize << cpu) == 0 { return 0.0; }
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

/// Speed of every core and the interrupt work it already carries, ranked. Interleaved rounds: every core gets
/// measured early, middle and late.
fn rank_cores(latency_secs: u64, cancel: &AtomicBool, progress: &mut impl FnMut(String, f32), share: f32) -> Result<(Vec<Core>, Report), String> {
    let mut cores = topology();
    if reserve::groups() != 1 || cores.len() < 2 {
        return Err(l("Для замера нужны хотя бы два ядра в одной группе процессоров.", "Measurement needs at least two cores and one processor group.").into());
    }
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
            let score = bench_on(c.logical[0], 400);
            if score <= 0.0 {
                return Err(format!("CPU {}: {}", c.logical[0], l("не удалось привязать поток", "thread affinity failed")));
            }
            best[i] = best[i].max(score);
        }
    }
    for (c, s) in cores.iter_mut().zip(best) {
        c.score = s;
    }
    progress(format!("{} ({latency_secs} {})…", l("Скан ядер: фоновые прерывания", "Core scan: background interrupts"), l("сек", "s")), share * 0.65);
    let latency = match latency::measure(latency_secs, cancel) {
        Ok(r) => r,
        Err(_) if cancel.load(Ordering::SeqCst) => return Err(l("Отменено", "Cancelled").into()),
        // Without the interrupt measurement (another tool holds the kernel trace) speed alone decides.
        Err(e) => {
            progress(format!("{}: {e}", l("Замер прерываний не удался, решаю только по скорости", "Interrupt measurement failed, deciding by speed only")), share * 0.9);
            Report::default()
        }
    };
    rank(&mut cores, &latency);
    Ok((cores, latency))
}

/// Measure and decide, the quick way. `progress(text, 0..1)`. Does not change anything.
pub fn plan(latency_secs: u64, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<Plan, String> {
    let (cores, latency) = rank_cores(latency_secs, cancel, &mut progress, 1.0)?;
    let gpu = pick_gpu(&irq::devices());
    let now = gpu.as_ref().and_then(pinned_to);
    let measured = gpu.as_ref().and_then(|g| load_best(&g.instance));
    progress(l("Готово", "Done").into(), 1.0);
    let mut p = decide(cores, now, measured.as_ref().map(|b| b.cpu), latency);
    p.closed = measured.and_then(|b| b.closed).filter(|c| p.gpu == [c.cpu]);
    Ok(p)
}

/// The decision behind the scan. `now`: the one core the GPU sits on, `measured`: the core the benchmark found best.
fn decide(cores: Vec<Core>, now: Option<u32>, measured: Option<u32>, latency: Report) -> Plan {
    let at = |v: &[usize]| -> Vec<u32> { v.iter().map(|&i| cores[i].target()).collect() };
    let mut order = fast_cores(&cores);
    order.sort_by(|&a, &b| cores[b].rank.total_cmp(&cores[a].rank));
    let mut game = game_cores(&cores, &order, &[]);
    let good: Vec<usize> = order.iter().copied().filter(|i| !game.contains(i)).collect();
    // The worst of the game's cores first, should one be needed after all.
    game.sort_by(|&a, &b| cores[a].rank.total_cmp(&cores[b].rank));
    let best = good.first().or(game.first()).copied();
    let on = |cpu: Option<u32>, among: &[usize]| cpu.and_then(|c| among.iter().copied().find(|&i| cores[i].target() == c));
    let known = on(measured, &order);
    // Equal cores are no reason to move the card.
    let stays = on(now, &good).filter(|&i| best.is_some_and(|b| cores[b].rank - cores[i].rank < TIE));
    let gpu: Vec<usize> = known.or(stays).or(best).into_iter().collect();
    let spare: Vec<usize> = good.iter().chain(&game).copied().collect();
    Plan { gpu: at(&gpu), measured: known.is_some(), closed: None, spare: at(&spare), avoid: at(&game), latency, cores }
}

/// Positions of the cores interrupts may go to: not core 0, on hybrid CPUs only performance cores.
fn fast_cores(cores: &[Core]) -> Vec<usize> {
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    (0..cores.len()).filter(|&i| !cores[i].logical.contains(&0) && cores[i].efficiency == fast).collect()
}

/// Efficiency cores that may serve the network card. The low-power ones without an L3 cache are too far away.
fn slow_cores(cores: &[Core]) -> Vec<u32> {
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    let cache = cores.iter().any(|c| c.l3_kb > 0);
    cores.iter().filter(|c| c.efficiency < fast && !c.logical.contains(&0) && (c.l3_kb > 0 || !cache)).map(Core::target).collect()
}

/// A CPU whose fast cores sit on several chiplets, with one a game fits on: that chiplet's L3 cache. The one with
/// the clearly bigger cache (3D V-Cache: Windows and AMD's driver keep games there), else the one Windows prefers.
fn chiplet(cores: &[Core]) -> Option<u8> {
    const GAME_FITS: usize = 6;
    const FOR_DEVICES: usize = 3; // GPU, mouse, keyboard
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    let mut parts: Vec<(u8, Vec<&Core>)> = Vec::new();
    for c in cores.iter().filter(|c| c.efficiency == fast) {
        match parts.iter_mut().find(|p| p.0 == c.l3) {
            Some(p) => p.1.push(c),
            None => parts.push((c.l3, vec![c])),
        }
    }
    if parts.len() < 2 {
        return None;
    }
    let kb = |p: &(u8, Vec<&Core>)| p.1[0].l3_kb;
    let (most, least) = (parts.iter().map(kb).max()?, parts.iter().map(kb).min()?);
    let class = |p: &(u8, Vec<&Core>)| p.1.iter().map(|c| c.sched_class).max().unwrap_or(0);
    // `max_by_key` takes the last of equals: reversed, so it is the first chiplet.
    let game = if bigger(most, least) { parts.iter().rev().max_by_key(|p| kb(p)) } else { parts.iter().rev().max_by_key(|p| class(p)) }?;
    let others: usize = parts.iter().filter(|p| p.0 != game.0).map(|p| p.1.iter().filter(|c| !c.logical.contains(&0)).count()).sum();
    (game.1.len() >= GAME_FITS && others >= FOR_DEVICES).then_some(game.0)
}

/// An L3 cache so much bigger that it must be 3D V-Cache.
fn bigger(most: u32, least: u32) -> bool {
    least > 0 && most * 2 >= least * 3
}

/// The chiplet with 3D V-Cache, if the game has one for itself.
fn vcache(cores: &[Core]) -> Option<u8> {
    let kb = || cores.iter().map(|c| c.l3_kb).filter(|&k| k > 0);
    chiplet(cores).filter(|_| bigger(kb().max().unwrap_or(0), kb().min().unwrap_or(0)))
}

/// For the benchmark: run where a game would. AMD's driver keeps games on the V-Cache chiplet, but it only knows games.
/// `closed`: not on this CPU either, as if it were reserved. Only this process notices, so it needs no restart; other
/// programs still go there, which a real reservation would stop too.
pub fn stay_where_games_run(closed: Option<u32>) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, SetProcessDefaultCpuSets};
    let l3 = vcache(&topology());
    if l3.is_none() && closed.is_none() {
        return Ok(());
    }
    let sets = cpu_sets();
    if closed.is_some_and(|cpu| !sets.iter().any(|s| s.cpu == cpu)) { return Err("Unknown CPU".into()); }
    let ids: Vec<u32> = sets.iter().filter(|s| l3.is_none_or(|l| s.l3 == l) && closed != Some(s.cpu)).map(|s| s.id).collect();
    if ids.is_empty() { return Err("No CPUs available".into()); }
    if unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), ids.as_ptr(), ids.len() as u32) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// The cores a game needs, out of `free` (which never holds core 0). `main`: percent of the time its main thread was
/// on each position of `cores`, empty = not measured.
fn game_cores(cores: &[Core], free: &[usize], main: &[f64]) -> Vec<usize> {
    if let Some(l3) = chiplet(cores) {
        return free.iter().copied().filter(|&i| cores[i].l3 == l3).collect();
    }
    let n = free.len();
    let least = match n {
        0 | 1 => return vec![],
        2..=4 => 1,
        _ => 2,
    };
    // Windows puts a game's main threads on the cores it ranks highest. Interrupts on those cost about 1% FPS, as
    // measured on a 7500F. Without a ranking the first ones after core 0 get them.
    let mut by_class = free.to_vec();
    by_class.sort_by_key(|&i| (std::cmp::Reverse(cores[i].sched_class), i));
    let top = by_class.iter().filter(|&&i| cores[i].sched_class == cores[by_class[0]].sched_class).count();
    let seen = pick_busy(&free.iter().map(|&i| (i, main.get(i).copied().unwrap_or(0.0))).collect::<Vec<_>>());
    let count = if !seen.is_empty() {
        least.max(seen.len())
    } else if top < n {
        least.max(top)
    } else {
        least
    };
    let rest: Vec<usize> = by_class.into_iter().filter(|i| !seen.contains(i)).collect();
    // The GPU, the mouse and the keyboard should find a core each.
    seen.into_iter().chain(rest).take(count.min(n.saturating_sub(3).max(1))).collect()
}

/// The cores that clearly carry the main thread, most first: at least 30% of what the busiest one has.
fn pick_busy(share: &[(usize, f64)]) -> Vec<usize> {
    let top = share.iter().map(|c| c.1).fold(0.0, f64::max);
    let mut v: Vec<(usize, f64)> = share.iter().copied().filter(|c| top >= 10.0 && c.1 >= top * 0.3).collect();
    v.sort_by(|a, b| b.1.total_cmp(&a.1));
    v.into_iter().map(|c| c.0).collect()
}

/// USB controllers with a mouse or keyboard, the mouse first: it gets the better core.
fn inputs(devs: &[Device]) -> Vec<Device> {
    let mut v: Vec<Device> = devs.iter().filter(|d| is_input(d)).cloned().collect();
    v.sort_by_key(|d| !d.has_mouse);
    v
}

/// The one CPU this device's interrupts are pinned to now.
fn pinned_to(d: &Device) -> Option<u32> {
    (d.settings.cpus.count_ones() == 1).then(|| d.settings.cpus.trailing_zeros())
}

/// Cores that must stay without any device, core 0 not counted, or the network card gets none.
const LEFT_FOR_GAME: usize = 2;

/// What there is to choose from, besides the GPU's cores.
#[derive(Clone, Copy, Default)]
struct Room<'a> {
    /// Every core devices may use, best first.
    order: &'a [u32],
    /// Those of them the game needs or that are clearly slower.
    avoid: &'a [u32],
    /// How many full-speed cores there are besides core 0.
    fast: usize,
    /// Efficiency cores the network card may take.
    slow: &'a [u32],
}

/// Cores for the controllers and, last of all, for the network card, around the GPU's. Returns one core per
/// controller and the card's; None = leave it to Windows.
///
/// `now`: where each controller sits (None = not on one core), `net`: the same for the card, None = there is none.
///
/// A device that already sits well stays: equal cores are no reason to move it. When the good cores run out,
/// controllers share one rather than disturb the game, and the card gets nothing.
fn place(gpu: &[u32], now: &[Option<u32>], net: Option<Option<u32>>, room: Room) -> (Vec<Option<u32>>, Option<u32>) {
    let free = |c: &&u32| !gpu.contains(c);
    let good: Vec<u32> = room.order.iter().filter(free).filter(|c| !room.avoid.contains(c)).copied().collect();
    let mut taken: Vec<u32> = Vec::new();
    let mut seats: Vec<Option<u32>> = now
        .iter()
        .map(|n| {
            let c = n.filter(|c| good.contains(c) && !taken.contains(c))?;
            taken.push(c);
            Some(c)
        })
        .collect();
    for s in seats.iter_mut().filter(|s| s.is_none()) {
        *s = good.iter().find(|c| !taken.contains(c)).or(taken.last()).or(room.order.iter().find(free)).or(gpu.last()).copied();
        taken.extend(s.filter(|c| !taken.contains(c)));
    }
    let mut rest: Vec<u32> = good.into_iter().filter(|c| !taken.contains(c)).collect();
    if room.fast < gpu.len() + taken.iter().filter(free).count() + 1 + LEFT_FOR_GAME {
        rest.clear();
    }
    // An efficiency core is enough for the card; the last one is the one Windows uses least.
    let card = net.and_then(|n| n.filter(|c| rest.contains(c) || room.slow.contains(c)).or(room.slow.last().copied()).or(rest.first().copied()));
    (seats, card)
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
        cpus: mask(cpus),
    }
}

/// Undo AutoAffinity: restore the interrupt settings of the GPU, the mouse controllers and a pinned network card.
pub fn undo() -> Result<usize, String> {
    let j = Journal::default();
    let devs = irq::devices();
    let mut n = 0;
    // One failure must not keep the rest from coming back.
    let mut errors = Vec::new();
    let seats = applied();
    let released = tweaks::undo_affinity(&reserve::tweak(), &j, reserve::follows_gpu() && !seats.is_empty()).unwrap_or_else(|e| {
        errors.push(e);
        false
    });
    for dev in devs.iter().filter(|d| matches!(d.kind, Kind::Gpu | Kind::Net | Kind::Usb)) {
        let legacy = seats.iter().any(|k| k.ours && k.seat.instance == dev.instance);
        let t = irq::as_tweak(dev, &dev.settings);
        match tweaks::undo_affinity(&t, &j, legacy) {
            Ok(changed) => n += usize::from(changed),
            Err(e) => errors.push(format!("{}: {e}", dev.name)),
        }
    }
    if !errors.is_empty() {
        return Err(errors.join(" | "));
    }
    save_applied(&[]);
    Ok(if released { n.max(1) } else { n })
}

/// The search compares cores by FPS: one that the game may not use would spoil the comparison.
pub fn search_blocked() -> Option<&'static str> {
    if reserve::foreign() {
        return Some(l(
            "Ядра резервирует другая программа (ReservedCpuSets), сравнение будет нечестным. Убери резервацию в ней, перезагрузись и запусти подбор.",
            "Another tool reserves cores (ReservedCpuSets), so comparing them would be unfair. Undo it there, restart the PC and run the search.",
        ));
    }
    if reserve::leaving() {
        return Some(l("Ядра откроются для программ после перезагрузки. Перезагрузись и запусти подбор.", "The cores open to programs after a restart. Restart the PC and run the search."));
    }
    reserve::active().then(|| {
        l(
            "Часть ядер сейчас закрыта от программ, сравнение будет нечестным. Открой их на вкладке «Резервация ядер», перезагрузись и запусти подбор.",
            "Some cores are closed to programs now, so comparing them would be unfair. Open them on the Reserved cores page, restart the PC and run the search.",
        )
    })
}

// ───────────────────────────── precise search ─────────────────────────────
//
// It restarts the graphics driver, which takes down any window drawn on the GPU, FerroTune's own
// included. So it runs as `ferrotune --aa-search` in a console window (drawn without the GPU), the
// main window closes meanwhile, and the result is handed over in a file.

/// %ProgramData%\FerroTune\<name> (admin-only folder).
pub fn data_file(name: &str) -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune");
    crate::sys::safe_path(dir.parent()?).ok()?;
    if !dir.try_exists().ok()? && crate::sys::is_elevated() { std::fs::create_dir(&dir).ok()?; }
    crate::sys::safe_path(&dir).ok()?;
    let path = dir.join(name);
    if path.try_exists().ok()? { crate::sys::safe_path(&path).ok()?; }
    Some(path)
}

/// One tested setting for the GPU, ready to show.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Row {
    /// Empty = Windows decides (only possible for the current setting).
    pub cpus: Vec<u32>,
    pub current: bool,
    pub avg_fps: f64,
    pub low1_fps: f64,
    /// GPU response, µs: typical and the worst 1%. 0 = not measured.
    pub resp_us: f64,
    pub resp99_us: f64,
    pub longest_us: f64,
    /// Score against the current setting, percent, and how far off it may be.
    pub gain: f64,
    pub margin: f64,
    pub runs: usize,
    /// Where the interrupts really ran, percent per CPU.
    pub split: Vec<(u32, f64)>,
}

impl Row {
    /// The driver put the interrupts somewhere else: applying this would not do what it says.
    pub fn ignored(&self) -> bool {
        !coresearch::obeyed(&self.cpus, &self.split)
    }
}

/// What the background search hands to the window.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchOut {
    pub error: String,
    pub note: String,
    /// Best first.
    pub rows: Vec<Row>,
    /// The recommended row.
    pub pick: usize,
    /// (device instance, what it is)
    pub gpu: (String, String),
    /// Cores the controllers and the network card may take, best first.
    pub spare: Vec<u32>,
    /// Those of them the game needs, or that came out clearly slower: only when nothing else is left.
    /// None in a result of an older version.
    #[serde(default)]
    pub avoid: Option<Vec<u32>>,
    /// Every core as the scan before the benchmark saw it.
    #[serde(default)]
    pub cores: Vec<Core>,
    /// The user allowed to close the GPU's CPU to programs, and what the benchmark said about it.
    #[serde(default)]
    pub try_close: bool,
    #[serde(default)]
    pub closed: Option<Closed>,
}

/// One device and the setting it gets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seat {
    pub instance: String,
    pub what: String,
    pub set: Settings,
}

impl Seat {
    /// "USB controller: Gaming Mouse → CPU 8"
    pub fn line(&self) -> String {
        let cpus = cpus_of(self.set.cpus);
        format!("{} → {}", self.what, if cpus.is_empty() { l("на авто, решает Windows", "automatic, Windows decides").into() } else { cpu_list(&cpus) })
    }
}

#[derive(Clone, Debug, Default)]
pub struct Assign {
    pub set: Vec<Seat>,
    /// Devices that are where they should be already.
    pub keep: Vec<Seat>,
    /// What stays as it is, and why: one line each.
    pub stay: Vec<String>,
}

impl Assign {
    fn put(&mut self, dev: &Device, what: String, set: Settings) {
        let seat = Seat { instance: dev.instance.clone(), what, set };
        if seat.set == dev.settings {
            self.stay.push(format!("{}: {} {}", seat.what, l("уже на", "already on"), cpu_list(&cpus_of(seat.set.cpus))));
            self.keep.push(seat);
        } else {
            self.set.push(seat);
        }
    }

    fn leave(&mut self, what: String, cpus: u64) {
        let at = if cpus == 0 { l("решает Windows", "Windows decides").into() } else { cpu_list(&cpus_of(cpus)) };
        self.stay.push(format!("{what}: {} ({at})", l("остаётся как сейчас", "stays as it is")));
    }

    /// The controllers with the mouse and keyboard, then the network card if a core is left for it.
    fn seat_rest(&mut self, gpu: &[u32], spare: &[u32], avoid: &[u32], pc: &Live) {
        let now: Vec<Option<u32>> = pc.inputs.iter().map(pinned_to).collect();
        let card = pc.net.as_ref().filter(|_| pc.net_fits).map(pinned_to);
        let (seats, net) = place(gpu, &now, card, Room { order: spare, avoid, fast: pc.fast, slow: &pc.slow });
        let mut busy = gpu.to_vec();
        for (d, seat) in pc.inputs.iter().zip(seats) {
            if let Some(c) = seat {
                busy.push(c);
                self.put(d, usb_label(d), want(d, &[c]));
            }
        }
        let Some(d) = &pc.net else { return };
        let what = format!("{} ({})", l("Сетевая карта", "Network card"), d.name);
        match net {
            Some(c) => {
                // Its priority is not raised: the GPU and the mouse come first.
                let set = Settings { priority: d.settings.priority, ..want(d, &[c]) };
                if set == d.settings && !pc.net_queues {
                    // Pinned, but its receive queues still work elsewhere.
                    self.set.push(Seat { instance: d.instance.clone(), what, set });
                } else {
                    self.put(d, what, set);
                }
            }
            // Pinned to a core that belongs to the game or to one of the others: back to automatic. On core 0, or a card
            // that needs several cores, it stays as the user wants it.
            None if d.settings.cpus & mask(&busy) != 0 || pc.net_fits && d.settings.cpus & !pc.zero != 0 => self.put(d, what, Settings { cpus: 0, ..d.settings.clone() }),
            None if d.settings.cpus != 0 => self.leave(what, d.settings.cpus),
            None if !pc.net_fits => self.stay.push(format!("{what}: {}", l("на авто, на такой скорости ей нужно несколько ядер", "automatic, at its speed it needs several cores"))),
            None => self.stay.push(format!("{what}: {}", l("на авто, лишнего ядра для неё нет", "automatic, there is no core to spare for it"))),
        }
    }
}

/// The PC as it is now.
#[derive(Default)]
pub struct Live {
    pub gpu: Option<Device>,
    pub inputs: Vec<Device>,
    /// The network card in use.
    pub net: Option<Device>,
    /// One core is enough for its speed.
    net_fits: bool,
    /// Its receive queues are where its interrupts are.
    net_queues: bool,
    /// Full-speed cores besides core 0.
    fast: usize,
    /// Efficiency cores for the network card.
    slow: Vec<u32>,
    /// The cores a game usually needs, for a result that does not say.
    pub game: Vec<u32>,
    /// The threads of core 0.
    zero: u64,
    /// The second (logical) threads of all cores. No device is ever put there.
    logical: u64,
}

impl Live {
    pub fn read() -> Live {
        let (devs, cores) = (irq::devices(), topology());
        let free = fast_cores(&cores);
        let card = crate::nic::in_use();
        let net = card.as_ref().and_then(|c| devs.iter().find(|d| d.kind == Kind::Net && d.instance == c.0)).cloned();
        Live {
            gpu: pick_gpu(&devs),
            inputs: inputs(&devs),
            net_fits: card.is_some_and(|c| c.1),
            net_queues: net.as_ref().is_none_or(|d| crate::nic::rss_follows(&d.instance, d.settings.cpus)),
            net,
            fast: free.len(),
            slow: slow_cores(&cores),
            game: game_cores(&cores, &free, &[]).into_iter().map(|i| cores[i].target()).collect(),
            zero: cores.iter().find(|c| c.logical.contains(&0)).map_or(0, |c| mask(&c.logical)),
            logical: cores.iter().fold(0, |m, c| m | mask(&c.logical[1..])),
        }
    }

    /// Every device AutoAffinity looks after.
    pub fn all(&self) -> impl Iterator<Item = &Device> {
        self.gpu.iter().chain(&self.inputs).chain(&self.net)
    }
}

pub fn cpus_of(mask: u64) -> Vec<u32> {
    (0..64).filter(|c| mask >> c & 1 == 1).collect()
}

/// The first two things on a controller (the mouse and keyboard come first) and how many more there are.
pub fn usb_names(d: &Device) -> String {
    match d.usb_children.len() {
        0 => d.name.clone(),
        1 | 2 => d.usb_children.join(", "),
        n => format!("{} +{}", d.usb_children[..2].join(", "), n - 2),
    }
}

fn usb_label(d: &Device) -> String {
    format!("USB ({})", usb_names(d))
}

fn gpu_label(d: &Device) -> String {
    format!("{} ({})", l("Видеокарта", "GPU"), d.name)
}

impl SearchOut {
    fn compatible(&self, now: &[Core]) -> bool {
        let valid = |cpu: &u32| *cpu < 64 && now.iter().any(|c| c.logical.contains(cpu));
        self.pick < self.rows.len() && !now.is_empty()
            && (self.cores.is_empty() || self.cores.iter().map(|c| (&c.logical, c.efficiency)).eq(now.iter().map(|c| (&c.logical, c.efficiency))))
            && self.spare.iter().chain(self.rows.iter().flat_map(|r| &r.cpus)).all(valid)
            && self.closed.is_none_or(|c| valid(&c.cpu))
    }

    /// What "Apply" sets for a row: the GPU, the controllers with the mouse and keyboard, then the network card if a
    /// core is left for it. With the current setting the GPU stays and the others still get good cores. Nothing
    /// for a setting the driver ignores.
    pub fn assign(&self, row: usize, pc: &Live) -> Assign {
        let mut out = Assign::default();
        let Some(r) = self.rows.get(row).filter(|r| r.current || !r.ignored()) else { return out };
        // Another card since the search: its numbers say nothing about this one.
        let Some(card) = pc.gpu.as_ref().filter(|g| g.instance == self.gpu.0) else { return out };
        // Never on the second thread of a core, even if it was there during the search: the first one of the same core.
        let cpus: Vec<u32> = r.cpus.iter().map(|&c| if c < 64 && pc.logical >> c & 1 == 1 { first_thread(pc.logical, c) } else { c }).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
        // "As it is now" was the setting during the search. A new driver may have wiped it since: then it is set again.
        let gpu = if r.current && (cpus.is_empty() || card.settings.cpus == mask(&cpus)) {
            out.leave(self.gpu.1.clone(), card.settings.cpus);
            out.keep.push(Seat { instance: card.instance.clone(), what: self.gpu.1.clone(), set: card.settings.clone() });
            cpus_of(card.settings.cpus)
        } else {
            out.put(card, self.gpu.1.clone(), want(card, &cpus));
            cpus
        };
        out.seat_rest(&gpu, &self.spare, self.avoid.as_ref().unwrap_or(&pc.game), pc);
        out
    }
}

/// The first thread of the core whose second one is `cpu`: the threads of a core are neighbours.
fn first_thread(logical: u64, cpu: u32) -> u32 {
    (0..cpu).rev().find(|&c| logical >> c & 1 == 0).unwrap_or(cpu)
}

fn mask(cpus: &[u32]) -> u64 {
    cpus.iter().fold(0, |m, &c| m | 1u64 << c)
}

pub fn search_path() -> Option<PathBuf> {
    data_file("aa-search.json")
}

pub fn save_search(out: &SearchOut) {
    if let (Some(p), Ok(s)) = (search_path(), serde_json::to_string(out)) {
        let _ = std::fs::write(p, s);
    }
}

/// None also for a file from an older version.
pub fn load_search() -> Option<SearchOut> {
    let out: SearchOut = serde_json::from_slice(&std::fs::read(search_path()?).ok()?).ok()?;
    if out.error.is_empty() && !out.compatible(&topology()) { return None; }
    Some(out)
}

/// Apply (journaled; takes effect after a reboot). `alone`: CPUs kept free of programs (`reserve::check`); without it
/// nothing stays reserved.
pub fn apply(a: &Assign, alone: Option<u64>) -> Result<usize, String> {
    let mut steps = device_steps(&a.set, &a.keep)?;
    let j = Journal::default();
    if let Some(m) = alone {
        steps.push(reserve::validated(m)?);
    } else if j.checked_has(reserve::ID)? && reserve::current().is_some() {
        let mut release = reserve::tweak();
        let op = &mut release.reg[0];
        op.value = j.before(reserve::ID, &op.path, &op.name).ok_or("Missing original CPU reservation")?;
        steps.push(release);
    }
    tweaks::apply_batch(&steps, tweaks::Batch::Auto, &j)?;
    remember(a);
    Ok(a.set.len())
}

fn device_steps(set: &[Seat], keep: &[Seat]) -> Result<Vec<tweaks::Tweak>, String> {
    let devs = irq::devices();
    let allowed = cpu_sets().iter().filter(|c| c.cpu < 64).fold(0u64, |bits, c| bits | 1u64 << c.cpu);
    let stale = || l("Состав устройств или ядер изменился. Повтори подбор.", "Device or CPU layout changed. Repeat the search.").to_string();
    if set.is_empty() && keep.is_empty() || reserve::groups() != 1 || allowed == 0 { return Err(stale()); }
    let mut steps = Vec::new();
    for (i, s) in set.iter().chain(keep).enumerate() {
        let d = devs.iter().find(|d| d.instance == s.instance).ok_or_else(stale)?;
        if !matches!(d.kind, Kind::Gpu | Kind::Net) && !is_input(d)
            || s.set.cpus & !allowed != 0 || s.set.priority > 3
            || s.set.msi == Some(true) && !d.msi_capable && d.settings.msi != Some(true)
            || i >= set.len() && d.settings != s.set { return Err(stale()); }
        if i < set.len() { steps.push(irq::as_tweak(d, &s.set)); }
    }
    Ok(steps)
}

/// A device and the setting it should have.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Kept {
    seat: Seat,
    /// Set by FerroTune: without a journal entry somebody pressed Undo.
    ours: bool,
}

/// Remember where everything belongs, to notice when something else changes it: a new graphics driver usually does.
pub fn remember(a: &Assign) {
    let j = Journal::default();
    let seats = a.set.iter().chain(&a.keep).filter(|s| s.set.cpus != 0);
    save_applied(&seats.map(|s| Kept { seat: s.clone(), ours: j.has(&format!("irq:{}", s.instance)) }).collect::<Vec<_>>());
}

fn save_applied(seats: &[Kept]) {
    let Some(p) = data_file("aa-applied.json") else { return };
    if seats.is_empty() {
        let _ = std::fs::remove_file(p);
    } else if let Some(s) = serde_json::to_string(seats).ok().filter(|_| seats != applied()) {
        let _ = std::fs::write(p, s); // its date says when the settings were made
    }
}

fn applied() -> Vec<Kept> {
    data_file("aa-applied.json").and_then(|p| serde_json::from_slice(&std::fs::read(p).ok()?).ok()).unwrap_or_default()
}

/// The user set these devices on the Interrupts page: that is how they should be from now on.
pub fn changed_by_hand(instances: &[String]) {
    let old = applied();
    if !old.iter().any(|k| instances.contains(&k.seat.instance)) {
        return;
    }
    let devs = irq::devices();
    let mut seats = old;
    for k in &mut seats {
        if let Some(d) = devs.iter().find(|d| d.instance == k.seat.instance && instances.contains(&d.instance)) {
            (k.seat.set, k.ours) = (d.settings.clone(), true);
        }
    }
    seats.retain(|k| k.seat.set.cpus != 0);
    save_applied(&seats);
}

/// Devices in this PC that lost the core they were given, though nobody pressed Undo.
fn lost_of(applied: &[Kept], devs: &[Device], journaled: impl Fn(&str) -> bool) -> Vec<Seat> {
    let moved = |k: &&Kept| devs.iter().any(|d| d.instance == k.seat.instance && d.settings.cpus != k.seat.set.cpus);
    applied.iter().filter(moved).filter(|k| !k.ours || journaled(&k.seat.instance)).map(|k| k.seat.clone()).collect()
}

pub fn lost() -> Vec<Seat> {
    let a = applied();
    if a.is_empty() {
        return vec![];
    }
    let j = Journal::default();
    lost_of(&a, &irq::devices(), |i| j.has(&format!("irq:{i}")))
}

/// The change is fine as it is: say no more about it.
pub fn accept_lost() {
    let lost = lost();
    let mut seats = applied();
    seats.retain(|k| !lost.contains(&k.seat));
    save_applied(&seats);
}

/// Put the lost ones back.
pub fn restore_lost() -> Result<usize, String> {
    let lost = lost();
    if lost.is_empty() { return Ok(0); }
    tweaks::apply_batch(&device_steps(&lost, &[])?, tweaks::Batch::Repair, &Journal::default())?;
    Ok(lost.len())
}

/// How a device's setting is doing right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Health {
    /// Nothing is set: Windows decides.
    Auto,
    /// Windows uses the core that is set.
    Works,
    /// Set after the last start of the PC.
    Waiting,
    /// Set, but Windows does not say whether it uses the core.
    Unknown,
    /// Set before the last start, and Windows still uses other cores.
    Refused,
    /// Was set and is gone.
    Lost,
}

/// `since_boot`: the settings were written after the last start.
fn health(d: &Device, lost: bool, since_boot: bool) -> Health {
    match (d.settings.cpus, d.live_cpus) {
        _ if lost => Health::Lost,
        (0, _) => Health::Auto,
        (set, live) if live != 0 && live & !set == 0 => Health::Works,
        _ if since_boot => Health::Waiting,
        (_, 0) => Health::Unknown,
        _ => Health::Refused,
    }
}

/// A device AutoAffinity looks after, as it is now.
pub struct Now {
    pub dev: Device,
    pub health: Health,
}

/// The GPU, the controllers with the mouse and keyboard, the network card.
pub fn now(pc: &Live) -> Vec<Now> {
    let (devs, j): (Vec<Device>, _) = (pc.all().cloned().collect(), Journal::default());
    let lost = lost_of(&applied(), &devs, |i| j.has(&format!("irq:{i}")));
    // Windows' "shut down" with Fast Startup does not count as a start, and the tick counter knows it.
    let up = Duration::from_millis(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() });
    let written = data_file("aa-applied.json").and_then(|p| std::fs::metadata(p).ok()?.modified().ok()?.elapsed().ok());
    let since_boot = written.is_none_or(|age| age < up);
    devs.into_iter().map(|d| Now { health: health(&d, lost.iter().any(|s| s.instance == d.instance), since_boot), dev: d }).collect()
}

/// A mouse that shares its USB controller, while the PC has one with nothing on it.
pub fn usb_tip(devs: &[Device]) -> Option<String> {
    let d = devs.iter().find(|d| d.has_mouse && d.usb_children.len() > 1)?;
    devs.iter().any(|x| x.kind == Kind::Usb && x.usb_children.is_empty() && x.instance != d.instance).then(|| {
        format!(
            "{}: {}. {}",
            l("Мышь делит USB-контроллер с соседями", "The mouse shares its USB controller"),
            d.usb_children[1..].join(", "),
            l("Есть свободный контроллер: переставь мышь в другой порт на задней панели и посмотри, останется ли она здесь одна.", "There is a free one: move the mouse to another port on the back of the PC and see whether it is alone here.")
        )
    })
}

/// The core the benchmark found best for this graphics card in this PC.
#[derive(Serialize, Deserialize)]
struct Best {
    processor: String,
    gpu: String,
    cpu: u32,
    /// What it said about closing that core to programs.
    #[serde(default)]
    closed: Option<Closed>,
}

fn processor() -> String {
    let name = crate::reg::read_string(crate::reg::Hive::Hklm, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").unwrap_or_default();
    format!("{} / {}", name.trim(), cpu_sets().len()) // hyper-threading switched off in the BIOS renumbers the CPUs
}

/// Remember the winner for the scans to come.
pub fn save_best(out: &SearchOut) {
    let (Some(p), Some(r)) = (data_file("aa-best.json"), out.rows.get(out.pick)) else { return };
    if let ([cpu], false) = (r.cpus.as_slice(), r.ignored()) {
        // Not asked this time: an earlier answer about the same core still holds.
        let closed = out.closed.or(load_best(&out.gpu.0).and_then(|b| b.closed)).filter(|c| c.cpu == *cpu);
        if let Ok(s) = serde_json::to_string(&Best { processor: processor(), gpu: out.gpu.0.clone(), cpu: *cpu, closed }) {
            let _ = std::fs::write(p, s);
        }
    } else {
        let _ = std::fs::remove_file(p);
    }
}

fn load_best(gpu: &str) -> Option<Best> {
    let b: Best = serde_json::from_slice(&std::fs::read(data_file("aa-best.json")?).ok()?).ok()?;
    (b.gpu == gpu && b.processor == processor()).then_some(b)
}

pub const SEARCH_FLAG: &str = "--aa-search";

/// (seconds of frames per run, most rounds, difference that does not matter in percent): quick, precise, as precise as
/// it gets. The last one also asks about half a percent.
const MODES: [(u64, usize, f64); 3] = [(10, 3, 1.0), (12, 6, 1.0), (15, 10, coresearch::WORTH)];
/// Seconds of a run besides the frames: driver restart, start, warm-up, GPU response test.
const RUN_EXTRA: u64 = 17;
/// More cores than this would take too long; the core scan picks them.
const MAX_SINGLES: usize = 6;

/// About how many minutes each mode takes at most on this PC. `try_close`: with the closed thread measured as well.
pub fn search_minutes(game_cores: &[usize], try_close: bool) -> [u64; 3] {
    let inputs = irq::devices().iter().filter(|d| is_input(d)).count();
    let singles = free_cores(&topology(), game_cores, inputs).0.len().clamp(1, MAX_SINGLES);
    let all = 1 + singles + [0, 0, 1, 3][singles.min(3)];
    let closed = |rounds| if try_close { coresearch::versus_runs(rounds) } else { 0 };
    MODES.map(|(secs, rounds, _)| ((all * 2 + all.min(5) * (rounds - 2) + closed(rounds)) as u64 * (secs + RUN_EXTRA) + 30).div_ceil(60))
}

static CANCEL: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn on_ctrl(_: u32) -> i32 {
    CANCEL.store(true, Ordering::SeqCst);
    1 // handled: the search stops at the next step and puts the GPU back
}

/// After the mode: leave out the cores the game scan found.
pub const SKIP_GAME_FLAG: &str = "--skip-game-cores";
/// And measure whether it helps to close the GPU's CPU to programs.
pub const TRY_CLOSE_FLAG: &str = "--try-close";

/// Body of `ferrotune --aa-search <mode> [--skip-game-cores] [--try-close]`: run, hand the result over, reopen the window.
pub fn run_search(mode: usize, skip_game: bool, try_close: bool) -> i32 {
    unsafe {
        use windows_sys::Win32::System::Power::*;
        windows_sys::Win32::System::Console::SetConsoleCtrlHandler(Some(on_ctrl), 1);
        // Nobody touches the mouse for a while: a screen that goes to sleep would change the results.
        SetThreadExecutionState(ES_CONTINUOUS | ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED);
    }
    println!("{}", l(
        "Точный подбор аффинити. Окно FerroTune закрыто, чтобы не упасть при перезапуске видеодрайвера; когда подбор закончится, оно откроется само с результатом.\nЭкран будет мигать. Не трогай мышь и клавиатуру: это мешает замеру. Остановить: Ctrl+C здесь или Esc во время теста (исходная настройка вернётся).\n",
        "Precise affinity search. The FerroTune window is closed so a graphics driver restart cannot take it down; it reopens with the result when the search ends.\nThe screen will blink. Leave the mouse and keyboard alone: they disturb the measurement. Stop: Ctrl+C here or Esc during a test (the original setting comes back).\n",
    ));
    let game = crate::gamescan::load().filter(|_| skip_game).map(|g| g.game_cores).unwrap_or_default();
    let mut last = String::new();
    let r = precise(mode, &game, try_close, &CANCEL, |t, p| {
        if t != last {
            println!("[{:>3.0}%] {t}", p * 100.0);
            last = t;
        }
    });
    let ok = r.is_ok();
    let out = r.unwrap_or_else(|error| SearchOut { error, ..Default::default() });
    save_search(&out);
    println!("\n{}\n", if ok { &out.note } else { &out.error });
    if let Ok(exe) = std::env::current_exe() {
        let _ = std::process::Command::new(exe).args(["--page", "10"]).spawn();
    }
    println!("{}", l("Результат открыт в FerroTune. Это окно закроется через 15 секунд.", "The result is open in FerroTune. This window closes in 15 seconds."));
    std::thread::sleep(Duration::from_secs(15));
    if ok { 0 } else { 1 }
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
    #[serde(default)]
    trial: bool,
}

// A trial must not overwrite or consume a pre-existing manual IRQ backup.
fn trial_journal() -> Journal {
    Journal { path: r"SOFTWARE\FerroTune\AffinityTrial".into(), ..Journal::default() }
}

fn save_marker(path: &std::path::Path, m: &Marker) -> Result<(), String> {
    use std::io::Write;
    let bytes = serde_json::to_vec(m).map_err(|e| e.to_string())?;
    let mut f = std::fs::File::create_new(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if let Err(e) = f.write_all(&bytes).and_then(|_| f.sync_all()) {
        drop(f);
        let _ = std::fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}

fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return windows_sys::Win32::Foundation::GetLastError() != windows_sys::Win32::Foundation::ERROR_INVALID_PARAMETER;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(h, &mut code) != 0;
        CloseHandle(h);
        !ok || code == 259 // STILL_ACTIVE or no reliable answer
    }
}

/// A search that was cut off (console closed, power loss) left the GPU on a test core: put it back.
pub fn recover_interrupted() -> Option<String> {
    let p = data_file("aa-restore.json")?;
    let m: Marker = match std::fs::read(&p) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Ok(buf) => match serde_json::from_slice(&buf) {
            Ok(m) => m,
            Err(e) => return Some(format!("AutoAffinity: {}: {e}", p.display())),
        },
        Err(e) => return Some(format!("AutoAffinity: {e}")),
    };
    if process_alive(m.pid) {
        return None; // still running
    }
    let devs = irq::devices();
    let Some(gpu) = devs.iter().find(|d| d.instance == m.instance && d.kind == Kind::Gpu) else {
        return Some(l("Подбор прервался. Видеокарта недоступна, запись для отката сохранена.", "Search interrupted. GPU unavailable, recovery is pending.").into());
    };
    let original = Settings { msi: m.msi, priority: m.priority, cpus: m.cpus };
    let t = irq::as_tweak(gpu, &original);
    let j = if m.trial { trial_journal() } else { Journal::default() };
    let r = (|| {
        if j.checked_has(&t.id)? {
            if !m.trial && m.had_journal {
                tweaks::apply(&t, &j)?;
            } else {
                tweaks::undo(&t, &j)?;
            }
        } else if m.had_journal {
            return Err("Missing GPU journal".to_string());
        }
        std::fs::remove_file(&p).map_err(|e| e.to_string())
    })();
    Some(match r {
        Ok(()) => l(
            "Прошлый подбор прервался: исходная настройка видеокарты возвращена, заработает после перезагрузки.",
            "The last search was cut off: the GPU's original setting is back, after a reboot.",
        )
        .into(),
        Err(e) => format!("{}: {e}", l("Прошлый подбор прервался, вернуть настройку не вышло", "The last search was cut off and the setting could not be restored")),
    })
}

/// (cores interrupts may go to, the game's cores left alone): positions in `cores`, then core numbers.
/// Not core 0 (Windows' own), on hybrid CPUs only performance cores. The game's cores stay free unless that
/// leaves too few for the GPU and the controllers: then the least loaded ones come back.
fn free_cores(cores: &[Core], game_cores: &[usize], inputs: usize) -> (Vec<usize>, Vec<usize>) {
    let mut free = fast_cores(cores);
    let mut kept = game_cores.to_vec();
    while free.iter().filter(|i| !kept.contains(&cores[**i].index)).count() < 1 + inputs && !kept.is_empty() {
        kept.pop();
    }
    free.retain(|i| !kept.contains(&cores[*i].index));
    (free, kept)
}

/// Which cores to try on the GPU, best guess first. With several L3 caches (two-chiplet Ryzens) each of them
/// is represented: what suits a game there is only known after measuring.
fn pick_singles(cores: &[Core], free: &[usize]) -> Vec<u32> {
    let mut caches: Vec<Vec<usize>> = Vec::new();
    for &i in free {
        match caches.iter_mut().find(|c| cores[c[0]].l3 == cores[i].l3) {
            Some(c) => c.push(i),
            None => caches.push(vec![i]),
        }
    }
    let longest = caches.iter().map(Vec::len).max().unwrap_or(0);
    (0..longest).flat_map(|n| caches.iter().filter_map(move |c| c.get(n))).map(|&i| cores[i].target()).take(MAX_SINGLES).collect()
}

/// Full precise search: core scan, then the GPU on the free cores one by one and on pairs of the best ones, in
/// rounds (see `coresearch`), then one core each for the USB controllers with the mouse / keyboard. The GPU's
/// original setting is restored; nothing is applied.
///
/// Free = all but core 0 and `game_cores`. A game scan is only a snapshot, so by default there are none: the
/// benchmark runs where Windows puts a game, and a core it needs shows as slower.
///
/// `try_close`: at the end the benchmark takes turns on the best core, with that CPU and without it (`worth_closing`).
pub fn precise(mode: usize, game_cores: &[usize], try_close: bool, cancel: &AtomicBool, mut progress: impl FnMut(String, f32)) -> Result<SearchOut, String> {
    if let Some(why) = search_blocked() {
        return Err(why.into());
    }
    let (secs, rounds, equal) = MODES[mode.min(MODES.len() - 1)];
    let devs = irq::devices();
    let gpu = pick_gpu(&devs).ok_or(l("Видеокарта не найдена", "No GPU found"))?;
    let inputs = devs.iter().filter(|d| is_input(d)).count();
    let (cores, _) = rank_cores(10, cancel, &mut progress, 0.08)?;
    if cores.len() < 3 {
        return Err(l("Нужно хотя бы 3 ядра.", "Needs at least 3 cores.").into());
    }
    let (mut free, kept_for_game) = free_cores(&cores, game_cores, inputs);
    free.sort_by(|&a, &b| cores[b].rank.total_cmp(&cores[a].rank));
    let singles = pick_singles(&cores, &free);
    // A pair must leave at least one core for the mouse and keyboard.
    let pairs = free.len() > 2 || (free.len() == 2 && inputs == 0);

    let j = trial_journal();
    let original = gpu.settings.clone();
    let original_tweak = irq::as_tweak(&gpu, &original);
    if j.checked_has(&original_tweak.id)? {
        return Err(l("Сначала нужно завершить откат прошлого подбора.", "Finish recovering the last search first.").into());
    }
    let put_back = || tweaks::undo(&original_tweak, &j);
    let current: Vec<u32> = (0..64).filter(|c| original.cpus & (1u64 << c) != 0).collect();
    let same_setting = !current.is_empty() && original == want(&gpu, &current);
    // If this process dies mid-test, the next FerroTune start puts the GPU back from this note.
    let marker = data_file("aa-restore.json").ok_or("AutoAffinity: recovery folder unavailable")?;
    crate::trust::admin_only(marker.parent().ok_or("ProgramData")?)?;
    save_marker(&marker, &Marker { pid: std::process::id(), instance: gpu.instance.clone(),
        msi: original.msi, priority: original.priority, cpus: original.cpus, had_journal: false, trial: true })?;
    let started = Instant::now();
    let (mut done, mut quietest, mut repeated, mut touched) = (0usize, f64::MAX, 0usize, false);
    let check = || if cancel.load(Ordering::SeqCst) { Err::<(), String>(l("Отменено", "Cancelled").into()) } else { Ok(()) };
    let after = if try_close { coresearch::versus_runs(rounds) } else { 0 };
    // Says what comes next; returns how far the whole search is.
    let say = |progress: &mut dyn FnMut(String, f32), done: usize, left: usize, name: String| -> f32 {
        let per_run = if done > 0 { started.elapsed().as_secs_f64() / done as f64 } else { (secs + RUN_EXTRA) as f64 };
        let share = 0.08 + 0.9 * done as f32 / (done + left) as f32;
        progress(format!("{} {}: {name} ({} {:.0} {})", l("Замер", "Run"), done + 1, l("осталось не больше", "at most"), (left as f64 * per_run / 60.0).ceil(), l("мин", "min left")), share);
        share
    };
    let mut bench = |progress: &mut dyn FnMut(String, f32), share: f32, closed: Option<u32>| -> Result<Sample, String> {
        let run = || crate::bench::run_cores_child(secs, closed).map_err(|e| if cancel.load(Ordering::SeqCst) || e.contains("aborted") { l("Отменено", "Cancelled").into() } else { e });
        let (mut s, mut others) = run()?;
        // Another program was much busier than in the quietest run: that one does not count.
        if others > quietest + DISTURBED {
            check()?;
            progress(format!("{} ({others:.0}% CPU), {}", l("Мешала другая программа", "Another program got in the way"), l("повторяю замер", "repeating the run")), share);
            repeated += 1;
            let again = run()?;
            if again.1 < others {
                (s, others) = again;
            }
        }
        quietest = quietest.min(others);
        Ok(s)
    };
    let result = coresearch::search(current, same_setting, &singles, pairs, (rounds, equal), |v, left| {
        check()?;
        let share = say(&mut progress, done, left + after, if v.current { l("Как сейчас", "As it is now").to_string() } else { cpu_list(&v.cpus) });
        // Also before a run with the current setting: every run starts from a fresh driver.
        touched = true;
        if v.current { put_back()? } else { tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &v.cpus)), &j)? }
        irq::restart_device(&gpu.instance)?;
        check()?;
        let s = bench(&mut progress, share, None)?;
        done += 1;
        Ok(s)
    });
    let result = result.and_then(|variants| {
        let best = &variants[coresearch::answer(&variants, &coresearch::score(&variants)).pick];
        let cpu = match best.cpus.as_slice() {
            &[cpu] if try_close && best.works() && can_close(&cores, &free, &variants, cpu) => cpu,
            _ => return Ok((variants, None)),
        };
        check()?;
        // The same core for both, so the driver restarts only once.
        if best.current { put_back()? } else { tweaks::apply(&irq::as_tweak(&gpu, &want(&gpu, &best.cpus)), &j)? }
        irq::restart_device(&gpu.instance)?;
        let (gain, margin) = coresearch::versus(&variants, (rounds, equal), |with, left| {
            check()?;
            let name = format!("CPU {cpu} {}", if with { l("закрыт от игры", "closed to the game") } else { l("открыт для игры", "open to the game") });
            let share = say(&mut progress, done, left, name);
            let s = bench(&mut progress, share, with.then_some(cpu))?;
            done += 1;
            Ok(s)
        })?;
        Ok((variants, Some(Closed { cpu, gain, margin })))
    });
    progress(l("Возвращаю исходную настройку видеокарты…", "Restoring the GPU's original setting…").into(), 0.99);
    if touched {
        put_back().map_err(|e| format!("{}: {e}", l("Не удалось вернуть настройки GPU. Сохранён журнал восстановления", "GPU restore failed. Recovery retained")))?;
    }
    if touched {
        irq::restart_device(&gpu.instance).map_err(|e| format!("{e}. {}", l("Перезагрузи ПК.", "Restart the PC.")))?;
    }
    std::fs::remove_file(&marker).map_err(|e| format!("AutoAffinity: {e}"))?;
    let (variants, closed) = result?;

    let mut out = summarize(&variants, repeated);
    out.note += &format!(" {} {}.", l("Одиночных кандидатов для GPU проверено", "Single GPU candidates tested"), singles.len());
    if !kept_for_game.is_empty() {
        let list = kept_for_game.iter().map(|i| format!("{} {i}", l("ядро", "core"))).collect::<Vec<_>>().join(", ");
        out.note += &format!(" {} {list}.", l("Ядра игры не трогаем:", "The game's cores are left alone:"));
    }
    out.gpu = (gpu.instance.clone(), gpu_label(&gpu));
    let (spare, avoid) = for_the_rest(&cores, &free, &variants);
    out.spare = spare;
    out.avoid = Some(avoid);
    out.cores = cores;
    (out.try_close, out.closed) = (try_close, closed);
    progress(l("Готово", "Done").into(), 1.0);
    Ok(out)
}

/// Is it worth measuring whether closing this CPU helps? Not on a core of the game, and not where it is impossible.
fn can_close(cores: &[Core], free: &[usize], variants: &[Variant], cpu: u32) -> bool {
    let (spare, game) = for_the_rest(cores, free, variants);
    spare.contains(&cpu) && closing_is_pointless(cores, cpu, &game).is_none() && reserve::check(cores, cpu).is_ok()
}

/// Cores for the controllers and the network card, best first, and which of them to avoid: the game's, and those where
/// the GPU's interrupts clearly cost more than on the best core (other interrupts would cost there too).
fn for_the_rest(cores: &[Core], free: &[usize], variants: &[Variant]) -> (Vec<u32>, Vec<u32>) {
    let runs: Vec<&Vec<f64>> = variants.iter().flat_map(|v| &v.runs).map(|r| &r.1.main).filter(|m| !m.is_empty()).collect();
    let cpu = |c: u32| runs.iter().map(|m| m.get(c as usize).copied().unwrap_or(0.0)).sum::<f64>() / runs.len().max(1) as f64;
    // Both threads: a core is busy when either is.
    let main: Vec<f64> = cores.iter().map(|c| c.logical.iter().map(|&x| cpu(x)).sum()).collect();
    let game = game_cores(cores, free, &main);
    let fit = coresearch::score(variants);
    let single = |i: usize| variants.iter().position(|v| v.cpus == [cores[i].target()] && !v.runs.is_empty());
    let best = coresearch::answer(variants, &fit).single;
    let slower = |i: usize| matches!((best, single(i)), (Some(b), Some(s)) if fit.beats(b, s));
    let avoid: Vec<usize> = free.iter().copied().filter(|&i| game.contains(&i) || slower(i)).collect();
    let mut order = free.to_vec();
    // The avoided ones last, where the game was least of all first; then the ranking decides.
    order.sort_by(|&a, &b| {
        let key = |i: usize| (avoid.contains(&i), (main[i] / 5.0) as u32);
        key(a).cmp(&key(b)).then(cores[b].rank.total_cmp(&cores[a].rank))
    });
    let cpus = |v: &[usize]| v.iter().map(|&i| cores[i].target()).collect();
    (cpus(&order), cpus(&avoid))
}

/// Other programs using this much more of the CPU (percentage points) than in the quietest run spoil a run.
const DISTURBED: f64 = 4.0;
/// Noise from run to run above this (percent) means the conditions kept changing.
const SHAKY: f64 = 1.0;

pub fn cpu_list(cpus: &[u32]) -> String {
    cpus.iter().map(|c| format!("CPU {c}")).collect::<Vec<_>>().join(" + ")
}

/// The measurements as rows for the page (best first) and what they mean in words.
fn summarize(variants: &[Variant], repeated: usize) -> SearchOut {
    let fit = coresearch::score(variants);
    let a = coresearch::answer(variants, &fit);
    let (avg, low1) = (coresearch::fit_of(variants, |s| s.avg_ms), coresearch::fit_of(variants, |s| s.low1_ms));
    let (resp, resp99) = (coresearch::fit_of(variants, |s| s.resp_us), coresearch::fit_of(variants, |s| s.resp99_us));
    let no_resp = variants.iter().flat_map(|v| &v.runs).any(|r| r.1.resp_us <= 0.0);
    let mut order: Vec<usize> = (0..variants.len()).filter(|&i| !variants[i].runs.is_empty()).collect();
    order.sort_by(|&x, &y| fit.effect[x].total_cmp(&fit.effect[y]));
    let rows: Vec<Row> = order
        .iter()
        .map(|&i| {
            let v = &variants[i];
            let (gain, margin) = fit.gain(i, 0);
            let mut split: Vec<(u32, f64)> = Vec::new();
            for (c, p) in v.runs.iter().flat_map(|r| &r.1.split) {
                match split.iter_mut().find(|x| x.0 == *c) {
                    Some(x) => x.1 += p / v.runs.len() as f64,
                    None => split.push((*c, p / v.runs.len() as f64)),
                }
            }
            split.sort_by(|a, b| b.1.total_cmp(&a.1));
            Row {
                cpus: v.cpus.clone(),
                current: v.current,
                avg_fps: 1000.0 / avg.value(i),
                low1_fps: 1000.0 / low1.value(i),
                resp_us: if no_resp { 0.0 } else { resp.value(i) },
                resp99_us: if no_resp { 0.0 } else { resp99.value(i) },
                longest_us: v.runs.iter().map(|r| r.1.longest_us).fold(0.0, f64::max),
                gain,
                margin,
                runs: v.runs.len(),
                split,
            }
        })
        .collect();

    let num = |(gain, margin): (f64, f64)| format!("{gain:+.1}% ± {margin:.1}%");
    let mut note = if a.pick == 0 {
        l("Видеокарту оставь как есть: ни один вариант не лучше нынешнего больше, чем на погрешность.", "Leave the GPU as it is: nothing beats the current setting by more than the noise.").to_string()
    } else {
        format!("{} {}: {} {}", l("Лучше всего", "Best:"), cpu_list(&variants[a.pick].cpus), num(fit.gain(a.pick, 0)), l("к нынешней настройке. Можно применять.", "over the current setting. Worth applying."))
    };
    if let (Some(s), Some(p)) = (a.single, a.pair) {
        let g = fit.gain(p, s);
        let verdict = if g.0.abs() <= g.1.max(coresearch::WORTH) {
            l("разницы нет, бери любое. Одно оставляет больше свободных ядер.", "no difference, take either. One leaves more cores free.")
        } else if g.0 > 0.0 {
            l("два лучше.", "two are better.")
        } else {
            l("одно лучше.", "one is better.")
        };
        note += &format!("\n{} ({} {} {}): {}, {verdict}", l("Одно ядро или два", "One core or two"), cpu_list(&variants[p].cpus), l("против", "against"), cpu_list(&variants[s].cpus), num(g));
    }
    note += &format!("\n{} {}, {} {:.1}%.", l("Всего замеров:", "Runs:"), variants.iter().map(|v| v.runs.len()).sum::<usize>(), l("разброс между ними", "noise between them"), fit.noise());
    if fit.noise() > SHAKY {
        note += l(" Это много: что-то мешало. Закрой лишнее и повтори.", " That is a lot: something got in the way. Close everything else and repeat.");
    }
    if repeated > 0 {
        note += &format!(" {} {repeated}.", l("Повторено из-за фоновых программ:", "Repeated because of background programs:"));
    }
    // The driver may ignore the setting; then the row does not say what its name says.
    let missed: Vec<String> = rows.iter().filter(|r| r.ignored()).map(|r| cpu_list(&r.cpus)).collect();
    if !missed.is_empty() {
        note += &format!(" {} {}.", l("Не сработали, прерывания ушли на другие ядра:", "Did not work, the interrupts went to other cores:"), missed.join(", "));
    }
    let pick = order.iter().position(|&i| i == a.pick).unwrap_or(0);
    SearchOut { note, rows, pick, ..Default::default() }
}

/// A made-up result, for screenshots of the page (`FERROTUNE_FAKE_SEARCH=1`) and tests.
/// `FERROTUNE_FAKE_CLOSED=<percent>`: what closing the thread brought.
pub fn fake_search() -> SearchOut {
    let cost = |c: &[u32]| match c {
        [4, 6] => 2.0,
        [8] => 0.2,
        [6, 8] => 0.0,
        _ => 0.8,
    };
    let mut n = 0u64;
    let v = coresearch::search(vec![4, 6], true, &[6, 8, 10], true, (6, coresearch::WORTH), |v, _| {
        n += 1;
        let k = 1.0 + (cost(&v.cpus) + ((n * 7) % 5) as f64 * 0.08) / 100.0;
        let split = v.cpus.iter().map(|&c| (c, 100.0 / v.cpus.len() as f64)).collect();
        Ok(Sample { avg_ms: 1.66 * k, low1_ms: 4.48 * k, resp_us: 25.8 * k, resp99_us: 38.0 * k, longest_us: 150.0 + (n % 9) as f64, split, ..Default::default() })
    })
    .unwrap_or_default();
    let mut out = summarize(&v, 1);
    out.gpu = ("GPU".into(), format!("{} (NVIDIA GeForce RTX 5060)", l("Видеокарта", "GPU")));
    out.spare = vec![8, 6, 10, 12, 2, 4];
    out.avoid = Some(vec![2, 4]);
    out.cores = fake_cores();
    if let (Some(gain), [cpu]) = (std::env::var("FERROTUNE_FAKE_CLOSED").ok().and_then(|v| v.parse().ok()), out.rows[out.pick].cpus.as_slice()) {
        (out.try_close, out.closed) = (true, Some(Closed { cpu: *cpu, gain, margin: 0.5 }));
    }
    out
}

fn fake_cores() -> Vec<Core> {
    (0..8).map(|i| Core { index: i as usize, logical: vec![i * 2, i * 2 + 1], sched_class: u8::from(i == 1 || i == 2), score: 158.0 - i as f64 * 0.6, irq_load: if i == 0 { 1.4 } else { 0.05 }, rank: 99.0, ..Default::default() }).collect()
}

/// The PC that goes with `fake_search`: an 8-core with the keyboard already on a good core.
pub fn fake_live() -> Live {
    let dev = |kind, name: &str, child: &str, cpus: u64| Device {
        instance: if kind == Kind::Gpu { "GPU".into() } else { child.into() },
        name: name.into(),
        kind,
        msi_capable: true,
        msix_capable: true,
        max_messages: 1,
        msi_active: true,
        irq_count: 1,
        live_cpus: 0,
        usb_children: if child.is_empty() { vec![] } else { vec![child.into()] },
        has_mouse: child.contains("Mouse"),
        has_keyboard: child.contains("Keyboard"),
        settings: Settings { msi: Some(true), priority: if cpus != 0 { 3 } else { 0 }, cpus },
    };
    Live {
        gpu: Some(dev(Kind::Gpu, "GPU", "", 1 << 4 | 1 << 6)),
        inputs: vec![dev(Kind::Usb, "xHCI", "Gaming Mouse", 0), dev(Kind::Usb, "xHCI", "Keyboard", 1 << 10)],
        net: Some(dev(Kind::Net, "2.5GbE", "", 0)),
        net_fits: true,
        net_queues: true,
        fast: 7,
        slow: vec![],
        game: vec![2, 4],
        zero: 0b11,
        logical: 0xAAAA,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trial_marker_cannot_replace_pending_recovery() {
        let file = std::env::temp_dir().join(format!("ferrotune-{}-{}.json", std::process::id(), windows::core::GUID::new().unwrap().data1));
        let mut marker = Marker { pid: std::process::id(), instance: "GPU".into(), msi: None, priority: 0, cpus: 0, had_journal: false, trial: true };
        assert!(process_alive(marker.pid));
        save_marker(&file, &marker).unwrap();
        marker.cpus = 4;
        assert!(save_marker(&file, &marker).is_err());
        let first: Marker = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(first.trial && first.cpus == 0);
        assert_ne!(trial_journal().path, Journal::default().path);
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn stale_cpu_results_are_not_usable() {
        let mut out = fake_search();
        let cores = out.cores.clone();
        assert!(out.compatible(&cores));
        assert!(!out.compatible(&cores[1..]));
        out.rows[0].cpus = vec![64];
        assert!(!out.compatible(&cores));
        assert_eq!(bench_on(64, 1), 0.0);
        assert!(stay_where_games_run(Some(64)).is_err());
    }

    #[test]
    fn summary_and_assignment() {
        let mut out = fake_search();
        assert!(out.rows[0].gain >= out.rows.last().unwrap().gain);
        let cur = out.rows.iter().find(|r| r.current).unwrap();
        assert_eq!((cur.gain, cur.margin), (0.0, 0.0));
        let pick = out.rows[out.pick].clone();
        assert!(!pick.current && pick.gain > pick.margin, "{pick:?}");
        assert!((pick.avg_fps - 602.0).abs() < 6.0 && (pick.resp_us - 25.8).abs() < 0.5, "{pick:?}");
        eprintln!("{}", out.note);
        // No two devices on one core here, none on the game's (2, 4), and the keyboard only moves for the GPU.
        let pc = fake_live();
        for (i, r) in out.rows.iter().enumerate() {
            let a = out.assign(i, &pc);
            eprintln!("{:?} {a:#?}", r.cpus);
            assert_eq!(a.set.len() + a.stay.len(), 4, "every device is accounted for");
            let gpu = if r.current { 0b101_0000 } else { mask(&r.cpus) };
            assert_eq!(a.set[0].instance == "GPU", !r.current);
            let rest: Vec<&Seat> = a.set.iter().filter(|s| s.instance != "GPU").collect();
            let keyboard_moves = r.cpus.contains(&10);
            assert_eq!(rest.iter().any(|s| s.instance == "Keyboard"), keyboard_moves);
            let mut seen = gpu | if keyboard_moves { 0 } else { 1 << 10 };
            for s in &rest {
                assert_eq!((s.set.cpus.count_ones(), s.set.cpus & (seen | 0b1_0100)), (1, 0), "{a:?}");
                seen |= s.set.cpus;
            }
            assert_eq!(rest.iter().find(|s| s.instance.is_empty()).map_or(0, |s| s.set.priority), 0, "the card's priority is left alone");
        }
        // A result from before the network card: the cores Windows prefers for the game are avoided instead.
        let old = SearchOut { avoid: None, ..out.clone() };
        assert_eq!(old.assign(0, &pc).set, out.assign(0, &pc).set);
        // Another graphics card since then: nothing to apply.
        assert!(out.assign(0, &Live { gpu: None, ..fake_live() }).set.is_empty());
        // Survives the trip through the file; a file of an older version is ignored.
        let text = serde_json::to_string(&out).unwrap();
        assert_eq!(serde_json::from_str::<SearchOut>(&text).unwrap().rows.len(), out.rows.len());
        assert!(serde_json::from_str::<SearchOut>(r#"{"error":"","runs":[],"note":"","keep":true,"assign":[]}"#).is_err());
        // A new graphics driver wiped the setting that was the current one: "Apply" brings it back, and nothing takes
        // the loss for the wanted state.
        let mut wiped = fake_live();
        wiped.gpu.as_mut().unwrap().settings = Settings::default();
        let i = out.rows.iter().position(|r| r.current).unwrap();
        assert!(out.assign(i, &wiped).set.iter().any(|s| s.instance == "GPU" && s.set.cpus == 0b101_0000));
        assert!(out.assign(i, &pc).keep.iter().any(|s| s.instance == "GPU" && s.set.cpus == 0b101_0000));
        // A setting the driver ignored cannot be applied.
        let i = out.rows.iter().position(|r| !r.current).unwrap();
        out.rows[i].split = vec![(0, 100.0)];
        assert!(out.assign(i, &pc).set.is_empty());
        out.rows.clear();
        assert!(out.assign(0, &pc).set.is_empty());
    }

    #[test]
    fn network_card_comes_last() {
        let p = |gpu: &[u32], now: &[Option<u32>], net, order: &[u32], avoid: &[u32]| place(gpu, now, net, Room { order, avoid, fast: order.len(), slow: &[] });
        // Six cores, the game on 2 and 4, two controllers that already sit well: nothing moves, the card is automatic.
        assert_eq!(p(&[6], &[Some(8), Some(10)], Some(None), &[8, 10, 6, 2, 4], &[2, 4]), (vec![Some(8), Some(10)], None));
        // One controller: a core is left for the card.
        assert_eq!(p(&[6], &[Some(10)], Some(None), &[8, 10, 6, 2, 4], &[2, 4]), (vec![Some(10)], Some(8)));
        // Eight cores: room for everybody. The card stays where it is when that core is free, and makes way when not.
        let eight = [6, 8, 10, 12, 14, 2, 4];
        assert_eq!(p(&[6], &[None, None], Some(None), &eight, &[2, 4]), (vec![Some(8), Some(10)], Some(12)));
        assert_eq!(p(&[6], &[None, None], Some(Some(14)), &eight, &[2, 4]), (vec![Some(8), Some(10)], Some(14)));
        assert_eq!(p(&[6], &[None, None], Some(Some(8)), &eight, &[2, 4]), (vec![Some(8), Some(10)], Some(12)));
        assert_eq!(p(&[6], &[None], None, &eight, &[2, 4]).1, None);
        // The GPU moves onto the keyboard's core, two devices share one, a controller sits on the game's core: all move.
        assert_eq!(p(&[10], &[Some(10), None], None, &eight, &[2, 4]).0, [Some(6), Some(8)]);
        assert_eq!(p(&[6], &[Some(8), Some(8)], None, &eight, &[2, 4]).0, [Some(8), Some(10)]);
        assert_eq!(p(&[6], &[Some(4)], None, &eight, &[2, 4]).0, [Some(8)]);
        // The GPU took both good cores but one: the controllers share it and leave the game alone.
        assert_eq!(p(&[8, 10], &[None, None], Some(None), &[6, 8, 10, 2, 4], &[2, 4]), (vec![Some(6), Some(6)], None));
        // Four cores: no core for the card while the game would be left with one.
        assert_eq!(p(&[2], &[None], Some(None), &[2, 4, 6], &[]), (vec![Some(4)], None));
        // Hardly anything to choose from.
        assert_eq!(p(&[2], &[None], Some(None), &[2, 4], &[2, 4]).0, [Some(4)]);
        assert_eq!(p(&[2], &[None], Some(None), &[2], &[]).0, [Some(2)]);
        assert_eq!(p(&[], &[None], Some(None), &[], &[]), (vec![None], None));
        // Intel with efficiency cores: the card takes the last one of those, however few fast cores there are.
        let hybrid = |net| place(&[6], &[Some(8), Some(10)], Some(net), Room { order: &[6, 8, 10, 2, 4], avoid: &[2, 4], fast: 5, slow: &[12, 13, 14, 15] }).1;
        assert_eq!((hybrid(None), hybrid(Some(13)), hybrid(Some(8))), (Some(15), Some(13), Some(15)));
    }

    /// Many random PCs: the rules hold whatever the cores and the old settings are.
    #[test]
    fn placement_rules_hold() {
        let mut x = 88172645463325252u64;
        let mut rnd = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..20_000 {
            let order: Vec<u32> = (1..2 + rnd(16) as u32).map(|c| c * 2).collect();
            let some = |rnd: &mut dyn FnMut(u64) -> u64, share: u64| -> Vec<u32> { order.iter().copied().filter(|_| rnd(10) < share).collect() };
            let mut gpu = some(&mut rnd, 3);
            gpu.truncate(2);
            let avoid = some(&mut rnd, 3);
            let mut at = || (rnd(3) > 0).then(|| rnd(18) as u32 * 2);
            let now = [at(), at(), at()];
            let net = Some(at());
            let room = Room { order: &order, avoid: &avoid, fast: order.len(), slow: &[] };
            let (seats, card) = place(&gpu, &now, net, room);
            let good = order.iter().filter(|c| !gpu.contains(c) && !avoid.contains(c)).count();
            let ctx = format!("gpu {gpu:?} avoid {avoid:?} now {now:?} net {net:?} order {order:?} -> {seats:?} {card:?}");
            assert!(seats.iter().flatten().all(|c| order.contains(c)), "{ctx}");
            if good > 0 {
                assert!(seats.iter().all(|s| s.is_some_and(|c| !gpu.contains(&c) && !avoid.contains(&c))), "{ctx}");
            }
            if good >= 3 {
                assert!(seats[0] != seats[1] && seats[1] != seats[2] && seats[0] != seats[2], "{ctx}");
            }
            if let Some(c) = card {
                assert!(!gpu.contains(&c) && !avoid.contains(&c) && !seats.contains(&Some(c)) && good > 3, "{ctx}");
            }
            // Applied once, the same answer comes again: nothing moves back and forth.
            assert_eq!(place(&gpu, &seats, Some(card.or(net.flatten())), room).1.is_some(), card.is_some(), "{ctx}");
            if good >= 3 {
                assert_eq!(place(&gpu, &seats, Some(card), room), (seats, card), "{ctx}");
            }
        }
    }

    /// The benchmark's threads ran on cores 1 and 2; core 5 costs the GPU 3%.
    #[test]
    fn the_games_cores_and_slow_ones_are_avoided() {
        let cores: Vec<Core> = (0..8).map(|i| Core { index: i as usize, logical: vec![i * 2, i * 2 + 1], rank: 100.0 - i as f64, ..Default::default() }).collect();
        let free: Vec<usize> = (1..8).collect();
        let run = |main: Vec<f64>, cores: &[Core]| {
            let mut n = 0;
            let v = coresearch::search(vec![6], true, &[6, 8, 10], false, (6, coresearch::WORTH), |v, _| {
                n += 1;
                let k = 1.0 + if v.cpus == [10] { 0.03 } else { 0.0 } + (n * 7 % 5) as f64 * 0.0003;
                Ok(Sample { avg_ms: 1.6 * k, low1_ms: 4.4 * k, resp_us: 26.0, main: main.clone(), ..Default::default() })
            })
            .unwrap();
            for_the_rest(cores, &free, &v)
        };
        let mut main = vec![1.0; 16];
        (main[2], main[5], main[15]) = (50.0, 40.0, 12.0); // core 1; core 2 on its second thread; a little on core 7
        let (order, avoid) = run(main, &cores);
        assert_eq!(avoid, [2, 4, 10]);
        assert_eq!(order, [6, 8, 12, 14, 10, 4, 2]);
        // Not measured: what Windows prefers for a game, and the next one, for a game has two busy threads.
        let mut cppc = cores.clone();
        cppc[3].sched_class = 5;
        assert_eq!(run(vec![], &cppc).1, [2, 6, 10]);
        assert_eq!(pick_busy(&[(1, 2.5), (2, 2.0)]), [0usize; 0]);
        // Measured on a Ryzen 5 7500F: the main thread changes between cores 1 and 2.
        assert_eq!(pick_busy(&[(1, 34.0), (2, 62.0), (3, 4.0), (4, 0.0), (5, 0.0)]), [2, 1]);
    }

    /// Read-only: what the precise search's last result would set on this PC.
    #[test]
    fn live_pc() {
        let pc = Live::read();
        eprintln!("gpu {:?} inputs {:?} net {:?} fast {} slow {:?} game {:?}", pc.gpu.as_ref().map(|g| &g.settings), pc.inputs.iter().map(|d| (&d.usb_children, &d.settings)).collect::<Vec<_>>(), pc.net.as_ref().map(|d| (&d.name, &d.settings)), pc.fast, pc.slow, pc.game);
        assert!(!pc.game.contains(&0) && !pc.slow.contains(&0));
        for n in now(&pc) {
            eprintln!("{}: {:?} set {:#x} live {:#x}", n.dev.name, n.health, n.dev.settings.cpus, n.dev.live_cpus);
        }
        eprintln!("tip {:?} lost {:?}", usb_tip(&irq::devices()), lost());
        if let Some(out) = load_search() {
            for (i, r) in out.rows.iter().enumerate() {
                eprintln!("{:?} {:#?}", r.cpus, out.assign(i, &pc));
            }
            eprintln!("closed for the GPU: {:?}, try {}", out.closed, out.try_close);
        }
    }

    #[test]
    fn singles_cover_both_chiplets() {
        let core = |i: usize, l3: u8| Core { index: i, logical: vec![i as u32 * 2], l3, ..Default::default() };
        let cores: Vec<Core> = (0..16).map(|i| core(i, (i / 8) as u8)).collect();
        let free: Vec<usize> = (1..16).collect();
        assert_eq!(pick_singles(&cores, &free), [2, 16, 4, 18, 6, 20]);
        assert_eq!(pick_singles(&cores[..6], &[3, 5, 4]), [6, 10, 8]);
        assert!(pick_singles(&cores, &[]).is_empty());
        // Six cores, the game on four of them, two controllers: the two least loaded come back.
        assert_eq!(free_cores(&cores[..6], &[1, 2, 3, 5], 2), (vec![3, 4, 5], vec![1, 2]));
        assert_eq!(free_cores(&cores[..8], &[1, 2], 2), (vec![3, 4, 5, 6, 7], vec![1, 2]));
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
            live_cpus: 0,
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
            eprintln!("core {} cpus {:?} class {} eff {} l3 {} {} KB", c.index, c.logical, c.sched_class, c.efficiency, c.l3, c.l3_kb);
        }
        let s = bench_on(cores[0].logical[0], 150);
        assert!(s > 1.0, "{s}");
        let devs = irq::devices();
        eprintln!("gpu: {:?}", pick_gpu(&devs).map(|d| d.name));
        for d in devs.iter().filter(|d| is_input(d)) {
            eprintln!("mouse on: {} ({:?})", d.name, d.usb_children);
        }
    }

    /// `n` cores, two threads each, ranked by their order; `f` changes what is special about them.
    fn pc(n: u32, f: impl Fn(u32, &mut Core)) -> Vec<Core> {
        (0..n)
            .map(|i| {
                let mut c = Core { index: i as usize, logical: vec![i * 2, i * 2 + 1], l3_kb: 32768, rank: 100.0 - i as f64 * 0.1, ..Default::default() };
                f(i, &mut c);
                c
            })
            .collect()
    }

    fn scan(cores: &[Core], now: Option<u32>, measured: Option<u32>) -> Plan {
        decide(cores.to_vec(), now, measured, Report::default())
    }

    #[test]
    fn scan_on_a_six_core() {
        // Ryzen 5 7500F: Windows prefers cores 1 and 2, the rest are equal.
        let six = pc(6, |i, c| c.sched_class = u8::from(i == 1 || i == 2));
        let p = scan(&six, None, None);
        assert_eq!((p.gpu.as_slice(), p.avoid.len()), (&[6][..], 2));
        assert!(p.avoid.contains(&2) && p.avoid.contains(&4) && p.spare[..3] == [6, 8, 10]);
        // Already on an equal core: it stays. On the game's core: it goes.
        assert_eq!(scan(&six, Some(10), None).gpu, [10]);
        assert_eq!(scan(&six, Some(4), None).gpu, [6]);
        // A core that is really slower or busier does not keep it.
        let mut worse = six.clone();
        worse[5].rank = 95.0;
        assert_eq!(scan(&worse, Some(10), None).gpu, [6]);
        // The benchmark knows better than the scan, unless the core does not exist any more.
        assert_eq!((scan(&six, Some(10), Some(8)).gpu, scan(&six, None, Some(8)).measured), (vec![8], true));
        assert_eq!((scan(&six, None, Some(30)).gpu, scan(&six, None, Some(30)).measured), (vec![6], false));
        // Windows makes no difference between the cores: the first two after core 0 are the game's.
        assert_eq!(scan(&pc(6, |_, _| ()), None, None).gpu, [6]);
        // Few cores: the GPU still gets one that is not the game's.
        let four = scan(&pc(4, |_, _| ()), None, None);
        assert_eq!((four.gpu, four.avoid), (vec![4], vec![2]));
        assert_eq!(scan(&pc(2, |_, _| ()), None, None).gpu, [2]);
    }

    #[test]
    fn the_game_gets_a_chiplet() {
        // Ryzen 9 7950X3D: Windows ranks the fast chiplet higher, games live on the one with the cache.
        let x3d = pc(16, |i, c| (c.l3, c.l3_kb, c.sched_class) = ((i / 8) as u8, if i < 8 { 98304 } else { 32768 }, if i < 8 { 0 } else { 3 }));
        assert_eq!(chiplet(&x3d), Some(0));
        let p = scan(&x3d, None, None);
        assert_eq!((p.gpu.as_slice(), p.avoid.len()), (&[16][..], 7));
        // The game does not get to the GPU's core: nothing to close, whatever was measured.
        let (cpu, why) = worth_closing(&x3d, &p.gpu, &p.avoid, Ok(()), Some(Closed { cpu: 16, gain: 5.0, margin: 0.5 }));
        assert!(cpu.is_none() && vcache(&x3d) == Some(0), "{why}");
        assert!(p.avoid.iter().all(|&c| c < 16) && game_reason(&x3d, &p.avoid).contains("V-Cache"));
        // Ryzen 9 9950X: the same cache twice, the preferred chiplet is the game's.
        let mut two = pc(16, |i, c| (c.l3, c.sched_class) = ((i / 8) as u8, u8::from(i == 9)));
        assert_eq!((chiplet(&two), vcache(&two)), (Some(1), None));
        assert_eq!(scan(&two, None, None).gpu, [2]);
        two[9].sched_class = 0;
        assert_eq!(chiplet(&two), Some(0), "no ranking: the first one");
        // Ryzen 5 3600: two small groups in one chiplet, a game needs both.
        assert_eq!(chiplet(&pc(6, |i, c| c.l3 = (i / 3) as u8)), None);
        assert!(benchmark_helps(&x3d) && !benchmark_helps(&pc(8, |_, _| ())));
    }

    #[test]
    fn intel_hybrid() {
        // Core Ultra: 8 fast cores, 12 efficient ones, 2 low-power ones without an L3 cache.
        let cores: Vec<Core> = (0..22).map(|i| Core { index: i as usize, logical: vec![i], efficiency: if i < 8 { 2 } else if i < 20 { 1 } else { 0 }, l3_kb: if i < 20 { 36864 } else { 0 }, sched_class: u8::from(i == 4 || i == 5), rank: 90.0, ..Default::default() }).collect();
        let p = scan(&cores, None, None);
        assert!(p.spare.iter().all(|&c| (1..8).contains(&c)), "{:?}", p.spare);
        assert!(p.avoid.contains(&4) && p.avoid.contains(&5) && !p.avoid.contains(&p.gpu[0]));
        assert_eq!(slow_cores(&cores), (8..20).collect::<Vec<_>>());
        assert!(benchmark_helps(&cores));
    }

    /// Many random CPUs: whatever the cores are, the answer follows the rules and does not change once applied.
    #[test]
    fn scan_rules_hold() {
        let mut x = 0x2545F4914F6CDD1Du64;
        let mut rnd = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..20_000 {
            let n = 2 + rnd(23) as u32;
            let (split, small) = (1 + rnd(n as u64) as u32, rnd(3) == 0);
            let cores: Vec<Core> = (0..n)
                .map(|i| Core { index: i as usize, logical: vec![i * 2, i * 2 + 1], sched_class: rnd(4) as u8, efficiency: u8::from(!small || i < split), l3: (i / 8) as u8, l3_kb: 32768 * (1 + rnd(2) as u32 * u32::from(i < 8)), rank: 90.0 + rnd(100) as f64 / 10.0, ..Default::default() })
                .collect();
            let now = (rnd(2) == 0).then(|| rnd(n as u64) as u32 * 2);
            let p = scan(&cores, now, None);
            let ctx = format!("{cores:?} now {now:?} -> gpu {:?} spare {:?} avoid {:?}", p.gpu, p.spare, p.avoid);
            let fast = fast_cores(&cores);
            assert_eq!(p.gpu.len(), usize::from(!fast.is_empty()), "{ctx}");
            assert!(!p.spare.contains(&0) && p.spare.len() == fast.len() && p.avoid.iter().all(|c| p.spare.contains(c)), "{ctx}");
            let Some(&gpu) = p.gpu.first() else { continue };
            let i = |cpu: u32| cores.iter().position(|c| c.target() == cpu).unwrap();
            assert!(gpu != 0 && cores[i(gpu)].efficiency == cores.iter().map(|c| c.efficiency).max().unwrap(), "{ctx}");
            assert!(p.spare.len() == p.avoid.len() || !p.avoid.contains(&gpu), "{ctx}");
            if fast.len() >= 5 {
                assert!(p.spare.len() - p.avoid.len() >= 3, "a core each for the GPU, the mouse and the keyboard: {ctx}");
            }
            assert_eq!(scan(&cores, Some(gpu), None).gpu, p.gpu, "{ctx}");
        }
    }

    /// The whole way from the scan to what "Apply" sets, and that a second scan has nothing left to change.
    #[test]
    fn plan_is_stable_once_applied() {
        let usb = |name: &str, mouse| Device { instance: name.into(), name: name.into(), kind: Kind::Usb, msi_capable: true, usb_children: vec![name.into()], has_mouse: mouse, has_keyboard: !mouse, ..blank() };
        let mut live = Live {
            gpu: Some(Device { instance: "gpu".into(), name: "RTX".into(), kind: Kind::Gpu, msi_capable: true, ..blank() }),
            inputs: vec![usb("mouse", true), usb("keyboard", false)],
            net: Some(Device { instance: "net".into(), name: "LAN".into(), kind: Kind::Net, msi_capable: true, ..blank() }),
            net_fits: true,
            net_queues: true,
            fast: 7,
            ..Default::default()
        };
        let cores = pc(8, |i, c| c.sched_class = u8::from(i == 1 || i == 2));
        let p = scan(&cores, None, None);
        let a = p.assign(&live);
        let at = |a: &Assign| -> Vec<(String, u64)> { a.set.iter().map(|s| (s.instance.clone(), s.set.cpus)).collect() };
        assert_eq!(at(&a), [("gpu".into(), 1 << 6), ("mouse".into(), 1 << 8), ("keyboard".into(), 1 << 10), ("net".into(), 1 << 12)]);
        assert_eq!((a.set[0].set.priority, a.set[3].set.priority), (3, 0));
        for s in &a.set {
            let d = live.gpu.iter_mut().chain(&mut live.inputs).chain(&mut live.net).find(|d| d.instance == s.instance).unwrap();
            d.settings = s.set.clone();
        }
        let again = scan(&cores, Some(6), None).assign(&live);
        assert!(again.set.is_empty() && again.keep.len() == 4 && again.stay.len() == 4, "{again:?}");
        // Pinned, but its receive queues stayed behind: set again.
        live.net_queues = false;
        assert_eq!(at(&scan(&cores, Some(6), None).assign(&live)), [("net".into(), 1 << 12)]);
        // 10 Gbit/s: one core is too little, what the user set stays.
        (live.net_queues, live.net_fits) = (true, false);
        assert!(scan(&cores, Some(6), None).assign(&live).set.is_empty());
    }

    /// A 7500F with the GPU on CPU 4, closed to programs, a core the game needs: it goes back to its own core.
    #[test]
    fn the_gpu_leaves_the_games_core() {
        let on = |name: &str, kind, cpu: u32| Device {
            instance: name.into(),
            kind,
            msi_capable: true,
            has_mouse: kind == Kind::Usb,
            settings: if cpu > 0 { Settings { msi: Some(true), priority: 3, cpus: 1 << cpu } } else { Settings::default() },
            ..blank()
        };
        let at = |gpu, net| Live { gpu: Some(on("gpu", Kind::Gpu, gpu)), inputs: vec![on("mouse", Kind::Usb, 8), on("keyboard", Kind::Usb, 10)], net: Some(on("net", Kind::Net, net)), net_fits: true, net_queues: true, fast: 5, zero: 0b11, ..Default::default() };
        let six = pc(6, |i, c| c.sched_class = u8::from(i == 1 || i == 2));
        let sets = |a: Assign| -> Vec<(String, u64)> { a.set.into_iter().map(|s| (s.instance, s.set.cpus)).collect() };
        let gpu6 = ("gpu".to_string(), 1u64 << 6);
        assert!(scan(&six, Some(6), None).assign(&at(6, 0)).set.is_empty());
        for measured in [None, Some(6)] {
            let p = scan(&six, Some(4), measured);
            assert_eq!((p.gpu.as_slice(), sets(p.assign(&at(4, 0)))), (&[6][..], vec![gpu6.clone()]));
        }
        let p = scan(&six, Some(6), None);
        let row = Row { cpus: vec![6], current: true, ..Default::default() };
        let out = SearchOut { gpu: ("gpu".into(), "gpu".into()), rows: vec![row], spare: p.spare.clone(), avoid: Some(p.avoid.clone()), ..Default::default() };
        assert_eq!(sets(out.assign(0, &at(4, 0))), [gpu6.clone()]);
        // A network card pinned by hand to a core the GPU or the game needs, or to a logical thread: automatic. On core 0 it stays.
        for (cpu, net) in [(6, true), (4, true), (9, true), (1, false)] {
            let mut want = vec![gpu6.clone()];
            want.extend(net.then(|| ("net".to_string(), 0)));
            assert_eq!(sets(scan(&six, Some(4), None).assign(&at(4, cpu))), want, "{cpu}");
        }
    }

    /// The box only allows it: closed is what the benchmark has shown to be better, on a core the game does not need.
    #[test]
    fn closing_needs_proof() {
        let six = pc(6, |i, c| c.sched_class = u8::from(i == 1 || i == 2));
        let p = scan(&six, Some(6), None);
        let t = |cpu, gain| Some(Closed { cpu, gain, margin: 0.6 });
        let ask = |gpu: &[u32], possible, tested| {
            let (cpu, why) = worth_closing(&six, gpu, &p.avoid, possible, tested);
            assert!(!why.is_empty());
            cpu
        };
        assert_eq!(ask(&p.gpu, Ok(()), t(6, 1.5)), Some(6));
        assert_eq!(ask(&p.gpu, Ok(()), None), None); // nobody measured it
        assert_eq!(ask(&p.gpu, Ok(()), t(6, 0.55)), None); // within the noise
        assert_eq!(ask(&p.gpu, Ok(()), t(6, -2.0)), None);
        assert_eq!(ask(&p.gpu, Ok(()), t(8, 1.5)), None); // another core
        assert_eq!(ask(&p.gpu, Err("no".into()), t(6, 1.5)), None);
        assert_eq!(ask(&[4], Ok(()), t(4, 9.0)), None); // the game's
        assert_eq!((ask(&[], Ok(()), None), ask(&[8, 10], Ok(()), t(8, 9.0))), (None, None));
        // Worth the minutes only for a core that could be closed.
        let free = fast_cores(&six);
        let ran = |cpu: u32| Variant { cpus: vec![cpu], runs: vec![(0, Sample { avg_ms: 1.6, low1_ms: 4.4, resp_us: 26.0, ..Default::default() })], ..Default::default() };
        let v: Vec<Variant> = [6, 4, 8].map(ran).into();
        assert!(!can_close(&six, &free, &v, 4) && !can_close(&six, &free, &v, 7) && !can_close(&six, &free, &v, 0));
    }

    /// The benchmark's way to stay off a CPU, with this very process. Takes a second.
    #[test]
    #[ignore]
    fn a_closed_cpu_stays_empty() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessorNumber, SetProcessDefaultCpuSets};
        let n = cpu_sets().len();
        let seen = || {
            let mut on = vec![0u32; n];
            for t in (0..n * 2).map(|_| std::thread::spawn(|| {
                let (start, mut on) = (Instant::now(), vec![]);
                while start.elapsed() < Duration::from_millis(500) {
                    on.push(unsafe { GetCurrentProcessorNumber() });
                    std::hint::black_box((0..20_000u64).fold(1, |a, b| a ^ b.wrapping_mul(a | 1)));
                }
                on
            })).collect::<Vec<_>>() {
                t.join().unwrap().into_iter().for_each(|c| on[c as usize] += 1);
            }
            on
        };
        eprintln!("open {:?}", seen());
        for cpu in [n as u32 - 2, 4] {
            stay_where_games_run(Some(cpu)).unwrap();
            let on = seen();
            unsafe { SetProcessDefaultCpuSets(GetCurrentProcess(), std::ptr::null(), 0) };
            eprintln!("CPU {cpu} closed: {on:?}");
            assert!(on[cpu as usize] == 0 && on.iter().filter(|&&x| x > 0).count() > n / 2);
        }
    }

    /// Whatever the CPU and wherever the devices sit now: nothing ends up on the second (logical) thread of a core, and
    /// only the network card may be on core 0, if the user put it there.
    #[test]
    fn never_on_a_logical_thread() {
        let mut x = 0x9E3779B97F4A7C15u64;
        let mut rnd = |n: u64| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % n
        };
        for _ in 0..20_000 {
            let n = 2 + rnd(15) as u32;
            let cores = pc(n, |_, c| c.sched_class = 0);
            let cores: Vec<Core> = cores.into_iter().map(|c| Core { sched_class: rnd(3) as u8, rank: 90.0 + rnd(50) as f64 / 10.0, ..c }).collect();
            let logical = cores.iter().fold(0, |m, c| m | mask(&c.logical[1..]));
            let mut dev = |name: &str, kind| Device {
                instance: name.into(),
                kind,
                msi_capable: true,
                has_mouse: kind == Kind::Usb,
                settings: Settings { cpus: if rnd(3) == 0 { 0 } else { 1 << rnd(2 * n as u64) }, ..Default::default() },
                ..blank()
            };
            let live = Live {
                gpu: Some(dev("gpu", Kind::Gpu)),
                inputs: vec![dev("mouse", Kind::Usb), dev("keyboard", Kind::Usb)],
                net: Some(dev("net", Kind::Net)),
                net_fits: true,
                net_queues: true,
                fast: n as usize - 1,
                zero: 0b11,
                logical,
                ..Default::default()
            };
            let was = live.gpu.as_ref().unwrap().settings.cpus;
            let p = scan(&cores, pinned_to(live.gpu.as_ref().unwrap()), None);
            let row = |cpus: Vec<u32>, current| Row { cpus, current, ..Default::default() };
            let out = SearchOut { gpu: ("gpu".into(), "gpu".into()), rows: vec![row(cpus_of(was), true), row(p.gpu.clone(), false)], spare: p.spare.clone(), avoid: Some(p.avoid.clone()), ..Default::default() };
            for (a, scanned) in [(p.assign(&live), true), (out.assign(0, &live), false), (out.assign(1, &live), true)] {
                for d in live.all() {
                    let m = a.set.iter().find(|s| s.instance == d.instance).map_or(d.settings.cpus, |s| s.set.cpus);
                    let ctx = format!("{} on {m:#b}, was {:#b}, {n} cores: {a:?}", d.instance, d.settings.cpus);
                    if d.kind == Kind::Net && m & !0b11 == 0 {
                        continue;
                    }
                    assert!(m & logical == 0 && (m & 1 == 0 || !scanned), "{ctx}");
                }
            }
        }
    }

    #[test]
    fn notices_what_something_else_changed() {
        let dev = |set: u64, live: u64| Device { instance: "gpu".into(), settings: Settings { cpus: set, ..Default::default() }, live_cpus: live, ..blank() };
        assert_eq!(health(&dev(0, 0xfff), false, false), Health::Auto);
        assert_eq!(health(&dev(64, 64), false, true), Health::Works);
        assert_eq!(health(&dev(64, 0xfff), false, true), Health::Waiting);
        assert_eq!(health(&dev(64, 0xfff), false, false), Health::Refused);
        assert_eq!(health(&dev(64, 0), false, false), Health::Unknown);
        assert_eq!(health(&dev(0, 0xfff), true, false), Health::Lost);

        let kept = |cpus, ours| Kept { seat: Seat { instance: "gpu".into(), what: "GPU".into(), set: Settings { cpus, ..Default::default() } }, ours };
        let lost = |k: Kept, d: &Device, journal: bool| lost_of(&[k], std::slice::from_ref(d), |_| journal).len();
        assert_eq!(lost(kept(64, true), &dev(0, 0), true), 1, "a new driver wiped it");
        assert_eq!(lost(kept(64, true), &dev(64, 64), true), 0);
        assert_eq!(lost(kept(64, true), &dev(0, 0), false), 0, "somebody pressed Undo");
        assert_eq!(lost(kept(64, false), &dev(0, 0), false), 1, "it was set without FerroTune");
        assert!(lost_of(&[kept(64, true)], &[], |_| true).is_empty(), "the card was taken out");
        // The mouse shares a controller while another is empty.
        let usb = |id: &str, on: &[&str]| Device { instance: id.into(), kind: Kind::Usb, has_mouse: on.first() == Some(&"Mouse"), usb_children: on.iter().map(|x| x.to_string()).collect(), ..blank() };
        assert!(usb_tip(&[usb("a", &["Mouse", "Headset"]), usb("b", &[])]).unwrap().contains("Headset"));
        assert!(usb_tip(&[usb("a", &["Mouse"]), usb("b", &[])]).is_none());
        assert!(usb_tip(&[usb("a", &["Mouse", "Headset"]), usb("b", &["Keyboard"])]).is_none());
    }

    /// Noise and the place where the GPU sits now must not change the ranking.
    #[test]
    fn rank_is_stable() {
        // (first CPU, class, speed, GPU load %, other load %): numbers from real runs.
        let order = |v: &[(u32, u8, f64, f64, f64)]| -> Vec<u32> {
            let mut cores: Vec<Core> = v
                .iter()
                .enumerate()
                .map(|(i, &(cpu, class, speed, _, _))| Core { index: i, logical: vec![cpu], sched_class: class, score: speed, ..Default::default() })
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

    /// The whole search with the real benchmark, but nothing is ever changed: every "core" is the setting the PC
    /// has now. It must find no difference. Full-screen for some minutes, as administrator:
    /// `FERROTUNE_BENCH_EXE=<ferrotune.exe> cargo test same_setting_is_no_better -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn same_setting_is_no_better() {
        let mode = std::env::var("MODE").ok().and_then(|v| v.parse().ok()).unwrap_or(0usize);
        let (secs, rounds, equal) = MODES[mode];
        let t = Instant::now();
        let v = coresearch::search(vec![4, 6], true, &[6, 8, 10], true, (rounds, equal), |v, left| {
            let (s, others) = crate::bench::run_cores_child(secs, None)?;
            eprintln!("{:>4.0}s left {left:>2} {:<16} avg {:.4} low1 {:.4} resp {:.2} / {:.1} longest {:.0} others {others:.1}% {:.0?}", t.elapsed().as_secs_f64(), cpu_list(&v.cpus), s.avg_ms, s.low1_ms, s.resp_us, s.resp99_us, s.longest_us, s.split);
            Ok(s)
        })
        .unwrap();
        let out = summarize(&v, 0);
        eprintln!("{}", out.note);
        for r in &out.rows {
            eprintln!("{:<16} {:+.2}% ± {:.2}  low1 {:.1} avg {:.1} resp {:.1}", cpu_list(&r.cpus), r.gain, r.margin, r.low1_fps, r.avg_fps, r.resp_us);
        }
        assert!(out.rows[out.pick].current, "a difference where there is none");
    }

    /// Taking turns with the real benchmark, with a CPU and without it. Changes nothing, full-screen for some minutes, as
    /// administrator: `CPU=6 FERROTUNE_BENCH_EXE=<ferrotune.exe> cargo test closed_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn closed_live() {
        let cpu: u32 = std::env::var("CPU").ok().and_then(|v| v.parse().ok()).unwrap_or(6);
        let (secs, _, equal) = MODES[0];
        let t = Instant::now();
        let r = coresearch::versus(&[], (4, equal), |with, left| {
            let (s, others) = crate::bench::run_cores_child(secs, with.then_some(cpu))?;
            let on = s.main.get(cpu as usize).copied().unwrap_or(0.0);
            eprintln!("{:>4.0}s left {left} closed {with:<5} avg {:.4} low1 {:.4} resp {:.2} / {:.1} main thread there {on:.1}% others {others:.1}% {:.0?}", t.elapsed().as_secs_f64(), s.avg_ms, s.low1_ms, s.resp_us, s.resp99_us, s.split);
            assert!(!with || on == 0.0);
            Ok(s)
        });
        eprintln!("CPU {cpu} closed: {r:?} {:?}", r.as_ref().map(|&x| coresearch::clear(x)));
        r.unwrap();
    }

    /// Read-only: how much the quick plan changes from run to run. `cargo test plan_repeat -- --ignored --nocapture` as administrator.
    #[test]
    #[ignore]
    fn plan_repeat() {
        for n in 0..5 {
            let p = plan(10, &AtomicBool::new(false), |_, _| {}).unwrap();
            let pc = Live::read();
            eprintln!("run {n}: gpu {:?} spare {:?} avoid {:?} closed {:?}\n{}\n{}", p.gpu, p.spare, p.avoid, p.closed, p.verdict(&pc), p.reason());
            let a = p.assign(&pc);
            a.set.iter().map(Seat::line).chain(a.stay).for_each(|x| eprintln!("  {x}"));
            for c in &p.cores {
                let mut m: Vec<(String, f64)> = c.logical.iter().flat_map(|&i| p.latency.cpu_modules.get(i as usize).into_iter().flatten()).map(|(k, v)| (k.clone(), *v)).collect();
                m.sort_by(|a, b| b.1.total_cmp(&a.1));
                m.truncate(5);
                eprintln!("  cpu {:>2} class {} speed {:.1} irq {:.3}% rank {:.2} {m:.1?}", c.target(), c.sched_class, c.score, c.irq_load, c.rank);
            }
        }
    }
}
