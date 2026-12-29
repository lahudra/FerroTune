//! Trust helpers for files FerroTune later runs as administrator:
//! Authenticode signer check, and folders only administrators can write to.

use std::path::Path;

use windows_sys::Win32::Foundation::{HANDLE, HWND};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows_sys::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
use windows_sys::Win32::Security::WinTrust::*;
use windows_sys::Win32::Security::{
    GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID,
};

use crate::sys::wide;

/// Verify the file's Authenticode signature and return the signer's name ("NVIDIA Corporation").
pub fn signer(path: &Path) -> Result<String, String> {
    let wpath = wide(path.to_str().ok_or("Invalid file path")?);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wpath.as_ptr(),
        hFile: std::ptr::null_mut(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut file;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let hwnd: HWND = -1isize as HWND; // INVALID_HANDLE_VALUE: no UI at all
    let status = unsafe { WinVerifyTrust(hwnd, &mut action, (&mut data as *mut WINTRUST_DATA).cast()) };
    let name = (status == 0).then(|| unsafe { leaf_name(data.hWVTStateData) }).flatten();
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    unsafe { WinVerifyTrust(hwnd, &mut action, (&mut data as *mut WINTRUST_DATA).cast()) };
    if status != 0 {
        return Err(format!("{}: {} (0x{:08X})", path.display(), crate::sys::l("нет действительной цифровой подписи", "no valid digital signature"), status as u32));
    }
    name.ok_or_else(|| "signer name not found".into())
}

/// Signer of a file signed either inside the file or through a Windows catalog (.cat), the way
/// nearly all of Windows' own files are signed. What Autoruns calls "Verified".
pub fn signer_any(path: &Path) -> Result<String, String> {
    signer(path).or_else(|e| catalog_signer(path).map_err(|_| e))
}

fn catalog_signer(path: &Path) -> Result<String, String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Security::Cryptography::Catalog::*;
    let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let h = file.as_raw_handle() as HANDLE;
    let wpath = wide(&path.to_string_lossy());
    for alg in ["SHA256", "SHA1"] {
        unsafe {
            let mut admin: isize = 0;
            let walg = wide(alg);
            if CryptCATAdminAcquireContext2(&mut admin, std::ptr::null(), walg.as_ptr(), std::ptr::null(), 0) == 0 {
                continue;
            }
            let mut len = 0u32;
            CryptCATAdminCalcHashFromFileHandle2(admin, h, &mut len, std::ptr::null_mut(), 0);
            let mut hash = vec![0u8; len as usize];
            let ok = len > 0 && CryptCATAdminCalcHashFromFileHandle2(admin, h, &mut len, hash.as_mut_ptr(), 0) != 0;
            let cat = if ok { CryptCATAdminEnumCatalogFromHash(admin, hash.as_ptr(), len, 0, std::ptr::null_mut()) } else { 0 };
            if cat == 0 {
                CryptCATAdminReleaseContext(admin, 0);
                continue;
            }
            let mut info: CATALOG_INFO = std::mem::zeroed();
            info.cbStruct = std::mem::size_of::<CATALOG_INFO>() as u32;
            let mut result = Err("catalog".to_string());
            if CryptCATCatalogInfoFromContext(cat, &mut info, 0) != 0 {
                let tag = wide(&hash.iter().map(|b| format!("{b:02X}")).collect::<String>());
                let mut ci = WINTRUST_CATALOG_INFO {
                    cbStruct: std::mem::size_of::<WINTRUST_CATALOG_INFO>() as u32,
                    dwCatalogVersion: 0,
                    pcwszCatalogFilePath: info.wszCatalogFile.as_ptr(),
                    pcwszMemberTag: tag.as_ptr(),
                    pcwszMemberFilePath: wpath.as_ptr(),
                    hMemberFile: h,
                    pbCalculatedFileHash: hash.as_mut_ptr(),
                    cbCalculatedFileHash: len,
                    pcCatalogContext: std::ptr::null_mut(),
                    hCatAdmin: admin,
                };
                let mut data: WINTRUST_DATA = std::mem::zeroed();
                data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
                data.dwUIChoice = WTD_UI_NONE;
                data.fdwRevocationChecks = WTD_REVOKE_NONE;
                data.dwUnionChoice = WTD_CHOICE_CATALOG;
                data.Anonymous.pCatalog = &mut ci;
                data.dwStateAction = WTD_STATEACTION_VERIFY;
                let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
                let hwnd: HWND = -1isize as HWND;
                let status = WinVerifyTrust(hwnd, &mut action, (&mut data as *mut WINTRUST_DATA).cast());
                let name = (status == 0).then(|| leaf_name(data.hWVTStateData)).flatten();
                data.dwStateAction = WTD_STATEACTION_CLOSE;
                WinVerifyTrust(hwnd, &mut action, (&mut data as *mut WINTRUST_DATA).cast());
                if let Some(n) = name {
                    result = Ok(n);
                }
            }
            CryptCATAdminReleaseCatalogContext(admin, cat, 0);
            CryptCATAdminReleaseContext(admin, 0);
            if result.is_ok() {
                return result;
            }
        }
    }
    Err("no catalog signature".into())
}

