use std::collections::HashSet;
use std::io::Read;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Instant;
use std::time::{Duration, SystemTime};

use metadata_http::cancel::Cancel;
use metadata_http::http::HttpClient;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::GdiPlus as gp;

use crate::win32::{self, utf16_z};

const CACHE_DIR: &str = "artwork";
const MAX_COVER_BYTES: u64 = 8 << 20;
const FETCH_TIMEOUT: Duration = Duration::from_secs(8);
const FETCH_DEADLINE: Duration = Duration::from_secs(10);
const ARTWORK_BUDGET: usize = 300;
const ARTWORK_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

const FAILED_ARTWORK_TTL: Duration = Duration::from_secs(10 * 60);

static FAILED_ARTWORK: LazyLock<Mutex<std::collections::HashMap<String, Instant>>> =
    LazyLock::new(|| Mutex::new(std::collections::HashMap::new()));

/// Records a failed fetch. Returns true only for the first failure inside
/// the TTL window, so the caller logs (and reports) exactly once.
fn record_artwork_failure(url: &str) -> bool {
    let now = Instant::now();
    let mut failed = FAILED_ARTWORK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&at) = failed.get(url)
        && now.duration_since(at) < FAILED_ARTWORK_TTL
    {
        return false;
    }
    failed.insert(url.to_string(), now);
    true
}

fn artwork_failure_recent(url: &str) -> bool {
    let now = Instant::now();
    let mut failed = FAILED_ARTWORK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match failed.get(url) {
        Some(&at) if now.duration_since(at) < FAILED_ARTWORK_TTL => true,
        Some(_) => {
            failed.remove(url);
            false
        }
        None => false,
    }
}

fn clear_artwork_failure(url: &str) {
    FAILED_ARTWORK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .remove(url);
}

/// Failure path for a background fetch: negative-cache the URL for ten
/// minutes, log once, and on a permanent failure tell the resolver (via the UiState hook
/// the app wires to its Resolver) that this artwork URL is dead. Returns
/// true when this call was the one that logged.
fn note_artwork_failure(url: &str, reason: &FetchError, dead_hook: &dyn Fn(&str) -> bool) -> bool {
    if !record_artwork_failure(url) {
        return false;
    }
    let message = match reason {
        FetchError::Http(code) => format!("HTTP {code}"),
        FetchError::InvalidImage => "invalid artwork image".into(),
        FetchError::Retry(message) => message.clone(),
    };
    crate::window::app_logf(&format!("artwork: fetch {url}: {message}"));
    if matches!(
        reason,
        FetchError::Http(404 | 410) | FetchError::InvalidImage
    ) {
        dead_hook(url);
    }
    true
}

fn url_hash(url: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for b in url.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

fn ipv4_is_blocked(ip: Ipv4Addr) -> bool {
    let [a, b, c, _d] = ip.octets();
    ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || a == 0
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..=19).contains(&b))
        || (a, b, c) == (192, 0, 2)
        || (a, b, c) == (198, 51, 100)
        || (a, b, c) == (203, 0, 113)
        || a >= 224
}

fn embedded_ipv4(hi: u16, lo: u16) -> Ipv4Addr {
    Ipv4Addr::new(
        (hi >> 8) as u8,
        (hi & 0xff) as u8,
        (lo >> 8) as u8,
        (lo & 0xff) as u8,
    )
}

fn ipv6_is_blocked(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    if s[..5] == [0, 0, 0, 0, 0] && (s[5] == 0xffff || s[5] == 0) {
        return ipv4_is_blocked(embedded_ipv4(s[6], s[7]));
    }
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 {
        return ipv4_is_blocked(embedded_ipv4(s[6], s[7]));
    }
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_multicast()
        || (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfe80
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && s[1] == 0x0db8)
}

fn aton_part(part: &str) -> Option<u32> {
    if part.is_empty() {
        return None;
    }
    if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X")) {
        if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        return u32::from_str_radix(hex, 16).ok();
    }
    if part.len() > 1 && part.starts_with('0') {
        if !part.chars().all(|c| ('0'..='7').contains(&c)) {
            return None;
        }
        return u32::from_str_radix(part, 8).ok();
    }
    if !part.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

