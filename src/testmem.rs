//! TestMem5 (CoolCmd's maintained build, https://github.com/CoolCmd/TestMem5): a RAM stability test with
//! the well-known community presets (anta777, 1usmus, LMhz) that ship inside its archive.
//! FerroTune does not bundle it: the official archive is downloaded on demand, checked against a pinned
//! SHA-256, unpacked to %ProgramData%\FerroTune\TestMem5 and started with the chosen preset.
//! It only tests memory (reads and writes its own allocation); it changes no settings.

use crate::sys::l;
use std::path::PathBuf;

const VERSION: &str = "0.13.1";
const URL: &str = "https://github.com/CoolCmd/TestMem5/releases/download/v0.13.1/TestMem5.7z";
const SHA256: &str = "05ffb5bbaa0c2243bf25664049c7aa3615a77bd5036497ef845fc8ed50128c12";

pub struct Preset {
    pub cfg: &'static str,
    pub title: &'static str,
    pub desc_ru: &'static str,
    pub desc_en: &'static str,
}

/// The presets worth offering for this memory, quick ones first.
pub fn presets(ddr5: bool, amd: bool) -> Vec<Preset> {
    let mut v = vec![Preset {
        cfg: "Super Light 2 @ anta777.cfg",
        title: "Super Light 2 · anta777",
        desc_ru: "Быстрая проверка, ловит грубые ошибки. Для начала.",
        desc_en: "Quick check that catches the obvious errors. Start here.",
    }];
    if ddr5 {
        v.push(if amd {
            Preset {
                cfg: "DDR5 Ryzen3D @ anta777.cfg",
                title: "DDR5 Ryzen · anta777",
                desc_ru: "Пресет anta777 под DDR5 на Ryzen. Основная проверка разгона или EXPO.",
                desc_en: "anta777's preset for DDR5 on Ryzen. The main check for an overclock or EXPO.",
            }
        } else {
            Preset {
                cfg: "DDR5 Intel @ anta777.cfg",
                title: "DDR5 Intel · anta777",
                desc_ru: "Пресет anta777 под DDR5 на Intel. Основная проверка разгона или XMP.",
                desc_en: "anta777's preset for DDR5 on Intel. The main check for an overclock or XMP.",
            }
        });
    } else {
        v.push(Preset {
            cfg: "1usmus v3 @ 1usmus.cfg",
            title: "1usmus v3",
            desc_ru: "Классика для DDR4: основная проверка разгона или XMP.",
            desc_en: "The DDR4 classic: the main check for an overclock or XMP.",
        });
    }
    v.push(Preset {
        cfg: "Extreme @ anta777.cfg",
        title: "Extreme · anta777",
        desc_ru: "Тщательная финальная проверка, идёт долго. Показывает ошибки, возникшие во время теста.",
        desc_en: "Thorough final check, runs long. Reports errors observed during the test.",
    });
    v.push(Preset {
        cfg: "Absolut @ anta777.cfg",
        title: "Absolut · anta777",
        desc_ru: "Самая тяжёлая нагрузка, для тех, кто разгоняет вручную.",
        desc_en: "The heaviest load, for manual overclockers.",
    });
    v
}

// The archive is pinned. Check the extracted code again when reusing a cached installation.
fn exe() -> Option<PathBuf> {
    use sha2::Digest;
    let dir = PathBuf::from(std::env::var_os("ProgramData")?).join("FerroTune").join("TestMem5").join(VERSION);
    for (name, size, digest) in [
        ("TM5.exe", 32256, "240f653535d1fbc637ccd619a1834c8ac0409e3103eb9ab760b1ac8df6652a77"),
        ("TM5.dll", 56832, "25e072fe5a1e9b13bb026e35fd6b042a50974ad58b9d04b2f84348373f6eeed5"),
        ("bin/MT0.dll", 12288, "7b5b9b0f8b98f3b237a2f130e2b6702392d46b322fc9686ad57c4c1f978b6f3c"),
    ] {
        let file = dir.join(name);
        crate::sys::safe_path(&file).ok()?;
        if std::fs::metadata(&file).ok()?.len() != size
            || format!("{:x}", sha2::Sha256::digest(std::fs::read(file).ok()?)) != digest {
            return None;
        }
    }
    Some(dir.join("TM5.exe"))
}

pub fn installed() -> bool {
    exe().is_some()
}

/// Download, verify and unpack the official archive (once).
pub fn ensure(mut progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    let root = crate::trust::work_dir("TestMem5")?;
    if let Some(e) = exe() {
        return Ok(e);
    }
    let archive = root.join("TestMem5.7z");
    crate::net::download(URL, &archive, |got, total| {
        if total > 0 {
            progress(got as f32 / total as f32);
        }
        true
    })?;
    use sha2::Digest;
    use std::os::windows::process::CommandExt;
    let hash: String = sha2::Sha256::digest(std::fs::read(&archive).map_err(|e| e.to_string())?).iter().map(|b| format!("{b:02x}")).collect();
    if hash != SHA256 {
        let _ = std::fs::remove_file(&archive);
        return Err(l("Скачанный TestMem5 не совпал с проверенным архивом, запускать не буду.", "The downloaded TestMem5 does not match the verified archive; not running it.").into());
    }
    let dir = root.join(VERSION);
    if dir.try_exists().map_err(|e| e.to_string())? {
        crate::sys::safe_path(&dir)?;
        for file in ["TM5.exe", "TM5.dll", "bin"] {
            if dir.join(file).try_exists().map_err(|e| e.to_string())? {
                return Err(format!("TestMem5: {} · {}", l("Повреждённый кэш", "Invalid cache"), dir.display()));
            }
        }
    } else {
        std::fs::create_dir(&dir).map_err(|e| e.to_string())?;
    }
    // Windows' own tar (libarchive) unpacks 7z.
    let out = std::process::Command::new(crate::nvidia::system_tool("tar.exe"))
        .arg("-xf")
        .arg(&archive)
        .arg("-C")
        .arg(&dir)
        .creation_flags(0x0800_0000) // no console window over FerroTune
        .output()
        .map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(&archive);
    if !out.status.success() {
        return Err(format!("tar: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    exe().ok_or_else(|| l("В архиве нет TM5.exe", "TM5.exe not found in the archive").into())
}

/// Start TestMem5 with a preset. Its window takes over from here.
pub fn launch(cfg: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let exe = exe().ok_or(l("TestMem5 не скачан", "TestMem5 is not downloaded"))?;
    let path = exe.with_file_name("bin").join(cfg);
    if !path.is_file() || crate::sys::safe_path(&path).is_err() {
        return Err(format!("{}: {cfg}", l("Нет пресета", "Preset missing")));
    }
    // TM5 reads its own command line: Config File="name.cfg"
    std::process::Command::new(&exe)
        .current_dir(exe.parent().unwrap())
        .raw_arg(format!("Config File=\"{cfg}\""))
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    #[test]
    fn presets_exist_for_every_memory() {
        for (ddr5, amd) in [(true, true), (true, false), (false, true), (false, false)] {
            let p = super::presets(ddr5, amd);
            assert_eq!(p.len(), 4);
            assert!(p.iter().all(|x| x.cfg.ends_with(".cfg")));
        }
    }
}
