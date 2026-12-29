//! Wires the "Interrupts / MSI" page to `irq`.

use std::cell::RefCell;
use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::irq::{self, Device, Kind, Settings};
use crate::sys::l;
use crate::tweaks::{self, Journal};
use crate::{AppWindow, IrqRow};

struct State {
    devices: Vec<Device>,
    want: Vec<Settings>,
    /// Row in the UI model -> index in `devices`.
    shown: Vec<usize>,
    show_all: bool,
    threads: usize,
}

fn kind_key(k: Kind) -> &'static str {
    match k {
        Kind::Gpu => "gpu",
        Kind::Net => "net",
        Kind::Usb => "usb",
        Kind::Storage => "storage",
        Kind::Audio => "audio",
        Kind::Other => "other",
    }
}

fn row(d: &Device, want: &Settings, threads: usize, j: &Journal) -> IrqRow {
    let mut info = format!(
        "{} {}",
        d.irq_count,
        crate::sys::plural(d.irq_count, ["прерывание", "прерывания", "прерываний"], ["interrupt", "interrupts"])
    );
    info += &match (d.msix_capable, d.msi_capable) {
        (true, _) => format!(" · MSI-X {} {}", l("до", "up to"), d.max_messages),
        (false, true) => " · MSI".to_string(),
        _ => format!(" · {}", l("MSI не поддерживает", "no MSI support")),
    };
    let cpus: Vec<bool> = (0..threads).map(|c| want.cpus >> c & 1 == 1).collect();
    let msi_effective = want.msi.unwrap_or(d.msi_active);
    IrqRow {
        name: d.name.as_str().into(),
        kind: kind_key(d.kind).into(),
        info: info.into(),
        usb: d.usb_children.join(", ").into(),
        msi_capable: d.msi_capable,
        msi: msi_effective,
        msi_active: d.msi_active,
        priority: want.priority as i32,
        cpus: ModelRc::new(VecModel::from(cpus)),
        auto_cpus: want.cpus == 0,
        dirty: *want != d.settings,
        can_reset: j.has(&format!("irq:{}", d.instance)),
    }
}

fn rebuild(ui: &AppWindow, st: &mut State) {
    let j = Journal::default();
    st.shown = (0..st.devices.len())
        .filter(|&i| st.show_all || st.devices[i].kind != Kind::Other)
        .collect();
    let rows: Vec<IrqRow> = st.shown.iter().map(|&i| row(&st.devices[i], &st.want[i], st.threads, &j)).collect();
    ui.set_irq_dirty(st.want.iter().zip(&st.devices).filter(|(w, d)| **w != d.settings).count() as i32);
    ui.set_irq_rows(ModelRc::new(VecModel::from(rows)));
}

fn refresh_row(ui: &AppWindow, st: &State, r: usize) {
    let j = Journal::default();
    let i = st.shown[r];
    let m = ui.get_irq_rows();
    if let Some(vm) = m.as_any().downcast_ref::<VecModel<IrqRow>>() {
        vm.set_row_data(r, row(&st.devices[i], &st.want[i], st.threads, &j));
    }
    ui.set_irq_dirty(st.want.iter().zip(&st.devices).filter(|(w, d)| **w != d.settings).count() as i32);
}

fn reload(st: &mut State) {
    st.devices = irq::devices();
    st.want = st.devices.iter().map(|d| d.settings.clone()).collect();
}

