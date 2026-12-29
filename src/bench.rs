//! Smoothness benchmark, CS-like: very high FPS, lots of draw calls (driver + DPC work on
//! the CPU) and a heavy pixel shader (GPU), no V-Sync, frame latency 1. What matters is
//! not the average FPS but how even the frames are: 1% / 0.1% lows and frame-time spread.
//!
//! `ferrotune --bench <seconds>` opens a borderless window over the primary screen,
//! warms up for 3 s, measures, prints one JSON line to stdout and exits (Esc aborts).

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::{HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::coresearch::Sample;

pub const FLAG: &str = "--bench";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Result {
    pub frames: usize,
    pub avg_fps: f64,
    /// FPS of the average of the slowest 1% / 0.1% frames.
    pub low1: f64,
    pub low01: f64,
    /// Standard deviation of frame times, ms.
    pub stdev_ms: f64,
    /// Average frame time and the average of the slowest 1% of frames, ms.
    #[serde(default)]
    pub avg_ms: f64,
    #[serde(default)]
    pub low1_ms: f64,
    /// CPU the game (render) thread ran on most of the time, and its share of frames, %.
    #[serde(default)]
    pub main_cpu: i32,
    #[serde(default)]
    pub main_cpu_share: f64,
}

/// Load of frame `f`: (draw calls, full-screen passes, game-logic iterations).
fn scene(f: u64) -> (u32, u32, u32) {
    // Small deterministic jitter so frames are never identical.
    let mut x = f.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 29;
    let jitter = (x % 120) as u32;
    match f % 1000 {
        // rare very heavy moment: big fight, several smokes (0.6% of frames)
        990..=995 => (1150 + jitter * 3, 4, 90_000),
        // fights: 12% of frames
        850..=969 => (650 + jitter * 2, 2, 50_000),
        // calm play
        _ => (250 + jitter, 1, 30_000),
    }
}

/// Frames in the repeated script of `--bench-cores`.
pub const LOOP: usize = 500;

/// The same match squeezed into `LOOP` frames that are identical in every repeat.
fn scene_looped(pos: usize) -> (u32, u32, u32) {
    let (draws, passes, logic) = scene(pos as u64 * 1000 / LOOP as u64);
    (draws + (pos * 37 % 50) as u32, passes, logic)
}

/// The repeated script in two numbers, ms: the average frame and the average of the slowest 1% of a repeat.
/// Medians over the repeats, so one burst from a background program spoils a repeat or two, not the result.
fn loop_stats(ms: &[f64]) -> (f64, f64) {
    let (mut avg, mut low1): (Vec<f64>, Vec<f64>) = ms
        .chunks_exact(LOOP)
        .map(|l| {
            let mut v = l.to_vec();
            v.sort_by(|a, b| b.total_cmp(a));
            let n = LOOP / 100;
            (v.iter().sum::<f64>() / LOOP as f64, v[..n].iter().sum::<f64>() / n as f64)
        })
        .unzip();
    (percentile(&mut avg, 0.5), percentile(&mut low1, 0.5))
}

#[derive(Default)]
struct Played {
    plain: Result,
    /// Frame times, ms.
    ms: Vec<f64>,
    /// Only for the repeated script: `gpu_response` samples, microseconds.
    response: Vec<f64>,
    /// `Sample::main`
    main: Vec<f64>,
}

/// Work on every second thread meanwhile, like a game's: the CPU stays awake and at its gaming clock.
fn with_busy_cores<T>(f: impl FnOnce() -> T) -> T {
    let quit = std::sync::atomic::AtomicBool::new(false);
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    std::thread::scope(|s| {
        for seed in 0..(threads / 2).clamp(1, 8) as u64 {
            let quit = &quit;
            s.spawn(move || {
                let mut x = 0x9e37_79b9_7f4a_7c15 ^ seed;
                while !quit.load(std::sync::atomic::Ordering::Relaxed) {
                    for _ in 0..200_000 {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                    }
                    std::hint::black_box(x);
                    std::thread::sleep(Duration::from_micros(300)); // jobs come in bursts
                }
            });
        }
        let r = f();
        quit.store(true, std::sync::atomic::Ordering::Relaxed);
        r
    })
}

/// The way a GPU interrupt takes: the card finishes a tiny job, interrupts its CPU core, the driver's DPC runs
/// there and wakes the waiting thread. Microseconds from handing the job over to being awake again, thousands
/// of times, with the worker threads busy like in a game. Nothing else depends on the interrupt's core so directly.
unsafe fn gpu_response(device: &ID3D11Device, ctx: &ID3D11DeviceContext, secs: f64) -> std::result::Result<Vec<f64>, String> {
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
    let e = |x: windows::core::Error| x.to_string();
    let (device, ctx): (ID3D11Device5, ID3D11DeviceContext4) = (device.cast().map_err(e)?, ctx.cast().map_err(e)?);
    let mut fence: Option<ID3D11Fence> = None;
    device.CreateFence(0, D3D11_FENCE_FLAG_NONE, &mut fence).map_err(e)?;
    let fence = fence.ok_or("no fence")?;
    let event = CreateEventW(None, false, false, None).map_err(e)?;
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    let _event = OwnedHandle::from_raw_handle(event.0);
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 16,
        Height: 16,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: D3D11_BIND_RENDER_TARGET.0 as u32,
        ..Default::default()
    };
    let (mut tex, mut rtv) = (None, None);
    device.CreateTexture2D(&desc, None, Some(&mut tex)).map_err(e)?;
    let tex: ID3D11Texture2D = tex.ok_or("no texture")?;
    device.CreateRenderTargetView(&tex, None, Some(&mut rtv)).map_err(e)?;
    let rtv: ID3D11RenderTargetView = rtv.ok_or("no target")?;
    let mut out = Vec::with_capacity((secs * 8000.0) as usize);
    let (start, mut n) = (Instant::now(), 0u64);
    while start.elapsed().as_secs_f64() < secs {
        n += 1;
        // The wake-up is ordered before the job starts, so the thread always sleeps until the interrupt.
        fence.SetEventOnCompletion(n, event).map_err(e)?;
        ctx.ClearRenderTargetView(&rtv, &[(n % 7) as f32 / 7.0, 0.0, 0.0, 1.0]);
        ctx.Signal(&fence, n).map_err(e)?;
        let t = Instant::now();
        ctx.Flush();
        if WaitForSingleObject(event, 2000).0 != 0 {
            return Err("GPU fence timeout".into());
        }
        if start.elapsed().as_secs_f64() > 0.5 {
            out.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    Ok(out)
}

/// Value below which `share` of the samples lie. Sorts them.
fn percentile(v: &mut [f64], share: f64) -> f64 {
    v.sort_by(f64::total_cmp);
    v.get(((v.len() as f64 * share) as usize).min(v.len().saturating_sub(1))).copied().unwrap_or(0.0)
}

/// Metrics from frame times in milliseconds.
pub fn analyze(ms: &[f64]) -> Result {
    if ms.is_empty() {
        return Result::default();
    }
    let n = ms.len() as f64;
    let mean = ms.iter().sum::<f64>() / n;
    let var = ms.iter().map(|t| (t - mean).powi(2)).sum::<f64>() / n;
    let mut sorted = ms.to_vec();
    sorted.sort_by(|a, b| b.total_cmp(a)); // slowest first
    let low = |share: f64| {
        let k = ((n * share).ceil() as usize).clamp(1, sorted.len());
        1000.0 / (sorted[..k].iter().sum::<f64>() / k as f64)
    };
    let low1 = low(0.01);
    Result { frames: ms.len(), avg_fps: 1000.0 / mean, low1, low01: low(0.001), stdev_ms: var.sqrt(), avg_ms: mean, low1_ms: 1000.0 / low1, ..Default::default() }
}

const SHADER: &str = r#"
struct VO { float4 pos : SV_Position; float2 uv : TEXCOORD0; nointerpolation uint inst : INST; };
VO vs(uint id : SV_VertexID, uint inst : SV_InstanceID) {
    VO o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.uv = p;
    if (inst == 0) {
        o.pos = float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
    } else {
        float2 c = frac(float2(inst * 0.0137, inst * 0.0291)) * 1.8 - 0.9;
        o.pos = float4(c + p * 0.02, 0, 1);
    }
    o.inst = inst;
    return o;
}
float4 ps(VO i) : SV_Target {
    if (i.inst != 0) return float4(1.0, 0.45, 0.17, 1);
    float2 z = (i.uv - 1) * 1.6;
    float2 c = float2(-0.6, 0.0) + z * 0.9;
    z = float2(0, 0);
    float n = 0;
    [loop] for (int k = 0; k < 160; k++) {
        z = float2(z.x * z.x - z.y * z.y, 2 * z.x * z.y) + c;
        if (dot(z, z) > 4) break;
        n += 1;
    }
    float t = n / 160;
    return float4(t * 0.9, t * t * 0.6, 0.12 + t * 0.2, 1);
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(SHADER.as_ptr() as *const _, SHADER.len(), s!("bench"), None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = r {
            let msg = errors.map(|b: ID3DBlob| {
                String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).to_string()
            });
            return Err(format!("D3DCompile: {e} {}", msg.unwrap_or_default()));
        }
        let b: ID3DBlob = code.ok_or("no shader")?;
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

unsafe extern "system" fn wndproc(h: windows_sys::Win32::Foundation::HWND, m: u32, w: usize, l: isize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    if m == WM_KEYDOWN && w == 0x1B {
        PostQuitMessage(1);
        return 0;
    }
    if m == WM_DESTROY {
        PostQuitMessage(0);
        return 0;
    }
    DefWindowProcW(h, m, w, l)
}

pub(crate) struct BenchWindow(pub HWND);

impl Drop for BenchWindow {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow((self.0).0); }
    }
}

pub(crate) fn window() -> std::result::Result<(BenchWindow, u32, u32), String> {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let inst = GetModuleHandleW(std::ptr::null());
        let class = crate::sys::wide("FerroTuneBench");
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(wndproc),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: inst,
            hIcon: std::ptr::null_mut(),
            hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
            hbrBackground: std::ptr::null_mut(),
            lpszMenuName: std::ptr::null(),
            lpszClassName: class.as_ptr(),
        };
        RegisterClassW(&wc);
        let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let title = crate::sys::wide("FerroTune benchmark");
        let hwnd = CreateWindowExW(WS_EX_TOPMOST, class.as_ptr(), title.as_ptr(), WS_POPUP | WS_VISIBLE, 0, 0, w, h, std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null());
        if hwnd.is_null() {
            return Err("CreateWindow failed".into());
        }
        SetForegroundWindow(hwnd); // Esc works, and Windows gives it a game's priority
        Ok((BenchWindow(HWND(hwnd)), w as u32, h as u32))
    }
}

