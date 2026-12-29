use super::quarantine::{check, local, safe, stamp, Object};
use super::*;
use std::{
    collections::HashSet, fs, os::windows::fs::MetadataExt, path::Path, sync::atomic::AtomicBool,
};

pub(super) struct Finding {
    pub label: String,
    pub object: Option<Object>,
}
fn found(
    out: &mut Vec<Finding>,
    path: String,
    bytes: Option<u64>,
    reason: &str,
    object: Option<Object>,
) {
    let level = if object.is_some() {
        l("Подтверждено", "Confirmed")
    } else {
        l("Проверить · защищено", "Review · protected")
    };
    let size = bytes
        .map(|n| format!("{n} B"))
        .unwrap_or_else(|| "—".into());
    out.push(Finding {
        label: format!("{level} · {size} · {reason}\n{path}"),
        object,
    })
}
fn env(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_default()
}
fn lower(p: &Path) -> PathBuf {
    PathBuf::from(p.to_string_lossy().to_lowercase())
}
pub(super) fn inside(p: &Path, root: &Path) -> bool {
    local(p) && local(root) && root.file_name().is_some() && lower(p).starts_with(lower(root))
}
fn exe(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}
fn belongs(r: &Entry, p: &Path) -> bool {
    inside(p, &r.root) && exe(p)
}
// Sharing an install directory alone does not establish ownership of another EXE.
fn registered_image(r: &Entry, path: &Path) -> bool {
    belongs(r, path) && r.icon.iter().chain(autoruns::image_of(&r.cmd).iter())
        .any(|p| lower(p) == lower(path))
}
fn segment(s: &str) -> bool {
    !s.is_empty() && !s.contains(['\\', '/', ':']) && !s.ends_with(['.', ' '])
}
fn private_location(r: &Entry) -> bool {
    if !local(&r.root) || r.app || r.msi || crate::sys::other_account() {
        return false;
    }
    let leaf = r
        .root
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase();
    if leaf.is_empty()
        || [
            "common files",
            "windowsapps",
            "modifiablewindowsapps",
            "microsoft",
            "microsoft.net",
            "microsoft shared",
            "internet explorer",
            "reference assemblies",
            "dotnet",
            "shared",
            "drivers",
            "windows mail",
        ]
        .contains(&leaf.as_str())
        || leaf.starts_with("windows ")
    {
        return false;
    }
    let product = r.name.to_lowercase();
    if [
        "redistributable",
        "runtime",
        "framework",
        "driver",
        "shared component",
        "windows sdk",
        "windows update",
        "security update",
    ]
    .iter()
    .any(|s| product.contains(s))
    {
        return false;
    }
    if r.hive == Hive::Hkcu
        && r.root
            .parent()
            .is_some_and(|p| lower(p) == lower(&env("LOCALAPPDATA")))
    {
        // Some per-user installers put the application directly under LocalAppData.
        return ![
            "programs",
            "temp",
            "packages",
            "apps",
            "application data",
            "cache",
            "microsoft",
            "local",
            "connecteddevicesplatform",
        ]
        .contains(&leaf.as_str())
            && leaf == r.name.to_lowercase()
            && !r.publisher.is_empty()
            && r.icon.as_ref().is_some_and(|p| belongs(r, p));
    }
    let bases = if r.hive == Hive::Hklm {
        vec![env("ProgramFiles"), env("ProgramFiles(x86)")]
    } else {
        vec![env("LOCALAPPDATA").join("Programs")]
    };
    bases.iter().any(|base| {
        if !inside(&r.root, base) {
            return false;
        }
        let root = lower(&r.root);
        let Ok(rel) = root.strip_prefix(lower(base)) else {
            return false;
        };
        let vendor = rel
            .components()
            .next()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .unwrap_or_default();
        rel.components().count() == 1
            || (rel.components().count() == 2
                && !vendor.is_empty()
                && vendor == r.publisher.to_lowercase()
                && !["microsoft", "common files", "windowsapps"].contains(&vendor.as_str()))
    })
}
fn missing_registration_target(r: &Entry) -> bool {
    !r.app
        && !r.msi
        && !r.publisher.is_empty()
        && private_location(r)
        && matches!(r.root.try_exists(), Ok(false))
        && r.root.parent().is_some_and(|p| safe(p).is_ok())
        && (r.cmd.is_empty() || autoruns::image_of(&r.cmd).is_some_and(|exe| belongs(r, &exe)))
}
fn proof(r: &Entry) -> bool {
    if !private_location(r) {
        return false;
    }
    // A directory guessed from a single icon or command cannot prove its own ownership.
    if r.inferred {
        let command = autoruns::image_of(&r.cmd);
        return r.icon.as_ref().zip(command.as_ref()).is_some_and(|(icon, cmd)| {
            belongs(r, icon) && belongs(r, cmd) && lower(icon) != lower(cmd)
        });
    }
    if r.icon
        .iter()
        .chain(autoruns::image_of(&r.cmd).iter())
        .any(|p| belongs(r, p))
    {
        return true;
    }
    if r.publisher.is_empty() || safe(&r.root).is_err() {
        return false;
    }
    fs::read_dir(&r.root)
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let p = e.path();
            exe(&p)
                && safe(&p).is_ok()
                && autoruns::version_info(&p)
                    .0
                    .eq_ignore_ascii_case(&r.publisher)
        })
}
type Registration = (Hive, String, PathBuf);
fn shared_roots(cancel: &AtomicBool) -> Result<Vec<Registration>, String> {
    let mut paths = Vec::new();
    for hive in [Hive::Hklm, Hive::Hkcu] {
        for branch in ["SOFTWARE", r"SOFTWARE\WOW6432Node"] {
            let base = format!(r"{branch}\Microsoft\Windows\CurrentVersion");
            if let Some(key) = reg::Key::open(hive, &format!(r"{base}\SharedDLLs"), false)? {
                let mut names = Vec::new();
                key.collect_names(&mut names)?;
                paths.extend(
                    names
                        .into_iter()
                        .map(|n| (hive, String::new(), PathBuf::from(n))),
                );
            }
            let arp = format!(r"{base}\Uninstall");
            let Some(k) = reg::Key::open(hive, &arp, false)? else {
                continue;
            };
            for sub in k.checked_subkeys()? {
                check(cancel)?;
                let path = format!(r"{arp}\{sub}");
                let Some(item) = reg::Key::open(hive, &path, false)? else {
                    continue;
                };
                for field in ["InstallLocation", "DisplayIcon", "UninstallString"] {
                    if let Some(Value::Sz(v) | Value::ExpandSz(v)) = item.get(field)? {
                        let file = if field == "InstallLocation" {
                            Some(PathBuf::from(v.trim_matches('"')))
                        } else {
                            autoruns::image_of(&v)
                        };
                        if let Some(p) = file.filter(|p| local(p)) {
                            paths.push((hive, path.clone(), p))
                        }
                    }
                }
            }
        }
    }
    Ok(paths)
}
fn shared(r: &Entry, paths: &[Registration]) -> bool {
    paths.iter().any(|(h, k, p)| {
        (*h != r.hive || !k.eq_ignore_ascii_case(&r.key))
            && (inside(&r.root, p) || inside(p, &r.root))
    })
}
fn registration(r: &Entry, out: &mut Vec<Finding>, allowed: bool) -> Result<(), String> {
    let Some(k) = reg::Key::open(r.hive, &r.key, false)? else {
        return Ok(());
    };
    let mut names = Vec::new();
    k.collect_names(&mut names)?;
    names.sort();
    let mut values = Vec::new();
    let mut bytes = 0;
    for n in names {
        let v = k.exact(&n)?.ok_or("Registration changed")?;
        bytes += v.encode().1.len() as u64;
        values.push((n, v));
    }
    let obj = (allowed && k.checked_subkeys()?.is_empty() && bytes < 512 * 1024).then(|| Object::Registry {
        hive: r.hive,
        key: r.key.clone(),
        values,
        leaf: true,
    });
    found(
        out,
        format!(r"{:?}\{}", r.hive, r.key),
        Some(bytes),
        &format!("Uninstall · {} · {}", r.name, r.publisher),
        obj,
    );
    Ok(())
}
fn folder(
    path: &Path,
    allowed: bool,
    reason: &str,
    out: &mut Vec<Finding>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    check(cancel)?;
    if !local(path) || matches!(path.try_exists(), Ok(false)) {
        return Ok(());
    }
    match stamp(path, cancel) {
        Ok(s) => found(
            out,
            path.display().to_string(),
            Some(s.bytes),
            reason,
            allowed.then(|| Object::Path(path.to_owned(), s)),
        ),
        Err(e) => {
            check(cancel)?;
            found(out, path.display().to_string(), None, &e, None)
        }
    }
    Ok(())
}
fn data_dirs(r: &Entry, out: &mut Vec<Finding>, cancel: &AtomicBool) -> Result<(), String> {
    let user = env("USERPROFILE");
    let app = env("LOCALAPPDATA");
    if r.app {
        if segment(&r.cmd) {
            folder(
                &app.join("Packages").join(&r.cmd),
                false,
                "Appx · PackageFamilyName",
                out,
                cancel,
            )?
        }
        return Ok(());
    }
    let mut names = HashSet::from([r.name.clone()]);
    if let Some(id) = r.key.rsplit('\\').next().filter(|s| guid(s)) {
        names.insert(id.to_string());
    }
    if let Some(icon) = &r.icon {
        if let Some(name) = icon.file_stem() {
            names.insert(name.to_string_lossy().into_owned());
        }
    }
    if let Some(leaf) = r.root.file_name() {
        names.insert(leaf.to_string_lossy().into_owned());
    }
    for base in [
        env("ProgramFiles"),
        env("ProgramFiles(x86)"),
        env("ProgramData"),
        app,
        user.join(r"AppData\LocalLow"),
        env("APPDATA"),
        user.join("Documents"),
        user.join("Saved Games"),
        user,
    ] {
        for name in names.iter().filter(|n| segment(n) && n.len() >= 3) {
            let mut paths = vec![base.join(name)];
            if segment(&r.publisher) {
                paths.push(base.join(&r.publisher).join(name))
            }
            for path in paths {
                if lower(&path) != lower(&r.root) {
                    folder(
                        &path,
                        false,
                        l(
                            "Совпало имя папки, принадлежность приложению не подтверждена",
                            "Folder name match only, app ownership unverified",
                        ),
                        out,
                        cancel,
                    )?
                }
            }
        }
    }
    Ok(())
}
fn links(
    rows: &[Entry],
    allowed: &[bool],
    out: &mut Vec<Finding>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    for (base, machine) in [
        (env("APPDATA").join(r"Microsoft\Windows\Start Menu"), false),
        (
            env("ProgramData").join(r"Microsoft\Windows\Start Menu"),
            true,
        ),
        (env("USERPROFILE").join("Desktop"), false),
        (env("PUBLIC").join("Desktop"), true),
    ] {
        let mut stack = vec![base];
        while let Some(dir) = stack.pop() {
            check(cancel)?;
            if safe(&dir).is_err() {
                continue;
            }
            let Ok(items) = fs::read_dir(dir) else {
                continue;
            };
            for item in items.flatten() {
                check(cancel)?;
                let path = item.path();
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                if meta.file_attributes() & 0x400 != 0 {
                    continue;
                }
                if meta.is_dir() {
                    stack.push(path);
                    continue;
                }
                if meta.len() > 1024 * 1024
                    || !path
                        .extension()
                        .is_some_and(|s| s.eq_ignore_ascii_case("lnk"))
                {
                    continue;
                }
                let Some(exe) = autoruns::lnk_target(&path) else {
                    continue;
                };
                if let Some(i) = rows.iter().position(|r| belongs(r, &exe)) {
                    folder(
                        &path,
                        allowed[i] && registered_image(&rows[i], &exe) && machine == crate::sys::is_elevated(),
                        &format!("LNK → {}", exe.display()),
                        out,
                        cancel,
                    )?
                }
            }
        }
    }
    Ok(())
}
struct View<'a> {
    hive: Option<Hive>,
    prefix: String,
    wow: bool,
    rows: &'a [Entry],
    allowed: &'a [bool],
    cancel: &'a AtomicBool,
}
impl View<'_> {
    fn open(&self, key: &str) -> Result<Option<reg::Key>, String> {
        check(self.cancel)?;
        reg::Key::inspect(self.hive, &format!("{}{key}", self.prefix), self.wow)
    }
    fn trace(&self, key: &str, all: bool, out: &mut Vec<Finding>) -> Result<(), String> {
        let Some(k) = self.open(key)? else {
            return Ok(());
        };
        let names = if all {
            k.value_names()
        } else {
            vec![String::new()]
        };
        for name in names {
            check(self.cancel)?;
            let Some(v) = k.get(&name)? else { continue };
            let (Value::Sz(raw) | Value::ExpandSz(raw)) = &v else {
                continue;
            };
            if raw.len() > 32768 {
                continue;
            }
            if !raw.contains('\\') {
                continue;
            }
            let Some(path) = autoruns::image_of(raw) else {
                continue;
            };
            let Some(i) = self.rows.iter().position(|r| inside(&path, &r.root)) else {
                continue;
            };
            let label = match self.hive {
                Some(Hive::Hklm) => "HKLM",
                Some(Hive::Hkcu) => "HKCU",
                None => "HKU",
            };
            let mut object = None;
            // Only exact EXE destinations in owned registrations can be quarantined.
            let direct = self.rows[i]
                .icon
                .as_ref()
                .is_some_and(|icon| lower(icon) == lower(&path));
            let local_command = direct
                && !self.wow
                && (key.ends_with(r"\shell\open\command")
                    || key.ends_with(r"\shell\edit\command")
                    || key.ends_with(r"\LocalServer32"));
            if let Some(hive) = self.hive {
                let win = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
                if self.allowed[i]
                    && hive == self.rows[i].hive
                    && (key.starts_with(win) || local_command)
                    && !key.contains(r"\Policies\")
                    && registered_image(&self.rows[i], &path)
                    && !key.contains(r"\Uninstall\")
                {
                    let real = if self.wow && hive == Hive::Hklm {
                        key.replacen("SOFTWARE", r"SOFTWARE\WOW6432Node", 1)
                    } else {
                        key.into()
                    };
                    if reg::Key::open(hive, &real, false)?
                        .is_some_and(|k| k.exact(&name).ok().flatten().as_ref() == Some(&v))
                    {
                        object = Some(Object::Registry {
                            hive,
                            key: real,
                            values: vec![(name.clone(), v.clone())],
                            leaf: false,
                        })
                    }
                }
            }
            found(
                out,
                format!(
                    r"{label}\{}{key}  [{name}] · {} bit",
                    self.prefix,
                    if self.wow { 32 } else { 64 }
                ),
                Some(v.encode().1.len() as u64),
                &format!("→ {}", path.display()),
                object,
            );
        }
        Ok(())
    }
    fn scan(&self, out: &mut Vec<Finding>, warnings: &mut Vec<String>) -> Result<(), String> {
        let visit = |out: &mut Vec<Finding>,
                     warnings: &mut Vec<String>,
                     key: &str,
                     all|
         -> Result<(), String> {
            if let Err(error) = self.trace(key, all, out) {
                check(self.cancel)?;
                warnings.push(error);
            }
            Ok(())
        };
        let win = r"SOFTWARE\Microsoft\Windows\CurrentVersion";
        for name in ["Run", "RunOnce", "Policies\\Explorer\\Run"] {
            visit(out, warnings, &format!(r"{win}\{name}"), true)?
        }
        for (base, suffixes) in [
            (format!(r"{win}\App Paths"), vec![""]),
            (ARP.to_string(), vec![""]),
            (
                r"SOFTWARE\Classes\CLSID".into(),
                vec![r"\InprocServer32", r"\LocalServer32"],
            ),
            (
                r"SOFTWARE\Classes".into(),
                vec![r"\shell\open\command", r"\shell\edit\command"],
            ),
            (
                r"SOFTWARE\Classes\Applications".into(),
                vec![r"\shell\open\command"],
            ),
        ] {
            let k = match self.open(&base) {
                Ok(Some(k)) => k,
                Ok(None) => continue,
                Err(e) => {
                    check(self.cancel)?;
                    warnings.push(e);
                    continue;
                }
            };
            for sub in k.subkeys() {
                check(self.cancel)?;
                let key = format!(r"{base}\{sub}");
                if base == ARP {
                    if self.rows.iter().any(|r| {
                        r.key
                            .rsplit('\\')
                            .next()
                            .is_some_and(|v| v.eq_ignore_ascii_case(&sub))
                    }) {
                        visit(out, warnings, &key, true)?;
                        if self.hive.is_none() {
                            found(
                                out,
                                format!(r"HKU\{}{key}", self.prefix),
                                None,
                                if guid(&sub) {
                                    "ProductCode"
                                } else {
                                    "Uninstall ID"
                                },
                                None,
                            )
                        }
                    }
                    continue;
                }
                for suffix in &suffixes {
                    visit(out, warnings, &format!("{key}{suffix}"), false)?
                }
            }
        }
        for r in self.rows {
            if segment(&r.publisher) && segment(&r.name) {
                let key = format!(r"SOFTWARE\{}\{}", r.publisher, r.name);
                if self.open(&key)?.is_some() {
                    visit(out, warnings, &key, true)?;
                    found(
                        out,
                        format!(r"{:?}\{}{key}", self.hive, self.prefix),
                        None,
                        "Publisher + DisplayName",
                        None,
                    )
                }
            }
        }
        Ok(())
    }
}

pub(super) fn run(
    rows: &[Entry],
    force: bool,
    files: bool,
    cancel: &AtomicBool,
    progress: &dyn Fn(String),
) -> Result<(Vec<Finding>, Vec<String>), String> {
    check(cancel)?;
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    progress(l("Поиск общих компонентов", "Checking shared components").into());
    let paths = shared_roots(cancel);
    if let Err(e) = &paths {
        check(cancel)?;
        warnings.push(format!("SharedDLLs / Uninstall · {e}"))
    }
    check(cancel)?;
    progress(
        l(
            "Службы и задачи планировщика",
            "Services and scheduled tasks",
        )
        .into(),
    );
    let mut startup = autoruns::services_and_drivers();
    check(cancel)?;
    startup.extend(autoruns::tasks());
    let current = desktop();
    let mut permissions = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        check(cancel)?;
        progress(format!("{}/{} · {}", i + 1, rows.len(), r.name));
        let mut blocked = paths.as_ref().map_or(true, |p| shared(r, p));
        if private_location(r)
            && !matches!(r.root.try_exists(), Ok(false))
            && safe(&r.root).is_err()
        {
            blocked = true
        }
        if local(&r.root) && r.root.file_name().is_some() {
            for item in &startup {
                if let Some(path) = item.image.as_ref().filter(|p| inside(p, &r.root)) {
                    let source = match &item.kind {
                        autoruns::Kind::Task(t) => format!("Task {t}"),
                        autoruns::Kind::Service(s) => {
                            format!(r"HKLM\SYSTEM\CurrentControlSet\Services\{s}")
                        }
                        _ => format!("{} · {}", item.location, item.name),
                    };
                    if matches!(
                        item.cat,
                        autoruns::Cat::Services | autoruns::Cat::Drivers | autoruns::Cat::Tasks
                    ) {
                        blocked = true
                    }
                    if files {
                        continue;
                    }
                    found(
                        &mut out,
                        source,
                        None,
                        &format!("→ {}", path.display()),
                        None,
                    );
                }
            }
        }
        let still = current.iter().find(|v| v.hive == r.hive && v.key == r.key);
        let same_context = (r.hive == Hive::Hklm) == crate::sys::is_elevated();
        let allowed = !blocked
            && same_context
            && proof(r)
            && ((force && still == Some(r))
                || (still.is_none() && matches!(reg::Key::open(r.hive, &r.key, false), Ok(None))));
        permissions.push(allowed);
        if !files {
            if !r.app && still == Some(r) {
                let orphan = !blocked && same_context && missing_registration_target(r);
                registration(r, &mut out, force && (allowed || orphan))?
            }
            continue;
        }
        if !r.app {
            if private_location(r) {
                let reason = if blocked {
                    l(
                        "Общий путь, служба или задача",
                        "Shared path, service or task",
                    )
                } else if !same_context {
                    l(
                        "HKCU — запусти с --no-elevate, HKLM — от администратора",
                        "HKCU requires --no-elevate, HKLM requires elevation",
                    )
                } else if !allowed {
                    l(
                        "Установка активна или принадлежность не подтверждена",
                        "Still installed or ownership unverified",
                    )
                } else {
                    "InstallLocation · EXE / Publisher"
                };
                folder(&r.root, allowed, reason, &mut out, cancel)?;
                if allowed
                    && out.last().is_some_and(
                        |f| matches!(&f.object,Some(Object::Path(path,_)) if path==&r.root),
                    )
                {
                    for file in r.icon.iter().chain(autoruns::image_of(&r.cmd).iter()) {
                        if belongs(r, file) && file.is_file() {
                            folder(
                                file,
                                true,
                                "DisplayIcon / UninstallString",
                                &mut out,
                                cancel,
                            )?;
                        }
                    }
                }
            } else if !r.root.as_os_str().is_empty() {
                // Custom install directories may contain unrelated applications.
                if local(&r.root)
                    && r.root.components().count() >= 4
                    && !inside(&r.root, &env("SystemRoot"))
                    && !inside(&r.root, &env("ProgramFiles").join("WindowsApps"))
                {
                    folder(&r.root, false, "InstallLocation", &mut out, cancel)?;
                } else {
                    found(
                        &mut out,
                        r.root.display().to_string(),
                        None,
                        "InstallLocation",
                        None,
                    )
                }
            }
        }
        data_dirs(r, &mut out, cancel)?;
    }
    if files {
        progress(l("Проверка ярлыков", "Checking shortcuts").into());
        links(rows, &permissions, &mut out, cancel)?;
    } else {
        let mut roots = vec![
            (Some(Hive::Hklm), String::new()),
            (Some(Hive::Hkcu), String::new()),
        ];
        if let Some(users) = reg::Key::inspect(None, "", false)? {
            for sid in users
                .subkeys()
                .into_iter()
                .filter(|s| s.starts_with("S-1-") && !s.ends_with("_Classes"))
            {
                roots.push((None, format!("{sid}\\")))
            }
        }
        for (i, (hive, prefix)) in roots.iter().enumerate() {
            for wow in [false, true] {
                check(cancel)?;
                progress(format!(
                    "{}/{} · {} · {} bit",
                    i * 2 + 1 + wow as usize,
                    roots.len() * 2,
                    l("Реестр", "Registry"),
                    if wow { 32 } else { 64 }
                ));
                let view = View {
                    hive: *hive,
                    prefix: prefix.clone(),
                    wow,
                    rows,
                    allowed: &permissions,
                    cancel,
                };
                let mut skipped = Vec::new();
                if let Err(error) = view.scan(&mut out, &mut skipped) {
                    check(cancel)?;
                    skipped.push(error);
                }
                let label = match hive {
                    Some(Hive::Hklm) => "HKLM",
                    Some(Hive::Hkcu) => "HKCU",
                    None => "HKU",
                };
                for e in skipped {
                    warnings.push(format!("{} · {label}\\{e}", l("Пропущено", "Skipped")));
                }
            }
        }
    }
    warnings.sort();
    warnings.dedup();
    out.sort_by_key(|f| f.object.is_none());
    let mut seen = HashSet::new();
    out.retain(|f| {
        seen.insert(match &f.object {
            Some(obj) => format!("{obj:?}"),
            None => f.label.clone(),
        })
    });
    Ok((out, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn broken() -> Entry {
        let root = env("LOCALAPPDATA").join(r"Programs\FerroTestUnique");
        Entry {
            name: "FerroTestUnique".into(),
            hive: Hive::Hkcu,
            key: format!(r"{ARP}\FerroTestUnique"),
            cmd: String::new(),
            publisher: "Test vendor".into(),
            icon: Some(root.join("app.exe")),
            root,
            inferred: false,
            app: false,
            msi: false,
        }
    }
    #[test]
    fn unrelated_exe_cannot_claim_registry_or_shortcut() {
        let mut entry = broken();
        entry.cmd = format!(r#""{}" /remove"#, entry.root.join("uninst.exe").display());
        assert!(registered_image(&entry, &entry.root.join("app.exe")));
        assert!(registered_image(&entry, &entry.root.join("uninst.exe")));
        assert!(!registered_image(&entry, &entry.root.join("other.exe")));
        assert!(!registered_image(&entry, &entry.root.join(r"Other\app.exe")));
    }

    #[test]
    fn an_icon_alone_cannot_claim_its_parent_folder() {
        let mut r = broken();
        r.inferred = true;
        assert!(!proof(&r));
        r.cmd = format!(r#""{}" /remove"#, r.icon.as_ref().unwrap().display());
        assert!(!proof(&r));
        r.cmd = format!(r#""{}""#, r.root.join("uninstall.exe").display());
        assert!(proof(&r));
    }
    #[test]
    fn missing_uninstaller_needs_independent_evidence() {
        let mut r = broken();
        assert!(proof(&r));
        r.icon = None;
        assert!(!proof(&r));
        r.icon = Some(r.root.join(r"..\Other\app.exe"));
        assert!(!proof(&r));
        r.root = env("ProgramFiles").join("Common Files");
        r.hive = Hive::Hklm;
        assert!(!private_location(&r));
    }
    #[test]
    fn same_name_and_damaged_registration_are_distinct() {
        let mut entry = broken();
        entry.icon = None;
        if entry.root.parent().is_some_and(|p| p.exists()) {
            assert!(missing_registration_target(&entry));
        }
        entry.publisher.clear();
        assert!(!missing_registration_target(&entry));
        let mut hits = vec![];
        let dir = std::env::temp_dir().join(format!("FerroTune-Match-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        folder(&dir, false, "name", &mut hits, &AtomicBool::new(false)).unwrap();
        assert!(hits[0].object.is_none());
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn sibling_is_not_owned_and_shared_paths_block() {
        let r = broken();
        let sibling = r.root.with_file_name("FerroTestUnique2");
        assert!(!belongs(&r, &sibling.join("app.exe")));
        assert!(shared(
            &r,
            &[(Hive::Hklm, String::new(), r.root.join("shared.dll"))]
        ));
        assert!(shared(
            &r,
            &[(Hive::Hkcu, "different".into(), r.root.join("plugin"))]
        ));
        assert!(!shared(&r, &[(r.hive, r.key.clone(), r.root.clone())]));
    }
    #[test]
    fn damaged_record_roundtrip() {
        let mut entry = broken();
        entry.key = format!(r"Software\FerroTuneTests-{}-Broken", std::process::id());
        assert!(reg::Key::open(Hive::Hkcu, &entry.key, false)
            .unwrap()
            .is_none());
        let k = reg::Key::create(Hive::Hkcu, &entry.key).unwrap();
        k.set("DisplayName", &Value::Sz(entry.name.clone()))
            .unwrap();
        k.set(
            "DisplayIcon",
            &Value::Sz(entry.icon.as_ref().unwrap().display().to_string()),
        )
        .unwrap();
        drop(k);
        let mut out = vec![];
        registration(&entry, &mut out, true).unwrap();
        let record = out.pop().unwrap().object.unwrap();
        let cancel = AtomicBool::new(false);
        quarantine::apply(&record, "3", false, &cancel).unwrap();
        assert!(!reg::key_exists(Hive::Hkcu, &entry.key));
        quarantine::apply(&record, "3", true, &cancel).unwrap();
        assert_eq!(
            reg::read_string(Hive::Hkcu, &entry.key, "DisplayName"),
            Some(entry.name)
        );
        let k = reg::Key::open(Hive::Hkcu, &entry.key, true)
            .unwrap()
            .unwrap();
        k.delete_value("DisplayName").unwrap();
        k.delete_value("DisplayIcon").unwrap();
        drop(k);
        reg::delete_key_if_empty(Hive::Hkcu, &entry.key).unwrap();
    }
    #[test]
    fn cancellation_stops_before_discovery() {
        assert!(run(
            &[broken()],
            true,
            false,
            &AtomicBool::new(true),
            &|_| panic!()
        )
        .is_err())
    }
    #[test]
    #[ignore = "Read-only scan of Windows registrations"]
    fn inspect_windows() {
        let mut messages = vec![];
        let start = std::time::Instant::now();
        for files in [false, true] {
            let events = std::sync::Mutex::new(Vec::new());
            let (out, warnings) = run(&[broken()], true, files, &AtomicBool::new(false), &|s| {
                events.lock().unwrap().push(s);
            })
            .unwrap();
            eprintln!("{} warnings", warnings.len());
            for f in out {
                messages.push(f.label);
                assert!(f.object.is_none())
            }
            assert_eq!(
                events.lock().unwrap().iter().any(|s| s.contains(" bit")),
                !files
            );
            assert!(messages.is_empty(), "{messages:?}");
        }
        eprintln!("{} findings in {:?}", messages.len(), start.elapsed());
    }
}
