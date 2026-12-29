//! Browsers: which ones this PC has, which one is the default, and settings that make them lighter.
//!
//! The settings are the browsers' own policies (registry keys every maker documents), so they survive
//! updates and go back exactly. Names were checked against Chromium's and Firefox's source code,
//! Microsoft's and Yandex's documentation. Opera has no policies: FerroTune only tells what to click.
//! Deliberately left alone: hardware acceleration (off = video and scrolling move to the CPU), browser
//! updates (security), extensions, passwords, network preloading (pages would open slower).

use std::{cell::RefCell, rc::Rc};

use slint::{ComponentHandle, ModelRc, SharedString, VecModel};

use crate::reg::{self, Hive, Value};
use crate::sys::{from_wide, l, wide};
use crate::tweaks::{self, Category, Journal, Level, RegOp, Restart, Status, Tweak};
use crate::{AppWindow, BrowserItem, BrowserRow};

pub const PREFIX: &str = "browser_";

/// One line on the page: what it does and the policies behind it: (subkey, name, value).
struct Item {
    ru: &'static str,
    en: &'static str,
    ops: &'static [(&'static str, &'static str, u32)],
}

struct Browser {
    key: &'static str,
    title: &'static str,
    /// Process name, lower case.
    exe: &'static str,
    /// Policy key under HKLM. Empty = this browser has no policies.
    path: &'static str,
    items: &'static [Item],
}

const BACKGROUND: Item = Item {
    ru: "Полностью закрывается: не висит в фоне и не стартует вместе с Windows ради фоновых приложений",
    en: "Closes completely: no background processes and no start with Windows for background apps",
    ops: &[("", "BackgroundModeEnabled", 0)],
};
const MEMORY: Item = Item {
    ru: "Вкладки, которые давно не открывал, освобождают память. При возврате страница загрузится заново",
    en: "Tabs you have not opened for a while free their memory. The page reloads when you return",
    ops: &[("", "HighEfficiencyModeEnabled", 1), ("", "MemorySaverModeSavings", 1)],
};
const NO_MODEL: Item = Item {
    ru: "Не качает на диск свою ИИ-модель (несколько ГБ), уже скачанную удалит",
    en: "Does not download its AI model (several GB) and deletes the one already there",
    ops: &[("", "GenAILocalFoundationalModelSettings", 1)],
};

