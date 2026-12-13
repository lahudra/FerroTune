//! DPC / ISR latency meter (what LatencyMon shows), built on the kernel's own ETW events.
//!
//! A private real-time kernel session (system logger mode, so it does not take over the
//! "NT Kernel Logger" another tool may be using) receives one event per DPC and per ISR.
//! Each event carries the routine's start time and address: run time = event time - start,
//! the address tells which driver it belongs to. Needs administrator rights.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::System::Diagnostics::Etw::*;

use crate::sys::{from_wide, l, wide};

const SESSION: &str = "FerroTune Latency";
const SESSION_GUID: GUID = GUID::from_u128(0xfe770e11_1a7e_4c5a_9d3e_0fe27071a7e1);
/// PerfInfo class: DPC, ISR and other low-level kernel events.
const PERFINFO: GUID = GUID::from_u128(0xce1dbfb4_137e_4da6_87b0_3f59aa102cbc);
const OP_THREADED_DPC: u8 = 66;
const OP_ISR: u8 = 67;
const OP_DPC: u8 = 68;
const OP_TIMER_DPC: u8 = 69;
const OP_ISR_MSI: u8 = 50;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    Dpc,
    Isr,
}

#[derive(Default, Clone, Copy, Debug)]
struct Acc {
    count: u64,
    total: u64,
    max: u64,
}

impl Acc {
    fn add(&mut self, ticks: u64) {
        self.count += 1;
        self.total += ticks;
        self.max = self.max.max(ticks);
    }
}

#[derive(Default)]
struct Collector {
    /// Clock when the measurement started.
    since: u64,
    routines: HashMap<(u64, Kind), Acc>,
    /// Per logical CPU: (DPC ticks, ISR ticks).
    cpus: Vec<(u64, u64)>,
    /// Ticks per (routine, CPU), to tell which driver loads which CPU.
    per_cpu: HashMap<(u64, usize), u64>,
}

#[derive(Clone, Debug, Default)]
pub struct DriverStat {
    pub module: String,
    pub dpc_count: u64,
    pub dpc_max_us: f64,
    pub dpc_total_ms: f64,
    pub isr_count: u64,
    pub isr_max_us: f64,
    pub isr_total_ms: f64,
}

impl DriverStat {
    pub fn max_us(&self) -> f64 {
        self.dpc_max_us.max(self.isr_max_us)
    }
}

#[derive(Clone, Debug, Default)]
pub struct CpuLoad {
    pub dpc_ms: f64,
    pub isr_ms: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub secs: f64,
    /// Sorted by highest single execution time.
    pub drivers: Vec<DriverStat>,
    pub cpus: Vec<CpuLoad>,
    pub max_dpc_us: f64,
    pub max_isr_us: f64,
    pub lost: u32,
    /// Per logical CPU: milliseconds per driver module (lower-case file name).
    pub cpu_modules: Vec<HashMap<String, f64>>,
}

impl Report {
    /// Share of a CPU's time spent in DPCs + ISRs, in percent.
    pub fn cpu_percent(&self, cpu: usize) -> f64 {
        self.cpus.get(cpu).map_or(0.0, |c| (c.dpc_ms + c.isr_ms) / (self.secs * 10.0))
    }

    /// Same, without the work of drivers whose name starts with one of `skip`
    /// (e.g. the GPU's own interrupts when deciding where to move the GPU).
    pub fn cpu_percent_without(&self, cpu: usize, skip: &[&str]) -> f64 {
        let own: f64 = self
            .cpu_modules
            .get(cpu)
            .map_or(0.0, |m| m.iter().filter(|(k, _)| skip.iter().any(|s| k.starts_with(s))).map(|(_, v)| v).sum());
        (self.cpu_percent(cpu) - own / (self.secs * 10.0)).max(0.0)
    }
}

