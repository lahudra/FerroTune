//! Remove preinstalled Store apps and OneDrive.
//!
//! Apps are removed for the current user and from the provisioned image (so new
//! users do not get them). They can be installed again from the Microsoft Store.
//! Xbox Game Bar (`XboxGamingOverlay`) is deliberately not in the list.

use std::process::Command;

use serde::Deserialize;

use crate::sys::l;

#[derive(Clone, Copy, PartialEq)]
pub enum Group {
    /// Ads and third-party apps Microsoft put on the PC.
    Ads = 0,
    /// Microsoft extras almost nobody opens.
    Microsoft = 1,
    /// Might be useful: off by default.
    Maybe = 2,
}

pub struct App {
    /// Package name, `*` allowed at the ends (PowerShell -like).
    pub name: &'static str,
    pub title_ru: &'static str,
    pub title_en: &'static str,
    pub desc_ru: &'static str,
    pub desc_en: &'static str,
    pub group: Group,
}

impl App {
    pub fn default_on(&self) -> bool {
        self.group != Group::Maybe
    }
}

const fn app(name: &'static str, title_ru: &'static str, title_en: &'static str, desc_ru: &'static str, desc_en: &'static str, group: Group) -> App {
    App { name, title_ru, title_en, desc_ru, desc_en, group }
}

use Group::{Ads, Maybe, Microsoft as Ms};

