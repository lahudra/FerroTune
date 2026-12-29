#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod amd;
mod amd_page;
mod autoaffinity;
mod autostart;
mod autoruns;
mod bench;
mod browser;
mod cleanup;
mod device_cleanup;
mod clock;
mod coresearch;
mod cotuner_page;
mod debloat;
mod drivers;
mod fan;
mod ddu;
mod gamebench;
mod gamescan;
mod hotkey;
mod hw;
mod irq;
mod irq_page;
mod latency;
mod latency_page;
mod net;
mod nic;
mod radio;
mod ram;
mod nvidia;
mod nv_job;
mod nvidia_page;
mod reg;
mod reserve;
mod reserve_page;
mod restore;
mod safety;
mod special;
mod svc;
mod sys;
mod timer;
mod testmem;
mod drs;
mod tools_page;
mod uninstall;
mod trust;
mod tweaks;

use std::rc::Rc;

use slint::{Model, ModelRc, SharedString, VecModel};

use sys::l;
use tweaks::{Journal, Level, Restart, Status, Tweak};

slint::include_modules!();

#[test]
fn telemetry_panel_keeps_the_main_switch_independent() {
    let hw = hw::detect();
    let journal = Journal::default();
    let mut nested = 0;
    let mut services = 0;
    for t in tweaks::catalog().iter().filter(|t| t.service_privacy()) {
        let row = make_row(t, &hw, &journal, false);
        assert!(!row.selected);
        for op in &t.svc {
            assert!(row.service_details.contains(&op.name));
            services += 1;
        }
        if t.id == "telemetry" {
            assert!(!row.nested_service && row.common && t.oneclick);
            assert_eq!(t.svc.len(), 1);
            assert_eq!(t.svc[0].name, "DiagTrack");
        } else {
            assert!(row.nested_service && !row.common && !t.oneclick);
            nested += 1;
        }
    }
    assert_eq!((services, nested), (10, 5));
}

#[test]
#[ignore = "offscreen UI and live read-only hardware inventory, run in isolation"]
fn render_all_pages() {
    use slint::platform::{self, software_renderer::{MinimalSoftwareWindow, RepaintBufferType}, Platform, WindowAdapter};
    use std::{cell::Cell, time::Duration};
    struct Screen(Rc<MinimalSoftwareWindow>, Rc<Cell<u64>>);
    impl Platform for Screen {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> { Ok(self.0.clone()) }
        fn duration_since_start(&self) -> Duration { Duration::from_millis(self.1.get()) }
    }
    let win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    let time = Rc::new(Cell::new(1));
    platform::set_platform(Box::new(Screen(win.clone(), time.clone()))).unwrap();
    sys::init_lang();
    let hw = hw::detect();
    let ui = AppWindow::new().unwrap();
    ui.global::<L>().set_ru(sys::ru());
    ui.set_hw(ModelRc::new(VecModel::from(hw_rows(&hw))));
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    let journal = Journal::default();
    let catalog = tweaks::catalog();
    let model = Rc::new(VecModel::from(catalog.iter().filter(|t| t.id != "power_plan")
        .map(|t| make_row(t, &hw, &journal, false)).collect::<Vec<_>>()));
    ui.set_tweaks(ModelRc::from(model.clone()));
    let removed = model.remove(1);
    model.insert(0, TweakRow { id: "obsolete".into(), selected: true, ..Default::default() });
    refresh_rows(&model, &hw, &journal, &[]);
    assert_eq!(model.row_data(1).unwrap().id, removed.id);
    assert!(!model.iter().any(|row| row.id == "obsolete" || row.id == "power_plan"));
    update_counts(&ui, &model);
    let optional = catalog.iter().filter(|t| t.id == "services_trim" || t.special.as_deref() == Some("defender")).count();
    assert_eq!(ui.get_tweak_count(), 46 + optional as i32);
    assert_eq!(ui.get_selected_count(), 0);
    eprintln!("{} / {} tweaks, RU={}", ui.get_applied_count(), ui.get_tweak_count(), sys::ru());
    irq_page::setup(&ui, hw.threads as usize);
    fan::setup(&ui, &hw);
    cotuner_page::setup(&ui, hw.cores as usize);
    browser::setup(&ui);
    // No network at startup, including repeated visits to other pages.
    let requests = Rc::new(Cell::new(0));
    ui.set_nv_has_gpu(true);
    let (calls, weak) = (requests.clone(), ui.as_weak());
    ui.on_nv_reload_list(move || {
        calls.set(calls.get() + 1);
        weak.unwrap().set_nv_drivers_note("Loading".into());
    });
    ui.show().unwrap();
    for (w, h) in [(900, 600), (1180, 760)] {
        win.set_size(slint::PhysicalSize::new(w, h));
        for p in 0..=17 {
            ui.set_gpu_amd(p == 17);
            ui.set_page(if p == 17 { 5 } else { p });
            platform::update_timers_and_animations();
            time.set(time.get() + 500);
            platform::update_timers_and_animations();
            assert_eq!(requests.get(), i32::from(w != 900 || p >= 5));
            let image = ui.window().take_snapshot().unwrap();
            assert_eq!((image.width(), image.height()), (w, h));
            let text = image.as_bytes().chunks_exact(w as usize * 4).flat_map(|row| row[240 * 4..].chunks_exact(4))
                .filter(|pixel| pixel[0] > 125 && pixel[1] > 125).count();
            assert!(text > 150, "blank page {p} at {w}x{h}, {text} bright pixels");
            if let Some(dir) = std::env::var_os("FERROTUNE_AUDIT_UI") {
                std::fs::write(std::path::Path::new(&dir).join(format!("page-{w}-{p}.rgba")), image.as_bytes()).unwrap();
            }
        }
    }
    ui.hide().unwrap();
}