const BROWSERS: &[Browser] = &[
    Browser { key: "chrome", title: "Google Chrome", exe: "chrome.exe", path: r"SOFTWARE\Policies\Google\Chrome", items: &[BACKGROUND, MEMORY, NO_MODEL] },
    Browser {
        key: "edge",
        title: "Microsoft Edge",
        exe: "msedge.exe",
        path: r"SOFTWARE\Policies\Microsoft\Edge",
        // Background mode and startup boost belong to the tweak `edge_debloat`, applied together with this.
        items: &[
            Item {
                ru: "Вкладки засыпают через 5 минут без дела (обычно через 15). Музыка, видео и уведомления не прерываются",
                en: "Tabs fall asleep after 5 idle minutes (normally 15). Music, video and notifications keep working",
                ops: &[("", "SleepingTabsEnabled", 1), ("", "SleepingTabsTimeout", 300)],
            },
            Item {
                ru: "Новая вкладка без ленты новостей Microsoft",
                en: "New tab without Microsoft's news feed",
                ops: &[("", "NewTabPageContentEnabled", 0)],
            },
            Item { ru: "Без боковой панели справа", en: "No sidebar on the right", ops: &[("", "HubsSidebarEnabled", 0)] },
            NO_MODEL,
        ],
    },
    Browser {
        key: "firefox",
        title: "Mozilla Firefox",
        exe: "firefox.exe",
        path: r"SOFTWARE\Policies\Mozilla\Firefox",
        items: &[
            Item {
                ru: "Не запускается сам в фоне: ни ради обновлений, ни ради проверки браузера по умолчанию. Обновится, когда открыт",
                en: "Does not start by itself in the background, for updates or the default browser check. Updates while it is open",
                ops: &[("", "BackgroundAppUpdate", 0), ("", "DisableDefaultBrowserAgent", 1)],
            },
            Item {
                ru: "Без телеметрии и экспериментов Mozilla",
                en: "No telemetry and no Mozilla experiments",
                ops: &[("", "DisableTelemetry", 1), ("", "DisableFirefoxStudies", 1)],
            },
            Item {
                ru: "Новая вкладка без ленты статей и рекламных ссылок",
                en: "New tab without the story feed and sponsored links",
                ops: &[("FirefoxHome", "Stories", 0), ("FirefoxHome", "SponsoredStories", 0), ("FirefoxHome", "SponsoredTopSites", 0)],
            },
            Item { ru: "Без ИИ-чата и ИИ-подсказок", en: "No AI chat and AI suggestions", ops: &[("GenerativeAI", "Enabled", 0)] },
        ],
    },
    Browser {
        key: "yandex",
        title: "Яндекс Браузер",
        exe: "browser.exe",
        path: r"SOFTWARE\Policies\YandexBrowser",
        items: &[
            Item {
                ru: "Полностью закрывается: не висит в фоне и не перезапускается там сам",
                en: "Closes completely: no background processes and no restart in the background",
                ops: &[("", "BackgroundModeEnabled", 0), ("", "YandexBackgroundModeDisableRestart", 1)],
            },
            Item {
                ru: "Вкладки, которыми не пользуешься, освобождают память. При возврате страница загрузится заново",
                en: "Tabs you do not use free their memory. The page reloads when you return",
                ops: &[("", "YandexDiscardUnusedTabs", 1)],
            },
        ],
    },
    Browser { key: "brave", title: "Brave", exe: "brave.exe", path: r"SOFTWARE\Policies\BraveSoftware\Brave", items: &[BACKGROUND, MEMORY] },
    Browser { key: "vivaldi", title: "Vivaldi", exe: "vivaldi.exe", path: r"SOFTWARE\Policies\Vivaldi", items: &[BACKGROUND, MEMORY] },
    Browser { key: "operagx", title: "Opera GX", exe: "opera.exe", path: "", items: &[] },
    Browser { key: "opera", title: "Opera", exe: "opera.exe", path: "", items: &[] },
];

/// Which browser an exe belongs to. Several share a file name, so the folder decides.
fn identify(exe: &str) -> Option<&'static Browser> {
    let p = exe.to_lowercase().replace('/', "\\");
    let file = p.rsplit('\\').next()?;
    let key = match file {
        "chrome.exe" if p.contains(r"\google\chrome") => "chrome",
        "msedge.exe" => "edge",
        // Forks (LibreWolf, Zen) have other file names or folders and their own policy keys.
        "firefox.exe" if p.contains("firefox\\") => "firefox",
        "browser.exe" if p.contains(r"\yandex") => "yandex",
        "brave.exe" => "brave",
        "vivaldi.exe" => "vivaldi",
        "opera.exe" | "launcher.exe" if p.contains(r"\opera gx") => "operagx",
        "opera.exe" | "launcher.exe" if p.contains(r"\opera\") => "opera",
        _ => return None,
    };
    BROWSERS.iter().find(|b| b.key == key)
}

/// The browsers registered in Windows whose program is really there.
fn installed() -> Vec<&'static Browser> {
    const MENU: &str = r"SOFTWARE\Clients\StartMenuInternet";
    let mut found = Vec::new();
    for (hive, root) in [(Hive::Hklm, MENU), (Hive::Hklm, r"SOFTWARE\WOW6432Node\Clients\StartMenuInternet"), (Hive::Hkcu, MENU)] {
        let Ok(Some(k)) = reg::Key::open(hive, root, false) else { continue };
        for name in k.subkeys() {
            let Some(cmd) = reg::read_string(hive, &format!(r"{root}\{name}\shell\open\command"), "") else { continue };
            if let Some(exe) = crate::autoruns::image_of(&cmd).filter(|p| p.is_file()) {
                found.extend(identify(&exe.to_string_lossy()));
            }
        }
    }
    BROWSERS.iter().filter(|b| found.iter().any(|f| f.key == b.key)).collect()
}

