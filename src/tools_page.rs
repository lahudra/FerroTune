//! Wires the "Startup", "Remove bloat" and "Cleanup" pages.

use std::rc::Rc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::sys::l;
use crate::{cleanup, debloat};
use crate::{AppRow, AppWindow, RamCell, RamMod, AutoRow, CleanRow};

pub fn setup(ui: &AppWindow, hw: &crate::hw::HwInfo) {
    setup_drivers(ui, hw);
    setup_ram(ui, hw);
    setup_cleanup(ui);
    setup_debloat(ui);
    setup_autostart(ui);
}

// ───────────────────────────── RAM timings (ZenTimings) ─────────────────────────────

fn timing_hint(name: &str) -> &'static str {
    match name {
        "tCL" => l("Задержка от команды чтения до первых данных. Главный тайминг: меньше значит быстрее отклик.", "Delay from a read command to the first data. The main timing: lower means faster response."),
        "tRCD" => l("Сколько ждать после открытия строки до чтения из неё.", "Wait after opening a row before reading from it."),
        "tRP" => l("Сколько закрывается строка перед открытием следующей.", "Time to close a row before opening the next one."),
        "tRAS" => l("Минимум, сколько строка держится открытой.", "Minimum time a row stays open."),
        "tRC" => l("Полный цикл строки: открыть, поработать, закрыть (обычно tRAS + tRP).", "Full row cycle: open, work, close (usually tRAS + tRP)."),
        "tCWL" => l("Задержка записи, как tCL, но для записи.", "Write latency, like tCL but for writes."),
        "tRFC" => l("Сколько память занята обновлением заряда. Сильно влияет на задержку, особенно на DDR5.", "How long memory is busy refreshing. A big one for latency, especially on DDR5."),
        "tREFI" => l("Как часто идёт обновление. Больше значит реже паузы и ниже задержка, но память греется.", "How often refresh happens. Higher means fewer pauses and lower latency, but hotter memory."),
        "tFAW" => l("Окно, в котором можно открыть не больше четырёх строк.", "Window in which at most four rows can be opened."),
        "tRRDS" | "tRRDL" => l("Пауза между открытием строк в разных (S) или одной (L) группе банков.", "Gap between opening rows in different (S) or the same (L) bank group."),
        "tWTRS" | "tWTRL" => l("Пауза от записи до чтения: разные (S) или одна (L) группа банков.", "Gap from a write to a read: different (S) or same (L) bank group."),
        "tWR" => l("Сколько ждать после записи перед закрытием строки.", "Wait after a write before closing the row."),
        "tRTP" => l("Пауза от чтения до закрытия строки.", "Gap from a read to closing the row."),
        "tRCDWR" => l("Как tRCD, но перед записью.", "Like tRCD, but before a write."),
        _ => "",
    }
}