fn hw_rows(h: &hw::HwInfo) -> Vec<HwRow> {
    let row = |icon: &str, label: &str, value: String| HwRow { icon: icon.into(), label: label.into(), value: value.into() };
    let gpus = if h.gpus.is_empty() {
        l("не найдена", "not found").to_string()
    } else {
        h.gpus.iter().map(|g| format!("{}, {} {}", g.name, l("драйвер", "driver"), g.driver)).collect::<Vec<_>>().join("\n")
    };
    vec![
        row("cpu", l("Процессор", "Processor"), format!("{}, {} {} / {} {}", h.cpu, h.cores, l("ядер", "cores"), h.threads, l("потоков", "threads"))),
        row("gpu", l("Видеокарта и драйвер", "Graphics card and driver"), gpus),
        row("ram", l("Память", "Memory"), format!("{:.0} {}", h.ram_gb, l("ГБ", "GB"))),
        row("board", l("Материнская плата", "Motherboard"), h.board.clone()),
        row("bios", "BIOS", h.bios.clone()),
        row("windows", "Windows", h.windows.clone()),
        row("desktop", l("Тип", "Type"), l(if h.laptop { "Ноутбук" } else { "Настольный ПК" }, if h.laptop { "Laptop" } else { "Desktop" }).into()),
    ]
}

fn restart_text(r: Restart) -> &'static str {
    match r {
        Restart::None => "",
        Restart::Explorer => l("после перезапуска Проводника", "after restarting Explorer"),
        Restart::Logoff => l("после выхода из системы", "after signing out"),
        Restart::Reboot => l("после перезагрузки", "after a reboot"),
    }
}

/// Filter group by what the tweak does for the user (its tags), falling back to its category.
fn category_key(t: &Tweak) -> &'static str {
    let has = |k: &[&str]| t.tags.iter().any(|g| k.contains(&g.as_str()));
    if has(&["fps", "input", "smooth", "aim"]) {
        return "gaming";
    }
    if has(&["privacy"]) {
        return "privacy";
    }
    if has(&["look", "comfort"]) {
        return "interface";
    }
    if !t.tags.is_empty() {
        return "system";
    }
    match t.category {
        tweaks::Category::Privacy => "privacy",
        tweaks::Category::Gaming => "gaming",
        tweaks::Category::Interface => "interface",
        tweaks::Category::System => "system",
    }
}

fn make_row(t: &Tweak, hw: &hw::HwInfo, j: &Journal, selected: bool) -> TweakRow {
    let (st, details) = tweaks::status_details(t);
    let reason = if t.needs_original() && st == Status::Applied {
        // Allow undo even if the app has since been uninstalled.
        (!j.has(&t.id)).then(|| l("уже настроено вне FerroTune, исходное состояние неизвестно",
            "already configured outside FerroTune, original state unknown").to_string())
    } else {
        t.unavailable(hw)
    };
    TweakRow {
        id: t.id.as_str().into(),
        title: t.title().into(),
        desc: if t.special.as_deref() == Some("usbpower") && st == Status::Partial {
            crate::nic::usb_description(t).into()
        } else { t.desc().into() },
        service_details: details.trim_start().into(),
        nested_service: t.service_privacy() && t.id != "telemetry",
        category: category_key(t).into(),
        advanced: t.level == Level::Advanced,
        risky: t.level == Level::Risky,
        common: t.common,
        status: match st {
            Status::NotApplied => 0,
            Status::Partial => 1,
            Status::Applied => 2,
        },
        selected: selected && reason.is_none(),
        available: reason.is_none(),
        reason: reason.unwrap_or_default().into(),
        restart: restart_text(t.restart).into(),
        tags: ModelRc::new(VecModel::from(t.tags.iter().map(|g| SharedString::from(g.as_str())).collect::<Vec<_>>())),
    }
}

fn refresh_row(model: &VecModel<TweakRow>, i: usize, t: &Tweak, hw: &hw::HwInfo, j: &Journal, keep: bool) {
    let mut row = make_row(t, hw, j, keep);
    // A pending flip must not turn into its opposite after an external change.
    if model.row_data(i).is_some_and(|old| (old.status == 2) != (row.status == 2)) {
        row.selected = false;
    }
    model.set_row_data(i, row);
}

/// Re-read every row after a change: tweaks can share a service or a value, so others may change too.
/// `done` loses its pending mark, the rest keep theirs.
fn refresh_rows(model: &VecModel<TweakRow>, hw: &hw::HwInfo, j: &Journal, done: &[Tweak]) {
    let mut catalog = tweaks::catalog();
    catalog.retain(|t| t.id != "power_plan");
    // An optional service or a legacy undo-only entry can disappear while the UI is open.
    for i in (0..model.row_count()).rev() {
        if model.row_data(i).is_some_and(|r| !catalog.iter().any(|t| t.id == r.id.as_str())) { model.remove(i); }
    }
    for (i, t) in catalog.iter().enumerate() {
        if let Some(old) = model.row_data(i).filter(|r| r.id.as_str() == t.id) {
            refresh_row(model, i, t, hw, j, old.selected && !done.iter().any(|d| d.id == t.id));
        } else {
            model.insert(i, make_row(t, hw, j, false));
        }
    }
}

