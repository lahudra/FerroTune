//! Wires the "Latency & cores" page: DPC/ISR meter and AutoAffinity.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::autoaffinity::{self, Plan};
use crate::latency::{self, Report};
use crate::sys::l;
use crate::{AppWindow, BenchRow, CoreRow, LatRow};

fn us(v: f64) -> String {
    if v <= 0.0 { "—".into() } else { format!("{v:.0} µs") }
}

fn show_report(ui: &AppWindow, r: &Report) {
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
            total: format!("{:.1} ms", d.dpc_total_ms + d.isr_total_ms).into(),
            level: latency::verdict(d.max_us()),
        })
        .collect();
    ui.set_lat_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_lat_max_dpc(us(r.max_dpc_us).into());
    ui.set_lat_max_isr(us(r.max_isr_us).into());
    let worst = r.max_dpc_us.max(r.max_isr_us);
    ui.set_lat_verdict(latency::verdict(worst));
    let pct: Vec<f64> = (0..r.cpus.len()).map(|i| r.cpu_percent(i)).collect();
    let (busiest, max) = pct.iter().enumerate().fold((0, 0.0f64), |b, (i, &v)| if v > b.1 { (i, v) } else { b });
    let loads: Vec<f32> = pct.iter().map(|&v| (v / max.max(0.01)) as f32).collect();
    ui.set_lat_cpu_loads(ModelRc::new(VecModel::from(loads)));
    ui.set_lat_verify(verify(r).into());
    ui.set_lat_cpu_note(
        format!(
            "{} CPU {busiest}: {max:.2}% {}",
            l("Столбики: сколько времени каждый логический CPU тратит на DPC и прерывания. Больше всех", "Bars: how much time each logical CPU spends in DPCs and interrupts. Busiest is"),
            l("времени.", "of its time.")
        )
        .into(),
    );
    ui.set_lat_verdict_text(
        match latency::verdict(worst) {
            0 => l("Отлично: ни один драйвер не задерживает систему надолго.", "Great: no driver holds the system up for long."),
            1 => l("Нормально, но есть заметные задержки: посмотри на верх списка.", "OK, but there are noticeable delays: check the top of the list."),
            _ => l("Есть драйвер с долгими задержками (больше 1 мс): это может давать фризы, треск звука и рывки мыши.", "A driver runs for over 1 ms at a time: this can cause stutter, audio crackle and mouse hitches."),
        }
        .into(),
    );
}

/// Where the GPU's and USB's interrupt work really ran, against what the registry asks for.
fn verify(r: &Report) -> String {
    let devs = crate::irq::devices();
    let mask_of = |pred: &dyn Fn(&crate::irq::Device) -> bool| devs.iter().filter(|d| pred(d)).fold(0u64, |m, d| m | d.settings.cpus);
    let groups: [(&str, &[&str], u64); 2] = [
        (l("Видеокарта", "GPU"), &["nvlddmkm", "amdkmdag", "atikmdag", "igdkmd", "dxgkrnl"], mask_of(&|d| d.kind == crate::irq::Kind::Gpu)),
        // USB 3 is a KMDF driver: its ISR/DPC routines live in Wdf01000.sys (shared with other KMDF drivers).
        ("USB", &["usbxhci", "ucx01000", "wdf01000"], mask_of(&|d| d.kind == crate::irq::Kind::Usb)),
    ];
    let mut lines = Vec::new();
    for (name, mods, mask) in groups {
        let mut per_cpu: Vec<(usize, f64)> = r
            .cpu_modules
            .iter()
            .enumerate()
            .map(|(cpu, m)| (cpu, m.iter().filter(|(k, _)| mods.iter().any(|p| k.starts_with(p))).map(|(_, v)| v).sum::<f64>()))
            .filter(|(_, v)| *v > 0.0)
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
        let mark = if mask == 0 { "·" } else if inside / total >= 0.95 { "✓" } else { "✗" };
        lines.push(format!("{mark} {name}: {actual} · {wanted}"));
    }
    lines.join("\n")
}

