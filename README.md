# FerroTune

Free, open source PC optimizer for Windows 10 and 11, written in Rust. One window for what usually takes
a dozen tools and forum threads: Windows tweaks, startup, bloat removal, interrupts, drivers, CPU undervolt
and an FPS benchmark. Every change is journaled and undone with one click.

**[Download the latest release](../../releases/latest)**: a single `ferrotune.exe`, no installer. Russian and English.

> Бесплатный оптимизатор Windows с открытым кодом. Всё, что FerroTune меняет, записывается в журнал и
> откатывается одной кнопкой. Сама программа ничего не меняет без твоего нажатия. Интерфейс на русском и английском.

## What it does

- **Optimize in one click.** Turns on the safe tweaks that fit your hardware: telemetry, background services, Edge
  in the background, mouse acceleration, Game DVR, power plan, timer resolution, shader cache scanning and more.
  Optionally spreads GPU and USB interrupts over the best CPU cores (AutoAffinity).
- **Undo everything.** One button on the Overview puts back every change FerroTune made, from its journal.
- **Windows tweaks.** 37 tweaks in levels (safe, advanced, risky), each with an honest description of what it
  gives and what it costs. The status reads the real state, including what was set by group policy, the BIOS
  (WPBT) or the graphics driver (HAGS).
- **Timer check.** Old "FPS boost" guides leave Windows on a slow motherboard timer (`useplatformclock`). FerroTune
  checks for it at start and offers the repair only when it is really needed.
- **Safety score.** Before tweaking, FerroTune checks that System Protection is on and that there is a fresh restore
  point. It never creates one behind your back; it tells you how.
- **FPS benchmark.** A 3-minute DirectX 11 load modelled on a CS2 frame (game logic over memory, engine threads,
  hundreds of draw calls, smokes). Run it before and after to see what the changes gave: average, 1% and 0.1% low.
- **Startup.** Sign-in programs, Microsoft Store apps, scheduled tasks, services, drivers, Explorer extensions and Internet Explorer add-ons,
  with publishers and signature checks. Entries disabled in Sysinternals Autoruns show up and toggle the same way.
  A hijack check looks at the places malware hides in.
- **Remove bloat.** Preinstalled Store apps in groups (ads, Microsoft extras, maybe-useful), with sizes. Removed apps
  can be put back from the Microsoft Store.
- **Disk cleanup.** Temp files, Windows Update and Delivery Optimization caches, crash dumps, extracted driver
  installers, shader caches, Recycle Bin, with sizes before you clean.
- **Browsers.** Finds the installed browsers and the default one, then sets their own official policies: nothing in
  the background after closing, idle tabs free memory, no news feed or local AI model. Chrome, Edge, Firefox, Yandex,
  Brave and Vivaldi; Opera takes no policies, so it gets tips only.
- **Interrupts / MSI.** MSI mode, priority and CPU affinity per device, plus a precise per-core search: it
  looks at which cores your game uses, then benchmarks the GPU on the free ones.
- **Latency and cores.** DPC/ISR latency per core and driver, core speed ranking. AutoAffinity can also reserve
  the fastest core for the graphics card (experimental, off by default, needs 6 or more fast cores).
- **Fans.** A ready fan curve to enter in the BIOS yourself, fitted to its number of points and temperature
  limit. Nothing runs in the background.
- **CPU undervolt.** [CoTuner](https://github.com/lahudra/CoTuner): automatic per-core Curve Optimizer for Ryzen 7000.
- **RAM.** Speed, timings and modules read from the memory controller and the SPD (module and chip maker). TestMem5
  stability presets (TestMem5 is downloaded from its official GitHub on first use and checked against a pinned SHA-256).
- **NVIDIA driver.** A tested version per GPU series instead of the newest (picked from what players report), the
  official package from NVIDIA's servers, optionally stripped of NVIDIA App, telemetry and overlay, and a clean
  install with Display Driver Uninstaller.
- **AMD driver.** On a PC with a Radeon the same page offers a tested AMD Software: Adrenalin version per series.
- **Drivers.** Ryzen chipset, Intel Driver & Support Assistant, and your motherboard maker's support page.

Drivers are never redistributed: they come from NVIDIA, AMD and Intel at click time, and their signatures are
checked before anything runs.

## Requirements

- Windows 10 or 11, 64-bit.
- Administrator rights for changes (FerroTune asks for them at start). Without them it opens read-only.
- The exe is not code-signed yet, so Windows SmartScreen may warn on first launch: "More info" → "Run anyway".

## Build

```
cargo build --release
```

Needs stable Rust. The result is `target/release/ferrotune.exe`; everything it needs is embedded.

## License

MIT, see [LICENSE](LICENSE). Bundled and referenced third-party components and their licenses are listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
