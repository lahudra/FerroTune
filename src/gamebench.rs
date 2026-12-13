//! Game benchmark, built like a CS2 frame (Source 2 style), about 3 minutes.
//!
//! Every frame:
//! - the main thread runs "game logic": dependent random reads over a large world (CS2 is very
//!   sensitive to memory latency, that is why X3D chips win there);
//! - it hands out jobs to a worker pool and waits for all of them (fork-join, like the engine's
//!   job system): this is what timer resolution, core parking and the power plan affect;
//! - it submits hundreds of draw calls and presents without V-Sync, frame latency 1.
//!
//! The load follows a scripted round: calm rotations, contact, big fights with smokes, post-plant,
//! plus rare grenade spikes. The script runs on time, so every PC plays the same round.
//!
//! `ferrotune --bench-game <seconds> [--out <file>]` writes one JSON line (bench::Result).

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{s, Interface, PCSTR};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;

use crate::bench::{analyze, Result};

pub const FLAG: &str = "--bench-game";
/// Full run length, seconds (warm-up included).
pub const DEFAULT_SECS: u64 = 180;
const WARMUP: f64 = 6.0;

/// Load of one moment of the round.
#[derive(Clone, Copy)]
struct Load {
    /// Dependent reads in the hot (cache-sized) and cold (RAM) parts of the world, main thread.
    hot: u32,
    cold: u32,
    /// Job rounds per worker.
    jobs: u32,
    draws: u32,
    smoke: u32,
}

fn scale() -> f64 {
    std::env::var("FERROTUNE_GB_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(1.5)
}

/// The round script: `t` = seconds since start, `frame` adds jitter and rare spikes.
fn load_at(t: f64, frame: u64, k: f64) -> Load {
    let phase = t % 30.0;
    let (hot, cold, jobs, draws, smoke) = match phase {
        p if p < 8.0 => (25000, 3000, 1, 120, 0),  // buy time / rotation
        p if p < 18.0 => (35000, 4500, 2, 180, 1), // contact, first smoke
        p if p < 24.0 => (50000, 6500, 3, 260, 2), // big fight
        _ => (32000, 4000, 2, 170, 1),             // post-plant
    };
    let mut x = frame.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    x ^= x >> 31;
    let jitter = 1.0 + (x % 200) as f64 / 1000.0; // 0..20 %
    // A grenade goes off: a few very heavy frames.
    // A grenade goes off / a player peeks: short bursts of heavy frames, like CS2's 1% lows.
    let spike = frame % 397 < 4;
    let m = k * jitter * if spike { 3.0 } else { 1.0 };
    Load {
        hot: (hot as f64 * m) as u32,
        cold: (cold as f64 * m) as u32,
        jobs: if spike { jobs + 2 } else { jobs },
        draws: if spike { 400 } else { (draws as f64 * jitter) as u32 },
        smoke: if spike { 2 } else { smoke },
    }
}

/// A random single cycle over `n` slots (Sattolo), so dependent reads never repeat early.
fn chain(n: usize, mut seed: u64) -> Vec<u32> {
    let mut v: Vec<u32> = (0..n as u32).collect();
    for i in (1..n).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let j = (seed % i as u64) as usize;
        v.swap(i, j);
    }
    // v is a permutation; turn it into "next" pointers of one cycle.
    let mut next = vec![0u32; n];
    for i in 0..n {
        next[v[i] as usize] = v[(i + 1) % n];
    }
    next
}

fn chase(c: &[u32], mut at: u32, steps: u32) -> u32 {
    for _ in 0..steps {
        at = c[at as usize];
    }
    at
}

struct World {
    hot: Vec<u32>,  // 16 MB: lives in L3 on most gaming CPUs
    cold: Vec<u32>, // 256 MB: RAM
}

/// One worker's job: animation / skinning style math on its own data plus reads of the world.
fn job(w: &World, data: &mut [f32], rounds: u32, at: &mut (u32, u32)) {
    for _ in 0..rounds {
        for c in data.chunks_exact_mut(16) {
            // 4x4 "bone" update
            let (a, b) = (c[0] * 0.999 + c[5] * 0.001, c[10] * 0.998 + c[15] * 0.002);
            for (i, v) in c.iter_mut().enumerate() {
                *v = v.mul_add(a, b * (i as f32) * 1e-4);
            }
        }
        at.0 = chase(&w.hot, at.0, 12000);
        at.1 = chase(&w.cold, at.1, 600);
    }
}

