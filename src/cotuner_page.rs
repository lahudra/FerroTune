//! "CPU undervolt" page: CoTuner inside FerroTune.
//!
//! The page only reads CoTuner's state and starts it. Every run goes to a separate console
//! window (`ferrotune --cotuner <cmd>`), the same tested code path as the standalone
//! cotuner.exe, including resume after a crash.

use std::os::windows::process::CommandExt;

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::sys::{self, l};
use crate::{AppWindow, CoScore};

pub const FLAG: &str = "--cotuner";

const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;

/// Commands the page may start, so a UI bug can never run something else.
const ALLOWED: &[&str] = &["tune", "resume", "verify", "stress", "info", "status", "reset"];

fn fmt_secs(s: f64) -> String {
    let m = (s / 60.0).round() as u64;
    if m < 60 {
        format!("{m} {}", l("мин", "min"))
    } else {
        format!("{} {} {} {}", m / 60, l("ч", "h"), m % 60, l("мин", "min"))
    }
}

fn pct(x: f64) -> String {
    format!("{:+.1}%", x * 100.0)
}

fn ints(v: &Option<Vec<i32>>) -> ModelRc<i32> {
    ModelRc::new(VecModel::from(v.clone().unwrap_or_default()))
}

fn refresh(ui: &AppWindow) {
    let Ok(exe) = std::env::current_exe() else { return };
    let s = cotuner::api::summary(&cotuner::api::data_dir(&exe));
    ui.set_co_has_state(s.is_some());
    let Some(s) = s else {
        ui.set_co_done(false);
        ui.set_co_reco(ints(&None));
        ui.set_co_safe(ints(&None));
        ui.set_co_max(ints(&None));
        ui.set_co_stage_text(SharedString::new());
        ui.set_co_gains_text(SharedString::new());
        ui.set_co_scores(ModelRc::default());
        ui.set_co_tolerances(ModelRc::default());
        return;
    };
    ui.set_co_done(s.done);
    ui.set_co_reco(ints(&s.reco));
    ui.set_co_safe(ints(&s.safe));
    ui.set_co_max(ints(&s.max));
    let mut scores = Vec::new();
    let mut tolerances = Vec::new();
    if s.reco.is_some() && s.benchmarks.iter().any(|rows| !rows.is_empty()) {
        for (rows, tol) in s.benchmarks.iter().zip(s.tolerances) {
            let note = match tol {
                Some(t) => format!("{}  1T {:.2}%  ·  MT {:.2}%  ·  {} {:.2}%",
                    l("Пороги", "Thresholds"), t.single * 100., t.multi * 100.,
                    l("эффективность", "efficiency"), t.efficiency * 100.),
                None => l("Результат старого алгоритма", "Earlier scoring method").into(),
            };
            tolerances.push(SharedString::from(note));
            let single = rows.iter().map(|b| b.single).fold(0.0, f64::max);
            let multi = rows.iter().map(|b| b.multi).fold(0.0, f64::max);
            let bars = rows.iter().map(|b| CoScore {
                offset: b.value,
                single: format!("{:.1}", b.single).into(),
                multi: format!("{:.1}", b.multi).into(),
                efficiency: b.efficiency.map_or_else(|| "—".to_owned(), |e| format!("{e:.2}")).into(),
                single_bar: if single > 0.0 { (b.single / single) as f32 } else { 0.0 },
                multi_bar: if multi > 0.0 { (b.multi / multi) as f32 } else { 0.0 },
                selected: b.selected,
            }).collect::<Vec<_>>();
            scores.push(ModelRc::new(VecModel::from(bars)));
        }
    }
    ui.set_co_scores(ModelRc::new(VecModel::from(scores)));
    ui.set_co_tolerances(ModelRc::new(VecModel::from(tolerances)));
    let mut stage = format!(
        "{} {} · {} {} · {} {} · {} {}",
        l("Этап:", "Stage:"),
        s.stage,
        l("пресет", "preset"),
        s.preset,
        l("вылетов", "crashes"),
        s.crashes,
        l("время тестов", "test time"),
        fmt_secs(s.active_secs)
    );
    if !s.done && s.reco.is_none() {
        let found = s.cores.iter().filter(|c| c.0.is_some()).count();
        stage += &format!(" · {} {found}/{}", l("ядер готово", "cores done"), s.cores.len());
        let ranked = s.benchmarks.iter().filter(|rows| !rows.is_empty()).count();
        if ranked > 0 {
            stage += &format!(" · {} {ranked}/{}", l("бенчмарк", "benchmark"), s.cores.len());
        }
    }
    if let Some(order) = &s.preference {
        stage += &format!("\n{} · {order}", l("Приоритет ядер", "Core preference"));
    }
    ui.set_co_stage_text(stage.into());
    let gains = match s.gains {
        Some((fma, ntt, single, t0, t1)) => {
            let mut g = format!(
                "{} FMA {} · NTT {} · {} {}",
                l("Прирост:", "Gain:"),
                pct(fma),
                pct(ntt),
                l("одно ядро", "single core"),
                pct(single)
            );
            if let (Some(a), Some(b)) = (t0, t1) {
                g += &format!(" · {} {:.0}°C → {:.0}°C", l("температура", "temperature"), a, b);
            }
            if let Some([f, n, s1]) = s.profile_tolerances {
                g += &format!("\n{} · FMA {:.2}% · NTT {:.2}% · 1T {:.2}%",
                    l("Пороги профиля", "Profile thresholds"), f * 100., n * 100., s1 * 100.);
            }
            let clocks = s.effective_mhz.iter()
                .map(|v| v.map_or_else(|| "—".into(), |mhz| format!("{mhz:.2}")))
                .collect::<Vec<_>>();
            g += &format!("\nT0 Effective ({}) · {}", l("МГц по ядрам", "MHz per core"), clocks.join(" · "));
            if s.effective_mhz.iter().any(Option::is_none) {
                g += l("\n— нет показаний частоты, проверена только скорость вычислений.", "\n— no clock readings, only throughput checked.");
            }
            g
        }
        None => String::new(),
    };
    ui.set_co_gains_text(gains.into());
}