/// The card games run on. Windows' default adapter is the one the screen hangs on: on a laptop with two
/// GPUs that is the integrated one, and the benchmark would measure the wrong card.
pub fn game_adapter() -> (Option<IDXGIAdapter>, D3D_DRIVER_TYPE) {
    let best = unsafe {
        CreateDXGIFactory2::<IDXGIFactory6>(DXGI_CREATE_FACTORY_FLAGS(0))
            .and_then(|f| f.EnumAdapterByGpuPreference::<IDXGIAdapter>(0, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE))
            .ok()
    };
    // With a given adapter the driver type must be UNKNOWN.
    let kind = if best.is_some() { D3D_DRIVER_TYPE_UNKNOWN } else { D3D_DRIVER_TYPE_HARDWARE };
    (best, kind)
}

/// Run the benchmark: `warmup` + `secs` of measured frames.
pub fn run(secs: u64) -> std::result::Result<Result, String> {
    play(secs, false).map(|p| p.plain)
}

/// Percent of the frames on every CPU.
fn shares(on_cpu: &[u32; 64]) -> Vec<f64> {
    let all = on_cpu.iter().sum::<u32>().max(1) as f64;
    on_cpu.iter().map(|&n| n as f64 / all * 100.0).collect()
}

/// `looped`: the repeated script from its first frame, then the GPU response test.
fn play(secs: u64, looped: bool) -> std::result::Result<Played, String> {
    let (hwnd, width, height) = window()?;
    let e = |x: windows::core::Error| x.to_string();
    unsafe {
        let mut device = None;
        let mut ctx = None;
        let (adapter, kind) = game_adapter();
        D3D11CreateDevice(adapter.as_ref(), kind, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))
            .map_err(e)?;
        let device: ID3D11Device = device.ok_or("no device")?;
        let ctx: ID3D11DeviceContext = ctx.ok_or("no context")?;
        let dxgi: IDXGIDevice1 = device.cast().map_err(e)?;
        let _ = dxgi.SetMaximumFrameLatency(1);
        let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).map_err(e)?;
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width,
            Height: height,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
            Flags: DXGI_SWAP_CHAIN_FLAG_ALLOW_TEARING.0 as u32,
            ..Default::default()
        };
        let swap = factory.CreateSwapChainForHwnd(&device, hwnd.0, &desc, None, None).map_err(e)?;
        let back: ID3D11Texture2D = swap.GetBuffer(0).map_err(e)?;
        let mut rtv = None;
        device.CreateRenderTargetView(&back, None, Some(&mut rtv)).map_err(e)?;
        let vs_code = compile(s!("vs"), s!("vs_5_0"))?;
        let ps_code = compile(s!("ps"), s!("ps_5_0"))?;
        let (mut vs, mut ps) = (None, None);
        device.CreateVertexShader(&vs_code, None, Some(&mut vs)).map_err(e)?;
        device.CreatePixelShader(&ps_code, None, Some(&mut ps)).map_err(e)?;
        ctx.VSSetShader(vs.as_ref(), None);
        ctx.PSSetShader(ps.as_ref(), None);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.OMSetRenderTargets(Some(&[rtv.clone()]), None);
        ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));

        let warmup = Duration::from_secs(3);
        let measure = Duration::from_secs(secs);
        let start = Instant::now();
        let mut last = Instant::now();
        let mut times: Vec<f64> = Vec::with_capacity(secs as usize * 1000);
        let mut sim = 0x2545_f491_4f6c_dd1du64;
        let draws: u32 = if cfg!(debug_assertions) { std::env::var("FERROTUNE_BENCH_DRAWS").ok().and_then(|v| v.parse().ok()).unwrap_or(0) } else { 0 };
        let mut frame: u64 = 0;
        let mut on_cpu = [0u32; 64];
        loop {
            // Messages (Esc, close).
            {
                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                let mut msg: MSG = std::mem::zeroed();
                while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                    if msg.message == WM_QUIT {
                        return Err("aborted".into());
                    }
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            // Scripted "match": the same sequence every run (indexed by frame), so cores compare fairly.
            // Calm play most of the time, regular fights (more draws, smoke = full-screen overdraw,
            // more game logic) and rare very heavy moments, like a real CS round.
            let pos = frame as usize % LOOP;
            let (scene_draws, passes, logic) = if looped { scene_looped(pos) } else { scene(frame) };
            frame += 1;
            for _ in 0..logic {
                sim ^= sim << 13;
                sim ^= sim >> 7;
                sim ^= sim << 17;
            }
            std::hint::black_box(sim);
            if let Some(v) = rtv.as_ref() {
                ctx.ClearRenderTargetView(v, &[0.0, 0.0, 0.0, 1.0]);
            }
            for _ in 0..passes {
                ctx.DrawInstanced(3, 1, 0, 0); // heavy full-screen pass (smoke / effects)
            }
            let n = if draws > 0 { draws } else { scene_draws }; // env override for tuning
            for i in 1..n {
                ctx.DrawInstanced(3, 1, 0, i); // many small draws: driver + DPC work like a real game (~300 per frame)
            }
            swap.Present(0, DXGI_PRESENT_ALLOW_TEARING).ok().map_err(e)?;
            let now = Instant::now();
            if start.elapsed() > warmup && (!looped || pos == 0 || !times.is_empty()) {
                times.push((now - last).as_secs_f64() * 1000.0);
                let c = windows_sys::Win32::System::Threading::GetCurrentProcessorNumber() as usize;
                on_cpu[c.min(63)] += 1;
            }
            last = now;
            if start.elapsed() > warmup + measure {
                break;
            }
        }
        let mut response = Vec::new();
        if looped {
            ctx.OMSetRenderTargets(None, None);
            // Without fences (Windows 10 before 1703) the frames still count.
            response = with_busy_cores(|| gpu_response(&device, &ctx, 4.0)).unwrap_or_default();
        }
        let mut r = analyze(&times);
        let (cpu, n) = on_cpu.iter().enumerate().max_by_key(|(_, n)| **n).map(|(c, n)| (c, *n)).unwrap_or((0, 0));
        r.main_cpu = cpu as i32;
        r.main_cpu_share = if times.is_empty() { 0.0 } else { n as f64 / times.len() as f64 * 100.0 };
        Ok(Played { plain: r, ms: times, response, main: shares(&on_cpu) })
    }
}

