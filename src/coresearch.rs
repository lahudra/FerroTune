//! The decision behind the precise affinity search: which cores to measure, how often, and what the numbers
//! allow to say. Knows nothing about drivers; `autoaffinity` supplies the measurement.
//!
//! One run per core proves nothing: heat and background work shift the results by more than the cores differ.
//! So every variant is measured in several rounds, every second round in reverse order, and each result is
//! split into "this variant" + "this round" + noise (a two-way model). What is left over is the noise, and a
//! difference counts only when it is clearly above it. Weak variants drop out after two rounds, the time goes
//! to the close ones, and the search stops as soon as the answer is clear.

use serde::{Deserialize, Serialize};

/// One run of the benchmark.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Sample {
    /// Average frame and the slowest 1%, ms.
    pub avg_ms: f64,
    pub low1_ms: f64,
    /// GPU done → game thread awake: typical and the worst 1%, µs. 0 = not measured (old Windows).
    pub resp_us: f64,
    pub resp99_us: f64,
    /// Longest GPU driver routine (DPC or ISR), µs.
    pub longest_us: f64,
    /// Where the GPU's interrupt work ran: (CPU, percent), most first. Empty = no trace.
    pub split: Vec<(u32, f64)>,
    /// Where the game's main thread was: percent of the frames on every logical CPU.
    #[serde(default)]
    pub main: Vec<f64>,
}

/// Cores the GPU's interrupts may go to, with everything measured on them.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Variant {
    pub cpus: Vec<u32>,
    /// The setting the PC had before the search.
    pub current: bool,
    /// (round, run)
    pub runs: Vec<(usize, Sample)>,
}

/// Can one interrupt be shared by these two CPUs? In the usual interrupt controller mode (xAPIC) of a PC with more
/// than 8 threads only within a cluster of 4: CPU 0-3, 4-7, 8-11... Measured on a Ryzen 5 7500F: 4 + 6 and 8 + 10
/// share the work, with 6 + 8 and 6 + 10 all of it lands on CPU 0.
pub fn same_cluster(a: u32, b: u32) -> bool {
    a / 4 == b / 4
}

/// Did the interrupts go where the setting says? `split` as in `Sample`. No trace = nothing to say against it.
pub fn obeyed(cpus: &[u32], split: &[(u32, f64)]) -> bool {
    cpus.is_empty() || split.is_empty() || split.iter().filter(|s| cpus.contains(&s.0)).map(|s| s.1).sum::<f64>() >= 80.0
}

impl Variant {
    /// In every run. A setting that works only sometimes is no use.
    pub fn works(&self) -> bool {
        self.runs.iter().all(|r| obeyed(&self.cpus, &r.1.split))
    }
}

/// Differences below this (percent) are not worth a setting, however sure they are.
pub const WORTH: f64 = 0.5;
/// How much of a difference in GPU response counts, next to frame times: 5% faster = 1 point.
const RESPONSE_WEIGHT: f64 = 0.2;
/// A gain (with its margin, percent) that is above the noise and worth a setting.
pub fn clear((gain, margin): (f64, f64)) -> bool {
    gain > margin && gain > WORTH
}

/// Noise is never believed to be smaller than this (log units: 0.1%).
const MIN_SIGMA: f64 = 0.001;

/// Two-way fit: value = variant + round + noise.
#[derive(Clone, Debug)]
pub struct Fit {
    /// Per variant, around the overall mean. NaN without runs.
    pub effect: Vec<f64>,
    pub mean: f64,
    n: Vec<usize>,
    sigma: f64,
    df: usize,
}

/// Two-sided 99% point of Student's t.
fn t99(df: usize) -> f64 {
    const T: [f64; 10] = [63.66, 9.92, 5.84, 4.60, 4.03, 3.71, 3.50, 3.36, 3.25, 3.17];
    match df {
        0 => f64::INFINITY,
        1..=10 => T[df - 1],
        11..=15 => 3.11,
        16..=25 => 2.92,
        26..=40 => 2.78,
        _ => 2.70,
    }
}