fn same_guid(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// How long a routine ran. None for a broken event: now and then Windows reports one with no start time
/// (zero), which would count as a routine running ever since the PC was switched on.
fn run_time(since: u64, start: u64, end: u64) -> Option<u64> {
    (start >= since).then(|| end.checked_sub(start)).flatten()
}

fn qpc_now() -> u64 {
    let mut t = 0i64;
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut t) };
    t.max(0) as u64
}

unsafe extern "system" fn on_event(rec: *mut EVENT_RECORD) {
    let r = &*rec;
    if !same_guid(&r.EventHeader.ProviderId, &PERFINFO) || r.UserData.is_null() || r.UserContext.is_null() {
        return;
    }
    let kind = match r.EventHeader.EventDescriptor.Opcode {
        OP_DPC | OP_TIMER_DPC | OP_THREADED_DPC => Kind::Dpc,
        OP_ISR | OP_ISR_MSI => Kind::Isr,
        _ => return,
    };
    // Payload (64-bit kernel): InitialTime u64, Routine pointer.
    if r.UserDataLength < 16 {
        return;
    }
    let data = std::slice::from_raw_parts(r.UserData as *const u8, r.UserDataLength as usize);
    let initial = u64::from_le_bytes(data[0..8].try_into().unwrap());
    let routine = u64::from_le_bytes(data[8..16].try_into().unwrap());
    let c = &mut *(r.UserContext as *mut Collector);
    let Some(ticks) = run_time(c.since, initial, r.EventHeader.TimeStamp as u64) else { return };
    c.routines.entry((routine, kind)).or_default().add(ticks);
    let cpu = r.BufferContext.Anonymous.ProcessorIndex as usize;
    if c.cpus.len() <= cpu {
        c.cpus.resize(cpu + 1, (0, 0));
    }
    match kind {
        Kind::Dpc => c.cpus[cpu].0 += ticks,
        Kind::Isr => c.cpus[cpu].1 += ticks,
    }
    *c.per_cpu.entry((routine, cpu)).or_default() += ticks;
}

/// EVENT_TRACE_PROPERTIES followed by room for the session name.
struct Props {
    buf: Vec<u64>,
}

impl Props {
    fn new(system_logger: bool) -> Props {
        let size = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() + 1024;
        let mut buf = vec![0u64; size.div_ceil(8)];
        let p = buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES;
        unsafe {
            (*p).Wnode.BufferSize = size as u32;
            (*p).Wnode.Flags = 0x0002_0000; // WNODE_FLAG_TRACED_GUID
            (*p).Wnode.ClientContext = 1; // QPC timestamps (same clock as InitialTime)
            (*p).Wnode.Guid = if system_logger { SESSION_GUID } else { SystemTraceControlGuid };
            (*p).BufferSize = 256; // KB
            (*p).MinimumBuffers = 64;
            (*p).MaximumBuffers = 256;
            (*p).FlushTimer = 1;
            (*p).LogFileMode = EVENT_TRACE_REAL_TIME_MODE | if system_logger { EVENT_TRACE_SYSTEM_LOGGER_MODE } else { 0 };
            (*p).EnableFlags = EVENT_TRACE_FLAG_DPC | EVENT_TRACE_FLAG_INTERRUPT;
            (*p).LoggerNameOffset = std::mem::size_of::<EVENT_TRACE_PROPERTIES>() as u32;
        }
        Props { buf }
    }

    fn ptr(&mut self) -> *mut EVENT_TRACE_PROPERTIES {
        self.buf.as_mut_ptr() as *mut EVENT_TRACE_PROPERTIES
    }
}

fn stop_session(name: &str) -> u32 {
    let n = wide(name);
    let mut p = Props::new(true);
    unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, n.as_ptr(), p.ptr(), EVENT_TRACE_CONTROL_STOP) }
}

fn enable_debug_privilege() {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return;
        }
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        let name = wide("SeDebugPrivilege");
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            AdjustTokenPrivileges(token, 0, &tp, 0, std::ptr::null_mut(), std::ptr::null_mut());
        }
        CloseHandle(token);
    }
}