struct Pool {
    generation: Mutex<u64>,
    start: Condvar,
    left: AtomicUsize,
    done_m: Mutex<()>,
    done: Condvar,
    rounds: AtomicU64,
    quit: AtomicBool,
}

const SHADER: &str = r#"
cbuffer C : register(b0) { float t; float prog; float smoke; float aspect; };
struct VO { float4 pos : SV_Position; float2 uv : TEXCOORD0; nointerpolation uint inst : INST; };
VO vs(uint id : SV_VertexID, uint inst : SV_InstanceID) {
    VO o;
    float2 p = float2((id << 1) & 2, id & 2);
    o.uv = p * 0.5;
    if (inst <= 1) {
        o.pos = float4(p * float2(2, -2) + float2(-1, 1), 0, 1);
    } else if (inst == 2) {
        // progress bar along the top edge
        float2 q = p * 0.5;
        o.pos = float4(-1 + q.x * 2 * prog, 1 - q.y * 0.012, 0, 1);
    } else {
        float2 c = frac(float2(inst * 0.0137 + t * 0.01, inst * 0.0291)) * 1.8 - 0.9;
        o.pos = float4(c + p * float2(0.012, 0.012 * aspect), 0, 1);
    }
    o.inst = inst;
    return o;
}
float h(float2 p) { return frac(sin(dot(p, float2(127.1, 311.7))) * 43758.5453); }
float n2(float2 p) {
    float2 i = floor(p), f = frac(p);
    float2 u = f * f * (3 - 2 * f);
    return lerp(lerp(h(i), h(i + float2(1, 0)), u.x), lerp(h(i + float2(0, 1)), h(i + 1), u.x), u.y);
}
// Low-settings look: CS2 players run low settings, the GPU is not the limit at 600 FPS.
float fbm(float2 p) { float v = 0, a = 0.5; [unroll] for (int k = 0; k < 3; k++) { v += a * n2(p); p *= 2.03; a *= 0.5; } return v; }
float4 ps(VO i) : SV_Target {
    if (i.inst == 2) return float4(1.0, 0.45, 0.17, 1);
    if (i.inst >= 3) return float4(0.9, 0.75, 0.5, 1);
    float2 uv = i.uv;
    if (i.inst == 0) {
        // sandy walls and sky, a little parallax over time
        float2 p = float2(uv.x * aspect + t * 0.02, uv.y);
        float wall = step(0.35 + 0.15 * sin(floor(p.x * 6) * 1.7), uv.y);
        float tex = fbm(p * 18);
        float3 sky = lerp(float3(0.55, 0.7, 0.85), float3(0.85, 0.8, 0.7), uv.y);
        float3 sand = float3(0.75, 0.62, 0.42) * (0.75 + 0.35 * tex);
        return float4(lerp(sky, sand, wall), 1);
    }
    // smoke grenade: soft animated volume, alpha-blended
    float2 p = (uv - 0.5) * float2(aspect, 1);
    float d = length(p - float2(0.1 * sin(t * 0.3), 0.05));
    float v = fbm(p * 5 + float2(t * 0.15, -t * 0.1)) * saturate(1.2 - d * 1.6);
    return float4(0.82, 0.82, 0.84, saturate(v * 1.3) * smoke);
}
"#;

fn compile(entry: PCSTR, target: PCSTR) -> std::result::Result<Vec<u8>, String> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(SHADER.as_ptr() as *const _, SHADER.len(), s!("gamebench"), None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = r {
            let msg = errors.map(|b: ID3DBlob| String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize())).to_string());
            return Err(format!("D3DCompile: {e} {}", msg.unwrap_or_default()));
        }
        let b: ID3DBlob = code.ok_or("no shader")?;
        Ok(std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec())
    }
}

#[repr(C)]
struct Cb {
    t: f32,
    prog: f32,
    smoke: f32,
    aspect: f32,
}

