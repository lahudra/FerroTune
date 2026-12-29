//! Wires the "Latency & cores" page: DPC/ISR meter and AutoAffinity.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::autoaffinity::{self, Assign, Core, Health, Live, Plan, SearchOut};
use crate::irq::Kind;
use crate::latency::{self, Report};
use crate::sys::l;
use crate::{AaNow, AppWindow, BenchRow, CoreRow, LatRow};

fn us(v: f64) -> String {
    if v <= 0.0 { "—".into() } else { format!("{v:.0} µs") }
}

/// Time spent in a driver: minutes of it after a long measurement.
fn spent(ms: f64) -> String {
    if ms >= 10_000.0 { format!("{:.0} s", ms / 1000.0) } else { format!("{ms:.1} ms") }
}

/// Runs that could be felt, per minute.
fn long_per_min(r: &Report) -> f64 {
    r.long_runs as f64 * 60.0 / r.secs.max(1.0)
}

/// How many runs could be felt, and how often: that is what measurements of different length can be compared by.
fn long_runs(r: &Report) -> String {
    let often = long_per_min(r);
    if r.long_runs == 0 {
        "0".into()
    } else if often >= 1.0 {
        format!("{} ({often:.1}/{})", r.long_runs, l("мин", "min"))
    } else {
        format!("{} ({} {:.0} {})", r.long_runs, l("раз в", "every"), 1.0 / often, l("мин", "min"))
    }
}

/// 0 = good, 1 = so-so, 2 = bad, and in words. The worst run decides, but the longer the measurement, the surer it meets a
/// slightly long one: one of those every five minutes or less often is nothing to worry about.
fn judge(r: &Report) -> (i32, String) {
    match latency::verdict(r.max_dpc_us.max(r.max_isr_us)) {
        0 => (0, l("Отлично: ни один драйвер не задерживает систему надолго.", "Great: no driver holds the system up for long.").into()),
        1 if r.secs >= 300.0 && long_per_min(r) <= 0.2 => (0, format!("{} {} {} {}.", l("Отлично: задержек дольше 500 мкс всего", "Great: delays over 500 µs:"), r.long_runs, l("за", "in"), clock(r.secs.round()))),
        1 => (1, l("Нормально, но есть заметные задержки: посмотри на верх списка.", "OK, but there are noticeable delays: check the top of the list.").into()),
        bad => (bad, l("Есть драйвер с долгими задержками (больше 1 мс): это может давать фризы, треск звука и рывки мыши.", "A driver runs for over 1 ms at a time: this can cause stutter, audio crackle and mouse hitches.").into()),
    }
}

