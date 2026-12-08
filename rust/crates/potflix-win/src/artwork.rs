use std::collections::HashSet;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, SystemTime};

use metadata_http::cancel::Cancel;
use metadata_http::http::HttpClient;
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::GdiPlus as gp;

use crate::win32::{self, utf16_z};

/// The cache directory name under the app's metadata root.
const CACHE_DIR: &str = "artwork";
/// The hard cap for one cover body. Posters are far below this; a wrong URL
/// must not grow the cache or the UI thread's memory without bound.
const MAX_COVER_BYTES: u64 = 8 << 20;
/// One background fetch's whole-request budget.
const FETCH_TIMEOUT: Duration = Duration::from_secs(8);
/// One background fetch's cancellation deadline (slightly longer than the
/// transport timeout so the transport reports first).
const FETCH_DEADLINE: Duration = Duration::from_secs(10);
/// The Discord `large_image` budget, the same 300-byte cap the resolver uses.
const ARTWORK_BUDGET: usize = 300;
/// How long one cached artwork file stays live (30 days by mtime).
/// Older files are a miss in is_cached and are removed best-effort.
const ARTWORK_TTL: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// URLs currently being fetched. The live poll can call `ensure_async` on
/// every tick; this set keeps it to one worker per URL.
static IN_FLIGHT: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(|| Mutex::new(HashSet::new()));

/// FNV-1a 64-bit: stable cache names without a new crate.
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
    Ipv4Addr::new((hi >> 8) as u8, (hi & 0xff) as u8, (lo >> 8) as u8, (lo & 0xff) as u8)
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
        [a, b, c] if *a <= 0xff && *b <= 0xff && *c <= 0xffff => Some(Ipv4Addr::new(
            *a as u8,
            *b as u8,
            (*c >> 8) as u8,
            *c as u8,
        )),
        [a, b, c, d] if *a <= 0xff && *b <= 0xff && *c <= 0xff && *d <= 0xff => {
            Some(Ipv4Addr::new(*a as u8, *b as u8, *c as u8, *d as u8))
        }
        _ => None,
    }
}

/// Literal-address gate only. DNS names (other than localhost) are not resolved
/// here; rebinding protection is out of scope for this fetch gate.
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

/// The single public-host predicate for artwork URLs: the initial fetch gate
/// and the redirect guard judge a URL by this one rule, so a redirect onto
/// a private, loopback, link-local, localhost or obfuscated-IP host is
/// refused by the same check that refused it as a starting URL.
fn artwork_url_is_public(url: &str) -> bool {
    !url_host_is_blocked(url)
}

/// Whether `url` is an artwork URL the Discord card can actually carry: http(s)
/// with a non-private literal host and within the wire budget. Empty/invalid
/// answers are an absence.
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

/// The cache file for one URL. It is deterministic, so a completed fetch is
/// found by the next paint without a second copy in memory.
#[must_use]
pub fn cache_path(url: &str) -> PathBuf {
    app_support::config::metadata_dir()
        .join(CACHE_DIR)
        .join(format!("{:016x}.img", url_hash(url)))
}

/// Whether a non-empty, fresh cache file exists for `url`. A file whose
/// mtime is older than ARTWORK_TTL is a miss and is removed best-effort.
/// A file with no readable mtime keeps the old fresh behaviour.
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

/// Seed the cache for one URL. The bytes are written beside the final file and
/// renamed, so a paint can never observe a half-written cover. This is the
/// deterministic seam the tests and capture harness use; the live path uses
/// [`ensure_async`].
pub fn put_cached(url: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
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
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }
    std::fs::rename(&tmp, &path)?;
    Ok(path)
}

/// The payload signatures GDI+ decodes on this host: JPEG, PNG, GIF and
/// BMP. BMP is included because the capture harness seeds a real BMP cover
/// and `preview_paints_supplied_cover_bytes_without_a_blank_tile` decodes it.
/// WebP (`RIFF....WEBP`) is not a GDI+ format, so handing it to
/// `GdipCreateBitmapFromFile` blanks the tile. Pure byte check: no network
/// and no dependency, so the classification stays testable offline.
#[must_use]
fn gdiplus_magic_ok(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0xD8, 0xFF])
        || bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
        || bytes.starts_with(b"GIF")
        || bytes.starts_with(b"BM")
}

/// The only two routes for a cached payload. `Decode` is the sole route that
/// may reach `GdipCreateBitmapFromFile`.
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

/// The JPEG twin of a bare `/img` poster path, for example the metahub
/// `/poster/large/{id}/img` whose bare form answers WebP. A URL that already
/// names an extension has no twin. The sibling keeps the original host and
/// URL gates: it is the same request with a `.jpg` suffix.
#[must_use]
fn jpeg_sibling(url: &str) -> Option<String> {
    url.ends_with("/img").then(|| format!("{url}.jpg"))
}

