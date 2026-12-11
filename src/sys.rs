//! Small Win32 helpers: wide strings, elevation, UI language.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub fn is_elevated() -> bool {
    unsafe {
        let mut tok: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok) == 0 {
            return false;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            tok,
            TokenElevation,
            &mut elev as *mut _ as *mut c_void,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(tok);
        ok != 0 && elev.TokenIsElevated != 0
    }
}

/// Open a web page in the default browser.
pub fn open_url(url: &str) {
    let (verb, target) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), target.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

/// Start this exe again with a UAC prompt. Returns true if the elevated copy launched.
pub fn relaunch_elevated() -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let args: Vec<String> = std::env::args()
        .skip(1)
        .map(|a| if a.contains(' ') { format!("\"{a}\"") } else { a })
        .collect();
    let exe_w = wide(&exe.to_string_lossy());
    let verb = wide("runas");
    let params = wide(&args.join(" "));
    let r = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            exe_w.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    r as isize > 32
}

static RU: AtomicBool = AtomicBool::new(false);

pub fn ru() -> bool {
    RU.load(Ordering::Relaxed)
}

/// Pick RU or EN: `--lang ru|en`, FERROTUNE_LANG, or the system UI language and keyboard layouts.
pub fn init_lang() {
    let arg = std::env::args().skip_while(|a| a != "--lang").nth(1);
    let env = std::env::var("FERROTUNE_LANG").ok();
    let ru = match arg.or(env).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("ru") => true,
        Some("en") => false,
        _ => system_is_russian(),
    };
    RU.store(ru, Ordering::Relaxed);
}

fn system_is_russian() -> bool {
    // Primary language ids: 0x19 Russian, 0x22 Ukrainian, 0x23 Belarusian.
    let slavic = |lang: u16| matches!(lang & 0x3FF, 0x19 | 0x22 | 0x23);
    unsafe {
        if slavic(windows_sys::Win32::Globalization::GetUserDefaultUILanguage()) {
            return true;
        }
        let mut hkl = [std::ptr::null_mut(); 32];
        let n = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayoutList(32, hkl.as_mut_ptr());
        hkl[..n.max(0) as usize].iter().any(|&h| slavic((h as usize & 0xFFFF) as u16))
    }
}

/// Pick the Russian or English variant of a string.
pub fn l<'a>(ru_s: &'a str, en_s: &'a str) -> &'a str {
    if ru() { ru_s } else { en_s }
}

/// In `--cotuner` mode the release build (a GUI program) has no console: make one.
pub fn ensure_console(title: &str) {
    use windows_sys::Win32::System::Console::{AllocConsole, GetConsoleWindow, SetConsoleTitleW};
    unsafe {
        if GetConsoleWindow().is_null() {
            AllocConsole();
        }
        SetConsoleTitleW(wide(title).as_ptr());
    }
}

/// Exe names of all running processes ("chrome.exe", ...).
pub fn process_names() -> Vec<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            out.push(from_wide(&e.szExeFile));
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