fn ram_load(weak: slint::Weak<AppWindow>, ryzen: bool) {
    let Some(ui) = weak.upgrade() else { return };
    if ui.get_ram_loading() { return; }
    ui.set_ram_loading(true);
    std::thread::spawn(move || {
        let mods = crate::ram::modules();
        let ddr5 = mods.iter().any(|m| m.smbios_type == 34) || (mods.is_empty() && ryzen);
        let pawnio = cotuner::api::pawnio_installed();
        let timings = if ryzen && pawnio { Some(crate::ram::read(ddr5)) } else { None };
        let power = if ryzen && pawnio { crate::ram::power().ok() } else { None };
        let (spd, spd_error) = if ryzen && pawnio && ddr5 {
            match crate::ram::spd() {
                Ok(v) => (v, None),
                Err(e) => (Vec::new(), Some(e)),
            }
        } else { (Vec::new(), None) };
        let amd = ryzen;
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_ram_loading(false);
            ui.set_ram_warn("".into());
            let run = l("Запустить", "Run");
            ui.set_tm_presets(ModelRc::new(VecModel::from(
                crate::testmem::presets(ddr5, amd)
                    .iter()
                    .map(|p| RamCell { name: p.title.into(), hint: l(p.desc_ru, p.desc_en).into(), value: run.into() })
                    .collect::<Vec<_>>(),
            )));
            let cell = |(n, v): &(&'static str, u32)| RamCell { name: (*n).into(), value: v.to_string().into(), hint: timing_hint(n).into() };
            let running = mods.iter().map(|m| m.running).max().unwrap_or(0);
            let total: u64 = mods.iter().map(|m| m.gb).sum();
            // SPD hubs and Windows' list come in the same slot order.
            let chips: Vec<String> = spd.iter().map(|x| x.chip_maker.clone()).collect();
            ui.set_ram_mods(ModelRc::new(VecModel::from(
                mods.iter()
                    .enumerate()
                    .map(|(i, m)| {
                        let s = spd.get(i).or(spd.first()).filter(|_| spd.len() == mods.len() || spd.iter().all(|x| x.part == spd[0].part));
                        let maker = s.map(|x| x.module_maker.clone()).unwrap_or_else(|| if m.maker == "Unknown" { String::new() } else { m.maker.clone() });
                        let chip = s.map(|x| format!("{} {} · ", l("чипы", "chips"), x.chip_maker)).unwrap_or_default();
                        RamMod {
                            sub: format!("{chip}{}{} · {} MT/s", if maker.is_empty() { String::new() } else { format!("{} · ", m.part) }, m.slot, m.running).into(),
                            title: format!("{} {} {}", if maker.is_empty() { m.part.clone() } else { maker }, m.gb, l("ГБ", "GB")).into(),
                        }
                    })
                    .collect::<Vec<_>>(),
            )));
            ui.set_ram_need_pawnio(ryzen && !pawnio);
            match timings {
                Some(Ok(t)) => {
                    ui.set_ram_has(true);
                    ui.set_ram_title(format!("{}-{}", if t.ddr5 { "DDR5" } else { "DDR4" }, t.rate).into());
                    let g = |k: &str| t.primary.iter().find(|(n, _)| *n == k).map(|x| x.1).unwrap_or(0);
                    ui.set_ram_main(format!("{}-{}-{}-{}", g("tCL"), g("tRCD"), g("tRP"), g("tRAS")).into());
                    ui.set_ram_sub(
                        format!(
                            "{}{} {} · {} {} · {} · GDM {}",
                            chips.first().filter(|c| chips.iter().all(|x| x == *c)).map(|c| format!("{} {c} · ", l("чипы", "chips"))).unwrap_or_default(),
                            total,
                            l("ГБ", "GB"),
                            t.channels,
                            crate::sys::plural(t.channels, ["канал", "канала", "каналов"], ["channel", "channels"]),
                            if t.cmd2t { "2T" } else { "1T" },
                            if t.gdm { l("вкл", "on") } else { l("выкл", "off") }
                        )
                        .into(),
                    );
                    ui.set_ram_prim(ModelRc::new(VecModel::from(t.primary.iter().map(cell).collect::<Vec<_>>())));
                    let mut sec: Vec<RamCell> = t.secondary.iter().map(cell).collect();
                    if let Some(c) = sec.iter_mut().find(|c| c.name == "tRFC") {
                        c.name = format!("tRFC · {:.0} {}", t.rfc_ns, l("нс", "ns")).into();
                    }
                    ui.set_ram_sec(ModelRc::new(VecModel::from(sec)));
                    ui.set_ram_ter(ModelRc::new(VecModel::from(t.tertiary.iter().map(cell).collect::<Vec<_>>())));
                    let mut clk: Vec<RamCell> = Vec::new();
                    if let Some(p) = &power {
                        let mhz = |n: &str, v: f32, h: &str| RamCell { name: n.into(), value: format!("{v:.0}").into(), hint: h.into() };
                        let volt = |n: &str, v: f32, h: &str| RamCell { name: n.into(), value: format!("{v:.3} {}", l("В", "V")).into(), hint: h.into() };
                        clk.push(mhz("FCLK", p.fclk, l("Частота Infinity Fabric: шина между ядрами и контроллером памяти. На Ryzen 7000 обычно 2000–2200 МГц.", "Infinity Fabric clock: the bus between the cores and the memory controller. Usually 2000-2200 MHz on Ryzen 7000.")));
                        clk.push(mhz("UCLK", p.uclk, l("Частота контроллера памяти. Лучше всего, когда равна MCLK (1:1).", "Memory controller clock. Best when equal to MCLK (1:1).")));
                        clk.push(mhz("MCLK", p.mclk, l("Частота самой памяти. Скорость в MT/s вдвое больше.", "The memory clock itself. The MT/s speed is twice this.")));
                        clk.push(volt("VSOC", p.vsoc, l("Напряжение SoC (контроллер памяти и фабрика). Для EXPO обычно 1.2–1.3 В, выше 1.3 В на Ryzen 7000 нельзя.", "SoC voltage (memory controller and fabric). Usually 1.2-1.3 V with EXPO; above 1.3 V is unsafe on Ryzen 7000.")));
                        if let Some(v) = p.vddp {
                            clk.push(volt("VDDP", v, l("Напряжение физического интерфейса памяти в процессоре.", "Voltage of the memory PHY inside the CPU.")));
                        }
                        if let Some(v) = p.vmisc {
                            clk.push(volt("VDD MISC", v, l("Вспомогательное напряжение процессора.", "Auxiliary CPU voltage.")));
                        }
                    }
                    let ratio = power.as_ref().map(|p| if (p.uclk - p.mclk).abs() < 1.0 { " 1:1" } else { " 1:2" }).unwrap_or("");
                    if let Some(p) = &power {
                        ui.set_ram_sub(format!("{} · FCLK {:.0} · UCLK{ratio}", ui.get_ram_sub(), p.fclk).into());
                    }
                    ui.set_ram_clk(ModelRc::new(VecModel::from(clk)));
                    // EXPO / XMP check by the speed in the kit's part number.
                    let rated = mods.iter().filter_map(|m| crate::ram::rated_from_part(&m.part, t.ddr5)).min();
                    ui.set_ram_warn(match rated {
                        Some(r) if t.rate + 100 < r => format!(
                            "{} {} MT/s, {} {r}. {}",
                            l("Память работает на", "Memory runs at"),
                            t.rate,
                            l("а по названию планок рассчитана на", "but its part number says"),
                            l("Проверь совместимость EXPO/XMP в BIOS. Маркировка планки не подтверждает стабильность профиля.", "Check EXPO/XMP compatibility in BIOS. A module rating does not confirm profile stability.")
                        )
                        .into(),
                        _ => "".into(),
                    });
                    ui.set_ram_note("".into());
                }
                Some(Err(e)) => {
                    ui.set_ram_has(false);
                    ui.set_ram_note(format!("{} {e}", l("Тайминги не прочитались:", "Could not read the timings:")).into());
                }
                None if ryzen => {
                    ui.set_ram_has(false);
                    ui.set_ram_note(l(
                        "Чтобы читать тайминги из процессора, нужен PawnIO: маленький подписанный драйвер с открытым кодом (namazso), его же использует CoTuner. Ставится официальным установщиком, удаляется через «Приложения» в Windows.",
                        "Reading timings from the CPU needs PawnIO: a small signed open-source driver (namazso), the same one CoTuner uses. Installed with its official setup, removed via Windows' Apps list.",
                    ).into());
                }
                None => {
                    ui.set_ram_has(false);
                    ui.set_ram_note(l(
                        "На Intel тайминги из контроллера памяти пока не читаются: частота и планки ниже взяты из Windows. Полные тайминги покажет BIOS или CPU-Z, вкладка Memory.",
                        "On Intel the memory controller timings are not read yet: the speed and modules below come from Windows. The BIOS or CPU-Z's Memory tab shows full timings.",
                    ).into());
                    if running > 0 {
                        ui.set_ram_has(false);
                        ui.set_ram_title(format!("{running} MT/s").into());
                    }
                }
            }
            if let Some(error) = spd_error {
                ui.set_ram_note(format!("{} SPD: {error}", ui.get_ram_note()).trim().into());
            }
        });
    });
}

