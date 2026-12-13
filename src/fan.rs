//! Fan curves for the BIOS. FerroTune only suggests the numbers and shows where to enter them: the
//! board runs the fans by itself, with no driver and nothing in the background.
//!
//! Rules every curve keeps: it never falls as the temperature rises, the last point is 100% at 85 °C
//! or less, the fan never stops.

use std::rc::Rc;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::hw::HwInfo;
use crate::sys::l;
use crate::{AppWindow, FanPoint};

/// (CPU temperature °C, fan duty %), straight lines in between. Each one bends upwards, so a straight
/// line between any two of its points never goes below it: fewer points in the BIOS = cooler, not hotter.
const CPU: [[(f32, f32); 4]; 3] = [
    [(50.0, 25.0), (65.0, 40.0), (75.0, 60.0), (85.0, 100.0)],  // quiet
    [(45.0, 30.0), (60.0, 45.0), (70.0, 65.0), (82.0, 100.0)],  // balanced
    [(40.0, 40.0), (55.0, 60.0), (65.0, 75.0), (75.0, 100.0)],  // cold
];
/// Case fans cool the graphics card too, and the BIOS mostly sees the CPU only: a higher floor.
const CASE: [[(f32, f32); 4]; 3] = [
    [(50.0, 30.0), (65.0, 40.0), (75.0, 55.0), (85.0, 100.0)],
    [(45.0, 35.0), (60.0, 45.0), (70.0, 60.0), (82.0, 100.0)],
    [(40.0, 45.0), (55.0, 60.0), (65.0, 75.0), (75.0, 100.0)],
];
/// A 3-pin fan is slowed by lower voltage and may not start on too little.
const DC_FLOOR: f32 = 50.0;

fn at(curve: &[(f32, f32); 4], t: f32) -> f32 {
    if t <= curve[0].0 {
        return curve[0].1;
    }
    for w in curve.windows(2) {
        let ((t0, d0), (t1, d1)) = (w[0], w[1]);
        if t <= t1 {
            return d0 + (d1 - d0) * (t - t0) / (t1 - t0);
        }
    }
    100.0
}

/// The curve for a BIOS that takes no temperature above `limit` (0 = any): squeezed towards 30 °C so that
/// it reaches 100% right at the limit. Every speed comes earlier than before, never later.
fn within(mut curve: [(f32, f32); 4], limit: u32) -> [(f32, f32); 4] {
    let (to, limit) = (curve[3].0, limit as f32);
    if limit >= 45.0 && limit < to {
        for p in &mut curve {
            p.0 = 30.0 + (p.0 - 30.0) * (limit - 30.0) / (to - 30.0);
        }
    }
    curve
}

/// `n` points to type into the BIOS: (°C, %), duty rounded up to 5.
pub fn points(mode: usize, case: bool, dc: bool, n: usize, limit: u32) -> Vec<(u32, u32)> {
    let curve = &within((if case { CASE } else { CPU })[mode.min(2)], limit);
    let (from, to, n) = (curve[0].0, curve[3].0, n.clamp(2, 8));
    (0..n)
        .map(|i| {
            let t = (from + (to - from) * i as f32 / (n - 1) as f32).round();
            let d = at(curve, t).max(if dc { DC_FLOOR } else { 0.0 });
            (t as u32, ((d / 5.0 - 0.001).ceil() * 5.0) as u32)
        })
        .collect()
}

/// How many points the maker's BIOS usually has. The user can pick another number.
fn usual_points(board: &str) -> i32 {
    match maker(board) {
        "gigabyte" => 7,
        "asus" => 8,
        "msi" | "asrock" => 4,
        _ => 5,
    }
}

/// Highest temperature the CPU fan's curve takes, where it is known (0 = unknown, the user picks it).
/// Windows cannot see these limits: they are part of the BIOS program. ASUS manuals give 75 °C.
fn usual_limit(board: &str) -> i32 {
    if maker(board) == "asus" { 75 } else { 0 }
}

