//! Remove preinstalled Store apps and OneDrive.
//!
//! Apps are removed for the current user and from the provisioned image (so new
//! users do not get them). Recovery depends on package availability.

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

// Alternate Store identities count as the main app for usage detection and restore.
const ALIASES: &[(&str, &str)] = &[
    ("Microsoft.PCManager", "Microsoft.MicrosoftPCManager"),
    ("Disney.37853FA22FB8B", "Disney.37853FC22B2CE"),
    ("7EE7776C.LinkedInforWindows", "LinkedInforWindows"),
];

fn main_names(name: &str) -> impl Iterator<Item = &str> {
    std::iter::once(name).chain(ALIASES.iter().filter_map(move |&(main, alt)| (name == main).then_some(alt)))
}

/// Packages that belong to an entry of [`APPS`] and go together with it. Removing only the main
/// package leaves these behind (WidgetService keeps running without the Widgets app).
const COMPANIONS: &[(&str, &[&str])] = &[
    ("MicrosoftWindows.Client.WebExperience", &["Microsoft.WidgetsPlatformRuntime", "Microsoft.StartExperiencesApp"]),
    ("Microsoft.Copilot", &["Microsoft.Windows.Ai.Copilot.Provider"]),
    ("Microsoft.YourPhone", &["MicrosoftWindows.CrossDevice"]),
];

fn companions(name: &str) -> &'static [&'static str] {
    COMPANIONS.iter().find(|(n, _)| *n == name).map(|(_, c)| *c).unwrap_or(&[])
}