fn show_plan(ui: &AppWindow, p: &Plan) {
    let top = p.cores.iter().map(|c| c.score).fold(0.0, f64::max).max(1e-9);
    let best_class = p.cores.iter().map(|c| c.sched_class).max().unwrap_or(0);
    let rows: Vec<CoreRow> = p
        .cores
        .iter()
        .map(|c| {
            let cpu = c.target();
            let mut role = Vec::new();
            if p.gpu.as_ref().is_some_and(|(_, g)| g.contains(&cpu)) {
                role.push(l("видеокарта", "GPU"));
            }
            if p.mice.iter().any(|(_, m)| m.contains(&cpu)) {
                role.push(l("мышь и клавиатура", "mouse & keyboard"));
            }
            if role.is_empty() && p.game.contains(&c.index) {
                role.push(l("игра (Windows)", "game (Windows)"));
            }
            CoreRow {
                title: format!("{} {}", l("Ядро", "Core"), c.index).into(),
                cpus: match c.logical.as_slice() {
                    [p, smt, ..] => format!("CPU {p}  ·  SMT {smt}"),
                    [p] => format!("CPU {p}"),
                    [] => String::new(),
                }
                .into(),
                score: format!("{:.1}%", c.score / top * 100.0).into(),
                bar: (c.score / top) as f32,
                load: format!("{:.2}%", c.irq_load).into(),
                preferred: c.sched_class == best_class && best_class > 0,
                role: role.join(" + ").into(),
                skipped: c.index == 0,
            }
        })
        .collect();
    ui.set_aa_rows(ModelRc::new(VecModel::from(rows)));
    let list = |c: &[u32]| c.iter().map(|x| format!("CPU {x}")).collect::<Vec<_>>().join(" + ");
    let gpu = p.gpu.as_ref().map(|(d, c)| format!("{} → {}", d.name, list(c))).unwrap_or_else(|| l("видеокарта не найдена", "no GPU found").into());
    let mice = if p.mice.is_empty() {
        l("контроллер с мышью не найден", "no controller with a mouse found").to_string()
    } else {
        p.mice.iter().map(|(d, c)| format!("{} → {}", d.name, list(c))).collect::<Vec<_>>().join("\n")
    };
    ui.set_aa_gpu(gpu.into());
    ui.set_aa_mice(mice.into());
}