/// `ferrotune --bench-cores <secs> [--closed <cpu>] [--out <file>]`: the runs of the precise affinity search.
pub const CORES_FLAG: &str = "--bench-cores";
/// Stay off this CPU, as if it were reserved.
const CLOSED_FLAG: &str = "--closed";

fn run_cores(secs: u64) -> std::result::Result<Sample, String> {
    let mut p = play(secs, true)?;
    let (avg_ms, low1_ms) = loop_stats(&p.ms);
    if avg_ms <= 0.0 {
        return Err("the benchmark drew too few frames".into());
    }
    let resp_us = percentile(&mut p.response, 0.5);
    Ok(Sample { avg_ms, low1_ms, resp_us, resp99_us: percentile(&mut p.response, 0.99), main: p.main, ..Default::default() })
}

pub fn main_cores(args: &[String]) -> i32 {
    let closed = args.iter().skip_while(|a| *a != CLOSED_FLAG).nth(1).and_then(|s| s.parse().ok());
    let secs = args.first().and_then(|s| s.parse().ok()).unwrap_or(12u64).clamp(5, 120);
    write_out(args, crate::autoaffinity::stay_where_games_run(closed).and_then(|_| run_cores(secs)))
}

/// Entry for `ferrotune --bench <secs> [--out <file>]`: writes the JSON result.
pub fn main(args: &[String]) -> i32 {
    write_out(args, run(args.first().and_then(|s| s.parse().ok()).unwrap_or(15u64).clamp(3, 120)))
}