fn setup_ram(ui: &AppWindow, hw: &crate::hw::HwInfo) {
    let ryzen = hw.cpu_vendor == crate::hw::Vendor::Amd;
    ui.set_ram_ryzen(ryzen);
    if ui.get_page() == 3 { ram_load(ui.as_weak(), ryzen); }
    {
        let weak = ui.as_weak();
        ui.on_ram_refresh(move || ram_load(weak.clone(), ryzen));
    }
    {
        let weak = ui.as_weak();
        ui.on_tm_run(move |i| {
            let ui = weak.unwrap();
            if ui.get_tm_busy() || !ui.get_elevated() { return; }
            let Some(name) = ui.get_tm_presets().row_data(i as usize).map(|c| c.name.to_string()) else { return };
            let Some(cfg) = [true, false].iter().flat_map(|&d| crate::testmem::presets(d, ryzen)).find(|p| p.title == name).map(|p| p.cfg) else { return };
            ui.set_tm_busy(true);
            ui.set_tm_progress(0.0);
            ui.set_tm_status(if crate::testmem::installed() { l("Запускаю TestMem5…", "Starting TestMem5…") } else { l("Скачиваю TestMem5 с GitHub…", "Downloading TestMem5 from GitHub…") }.into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let w = weak.clone();
                let r = crate::testmem::ensure(move |p| {
                    let _ = w.upgrade_in_event_loop(move |ui| ui.set_tm_progress(p));
                })
                .and_then(|_| crate::testmem::launch(cfg));
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_tm_busy(false);
                    ui.set_tm_status(
                        match r {
                            Ok(()) => format!(
                                "{} {name}. {}",
                                l("TestMem5 запущен:", "TestMem5 started:"),
                                l("В конце тест остановится и покажет найденные ошибки в своём окне.", "TestMem5 stops automatically and displays any errors in its window.")
                            ),
                            Err(e) => e,
                        }
                        .into(),
                    );
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_ram_install_pawnio(move || {
            let ui = weak.unwrap();
            if !ui.get_elevated() || ui.get_ram_loading() { return; }
            ui.set_ram_loading(true);
            let weak = weak.clone();
            std::thread::spawn(move || {
                let r = crate::trust::work_dir("PawnIO").and_then(|dir| {
                    let setup = dir.join("PawnIO_setup.exe");
                    if setup.try_exists().map_err(|e| e.to_string())? { return Err(format!("{} already exists", setup.display())); }
                    cotuner::api::pawnio_install(&dir)
                });
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_ram_loading(false);
                    match r {
                        Ok(()) => ram_load(ui.as_weak(), ryzen),
                        Err(e) => ui.set_ram_note(e.into()),
                    }
                });
            });
        });
    }
}

// ───────────────────────────── drivers ─────────────────────────────

fn setup_drivers(ui: &AppWindow, hw: &crate::hw::HwInfo) {
    use crate::drivers::{self, Kind};
    let rows: Vec<crate::DrvRow> = drivers::offers(hw)
        .into_iter()
        .map(|o| crate::DrvRow {
            kind: match o.kind {
                Kind::Amd => 1,
                Kind::Intel => 2,
                Kind::Board => 3,
            },
            title: o.title.into(),
            detail: o.detail.into(),
            button: o.button.into(),
        })
        .collect();
    ui.set_drv_rows(slint::ModelRc::new(slint::VecModel::from(rows)));
    let (board, cpu) = (hw.board.clone(), hw.cpu_vendor);
    let opened = std::cell::Cell::new(false);
    let weak = ui.as_weak();
    ui.on_drv_run(move |kind| {
        let ui = weak.unwrap();
        if kind == 3 {
            // First press: the board's own page. Second: the maker's download page, to pick the board by hand.
            let fallback = drivers::board_fallback(&board);
            match fallback.filter(|_| opened.get()) {
                Some(u) => {
                    opened.set(false);
                    crate::sys::open_url(u);
                    ui.set_drv_status(crate::sys::l("Открыл страницу загрузок производителя: впиши там модель платы.", "Opened the maker's download page: enter your board's model there.").into());
                }
                None => {
                    opened.set(true);
                    crate::sys::open_url(&drivers::board_url(&board, cpu));
                    if fallback.is_some() {
                        ui.set_drv_status(
                            crate::sys::l("Открыл страницу твоей платы. Если она не нашлась, нажми ещё раз: откроется поиск по модели.", "Opened your board's page. If it was not found, press again: you can look the model up by hand.").into(),
                        );
                    }
                }
            }
            return;
        }
        let kind = if kind == 1 { Kind::Amd } else { Kind::Intel };
        ui.set_drv_busy(true);
        ui.set_drv_progress(0.0);
        ui.set_drv_status(crate::sys::l("Скачиваю с официального сайта…", "Downloading from the official site…").into());
        let weak = weak.clone();
        std::thread::spawn(move || {
            let w = weak.clone();
            let r = drivers::run_installer(kind, move |done, total| {
                let p = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                let _ = w.upgrade_in_event_loop(move |ui| ui.set_drv_progress(p));
                true
            });
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_drv_busy(false);
                ui.set_drv_status(
                    match r {
                        Ok(()) => crate::sys::l("✓ Подпись производителя проверена, установщик запущен: дальше нажимай «Далее» в его окне.", "✓ Maker's signature checked, the installer is running: follow its window.").to_string(),
                        Err(e) => e,
                    }
                    .into(),
                );
            });
        });
    });
}