/// The program Windows opens links with.
fn default_exe() -> Option<String> {
    use windows_sys::Win32::UI::Shell::{AssocQueryStringW, ASSOCSTR_EXECUTABLE};
    let (what, verb) = (wide("https"), wide("open"));
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let rc = unsafe { AssocQueryStringW(0, ASSOCSTR_EXECUTABLE, what.as_ptr(), verb.as_ptr(), buf.as_mut_ptr(), &mut len) };
    (rc == 0).then(|| from_wide(&buf)).filter(|s| !s.is_empty())
}

/// (processes, bytes of memory only they use) of a browser right now.
fn usage(b: &Browser) -> (usize, u64) {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS_EX, PROCESS_MEMORY_COUNTERS_EX2};
    use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION};
    let (mut n, mut bytes) = (0, 0u64);
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return (0, 0);
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            if from_wide(&e.szExeFile).eq_ignore_ascii_case(b.exe) {
                let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, e.th32ProcessID);
                if !h.is_null() {
                    let mut path = [0u16; 1024];
                    let mut len = path.len() as u32;
                    let named = QueryFullProcessImageNameW(h, 0, path.as_mut_ptr(), &mut len) != 0;
                    // "browser.exe" and "opera.exe" may belong to somebody else.
                    if named && identify(&from_wide(&path)).is_some_and(|x| x.key == b.key) {
                        n += 1;
                        let mut m: PROCESS_MEMORY_COUNTERS_EX2 = std::mem::zeroed();
                        let full = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
                        if K32GetProcessMemoryInfo(h, (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(), full) != 0 {
                            bytes += m.PrivateWorkingSetSize as u64; // what Task Manager shows
                        } else if K32GetProcessMemoryInfo(h, (&mut m as *mut PROCESS_MEMORY_COUNTERS_EX2).cast(), std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32) != 0 {
                            bytes += m.PrivateUsage as u64; // older Windows
                        }
                    }
                    CloseHandle(h);
                }
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    (n, bytes)
}

fn op_path(b: &Browser, sub: &str) -> String {
    if sub.is_empty() { b.path.to_string() } else { format!(r"{}\{sub}", b.path) }
}

fn as_tweak(b: &Browser) -> Tweak {
    let mut ops: Vec<_> = b.items.iter().flat_map(|i| i.ops).collect();
    ops.sort_by_key(|(sub, _, _)| sub.is_empty()); // subkeys first: undo empties them before their parent
    Tweak {
        id: format!("{PREFIX}{}", b.key),
        category: Category::System,
        level: Level::Safe,
        common: false,
        oneclick: false,
        restart: Restart::None,
        requires: vec![],
        tags: vec![],
        title_en: b.title.into(),
        title_ru: b.title.into(),
        desc_en: String::new(),
        desc_ru: String::new(),
        reg: ops
            .into_iter()
            .map(|(sub, name, v)| RegOp {
                hive: Hive::Hklm,
                path: op_path(b, sub),
                name: (*name).into(),
                value: Some(Value::Dword(*v)),
                undo: None,
                extra: false,
                absent_ok: false,
                same_as: Vec::new(),
            })
            .collect(),
        svc: vec![],
        special: Some("browser".into()),
        with: Vec::new(),
    }
}

/// For "undo everything": the tweak behind a journal id, also when the browser is gone by now.
pub fn tweak_by_id(id: &str) -> Option<Tweak> {
    let key = id.strip_prefix(PREFIX)?;
    BROWSERS.iter().find(|b| b.key == key && !b.path.is_empty()).map(as_tweak)
}

/// Ordered nearest first. The journal records how many did not exist before apply.
pub(crate) fn policy_parents(path: &str) -> impl Iterator<Item = &str> {
    path.rmatch_indices('\\').map(|(i, _)| &path[..i]).take_while(|p| {
        p.rsplit('\\').next().is_some_and(|name| !name.eq_ignore_ascii_case("policies") && !name.eq_ignore_ascii_case("microsoft"))
    })
}

/// Set while `edge_debloat` is on only because this page switched it on.
const EDGE_NOTE: (&str, &str) = (r"SOFTWARE\FerroTune", "BrowserEdgeDebloat");