/// The same from another page, when it changed a tweak.
pub(crate) fn reload_rows(ui: &AppWindow) {
    let m = ui.get_tweaks();
    if let Some(m) = m.as_any().downcast_ref::<VecModel<TweakRow>>() {
        refresh_rows(m, &hw::detect(), &Journal::default(), &[]);
        update_counts(ui, m);
    }
    ui.invoke_ua_refresh();
    ui.invoke_oc_refresh();
}

fn update_counts(ui: &AppWindow, model: &VecModel<TweakRow>) {
    let rows: Vec<TweakRow> = model.iter().collect();
    ui.set_tweak_count(rows.iter().filter(|r| !r.nested_service).count() as i32);
    ui.set_applied_count(rows.iter().filter(|r| !r.nested_service && r.status == 2).count() as i32);
    ui.set_pending_services(rows.iter().filter(|r| r.nested_service && r.selected).count() as i32);
    ui.set_selected_count(rows.iter().filter(|r| r.selected).count() as i32);
    let bad = rows.iter().any(|r| r.id.as_str() == "clock_repair" && r.available && r.status == 0);
    if bad && !ui.get_ck_bad() {
        ui.set_ck_status(SharedString::new()); // undone: "the normal timer is back" is no longer true
    }
    ui.set_ck_bad(bad);
}