pub fn setup(ui: &AppWindow) {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        ui.on_lat_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    {
        let (weak, cancel) = (ui.as_weak(), cancel.clone());
        ui.on_lat_run(move || {
            let ui = weak.unwrap();
            let secs = ui.get_lat_secs().max(5) as u64;
            cancel.store(false, Ordering::SeqCst);
            ui.set_lat_busy(true);
            ui.set_lat_status(format!("{} {secs} {}… {}", l("Замеряю", "Measuring for"), l("сек", "s"), l("Пользуйся ПК как обычно: двигай мышь, включи музыку или игру.", "Use the PC as usual: move the mouse, play music or a game.")).into());
            let (weak, cancel) = (weak.clone(), cancel.clone());
            std::thread::spawn(move || {
                let r = latency::measure(secs, &cancel);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_lat_busy(false);
                    match r {
                        Ok(r) => {
                            show_report(&ui, &r);
                            ui.set_lat_status(if r.lost > 0 { format!("{} {}", l("Потеряно событий:", "Events lost:"), r.lost).into() } else { SharedString::new() });
                        }
                        Err(e) => ui.set_lat_status(e.into()),
                    }
                });
            });
        });
    }
    {
        let (weak, cancel) = (ui.as_weak(), cancel.clone());
        ui.on_aa_run(move || {
            let ui = weak.unwrap();
            cancel.store(false, Ordering::SeqCst);
            ui.set_aa_busy(true);
            ui.set_aa_ready(false);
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
                            show_plan(&ui, &p);
                            show_report(&ui, &p.latency);
                            ui.set_aa_ready(p.gpu.is_some() || !p.mice.is_empty());
                            ui.set_aa_status(l("Подбор готов. Ничего ещё не изменено: проверь и нажми «Применить».", "Done. Nothing changed yet: check it and press Apply.").into());
                            PENDING.with(|c| *c.borrow_mut() = Some(p));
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
        let weak = ui.as_weak();
        ui.on_aa_apply(move || {
            let ui = weak.unwrap();
            let r = PENDING.with(|c| c.borrow().as_ref().map(autoaffinity::apply));
            ui.set_aa_status(
                match r {
                    Some(Ok(n)) => format!("✓ {} {n}. {}", l("Настроено устройств:", "Devices set:"), l("Заработает после перезагрузки. Откатить можно здесь или на странице «Прерывания».", "Takes effect after a reboot. Undo here or on the Interrupts page.")),
                    Some(Err(e)) => e,
                    None => l("Сначала нажми «Подобрать».", "Run the search first.").into(),
                }
                .into(),
            );
            ui.invoke_irq_reload();
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_aa_undo(move || {
            let ui = weak.unwrap();
            ui.set_aa_status(
                match autoaffinity::undo() {
                    Ok(0) => l("Откатывать нечего.", "Nothing to undo.").to_string(),
                    Ok(n) => format!("✓ {} {n}. {}", l("Возвращено устройств:", "Devices restored:"), l("После перезагрузки всё как было.", "Back to before after a reboot.")),
                    Err(e) => e,
                }
                .into(),
            );
            ui.invoke_irq_reload();
        });
    }
}

fn show_bench(ui: &AppWindow, runs: &[autoaffinity::CoreBench]) {
    let best = runs.iter().find(|r| r.cpu.is_some()).map(|r| r.cpus());
    let rows: Vec<BenchRow> = runs
        .iter()
        .map(|r| BenchRow {
            label: match (r.core, r.cpu) {
                (Some(c), Some(cpu)) => format!("{} {c} · CPU {cpu}", l("Ядро", "Core")),
                (None, Some(_)) => format!("{} · {}", l("Пара", "Pair"), r.label()),
                _ => l("Как сейчас (контроль)", "As it is now (control)").into(),
            }
            .into(),
            avg: format!("{:.0} · {:.2} ms", r.result.avg_fps, r.result.avg_ms).into(),
            low1: format!("{:.0} · {:.2} ms", r.result.low1, r.result.low1_ms).into(),
            low01: format!("{:.0}", r.result.low01).into(),
            stdev: format!("{:.3} ms", r.result.stdev_ms).into(),
            best: r.cpu.is_some() && Some(r.cpus()) == best,
            current: r.cpu.is_none(),
        })
        .collect();
    ui.set_pb_rows(ModelRc::new(VecModel::from(rows)));
    ui.set_pb_best(best.map(|c| c.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" + ")).unwrap_or_default().into());
}

pub fn setup_precise(ui: &AppWindow) {
    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        ui.on_pb_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    {
        let (weak, cancel) = (ui.as_weak(), cancel.clone());
        ui.on_pb_run(move || {
            let ui = weak.unwrap();
            let secs = ui.get_pb_secs().clamp(5, 60) as u64;
            cancel.store(false, Ordering::SeqCst);
            ui.set_pb_busy(true);
            ui.set_pb_progress(0.0);
            let (weak, cancel) = (weak.clone(), cancel.clone());
            std::thread::spawn(move || {
                let w = weak.clone();
                let r = autoaffinity::precise(secs, &cancel, move |text, p| {
                    let _ = w.upgrade_in_event_loop(move |ui| {
                        ui.set_pb_status(text.into());
                        ui.set_pb_progress(p);
                    });
                });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_pb_busy(false);
                    match r {
                        Ok(runs) => {
                            show_bench(&ui, &runs);
                            ui.set_pb_status(format!("{} {}", l("Готово, исходная настройка возвращена.", "Done, the original setting is back."), autoaffinity::precise_verdict(&runs)).into());
                        }
                        Err(e) => ui.set_pb_status(e.into()),
                    }
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_pb_apply(move || {
            let ui = weak.unwrap();
            let best = ui.get_pb_best().to_string();
            let cpus: Vec<u32> = best.split('+').filter_map(|x| x.trim().parse().ok()).collect();
            if cpus.is_empty() {
                return;
            }
            ui.set_pb_status(
                match autoaffinity::apply_gpu(&cpus) {
                    Ok(()) => format!("✓ {} CPU {best}. {}", l("Видеокарта поставлена на", "GPU set to"), l("Заработает после перезагрузки.", "Takes effect after a reboot.")),
                    Err(e) => e,
                }
                .into(),
            );
            ui.invoke_irq_reload();
        });
    }
}

thread_local! {
    /// The last AutoAffinity result, waiting for "Apply" (UI thread only).
    static PENDING: RefCell<Option<Plan>> = const { RefCell::new(None) };
}