/// Loaded kernel modules: (base address, file name), sorted by address.
fn modules() -> Vec<(u64, String)> {
    use windows_sys::Win32::System::ProcessStatus::{EnumDeviceDrivers, GetDeviceDriverBaseNameW};
    enable_debug_privilege(); // Windows 11 24H2+ hides kernel addresses without it
    let mut bases = vec![std::ptr::null_mut(); 1024];
    let mut need = 0u32;
    unsafe {
        if EnumDeviceDrivers(bases.as_mut_ptr(), (bases.len() * 8) as u32, &mut need) == 0 {
            return vec![];
        }
    }
    bases.truncate(need as usize / 8);
    let mut out: Vec<(u64, String)> = bases
        .iter()
        .filter(|b| !b.is_null())
        .map(|&b| {
            let mut name = [0u16; 260];
            let n = unsafe { GetDeviceDriverBaseNameW(b, name.as_mut_ptr(), name.len() as u32) };
            (b as u64, from_wide(&name[..n as usize]))
        })
        .collect();
    out.sort_by_key(|m| m.0);
    out
}

fn module_of(mods: &[(u64, String)], addr: u64) -> String {
    match mods.partition_point(|m| m.0 <= addr) {
        0 => l("неизвестно", "unknown").into(),
        i => mods[i - 1].1.clone(),
    }
}

fn qpc_freq() -> u64 {
    let mut f = 0i64;
    unsafe { windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut f) };
    f.max(1) as u64
}

/// Measure for `secs` seconds (or until `cancel`). Needs administrator rights.
pub fn measure(secs: u64, cancel: &AtomicBool) -> Result<Report, String> {
    let _ = stop_session(SESSION); // left over from a crash
    let since = qpc_now();
    let name = wide(SESSION);
    let mut handle = CONTROLTRACE_HANDLE { Value: 0 };
    let mut props = Props::new(true);
    let mut err = unsafe { StartTraceW(&mut handle, name.as_ptr(), props.ptr()) };
    let mut session_name = name.clone();
    if err != 0 {
        // Older Windows: fall back to the classic NT Kernel Logger (fails if another tool holds it).
        let kname = wide("NT Kernel Logger");
        let mut kprops = Props::new(false);
        let e2 = unsafe { StartTraceW(&mut handle, kname.as_ptr(), kprops.ptr()) };
        if e2 != 0 {
            return Err(match e2 {
                5 => l("Нужны права администратора.", "Needs administrator rights.").into(),
                183 => l("Ядро уже трассирует другая программа (LatencyMon, Process Monitor?): закрой её.", "Another tool (LatencyMon, Process Monitor?) is already tracing the kernel: close it.").into(),
                e => format!("StartTrace: Win32 error {err} / {e}"),
            });
        }
        err = 0;
        props = kprops;
        session_name = kname;
    }
    let _ = err;

    let mut collector = Box::new(Collector { since, ..Default::default() });
    let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
    logfile.LoggerName = session_name.as_ptr() as *mut u16;
    logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    logfile.Anonymous2.EventRecordCallback = Some(on_event);
    logfile.Context = &mut *collector as *mut Collector as *mut _;
    let trace = unsafe { OpenTraceW(&mut logfile) };
    if trace.Value == u64::MAX {
        unsafe { ControlTraceW(handle, std::ptr::null(), props.ptr(), EVENT_TRACE_CONTROL_STOP) };
        return Err("OpenTrace failed".into());
    }
    // ProcessTrace blocks until the session stops; the collector is only touched on that thread.
    let worker = std::thread::spawn(move || unsafe {
        ProcessTrace(&trace, 1, std::ptr::null(), std::ptr::null());
    });
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(secs) && !cancel.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let elapsed = start.elapsed().as_secs_f64();
    let lost = unsafe {
        ControlTraceW(handle, std::ptr::null(), props.ptr(), EVENT_TRACE_CONTROL_STOP);
        (*props.ptr()).EventsLost
    };
    let _ = worker.join();
    unsafe { CloseTrace(trace) };

    Ok(build_report(&collector, &modules(), qpc_freq(), elapsed, lost))
}