pub(crate) fn result_path() -> std::result::Result<std::path::PathBuf, String> {
    let id = windows::core::GUID::new().map_err(|e| e.to_string())?;
    Ok(std::env::temp_dir().join(format!("ferrotune-bench-{id:?}.json")))
}

pub(crate) fn write_out<T: Serialize>(args: &[String], r: std::result::Result<T, String>) -> i32 {
    let out = args.iter().skip_while(|a| *a != "--out").nth(1);
    let (code, text) = match r {
        Ok(r) => (0, serde_json::to_string(&r).unwrap_or_default()),
        Err(e) => (1, format!("{{\"error\":{}}}", serde_json::to_string(&e).unwrap_or_default())),
    };
    match out {
        Some(p) => {
            if std::fs::write(p, &text).is_err() { return 1; }
        }
        None => println!("{text}"),
    }
    code
}

/// 100 ns units since boot: (all CPUs busy, all CPUs together).
fn system_busy() -> (u64, u64) {
    use windows_sys::Win32::Foundation::FILETIME;
    let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut idle, mut kernel, mut user) = (z, z, z);
    unsafe { windows_sys::Win32::System::Threading::GetSystemTimes(&mut idle, &mut kernel, &mut user) };
    let total = ticks(kernel) + ticks(user); // kernel includes idle
    (total - ticks(idle), total)
}

