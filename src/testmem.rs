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
        desc_ru: "Тщательная финальная проверка, идёт долго. Если прошла без ошибок, память стабильна.",
        desc_en: "Thorough final check, runs long. Passing it means the memory is stable.",
    });
    v.push(Preset {
        cfg: "Absolut @ anta777.cfg",
        title: "Absolut · anta777",
        desc_ru: "Самая тяжёлая нагрузка, для тех, кто разгоняет вручную.",
        desc_en: "The heaviest load, for manual overclockers.",
    });
    v
}

fn root() -> Result<PathBuf, String> {
    let pd = std::env::var("ProgramData").map_err(|_| "ProgramData is not set".to_string())?;
    let root = PathBuf::from(pd).join("FerroTune");
    std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    crate::trust::admin_only(&root)?;
    Ok(root.join("TestMem5"))
}

fn exe() -> Option<PathBuf> {
    let p = root().ok()?.join(VERSION).join("TM5.exe");
    p.is_file().then_some(p)
}

pub fn installed() -> bool {
    exe().is_some()
}

/// Download, verify and unpack the official archive (once).
pub fn ensure(mut progress: impl FnMut(f32)) -> Result<PathBuf, String> {
    if let Some(e) = exe() {
        return Ok(e);
    }
    let root = root()?;
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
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
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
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
    if !exe.with_file_name("bin").join(cfg).is_file() {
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
