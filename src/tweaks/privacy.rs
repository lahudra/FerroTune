use super::{reg, svc, Hive, Start, Tweak};
use crate::sys::{l, wide};
use windows_sys::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;

const NT: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";

fn policy_edition(edition: &str) -> bool {
    ["Professional", "Enterprise", "Education", "IoTEnterprise"]
        .iter()
        .any(|prefix| edition.starts_with(prefix))
}

// WindowsAI CSP has different servicing baselines for 22H2/23H2 and 24H2.
fn paint_supported(build: u32, revision: u32) -> bool {
    match build {
        22621 | 22631 => revision >= 4870,
        26100 => revision >= 3360,
        _ => build > 26100,
    }
}

fn package_version(full_name: &str) -> Option<[u16; 4]> {
    let mut parts = full_name.split('_').nth(1)?.split('.');
    let mut version = [0; 4];
    for part in &mut version {
        *part = parts.next()?.parse().ok()?;
    }
    parts.next().is_none().then_some(version)
}

fn installed_version(family: &str) -> Option<[u16; 4]> {
    let family = wide(family);
    let (mut count, mut len) = (0, 0);
    let query = |count: &mut u32, names, len: &mut u32, buffer| unsafe {
        GetPackagesByPackageFamily(family.as_ptr(), count, names, len, buffer)
    };
    if query(
        &mut count,
        std::ptr::null_mut(),
        &mut len,
        std::ptr::null_mut(),
    ) != ERROR_INSUFFICIENT_BUFFER
    {
        return None;
    }
    let mut names = vec![std::ptr::null_mut(); count as usize];
    let mut buffer = vec![0u16; len as usize];
    if query(
        &mut count,
        names.as_mut_ptr(),
        &mut len,
        buffer.as_mut_ptr(),
    ) != 0
    {
        return None;
    }
    buffer
        .split(|&c| c == 0)
        .filter_map(|s| package_version(&String::from_utf16(s).ok()?))
        .max()
}

impl Tweak {
    pub fn service_privacy(&self) -> bool {
        matches!(self.id.as_str(), "telemetry" | "system_diagnostics" | "diagnostic_hosts" | "error_reports" | "windows_health" | "mdm_push")
    }

    pub fn privacy_control(&self) -> bool {
        self.service_privacy() || matches!(
            self.id.as_str(),
            "office_telemetry"
                | "onedrive_sync"
                | "paint_ai"
                | "notepad_ai"
                | "biometrics"
                | "general_tips_ads"
                | "narrator_online"
        )
    }

    pub(super) fn privacy_blocker(&self) -> Option<String> {
        if !self.privacy_control() {
            return None;
        }
        let id = self.id.as_str();
        let nt = |name| reg::read_string(Hive::Hklm, NT, name).unwrap_or_default();
        let build = nt("CurrentBuild").parse().unwrap_or(0);
        if matches!(id, "paint_ai" | "biometrics" | "onedrive_sync")
            && !policy_edition(&nt("EditionID"))
        {
            return Some(
                l(
                    "нужна Windows Pro, Enterprise или Education",
                    "requires Windows Pro, Enterprise or Education",
                )
                .into(),
            );
        }
        let reason = match id {
            _ if self.service_privacy() => {
                let mut present = false;
                for op in &self.svc {
                    match svc::inspect(&op.name) {
                        Ok(None) => (),
                        Ok(Some((Start::Other(_), _))) => return Some(op.name.clone()),
                        Ok(Some(_)) => present = true,
                        Err(e) => return Some(e),
                    }
                }
                if present || !self.reg.is_empty() {
                    return None;
                }
                l("службы отсутствуют", "services not installed")
            }
            "paint_ai"
                if !paint_supported(build, nt("UBR").parse().unwrap_or(0))
                    || installed_version("Microsoft.Paint_8wekyb3d8bbwe").is_none() =>
            {
                l(
                    "нужны Paint и обновлённая Windows 11 22H2 или новее",
                    "requires Paint and updated Windows 11 22H2 or later",
                )
            }
            "notepad_ai"
                if build < 22621
                    || installed_version("Microsoft.WindowsNotepad_8wekyb3d8bbwe")
                        < Some([11, 2503, 16, 0]) =>
            {
                l(
                    "нужны Windows 11 22H2 и Блокнот 11.2503.16.0 или новее",
                    "requires Windows 11 22H2 and Notepad 11.2503.16.0 or later",
                )
            }
            "general_tips_ads" | "narrator_online" if build < 22000 => {
                l("только Windows 11", "Windows 11 only")
            }
            _ if build < 10240 => l("нужна Windows 10 или новее", "requires Windows 10 or later"),
            _ => return None,
        };
        Some(reason.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policy_support_boundaries() {
        for edition in ["Core", "CoreSingleLanguage", "", "ServerStandard"] {
            assert!(!policy_edition(edition));
        }
        for edition in [
            "Professional",
            "ProfessionalN",
            "Education",
            "EnterpriseS",
            "IoTEnterprise",
        ] {
            assert!(policy_edition(edition));
        }
        for (build, minimum) in [(22621, 4870), (22631, 4870), (26100, 3360)] {
            assert!(!paint_supported(build, minimum - 1));
            assert!(paint_supported(build, minimum));
        }
        assert!(!paint_supported(22000, 9999));
        assert!(paint_supported(26200, 0));
        assert_eq!(
            package_version("Microsoft.WindowsNotepad_11.2503.16.0_x64__8wekyb3d8bbwe"),
            Some([11, 2503, 16, 0])
        );
        assert_eq!(package_version("bad_11.2503.x.0"), None);
        assert_eq!(package_version("bad_11.2503.16"), None);
    }
}
