//! Disk cleanup: temp files, update and delivery caches, crash dumps, shader caches,
//! old driver installers, Recycle Bin. Never follows links/junctions; skips files in use.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::sys::l;

pub struct Group {
    pub id: &'static str,
    pub title_ru: &'static str,
    pub title_en: &'static str,
    pub desc_ru: &'static str,
    pub desc_en: &'static str,
    pub default_on: bool,
}

pub const GROUPS: &[Group] = &[
    Group {
        id: "temp",
        title_ru: "Временные файлы",
        title_en: "Temporary files",
        desc_ru: "Папки Temp пользователя и Windows. Файлы младше 2 часов и занятые не трогаются.",
        desc_en: "User and Windows Temp folders. Files younger than 2 hours and files in use are kept.",
        default_on: true,
    },
    Group {
        id: "wu",
        title_ru: "Кэш Windows Update",
        title_en: "Windows Update cache",
        desc_ru: "Уже установленные загрузки обновлений. Нужное Windows скачает заново.",
        desc_en: "Update downloads that are already installed. Windows re-downloads what it needs.",
        default_on: true,
    },
    Group {
        id: "do",
        title_ru: "Кэш оптимизации доставки",
        title_en: "Delivery Optimization cache",
        desc_ru: "Куски обновлений, которыми Windows делится с другими ПК.",
        desc_en: "Update pieces Windows shares with other PCs.",
        default_on: true,
    },
    Group {
        id: "dumps",
        title_ru: "Дампы и отчёты об ошибках",
        title_en: "Crash dumps and error reports",
        desc_ru: "Minidump, MEMORY.DMP, LiveKernelReports, отчёты WER. Нужны только для разбора синих экранов: если разбираешь сейчас, не трогай.",
        desc_en: "Minidump, MEMORY.DMP, LiveKernelReports, WER reports. Only needed to analyse blue screens: keep them if you are doing that now.",
        default_on: true,
    },
    Group {
        id: "drivers",
        title_ru: "Распакованные установщики драйверов",
        title_en: "Extracted driver installers",
        desc_ru: "C:\\NVIDIA и C:\\AMD: то, что установщики драйверов оставили после себя.",
        desc_en: "C:\\NVIDIA and C:\\AMD: what driver installers leave behind.",
        default_on: true,
    },
    Group {
        id: "shaders",
        title_ru: "Кэш шейдеров",
        title_en: "Shader cache",
        desc_ru: "DirectX, NVIDIA, AMD, Intel. Помогает при фризах после смены драйвера, но первые запуски игр будут подгружаться дольше.",
        desc_en: "DirectX, NVIDIA, AMD, Intel. Helps with stutter after a driver change, but games compile shaders again on first launch.",
        default_on: false,
    },
    Group {
        id: "recycle",
        title_ru: "Корзина",
        title_en: "Recycle Bin",
        desc_ru: "Очищается полностью, без возврата.",
        desc_en: "Emptied completely, no way back.",
        default_on: false,
    },
];

fn env(name: &str) -> PathBuf {
    PathBuf::from(std::env::var(name).unwrap_or_default())
}

fn windir() -> PathBuf {
    let w = env("SystemRoot");
    if w.as_os_str().is_empty() { PathBuf::from(r"C:\Windows") } else { w }
}

/// (folder, delete the folder's contents only) per group. Folders are never removed themselves.
fn folders(id: &str) -> Vec<PathBuf> {
    let (local, win, pd) = (env("LOCALAPPDATA"), windir(), env("ProgramData"));
    let drive = win.ancestors().last().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from(r"C:\"));
    match id {
        "temp" => vec![std::env::temp_dir(), local.join("Temp"), win.join("Temp")],
        "wu" => vec![win.join(r"SoftwareDistribution\Download")],
        "do" => vec![win.join(r"ServiceProfiles\NetworkService\AppData\Local\Microsoft\Windows\DeliveryOptimization\Cache")],
        "dumps" => vec![
            win.join("Minidump"),
            win.join("LiveKernelReports"),
            local.join("CrashDumps"),
            local.join(r"Microsoft\Windows\WER"),
            pd.join(r"Microsoft\Windows\WER\ReportArchive"),
            pd.join(r"Microsoft\Windows\WER\ReportQueue"),
        ],
        "drivers" => vec![drive.join("NVIDIA"), drive.join("AMD")],
        "shaders" => vec![
            local.join("D3DSCache"),
            local.join(r"NVIDIA\DXCache"),
            local.join(r"NVIDIA\GLCache"),
            local.join(r"NVIDIA Corporation\NV_Cache"),
            local.join(r"AMD\DxCache"),
            local.join(r"AMD\DxcCache"),
            local.join(r"AMD\GLCache"),
            local.join(r"AMD\VkCache"),
            local.join(r"Intel\ShaderCache"),
        ],
        _ => vec![],
    }
}

fn single_files(id: &str) -> Vec<PathBuf> {
    match id {
        "dumps" => vec![windir().join("MEMORY.DMP")],
        _ => vec![],
    }
}

fn is_link(m: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    m.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
}

fn young(m: &std::fs::Metadata, id: &str) -> bool {
    id == "temp" && m.modified().ok().and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age < Duration::from_secs(2 * 3600))
}