fn edge_debloat() -> Option<Tweak> {
    tweaks::catalog().into_iter().find(|t| t.id == "edge_debloat")
}

fn apply(b: &Browser) -> Result<(), String> {
    if b.path.is_empty() {
        return Err(l("у этого браузера нет таких настроек", "this browser has no such settings").into());
    }
    let j = Journal::default();
    let browser = as_tweak(b);
    if b.key == "edge" {
        if let Some(mut t) = edge_debloat().filter(|t| tweaks::status(t) != Status::Applied) {
            if !j.checked_has(&t.id)? {
                t.reg.push(RegOp {
                    hive: Hive::Hklm, path: EDGE_NOTE.0.into(), name: EDGE_NOTE.1.into(),
                    value: Some(Value::Dword(1)), undo: None, extra: true, absent_ok: false, same_as: Vec::new(),
                });
            }
            return tweaks::apply_batch(&[t, browser], tweaks::Batch::Edge, &j);
        }
    }
    tweaks::apply(&browser, &j)
}

fn undo(b: &Browser) -> Result<(), String> {
    let j = Journal::default();
    tweaks::undo(&as_tweak(b), &j)?;
    if b.key == "edge" && reg::read_exact(Hive::Hklm, EDGE_NOTE.0, EDGE_NOTE.1)? == Some(Value::Dword(1)) {
        if j.checked_has("edge_debloat")? {
            tweaks::undo(&edge_debloat().ok_or("Missing Edge tweak")?, &j)?;
        }
        forget_edge_note()?;
    }
    Ok(())
}

pub(crate) fn forget_edge_note() -> Result<(), String> {
    if reg::read_exact(Hive::Hklm, EDGE_NOTE.0, EDGE_NOTE.1)? == Some(Value::Dword(1)) {
        tweaks::write_checked(Hive::Hklm, EDGE_NOTE.0, EDGE_NOTE.1, None)?;
    }
    Ok(())
}

fn gb(bytes: u64) -> String {
    let g = bytes as f64 / (1u64 << 30) as f64;
    if g >= 1.0 { format!("{g:.1} {}", l("ГБ", "GB")) } else { format!("{:.0} {}", g * 1024.0, l("МБ", "MB")) }
}

fn title(b: &Browser) -> &'static str {
    if b.key == "yandex" { l("Яндекс Браузер", "Yandex Browser") } else { b.title }
}

// ───────────────────────────── page ─────────────────────────────