impl Fit {
    pub fn new(points: &[(usize, usize, f64)], variants: usize) -> Fit {
        let rounds = points.iter().map(|p| p.1 + 1).max().unwrap_or(0);
        let mean = points.iter().map(|p| p.2).sum::<f64>() / points.len().max(1) as f64;
        let mut effect = vec![0.0; variants];
        let mut round = vec![0.0; rounds];
        let mut n = vec![0usize; variants];
        points.iter().for_each(|p| n[p.0] += 1);
        // Alternating means converge to the least-squares fit, also when variants dropped out early.
        for _ in 0..500 {
            for (r, b) in round.iter_mut().enumerate() {
                let (s, k) = points.iter().filter(|p| p.1 == r).fold((0.0, 0), |a, p| (a.0 + p.2 - mean - effect[p.0], a.1 + 1));
                *b = if k > 0 { s / k as f64 } else { 0.0 };
            }
            for (v, a) in effect.iter_mut().enumerate() {
                let s: f64 = points.iter().filter(|p| p.0 == v).map(|p| p.2 - mean - round[p.1]).sum();
                *a = if n[v] > 0 { s / n[v] as f64 } else { f64::NAN };
            }
        }
        let used = n.iter().filter(|&&k| k > 0).count();
        let df = (points.len() + 1).saturating_sub(used + rounds);
        let rss: f64 = points.iter().map(|p| (p.2 - mean - round[p.1] - effect[p.0]).powi(2)).sum();
        let sigma = if df > 0 { (rss / df as f64).sqrt().max(MIN_SIGMA) } else { f64::INFINITY };
        Fit { effect, mean, n, sigma, df }
    }

    /// How much better (lower) `a` is than `b`, and how far off that may be, percent.
    pub fn gain(&self, a: usize, b: usize) -> (f64, f64) {
        let gain = ((self.effect[b] - self.effect[a]).exp() - 1.0) * 100.0;
        if a == b {
            return (0.0, 0.0);
        }
        let margin = t99(self.df) * self.sigma * (1.0 / self.n[a] as f64 + 1.0 / self.n[b] as f64).sqrt() * 100.0;
        (gain, margin)
    }

    /// `a` is better than `b` by enough to matter and by more than the noise.
    pub fn beats(&self, a: usize, b: usize) -> bool {
        clear(self.gain(a, b))
    }

    /// The same differences, judged with what another series on this PC says about the noise as well. Never less noise
    /// than this series has by itself.
    fn with_noise_of(mut self, other: &Fit) -> Fit {
        let part = |f: &Fit| if f.sigma.is_finite() && f.n.iter().any(|&n| n > 0) { (f.sigma.powi(2) * f.df as f64, f.df) } else { (0.0, 0) };
        let ((a, m), (b, n)) = (part(&self), part(other));
        if m + n > 0 {
            let own = if m > 0 { self.sigma } else { 0.0 };
            (self.sigma, self.df) = (((a + b) / (m + n) as f64).sqrt().max(own), m + n);
        }
        self
    }

    /// More runs would not change what can be said about this pair. `equal`: a difference that is surely smaller
    /// than this (percent) is none.
    fn settled(&self, a: usize, b: usize, equal: f64) -> bool {
        let (gain, margin) = self.gain(a, b);
        margin <= WORTH || gain.abs() > margin + WORTH || gain.abs() + margin <= equal
    }

    /// Run-to-run noise, percent.
    pub fn noise(&self) -> f64 {
        self.sigma * 100.0
    }

    /// The variant's value with the rounds' ups and downs taken out (for logarithms: back in its unit).
    pub fn value(&self, v: usize) -> f64 {
        (self.mean + self.effect[v]).exp()
    }
}

/// Fit of one number of the runs (its logarithm).
pub fn fit_of(variants: &[Variant], f: impl Fn(&Sample) -> f64) -> Fit {
    let points: Vec<_> = variants.iter().enumerate().flat_map(|(i, v)| v.runs.iter().map(move |r| (i, r.0, &r.1))).map(|(i, r, s)| (i, r, f(s).max(1e-9).ln())).collect();
    Fit::new(&points, variants.len())
}

/// The overall score: frame times (average and 1% low alike), plus a share of the GPU response.
pub fn score(variants: &[Variant]) -> Fit {
    let response = variants.iter().flat_map(|v| &v.runs).all(|r| r.1.resp_us > 0.0);
    fit_of(variants, |s| (s.avg_ms * s.low1_ms).sqrt() * if response { s.resp_us.powf(RESPONSE_WEIGHT) } else { 1.0 })
}