/// "2:35", "1:02:35"
fn clock(secs: f64) -> String {
    let s = secs as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// A finished measurement.
fn show_report(ui: &AppWindow, r: &Report) {
    show_numbers(ui, r);
    ui.set_lat_verify(verify(r).into());
}

fn show_numbers(ui: &AppWindow, r: &Report) {
    let rows: Vec<LatRow> = r
        .drivers
        .iter()
        .take(15)
        .map(|d| LatRow {
            module: d.module.clone().into(),
            friendly: latency::friendly(&d.module).into(),
            dpc: us(d.dpc_max_us).into(),
            isr: us(d.isr_max_us).into(),
            count: (d.dpc_count + d.isr_count).to_string().into(),
            total: spent(d.dpc_total_ms + d.isr_total_ms).into(),
            level: latency::verdict(d.max_us()),
        })
        .collect();
    ui.set_lat_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_lat_max_dpc(us(r.max_dpc_us).into());
    ui.set_lat_max_isr(us(r.max_isr_us).into());
    ui.set_lat_p999(if r.dpc999_us > 0.0 { format!("{:.1} µs", r.dpc999_us) } else { "—".into() }.into());
    ui.set_lat_long(long_runs(r).into());
    let (level, words) = judge(r);
    ui.set_lat_verdict(level);
    ui.set_lat_verdict_text(words.into());
    let pct: Vec<f64> = (0..r.cpus.len()).map(|i| r.cpu_percent(i)).collect();
    let (busiest, max) = pct.iter().enumerate().fold((0, 0.0f64), |b, (i, &v)| if v > b.1 { (i, v) } else { b });
    let loads: Vec<f32> = pct.iter().map(|&v| (v / max.max(0.01)) as f32).collect();
    ui.set_lat_cpu_loads(ModelRc::new(VecModel::from(loads)));
    ui.set_lat_cpu_note(
        format!(
            "{} CPU {busiest}: {max:.2}% {}",
            l("Столбики: сколько времени каждый логический CPU тратит на DPC и прерывания. Больше всех", "Bars: how much time each logical CPU spends in DPCs and interrupts. Busiest is"),
            l("времени.", "of its time.")
        )
        .into(),
    );
}

/// Where the GPU's and USB's interrupt work really ran, against what the registry asks for.
fn verify(r: &Report) -> String {
    let devs = crate::irq::devices();
    let mask_of = |kind: crate::irq::Kind| devs.iter().filter(|d| d.kind == kind).fold(0u64, |m, d| m | d.settings.cpus);
    verify_masks(r, mask_of(crate::irq::Kind::Gpu), mask_of(crate::irq::Kind::Usb), mask_of(crate::irq::Kind::Net))
}

fn verify_masks(r: &Report, gpu: u64, usb: u64, net: u64) -> String {
    let mut groups: Vec<(&str, &[&str], u64)> = vec![
        (l("Видеокарта", "GPU"), &["nvlddmkm", "amdkmdag", "atikmdag", "igdkmd", "dxgkrnl"], gpu),
        // USB 3 is a KMDF driver: its ISR/DPC routines live in Wdf01000.sys (shared with other KMDF drivers).
        ("USB", &["usbxhci", "ucx01000", "wdf01000"], usb),
    ];
    if net != 0 {
        groups.push((l("Сеть", "Network"), &["ndis", "netadaptercx", "wdf01000"], net));
    }
    let mut lines = Vec::new();
    for (name, mods, mask) in groups {
        let mut per_cpu: Vec<(usize, f64)> = r
            .cpu_modules
            .iter()
            .enumerate()
            .map(|(cpu, m)| (cpu, m.iter().filter(|(k, _)| mods.iter().any(|p| k.starts_with(p))).map(|(_, v)| v).sum::<f64>()))
            .filter(|(_, v)| *v > 0.0)
            // Newer network drivers share Wdf01000 with USB: work on the other one's core is not this one's mistake.
            .filter(|(c, _)| !mods.contains(&"wdf01000") || mask == 0 || *c > 63 || ((usb | net) & !mask) >> c & 1 == 0)
            .collect();
        let total: f64 = per_cpu.iter().map(|(_, v)| v).sum();
        if total <= 0.0 {
            lines.push(format!("{name}: {}", l("за время замера не работала", "no activity during the measurement")));
            continue;
        }
        per_cpu.sort_by(|a, b| b.1.total_cmp(&a.1));
        let actual = per_cpu.iter().take(4).map(|(c, v)| format!("CPU {c} {:.0}%", v / total * 100.0)).collect::<Vec<_>>().join(", ");
        let wanted = if mask == 0 {
            l("в реестре не задано (решает Windows)", "not set in the registry (Windows decides)").to_string()
        } else {
            let cpus: Vec<String> = (0..64).filter(|i| mask >> i & 1 == 1).map(|i| i.to_string()).collect();
            format!("{} CPU {}", l("задано", "set to"), cpus.join("+"))
        };
        let inside: f64 = per_cpu.iter().filter(|(c, _)| *c < 64 && mask >> c & 1 == 1).map(|(_, v)| v).sum();
        // Wdf01000 is shared: a network card or a USB controller nobody pinned adds its own work to this
        // group, and an idle mouse next to a busy download leaves only that. So it is explained, never called a failure.
        let shared = mods.contains(&"wdf01000");
        let mark = if mask == 0 { "·" } else if inside / total >= 0.95 { "✓" } else if shared { "·" } else { "✕" };
        let wanted = if mark == "·" && mask != 0 {
            let why = if inside / total >= 0.5 {
                l("остальное могут занимать сетевая карта и незакреплённые порты USB", "the rest may be the network card and USB ports that are not pinned")
            } else {
                l("сеть и USB здесь не различить: повтори замер, двигая мышь и качая что-нибудь", "network and USB look the same here: repeat it while moving the mouse and downloading something")
            };
            format!("{wanted} · {why}")
        } else {
            wanted
        };
        lines.push(format!("{mark} {name}: {actual} · {wanted}"));
    }
    lines.join("\n")
}

/// What was found, waiting for "Apply": by the scan or by the benchmark.
enum Found {
    Scan(Plan),
    Bench(SearchOut),
}

thread_local! {
    /// UI thread only.
    static FOUND: RefCell<Option<Found>> = const { RefCell::new(None) };
}

impl Found {
    /// Every core as it was measured.
    fn cores(&self) -> Vec<Core> {
        match self {
            Found::Scan(p) => p.cores.clone(),
            Found::Bench(o) if o.cores.is_empty() => autoaffinity::topology(), // a result of an older version
            Found::Bench(o) => o.cores.clone(),
        }
    }

    /// What "Apply" sets, for the picked row.
    fn assign(&self, ui: &AppWindow, pc: &Live) -> Assign {
        match self {
            Found::Bench(o) => o.assign(ui.get_pb_sel().max(0) as usize, pc),
            Found::Scan(p) => p.assign(pc),
        }
    }

    /// The game's cores.
    fn game(&self, pc: &Live) -> Vec<u32> {
        match self {
            Found::Scan(p) => p.avoid.clone(),
            Found::Bench(o) => o.avoid.clone().unwrap_or_else(|| pc.game.clone()),
        }
    }

    /// The CPU to close to programs for the GPU, if that is worth it, and why (not). None: the user does not want it.
    fn closing(&self, ui: &AppWindow, pc: &Live) -> Option<(Option<u32>, String)> {
        if !ui.get_aa_reserve() || !ui.get_aa_reserve_no().is_empty() {
            return None;
        }
        let (gpu, tested) = match self {
            Found::Scan(p) => (p.gpu.clone(), p.closed),
            Found::Bench(o) => (o.rows.get(ui.get_pb_sel().max(0) as usize).map(|r| r.cpus.clone()).unwrap_or_default(), o.closed),
        };
        let cores = self.cores();
        let possible = gpu.first().filter(|_| !made_up()).map_or(Ok(()), |&cpu| crate::reserve::check(&cores, cpu).map(|_| ()));
        Some(autoaffinity::worth_closing(&cores, &gpu, &self.game(pc), possible, tested))
    }
}

/// Cores as tiles: who works where. `a`: as it would be after "Apply"; without it as it is set now.
/// `alone`: the GPU's CPU is closed to programs, the other thread of its core is not.
fn show_map(ui: &AppWindow, cores: &[Core], pc: &Live, a: Option<&Assign>, game: &[u32], alone: bool) {
    let top = cores.iter().map(|c| c.score).fold(0.0, f64::max);
    let classes = || cores.iter().map(|c| c.sched_class);
    let (best, alike) = (classes().max().unwrap_or(0), classes().max() == classes().min());
    let fast = cores.iter().map(|c| c.efficiency).max().unwrap_or(0);
    // (what, its colour on the map, its cores)
    let at: Vec<(&str, i32, u64)> = pc
        .all()
        .map(|d| {
            let cpus = a.and_then(|a| a.set.iter().find(|s| s.instance == d.instance)).map_or(d.settings.cpus, |s| s.set.cpus);
            let (what, kind) = match d.kind {
                Kind::Gpu => (l("видеокарта", "GPU"), 3),
                Kind::Net => (l("сеть", "network"), 5),
                _ if d.has_mouse && d.has_keyboard => (l("мышь, клава", "mouse, keyb."), 4),
                _ if d.has_mouse => (l("мышь", "mouse"), 4),
                _ => (l("клавиатура", "keyboard"), 4),
            };
            (what, kind, cpus)
        })
        .collect();
    // The GPU took a thread of the game's cores: what is free belongs to the game in return.
    let swapped = alone && at.iter().any(|x| x.1 == 3 && game.iter().any(|&g| g < 64 && x.2 >> g & 1 == 1));
    let rows: Vec<CoreRow> = cores
        .iter()
        .map(|c| {
            let here: Vec<&(&str, i32, u64)> = at.iter().filter(|x| c.logical.iter().any(|&cpu| cpu < 64 && x.2 >> cpu & 1 == 1)).collect();
            let (role, kind) = match here.as_slice() {
                [] if c.logical.contains(&0) => ("Windows".to_string(), 1),
                [] if game.contains(&c.target()) || swapped && c.efficiency == fast => (l("игра", "game").to_string(), 2),
                [] => (l(if c.efficiency < fast { "экономное" } else { "свободно" }, if c.efficiency < fast { "efficiency" } else { "free" }).to_string(), 0),
                // Closed for the GPU, but the game still has the other thread.
                [(_, 3, _)] if alone && c.logical.len() > 1 && game.contains(&c.target()) => (l("видео + игра", "GPU + game").to_string(), 3),
                v => (v.iter().map(|x| x.0).collect::<Vec<_>>().join(", "), v[0].1),
            };
            let cpu = c.logical.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ");
            CoreRow {
                title: format!("CPU {cpu}").into(),
                role: role.into(),
                kind,
                note: if top > 0.0 { format!("{:.0}% · {:.1}%", c.score / top * 100.0, c.irq_load).into() } else { SharedString::new() },
                preferred: c.sched_class == best && !alike,
            }
        })
        .collect();
    ui.set_aa_map(ModelRc::new(VecModel::from(rows)));
    ui.set_aa_map_after(a.is_some_and(|a| !a.set.is_empty()));
    ui.set_aa_map_measured(top > 0.0);
}

/// Everything about the result on the page, for the picked row and the state of the checkbox.
fn show_found(ui: &AppWindow) {
    FOUND.with(|f| {
        let f = f.borrow();
        let Some(f) = f.as_ref() else { return };
        let pc = live();
        let a = f.assign(ui, &pc);
        let (verdict, mut details) = match f {
            Found::Scan(p) => (p.verdict(&pc), p.reason()),
            Found::Bench(o) => {
                // The first line is the answer; the rest are details under it.
                let (verdict, details) = o.note.split_once('\n').unwrap_or((&o.note, ""));
                let back = l("Исходная настройка возвращена.", "The original setting is back.");
                (verdict.to_string(), format!("{details}\n{back}"))
            }
        };
        let closing = f.closing(ui, &pc);
        let own = closing.as_ref().and_then(|c| c.0);
        if let Some((_, why)) = closing {
            details = format!("{why}\n{details}");
        }
        show_map(ui, &f.cores(), &pc, Some(&a), &f.game(&pc), own.is_some());
        // Everything in place already: from now on FerroTune notices when a new driver moves it.
        if a.set.is_empty() && !a.keep.is_empty() && !made_up() {
            autoaffinity::remember(&a);
            if !ui.get_aa_lost().is_empty() {
                show_now(ui); // the change was for the better
            }
        }
        ui.set_aa_verdict(verdict.into());
        ui.set_aa_details(details.trim().into());
        let mut plan: Vec<String> = a.set.iter().map(|s| s.line()).collect();
        let closed = crate::reserve::current().filter(|_| !made_up()).unwrap_or(0);
        let want = own.map_or(0, |cpu| crate::reserve::check(&f.cores(), cpu).unwrap_or(1 << cpu));
        if want & !closed != 0 {
            plan.push(format!("{}: {}", crate::reserve::names(want & !closed), l("закрыт от программ", "closed to programs")));
        }
        if closed & !want != 0 {
            plan.push(format!("{}: {}", crate::reserve::names(closed & !want), l("снова открыт для программ", "open to programs again")));
        }
        ui.set_aa_plan(plan.join("\n").into());
        ui.set_aa_stay(a.stay.join("\n").into());
        ui.set_aa_ready(true);
    });
}

/// The devices as they are right now, in the background: asking Windows about every device takes a moment.
pub fn show_now(ui: &AppWindow) {
    crate::reserve_page::reload(ui);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let pc = live();
        let (now, cores) = (autoaffinity::now(&pc), autoaffinity::topology());
        let tip = autoaffinity::usb_tip(&crate::irq::devices()).unwrap_or_default();
        let no_closing = if made_up() { String::new() } else { crate::reserve::possible(&cores).err().unwrap_or_default() };
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let lost: Vec<String> = now.iter().filter(|n| n.health == Health::Lost).map(|n| short_name(&n.dev)).collect();
            ui.set_aa_lost(lost.join(", ").into());
            ui.set_aa_tip(tip.into());
            ui.set_aa_reserve_no(no_closing.into());
            ui.set_aa_bench_helps(autoaffinity::benchmark_helps(&cores));
            ui.set_aa_now(ModelRc::new(VecModel::from(now.iter().map(now_row).collect::<Vec<_>>())));
            if FOUND.with(|f| f.borrow().is_none()) {
                show_map(&ui, &cores, &pc, None, &pc.game, !made_up() && crate::reserve::follows_gpu());
            }
        });
    });
}