/// The resolver's `artworkUnusable` rule (`metadata/src/resolver.rs`): a
/// signed, expiring, non-http(s), hostless, empty or over-budget URL can never survive
/// Discord. Restated here (no new dependency: `presence` cannot reach a shared
/// helper crate) and pinned to the other two gates by one shared-fixture test.
/// Signed Backblaze URLs used to spawn a fresh worker on every paint and
/// never fill a tile.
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

/// One bounded GET for a cover body. Shared by the primary fetch and the
/// single JPEG-sibling fallback so both honor the same caps and gates.
fn fetch_cover(cancel: &Cancel, client: &HttpClient, url: &str) -> Result<Vec<u8>, String> {
    if !artwork_url_is_public(url) {
        return Err("artwork: blocked non-public host".to_string());
    }
    let client = client
        .clone()
        .with_redirect_guard(|next| artwork_url_is_public(next));
    let response = client
        .get_with_accept(cancel, url, "image/*")
        .map_err(|e| format!("request failed: {e}"))?;
    let status = response.status();
    if !status.is_success() {
        return Err(format!("HTTP {}", status.as_u16()));
    }
    let mut body = response.into_body();
    let mut bytes = Vec::new();
    body.as_reader()
        .take(MAX_COVER_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("body read failed: {e}"))?;
    if bytes.is_empty() {
        return Err("empty body".to_string());
    }
    Ok(bytes)
}

/// URLs whose `.jpg` sibling has already been attempted. Claimed before the
/// request, so a failed fallback never spawns another worker on a later
/// paint: one attempt per key, then give up cleanly.
static SIBLING_TRIED: LazyLock<Mutex<HashSet<String>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));

/// The one allowed JPEG-sibling fetch. Good bytes land under the ORIGINAL key:
/// the card and picker ask for that key, not for the sibling path.
fn fetch_jpeg_sibling(cancel: &Cancel, client: &HttpClient, url: &str) -> Result<Vec<u8>, String> {
    {
        let mut tried = SIBLING_TRIED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !tried.insert(url.to_string()) {
            return Err("JPEG sibling already attempted".to_string());
        }
    }
    let sibling = jpeg_sibling(url).ok_or_else(|| "no JPEG sibling".to_string())?;
    let bytes = fetch_cover(cancel, client, &sibling)?;
    if !gdiplus_magic_ok(&bytes) {
        return Err("JPEG sibling is not a GDI+ image".to_string());
    }
    Ok(bytes)
}

/// One fetch worker. A primary payload whose magic GDI+ cannot handle takes a
/// single `.jpg` sibling fetch; nothing is cached until the bytes are known
/// decodable. The normal path makes no sibling request.
fn fetch_and_cache(url: &str, start_at_sibling: bool) -> Result<(), String> {
    let cancel = metadata_http::Cancel::with_deadline(FETCH_DEADLINE);
    let client = metadata_http::HttpClient::new(FETCH_TIMEOUT);
    let bytes = if start_at_sibling {
        fetch_jpeg_sibling(&cancel, &client, url)?
    } else {
        let bytes = fetch_cover(&cancel, &client, url)?;
        if cover_route(&bytes) == CoverRoute::Decode {
            bytes
        } else {
            fetch_jpeg_sibling(&cancel, &client, url)?
        }
    };
    put_cached(url, &bytes).map_err(|e| format!("cache write failed: {e}"))?;
    Ok(())
}

/// Ask the UI to repaint once fetched bytes have changed the cache.
fn signal_artwork_ready() {
    let hwnd = crate::window::ui().main_hwnd as HWND;
    if !hwnd.is_null() {
        // SAFETY: asynchronous post only; no window state is touched here.
        unsafe {
            win32::PostMessageW(hwnd, crate::window::WM_APP_ARTWORK_READY, 0, 0);
        }
    }
}

/// Start one background fetch for `url` unless it is cached, already in
/// flight, or unusable for Discord. The worker posts
/// [`crate::window::WM_APP_ARTWORK_READY`] so the visible card repaints as
/// soon as the bytes land. A failure leaves the cache absent; the preview
/// stays collapsed instead of inventing a tile.
pub fn ensure_async(url: &str) {
    if unusable_url(url) || !is_http_url(url) || is_cached(url) {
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
        if let Err(reason) = fetch_and_cache(&url, false) {
            crate::window::app_logf(&format!("artwork: fetch {url}: {reason}"));
        }
        IN_FLIGHT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&url);
        signal_artwork_ready();
    });
}

/// The decode-time fallback: a cached payload with foreign magic triggers one
/// `.jpg` sibling fetch. `#[cfg(not(test))]` keeps unit tests off the network;
/// the URL was already gated when it entered the cache, so the sibling keeps
/// the same host and budget.
#[cfg(not(test))]
fn ensure_jpeg_sibling_once(url: &str) {
    let url = url.to_string();
    std::thread::spawn(move || {
        if let Err(reason) = fetch_and_cache(&url, true) {
            crate::window::app_logf(&format!("artwork: JPEG sibling {url}: {reason}"));
        }
        signal_artwork_ready();
    });
}