fn maker(board: &str) -> &'static str {
    let b = board.to_ascii_lowercase();
    ["gigabyte", "asus", "asrock", "msi"].into_iter().find(|m| b.starts_with(m)).unwrap_or("")
}

/// Where the curve is in this maker's BIOS. No hotkeys on purpose: F6 opens the fan page on one maker's
/// boards and resets the whole BIOS on another's.
fn path(board: &str) -> &'static str {
    match maker(board) {
        "gigabyte" => l(
            "Открой пункт Smart Fan 5 или Smart Fan 6. Выбери разъём (CPU_FAN или SYS_FAN), поставь Speed Control: Manual и впиши точки.",
            "Open Smart Fan 5 or Smart Fan 6. Pick the header (CPU_FAN or SYS_FAN), set Speed Control to Manual and enter the points.",
        ),
        "asus" => l(
            "Advanced Mode → Monitor → Q-Fan Configuration. Поставь CPU Fan Profile (или Chassis Fan Profile): Manual. Впиши Point1, Point2 и дальше: Temperature и Duty Cycle. На старых платах точек 3 или 4.",
            "Advanced Mode → Monitor → Q-Fan Configuration. Set CPU Fan Profile (or Chassis Fan Profile) to Manual. Enter Point1, Point2 and so on: Temperature and Duty Cycle. Older boards have 3 or 4 points.",
        ),
        "msi" => l(
            "Открой Hardware Monitor, выбери вентилятор (CPU 1 или System), включи Smart Fan Mode и перетащи точки на графике.",
            "Open Hardware Monitor, pick the fan (CPU 1 or System), turn on Smart Fan Mode and drag the points on the graph.",
        ),
        "asrock" => l(
            "H/W Monitor → Fan-Tastic Tuning, или настройка вентилятора: Customize. Впиши точки, а Critical Temperature поставь равной последней точке: с неё вентилятор крутится на 100%.",
            "H/W Monitor → Fan-Tastic Tuning, or the fan's setting: Customize. Enter the points and set Critical Temperature to the last one: from there the fan runs at 100%.",
        ),
        _ => l(
            "Найди раздел со словами Fan, Smart Fan, Q-Fan или Hardware Monitor. Выбери вентилятор, режим Manual или Customize и впиши точки.",
            "Look for a section named Fan, Smart Fan, Q-Fan or Hardware Monitor. Pick the fan, choose Manual or Customize and enter the points.",
        ),
    }
}

/// The curve as an SVG path on the chart's 100 × 28 field: 30..100 °C to the right, 0..100% up.
fn line(p: &[(u32, u32)]) -> String {
    let x = |t: u32| (t as f32 - 30.0) / 70.0 * 100.0;
    let y = |d: u32| (100 - d) as f32 * 0.28;
    let (Some(first), Some(last)) = (p.first(), p.last()) else { return String::new() };
    let mut s = format!("M 0 {:.2}", y(first.1));
    for &(t, d) in p {
        s += &format!(" L {:.1} {:.2}", x(t), y(d));
    }
    s + &format!(" L 100 {:.2}", y(last.1))
}

fn show(ui: &AppWindow) {
    let limit = if ui.get_fan_case() { ui.get_fan_limit_case() } else { ui.get_fan_limit_cpu() };
    let p = points(ui.get_fan_mode().max(0) as usize, ui.get_fan_case(), ui.get_fan_dc(), ui.get_fan_count().max(2) as usize, limit.max(0) as u32);
    ui.set_fan_line(line(&p).into());
    let rows: Vec<FanPoint> = p
        .iter()
        .enumerate()
        .map(|(i, &(t, d))| FanPoint { n: i as i32 + 1, temp: t as i32, duty: d as i32, x: (t as f32 - 30.0) / 70.0, y: 1.0 - d as f32 / 100.0 })
        .collect();
    ui.set_fan_points(ModelRc::from(Rc::new(VecModel::from(rows))));
}

