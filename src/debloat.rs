//! Remove preinstalled Store apps and OneDrive.
//!
//! Apps are removed for the current user and from the provisioned image (so new
//! users do not get them). Recovery depends on package availability.

use std::process::Command;

use serde::Deserialize;

use crate::{sys::l, uninstall::residue};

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
    /// Exact package identity. Alternate names are listed explicitly.
    pub name: &'static str,
    pub title_ru: &'static str,
    pub title_en: &'static str,
    pub desc_ru: &'static str,
    pub desc_en: &'static str,
    pub group: Group,
}

impl App {
    pub fn default_on(&self) -> bool {
        self.group == Group::Microsoft
    }
}

const fn app(name: &'static str, title_ru: &'static str, title_en: &'static str, desc_ru: &'static str, desc_en: &'static str, group: Group) -> App {
    App { name, title_ru, title_en, desc_ru, desc_en, group }
}

use Group::{Ads, Maybe, Microsoft as Ms};

// Alternate Store identities count as the main app for usage detection and restore.
const ALIASES: &[(&str, &str)] = &[
    ("Facebook.Instagram", "Facebook.InstagramBeta"),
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
    app("Microsoft.MinecraftUWP", "Minecraft для Windows", "Minecraft for Windows", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("king.com.CandyCrushSaga", "Candy Crush Saga", "Candy Crush Saga", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("king.com.CandyCrushSodaSaga", "Candy Crush Soda Saga", "Candy Crush Soda Saga", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("king.com.CandyCrushFriends", "Candy Crush Friends Saga", "Candy Crush Friends Saga", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("king.com.BubbleWitch3Saga", "Bubble Witch 3 Saga", "Bubble Witch 3 Saga", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("king.com.FarmHeroesSaga", "Farm Heroes Saga", "Farm Heroes Saga", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("A278AB0D.DisneyMagicKingdoms", "Disney Magic Kingdoms", "Disney Magic Kingdoms", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("A278AB0D.MarchofEmpires", "March of Empires", "March of Empires", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("828B5831.HiddenCityMysteryofShadows", "Hidden City", "Hidden City", "Перед удалением сохрани прогресс игры отдельно.", "Back up your game progress before removing.", Ads),
    app("SpotifyAB.SpotifyMusic", "Spotify", "Spotify", "Поставлен Windows как реклама. Если слушаешь музыку в нём, не трогай.", "Installed by Windows as an ad. Keep it if you actually use it.", Ads),
    app("AD2F1837.HPJumpStarts", "HP JumpStarts", "HP JumpStarts", "Знакомство с ПК HP и предложения партнёров.", "HP onboarding and partner offers.", Ads),
    app("AD2F1837.HPWelcome", "HP Welcome", "HP Welcome", "Приветственное приложение HP.", "HP welcome app.", Ads),
    app("AD2F1837.HPRegistration", "Регистрация HP", "HP Registration", "Регистрация устройства в HP.", "HP product registration.", Ads),
    app("Disney.37853FA22FB8B", "Disney+", "Disney+", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("BytedancePte.Ltd.TikTok", "TikTok", "TikTok", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Instagram", "Instagram", "Instagram", "Рекламная установка, в браузере работает так же.", "Promo install; works the same in the browser.", Ads),
    app("Facebook.Facebook", "Facebook", "Facebook", "Рекламная установка.", "Promo install.", Ads),
    app("4DF9E0F8.Netflix", "Netflix", "Netflix", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("AmazonVideo.PrimeVideo", "Prime Video", "Prime Video", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("7EE7776C.LinkedInforWindows", "LinkedIn", "LinkedIn", "Рекламная установка.", "Promo install.", Ads),
    app("9E2F88E3.Twitter", "Twitter / X", "Twitter / X", "Рекламная установка.", "Promo install.", Ads),
    app("2FE3CB00.PicsArt-PhotoStudio", "Picsart", "Picsart", "Рекламный фоторедактор.", "Promo photo editor.", Ads),
    app("AdobeSystemsIncorporated.AdobeCreativeCloudExpress", "Adobe Express", "Adobe Express", "Рекламная установка графического редактора. На Photoshop и другие программы Adobe не влияет.", "Promo install of a graphics editor. Photoshop and other Adobe programs are not affected.", Ads),
    app("AdobeSystemsIncorporated.AdobePhotoshopExpress", "Photoshop Express", "Photoshop Express", "Рекламная установка простого фоторедактора. Настоящий Photoshop не трогается.", "Promo install of a simple photo editor. The real Photoshop is not touched.", Ads),
    app("Amazon.com.Amazon", "Amazon", "Amazon", "Рекламная заглушка магазина.", "Promo stub of the store.", Ads),
    app("D5EA27B7.Duolingo-LearnLanguagesforFree", "Duolingo", "Duolingo", "Рекламная установка. Если учишь в нём язык, не трогай.", "Promo install. Keep it if you learn a language with it.", Ads),
    app("HuluLLC.HuluPlus", "Hulu", "Hulu", "Рекламная заглушка стримингового сервиса.", "Promo stub of the streaming service.", Ads),
    app("Microsoft.MicrosoftOfficeHub", "Microsoft 365 Copilot (бывший Office)", "Microsoft 365 Copilot (formerly Office)", "Не сам Office, а витрина подписки с чат-ботом Copilot. Word и Excel остаются.", "Not Office itself, a subscription storefront with the Copilot chatbot. Word and Excel stay.", Ads),
    app("Microsoft.MicrosoftSolitaireCollection", "Solitaire Collection", "Solitaire Collection", "Сохрани прогресс пасьянсов перед удалением.", "Back up your game progress before removal.", Ads),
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
    app("Microsoft.BingTranslator", "Переводчик", "Translator", "Переводчик Bing, в браузере то же самое.", "Bing translator, same as in the browser.", Maybe),
    app("MicrosoftWindows.Client.WebExperience", "Виджеты", "Widgets", "Отключит панель виджетов на панели задач и ленту новостей.", "Disables the taskbar Widgets board and news feed.", Ms),
    app("Microsoft.Copilot", "Copilot", "Copilot", "Чат-бот Microsoft. Сайт copilot.microsoft.com работает и без него.", "Microsoft's chatbot. copilot.microsoft.com works without it.", Ms),
    app("Microsoft.549981C3F5F10", "Cortana", "Cortana", "Старый голосовой помощник, Microsoft его закрыла.", "Old voice assistant, discontinued by Microsoft.", Ms),
    app("Clipchamp.Clipchamp", "Clipchamp", "Clipchamp", "Видеоредактор Microsoft, полный экспорт по подписке.", "Microsoft's video editor, full export needs a subscription.", Maybe),
    app("Microsoft.GetHelp", "Техническая поддержка", "Get Help", "Чат с поддержкой Microsoft.", "Chat with Microsoft support.", Ms),
    app("Microsoft.Getstarted", "Советы", "Tips", "Подсказки по Windows для новичков.", "Windows tips for beginners.", Ms),
    app("Microsoft.WindowsFeedbackHub", "Центр отзывов", "Feedback Hub", "Отправка отзывов в Microsoft.", "Sends feedback to Microsoft.", Ms),
    app("Microsoft.WindowsMaps", "Карты", "Maps", "Карты Microsoft, приложение закрывается.", "Microsoft Maps, being discontinued.", Maybe),
    app("Microsoft.ZuneVideo", "Кино и ТВ", "Movies & TV", "Магазин фильмов Microsoft.", "Microsoft's movie store.", Maybe),
    app("Microsoft.People", "Люди", "People", "Старая адресная книга.", "Old address book.", Maybe),
    app("microsoft.windowscommunicationsapps", "Почта и календарь (старые)", "Mail and Calendar (old)", "Закрытые Microsoft приложения, их заменил новый Outlook.", "Discontinued by Microsoft, replaced by the new Outlook.", Maybe),
    app("Microsoft.PowerAutomateDesktop", "Power Automate", "Power Automate", "Автоматизация офисных задач.", "Office task automation.", Maybe),
    app("Microsoft.Todos", "Microsoft To Do", "Microsoft To Do", "Список дел.", "To-do list.", Maybe),
    app("Microsoft.MicrosoftJournal", "Journal", "Journal", "Рукописные заметки для пера.", "Handwritten notes for a pen.", Maybe),
    app("Microsoft.MixedReality.Portal", "Портал смешанной реальности", "Mixed Reality Portal", "Для VR-шлемов Windows Mixed Reality, их больше не выпускают.", "For Windows Mixed Reality headsets, no longer made.", Ms),
    app("Microsoft.Microsoft3DViewer", "3D Viewer", "3D Viewer", "Просмотр 3D-моделей.", "3D model viewer.", Maybe),
    app("Microsoft.Print3D", "Print 3D", "Print 3D", "Печать на 3D-принтере, Microsoft её закрыла.", "3D printing, discontinued by Microsoft.", Maybe),
    app("Microsoft.Wallet", "Кошелёк Microsoft", "Microsoft Wallet", "Устаревшее приложение для карт и платежей.", "Legacy cards and payments app.", Maybe),
    app("Microsoft.OneConnect", "Мобильные тарифы", "Mobile Plans", "Продажа тарифов для ноутбуков с SIM-картой.", "Sells data plans for laptops with a SIM card.", Ms),
    app("Microsoft.Messaging", "Сообщения", "Messaging", "Старое приложение для SMS, больше не работает.", "Old SMS app, no longer works.", Maybe),
    app("Microsoft.SkypeApp", "Skype", "Skype", "Skype закрыт в 2025 году.", "Skype shut down in 2025.", Ms),
    app("Microsoft.Windows.DevHome", "Dev Home", "Dev Home", "Панель для программистов, Microsoft её закрыла.", "Developer dashboard, discontinued by Microsoft.", Maybe),
    // Might be useful
    app("Microsoft.OutlookForWindows", "Outlook (новый)", "Outlook (new)", "Почта. Убирай, если пользуешься почтой в браузере.", "Mail. Remove if you use mail in the browser.", Maybe),
    app("MSTeams", "Teams", "Teams", "Звонки и чаты. Может понадобиться для учёбы.", "Calls and chats. May be needed for school.", Maybe),
    app("MicrosoftTeams", "Teams (старый чат Windows 11)", "Teams (old Windows 11 chat)", "Личный чат, который был значком на панели задач. Его заменил новый Teams.", "The personal chat from the taskbar icon, replaced by the new Teams.", Maybe),
    app("Microsoft.MSPaint", "Paint 3D", "Paint 3D", "Не обычный Paint, а его 3D-версия, Microsoft её закрыла.", "Not the normal Paint but its 3D version, discontinued by Microsoft.", Maybe),
    app("5319275A.WhatsAppBeta", "WhatsApp Beta", "WhatsApp Beta", "Тестовая версия WhatsApp. Проверь резервную копию чатов.", "WhatsApp preview. Check your chat backup first.", Ads),
    app("5319275A.WhatsAppDesktop", "WhatsApp", "WhatsApp", "Если пользуешься WhatsApp на ПК, оставь.", "Keep it if you use WhatsApp on the PC.", Ads),
    app("MicrosoftCorporationII.QuickAssist", "Быстрая помощь", "Quick Assist", "Удалённая помощь: кто-то подключается к твоему ПК, чтобы помочь.", "Remote help: someone connects to your PC to help.", Maybe),
    app("Microsoft.YourPhone", "Связь с телефоном", "Phone Link", "Уведомления и фото с телефона на ПК. Убирается вместе с фоновой частью (Cross Device).", "Phone notifications and photos on the PC. Goes together with its background part (Cross Device).", Maybe),
    app("Microsoft.WindowsAlarms", "Часы и будильник", "Clock", "Будильник, таймер и фокус-сессии.", "Alarms, timer and focus sessions.", Maybe),
    app("Microsoft.MicrosoftStickyNotes", "Записки", "Sticky Notes", "Несинхронизированные заметки можно потерять. Сначала синхронизируй их и сохрани копию.", "Unsynced notes can be lost. Sync and back up your notes first.", Maybe),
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
    app("Microsoft.Windows.Photos", "Фотографии", "Microsoft Photos", "Пропадёт стандартный просмотрщик фотографий. Выбери другое приложение для открытия изображений.", "Removes the default photo viewer. Choose another app for images.", Maybe),
    app("Microsoft.ScreenSketch", "Ножницы", "Snipping Tool", "Может перестать работать Win+Shift+S и запись экрана.", "Win+Shift+S and screen recording may stop working.", Maybe),
    app("Microsoft.WindowsNotepad", "Блокнот", "Notepad", "Понадобится другой редактор текстовых файлов.", "Choose another text editor.", Maybe),
    app("Microsoft.XboxGameOverlay", "Xbox Game Overlay (старый)", "Xbox Game Overlay (legacy)", "Отключит прежний игровой оверлей Xbox.", "Removes the legacy Xbox overlay.", Maybe),
    app("Microsoft.XboxGamingOverlay", "Xbox Game Bar", "Xbox Game Bar", "Отключит Win+G и запись клипов. На двухчиплетных AMD Ryzen X3D Game Bar нужен для распознавания игр и корректной парковки ядер в штатной конфигурации.", "Disables Win+G and capture. Dual-CCD AMD Ryzen X3D systems rely on Game Bar for game detection and normal core parking.", Maybe),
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

// Only called with canonical names from APPS, ALIASES and COMPANIONS.
fn publisher_id(name: &str) -> &'static str {
    match name {
        "king.com.CandyCrushSaga" | "king.com.CandyCrushSodaSaga" | "king.com.CandyCrushFriends"
        | "king.com.BubbleWitch3Saga" | "king.com.FarmHeroesSaga" => "kgqvnymyfvs32",
        "A278AB0D.DisneyMagicKingdoms" | "A278AB0D.MarchofEmpires" => "h6adky7gbf63m",
        "828B5831.HiddenCityMysteryofShadows" => "ytsefhwckbdv6",
        "2FE3CB00.PicsArt-PhotoStudio" => "crhqpqs3x1ygc",
        "4DF9E0F8.Netflix" => "mcm4njqhnhss8",
        "SpotifyAB.SpotifyMusic" => "zpdnekdrzrea0",
        "Facebook.Facebook" | "Facebook.Instagram" | "Facebook.InstagramBeta" => "8xx8rvfyw5nnt",
        "BytedancePte.Ltd.TikTok" => "6yccndn6064se",
        "AmazonVideo.PrimeVideo" | "Amazon.com.Amazon" => "pwbj9vvecjh7j",
        "Disney.37853FC22B2CE" | "Disney.37853FA22FB8B" => "6rarf9sa4v8jt",
        "5319275A.WhatsAppDesktop" | "5319275A.WhatsAppBeta" => "cv1g1gvanyjgm",
        "Clipchamp.Clipchamp" => "yxz26nhyzhsrt",
        "Microsoft.SkypeApp" => "kzf8qxf38zg5c",
        "MicrosoftWindows.Client.WebExperience" | "MicrosoftWindows.CrossDevice" => "cw5n1h2txyewy",
        "AD2F1837.HPJumpStarts" | "AD2F1837.HPWelcome" | "AD2F1837.HPRegistration" => "v10z8vjag6ke6",
        "7EE7776C.LinkedInforWindows" | "LinkedInforWindows" => "w1wdnht996qgy",
        "9E2F88E3.Twitter" => "wgeqdkkx372wm",
        "HuluLLC.HuluPlus" => "fphbd361v8tya",
        "D5EA27B7.Duolingo-LearnLanguagesforFree" => "yx6k7tf7xvsea",
        "AdobeSystemsIncorporated.AdobeCreativeCloudExpress" | "AdobeSystemsIncorporated.AdobePhotoshopExpress" => "ynb6jyjzte8ga",
        _ => "8wekyb3d8bbwe",
    }
}

pub(crate) fn protected(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    matches!(n.as_str(), "microsoft.windowsstore" | "microsoft.storepurchaseapp" |
        "microsoft.desktopappinstaller" | "microsoft.sechealthui" | "microsoft.xboxgamecallableui")
        || ["microsoft.vclibs", "microsoft.net.native", "microsoft.ui.xaml", "microsoft.windowsappruntime",
            "microsoft.hevc", "microsoft.vp9", "microsoft.heif", "microsoft.webmedia", "microsoft.av1video",
            "microsoft.mpeg2video", "microsoft.avcencoder", "microsoft.webpimage", "nvidia", "amd.",
            "advancedmicrodevices", "appup.", "intel", "realtek"].iter().any(|p| n.starts_with(p))
}

fn matches_family(canonical: &str, family: &str) -> bool {
    family.split_once('_').is_some_and(|(name, publisher)|
        canonical.eq_ignore_ascii_case(name) && publisher_id(canonical).eq_ignore_ascii_case(publisher)
        && !protected(canonical))
}

pub(crate) fn family_app(pfn: &str) -> Option<&'static App> {
    APPS.iter().find(|a| main_names(a.name).any(|n| matches_family(n, pfn)))
}

pub(crate) fn dir_size(p: &std::path::Path) -> u64 {
    if crate::sys::safe_path(p).is_err() { return 0; }
    let mut dirs = vec![p.to_owned()];
    let mut bytes = 0;
    while let Some(dir) = dirs.pop() {
        let Ok(rd) = std::fs::read_dir(dir) else { continue };
        for e in rd.flatten() {
            let Ok(m) = e.metadata() else { continue };
            if crate::cleanup::is_link(&m) { continue; }
            if m.is_dir() { dirs.push(e.path()); }
            else { bytes += m.len(); }
        }
    }
    bytes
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
    pub families: Vec<String>,
}

/// Which entries of [`APPS`] are present (for this user or provisioned), with their size on disk.
#[cfg(test)]
pub fn installed() -> Result<Vec<Found>, String> {
    inventory().map(|(rows,_)|rows)
}

pub fn inventory() -> Result<(Vec<Found>, String), String> {
    let json = powershell(
        r#"
        [Console]::OutputEncoding=[Text.Encoding]::UTF8
        $ErrorActionPreference='Stop'
        $xbox=@('Microsoft.XboxApp','Microsoft.GamingApp','Microsoft.XboxGamingOverlay','Microsoft.XboxGameOverlay','Microsoft.XboxIdentityProvider','Microsoft.XboxSpeechToTextOverlay','Microsoft.Xbox.TCUI') | ForEach-Object { $_ + '_8wekyb3d8bbwe' }
        $user=@(Get-AppxPackage | Where-Object { -not $_.NonRemovable -and -not $_.IsFramework -and -not $_.IsResourcePackage } | Select-Object Name, @{n='Pfn';e={$_.PackageFamilyName}}, @{n='Dir';e={$_.InstallLocation}})
        $image=@()
        $warnings=@()
        $other=$null
        $count=$null
        try {
            $image=@(Get-AppxProvisionedPackage -Online | Select-Object @{n='Name';e={$_.DisplayName}}, @{n='Pfn';e={($_.PackageName -split '_')[0]+'_'+($_.PackageName -split '_')[-1]}})
            $count=@($image|Where-Object Pfn -in $xbox).Count
        } catch { $warnings += "Provisioned: $_" }
        try {
            $sid=[Security.Principal.WindowsIdentity]::GetCurrent().User.Value
            $other=@(Get-AppxPackage -AllUsers | Where-Object PackageFamilyName -in $xbox | Where-Object {
                @($_.PackageUserInformation | Where-Object { $_.InstallState -eq 'Installed' -and $_.UserSecurityId.ToString() -ne $sid }).Count -gt 0
            } | Select-Object -ExpandProperty Name -Unique).Count
        } catch { $warnings += "AllUsers: $_" }
        ConvertTo-Json -Depth 4 -Compress -InputObject @{warnings=$warnings;packages=@($user+$image);current=@($user|Where-Object Pfn -in $xbox).Count;other=$other;image=$count}
        "#,
    )?;
    #[derive(Deserialize)]
    struct Inventory { warnings:Vec<String>, packages:Vec<Pkg>, current:u32, other:Option<u32>, image:Option<u32> }
    let data: Inventory = serde_json::from_str(json.trim()).map_err(|e| format!("Appx list: {e}"))?;
    let count=|n:Option<u32>| n.map(|v|v.to_string()).unwrap_or_else(||"?".into());
    let mut info=format!("Xbox · {} {} · {} {} · {} {}",l("профиль","current"),data.current,
        l("другие","others"),count(data.other),l("новые","new"),count(data.image));
    if !data.warnings.is_empty() {
        info.push_str(&format!(" · {} {}",l("Неполная проверка","Incomplete inventory"),data.warnings.join(" | ")));
        eprintln!("{info}");
    }
    Ok((identify(&data.packages),info))
}

fn identify(pkgs: &[Pkg]) -> Vec<Found> {
    APPS
        .iter()
        .enumerate()
        .filter_map(|(idx, a)| {
            let extra = companions(a.name);
            let valid = |n: &str, p: &Pkg| n.eq_ignore_ascii_case(&p.name)
                && p.pfn.as_deref().is_some_and(|family| matches_family(n, family));
            let primary = |p: &Pkg| main_names(a.name).any(|n| valid(n,p));
            let hits: Vec<&Pkg> = pkgs.iter().filter(|p| primary(p) || extra.iter().any(|e| valid(e,p))).collect();
            if hits.is_empty() {
                return None;
            }
            let mut dirs: Vec<&str> = hits.iter().filter_map(|p| p.dir.as_deref()).collect();
            dirs.sort();
            dirs.dedup();
            let bytes = dirs.iter().map(|d| dir_size(std::path::Path::new(d))).sum();
            let main = hits.iter().any(|p| primary(p));
            let pfn = hits.iter().filter(|p| primary(p)).find_map(|p| p.pfn.clone());
            let used = a.group == Ads && hits.iter().filter(|p| primary(p) && p.dir.is_some()).filter_map(|p| p.pfn.as_deref()).any(looks_used);
            let mut families: Vec<_> = hits.iter().filter_map(|p| p.pfn.clone()).collect();
            families.sort_by_cached_key(|f| f.to_ascii_lowercase());
            families.dedup_by(|a,b| a.eq_ignore_ascii_case(b));
            Some(Found { idx, pfn, main, used, bytes, families })
        })
        .collect()
}

// What FerroTune removed, to offer a way back: value name = catalog ID, data = family name.
const REMOVED: &str = r"SOFTWARE\FerroTune\RemovedApps";

// The restore row only stores one family. A grouped removal may have removed several.
pub(crate) fn local_history() -> Result<Vec<String>, String> {
    use crate::reg::{Hive, Key};
    let Some(key) = Key::open(Hive::Hkcu, REMOVED, false)? else {return Ok(Vec::new())};
    history_families(|name| key.exact(name))
}

fn history_families(read: impl Fn(&str) -> Result<Option<crate::reg::Value>, String>) -> Result<Vec<String>,String> {
    use crate::reg::Value;
    let mut families = std::collections::BTreeMap::new();
    for app in APPS {
        if let Some(Value::Sz(pfn)) = read(app.name)? {
            if main_names(app.name).any(|n| matches_family(n, &pfn)) {
                families.insert(pfn.to_ascii_lowercase(), pfn);
            }
        }
        if main_names(app.name).count() == 1 && companions(app.name).is_empty() { continue; }
        for name in main_names(app.name).chain(companions(app.name).iter().copied()) {
            let pfn = format!("{name}_{}",publisher_id(name));
            if !protected(name) && read(&pfn)? == Some(Value::Dword(1)) {
                families.insert(pfn.to_ascii_lowercase(), pfn);
            }
        }
    }
    Ok(families.into_values().collect())
}

pub fn remember_removed(pfn: &str) -> Result<(), String> {
    let name = if pfn.eq_ignore_ascii_case(STORE_FAMILY) {
        "Microsoft.WindowsStore"
    } else if let Some(app) = family_app(pfn) {
        app.name
    } else {
        return Ok(());
    };
    crate::reg::write(crate::reg::Hive::Hkcu, REMOVED, name, Some(&crate::reg::Value::Sz(pfn.into())))
}

// Old builds stored this in HKLM. A scan must not erase another user's recovery entry.
fn removed_family(name: &str) -> Option<String> {
    use crate::reg::{read_string, Hive};
    read_string(Hive::Hkcu, REMOVED, name).or_else(|| read_string(Hive::Hklm, REMOVED, name))
}

// Store stays available for individual recovery, never as a Debloat candidate.
const STORE_FAMILY: &str = "Microsoft.WindowsStore_8wekyb3d8bbwe";
pub fn store_restore() -> Option<String> {
    removed_family("Microsoft.WindowsStore")
        .filter(|v| v.eq_ignore_ascii_case(STORE_FAMILY) && residue::absent(STORE_FAMILY).is_ok())
}

/// Apps FerroTune removed that are still gone: (index, family name).
pub fn removed(present: &[Found]) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for (i, a) in APPS.iter().enumerate() {
        let Some(pfn) = removed_family(a.name) else { continue };
        if !present.iter().any(|f| f.idx == i && f.main)
            && main_names(a.name).any(|n| matches_family(n, &pfn))
            && residue::absent(&pfn).is_ok() {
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
    if pfn.eq_ignore_ascii_case(STORE_FAMILY) {
        powershell(r#"$ErrorActionPreference='Stop'
            $pkg=Get-AppxPackage -AllUsers -Name Microsoft.WindowsStore | Where-Object { $_.PackageFamilyName -eq "Microsoft.WindowsStore_8wekyb3d8bbwe" -and $_.InstallLocation } | Select-Object -First 1
            if (!$pkg) {throw 'Store payload missing. Windows repair required.'}
            Add-AppxPackage -Register (Join-Path $pkg.InstallLocation AppxManifest.xml) -DisableDevelopmentMode"#)?;
        return Ok(());
    }
    crate::sys::open_url(&format!("ms-windows-store://pdp/?PFN={pfn}"));
    Ok(())
}

/// Remove one app with its companion packages (current user + provisioned image).
pub fn remove(a: &App, families: &[String]) -> Result<String, String> {
    if crate::sys::other_account() {return Err("Different profile".into())}
    let script = removal_script(a, families)?;
    for family in families {
        residue::protect_data(family)?;
    }
    let result = powershell(&script).map_err(|e| format!("{} · {} {e}", l(a.title_ru, a.title_en),
        l("Удаление не завершено.", "Removal incomplete.")))?;
    if result.trim()=="ABSENT" { return Ok(String::new()); }
    let mut notes = Vec::new();
    for line in result.lines().map(str::trim).filter(|s| !s.is_empty()) {
        match line.strip_prefix("PFN=") {
            Some(pfn) if families.iter().any(|f| f.eq_ignore_ascii_case(pfn)) => {
                if main_names(a.name).count() > 1 || !companions(a.name).is_empty() {
                    if let Err(e) = crate::reg::write(crate::reg::Hive::Hkcu, REMOVED, pfn, Some(&crate::reg::Value::Dword(1))) {
                        notes.push(format!("{pfn}: {e}"));
                    }
                }
                if let Err(e) = residue::package(pfn) { notes.push(format!("{pfn}: {e}")); }
            }
            _ => notes.push(line.to_owned()),
        }
    }
    Ok(notes.join(" | "))
}

fn removal_script(a: &App, families: &[String]) -> Result<String, String> {
    let mut names = Vec::new();
    for family in families {
        let name = residue::package_name(family)?;
        if !APPS.iter().any(|entry|entry.name==a.name) ||
            !main_names(a.name).chain(companions(a.name).iter().copied()).any(|n| matches_family(n, family)) {
            return Err("Appx identity changed".into());
        }
        names.push(format!("'{name}'"));
    }
    if names.is_empty() { return Err("Missing Appx identity".into()); }
    names.sort();
    names.dedup();
    let names = names.join(",");
    let expected = families.join("','");
    Ok(format!(r#"
        $ErrorActionPreference = 'Stop'
        $names = @({names})
        $expected = @('{expected}')
        [Console]::OutputEncoding=[Text.Encoding]::UTF8
        $errors = @()
        $log = 'HKLM:\SOFTWARE\FerroTune\AppRemoval'
        try {{
            $provisioned = @(Get-AppxProvisionedPackage -Online)
            $targets = @(foreach ($n in $names) {{ Get-AppxPackage -Name $n }})
            $before = @($targets.PackageFullName)
            $image = @(foreach ($n in $names) {{ $provisioned | Where-Object DisplayName -eq $n }})
            foreach ($pkg in $targets) {{
                if ($pkg.Name -notin $names -or ($pkg.PackageFamilyName -split '_')[0] -ne $pkg.Name -or $pkg.PackageFamilyName -notin $expected) {{ throw 'Appx publisher changed. Refresh' }}
            }}
            foreach ($pkg in $image) {{
                if (($pkg.PackageName -split '_')[0] -ne $pkg.DisplayName -or ($pkg.DisplayName+'_'+($pkg.PackageName -split '_')[-1]) -notin $expected) {{ throw 'Provisioned publisher changed. Refresh' }}
            }}
            if ($image | Where-Object {{ $_.NonRemovable -or $_.IsFramework -or $_.IsResourcePackage }}) {{ throw 'Protected provisioned package' }}
            if (!$targets.Count -and !$image.Count) {{ Write-Output 'ABSENT'; exit 0 }}
            $blocked = @($targets | Where-Object {{ $_.NonRemovable -or $_.IsFramework -or $_.IsResourcePackage -or $_.IsPartiallyStaged }})
            if ($blocked) {{throw ('Protected: ' + ($blocked.Name -join ', '))}}
            $consumers = @(Get-AppxPackage | Where-Object {{ $_.PackageFullName -notin $before -and @($_.Dependencies | Where-Object {{ $_.PackageFullName -in $before }}).Count -gt 0 }})
            if ($consumers) {{throw ('Dependencies: ' + ($consumers.Name -join ', '))}}
            if (!(Test-Path $log)) {{ New-Item -Path $log | Out-Null }}
            New-ItemProperty -Path $log -Name ([guid]::NewGuid().ToString()) -PropertyType String -Value (@{{time=[DateTime]::UtcNow;targets=$names;user=$before;image=@($image.PackageName)}}|ConvertTo-Json -Compress) | Out-Null
            foreach ($pkg in $image) {{
                try {{ Remove-AppxProvisionedPackage -Online -PackageName $pkg.PackageName | Out-Null }}
                catch {{ $errors += "$($pkg.DisplayName) (provisioned): $_" }}
            }}
            foreach ($pkg in $targets) {{
                try {{
                    $now = @(Get-AppxPackage -Name $pkg.Name | Where-Object PackageFullName -eq $pkg.PackageFullName)
                    if (!$now.Count) {{ continue }}
                    if ($now.Count -ne 1 -or $now[0].PackageFamilyName -ne $pkg.PackageFamilyName -or
                        $now[0].NonRemovable -or $now[0].IsFramework -or $now[0].IsResourcePackage -or $now[0].IsPartiallyStaged) {{
                        throw 'Package changed or protected. Refresh'
                    }}
                    Remove-AppxPackage -Package $pkg.PackageFullName | Out-Null
                }} catch {{ $errors += "$($pkg.Name) (user): $_" }}
            }}
            $remaining = @(Get-AppxProvisionedPackage -Online)
            foreach ($n in $names) {{
                foreach ($pkg in @(Get-AppxPackage -Name $n)) {{ $errors += "$($pkg.Name) (user)" }}
                foreach ($pkg in $remaining) {{
                    if ($pkg.DisplayName -eq $n) {{ $errors += "$($pkg.DisplayName) (provisioned)" }}
                }}
            }}
        }} catch {{ $errors += "Appx: $_" }}
        if ($errors) {{
            try {{
                if (!(Test-Path $log)) {{ New-Item -Path $log | Out-Null }}
                New-ItemProperty -Path $log -Name ([guid]::NewGuid().ToString()) -PropertyType String -Value (@{{time=[DateTime]::UtcNow;targets=$names;errors=$errors}}|ConvertTo-Json -Compress) | Out-Null
            }} catch {{ $errors += "Log: $_" }}
            [Console]::Error.WriteLine($errors -join ' | '); exit 1
        }}
        foreach ($family in @($targets.PackageFamilyName | Sort-Object -Unique)) {{
            if (!$family) {{continue}}
            Write-Output "PFN=$family"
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
        }} catch {{ Write-Output "Other users: $_" }}
        exit 0
    "#))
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
pub fn remove_onedrive(cleanup_only: bool) -> Result<String, String> {
    if crate::sys::other_account() { return Err("Different profile".into()); }
    if cleanup_only { return residue::clean_onedrive(); }
    let cmd = onedrive_uninstall_cmd().ok_or(l("OneDrive не найден", "OneDrive not found"))?;
    let (exe,args) = crate::autoruns::split_command(&cmd).ok_or("OneDrive: invalid command")?;
    if !exe.is_absolute() || !exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case("OneDriveSetup.exe")) {
        return Err("OneDrive: invalid uninstaller".into());
    }
    crate::trust::require_signer(&exe, "Microsoft Corporation")?;
    let mut c = Command::new(&exe);
    if args.split_whitespace().any(|arg| arg.eq_ignore_ascii_case("/allusers")) { c.arg("/allusers"); }
    c.args(["/uninstall", "/silent"]);
    let st = c.status().map_err(|e| e.to_string())?;
    if st.success() && !onedrive_installed() {
        Ok(residue::clean_onedrive().unwrap_or_else(|e| format!("OneDrive: {e}")))
    } else {
        Err(format!("OneDrive: {st} · {}", l("Проверь регистрацию после перезагрузки", "Check registration after reboot")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mock_removal(name: &str) -> String {
        let family = format!("{name}_8wekyb3d8bbwe");
        let script = removal_script(family_app(&family).unwrap(), &[family]).unwrap()
            .replace("Remove-AppxProvisionedPackage", "MockImageRemoval")
            .replace("Remove-AppxPackage", "MockUserRemoval")
            .replace("Get-AppxProvisionedPackage", "MockImage")
            .replace("Get-AppxPackage", "MockUser")
            .replace("New-ItemProperty", "MockLog")
            .replace("Test-Path", "MockExists")
            .replace("New-Item", "MockLog");
        assert!(!script.contains("Remove-") && !script.contains("New-Item"));
        let mocks = r#"
            $pkgFixture = [pscustomobject]@{Name='Microsoft.MicrosoftPCManager';DisplayName='Microsoft.MicrosoftPCManager';PackageFullName='Test';PackageName='Microsoft.MicrosoftPCManager_1.0.0.0_neutral_~_8wekyb3d8bbwe';PackageFamilyName='Microsoft.MicrosoftPCManager_8wekyb3d8bbwe'}
            function MockExists { $true }
            function MockLog {}
            function MockImage { if (!$script:imageGone) { $pkgFixture } }
            function MockUser([string]$Name,[switch]$AllUsers) { if (!$script:userGone -and (!$Name -or $Name -eq $pkgFixture.Name)) { $pkgFixture } }
            function MockUserRemoval { $script:userGone=$true }
            function MockImageRemoval { $script:imageGone=$true }
        "#;
        let mocks = mocks.replace("Microsoft.MicrosoftPCManager", name);
        format!("{mocks}\n{script}")
    }

    #[test]
    fn xbox_refreshes_registration_after_deprovisioning() {
        let script = mock_removal("Microsoft.GamingApp")
            .replace("function MockImageRemoval {", "function MockImageRemoval { $script:userGone=$true;")
            .replace("function MockUserRemoval {", "function MockUserRemoval { throw 'already gone';");
        assert_eq!(powershell(&script).unwrap().trim(), "PFN=Microsoft.GamingApp_8wekyb3d8bbwe");
        let denied = mock_removal("Microsoft.XboxGamingOverlay")
            .replace("function MockUserRemoval {", "function MockUserRemoval { throw 'denied';");
        assert!(powershell(&denied).unwrap_err().contains("Microsoft.XboxGamingOverlay (user): denied"));
    }

    #[test]
    fn simulated_removal_checks_user_image_and_leftovers() {
        let a = APPS.iter().find(|a| a.name == "Microsoft.PCManager").unwrap();
        let test = mock_removal("Microsoft.MicrosoftPCManager");
        assert!(powershell(&test).unwrap().contains("PFN=Microsoft.MicrosoftPCManager_8wekyb3d8bbwe"));
        assert!(powershell(&test.replacen("8wekyb3d8bbwe", "abcd123456789", 1)).unwrap_err().contains("publisher changed"));
        assert!(removal_script(a, &["Microsoft.Paint_8wekyb3d8bbwe".into()]).is_err());
        let absent = format!("$script:imageGone=$true; $script:userGone=$true; {test}");
        assert_eq!(powershell(&absent).unwrap().trim(), "ABSENT");
        let denied = test.replace("function MockImage {", "function MockImage { throw 'Access denied';");
        assert!(powershell(&denied).unwrap_err().contains("Access denied"));
        for flag in ["imageGone","userGone"] {
            let one_scope = format!("$script:{flag}=$true; {test}");
            assert!(powershell(&one_scope).is_ok());
        }
        for (flag, scope) in [("imageGone","provisioned"),("userGone","user")] {
            assert!(powershell(&test.replace(&format!("{flag}=$true"), &format!("{flag}=$false"))).unwrap_err().contains(scope));
        }
    }

    fn pkg(family: &str) -> Pkg {
        Pkg { name: family.split('_').next().unwrap().into(), pfn: Some(family.into()), dir: None }
    }

    #[test]
    fn uninstaller_and_recovery_use_the_same_exact_family() {
        assert_eq!(family_app("Microsoft.MicrosoftPCManager_8wekyb3d8bbwe").unwrap().name, "Microsoft.PCManager");
        assert!(family_app("Microsoft.MicrosoftPCManager_0000000000000").is_none());
        assert!(family_app("Microsoft.PaintBeta_8wekyb3d8bbwe").is_none());
    }

    #[test]
    fn residual_history_covers_catalog_aliases_and_companions_once() {
        use crate::reg::Value;
        let mut history = std::collections::HashMap::new();
        let mut expected = std::collections::BTreeSet::new();
        for a in APPS {
            for n in main_names(a.name).chain(companions(a.name).iter().copied()) {
                let pfn = format!("{n}_{}", publisher_id(n));
                if n == a.name {
                    history.insert(n.to_owned(), Value::Sz(pfn.clone()));
                }
                history.insert(pfn.clone(), Value::Dword(1));
                expected.insert(pfn);
            }
        }
        let actual = history_families(|n| Ok(history.get(n).cloned())).unwrap();
        assert_eq!(actual.len(),expected.len());
        assert!(actual.iter().all(|f|expected.contains(f)));
        let bad = history_families(|_| Ok(Some(Value::Sz("Microsoft.XboxApp_other00000000".into())))).unwrap();
        assert!(bad.is_empty());
        assert!(history_families(|_| Err("denied".into())).is_err());
    }

    #[test]
    fn previously_unlisted_publishers_and_names_are_rejected() {
        for f in ["Microsoft.SkypeApp_8wekyb3d8bbwe", "MicrosoftWindows.Client.WebExperience_8wekyb3d8bbwe",
            "BytedancePte.Ltd.TikTok_6y5066hwmjiqa", "828B5831.HiddenCityMysteryofShadows_yt2rkgr2g373c",
            "2FE3CB00.PicsArt-PhotoStudio_crh5925673780", "king.com.RandomGame_kgqvnymyfvs32",
            "Microsoft.WidgetsPlatformRuntime_0000000000000"] {
            assert!(identify(&[pkg(f)]).is_empty(),"{f}");
        }
    }

    #[test]
    fn requested_families_match_once_in_either_scope() {
        assert!(identify(&[]).is_empty());
        let mut ids=std::collections::HashSet::new();
        for (index,line) in include_str!("../tests/debloat-families.txt").lines().enumerate() {
            let family=line.split_whitespace().next().unwrap();
            let rows=identify(&[pkg(family),pkg(&family.to_lowercase())]);
            assert_eq!(rows.len(),1,"{family}");
            let r=&rows[0];
            assert!(ids.insert(r.idx),"{family}");
            assert_eq!(r.families.len(),1);
            let a=&APPS[r.idx];
            if !(20..51).contains(&index) {assert!(!a.default_on(),"{family}");}
            assert!(removal_script(a,&r.families).is_ok());
            let bad=format!("{}_0000000000000",family.split('_').next().unwrap());
            assert!(identify(&[pkg(&bad)]).is_empty());
            assert!(removal_script(a,&[bad]).is_err());
        }
        assert_eq!(ids.len(),68);
    }

    #[test]
    fn optional_packages_remain_available() {
        for name in ["Microsoft.BingFoodAndDrink","Microsoft.BingHealthAndFitness","Microsoft.BingTravel",
            "Microsoft.Windows.AIHub","AD2F1837.HPJumpStarts","AD2F1837.HPWelcome","AD2F1837.HPRegistration"] {
            assert_eq!(identify(&[pkg(&format!("{name}_{}",publisher_id(name)))]).len(),1);
        }
    }

    #[test]
    fn exact_names_and_protected_packages() {
        for name in ["king.com.Unrelated","Microsoft.BingWeatherPro","Vendor.TwitterBackup","Facebook.FacebookExporter","Microsoft.XboxGamingOverlayExtra"] {
            assert!(identify(&[pkg(&format!("{name}_8wekyb3d8bbwe"))]).is_empty());
        }
        let mut mismatch=pkg("Microsoft.GetHelp_8wekyb3d8bbwe");
        mismatch.name="Microsoft.Paint".into();
        assert!(identify(&[mismatch]).is_empty());
        for name in ["Microsoft.WindowsStore","Microsoft.StorePurchaseApp","Microsoft.DesktopAppInstaller",
            "Microsoft.SecHealthUI","Microsoft.VCLibs.140.00","Microsoft.NET.Native.Framework.2.2","Microsoft.UI.Xaml.2.8",
            "Microsoft.WindowsAppRuntime.1.6","Microsoft.HEVCVideoExtension","Microsoft.VP9VideoExtensions","Microsoft.HEIFImageExtension",
            "Microsoft.WebMediaExtensions","Microsoft.XboxGameCallableUI","NVIDIACorp.NVIDIAControlPanel","AdvancedMicroDevicesInc-2.AMDRadeonSoftware",
            "AppUp.IntelGraphicsExperience","RealtekSemiconductorCorp.RealtekAudioControl"] {
            assert!(protected(&name.to_uppercase()),"{name}");
            let f=format!("{name}_8wekyb3d8bbwe");
            assert!(identify(&[pkg(&f)]).is_empty());
            assert!(removal_script(&APPS[0],&[f]).is_err());
        }
    }

    #[test]
    fn companions_require_a_trusted_identity() {
        let found=identify(&[pkg("MicrosoftWindows.Client.WebExperience_cw5n1h2txyewy"),
            pkg("Microsoft.WidgetsPlatformRuntime_0000000000000"),pkg("Microsoft.StartExperiencesApp_8wekyb3d8bbwe")]);
        assert_eq!(found.len(),1);
        assert_eq!(found[0].families.len(),2);
        let script=removal_script(&APPS[found[0].idx],&found[0].families).unwrap();
        assert!(!script.contains("Microsoft.WidgetsPlatformRuntime"));
    }

    #[test]
    fn catalog_sane() {
        let mut seen=std::collections::HashSet::new();
        for a in APPS {
            assert!(!a.desc_ru.is_empty() && !a.desc_en.is_empty());
            if a.group!=Ms {assert!(!a.default_on())}
            for n in main_names(a.name).chain(companions(a.name).iter().copied()) {
                assert!(seen.insert(n.to_ascii_lowercase()),"{n}");
                assert!(!protected(n) && !n.contains('*'),"{n}");
                let f=format!("{n}_{}",publisher_id(n));
                let rows=identify(&[pkg(&f)]);
                assert_eq!(rows.len(),1,"{f}");
                assert_eq!(APPS[rows[0].idx].name,a.name);
                assert!(removal_script(a,&[f]).is_ok());
            }
        }
        for &(main,alt) in ALIASES {
            let rows=identify(&[pkg(&format!("{main}_{}",publisher_id(main))),pkg(&format!("{alt}_{}",publisher_id(alt)))]);
            assert_eq!(rows.len(),1);
            assert_eq!(rows[0].families.len(),2);
        }
        for name in ["Microsoft.WindowsCalculator","Microsoft.WindowsTerminal","Microsoft.WindowsNotepad","Microsoft.GamingServices"] {
            assert!(APPS.iter().any(|a|a.name==name && !a.default_on()));
        }
    }

    #[test]
    fn listing_runs() {
        // Provisioned list needs admin: without it only the user's packages are listed.
        assert!(installed().is_ok());
        let _ = onedrive_installed();
    }
}
