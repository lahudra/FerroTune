use crate::{
    autoruns, debloat,
    reg::{self, Hive, Value},
    sys::l,
    AppWindow,
};
use slint::{ComponentHandle, Model, ModelRc, VecModel};
use std::{path::PathBuf, process::Command};

mod quarantine;
mod scan;

const ARP: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall";
const BACKUP: &str = r"SOFTWARE\FerroTune\UninstallBackup";

#[derive(Clone, PartialEq)]
struct Entry {
    name: String,
    hive: Hive,
    key: String,
    cmd: String,
    root: PathBuf,
    app: bool,
    publisher: String,
    icon: Option<PathBuf>,
    msi: bool,
}

fn desktop() -> Vec<Entry> {
    let mut rows = Vec::new();
    for (hive, base) in [
        (Hive::Hklm, ARP),
        (Hive::Hkcu, ARP),
        (
            Hive::Hklm,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ] {
        let Ok(Some(k)) = reg::Key::open(hive, base, false) else {
            continue;
        };
        for sub in k.subkeys() {
            if sub.is_empty() || sub.contains(['\\', '/']) {
                continue;
            }
            let key = format!(r"{base}\{sub}");
            let read = |n| reg::read_string(hive, &key, n).unwrap_or_default();
            let name = read("DisplayName");
            let flag =
                |name| reg::read(hive, &key, name) == Some(Value::Dword(1)) || read(name) == "1";
            if name.is_empty()
                || flag("SystemComponent")
                || !read("ParentKeyName").is_empty()
                || flag("NoRemove")
                || !read("ReleaseType").is_empty()
            {
                continue;
            }
            let cmd = read("UninstallString");
            let raw_icon = read("DisplayIcon");
            let icon = autoruns::image_of(&raw_icon)
                .filter(|p| p.is_absolute() && raw_icon.contains('\\'));
            let msi = flag("WindowsInstaller");
            let publisher = read("Publisher");
            let mut root = PathBuf::from(read("InstallLocation").trim_matches('"'));
            if root.as_os_str().is_empty() {
                let image = icon.clone().or_else(|| autoruns::image_of(&cmd));
                if let Some(parent) = image.as_ref().and_then(|p| p.parent()) {
                    if !scan::inside(
                        parent,
                        &PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()),
                    ) {
                        root = parent.to_owned();
                    }
                }
            }
            rows.push(Entry {
                name,
                hive,
                key,
                cmd,
                root,
                app: false,
                publisher,
                icon,
                msi,
            });
        }
    }
    rows
}

fn inventory() -> Result<Vec<Entry>, String> {
    let mut rows = desktop();
    let json = debloat::powershell(
        r#"
        $ErrorActionPreference='Stop'
        [Console]::OutputEncoding=[Text.Encoding]::UTF8
        $apps=@(Get-AppxPackage -PackageTypeFilter Main | Where-Object {
            !$_.NonRemovable -and !$_.IsFramework -and !$_.IsResourcePackage -and !$_.IsPartiallyStaged -and
            $_.SignatureKind -eq 'Store' -and $_.InstallLocation -like '*\WindowsApps\*'
        } | Select-Object Name,PackageFullName,PackageFamilyName,InstallLocation)
        ConvertTo-Json -Compress -InputObject $apps
    "#,
    )?;
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Package {
        name: String,
        package_full_name: String,
        package_family_name: String,
        install_location: PathBuf,
    }
    for pkg in serde_json::from_str::<Vec<Package>>(json.trim()).map_err(|e| e.to_string())? {
        let app = debloat::APPS
            .iter()
            .position(|a| a.name.eq_ignore_ascii_case(&pkg.name));
        let name = app.map_or(pkg.name, |i| {
            l(debloat::APPS[i].title_ru, debloat::APPS[i].title_en).into()
        });
        rows.push(Entry {
            name,
            key: pkg.package_full_name,
            app: true,
            publisher: String::new(),
            icon: None,
            msi: false,
            hive: Hive::Hkcu,
            root: pkg.install_location,
            cmd: pkg.package_family_name,
        });
    }
    rows.sort_by_cached_key(|r| r.name.to_lowercase());
    Ok(rows)
}

