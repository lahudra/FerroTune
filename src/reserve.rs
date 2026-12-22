//! Core reservation: Windows keeps programs (the game too) off the CPUs that serve interrupts.
//!
//! `ReservedCpuSets` in the kernel key is a bit mask of logical CPUs, read at boot. It is what
//! Microsoft's "soft real-time" setting (WindowsIoT CSP, SetRTCores) writes. It is a soft rule: under
//! full load Windows may still use the CPU. Deleting the value brings the default back.
//!
//! Two ways to ask for it. AutoAffinity closes one logical CPU, the one the GPU's interrupts go to (`mask_for`), if its
//! 3D test has shown that this helps; the other thread of that core stays with the game and the system. "Reserved cores" is the page for picking by hand.
//! `check_mask` limits both: a wrong mask makes a PC slow.

use crate::autoaffinity::{self, Core};
use crate::reg::{self, Hive, Value};
use crate::sys::l;
use crate::tweaks::{self, Category, Journal, Level, RegOp, Restart, Tweak};

pub const ID: &str = "cpu_reserve";
const KERNEL: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel";
const VALUE: &str = "ReservedCpuSets";
/// Fewest full-speed cores a PC must have for AutoAffinity to offer it: with fewer the game needs every thread.
const MIN_CORES: usize = 6;
/// What stays open whatever the user picks by hand: this many cores, and half of the fast threads.
const MIN_OPEN: usize = 4;

/// The one logical CPU the GPU's interrupts go to, or why it is not possible here.
pub fn mask_for(cores: &[Core], gpu: &[u32], groups: u16) -> Result<u64, String> {
    let no = |ru: &'static str, en: &'static str| Err(l(ru, en).to_string());
    let [cpu] = gpu else {
        return no("видеокарта должна быть ровно на одном ядре", "the GPU must be on exactly one core");
    };
    if *cpu > 63 {
        return no("на процессорах с больше чем 64 потоками недоступно", "not available on CPUs with more than 64 threads");
    }
    let m = 1u64 << cpu;
    check_mask(cores, m, groups)?;
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    if cores.iter().filter(|c| c.efficiency == fast).count() < MIN_CORES {
        return no("нужно хотя бы 6 быстрых ядер, иначе игре их не хватит", "needs at least 6 fast cores, or the game runs short of them");
    }
    if cores.iter().any(|c| c.logical.contains(cpu) && c.efficiency != fast) {
        return no("видеокарта сидит на медленном ядре", "the GPU is on a slow core");
    }
    Ok(m)
}

/// Why these CPUs must not be closed. An empty mask is fine: nothing is reserved.
fn check_mask(cores: &[Core], mask: u64, groups: u16) -> Result<(), String> {
    let no = |ru: &'static str, en: &'static str| Err(l(ru, en).to_string());
    if groups != 1 || cores.iter().flat_map(|c| &c.logical).any(|&x| x > 63) {
        return no("на процессорах с больше чем 64 потоками недоступно", "not available on CPUs with more than 64 threads");
    }
    let closed = |x: &u32| mask >> x & 1 == 1;
    if mask & !cores.iter().flat_map(|c| &c.logical).fold(0, |m, &x| m | 1u64 << x) != 0 {
        return no("такого ядра в процессоре нет", "this CPU has no such core");
    }
    if cores.iter().any(|c| c.logical.contains(&0) && c.logical.iter().any(closed)) {
        return no("ядро 0 занято самой Windows", "core 0 belongs to Windows itself");
    }
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    let threads: Vec<&u32> = cores.iter().filter(|c| c.efficiency == fast).flat_map(|c| &c.logical).collect();
    let open = cores.iter().filter(|c| !c.logical.iter().all(closed)).count();
    if mask != 0 && (open < MIN_OPEN || threads.iter().filter(|x| closed(x)).count() * 2 > threads.len()) {
        return no("слишком много: открытыми должны остаться хотя бы 4 ядра и половина быстрых потоков", "too many: at least 4 cores and half of the fast threads must stay open");
    }
    Ok(())
}

/// What is wrong with a choice made by hand, "" = nothing.
pub fn problem(cores: &[Core], mask: u64) -> String {
    if foreign() {
        return l("Ядра уже резервирует другая программа (ReservedCpuSets), сначала убери это там.", "Another tool already reserves cores (ReservedCpuSets), undo it there first.").into();
    }
    check_mask(cores, mask, groups()).err().map(|e| format!("{} {e}.", l("Так нельзя:", "Not possible:"))).unwrap_or_default()
}