fn build_report(c: &Collector, mods: &[(u64, String)], freq: u64, secs: f64, lost: u32) -> Report {
    let us = |t: u64| t as f64 * 1_000_000.0 / freq as f64;
    let mut by_mod: HashMap<String, DriverStat> = HashMap::new();
    for (&(addr, kind), a) in &c.routines {
        let m = module_of(mods, addr);
        let d = by_mod.entry(m.clone()).or_insert_with(|| DriverStat { module: m, ..Default::default() });
        match kind {
            Kind::Dpc => {
                d.dpc_count += a.count;
                d.dpc_max_us = d.dpc_max_us.max(us(a.max));
                d.dpc_total_ms += us(a.total) / 1000.0;
            }
            Kind::Isr => {
                d.isr_count += a.count;
                d.isr_max_us = d.isr_max_us.max(us(a.max));
                d.isr_total_ms += us(a.total) / 1000.0;
            }
        }
    }
    let mut drivers: Vec<DriverStat> = by_mod.into_values().collect();
    drivers.sort_by(|a, b| b.max_us().total_cmp(&a.max_us()));
    let mut cpu_modules: Vec<HashMap<String, f64>> = Vec::new();
    for (&(addr, cpu), &t) in &c.per_cpu {
        if cpu_modules.len() <= cpu {
            cpu_modules.resize_with(cpu + 1, HashMap::new);
        }
        *cpu_modules[cpu].entry(module_of(mods, addr).to_lowercase()).or_default() += us(t) / 1000.0;
    }
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).max(c.cpus.len());
    let mut cpus = vec![CpuLoad::default(); threads];
    for (i, &(d, isr)) in c.cpus.iter().enumerate() {
        cpus[i] = CpuLoad { dpc_ms: us(d) / 1000.0, isr_ms: us(isr) / 1000.0 };
    }
    Report {
        secs,
        max_dpc_us: drivers.iter().map(|d| d.dpc_max_us).fold(0.0, f64::max),
        max_isr_us: drivers.iter().map(|d| d.isr_max_us).fold(0.0, f64::max),
        drivers,
        cpus,
        lost,
        cpu_modules,
    }
}

/// Plain-language name for well-known drivers.
pub fn friendly(module: &str) -> &'static str {
    let m = module.to_ascii_lowercase();
    let table: &[(&str, &str, &str)] = &[
        ("nvlddmkm", "Видеодрайвер NVIDIA", "NVIDIA graphics driver"),
        ("amdkmdag", "Видеодрайвер AMD", "AMD graphics driver"),
        ("igdkmd", "Видеодрайвер Intel", "Intel graphics driver"),
        ("dxgkrnl", "Ядро DirectX", "DirectX kernel"),
        ("ndis", "Сеть (NDIS)", "Networking (NDIS)"),
        ("tcpip", "Сеть (TCP/IP)", "Networking (TCP/IP)"),
        ("rt640x64", "Сетевая карта Realtek", "Realtek network adapter"),
        ("rtcx21", "Сетевая карта Realtek", "Realtek network adapter"),
        ("e1d", "Сетевая карта Intel", "Intel network adapter"),
        ("e2f", "Сетевая карта Intel", "Intel network adapter"),
        ("netwtw", "Wi-Fi Intel", "Intel Wi-Fi"),
        ("rtwlane", "Wi-Fi Realtek", "Realtek Wi-Fi"),
        ("usbxhci", "USB 3 контроллер", "USB 3 controller"),
        ("ucx01000", "USB (общий драйвер)", "USB (common driver)"),
        ("usbport", "USB 2 контроллер", "USB 2 controller"),
        ("hidclass", "Устройства ввода (HID)", "Input devices (HID)"),
        ("mouclass", "Мышь", "Mouse"),
        ("kbdclass", "Клавиатура", "Keyboard"),
        ("wdf01000", "Драйверы WDF (USB, устройства)", "WDF drivers (USB, devices)"),
        ("storport", "Диски (storport)", "Disks (storport)"),
        ("stornvme", "NVMe-диск", "NVMe drive"),
        ("storahci", "SATA-диск", "SATA drive"),
        ("hdaudbus", "Звук HD Audio", "HD Audio bus"),
        ("portcls", "Звук (драйвер класса)", "Audio (class driver)"),
        ("acpi", "ACPI (питание, плата)", "ACPI (power, board)"),
        ("ntoskrnl", "Ядро Windows", "Windows kernel"),
        ("hal", "HAL", "HAL"),
        ("wdfilter", "Microsoft Defender", "Microsoft Defender"),
        ("amdppm", "Питание CPU AMD", "AMD CPU power"),
        ("intelppm", "Питание CPU Intel", "Intel CPU power"),
    ];
    table.iter().find(|(k, _, _)| m.starts_with(k)).map_or("", |(_, ru, en)| l(ru, en))
}