fn short_name(d: &crate::irq::Device) -> String {
    if d.kind == Kind::Usb { autoaffinity::usb_names(d) } else { d.name.clone() }
}

fn now_row(n: &autoaffinity::Now) -> AaNow {
    let d = &n.dev;
    let (icon, role) = match d.kind {
        Kind::Gpu => ("gpu", l("Видеокарта", "GPU")),
        Kind::Net => ("network", l("Сеть", "Network")),
        _ if d.has_mouse && d.has_keyboard => ("mouse", l("Мышь, клава", "Mouse, keyb.")),
        _ if d.has_mouse => ("mouse", l("Мышь", "Mouse")),
        _ => ("keyboard", l("Клавиатура", "Keyboard")),
    };
    // 0 = nothing to say, 1 = fine, 2 = wait, 3 = bad.
    let (state, level) = match n.health {
        Health::Auto => (l("решает Windows", "Windows decides"), 0),
        Health::Works => (l("работает", "works"), 1),
        Health::Waiting => (l("ждёт перезагрузки", "waits for a restart"), 2),
        Health::Unknown => (l("задано", "set"), 0),
        Health::Refused => (l("не сработало", "did not work"), 3),
        Health::Lost => (l("сбилось", "changed"), 3),
    };
    AaNow {
        icon: icon.into(),
        role: role.into(),
        name: short_name(d).into(),
        cpus: if d.settings.cpus == 0 { l("авто", "auto").into() } else { format!("CPU {}", autoaffinity::cpus_of(d.settings.cpus).iter().map(|c| c.to_string()).collect::<Vec<_>>().join(", ")).into() },
        state: state.into(),
        level,
    }
}