fn main() -> Result<(), slint::PlatformError> {
    // `ferrotune --cotuner <args>`: run CoTuner's command line in a console window.
    // The GUI starts this for the "CPU undervolt" page, and so does CoTuner's after-crash task.
    let argv: Vec<String> = std::env::args().collect();
    // `ferrotune --bench <secs>`: smoothness benchmark window. `--bench-cores`: its variant for the precise affinity search.
    if argv.get(1).map(String::as_str) == Some(gamebench::FLAG) {
        std::process::exit(gamebench::main(&argv[2..]));
    }
    if argv.get(1).map(String::as_str) == Some(bench::CORES_FLAG) {
        std::process::exit(bench::main_cores(&argv[2..]));
    }
    if argv.get(1).map(String::as_str) == Some(bench::FLAG) {
        std::process::exit(bench::main(&argv[2..]));
    }
    // `ferrotune --lat-dump <secs>`: where GPU / USB interrupt work runs, per CPU (console).
    if argv.get(1).map(String::as_str) == Some("--lat-dump") {
        let secs = argv.get(2).and_then(|s| s.parse().ok()).unwrap_or(30u64);
        match latency::measure(secs, &std::sync::atomic::AtomicBool::new(false)) {
            Ok(r) => {
                println!("max DPC {:.0} us, max ISR {:.0} us", r.max_dpc_us, r.max_isr_us);
                for (cpu, m) in r.cpu_modules.iter().enumerate() {
                    let sum = |p: &[&str]| m.iter().filter(|(k, _)| p.iter().any(|x| k.starts_with(x))).map(|(_, v)| v).sum::<f64>();
                    let (g, u, all) = (sum(&["nvlddmkm", "dxgkrnl"]), sum(&["usbxhci", "ucx01000", "wdf01000"]), m.values().sum::<f64>());
                    if all > 0.0 {
                        println!("CPU {cpu:>2}: all {all:>7.3}  gpu {g:>7.3}  usb {u:>7.3}");
                    }
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // `ferrotune --aa-apply`: quick AutoAffinity from a console: plan, print, apply (journaled).
    if argv.get(1).map(String::as_str) == Some("--aa-apply") {
        sys::init_lang();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        match autoaffinity::plan(10, &cancel, |t, _| println!("{t}")) {
            Ok(p) => {
                println!("{}", p.reason());
                let a = p.assign(&autoaffinity::Live::read());
                a.set.iter().map(autoaffinity::Seat::line).chain(a.stay.iter().cloned()).for_each(|x| println!("{x}"));
                match autoaffinity::apply(&a, p.stays_closed()) {
                    Ok(n) => println!("applied: {n} devices, reboot needed"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // `ferrotune --aa-search <mode> [--skip-game-cores] [--try-close]`: the full precise search, started by the window, which closes
    // meanwhile (a graphics driver restart would take it down). Reopens the window with the result.
    if argv.get(1).map(String::as_str) == Some(autoaffinity::SEARCH_FLAG) {
        sys::init_lang();
        sys::ensure_console("FerroTune · AutoAffinity");
        let asked = |flag: &str| argv.iter().any(|a| a == flag);
        std::process::exit(autoaffinity::run_search(argv.get(2).and_then(|s| s.parse().ok()).unwrap_or(1), asked(autoaffinity::SKIP_GAME_FLAG), asked(autoaffinity::TRY_CLOSE_FLAG)));
    }
    // `ferrotune --aa-precise <mode 0-2> [--try-close]`: the same search, printed as a table. Nothing is applied.
    if argv.get(1).map(String::as_str) == Some("--aa-precise") {
        sys::init_lang();
        let mode = argv.get(2).and_then(|s| s.parse().ok()).unwrap_or(1);
        let cancel = std::sync::atomic::AtomicBool::new(false);
        match autoaffinity::precise(mode, &[], argv.iter().any(|a| a == autoaffinity::TRY_CLOSE_FLAG), &cancel, |t, p| println!("[{:>3.0}%] {t}", p * 100.0)) {
            Ok(out) => {
                println!("\n{}\n", out.note);
                for (i, r) in out.rows.iter().enumerate() {
                    let name = if r.current { format!("{} (now)", autoaffinity::cpu_list(&r.cpus)) } else { autoaffinity::cpu_list(&r.cpus) };
                    println!(
                        "{} {name:<24} {:>+5.1}% ±{:.1}%  1% low {:>4.0}  avg {:>4.0}  response {:>5.1} µs (99%: {:.0})  longest {:>4.0} µs  runs {}  on {:.0?}",
                        if i == out.pick { '*' } else { ' ' }, r.gain, r.margin, r.low1_fps, r.avg_fps, r.resp_us, r.resp99_us, r.longest_us, r.runs, r.split
                    );
                }
                if let Some(c) = out.closed {
                    println!("CPU {} closed to the game: {:+.1}% ±{:.1}%", c.cpu, c.gain, c.margin);
                }
                let a = out.assign(out.pick, &autoaffinity::Live::read());
                println!();
                a.set.iter().map(autoaffinity::Seat::line).chain(a.stay).for_each(|x| println!("{x}"));
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // `ferrotune --timer`: the background 0.5 ms timer holder (tweak "timer_res").
    if argv.get(1).map(String::as_str) == Some(timer::FLAG) {
        std::process::exit(timer::run());
    }
    if argv.get(1).map(String::as_str) == Some(cotuner_page::FLAG) {
        sys::ensure_console("FerroTune · CoTuner");
        // A second worker could overwrite state.json or change CO during validation.
        let _worker = if sys::is_elevated() && !argv.iter().any(|arg| arg == "--sim") {
            match sys::exclusive(r"Global\FerroTune-CoTuner") {
                Ok(lock) => Some(lock),
                Err(e) => { eprintln!("CoTuner: {e}"); std::process::exit(1); }
            }
        } else { None };
        std::process::exit(cotuner::run_hosted(vec![cotuner_page::FLAG.into()], argv[2..].to_vec()));
    }
    // `ferrotune --nv-finish`: the driver install step (after DDU's reboot, or started by the window).
    if argv.get(1).map(String::as_str) == Some(nv_job::FLAG) {
        sys::init_lang();
        sys::ensure_console("FerroTune · NVIDIA");
        std::process::exit(nv_job::finish());
    }

    sys::init_lang();
    let elevated = sys::is_elevated();
    if !elevated && !std::env::args().any(|a| a == "--no-elevate") && sys::relaunch_elevated() {
        return Ok(());
    }

    let hw = Rc::new(hw::detect());
    // Keep the legacy power tweak in the catalog for Undo All, outside the selection model.
    let mut catalog = tweaks::catalog();
    catalog.retain(|t| t.id != "power_plan");
    let catalog = Rc::new(catalog);
    let journal = Journal::default();

    // A search cut off half way (console closed, power loss): put the GPU's setting back first.
    let recovered = if elevated { autoaffinity::recover_interrupted() } else { None };

    let ui = AppWindow::new()?;
    ui.global::<L>().set_ru(sys::ru());
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_elevated(elevated);
    ui.set_other_account(sys::other_account());
    ui.set_hw(ModelRc::new(VecModel::from(hw_rows(&hw))));
    if let Some(p) = argv.iter().skip_while(|a| *a != "--page").nth(1).and_then(|p| p.parse().ok()).filter(|p| (0..=16).contains(p)) {
        ui.set_page(p);
    }
    if let Some(t) = argv.iter().skip_while(|a| *a != "--tab").nth(1).and_then(|t| t.parse().ok()).filter(|t| (0..=5).contains(t)) {
        ui.set_auto_tab(t); // preview / screenshots
    }
    if let Some(f) = std::env::args().skip_while(|a| a != "--filter").nth(1).filter(|f| matches!(f.as_str(), "all" | "gaming" | "privacy" | "interface" | "system")) {
        ui.set_filter(f.into());
    }

    let model = Rc::new(VecModel::from(catalog.iter().map(|t| make_row(t, &hw, &journal, false)).collect::<Vec<_>>()));
    ui.set_tweaks(ModelRc::from(model.clone()));
    {
        let (weak, model, catalog, hw) = (ui.as_weak(), model.clone(), catalog.clone(), hw.clone());
        ui.on_refresh_services(move || {
            let ui = weak.unwrap();
            let j = Journal::default();
            for t in catalog.iter().filter(|t| t.service_privacy()) {
                if let Some(i) = model.iter().position(|r| r.id.as_str() == t.id) {
                    let keep = model.row_data(i).is_some_and(|r| r.selected);
                    refresh_row(&model, i, t, &hw, &j, keep);
                }
            }
            update_counts(&ui, &model);
        });
    }
    update_counts(&ui, &model);
    ui.set_status_text(l("Переключи нужное и нажми «Применить изменения».", "Flip what you need and press Apply changes.").into());

    {
        let (model, weak) = (model.clone(), ui.as_weak());
        ui.on_toggle(move |i| {
            let i = i as usize;
            if let Some(mut r) = model.row_data(i) {
                if r.available {
                    r.selected = !r.selected;
                    model.set_row_data(i, r);
                }
            }
            update_counts(&weak.unwrap(), &model);
        });
    }
    {
        let (model, weak) = (model.clone(), ui.as_weak());
        ui.on_select_common(move || {
            for i in 0..model.row_count() {
                let mut r = model.row_data(i).unwrap();
                r.selected = r.available && r.common && r.status != 2;
                model.set_row_data(i, r);
            }
            update_counts(&weak.unwrap(), &model);
        });
    }
    {
        let (model, weak) = (model.clone(), ui.as_weak());
        ui.on_clear_selection(move || {
            for i in 0..model.row_count() {
                let mut r = model.row_data(i).unwrap();
                r.selected = false;
                model.set_row_data(i, r);
            }
            update_counts(&weak.unwrap(), &model);
        });
    }

    irq_page::setup(&ui, hw.threads as usize);
    safety::setup(&ui);
    cotuner_page::setup(&ui, hw.cores as usize);
    nvidia_page::setup(&ui, &hw);
    drs::setup(&ui);
    amd_page::setup(&ui, &hw);
    tools_page::setup(&ui, &hw);
    uninstall::setup(&ui);
    special::power_plans::setup(&ui, hw.laptop);
    reserve_page::setup(&ui);
    latency_page::setup(&ui);
    fan::setup(&ui, &hw);
    browser::setup(&ui);
    if let Some(msg) = recovered {
        ui.set_aa_status(msg.into());
    }
    if std::env::args().any(|a| a == "--run-aa") {
        ui.invoke_aa_run(); // preview / screenshots
    }
    if std::env::args().any(|a| a == "--hk-capture") {
        // For checks, once the window is in front.
        let weak = ui.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_secs(5), move || weak.unwrap().invoke_hk_capture());
    }

    // Apply and Undo run on a worker thread so the window stays responsive.
    let run = {
        let (model, weak, hw) = (model.clone(), ui.as_weak(), hw.clone());
        move || {
            let ui = weak.unwrap();
            let confirmed = ui.get_risky_confirmed() && ui.get_risky_ask();
            ui.set_risky_confirmed(false);
            if !ui.get_elevated() || ui.get_busy() || ui.get_oc_busy() || ui.get_ua_busy() || ui.get_ck_busy() { return; }
            // Device inventory, shared settings and eligibility can change while the window is open.
            let requested = ui.get_selected_count();
            let live = tweaks::catalog();
            let journal = Journal::default();
            // A pending row on an applied tweak means "switch off" (undo), otherwise "switch on".
            let mut chosen: Vec<Tweak> = Vec::new();
            let mut off: Vec<String> = Vec::new();
            for i in 0..model.row_count() {
                let Some(mut row) = model.row_data(i).filter(|r| r.selected) else { continue; };
                let Some(t) = live.iter().find(|t| t.id == row.id.as_str()) else {
                    row.selected = false;
                    row.available = false;
                    model.set_row_data(i, row);
                    continue;
                };
                refresh_row(&model, i, t, &hw, &journal, true);
                if let Some(r) = model.row_data(i).filter(|r| r.selected) {
                    if r.status == 2 {
                        off.push(t.id.clone());
                    }
                    chosen.push(t.clone());
                }
            }
            update_counts(&ui, &model);
            if chosen.len() != requested as usize || chosen.is_empty() {
                ui.set_risky_ask(false);
                ui.set_risky_confirmed(false);
                ui.set_status_text(l("Состояние изменилось. Проверьте выбор.", "Settings changed. Review your selection.").into());
                return;
            }
            // Risky tweaks (Defender, VBS) need a second, explicit confirmation.
            let risky: Vec<&str> = chosen.iter().filter(|t| t.level == Level::Risky && !off.contains(&t.id)).map(|t| t.title()).collect();
            if !risky.is_empty() && (!confirmed || ui.get_risky_names().as_str() != risky.join(" · ")) {
                ui.set_risky_names(risky.join(" · ").into());
                ui.set_risky_ask(true);
                return;
            }
            ui.set_risky_ask(false);
            ui.set_risky_confirmed(false);
            // A tweak's `with` partners go first (only on apply, and only if not applied yet).
            let mut picked: Vec<Tweak> = Vec::new();
            for t in chosen {
                if !off.contains(&t.id) {
                    for w in &t.with {
                        if let Some(p) = live.iter().find(|c| &c.id == w) {
                            if tweaks::status(p) != Status::Applied && !picked.iter().any(|x| x.id == p.id) {
                                picked.push(p.clone());
                            }
                        }
                    }
                }
                if !picked.iter().any(|x| x.id == t.id) {
                    picked.push(t);
                }
            }
            ui.set_busy(true);
            ui.set_status_text(l("Работаю…", "Working…").into());
            let weak = weak.clone();
            let hw = (*hw).clone();
            std::thread::spawn(move || {
                let j = Journal::default();
                let mut errors = Vec::new();
                let mut restart = Restart::None;
                let (mut n_on, mut n_off) = (0, 0);
                let mut notes = Vec::new();
                for t in &picked {
                    if matches!(t.id.as_str(), "mpo_off" | "no_wu_drivers") && nv_job::pending() {
                        errors.push(format!("{} · {}", t.title(), l("Дождись установки NVIDIA", "Wait for NVIDIA installation")));
                        continue;
                    }
                    let undo = off.contains(&t.id);
                    let r = if undo { tweaks::undo(t, &j) } else { tweaks::apply(t, &j) };
                    // Believe the system, not the write: some switches are also set by Windows or a policy.
                    let r = r.and_then(|()| match (undo, tweaks::status(t)) {
                        (false, Status::Applied) | (true, Status::NotApplied | Status::Partial) => {
                            if undo { n_off += 1 } else { n_on += 1 }
                            Ok(())
                        }
                        (true, Status::Applied) => {
                            notes.push(format!("«{}»: {}", t.title(), l("так настроена сама Windows, а не FerroTune. Меняется в Параметрах Windows", "set by Windows itself, not by FerroTune. Change it in Windows Settings")));
                            Ok(())
                        }
                        (false, _) => Err(l("Windows не дала изменить настройку полностью", "Windows did not let the setting change completely").to_string()),
                    });
                    match r {
                        Ok(()) => restart = restart.max(t.restart),
                        Err(e) => errors.push(format!("{}: {e}", t.title())),
                    }
                }
                // Rows hold UI models (not Send): they are rebuilt on the UI thread below.
                let done = picked.len() - errors.len();
                let msg = if !errors.is_empty() {
                    format!("{} {done}/{} · {}", l("Готово", "Done"), picked.len(), errors.join(" | "))
                } else {
                    let mut parts = Vec::new();
                    if n_on > 0 {
                        parts.push(format!("{} {n_on}", l("включено", "on")));
                    }
                    if n_off > 0 {
                        parts.push(format!("{} {n_off}", l("выключено", "off")));
                    }
                    let hint = match restart {
                        Restart::None => String::new(),
                        r => format!(". {} {}", l("Заработает", "Takes effect"), restart_text(r)),
                    };
                    let _ = done;
                    if parts.is_empty() { String::new() } else { format!("✓ {}{hint}", parts.join(", ")) }
                };
                let msg = [msg].into_iter().chain(notes).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let m = ui.get_tweaks();
                    let m = m.as_any().downcast_ref::<VecModel<TweakRow>>().unwrap();
                    let j = Journal::default();
                    refresh_rows(m, &hw, &j, &picked);
                    update_counts(&ui, m);
                    ui.set_status_text(SharedString::from(msg));
                    ui.set_busy(false);
                    ui.invoke_ua_refresh();
                    ui.invoke_oc_refresh();
                });
            });
        }
    };
    ui.on_apply_selected(run);

    // ───────────── CS2-style benchmark: results and before / after ─────────────
    let gb_show = |ui: &AppWindow| {
        let (last, prev) = gamebench::history();
        ui.set_gb_has(last.is_some());
        let Some(r) = last else { return };
        ui.set_gb_avg(format!("{:.0}", r.avg).into());
        ui.set_gb_low1(format!("{:.0}", r.low1).into());
        ui.set_gb_low01(format!("{:.0}", r.low01).into());
        ui.set_gb_when(format!("{} {}", l("Замер", "Run"), r.when).into());
        ui.set_gb_has_prev(prev.is_some());
        let pct = |a: f64, b: f64| if b > 0.0 { (a / b - 1.0) * 100.0 } else { 0.0 };
        match prev {
            Some(p) => {
                ui.set_gb_prev(format!("{:.0} / {:.0} / {:.0} · {}", p.avg, p.low1, p.low01, p.when).into());
                let (da, dl) = (pct(r.avg, p.avg), pct(r.low1, p.low1));
                ui.set_gb_d_avg(format!("{da:+.1}%").into());
                ui.set_gb_d_low1(format!("{dl:+.1}%").into());
                ui.set_gb_up_avg(da >= 0.0);
                ui.set_gb_up_low1(dl >= 0.0);
            }
            None => {
                ui.set_gb_d_avg(SharedString::new());
                ui.set_gb_d_low1(SharedString::new());
            }
        }
    };
    gb_show(&ui);
    {
        let weak = ui.as_weak();
        ui.on_gb_run(move || {
            let ui = weak.unwrap();
            ui.set_gb_busy(true);
            ui.set_gb_status(l("Замер идёт 3 минуты. Не трогай мышь и клавиатуру.", "The benchmark takes 3 minutes. Don't touch the mouse or keyboard.").into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let r = gamebench::run_child(gamebench::DEFAULT_SECS).and_then(|r| gamebench::save(&r).map(|_| r));
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_gb_busy(false);
                    match r {
                        Ok(_) => {
                            ui.set_gb_status(SharedString::new());
                            ui.invoke_gb_refresh();
                        }
                        Err(e) => ui.set_gb_status(e.into()),
                    }
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_gb_refresh(move || gb_show(&weak.unwrap()));
    }

    // ───────────── Optimize in one click: the one-click tweaks for this PC + quick AutoAffinity ─────────────
    let oc_list = {
        let hw = hw.clone();
        move || -> Vec<Tweak> {
            tweaks::catalog().into_iter().filter(|t| t.for_one_click() && t.unavailable(&hw).is_none() && tweaks::status(t) != Status::Applied).collect()
        }
    };
    irq_page::show_pinned(&ui);
    let oc_describe = {
        let oc_list = oc_list.clone();
        move |ui: &AppWindow| {
            let n = oc_list().len();
            ui.set_oc_count(n as i32);
            ui.set_oc_what(
                if n == 0 {
                    l("Все твики из набора уже стоят. Можно ещё раз раскидать прерывания по ядрам.", "Every tweak of the set is already on. You can still move interrupts to the best cores.").to_string()
                } else {
                    format!(
                        "{} {n} {} {} {}",
                        l("Включит", "Turns on"),
                        sys::plural(n, ["твик", "твика", "твиков"], ["tweak", "tweaks"]),
                        l("под твоё железо: фоновые службы Windows выключаются, приватность, мышь без ускорения, таймер 0.5 мс и другие настройки.", "for your hardware: background Windows services off, privacy, raw mouse, 0.5 ms timer and more."),
                        l("Каждый откатывается выключением во вкладке «Твики».", "Each one can be switched off on the Tweaks page.")
                    )
                }
                .into(),
            );
        }
    };
    oc_describe(&ui);
    {
        let weak = ui.as_weak();
        ui.on_oc_refresh(move || oc_describe(&weak.unwrap()));
    }
    {
        let (weak, hw) = (ui.as_weak(), hw.clone());
        ui.on_oc_run(move || {
            let ui = weak.unwrap();
            if !ui.get_elevated() || ui.get_oc_busy() || ui.get_busy() || ui.get_ua_busy() || ui.get_ck_busy() { return; }
            // The user decides about restore points: FerroTune only reminds once.
            if ui.get_safety_score() >= 0 && ui.get_safety_score() < 100 && !ui.get_oc_warn() {
                ui.set_oc_warn(true);
                ui.set_oc_status(
                    l(
                        "Свежей точки восстановления нет. Лучше сначала создать её кнопкой ниже, в карточке «Перед твиками». Или нажми ещё раз, чтобы продолжить без неё: всё и так откатывается из FerroTune.",
                        "There is no fresh restore point. Better create one first with the button below. Or press again to go on without it: everything can still be undone from FerroTune.",
                    )
                    .into(),
                );
                return;
            }
            ui.set_oc_warn(false);
            ui.set_oc_done(false);
            ui.set_oc_busy(true);
            ui.set_oc_progress(0.0);
            let list = oc_list();
            let aa = ui.get_oc_aa();
            let (weak, hw) = (weak.clone(), (*hw).clone());
            std::thread::spawn(move || {
                let j = Journal::default();
                let total = list.len() + if aa { 1 } else { 0 };
                let mut errors = Vec::new();
                let mut restart = Restart::None;
                let mut ok = 0;
                for (i, t) in list.iter().enumerate() {
                    let (w, name, p) = (weak.clone(), t.title().to_string(), i as f32 / total.max(1) as f32);
                    let _ = w.upgrade_in_event_loop(move |ui| {
                        ui.set_oc_progress(p);
                        ui.set_oc_status(name.into());
                    });
                    match tweaks::apply(t, &j) {
                        Ok(()) if tweaks::status(t) != Status::Applied => {
                            errors.push(format!("{}: {}", t.title(), l("Windows не дала изменить настройку полностью", "Windows did not let the setting change completely")))
                        }
                        Ok(()) => {
                            ok += 1;
                            restart = restart.max(t.restart);
                        }
                        Err(e) => errors.push(format!("{}: {e}", t.title())),
                    }
                }
                let mut aa_text = String::new();
                if aa {
                    let w = weak.clone();
                    let _ = w.upgrade_in_event_loop(move |ui| ui.set_oc_status(l("AutoAffinity: замеряю ядра…", "AutoAffinity: measuring cores…").into()));
                    let cancel = std::sync::atomic::AtomicBool::new(false);
                    let found = autoaffinity::plan(10, &cancel, |_, _| {});
                    match found.and_then(|p| autoaffinity::apply(&p.assign(&autoaffinity::Live::read()), p.stays_closed()).map(|n| (p, n))) {
                        Ok((p, n)) => {
                            if n > 0 {
                                restart = Restart::Reboot;
                            }
                            aa_text = format!(" {} {n}, {} {}.", l("Прерывания: настроено устройств", "Interrupts: devices set"), l("видеокарта на", "GPU on"), autoaffinity::cpu_list(&p.gpu));
                        }
                        Err(e) => errors.push(format!("AutoAffinity: {e}")),
                    }
                }
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    // Refresh the tweak rows (UI models live on this thread).
                    let m = ui.get_tweaks();
                    if let Some(m) = m.as_any().downcast_ref::<VecModel<TweakRow>>() {
                        let j = Journal::default();
                        refresh_rows(m, &hw, &j, &list);
                        update_counts(&ui, m);
                    }
                    ui.set_oc_busy(false);
                    ui.set_oc_done(errors.is_empty());
                    let hint = match restart {
                        Restart::None => String::new(),
                        r => format!(" {} {}.", l("Заработает", "Takes effect"), restart_text(r)),
                    };
                    let mut msg = format!("✓ {} {ok}.{aa_text}{hint} {}", l("Включено твиков:", "Tweaks turned on:"), l("После перезагрузки сделай замер FPS ниже и сравни.", "After the restart, run the FPS benchmark below and compare."));
                    if !errors.is_empty() {
                        msg.push_str(&format!(" {} {}", l("Не вышло:", "Failed:"), errors.join(" | ")));
                    }
                    ui.set_oc_status(msg.into());
                    ui.invoke_oc_refresh();
                    ui.invoke_ua_refresh();
                    // The Interrupts page shows what is in the registry now.
                    ui.invoke_irq_reload();
                });
            });
        });
    }

    // Windows was forced onto a slow timer: repair it from the Overview.
    {
        let weak = ui.as_weak();
        ui.on_ck_fix(move || {
            let ui = weak.unwrap();
            if !ui.get_elevated() || ui.get_busy() || ui.get_oc_busy() || ui.get_ua_busy() || ui.get_ck_busy() { return; }
            ui.set_ck_busy(true);
            ui.set_ck_status(SharedString::new());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let r = match tweaks::catalog().iter().find(|t| t.id == "clock_repair") {
                    Some(t) => tweaks::apply(t, &Journal::default()),
                    None => Ok(()),
                };
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_ck_busy(false);
                    ui.set_ck_status(match r {
                        Ok(()) => l("✓ Обычный таймер возвращён. Заработает после перезагрузки.", "✓ The normal timer is back. Takes effect after a restart.").into(),
                        Err(e) => e.into(),
                    });
                    reload_rows(&ui);
                });
            });
        });
    }
    // Undo everything FerroTune changed, straight from the journal (tweaks, interrupts, driver tweaks).
    let ua_count = |ui: &AppWindow| ui.set_ua_count(Journal::default().ids().len() as i32);
    ua_count(&ui);
    {
        let (weak, hw) = (ui.as_weak(), hw.clone());
        ui.on_undo_all(move || {
            let ui = weak.unwrap();
            if ui.get_ua_busy() || ui.get_busy() || ui.get_oc_busy() || ui.get_ck_busy() || !ui.get_elevated() { return; }
            if nv_job::pending() || ui.get_nv_busy() || ui.get_am_busy() || ui.get_plans_busy() {
                ui.set_ua_status(l("Дождись завершения установки или смены плана", "Wait for the installer or plan change").into());
                return;
            }
            ui.set_ua_confirm(false);
            ui.set_ua_busy(true);
            ui.set_ua_status(l("Откатываю…", "Undoing…").into());
            let (weak, hw) = (weak.clone(), (*hw).clone());
            std::thread::spawn(move || {
                let j = Journal::default();
                let catalog = tweaks::catalog();
                let devs = irq::devices();
                let mut errors = Vec::new();
                let mut done = 0;
                let mut restart = Restart::None;
                // Older services_trim backups can predate the separate diagnostic switches.
                let mut ids = j.ids();
                ids.sort_by_key(|id| id == "services_trim");
                for id in ids {
                    let t = if let Some(inst) = id.strip_prefix("irq:") {
                        devs.iter().find(|d| d.instance == inst).map(|d| irq::as_tweak(d, &d.settings)).or_else(|| irq::gone_tweak(inst))
                    } else {
                        catalog
                            .iter()
                            .find(|t| t.id == id)
                            .cloned()
                            .or_else(|| nv_job::hdcp_tweak().filter(|t| t.id == id))
                            .or_else(|| nv_job::hda_sleep_tweak().filter(|t| t.id == id))
                            .or_else(|| nv_job::telemetry_tweak().filter(|t| t.id == id))
                            .or_else(|| (id == reserve::ID).then(reserve::tweak))
                            .or_else(|| browser::tweak_by_id(&id))
                    };
                    // A failed device query must not destroy the only recovery snapshot.
                    let Some(t) = t else {
                        errors.push(format!("{id}: {}", l("устройства или твика больше нет", "the device or tweak is gone")));
                        continue;
                    };
                    match tweaks::undo(&t, &j) {
                        Ok(()) => {
                            done += 1;
                            restart = restart.max(if id.starts_with("irq:") { Restart::Reboot } else { t.restart });
                        }
                        Err(e) => errors.push(format!("{}: {e}", t.title())),
                    }
                }
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    let m = ui.get_tweaks();
                    if let Some(m) = m.as_any().downcast_ref::<VecModel<TweakRow>>() {
                        let j = Journal::default();
                        refresh_rows(m, &hw, &j, &catalog);
                        update_counts(&ui, m);
                    }
                    let hint = match restart {
                        Restart::None => String::new(),
                        r => format!(" {} {}.", l("Заработает", "Takes effect"), restart_text(r)),
                    };
                    let mut msg = format!("✓ {} {done}.{hint}", l("Откачено изменений:", "Changes undone:"));
                    if !errors.is_empty() {
                        msg.push_str(&format!(" {} {}", l("Не вышло:", "Failed:"), errors.join(" | ")));
                    }
                    ui.set_ua_busy(false);
                    ui.set_ua_status(msg.into());
                    ui.set_ua_count(Journal::default().ids().len() as i32);
                    ui.invoke_oc_refresh();
                    ui.invoke_irq_reload();
                    ui.invoke_br_refresh();
                });
            });
        });
    }
    {
        // One click adds journal entries too.
        let weak = ui.as_weak();
        ui.on_ua_refresh(move || {
            let ui = weak.unwrap();
            ua_count(&ui);
            ui.invoke_br_refresh();
        });
    }

    let done = ui.run();
    latency_page::stop_hotkey();
    latency::stop_at_exit();
    done
}