fn guid(s: &str) -> bool {
    s.len() == 38
        && s.bytes().enumerate().all(|(i, c)| match i {
            0 => c == b'{',
            37 => c == b'}',
            9 | 14 | 19 | 24 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn uninstall(r: &Entry) -> Result<(), String> {
    if crate::sys::other_account() {
        return Err("Different account".into());
    }
    if r.hive == Hive::Hkcu && !r.app && crate::sys::is_elevated() {
        return Err(l(
            "Для пользовательского деинсталлятора запусти без повышения прав",
            "Run user uninstallers as standard user",
        )
        .into());
    }
    if !(if r.app { inventory()? } else { desktop() }).contains(r) {
        return Err("Inventory changed".into());
    }
    if r.app {
        if crate::sys::other_account()
            || !r
                .key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err("Invalid package or profile".into());
        }
        let script = format!(
            r#"
            $ErrorActionPreference='Stop'
            $id='{}'
            $pkg=@(Get-AppxPackage -PackageTypeFilter Main | Where-Object PackageFullName -eq $id)
            if ($pkg.Count -ne 1 -or $pkg[0].NonRemovable -or $pkg[0].IsFramework -or $pkg[0].SignatureKind -ne 'Store') {{throw 'Protected package'}}
            if (Get-AppxPackage | Where-Object {{ $_.Dependencies.PackageFullName -contains $id }}) {{throw 'Shared package'}}
            Remove-AppxPackage -Package $id
            if (Get-AppxPackage | Where-Object PackageFullName -eq $id) {{throw 'Package still registered'}}
        "#,
            r.key
        );
        reg::write(
            Hive::Hkcu,
            r"SOFTWARE\FerroTune\UninstallLog",
            &r.key,
            Some(&Value::Sz(r.cmd.clone())),
        )?;
        debloat::powershell(&script)?;
        if let Some(a) = debloat::APPS
            .iter()
            .find(|a| r.key.split('_').next() == Some(a.name))
        {
            debloat::remember_removed(a, &r.cmd);
        }
        return Ok(());
    }
    let sub = r.key.rsplit('\\').next().unwrap();
    let mut command =
        if guid(sub) && reg::read(r.hive, &r.key, "WindowsInstaller") == Some(Value::Dword(1)) {
            let mut c = Command::new(crate::nvidia::system_tool("msiexec.exe"));
            c.args(["/x", sub]);
            c
        } else {
            use std::os::windows::process::CommandExt;
            let (exe, args) = autoruns::split_command(&r.cmd).ok_or("Missing uninstaller")?;
            if !exe.is_absolute()
                || !exe
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                || !r
                    .cmd
                    .to_ascii_lowercase()
                    .starts_with(&format!("\"{}\"", exe.display()).to_ascii_lowercase())
                    && !r.cmd.eq_ignore_ascii_case(&exe.to_string_lossy())
            {
                return Err("Ambiguous uninstall command".into());
            }
            if crate::sys::is_elevated()
                && (r.hive == Hive::Hkcu
                    || !exe.canonicalize().is_ok_and(|p| {
                        [r"\\?\C:\Program Files", r"\\?\C:\Program Files (x86)"]
                            .iter()
                            .any(|base| p.starts_with(base))
                    }))
            {
                return Err(l("Запусти от обычного пользователя", "Run as standard user").into());
            }
            if crate::sys::is_elevated() {
                crate::trust::signer(&exe)?;
            }
            let mut c = Command::new(exe);
            c.raw_arg(args);
            c
        };
    reg::write(
        r.hive,
        r"SOFTWARE\FerroTune\UninstallLog",
        &format!("{:?}-{}", std::time::SystemTime::now(), r.name),
        Some(&Value::Sz(r.key.clone())),
    )?;
    let status = command.status().map_err(|e| e.to_string())?;
    if !status.success() || reg::Key::open(r.hive, &r.key, false)?.is_some() {
        return Err(format!("{status} · check registration"));
    }
    Ok(())
}

fn broken_links(dir: &std::path::Path, restore: bool) -> Result<Vec<PathBuf>, String> {
    use std::os::windows::fs::MetadataExt;
    let base = PathBuf::from(std::env::var_os("APPDATA").ok_or("APPDATA")?)
        .join(r"Microsoft\Windows\Start Menu\Programs");
    let mut out = Vec::new();
    for folder in [
        base.clone(),
        base.join(dir.file_name().ok_or("Invalid directory")?),
    ] {
        if !folder.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        if std::fs::symlink_metadata(&folder)
            .map_err(|e| e.to_string())?
            .file_attributes()
            & 0x400
            != 0
        {
            continue;
        }
        for file in std::fs::read_dir(folder).map_err(|e| e.to_string())? {
            let path = file.map_err(|e| e.to_string())?.path();
            let suffix = if restore {
                ".lnk.ferrotune-backup"
            } else {
                ".lnk"
            };
            if !path
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(suffix)
            {
                continue;
            }
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_attributes() & 0x400 != 0 || !meta.is_file() || meta.len() > 1024 * 1024 {
                continue;
            }
            if autoruns::lnk_target(&path).is_some_and(|exe| {
                exe.parent() == Some(dir)
                    && exe
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                    && matches!(exe.try_exists(), Ok(false))
            }) {
                out.push(path)
            }
        }
    }
    Ok(out)
}

fn recover() -> Result<String, String> {
    let mut n = 0;
    if crate::sys::other_account() || crate::sys::is_elevated() {
        return Err("Use original standard user".into());
    }
    if let Some(k) = reg::Key::open(Hive::Hkcu, BACKUP, false)? {
        for sub in k.subkeys() {
            if sub.contains(['\\', '/']) || sub.is_empty() {
                return Err("Invalid backup ID".into());
            }
            let to = format!(r"{ARP}\{sub}");
            if reg::Key::open(Hive::Hkcu, &to, false)?.is_some() {
                continue;
            }
            let from = format!(r"{BACKUP}\{sub}");
            if let Some(location) = reg::read_string(Hive::Hkcu, &from, "InstallLocation") {
                let path = PathBuf::from(location.trim_matches('"'));
                let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?)
                    .join("Programs");
                if path.parent() == Some(base.as_path())
                    && !path.try_exists().map_err(|e| e.to_string())?
                {
                    let old = path.with_file_name(format!(
                        "{}.ferrotune-backup",
                        path.file_name().ok_or("Invalid path")?.to_string_lossy()
                    ));
                    if old.is_dir()
                        && !old.is_symlink()
                        && std::fs::read_dir(&old)
                            .map_err(|e| e.to_string())?
                            .next()
                            .is_none()
                    {
                        std::fs::rename(&old, &path).map_err(|e| e.to_string())?;
                    }
                }
            }
            if let Some(raw) = reg::read_string(Hive::Hkcu, &from, "InstallLocation") {
                let dir = PathBuf::from(raw.trim_matches('"'));
                let base = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA")?)
                    .join("Programs");
                if dir.parent() == Some(base.as_path()) {
                    for link in broken_links(&dir, true)? {
                        let target = link.with_extension("");
                        if target.try_exists().map_err(|e| e.to_string())? {
                            return Err("Shortcut already exists".into());
                        }
                        std::fs::rename(link, target).map_err(|e| e.to_string())?;
                    }
                }
            }
            reg::move_key(Hive::Hkcu, &from, &to)?;
            n += 1;
        }
    }
    Ok(format!(
        "{} {n}",
        l("Возвращено записей", "Registrations restored")
    ))
}

#[test]
fn validates_msi_codes() {
    assert!(guid("{12345678-1234-1234-1234-123456789012}"));
    assert!(!guid("{12345678-1234-1234-1234-12345678901&}"));
}

#[test]
#[ignore = "read-only Win32 and Store discovery on Windows"]
fn inventory_read_only() {
    let rows = inventory().unwrap();
    eprintln!(
        "Win32 {} Appx {}",
        rows.iter().filter(|r| !r.app).count(),
        rows.iter().filter(|r| r.app).count()
    );
    assert!(rows.iter().all(|r| !r.name.is_empty() && !r.key.is_empty()));
    assert!(rows.iter().filter(|r| r.app).all(|r| r.key.contains('_')));
}

#[derive(Default)]
struct Page {
    apps: Vec<Entry>,
    findings: Vec<scan::Finding>,
    review: bool,
    files: bool,
    force: bool,
    status: String,
}
impl Page {
    fn selectable(&self) -> Vec<bool> {
        // A directory already includes all of its selected descendants.
        let mut dirs = std::collections::HashSet::new();
        for hit in &self.findings {
            if let Some(quarantine::Object::Path(p, _)) = &hit.object {
                dirs.insert(p.to_string_lossy().to_lowercase());
            }
        }
        self.findings
            .iter()
            .map(|f| match &f.object {
                None => false,
                Some(quarantine::Object::Path(p, _)) => !p
                    .ancestors()
                    .skip(1)
                    .any(|a| dirs.contains(&a.to_string_lossy().to_lowercase())),
                Some(_) => true,
            })
            .collect()
    }
    fn show(&self, ui: &AppWindow) {
        let labels: Vec<slint::SharedString> = if self.review {
            self.findings
                .iter()
                .map(|f| f.label.clone().into())
                .collect()
        } else {
            self.apps
                .iter()
                .map(|r| {
                    format!(
                        "{} · {}  {}",
                        if r.app { "Appx" } else { "Win32" },
                        r.name,
                        r.publisher
                    )
                    .into()
                })
                .collect()
        };
        let locked = if self.review {
            self.findings.iter().map(|f| f.object.is_none()).collect()
        } else {
            vec![false; labels.len()]
        };
        ui.set_uninstall_files(self.files);
        ui.set_uninstall_review(self.review);
        ui.set_uninstall_count(0);
        ui.set_uninstall_locked(ModelRc::new(VecModel::from(locked)));
        ui.set_uninstall_picked(ModelRc::new(VecModel::from(vec![false; labels.len()])));
        ui.set_uninstall_list(ModelRc::new(VecModel::from(labels)));
        ui.set_uninstall_info(self.status.clone().into());
    }
}
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
fn work(
    action: i32,
    mut apps: Vec<Entry>,
    selected: Vec<quarantine::Object>,
    force: bool,
    files: bool,
    cancel: &AtomicBool,
    progress: &dyn Fn(String),
) -> Result<Page, String> {
    let mut messages = Vec::new();
    if action == -4 {
        messages.push(quarantine::restore(cancel)?)
    }
    if action == -5 {
        let mut attempted = Vec::new();
        for (i, r) in apps.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            progress(format!("{}/{} · {}", i + 1, apps.len(), r.name));
            attempted.push(r.clone());
            match uninstall(r) {
                Ok(()) => {
                    messages.push(format!("{} OK", r.name));
                }
                Err(e) => messages.push(format!("{} · {e}", r.name)),
            }
        }
        apps = attempted;
    }
    if action == -6 && !selected.is_empty() {
        if crate::sys::other_account() {
            return Err("Different account".into());
        }
        let (fresh, warnings) = scan::run(&apps, force, files, cancel, progress)?;
        messages.extend(warnings);
        for (i, obj) in selected.iter().enumerate() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            progress(format!(
                "{}/{} · {}",
                i + 1,
                selected.len(),
                l("Карантин", "Quarantine")
            ));
            let Some(item) = fresh.iter().find(|f| f.object.as_ref() == Some(obj)) else {
                messages.push(l("Объект изменился, пропущен", "Changed item skipped").into());
                continue;
            };
            let result = quarantine::put(obj, cancel)
                .err()
                .unwrap_or_else(|| "OK".into());
            messages.push(format!("{result} · {}", item.label));
        }
    }
    let next = action == -6 && !files && !cancel.load(Ordering::Relaxed);
    if (matches!(action, -2 | -3 | -5) || next || action == -6 && cancel.load(Ordering::Relaxed))
        && !apps.is_empty()
    {
        let files = files || next;
        let findings = match scan::run(&apps, force, files, cancel, progress) {
            Ok((hits, warnings)) => {
                messages.extend(warnings);
                hits
            }
            Err(e) if matches!(action, -5 | -6) => {
                messages.push(e);
                vec![]
            }
            Err(e) => return Err(e),
        };
        messages.push(format!("{} {}", l("Найдено", "Found"), findings.len()));
        return Ok(Page {
            apps,
            findings,
            review: true,
            files,
            force,
            status: messages.join("\n"),
        });
    }
    if cancel.load(Ordering::Relaxed) {
        messages.push(l("Отменено", "Cancelled").into())
    }
    let apps = inventory().unwrap_or_else(|e| {
        messages.push(e);
        desktop()
    });
    Ok(Page {
        apps,
        status: messages.join("\n"),
        ..Default::default()
    })
}

