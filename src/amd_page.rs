//! Wires the "AMD driver" page (shown instead of the NVIDIA one on PCs with a Radeon and no GeForce) to `amd`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use slint::{ComponentHandle, ModelRc, VecModel};

use crate::amd::{self, NEWEST};
use crate::hw::{HwInfo, Vendor};
use crate::sys::l;
use crate::tweaks::{self, Journal, Status};
use crate::{AppWindow, NvDrv};

fn gb(b: u64) -> String {
    format!("{:.1} {}", b as f64 / (1u64 << 30) as f64, l("ГБ", "GB"))
}

fn update_cache(ui: &AppWindow) {
    let used = amd::root_guess().map(|r| amd::used_bytes(&r)).unwrap_or(0);
    ui.set_am_cache_text(if used > 0 { format!("{} {}", l("Скачано:", "Downloaded:"), gb(used)) } else { String::new() }.into());
}

/// The AMD page replaces the NVIDIA one when there is a Radeon and no GeForce.
pub fn active(hw: &HwInfo) -> bool {
    hw.has_gpu(Vendor::Amd) && !hw.has_gpu(Vendor::Nvidia)
}

pub fn setup(ui: &AppWindow, hw: &HwInfo) {
    if !active(hw) {
        return;
    }
    ui.set_gpu_amd(true);
    // A discrete Radeon (RX ...) over integrated graphics.
    let Some(gpu) = hw.gpus.iter().filter(|g| g.vendor == Vendor::Amd).max_by_key(|g| amd::family(&g.name) != amd::Family::Other) else { return };
    let fam = amd::family(&gpu.name);
    let mobile = hw.laptop || amd::mobile_rx(&gpu.name);
    let installed = amd::installed_version();
    ui.set_am_gpu(gpu.name.clone().into());
    ui.set_am_installed(installed.clone().unwrap_or_else(|| gpu.driver.clone()).into());
    let rec = amd::recommend(fam);
    let newest_label = l("новейший", "newest");
    match &rec {
        Some(r) => {
            ui.set_am_rec_version(r.versions.join(" / ").into());
            ui.set_am_alt_version(r.alt.as_deref().map(|a| if a == NEWEST { newest_label.to_string() } else { a.to_string() }).unwrap_or_default().into());
            ui.set_am_rec_note(l(&r.note_ru, &r.note_en).into());
            ui.set_am_version(r.versions[0].clone().into());
            ui.set_am_rec_installed(installed.as_ref().is_some_and(|v| r.versions.contains(v)));
        }
        None => {
            ui.set_am_rec_note(
                l(
                    "Для этой видеокарты проверенной версии пока нет: ставь новейший драйвер с сайта AMD (установщик AMD сам подберёт нужный).",
                    "No tested version for this card yet: install the newest driver from AMD's site (AMD's installer picks the right one).",
                )
                .into(),
            );
            ui.set_am_version(NEWEST.into());
        }
    }
    let mut rows = vec![NvDrv {
        version: NEWEST.into(),
        date: l("с сайта AMD", "from AMD's site").into(),
        newest: true,
        recommended: rec.is_none(),
        alt: rec.as_ref().is_some_and(|r| r.alt.as_deref() == Some(NEWEST)),
        installed: false,
    }];
    rows.extend(amd::drivers(fam).into_iter().map(|d| NvDrv {
        recommended: rec.as_ref().is_some_and(|r| r.versions.contains(&d.version)),
        alt: rec.as_ref().is_some_and(|r| r.alt.as_deref() == Some(d.version.as_str())),
        installed: installed.as_deref() == Some(d.version.as_str()),
        newest: false,
        date: l(&d.month_ru, &d.month_en).into(),
        version: d.version.into(),
    }));
    ui.set_am_drivers(ModelRc::new(VecModel::from(rows)));
    update_cache(ui);

    let cancel = Arc::new(AtomicBool::new(false));
    {
        let cancel = cancel.clone();
        ui.on_am_cancel(move || cancel.store(true, Ordering::SeqCst));
    }
    {
        let weak = ui.as_weak();
        ui.on_am_install(move || {
            let ui = weak.unwrap();
            if ui.get_am_busy() || !ui.get_elevated() { return; }
            let version = ui.get_am_version().to_string();
            let no_wu = ui.get_am_no_wu();
            let slim = ui.get_am_slim();
            let audio = ui.get_am_audio();
            cancel.store(false, Ordering::SeqCst);
            ui.set_am_busy(true);
            ui.set_am_progress(0.0);
            ui.set_am_status(l("Готовлю…", "Preparing…").into());
            let (weak, cancel) = (weak.clone(), cancel.clone());
            std::thread::spawn(move || {
                let status = |text: String, p: f32| {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_am_status(text.into());
                        ui.set_am_progress(p);
                    });
                };
                let r = (|| -> Result<String, String> {
                    if version != NEWEST && !amd::drivers(fam).iter().any(|d| d.version == version) {
                        return Err("Unsupported Radeon driver".into());
                    }
                    if slim && (mobile || fam == amd::Family::Other) {
                        return Err(l("Для мобильной или неопознанной карты используй установщик производителя.",
                            "Use OEM setup for mobile or unknown GPUs.").into());
                    }
                    if slim && version == NEWEST {
                        return Err(l("Для распаковки INF выбери полный пакет с номером версии. Автоопределение AMD не содержит драйвер.",
                            "Choose a numbered full driver package for INF extraction. AMD auto-detect does not contain a driver.").into());
                    }
                    let _guard = crate::sys::exclusive(r"Global\FerroTune-AMD")?;
                    let root = amd::work_root()?;
                    let pkg = match amd::cached(&root, &version).filter(|_| version != NEWEST) {
                        Some(p) => p,
                        None => {
                            let mut last = 0u64;
                            amd::download(&root, &version, |done, total| {
                                if done - last > 1 << 20 || done == total {
                                    last = done;
                                    let p = if total > 0 { done as f32 / total as f32 } else { 0.0 };
                                    status(format!("{} {} / {}", l("Скачиваю с серверов AMD:", "Downloading from AMD:"), gb(done), gb(total)), p * 0.95);
                                }
                                !cancel.load(Ordering::SeqCst)
                            })?
                        }
                    };
                    if cancel.load(Ordering::SeqCst) { return Err(l("Отменено", "Cancelled").into()); }
                    if slim {
                        return amd::prepare_driver(&pkg,audio);
                    }
                    // Windows Update must not put its own Radeon driver over the chosen one.
                    let journal = Journal::default();
                    let mut enabled = None;
                    if no_wu {
                        if crate::nv_job::pending() {
                            return Err(l("Дождись завершения установки NVIDIA", "Wait for NVIDIA setup").into());
                        }
                        let t = tweaks::catalog().into_iter().find(|t| t.id == "no_wu_drivers").ok_or("Windows Update policy missing")?;
                        if tweaks::status(&t) != Status::Applied && !journal.checked_has(&t.id)? {
                            tweaks::apply(&t, &journal)?;
                            enabled = Some(t);
                        }
                    }
                    if let Err(err) = amd::launch(&pkg) {
                        if let Some(t) = enabled {
                            tweaks::undo(&t, &journal).map_err(|e| format!("{err} · Windows Update: {e}"))?;
                        }
                        return Err(err);
                    }
                    Ok(l(
                        "✓ Подпись AMD проверена, установщик AMD запущен в своём окне. Выбери тип установки в окне AMD.",
                        "✓ AMD's signature verified, AMD's installer is running in its own window. Choose the installation type in AMD Setup.",
                    )
                    .into())
                })();
                let ok = r.is_ok();
                let msg = r.unwrap_or_else(|e| e);
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    ui.set_am_busy(false);
                    ui.set_am_progress(if ok { 1.0 } else { 0.0 });
                    ui.set_am_status(msg.into());
                    update_cache(&ui);
                    // "Windows does not install drivers" may have been switched on: show it on the Tweaks page.
                    crate::reload_rows(&ui);
                });
            });
        });
    }
    {
        let weak = ui.as_weak();
        ui.on_am_cleanup(move || {
            let ui = weak.unwrap();
            if ui.get_am_busy() || !ui.get_elevated() { return; }
            let r = crate::sys::exclusive(r"Global\FerroTune-AMD").and_then(|_guard| amd::cleanup(&amd::work_root()?));
            ui.set_am_status(match r {
                Ok(()) => l("✓ Скачанные файлы удалены", "✓ Downloaded files deleted").into(),
                Err(e) => e.into(),
            });
            update_cache(&ui);
        });
    }
}