pub fn run(secs: u64) -> std::result::Result<Result, String> {
    let k = scale();
    // The world: built before the window so the build time is not measured.
    let world = Arc::new(World { hot: chain(4 << 20, 0x9e37_79b9_7f4a_7c15), cold: chain(64 << 20, 0x2545_f491_4f6c_dd1d) });

    // Worker pool: like the engine, leave a couple of threads to the main / render work.
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let workers = threads.saturating_sub(2).clamp(1, 8);
    let pool = Arc::new(Pool {
        generation: Mutex::new(0),
        start: Condvar::new(),
        left: AtomicUsize::new(0),
        done_m: Mutex::new(()),
        done: Condvar::new(),
        rounds: AtomicU64::new(1),
        quit: AtomicBool::new(false),
    });
    let mut handles = Vec::new();
    for wi in 0..workers {
        let (pool, world) = (pool.clone(), world.clone());
        handles.push(std::thread::spawn(move || {
            let mut data = vec![1.0f32; 64 * 1024]; // 256 KB: L2-sized working set
            let mut at = ((wi as u32 + 1) * 7919 % world.hot.len() as u32, (wi as u32 + 1) * 104_729 % world.cold.len() as u32);
            let mut seen = 0u64;
            loop {
                {
                    let mut g = pool.generation.lock().unwrap();
                    while *g == seen && !pool.quit.load(Ordering::SeqCst) {
                        g = pool.start.wait(g).unwrap();
                    }
                    if pool.quit.load(Ordering::SeqCst) {
                        return;
                    }
                    seen = *g;
                }
                job(&world, &mut data, pool.rounds.load(Ordering::SeqCst) as u32, &mut at);
                if pool.left.fetch_sub(1, Ordering::SeqCst) == 1 {
                    let _g = pool.done_m.lock().unwrap();
                    pool.done.notify_one();
                }
            }
        }));
    }
    let stop_pool = |pool: &Arc<Pool>, handles: Vec<std::thread::JoinHandle<()>>| {
        pool.quit.store(true, Ordering::SeqCst);
        {
            let _g = pool.generation.lock().unwrap();
            pool.start.notify_all();
        }
        for h in handles {
            let _ = h.join();
        }
    };

    let r = (|| -> std::result::Result<Result, String> {
        let (hwnd, width, height) = crate::bench::window()?;
        let e = |x: windows::core::Error| x.to_string();
        unsafe {
            let mut device = None;
            let mut ctx = None;
            let (adapter, kind) = crate::bench::game_adapter();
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
            let mut cb = None;
            let cbd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_DEFAULT, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            device.CreateBuffer(&cbd, None, Some(&mut cb)).map_err(e)?;
            let cb: ID3D11Buffer = cb.ok_or("no buffer")?;
            let mut bd = D3D11_BLEND_DESC::default();
            bd.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_SRC_ALPHA,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_ZERO,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(&bd, Some(&mut blend)).map_err(e)?;
            ctx.VSSetShader(vs.as_ref(), None);
            ctx.PSSetShader(ps.as_ref(), None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(cb.clone())]));
            ctx.OMSetBlendState(blend.as_ref(), None, 0xffff_ffff);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.OMSetRenderTargets(Some(&[rtv.clone()]), None);
            ctx.RSSetViewports(Some(&[D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: width as f32, Height: height as f32, MinDepth: 0.0, MaxDepth: 1.0 }]));

            let total = secs as f64;
            let start = Instant::now();
            let mut last = Instant::now();
            let mut times: Vec<f64> = Vec::with_capacity(secs as usize * 800);
            let mut frame: u64 = 0;
            let mut at = 12345u32;
            let mut cold_at = 777u32;
            loop {
                {
                    use windows_sys::Win32::UI::WindowsAndMessaging::*;
                    let mut msg: MSG = std::mem::zeroed();
                    while PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_REMOVE) != 0 {
                        if msg.message == WM_QUIT {
                            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd.0);
                            return Err("aborted".into());
                        }
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                let t = start.elapsed().as_secs_f64();
                let ld = load_at(t, frame, k);
                frame += 1;

                // 1. Kick the job system, 2. game logic on the main thread meanwhile, 3. wait.
                pool.rounds.store(ld.jobs as u64, Ordering::SeqCst);
                pool.left.store(workers, Ordering::SeqCst);
                {
                    let mut g = pool.generation.lock().unwrap();
                    *g += 1;
                    pool.start.notify_all();
                }
                at = chase(&world.hot, at, ld.hot);
                cold_at = chase(&world.cold, cold_at, ld.cold);
                {
                    // A job never takes seconds: if it does, a worker died; stop instead of hanging full-screen.
                    let deadline = Instant::now() + Duration::from_secs(3);
                    let mut g = pool.done_m.lock().unwrap();
                    while pool.left.load(Ordering::SeqCst) != 0 {
                        if Instant::now() > deadline {
                            drop(g);
                            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd.0);
                            return Err("benchmark worker stopped".into());
                        }
                        g = pool.done.wait_timeout(g, Duration::from_millis(50)).unwrap().0;
                    }
                }

                // 4. Render: world, smoke, props (many small draws), progress bar.
                let data = Cb { t: t as f32, prog: (t / total).min(1.0) as f32, smoke: if ld.smoke > 0 { 0.85 } else { 0.0 }, aspect: width as f32 / height as f32 };
                ctx.UpdateSubresource(&cb, 0, None, &data as *const Cb as *const _, 0, 0);
                ctx.DrawInstanced(3, 1, 0, 0);
                for _ in 0..ld.smoke {
                    ctx.DrawInstanced(3, 1, 0, 1);
                }
                for i in 0..ld.draws {
                    ctx.DrawInstanced(3, 1, 0, 3 + i);
                }
                ctx.DrawInstanced(3, 1, 0, 2);
                let _ = swap.Present(0, DXGI_PRESENT_ALLOW_TEARING);

                let now = Instant::now();
                if t > WARMUP {
                    times.push((now - last).as_secs_f64() * 1000.0);
                }
                last = now;
                if t > total {
                    break;
                }
            }
            std::hint::black_box((at, cold_at));
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd.0);
            Ok(analyze(&times))
        }
    })();
    stop_pool(&pool, handles);
    r
}