pub const APPS: &[App] = &[
    // Ads and third-party apps that come with Windows
    app("king.com.*", "Игры King (Candy Crush и другие)", "King games (Candy Crush and others)", "Рекламные игры, которые Windows ставит сама.", "Ad games Windows installs by itself.", Ads),
    app("SpotifyAB.SpotifyMusic", "Spotify", "Spotify", "Поставлен Windows как реклама. Если слушаешь музыку в нём, не трогай.", "Installed by Windows as an ad. Keep it if you actually use it.", Ads),
    app("Disney.37853FA22FB8B", "Disney+", "Disney+", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("BytedancePte.Ltd.TikTok", "TikTok", "TikTok", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Instagram*", "Instagram", "Instagram", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Facebook*", "Facebook", "Facebook", "Рекламная установка.", "Promo install.", Ads),
    app("4DF9E0F8.Netflix", "Netflix", "Netflix", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("AmazonVideo.PrimeVideo", "Prime Video", "Prime Video", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("7EE7776C.LinkedInforWindows", "LinkedIn", "LinkedIn", "Рекламная установка.", "Promo install.", Ads),
    app("*Twitter*", "Twitter / X", "Twitter / X", "Рекламная установка.", "Promo install.", Ads),
    app("*PicsArt*", "Picsart", "Picsart", "Рекламный фоторедактор.", "Promo photo editor.", Ads),
    app("*Hulu*", "Hulu", "Hulu", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("Microsoft.MicrosoftOfficeHub", "Microsoft 365 (реклама Office)", "Microsoft 365 (Office ad)", "Не сам Office, а витрина с предложением подписки.", "Not Office itself, a storefront for the subscription.", Ads),
    app("Microsoft.MicrosoftSolitaireCollection", "Solitaire Collection", "Solitaire Collection", "Пасьянсы с рекламой и подпиской.", "Card games with ads and a subscription.", Ads),
    // Microsoft extras
    app("Microsoft.BingNews", "Новости", "News", "Лента новостей MSN.", "MSN news feed.", Ms),
    app("Microsoft.News", "Новости (старые)", "News (old)", "Старая версия ленты MSN.", "Old MSN news app.", Ms),
    app("Microsoft.BingWeather", "Погода", "Weather", "Погода MSN, в браузере то же самое.", "MSN weather, same as in the browser.", Ms),
    app("Microsoft.BingSearch", "Поиск Bing", "Bing Search", "Отдельное приложение поиска Bing.", "Standalone Bing search app.", Ms),
    app("Microsoft.BingSports", "Спорт", "Sports", "Спортивные новости MSN.", "MSN sports news.", Ms),
    app("Microsoft.BingFinance", "Финансы", "Finance", "Котировки MSN.", "MSN stock quotes.", Ms),
    app("Microsoft.BingTranslator", "Переводчик", "Translator", "Переводчик Bing, в браузере то же самое.", "Bing translator, same as in the browser.", Ms),
    app("MicrosoftWindows.Client.WebExperience", "Виджеты", "Widgets", "Панель виджетов с новостями MSN. Держит в фоне свой браузерный движок.", "The widgets board with MSN news. Keeps a browser engine running in the background.", Ms),
    app("Microsoft.Copilot", "Copilot", "Copilot", "Чат-бот Microsoft. Сайт copilot.microsoft.com работает и без него.", "Microsoft's chatbot. copilot.microsoft.com works without it.", Ms),
    app("Microsoft.549981C3F5F10", "Cortana", "Cortana", "Старый голосовой помощник, Microsoft его закрыла.", "Old voice assistant, discontinued by Microsoft.", Ms),
    app("Clipchamp.Clipchamp", "Clipchamp", "Clipchamp", "Видеоредактор Microsoft, полный экспорт по подписке.", "Microsoft's video editor, full export needs a subscription.", Ms),
    app("Microsoft.GetHelp", "Техническая поддержка", "Get Help", "Чат с поддержкой Microsoft.", "Chat with Microsoft support.", Ms),
    app("Microsoft.Getstarted", "Советы", "Tips", "Подсказки по Windows для новичков.", "Windows tips for beginners.", Ms),
    app("Microsoft.WindowsFeedbackHub", "Центр отзывов", "Feedback Hub", "Отправка отзывов в Microsoft.", "Sends feedback to Microsoft.", Ms),
    app("Microsoft.WindowsMaps", "Карты", "Maps", "Карты Microsoft, приложение закрывается.", "Microsoft Maps, being discontinued.", Ms),
    app("Microsoft.ZuneVideo", "Кино и ТВ", "Movies & TV", "Магазин фильмов Microsoft.", "Microsoft's movie store.", Ms),
    app("Microsoft.People", "Люди", "People", "Старая адресная книга.", "Old address book.", Ms),
    app("microsoft.windowscommunicationsapps", "Почта и календарь (старые)", "Mail and Calendar (old)", "Закрытые Microsoft приложения, их заменил новый Outlook.", "Discontinued by Microsoft, replaced by the new Outlook.", Ms),
    app("Microsoft.PowerAutomateDesktop", "Power Automate", "Power Automate", "Автоматизация офисных задач.", "Office task automation.", Ms),
    app("Microsoft.Todos", "Microsoft To Do", "Microsoft To Do", "Список дел.", "To-do list.", Ms),
    app("Microsoft.MicrosoftJournal", "Journal", "Journal", "Рукописные заметки для пера.", "Handwritten notes for a pen.", Ms),
    app("Microsoft.MixedReality.Portal", "Портал смешанной реальности", "Mixed Reality Portal", "Для VR-шлемов Windows Mixed Reality, их больше не выпускают.", "For Windows Mixed Reality headsets, no longer made.", Ms),
    app("Microsoft.Microsoft3DViewer", "3D Viewer", "3D Viewer", "Просмотр 3D-моделей.", "3D model viewer.", Ms),
    app("Microsoft.SkypeApp", "Skype", "Skype", "Skype закрыт в 2025 году.", "Skype shut down in 2025.", Ms),
    app("Microsoft.Windows.DevHome", "Dev Home", "Dev Home", "Панель для программистов, Microsoft её закрыла.", "Developer dashboard, discontinued by Microsoft.", Ms),
    // Might be useful
    app("Microsoft.OutlookForWindows", "Outlook (новый)", "Outlook (new)", "Почта. Убирай, если пользуешься почтой в браузере.", "Mail. Remove if you use mail in the browser.", Maybe),
    app("MSTeams", "Teams", "Teams", "Звонки и чаты. Может понадобиться для учёбы.", "Calls and chats. May be needed for school.", Maybe),
    app("5319275A.WhatsAppDesktop", "WhatsApp", "WhatsApp", "Если пользуешься WhatsApp на ПК, оставь.", "Keep it if you use WhatsApp on the PC.", Maybe),
    app("MicrosoftCorporationII.QuickAssist", "Быстрая помощь", "Quick Assist", "Удалённая помощь: кто-то подключается к твоему ПК, чтобы помочь.", "Remote help: someone connects to your PC to help.", Maybe),
    app("Microsoft.YourPhone", "Связь с телефоном", "Phone Link", "Уведомления и фото с телефона на ПК.", "Phone notifications and photos on the PC.", Maybe),
    app("Microsoft.WindowsAlarms", "Часы и будильник", "Clock", "Будильник, таймер и фокус-сессии.", "Alarms, timer and focus sessions.", Maybe),
    app("Microsoft.MicrosoftStickyNotes", "Записки", "Sticky Notes", "Заметки-стикеры на рабочем столе.", "Sticky notes on the desktop.", Maybe),
    app("Microsoft.WindowsSoundRecorder", "Звукозапись", "Sound Recorder", "Запись голоса с микрофона.", "Records your microphone.", Maybe),
    app("Microsoft.Office.OneNote", "OneNote", "OneNote", "Заметки Microsoft.", "Microsoft's notes.", Maybe),
    app("Microsoft.ZuneMusic", "Медиаплеер", "Media Player", "Стандартный плеер музыки и видео Windows.", "Windows' default music and video player.", Maybe),
    app("Microsoft.Edge.GameAssist", "Edge Game Assist", "Edge Game Assist", "Браузер поверх игры в Game Bar.", "A browser over games in the Game Bar.", Maybe),
    app("Microsoft.GamingApp", "Xbox (приложение, Game Pass)", "Xbox app (Game Pass)", "Нужен для игр из Game Pass. Без Game Pass не нужен.", "Needed for Game Pass games. Not needed without Game Pass.", Maybe),
    app("Microsoft.XboxApp", "Xbox Console Companion", "Xbox Console Companion", "Старое приложение для консоли Xbox.", "Old Xbox console companion.", Maybe),
    app("Microsoft.XboxSpeechToTextOverlay", "Xbox: голос в текст", "Xbox speech-to-text", "Субтитры голосового чата в Game Bar.", "Voice chat captions in the Game Bar.", Maybe),
];

fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new(crate::nvidia::system_tool(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("PowerShell: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if out.status.success() {
        Ok(text)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("PowerShell error").to_string())
    }
}

#[derive(Deserialize)]
struct Pkg {
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "Pfn", default)]
    pfn: Option<String>,
    #[serde(rename = "Dir", default)]
    dir: Option<String>,
}

fn like(pattern: &str, name: &str) -> bool {
    let (p, n) = (pattern.to_lowercase(), name.to_lowercase());
    match (p.strip_prefix('*'), p.ends_with('*')) {
        (Some(rest), true) => n.contains(rest.trim_end_matches('*')),
        (Some(rest), false) => n.ends_with(rest),
        (None, true) => n.starts_with(p.trim_end_matches('*')),
        (None, false) => n == p,
    }
}

fn dir_size(p: &std::path::Path) -> u64 {
    let Ok(rd) = std::fs::read_dir(p) else { return 0 };
    rd.flatten()
        .map(|e| match e.file_type() {
            Ok(t) if t.is_dir() && !t.is_symlink() => dir_size(&e.path()),
            Ok(t) if t.is_file() => e.metadata().map(|m| m.len()).unwrap_or(0),
            _ => 0,
        })
        .sum()
}

/// One entry of [`APPS`] found on this PC.
pub struct Found {
    pub idx: usize,
    /// Package family name, for the Store link.
    pub pfn: Option<String>,
    pub bytes: u64,
}

/// Which entries of [`APPS`] are present (for this user or provisioned), with their size on disk.
pub fn installed() -> Result<Vec<Found>, String> {
    let json = powershell(
        "$a = @(Get-AppxPackage | Select-Object Name, @{n='Pfn';e={$_.PackageFamilyName}}, @{n='Dir';e={$_.InstallLocation}}); try { $a += @(Get-AppxProvisionedPackage -Online -ErrorAction Stop | Select-Object @{n='Name';e={$_.DisplayName}}) } catch {}; ConvertTo-Json -Compress -InputObject $a",
    )?;
    let pkgs: Vec<Pkg> = serde_json::from_str(json.trim()).map_err(|e| format!("Appx list: {e}"))?;
    Ok(APPS
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| {
            let hits: Vec<&Pkg> = pkgs.iter().filter(|p| like(a.name, &p.name)).collect();
            if hits.is_empty() {
                return None;
            }
            let mut dirs: Vec<&str> = hits.iter().filter_map(|p| p.dir.as_deref()).collect();
            dirs.sort();
            dirs.dedup();
            let bytes = dirs.iter().map(|d| dir_size(std::path::Path::new(d))).sum();
            Some(Found { idx, pfn: hits.iter().find_map(|p| p.pfn.clone()), bytes })
        })
        .collect())
}

// What FerroTune removed, to offer a way back: value name = package pattern, data = family name.
const REMOVED: &str = r"SOFTWARE\FerroTune\RemovedApps";

pub fn remember_removed(a: &App, pfn: &str) {
    let _ = crate::reg::write(crate::reg::Hive::Hklm, REMOVED, a.name, Some(&crate::reg::Value::Sz(pfn.to_string())));
}

/// Apps FerroTune removed that are still gone: (index, family name).
pub fn removed(present: &[Found]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, a) in APPS.iter().enumerate() {
        let Some(crate::reg::Value::Sz(pfn)) = crate::reg::read(crate::reg::Hive::Hklm, REMOVED, a.name) else { continue };
        if present.iter().any(|f| f.idx == i) {
            // Installed again: forget it.
            let _ = crate::reg::write(crate::reg::Hive::Hklm, REMOVED, a.name, None);
        } else if !pfn.is_empty() {
            out.push((i, pfn));
        }
    }
    out
}

