//! 0.5 ms system timer resolution, held by a tiny background copy of FerroTune.
//!
//! `ferrotune --timer` asks Windows for a 0.5 ms timer and then just waits (no window, ~0% CPU).
//! On Windows 11 a request only counts for everyone when
//! `kernel\GlobalTimerResolutionRequests = 1`: the `timer_res` tweak sets that and the
//! autostart entry; this file is the process itself.

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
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
        if mutex.is_null() || GetLastError() == ERROR_ALREADY_EXISTS {
            return 0; // already running
        }
        let e = wide(STOP);
        let stop = CreateEventW(std::ptr::null(), 1, 0, e.as_ptr());
        let mut cur = 0u32;
        if NtSetTimerResolution(TARGET, 1, &mut cur) < 0 {
            return 1;
        }
        if !stop.is_null() {
            WaitForSingleObject(stop, INFINITE);
            CloseHandle(stop);
        } else {
            loop {
                std::thread::park();
            }
        }
        NtSetTimerResolution(TARGET, 0, &mut cur);
        CloseHandle(mutex);
    }
    0
}

pub fn spawn() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    std::process::Command::new(exe).arg(FLAG).creation_flags(0x0800_0000 | 0x0000_0008).spawn().map(|_| ()).map_err(|e| e.to_string())
}

pub fn stop() {
    unsafe {
        let e = wide(STOP);
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, e.as_ptr());
        if !h.is_null() {
            SetEvent(h);
            CloseHandle(h);
        }
        // Wait until it is really gone: a copy started right after would see it and quit.
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let m = wide(MUTEX);
        for _ in 0..50 {
            let h = OpenMutexW(SYNCHRONIZE, 0, m.as_ptr());
            if h.is_null() {
                break;
            }
            CloseHandle(h);
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn query_works() {
        let ms = super::current_ms().unwrap();
        assert!(ms > 0.0 && ms <= 16.0, "{ms}");
    }
}