// ───────────────────────────── cleanup ─────────────────────────────

fn clean_total(ui: &AppWindow) {
    let rows = ui.get_clean_rows();
    let total: f32 = rows.iter().filter(|r| r.on).map(|r| r.mb).sum();
    let mut label = cleanup::human((total as f64 * 1048576.0) as u64);
    if rows.row_data(cleanup::GROUPS.len()).is_some_and(|r| r.on) {
        let devices = format!("{} {}", ui.get_device_count(), l("устр.", "devices"));
        label = if total > 0. {
            format!("{label} + {devices}")
        } else {
            devices
        };
    }
    ui.set_clean_total(label.into());
}

fn clean_scan(weak: slint::Weak<AppWindow>, done: String) {
    if let Some(ui) = weak.upgrade() {
        ui.set_clean_busy(true);
        if done.is_empty() {
            ui.set_clean_status(
                l(
                    "Считаю, сколько можно освободить…",
                    "Measuring what can be freed…",
                )
                .into(),
            );
        }
    }
    std::thread::spawn(move || {
        let sizes: Vec<u64> = cleanup::GROUPS
            .iter()
            .map(|g| cleanup::size(g.id))
            .collect();
        let preview = crate::device_cleanup::preview();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            let rows = ui.get_clean_rows();
            for (i, b) in sizes.into_iter().enumerate() {
                if let Some(mut r) = rows.row_data(i) {
                    r.size = cleanup::human(b).into();
                    r.mb = (b as f64 / 1048576.0) as f32;
                    rows.set_row_data(i, r);
                }
            }
            let mut row = CleanRow {
                title: l("Отключённые устройства", "Disconnected devices").into(),
                ..Default::default()
            };
            let mut devices: Vec<crate::DeviceRow> = Vec::new();
            match preview {
                Err(e) => row.desc = e.into(),
                Ok(list) => {
                    let count = list.iter().filter(|d| d.blocked.is_empty()).count();
                    row.size = format!("{count} / {}", list.len()).into();
                    row.desc = format!(
                        "{} {}. {} {}. {}",
                        l("Найдено", "Found"),
                        list.len(),
                        l("Можно удалить", "Removable"),
                        count,
                        l(
                            "При повторном подключении настройки могут сброситься. Отмены нет.",
                            "Settings may reset on reconnection. Removal cannot be undone."
                        )
                    )
                    .into();
                    devices = list
                        .into_iter()
                        .map(|d| crate::DeviceRow {
                            title: d.name.into(),
                            id: d.id.into(),
                            blocked: d.blocked.into(),
                            descendants: ModelRc::new(VecModel::from(
                                d.descendants
                                    .into_iter()
                                    .map(SharedString::from)
                                    .collect::<Vec<_>>(),
                            )),
                        })
                        .collect();
                }
            }
            ui.set_device_count(devices.iter().filter(|d| d.blocked.is_empty()).count() as i32);
            ui.set_device_rows(ModelRc::new(VecModel::from(devices)));
            // A refreshed list always needs a new opt-in.
            rows.set_row_data(cleanup::GROUPS.len(), row);
            clean_total(&ui);
            ui.set_clean_busy(false);
            ui.set_clean_status(done.into());
        });
    });
}

