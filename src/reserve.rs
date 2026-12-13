//! Core reservation: Windows keeps programs (the game too) off the core that serves the GPU's interrupts.
//!
//! `ReservedCpuSets` in the kernel key is a bit mask of logical CPUs, read at boot. It is what
//! Microsoft's "soft real-time" setting (WindowsIoT CSP, SetRTCores) writes. It is a soft rule: under
//! full load Windows may still use the core. Deleting the value brings the default back.
//!
//! A wrong mask makes a PC slow, so there is no way to pick cores by hand: only AutoAffinity asks for
//! it, for the one core it gave to the GPU, and `mask_for` refuses everything unusual. The invariant is
//! "reserved only while the GPU sits there": AutoAffinity calls `release` before it decides anew, the
//! Interrupts page calls `drop_if_unused`.

use crate::autoaffinity::{self, Core};
use crate::reg::{self, Hive, Value};
use crate::sys::l;
use crate::tweaks::{self, Category, Journal, Level, RegOp, Restart, Tweak};

pub const ID: &str = "cpu_reserve";
const KERNEL: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel";
const VALUE: &str = "ReservedCpuSets";
/// Fewest full-speed cores a PC must have: games of today want the other five.
const MIN_CORES: usize = 6;

/// Both threads of the one core the GPU's interrupts go to, or why it is not possible here.
pub fn mask_for(cores: &[Core], gpu: &[u32], groups: u16) -> Result<u64, String> {
    let no = |ru: &'static str, en: &'static str| Err(l(ru, en).to_string());
    if groups != 1 || cores.iter().flat_map(|c| &c.logical).any(|&x| x > 63) {
        return no("на процессорах с больше чем 64 потоками недоступно", "not available on CPUs with more than 64 threads");
    }
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    if cores.iter().filter(|c| c.efficiency == fast).count() < MIN_CORES {
        return no("нужно хотя бы 6 быстрых ядер, иначе игре их не хватит", "needs at least 6 fast cores, or the game runs short of them");
    }
    let [cpu] = gpu else {
        return no("видеокарта должна быть ровно на одном ядре", "the GPU must be on exactly one core");
    };
    let Some(core) = cores.iter().find(|c| c.logical.contains(cpu)) else {
        return no("такого ядра в процессоре нет", "this CPU has no such core");
    };
    if core.logical.contains(&0) {
        return no("ядро 0 занято самой Windows", "core 0 belongs to Windows itself");
    }
    if core.efficiency != fast {
        return no("видеокарта сидит на медленном ядре", "the GPU is on a slow core");
    }
    Ok(core.logical.iter().fold(0, |m, &c| m | 1u64 << c))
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
        title_en: "Core reserved for the GPU".into(),
        title_ru: "Ядро, отданное видеокарте".into(),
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

/// Can the core be reserved? Checked before anything is written.
pub fn check(cores: &[Core], gpu: &[u32]) -> Result<u64, String> {
    let m = mask_for(cores, gpu, groups())?;
    if saved().is_some() && !ours(&Journal::default()) {
        return Err(l("ядра уже резервирует другая программа (ReservedCpuSets), сначала убери это там", "another tool already reserves cores (ReservedCpuSets), undo it there first").into());
    }
    Ok(m)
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

/// `release`, but only when the GPU no longer sits on the reserved core.
pub fn drop_if_unused() -> Result<bool, String> {
    let j = Journal::default();
    if !ours(&j) || fits(saved(), &autoaffinity::topology(), autoaffinity::gpu_pinned()) {
        return Ok(false);
    }
    release()
}

/// The reservation is exactly the GPU's core of this very CPU.
fn fits(saved: Option<u64>, cores: &[Core], gpu: Option<Vec<u32>>) -> bool {
    match (saved, gpu) {
        (Some(m), Some(g)) => mask_for(cores, &g, groups()).is_ok_and(|want| want == m),
        _ => false,
    }
}

/// CPUs Windows keeps reserved right now (since the last start).
fn live() -> u64 {
    autoaffinity::cpu_sets().iter().filter(|s| s.real_time && s.cpu < 64).fold(0, |m, s| m | 1u64 << s.cpu)
}

/// Something is reserved now or after the next start: GPU benchmarks per core would compare unequal cores.
pub fn active() -> bool {
    saved().is_some() || live() != 0
}

/// Reserved by something else: Undo here cannot free it.
pub fn foreign() -> bool {
    saved().is_some() && !ours(&Journal::default())
}

fn cpus(mask: u64) -> String {
    (0..64).filter(|c| mask >> c & 1 == 1).map(|c| c.to_string()).collect::<Vec<_>>().join("+")
}

/// One line for the AutoAffinity card, and whether something is wrong.
pub fn state() -> (String, bool) {
    let (saved, live) = (saved(), live());
    let j = Journal::default();
    match saved {
        None if live == 0 => (String::new(), false),
        None => (format!("CPU {}: {}", cpus(live), l("резервация снята, игра вернётся на это ядро после перезагрузки", "reservation removed, the game gets this core back after a reboot")), false),
        Some(_) if !ours(&j) => (l("Ядра резервирует другая программа (ReservedCpuSets).", "Another tool reserves cores (ReservedCpuSets).").into(), false),
        Some(m) if !fits(Some(m), &autoaffinity::topology(), autoaffinity::gpu_pinned()) => (
            format!("CPU {}: {}", cpus(m), l("ядро зарезервировано, но видеокарта уже не на нём (поменялся процессор, BIOS или драйвер). Нажми «Откатить» и подбери заново.", "reserved, but the GPU is no longer on it (new CPU, BIOS or driver). Press Undo and search again.")),
            true,
        ),
        Some(m) if live == m => (format!("CPU {}: {}", cpus(m), l("ядро отдано видеокарте, игра его обходит", "given to the GPU, the game stays off it")), false),
        Some(m) => (format!("CPU {}: {}", cpus(m), l("ядро станет свободным от игры после перезагрузки", "the game leaves this core after a reboot")), false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `fast` cores with `smt` threads each, then `slow` single-thread cores.
    fn cpu(fast: u32, smt: u32, slow: u32) -> Vec<Core> {
        let core = |index: u32, logical: Vec<u32>, efficiency: u8| Core { index: index as usize, logical, sched_class: 0, efficiency, score: 0.0, irq_load: 0.0, rank: 0.0 };
        let hybrid = (slow > 0) as u8;
        (0..fast)
            .map(|i| core(i, (0..smt).map(|t| i * smt + t).collect(), hybrid))
            .chain((0..slow).map(|i| core(fast + i, vec![fast * smt + i], 0)))
            .collect()
    }

    #[test]
    fn mask_is_one_whole_core() {
        assert_eq!(mask_for(&cpu(6, 2, 0), &[6], 1), Ok(0b1100_0000));
        assert_eq!(mask_for(&cpu(6, 2, 0), &[7], 1), Ok(0b1100_0000)); // the other thread of the same core
        assert_eq!(mask_for(&cpu(8, 1, 0), &[3], 1), Ok(0b1000)); // SMT off
        assert_eq!(mask_for(&cpu(8, 2, 16), &[14], 1), Ok(0b11 << 14)); // hybrid, performance core
        assert_eq!(mask_for(&cpu(32, 2, 0), &[62], 1), Ok(0b11 << 62)); // the last bits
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

    /// Whatever the CPU and the request: never CPU 0, never more than one core, five fast ones stay free.
    #[test]
    fn no_mask_can_starve_the_pc() {
        for fast in 1..=32 {
            for smt in 1..=2 {
                for slow in [0, 4, 16] {
                    let cores = cpu(fast, smt, slow);
                    for gpu in 0..70 {
                        let Ok(m) = mask_for(&cores, &[gpu], 1) else { continue };
                        assert!(m & 1 == 0 && m >> gpu & 1 == 1 && m.count_ones() == smt);
                        let free = cores.iter().filter(|c| c.logical.len() as u32 == smt && c.logical.iter().all(|&x| m >> x & 1 == 0)).count();
                        assert!(free >= 5, "{fast}x{smt}+{slow}, gpu {gpu}");
                    }
                }
            }
        }
    }

    #[test]
    fn fits_only_the_same_cpu_and_gpu_core() {
        let six = cpu(6, 2, 0);
        assert!(fits(Some(0b11 << 6), &six, Some(vec![6])));
        assert!(!fits(Some(0b11 << 6), &six, Some(vec![8]))); // the GPU was moved
        assert!(!fits(Some(0b11 << 6), &six, None)); // its pin was reset
        assert!(!fits(Some(0b11 << 6), &cpu(8, 1, 0), Some(vec![6]))); // SMT was switched off
        assert!(!fits(Some(0b11 << 6), &cpu(4, 2, 0), Some(vec![6]))); // a smaller CPU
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
