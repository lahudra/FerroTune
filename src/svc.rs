//! Read and change the startup type of Windows services.

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_SERVICE_DOES_NOT_EXIST};
use windows_sys::Win32::System::Services::*;

use crate::sys::wide;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Start {
    Automatic,
    AutomaticDelayed,
    Manual,
    Disabled,
    /// Boot/system drivers: we never touch those, only remember them.
    Other(u32),
}

struct Handle(SC_HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            CloseServiceHandle(self.0);
        }
    }
}

fn open(name: &str, access: u32) -> Result<Option<(Handle, Handle)>, String> {
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return Err(format!("OpenSCManager: Win32 error {}", GetLastError()));
        }
        let scm = Handle(scm);
        let n = wide(name);
        let h = OpenServiceW(scm.0, n.as_ptr(), access);
        if h.is_null() {
            let e = GetLastError();
            if e == ERROR_SERVICE_DOES_NOT_EXIST {
                return Ok(None);
            }
            return Err(format!("{name}: Win32 error {e}"));
        }
        Ok(Some((scm, Handle(h))))
    }
}

fn runtime(h: &Handle, name: &str) -> Result<u32, String> {
    unsafe {
        let mut st: SERVICE_STATUS = std::mem::zeroed();
        if QueryServiceStatus(h.0, &mut st) == 0 {
            return Err(format!("{name}: QueryServiceStatus error {}", GetLastError()));
        }
        Ok(st.dwCurrentState)
    }
}

pub fn running(name: &str) -> bool {
    let Ok(Some((_scm, h))) = open(name, SERVICE_QUERY_STATUS) else { return false };
    runtime(&h, name).is_ok_and(|state| state != SERVICE_STOPPED)
}

/// Both reads use the same service handle. A failed query must not look like a stopped service.
pub fn inspect(name: &str) -> Result<Option<(Start, u32)>, String> {
    let Some((_scm, h)) = open(name, SERVICE_QUERY_CONFIG | SERVICE_QUERY_STATUS)? else { return Ok(None) };
    Ok(Some((startup(&h, name)?, runtime(&h, name)?)))
}

pub fn describe(start: Start, state: u32) -> String {
    use crate::sys::l;
    let mode = match start {
        Start::Disabled => l("запуск отключён", "startup disabled"),
        Start::Manual => l("вручную", "manual"),
        Start::Automatic => l("автоматически", "automatic"),
        Start::AutomaticDelayed => l("отложенный запуск", "delayed automatic"),
        Start::Other(_) => l("системный драйвер", "system driver"),
    };
    let current = match state {
        SERVICE_RUNNING => l("работает", "running"),
        SERVICE_STOPPED => l("остановлена", "stopped"),
        SERVICE_PAUSED => l("приостановлена", "paused"),
        SERVICE_START_PENDING => l("запускается", "starting"),
        SERVICE_STOP_PENDING => l("останавливается", "stopping"),
        SERVICE_PAUSE_PENDING => l("приостанавливается", "pausing"),
        SERVICE_CONTINUE_PENDING => l("возобновляется", "resuming"),
        _ => l("состояние неизвестно", "unknown state"),
    };
    format!("{mode} · {current}")
}

pub fn get(name: &str) -> Result<Option<Start>, String> {
    let Some((_scm, h)) = open(name, SERVICE_QUERY_CONFIG)? else { return Ok(None) };
    startup(&h, name).map(Some)
}

fn startup(h: &Handle, name: &str) -> Result<Start, String> {
    unsafe {
        let mut need = 0u32;
        QueryServiceConfigW(h.0, std::ptr::null_mut(), 0, &mut need);
        if GetLastError() != ERROR_INSUFFICIENT_BUFFER {
            return Err(format!("{name}: QueryServiceConfig error {}", GetLastError()));
        }
        let mut buf = vec![0u64; (need as usize).div_ceil(8)];
        let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
        if QueryServiceConfigW(h.0, cfg, need, &mut need) == 0 {
            return Err(format!("{name}: QueryServiceConfig error {}", GetLastError()));
        }
        let start = (*cfg).dwStartType;
        Ok(match start {
            SERVICE_AUTO_START => {
                if delayed(h)? { Start::AutomaticDelayed } else { Start::Automatic }
            }
            SERVICE_DEMAND_START => Start::Manual,
            SERVICE_DISABLED => Start::Disabled,
            other => Start::Other(other),
        })
    }
}

unsafe fn delayed(h: &Handle) -> Result<bool,String> {
    let mut info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: 0 };
    let mut need = 0u32;
    if QueryServiceConfig2W(
        h.0,
        SERVICE_CONFIG_DELAYED_AUTO_START_INFO,
        &mut info as *mut _ as *mut u8,
        std::mem::size_of::<SERVICE_DELAYED_AUTO_START_INFO>() as u32,
        &mut need,
    ) == 0 { return Err(format!("QueryServiceConfig2 error {}",GetLastError())); }
    Ok(info.fDelayedAutostart != 0)
}

pub fn set(name: &str, start: Start) -> Result<(), String> {
    let (raw, delay) = match start {
        Start::Automatic => (SERVICE_AUTO_START, false),
        Start::AutomaticDelayed => (SERVICE_AUTO_START, true),
        Start::Manual => (SERVICE_DEMAND_START, false),
        Start::Disabled => (SERVICE_DISABLED, false),
        Start::Other(_) => return Err(format!("{name}: refusing to change a boot/system driver")),
    };
    let Some((_scm, h)) = open(name, SERVICE_QUERY_CONFIG | SERVICE_CHANGE_CONFIG)? else {
        return Err(format!("{name}: service unavailable"));
    };
    let before = startup(&h, name)?;
    if matches!(before, Start::Other(_)) {
        return Err(format!("{name}: refusing to change a boot/system driver"));
    }
    if start == before { return Ok(()); }
    unsafe {
        let ok = ChangeServiceConfigW(
            h.0,
            SERVICE_NO_CHANGE,
            raw,
            SERVICE_NO_CHANGE,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
        );
        if ok == 0 {
            return Err(format!("{name}: ChangeServiceConfig error {}", GetLastError()));
        }
        if raw == SERVICE_AUTO_START {
            let info = SERVICE_DELAYED_AUTO_START_INFO { fDelayedAutostart: delay as i32 };
            if ChangeServiceConfig2W(h.0, SERVICE_CONFIG_DELAYED_AUTO_START_INFO, &info as *const _ as *const _) == 0 {
                return Err(format!("{name}: ChangeServiceConfig2 error {}", GetLastError()));
            }
        }
    }
    if startup(&h, name)? != start {
        return Err(format!("{name}: startup type verification failed"));
    }
    Ok(())
}