/// Seconds between the click and the measurement: time to switch back to the game, so that the switch
/// itself (a display mode change, a load spike) is not in the result.
const START_DELAY: u64 = 5;

fn starting_in(left: u64) -> String {
    format!("{} {left} {}. {}", l("Замер начнётся через", "Measuring starts in"), l("сек", "s"), l("Вернись в игру, переключение окон в замер не попадёт.", "Switch back to your game, the switch itself is not measured."))
}

/// Calls `tick` with the steps left, once per `step`. False when cancelled.
fn countdown(steps: u64, cancel: &AtomicBool, step: std::time::Duration, tick: impl Fn(u64)) -> bool {
    for left in (1..=steps).rev() {
        tick(left);
        let end = std::time::Instant::now() + step;
        while std::time::Instant::now() < end {
            if cancel.load(Ordering::SeqCst) {
                return false;
            }
            std::thread::sleep(step.min(std::time::Duration::from_millis(50)));
        }
    }
    !cancel.load(Ordering::SeqCst)
}

/// The latency meter's switches.
#[derive(Clone, Default)]
struct Meter {
    cancel: Arc<AtomicBool>,
    /// Say the end with a sound: the hotkey was used, so nobody looks at the window.
    sound: Arc<AtomicBool>,
}

impl Meter {
    /// `at_once`: by the hotkey, from inside the game. By the button there is time to switch back to it first.
    fn start(&self, ui: &AppWindow, at_once: bool) {
        if ui.get_lat_busy() || ui.get_aa_busy() || ui.get_gs_busy() || ui.get_oc_busy() { return; }
        let secs = u64::try_from(ui.get_lat_secs()).ok().filter(|&s| s > 0); // 0 = until stopped
        let m = self.clone();
        m.cancel.store(false, Ordering::SeqCst);
        m.sound.store(at_once, Ordering::SeqCst);
        ui.set_lat_busy(true);
        ui.set_lat_status(if at_once { SharedString::new() } else { starting_in(START_DELAY).into() });
        let key = ui.get_hk_name();
        let stop = if key.is_empty() { l("Остановить: «Стоп».", "Press Stop to end it.").to_string() } else { format!("{} {key} {}", l("Остановить:", "To end it:"), l("или «Стоп».", "or Stop.")) };
        let weak = ui.as_weak();
        std::thread::spawn(move || {
            let w = weak.clone();
            let go = at_once
                || countdown(START_DELAY, &m.cancel, std::time::Duration::from_secs(1), |left| {
                    let _ = w.upgrade_in_event_loop(move |ui| ui.set_lat_status(starting_in(left).into()));
                });
            if !go {
                let _ = weak.upgrade_in_event_loop(|ui| {
                    ui.set_lat_busy(false);
                    ui.set_lat_status(l("Замер отменён.", "Measurement cancelled.").into());
                });
                return;
            }
            if at_once {
                // Before the measurement, so the sound driver's work is not in it.
                crate::hotkey::beep(true);
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            let status = move |t: f64| match secs {
                Some(s) => format!("{} {} {} {s} {}. {}", l("Замеряю:", "Measuring:"), t as u64, l("из", "of"), l("сек", "s"), l("Пользуйся ПК как обычно: двигай мышь, включи музыку или игру.", "Use the PC as usual: move the mouse, play music or a game.")),
                None => format!("{} {}. {stop}", l("Идёт замер:", "Measuring:"), clock(t)),
            };
            let first = status(0.0);
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_lat_verify(SharedString::new());
                ui.set_lat_status(first.into());
            });
            let r = latency::measure_live(secs, &m.cancel, |t, now| {
                // In a game nobody sees the window: drawing it would only put more work into the measurement.
                if crate::hotkey::ours_in_front() {
                    let (r, status) = (now(), status(t));
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        show_numbers(&ui, &r);
                        ui.set_lat_status(status.into());
                    });
                }
            });
            if m.sound.load(Ordering::SeqCst) {
                crate::hotkey::beep(false);
            }
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_lat_busy(false);
                match r {
                    Ok(r) => {
                        show_report(&ui, &r);
                        let lost = if r.lost > 0 { format!(" {} {}.", l("Потеряно событий:", "Events lost:"), r.lost) } else { String::new() };
                        ui.set_lat_status(format!("✓ {} {}.{lost}", l("Замерено:", "Measured:"), clock(r.secs.round())).into());
                    }
                    Err(e) => ui.set_lat_status(e.into()),
                }
            });
        });
    }

    /// The hotkey.
    fn toggle(&self, ui: &AppWindow) {
        if ui.get_lat_busy() {
            self.sound.store(true, Ordering::SeqCst);
            self.cancel.store(true, Ordering::SeqCst);
        } else if ui.get_elevated() && !ui.get_aa_busy() && !ui.get_gs_busy() {
            self.start(ui, true);
        }
    }
}

