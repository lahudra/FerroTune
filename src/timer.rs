//! 0.5 ms system timer resolution, held by a tiny background copy of FerroTune.
//!
//! `ferrotune --timer` asks Windows for a 0.5 ms timer and then just waits (no window, ~0% CPU).
//! On Windows 11 a request only counts for everyone when
//! `kernel\GlobalTimerResolutionRequests = 1`: the `timer_res` tweak sets that and the
//! autostart entry; this file is the process itself.

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND};
use windows_sys::Win32::System::Threading::{CreateEventW, CreateMutexW, OpenEventW, OpenMutexW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE};

use crate::sys::wide;

pub const FLAG: &str = "--timer";
const MUTEX: &str = r"Local\FerroTuneTimer";
const STOP: &str = r"Local\FerroTuneTimerStop";
/// 0.5 ms in 100 ns units.
const TARGET: u32 = 5000;

#[link(name = "ntdll", kind = "raw-dylib")]
extern "system" {
    fn NtSetTimerResolution(desired: u32, set: u8, current: *mut u32) -> i32;
    fn NtQueryTimerResolution(coarsest: *mut u32, finest: *mut u32, current: *mut u32) -> i32;
}

/// Current system timer resolution in milliseconds.
pub fn current_ms() -> Option<f64> {
    let (mut a, mut b, mut c) = (0u32, 0u32, 0u32);
    (unsafe { NtQueryTimerResolution(&mut a, &mut b, &mut c) } >= 0).then(|| c as f64 / 10_000.0)
}

/// Another program that holds the timer for the user (SetTimerResolution, TimerResolution, ISLC):
/// its exe name, if one is running.
pub fn other_holder() -> Option<String> {
    crate::sys::process_names().into_iter().find(|n| {
        let n = n.to_lowercase();
        n.contains("timerres") || n.starts_with("islc") || n.starts_with("intelligent standby list cleaner")
    })
}

/// The background process: hold 0.5 ms until FerroTune signals stop.
pub fn run() -> i32 {
    unsafe {
        let m = wide(MUTEX);
        let mutex = CreateMutexW(std::ptr::null(), 1, m.as_ptr());
        if mutex.is_null() { return 1; }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(mutex);
            return 0;
        }
        let mut cur = 0u32;
        if NtSetTimerResolution(TARGET, 1, &mut cur) < 0 {
            CloseHandle(mutex);
            return 1;
        }
        // The event doubles as a ready signal. Publish it only after the request succeeded.
        let stop = CreateEventW(std::ptr::null(), 1, 0, wide(STOP).as_ptr());
        if stop.is_null() {
            NtSetTimerResolution(TARGET, 0, &mut cur);
            CloseHandle(mutex);
            return 1;
        }
        WaitForSingleObject(stop, INFINITE);
        CloseHandle(stop);
        NtSetTimerResolution(TARGET, 0, &mut cur);
        CloseHandle(mutex);
    }
    0
}

fn signal(name: &str, stop: bool) -> Result<bool, String> {
    let name = wide(name);
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr());
        if h.is_null() {
            return if GetLastError() == ERROR_FILE_NOT_FOUND { Ok(false) } else { Err(std::io::Error::last_os_error().to_string()) };
        }
        let result = if stop && SetEvent(h) == 0 { Err(std::io::Error::last_os_error().to_string()) } else { Ok(true) };
        CloseHandle(h);
        result
    }
}

pub fn running() -> Result<bool, String> {
    signal(STOP, false)
}

pub fn spawn() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    if running()? { return Ok(()); }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut child = std::process::Command::new(exe).arg(FLAG).creation_flags(0x0800_0000 | 0x0000_0008).spawn().map_err(|e| e.to_string())?;
    for _ in 0..150 {
        if running()? { return Ok(()); }
        if child.try_wait().map_err(|e| e.to_string())?.is_some() { break; }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if running()? { return Ok(()); }
    // Only our own child, which failed to finish initialization.
    if child.try_wait().map_err(|e| e.to_string())?.is_none() {
        child.kill().map_err(|e| e.to_string())?;
        child.wait().map_err(|e| e.to_string())?;
    }
    Err(crate::sys::l("Не удалось запустить таймер FerroTune", "FerroTune timer failed to start").into())
}

pub fn stop() -> Result<(), String> {
    signal(STOP, true)?;
    const SYNCHRONIZE: u32 = 0x0010_0000;
    let m = wide(MUTEX);
    for _ in 0..50 {
        unsafe {
            let h = OpenMutexW(SYNCHRONIZE, 0, m.as_ptr());
            if h.is_null() {
                return if GetLastError() == ERROR_FILE_NOT_FOUND { Ok(()) } else { Err(std::io::Error::last_os_error().to_string()) };
            }
            CloseHandle(h);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(crate::sys::l("Таймер FerroTune ещё работает", "FerroTune timer is still running").into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_probe_never_stops_worker() {
        let name = format!("FerroTuneTimerTest{}", std::process::id());
        assert!(!signal(&name, false).unwrap());
        unsafe {
            let e = CreateEventW(std::ptr::null(), 1, 0, wide(&name).as_ptr());
            assert!(!e.is_null());
            assert!(signal(&name, false).unwrap());
            assert_eq!(WaitForSingleObject(e, 0), windows_sys::Win32::Foundation::WAIT_TIMEOUT);
            assert!(signal(&name, true).unwrap());
            assert_eq!(WaitForSingleObject(e, 0), windows_sys::Win32::Foundation::WAIT_OBJECT_0);
            CloseHandle(e);
        }
        assert!(!signal(&name, false).unwrap());
    }

    #[test]
    fn query_works() {
        let ms = super::current_ms().unwrap();
        assert!(ms > 0.0 && ms <= 16.0, "{ms}");
    }
}
