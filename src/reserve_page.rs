//! Wires the "Reserved cores" page: closing CPUs to programs by hand.

use std::cell::RefCell;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::autoaffinity::{self, Core};
use crate::irq::{self, Device, Kind};
use crate::reserve;
use crate::sys::l;
use crate::{AppWindow, RsCore, RsThread};

#[derive(Default)]
struct State {
    cores: Vec<Core>,
    /// Devices whose interrupts sit on a few CPUs of their own: what, where.
    devices: Vec<(String, u64)>,
    /// Closed from the next start on.
    saved: u64,
    /// Picked on the page.
    want: u64,
    gpu: u64,
}

thread_local! {
    /// UI thread only.
    static STATE: RefCell<State> = RefCell::default();
}

fn what(d: &Device) -> String {
    match d.kind {
        Kind::Gpu => l("видеокарта", "GPU").into(),
        Kind::Net => l("сеть", "network").into(),
        _ if d.has_mouse && d.has_keyboard => l("мышь, клава", "mouse, keyb.").into(),
        _ if d.has_mouse => l("мышь", "mouse").into(),
        _ if d.has_keyboard => l("клавиатура", "keyboard").into(),
        Kind::Usb => "USB".into(),
        _ => d.name.clone(),
    }
}

/// Read everything anew, in the background: asking Windows about every device takes a moment. A choice not applied yet
/// survives unless the reservation itself has changed.
pub fn reload(ui: &AppWindow) {
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let (text, bad) = reserve::state();
        let cores = autoaffinity::topology();
        let devices: Vec<(String, u64)> = irq::devices().iter().filter(|d| (1..=4).contains(&d.settings.cpus.count_ones())).map(|d| (what(d), d.settings.cpus)).collect();
        let gpu = autoaffinity::gpu_pinned().filter(|g| g.len() <= 4).map_or(0, |g| g.iter().fold(0, |m, c| m | 1 << c));
        let saved = reserve::current().unwrap_or(0);
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_aa_reserve_state(text.into());
            ui.set_aa_reserve_bad(bad);
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                let shown = cfg!(debug_assertions).then(|| std::env::var("FERROTUNE_FAKE_RESERVE")).and_then(|v| v.ok()?.parse().ok()); // screenshots
                if saved != s.saved || shown.is_some() {
                    s.want = shown.unwrap_or(saved);
                }
                (s.cores, s.devices, s.gpu, s.saved) = (cores, devices, gpu, saved);
            });
            show(&ui);
        });
    });
}

fn show(ui: &AppWindow) {
    STATE.with(|s| {
        let s = s.borrow();
        let classes = || s.cores.iter().map(|c| c.sched_class);
        let (best, alike) = (classes().max().unwrap_or(0), classes().max() == classes().min());
        let rows: Vec<RsCore> = s
            .cores
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let windows = c.logical.contains(&0);
                let threads: Vec<RsThread> = c
                    .logical
                    .iter()
                    .filter(|&&cpu| cpu < 64)
                    .map(|&cpu| {
                        let mut here: Vec<&str> = s.devices.iter().filter(|d| d.1 >> cpu & 1 == 1).map(|d| d.0.as_str()).collect();
                        here.dedup();
                        RsThread {
                            cpu: cpu as i32,
                            closed: s.want >> cpu & 1 == 1,
                            locked: windows,
                            who: if !here.is_empty() { here.join(", ") } else if windows { "Windows".into() } else { String::new() }.into(),
                        }
                    })
                    .collect();
                RsCore { title: format!("{} {i}", l("Ядро", "Core")).into(), preferred: c.sched_class == best && !alike, threads: ModelRc::new(VecModel::from(threads)) }
            })
            .collect();
        ui.set_rs_cores(ModelRc::new(VecModel::from(rows)));
        let all = s.cores.iter().map(|c| c.logical.len()).sum::<usize>();
        let (summary, hint) = words(&s.cores, s.want, s.devices.iter().fold(0, |m, d| m | d.1), all);
        ui.set_rs_summary(summary.into());
        ui.set_rs_hint(hint.into());
        ui.set_rs_problem(reserve::problem(&s.cores, s.want).into());
        ui.set_rs_changed(s.want != s.saved);
        ui.set_rs_any(s.saved != 0);
        ui.set_rs_gpu(s.gpu != 0 && s.want != s.gpu);
    });
}