fn ticks(f: windows_sys::Win32::Foundation::FILETIME) -> u64 {
    (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64
}

/// One run of the precise search in a separate FerroTune process (its own window), with the GPU's interrupt
/// work traced meanwhile. `closed`: the run stays off this CPU. Also returns the share of the CPU that other programs
/// used, percent.
pub fn run_cores_child(secs: u64, closed: Option<u32>) -> std::result::Result<(Sample, f64), String> {
    use std::os::windows::io::AsRawHandle;
    use std::sync::atomic::{AtomicBool, Ordering};
    let out = result_path()?;
    #[cfg(not(test))]
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    #[cfg(test)] // the test program has no --bench-cores
    let exe = std::env::var("FERROTUNE_BENCH_EXE").map_err(|e| e.to_string())?;
    let before = system_busy();
    let mut run = std::process::Command::new(exe);
    run.arg(CORES_FLAG).arg(secs.to_string()).arg("--out").arg(&out);
    if let Some(cpu) = closed {
        run.arg(CLOSED_FLAG).arg(cpu.to_string());
    }
    let mut child = run.spawn().map_err(|e| e.to_string())?;
    let stop = AtomicBool::new(false);
    let (st, trace) = std::thread::scope(|s| {
        let trace = s.spawn(|| crate::latency::measure(secs + 60, &stop));
        let st = child.wait();
        stop.store(true, Ordering::SeqCst);
        (st, trace.join().ok().and_then(|r| r.ok()))
    });
    let st = st.map_err(|e| e.to_string())?;
    let after = system_busy();
    let own = unsafe {
        use windows_sys::Win32::Foundation::FILETIME;
        let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut c, mut e, mut k, mut u) = (z, z, z, z);
        windows_sys::Win32::System::Threading::GetProcessTimes(child.as_raw_handle() as _, &mut c, &mut e, &mut k, &mut u);
        ticks(k) + ticks(u)
    };
    let others = after.0.saturating_sub(before.0).saturating_sub(own) as f64 / after.1.saturating_sub(before.1).max(1) as f64 * 100.0;
    let text = std::fs::read_to_string(&out).map_err(|_| format!("benchmark: {st}"))?;
    let _ = std::fs::remove_file(&out);
    if !st.success() { return Err(text); }
    let mut r: Sample = serde_json::from_str(&text).map_err(|_| text)?;
    if let Some(t) = trace {
        (r.split, r.longest_us) = gpu_work(&t);
    }
    Ok((r, others))
}