thread_local! {
    /// UI thread only: the key in use, and the timer that waits for a new one.
    static HOTKEY: RefCell<Option<crate::hotkey::Bound>> = const { RefCell::new(None) };
    static CAPTURE: slint::Timer = slint::Timer::default();
}

/// Windows terminates other threads before running main-thread TLS destructors.
pub(crate) fn stop_hotkey() {
    CAPTURE.with(|timer| timer.stop());
    HOTKEY.with(|h| h.borrow_mut().take());
}

/// Use this key from now on. None = no key.
fn use_hotkey(ui: &AppWindow, meter: &Meter, key: Option<crate::hotkey::Key>) -> Result<(), String> {
    HOTKEY.with(|h| h.borrow_mut().take()); // the old one must be free before the new one is asked for
    ui.set_hk_name(SharedString::new());
    let Some(key) = key else { return Ok(()) };
    let (weak, meter) = (ui.as_weak(), meter.clone());
    let bound = crate::hotkey::bind(key, move || {
        let meter = meter.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| meter.toggle(&ui));
    })?;
    HOTKEY.with(|h| *h.borrow_mut() = Some(bound));
    ui.set_hk_name(key.name().into());
    Ok(())
}

fn setup_hotkey(ui: &AppWindow, meter: &Meter) {
    use crate::hotkey::{self, Capture, Caught};
    if let Err(e) = use_hotkey(ui, meter, hotkey::load()) {
        ui.set_hk_status(e.into());
    }
    {
        let (weak, meter) = (ui.as_weak(), meter.clone());
        ui.on_hk_clear(move || {
            let ui = weak.unwrap();
            if let Err(e) = hotkey::save(None) { ui.set_hk_status(e.into()); return; }
            let _ = use_hotkey(&ui, &meter, None);
            ui.set_hk_status(SharedString::new());
        });
    }
    let (weak, meter) = (ui.as_weak(), meter.clone());
    ui.on_hk_capture(move || {
        let ui = weak.unwrap();
        if ui.get_hk_capturing() {
            return;
        }
        ui.set_hk_capturing(true);
        ui.set_hk_status(SharedString::new());
        HOTKEY.with(|h| h.borrow_mut().take()); // or the old key would start the meter instead of being picked again
        let (weak, meter) = (weak.clone(), meter.clone());
        let mut capture = Capture::new();
        CAPTURE.with(|timer| {
            timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(15), move || {
                let Some(ui) = weak.upgrade() else { return };
                let key = match capture.poll() {
                    Caught::Nothing => return,
                    Caught::Cancelled => None,
                    Caught::Key(k) => match k.allowed() {
                        Ok(()) => Some(k),
                        Err(e) => return ui.set_hk_status(e.into()), // and wait for another one
                    },
                };
                CAPTURE.with(|timer| timer.stop());
                ui.set_hk_capturing(false);
                ui.set_hk_status(SharedString::new());
                let old = hotkey::load();
                match use_hotkey(&ui, &meter, key.or(old)) {
                    Ok(()) => {
                        if key.is_some() {
                            if let Err(e) = hotkey::save(key) {
                                let _ = use_hotkey(&ui, &meter, old);
                                ui.set_hk_status(e.into());
                            }
                        }
                    }
                    Err(e) => {
                        let _ = use_hotkey(&ui, &meter, old);
                        ui.set_hk_status(e.into());
                    }
                }
            })
        });
    });
}