fn setup_cleanup(ui: &AppWindow) {
    let mut rows: Vec<CleanRow> = cleanup::GROUPS
        .iter()
        .map(|g| CleanRow {
            title: l(g.title_ru, g.title_en).into(),
            desc: l(g.desc_ru, g.desc_en).into(),
            size: "…".into(),
            on: g.default_on,
            ..Default::default()
        })
        .collect();
    rows.push(CleanRow {
        title: l("Отключённые устройства", "Disconnected devices").into(),
        size: "…".into(),
        ..Default::default()
    });
    ui.set_clean_rows(ModelRc::new(VecModel::from(rows)));
    let weak = ui.as_weak();
    ui.on_clean_toggle(move |i| {
        let ui = weak.unwrap();
        if ui.get_clean_busy()
            || (i as usize == cleanup::GROUPS.len() && ui.get_device_count() == 0)
        {
            return;
        }
        let rows = ui.get_clean_rows();
        if let Some(mut r) = rows.row_data(i as usize) {
            r.on = !r.on;
            rows.set_row_data(i as usize, r);
        }
        clean_total(&ui);
    });
    let weak = ui.as_weak();
    ui.on_clean_scan(move || clean_scan(weak.clone(), String::new()));
    let weak = ui.as_weak();
    ui.on_clean_run(move || {
        let ui = weak.unwrap();
        if ui.get_clean_busy() || !ui.get_elevated() {
            return;
        }
        let rows = ui.get_clean_rows();
        let picked: Vec<_> = rows
            .iter()
            .zip(cleanup::GROUPS)
            .filter(|(r, _)| r.on)
            .map(|(_, g)| g.id)
            .collect();
        let devices: Vec<_> = if rows.row_data(cleanup::GROUPS.len()).is_some_and(|r| r.on) {
            ui.get_device_rows()
                .iter()
                .filter(|d| d.blocked.is_empty())
                .map(|d| {
                    (
                        d.id.to_string(),
                        d.descendants.iter().map(|s| s.to_string()).collect(),
                    )
                })
                .collect()
        } else {
            Vec::new()
        };
        if picked.is_empty() && devices.is_empty() {
            return;
        }
        ui.set_clean_busy(true);
        ui.set_clean_status(l("Чищу…", "Cleaning…").into());
        let weak = weak.clone();
        std::thread::spawn(move || {
            let mut messages = Vec::new();
            if !devices.is_empty() {
                messages.push(crate::device_cleanup::remove(devices).unwrap_or_else(|e| e));
            }
            if !picked.is_empty() {
                let freed: u64 = picked.iter().map(|id| cleanup::clean(id)).sum();
                messages.push(format!(
                    "✓ {} {}",
                    l("Освобождено", "Freed"),
                    cleanup::human(freed)
                ));
            }
            let w2 = weak.clone();
            let _ = weak.upgrade_in_event_loop(move |_| clean_scan(w2, messages.join(" · ")));
        });
    });
    if ui.get_page() == 9 { ui.invoke_clean_scan(); }
}

// ───────────────────────────── debloat ─────────────────────────────

fn human_size(b: u64) -> String {
    if b == 0 {
        return String::new();
    }
    let mb = b as f64 / 1_048_576.0;
    if mb >= 1024.0 {
        format!("{:.1} {}", mb / 1024.0, l("ГБ", "GB"))
    } else if mb >= 1.0 {
        format!("{:.0} {}", mb, l("МБ", "MB"))
    } else {
        format!("<1 {}", l("МБ", "MB"))
    }
}

