//! Wires the "NVIDIA driver" page to `nvidia`.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::hw::{Gpu, HwInfo, Vendor};
use crate::nvidia::{self, OPTIONAL};
use crate::sys::l;
use crate::{AppWindow, NvComp};

fn gb(b: u64) -> String {
    format!("{:.1} {}", b as f64 / (1u64 << 30) as f64, l("ГБ", "GB"))
}

/// Same place as `nvidia::work_root`, without creating it (works without admin rights).
fn root_guess() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var("ProgramData").ok()?).join("FerroTune").join("nvidia"))
}

fn update_cache(ui: &AppWindow) {
    let used = root_guess().map(|r| nvidia::used_bytes(&r)).unwrap_or(0);
    ui.set_nv_cache_text(if used > 0 { format!("{} {}", l("Скачано и подготовлено:", "Downloaded and prepared:"), gb(used)) } else { String::new() }.into());
    let v = ui.get_nv_version().trim().to_string();
    let official = ui.get_nv_official();
    let extras: Vec<String> = ui.get_nv_components().iter().filter(|c| c.on).map(|c| c.dir.to_string()).collect();
    let extras: Vec<&str> = extras.iter().map(String::as_str).collect();
    let ready = nvidia::valid_version(&v) && root_guess().is_some_and(|r| nvidia::is_ready(&nvidia::prepared_dir(&r, &v, official), &extras, official));
    if !ui.get_nv_busy() {
        ui.set_nv_ready(ready);
    }
}

/// The full list of drivers for this card, fetched from NVIDIA in the background.
fn load_list(ui: &AppWindow, g: &Gpu, laptop: bool) {
    ui.set_nv_drivers_failed(false);
    ui.set_nv_drivers_note(l("Загружаю список с сайта NVIDIA…", "Loading the list from NVIDIA…").into());
    let (name, installed, weak, laptop) = (g.name.clone(), g.driver.clone(), ui.as_weak(), laptop);
    // "newest" (cards that only get security updates now): the top of NVIDIA's list.
    let newest = nvidia::recommend(nvidia::family(&g.name)).is_some_and(|r| r.version == "newest");
    let alt_newest = nvidia::recommend(nvidia::family(&g.name)).is_some_and(|r| r.alt.as_deref() == Some("newest"));
    std::thread::spawn(move || {
        let r = nvidia::driver_list(&name, laptop);
        let _ = weak.upgrade_in_event_loop(move |ui| match r {
            Ok(list) => {
                let n = list.len();
                if newest {
                    if let Some(first) = list.first() {
                        ui.set_nv_rec_version(first.version.clone().into());
                        if ui.get_nv_version().is_empty() && !ui.get_nv_busy() {
                            ui.set_nv_version(first.version.clone().into());
                        }
                    }
                }
                if alt_newest {
                    if let Some(first) = list.first() {
                        ui.set_nv_alt_version(first.version.clone().into());
                    }
                }
                let rec = ui.get_nv_rec_version().to_string();
                let alt = ui.get_nv_alt_version().to_string();
                let rows: Vec<crate::NvDrv> = list
                    .into_iter()
                    .enumerate()
                    .map(|(i, d)| crate::NvDrv {
                        newest: i == 0,
                        recommended: d.version == rec,
                        alt: d.version == alt,
                        installed: d.version == installed,
                        version: d.version.into(),
                        date: local_date(&d.date).into(),
                    })
                    .collect();
                if ui.get_nv_version().is_empty() && !ui.get_nv_busy() {
                    if let Some(first) = rows.first() {
                        ui.set_nv_version(first.version.clone());
                    }
                }
                ui.set_nv_drivers(ModelRc::new(VecModel::from(rows)));
                ui.set_nv_drivers_note(
                    format!("{n} {}", l("версий с сайта NVIDIA для твоей карты, сверху новые.", "versions from NVIDIA for your card, newest on top.")).into(),
                );
                update_cache(&ui);
            }
            Err(e) => {
                ui.set_nv_drivers_failed(true);
                ui.set_nv_drivers_note(format!("{}: {e}", l("Список не загрузился", "The list did not load")).into());
            }
        });
    });
}