/// Closed CPUs of cores where no device sits: the game loses them for nothing. `pinned`: CPUs with a device on them.
/// The other thread of a device's core does not count, closing it keeps that core quiet.
pub fn idle(cores: &[Core], mask: u64, pinned: u64) -> Vec<u32> {
    let used = |x: u32| cores.iter().any(|c| c.logical.contains(&x) && c.logical.iter().any(|&y| y < 64 && pinned >> y & 1 == 1));
    autoaffinity::cpus_of(mask).into_iter().filter(|&x| !used(x)).collect()
}

/// CPUs some device's interrupts are pinned to. A device spread over many of them does not sit anywhere.
fn pinned() -> u64 {
    crate::irq::devices().iter().map(|d| d.settings.cpus).filter(|m| m.count_ones() <= 4).fold(0, |a, m| a | m)
}

fn groups() -> u16 {
    unsafe { windows_sys::Win32::System::Threading::GetActiveProcessorGroupCount() }
}

fn tweak_at(hive: Hive, path: &str, mask: u64) -> Tweak {
    Tweak {
        id: ID.into(),
        category: Category::System,
        level: Level::Advanced,
        common: false,
        oneclick: false,
        restart: Restart::Reboot,
        requires: vec![],
        tags: vec![],
        title_en: "Cores closed to programs".into(),
        title_ru: "Ядра, закрытые от программ".into(),
        desc_en: String::new(),
        desc_ru: String::new(),
        reg: vec![RegOp {
            hive,
            path: path.into(),
            name: VALUE.into(),
            value: Some(Value::Binary(mask.to_le_bytes().to_vec())),
            undo: None,
            extra: false,
            absent_ok: false,
            same_as: Vec::new(),
        }],
        svc: vec![],
        special: None,
        with: Vec::new(),
    }
}

/// For "undo everything" and friends: the target value does not matter there.
pub fn tweak() -> Tweak {
    tweak_at(Hive::Hklm, KERNEL, 0)
}

/// The mask in the registry (works from the next start). None = nothing reserved.
fn saved() -> Option<u64> {
    match reg::read(Hive::Hklm, KERNEL, VALUE) {
        Some(Value::Binary(b)) => {
            let mut m = [0u8; 8];
            for (to, from) in m.iter_mut().zip(&b) {
                *to = *from;
            }
            // Another tool may reserve CPUs past the first 64: still "something is reserved".
            Some(u64::from_le_bytes(m)).filter(|_| b.iter().any(|&x| x != 0))
        }
        Some(_) => Some(0),
        None => None,
    }
}

fn ours(j: &Journal) -> bool {
    j.has(ID)
}

/// FerroTune reserved something.
pub fn mine() -> bool {
    ours(&Journal::default())
}

/// The CPUs closed from the next start on, if FerroTune closed them.
pub fn current() -> Option<u64> {
    saved().filter(|_| mine())
}

/// The mask for the GPU alone on `cpu`. Checked before anything is written. A reservation that already fits it stays:
/// the user may have closed the other thread of that core too.
pub fn check(cores: &[Core], cpu: u32) -> Result<u64, String> {
    let m = mask_for(cores, &[cpu], groups())?;
    if foreign() {
        return Err(foreign_first());
    }
    Ok(current().filter(|&now| fits(Some(now), cores, Some(vec![cpu]))).unwrap_or(m))
}

fn foreign_first() -> String {
    l("ядра уже резервирует другая программа (ReservedCpuSets), сначала убери это там", "another tool already reserves cores (ReservedCpuSets), undo it there first").into()
}

/// Could AutoAffinity close any CPU here at all?
pub fn possible(cores: &[Core]) -> Result<(), String> {
    if foreign() { Err(foreign_first()) } else { possible_on(cores, groups()) }
}

fn possible_on(cores: &[Core], groups: u16) -> Result<(), String> {
    let mut why = Err(l("подходящего ядра нет", "there is no suitable core").to_string());
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    for c in cores.iter().filter(|c| c.efficiency == fast && !c.logical.contains(&0)) {
        why = mask_for(cores, &[c.target()], groups).map(|_| ());
        if why.is_ok() {
            break;
        }
    }
    why
}

