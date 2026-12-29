//! Tweak catalog, status detection, apply and exact undo.
//!
//! Before a tweak touches anything, the exact previous state of every value and
//! service it changes is saved in the journal (HKLM\SOFTWARE\FerroTune\Journal,
//! writable only by administrators). Undo restores that state. Undo only ever
//! touches values and services the catalog declares for that tweak, so a
//! tampered journal cannot be used to write arbitrary registry keys.

use serde::{Deserialize, Serialize};

use crate::hw::{HwInfo, Vendor};
use crate::reg::{self, Hive, Value};
use crate::svc::{self, Start};

mod privacy;

static CATALOG_TOML: &str = include_str!("../catalog/tweaks.toml");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Category {
    Privacy,
    Gaming,
    Interface,
    System,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Safe,
    Advanced,
    /// Lowers protection on purpose (Defender, VBS): shown in red, asks for confirmation.
    Risky,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Restart {
    None,
    Explorer,
    Logoff,
    Reboot,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RegOp {
    pub hive: Hive,
    pub path: String,
    pub name: String,
    /// Target value; `None` means the value must be absent.
    pub value: Option<Value>,
    /// Fallback for undo without a journal entry; `None` = delete the value.
    pub undo: Option<Value>,
    /// Written on apply, but not needed for the tweak to count as on: Windows' own switch
    /// (e.g. in Settings) turns the feature off without creating this value.
    #[serde(default)]
    pub extra: bool,
    /// A missing value already means the wanted state (it is Windows' default).
    #[serde(default)]
    pub absent_ok: bool,
    /// The same switch kept elsewhere (a policy, Windows Settings): any of these counts as on.
    #[serde(default)]
    pub same_as: Vec<SameAs>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SameAs {
    pub hive: Hive,
    pub path: String,
    pub name: String,
    pub value: Value,
}

#[derive(Clone, Debug, Deserialize)]
pub struct SvcOp {
    pub name: String,
    pub start: Start,
    pub undo: Start,
    /// Changed on apply, but not needed for the tweak to count as on.
    #[serde(default)]
    pub extra: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Tweak {
    pub id: String,
    pub category: Category,
    pub level: Level,
    /// Useful on every PC (privacy, junk removal); the rest depends on the device and its use.
    #[serde(default)]
    pub common: bool,
    /// Part of "Optimize in one click".
    #[serde(default)]
    pub oneclick: bool,
    pub restart: Restart,
    #[serde(default)]
    pub requires: Vec<String>,
    /// What it does for the user (UI labels): fps, input, smooth, aim, privacy, background, look, comfort, junk, stable, disk.
    #[serde(default)]
    pub tags: Vec<String>,
    pub title_en: String,
    pub title_ru: String,
    pub desc_en: String,
    pub desc_ru: String,
    #[serde(default)]
    pub reg: Vec<RegOp>,
    #[serde(default)]
    pub svc: Vec<SvcOp>,
    /// Extra work done in code (see `special.rs`): "power", "timer", "hibernate", "defender".
    #[serde(default)]
    pub special: Option<String>,
    /// Other tweaks applied first together with this one (undo leaves them alone).
    #[serde(default)]
    pub with: Vec<String>,
}

pub(crate) fn dyn_tweak(id: &str, title: &str, reg: Vec<RegOp>) -> Tweak {
    Tweak {
        id: id.into(),
        category: Category::System,
        level: Level::Advanced,
        common: false,
        oneclick: false,
        restart: Restart::Reboot,
        requires: vec![],
        tags: vec![],
        title_en: title.into(),
        title_ru: title.into(),
        desc_en: String::new(),
        desc_ru: String::new(),
        reg,
        svc: vec![],
        special: None,
        with: vec![],
    }
}

#[derive(Deserialize)]
struct Catalog {
    tweak: Vec<Tweak>,
}

pub fn catalog() -> Vec<Tweak> {
    let c: Catalog = toml::from_str(CATALOG_TOML).expect("built-in tweak catalog is invalid");
    let mut list = c.tweak;
    // `{exe}` in a string value = this program's path (autostart entries).
    let exe = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default();
    for t in &mut list {
        for op in &mut t.reg {
            for v in [&mut op.value, &mut op.undo].into_iter().flatten() {
                if let Value::Sz(s) = v {
                    *s = s.replace("{exe}", &exe);
                }
            }
        }
        if t.id == "services_trim" && matches!(svc::get("RetailDemo"), Ok(None)) {
            t.svc.clear();
        }
        crate::special::adjust(t);
    }
    let journal=Journal::default();
    list.retain(|t| (t.id != "services_trim" || !t.svc.is_empty() || journal.has(&t.id))
        && (t.special.as_deref()!=Some("defender") || journal.has(&t.id)));
    list
}

impl Tweak {
    /// Shared by the overview counter and the action. These switches require a manual choice.
    pub fn for_one_click(&self) -> bool {
        self.oneclick && !matches!(self.id.as_str(), "sysmain_off" | "mpo_off")
            && !self.svc.iter().any(|s| s.name.eq_ignore_ascii_case("SysMain"))
            && !self.reg.iter().any(|op| op.name.eq_ignore_ascii_case("OverlayTestMode")
                || op.path.rsplit('\\').next().is_some_and(|k| k.eq_ignore_ascii_case("SysMain")))
    }

    pub(crate) fn needs_original(&self) -> bool {
        self.exact_policy() || matches!(self.id.as_str(),
            "shader_cache_av" | "timer_res" | "amd_experience" | "services_trim" | "services_manual" | "print_off")
            || matches!(self.special.as_deref(), Some("usbpower" | "nicpower" | "nicflow" | "nicmod" | "defender"))
    }

    fn exact_policy(&self) -> bool {
        self.privacy_control() || self.id == "no_recommended_apps"
    }

    pub fn title(&self) -> &str {
        crate::sys::l(&self.title_ru, &self.title_en)
    }

    pub fn desc(&self) -> &str {
        crate::sys::l(&self.desc_ru, &self.desc_en)
    }

    /// `None` if the tweak fits this PC, otherwise the reason it doesn't.
    pub fn unavailable(&self, hw: &HwInfo) -> Option<String> {
        use crate::sys::l;
        for r in &self.requires {
            let (ok, why) = match r.as_str() {
                "win11" => (hw.win11(), l("только Windows 11", "Windows 11 only")),
                "desktop" => (!hw.laptop, l("только для ПК", "desktops only")),
                "laptop" => (hw.laptop, l("только для ноутбуков", "laptops only")),
                "nvidia" => (hw.has_gpu(Vendor::Nvidia), l("нужна видеокарта NVIDIA", "needs an NVIDIA GPU")),
                "amd_experience" => (hw.has_gpu(Vendor::Amd) && matches!(svc::get("AUEPLauncher"), Ok(Some(_))),l("Нужна служба AMD User Experience и видеокарта Radeon","Requires AMD User Experience and a Radeon GPU")),
                "amd_cpu" => (hw.cpu_vendor == Vendor::Amd, l("нужен процессор AMD", "needs an AMD CPU")),
                // Someone may have switched it on by other means: leave the way to switch it off.
                "cores6" => (hw.cores > 4 || status(self) == Status::Applied, l("на 4 ядрах и меньше Windows может подвисать при скачивании", "with 4 cores or fewer Windows may freeze during downloads")),
                "intel_cpu" => (hw.cpu_vendor == Vendor::Intel, l("нужен процессор Intel", "needs an Intel CPU")),
                other => (false, other),
            };
            if !ok {
                return Some(why.to_string());
            }
        }
        self.privacy_blocker().or_else(|| crate::special::unavailable(self))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Applied,
    NotApplied,
    Partial,
}

fn legacy_service(id: &str, name: &str) -> bool {
    (id=="services_manual" && name=="StorSvc") || id == "services_trim" && matches!(name, "WerSvc" | "dmwappushservice" | "DPS" | "WdiServiceHost"
        | "WdiSystemHost" | "diagnosticshub.standardcollector.service" | "TrkWks" | "PcaSvc"
        | "WpcMonSvc" | "CscService" | "PhoneSvc" | "Fax")
}

fn reg_matches(op: &RegOp) -> bool {
    let Ok(cur) = reg::read_exact(op.hive, &op.path, &op.name) else { return false };
    cur == op.value
        || (cur.is_none() && op.absent_ok)
        || op.same_as.iter().any(|s| reg::read(s.hive, &s.path, &s.name).as_ref() == Some(&s.value))
        || crate::special::value_ok(op, cur.as_ref())
}

fn svc_matches(op: &SvcOp) -> Option<bool> {
    Some(match svc::get(&op.name) {
        // Switched off completely is more than "only when needed".
        Ok(Some(s)) => s == op.start || (op.start == Start::Manual && s == Start::Disabled),
        Ok(None) => return None,
        Err(_) => false,
    })
}

pub fn status(t: &Tweak) -> Status {
    status_details(t).0
}

/// The switch controls startup. A disabled service can keep running until reboot.
pub fn status_details(t: &Tweak) -> (Status, String) {
    if t.id == "services_trim" && t.svc.is_empty() { return (Status::Partial, String::new()); }
    if let Some(st) = crate::special::status(t) {
        return (st, String::new());
    }
    let mut details = String::new();
    let mut checks: Vec<_> = t.reg.iter().filter(|op| !op.extra).map(reg_matches).collect();
    for op in t.svc.iter().filter(|op| !op.extra) {
        if !t.service_privacy() {
            checks.extend(svc_matches(op));
            continue;
        }
        use crate::sys::l;
        let detail = match svc::inspect(&op.name) {
            Ok(Some((mode, state))) => {
                checks.push(mode == op.start);
                svc::describe(mode, state)
            }
            Ok(None) => l("не установлена", "not installed").into(),
            Err(e) => {
                checks.push(false);
                format!("{} ({e})", l("не удалось прочитать", "query failed"))
            }
        };
        details.push_str(&format!("\n{} · {detail}", op.name));
    }
    let st = if checks.is_empty() && t.reg.is_empty() && !t.svc.is_empty() {
        Status::NotApplied
    } else if checks.iter().all(|&b| b) {
        Status::Applied
    } else if checks.iter().any(|&b| b) {
        Status::Partial
    } else {
        Status::NotApplied
    };
    (st, details)
}

// ───────────────────────────── journal ─────────────────────────────

#[derive(Clone, Debug, Serialize, Deserialize)]
struct RegPrior {
    hive: Hive,
    path: String,
    name: String,
    key_existed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    new_parents: Option<usize>,
    old: Option<Value>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SvcPrior {
    name: String,
    old: Option<Start>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
enum Placement {
    Manual,
    Auto(Vec<RegPrior>), // Previous manual settings, empty when AutoAffinity was first.
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    placement: Option<Placement>,
    // Older journals did not record the user owning HKCU values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    user: Option<Vec<u8>>,
    reg: Vec<RegPrior>,
    svc: Vec<SvcPrior>,
}

/// Where the undo journal lives. Production: HKLM (admin-only). Tests: HKCU.
pub struct Journal {
    pub(crate) hive: Hive,
    pub(crate) path: String,
}

impl Default for Journal {
    fn default() -> Self {
        Journal { hive: Hive::Hklm, path: r"SOFTWARE\FerroTune\Journal".into() }
    }
}

impl Journal {
    fn checked_entry(&self,id:&str) -> Result<Option<Entry>, String> {
        let Some(key) = reg::Key::open(self.hive, &self.path, false)? else { return Ok(None) };
        match key.exact(id)? {
            None => Ok(None),
            Some(Value::Sz(s)) => {
                let entry: Entry = serde_json::from_str(&s).map_err(|e| e.to_string())?;
                if entry.user.is_some() && entry.user != crate::sys::current_user_sid() {
                    return Err(crate::sys::l("Исходные настройки сохранены другой учётной записью",
                        "Original settings belong to another Windows account").into());
                }
                Ok(Some(entry))
            }
            _ => Err("Invalid tweak journal".into()),
        }
    }

    pub fn protected_device_paths(&self) -> Result<Vec<String>, String> {
        let Some(key) = reg::Key::open(self.hive, &self.path, false)? else { return Ok(Vec::new()) };
        let mut names = Vec::new();
        key.collect_names(&mut names)?;
        let mut paths = Vec::new();
        for name in names {
            let Some(Value::Sz(json)) = key.exact(&name)? else { return Err(format!("Invalid journal: {name}")) };
            let entry: Entry = serde_json::from_str(&json).map_err(|e| format!("{name}: {e}"))?;
            if let Some(id) = name.to_ascii_uppercase().strip_prefix("IRQ:") {
                paths.push(format!(r"SYSTEM\CURRENTCONTROLSET\ENUM\{id}\"));
            }
            paths.extend(entry.reg.into_iter().map(|p| format!("{}\\", p.path.to_ascii_uppercase())));
        }
        Ok(paths)
    }

    fn load(&self, id: &str) -> Option<Entry> {
        match reg::read(self.hive, &self.path, id)? {
            Value::Sz(s) => serde_json::from_str(&s).ok(),
            _ => None,
        }
    }

    fn save(&self, id: &str, e: &Entry) -> Result<(), String> {
        let s = serde_json::to_string(e).map_err(|e| e.to_string())?;
        write_checked(self.hive, &self.path, id, Some(&Value::Sz(s)))
    }

    fn remove(&self, id: &str) -> Result<(), String> {
        write_checked(self.hive, &self.path, id, None)?;
        #[cfg(test)]
        if self.hive == Hive::Hkcu && self.path == format!(r"Software\FerroTune\TestStartupChanges{}", std::process::id()) {
            reg::delete_key_if_empty(self.hive, &self.path)?;
        }
        Ok(())
    }

    pub(crate) fn checked_has(&self, id: &str) -> Result<bool, String> {
        self.checked_entry(id).map(|entry| entry.is_some())
    }

    pub fn has(&self, id: &str) -> bool {
        self.load(id).is_some()
    }

    /// What a value was before `id` first changed it. None = `id` never touched it, Some(None) = it did not exist.
    pub fn before(&self, id: &str, path: &str, name: &str) -> Option<Option<Value>> {
        self.load(id)?.reg.into_iter().find(|p| p.path.eq_ignore_ascii_case(path) && p.name == name).map(|p| p.old)
    }

    /// Ids of everything that is changed right now (one journal entry each).
    pub fn ids(&self) -> Vec<String> {
        match reg::Key::open(self.hive, &self.path, false) {
            Ok(Some(k)) => k.value_names(),
            _ => Vec::new(),
        }
    }
}

fn snapshot(t: &Tweak) -> Result<Entry, String> {
    let user = if t.reg.iter().any(|op| op.hive == Hive::Hkcu) {
        Some(crate::sys::current_user_sid().ok_or("Cannot identify HKCU owner")?)
    } else { None };
    let mut reg = Vec::with_capacity(t.reg.len());
    for op in &t.reg {
        let key = reg::Key::open(op.hive, &op.path, false)?;
        let old = match &key {
            Some(k) => k.exact(&op.name)?,
            None if op.hive == Hive::Hklm && matches!(t.special.as_deref(), Some("usbpower" | "nicpower" | "nicflow" | "nicmod")) => return Err(op.path.clone()),
            None => None,
        };
        let new_parents = if key.is_none() && t.special.as_deref() == Some("browser") {
            let mut count = 0;
            for path in crate::browser::policy_parents(&op.path) {
                if reg::Key::open(op.hive, path, false)?.is_some() { break; }
                count += 1;
            }
            Some(count)
        } else { None };
        reg.push(RegPrior { hive: op.hive, path: op.path.clone(), name: op.name.clone(), key_existed: key.is_some(), new_parents, old });
    }
    let mut svc = Vec::new();
    for op in &t.svc {
        let old = svc::get(&op.name)?;
        match old {
            None => continue,
            Some(Start::Other(_)) => return Err(op.name.clone()),
            _ => (),
        }
        svc.push(SvcPrior { name: op.name.clone(), old });
    }
    if !t.svc.is_empty() && t.reg.is_empty() && svc.is_empty() {
        return Err("Diagnostic services unavailable".into());
    }
    Ok(Entry { placement: None, user, reg, svc })
}

fn restore(t: &Tweak, e: &Entry) -> Vec<String> {
    let mut errors = Vec::new();
    for p in &e.reg {
        // Only restore what this tweak declares (journal tampering guard).
        let legacy_policy = t.id == "telemetry" && p.hive == Hive::Hklm && p.name == "AllowTelemetry"
            && p.path == r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\DataCollection";
        let device = t.id.starts_with("irq:") || t.id.starts_with("nv_")
            || matches!(t.special.as_deref(), Some("nicpower" | "nicflow" | "nicmod" | "usbpower"));
        if !legacy_policy && !t.reg.iter().any(|op| op.hive == p.hive && op.path.eq_ignore_ascii_case(&p.path) && op.name.eq_ignore_ascii_case(&p.name)) {
            if device {
                errors.push(format!("{}: {} ({})", crate::sys::l(
                    "Устройство или параметр недоступны. Повторите откат после подключения",
                    "Device or setting unavailable. Reconnect it and retry undo"
                ), p.name, p.path));
            }
            continue;
        }
        let result = if device || t.exact_policy() {
            restore_exact(p)
        } else {
            write_checked(p.hive, &p.path, &p.name, p.old.as_ref())
        };
        if let Err(err) = result {
            errors.push(err);
        }
        if !p.key_existed {
            if let Err(err) = reg::delete_key_if_empty(p.hive, &p.path) { errors.push(err); }
            if t.special.as_deref() == Some("browser") {
                for parent in crate::browser::policy_parents(&p.path).take(p.new_parents.unwrap_or(0)) {
                    if let Err(err) = reg::delete_key_if_empty(p.hive, parent) { errors.push(err); }
                }
            }
        }
    }
    for p in &e.svc {
        if !(t.id=="services_trim" && p.name=="RetailDemo") && !legacy_service(&t.id, &p.name) && !t.svc.iter().any(|op| op.name == p.name) {
            continue;
        }
        if let Some(old) = p.old {
            if matches!(svc::get(&p.name),Ok(Some(now)) if now==old){continue}
            if let Err(err) = svc::set(&p.name, old) {
                errors.push(err);
            } else if t.service_privacy() && !matches!(svc::get(&p.name), Ok(Some(now)) if now == old) {
                errors.push(format!("{}: {}", p.name, crate::sys::l("не удалось вернуть тип запуска", "startup type restore failed")));
            }
        }
    }
    errors
}

fn restore_exact(p: &RegPrior) -> Result<(), String> {
    let Some(key) = reg::Key::open(p.hive, &p.path, true)? else {
        return if p.key_existed || p.old.is_some() { Err(p.path.clone()) } else { Ok(()) };
    };
    if key.exact(&p.name)? == p.old { return Ok(()); }
    match &p.old {
        Some(value) => key.set(&p.name, value)?,
        None => key.delete_value(&p.name)?,
    }
    if key.exact(&p.name)? != p.old {
        return Err(format!("Registry restore: {} {}", p.path, p.name));
    }
    Ok(())
}

pub(crate) fn write_checked(hive: Hive, path: &str, name: &str, want: Option<&Value>) -> Result<(), String> {
    if reg::read_exact(hive, path, name)?.as_ref() == want { return Ok(()); }
    reg::write(hive, path, name, want)?;
    if reg::read_exact(hive, path, name)?.as_ref() != want {
        return Err(format!("Registry verification: {path} {name}"));
    }
    Ok(())
}

fn write_target(t: &Tweak, snapshot: &Entry) -> Result<(), String> {
    for op in &t.reg {
        if t.id == "telemetry" && reg_matches(op) {continue}
        if op.hive == Hive::Hklm && matches!(t.special.as_deref(), Some("usbpower" | "nicpower" | "nicflow" | "nicmod")) {
            let key = reg::Key::open(op.hive, &op.path, true)?.ok_or_else(|| op.path.clone())?;
            if key.exact(&op.name)? == op.value { continue; }
            key.set(&op.name, op.value.as_ref().ok_or("Invalid device parameter")?)?;
            if key.exact(&op.name)? != op.value { return Err(format!("{}: {}",op.path,op.name)); }
        } else {
            write_checked(op.hive, &op.path, &op.name, op.value.as_ref())?;
        }
    }
    for op in &t.svc {
        if !snapshot.svc.iter().any(|s| s.name == op.name) {
            continue;
        }
        // Never turn a service someone disabled back to manual.
        if let Some(current) = svc::get(&op.name)? {
            if current==op.start || (current==Start::Disabled && op.start==Start::Manual) {continue}
            svc::set(&op.name, op.start)?;
            if svc::get(&op.name)? != Some(op.start){return Err(op.name.clone());}
        } else {
            return Err(op.name.clone());
        }
    }
    Ok(())
}

// The UI has independent workers for the catalogue, the device pages and the drivers.
static WRITER: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Apply a tweak. Saves the previous state first; on any failure rolls back.
pub fn apply(t: &Tweak, j: &Journal) -> Result<(), String> {
    let _lock = WRITER.lock().map_err(|_| "Tweak worker failed")?;
    apply_locked(t, j, None)
}

fn apply_locked(t: &Tweak, j: &Journal, placement: Option<Placement>) -> Result<(), String> {
    if t.id=="services_trim" && t.svc.iter().all(|op|matches!(svc::get(&op.name),Ok(None))) {
        return Err(crate::sys::l("Служба отсутствует. Доступен только откат.","Service missing. Undo only.").into());
    }
    if t.special.as_deref()==Some("defender") {
        return Err(crate::sys::l("Отключение защиты Windows заблокировано","Windows security changes are blocked").into());
    }
    if t.id=="amd_experience" && !matches!(svc::get("AUEPLauncher")?,Some(Start::Manual|Start::Automatic|Start::AutomaticDelayed|Start::Disabled)){
        return Err("Unsupported AMD service configuration".into());
    }
    if let Some(reason) = t.privacy_blocker() {
        return Err(reason);
    }
    crate::special::before_apply(t)?;
    // Re-applying keeps the original snapshot, so undo still returns to the real "before".
    let mut now = snapshot(t)?;
    now.placement = placement;
    let prior = j.checked_entry(&t.id)?;
    match prior.as_ref() {
        Some(old) => {
            let mut e = old.clone();
            // The tweak may have more to change than last time (a new FerroTune version, another
            // network card): remember the "before" of those values too, or undo would miss them.
            let (regs, svcs) = (e.reg.len(), e.svc.len());
            for p in &now.reg {
                if !e.reg.iter().any(|x| x.hive == p.hive && x.path.eq_ignore_ascii_case(&p.path) && x.name.eq_ignore_ascii_case(&p.name)) {
                    e.reg.push(p.clone());
                }
            }
            let mut updated = now.placement.is_some();
            if updated { e.placement = now.placement.clone(); }
            for p in &now.svc {
                if let Some(prev) = e.svc.iter_mut().find(|x| x.name.eq_ignore_ascii_case(&p.name)) {
                    if prev.old.is_none() { prev.old = p.old; updated = true; }
                } else {
                    e.svc.push(p.clone());
                }
            }
            if e.user.is_none() && now.user.is_some() { e.user = now.user.clone(); updated = true; }
            if updated || (regs, svcs) != (e.reg.len(), e.svc.len()) {
                j.save(&t.id, &e)?;
            }
        }
        None => j.save(&t.id, &now)?,
    }
    let written = write_target(t, &now);
    // Non-registry actions maintain separate recovery records for partial changes.
    let finalize = matches!(t.special.as_deref(), Some("timer" | "hibernate" | "nicpower" | "nicflow" | "nicmod"));
    let result = written.and_then(|()| if finalize { crate::special::after_apply(t) } else { Ok(()) });
    if let Err(err) = result {
        // Failed re-apply must return to the state immediately before this attempt.
        // Retain the expanded recovery journal if even one write could not be undone.
        let errors = restore(t, &now);
        if !errors.is_empty() {
            return Err(format!("{err}; {}: {}", crate::sys::l("Откат не завершён", "Rollback incomplete"), errors.join("; ")));
        }
        let reset = match prior {
            Some(old) => j.save(&t.id, &old),
            None => j.remove(&t.id),
        };
        reset.map_err(|e| format!("{err}; {e}"))?;
        return Err(err);
    }
    if finalize { return Ok(()); }
    let result = crate::special::after_apply(t);
    if prior.is_none() && now.reg.is_empty() && now.svc.is_empty() && crate::special::no_external_backup(t) {
        j.remove(&t.id).map_err(|e| match &result { Err(err) => format!("{err} | {e}"), Ok(()) => e })?;
    }
    result
}

#[derive(Clone, Copy)]
pub(crate) enum Batch { Manual, Auto, Repair, Edge }

/// The interrupt configuration and the two Edge policy groups are registry-only transactions.
/// Restore the immediate pre-batch state without consuming earlier undo points.
pub(crate) fn apply_batch(steps: &[Tweak], source: Batch, j: &Journal) -> Result<(), String> {
    let _lock = WRITER.lock().map_err(|_| "Tweak worker failed")?;
    let before = steps.iter().map(|t| {
        let valid = match source {
            Batch::Edge => matches!((t.id.as_str(), t.special.as_deref()), ("edge_debloat", None) | ("browser_edge", Some("browser"))),
            _ => (t.id.starts_with("irq:") || t.id == crate::reserve::ID) && t.special.is_none(),
        };
        if !valid || !t.svc.is_empty() { return Err("Unexpected registry operation".into()); }
        Ok((t, snapshot(t)?, j.checked_entry(&t.id)?))
    }).collect::<Result<Vec<_>, String>>()?;
    let mut changed = 0;
    let result = (|| {
        for (t, current, prior) in &before {
            let placement = match source {
                Batch::Manual => Some(Placement::Manual),
                Batch::Repair | Batch::Edge => None,
                Batch::Auto => match prior.as_ref().map(|e| &e.placement) {
                    Some(Some(Placement::Auto(_))) => None,
                    Some(_) => Some(Placement::Auto(current.reg.clone())),
                    None => Some(Placement::Auto(Vec::new())),
                },
            };
            apply_locked(t, j, placement)?;
            changed += 1;
        }
        Ok::<(), String>(())
    })();
    if let Err(mut err) = result {
        for (t, state, prior) in before[..changed].iter().rev() {
            let errors = restore(t, state);
            let reset = if errors.is_empty() {
                match prior { Some(old) => j.save(&t.id, old), None => j.remove(&t.id) }
            } else { Err(errors.join("; ")) };
            if let Err(e) = reset {
                err += &format!(" | {} {}: {e}", crate::sys::l("Не удалось откатить", "Rollback failed"), t.id);
            }
        }
        return Err(err);
    }
    Ok(())
}

/// Startup switches have a separate history. Switching back restores the original data and type.
pub(crate) fn startup_switch(hive: Hive, path: &str, on: bool, values: &[(&str, Option<Value>)],
                             enabled: impl Fn(Option<&Value>) -> Option<bool>) -> Result<(), String> {
    let _lock = WRITER.lock().map_err(|_| "Tweak worker failed")?;
    let name = values[0].0;
    #[cfg(not(test))]
    let journal_path = r"SOFTWARE\FerroTune\StartupChanges".to_string();
    #[cfg(test)]
    let journal_path = format!(r"Software\FerroTune\TestStartupChanges{}", std::process::id());
    let j = Journal { hive, path: journal_path };
    let id = format!(r"{path}\{name}");
    let invalid = || format!("{name}: {}", crate::sys::l("Параметр недоступен или задан политикой", "Setting unavailable or managed by policy"));
    let now = reg::read_exact(hive, path, name)?;
    if enabled(now.as_ref()).ok_or_else(invalid)? == on { return Ok(()); }
    let ops = values.iter().map(|(name, value)| RegOp {
        hive, path: path.into(), name: (*name).into(), value: value.clone(),
        undo: None, extra: false, absent_ok: false, same_as: Vec::new(),
    }).collect();
    let t = dyn_tweak(&id, name, ops);
    if let Some(prior) = j.checked_entry(&id)? {
        let old = prior.reg.iter().find(|p| p.hive == hive && p.name.eq_ignore_ascii_case(name)
            && p.path.eq_ignore_ascii_case(path)).ok_or_else(invalid)?;
        if enabled(old.old.as_ref()).ok_or_else(invalid)? == on {
            return undo_locked(&t, &j);
        }
        // Windows already restored the original switch outside FerroTune.
        j.remove(&id)?;
    }
    apply_locked(&t, &j, None)
}

/// AutoAffinity undo only. A manual layer keeps its original Undo All snapshot.
pub(crate) fn undo_affinity(t: &Tweak, j: &Journal, legacy: bool) -> Result<bool, String> {
    let _lock = WRITER.lock().map_err(|_| "Tweak worker failed")?;
    let Some(mut entry) = j.checked_entry(&t.id)? else { return Ok(false) };
    match entry.placement.take() {
        Some(Placement::Manual) => return Ok(false),
        None if !legacy => return Ok(false),
        Some(Placement::Auto(reg)) if !reg.is_empty() => {
            let errors = restore(t, &Entry { reg, svc: Vec::new(), user: entry.user.clone(), placement: None });
            if !errors.is_empty() { return Err(errors.join("; ")); }
            entry.placement = Some(Placement::Manual);
            j.save(&t.id, &entry)?;
        }
        _ => undo_locked(t, j)?,
    }
    Ok(true)
}

/// Built at run time for a device, not from the catalog.
fn is_one_off(id: &str) -> bool {
    id.starts_with("irq:") || id.starts_with("nv_") || id.starts_with(crate::browser::PREFIX) || id == crate::reserve::ID
}

/// Undo a tweak: exact restore from the journal, or catalog defaults if there is none.
pub fn undo(t: &Tweak, j: &Journal) -> Result<(), String> {
    let _lock = WRITER.lock().map_err(|_| "Tweak worker failed")?;
    undo_locked(t, j)
}

fn undo_locked(t: &Tweak, j: &Journal) -> Result<(), String> {
    crate::special::before_undo(t)?;
    let prior = j.checked_entry(&t.id)?;
    if prior.is_none() && t.needs_original() {
        return Err(crate::sys::l("Нет исходных настроек для отката", "Original settings unavailable").into());
    }
    let errors = match prior {
        Some(e) => restore(t, &e),
        // One-off tweaks (interrupts, driver keys) have no defaults: no journal entry means FerroTune
        // changed nothing, and writing "nothing" would erase the user's or the driver's own values.
        None if is_one_off(&t.id) => return Ok(()),
        None => {
            let mut errors = Vec::new();
            for op in &t.reg {
                if let Err(e) = write_checked(op.hive, &op.path, &op.name, op.undo.as_ref()) {
                    errors.push(e);
                }
            }
            for op in &t.svc {
                match svc::get(&op.name) {
                    Ok(Some(_)) => if let Err(e) = svc::set(&op.name, op.undo) { errors.push(e); },
                    Ok(None) => (),
                    Err(e) => errors.push(e),
                }
            }
            errors
        }
    };
    let mut errors = errors;
    if errors.is_empty() {
        if let Err(e) = crate::special::after_undo(t) { errors.push(e); }
    }
    if errors.is_empty() {
        j.remove(&t.id)
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_journal(name: &str) -> Journal {
        Journal { hive: Hive::Hkcu, path: format!(r"Software\FerroTune\TestJournal{name}") }
    }

    const P: &str = r"Software\FerroTune\TestTarget";

    fn fake(id: &str) -> Tweak {
        Tweak {
            id: id.into(),
            category: Category::System,
            level: Level::Safe,
            common: false,
            oneclick: false,
            restart: Restart::None,
            requires: vec![],
            tags: vec![],
            title_en: String::new(),
            title_ru: String::new(),
            desc_en: String::new(),
            desc_ru: String::new(),
            reg: vec![
                RegOp { hive: Hive::Hkcu, path: P.into(), name: "A".into(), value: Some(Value::Dword(0)), undo: None, extra: false, absent_ok: false, same_as: Vec::new() },
                RegOp { hive: Hive::Hkcu, path: format!(r"{P}\Sub"), name: "B".into(), value: Some(Value::Sz("x".into())), undo: None, extra: false, absent_ok: false, same_as: Vec::new() },
            ],
            svc: vec![],
            special: None,
            with: vec![],
        }
    }

    #[test]
    fn different_account_cannot_overwrite_or_restore_hkcu_snapshot() {
        let j = test_journal("Owner");
        let mut t = fake("user_test");
        t.reg.truncate(1);
        t.reg[0].path = format!(r"{P}Owner");
        let mut prior = snapshot(&t).unwrap();
        assert!(prior.user.is_some());
        prior.user = Some(vec![0]);
        j.save(&t.id, &prior).unwrap();
        assert!(apply(&t, &j).is_err());
        assert!(undo(&t, &j).is_err());
        assert!(j.has(&t.id));
        assert_eq!(reg::read(Hive::Hkcu, &t.reg[0].path, "A"), prior.reg[0].old);
        j.remove(&t.id).unwrap();
    }

    #[test]
    fn malformed_backup_never_falls_back_to_defaults() {
        let j = test_journal("Malformed");
        let mut t = fake("bad_backup");
        t.reg.truncate(1);
        t.reg[0].path = format!("{P}Malformed");
        let value = Value::Dword(9);
        reg::write(j.hive, &j.path, &t.id, Some(&value)).unwrap();
        assert!(apply(&t, &j).is_err());
        assert!(undo(&t, &j).is_err());
        assert_eq!(reg::read_exact(j.hive, &j.path, &t.id).unwrap(), Some(value));
        assert_eq!(reg::read_exact(j.hive, &t.reg[0].path, "A").unwrap(), None);
        j.remove(&t.id).unwrap();
    }

    #[test]
    fn timer_journals_task_manager_and_exclusions_are_not_automatic() {
        let c: Catalog = toml::from_str(CATALOG_TOML).unwrap();
        let get = |id: &str| c.tweak.iter().find(|t| t.id == id).unwrap();
        assert!(get("timer_res").reg.iter().any(|op| op.extra && op.path.ends_with(r"StartupApproved\Run") && op.name == "FerroTune Timer"));
        assert!(!get("shader_cache_av").oneclick && !get("shader_cache_av").common);
        for t in &c.tweak {
            if t.oneclick || t.common {
                assert!(t.level != Level::Risky);
            }
        }
    }

    #[test]
    fn sysmain_and_mpo_are_manual_only() {
        let all: Catalog = toml::from_str(CATALOG_TOML).unwrap();
        for id in ["sysmain_off", "mpo_off"] {
            let mut manual = all.tweak.iter().find(|t| t.id == id).unwrap().clone();
            assert!(!manual.oneclick && !manual.common);
            assert!(!all.tweak.iter().any(|t| t.with.contains(&manual.id)));
            manual.oneclick = true;
            assert!(!manual.for_one_click());
            manual.id = "alternate_id".into();
            assert!(!manual.for_one_click(), "operation also needs protection in a group");
        }
        for t in all.tweak.iter().filter(|t| t.oneclick) {
            assert!(t.for_one_click() && t.with.is_empty(), "{}", t.id);
        }
    }

    #[test]
    fn privacy_controls_are_manual_and_disjoint() {
        let all = catalog();
        let controls: Vec<_> = all.iter().filter(|t| t.privacy_control() && t.id != "telemetry").collect();
        assert_eq!(controls.len(), 12);
        for t in controls {
            assert!(!t.oneclick && !t.common && !all.iter().any(|x| x.with.contains(&t.id)));
            for op in &t.reg {
                assert_eq!(all.iter().flat_map(|x| &x.reg).filter(|x| x.hive == op.hive
                    && x.path.eq_ignore_ascii_case(&op.path) && x.name.eq_ignore_ascii_case(&op.name)).count(), 1, "{}", op.name);
            }
        }
        let diag = all.iter().find(|t| t.id == "system_diagnostics").unwrap();
        assert_eq!(diag.svc.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
            ["diagsvc", "wercplsupport", "TroubleshootingSvc"]);
        let expected = ["DiagTrack", "dmwappushservice", "WerSvc", "whesvc", "diagsvc", "wercplsupport",
            "TroubleshootingSvc", "DPS", "WdiServiceHost", "WdiSystemHost"];
        let tracked: Vec<_> = all.iter().filter(|t| t.service_privacy()).flat_map(|t| &t.svc).collect();
        assert_eq!(tracked.len(), expected.len());
        for name in expected {
            assert!(tracked.iter().any(|op| op.name == name && op.start == Start::Disabled));
            assert_eq!(all.iter().flat_map(|x| &x.svc).filter(|x| x.name.eq_ignore_ascii_case(name)).count(), 1);
        }
        let mut missing = diag.clone();
        for op in &mut missing.svc {
            op.name = "FerroTuneTestNonexistentService".into();
        }
        assert!(undo(&missing, &test_journal("PrivacyNoPrior")).is_err());
        assert_eq!(status(&missing), Status::NotApplied);
        assert!(missing.privacy_blocker().is_some());
        assert!(snapshot(&missing).is_err());
    }

    #[test]
    fn service_status_separates_startup_and_runtime() {
        use windows_sys::Win32::System::Services::{SERVICE_RUNNING, SERVICE_STOPPED, SERVICE_STOP_PENDING};
        let stopped = svc::describe(Start::Disabled, SERVICE_STOPPED);
        assert_ne!(stopped, svc::describe(Start::Disabled, SERVICE_RUNNING));
        assert_ne!(stopped, svc::describe(Start::Disabled, SERVICE_STOP_PENDING));
        assert_ne!(stopped, svc::describe(Start::Manual, SERVICE_STOPPED));
        assert_ne!(svc::describe(Start::Automatic, SERVICE_RUNNING), svc::describe(Start::AutomaticDelayed, SERVICE_RUNNING));
        for t in catalog().iter().filter(|t| t.service_privacy()) {
            let (_, details) = status_details(t);
            for op in &t.svc {
                assert!(details.contains(&op.name));
            }
        }
    }

    #[test]
    fn privacy_policy_round_trip() {
        let j = test_journal("PrivacyPolicies");
        for mut t in catalog().into_iter().filter(|t| t.privacy_control() && t.svc.is_empty()) {
            let path = format!(r"{P}Privacy\{}", t.id);
            for op in &mut t.reg {
                op.hive = Hive::Hkcu;
                op.path = path.clone();
            }
            if let Some(reason) = t.privacy_blocker() {
                println!("{}: {reason}", t.id);
                continue;
            }
            assert!(!t.reg.is_empty());
            let first = t.reg[0].name.clone();
            for original in [None, Some(Value::Sz("previous".into()))] {
                reg::write(Hive::Hkcu, &path, &first, original.as_ref()).unwrap();
                assert!(undo(&t, &j).is_err());
                assert_eq!(status(&t), Status::NotApplied);
                apply(&t, &j).unwrap();
                assert_eq!(status(&t), Status::Applied);
                if t.reg.len() > 1 {
                    reg::write(Hive::Hkcu, &path, &first, None).unwrap();
                    assert_eq!(status(&t), Status::Partial);
                }
                apply(&t, &j).unwrap();
                assert_eq!(status(&t), Status::Applied);
                undo(&t, &j).unwrap();
                assert!(!j.has(&t.id));
                for op in &t.reg {
                    let expected = if op.name == first { original.clone() } else { None };
                    assert_eq!(reg::read(Hive::Hkcu, &path, &op.name), expected);
                }
            }
            reg::write(Hive::Hkcu, &path, &first, None).unwrap();
            reg::delete_key_if_empty(Hive::Hkcu, &path).unwrap();
        }
        reg::delete_key_if_empty(Hive::Hkcu, &format!(r"{P}Privacy")).unwrap();
    }

    #[test]
    fn diagnostic_and_service_policy() {
        assert!(legacy_service("services_manual","StorSvc"));
        assert!(legacy_service("services_trim","DPS"));
        let all=catalog();
        let a=all.iter().find(|t|t.id=="amd_experience").unwrap();
        assert!(!a.oneclick && a.svc.len()==1 && a.svc[0].name=="AUEPLauncher");
        assert!(!legacy_service("print_off","DPS"));
        for t in catalog() {
            if t.id=="telemetry" {
                assert_eq!(t.reg.iter().filter(|o|o.name=="AllowTelemetry").count(),1);
                assert!(t.reg.iter().all(|o|o.same_as.is_empty()));
            }
            if matches!(t.id.as_str(),"services_manual"|"services_trim"|"print_off") {assert!(!t.oneclick);}
        }
    }

    #[test]
    fn catalog_parses_and_ids_unique() {
        let c = catalog();
        assert!(c.len() >= 10);
        let mut ids: Vec<_> = c.iter().map(|t| t.id.as_str()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), c.len());
        for t in &c {
            assert!(!t.reg.is_empty() || !t.svc.is_empty() || t.special.is_some(), "{} does nothing", t.id);
            for w in &t.with {
                assert!(c.iter().any(|x| &x.id == w), "{}: unknown with {w}", t.id);
            }
            assert!(!t.tags.is_empty(), "{} has no tags", t.id);
            for g in &t.tags {
                const KNOWN: &[&str] = &["fps", "input", "smooth", "aim", "privacy", "background", "look", "comfort", "junk", "stable", "disk"];
                assert!(KNOWN.contains(&g.as_str()), "{}: unknown tag {g}", t.id);
            }
        }
    }

    #[test]
    fn recommendations_restore_existing_and_missing_values() {
        let mut t = catalog().into_iter().find(|t| t.id == "no_recommended_apps").unwrap();
        assert!(!t.oneclick && t.reg.len() == 4);
        let j = test_journal("Recommendations");
        let path = format!(r"{P}Recommendations");
        for op in &mut t.reg {
            assert!(op.hive == Hive::Hkcu);
            op.path = path.clone();
        }
        let name = t.reg[1].name.clone();
        reg::write(Hive::Hkcu, &path, &name, Some(&Value::Dword(1))).unwrap();
        assert!(undo(&t, &j).is_err());
        apply(&t, &j).unwrap();
        apply(&t, &j).unwrap();
        assert_eq!(status(&t), Status::Applied);
        undo(&t, &j).unwrap();
        for op in &t.reg {
            assert_eq!(reg::read(Hive::Hkcu, &path, &op.name), (op.name == name).then_some(Value::Dword(1)));
        }
        reg::write(Hive::Hkcu, &path, &name, None).unwrap();
        reg::delete_key_if_empty(Hive::Hkcu, &path).unwrap();
    }

    /// A cancelled affinity search undoes before anything was applied: the device's own values must stay.
    #[test]
    fn undo_without_journal_keeps_device_values() {
        let j = test_journal("OneOff");
        let mut t = fake("irq:TEST");
        let path = format!(r"{P}OneOff");
        t.reg.truncate(1);
        t.reg[0].path = path.clone();
        reg::write(Hive::Hkcu, &path, "A", Some(&Value::Dword(7))).unwrap();
        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, &path, "A"), Some(Value::Dword(7)));
        reg::write(Hive::Hkcu, &path, "A", None).unwrap();
        let _ = reg::delete_key_if_empty(Hive::Hkcu, &path);
    }

    /// Applied by an older version with fewer values, applied again, undone: the new values go back too.
    #[test]
    fn undo_covers_values_added_later() {
        let j = test_journal("Grow");
        let path = format!(r"{P}Grow");
        let mut t = fake("grow");
        t.reg.iter_mut().for_each(|o| o.path = path.clone());
        let mut old = t.clone();
        old.reg.truncate(1);
        reg::write(Hive::Hkcu, &path, "A", Some(&Value::Dword(7))).unwrap();
        reg::write(Hive::Hkcu, &path, "B", Some(&Value::Sz("mine".into()))).unwrap();
        apply(&old, &j).unwrap();
        apply(&t, &j).unwrap();
        assert_eq!(status(&t), Status::Applied);
        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, &path, "A"), Some(Value::Dword(7)));
        assert_eq!(reg::read(Hive::Hkcu, &path, "B"), Some(Value::Sz("mine".into())));
        for n in ["A", "B"] {
            reg::write(Hive::Hkcu, &path, n, None).unwrap();
        }
        let _ = reg::delete_key_if_empty(Hive::Hkcu, &path);
    }

    /// The network tweaks on test keys: on, then off gives back exactly what was there
    /// (a value that was missing is missing again). No adapter is touched or restarted.
    #[test]
    fn manual_device_switches() {
        let list = catalog();
        for id in ["usb_power", "nic_power", "nic_flow_control", "ipv4_only"] {
            let t = list.iter().find(|t| t.id == id).unwrap();
            assert!(!t.oneclick);
            if id == "ipv4_only" {
                assert!(t.desc_ru.contains("принтер") && t.desc_en.contains("printer"));
            }
        }
    }

    #[test]
    fn flow_control_is_independent() {
        let t = catalog().into_iter().find(|t| t.id == "nic_flow_control").unwrap();
        assert_eq!(t.special.as_deref(), Some("nicflow"));
        assert_eq!(t.reg.len(), crate::nic::off_ops(crate::nic::FLOW_CONTROL).len());
        assert!(t.reg.iter().all(|op| op.name == "*FlowControl" && op.value == Some(Value::Sz("0".into()))));
        assert!(!crate::nic::POWER.contains(&"*FlowControl"));
        assert!(!crate::nic::MODERATION.contains(&"*FlowControl"));
    }

    #[test]
    fn usb_diagnostics() {
        let t = catalog().into_iter().find(|t| t.id == "usb_power").unwrap();
        let description = crate::nic::usb_description(&t);
        eprintln!("USB {:?} · {} settings · {description}", status(&t), t.reg.len());
        assert!(t.reg.iter().all(|op| matches!(op.name.as_str(), "EnhancedPowerManagementEnabled"
            | "SelectiveSuspendEnabled" | "SelectiveSuspendOn" | "IdleInWorkingState" | "WaitWakeEnabled")));
        if let Some(op) = t.reg.iter().find(|op| reg::read(op.hive, &op.path, &op.name) != op.value) {
            assert!(description.contains(&op.name));
        }
    }

    #[test]
    fn cleanup_protects_non_usb_journals() {
        let j = test_journal("TreeCleanup");
        let mut t = fake("irq:HID\\VID_1234\\1");
        t.svc.clear();
        j.save(&t.id, &snapshot(&t).unwrap()).unwrap();
        let paths = j.protected_device_paths().unwrap();
        j.remove(&t.id).unwrap();
        assert!(paths.contains(&r"SYSTEM\CURRENTCONTROLSET\ENUM\HID\VID_1234\1\".to_string()));
        assert!(paths.contains(&format!("{}\\", P.to_ascii_uppercase())));
    }

    #[test]
    fn usb_restores_first_snapshot_after_reapply() {
        let j = test_journal("UsbExact");
        let mut t = fake("usb_power");
        t.special = Some("usbpower".into());
        t.svc.clear();
        t.reg.truncate(1);
        let path = format!("{P}UsbExact");
        t.reg[0].path = path.clone();
        let name = t.reg[0].name.clone();
        for old in [Some(Value::Binary(vec![1, 7])), Some(Value::Dword(9)), Some(Value::Sz("2".into())), None] {
            reg::write(Hive::Hkcu, &path, &name, old.as_ref()).unwrap();
            apply(&t, &j).unwrap();
            apply(&t, &j).unwrap();
            undo(&t, &j).unwrap();
            assert_eq!(reg::read(Hive::Hkcu, &path, &name), old);
            assert!(!j.has("usb_power"));
        }
    }

    #[test]
    fn usb_undo_requires_snapshot() {
        let j = test_journal("UsbUndo");
        let mut t = fake("usb_power");
        t.special = Some("usbpower".into());
        t.svc.clear();
        t.reg.truncate(1);
        t.reg[0].path = format!("{P}UsbUndo");
        t.reg[0].value = Some(Value::Binary(vec![0]));
        let op = &t.reg[0];
        let read = || reg::read(op.hive, &op.path, &op.name);
        let original = read();
        assert!(undo(&t, &j).is_err());
        assert_eq!(read(), original);
        apply(&t, &j).unwrap();
        assert_eq!(read(), op.value);
        undo(&t, &j).unwrap();
        assert_eq!(read(), original);
    }

    #[test]
    fn undo_does_not_recreate_disappeared_device_keys() {
        let j = test_journal("LostDevice");
        let mut t = fake("irq:test");
        t.reg.truncate(1);
        let path = format!("{P}Lost{}", std::process::id());
        t.reg[0].path = path.clone();
        assert!(!reg::key_exists(Hive::Hkcu, &path));
        reg::write(Hive::Hkcu, &path, "A", Some(&Value::Dword(7))).unwrap();
        apply(&t, &j).unwrap();
        reg::write(Hive::Hkcu, &path, "A", None).unwrap();
        reg::delete_key_if_empty(Hive::Hkcu, &path).unwrap();
        assert!(undo(&t, &j).is_err() && j.has(&t.id));
        assert!(!reg::key_exists(Hive::Hkcu, &path));
        reg::Key::create(Hive::Hkcu, &path).unwrap();
        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, &path, "A"), Some(Value::Dword(7)));
        reg::write(Hive::Hkcu, &path, "A", None).unwrap();
        reg::delete_key_if_empty(Hive::Hkcu, &path).unwrap();
        reg::delete_key_if_empty(j.hive, &j.path).unwrap();
    }

    #[test]
    fn network_tweak_round_trip() {
        let j = test_journal("Nic");
        let path = format!(r"{P}Nic");
        let op = |name: &str| RegOp {
            hive: Hive::Hkcu,
            path: path.clone(),
            name: name.into(),
            value: Some(Value::Sz("0".into())),
            undo: Some(Value::Sz("1".into())),
            extra: false,
            absent_ok: false,
            same_as: Vec::new(),
        };
        let mut t = fake("nic_test");
        t.special = Some("nicpower".into());
        t.svc.clear();
        t.reg = vec![op("*EEE"), op("PowerSavingMode")];
        reg::write(Hive::Hkcu, &path, "*EEE", Some(&Value::Sz("1".into()))).unwrap();
        assert_eq!(status(&t), Status::NotApplied);
        apply(&t, &j).unwrap();
        assert_eq!(status(&t), Status::Applied);
        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, &path, "*EEE"), Some(Value::Sz("1".into())));
        assert_eq!(reg::read(Hive::Hkcu, &path, "PowerSavingMode"), None);
        assert!(!j.has(&t.id));
        reg::write(Hive::Hkcu, &path, "*EEE", None).unwrap();
        let _ = reg::delete_key_if_empty(Hive::Hkcu, &path);
    }

    #[test]
    fn flow_control_keeps_snapshot_until_adapter_returns() {
        let j = test_journal("Flow");
        let mut t = fake("nic_flow_control");
        t.special = Some("nicflow".into());
        t.reg.truncate(1);
        let path = format!("{P}Flow");
        let name = "*FlowControl";
        t.reg[0].path = path.clone();
        t.reg[0].name = name.into();
        t.reg[0].value = Some(Value::Sz("0".into()));
        for old in [Some(Value::Sz("3".into())), Some(Value::Sz("0".into())), None] {
            reg::write(Hive::Hkcu, &path, name, old.as_ref()).unwrap();
            assert!(undo(&t, &j).is_err());
            assert_eq!(reg::read(Hive::Hkcu, &path, name), old);
            apply(&t, &j).unwrap();
            apply(&t, &j).unwrap();
            assert_eq!(reg::read(Hive::Hkcu, &path, name), t.reg[0].value);
            let mut disconnected = t.clone();
            disconnected.reg.clear();
            assert!(undo(&disconnected, &j).is_err());
            assert!(j.has(&t.id));
            undo(&t, &j).unwrap();
            assert_eq!(reg::read(Hive::Hkcu, &path, name), old);
            assert!(!j.has(&t.id));
        }
        let _ = reg::delete_key_if_empty(Hive::Hkcu, &path);
    }

    #[test]
    fn automatic_undo_respects_prior_and_later_manual_settings() {
        use Batch::*;
        for id in ["irq:test-net", crate::reserve::ID] {
            let j = test_journal("AutoUndo");
            let path = format!(r"{P}AutoUndo");
            let mut t = fake(id);
            t.reg.truncate(1);
            t.reg[0].path = path.clone();
            let set = |t: &mut Tweak, value: Option<u32>, source| {
                t.reg[0].value = value.map(Value::Dword);
                apply_batch(std::slice::from_ref(t), source, &j).unwrap();
            };
            let current = || reg::read_exact(j.hive, &path, "A").unwrap();
            set(&mut t, Some(4), Manual);
            assert!(!undo_affinity(&t, &j, true).unwrap());
            set(&mut t, Some(8), Auto);
            set(&mut t, None, Auto);
            assert_eq!(current(), None);
            assert!(undo_affinity(&t, &j, false).unwrap());
            assert_eq!(current(), Some(Value::Dword(4)));
            assert!(!undo_affinity(&t, &j, true).unwrap());
            set(&mut t, Some(2), Auto);
            set(&mut t, Some(1), Manual);
            assert!(!undo_affinity(&t, &j, true).unwrap());
            assert_eq!(current(), Some(Value::Dword(1)));
            undo(&t, &j).unwrap();
            assert_eq!(current(), None);
            set(&mut t, Some(16), Auto);
            set(&mut t, Some(16), Repair);
            assert!(undo_affinity(&t, &j, false).unwrap());
            assert_eq!(current(), None);
            assert!(!j.has(id));
            reg::delete_key_if_empty(j.hive, &j.path).unwrap();
        }
    }

    #[test]
    fn edge_group_failure_keeps_existing_policy() {
        let j = test_journal("EdgeBatch");
        let mut base = fake("edge_debloat");
        let path = format!(r"{P}EdgeBatch");
        base.reg.truncate(1);
        base.reg[0].path = path.clone();
        let mut extra = fake("browser_edge");
        extra.special = Some("browser".into());
        extra.reg.truncate(1);
        extra.reg[0].path = format!(r"{}\{}", path, "X".repeat(300));
        reg::write(j.hive, &path, "A", Some(&Value::Dword(42))).unwrap();
        assert!(apply_batch(&[base, extra], Batch::Edge, &j).is_err());
        assert_eq!(reg::read(j.hive, &path, "A"), Some(Value::Dword(42)));
        assert!(j.ids().is_empty());
        reg::write(j.hive, &path, "A", None).unwrap();
        reg::delete_key_if_empty(j.hive, &path).unwrap();
        reg::delete_key_if_empty(j.hive, &j.path).unwrap();
    }

    #[test]
    fn failed_device_batch_keeps_prior_state_and_undo() {
        let j = test_journal("DeviceBatch");
        let path = format!(r"{P}Batch");
        let mut a = fake("irq:test-a");
        a.reg.truncate(1);
        a.reg[0].path = path.clone();
        reg::write(j.hive, &path, "A", Some(&Value::Dword(7))).unwrap();
        apply(&a, &j).unwrap();
        a.reg[0].value = Some(Value::Dword(2));
        let mut b = fake("irq:test-b");
        b.reg.truncate(1);
        b.reg[0].path = format!(r"{}\{}", path, "X".repeat(300));
        assert!(apply_batch(&[a.clone(), b], Batch::Auto, &j).is_err());
        assert_eq!(reg::read(j.hive, &path, "A"), Some(Value::Dword(0)));
        undo(&a, &j).unwrap();
        assert_eq!(reg::read(j.hive, &path, "A"), Some(Value::Dword(7)));
        reg::write(j.hive, &path, "A", None).unwrap();
        reg::delete_key_if_empty(j.hive, &path).unwrap();
        reg::delete_key_if_empty(j.hive, &j.path).unwrap();
    }

    #[test]
    fn failure_preserves_recovery_journal() {
        let j = test_journal("FlowError");
        let mut t = fake("flow_error");
        t.special = Some("nicflow".into());
        let path = format!("{P}FlowError");
        t.reg[0].path = path.clone();
        // Simulate an adapter disappearing before the second registry write.
        let mut missing = t.reg.pop().unwrap();
        missing.path = format!(r"{}\{}", path, "X".repeat(300));
        reg::write(Hive::Hkcu, &path, "A", Some(&Value::Dword(7))).unwrap();
        apply(&t, &j).unwrap();
        let mut broken = t.clone();
        broken.reg.push(missing);
        assert!(apply(&broken, &j).is_err());
        assert_eq!(reg::read(Hive::Hkcu, &path, "A"), t.reg[0].value);
        assert_eq!(j.before(&t.id, &path, "A"), Some(Some(Value::Dword(7))));
        let _ = undo(&t, &j);
        assert_eq!(reg::read(Hive::Hkcu, &path, "A"), Some(Value::Dword(7)));
        j.remove(&t.id).unwrap();
        reg::write(Hive::Hkcu, &path, "A", None).unwrap();
        let _ = reg::delete_key_if_empty(Hive::Hkcu, &path);
    }

    /// Wi-Fi and Bluetooth are separate, share no service, and never come with one click.
    #[test]
    fn radio_tweaks_are_separate() {
        let c = catalog();
        let get = |id: &str| c.iter().find(|t| t.id == id).unwrap();
        let (w, b) = (get("wifi_off"), get("bluetooth_off"));
        assert!(!w.oneclick && !b.oneclick && !w.common && !b.common);
        assert!(w.svc.iter().all(|x| !b.svc.iter().any(|y| y.name == x.name)));
        for t in [w, b] {
            for s in &t.svc {
                assert!(!c.iter().any(|o| o.id != t.id && o.svc.iter().any(|x| x.name == s.name)), "{} in two tweaks", s.name);
                eprintln!("{}: {:?}", s.name, svc::get(&s.name));
            }
            eprintln!("{}: {:?}, blocked: {:?}", t.id, status(t), t.unavailable(&crate::hw::detect()));
        }
    }

    /// 4 cores: interrupt moderation stays on. 6 cores: allowed.
    #[test]
    fn moderation_needs_cores() {
        let mut hw = crate::hw::detect();
        let mut t = fake("cores");
        t.requires = vec!["cores6".into()];
        t.special = None;
        hw.cores = 4;
        assert!(t.unavailable(&hw).is_some());
        hw.cores = 6;
        assert!(t.unavailable(&hw).is_none());
        assert!(catalog().iter().any(|t| t.id == "windowed_games" && !t.oneclick));
        assert!(catalog().iter().any(|t| t.id == "nic_moderation" && t.requires.iter().any(|r| r == "cores6") && !t.oneclick));
    }

    #[test]
    fn apply_then_undo_restores_exact_state() {
        let j = test_journal("A");
        let t = fake("roundtrip");
        // Before: A exists with 7, Sub key does not exist.
        reg::write(Hive::Hkcu, P, "A", Some(&Value::Dword(7))).unwrap();
        assert_eq!(status(&t), Status::NotApplied);

        apply(&t, &j).unwrap();
        assert_eq!(status(&t), Status::Applied);
        assert!(j.has("roundtrip"));
        // Re-apply must not overwrite the original snapshot.
        apply(&t, &j).unwrap();

        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, P, "A"), Some(Value::Dword(7)));
        assert!(!reg::key_exists(Hive::Hkcu, &format!(r"{P}\Sub")), "created key must be removed");
        assert!(!j.has("roundtrip"));

        reg::write(Hive::Hkcu, P, "A", None).unwrap();
        reg::delete_key_if_empty(Hive::Hkcu, P).unwrap();
        let _ = reg::delete_key_if_empty(Hive::Hkcu, r"Software\FerroTune\TestJournalA");
    }

    #[test]
    fn tampered_journal_cannot_touch_undeclared_values() {
        let j = test_journal("B");
        let t = fake("tamper");
        let evil = Entry {
            placement: None,
            user: None,
            reg: vec![RegPrior {
                hive: Hive::Hkcu,
                path: r"Software\FerroTune\TestEvil".into(),
                name: "Run".into(),
                key_existed: true,
                new_parents: None,
                old: Some(Value::Sz("calc.exe".into())),
            }],
            svc: vec![],
        };
        j.save("tamper", &evil).unwrap();
        undo(&t, &j).unwrap();
        assert_eq!(reg::read(Hive::Hkcu, r"Software\FerroTune\TestEvil", "Run"), None);
        let _ = reg::delete_key_if_empty(Hive::Hkcu, r"Software\FerroTune\TestJournalB");
    }

    /// `FERROTUNE_STATUS_TEST=id1,id2 cargo test live_status -- --nocapture`: read-only status of tweaks.
    #[test]
    fn live_status() {
        let Ok(ids) = std::env::var("FERROTUNE_STATUS_TEST") else { return };
        for t in catalog().iter().filter(|t| ids.split(',').any(|i| i == t.id)) {
            let (st, details) = status_details(t);
            eprintln!("{}: {st:?}{details}", t.id);
        }
    }

    /// `FERROTUNE_AUDIT=1 cargo test tweak_audit -- --nocapture`: every tweak, its status and each setting
    /// as it is on this PC (read-only).
    #[test]
    fn tweak_audit() {
        if std::env::var("FERROTUNE_AUDIT").is_err() {
            return;
        }
        for t in catalog() {
            eprintln!("== {} [{:?}] special={:?}", t.id, status(&t), t.special);
            for op in &t.reg {
                let now = reg::read(op.hive, &op.path, &op.name);
                let ok = now == op.value;
                eprintln!("   {} {:?} {}\\{} = {:?} (want {:?}){}", if ok { "ok " } else { "-- " }, op.hive, op.path, op.name, now, op.value, if op.extra { " extra" } else { "" });
            }
            for op in &t.svc {
                let now = svc::get(&op.name);
                eprintln!("   {} svc {} = {:?} (want {:?})", if svc_matches(op)==Some(true) { "ok " } else { "-- " }, op.name, now, op.start);
            }
        }
    }
}
