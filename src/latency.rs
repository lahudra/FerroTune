//! DPC / ISR latency meter (what LatencyMon shows), built on the kernel's own ETW events.
//!
//! A private real-time kernel session (system logger mode, so it does not take over the
//! "NT Kernel Logger" another tool may be using) receives one event per DPC and per ISR.
//! Each event carries the routine's start time and address: run time = event time - start,
//! the address tells which driver it belongs to. Needs administrator rights.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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

/// How often each run time came up, in steps of about 6%: enough for "99.9% are shorter than", at a fixed size however
/// long the measurement runs.
struct Histogram(Vec<u64>);

impl Default for Histogram {
    fn default() -> Self {
        Histogram(vec![0; 61 * 16])
    }
}

impl Histogram {
    fn slot(ticks: u64) -> usize {
        if ticks < 16 {
            return ticks as usize;
        }
        let e = ticks.ilog2() as usize;
        (e - 3) * 16 + (ticks >> (e - 4) & 15) as usize
    }

    /// The longest run time that lands in this slot.
    fn top(slot: usize) -> u64 {
        if slot < 16 { slot as u64 } else { ((((slot % 16 + 17) as u128) << (slot / 16 - 1)) - 1) as u64 }
    }

    fn add(&mut self, ticks: u64) {
        self.0[Self::slot(ticks)] += 1;
    }

    /// `share` (0..1) of all runs were not longer than this.
    fn percentile(&self, share: f64) -> u64 {
        let all: u64 = self.0.iter().sum();
        let need = (all as f64 * share).ceil() as u64;
        let mut seen = 0;
        self.0.iter().position(|n| { seen += n; all > 0 && seen >= need }).map_or(0, Self::top)
    }
}