pub fn setup(ui: &AppWindow, hw: &HwInfo) {
    ui.set_fan_laptop(hw.laptop);
    ui.set_fan_board(SharedString::from(hw.board.as_str()));
    ui.set_fan_count(usual_points(&hw.board));
    ui.set_fan_limit_cpu(usual_limit(&hw.board));
    ui.set_fan_path(path(&hw.board).into());
    let weak = ui.as_weak();
    ui.on_fan_update(move || show(&weak.unwrap()));
    show(ui);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every combination the page can show is safe to enter.
    #[test]
    fn every_curve_is_safe() {
        for mode in 0..3 {
            for case in [false, true] {
                for dc in [false, true] {
                    for (n, limit) in [4, 5, 7, 8].into_iter().flat_map(|n| [0, 50, 55, 60, 65, 70, 75, 80].map(|l| (n, l))) {
                        let p = points(mode, case, dc, n, limit);
                        let what = format!("{mode} {case} {dc} {limit}: {p:?}");
                        assert_eq!(p.len(), n, "{what}");
                        assert!(p.windows(2).all(|w| w[0].0 < w[1].0 && w[0].1 <= w[1].1), "{what}");
                        assert!(p[n - 1].1 == 100 && p[n - 1].0 <= if limit == 0 { 85 } else { limit }, "{what}");
                        assert!(p.iter().all(|&(t, d)| d % 5 == 0 && d >= if dc { 50 } else { 25 } && d <= 100 && t >= 30), "{what}");
                        // The BIOS draws straight lines: at no temperature is the fan slower than meant.
                        let curve = &(if case { CASE } else { CPU })[mode];
                        let squeezed = within(*curve, limit);
                        for t in 30..100 {
                            assert!(at(&squeezed, t as f32) + 0.01 >= at(curve, t as f32), "{what}, {t} °C");
                        }
                        for w in p.windows(2) {
                            for t in w[0].0..=w[1].0 {
                                let d = w[0].1 as f32 + (w[1].1 - w[0].1) as f32 * (t - w[0].0) as f32 / (w[1].0 - w[0].0) as f32;
                                assert!(d + 0.6 >= at(curve, t as f32), "{what}, {t} °C: {d}");
                            }
                        }
                    }
                }
            }
        }
    }

    /// A real board's case fans: the BIOS stops at 60 °C, so 100% has to be there.
    #[test]
    fn limit_is_the_last_point() {
        let p = points(1, true, false, 7, 60);
        assert_eq!(p.last(), Some(&(60, 100)), "{p:?}");
        assert!(p[0].0 < 45, "{p:?}");
        // A limit above the curve's own end changes nothing.
        assert_eq!(points(2, false, false, 5, 80), points(2, false, false, 5, 0));
    }

    #[test]
    fn colder_mode_never_spins_slower() {
        for set in [CPU, CASE] {
            for t in 30..100 {
                let d = |m: usize| at(&set[m], t as f32);
                assert!(d(0) <= d(1) && d(1) <= d(2), "{t}");
            }
        }
    }

    #[test]
    fn makers() {
        assert_eq!(usual_points("Gigabyte B650M GAMING WIFI"), 7);
        assert_eq!(usual_points("ASUS ROG STRIX B850-F"), 8);
        assert_eq!(usual_points("MSI MAG B650 TOMAHAWK"), 4);
        assert_eq!(usual_points("ASRock B760M Pro RS/D4"), 4);
        assert_eq!(usual_points("HP 8B3A"), 5);
        // MSI's F6 is "load optimized defaults": no page may tell people to press it.
        for b in ["Gigabyte", "ASUS", "MSI", "ASRock", "x"] {
            assert!(!path(b).contains("F6") && !path(b).contains("F7"));
        }
    }
}