/// Start `ferrotune --cotuner <cmd> ...` in a new console window.
fn start(cmd: &str, preset: i32, align: bool) -> Result<(), String> {
    if !ALLOWED.contains(&cmd) {
        return Err(format!("unknown command {cmd}"));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut args = vec![FLAG.to_string(), cmd.to_string()];
    if cmd == "tune" {
        if align { args.push("--align".into()); }
        args.push("--preset".into());
        args.push(["quick", "normal", "thorough"][preset.clamp(0, 2) as usize].into());
    }
    args.extend(["--pause".into(), "--lang".into(), (if sys::ru() { "ru" } else { "en" }).into()]);
    std::process::Command::new(exe)
        .args(&args)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub fn setup(ui: &AppWindow, cores: usize) {
    cotuner::api::set_lang(sys::ru());
    let cpu = cotuner::api::cpu_support();
    ui.set_co_supported(cpu.supported);
    ui.set_co_intel(cotuner::api::is_intel());
    ui.set_co_cpu(cpu.brand.trim().trim_end_matches(" Processor").into());
    ui.set_co_arch(if ui.get_co_intel() { "Intel".into() } else { cpu.codename.into() });
    let est: Vec<SharedString> = ["quick", "normal", "thorough"]
        .iter()
        .map(|p| cotuner::api::estimate_secs(cores, p).map(|s| format!("~{}", fmt_secs(s))).unwrap_or_default().into())
        .collect();
    ui.set_co_estimates(ModelRc::new(VecModel::from(est)));
    refresh(ui);
    {
        let weak = ui.as_weak();
        ui.on_co_refresh(move || refresh(&weak.unwrap()));
    }
    {
        let weak = ui.as_weak();
        ui.on_co_run(move |cmd| {
            let ui = weak.unwrap();
            let msg = match start(cmd.as_str(), ui.get_co_preset(), ui.get_co_align()) {
                Ok(()) => l("Открыл окно CoTuner. Следи за ним там; эта страница обновится сама.", "CoTuner window opened. Follow it there; this page updates by itself.").to_string(),
                Err(e) => format!("{} {e}", l("Не удалось запустить:", "Could not start:")),
            };
            ui.set_co_msg(msg.into());
        });
    }
}
