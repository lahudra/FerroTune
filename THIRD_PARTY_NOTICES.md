# Third-party notices

## FR33THY Ultimate
The manual device power and wake tweak adapts the settings in "25 Device Manager Power Savings & Wake.ps1" to Rust.

MIT License

Copyright (c) FR33THY
https://www.youtube.com/fr33thy

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
## Chris Titus Tech WinUtil (MIT)
Many tweak definitions in `catalog/tweaks.toml` are based on
https://github.com/ChrisTitusTech/winutil, Copyright (c) Chris Titus. MIT License.
FerroTune reimplements them in native Rust code; no WinUtil code is shipped.

## Slint (Royalty-free license)
The user interface is built with Slint (https://slint.dev), used under the Slint
Royalty-free Desktop, Mobile, and Web Applications License. The About page shows
the "Made with Slint" badge as that license requires.

## CoTuner (MIT) and the components it bundles
The "CPU undervolt" page is CoTuner (https://github.com/lahudra/CoTuner, same author, MIT),
linked in as a library. It embeds into `ferrotune.exe`, unmodified, under their own terms:
- PawnIO modules `RyzenSMU.bin`, `AMDFamily17.bin`, `SmbusPIIX4.bin` by namazso and contributors (GNU LGPL 2.1),
  https://github.com/namazso/PawnIO.Modules
- PawnIO installer 2.2.0 by namazso, Authenticode-signed (driver: GNU GPL 2.0 or later,
  source at https://github.com/namazso/PawnIO). Run only when the driver is missing and the user agrees.
- y-cruncher v0.8.7.9547b by Alexander J. Yee, http://www.numberworld.org/y-cruncher/
  ("You may mirror and distribute this software free of charge for any purpose...").
- Prime95 v30.19 build 20 by George Woltman / Mersenne Research, Inc., https://www.mersenne.org/legal/
  (stress test only, PrimeNet disabled).
Full details: CoTuner's THIRD_PARTY_NOTICES.md.

## Display Driver Uninstaller 18.1.6.3 (MIT)
By Wagnardsoft, https://www.wagnardsoft.com, source https://github.com/Wagnard/display-drivers-uninstaller.
The official Authenticode-signed installer is embedded unmodified (`third_party/ddu/`), license
text in `third_party/ddu/LICENSE-DDU.txt` (MIT, Copyright (c) 2014 Wagnardsoft). FerroTune
checks its SHA-256 and signature, installs it silently only when the user starts a clean
driver install, runs it with its own command line options, and uninstalls it afterwards
if FerroTune was the one that installed it.

## Fonts: Onest and Unbounded (bundled)

`ui/fonts/Onest-*.ttf` (Copyright 2021 The Onest Project Authors) and `ui/fonts/Unbounded-*.ttf`
(Copyright 2022 The Unbounded Project Authors) are embedded in the executable. Both are licensed under the
SIL Open Font License 1.1; the full texts are in `ui/fonts/OFL-Onest.txt` and `ui/fonts/OFL-Unbounded.txt`.

## Memory controller and power table layouts
FerroTune reads Ryzen memory timings and the SMU power table with its own code. The register addresses, bit
fields and table offsets follow what ZenStates-Core by irusanov (https://github.com/irusanov/ZenStates-Core,
GPL-3.0) documents about the hardware; no ZenStates-Core code is used. Reads go through PawnIO modules
(namazso, LGPL-2.1) shipped with CoTuner.

## Downloaded at click time, not bundled
- **TestMem5** by CoolCmd (https://github.com/CoolCmd/TestMem5): the RAM page downloads the official release
  archive from GitHub on first use, checks it against a pinned SHA-256 and runs it with its own bundled configs.
- **Graphics and chipset drivers** from NVIDIA, AMD and Intel: always the vendors' official packages from their own
  servers, checked for the vendor's Authenticode signature. FerroTune never redistributes them; the "optimized"
  NVIDIA install only leaves components out of NVIDIA's unmodified package.
