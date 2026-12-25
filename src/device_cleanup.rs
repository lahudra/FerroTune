//! Non-present device instances only. Never remove driver packages.
use crate::{
    sys::{from_wide, l, wide},
    tweaks::Journal,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    mem::{size_of, zeroed},
    ptr::{null, null_mut},
};
use windows_sys::Win32::{
    Devices::{DeviceAndDriverInstallation::*, Properties::*},
    Foundation::{GetLastError, ERROR_NO_MORE_ITEMS},
};

struct Set(HDEVINFO);
impl Drop for Set {
    fn drop(&mut self) {
        unsafe {
            SetupDiDestroyDeviceInfoList(self.0);
        }
    }
}

fn needed_for_undo(id: &str, driver: Option<&str>, protected: &[String]) -> bool {
    let instance = format!(r"SYSTEM\CURRENTCONTROLSET\ENUM\{id}\").to_ascii_uppercase();
    let class_key = driver
        .filter(|s| !s.is_empty())
        .map(|key| format!(r"SYSTEM\CURRENTCONTROLSET\CONTROL\CLASS\{key}\").to_ascii_uppercase());
    protected.iter().any(|p| {
        p.starts_with(&instance) || class_key.as_ref().is_some_and(|key| p.starts_with(key))
    })
}

fn absent(set: &Set, d: &SP_DEVINFO_DATA, id: &str) -> bool {
    let (mut ty, mut len, mut present, mut dev) = (0, 0, 1u8, 0);
    unsafe {
        let mut current = [0u16; 256];
        CM_Get_Device_IDW(d.DevInst, current.as_mut_ptr(), current.len() as _, 0) == CR_SUCCESS
            && from_wide(&current).eq_ignore_ascii_case(id)
            && SetupDiGetDevicePropertyW(
                set.0,
                d,
                &DEVPKEY_Device_IsPresent,
                &mut ty,
                &mut present,
                1,
                &mut len,
                0,
            ) != 0
            && ty == DEVPROP_TYPE_BOOLEAN
            && len == 1
            && present == 0
            && CM_Locate_DevNodeW(&mut dev, wide(id).as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
                == CR_NO_SUCH_DEVNODE
    }
}

#[derive(Default)]
struct Tree {
    children: HashMap<String, Vec<String>>,
    eligible: BTreeMap<String, SP_DEVINFO_DATA>,
    absent: BTreeMap<String, (SP_DEVINFO_DATA, &'static str)>,
}

impl Tree {
    // Keep every edge, including those to active, protected and unreadable devices.
    fn descendants(&self, id: &str) -> Option<Vec<String>> {
        let mut stack = vec![id];
        let mut seen = HashSet::new();
        while let Some(node) = stack.pop() {
            if !seen.insert(node) || !self.eligible.contains_key(node) {
                return None;
            }
            if let Some(children) = self.children.get(node) {
                stack.extend(children.iter().map(String::as_str));
            }
        }
        seen.remove(id);
        let mut ids: Vec<_> = seen.into_iter().map(String::from).collect();
        ids.sort();
        Some(ids)
    }

    fn ready(&self, id: &str, descendants: &[String], done: &HashSet<String>) -> bool {
        self.eligible.contains_key(id)
            && !self.children.contains_key(id)
            && descendants.iter().all(|child| {
                done.contains(child)
                    && !self
                        .children
                        .values()
                        .flatten()
                        .any(|current| current == child)
            })
    }
}

fn enumerate() -> Result<(Set, Tree), String> {
    let protected = Journal::default().protected_device_paths()?;
    let mut tree = Tree::default();
    unsafe {
        let handle = SetupDiGetClassDevsW(null(), null(), null_mut(), DIGCF_ALLCLASSES);
        if handle == -1 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let set = Set(handle);
        for index in 0.. {
            let mut d: SP_DEVINFO_DATA = zeroed();
            d.cbSize = size_of::<SP_DEVINFO_DATA>() as _;
            if SetupDiEnumDeviceInfo(handle, index, &mut d) == 0 {
                let err = GetLastError();
                if err == ERROR_NO_MORE_ITEMS {
                    break;
                }
                return Err(format!("SetupDiEnumDeviceInfo {err}"));
            }
            let mut buf = [0; 256];
            if SetupDiGetDeviceInstanceIdW(handle, &d, buf.as_mut_ptr(), buf.len() as _, null_mut())
                == 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let id = from_wide(&buf).to_ascii_uppercase();
            if id == r"HTREE\ROOT\0" {
                continue;
            }
            let mut parent = [0u16; 256];
            let mut ty = 0;
            if SetupDiGetDevicePropertyW(
                handle,
                &d,
                &DEVPKEY_Device_Parent,
                &mut ty,
                parent.as_mut_ptr().cast(),
                size_of_val(&parent) as u32,
                null_mut(),
                0,
            ) == 0
                || ty != DEVPROP_TYPE_STRING
                || parent[0] == 0
            {
                return Err(format!(
                    "{} {id}",
                    l("Не удалось проверить родителя", "Cannot verify parent of")
                ));
            }
            tree.children
                .entry(from_wide(&parent).to_ascii_uppercase())
                .or_default()
                .push(id.clone());
            if absent(&set, &d, &id) {
                let driver = text_property(&set, &d, &DEVPKEY_Device_Driver);
                let reason = if needed_for_undo(&id, driver.as_deref(), &protected) {
                    l("Для отката", "Rollback")
                } else {
                    ""
                };
                tree.absent.insert(id.clone(), (d, reason));
                if reason.is_empty() {
                    tree.eligible.insert(id, d);
                }
            }
        }
        Ok((set, tree))
    }
}

pub struct Device {
    pub id: String,
    pub name: String,
    pub descendants: Vec<String>,
    pub blocked: &'static str,
}

fn text_property(set: &Set, d: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let mut text = [0u16; 1024];
    let mut ty = 0;
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            set.0,
            d,
            key,
            &mut ty,
            text.as_mut_ptr().cast(),
            size_of_val(&text) as _,
            null_mut(),
            0,
        )
    };
    (ok != 0 && ty == DEVPROP_TYPE_STRING && text[0] != 0).then(|| from_wide(&text))
}

pub fn preview() -> Result<Vec<Device>, String> {
    let (set, tree) = enumerate()?;
    Ok(tree
        .absent
        .iter()
        .map(|(id, (d, reason))| {
            let name = text_property(&set, d, &DEVPKEY_Device_FriendlyName)
                .or_else(|| text_property(&set, d, &DEVPKEY_Device_DeviceDesc))
                .unwrap_or_else(|| id.clone());
            let descendants = tree.descendants(id);
            let blocked = if !reason.is_empty() {
                *reason
            } else if descendants.is_none() {
                l("Зависимые устройства", "Dependent devices")
            } else {
                ""
            };
            Device {
                id: id.clone(),
                name,
                descendants: descendants.unwrap_or_default(),
                blocked,
            }
        })
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    ClassInstaller,
    ConfigManager,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Outcome {
    Removed,
    Restart,
    InstallerFailed(u32),
}

// Only an actual DIF_REMOVE failure can invoke the fallback. Never retry a failed guard.
fn remove_checked<T>(
    mut check: impl FnMut() -> Result<T, String>,
    mut attempt: impl FnMut(T, Method) -> Result<Outcome, String>,
) -> Result<Outcome, String> {
    let first = attempt(check()?, Method::ClassInstaller)?;
    if let Outcome::InstallerFailed(code) = first {
        return attempt(check()?, Method::ConfigManager)
            .map_err(|e| format!("DIF_REMOVE {code}, {e}"));
    }
    Ok(first)
}

fn attempt_remove(
    id: &str,
    (set, d): (Set, SP_DEVINFO_DATA),
    method: Method,
) -> Result<Outcome, String> {
    let params = SP_REMOVEDEVICE_PARAMS {
        ClassInstallHeader: SP_CLASSINSTALL_HEADER {
            cbSize: size_of::<SP_CLASSINSTALL_HEADER>() as _,
            InstallFunction: DIF_REMOVE,
        },
        Scope: DI_REMOVEDEVICE_GLOBAL,
        HwProfile: 0,
    };
    unsafe {
        if method == Method::ClassInstaller
            && SetupDiSetClassInstallParamsW(
                set.0,
                &d,
                &params.ClassInstallHeader,
                size_of::<SP_REMOVEDEVICE_PARAMS>() as _,
            ) == 0
        {
            return Err(format!("SetupDiSetClassInstallParamsW {}", GetLastError()));
        }
        if !absent(&set, &d, id) {
            return Err(l(
                "Отсутствие устройства не подтверждено",
                "Device absence unconfirmed",
            )
            .into());
        }
        let mut restart = false;
        match method {
            Method::ClassInstaller => {
                if SetupDiCallClassInstaller(DIF_REMOVE, set.0, &d) == 0 {
                    return Ok(Outcome::InstallerFailed(GetLastError()));
                }
                let mut flags: SP_DEVINSTALL_PARAMS_W = zeroed();
                flags.cbSize = size_of::<SP_DEVINSTALL_PARAMS_W>() as _;
                if SetupDiGetDeviceInstallParamsW(set.0, &d, &mut flags) != 0 {
                    restart = flags.Flags & (DI_NEEDREBOOT | DI_NEEDRESTART) != 0;
                }
            }
            Method::ConfigManager => match CM_Uninstall_DevNode(d.DevInst, 0) {
                CR_SUCCESS => (),
                CR_NEED_RESTART => restart = true,
                code => return Err(format!("CM_Uninstall_DevNode {code}")),
            },
        }
        drop(set);
        let id = wide(id);
        if CM_Locate_DevNodeW(&mut 0, id.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) != CR_NO_SUCH_DEVNODE {
            return Err(l(
                "Устройство подключено или статус неизвестен",
                "Device present or status unknown",
            )
            .into());
        }
        if restart {
            return Ok(Outcome::Restart);
        }
        if CM_Locate_DevNodeW(&mut 0, id.as_ptr(), CM_LOCATE_DEVNODE_PHANTOM) != CR_NO_SUCH_DEVNODE
        {
            return Err(l("Удаление не подтверждено", "Removal not confirmed").into());
        }
    }
    Ok(Outcome::Removed)
}

pub fn remove(mut ids: Vec<(String, Vec<String>)>) -> Result<String, String> {
    if !crate::sys::is_elevated() || ids.is_empty() {
        return Err(l(
            "Проверь выбор и права администратора",
            "Check selection and administrator privileges",
        )
        .into());
    }
    // A proper descendant always has a smaller subtree than its ancestors.
    ids.sort_by_key(|(_, children)| children.len());
    let mut done = HashSet::new();
    let mut removed = 0;
    let mut reboot = false;
    let mut errors = Vec::new();
    for (id, descendants) in &ids {
        let result = remove_checked(
            || {
                let (set, tree) = enumerate()?;
                if !tree.ready(id, descendants, &done) {
                    return Err(l(
                        "Ветка изменилась или защищена",
                        "Branch changed or protected",
                    )
                    .into());
                }
                Ok((set, tree.eligible[id]))
            },
            |target, method| attempt_remove(id, target, method),
        );
        match result {
            Ok(Outcome::Removed) => {
                removed += 1;
                done.insert(id.clone());
            }
            Ok(Outcome::Restart) => reboot = true,
            Ok(Outcome::InstallerFailed(code)) => errors.push(format!("{id} (DIF_REMOVE {code})")),
            Err(e) => errors.push(format!("{id} ({e})")),
        }
    }
    Ok(format!(
        "{} {removed}/{}. {} {}",
        l("Удалено", "Removed"),
        ids.len(),
        if reboot {
            l(
                "Может потребоваться перезагрузка.",
                "A restart may be needed.",
            )
        } else {
            ""
        },
        errors.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn branch() -> Tree {
        let mut tree = Tree::default();
        for id in ["root", "middle", "leaf", "sibling"] {
            tree.eligible.insert(id.into(), unsafe { zeroed() });
        }
        tree.children
            .insert("root".into(), vec!["middle".into(), "sibling".into()]);
        tree.children.insert("middle".into(), vec!["leaf".into()]);
        tree
    }

    #[test]
    fn blocked_grandchild_and_cycles_block_ancestors_only() {
        let mut tree = branch();
        tree.eligible.remove("leaf");
        assert!(tree.descendants("root").is_none());
        assert!(tree.descendants("middle").is_none());
        assert_eq!(tree.descendants("sibling"), Some(vec![]));
        let mut tree = branch();
        tree.children.insert("leaf".into(), vec!["middle".into()]);
        assert!(tree.descendants("root").is_none());
    }

    #[test]
    fn only_confirmed_removed_descendants_unlock_a_parent() {
        let mut tree = branch();
        let all = tree.descendants("root").unwrap();
        assert_eq!(all, ["leaf", "middle", "sibling"]);
        let mut done = HashSet::new();
        assert!(tree.ready("leaf", &[], &done));
        let children = tree.descendants("middle").unwrap();
        done.insert("leaf".into());
        assert!(!tree.ready("middle", &children, &done));
        tree.children.remove("middle");
        assert!(tree.ready("middle", &children, &done));
        tree.children.clear();
        done.insert("sibling".into());
        assert!(!tree.ready("root", &all, &done));
        done.insert("middle".into());
        assert!(tree.ready("root", &all, &done));
        tree.children.insert("root".into(), vec!["new".into()]);
        assert!(!tree.ready("root", &all, &done));
        tree.children.clear();
        tree.eligible.remove("root");
        assert!(!tree.ready("root", &all, &done));
    }

    #[test]
    fn rollback_matches_instance_and_driver_keys_without_prefix_collisions() {
        let paths = vec![
            r"SYSTEM\CURRENTCONTROLSET\ENUM\USB\ABC\1\PARAMETERS\".into(),
            r"SYSTEM\CURRENTCONTROLSET\CONTROL\CLASS\{ABC}\0001\NDi\".to_ascii_uppercase(),
        ];
        assert!(needed_for_undo(r"USB\ABC\1", None, &paths));
        assert!(!needed_for_undo(r"USB\ABC\10", None, &paths));
        assert!(needed_for_undo(r"PCI\XYZ", Some(r"{abc}\0001"), &paths));
        assert!(!needed_for_undo(r"PCI\XYZ", Some(r"{abc}\0002"), &paths));
        for id in [
            r"ROOT\DEV\1",
            r"STORAGE\VOLUME\1",
            r"PCI\SYSTEM\2",
            r"SWD\TEST\3",
        ] {
            assert!(!needed_for_undo(id, None, &paths));
        }
    }

    #[test]
    fn fallback_requires_fresh_approval() {
        for recheck in [true, false] {
            let mut checks = 0;
            let mut calls = Vec::new();
            let result = remove_checked(
                || {
                    checks += 1;
                    if checks == 2 && !recheck {
                        return Err("reconnected or protected".into());
                    }
                    Ok(checks)
                },
                |ticket, method| {
                    calls.push((ticket, method));
                    Ok(if method == Method::ClassInstaller {
                        Outcome::InstallerFailed(1)
                    } else {
                        Outcome::Removed
                    })
                },
            );
            assert_eq!(checks, 2);
            assert_eq!(calls[0], (1, Method::ClassInstaller));
            if recheck {
                assert_eq!(calls[1], (2, Method::ConfigManager));
                assert_eq!(result, Ok(Outcome::Removed));
            } else {
                assert_eq!(calls.len(), 1);
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn no_fallback_on_success_restart_or_guard_failure() {
        for result in [
            Ok(Outcome::Removed),
            Ok(Outcome::Restart),
            Err("unknown state".into()),
        ] {
            let mut calls = 0;
            let _ = remove_checked(
                || Ok(()),
                |_, method| {
                    calls += 1;
                    assert_eq!(method, Method::ClassInstaller);
                    result.clone()
                },
            );
            assert_eq!(calls, 1);
        }
    }

    #[test]
    fn dry_run_only_passes_checked_instances_to_a_mock() {
        let (_set, mut tree) = enumerate().unwrap();
        let mut batch: Vec<_> = tree
            .eligible
            .keys()
            .filter_map(|id| tree.descendants(id).map(|children| (id.clone(), children)))
            .collect();
        batch.sort_by_key(|(_, children)| children.len());
        let mut done = HashSet::new();
        for (id, children) in batch {
            let result = remove_checked(
                || {
                    assert!(tree.ready(&id, &children, &done));
                    assert!(absent(&_set, &tree.eligible[&id], &id));
                    Ok(())
                },
                |(), method| {
                    assert_eq!(method, Method::ClassInstaller);
                    Ok(Outcome::Removed)
                },
            );
            assert_eq!(result, Ok(Outcome::Removed));
            tree.children.retain(|_, ids| {
                ids.retain(|child| child != &id);
                !ids.is_empty()
            });
            tree.eligible.remove(&id);
            done.insert(id);
        }
        eprintln!("Mock removals: {}", done.len());
    }

    #[test]
    fn preview_only() {
        let rows = preview().unwrap();
        eprintln!(
            "Preview: {} absent, {} eligible",
            rows.len(),
            rows.iter().filter(|d| d.blocked.is_empty()).count()
        );
        for device in &rows {
            eprintln!("DEVICE|{}|{}", device.id, device.blocked);
            assert!(device
                .descendants
                .iter()
                .all(|c| rows.iter().any(|d| d.id == *c && d.blocked.is_empty())));
            assert_eq!(
                unsafe {
                    CM_Locate_DevNodeW(&mut 0, wide(&device.id).as_ptr(), CM_LOCATE_DEVNODE_NORMAL)
                },
                CR_NO_SUCH_DEVNODE
            );
        }
    }
}
