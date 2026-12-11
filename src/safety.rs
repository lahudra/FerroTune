//! "Safety before tweaks" card on the Overview: score in percent, what it is
//! made of, and buttons that let the user make a restore point themselves.

use slint::{ComponentHandle, SharedString};

use crate::restore::{self, Safety};
use crate::sys::l;
use crate::AppWindow;

fn age_text(h: f64) -> String {
    if h < 1.0 {
        l("меньше часа назад", "less than an hour ago").to_string()
    } else if h < 48.0 {
        format!("{:.0} {}", h.floor(), l("ч назад", "h ago"))
    } else {
        format!("{:.0} {}", (h / 24.0).floor(), l("дн. назад", "days ago"))
    }
}

fn show(ui: &AppWindow, s: &Safety) {
    ui.set_safety_score(s.score() as i32);
    ui.set_safety_protection(s.protection);
    let (point, text) = match s.newest_hours {
        _ if s.unknown => (-1, l("не удалось прочитать список точек", "could not read the restore point list").to_string()),
        Some(h) => (if s.fresh() { 2 } else { 1 }, format!("{} {}", l("последняя:", "newest:"), age_text(h))),
        None => (0, l("ни одной нет", "there are none").to_string()),
    };
    ui.set_safety_point(point);
    ui.set_safety_point_text(text.into());
}

/// Re-read the state on a worker thread (WMI is slow) and update the card.
fn refresh(ui: &AppWindow) {
    ui.set_safety_score(-1);
    let weak = ui.as_weak();
    std::thread::spawn(move || {
        let s = restore::check();
        let _ = weak.upgrade_in_event_loop(move |ui| show(&ui, &s));
    });
}

pub fn setup(ui: &AppWindow) {
    refresh(ui);
    {
        let weak = ui.as_weak();
        ui.on_safety_refresh(move || refresh(&weak.unwrap()));
    }
    ui.on_safety_open_settings(restore::open_settings);
    {
        let weak = ui.as_weak();
        ui.on_safety_create(move || {
            let ui = weak.unwrap();
            ui.set_safety_busy(true);
            ui.set_safety_msg(l("Создаю точку восстановления, это до минуты…", "Creating a restore point, up to a minute…").into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let msg = match restore::create_now() {
                    Ok(()) => format!("✓ {}", l("Точка восстановления создана", "Restore point created")),
                    Err(e) => e,
                };
                let s = restore::check();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    show(&ui, &s);
                    ui.set_safety_msg(SharedString::from(msg));
                    ui.set_safety_busy(false);
                });
            });
        });
    }
}