fn rows(list: &[&'static Browser], default: Option<&str>) -> Vec<BrowserRow> {
    list.iter()
        .map(|b| BrowserRow {
            title: title(b).into(),
            is_default: default == Some(b.key),
            supported: !b.path.is_empty(),
            on: !b.path.is_empty() && tweaks::status(&as_tweak(b)) == Status::Applied
                && (b.key != "edge" || edge_debloat().is_some_and(|t| tweaks::status(&t) == Status::Applied)),
        })
        .collect()
}

fn show(ui: &AppWindow, list: &[&'static Browser], default: Option<&str>) {
    ui.set_br_rows(ModelRc::from(Rc::new(VecModel::from(rows(list, default)))));
    let Some(b) = list.get(ui.get_br_sel().max(0) as usize) else { return };
    let is_on = |op: &(&str, &str, u32)| reg::read(Hive::Hklm, &op_path(b, op.0), op.1) == Some(Value::Dword(op.2));
    let mut items: Vec<BrowserItem> = b.items.iter().map(|i| BrowserItem { text: l(i.ru, i.en).into(), on: i.ops.iter().all(is_on) }).collect();
    if b.key == "edge" {
        items.insert(
            0,
            BrowserItem {
                text: l(
                    "Не висит в фоне после закрытия, не запускается заранее вместе с Windows, без телеметрии и рекламы (твик «Убрать лишнее из Microsoft Edge»)",
                    "No background processes after closing, no preloading with Windows, no telemetry or promotions (the tweak \"Remove the clutter from Microsoft Edge\")",
                )
                .into(),
                on: edge_debloat().is_some_and(|t| tweaks::status(&t) == Status::Applied),
            },
        );
    }
    ui.set_br_on(!items.is_empty() && items.iter().all(|i| i.on));
    ui.set_br_items(ModelRc::from(Rc::new(VecModel::from(items))));
    ui.set_br_can_undo(Journal::default().has(&format!("{PREFIX}{}", b.key))
        || b.key == "edge" && reg::read(Hive::Hklm, EDGE_NOTE.0, EDGE_NOTE.1) == Some(Value::Dword(1)));
    ui.set_br_manual(
        match b.key {
            "operagx" => l(
                "Opera GX не принимает настройки от других программ, поэтому FerroTune тут ничего не меняет. Сделай сам:\n1. GX Control на боковой панели: включи RAM Limiter и CPU Limiter, поставь предел.\n2. Settings → System: выключи работу в фоне после закрытия.\n3. Во вкладке «Автозагрузка» FerroTune выключи Opera GX и её помощника, если они там есть.",
                "Opera GX takes no settings from other programs, so FerroTune changes nothing here. Do it yourself:\n1. GX Control in the sidebar: turn on the RAM Limiter and the CPU Limiter and set a limit.\n2. Settings → System: turn off running in the background after closing.\n3. On FerroTune's Startup page switch off Opera GX and its assistant, if they are there.",
            ),
            "opera" => l(
                "Opera не принимает настройки от других программ, поэтому FerroTune тут ничего не меняет. Сделай сам:\n1. Settings → System: выключи работу в фоне после закрытия.\n2. В поиске настроек набери «memory» и включи усыпление неактивных вкладок.\n3. Во вкладке «Автозагрузка» FerroTune выключи Opera и её помощника, если они там есть.",
                "Opera takes no settings from other programs, so FerroTune changes nothing here. Do it yourself:\n1. Settings → System: turn off running in the background after closing.\n2. Search the settings for \"memory\" and turn on snoozing of inactive tabs.\n3. On FerroTune's Startup page switch off Opera and its assistant, if they are there.",
            ),
            _ => "",
        }
        .into(),
    );
    show_usage(ui, b);
}

fn show_usage(ui: &AppWindow, b: &Browser) {
    let (n, bytes) = usage(b);
    ui.set_br_usage(
        if n == 0 {
            l("Сейчас закрыт: ни одного процесса.", "Closed now: not a single process.").to_string()
        } else {
            format!(
                "{} {n} {}, {} {}",
                l("Сейчас работает:", "Running now:"),
                crate::sys::plural(n, ["процесс", "процесса", "процессов"], ["process", "processes"]),
                l("памяти занято", "memory used"),
                gb(bytes)
            )
        }
        .into(),
    );
}

pub fn setup(ui: &AppWindow) {
    let list = Rc::new(RefCell::new(Vec::<&'static Browser>::new()));
    let default = || default_exe().and_then(|e| identify(&e)).map(|b| b.key);
    {
        let (weak, list) = (ui.as_weak(), list.clone());
        ui.on_br_select(move |i| {
            let ui = weak.unwrap();
            ui.set_br_sel(i);
            ui.set_br_status(SharedString::new());
            show(&ui, &list.borrow(), default());
        });
    }
    {
        let (weak, list) = (ui.as_weak(), list.clone());
        ui.on_br_tick(move || {
            let ui = weak.unwrap();
            if let Some(b) = list.borrow().get(ui.get_br_sel().max(0) as usize) {
                show_usage(&ui, b);
            }
        });
    }
    let run = {
        let weak = ui.as_weak();
        move |targets: Vec<&'static Browser>, on: bool| {
            let ui = weak.unwrap();
            let mut errors = Vec::new();
            let mut open = Vec::new();
            for b in &targets {
                match if on { apply(b) } else { undo(b) } {
                    Ok(()) if usage(b).0 > 0 => open.push(title(b)),
                    Ok(()) => {}
                    Err(e) => errors.push(format!("{}: {e}", title(b))),
                }
            }
            let msg = if !errors.is_empty() {
                errors.join(" | ")
            } else {
                let done = if on { l("✓ Готово.", "✓ Done.") } else { l("✓ Всё как было.", "✓ Back to how it was.") };
                if open.is_empty() {
                    done.to_string()
                } else {
                    format!("{done} {} {}.", l("Чтобы заработало, закрой и открой заново:", "To make it work, close and reopen:"), open.join(", "))
                }
            };
            ui.set_br_status(msg.into());
            crate::reload_rows(&ui); // the Edge tweak on the Tweaks page, the undo counter, this page
        }
    };
    {
        let (weak, list, run) = (ui.as_weak(), list.clone(), run.clone());
        ui.on_br_apply(move |on| {
            let selected = list.borrow().get(weak.unwrap().get_br_sel().max(0) as usize).copied();
            if let Some(b) = selected { run(vec![b], on); }
        });
    }
    {
        let list = list.clone();
        ui.on_br_apply_all(move || {
            let targets = list.borrow().iter().copied().filter(|b| !b.path.is_empty()).collect();
            run(targets, true);
        });
    }
    {
        // Something changed on another page (a tweak, undo everything).
        let weak = ui.as_weak();
        ui.on_br_refresh(move || {
            let ui = weak.unwrap();
            if ui.get_page() != 13 { return; }
            let selected = list.borrow().get(ui.get_br_sel() as usize).map(|b| b.key);
            let browsers = installed();
            let current = default();
            let index = |key| browsers.iter().position(|b| Some(b.key) == key);
            let pos = index(selected).or_else(|| index(current)).unwrap_or(0);
            if selected != browsers.get(pos).map(|b| b.key) { ui.set_br_status(SharedString::new()); }
            ui.set_br_sel(pos as i32);
            show(&ui, &browsers, current);
            *list.borrow_mut() = browsers;
        });
    }
    if ui.get_page() == 13 { ui.invoke_br_refresh(); }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exe_names() {
        let key = |p: &str| identify(p).map(|b| b.key);
        assert_eq!(key(r"C:\Program Files\Google\Chrome\Application\chrome.exe"), Some("chrome"));
        assert_eq!(key(r"C:\Users\a\AppData\Local\Google\Chrome\Application\chrome.exe"), Some("chrome"));
        assert_eq!(key(r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"), Some("edge"));
        assert_eq!(key(r"C:\Program Files\Mozilla Firefox\firefox.exe"), Some("firefox"));
        assert_eq!(key(r"C:\Users\a\AppData\Local\Yandex\YandexBrowser\Application\browser.exe"), Some("yandex"));
        assert_eq!(key(r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe"), Some("brave"));
        assert_eq!(key(r"C:\Users\a\AppData\Local\Vivaldi\Application\vivaldi.exe"), Some("vivaldi"));
        assert_eq!(key(r"C:\Users\a\AppData\Local\Programs\Opera GX\launcher.exe"), Some("operagx"));
        assert_eq!(key(r"C:\Users\a\AppData\Local\Programs\Opera\opera.exe"), Some("opera"));
        // Not browsers FerroTune knows: their policies live elsewhere, nothing may be promised.
        for other in [r"C:\Program Files\Internet Explorer\iexplore.exe", r"C:\Chromium\chrome.exe", r"C:\Game\browser.exe", r"C:\LibreWolf\librewolf.exe", r"C:\Game\launcher.exe", r"C:\Users\operator\launcher.exe", ""] {
            assert_eq!(key(other), None, "{other}");
        }
    }

    #[test]
    fn table_is_sound() {
        let catalog = tweaks::catalog();
        for b in BROWSERS {
            assert_eq!(b.path.is_empty(), b.items.is_empty(), "{}", b.key);
            if b.path.is_empty() {
                assert!(tweak_by_id(&format!("{PREFIX}{}", b.key)).is_none());
                continue;
            }
            let t = tweak_by_id(&format!("{PREFIX}{}", b.key)).unwrap();
            let mut seen = std::collections::HashSet::new();
            for op in &t.reg {
                assert!(op.path.starts_with(r"SOFTWARE\Policies\"), "{}", op.path);
                assert!(seen.insert((op.path.clone(), op.name.clone())), "{} twice", op.name);
                // Two tweaks on one value would spoil each other's undo.
                for c in &catalog {
                    assert!(!c.reg.iter().any(|o| o.path.eq_ignore_ascii_case(&op.path) && o.name.eq_ignore_ascii_case(&op.name)), "{} is in {} too", op.name, c.id);
                }
                // Never: updates, hardware acceleration, passwords.
                for bad in ["HardwareAcceleration", "UpdateDefault", "DisableAppUpdate", "Password", "SafeBrowsing"] {
                    assert!(!op.name.contains(bad));
                }
            }
        }
        assert!(edge_debloat().is_some_and(|t| t.reg.iter().any(|o| o.name == "BackgroundModeEnabled")));
    }

    /// Every browser on test keys: on, then off leaves no value and no key behind.
    #[test]
    fn apply_and_undo_leave_no_trace() {
        const ROOT: &str = r"Software\FerroTune\TestBrowser";
        let j = Journal { hive: Hive::Hkcu, path: r"Software\FerroTune\TestJournalBrowser".into() };
        let _ = reg::delete_tree(Hive::Hkcu, ROOT);
        for b in BROWSERS.iter().filter(|b| !b.path.is_empty()) {
            let mut t = as_tweak(b);
            for op in &mut t.reg {
                op.hive = Hive::Hkcu;
                op.path = op.path.replace("SOFTWARE", ROOT);
            }
            reg::Key::create(Hive::Hkcu, &format!(r"{ROOT}\Policies")).unwrap();
            assert_eq!(tweaks::status(&t), Status::NotApplied);
            tweaks::apply(&t, &j).unwrap();
            assert_eq!(tweaks::status(&t), Status::Applied, "{}", b.key);
            tweaks::apply(&t, &j).unwrap(); // a second click must not lose the original state
            tweaks::undo(&t, &j).unwrap();
            assert!(!j.has(&t.id));
            let left = reg::Key::open(Hive::Hkcu, &format!(r"{ROOT}\Policies"), false).unwrap().unwrap().subkeys();
            assert!(left.is_empty() || left == ["Microsoft"], "{}: {left:?}", b.key);
            for op in &t.reg {
                assert!(!reg::key_exists(Hive::Hkcu, &op.path), "{}", op.path);
            }

            // Existing empty keys may also be managed by someone else.
            let empty = op_path(b, "").replace("SOFTWARE", ROOT);
            reg::Key::create(Hive::Hkcu, &empty).unwrap();
            tweaks::apply(&t, &j).unwrap();
            tweaks::undo(&t, &j).unwrap();
            assert!(reg::key_exists(Hive::Hkcu, &empty));
            // The user's own policy in the same key and an own value of ours survive.
            let (own, ours) = (op_path(b, "").replace("SOFTWARE", ROOT), t.reg.last().unwrap().clone());
            reg::write(Hive::Hkcu, &own, "HomepageLocation", Some(&Value::Sz("x".into()))).unwrap();
            reg::write(Hive::Hkcu, &ours.path, &ours.name, Some(&Value::Dword(7))).unwrap();
            tweaks::apply(&t, &j).unwrap();
            tweaks::undo(&t, &j).unwrap();
            assert_eq!(reg::read_string(Hive::Hkcu, &own, "HomepageLocation").as_deref(), Some("x"));
            assert_eq!(reg::read(Hive::Hkcu, &ours.path, &ours.name), Some(Value::Dword(7)), "{}", b.key);
            reg::delete_tree(Hive::Hkcu, ROOT).unwrap();
        }
        let _ = reg::delete_tree(Hive::Hkcu, &j.path);
    }

    /// Read-only, on this PC.
    #[test]
    fn this_pc() {
        let list = installed();
        let def = default_exe();
        eprintln!("default {def:?} = {:?}", def.as_deref().and_then(identify).map(|b| b.key));
        for b in &list {
            let (n, m) = usage(b);
            eprintln!("{}: {n} processes, {}, {:?}", b.title, gb(m), (!b.path.is_empty()).then(|| tweaks::status(&as_tweak(b))));
        }
        assert!(list.iter().all(|b| list.iter().filter(|x| x.key == b.key).count() == 1));
    }
}