/// 0 = good, 1 = so-so, 2 = bad (LatencyMon-like thresholds on the worst single run).
pub fn verdict(max_us: f64) -> i32 {
    if max_us < 500.0 {
        0
    } else if max_us < 1000.0 {
        1
    } else {
        2
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real case: "30409765683 us", the PC's whole uptime, from one event without a start time.
    #[test]
    fn events_without_a_start_time_are_dropped() {
        let since = 300_000_000_000;
        assert_eq!(run_time(since, 0, since + 5_000), None);
        assert_eq!(run_time(since, since - 1, since + 5_000), None); // began before the measurement
        assert_eq!(run_time(since, since + 100, since + 50), None); // ends before it starts
        assert_eq!(run_time(since, since + 100, since + 2_370), Some(2_270));
    }

    #[test]
    fn report_from_synthetic_events() {
        let mut c = Collector::default();
        c.routines.insert((0x1500, Kind::Dpc), Acc { count: 10, total: 10_000, max: 3_000 });
        c.routines.insert((0x2100, Kind::Isr), Acc { count: 5, total: 500, max: 200 });
        c.cpus = vec![(10_000, 0), (0, 500)];
        c.per_cpu.insert((0x1500, 0), 10_000);
        c.per_cpu.insert((0x2100, 1), 500);
        let mods = vec![(0x1000, "nvlddmkm.sys".to_string()), (0x2000, "USBXHCI.SYS".to_string())];
        // 1 MHz clock: ticks = microseconds.
        let r = build_report(&c, &mods, 1_000_000, 10.0, 0);
        assert_eq!(r.drivers[0].module, "nvlddmkm.sys");
        assert_eq!(r.drivers[0].dpc_max_us, 3000.0);
        assert_eq!(r.max_isr_us, 200.0);
        assert!((r.cpu_percent(0) - 0.1).abs() < 1e-9); // 10 ms of 10 s
        assert!(r.cpu_percent_without(0, &["nvlddmkm"]) < 1e-9);
        assert_eq!(verdict(r.max_dpc_us), 2);
        assert!(!friendly("nvlddmkm.sys").is_empty());
    }

    /// Only meaningful as administrator: `cargo test latency_live -- --ignored`.
    #[test]
    #[ignore]
    fn latency_live() {
        let r = measure(3, &AtomicBool::new(false)).unwrap();
        assert!(!r.drivers.is_empty(), "no DPC/ISR events");
        for d in r.drivers.iter().take(8) {
            eprintln!("{:<20} dpc {:>7.1} us isr {:>7.1} us", d.module, d.dpc_max_us, d.isr_max_us);
        }
    }
}