/// The choice from the page. Nothing picked = everything open again.
pub fn set_by_hand(cores: &[Core], mask: u64) -> Result<(), String> {
    let why_not = problem(cores, mask);
    if !why_not.is_empty() {
        return Err(why_not);
    }
    if mask == 0 { release().map(|_| ()) } else { apply(mask) }
}

pub fn apply(mask: u64) -> Result<(), String> {
    if mask == 0 {
        return Err("empty mask".into());
    }
    tweaks::apply(&tweak_at(Hive::Hklm, KERNEL, mask), &Journal::default())
}

/// Give the core back to the programs. True if there was something to undo (ours only).
pub fn release() -> Result<bool, String> {
    let j = Journal::default();
    if !ours(&j) {
        return Ok(false);
    }
    tweaks::undo(&tweak(), &j).map(|_| true)
}

/// The reservation is there for the GPU alone, and the GPU sits on it.
pub fn follows_gpu() -> bool {
    mine() && fits(saved(), &autoaffinity::topology(), autoaffinity::gpu_pinned())
}

/// `release`, when the GPU has left the core that was closed for it. `followed`: `follows_gpu` before the change.
pub fn drop_if_unused(followed: bool) -> Result<bool, String> {
    if followed && !follows_gpu() { release() } else { Ok(false) }
}

/// Only the GPU's core of this very CPU is closed: the thread its interrupts go to, perhaps the other one too.
fn fits(saved: Option<u64>, cores: &[Core], gpu: Option<Vec<u32>>) -> bool {
    let (Some(m), Some([cpu])) = (saved, gpu.as_deref()) else { return false };
    let core = cores.iter().find(|c| c.logical.contains(cpu)).map_or(0, |c| c.logical.iter().filter(|&&x| x < 64).fold(0, |m, &x| m | 1u64 << x));
    *cpu < 64 && m >> cpu & 1 == 1 && m & !core == 0
}

/// CPUs Windows keeps reserved right now (since the last start).
fn live() -> u64 {
    autoaffinity::cpu_sets().iter().filter(|s| s.real_time && s.cpu < 64).fold(0, |m, s| m | 1u64 << s.cpu)
}

/// Something is reserved now or after the next start: GPU benchmarks per core would compare unequal cores.
pub fn active() -> bool {
    saved().is_some() || live() != 0
}

/// Opened again, but Windows has not been restarted since.
pub fn leaving() -> bool {
    saved().is_none() && live() != 0
}

/// Reserved by something else: Undo here cannot free it.
pub fn foreign() -> bool {
    saved().is_some() && !mine()
}

/// "CPU 4, 5"
pub fn list(cpus: &[u32]) -> String {
    format!("CPU {}", cpus.iter().map(|c| c.to_string()).collect::<Vec<_>>().join(", "))
}

pub fn names(mask: u64) -> String {
    list(&autoaffinity::cpus_of(mask))
}