/// The source and destination rects for one cover blit into `slot`: the image
/// is scaled to COVER the slot and centre-cropped, so every source fills the
/// tile edge to edge whatever its aspect ratio is -- a landscape still fills a
/// portrait slot instead of letterboxing or being stretched out of shape.
/// `src` is in image pixels, `dst` is `slot` itself. `None` on a degenerate
/// image or slot (nothing to draw).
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

/// One decoded cover. The GDI+ image lives until the frame's paint returns;
/// [`Drop`] disposes it exactly once.
pub struct Cover {
    image: *mut gp::GpBitmap,
    pub width: u32,
    pub height: u32,
}

/// Decode one cache file through GDI+. A failure leaves `path` untouched: it
/// may be a pre-existing valid entry for that key. Downloaded bytes are
/// magic-checked before `put_cached`, so a bad fetch never reaches the cache
/// and there is no freshly downloaded file to discard here.
fn decode_cache_file(path: &Path) -> Option<Cover> {
    if !crate::window::gdiplus_start() {
        return None;
    }
    let wide = utf16_z(&path.to_string_lossy());
    let mut image: *mut gp::GpBitmap = std::ptr::null_mut();
    // SAFETY: `wide` is a live null-terminated path; `image` is written only
    // by GDI+ and checked before use.
    let status = unsafe { win32::GdipCreateBitmapFromFile(wide.as_ptr(), &mut image) };
    if status != 0 || image.is_null() {
        return None;
    }
    let mut width = 0u32;
    let mut height = 0u32;
    // SAFETY: `image` is a live bitmap from the call above.
    let ok = unsafe {
        win32::GdipGetImageWidth(image as *mut gp::GpImage, &mut width) == 0
            && win32::GdipGetImageHeight(image as *mut gp::GpImage, &mut height) == 0
    };
    if !ok || width == 0 || height == 0 {
        // SAFETY: `image` is live and is released exactly once on failure.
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
    /// Load a cached cover for `url`, or `None` when the cache has no decodable
    /// image. The leading bytes decide the route: only GDI+-handled magic is
    /// ever passed to `GdipCreateBitmapFromFile`. Foreign magic (WebP) takes
    /// one `.jpg` sibling fetch and leaves the file intact. A decode failure
    /// likewise leaves the file intact, so a good cached image is never
    /// blanked. The caller owns the decoded handle for one paint.
    #[must_use]
    pub fn load(url: &str) -> Option<Self> {
        if !is_cached(url) {
            return None;
        }
        let path = cache_path(url);
        let mut file = std::fs::File::open(&path).ok()?;
        let mut header = [0u8; 12];
        let _ = file.read(&mut header);
        if cover_route(&header) == CoverRoute::SiblingJpeg {
            #[cfg(not(test))]
            ensure_jpeg_sibling_once(url);
            return None;
        }
        decode_cache_file(&path)
    }

    /// Draw the cover into `rc` through the live GDI+ context. A rounded clip
    /// keeps the tile's corner shape; the image is scaled to COVER the rect and
    /// centre-cropped (see [`cover_rects`]), so a landscape source fills a
    /// portrait tile instead of letterboxing inside it.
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
        // SAFETY: every handle is created and released within this call.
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
        // SAFETY: `image` is live and this is its only disposal.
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

    /// A signed or expiring poster cannot ride the Discord card. The resolver
    /// already refuses it; the lazy paint-time fetch must refuse it too, or
    /// every repaint starts one more doomed worker.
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

    /// One fixture list pins all three gates: resolver backfill, presence card
    /// wire, and the paint-time fetch. `presence` cannot depend on a shared
    /// helper crate without a new dependency, so agreement is proven here:
    /// `potflix-win` already depends on both `metadata` and `presence`.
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

    /// A cover must COVER its slot: the destination is the slot edge to edge    /// (no letterbox band, no stretch) and the source is a centre-biased crop
    /// that carries the slot's own aspect. The result rows and the hero cover
    /// both paint through this one geometry, so a landscape poster in a
    /// portrait tile cannot read as a different shape than its neighbours.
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
            let backdated =
                SystemTime::now() - Duration::from_secs(31 * 24 * 60 * 60);
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(&path)
                .unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(backdated))
                .unwrap();
            drop(file);
            assert!(
                !is_cached(url),
                "a file older than 30 days is a miss"
            );
            assert!(!path.exists(), "the expired file is removed");
            let path2 = put_cached(url, b"fresh again").unwrap();
            assert!(is_cached(url), "a refetched fresh file is cached");
            assert_eq!(std::fs::read(&path2).unwrap(), b"fresh again");
        });
    }

    /// Owner defect (2026-12-06): the metahub `/img` payload is WebP, which
    /// GDI+ cannot decode on this host. The magic check classifies those bytes
    /// before any decode and routes them to the JPEG sibling. The `Decode`
    /// variant is the only route that may touch `GdipCreateBitmapFromFile`.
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

    /// A failed decode must not blank a good cached image. These bytes carry
    /// JPEG magic but no valid body, so GDI+ refuses them. The old code
    /// removed the cache file; the fix keeps it. This test uses a private
    /// temp path, not the config dir, so it cannot race the ENV_SERIAL tests.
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