pub fn setup(ui: &AppWindow) {
    show_now(ui);
    let meter = Meter::default();
    setup_hotkey(ui, &meter);
    let cancel = meter.cancel.clone();
    {
        let cancel = cancel.clone();
        ui.on_lat_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    {
        let weak = ui.as_weak();
        ui.on_lat_run(move || meter.start(&weak.unwrap(), false));
    }
    {
        let (weak, cancel) = (ui.as_weak(), cancel.clone());
        ui.on_aa_run(move || {
            let ui = weak.unwrap();
            if ui.get_lat_busy() || ui.get_aa_busy() || ui.get_gs_busy() || ui.get_oc_busy() { return; }
            cancel.store(false, Ordering::SeqCst);
            clear_found(&ui);
            ui.set_aa_bench(false);
            ui.set_aa_busy(true);
            ui.set_aa_progress(0.0);
            let (weak, cancel) = (weak.clone(), cancel.clone());
            std::thread::spawn(move || {
                let w = weak.clone();
                let r = autoaffinity::plan(10, &cancel, move |text, p| {
                    let _ = w.upgrade_in_event_loop(move |ui| {
                        ui.set_aa_status(text.into());
                        ui.set_aa_progress(p);
                    });
                });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_aa_busy(false);
                    match r {
                        Ok(p) => {
                            ui.set_aa_from_bench(false);
                            show_report(&ui, &p.latency);
                            ui.set_aa_status(SharedString::new());
                            FOUND.with(|f| *f.borrow_mut() = Some(Found::Scan(p)));
                            show_found(&ui);
                        }
                        Err(e) => {
                            ui.set_aa_progress(0.0);
                            ui.set_aa_status(e.into());
                        }
                    }
                });
            });
        });
    }
    {
        // The checkbox: the test takes longer with it, and a result that is there already may change.
        let weak = ui.as_weak();
        ui.on_aa_reserve_toggled(move || {
            let ui = weak.unwrap();
            show_minutes(&ui);
            show_found(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_aa_apply(move || {
            let ui = weak.unwrap();
            let done = FOUND.with(|f| apply(&ui, f.borrow().as_ref()));
            let text = match done {
                Ok(n) => {
                    if ui.get_aa_from_bench() {
                        if let Some(p) = autoaffinity::search_path() {
                            let _ = std::fs::remove_file(p);
                        }
                    }
                    FOUND.with(|f| *f.borrow_mut() = None);
                    ui.set_aa_ready(false);
                    ui.set_aa_done(true);
                    format!(
                        "✓ {} {n}. {}",
                        l("Настроено устройств:", "Devices set:"),
                        l("Заработает после перезагрузки (Restart, не Shut down). Вернуть как было: «Откатить».", "Takes effect after a restart (Restart, not Shut down). To go back, press Undo.")
                    )
                }
                Err(e) => e,
            };
            ui.set_aa_status(text.into());
            ui.invoke_irq_reload();
            ui.invoke_ua_refresh();
        });
    }
    {
        // Something else changed the interrupts: put them back, or take the change as it is.
        let weak = ui.as_weak();
        ui.on_aa_lost_answer(move |back| {
            let ui = weak.unwrap();
            if back {
                ui.set_aa_status(
                    match autoaffinity::restore_lost() {
                        Ok(n) => format!("✓ {} {n}. {}", l("Возвращено устройств:", "Devices put back:"), l("Заработает после перезагрузки.", "Takes effect after a restart.")),
                        Err(e) => e,
                    }
                    .into(),
                );
            } else {
                autoaffinity::accept_lost();
            }
            ui.invoke_irq_reload();
            ui.invoke_ua_refresh();
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_aa_undo(move || {
            let ui = weak.unwrap();
            clear_found(&ui);
            ui.set_aa_status(
                match autoaffinity::undo() {
                    Ok(0) => l("Откатывать нечего.", "Nothing to undo.").to_string(),
                    Ok(n) => format!("✓ {} {n}. {}", l("Возвращено устройств:", "Devices restored:"), l("После перезагрузки всё как было.", "Back to before after a reboot.")),
                    Err(e) => e,
                }
                .into(),
            );
            ui.invoke_irq_reload();
            ui.invoke_ua_refresh();
        });
    }
    setup_bench(ui);
}

/// Apply what was found. Number of devices changed.
fn apply(ui: &AppWindow, found: Option<&Found>) -> Result<usize, String> {
    let pc = live();
    if made_up() {
        return Err("made-up result".into());
    }
    let found = found.ok_or(l("Сначала нажми «Подобрать».", "Run the search first."))?;
    // Refuse before anything is written.
    let own = found.closing(ui, &pc).and_then(|c| c.0);
    let closed = own.map(|cpu| crate::reserve::check(&found.cores(), cpu)).transpose()?;
    autoaffinity::apply(&found.assign(ui, &pc), closed)
}

/// A new search or Undo: the old result no longer counts.
fn clear_found(ui: &AppWindow) {
    FOUND.with(|f| *f.borrow_mut() = None);
    ui.set_aa_ready(false);
    ui.set_aa_done(false);
    ui.set_aa_status(SharedString::new());
    ui.set_pb_rows(ModelRc::new(VecModel::from(Vec::<BenchRow>::new())));
}

fn show_search(ui: &AppWindow, out: &SearchOut) {
    // The setting the test compared with may have been changed since.
    let still = |r: &autoaffinity::Row| made_up() || autoaffinity::gpu_pinned().unwrap_or_default() == r.cpus;
    let rows: Vec<BenchRow> = out
        .rows
        .iter()
        .enumerate()
        .map(|(i, r)| BenchRow {
            label: match (r.current, r.cpus.len()) {
                (true, 0) => l("Сейчас: решает Windows", "Now: Windows decides").to_string(),
                (true, _) => format!("{} ({})", autoaffinity::cpu_list(&r.cpus), if still(r) { l("сейчас", "now") } else { l("было при тесте", "during the test") }),
                _ if r.ignored() => format!("{} ({})", autoaffinity::cpu_list(&r.cpus), l("не сработало", "did not work")),
                _ => autoaffinity::cpu_list(&r.cpus),
            }
            .into(),
            gain: if r.current { "—".into() } else { format!("{:+.1}% ± {:.1}", r.gain, r.margin).into() },
            // 1 = better than now, -1 = worse, 0 = cannot be told apart.
            level: if r.ignored() || r.gain.abs() <= r.margin.max(crate::coresearch::WORTH) { 0 } else { r.gain.signum() as i32 },
            low1: format!("{:.0}", r.low1_fps).into(),
            avg: format!("{:.0}", r.avg_fps).into(),
            response: if r.resp_us > 0.0 { format!("{:.1} / {:.0}", r.resp_us, r.resp99_us).into() } else { "—".into() },
            split: match r.split.as_slice() {
                [] => "—".into(),
                s => s.iter().take(2).map(|(c, p)| format!("{c}: {p:.0}%")).collect::<Vec<_>>().join("  ").into(),
            },
            best: i == out.pick,
            current: r.current,
        })
        .collect();
    ui.set_pb_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_pb_sel(out.pick as i32);
}

fn show_minutes(ui: &AppWindow) {
    let game = crate::gamescan::load().filter(|_| ui.get_pb_skip_game()).map(|g| g.game_cores).unwrap_or_default();
    let m: Vec<SharedString> = autoaffinity::search_minutes(&game, ui.get_aa_reserve()).iter().map(|m| format!("{} {m} {}", l("до", "up to"), l("мин", "min")).into()).collect();
    ui.set_pb_minutes(ModelRc::new(VecModel::from(m)));
}

fn setup_bench(ui: &AppWindow) {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        ui.on_gs_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    // Step 1: where does the game run (read-only).
    {
        let (weak, cancel) = (ui.as_weak(), cancel.clone());
        ui.on_gs_run(move || {
            let ui = weak.unwrap();
            cancel.store(false, Ordering::SeqCst);
            ui.set_gs_busy(true);
            ui.set_gs_progress(0.0);
            let (weak, cancel) = (weak.clone(), cancel.clone());
            std::thread::spawn(move || {
                let w = weak.clone();
                let r = crate::gamescan::scan(90, 30, &cancel, move |text, p| {
                    let _ = w.upgrade_in_event_loop(move |ui| {
                        ui.set_gs_status(text.into());
                        ui.set_gs_progress(p);
                    });
                });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_gs_busy(false);
                    match r {
                        Ok(g) => {
                            ui.set_gs_summary(g.summary().into());
                            show_minutes(&ui);
                            ui.set_gs_status(l("Готово. Теперь закрой игру и запусти подбор ниже.", "Done. Now close the game and start the search below.").into());
                        }
                        Err(e) => ui.set_gs_status(e.into()),
                    }
                });
            });
        });
    }
    // Step 2: runs as a separate console process (a graphics driver restart would take this window down).
    {
        let weak = ui.as_weak();
        ui.on_pb_run(move || {
            let ui = weak.unwrap();
            let mode = ui.get_pb_mode().clamp(0, 2);
            // Before this window closes for the search.
            if let Some(why) = autoaffinity::search_blocked() {
                ui.set_aa_status(why.into());
                return;
            }
            if let Some(p) = autoaffinity::search_path() {
                let _ = std::fs::remove_file(p);
            }
            use std::os::windows::process::CommandExt;
            let started = std::env::current_exe().and_then(|exe| {
                let mut c = std::process::Command::new(exe);
                c.args([autoaffinity::SEARCH_FLAG, &mode.to_string()]);
                if ui.get_pb_skip_game() {
                    c.arg(autoaffinity::SKIP_GAME_FLAG);
                }
                if ui.get_aa_reserve() && ui.get_aa_reserve_no().is_empty() {
                    c.arg(autoaffinity::TRY_CLOSE_FLAG);
                }
                c.creation_flags(0x0000_0010).spawn()
            });
            match started {
                Ok(_) => {
                    let _ = ui.hide();
                    let _ = slint::quit_event_loop();
                }
                Err(e) => ui.set_aa_status(e.to_string().into()),
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_pb_select(move |i| {
            let ui = weak.unwrap();
            ui.set_pb_sel(i);
            show_found(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_pb_cores_changed(move || show_minutes(&weak.unwrap()));
    }
    // The result of a search that just finished (the window was reopened by it).
    let last = last_search();
    ui.set_aa_reserve(last.as_ref().is_some_and(|o| o.try_close) || !made_up() && crate::reserve::follows_gpu());
    show_minutes(ui);
    if let Some(out) = last {
        ui.set_aa_bench(true);
        if out.error.is_empty() {
            show_search(ui, &out);
            if !made_up() {
                autoaffinity::save_best(&out);
            }
            ui.set_aa_from_bench(true);
            FOUND.with(|f| *f.borrow_mut() = Some(Found::Bench(out)));
            show_found(ui);
        } else {
            ui.set_aa_status(out.error.into());
            if let Some(p) = autoaffinity::search_path() {
                let _ = std::fs::remove_file(p);
            }
        }
    }
    if let Some(g) = crate::gamescan::load() {
        ui.set_gs_summary(g.summary().into());
    }
}

/// A made-up result and PC, for screenshots.
fn made_up() -> bool {
    cfg!(debug_assertions) && std::env::var("FERROTUNE_FAKE_SEARCH").is_ok()
}

fn last_search() -> Option<SearchOut> {
    if made_up() { Some(autoaffinity::fake_search()) } else { autoaffinity::load_search() }
}

fn live() -> Live {
    if made_up() { autoaffinity::fake_live() } else { Live::read() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    #[ignore = "temporarily registers F24 on a test desktop, sends no input"]
    fn hotkey_shutdown_releases_worker_before_tls_cleanup() {
        let key = serde_json::from_str(r#"{"mods":0,"vk":135}"#).unwrap();
        HOTKEY.with(|h| *h.borrow_mut() = Some(crate::hotkey::bind(key, || {}).unwrap()));
        stop_hotkey();
        stop_hotkey();
        assert!(HOTKEY.with(|h| h.borrow().is_none()));
        drop(crate::hotkey::bind(key, || {}).unwrap());
    }

    #[test]
    fn times_and_long_runs_read_well() {
        assert_eq!([0.0, 75.4, 3755.0].map(clock), ["0:00", "1:15", "1:02:35"]);
        let r = |long_runs, secs| long_runs_text(long_runs, secs);
        assert_eq!(r(0, 60.0), "0");
        assert!(r(3, 120.0).starts_with("3 (1.5/") && r(1, 10.0).starts_with("1 (6.0/"));
        assert!(r(1, 1911.0).contains(" 32 ") && r(4, 1200.0).contains(" 5 "));
        assert_eq!([0.04, 9999.94, 303_864.0].map(spent), ["0.0 ms", "9999.9 ms", "304 s"]);
        // One slightly long run in half an hour is fine, in half a minute it is worth a look. A really long one always.
        let level = |max_dpc_us, long_runs, secs| judge(&Report { max_dpc_us, long_runs, secs, ..Default::default() }).0;
        assert_eq!((level(548.0, 1, 1911.0), level(548.0, 1, 30.0), level(548.0, 20, 1911.0), level(1200.0, 1, 1911.0), level(400.0, 0, 30.0)), (0, 1, 1, 2, 0));
    }

    fn long_runs_text(long_runs: u64, secs: f64) -> String {
        super::long_runs(&Report { long_runs, secs, ..Default::default() })
    }

    #[test]
    fn network_work_is_not_a_usb_mistake() {
        let report = |work: &[(usize, &str, f64)]| {
            let mut r = Report { secs: 10.0, cpu_modules: vec![Default::default(); 12], ..Default::default() };
            for (cpu, m, ms) in work {
                r.cpu_modules[*cpu].insert(m.to_string(), *ms);
            }
            r
        };
        let marks = |r: &Report, usb: u64, net: u64| verify_masks(r, 1 << 6, usb, net).lines().map(|x| x.chars().next().unwrap()).collect::<String>();
        // The mouse on CPU 8, the card pinned to CPU 10 with a driver that shows up as Wdf01000: all as set.
        let r = report(&[(6, "nvlddmkm.sys", 100.0), (8, "wdf01000.sys", 5.0), (10, "wdf01000.sys", 9.0), (10, "ndis.sys", 1.0)]);
        assert_eq!(marks(&r, 1 << 8, 1 << 10), "✓✓✓");
        // The card is automatic and works on CPU 0 while the mouse rests: no verdict on USB, no line about the card.
        let r = report(&[(6, "nvlddmkm.sys", 100.0), (0, "wdf01000.sys", 5.0)]);
        assert_eq!(marks(&r, 1 << 8, 0), "✓·");
        // The GPU's drivers are its own: elsewhere means it did not work.
        assert_eq!(marks(&report(&[(0, "nvlddmkm.sys", 100.0), (8, "wdf01000.sys", 5.0)]), 1 << 8, 0), "✕✓");
    }

    #[test]
    fn countdown_waits_ticks_and_cancels() {
        let cancel = AtomicBool::new(false);
        let seen = RefCell::new(Vec::new());
        let t = Instant::now();
        assert!(countdown(3, &cancel, Duration::from_millis(20), |n| seen.borrow_mut().push(n)));
        assert_eq!(*seen.borrow(), [3, 2, 1]);
        assert!(t.elapsed() >= Duration::from_millis(60));
        // Cancelled in the middle: stops at once, the measurement must not start.
        let t = Instant::now();
        assert!(!countdown(5, &cancel, Duration::from_secs(1), |_| cancel.store(true, Ordering::SeqCst)));
        assert!(t.elapsed() < Duration::from_secs(1));
    }
}