/// Open the app's Microsoft Store page to install it again.
pub fn open_store(pfn: &str) -> Result<(), String> {
    if !pfn.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err("bad package name".into());
    }
    crate::sys::open_url(&format!("ms-windows-store://pdp/?PFN={pfn}"));
    Ok(())
}

/// Remove one app (current user + provisioned image).
pub fn remove(a: &App) -> Result<(), String> {
    let n = a.name.replace('\'', "");
    powershell(&format!(
        "$ErrorActionPreference='Continue'; Get-AppxPackage -Name '{n}' | Remove-AppxPackage; \
         Get-AppxProvisionedPackage -Online | Where-Object {{ $_.DisplayName -like '{n}' }} | Remove-AppxProvisionedPackage -Online | Out-Null; \
         if (Get-AppxPackage -Name '{n}') {{ exit 1 }}"
    ))
    .map(|_| ())
    .map_err(|e| format!("{}: {e}", l(a.title_ru, a.title_en)))
}

// ───────────────────────────── OneDrive ─────────────────────────────

const ONEDRIVE_UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\OneDriveSetup.exe";

fn onedrive_uninstall_cmd() -> Option<String> {
    use crate::reg::{read_string, Hive};
    read_string(Hive::Hkcu, ONEDRIVE_UNINSTALL, "UninstallString")
        .or_else(|| read_string(Hive::Hklm, ONEDRIVE_UNINSTALL, "UninstallString"))
        .or_else(|| read_string(Hive::Hklm, &ONEDRIVE_UNINSTALL.replace(r"Software\", r"SOFTWARE\WOW6432Node\"), "UninstallString"))
}

pub fn onedrive_installed() -> bool {
    onedrive_uninstall_cmd().is_some()
}

/// Uninstall OneDrive with its own uninstaller. Files already on this PC stay where they are.
pub fn remove_onedrive() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let cmd = onedrive_uninstall_cmd().ok_or(l("OneDrive не найден", "OneDrive not found"))?;
    let _ = Command::new(crate::nvidia::system_tool("taskkill.exe")).args(["/F", "/IM", "OneDrive.exe"]).creation_flags(0x0800_0000).output();
    // "C:\...\OneDriveSetup.exe"  /uninstall [/allusers]
    let (exe, args) = match cmd.strip_prefix('"').and_then(|r| r.split_once('"')) {
        Some((exe, rest)) => (exe.to_string(), rest.trim().to_string()),
        None => match cmd.split_once(' ') {
            Some((e, r)) => (e.to_string(), r.to_string()),
            None => (cmd.clone(), String::new()),
        },
    };
    let exe = std::path::PathBuf::from(exe);
    crate::trust::require_signer(&exe, "Microsoft Corporation")?;
    let mut c = Command::new(&exe);
    c.args(args.split_whitespace());
    if !args.to_lowercase().contains("/uninstall") {
        c.arg("/uninstall");
    }
    c.arg("/silent");
    let st = c.status().map_err(|e| e.to_string())?;
    if st.success() || !onedrive_installed() {
        Ok(())
    } else {
        Err(format!("OneDrive: {st}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_patterns() {
        assert!(like("*CandyCrush*", "king.com.CandyCrushSaga"));
        assert!(like("Microsoft.BingNews", "microsoft.bingnews"));
        assert!(!like("Microsoft.Bing", "Microsoft.BingNews"));
    }

    #[test]
    fn catalog_sane() {
        for (i, a) in APPS.iter().enumerate() {
            assert!(!a.desc_ru.is_empty() && !a.desc_en.is_empty(), "{}", a.name);
            assert!(APPS.iter().skip(i + 1).all(|b| !like(a.name, b.name) && !like(b.name, a.name)), "overlap {}", a.name);
            assert!(!a.name.to_lowercase().contains("xboxgamingoverlay") && !a.name.to_lowercase().contains("family"));
        }
    }

    #[test]
    fn listing_runs() {
        // Provisioned list needs admin: without it only the user's packages are listed.
        assert!(installed().is_ok());
        let _ = onedrive_installed();
    }
}