/// Entry for `ferrotune --bench-game <secs> [--out <file>]`.
pub fn main(args: &[String]) -> i32 {
    let secs = args.first().and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_SECS).clamp(10, 600);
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

/// Run in a separate FerroTune process (its own full-screen window) and wait for the result.
pub fn run_child(secs: u64) -> std::result::Result<Result, String> {
    let out = std::env::temp_dir().join(format!("ferrotune-gamebench-{}.json", std::process::id()));
    let _ = std::fs::remove_file(&out);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let st = std::process::Command::new(exe).arg(FLAG).arg(secs.to_string()).arg("--out").arg(&out).status().map_err(|e| e.to_string())?;
    let text = std::fs::read_to_string(&out).map_err(|_| format!("benchmark: {st}"))?;
    let _ = std::fs::remove_file(&out);
    if text.contains("\"error\"") {
        return Err(if text.contains("aborted") { crate::sys::l("Замер отменён", "Benchmark cancelled").into() } else { text });
    }
    serde_json::from_str(&text).map_err(|_| text)
}

// ───────────── saved results (last two, to compare before / after) ─────────────

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct Saved {
    pub when: String,
    pub avg: f64,
    pub low1: f64,
    pub low01: f64,
}

const KEY: &str = r"SOFTWARE\FerroTune\GameBench";

fn load(name: &str) -> Option<Saved> {
    match crate::reg::read(crate::reg::Hive::Hklm, KEY, name)? {
        crate::reg::Value::Sz(s) => serde_json::from_str(&s).ok(),
        _ => None,
    }
}

/// (latest, the one before it)
pub fn history() -> (Option<Saved>, Option<Saved>) {
    if std::env::var("FERROTUNE_GB_DEMO").is_ok() {
        // screenshots only
        let s = |when: &str, avg, low1, low01| Some(Saved { when: when.into(), avg, low1, low01 });
        return (s("11.12 20:05", 624.0, 225.0, 146.0), s("11.12 19:40", 598.0, 204.0, 131.0));
    }
    (load("Last"), load("Prev"))
}

pub fn save(r: &Result) -> std::result::Result<(), String> {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    let s = Saved { when: format!("{:02}.{:02} {:02}:{:02}", t.wDay, t.wMonth, t.wHour, t.wMinute), avg: r.avg_fps, low1: r.low1, low01: r.low01 };
    if let Some(last) = load("Last") {
        crate::reg::write(crate::reg::Hive::Hklm, KEY, "Prev", Some(&crate::reg::Value::Sz(serde_json::to_string(&last).unwrap_or_default())))?;
    }
    crate::reg::write(crate::reg::Hive::Hklm, KEY, "Last", Some(&crate::reg::Value::Sz(serde_json::to_string(&s).unwrap_or_default())))
}

#[cfg(test)]
mod tests {
    #[test]
    fn chain_is_one_cycle() {
        let c = super::chain(1000, 42);
        let (mut at, mut n) = (0u32, 0);
        loop {
            at = c[at as usize];
            n += 1;
            if at == 0 {
                break;
            }
        }
        assert_eq!(n, 1000);
    }

    #[test]
    fn job_stays_in_bounds() {
        let w = super::World { hot: super::chain(4096, 1), cold: super::chain(1 << 16, 2) };
        let mut data = vec![1.0f32; 1024];
        let mut at = (7919 % 4096, 104_729 % (1 << 16));
        super::job(&w, &mut data, 5, &mut at);
        for t in [0.0, 9.0, 20.0, 27.0] {
            let l = super::load_at(t, 3, 1.0);
            assert!(l.hot > 0 && l.draws > 0);
        }
    }
}