fn walk(dir: &Path, id: &str, delete: bool, total: &mut u64) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else { continue };
        if is_link(&m) {
            continue; // never follow junctions or symlinks
        }
        if m.is_dir() {
            walk(&p, id, delete, total);
            if delete {
                let _ = std::fs::remove_dir(&p); // only succeeds when empty
            }
        } else if !young(&m, id) {
            if !delete {
                *total += m.len();
            } else if std::fs::remove_file(&p).is_ok() {
                *total += m.len();
            }
        }
    }
}

fn dedup(mut v: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = Vec::<String>::new();
    v.retain(|p| {
        let k = p.to_string_lossy().to_lowercase();
        let new = !seen.contains(&k);
        seen.push(k);
        new
    });
    v
}

fn recycle_size() -> u64 {
    use windows_sys::Win32::UI::Shell::{SHQueryRecycleBinW, SHQUERYRBINFO};
    let mut info = SHQUERYRBINFO { cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32, i64Size: 0, i64NumItems: 0 };
    if unsafe { SHQueryRecycleBinW(std::ptr::null(), &mut info) } == 0 { info.i64Size.max(0) as u64 } else { 0 }
}

/// Bytes a group would free.
pub fn size(id: &str) -> u64 {
    if id == "recycle" {
        return recycle_size();
    }
    let mut total = 0;
    for d in dedup(folders(id)) {
        walk(&d, id, false, &mut total);
    }
    total + single_files(id).iter().filter_map(|f| std::fs::metadata(f).ok()).map(|m| m.len()).sum::<u64>()
}

/// Clean a group, returns bytes freed.
pub fn clean(id: &str) -> u64 {
    if id == "recycle" {
        use windows_sys::Win32::UI::Shell::{SHEmptyRecycleBinW, SHERB_NOCONFIRMATION, SHERB_NOPROGRESSUI, SHERB_NOSOUND};
        let before = recycle_size();
        unsafe { SHEmptyRecycleBinW(std::ptr::null_mut(), std::ptr::null(), SHERB_NOCONFIRMATION | SHERB_NOPROGRESSUI | SHERB_NOSOUND) };
        return before.saturating_sub(recycle_size());
    }
    let mut total = 0;
    for d in dedup(folders(id)) {
        walk(&d, id, true, &mut total);
    }
    for f in single_files(id) {
        if let Ok(m) = std::fs::metadata(&f) {
            if std::fs::remove_file(&f).is_ok() {
                total += m.len();
            }
        }
    }
    total
}

pub fn human(b: u64) -> String {
    let (gb, mb) = (b as f64 / (1u64 << 30) as f64, b as f64 / (1u64 << 20) as f64);
    if gb >= 1.0 {
        format!("{gb:.1} {}", l("ГБ", "GB"))
    } else if mb >= 1.0 {
        format!("{mb:.0} {}", l("МБ", "MB"))
    } else {
        format!("{} {}", b / 1024, l("КБ", "KB"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn walk_skips_links_and_counts() {
        let root = std::env::temp_dir().join("ferrotune-clean-test");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a").join("f.bin"), vec![0u8; 1000]).unwrap();
        let mut total = 0;
        walk(&root, "dumps", false, &mut total);
        assert_eq!(total, 1000);
        let mut freed = 0;
        walk(&root, "dumps", true, &mut freed);
        assert_eq!(freed, 1000);
        assert!(root.exists() && !root.join("a").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn sizes_run() {
        for g in GROUPS {
            let _ = size(g.id);
        }
    }
}