pub fn setup(ui: &AppWindow, hw: &HwInfo) {
    let gpu = hw.gpus.iter().find(|g| g.vendor == Vendor::Nvidia);
    ui.set_nv_has_gpu(gpu.is_some());
    let laptop = hw.laptop || gpu.is_some_and(|g| g.name.to_ascii_lowercase().contains("laptop"));
    ui.set_nv_laptop(laptop);
    if let Some(g) = gpu {
        let fam = nvidia::family(&g.name);
        ui.set_nv_gpu(g.name.clone().into());
        ui.set_nv_installed(g.driver.clone().into());
        match nvidia::recommend(fam) {
            Some(r) => {
                ui.set_nv_rec_note(l(&r.note_ru, &r.note_en).into());
                if let Some(a) = r.alt.as_deref().filter(|a| *a != "newest") {
                    ui.set_nv_alt_version(a.into());
                }
                if r.version != "newest" {
                    ui.set_nv_rec_version(r.version.clone().into());
                    ui.set_nv_version(r.version.into());
                }
            }
            None => {
                ui.set_nv_rec_note(
                    l(
                        "Для этой карты рекомендации пока нет: впиши номер версии с сайта NVIDIA (например 581.29).",
                        "No recommendation for this card yet: type a version yourself (the number from NVIDIA's site, e.g. 581.29).",
                    )
                    .into(),
                );
            }
        }
    }
    if let Some(g) = gpu {
        if ui.get_page() == 5 { load_list(ui, g, laptop); }
        let (weak, g) = (ui.as_weak(), g.clone());
        ui.on_nv_reload_list(move || load_list(&weak.unwrap(), &g, laptop));
    }
    let comps: Vec<NvComp> = OPTIONAL
        .iter()
        .filter(|c| laptop || !c.laptop_only)
        .map(|c| NvComp {
            dir: c.dir.into(),
            title: l(c.title_ru, c.title_en).into(),
            desc: l(c.desc_ru, c.desc_en).into(),
            on: if laptop { c.default_laptop } else { c.default_desktop },
        })
        .collect();
    let comps = Rc::new(VecModel::from(comps));
    ui.set_nv_components(ModelRc::from(comps.clone()));
    update_cache(ui);

    {
        let (weak, comps) = (ui.as_weak(), comps.clone());
        ui.on_nv_toggle(move |i| {
            let ui=weak.unwrap();
            if ui.get_nv_busy() {return}
            ui.set_nv_confirm(false);
            let i = i as usize;
            if let Some(mut c) = comps.row_data(i) {
                c.on = !c.on;
                comps.set_row_data(i, c);
            }
            update_cache(&weak.unwrap()); // another set of parts has to be prepared again
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_nv_version_edited(move || {
            let ui = weak.unwrap();
            ui.set_nv_confirm(false);
            update_cache(&ui);
        });
    }
    if crate::nv_job::pending() {
        ui.set_nv_status(
            l(
                "Подготовка или установка NVIDIA ещё не завершена. После DDU установка продолжится при входе в Windows.",
                "NVIDIA preparation or installation is pending. After DDU, installation resumes at sign-in.",
            )
            .into(),
        );
    }

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        ui.on_nv_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    {
        let (weak, comps, cancel) = (ui.as_weak(), comps.clone(), cancel.clone());
        ui.on_nv_prepare(move || {
            let ui = weak.unwrap();
            if ui.get_nv_busy() || !ui.get_elevated() { return; }
            if crate::nv_job::pending() {
                ui.set_nv_status(l("Установка уже запланирована", "Install already pending").into());
                return;
            }
            let version = ui.get_nv_version().trim().to_string();
            if !nvidia::valid_version(&version) {
                ui.set_nv_status(l("Версия пишется так: 617.42", "Write the version like this: 617.42").into());
                return;
            }
            let extras: Vec<String> = comps.iter().filter(|c| c.on).map(|c| c.dir.to_string()).collect();
            let official = ui.get_nv_official();
            cancel.store(false, Ordering::SeqCst);
            ui.set_nv_busy(true);
            ui.set_nv_ready(false);
            ui.set_nv_progress(0.0);
            ui.set_nv_status(l("Готовлю…", "Preparing…").into());
            let weak = weak.clone();
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                let status = |text: String, progress: f32| {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_nv_status(text.into());
                        ui.set_nv_progress(progress);
                    });
                };
                let result = (|| -> Result<String, String> {
                    let root = nvidia::work_root()?;
                    let _lock = crate::nv_job::lock_idle(&root)?;
                    let pkg = match nvidia::cached_package(&root, &version) {
                        Some(p) => p,
                        None => {
                            let mut last = 0u64;
                            nvidia::download(&root, &version, laptop, |done, total| {
                                // One UI update per MiB is plenty.
                                if done - last > 1 << 20 || done == total {
                                    last = done;
                                    let p = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                                    status(format!("{} {} / {}", l("Скачиваю с серверов NVIDIA:", "Downloading from NVIDIA:"), gb(done), gb(total)), p * 0.8);
                                }
                                !cancel.load(Ordering::SeqCst)
                            })?
                        }
                    };
                    if cancel.load(Ordering::SeqCst) { return Err(l("Отменено", "Cancelled").into()); }
                    status(
                        if official {
                            l("Подпись NVIDIA проверена. Распаковываю пакет целиком (пара минут)…", "NVIDIA signature verified. Extracting the whole package (a couple of minutes)…")
                        } else {
                            l("Подпись NVIDIA проверена. Распаковываю только нужное (около минуты)…", "NVIDIA signature verified. Extracting only what is needed (about a minute)…")
                        }
                        .into(),
                        0.85,
                    );
                    let refs: Vec<&str> = extras.iter().map(String::as_str).collect();
                    let size = nvidia::prepare(&pkg, &nvidia::prepared_dir(&root, &version, official), &refs, official)?;
                    Ok(format!(
                        "✓ {} {version} {} {}. {}",
                        l("Драйвер", "Driver"),
                        l("подготовлен:", "is ready:"),
                        gb(size),
                        if official {
                            l("Официальный пакет без изменений.", "The official package, unchanged.")
                        } else {
                            l("Без NVIDIA App, телеметрии и оверлея.", "No NVIDIA App, telemetry or overlay.")
                        }
                    ))
                })();
                let ok = result.is_ok();
                let msg = result.unwrap_or_else(|e| e);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_nv_busy(false);
                    ui.set_nv_progress(if ok { 1.0 } else { 0.0 });
                    ui.set_nv_status(msg.into());
                    update_cache(&ui);
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_nv_mode_changed(move || update_cache(&weak.unwrap()));
    }
    {
        // With DDU the first press only asks for confirmation (the PC will restart).
        let weak = ui.as_weak();
        ui.on_nv_install(move || {
            let ui = weak.unwrap();
            if ui.get_nv_busy() || !ui.get_elevated() {return}
            update_cache(&ui);
            if !ui.get_nv_ready() {
                ui.set_nv_confirm(false);
                ui.set_nv_status(l("Подготовь драйвер с выбранными компонентами.", "Prepare the selected components first.").into());
                return;
            }
            if ui.get_nv_ddu() && !ui.get_nv_confirm() {
                ui.set_nv_confirm(true);
                return;
            }
            ui.set_nv_confirm(false);
            let version = ui.get_nv_version().trim().to_string();
            let official = ui.get_nv_official();
            let Some(root) = root_guess() else { return };
            let job = crate::nv_job::Job {
                folder: nvidia::prepared_dir(&root, &version, official),
                version,
                official,
                ddu: ui.get_nv_ddu(),
                components: Some(ui.get_nv_components().iter().filter(|c| c.on && !official).map(|c| c.dir.to_string()).collect()),
                mpo_before: None,
                restore_wu: false,
                restoring: false,
                mpo: !official && ui.get_nv_t_mpo(),
                hdcp: !official && ui.get_nv_t_hdcp(),
                hda_sleep: !official && ui.get_nv_t_hda(),
                ansel: !official && ui.get_nv_t_ansel(),
                auto_reboot: ui.get_nv_auto_reboot(),
                clear_shaders: ui.get_nv_clear_shaders(),
                ddu_ours: false,
                irq: vec![],
            };
            ui.set_nv_busy(true);
            ui.set_nv_status(if job.ddu { l("Запускаю DDU…", "Starting DDU…") } else { l("Запускаю установку…", "Starting the install…") }.into());
            let weak = weak.clone();
            std::thread::spawn(move || {
                let msg = crate::nv_job::start(job).unwrap_or_else(|e| e);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_nv_busy(false);
                    ui.set_nv_status(msg.into());
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_nv_cleanup(move || {
            let ui = weak.unwrap();
            if ui.get_nv_busy() || !ui.get_elevated() { return; }
            if crate::nv_job::pending() {
                ui.set_nv_status(l("Сейчас нельзя: установка драйвера ждёт перезагрузки.", "Not now: a driver install is waiting for the restart.").into());
                return;
            }
            let r = nvidia::work_root().and_then(|root| nvidia::cleanup(&root));
            ui.set_nv_status(match r {
                Ok(()) => SharedString::from(l("✓ Скачанные файлы удалены", "✓ Downloaded files deleted")),
                Err(e) => e.into(),
            });
            update_cache(&ui);
        });
    }
}

/// NVIDIA writes "Dec 01, 2026"; in Russian that is "1 дек 2026".
fn local_date(d: &str) -> String {
    const M: [(&str, &str); 12] = [
        ("Jan", "янв"), ("Feb", "фев"), ("Mar", "мар"), ("Apr", "апр"), ("May", "мая"), ("Jun", "июн"),
        ("Jul", "июл"), ("Aug", "авг"), ("Sep", "сен"), ("Oct", "окт"), ("Nov", "ноя"), ("Dec", "дек"),
    ];
    let p: Vec<&str> = d.split([' ', ',']).filter(|x| !x.is_empty()).collect();
    match (p.as_slice(), M.iter().find(|m| d.starts_with(m.0))) {
        ([_, day, year], Some(m)) if crate::sys::ru() => format!("{} {} {year}", day.trim_start_matches('0'), m.1),
        _ => d.to_string(),
    }
}