#[derive(Default)]
struct Collector {
    /// Clock when the measurement started.
    since: u64,
    /// Longer than this is not a run time (the PC slept meanwhile): Windows itself stops with a blue screen long before.
    broken: u64,
    /// From here on a run is long enough to be felt (`FELT_US`).
    felt: u64,
    long_runs: u64,
    dpcs: Histogram,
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
    /// 99.9% of the DPCs were shorter.
    pub dpc999_us: f64,
    /// DPCs and ISRs of at least `FELT_US`.
    pub long_runs: u64,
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

/// `verdict` starts to complain here.
const FELT_US: u64 = 500;
const BROKEN_SECS: u64 = 10;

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
    // Never waits long: the other side only takes it once a second to copy the numbers.
    let Ok(mut c) = (*(r.UserContext as *const Mutex<Collector>)).lock() else { return };
    let c = &mut *c;
    let Some(ticks) = run_time(c.since, initial, r.EventHeader.TimeStamp as u64).filter(|&t| t < c.broken) else { return };
    c.long_runs += u64::from(ticks >= c.felt);
    if kind == Kind::Dpc {
        c.dpcs.add(ticks);
    }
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

fn stop_session(handle: CONTROLTRACE_HANDLE, props: &mut Props) -> u32 {
    unsafe { ControlTraceW(handle, std::ptr::null(), props.ptr(), EVENT_TRACE_CONTROL_STOP) }
}

struct ModuleAccess(windows_sys::Win32::Foundation::HANDLE, windows_sys::Win32::Security::TOKEN_PRIVILEGES);

impl Drop for ModuleAccess {
    fn drop(&mut self) {
        unsafe {
            if self.1.PrivilegeCount != 0 {
                windows_sys::Win32::Security::AdjustTokenPrivileges(self.0, 0, &self.1, 0, std::ptr::null_mut(), std::ptr::null_mut());
            }
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn enable_debug_privilege() -> Option<ModuleAccess> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LUID};
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut luid = LUID { LowPart: 0, HighPart: 0 };
        let name = wide("SeDebugPrivilege");
        if LookupPrivilegeValueW(std::ptr::null(), name.as_ptr(), &mut luid) != 0 {
            let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
            let mut previous: TOKEN_PRIVILEGES = std::mem::zeroed();
            let mut len = 0;
            if AdjustTokenPrivileges(token, 0, &tp, std::mem::size_of_val(&previous) as u32, &mut previous, &mut len) != 0 {
                return Some(ModuleAccess(token, previous));
            }
        }
        CloseHandle(token);
        None
    }
}

/// Loaded kernel modules: (base address, file name), sorted by address.
fn modules() -> Vec<(u64, String)> {
    use windows_sys::Win32::System::ProcessStatus::{EnumDeviceDrivers, GetDeviceDriverBaseNameW};
    let _access = enable_debug_privilege(); // Windows 11 24H2+ hides kernel addresses without it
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

/// The running session, for `stop_at_exit`.
static RUNNING: Mutex<Option<u64>> = Mutex::new(None);

/// The program closes in the middle of a measurement: without this Windows would go on tracing until the next start.
pub fn stop_at_exit() {
    if let Some(value) = RUNNING.lock().ok().and_then(|mut r| r.take()) {
        stop_session(CONTROLTRACE_HANDLE { Value: value }, &mut Props::new(true));
    }
}

/// Measure for `secs` seconds (or until `cancel`). Needs administrator rights.
pub fn measure(secs: u64, cancel: &AtomicBool) -> Result<Report, String> {
    measure_live(Some(secs), cancel, |_, _| {})
}

/// The same with a look at the numbers on the way: `tick` gets the seconds so far once a second, and a function that
/// builds the report up to now. `secs` None = until `cancel`.
pub fn measure_live(secs: Option<u64>, cancel: &AtomicBool, mut tick: impl FnMut(f64, &dyn Fn() -> Report)) -> Result<Report, String> {
    let busy = l("Замер задержек уже запущен.", "A latency measurement is already active.");
    let mut owner = RUNNING.lock().map_err(|_| busy)?;
    if owner.is_some() { return Err(busy.into()); }
    let since = qpc_now();
    let name = wide(SESSION);
    let mut handle = CONTROLTRACE_HANDLE { Value: 0 };
    let mut props = Props::new(true);
    let err = unsafe { StartTraceW(&mut handle, name.as_ptr(), props.ptr()) };
    let mut session_name = name;
    if err == 183 { return Err(busy.into()); }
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
        props = kprops;
        session_name = kname;
    }
    *owner = Some(handle.Value);
    drop(owner);

    let freq = qpc_freq();
    let collector = Arc::new(Mutex::new(Collector { since, broken: BROKEN_SECS * freq, felt: FELT_US * freq / 1_000_000, ..Default::default() }));
    let mut logfile: EVENT_TRACE_LOGFILEW = unsafe { std::mem::zeroed() };
    logfile.LoggerName = session_name.as_ptr() as *mut u16;
    logfile.Anonymous1.ProcessTraceMode = PROCESS_TRACE_MODE_REAL_TIME | PROCESS_TRACE_MODE_EVENT_RECORD | PROCESS_TRACE_MODE_RAW_TIMESTAMP;
    logfile.Anonymous2.EventRecordCallback = Some(on_event);
    logfile.Context = Arc::as_ptr(&collector) as *mut _;
    let trace = unsafe { OpenTraceW(&mut logfile) };
    if trace.Value == u64::MAX {
        stop_session(handle, &mut props);
        RUNNING.lock().ok().and_then(|mut r| r.take());
        return Err("OpenTrace failed".into());
    }
    // The callback can run until ProcessTrace returns, even on early exit.
    let keep_alive = collector.clone();
    let worker = std::thread::spawn(move || {
        let _collector = keep_alive;
        unsafe { ProcessTrace(&trace, 1, std::ptr::null(), std::ptr::null()) }
    });
    let start = Instant::now();
    let mods = std::cell::OnceCell::new();
    let snapshot = |secs: f64, lost: u32, mods: &[(u64, String)]| build_report(&collector.lock().unwrap_or_else(|e| e.into_inner()), mods, freq, secs, lost);
    let mut next = 1.0;
    while !worker.is_finished() && secs.is_none_or(|s| start.elapsed() < Duration::from_secs(s)) && !cancel.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
        let t = start.elapsed().as_secs_f64();
        if t >= next {
            next = t.floor() + 1.0;
            tick(t, &|| snapshot(t, 0, mods.get_or_init(modules)));
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let stopped = stop_session(handle, &mut props);
    let lost = unsafe {
        // Events that never made it into a buffer, and buffers that came too fast for us.
        (*props.ptr()).EventsLost.saturating_add((*props.ptr()).RealTimeBuffersLost)
    };
    // A failed stop must not strand a worker waiting for new events.
    if stopped != 0 { unsafe { CloseTrace(trace) }; }
    let result = worker.join();
    if stopped == 0 { unsafe { CloseTrace(trace) }; }
    RUNNING.lock().ok().and_then(|mut r| r.take());
    if stopped != 0 { return Err(format!("ControlTrace: {stopped}")); }
    let rc = result.map_err(|_| "ProcessTrace worker failed")?;
    if rc != 0 { return Err(format!("ProcessTrace: {rc}")); }

    // Drivers may have been loaded meanwhile: the list is read anew.
    Ok(snapshot(elapsed, lost, &modules()))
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
        dpc999_us: us(c.dpcs.percentile(0.999)).min(drivers.iter().map(|d| d.dpc_max_us).fold(0.0, f64::max)),
        long_runs: c.long_runs,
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
    fn active_measurement_is_not_interrupted() {
        // Only the in-process guard is exercised. No ETW APIs are called.
        let mut state = RUNNING.lock().unwrap();
        if state.is_some() { return; }
        *state = Some(42);
        drop(state);
        let result = measure(0, &AtomicBool::new(true));
        assert_eq!(RUNNING.lock().unwrap().take(), Some(42));
        assert!(result.is_err());
    }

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

    #[test]
    fn percentiles_are_close_enough() {
        for t in (0..5000).chain([1 << 20, (1 << 20) + 12345, u64::MAX / 3, u64::MAX]) {
            let top = Histogram::top(Histogram::slot(t));
            assert!(top >= t && (top - t) as f64 <= t as f64 / 16.0, "{t} -> {top}");
        }
        let mut h = Histogram::default();
        assert_eq!(h.percentile(0.999), 0);
        (0..9990).for_each(|_| h.add(40));
        (0..10).for_each(|_| h.add(9000)); // 0.1%: just not in
        assert!((40..=42).contains(&h.percentile(0.999)));
        h.add(9000);
        assert!(h.percentile(0.999) >= 9000);
    }

    /// Without a limit, stopped from outside, with live numbers on the way. As administrator.
    #[test]
    #[ignore]
    fn latency_until_stopped() {
        let cancel = AtomicBool::new(false);
        let mut seen = Vec::new();
        let r = measure_live(None, &cancel, |t, now| {
            let r = now();
            seen.push((t, r.drivers.iter().map(|d| d.dpc_count + d.isr_count).sum::<u64>()));
            cancel.store(t > 4.0, Ordering::SeqCst);
        })
        .unwrap();
        eprintln!("{seen:?}; {:.1} s, max {:.1} us, 99.9% {:.1} us, long {}, lost {}", r.secs, r.max_dpc_us, r.dpc999_us, r.long_runs, r.lost);
        assert!(seen.len() >= 4 && seen.windows(2).all(|w| w[1].1 >= w[0].1) && seen.last().unwrap().1 > 0);
        assert!(r.dpc999_us > 0.0 && r.dpc999_us <= r.max_dpc_us && r.lost == 0);
        let mut props = Props::new(true);
        let status = unsafe { ControlTraceW(CONTROLTRACE_HANDLE { Value: 0 }, wide(SESSION).as_ptr(), props.ptr(), EVENT_TRACE_CONTROL_QUERY) };
        assert_eq!(status, 4201, "the session is gone"); // ERROR_WMI_INSTANCE_NOT_FOUND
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


#[cfg(test)]
mod dump {
    /// Read-only: which driver works on which CPU. `cargo test per_cpu_dump -- --ignored --nocapture` as administrator.
    #[test]
    #[ignore]
    fn per_cpu_dump() {
        let r = super::measure(15, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        for (cpu, m) in r.cpu_modules.iter().enumerate() {
            let mut v: Vec<_> = m.iter().filter(|x| *x.1 > 0.02).collect();
            v.sort_by(|a, b| b.1.total_cmp(a.1));
            eprintln!("CPU {cpu}: {}", v.iter().map(|(k, t)| format!("{k} {t:.2}")).collect::<Vec<_>>().join(", "));
        }
    }
}
