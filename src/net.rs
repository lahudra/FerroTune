//! Minimal HTTPS download over WinHTTP (system TLS, system proxy settings, no extra crates).

use std::io::Write;
use std::path::Path;

use windows_sys::Win32::Networking::WinHttp::*;

use crate::sys::wide;

struct H(*mut core::ffi::c_void);

impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

fn last_err(what: &str) -> String {
    format!("{what}: WinHTTP error {}", unsafe { windows_sys::Win32::Foundation::GetLastError() })
}

/// Split "https://host/path" (only https is allowed).
fn split(url: &str) -> Result<(&str, &str), String> {
    let rest = url.strip_prefix("https://").ok_or("only https:// URLs are allowed")?;
    let i = rest.find('/').unwrap_or(rest.len());
    Ok((&rest[..i], if i < rest.len() { &rest[i..] } else { "/" }))
}

fn query_u64(req: &H, info: u32) -> Option<u64> {
    let mut buf = [0u16; 32];
    let mut len = (buf.len() * 2) as u32;
    let ok = unsafe { WinHttpQueryHeaders(req.0, info, std::ptr::null(), buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut()) };
    if ok == 0 {
        return None;
    }
    String::from_utf16_lossy(&buf[..(len / 2) as usize]).trim().parse().ok()
}

/// A browser-like User-Agent: some vendor sites (AMD) refuse unknown clients.
pub const BROWSER_UA: &str = "User-Agent: Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0 Safari/537.36";

/// Open a GET request with extra headers ("Name: value\r\n..."). Redirects are followed by WinHTTP.
fn open_h(url: &str, headers: &str) -> Result<(H, H, H), String> {
    let (host, path) = split(url)?;
    unsafe {
        let s = H(WinHttpOpen(wide("FerroTune").as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0));
        if s.0.is_null() {
            return Err(last_err("WinHttpOpen"));
        }
        // WinHTTP otherwise waits indefinitely for DNS, even after UI cancellation.
        if WinHttpSetTimeouts(s.0, 15_000, 60_000, 30_000, 30_000) == 0 {
            return Err(last_err("WinHttpSetTimeouts"));
        }
        let c = H(WinHttpConnect(s.0, wide(host).as_ptr(), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if c.0.is_null() {
            return Err(last_err("WinHttpConnect"));
        }
        let r = H(WinHttpOpenRequest(c.0, wide("GET").as_ptr(), wide(path).as_ptr(), std::ptr::null(), std::ptr::null(), std::ptr::null(), WINHTTP_FLAG_SECURE));
        if r.0.is_null() {
            return Err(last_err("WinHttpOpenRequest"));
        }
        let hw = wide(headers);
        let (hp, hl) = if headers.is_empty() { (std::ptr::null(), 0) } else { (hw.as_ptr(), u32::MAX) };
        if WinHttpSendRequest(r.0, hp, hl, std::ptr::null(), 0, 0, 0) == 0 || WinHttpReceiveResponse(r.0, std::ptr::null_mut()) == 0 {
            return Err(last_err(host));
        }
        let status = query_u64(&r, WINHTTP_QUERY_STATUS_CODE).unwrap_or(0);
        if status != 200 {
            return Err(format!("{host}: HTTP {status}"));
        }
        Ok((s, c, r))
    }
}

/// Download `url` into `dest` (written to dest.part, renamed when complete).
/// `progress(done, total)` is called as data arrives; return false from it to cancel.
pub fn download(url: &str, dest: &Path, progress: impl FnMut(u64, u64) -> bool) -> Result<(), String> {
    download_h(url, "", dest, progress)
}

/// `download` with extra request headers.
pub fn download_h(url: &str, headers: &str, dest: &Path, mut progress: impl FnMut(u64, u64) -> bool) -> Result<(), String> {
    let (_s, _c, r) = open_h(url, headers)?;
    let total = query_u64(&r, WINHTTP_QUERY_CONTENT_LENGTH).unwrap_or(0);
    let part = dest.with_extension(format!("{}.part", std::process::id()));
    crate::sys::safe_path(dest.parent().ok_or("Invalid download folder")?)?;
    let file = std::fs::File::create_new(&part).map_err(|e| format!("{}: {e}", part.display()))?;
    struct Partial<'a>(&'a Path);
    impl Drop for Partial<'_> {
        fn drop(&mut self) { let _ = std::fs::remove_file(self.0); }
    }
    let _partial = Partial(&part);
    let mut f = std::io::BufWriter::with_capacity(1 << 20, file);
    let mut buf = vec![0u8; 1 << 18];
    let mut done = 0u64;
    loop {
        let mut n = 0u32;
        if unsafe { WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) } == 0 {
            return Err(last_err("download"));
        }
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n as usize]).map_err(|e| e.to_string())?;
        done += n as u64;
        if !progress(done, total) {
            return Err(crate::sys::l("Отменено", "Cancelled").into());
        }
    }
    f.flush().map_err(|e| e.to_string())?;
    drop(f);
    if total != 0 && done != total {
        return Err(format!("download incomplete: {done} of {total} bytes"));
    }
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

/// `get_text` with extra request headers. A request that got no answer at all (time-out, cut
/// connection) is tried again: NVIDIA's list server drops one now and then.
pub fn get_text_h(url: &str, headers: &str) -> Result<String, String> {
    let mut r = get_once(url, headers);
    for _ in 0..2 {
        if !matches!(&r, Err(e) if e.contains("WinHTTP error")) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_secs(1));
        r = get_once(url, headers);
    }
    r
}

fn get_once(url: &str, headers: &str) -> Result<String, String> {
    let (_s, _c, r) = open_h(url, headers)?;
    let mut out = Vec::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let mut n = 0u32;
        if unsafe { WinHttpReadData(r.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) } == 0 {
            return Err(last_err("download"));
        }
        if n == 0 { break; }
        if out.len() + n as usize > 4 << 20 { return Err("Response too large".into()); }
        out.extend_from_slice(&buf[..n as usize]);
    }
    String::from_utf8(out).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    /// Network test, only with FERROTUNE_NET_TEST=1.
    #[test]
    fn download_small_file() {
        if std::env::var("FERROTUNE_NET_TEST").is_err() {
            return;
        }
        let dest = std::env::temp_dir().join(format!("ferrotune-net-test-{}.md", std::process::id()));
        assert!(!dest.exists());
        let mut calls = 0;
        super::download("https://raw.githubusercontent.com/lahudra/CoTuner/main/README.md", &dest, |_, _| {
            calls += 1;
            true
        })
        .unwrap();
        let text = std::fs::read_to_string(&dest).unwrap();
        assert!(text.contains("CoTuner") && calls > 0);
        std::fs::remove_file(&dest).unwrap();
        assert!(super::download("https://raw.githubusercontent.com/lahudra/CoTuner/main/no-such-file", &dest, |_, _| true).unwrap_err().contains("404"));
    }
}