/// What the choice means, and what is unwise about it.
fn words(cores: &[Core], want: u64, pinned: u64, all: usize) -> (String, String) {
    if want == 0 {
        return (l("Все ядра открыты: игра и программы работают, где хотят.", "Every core is open: the game and programs run where they like.").into(), String::new());
    }
    let closed = want.count_ones() as usize;
    let summary = format!("{}: {}. {} {} {} {all}.", l("Закрыто", "Closed"), reserve::names(want), l("Игре и программам остаётся потоков:", "Threads left for the game and programs:"), all.saturating_sub(closed), l("из", "of"));
    let mut hint: Vec<String> = Vec::new();
    let idle = reserve::idle(cores, want, pinned);
    if !idle.is_empty() {
        hint.push(format!("{}: {}", reserve::list(&idle), l("устройств там нет, закроется впустую. Сначала посади туда устройство: автоаффинити или «Прерывания / MSI».", "no device sits there, so it is closed for nothing. Put a device there first: AutoAffinity or Interrupts / MSI.")));
    }
    if closed * 4 > all {
        hint.push(l("Закрыто больше четверти потоков: FPS скорее всего упадёт.", "More than a quarter of the threads is closed: FPS will most likely drop.").into());
    }
    (summary, hint.join("\n"))
}

pub fn setup(ui: &AppWindow) {
    {
        let weak = ui.as_weak();
        ui.on_rs_toggle(move |cpu| {
            STATE.with(|s| s.borrow_mut().want ^= 1u64 << cpu.clamp(0, 63));
            let ui = weak.unwrap();
            ui.set_rs_status(Default::default());
            show(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_rs_pick_gpu(move || {
            STATE.with(|s| {
                let mut s = s.borrow_mut();
                s.want = s.gpu;
            });
            let ui = weak.unwrap();
            ui.set_rs_status(Default::default());
            show(&ui);
        });
    }
    let weak = ui.as_weak();
    ui.on_rs_apply(move |open_all| {
        let ui = weak.unwrap();
        let done = STATE.with(|s| {
            let mut s = s.borrow_mut();
            if open_all {
                s.want = 0;
            }
            reserve::set_by_hand(&s.cores, s.want).map(|()| s.saved = s.want)
        });
        ui.set_rs_ok(done.is_ok());
        ui.set_rs_status(match done {
            Ok(()) => l("✓ Сохранено. Заработает после перезагрузки (Restart, не Shut down).", "✓ Saved. Takes effect after a restart (Restart, not Shut down).").into(),
            Err(e) => e.into(),
        });
        // The AutoAffinity card and the Overview show it too.
        ui.invoke_irq_reload();
        ui.invoke_ua_refresh();
        show(&ui);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_what_is_unwise() {
        let six: Vec<Core> = (0..6).map(|i| Core { index: i, logical: vec![i as u32 * 2, i as u32 * 2 + 1], ..Default::default() }).collect();
        let pinned = 1 << 4 | 1 << 8 | 1 << 10;
        assert!(words(&six, 0, pinned, 12).1.is_empty());
        let (s, h) = words(&six, 1 << 4, pinned, 12);
        assert!(s.contains("CPU 4") && s.contains("11") && h.is_empty(), "{s} {h}");
        assert!(words(&six, 1 << 6, pinned, 12).1.starts_with("CPU 6:"));
        assert_eq!(words(&six, 0b11 << 4 | 0b11 << 8, pinned, 12).1.lines().count(), 1); // a third of the threads
    }
}
