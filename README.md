# FerroTune

Free, open source PC optimizer for Windows 10 and 11, written in Rust. One window for what usually takes
a dozen tools and forum threads: Windows tweaks, startup, bloat removal, interrupts, drivers, CPU undervolt
and an FPS benchmark. Windows tweaks have a rollback journal. App removal can require reinstallation.

**[Download the latest release](../../releases/latest)**: a single `ferrotune.exe`, no installer. Russian and English.

> Бесплатный оптимизатор Windows с открытым кодом. Для твиков Windows есть журнал и откат.
> Для возврата удалённых приложений может потребоваться переустановка. Сама программа ничего не меняет без твоего нажатия. Интерфейс на русском и английском.

## ОГРОМНАЯ БЛАГОДАРНОСТЬ

Спасибо авторам программ и руководств, чей опыт помог нам создать FerroTune.

### DEVELOPERS & OPTIMIZATION COMMUNITY

- **[CHRIS TITUS TECH — WINUTIL](https://github.com/ChrisTitusTech/winutil)** — за открытые реализации настроек Windows.
- **[FR33THY — OPTIMIZATION GUIDES](https://www.youtube.com/fr33thy)** — за работу над настройками питания и пробуждения устройств.
- **FPSHEAVEN — TINYBOOST & SIMPLE_POWER_MANAGER & OPTIMIZATION GUIDES** — за четыре схемы питания, вошедшие в FerroTune под названиями Performance, 2026, 2026 AMD и 2026 Intel.

### SOFTWARE & TOOLS

**NVCLEANSTALL** · **DDU (DISPLAY DRIVER UNINSTALLER)** · **NVIDIA PROFILE INSPECTOR** · **DEVICE CLEANUP TOOL**<br>
**IRQCONTROL** · **LATENCYMON** · **AUTORUNS** · **REVO UNINSTALLER** · **GEEK UNINSTALLER**<br>
**ZENTIMINGS** · **TESTMEM5** · **CORECYCLER** · **PRIME95** · **Y-CRUNCHER** · **HWINFO** · **CINEBENCH R23**<br>
**LAUNCHTIMERRESOLUTION** · **SWITCH POWER SCHEME (SORDUM)** · **FAN CONTROL**

## What it does

- **Optimize in one click.** Applies eligible settings for diagnostic data, Edge, mouse acceleration,
  Game DVR, timer resolution and more. It can turn off hibernation on desktops. SysMain, Multiplane
  Overlay (MPO) and antivirus exclusions require a separate manual choice. AutoAffinity is optional.
- **Undo tweaks.** Overview restores journaled tweak values. Driver profiles and app cleanup have separate controls.
- **Windows tweaks.** Tweaks in levels (safe, advanced, risky), each with an honest description of what it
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
- **Remove bloat.** Camera, Calculator, Terminal, Paint, Photos, Snipping Tool, Notepad,
  Xbox Game Bar, TCUI and Identity Provider are separate opt-ins. Removing the Xbox app alone leaves its
  independent packages installed. Games, third-party apps, media tools and Xbox entries start unchecked.
  Both inventory and removal require the exact package name and publisher ID. The Store, runtimes, codecs,
  security components and driver panels are excluded from Debloat. The [test list](tests/debloat-families.txt)
  pairs verified package families with Store product IDs where available. Removal affects
  the current profile and provisioning for future profiles. Other users keep their registrations.
  FerroTune checks for local saves, notes and documents in known package locations before removal.
  Windows can discard private app data during uninstall. Back up your data first. FerroTune checks both
  scopes again and permanently removes verified temporary files and registry remnants.
  Verified OneDrive installer leftovers and stale startup entries can also be removed. Synced folders
  are left alone. This tab bypasses quarantine and the Recycle Bin. Files in use may remain.
  Reinstall links require Store access. Store re-registration requires retained package files.
  Neither method restores deleted app data or the original provisioning state.
- **Uninstaller.** The standalone tab lists Win32 and removable Store apps. Standard uninstall runs
  the vendor uninstaller, MSI or Windows package removal, then scans using the original registration.
  Review registry entries, services and tasks first. Continue to scan files and shortcuts even if
  no registry items were selected. For a damaged Win32 installation, tick the option to skip its
  uninstaller. Cancel stops scanning or the rest of a batch after the active installer returns.
  The scan checks install and profile directories, shortcuts, services, tasks and both registry views
  (Uninstall, Run, App Paths, COM servers and association commands), including readable loaded users.
  Select confirmed items individually or together. Name matches, other profiles, shared components, MSI internals,
  services, tasks and potential user data remain protected. Folder quarantine refuses reparse points.
  Run with `--no-elevate` for per-user Win32 cleanup and with elevation for machine installs.
  At each review step, confirm either **Quarantine** or **Delete permanently** for the selection.
  Permanent deletion bypasses the Recycle Bin and cannot be undone.
  Quarantine renames files in place and saves registry values under `SOFTWARE\FerroTune\UninstallQuarantine`.
  It retains disk usage. Restore with the same account and privilege level. Conflicts are skipped.
  Restore covers quarantined items only. A vendor uninstall can require reinstallation and separate data backups.
- **Disk cleanup.** Temp files, Windows Update and Delivery Optimization caches, crash dumps, extracted driver
  installers, shader caches, Recycle Bin, with sizes before you clean.
- **Disconnected devices.** The optional checkbox in Disk cleanup shows how many absent devices can be removed and how many were found. Expand the inline preview to review device IDs and exclusions. Press Clean to remove eligible entries along with the selected file categories. A rescan clears the checkbox.
  Windows SetupAPI and Configuration Manager must both confirm absence. Active, protected, unknown or rollback-dependent devices block their ancestors. FerroTune checks the tree again before each removal and removes children first. Device class, bus and driver startup type do not decide eligibility. SetupAPI handles removal first. Only if DIF_REMOVE fails does FerroTune repeat the safety checks and try CM_Uninstall_DevNode. Reconnecting a removed device may reset its settings. Driver packages stay installed.
- **Browsers.** Finds the installed browsers and the default one, then sets their own official policies: nothing in
  the background after closing, idle tabs free memory, no news feed or local AI model. Chrome, Edge, Firefox, Yandex,
  Brave and Vivaldi; Opera takes no policies, so it gets tips only.
- **Interrupts / MSI.** MSI mode, priority and CPU affinity per device.
- **AutoAffinity.** Gives the graphics card, mouse, keyboard and network card cores of their own, away from core 0
  (Windows) and from the cores the game needs, always on the first thread of a core. On two-chiplet Ryzens the game keeps a whole chiplet, the one with 3D
  V-Cache if there is one; on Intel hybrid CPUs the network card takes an efficiency core. The network card comes last:
  without a core to spare it stays automatic, and its receive queues (RSS) move along with it. What already sits well
  is left where it is. Two ways to search: a 30-second scan that touches nothing, or a 3D test that moves the GPU from
  core to core and measures frame times and GPU response in several rounds, with the margin of error.
  The page shows for every device whether Windows really uses the core, and warns when something else, usually a new
  graphics driver, changed it. If you allow it, it also closes the graphics card's thread to programs, but only when the
  3D test has shown that this is better on your PC, and never on a core the game needs (6 or more fast cores).
- **Reserved cores.** The same by hand: pick which threads Windows keeps free of programs. Core 0, at least 4 cores and
  half of the fast threads always stay open.
- **Latency.** DPC/ISR latency per core and driver, for 10 to 60 seconds or until you stop it, with live numbers. A key of
  your choice starts and stops it from inside a game.
- **Fans.** A ready fan curve to enter in the BIOS yourself, fitted to its number of points and temperature
  limit. Nothing runs in the background.
- **CPU undervolt.** [CoTuner](https://github.com/lahudra/CoTuner) compares per-core Curve Optimizer settings on Ryzen 7000. Each search step measures the previous and proposed offsets with other cores at CO 0. A repeatable slowdown beyond the adaptive threshold stops that core for confirmation. After excluding instability and large throughput losses, it prioritizes single-thread speed, all-thread speed, work per joule when available, then stability margin. Select a core to see median rates and the thresholds estimated from repeated runs. The full profile undergoes stability and performance checks before recommendation.
- **Intel diagnostics.** Core identification and built-in stress tests with WHEA monitoring. Voltage control is unavailable.
- **Device power and wake.** The manual tweak covers present USB devices including generic and root hubs, HID, PCI and ACPI. It can affect sleep, wake and battery life. Undo verifies the original values and removes settings that were absent before applying the tweak. Reconnect unavailable devices and retry incomplete restores.
- **Power plans.** The EXE includes Performance, 2026 AMD, 2026 Intel, 2026 and Balanced Performance
  (the Ryzen 7500F Pro export). The original FerroTune plan is built locally from the active scheme.
  All six work offline. Built-ins use fixed GUIDs to avoid duplicate installations. New plans inherit
  sleep and screen timeouts on AC and battery. Existing user plans keep their individual settings.
  Import a .pow without activating it. Open the row menu to export an installed plan or rename a custom
  plan. Deletion requires confirmation and excludes system, built-in, active and previous restore plans.
  Restore switches back to the previous plan and keeps imported plans available for reuse.
- **RAM.** Speed, timings and modules read from the memory controller and the SPD (module and chip maker). TestMem5
  stability presets (TestMem5 is downloaded from its official GitHub on first use and checked against a pinned SHA-256).
- **NVIDIA driver.** A tested version per GPU series instead of the newest (picked from what players report), the
  official package from NVIDIA's servers, optionally stripped of NVIDIA App, telemetry and overlay, and a clean
  install with Display Driver Uninstaller. The optimized installer checks the chosen components
  before cleanup and again before setup. MPO, HDCP, Ansel and HD Audio tweaks are opt-in.
  With MPO unchecked, FerroTune restores the pre-install Windows setting, including an absent value.
  A Windows Update driver restriction enabled for the install is reverted when setup finishes.
  Both installation modes clear NVIDIA and DirectX shader caches by default after driver setup.
  You can uncheck this in Clean install. Busy files are skipped. Games may rebuild shaders on first launch.
- **NVIDIA Panel.** Apply the original embedded FerroTune-Global.nip (90 DWORDs and two Unicode strings)
  to the active global profile. FerroTune bundles [NVIDIA Profile Inspector 3.0.2.1](https://github.com/Orbmu2k/nvidiaProfileInspector/releases/tag/v3.0.2.1)
  ([MIT license](assets/nvidia/Inspector-LICENSE.txt)) and runs a silent merge only when requested.
  FerroTune saves previous overrides before import and reads each setting back via NVAPI DRS.
  A successful Inspector exit alone does not verify all settings. Undo restores recorded overrides
  or inheritance. The [comparison](docs-cs2.csv) documents
  the earlier experimental selection, superseded by the full preset. Settings may affect power and image quality.
  No FPS or latency benefit has been measured. Alternate baseline and modified runs of the same demo at
  fixed resolution, game build and driver after warm-up. Capture at least five runs per setting and compare
  median and 99th percentile frame times and run-to-run spread.
- **AMD driver.** The standard installer remains interactive. With a single Radeon adapter, optional staging
  extracts Display and optionally audio from a signed package readable by Windows tar. It checks the
  PCI ID, looks for signed catalogs and exports the previous display driver to Previous. Review
  matching-inf.txt and use Device Manager to install or restore from Previous. This backup covers
  the display INF package only. AMD reporting (AUEPLauncher) is a separate optional tweak.
  [Radeon Software Slimmer](https://github.com/GSDragoon/RadeonSoftwareSlimmer) was a design reference.
- **Drivers.** Ryzen chipset, Intel Driver & Support Assistant, and your motherboard maker's support page.

Drivers are never redistributed: they come from NVIDIA, AMD and Intel at click time, and their signatures are
checked before anything runs.

## Windows diagnostics

Run `powershell.exe -NoProfile -File .\tools\audit-windows.ps1` for a read-only JSON report on services,
dependencies, triggers, scheduled tasks, policies and Xbox packages. Elevation is needed for other
accounts and image provisioning. A query error means unknown. On Windows Pro, setting
[AllowTelemetry](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-system#allowtelemetry)
to zero still permits required diagnostic data. Task availability and policy enforcement vary by build.
One-click optimization leaves print, network and diagnostic support services alone.

Expand **Limit Windows telemetry** under **Windows tweaks** to see all ten services.
Opening the list leaves the main switch unchanged. The optional switches are independent
and stay out of one-click optimization. FerroTune queries the Service Control Manager on
page entry, when expanding the list and on **Refresh services**.
Each service shows both startup mode and current state. The switch controls startup only.
An already running service can remain active until reboot. Undo restores the original startup
mode, including delayed automatic start. A missing service is skipped.

- DiagTrack stays in the Windows telemetry tweak.
- Optional troubleshooting switches cover diagsvc, wercplsupport and TroubleshootingSvc in one
  group and DPS, WdiServiceHost and WdiSystemHost in another. Disabling these can break automatic fixes.
- Windows Error Reporting (WerSvc), device health monitoring (whesvc) and WAP Push (dmwappushservice)
  have separate manual switches. [Keep WAP Push enabled on Intune-managed devices](https://learn.microsoft.com/en-us/troubleshoot/mem/intune/device-management/cannot-sync-windows-10-devices).

Separate manual switches cover [Office diagnostic data](https://learn.microsoft.com/en-us/microsoft-365-apps/privacy/manage-privacy-controls),
[OneDrive sync](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-system),
biometrics, Narrator online descriptions, [Notepad AI](https://learn.microsoft.com/en-us/windows/client-management/manage-notepad)
and [Paint generation tools](https://learn.microsoft.com/en-us/windows/client-management/mdm/policy-csp-windowsai#disablecocreator).
Verify another sign-in method before disabling biometrics and download cloud-only files before blocking sync.
The tips and ads switch covers Settings suggestions, Windows tips and Explorer sync provider notifications.
Automatic app delivery and Start recommendations remain separate. Clicking a pinned app can still install it.

The switches report saved configuration. Office must support the selected policy.
Undo restores the startup types and registry values recorded before first use, including missing values.
FerroTune cannot reconstruct settings changed by other tools before it took a snapshot.

Before deployment, test on Windows 11 24H2, 25H2 and 26H2 with disposable profiles. Compare inventory,
apply twice, undo and compare against the initial state including missing values and delayed start.
Verify printing, scanning, network connectivity, Xbox sign-in, Store recovery and driver rollback
on the relevant hardware.

## Requirements

- Windows 10 or 11, 64-bit.
- Administrator rights for changes (FerroTune asks for them at start). Without them it opens read-only.
- The exe is not code-signed yet, so Windows SmartScreen may warn on first launch: "More info" → "Run anyway".

## Build

```
cargo build --release
```

Use stable Rust. Cargo fetches the pinned CoTuner revision from GitHub. The resulting `target/release/ferrotune.exe` runs without the source folders.

## License

MIT, see [LICENSE](LICENSE). Bundled and referenced third-party components and their licenses are listed in
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