#[derive(Clone, Debug)]
pub struct Answer {
    /// The variant to use. The current one if nothing is clearly better.
    pub pick: usize,
    pub single: Option<usize>,
    pub pair: Option<usize>,
}

/// Best of the variants with `n` CPUs. Only those that stayed to the end compete: more runs, less luck.
fn best(variants: &[Variant], fit: &Fit, n: usize) -> Option<usize> {
    let fits = |v: &Variant| v.cpus.len() == n && v.works();
    let most = variants.iter().filter(|v| fits(v)).map(|v| v.runs.len()).max()?;
    (0..variants.len()).filter(|&i| fits(&variants[i]) && most > 0 && variants[i].runs.len() == most).min_by(|&a, &b| fit.effect[a].total_cmp(&fit.effect[b]))
}

pub fn answer(variants: &[Variant], fit: &Fit) -> Answer {
    let (single, pair) = (best(variants, fit, 1), best(variants, fit, 2));
    let current = variants.iter().position(|v| v.current);
    // Two cores have to earn it: a tie leaves one more core free of interrupts.
    let new = match (single, pair) {
        (Some(s), Some(p)) if fit.beats(p, s) => Some(p),
        (s, p) => s.or(p),
    };
    let pick = match (current, new) {
        (Some(c), Some(n)) if !fit.beats(n, c) => c,
        (c, n) => n.or(c).unwrap_or(0),
    };
    Answer { pick, single, pair }
}

/// Runs the whole search. `singles`: cores worth trying, best guess first. `measure(cpus, current, left)` sets
/// the GPU to these CPUs and runs the benchmark; `left` = runs still to come at most, this one included.
/// `equal`: see `Fit::settled`.
pub fn search(current: Vec<u32>, current_is_single: bool, singles: &[u32], pairs: bool, (rounds, equal): (usize, f64), mut measure: impl FnMut(&Variant, usize) -> Result<Sample, String>) -> Result<Vec<Variant>, String> {
    const KEEP: usize = 2; // of each kind, after the second round
    let mut variants = vec![Variant { cpus: current, current: true, runs: vec![] }];
    // The same setting under two names would only compete with itself.
    let is_current = |cpus: &[u32], v: &Variant| current_is_single && v.cpus == cpus;
    variants.extend(singles.iter().filter(|&&c| !is_current(&[c], &variants[0])).map(|&c| Variant { cpus: vec![c], ..Default::default() }).collect::<Vec<_>>());
    let n_pairs = if pairs { [0, 0, 1, 3][singles.len().min(3)] } else { 0 };
    let rounds = rounds.max(2);
    let all = variants.len() + n_pairs;
    let finalists = all.min(1 + 2 * KEEP);
    let mut left = all * 2 + finalists * (rounds - 2);
    let mut active: Vec<usize> = (0..variants.len()).collect();
    for round in 0..rounds {
        if round % 2 == 1 {
            active.reverse(); // a PC that slowly warms up must not favour whoever goes first
        }
        for &i in &active {
            let s = measure(&variants[i], left)?;
            variants[i].runs.push((round, s));
            left = left.saturating_sub(1);
        }
        active.sort();
        if round == 0 && n_pairs > 0 {
            // The best cores so far, two at a time.
            let f = score(&variants);
            let mut top: Vec<usize> = (0..variants.len()).filter(|&i| variants[i].cpus.len() == 1 && singles.contains(&variants[i].cpus[0])).collect();
            top.sort_by(|&a, &b| f.effect[a].total_cmp(&f.effect[b]));
            let cpu = |i: usize| variants[i].cpus[0];
            let mut two: Vec<Vec<u32>> = Vec::new();
            for (n, &a) in top.iter().enumerate() {
                two.extend(top[n + 1..].iter().map(|&b| vec![cpu(a).min(cpu(b)), cpu(a).max(cpu(b))]));
            }
            // Pairs that can work come first; the others only work on PCs with a newer interrupt controller mode.
            two.sort_by_key(|p| !same_cluster(p[0], p[1]));
            two.truncate(n_pairs);
            let mut across = true;
            for cpus in two {
                let apart = !same_cluster(cpus[0], cpus[1]);
                if is_current(&cpus, &variants[0]) || (apart && !across) {
                    left = left.saturating_sub(2);
                    continue;
                }
                let mut v = Variant { cpus, ..Default::default() };
                v.runs.push((0, measure(&v, left)?));
                left = left.saturating_sub(1);
                if v.works() {
                    active.push(variants.len());
                } else {
                    left = left.saturating_sub(1); // no second run for a setting that does nothing
                    across &= !apart;
                }
                variants.push(v);
            }
        }
        if round == 0 {
            continue;
        }
        let f = score(&variants);
        if round == 1 {
            let mut keep = vec![0];
            for n in [1, 2] {
                let mut kind: Vec<usize> = (1..variants.len()).filter(|&i| variants[i].cpus.len() == n && variants[i].works()).collect();
                kind.sort_by(|&a, &b| f.effect[a].total_cmp(&f.effect[b]));
                keep.extend(kind.into_iter().take(KEEP));
            }
            keep.sort();
            active = keep;
            left = active.len() * (rounds - 2);
            continue;
        }
        // Enough when both questions have an answer: better than now? one core or two?
        let a = answer(&variants, &f);
        let vs_now = a.single.iter().chain(&a.pair).all(|&i| f.settled(i, 0, equal));
        let one_or_two = match (a.single, a.pair) {
            (Some(s), Some(p)) => f.settled(p, s, equal),
            _ => true,
        };
        if vs_now && one_or_two {
            break;
        }
    }
    Ok(variants)
}