fn obfuscated_ipv4(host: &str) -> Option<Ipv4Addr> {
    if host.is_empty() || !host.chars().all(|c| c.is_ascii_alphanumeric() || c == '.') {
        return None;
    }
    let parts: Vec<u32> = host.split('.').map(aton_part).collect::<Option<Vec<_>>>()?;
    match parts.as_slice() {
        [a] => Some(Ipv4Addr::from(*a)),
        [a, b] if *a <= 0xff && *b <= 0x00ff_ffff => Some(Ipv4Addr::new(
            *a as u8,
            (*b >> 16) as u8,
            (*b >> 8) as u8,
            *b as u8,
        )),
        [a, b, c] if *a <= 0xff && *b <= 0xff && *c <= 0xffff => {
            Some(Ipv4Addr::new(*a as u8, *b as u8, (*c >> 8) as u8, *c as u8))
        }
        [a, b, c, d] if *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff => {
            Some(Ipv4Addr::new(*a as u8, *b as u8, *c as u8, *d as u8))
        }
        _ => None,
    }
}

fn literal_ip_is_blocked(host: &str) -> bool {
    let host = host.split('%').next().unwrap_or(host);
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return ipv4_is_blocked(ip);
    }
    if let Ok(ip) = host.parse::<Ipv6Addr>() {
        return ipv6_is_blocked(ip);
    }
    obfuscated_ipv4(host).is_some_and(ipv4_is_blocked)
}

fn artwork_host_is_blocked(rest: &str) -> bool {
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() {
        return true;
    }
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(bracketed) = hostport.strip_prefix('[') {
        let Some(end) = bracketed.find(']') else {
            return true;
        };
        let suffix = &bracketed[end + 1..];
        if !suffix.is_empty() && !suffix.starts_with(':') {
            return true;
        }
        &bracketed[..end]
    } else {
        hostport.split(':').next().unwrap_or("")
    };
    if host.is_empty() {
        return true;
    }
    let normalized = host.trim_end_matches('.').to_ascii_lowercase();
    if normalized == "localhost" || normalized.ends_with(".localhost") {
        return true;
    }
    literal_ip_is_blocked(&normalized)
}

fn url_host_is_blocked(url: &str) -> bool {
    match url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
    {
        Some(rest) => artwork_host_is_blocked(rest),
        None => true,
    }
}

fn artwork_url_is_public(url: &str) -> bool {
    !url_host_is_blocked(url)
}

#[must_use]
pub fn is_http_url(url: &str) -> bool {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or("");
    !rest.is_empty()
        && !rest.starts_with('/')
        && !rest.chars().any(char::is_whitespace)
        && url.len() <= 300
        && artwork_url_is_public(url)
}

#[must_use]
pub fn cache_path(url: &str) -> PathBuf {
    crate::settings::metadata_dir_path()
        .join(CACHE_DIR)
        .join(format!("{:016x}.img", url_hash(url)))
}

#[must_use]
pub fn is_cached(url: &str) -> bool {
    if !is_http_url(url) {
        return false;
    }
    let path = cache_path(url);
    let Ok(m) = std::fs::metadata(&path) else {
        return false;
    };
    if !m.is_file() || m.len() == 0 {
        return false;
    }
    match m.modified() {
        Ok(modified) => match SystemTime::now().duration_since(modified) {
            Ok(age) if age > ARTWORK_TTL => {
                let _ = std::fs::remove_file(&path);
                false
            }
            _ => true,
        },
        Err(_) => true,
    }
}

pub fn put_cached(url: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    write_cache(url, bytes, |_| Ok(()))
}

fn write_cache(
    url: &str,
    bytes: &[u8],
    validate: impl FnOnce(&Path) -> std::io::Result<()>,
) -> std::io::Result<PathBuf> {
    if !is_http_url(url) || bytes.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "artwork: not a usable cover",
        ));
    }
    let path = cache_path(url);
    let dir = path.parent().unwrap_or_else(|| std::path::Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{:016x}.{}.tmp",
        url_hash(url),
        std::process::id()
    ));
    std::fs::write(&tmp, bytes)?;
    if let Err(err) = validate(&tmp) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