pub fn setup(ui: &AppWindow, threads: usize) {
    let threads = threads.min(64); // one processor group: what an interrupt mask can hold
    let st = Rc::new(RefCell::new(State { devices: vec![], want: vec![], shown: vec![], show_all: false, threads }));
    reload(&mut st.borrow_mut());
    rebuild(ui, &mut st.borrow_mut());
    ui.set_irq_threads(threads as i32);

    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_set_msi(move |r, on| {
            let ui = weak.unwrap();
            let mut s = st.borrow_mut();
            let i = s.shown[r as usize];
            s.want[i].msi = Some(on);
            refresh_row(&ui, &s, r as usize);
        });
    }
    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_set_priority(move |r, p| {
            let ui = weak.unwrap();
            let mut s = st.borrow_mut();
            let i = s.shown[r as usize];
            s.want[i].priority = p.clamp(0, 3) as u32;
            refresh_row(&ui, &s, r as usize);
        });
    }
    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_toggle_cpu(move |r, c| {
            let ui = weak.unwrap();
            let mut s = st.borrow_mut();
            let i = s.shown[r as usize];
            if c < 0 {
                s.want[i].cpus = 0;
            } else {
                s.want[i].cpus ^= 1u64 << c;
            }
            refresh_row(&ui, &s, r as usize);
        });
    }
    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_show_all(move |all| {
            let mut s = st.borrow_mut();
            s.show_all = all;
            rebuild(&weak.unwrap(), &mut s);
        });
    }
    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_discard(move || {
            let mut s = st.borrow_mut();
            s.want = s.devices.iter().map(|d| d.settings.clone()).collect();
            rebuild(&weak.unwrap(), &mut s);
        });
    }

    // Apply / reset run on a worker thread so the window stays responsive.
    let run = {
        let (st, weak) = (st.clone(), ui.as_weak());
        Rc::new(move |reset_row: Option<usize>| {
            let s = st.borrow();
            let jobs: Vec<(Device, Settings)> = match reset_row {
                Some(r) => vec![(s.devices[s.shown[r]].clone(), Settings::default())],
                None => s
                    .devices
                    .iter()
                    .zip(&s.want)
                    .filter(|(d, w)| d.settings != **w)
                    .map(|(d, w)| (d.clone(), w.clone()))
                    .collect(),
            };
            drop(s);
            if jobs.is_empty() {
                return;
            }
            let ui = weak.unwrap();
            if !ui.get_elevated() || ui.get_irq_busy() || ui.get_ua_busy() { return; }
            ui.set_irq_busy(true);
            ui.set_irq_status(l("Применяю…", "Applying…").into());
            let weak2 = weak.clone();
            let reset = reset_row.is_some();
            std::thread::spawn(move || {
                let msg = (|| {
                    let j = Journal::default();
                    let followed = crate::reserve::follows_gpu();
                    let mut errors = Vec::new();
                    let live = irq::devices();
                    if jobs.iter().any(|(d, w)| {
                        !live.iter().any(|cur| cur.instance == d.instance && cur.settings == d.settings)
                        || !reset && d.settings.cpus != w.cpus && crate::reserve::groups() != 1
                    }) {
                        return Err(l("Конфигурация изменилась или не поддерживается. Проверь устройства.", "Configuration changed or unsupported. Check devices.").to_string());
                    }
                    let changes: Vec<_> = jobs.iter().map(|(d, w)| irq::as_tweak(d, w)).collect();
                    if reset {
                        tweaks::undo(&changes[0], &j)?;
                    } else {
                        tweaks::apply_batch(&changes, tweaks::Batch::Manual, &j)?;
                        let touched: Vec<String> = jobs.iter().map(|(d, _)| d.instance.clone()).collect();
                        crate::autoaffinity::changed_by_hand(&touched);
                    }
                    // The GPU may have left the CPU that is closed for it.
                    if let Err(e) = crate::reserve::drop_if_unused(followed) {
                        errors.push(e);
                    }
                    if errors.is_empty() {
                        Ok(format!(
                            "✓ {} · {}",
                            l(if reset { "Сброшено" } else { "Сохранено" }, if reset { "Reset" } else { "Saved" }),
                            l("заработает после перезагрузки", "takes effect after a reboot")
                        ))
                    } else {
                        Err(errors.join(" | "))
                    }
                })()
                .unwrap_or_else(|e| e);
                let _ = weak2.upgrade_in_event_loop(move |ui| {
                    ui.set_irq_status(SharedString::from(msg));
                    ui.set_irq_busy(false);
                    ui.invoke_irq_reload();
                    ui.invoke_ua_refresh();
                });
            });
        })
    };
    {
        let run = run.clone();
        ui.on_irq_apply(move || run(None));
    }
    ui.on_irq_reset(move |r| run(Some(r as usize)));
    {
        let (st, weak) = (st.clone(), ui.as_weak());
        ui.on_irq_reload(move || {
            let mut s = st.borrow_mut();
            reload(&mut s);
            let ui = weak.unwrap();
            rebuild(&ui, &mut s);
            show_pinned(&ui);
            crate::latency_page::show_now(&ui);
        });
    }
}

/// One click's interrupts checkbox. Interrupts already pinned (by AutoAffinity, the precise search or
/// by hand) are a choice: one click keeps them. Called after every change, not only at start.
pub fn show_pinned(ui: &AppWindow) {
    let pinned = crate::autoaffinity::gpu_pinned();
    let note: slint::SharedString = pinned
        .as_ref()
        .map(|c| {
            format!(
                "{} {}: {}",
                l("Прерывания уже настроены, видеокарта на CPU", "Interrupts are already set, GPU on CPU"),
                c.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", "),
                l("кнопка их не трогает. Поставь галочку, только если хочешь перемерить быстрым способом.", "the button leaves them alone. Tick this only to re-measure the quick way.")
            )
        })
        .unwrap_or_default()
        .into();
    // Same state as before: the user's own tick stays.
    if ui.get_oc_aa_note() == note {
        return;
    }
    ui.set_oc_aa(pinned.is_none());
    ui.set_oc_aa_note(note);
}