/// How many runs `versus` takes at most.
pub fn versus_runs(rounds: usize) -> usize {
    rounds.max(4) * 2
}

/// With something against without it, taking turns: `measure(with, left)`. How much better (percent) it is with it, and
/// how far off that may be. `before`: the search so far. A handful of runs alone says little about the noise.
pub fn versus(before: &[Variant], (rounds, equal): (usize, f64), mut measure: impl FnMut(bool, usize) -> Result<Sample, String>) -> Result<(f64, f64), String> {
    let noise = score(before);
    let mut two = [Variant::default(), Variant::default()];
    let mut left = versus_runs(rounds);
    let mut round = 0;
    loop {
        // Every second round in reverse order, as in the search.
        for with in [round % 2 == 1, round % 2 == 0] {
            two[usize::from(with)].runs.push((round, measure(with, left)?));
            left -= 1;
        }
        round += 1;
        let fit = score(&two).with_noise_of(&noise);
        if left == 0 || round >= 3 && fit.settled(1, 0, equal) {
            return Ok(fit.gain(1, 0));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic noise around 0, standard deviation about 1.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> f64 {
            (0..12)
                .map(|_| {
                    self.0 ^= self.0 << 13;
                    self.0 ^= self.0 >> 7;
                    self.0 ^= self.0 << 17;
                    (self.0 >> 11) as f64 / (1u64 << 53) as f64
                })
                .sum::<f64>()
                - 6.0
        }
    }

    /// A PC where `cost(cpus)` is the truth in percent, with noise and a drift per run (percent).
    fn pc(seed: u64, current: &[u32], singles: &[u32], noise: f64, drift: f64, cost: impl Fn(&[u32]) -> f64) -> (Vec<Variant>, Answer, usize) {
        let mut rng = Rng(seed * 7919 + 13);
        let mut runs = 0;
        let mut last_left = usize::MAX;
        let v = search(current.to_vec(), true, singles, true, (6, WORTH), |v, left| {
            assert!(left >= 1 && left <= last_left, "{left} after {last_left}");
            last_left = left;
            let k = 1.0 + (cost(&v.cpus) + rng.next() * noise + drift * runs as f64) / 100.0;
            runs += 1;
            Ok(Sample { avg_ms: 1.6 * k, low1_ms: 4.4 * k, resp_us: 26.0, ..Default::default() })
        })
        .unwrap();
        let a = answer(&v, &score(&v));
        (v, a, runs)
    }

    #[test]
    fn finds_the_better_core_through_drift() {
        for seed in 1..60 {
            // CPU 8 is 2% better than everything else; the PC gets 0.1% slower with every run.
            let (v, a, _) = pc(seed, &[6], &[6, 8, 10], 0.2, 0.1, |c| if c == [8] { 0.0 } else { 2.0 });
            assert_eq!(v[a.pick].cpus, [8], "seed {seed}");
            let (gain, margin) = score(&v).gain(a.pick, 0);
            assert!((gain - 2.0).abs() < 0.8 && margin < 1.5, "seed {seed}: {gain} {margin}");
        }
    }

    #[test]
    fn two_cores_win_only_when_they_are_better() {
        let mut wrong = 0;
        for seed in 1..60 {
            let (v, a, _) = pc(seed, &[], &[6, 8, 10], 0.2, 0.0, |c| if c == [6, 10] { 0.0 } else { 2.0 });
            assert_eq!(v[a.pick].cpus, [6, 10], "seed {seed}");
            // Two cores like any one, all better than no setting: one is enough.
            let (v, a, _) = pc(seed, &[], &[6, 8, 10], 0.2, 0.0, |c| if c.is_empty() { 2.0 } else { 0.0 });
            wrong += usize::from(v[a.pick].cpus.len() != 1);
        }
        assert!(wrong <= 1, "{wrong}");
    }

    /// Equal cores, real-world noise: the current setting stays, and no time is wasted on certainty.
    #[test]
    fn equal_cores_change_nothing() {
        let mut changed = 0;
        for seed in 1..200 {
            let (v, a, runs) = pc(seed, &[6], &[6, 8, 10], 0.3, 0.05, |_| 0.0);
            changed += usize::from(!v[a.pick].current);
            assert!(runs <= 6 * 2 + 5 * 4, "{runs}");
        }
        assert!(changed <= 2, "{changed} of 199 searches saw a difference that is not there");
    }

    /// Equal cores, nobody asks for the last half percent: the same answer, sooner.
    #[test]
    fn certainly_equal_is_enough() {
        let runs = |equal: f64| {
            let (mut n, mut changed) = (0, 0);
            for seed in 1..60 {
                let mut rng = Rng(seed * 7919 + 13);
                let v = search(vec![6], true, &[6, 8, 10], true, (6, equal), |_, _| {
                    n += 1;
                    let k = 1.0 + rng.next() * 0.003;
                    Ok(Sample { avg_ms: 1.6 * k, low1_ms: 4.4 * k, resp_us: 26.0, ..Default::default() })
                })
                .unwrap();
                changed += usize::from(!v[answer(&v, &score(&v)).pick].current);
            }
            (n, changed)
        };
        let (long, short) = (runs(WORTH), runs(1.0));
        eprintln!("{long:?} {short:?}");
        assert!(short.0 * 10 < long.0 * 9 && short.1 <= 1, "{long:?} {short:?}");
    }

    /// A setting the driver ignores is never recommended, however good its numbers, and gets no more time.
    #[test]
    fn ignored_settings_cannot_win() {
        let v = search(vec![6], true, &[6, 8, 10], true, (6, WORTH), |v, _| {
            let lost = v.cpus.len() == 2 && v.cpus.contains(&6);
            let k = if lost { 0.9 } else { 1.0 };
            let split = if lost { vec![(0, 100.0)] } else { v.cpus.iter().map(|&c| (c, 100.0 / v.cpus.len() as f64)).collect() };
            Ok(Sample { avg_ms: 1.6 * k, low1_ms: 4.4 * k, resp_us: 26.0, split, ..Default::default() })
        })
        .unwrap();
        let a = answer(&v, &score(&v));
        assert!(v[a.pick].current);
        assert_eq!(v[a.pair.unwrap()].cpus, [8, 10]);
        for x in v.iter().filter(|x| x.cpus.len() == 2 && x.cpus.contains(&6)) {
            assert_eq!(x.runs.len(), 1);
        }
        // One pair across clusters was enough to see that they do not work here.
        assert_eq!(v.iter().filter(|x| x.cpus.len() == 2 && !same_cluster(x.cpus[0], x.cpus[1])).count(), 1);
        assert!(same_cluster(4, 6) && same_cluster(8, 10) && !same_cluster(6, 8) && !same_cluster(6, 10));
        assert!(obeyed(&[], &[(0, 100.0)]) && obeyed(&[6], &[]) && obeyed(&[8, 10], &[(10, 60.0), (8, 40.0)]));
    }

    /// Every core tested, no game scan: the cores the game runs on (2, 4) are worse and drop out by themselves.
    #[test]
    fn game_cores_lose_without_a_scan() {
        for seed in 1..60 {
            let (v, a, runs) = pc(seed, &[6], &[4, 2, 10, 8, 6], 0.2, 0.05, |c| if c.contains(&2) || c.contains(&4) { 2.0 } else { 0.0 });
            assert!(!v[a.pick].cpus.iter().any(|c| [2, 4].contains(c)), "seed {seed}: {:?}", v[a.pick].cpus);
            assert!(runs <= 8 * 2 + 5 * 4, "{runs}");
        }
    }

    #[test]
    fn variants_are_not_measured_twice() {
        // The current setting is one of the singles, then one of the pairs.
        let (v, ..) = pc(1, &[8], &[6, 8, 10], 0.1, 0.0, |_| 0.0);
        assert_eq!(v.len(), 6); // 6, 8, 10 and three pairs
        assert_eq!(v.iter().filter(|x| x.cpus == [8]).count(), 1);
        let (v, ..) = pc(1, &[6, 8], &[6, 8, 10], 0.1, 0.0, |_| 0.0);
        assert_eq!(v.iter().filter(|x| x.cpus == [6, 8]).count(), 1);
        // One candidate, no pair possible.
        let (v, a, _) = pc(1, &[], &[6], 0.1, 0.0, |c| if c.is_empty() { 3.0 } else { 0.0 });
        assert_eq!((v.len(), a.pair, v[a.pick].cpus.clone()), (2, None, vec![6]));
    }

    /// Equal frame times: the faster GPU response decides, if it is clearly faster.
    #[test]
    fn response_counts_when_frames_are_equal() {
        let run = |fast: f64| {
            let mut rng = Rng(5);
            let v = search(vec![6], true, &[6, 8], false, (6, WORTH), |v, _| {
                let n = 1.0 + rng.next() * 0.001;
                Ok(Sample { avg_ms: 1.6 * n, low1_ms: 4.4 * n, resp_us: if v.cpus == [8] { fast } else { 26.0 }, ..Default::default() })
            })
            .unwrap();
            let a = answer(&v, &score(&v));
            v[a.pick].cpus.clone()
        };
        assert_eq!(run(22.0), [8]);
        assert_eq!(run(25.8), [6]);
    }

    /// Turns on one core: no difference is never called one, a real one is found, and the runs add up.
    #[test]
    fn taking_turns_finds_only_what_is_there() {
        let (mut wrong, mut missed) = (0, 0);
        for seed in 1..300 {
            let (before, ..) = pc(seed, &[6], &[6, 8, 10], 0.3, 0.05, |_| 0.0);
            let mut rng = Rng(seed * 104_729 + 7);
            let mut run = |truth: f64| {
                let (mut n, mut last) = (0, versus_runs(6) + 1);
                let r = versus(&before, (6, 1.0), |with, left| {
                    assert!(left + 1 == last && left >= 1);
                    (n, last) = (n + 1, left);
                    let k = 1.0 + (if with { -truth } else { 0.0 } + rng.next() * 0.3 + n as f64 * 0.05) / 100.0;
                    Ok(Sample { avg_ms: 1.6 * k, low1_ms: 4.4 * k, resp_us: 26.0, ..Default::default() })
                })
                .unwrap();
                assert!((6..=versus_runs(6)).contains(&n) && n % 2 == 0);
                r
            };
            wrong += usize::from(clear(run(0.0)));
            let (gain, margin) = run(2.0);
            missed += usize::from(!clear((gain, margin)) || (gain - 2.0).abs() > 1.0);
            assert!(!clear(run(-2.0)));
        }
        assert!(wrong <= 3 && missed <= 3, "of 299: {wrong} false, {missed} missed");
        // Without any noise known, nothing is certain.
        let s = || Ok(Sample { avg_ms: 1.0, low1_ms: 1.0, ..Default::default() });
        assert_eq!(versus(&[], (3, 1.0), |_, _| s()).unwrap().0, 0.0);
        assert_eq!(versus(&[], (3, 1.0), |with, _| if with { Err("stop".into()) } else { s() }).unwrap_err(), "stop");
    }

    #[test]
    fn an_error_stops_the_search() {
        let mut n = 0;
        let r = search(vec![6], true, &[6, 8], true, (6, WORTH), |_, _| {
            n += 1;
            if n == 3 { Err("stop".into()) } else { Ok(Sample { avg_ms: 1.0, low1_ms: 1.0, ..Default::default() }) }
        });
        assert_eq!(r.unwrap_err(), "stop");
        assert_eq!(n, 3);
    }
}