// Sizes of the rows on screen, by APPS index (the row model only holds display text).
thread_local! {
    static DEB_SIZE: std::cell::RefCell<std::collections::HashMap<i32, u64>> = Default::default();
    static DEB_GONE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn deb_summary(ui: &AppWindow) {
    let rows = ui.get_deb_rows();
    let picked: Vec<i32> = rows.iter().filter(|r| r.on).map(|r| r.idx).collect();
    let od = ui.get_deb_onedrive() && ui.get_deb_onedrive_on();
    let n = picked.len() + od as usize + if ui.get_deb_remnant_on() { ui.get_deb_remnant_count() as usize } else { 0 };
    let bytes: u64 = DEB_SIZE.with(|m| picked.iter().map(|i| m.borrow().get(i).copied().unwrap_or(0)).sum());
    ui.set_deb_summary(
        if n == 0 {
            SharedString::new()
        } else if bytes > 0 {
            format!("{} {n} · {} {}", l("Выбрано", "Selected"), l("размер приложений", "app size"), human_size(bytes)).into()
        } else {
            format!("{} {n}", l("Выбрано", "Selected")).into()
        },
    );
}

/// List what is installed; `done` is the status text shown afterwards (the result of a removal).
fn deb_scan(weak: slint::Weak<AppWindow>, done: String) {
    if let Some(ui) = weak.upgrade() {
        ui.set_deb_busy(true);
        ui.set_deb_status(if done.is_empty() { l("Ищу установленные приложения…", "Looking for installed apps…").into() } else { done.as_str().into() });
    }
    std::thread::spawn(move || {
        let mut scope = String::new();
        let found = debloat::inventory().map(|(rows, info)| {
            scope = info.split_whitespace().collect::<Vec<_>>().join(" ");
            rows
        });
        let gone = found.as_ref().map(|f| debloat::removed(f)).unwrap_or_default();
        let mut issues = Vec::new();
        let remnants = crate::uninstall::residue::leftovers(&gone, &mut issues);
        let store = debloat::store_restore();
        let onedrive = debloat::onedrive_installed();
        let leftovers = !onedrive && crate::uninstall::residue::has_onedrive_remnants()
            .unwrap_or_else(|e| { issues.push(format!("OneDrive: {e}")); false });
        let mut status = if done.is_empty() { scope } else { done };
        if !issues.is_empty() {
            status.push_str(&format!(" · {} {}", l("Пропущено при проверке:", "Skipped during scan:"), issues.join(" | ")));
        }
        let _ = weak.upgrade_in_event_loop(move |ui| {
            ui.set_deb_busy(false);
            ui.set_deb_remnant_count(remnants.len() as i32);
            ui.set_deb_remnant_on(false);
            DEB_REMNANTS.with(|m| *m.borrow_mut() = remnants);
            ui.set_deb_onedrive(onedrive || leftovers);
            ui.set_deb_onedrive_leftovers(leftovers);
            ui.set_deb_onedrive_on(false);
            match found {
                Ok(mut found) => {
                    found.sort_by_key(|f| (debloat::APPS[f.idx].group as u8, f.idx));
                    let heads = [
                        l("Игры и сторонние приложения", "Games and third-party apps"),
                        l("Лишнее от Microsoft", "Microsoft extras"),
                        l("Может пригодиться: проверь сам", "Might be useful: your call"),
                    ];
                    let mut last = None;
                    let rows: Vec<AppRow> = found
                        .iter()
                        .map(|f| {
                            let a = &debloat::APPS[f.idx];
                            let g = a.group as i32;
                            let head = if last != Some(g) { heads[g as usize] } else { "" };
                            last = Some(g);
                            AppRow {
                                idx: f.idx as i32,
                                title: l(a.title_ru, a.title_en).into(),
                                desc: if f.used {
                                    format!("{} {}", l("Похоже, ты им пользуешься, поэтому галочка снята.", "Looks like you use it, so it is not ticked."), l(a.desc_ru, a.desc_en)).into()
                                } else {
                                    l(a.desc_ru, a.desc_en).into()
                                },
                                size: human_size(f.bytes).into(),
                                group: g,
                                head: head.into(),
                                on: a.default_on() && !f.used,
                            }
                        })
                        .collect();
                    DEB_SIZE.with(|m| *m.borrow_mut() = found.iter().map(|f| (f.idx as i32, f.bytes)).collect());
                    DEB_TARGETS.with(|m| *m.borrow_mut() = found.into_iter().map(|f| (f.idx, f)).collect());
                    ui.set_deb_rows(ModelRc::new(VecModel::from(rows)));
                    ui.set_deb_gone(ModelRc::new(VecModel::from(
                        gone.iter()
                            .map(|(i, _)| {
                                let a = &debloat::APPS[*i];
                                AppRow { idx: *i as i32, title: l(a.title_ru, a.title_en).into(), desc: SharedString::new(), size: SharedString::new(), group: a.group as i32, head: SharedString::new(), on: false }
                            })
                            .chain(store.iter().map(|_| AppRow { title:"Microsoft Store".into(), ..Default::default() }))
                            .collect::<Vec<_>>(),
                    )));
                    DEB_GONE.with(|g| *g.borrow_mut() = gone.into_iter().map(|(_, p)| p).chain(store).collect());
                    deb_summary(&ui);
                    ui.set_deb_status(status.into());
                }
                Err(e) => {
                    DEB_TARGETS.with(|m|m.borrow_mut().clear());
                    DEB_GONE.with(|m|m.borrow_mut().clear());
                    ui.set_deb_gone(ModelRc::default());
                    ui.set_deb_rows(ModelRc::default());
                    deb_summary(&ui);
                    ui.set_deb_status(format!("{status} {e}").trim().into());
                }
            }
        });
    });
}

thread_local! {
    static DEB_REMNANTS: std::cell::RefCell<Vec<crate::uninstall::residue::AppRemnant>> = Default::default();
    static DEB_TARGETS: std::cell::RefCell<std::collections::HashMap<usize, debloat::Found>> = Default::default();
}

fn setup_debloat(ui: &AppWindow) {
    let weak=ui.as_weak();
    ui.on_deb_rescan(move || {
        let ui = weak.unwrap();
        if !ui.get_deb_busy() && !ui.get_uninstall_busy() { deb_scan(weak.clone(), String::new()); }
    });
    {
        let weak = ui.as_weak();
        ui.on_deb_toggle(move |i| {
            let ui = weak.unwrap();
            let rows = ui.get_deb_rows();
            if let Some(mut r) = rows.row_data(i as usize) {
                r.on = !r.on;
                rows.set_row_data(i as usize, r);
            }
            deb_summary(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_deb_group(move |g| {
            let ui = weak.unwrap();
            let rows = ui.get_deb_rows();
            if g == debloat::Group::Maybe as i32 { return; }
            let all_on = rows.iter().filter(|r| r.group == g).all(|r| r.on);
            for i in 0..rows.row_count() {
                let mut r = rows.row_data(i).unwrap();
                if r.group == g {
                    r.on = !all_on;
                    rows.set_row_data(i, r);
                }
            }
            deb_summary(&ui);
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_deb_restore(move |i| {
            let ui = weak.unwrap();
            if ui.get_deb_busy() || ui.get_uninstall_busy() { return; }
            if let Some(pfn) = DEB_GONE.with(|g| g.borrow().get(i as usize).cloned()) {
                if let Err(e) = debloat::open_store(&pfn) {
                    ui.set_deb_status(e.into());
                } else {
                    if pfn.eq_ignore_ascii_case("Microsoft.WindowsStore_8wekyb3d8bbwe") {
                        deb_scan(weak.clone(),l("Проверяю регистрацию Store","Checking Store registration").into());
                        return;
                    }
                    ui.set_deb_status(l("Открыл приложение в Microsoft Store: нажми там «Получить». Список здесь обновится при следующем запуске FerroTune.", "Opened the app in the Microsoft Store: press Get there. This list updates the next time FerroTune starts.").into());
                }
            }
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_deb_run(move || {
            let ui = weak.unwrap();
            let picked: Vec<usize> = ui.get_deb_rows().iter().filter(|r| r.on).map(|r| r.idx as usize).collect();
            if ui.get_deb_busy() || ui.get_uninstall_busy(){return}
            let targets: Vec<_> = DEB_TARGETS.with(|m| picked.iter().filter_map(|i| {
                m.borrow().get(i).map(|f| (f.pfn.clone(), f.families.clone()))
            }).collect());
            if targets.len() != picked.len() { return; }
            let cleanup_only = ui.get_deb_onedrive_leftovers();
            let onedrive = ui.get_deb_onedrive() && ui.get_deb_onedrive_on();
            let remnants = if ui.get_deb_remnant_on() { DEB_REMNANTS.with(|m| m.borrow().clone()) } else { Vec::new() };
            if picked.is_empty() && !onedrive && remnants.is_empty() {
                return;
            }
            ui.set_deb_busy(true);
            let weak = weak.clone();
            std::thread::spawn(move || {
                let mut errors = Vec::new();
                let mut done = 0;
                let mut notes = Vec::new();
                let total = picked.len() + onedrive as usize + remnants.len();
                for entry in remnants {
                    match entry.remove() {
                        Ok(()) => done += 1,
                        Err(e) => errors.push(e),
                    }
                }
                for (i, (pfn, families)) in picked.into_iter().zip(targets) {
                    let a = &debloat::APPS[i];
                    let text = format!("{} {}…", l("Удаляю", "Removing"), l(a.title_ru, a.title_en));
                    let _ = weak.upgrade_in_event_loop(move |ui| ui.set_deb_status(text.into()));
                    match debloat::remove(a, &families) {
                        Ok(note) => {
                            if !note.trim().is_empty() { notes.push(note.trim().to_owned()); }
                            done += 1;
                            if let Some(p) = pfn {
                                if let Err(e) = debloat::remember_removed(&p) { notes.push(format!("{p} · {e}")); }
                            }
                        }
                        Err(e) => errors.push(e),
                    }
                }
                if onedrive {
                    let _ = weak.upgrade_in_event_loop(|ui| ui.set_deb_status(l("Удаляю OneDrive…", "Removing OneDrive…").into()));
                    match debloat::remove_onedrive(cleanup_only) {
                        Ok(note) => {
                            if !note.is_empty() { notes.push(note); }
                            done += 1;
                        }
                        Err(e) => errors.push(e),
                    }
                }
                let msg = if !notes.is_empty() {
                    notes.extend(errors);
                    format!("{} {done}/{total} · {} {}", l("Удалено", "Removed"), l("Остались данные или нужна проверка.", "Data remains or needs verification."), notes.join(" | "))
                } else if errors.is_empty() {
                    format!("✓ {} {done}.", l("Удалено:", "Removed:"))
                } else {
                    format!("{} {done}/{total} · {}", l("Удалено", "Removed"), errors.join(" | "))
                };
                let w2 = weak.clone();
                let _ = weak.upgrade_in_event_loop(move |_| deb_scan(w2, msg));
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_deb_onedrive_changed(move || deb_summary(&weak.unwrap()));
    }
    if ui.get_page() == 8 { ui.invoke_deb_rescan(); }
}

// ───────────────────────────── autostart (our own Autoruns) ─────────────────────────────

type AutoList = Rc<std::cell::RefCell<Vec<crate::autoruns::Item>>>;

fn auto_filter(ui: &AppWindow, full: &AutoList) {
    use crate::autoruns::Cat;
    let tab = ui.get_auto_tab();
    let show_win = ui.get_auto_show_windows();
    let q = ui.get_auto_search().to_lowercase();
    let list = full.borrow();
    let mut counts = [0i32; 6];
    for it in list.iter() {
        if it.cat == Cat::Checks {
            if !it.flag.is_empty() {
                counts[5] += 1;
            }
        } else if show_win || !it.windows {
            counts[it.cat as usize] += 1;
        }
    }
    let rows: Vec<AutoRow> = list
        .iter()
        .enumerate()
        .filter(|(_, it)| it.cat as i32 == tab && (tab == 5 || show_win || !it.windows))
        .filter(|(_, it)| q.is_empty() || it.name.to_lowercase().contains(&q) || it.desc.to_lowercase().contains(&q) || it.detail.to_lowercase().contains(&q) || it.publisher.to_lowercase().contains(&q))
        .map(|(i, it)| AutoRow {
            idx: i as i32,
            name: it.name.clone().into(),
            desc: if it.desc == it.name { SharedString::new() } else { it.desc.clone().into() },
            command: it.detail.clone().into(),
            location: it.location.clone().into(),
            publisher: it.publisher.clone().into(),
            enabled: it.enabled,
            can_toggle: it.can_toggle(),
            signed: it.signed,
            windows: it.windows,
            flag: it.flag.clone().into(),
        })
        .collect();
    ui.set_auto_counts(ModelRc::new(VecModel::from(counts.to_vec())));
    ui.set_auto_rows(ModelRc::new(VecModel::from(rows)));
}

fn auto_load(weak: slint::Weak<AppWindow>, full: AutoList) {
    if let Some(ui) = weak.upgrade() {
        ui.set_auto_loading(true);
        ui.set_auto_status(l("Ищу всё, что запускается само, и проверяю подписи…", "Looking for everything that starts by itself and checking signatures…").into());
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut v = crate::autoruns::scan();
        // Signature checks on 4 threads: a few hundred files take a couple of seconds.
        let chunk = v.len().div_ceil(4).max(1);
        std::thread::scope(|s| {
            for part in v.chunks_mut(chunk) {
                s.spawn(move || part.iter_mut().for_each(crate::autoruns::verify));
            }
        });
        let _ = tx.send(v);
    });
    let full2 = full.clone();
    let weak2 = weak.clone();
    // Items are not sent through the event loop closure (Rc lives on the UI thread): poll the channel.
    AUTO_TIMER.with(|timer| timer.start(slint::TimerMode::Repeated, std::time::Duration::from_millis(100), move || {
        let result = rx.try_recv();
        if let Err(std::sync::mpsc::TryRecvError::Disconnected) = result {
            AUTO_TIMER.with(|t| t.stop());
            if let Some(ui) = weak2.upgrade() {
                ui.set_auto_loading(false);
                ui.set_auto_status(l("Не удалось прочитать автозагрузку", "Startup scan failed").into());
            }
        }
        if let Ok(v) = result {
            // Only what the user can actually see in the lists.
            let names: Vec<String> = v.iter().filter(|i| !i.flag.is_empty() && !i.windows).map(|i| i.name.clone()).collect();
            let flagged = names.len();
            let hidden = v.iter().filter(|i| i.windows).count();
            *full2.borrow_mut() = v;
            if let Some(ui) = weak2.upgrade() {
                ui.set_auto_loading(false);
                auto_filter(&ui, &full2);
                ui.set_auto_status(
                    format!(
                        "{} {}, {} {hidden}{}",
                        l("Записей:", "Entries:"),
                        full2.borrow().len(),
                        l("из них Windows:", "Windows' own:"),
                        if flagged > 0 { format!(". {} {flagged} ({}{})", l("Стоит посмотреть:", "Worth a look:"), names[..flagged.min(3)].join(", "), if flagged > 3 { "…" } else { "" }) } else { String::new() }
                    )
                    .into(),
                );
            }
            AUTO_TIMER.with(|t| t.stop());
        }
    }));
}

thread_local! {
    static AUTO_TIMER: slint::Timer = slint::Timer::default();
}

fn setup_autostart(ui: &AppWindow) {
    let full: AutoList = Rc::new(std::cell::RefCell::new(Vec::new()));
    if ui.get_page() == 7 { auto_load(ui.as_weak(), full.clone()); }
    {
        let (weak, full) = (ui.as_weak(), full.clone());
        ui.on_auto_reload(move || auto_load(weak.clone(), full.clone()));
    }
    {
        let (weak, full) = (ui.as_weak(), full.clone());
        ui.on_auto_filter(move || auto_filter(&weak.unwrap(), &full));
    }
    {
        let (weak, full) = (ui.as_weak(), full.clone());
        ui.on_auto_toggle(move |i| {
            let ui = weak.unwrap();
            if ui.get_auto_loading() { return; }
            let Some(it) = full.borrow().get(i as usize).cloned() else { return };
            match crate::autoruns::set_enabled(&it, !it.enabled) {
                Ok(()) => {
                    full.borrow_mut()[i as usize].enabled = !it.enabled;
                    let mut msg = format!("{} {}", if it.enabled { l("Выключено:", "Switched off:") } else { l("Включено:", "Switched on:") }, it.name);
                    if it.cat == crate::autoruns::Cat::Explorer {
                        msg.push_str(l(". Заработает после перезапуска Проводника.", ". Takes effect after Explorer restarts."));
                    }
                    ui.set_auto_status(msg.into());
                    auto_filter(&ui, &full);
                }
                Err(e) => ui.set_auto_status(e.into()),
            }
        });
    }
}
