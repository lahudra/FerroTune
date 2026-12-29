//! Display Driver Uninstaller (Wagnardsoft, MIT) for a full clean before a driver install.
//!
//! The official signed installer is embedded. If DDU is not installed yet, FerroTune installs
//! it silently, uses it, and removes it again after the new driver is in (only if FerroTune
//! was the one that installed it).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::sys::l;
use crate::trust;

pub const VERSION: &str = "18.1.6.3";
pub const SIGNER: &str = "Wagnardsoft";
static SETUP: &[u8] = include_bytes!("../third_party/ddu/DDU-v18.1.6.3_setup.exe");
/// SHA-256 of the embedded installer, checked before it runs.
const SETUP_SHA256: &str = "3d53fcc3506f4b9a55204b0c7e98f0b0e7a67aba113856b87ac6f4f631e481a6";

fn install_dir() -> PathBuf {
    let pf = std::env::var("ProgramW6432").or_else(|_| std::env::var("ProgramFiles")).unwrap_or_else(|_| r"C:\Program Files".into());
    PathBuf::from(pf).join("Display Driver Uninstaller")
}

pub fn exe_path() -> PathBuf {
    install_dir().join("Display Driver Uninstaller.exe")
}

pub fn installed() -> bool {
    exe_path().exists()
}

pub fn running() -> bool {
    crate::sys::process_names().iter().any(|p| p.eq_ignore_ascii_case("Display Driver Uninstaller.exe"))
}

/// Verify existing installations as well as fresh ones.
fn check_exe(exe: &Path) -> Result<(), String> {
    crate::sys::safe_path(exe)?;
    trust::require_signer(exe, SIGNER)
}

/// Make sure DDU is installed. Returns true if FerroTune installed it just now.
pub fn ensure(work: &Path) -> Result<bool, String> {
    if installed() {
        check_exe(&exe_path())?;
        return Ok(false);
    }
    let setup = work.join(format!("DDU-v{VERSION}_setup.exe"));
    use std::io::Write;
    std::fs::File::create_new(&setup).and_then(|mut f| f.write_all(SETUP))
        .map_err(|e| format!("{}: {e}", setup.display()))?;
    use sha2::Digest;
    let hash = sha2::Sha256::digest(std::fs::read(&setup).map_err(|e| e.to_string())?);
    let hex: String = hash.iter().map(|b| format!("{b:02x}")).collect();
    if hex != SETUP_SHA256 {
        let _ = std::fs::remove_file(&setup);
        return Err("DDU installer checksum mismatch".into());
    }
    trust::require_signer(&setup, SIGNER)?;
    let st = Command::new(&setup).arg("/S").status().map_err(|e| format!("DDU setup: {e}"))?;
    let _ = std::fs::remove_file(&setup);
    if !st.success() || !installed() {
        return Err(format!("{} ({st})", l("Не удалось установить DDU", "Could not install DDU")));
    }
    check_exe(&exe_path())?;
    Ok(true)
}

/// Start DDU: remove every NVIDIA driver part, then DDU restarts the PC itself.
/// No restore point from DDU (FerroTune leaves that to the user, see the Overview).
pub fn clean_nvidia_and_restart() -> Result<(), String> {
    let exe = exe_path();
    check_exe(&exe)?;
    Command::new(&exe)
        .args([
            "-Silent",
            "-NoSafeModeMsg",
            "-NoRestorePoint",
            "-CleanNvidia",
            "-RemoveNVCP",
            "-RemoveGFE",
            "-RemovePhysx",
            "-RemoveNvidiaDirs",
            "-RemoveNvidiaCache",
            "-Restart",
        ])
        .current_dir(install_dir())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("DDU: {e}"))
}

/// Remove DDU again (silent NSIS uninstaller).
pub fn uninstall() -> Result<(), String> {
    let un = install_dir().join("uninst.exe");
    if !exe_path().try_exists().map_err(|e| e.to_string())? { return Ok(()); }
    check_exe(&un)?;
    let status = Command::new(un).arg("/S").status().map_err(|e| e.to_string())?;
    if !status.success() || exe_path().try_exists().map_err(|e| e.to_string())? {
        return Err(l("Не удалось подтвердить удаление DDU", "DDU removal unconfirmed").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_installer_matches_hash_and_signer() {
        use sha2::Digest;
        let hex: String = sha2::Sha256::digest(SETUP).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, SETUP_SHA256);
        let p = std::env::temp_dir().join("ferrotune-ddu-test.exe");
        std::fs::write(&p, SETUP).unwrap();
        assert_eq!(trust::signer(&p).unwrap(), SIGNER);
        std::fs::remove_file(&p).unwrap();
    }
}