unsafe fn leaf_name(state: HANDLE) -> Option<String> {
    let prov = WTHelperProvDataFromStateData(state);
    if prov.is_null() {
        return None;
    }
    let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
    if sgnr.is_null() || (*sgnr).csCertChain == 0 || (*sgnr).pasCertChain.is_null() {
        return None;
    }
    let cert = (*(*sgnr).pasCertChain).pCert;
    if cert.is_null() { return None; }
    let mut buf = [0u16; 256];
    let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, std::ptr::null(), buf.as_mut_ptr(), buf.len() as u32);
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

/// The file must be validly signed by `expected` (exact signer name).
pub fn require_signer(path: &Path, expected: &str) -> Result<(), String> {
    let who = signer(path)?;
    if who == expected {
        Ok(())
    } else {
        Err(format!("{}: {} «{who}», {} «{expected}»", path.display(), crate::sys::l("подписан", "signed by"), crate::sys::l("а нужен", "expected")))
    }
}

/// Owner Administrators; SYSTEM and Administrators full control, Users read+execute;
/// inherited by everything inside, parent permissions not inherited.
const ADMIN_ONLY: &str = "O:BAD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

/// Validate each parent before creating the next directory or setting permissions.
pub(crate) fn work_dir(name: &str) -> Result<std::path::PathBuf, String> {
    let mut root = std::path::PathBuf::from(std::env::var_os("ProgramData").ok_or("ProgramData")?);
    crate::sys::safe_path(&root)?;
    for part in ["FerroTune", name] {
        root.push(part);
        if let Err(e) = std::fs::create_dir(&root) {
            if e.kind() != std::io::ErrorKind::AlreadyExists || !root.is_dir() {
                return Err(format!("{}: {e}", root.display()));
            }
        }
        admin_only(&root)?;
    }
    Ok(root)
}

/// Make `path` (file or folder) writable only by administrators, replacing whatever was set
/// before (also if someone else created it first: the owner is reset too).
pub fn admin_only(path: &Path) -> Result<(), String> {
    crate::sys::safe_path(path)?;
    unsafe {
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(wide(ADMIN_ONLY).as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) == 0 {
            return Err("security descriptor".into());
        }
        let (mut present, mut defaulted) = (0, 0);
        let mut dacl: *mut ACL = std::ptr::null_mut();
        let mut owner: PSID = std::ptr::null_mut();
        if GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted) == 0
            || present == 0 || dacl.is_null()
            || GetSecurityDescriptorOwner(sd, &mut owner, &mut defaulted) == 0 || owner.is_null()
        {
            windows_sys::Win32::Foundation::LocalFree(sd as _);
            return Err("Invalid security descriptor".into());
        }
        let r = SetNamedSecurityInfoW(
            wide(&path.to_string_lossy()).as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION | OWNER_SECURITY_INFORMATION,
            owner,
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        );
        windows_sys::Win32::Foundation::LocalFree(sd as _);
        if r != 0 {
            return Err(format!("{}: SetNamedSecurityInfo error {r}", path.display()));
        }
    }
    Ok(())
}

#[cfg(test)]
mod catalog_tests {
    #[test]
    fn windows_files_are_catalog_signed() {
        let win = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
        // notepad.exe and svchost.exe have no embedded signature on many builds: catalog only.
        for f in ["svchost.exe", "drivers\\tcpip.sys"] {
            let s = super::signer_any(&win.join(f)).unwrap();
            assert!(s.contains("Microsoft"), "{f}: {s}");
        }
    }
}