#[test]
fn select_all_excludes_protected_and_nested_items() {
    let root = std::env::temp_dir().join(format!("FerroSelect-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let child = root.join("child");
    std::fs::write(&child, b"test").unwrap();
    let item = |path: &std::path::Path| scan::Finding {
        label: String::new(),
        object: Some(quarantine::Object::Path(
            path.into(),
            quarantine::stamp(path, &AtomicBool::new(false)).unwrap(),
        )),
    };
    let page = Page {
        findings: vec![
            item(&child),
            item(&root),
            scan::Finding {
                label: String::new(),
                object: None,
            },
        ],
        ..Page::default()
    };
    assert_eq!(page.selectable(), vec![false, true, false]);
    std::fs::remove_file(child).unwrap();
    std::fs::remove_dir(root).unwrap();
}

pub fn setup(ui: &AppWindow) {
    let state = Arc::new(Mutex::new(Page::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let confirm = std::rc::Rc::new(std::cell::Cell::new(None));
    let reset = confirm.clone();
    ui.on_uninstall_reset_confirm(move || reset.set(None));
    let weak = ui.as_weak();
    ui.on_uninstall_action(move |action| {
        let ui = weak.unwrap();
        if action == -7 {
            cancel.store(true, Ordering::Relaxed);
            ui.set_uninstall_info(
                l(
                    "Остановка после текущей операции…",
                    "Stopping after current operation…",
                )
                .into(),
            );
            return;
        }
        if ui.get_uninstall_busy() {
            return;
        }
        if action != -1 && ui.get_deb_busy() {
            ui.set_uninstall_info(
                l(
                    "Дождись окончания удаления мусора",
                    "Wait for debloat to finish",
                )
                .into(),
            );
            return;
        }
        let page = state.lock().unwrap();
        let picked = ui.get_uninstall_picked();
        if action == -9 && page.review {
            let mut all=page.selectable();
            if all.iter().enumerate().all(|(i,&yes)| !yes || picked.row_data(i)==Some(true)) {
                all.fill(false);
            }
            ui.set_uninstall_count(all.iter().filter(|v|**v).count() as i32);
            ui.set_uninstall_picked(ModelRc::new(VecModel::from(all)));
            ui.set_uninstall_info(page.status.clone().into());
            confirm.set(None);
            return;
        }
        if action >= 0 {
            let i = action as usize;
            if ui.get_uninstall_locked().row_data(i) != Some(false) {
                return;
            }
            let Some(was) = picked.row_data(i) else {
                return;
            };
            if !was && page.review {
                if let Some(quarantine::Object::Path(path,_))=&page.findings[i].object{
                    for (j,item) in page.findings.iter().enumerate(){
                        if picked.row_data(j)!=Some(true){continue}
                        if let Some(quarantine::Object::Path(other,_))=&item.object{
                            if scan::inside(path,other)||scan::inside(other,path){
                                ui.set_uninstall_info(l("Выбери либо папку целиком, либо отдельные файлы внутри неё.","Choose either the whole folder or individual files in it.").into());
                                confirm.set(None);
                                return
                            }
                        }
                    }
                }
            }
            picked.set_row_data(i, !was);
            ui.set_uninstall_count(ui.get_uninstall_count() + if was { -1 } else { 1 });
            ui.set_uninstall_info(
                if was {
                    page.status.clone()
                } else if page.review {
                    page.findings[i].label.clone()
                } else {
                    page.apps[i].key.clone()
                }
                .into(),
            );
            confirm.set(None);
            return;
        }
        let files=page.files && matches!(action,-6|-8);
        let force = action == -3 || ((action == -6 || action == -8) && page.force);
        let chosen = |i: usize| picked.row_data(i) == Some(true);
        let apps: Vec<_> = page
            .apps
            .iter()
            .enumerate()
            .filter(|(i, _)| page.review || chosen(*i))
            .map(|(_, r)| r.clone())
            .collect();
        let selected: Vec<_> = page
            .findings
            .iter()
            .enumerate()
            .filter(|(i, _)| chosen(*i))
            .filter_map(|(_, f)| f.object.clone())
            .collect();
        if matches!(action, -2 | -3 | -5) && apps.is_empty() || action == -6 && (!page.review || files && selected.is_empty())
        {
            return;
        }
        if (matches!(action, -4 | -5) || action == -6 && !selected.is_empty()) && confirm.get() != Some(action) {
            let prompt = match action {
                -4 => l(
                    "Вернуть объекты карантина без замены существующих файлов",
                    "Restore quarantined items without overwriting files",
                ),
                -6 => l(
                    "Переместить выбранные объекты в карантин",
                    "Quarantine selected items",
                ),
                _ => l(
                    "Возможна потеря данных. Для возврата приложения потребуется установщик.",
                    "Possible data loss. Reinstall to recover the app.",
                ),
            };
            ui.set_uninstall_info(
                format!(
                    "{} · {prompt}\n{}",
                    l("Повтори для подтверждения", "Repeat to confirm"),
                    apps.iter()
                        .map(|r| r.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .into(),
            );
            confirm.set(Some(action));
            return;
        }
        confirm.set(None);
        cancel.store(false, Ordering::Relaxed);
        ui.set_uninstall_busy(true);
        ui.set_uninstall_info(l("Проверка…", "Checking…").into());
        let weak = weak.clone();
        let cancel = cancel.clone();
        let state = state.clone();
        std::thread::spawn(move || {
            let progress = |text: String| {
                let _ = weak.upgrade_in_event_loop(move |ui| ui.set_uninstall_info(text.into()));
            };
            let result = work(
                if action == -8 { -2 } else { action },
                apps,
                selected,
                force,
                files,
                &cancel,
                &progress,
            );
            let _ = weak.upgrade_in_event_loop(move |ui| {
                ui.set_uninstall_busy(false);
                match result {
                    Ok(page) => {
                        page.show(&ui);
                        *state.lock().unwrap() = page
                    }
                    Err(e) => ui.set_uninstall_info(e.into()),
                }
            });
        });
    });
    if ui.get_page() == 15 {
        ui.invoke_uninstall_action(-1)
    }
}

#[test]
#[ignore = "Read-only desktop UI and two scan phases"]
fn inspect_selection_and_review() {
    let ui = AppWindow::new().unwrap();
    setup(&ui);
    ui.set_page(15);
    ui.invoke_uninstall_action(-1);
    let timer = slint::Timer::default();
    let weak = ui.as_weak();
    let start = std::time::Instant::now();
    timer.start(
        slint::TimerMode::Repeated,
        std::time::Duration::from_millis(50),
        move || {
            if !weak.unwrap().get_uninstall_busy() || start.elapsed().as_secs() > 30 {
                slint::quit_event_loop().unwrap();
            }
        },
    );
    slint::run_event_loop_until_quit().unwrap();
    timer.stop();
    assert!(!ui.get_uninstall_busy());
    let rows = ui.get_uninstall_list();
    assert!(rows.row_count() > 0);
    let index = rows
        .iter()
        .position(|row| row.contains("7-Zip"))
        .unwrap_or(0) as i32;
    eprintln!(
        "Selection check: {}",
        rows.row_data(index as usize).unwrap()
    );
    let before = ui.get_uninstall_info();
    ui.invoke_uninstall_action(index);
    assert_eq!(ui.get_uninstall_count(), 1);
    assert_ne!(ui.get_uninstall_info(), before);
    ui.invoke_uninstall_action(index);
    assert_eq!(ui.get_uninstall_count(), 0);
    assert_eq!(ui.get_uninstall_info(), before);

    let cancel = AtomicBool::new(false);
    let entries = vec![Entry {
        name: "FerroFixture".into(),
        hive: Hive::Hkcu,
        key: format!(r"{ARP}\FerroFixture"),
        cmd: String::new(),
        root: PathBuf::new(),
        app: false,
        publisher: String::new(),
        icon: None,
        msi: false,
    }];
    let registry = work(-3, entries, vec![], true, false, &cancel, &|_| {}).unwrap();
    registry.show(&ui);
    assert!(ui.get_uninstall_review() && !ui.get_uninstall_files());
    eprintln!("Registry: {}", ui.get_uninstall_info());
    let files = work(-6, registry.apps, vec![], true, false, &cancel, &|_| {}).unwrap();
    files.show(&ui);
    assert!(ui.get_uninstall_review() && ui.get_uninstall_files());
    eprintln!("Files: {}", ui.get_uninstall_info());
}
