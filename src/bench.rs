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

pub(crate) fn window() -> std::result::Result<(HWND, u32, u32), String> {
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
        Ok((HWND(hwnd), w as u32, h as u32))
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
        let swap = factory.CreateSwapChainForHwnd(&device, hwnd, &desc, None, None).map_err(e)?;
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
        let draws: u32 = std::env::var("FERROTUNE_BENCH_DRAWS").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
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
            let (scene_draws, passes, logic) = scene(frame);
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
            let _ = swap.Present(0, DXGI_PRESENT_ALLOW_TEARING);
            let now = Instant::now();
            if start.elapsed() > warmup {
                times.push((now - last).as_secs_f64() * 1000.0);
                let c = windows_sys::Win32::System::Threading::GetCurrentProcessorNumber() as usize;
                on_cpu[c.min(63)] += 1;
            }
            last = now;
            if start.elapsed() > warmup + measure {
                break;
            }
        }
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd.0);
        let mut r = analyze(&times);
        let (cpu, n) = on_cpu.iter().enumerate().max_by_key(|(_, n)| **n).map(|(c, n)| (c, *n)).unwrap_or((0, 0));
        r.main_cpu = cpu as i32;
        r.main_cpu_share = if times.is_empty() { 0.0 } else { n as f64 / times.len() as f64 * 100.0 };
        Ok(r)
    }
}

/// Entry for `ferrotune --bench <secs> [--out <file>]`: writes the JSON result.
pub fn main(args: &[String]) -> i32 {
    let secs = args.first().and_then(|s| s.parse().ok()).unwrap_or(15u64).clamp(3, 120);
    let out = args.iter().skip_while(|a| *a != "--out").nth(1);
    let (code, text) = match run(secs) {
        Ok(r) => (0, serde_json::to_string(&r).unwrap_or_default()),
        Err(e) => (1, format!("{{\"error\":{}}}", serde_json::to_string(&e).unwrap_or_default())),
    };
    match out {
        Some(p) => {
            let _ = std::fs::write(p, &text);
        }
        None => println!("{text}"),
    }
    code
}

/// Run the benchmark in a separate FerroTune process (its own window), wait for the result.
pub fn run_child(secs: u64) -> std::result::Result<Result, String> {
    let out = std::env::temp_dir().join(format!("ferrotune-bench-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let st = std::process::Command::new(exe).arg(FLAG).arg(secs.to_string()).arg("--out").arg(&out).status().map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&out).map_err(|_| format!("benchmark: {st}"))?;
    let _ = std::fs::remove_file(&out);
    serde_json::from_str(&text).map_err(|_| text)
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