/// One line about the reservation, and whether something is wrong.
pub fn state() -> (String, bool) {
    let (saved, live) = (saved(), live());
    match saved {
        None if live == 0 => (String::new(), false),
        None => (format!("{}: {}", names(live), l("резервация снята, после перезагрузки ядра снова для всех программ", "no longer reserved, open to every program after a restart")), false),
        Some(_) if !mine() => (l("Ядра резервирует другая программа (ReservedCpuSets).", "Another tool reserves cores (ReservedCpuSets).").into(), false),
        Some(m) => {
            let cores = autoaffinity::topology();
            let idle = idle(&cores, m, pinned());
            if check_mask(&cores, m, groups()).is_err() {
                // The CPU or a BIOS setting has changed since.
                (format!("{}: {}", names(m), l("эта резервация не подходит процессору. Открой ядра на вкладке «Резервация ядер».", "this reservation does not suit the CPU. Open the cores on the Reserved cores page.")), true)
            } else if !idle.is_empty() {
                (format!("{}: {}", list(&idle), l("закрыто от программ, но устройств там нет, место простаивает. Подбери ядра заново или открой его на вкладке «Резервация ядер».", "closed to programs, but no device sits there, so it is wasted. Search again or open it on the Reserved cores page.")), true)
            } else if live == m {
                (format!("{}: {}", names(m), l("закрыто от программ, игра его обходит", "closed to programs, the game stays off it")), false)
            } else {
                (format!("{}: {}", names(m), l("закроется от программ после перезагрузки", "closed to programs after a restart")), false)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `fast` cores with `smt` threads each, then `slow` single-thread cores.
    fn cpu(fast: u32, smt: u32, slow: u32) -> Vec<Core> {
        let core = |index: u32, logical: Vec<u32>, efficiency: u8| Core { index: index as usize, logical, efficiency, ..Default::default() };
        let hybrid = (slow > 0) as u8;
        (0..fast)
            .map(|i| core(i, (0..smt).map(|t| i * smt + t).collect(), hybrid))
            .chain((0..slow).map(|i| core(fast + i, vec![fast * smt + i], 0)))
            .collect()
    }

    #[test]
    fn mask_is_one_thread() {
        assert_eq!(mask_for(&cpu(6, 2, 0), &[4], 1), Ok(0b1_0000)); // CPU 5 stays with the game
        assert_eq!(mask_for(&cpu(8, 1, 0), &[3], 1), Ok(0b1000)); // SMT off
        assert_eq!(mask_for(&cpu(8, 2, 16), &[14], 1), Ok(1 << 14)); // hybrid, performance core
        assert_eq!(mask_for(&cpu(32, 2, 0), &[62], 1), Ok(1 << 62)); // the last bits
    }

    #[test]
    fn by_hand_within_limits() {
        let six = cpu(6, 2, 0);
        for ok in [0, 1 << 4, 0b11 << 4, 0b0101_0101_0000, 0b1111 << 8, 0b11_1111 << 6 & !(0b11 << 6)] {
            assert_eq!(check_mask(&six, ok, 1), Ok(()), "{ok:#b}");
        }
        for bad in [1, 0b10, 0b11 << 4 | 1, 1 << 12, 0b11_1111 << 6, 0b1111_1110_0000] {
            assert!(check_mask(&six, bad, 1).is_err(), "{bad:#b}");
        }
        assert!(check_mask(&six, 0b0101_0101_0100, 1).is_ok()); // one thread of every core but 0
        assert!(check_mask(&cpu(4, 1, 0), 1 << 2, 1).is_err()); // four threads are all needed
        assert!(check_mask(&cpu(4, 2, 0), 1 << 2, 1).is_ok());
        assert!(check_mask(&cpu(8, 2, 16), 0xFFFF << 16, 1).is_ok()); // all the efficiency cores
        assert!(check_mask(&six, 1 << 4, 2).is_err());
        // Nobody sits there: closed for nothing. The other thread of a device's core is not.
        assert_eq!(idle(&six, 0b11 << 4 | 1 << 8, 1 << 4), [8]);
        assert!(idle(&six, 1 << 5, 1 << 4).is_empty() && idle(&six, 0, 0).is_empty());
        assert_eq!(idle(&six, 1 << 40, 1 << 4), [40]); // the CPU was replaced
    }

    #[test]
    fn unusual_cases_are_refused() {
        for (cores, gpu, groups) in [
            (cpu(4, 2, 0), vec![4], 1),      // too few cores
            (cpu(4, 2, 8), vec![4], 1),      // 4 fast + 8 slow: still too few fast ones
            (cpu(6, 2, 0), vec![0], 1),      // core 0
            (cpu(6, 2, 0), vec![1], 1),      // core 0, second thread
            (cpu(6, 2, 0), vec![], 1),       // GPU not pinned
            (cpu(6, 2, 0), vec![4, 6], 1),   // two cores
            (cpu(6, 2, 0), vec![12], 1),     // no such CPU
            (cpu(6, 2, 8), vec![13], 1),     // slow core
            (cpu(6, 2, 0), vec![6], 2),      // two processor groups
            (cpu(40, 2, 0), vec![6], 1),     // more than 64 threads
            (vec![], vec![6], 1),            // Windows told nothing
        ] {
            assert!(mask_for(&cores, &gpu, groups).is_err(), "{} cores, {gpu:?}, {groups}", cores.len());
        }
    }

    #[test]
    fn offered_only_where_it_can_work() {
        assert!(possible_on(&cpu(6, 2, 0), 1).is_ok() && possible_on(&cpu(8, 1, 16), 1).is_ok());
        for (cores, groups) in [(cpu(4, 2, 0), 1), (cpu(4, 2, 8), 1), (cpu(6, 2, 0), 2), (cpu(40, 2, 0), 1), (cpu(1, 2, 0), 1), (vec![], 1)] {
            assert!(!possible_on(&cores, groups).unwrap_err().is_empty());
        }
    }

    /// Whatever the CPU and the request: never core 0, one thread at most, and what is left is enough.
    #[test]
    fn no_mask_can_starve_the_pc() {
        for fast in 1..=32 {
            for smt in 1..=2 {
                for slow in [0, 4, 16] {
                    let cores = cpu(fast, smt, slow);
                    for gpu in 0..70 {
                        let Ok(m) = mask_for(&cores, &[gpu], 1) else { continue };
                        assert!(m & 1 == 0 && m == 1 << gpu && gpu >= smt);
                        let free = cores.iter().filter(|c| c.logical.len() as u32 == smt && c.logical.iter().all(|&x| m >> x & 1 == 0)).count();
                        assert!(free >= 5, "{fast}x{smt}+{slow}, gpu {gpu}");
                    }
                    // By hand: every mask of a small CPU.
                    let n = fast * smt + slow;
                    for m in (0..1u64 << n.min(12)).filter(|&m| m != 0 && check_mask(&cores, m, 1).is_ok()) {
                        let open = |c: &Core| c.logical.iter().filter(|&&x| m >> x & 1 == 0).count() as u32;
                        assert!(open(&cores[0]) == smt && cores.iter().filter(|c| open(c) > 0).count() >= 4);
                        assert!(cores[..fast as usize].iter().map(open).sum::<u32>() * 2 >= fast * smt, "{fast}x{smt}+{slow} {m:#b}");
                    }
                }
            }
        }
    }

    #[test]
    fn fits_only_the_same_cpu_and_gpu_core() {
        let six = cpu(6, 2, 0);
        assert!(fits(Some(1 << 6), &six, Some(vec![6])));
        assert!(fits(Some(0b11 << 6), &six, Some(vec![6]))); // the whole core, as FerroTune 0.4 did it
        assert!(!fits(Some(1 << 7), &six, Some(vec![6]))); // only the other thread
        assert!(!fits(Some(1 << 6 | 1 << 8), &six, Some(vec![6]))); // more than the GPU's: picked by hand
        assert!(!fits(Some(1 << 6), &six, Some(vec![8]))); // the GPU was moved
        assert!(!fits(Some(1 << 6), &six, Some(vec![6, 8])));
        assert!(!fits(Some(1 << 6), &six, None)); // its pin was reset
        assert!(!fits(Some(0b11 << 6), &cpu(8, 1, 0), Some(vec![6]))); // SMT was switched off
        assert!(!fits(None, &six, Some(vec![6])));
    }

    /// The real journal code on a test key: the value appears, and undo leaves no trace of it.
    #[test]
    fn apply_and_undo_leave_no_trace() {
        const P: &str = r"Software\FerroTune\TestReserve";
        let j = Journal { hive: Hive::Hkcu, path: r"Software\FerroTune\TestJournalReserve".into() };
        let t = |m| tweak_at(Hive::Hkcu, P, m);
        tweaks::apply(&t(0b11 << 6), &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, P, VALUE), Some(Value::Binary(vec![0xC0, 0, 0, 0, 0, 0, 0, 0])));
        tweaks::apply(&t(0b11 << 8), &j).unwrap(); // moved to another core: the first "before" is kept
        assert_eq!(reg::read(Hive::Hkcu, P, VALUE), Some(Value::Binary(vec![0, 3, 0, 0, 0, 0, 0, 0])));
        tweaks::undo(&t(0), &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, P, VALUE), None);
        // No journal entry: undo must not touch a value somebody else made.
        reg::write(Hive::Hkcu, P, VALUE, Some(&Value::Binary(vec![4]))).unwrap();
        tweaks::undo(&t(0), &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, P, VALUE), Some(Value::Binary(vec![4])));
        reg::delete_tree(Hive::Hkcu, P).unwrap();
        reg::delete_tree(Hive::Hkcu, &j.path).unwrap();
    }

    /// Read-only, on this PC.
    #[test]
    fn state_reads() {
        eprintln!("saved {:?}, live {:b}, {:?}", saved(), live(), state());
        let topo = autoaffinity::topology();
        eprintln!("this PC: {:?}", autoaffinity::gpu_pinned().map(|g| mask_for(&topo, &g, groups())));
    }
}