#[must_use]
fn gdiplus_magic_ok(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(b"GIF")
        || bytes.starts_with(b"BM")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CoverRoute {
    Decode,
    SiblingJpeg,
}

#[must_use]
fn cover_route(bytes: &[u8]) -> CoverRoute {
    if gdiplus_magic_ok(bytes) {
        CoverRoute::Decode
    } else {
        CoverRoute::SiblingJpeg
    }
}

#[must_use]
fn jpeg_sibling(url: &str) -> Option<String> {
    url.ends_with("/img").then(|| format!("{url}.jpg"))
}

#[must_use]
pub fn unusable_url(url: &str) -> bool {
    let art = url.trim();
    let Some(rest) = art
        .strip_prefix("https://")
        .or_else(|| art.strip_prefix("http://"))
    else {
        return true;
    };
    if art.len() > ARTWORK_BUDGET || rest.is_empty() || rest.starts_with('/') {
        return true;
    }
    art.contains("X-Amz-Signature") || art.contains("X-Amz-Credential") || art.contains("Expires=")
}

#[derive(Debug)]
enum FetchError {
    Http(u16),
    InvalidImage,
    Retry(String),
}

fn fetch_cover(cancel: &Cancel, client: &HttpClient, url: &str) -> Result<Vec<u8>, FetchError> {
    if !artwork_url_is_public(url) {
        return Err(FetchError::Retry(
            "artwork: blocked non-public host".to_string(),
        ));
    }
    let client = client.clone().with_redirect_guard(artwork_url_is_public);
    let response = client
        .get_with_accept(cancel, url, "image/*")
        .map_err(|e| FetchError::Retry(format!("request failed: {e}")))?;
    let status = response.status();
    if status.as_u16() != 200 {
        return Err(FetchError::Http(status.as_u16()));
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    body.as_reader()
        .take(MAX_COVER_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| FetchError::Retry(format!("body read failed: {e}")))?;
    if bytes.len() as u64 > MAX_COVER_BYTES {
        return Err(FetchError::Retry("cover exceeds size limit".to_string()));
    }
    Ok(bytes)
}

fn cache_download(url: &str, bytes: &[u8]) -> Result<(), FetchError> {
    if !gdiplus_magic_ok(bytes) {
        return Err(FetchError::InvalidImage);
    }
    if !crate::window::gdiplus_start() {
        return Err(FetchError::Retry("GDI+ unavailable".into()));
    }
    let mut invalid = false;
    write_cache(url, bytes, |path| {
        if let Some(cover) = decode_cache_file(path)
            && unsafe { gp::GdipImageForceValidation(cover.image.cast()) } == 0
        {
            return Ok(());
        }
        invalid = true;
        Err(std::io::Error::other("invalid artwork image"))
    })
    .map(|_| ())
    .map_err(|e| {
        if invalid {
            FetchError::InvalidImage
        } else {
            FetchError::Retry(format!("cache write failed: {e}"))
        }
    })
}

fn fetch_and_cache(
    url: &str,
    fetch: impl Fn(&str) -> Result<Vec<u8>, FetchError>,
) -> Result<(), FetchError> {
    let result = cache_download(url, &fetch(url)?);
    if matches!(&result, Err(FetchError::InvalidImage))
        && let Some(sibling) = jpeg_sibling(url)
    {
        return cache_download(url, &fetch(&sibling)?);
    }
    result
}

fn signal_artwork_ready() {
    let hwnd = crate::window::ui().main_hwnd as HWND;
    if !hwnd.is_null() {
        unsafe {
            win32::PostMessageW(hwnd, crate::window::WM_APP_ARTWORK_READY, 0, 0);
        }
    }
}

pub fn ensure_async(url: &str) {
    if unusable_url(url) || !is_http_url(url) || is_cached(url) || artwork_failure_recent(url) {
        return;
    }
    {
        let mut in_flight = IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !in_flight.insert(url.to_string()) {
            return;
        }
    }
    let url = url.to_string();
    std::thread::spawn(move || {
        let cancel = Cancel::with_deadline(FETCH_DEADLINE);
        let client = HttpClient::new(FETCH_TIMEOUT);
        match fetch_and_cache(&url, |target| fetch_cover(&cancel, &client, target)) {
            Ok(()) => clear_artwork_failure(&url),
            Err(reason) => {
                let dead_hook = { crate::window::ui().artwork_dead.clone() };
                note_artwork_failure(&url, &reason, dead_hook.as_ref());
            }
        }
        IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&url);
        signal_artwork_ready();
    });
}

#[must_use]
pub fn cover_rects(
    img_w: u32,
    img_h: u32,
    slot: win32::Rect,
) -> Option<(win32::Rect, win32::Rect)> {
    let slot_w = i64::from(slot.right - slot.left);
    let slot_h = i64::from(slot.bottom - slot.top);
    if img_w == 0 || img_h == 0 || slot_w <= 0 || slot_h <= 0 {
        return None;
    }
    let (iw, ih) = (i64::from(img_w), i64::from(img_h));
    let (src_w, src_h) = if iw * slot_h > ih * slot_w {
        ((ih * slot_w + slot_h / 2) / slot_h, ih)
    } else {
        (iw, (iw * slot_h + slot_w / 2) / slot_w)
    };
    let src_w = src_w.clamp(1, iw);
    let src_h = src_h.clamp(1, ih);
    let src = win32::Rect {
        left: ((iw - src_w) / 2) as i32,
        top: ((ih - src_h) / 2) as i32,
        right: ((iw + src_w) / 2) as i32,
        bottom: ((ih + src_h) / 2) as i32,
    };
    Some((src, slot))
}

pub struct Cover {
    image: *mut gp::GpBitmap,
    pub width: u32,
    pub height: u32,
}

fn decode_cache_file(path: &Path) -> Option<Cover> {
    if !crate::window::gdiplus_start() {
        return None;
    }
    let wide = utf16_z(&path.to_string_lossy());
    let mut image: *mut gp::GpBitmap = std::ptr::null_mut();
    let status = unsafe { win32::GdipCreateBitmapFromFile(wide.as_ptr(), &mut image) };
    if status != 0 || image.is_null() {
        return None;
    }
    let mut width = 0u32;
    let mut height = 0u32;
    let ok = unsafe {
        win32::GdipGetImageWidth(image as *mut gp::GpImage, &mut width) == 0
            && win32::GdipGetImageHeight(image as *mut gp::GpImage, &mut height) == 0
    };
    if !ok || width == 0 || height == 0 {
        unsafe { win32::GdipDisposeImage(image as *mut gp::GpImage) };
        return None;
    }
    Some(Cover {
        image,
        width,
        height,
    })
}

impl Cover {
    #[must_use]
    pub fn load(url: &str) -> Option<Self> {
        if !is_cached(url) {
            return None;
        }
        let path = cache_path(url);
        let mut file = std::fs::File::open(&path).ok()?;
        let mut header = [0u8; 12];
        let n = file.read(&mut header).ok()?;
        drop(file);
        if cover_route(&header[..n]) == CoverRoute::Decode {
            if let Some(cover) = decode_cache_file(&path) {
                return Some(cover);
            }
            if !crate::window::gdiplus_start() {
                return None;
            }
        }
        #[cfg(not(test))]
        if std::fs::remove_file(&path).is_ok() {
            ensure_async(url);
        }
        None
    }

    pub(crate) fn draw(&self, graphics: *mut gp::GpGraphics, rc: win32::Rect, radius: i32) {
        use gp::{
            CombineModeReplace, FillModeAlternate, GdipAddPathArcI, GdipClosePathFigure,
            GdipCreatePath, GdipDeletePath, GdipDrawImageRectRectI, GdipResetClip, GdipSetClipPath,
            UnitPixel,
        };
        if graphics.is_null() {
            return;
        }
        let Some((src, dst)) = cover_rects(self.width, self.height, rc) else {
            return;
        };
        let mut path: *mut gp::GpPath = std::ptr::null_mut();
        unsafe {
            win32::GdipSetInterpolationMode(graphics, win32::InterpolationModeHighQualityBicubic);
            if GdipCreatePath(FillModeAlternate, &mut path) != 0 || path.is_null() {
                return;
            }
            let r = radius.clamp(0, (rc.right - rc.left).min(rc.bottom - rc.top) / 2);
            let d = r * 2;
            if r > 0 {
                GdipAddPathArcI(path, rc.left, rc.top, d, d, 180.0, 90.0);
                GdipAddPathArcI(path, rc.right - d, rc.top, d, d, 270.0, 90.0);
                GdipAddPathArcI(path, rc.right - d, rc.bottom - d, d, d, 0.0, 90.0);
                GdipAddPathArcI(path, rc.left, rc.bottom - d, d, d, 90.0, 90.0);
                GdipClosePathFigure(path);
                GdipSetClipPath(graphics, path, CombineModeReplace);
            }
            GdipDrawImageRectRectI(
                graphics,
                self.image as *mut gp::GpImage,
                dst.left,
                dst.top,
                dst.right - dst.left,
                dst.bottom - dst.top,
                src.left,
                src.top,
                src.right - src.left,
                src.bottom - src.top,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            if r > 0 {
                GdipResetClip(graphics);
            }
            GdipDeletePath(path);
        }
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        unsafe { win32::GdipDisposeImage(self.image as *mut gp::GpImage) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_gate_rejects_empty_non_http_and_over_budget() {
        assert!(is_http_url("https://example.com/poster.jpg"));
        assert!(is_http_url("http://example.com/poster.jpg"));
        assert!(!is_http_url(""));
        assert!(!is_http_url("file:///cover.png"));
        assert!(!is_http_url("https://"));
        assert!(!is_http_url(&format!(
            "https://example.com/{}",
            "x".repeat(300)
        )));
    }

    #[test]
    fn url_gate_rejects_private_loopback_and_link_local_hosts() {
        let blocked = [
            "http://127.0.0.1/cover.jpg",
            "http://127.0.0.1:8080/cover.jpg",
            "https://user@10.0.0.5/cover.jpg",
            "http://172.16.0.1/cover.jpg",
            "http://172.31.255.255/cover.jpg",
            "http://192.168.1.1/cover.jpg",
            "http://169.254.169.254/latest/meta-data",
            "http://0.0.0.0/cover.jpg",
            "http://224.0.0.1/cover.jpg",
            "http://255.255.255.255/cover.jpg",
            "https://localhost/cover.jpg",
            "https://poster.localhost/cover.jpg",
            "http://LOCALHOST./cover.jpg",
            "http://[::1]/cover.jpg",
            "http://[0:0:0:0:0:0:0:1]/cover.jpg",
            "http://[::]/cover.jpg",
            "http://[fe80::1]/cover.jpg",
            "http://[fe80::1%25eth0]/cover.jpg",
            "http://[fc00::1]/cover.jpg",
            "http://[fd12:3456::1]/cover.jpg",
            "http://[ff02::1]/cover.jpg",
            "http://[::ffff:127.0.0.1]/cover.jpg",
            "http://[::ffff:10.0.0.1]/cover.jpg",
            "http://2130706433/cover.jpg",
            "http://0x7f000001/cover.jpg",
            "http://0177.0.0.1/cover.jpg",
            "http://127.1/cover.jpg",
        ];
        for url in blocked {
            assert!(!is_http_url(url), "must block: {url}");
            assert!(url_host_is_blocked(url), "fetch gate must block: {url}");
        }
        let allowed = [
            "https://example.com/poster.jpg",
            "http://example.com:8080/poster.jpg",
            "http://8.8.8.8/poster.jpg",
            "http://11.0.0.1/poster.jpg",
            "http://172.32.0.1/poster.jpg",
            "http://192.167.1.1/poster.jpg",
            "http://169.253.1.1/poster.jpg",
            "http://[2606:4700:4700::1111]/poster.jpg",
            "https://user:pass@example.com/poster.jpg",
            "http://localhost.example.com/cover.jpg",
            "http://notlocalhost.com/cover.jpg",
        ];
        for url in allowed {
            assert!(is_http_url(url), "must allow: {url}");
        }
        for url in blocked {
            assert!(
                !artwork_url_is_public(url),
                "redirect guard must block: {url}"
            );
        }
        for url in allowed {
            assert!(
                artwork_url_is_public(url),
                "redirect guard must allow: {url}"
            );
        }
        assert!(
            !artwork_url_is_public("file:///cover.png"),
            "the redirect guard refuses non-http(s) targets"
        );
        let cancel = Cancel::with_deadline(FETCH_DEADLINE);
        let client = HttpClient::new(FETCH_TIMEOUT);
        let private_url = "http://127.0.0.1/cover.jpg";
        assert!(
            fetch_cover(&cancel, &client, private_url).is_err(),
            "the fetch gate must refuse before any request"
        );
        ensure_async(private_url);
        assert!(
            !IN_FLIGHT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(private_url),
            "a private-host URL must not leave a fetch worker in flight"
        );
    }

    #[test]
    fn unusable_poster_urls_start_no_background_fetch() {
        assert!(unusable_url(""));
        assert!(unusable_url("file:///cover.png"));
        assert!(unusable_url(&format!(
            "https://example.com/{}",
            "x".repeat(300)
        )));
        assert!(unusable_url(
            "https://example.com/poster.jpg?X-Amz-Signature=abc"
        ));
        assert!(unusable_url(
            "https://example.com/poster.jpg?X-Amz-Credential=abc"
        ));
        assert!(unusable_url("https://example.com/poster.jpg?Expires=123"));
        assert!(!unusable_url("https://example.com/poster.jpg"));

        let signed = "https://example.com/poster.jpg?X-Amz-Signature=abc";
        ensure_async(signed);
        assert!(
            !IN_FLIGHT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(signed),
            "a signed URL must not leave a fetch worker in flight"
        );
    }

    #[test]
    fn all_three_artwork_url_gates_agree() {
        let exact = format!("https://example.com/{}", "x".repeat(280));
        assert_eq!(exact.len(), 300);
        let fixtures = [
            ("empty", String::new()),
            ("spaces", "   ".to_string()),
            ("file scheme", "file:///cover.png".to_string()),
            ("ftp scheme", "ftp://example.com/cover.png".to_string()),
            ("relative", "/cover.png".to_string()),
            ("scheme only", "https://".to_string()),
            ("scheme slash", "https:///cover.png".to_string()),
            (
                "over budget",
                format!("https://example.com/{}", "x".repeat(301)),
            ),
            ("exact budget", exact.clone()),
            ("padded exact budget", format!("  {exact}  ")),
            (
                "signature",
                "https://example.com/poster.jpg?X-Amz-Signature=abc".to_string(),
            ),
            (
                "credential",
                "https://example.com/poster.jpg?X-Amz-Credential=abc".to_string(),
            ),
            (
                "expires",
                "https://example.com/poster.jpg?Expires=123".to_string(),
            ),
            ("http", "http://example.com/poster.jpg".to_string()),
            ("https", "https://example.com/poster.jpg".to_string()),
        ];
        for (name, url) in &fixtures {
            let resolver = metadata::resolver::artwork_unusable(url);
            let presence = presence::artwork_url_unusable(url);
            let paint = unusable_url(url);
            assert_eq!(resolver, presence, "presence gate disagrees: {name}");
            assert_eq!(resolver, paint, "paint gate disagrees: {name}");
        }
        assert!(metadata::resolver::artwork_unusable(""));
        assert!(metadata::resolver::artwork_unusable(
            "https://example.com/poster.jpg?Expires=123"
        ));
        assert!(!metadata::resolver::artwork_unusable(&exact));
    }

    #[test]
    fn failed_artwork_is_negative_cached_for_ten_minutes_and_logs_once() {
        let url = "https://example.com/negative-cache-once.jpg";
        clear_artwork_failure(url);
        assert!(!artwork_failure_recent(url));

        let dead_calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let seen = std::sync::Arc::clone(&dead_calls);
        let hook = move |u: &str| {
            seen.lock().unwrap().push(u.to_string());
            true
        };
        assert!(
            note_artwork_failure(url, &FetchError::Http(404), &hook),
            "first failure logs"
        );
        assert!(artwork_failure_recent(url), "failure is negatively cached");
        assert!(
            !note_artwork_failure(url, &FetchError::Http(404), &hook),
            "repeat inside the TTL neither logs nor reports again"
        );
        assert_eq!(
            dead_calls.lock().unwrap().as_slice(),
            [url.to_string()],
            "the 404 resolver hook fires exactly once"
        );

        // Expire the entry by hand: the next failure is a fresh first failure.
        FAILED_ARTWORK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                url.to_string(),
                Instant::now() - FAILED_ARTWORK_TTL - Duration::from_secs(1),
            );
        assert!(
            !artwork_failure_recent(url),
            "expired failure no longer suppresses"
        );
        assert!(
            note_artwork_failure(url, &FetchError::Http(500), &hook),
            "logs again after TTL"
        );
        assert_eq!(
            dead_calls.lock().unwrap().len(),
            1,
            "a non-404 failure never reaches the dead-artwork hook"
        );
        clear_artwork_failure(url);
    }

    #[test]
    fn invalid_downloads_report_once_without_entering_cache() {
        crate::test_env::EnvGuard::with_scratch("invalid-download", |_| {
            let url = "https://example.com/broken.jpg";
            assert!(crate::window::gdiplus_start());
            for bytes in [b"".as_slice(), b"<html>error", b"\xff\xd8\xff\xe0junk"] {
                let error = fetch_and_cache(url, |_| Ok(bytes.to_vec())).unwrap_err();
                assert!(matches!(error, FetchError::InvalidImage));
                assert!(!cache_path(url).exists());
                let calls = std::cell::Cell::new(0);
                let hook = |target: &str| {
                    assert_eq!(target, url);
                    calls.set(calls.get() + 1);
                    true
                };
                note_artwork_failure(url, &error, &hook);
                note_artwork_failure(url, &error, &hook);
                assert_eq!(calls.get(), 1);
                clear_artwork_failure(url);
            }
        });
    }

    #[test]
    fn valid_sibling_is_cached_under_original_url() {
        crate::test_env::EnvGuard::with_scratch("valid-sibling", |_| {
            let url = "https://example.com/valid/img";
            let gif = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
            fetch_and_cache(url, |target| {
                if target == url {
                    return Ok(b"RIFF".to_vec());
                }
                assert_eq!(target, "https://example.com/valid/img.jpg");
                Ok(gif.to_vec())
            })
            .unwrap();
            assert_eq!(std::fs::read(cache_path(url)).unwrap(), gif.as_slice());
        });
    }

    #[test]
    fn sibling_network_failure_is_retryable_and_gone_is_permanent() {
        let url = "https://example.com/fixture/img";
        for status in [410, 429, 503, 0] {
            let error = fetch_and_cache(url, |target| {
                if target == url {
                    return Ok(b"RIFF".to_vec());
                }
                assert_eq!(target, "https://example.com/fixture/img.jpg");
                if status == 0 {
                    return Err(FetchError::Retry("timeout fetching /404/410".into()));
                }
                Err(FetchError::Http(status))
            })
            .unwrap_err();
            let called = std::cell::Cell::new(false);
            note_artwork_failure(url, &error, &|target| {
                assert_eq!(target, url);
                called.set(true);
                true
            });
            assert_eq!(called.get(), status == 410);
            clear_artwork_failure(url);
        }
    }

    #[test]
    fn ensure_async_skips_recently_failed_artwork() {
        let url = "https://example.com/negative-cache-skip.jpg";
        clear_artwork_failure(url);
        IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(url);
        assert!(record_artwork_failure(url));
        ensure_async(url);
        assert!(
            !IN_FLIGHT
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .contains(url),
            "a URL inside the negative-cache window starts no fetch"
        );
        clear_artwork_failure(url);
    }
    #[test]
    fn a_cover_crops_to_fill_its_slot_whatever_the_source_aspect() {
        let slot = win32::Rect {
            left: 10,
            top: 20,
            right: 42,
            bottom: 68,
        };
        let slot_ratio = 32.0 / 48.0;

        let (src, dst) = cover_rects(1600, 900, slot).expect("a 16:9 cover has rects");
        assert_eq!(
            (dst.left, dst.top, dst.right, dst.bottom),
            (10, 20, 42, 68),
            "the tile is covered edge to edge, so no band can show"
        );
        assert_eq!(
            (src.top, src.bottom),
            (0, 900),
            "a wide source keeps its full height and gives up the sides"
        );
        assert!(
            (src.left - (1600 - src.right)).abs() <= 1,
            "the crop is centre-biased: {}..{} of 1600",
            src.left,
            src.right
        );
        let src_ratio = f64::from(src.right - src.left) / f64::from(src.bottom - src.top);
        assert!(
            (src_ratio - slot_ratio).abs() < 0.02,
            "the crop carries the slot's aspect {slot_ratio:.3}, got {src_ratio:.3}"
        );

        for (w, h) in [(2000u32, 3000u32), (913, 1426)] {
            let (src, dst) = cover_rects(w, h, slot).expect("portrait cover has rects");
            assert_eq!((dst.right - dst.left, dst.bottom - dst.top), (32, 48));
            assert_eq!(
                (src.left, src.right),
                (0, w as i32),
                "a tall source keeps its full width"
            );
            assert!(
                (src.top - (h as i32 - src.bottom)).abs() <= 1,
                "the crop is centre-biased: {}..{} of {h}",
                src.top,
                src.bottom
            );
            let src_ratio = f64::from(src.right - src.left) / f64::from(src.bottom - src.top);
            assert!(
                (src_ratio - slot_ratio).abs() < 0.02,
                "{w}x{h} crop carries the slot's aspect {slot_ratio:.3}, got {src_ratio:.3}"
            );
        }

        let (src, _) = cover_rects(1000, 1000, slot).expect("square cover has rects");
        assert_eq!(
            (src.top, src.bottom),
            (0, 1000),
            "a square keeps its height"
        );
        assert!(
            (src.left - (1000 - src.right)).abs() <= 1,
            "the crop is centre-biased: {}..{} of 1000",
            src.left,
            src.right
        );

        assert!(cover_rects(0, 900, slot).is_none());
        assert!(
            cover_rects(
                1600,
                900,
                win32::Rect {
                    left: 0,
                    top: 0,
                    right: 0,
                    bottom: 48
                }
            )
            .is_none()
        );
    }

    #[test]
    fn cache_roundtrip_is_atomic_and_url_keyed() {
        crate::test_env::EnvGuard::with_scratch("artwork-cache", |_dir| {
            let a = "https://example.com/a.jpg";
            let b = "https://example.com/b.jpg";
            assert!(!is_cached(a));
            let path = put_cached(a, b"not an image yet").unwrap();
            assert_eq!(path, cache_path(a));
            assert!(is_cached(a));
            assert!(!is_cached(b), "one URL never aliases another");
            assert_eq!(std::fs::read(&path).unwrap(), b"not an image yet");
        });
    }

    #[test]
    fn expired_artwork_is_a_miss_and_is_removed() {
        crate::test_env::EnvGuard::with_scratch("artwork-ttl", |_dir| {
            let url = "https://example.com/ttl.jpg";
            let path = put_cached(url, b"fresh bytes").unwrap();
            assert!(is_cached(url), "a fresh file is cached");
            let backdated = SystemTime::now() - Duration::from_secs(31 * 24 * 60 * 60);
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(backdated))
                .unwrap();
            drop(file);
            assert!(!is_cached(url), "a file older than 30 days is a miss");
            assert!(!path.exists(), "the expired file is removed");
            let path2 = put_cached(url, b"fresh again").unwrap();
            assert!(is_cached(url), "a refetched fresh file is cached");
            assert_eq!(std::fs::read(&path2).unwrap(), b"fresh again");
        });
    }

    #[test]
    fn webp_magic_is_classified_as_not_gdiplus_decodable() {
        let webp: &[u8] = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
        assert!(!gdiplus_magic_ok(webp), "RIFF+WEBP is not a GDI+ format");
        assert_eq!(cover_route(webp), CoverRoute::SiblingJpeg);
        assert!(gdiplus_magic_ok(&[0xFF, 0xD8, 0xFF, 0xE0]));
        assert!(gdiplus_magic_ok(b"\x89PNG\r\n\x1a\n"));
        assert!(gdiplus_magic_ok(b"GIF89a"));
        assert!(
            gdiplus_magic_ok(b"BM\x36\x00\x00\x00"),
            "the capture harness seeds a BMP"
        );
        assert!(!gdiplus_magic_ok(b""));
    }

    #[test]
    fn a_failed_decode_preserves_an_existing_cache_file() {
        let dir = std::env::temp_dir().join(format!(
            "potflix-artwork-failed-decode-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("cached.jpg");
        let corrupt: &[u8] = b"\xFF\xD8\xFF\xE0\x00\x10junk";
        std::fs::write(&path, corrupt).unwrap();
        assert!(
            decode_cache_file(&path).is_none(),
            "a truncated JPEG cannot decode"
        );
        assert!(
            path.exists(),
            "a failed decode must not delete the cache file"
        );
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