/// Where the GPU driver's interrupt work ran (CPU, percent) and its longest routine, µs.
fn gpu_work(t: &crate::latency::Report) -> (Vec<(u32, f64)>, f64) {
    const GPU: &[&str] = &["nvlddmkm", "amdkmdag", "atikmdag", "igdkmd", "dxgkrnl"];
    let gpu = |m: &str| GPU.iter().any(|g| m.to_lowercase().starts_with(g));
    let per_cpu: Vec<f64> = t.cpu_modules.iter().map(|m| m.iter().filter(|(k, _)| gpu(k)).map(|(_, v)| v).sum()).collect();
    let total: f64 = per_cpu.iter().sum();
    let mut split: Vec<(u32, f64)> = per_cpu.iter().enumerate().map(|(c, v)| (c as u32, v / total.max(1e-9) * 100.0)).filter(|x| x.1 >= 1.0).collect();
    split.sort_by(|a, b| b.1.total_cmp(&a.1));
    (split, t.drivers.iter().filter(|d| gpu(&d.module)).map(|d| d.max_us()).fold(0.0, f64::max))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The benchmark's device opens on the fast card and can present (no window, nothing is drawn).
    #[test]
    fn device_opens_on_the_game_adapter() {
        unsafe {
            let (adapter, kind) = game_adapter();
            let Some(a) = &adapter else { return }; // no graphics card (CI)
            let d = a.GetDesc().unwrap();
            let name = String::from_utf16_lossy(&d.Description).trim_end_matches('\0').to_string();
            eprintln!("game adapter: {name}, {} MB", d.DedicatedVideoMemory >> 20);
            let mut device: Option<ID3D11Device> = None;
            D3D11CreateDevice(a, kind, HMODULE::default(), D3D11_CREATE_DEVICE_FLAG(0), Some(&[D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, None).unwrap();
            let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)).unwrap();
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: 64,
                Height: 64,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
                ..Default::default()
            };
            factory.CreateSwapChainForComposition(&device.unwrap(), &desc, None).unwrap();
        }
    }

    /// Opens the full-screen benchmark: how much its numbers change from run to run, and whether they see a CPU
    /// that is busy with short interruptions. `cargo test --release cores_repeat -- --ignored --nocapture`, as administrator.
    #[test]
    #[ignore]
    fn cores_repeat() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::sync::Arc;
        let env = |n: &str, d: u64| std::env::var(n).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (secs, reps, cpu) = (env("SECS", 10), env("REPS", 4), env("CPU", 4));
        let (us, quit) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let t = {
            let (us, quit) = (us.clone(), quit.clone());
            std::thread::spawn(move || {
                use windows_sys::Win32::System::Threading::*;
                unsafe {
                    SetThreadAffinityMask(GetCurrentThread(), 1 << cpu);
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                }
                while !quit.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_micros(1000));
                    let s = Instant::now();
                    while (s.elapsed().as_micros() as u64) < us.load(Ordering::SeqCst) {}
                }
            })
        };
        let loads: Vec<u64> = std::env::var("US").ok().map(|s| s.split(',').filter_map(|x| x.parse().ok()).collect()).unwrap_or(vec![0, 60]);
        for r in 0..reps {
            for &w in &loads {
                us.store(w, Ordering::SeqCst);
                let stop = Arc::new(AtomicBool::new(false));
                let trace = (env("TRACE", 1) == 1).then(|| {
                    let stop = stop.clone();
                    std::thread::spawn(move || crate::latency::measure(600, &stop))
                });
                // A thread of its own: closing the window leaves a quit message in the queue.
                let p = std::thread::spawn(move || play(secs, true)).join().unwrap().unwrap();
                stop.store(true, Ordering::SeqCst);
                let (s, a, mut q) = (loop_stats(&p.ms), &p.plain, p.response);
                print!("rep {r} load {w:>2}: avg {:.4} low1 {:.4} | plain low1 {:.4} low01 {:.4} fps {:.0} main cpu {} | resp {} p50 {:.2} p90 {:.1} p99 {:.1}", s.0, s.1, a.low1_ms, 1000.0 / a.low01, a.avg_fps, a.main_cpu, q.len(), percentile(&mut q, 0.5), percentile(&mut q, 0.9), percentile(&mut q, 0.99));
                if let Some(Ok(l)) = trace.map(|t| t.join().unwrap()) {
                    let mut on: Vec<(usize, f64)> = l.cpu_modules.iter().map(|m| m.get("nvlddmkm.sys").copied().unwrap_or(0.0)).enumerate().filter(|x| x.1 > 1.0).collect();
                    on.sort_by(|a, b| b.1.total_cmp(&a.1));
                    let n: Vec<String> = l.drivers.iter().filter(|d| d.module.starts_with("nvlddmkm") || d.module.starts_with("dxgkrnl")).map(|d| format!("{} isr {} dpc {} max {:.0}/{:.0} total {:.0} ms", d.module, d.isr_count, d.dpc_count, d.isr_max_us, d.dpc_max_us, d.isr_total_ms + d.dpc_total_ms)).collect();
                    print!(" | {on:.0?} {n:?} lost {}", l.lost);
                }
                println!();
            }
        }
        quit.store(true, Ordering::SeqCst);
        t.join().unwrap();
    }

    #[test]
    fn result_paths_do_not_collide_or_mask_io_errors() {
        let path = result_path().unwrap();
        assert_ne!(path, result_path().unwrap());
        assert_ne!(write_out(&["--out".into(), path.join("missing").to_string_lossy().into_owned()], Ok(7)), 0);
    }

    #[test]
    fn main_thread_shares() {
        let mut n = [0u32; 64];
        (n[4], n[5]) = (1, 3);
        assert_eq!((shares(&n)[4], shares(&n)[5], shares(&n)[6]), (25.0, 75.0, 0.0));
        assert!(shares(&[0; 64]).iter().all(|&x| x == 0.0));
    }

    #[test]
    fn loop_stats_forgive_one_burst() {
        // 1% of every repeat is heavy; one repeat is disturbed all the way.
        let mut ms: Vec<f64> = (0..LOOP * 10 + 7).map(|f| if f % LOOP % 100 == 0 { 6.0 } else { 2.0 }).collect();
        ms[LOOP..LOOP * 2].iter_mut().for_each(|t| *t += 5.0);
        let (avg, low1) = loop_stats(&ms);
        assert!((avg - 2.04).abs() < 1e-9 && (low1 - 6.0).abs() < 1e-9, "{avg} {low1}");
        // A slow frame in every repeat is not a burst.
        ms.iter_mut().skip(50).step_by(LOOP).for_each(|t| *t += 10.0);
        assert!(loop_stats(&ms).1 > 7.0);
        assert_eq!(loop_stats(&[1.0; 50]), (0.0, 0.0));
    }

    #[test]
    fn lows_follow_slow_frames() {
        let mut ms = vec![2.0; 1000];
        ms[10] = 20.0; // one hitch
        let r = analyze(&ms);
        assert!((r.avg_fps - 1000.0 / 2.018).abs() < 0.1);
        assert!((r.low01 - 50.0).abs() < 1e-9); // worst 0.1% = the 20 ms frame
        assert!((r.low1 - 1000.0 / 3.8).abs() < 1e-6); // worst 10 frames: 20 + 9 x 2 ms
        assert!(r.stdev_ms > 0.5);
    }
}