pub const APPS: &[App] = &[
    // Ads and third-party apps that come with Windows
    app("king.com.*", "Игры King (Candy Crush и другие)", "King games (Candy Crush and others)", "Рекламные игры, которые Windows ставит сама.", "Ad games Windows installs by itself.", Ads),
    app("SpotifyAB.SpotifyMusic", "Spotify", "Spotify", "Поставлен Windows как реклама. Если слушаешь музыку в нём, не трогай.", "Installed by Windows as an ad. Keep it if you actually use it.", Ads),
    app("AD2F1837.HPJumpStarts", "HP JumpStarts", "HP JumpStarts", "Знакомство с ПК HP и предложения партнёров.", "HP onboarding and partner offers.", Ads),
    app("AD2F1837.HPWelcome", "HP Welcome", "HP Welcome", "Приветственное приложение HP.", "HP welcome app.", Ads),
    app("AD2F1837.HPRegistration", "Регистрация HP", "HP Registration", "Регистрация устройства в HP.", "HP product registration.", Ads),
    app("Disney.37853FA22FB8B", "Disney+", "Disney+", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("BytedancePte.Ltd.TikTok", "TikTok", "TikTok", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Instagram*", "Instagram", "Instagram", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Facebook*", "Facebook", "Facebook", "Рекламная установка.", "Promo install.", Ads),
    app("4DF9E0F8.Netflix", "Netflix", "Netflix", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("AmazonVideo.PrimeVideo", "Prime Video", "Prime Video", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("7EE7776C.LinkedInforWindows", "LinkedIn", "LinkedIn", "Рекламная установка.", "Promo install.", Ads),
    app("*Twitter*", "Twitter / X", "Twitter / X", "Рекламная установка.", "Promo install.", Ads),
    app("*PicsArt*", "Picsart", "Picsart", "Рекламный фоторедактор.", "Promo photo editor.", Ads),
    app("AdobeSystemsIncorporated.AdobeCreativeCloudExpress", "Adobe Express", "Adobe Express", "Рекламная установка графического редактора. На Photoshop и другие программы Adobe не влияет.", "Promo install of a graphics editor. Photoshop and other Adobe programs are not affected.", Ads),
    app("AdobeSystemsIncorporated.AdobePhotoshopExpress", "Photoshop Express", "Photoshop Express", "Рекламная установка простого фоторедактора. Настоящий Photoshop не трогается.", "Promo install of a simple photo editor. The real Photoshop is not touched.", Ads),
    app("Amazon.com.Amazon", "Amazon", "Amazon", "Рекламная заглушка магазина.", "Promo stub of the store.", Ads),
    app("*Duolingo*", "Duolingo", "Duolingo", "Рекламная установка. Если учишь в нём язык, не трогай.", "Promo install. Keep it if you learn a language with it.", Ads),
    app("*Hulu*", "Hulu", "Hulu", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("Microsoft.MicrosoftOfficeHub", "Microsoft 365 Copilot (бывший Office)", "Microsoft 365 Copilot (formerly Office)", "Не сам Office, а витрина подписки с чат-ботом Copilot. Word и Excel остаются.", "Not Office itself, a subscription storefront with the Copilot chatbot. Word and Excel stay.", Ads),
    app("Microsoft.MicrosoftSolitaireCollection", "Solitaire Collection", "Solitaire Collection", "Пасьянсы с рекламой и подпиской.", "Card games with ads and a subscription.", Ads),
    // Microsoft extras
    app("Microsoft.BingNews", "Новости", "News", "Лента новостей MSN.", "MSN news feed.", Ms),
    app("Microsoft.News", "Новости (старые)", "News (old)", "Старая версия ленты MSN.", "Old MSN news app.", Ms),
    app("Microsoft.BingFoodAndDrink", "Еда и напитки MSN", "MSN Food & Drink", "Старое приложение MSN с рецептами.", "Legacy MSN recipe app.", Ms),
    app("Microsoft.BingHealthAndFitness", "Здоровье и фитнес MSN", "MSN Health & Fitness", "Старое приложение MSN для тренировок и питания.", "Legacy MSN fitness and nutrition app.", Ms),
    app("Microsoft.BingTravel", "Путешествия MSN", "MSN Travel", "Старый путеводитель MSN.", "Legacy MSN travel guide.", Ms),
    app("Microsoft.BingWeather", "Погода", "Weather", "Погода MSN, в браузере то же самое.", "MSN weather, same as in the browser.", Ms),
    app("Microsoft.BingSearch", "Поиск Bing", "Bing Search", "Отдельное приложение поиска Bing.", "Standalone Bing search app.", Ms),
    app("Microsoft.BingSports", "Спорт", "Sports", "Спортивные новости MSN.", "MSN sports news.", Ms),
    app("Microsoft.BingFinance", "Финансы", "Finance", "Котировки MSN.", "MSN stock quotes.", Ms),
    app("Microsoft.BingTranslator", "Переводчик", "Translator", "Переводчик Bing, в браузере то же самое.", "Bing translator, same as in the browser.", Ms),
    app("MicrosoftWindows.Client.WebExperience", "Виджеты", "Widgets", "Панель виджетов с новостями MSN вместе с её фоновой службой и лентой. Держит в фоне свой браузерный движок.", "The widgets board with MSN news, its background service and feed. Keeps a browser engine running in the background.", Ms),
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
    app("Microsoft.Print3D", "Print 3D", "Print 3D", "Печать на 3D-принтере, Microsoft её закрыла.", "3D printing, discontinued by Microsoft.", Ms),
    app("Microsoft.OneConnect", "Мобильные тарифы", "Mobile Plans", "Продажа тарифов для ноутбуков с SIM-картой.", "Sells data plans for laptops with a SIM card.", Ms),
    app("Microsoft.Messaging", "Сообщения", "Messaging", "Старое приложение для SMS, больше не работает.", "Old SMS app, no longer works.", Ms),
    app("Microsoft.SkypeApp", "Skype", "Skype", "Skype закрыт в 2025 году.", "Skype shut down in 2025.", Ms),
    app("Microsoft.Windows.DevHome", "Dev Home", "Dev Home", "Панель для программистов, Microsoft её закрыла.", "Developer dashboard, discontinued by Microsoft.", Ms),
    // Might be useful
    app("Microsoft.OutlookForWindows", "Outlook (новый)", "Outlook (new)", "Почта. Убирай, если пользуешься почтой в браузере.", "Mail. Remove if you use mail in the browser.", Maybe),
    app("MSTeams", "Teams", "Teams", "Звонки и чаты. Может понадобиться для учёбы.", "Calls and chats. May be needed for school.", Maybe),
    app("MicrosoftTeams", "Teams (старый чат Windows 11)", "Teams (old Windows 11 chat)", "Личный чат, который был значком на панели задач. Его заменил новый Teams.", "The personal chat from the taskbar icon, replaced by the new Teams.", Maybe),
    app("Microsoft.MSPaint", "Paint 3D", "Paint 3D", "Не обычный Paint, а его 3D-версия, Microsoft её закрыла.", "Not the normal Paint but its 3D version, discontinued by Microsoft.", Maybe),
    app("5319275A.WhatsAppDesktop", "WhatsApp", "WhatsApp", "Если пользуешься WhatsApp на ПК, оставь.", "Keep it if you use WhatsApp on the PC.", Maybe),
    app("MicrosoftCorporationII.QuickAssist", "Быстрая помощь", "Quick Assist", "Удалённая помощь: кто-то подключается к твоему ПК, чтобы помочь.", "Remote help: someone connects to your PC to help.", Maybe),
    app("Microsoft.YourPhone", "Связь с телефоном", "Phone Link", "Уведомления и фото с телефона на ПК. Убирается вместе с фоновой частью (Cross Device).", "Phone notifications and photos on the PC. Goes together with its background part (Cross Device).", Maybe),
    app("Microsoft.WindowsAlarms", "Часы и будильник", "Clock", "Будильник, таймер и фокус-сессии.", "Alarms, timer and focus sessions.", Maybe),
    app("Microsoft.MicrosoftStickyNotes", "Записки", "Sticky Notes", "Заметки-стикеры на рабочем столе.", "Sticky notes on the desktop.", Maybe),
    app("Microsoft.WindowsSoundRecorder", "Звукозапись", "Sound Recorder", "Запись голоса с микрофона.", "Records your microphone.", Maybe),
    app("Microsoft.Office.OneNote", "OneNote", "OneNote", "Заметки Microsoft.", "Microsoft's notes.", Maybe),
    app("Microsoft.ZuneMusic", "Медиаплеер", "Media Player", "Стандартный плеер музыки и видео Windows.", "Windows' default music and video player.", Maybe),
    app("Microsoft.Edge.GameAssist", "Edge Game Assist", "Edge Game Assist", "Браузер поверх игры в Game Bar.", "A browser over games in the Game Bar.", Maybe),
    app("Microsoft.GamingServices", "Игровые службы Xbox", "Xbox Gaming Services", "После удаления некоторые игры Xbox и Game Pass могут перестать запускаться.", "Some Xbox and Game Pass games may stop launching after removal.", Maybe),
    app("Microsoft.PCManager", "Microsoft PC Manager", "Microsoft PC Manager", "Очистка и обслуживание ПК от Microsoft.", "Microsoft PC cleanup and maintenance tools.", Maybe),
    app("Microsoft.M365Companions", "Помощники Microsoft 365", "Microsoft 365 Companions", "Быстрый доступ к контактам, файлам и календарю Microsoft 365.", "Quick access to Microsoft 365 people, files and calendar.", Maybe),
    app("Microsoft.Windows.AIHub", "Центр ИИ Windows", "Windows AI Hub", "Компонент ИИ Windows. Удаление может повлиять на функции ИИ.", "Windows AI component. Removal may affect AI features.", Maybe),
    app("Microsoft.WindowsCamera", "Камера", "Camera", "Без приложения «Камера» для съёмки потребуется другое приложение.", "Use another app to capture video.", Maybe),
    app("Microsoft.WindowsCalculator", "Калькулятор", "Calculator", "Пропадут калькулятор и конвертеры Windows.", "Removes the calculator and unit converters.", Maybe),
    app("Microsoft.WindowsTerminal", "Терминал Windows", "Windows Terminal", "Проверь другой терминал для PowerShell и CMD перед удалением.", "Check your alternative console host before removal.", Maybe),
    app("Microsoft.Paint", "Paint", "Paint", "Потребуется другой редактор изображений.", "Choose another image editor.", Maybe),
    app("Microsoft.Windows.Photos", "Фотографии", "Microsoft Photos", "Заранее выбери другой просмотрщик фотографий.", "Choose another photo viewer first.", Maybe),
    app("Microsoft.ScreenSketch", "Ножницы", "Snipping Tool", "Может перестать работать Win+Shift+S и запись экрана.", "Win+Shift+S and screen recording may stop working.", Maybe),
    app("Microsoft.WindowsNotepad", "Блокнот", "Notepad", "Понадобится другой редактор текстовых файлов.", "Choose another text editor.", Maybe),
    app("Microsoft.WindowsStore", "Microsoft Store", "Microsoft Store", "Без магазина могут перестать работать обновление и возврат приложений. Восстановление может потребовать ремонта Windows.", "Store updates and app recovery may stop working. Windows repair may be required.", Maybe),
    app("Microsoft.XboxGamingOverlay", "Xbox Game Bar", "Xbox Game Bar", "Отключит Win+G, игровые виджеты и запись клипов.", "Removes Win+G, gaming widgets and clips.", Maybe),
    app("Microsoft.Xbox.TCUI", "Xbox TCUI", "Xbox TCUI", "Игры могут потерять диалоги приглашений и выбора учётной записи.", "Games may lose invite and account selection dialogs.", Maybe),
    app("Microsoft.XboxIdentityProvider", "Поставщик удостоверений Xbox", "Xbox Identity Provider", "Вход в Xbox и игры с авторизацией Xbox может перестать работать.", "Xbox sign-in and games requiring it may stop working.", Maybe),
    app("Microsoft.GamingApp", "Xbox (приложение, Game Pass)", "Xbox app (Game Pass)", "Нужен для игр из Game Pass. Без Game Pass не нужен.", "Needed for Game Pass games. Not needed without Game Pass.", Maybe),
    app("Microsoft.XboxApp", "Xbox Console Companion", "Xbox Console Companion", "Старое приложение для консоли Xbox.", "Old Xbox console companion.", Maybe),
    app("Microsoft.XboxSpeechToTextOverlay", "Xbox: голос в текст", "Xbox speech-to-text", "Субтитры голосового чата в Game Bar.", "Voice chat captions in the Game Bar.", Maybe),
];

pub(crate) fn powershell(script: &str) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    let out = Command::new(crate::nvidia::system_tool(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(0x0800_0000)
        .output()
        .map_err(|e| format!("PowerShell: {e}"))?;
    let text = crate::sys::console_text(&out.stdout);
    if out.status.success() {
        Ok(text)
    } else {
        Err(crate::sys::console_text(&out.stderr).lines().find(|l| !l.trim().is_empty()).unwrap_or("PowerShell error").to_string())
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

/// Data an app keeps for this user: more than a fresh install leaves means it is being used.
fn looks_used(pfn: &str) -> bool {
    const FRESH: u64 = 20 * 1024 * 1024;
    let dir = std::path::PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_default()).join("Packages").join(pfn);
    dir_size(&dir.join("LocalState")) + dir_size(&dir.join("LocalCache")) > FRESH
}

/// One entry of [`APPS`] found on this PC.
pub struct Found {
    pub idx: usize,
    /// Package family name of the main package, for the Store link.
    pub pfn: Option<String>,
    /// The app itself is here, not just its companion packages.
    pub main: bool,
    /// An ad app the user seems to use after all (Spotify, TikTok…): not ticked by default.
    pub used: bool,
    pub bytes: u64,
}

/// Which entries of [`APPS`] are present (for this user or provisioned), with their size on disk.
#[cfg(test)]
pub fn installed() -> Result<Vec<Found>, String> {
    inventory().map(|(rows,_)|rows)
}

pub fn inventory() -> Result<(Vec<Found>, String), String> {
    let json = powershell(
        r#"
        $ErrorActionPreference='Stop'
        $names=@('Microsoft.GamingApp','Microsoft.XboxGamingOverlay','Microsoft.Xbox.TCUI','Microsoft.XboxIdentityProvider')
        $user=@(Get-AppxPackage | Where-Object { -not $_.NonRemovable -and -not $_.IsFramework -and -not $_.IsResourcePackage } | Select-Object Name, @{n='Pfn';e={$_.PackageFamilyName}}, @{n='Dir';e={$_.InstallLocation}})
        $image=@()
        $other=$null
        $count=$null
        try {
            $image=@(Get-AppxProvisionedPackage -Online | Select-Object @{n='Name';e={$_.DisplayName}})
            $count=@($image|Where-Object Name -in $names).Count
        } catch {}
        try {
            $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            $other=@(Get-AppxPackage -AllUsers | Where-Object Name -in $names | Where-Object {
                @($_.PackageUserInformation | Where-Object { $_.InstallState -eq 'Installed' -and $_.UserSecurityId.ToString() -ne $sid }).Count -gt 0
            } | Select-Object -ExpandProperty Name -Unique).Count
        } catch {}
        ConvertTo-Json -Depth 4 -Compress -InputObject @{packages=@($user+$image);current=@($user|Where-Object Name -in $names).Count;other=$other;image=$count}
        "#,
    )?;
    #[derive(Deserialize)]
    struct Inventory { packages:Vec<Pkg>, current:u32, other:Option<u32>, image:Option<u32> }
    let data: Inventory = serde_json::from_str(json.trim()).map_err(|e| format!("Appx list: {e}"))?;
    let count=|n:Option<u32>| n.map(|v|v.to_string()).unwrap_or_else(||"?".into());
    let info=format!("Xbox · {} {} · {} {} · {} {}",l("профиль","current"),data.current,
        l("другие","others"),count(data.other),l("новые","new"),count(data.image));
    Ok((identify(&data.packages),info))
}

fn identify(pkgs: &[Pkg]) -> Vec<Found> {
    APPS
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| {
            let extra = companions(a.name);
            let primary = |p: &Pkg| main_names(a.name).any(|n| like(n, &p.name));
            let hits: Vec<&Pkg> = pkgs.iter().filter(|p| primary(p) || extra.iter().any(|e| like(e, &p.name))).collect();
            if hits.is_empty() {
                return None;
            }
            let mut dirs: Vec<&str> = hits.iter().filter_map(|p| p.dir.as_deref()).collect();
            dirs.sort();
            dirs.dedup();
            let bytes = dirs.iter().map(|d| dir_size(std::path::Path::new(d))).sum();
            let main = hits.iter().any(|p| primary(p));
            let pfn = hits.iter().filter(|p| primary(p)).find_map(|p| p.pfn.clone());
            let used = a.group == Ads && hits.iter().filter(|p| primary(p)).filter_map(|p| p.pfn.as_deref()).any(looks_used);
            Some(Found { idx, pfn, main, used, bytes })
        })
        .collect()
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
        if let Some(f) = present.iter().find(|f| f.idx == i) {
            // Installed again: forget it. Only leftovers: keep the note, they are still to be removed.
            if f.main {
                let _ = crate::reg::write(crate::reg::Hive::Hklm, REMOVED, a.name, None);
            }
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
    if pfn.starts_with("Microsoft.WindowsStore_") {
        powershell(r#"$ErrorActionPreference='Stop'
            $pkg=Get-AppxPackage -AllUsers -Name Microsoft.WindowsStore | Where-Object InstallLocation | Select-Object -First 1
            if (!$pkg) {throw 'Store payload missing. Windows repair required.'}
            Add-AppxPackage -Register (Join-Path $pkg.InstallLocation AppxManifest.xml) -DisableDevelopmentMode"#)?;
        return Ok(());
    }
    crate::sys::open_url(&format!("ms-windows-store://pdp/?PFN={pfn}"));
    Ok(())
}

/// Remove one app with its companion packages (current user + provisioned image).
pub fn remove(a: &App) -> Result<String, String> {
    if crate::sys::other_account() {return Err("Different profile".into())}
    powershell(&removal_script(a)).map_err(|e| format!("{}: {e}", l(a.title_ru, a.title_en)))
}

fn removal_script(a: &App) -> String {
    let names = main_names(a.name).chain(companions(a.name).iter().copied()).map(|n| format!("'{}'", n.replace('\'', ""))).collect::<Vec<_>>().join(",");
    format!(r#"
        $ErrorActionPreference = 'Stop'
        $names = @({names})
        $errors = @()
        try {{
            $provisioned = @(Get-AppxProvisionedPackage -Online)
            if ($names -contains 'Microsoft.WindowsStore' -and $names.Count -gt 1) {{ throw 'Store must be selected separately' }}
            $targets = @(foreach ($n in $names) {{ Get-AppxPackage -Name $n }})
            $before = @($targets.PackageFullName)
            $image = @(foreach ($n in $names) {{ $provisioned | Where-Object DisplayName -like $n }})
            $blocked = @($targets | Where-Object {{ $_.NonRemovable -or $_.IsFramework -or $_.IsResourcePackage }})
            if ($blocked) {{throw ('Protected: ' + ($blocked.Name -join ', '))}}
            $consumers = @(Get-AppxPackage | Where-Object {{ $_.PackageFullName -notin $before -and @($_.Dependencies | Where-Object {{ $_.PackageFullName -in $before }}).Count -gt 0 }})
            if ($consumers) {{throw ('Dependencies: ' + ($consumers.Name -join ', '))}}
            $log = 'HKLM:\SOFTWARE\FerroTune\AppRemoval'
            if (!(Test-Path $log)) {{ New-Item -Path $log | Out-Null }}
            New-ItemProperty -Path $log -Name ([guid]::NewGuid().ToString()) -PropertyType String -Value (@{{time=[DateTime]::UtcNow;targets=$names;user=$before;image=@($image.PackageName)}}|ConvertTo-Json -Compress) | Out-Null
            foreach ($pkg in $image) {{
                try {{ Remove-AppxProvisionedPackage -Online -PackageName $pkg.PackageName | Out-Null }}
                catch {{ $errors += "$($pkg.DisplayName) (provisioned): $_" }}
            }}
            foreach ($pkg in $targets) {{
                try {{ Remove-AppxPackage -Package $pkg.PackageFullName | Out-Null }}
                catch {{ $errors += "$($pkg.Name) (user): $_" }}
            }}
            $remaining = @(Get-AppxProvisionedPackage -Online)
            foreach ($n in $names) {{
                foreach ($pkg in @(Get-AppxPackage -Name $n)) {{ $errors += "$($pkg.Name) (user)" }}
                foreach ($pkg in $remaining) {{
                    if ($pkg.DisplayName -like $n) {{ $errors += "$($pkg.DisplayName) (provisioned)" }}
                }}
            }}
        }} catch {{ $errors += "Appx: $_" }}
        if ($errors) {{ [Console]::Error.WriteLine($errors -join ' | '); exit 1 }}
        [Console]::OutputEncoding=[Text.Encoding]::UTF8
        foreach ($family in @($targets.PackageFamilyName | Sort-Object -Unique)) {{
            if (!$family) {{continue}}
            $dir = Join-Path $env:LOCALAPPDATA ("Packages\" + $family)
            try {{ if (Test-Path -LiteralPath $dir) {{ Write-Output "AppData: $dir" }} }}
            catch {{ Write-Output "AppData: ? $family" }}
        }}
        try {{
            $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            foreach ($n in $names) {{
                foreach ($pkg in @(Get-AppxPackage -AllUsers -Name $n)) {{
                    if (@($pkg.PackageUserInformation | Where-Object {{ $_.InstallState -eq 'Installed' -and $_.UserSecurityId.ToString() -ne $sid }}).Count) {{
                        Write-Output "Other users: $($pkg.Name)"
                    }}
                }}
            }}
        }} catch {{ Write-Output 'Other users: ?' }}
        exit 0
    "#)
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
    let (exe,args) = crate::autoruns::split_command(&cmd).ok_or("OneDrive: invalid command")?;
    crate::trust::require_signer(&exe, "Microsoft Corporation")?;
    let _ = Command::new(crate::nvidia::system_tool("taskkill.exe")).args(["/F", "/IM", "OneDrive.exe"]).creation_flags(0x0800_0000).output();
    let mut c = Command::new(&exe);
    c.args(args.split_whitespace());
    if !args.to_lowercase().contains("/uninstall") {
        c.arg("/uninstall");
    }
    c.arg("/silent");
    let st = c.status().map_err(|e| e.to_string())?;
    if st.success() && !onedrive_installed() {
        Ok(())
    } else {
        Err(format!("OneDrive: {st} · {}", l("Проверь регистрацию после перезагрузки", "Check registration after reboot")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn simulated_removal_checks_user_image_and_leftovers() {
        let a = APPS.iter().find(|a| a.name == "Microsoft.PCManager").unwrap();
        let script = removal_script(a)
            .replace("Remove-AppxProvisionedPackage", "MockImageRemoval")
            .replace("Remove-AppxPackage", "MockUserRemoval")
            .replace("Get-AppxProvisionedPackage", "MockImage")
            .replace("Get-AppxPackage", "MockUser")
            .replace("New-ItemProperty", "MockLog")
            .replace("Test-Path", "MockExists")
            .replace("New-Item", "MockLog");
        assert!(!script.contains("Remove-") && !script.contains("New-Item"));
        let mocks = r#"
            $pkgFixture = [pscustomobject]@{Name='Microsoft.MicrosoftPCManager';DisplayName='Microsoft.MicrosoftPCManager';PackageFullName='Test';PackageName='Test';PackageFamilyName='SimulatedFamily'}
            function MockExists { $true }
            function MockLog {}
            function MockImage { if (!$script:imageGone) { $pkgFixture } }
            function MockUser([string]$Name,[switch]$AllUsers) { if (!$script:userGone -and (!$Name -or $Name -eq $pkgFixture.Name)) { $pkgFixture } }
            function MockUserRemoval { $script:userGone=$true }
            function MockImageRemoval { $script:imageGone=$true }
        "#;
        let test = format!("{mocks}\n{script}");
        assert!(powershell(&test).unwrap().contains("SimulatedFamily"));
        for (flag, scope) in [("imageGone","provisioned"),("userGone","user")] {
            assert!(powershell(&test.replace(&format!("{flag}=$true"), &format!("{flag}=$false"))).unwrap_err().contains(scope));
        }
    }

    #[test]
    fn like_patterns() {
        assert!(like("*CandyCrush*", "king.com.CandyCrushSaga"));
        assert!(like("Microsoft.BingNews", "microsoft.bingnews"));
        assert!(!like("Microsoft.Bing", "Microsoft.BingNews"));
    }

    #[test]
    fn optional_packages_only_appear_when_found() {
        let mut packages = vec![Pkg { name: "Microsoft.MinecraftUWP".into(), pfn: None, dir: None }];
        assert!(identify(&packages).is_empty());
        for name in ["Microsoft.BingFoodAndDrink", "Microsoft.BingHealthAndFitness", "Microsoft.BingTravel", "Microsoft.GamingServices"] {
            packages.truncate(1);
            packages.push(Pkg { name: name.into(), pfn: Some("test".into()), dir: None });
            let found = identify(&packages);
            assert_eq!(found.len(), 1);
            let app = &APPS[found[0].idx];
            assert_eq!(app.name, name);
            assert_eq!(app.default_on(), name != "Microsoft.GamingServices");
        }
    }

    #[test]
    fn store_variants_share_one_row_and_restore_identity() {
        assert!(identify(&[]).is_empty());
        for &(main, alt) in ALIASES {
            for ids in [vec![main], vec![alt], vec![main, alt]] {
                let pkgs: Vec<_> = ids.iter().map(|id| Pkg {
                    name: id.to_string(), pfn: Some(id.to_string()), dir: None,
                }).collect();
                let rows = identify(&pkgs);
                assert_eq!(rows.len(), 1);
                assert_eq!(APPS[rows[0].idx].name, main);
                assert!(rows[0].main);
                assert_eq!(rows[0].pfn.as_deref(), Some(ids[0]));
            }
        }
        for id in ["AD2F1837.HPJumpStarts", "AD2F1837.HPWelcome", "AD2F1837.HPRegistration", "Microsoft.M365Companions", "Microsoft.Windows.AIHub"] {
            let rows = identify(&[Pkg { name: id.into(), pfn: None, dir: None }]);
            assert_eq!(rows.len(), 1);
            assert_eq!(APPS[rows[0].idx].name, id);
        }
    }

    #[test]
    fn sensitive_apps_are_independent_opt_ins() {
        for suffix in ["WindowsCamera","WindowsCalculator","WindowsTerminal","Paint","Windows.Photos","ScreenSketch",
                       "WindowsNotepad","WindowsStore","XboxGamingOverlay","Xbox.TCUI","XboxIdentityProvider"] {
            let name=format!("Microsoft.{suffix}");
            let rows=identify(&[Pkg{name:name.clone(),pfn:None,dir:None}]);
            assert_eq!(rows.len(),1);
            let app=&APPS[rows[0].idx];
            assert_eq!(app.name,name);
            assert!(!app.default_on());
            assert!(companions(app.name).is_empty());
        }
    }

    #[test]
    fn catalog_sane() {
        for (i, a) in APPS.iter().enumerate() {
            assert!(!a.desc_ru.is_empty() && !a.desc_en.is_empty(), "{}", a.name);
            assert!(APPS.iter().skip(i + 1).all(|b| !like(a.name, b.name) && !like(b.name, a.name)), "overlap {}", a.name);
            assert!(!a.name.to_lowercase().contains("family"));
        }
    }

    #[test]
    fn companions_sane() {
        for (main, extra) in COMPANIONS {
            assert!(APPS.iter().any(|a| a.name == *main), "{main} is not in APPS");
            for e in *extra {
                assert!(!e.contains('*') && APPS.iter().all(|a| !like(a.name, e)), "{e} is listed twice");
            }
        }
    }

    #[test]
    fn listing_runs() {
        // Provisioned list needs admin: without it only the user's packages are listed.
        assert!(installed().is_ok());
        let _ = onedrive_installed();
    }
}
