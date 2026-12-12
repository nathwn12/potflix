#![allow(clippy::not_unsafe_ptr_arg_deref)]

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Graphics::Gdi;
use windows_sys::Win32::UI::WindowsAndMessaging::HICON;

use crate::win32;

#[must_use]
pub const fn rgb(r: u32, g: u32, b: u32) -> u32 {
    r | (g << 8) | (b << 16)
}

pub const RED: u32 = rgb(0xE5, 0x09, 0x14);
pub const DARK: u32 = rgb(0x8E, 0x06, 0x0C);
pub const BLACK: u32 = rgb(0x0B, 0x0B, 0x0B);
pub const WHITE: u32 = rgb(0xFF, 0xFF, 0xFF);

pub const CARD: u32 = rgb(0x23, 0x24, 0x28);
pub const CARD_HDR: u32 = rgb(0xF2, 0xF3, 0xF5);
pub const CARD_DET: u32 = rgb(0xDB, 0xDE, 0xE1);
pub const CARD_MUT: u32 = rgb(0xB5, 0xBA, 0xC1);

pub const CHROME: u32 = rgb(0x1A, 0x1B, 0x1E);

pub const CARD_HOVER: u32 = rgb(0x2E, 0x31, 0x38);

pub const TRACK: u32 = rgb(0x5F, 0x63, 0x6D);

pub const EDGE: u32 = rgb(0x6E, 0x72, 0x7C);

pub const EDGE_CONTROL: u32 = rgb(0x75, 0x79, 0x83);

pub const DANGER_TEXT: u32 = rgb(0xF2, 0x62, 0x6A);

pub const DISABLED_TEXT: u32 = rgb(0x8A, 0x8F, 0x98);

pub const RED_HOVER: u32 = rgb(0xF6, 0x12, 0x1D);

pub const BG_V2: u32 = rgb(0x0F, 0x10, 0x12);
pub const CARD_V2: u32 = rgb(0x2B, 0x2D, 0x33);
pub const ROW_HOVER_V2: u32 = rgb(0x33, 0x36, 0x3D);
pub const HAIRLINE_V2: u32 = rgb(0x3A, 0x3D, 0x44);
pub const STRONG_V2: u32 = rgb(0x56, 0x5A, 0x63);
pub const MUTED_V2: u32 = rgb(0xA7, 0xAB, 0xB4);
pub const DIM_V2: u32 = rgb(0x8A, 0x8F, 0x99);
pub const ACCENT_V2: u32 = rgb(0xE5, 0x34, 0x3F);
pub const ACCENT_HOV_V2: u32 = rgb(0xF0, 0x4B, 0x55);

pub const SQUIRCLE_NUM: i32 = 112;
pub const SQUIRCLE_DEN: i32 = 512;

#[must_use]
pub const fn squircle(side: i32) -> i32 {
    (side * SQUIRCLE_NUM + SQUIRCLE_DEN / 2) / SQUIRCLE_DEN
}

pub const GEAR_TEETH: i32 = 8;

#[must_use]
pub fn gear_vertices(side: i32) -> Vec<(i32, i32)> {
    let side = side.max(4);
    let c = side as f64 / 2.0;
    let outer = c - 1.0;
    let inner = outer * 0.70;
    let step = std::f64::consts::TAU / GEAR_TEETH as f64;
    let mut out = Vec::with_capacity((GEAR_TEETH * 4) as usize);
    for tooth in 0..GEAR_TEETH {
        let a = tooth as f64 * step;
        for (frac, r) in [(-0.32, inner), (-0.16, outer), (0.16, outer), (0.32, inner)] {
            let t = a + frac * step;
            out.push((
                (c + t.cos() * r).round() as i32,
                (c + t.sin() * r).round() as i32,
            ));
        }
    }
    out
}

#[must_use]
pub fn gear_hole_diameter(side: i32) -> i32 {
    (side / 3).max(2)
}

#[must_use]
pub fn dark_is_red_scaled() -> bool {
    let scale = |c: u32| (c * 62 + 50) / 100;
    rgb(scale(0xE5), scale(0x09), scale(0x14)) == DARK
}

pub const FS_WORDMARK: i32 = 20;
pub const FS_LABEL: i32 = 10;
pub const FS_TITLE: i32 = 17;
pub const FS_BODY: i32 = 13;
pub const FS_CONTROL: i32 = 13;
pub const FS_HINT: i32 = 11;
pub const FS_BADGE: i32 = 11;

pub const TRACK_WORDMARK: f32 = 0.08;
pub const TRACK_LABEL: f32 = 0.14;

/// the licence ships beside the TTF in `design\fonts\`.
pub const DISPLAY_TTF: &[u8] = include_bytes!("../../../../design/fonts/ArchivoBlack-Regular.ttf");
/// Inter Variable -- the UI face (`INTER` in `make_logo.py`). OFL, licence
pub const UI_TTF: &[u8] = include_bytes!("../../../../design/fonts/Inter-Variable.ttf");

pub const DISPLAY_FAMILY: &str = "Archivo Black";
pub const UI_FAMILY: &str = "Inter";

pub const DISPLAY_WEIGHT: i32 = win32::FW_BLACK;
pub const UI_WEIGHT: i32 = win32::FW_NORMAL;

#[must_use]
pub fn install_fonts() -> Option<u32> {
    static INSTALLED: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| {
        let mut total = 0u32;
        for face in [DISPLAY_TTF, UI_TTF] {
            let mut count = 0u32;
            let handle = unsafe {
                win32::AddFontMemResourceEx(
                    face.as_ptr().cast(),
                    face.len() as u32,
                    std::ptr::null(),
                    std::ptr::from_mut(&mut count),
                )
            };
            if handle.is_null() {
                return None;
            }
            total += count.max(1);
        }
        Some(total)
    })
}

#[must_use]
pub fn fonts_installed() -> bool {
    install_fonts().is_some()
}

#[must_use]
pub fn font(height_px: i32, weight: i32, display: bool) -> Gdi::HFONT {
    let _ = install_fonts();
    let face = win32::utf16_z(if display { DISPLAY_FAMILY } else { UI_FAMILY });
    unsafe {
        win32::CreateFontW(
            -height_px.abs(),
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            win32::DEFAULT_CHARSET,
            win32::OUT_TT_PRECIS,
            win32::CLIP_DEFAULT_PRECIS,
            win32::CLEARTYPE_QUALITY,
            0,
            face.as_ptr(),
        )
    }
}

#[must_use]
pub fn display(size: i32) -> Gdi::HFONT {
    font(size, DISPLAY_WEIGHT, true)
}

#[must_use]
pub fn ui(size: i32, weight: i32) -> Gdi::HFONT {
    font(size, weight, false)
}

#[must_use]
pub fn face_of(hdc: Gdi::HDC, hfont: Gdi::HFONT) -> String {
    unsafe {
        let old = Gdi::SelectObject(hdc, hfont);
        let mut buf = [0u16; 64];
        let n = win32::GetTextFaceW(hdc, buf.len() as i32, buf.as_mut_ptr());
        Gdi::SelectObject(hdc, old);
        if n <= 0 {
            return String::new();
        }
        let end = (n as usize - 1).min(buf.len());
        String::from_utf16_lossy(&buf[..end])
    }
}

#[must_use]
pub fn luminance(color: u32) -> f64 {
    let channel = |shift: u32| {
        let c = ((color >> shift) & 0xFF) as f64 / 255.0;
        if c <= 0.039_28 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(0) + 0.7152 * channel(8) + 0.0722 * channel(16)
}

#[must_use]
pub fn contrast(a: u32, b: u32) -> f64 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

#[must_use]
pub fn create_mark_icon(cx: i32, cy: i32) -> HICON {
    let Ok((off, size)) = crate::tray::parse_icon_entry(crate::tray::ICON_ICO) else {
        return std::ptr::null_mut();
    };
    let frame = &crate::tray::ICON_ICO[off..off + size];
    unsafe {
        win32::CreateIconFromResourceEx(
            frame.as_ptr(),
            size as u32,
            1,
            win32::ICON_RESOURCE_VERSION,
            cx,
            cy,
            win32::LR_DEFAULTCOLOR,
        )
    }
}

#[must_use]
pub fn window_icons() -> (HICON, HICON) {
    (mark_icon(), mark_icon_small())
}

#[must_use]
pub fn mark_icon() -> HICON {
    static BIG: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BIG.get_or_init(|| create_mark_icon(0, 0) as usize) as HICON
}

#[must_use]
pub fn mark_icon_small() -> HICON {
    static SMALL: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *SMALL.get_or_init(|| {
        let sm = unsafe { win32::GetSystemMetrics(win32::SM_CXSMICON) }.max(16);
        let h = create_mark_icon(sm, sm);
        if h.is_null() {
            mark_icon() as usize
        } else {
            h as usize
        }
    }) as HICON
}

pub fn apply_window_icon(hwnd: HWND) -> HICON {
    let big = mark_icon();
    if big.is_null() {
        return std::ptr::null_mut();
    }
    let small = mark_icon_small();
    unsafe {
        win32::SetClassLongPtrW(hwnd, win32::GCLP_HICON, big as isize);
        win32::SetClassLongPtrW(hwnd, win32::GCLP_HICONSM, small as isize);
        win32::SendMessageW(
            hwnd,
            win32::WM_SET_ICON,
            win32::ICON_BIG as usize,
            big as isize,
        );
        win32::SendMessageW(
            hwnd,
            win32::WM_SET_ICON,
            win32::ICON_SMALL as usize,
            small as isize,
        );
        win32::GetClassLongPtrW(hwnd, win32::GCLP_HICON) as HICON
    }
}

#[must_use]
pub fn class_icon(hwnd: HWND) -> HICON {
    unsafe { win32::GetClassLongPtrW(hwnd, win32::GCLP_HICON) as HICON }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn squircle_is_the_house_fraction() {
        assert_eq!(squircle(512), 112);
        assert_eq!(squircle(1024), 224);
        assert_eq!(squircle(36), 8);
        assert_eq!(squircle(64), 14);
        assert_eq!(squircle(32), 7);
        assert_eq!(squircle(18), 4);
    }

    #[test]
    fn gear_vertices_are_an_eight_tooth_ring() {
        let side = 24;
        let pts = gear_vertices(side);
        assert_eq!(pts.len(), 32);
        assert!(
            pts.iter()
                .all(|(x, y)| *x >= 0 && *x <= side && *y >= 0 && *y <= side)
        );
        let c = side as f64 / 2.0;
        let (first, second) = (pts[0], pts[1]);
        let d = |p: (i32, i32)| ((p.0 as f64 - c).powi(2) + (p.1 as f64 - c).powi(2)).sqrt();
        assert!(d(second) > d(first), "tooth tip must sit outside its root");
        assert!(gear_hole_diameter(side) < side / 2);
        assert_eq!(
            gear_vertices(0),
            gear_vertices(4),
            "degenerate side is clamped"
        );
    }

    #[test]
    fn dark_is_red_scaled_exactly() {
        assert!(dark_is_red_scaled(), "DARK is not round(RED*0.62)");
        assert_eq!(DARK, rgb(0x8E, 0x06, 0x0C));
    }

    #[test]
    fn palette_matches_make_logo() {
        assert_eq!(RED, rgb(0xE5, 0x09, 0x14));
        assert_eq!(BLACK, rgb(0x0B, 0x0B, 0x0B));
        assert_eq!(WHITE, rgb(0xFF, 0xFF, 0xFF));
        assert_eq!(CARD, rgb(0x23, 0x24, 0x28));
        assert_eq!(CARD_HDR, rgb(0xF2, 0xF3, 0xF5));
        assert_eq!(CARD_DET, rgb(0xDB, 0xDE, 0xE1));
        assert_eq!(CARD_MUT, rgb(0xB5, 0xBA, 0xC1));
    }

    #[test]
    fn luminance_orders_the_palette() {
        assert!(luminance(BLACK) < luminance(CARD));
        assert!(luminance(CARD) < luminance(CARD_MUT));
        assert!(luminance(CARD_MUT) < luminance(WHITE));
        assert!((contrast(WHITE, BLACK) - contrast(BLACK, WHITE)).abs() < 1e-9);
        assert!((contrast(WHITE, WHITE) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn brand_contrast_gate() {
        for (name, fg, bg) in [
            ("CARD_HDR on BLACK", CARD_HDR, BLACK),
            ("CARD_HDR on CHROME", CARD_HDR, CHROME),
            ("CARD_HDR on CARD", CARD_HDR, CARD),
            ("CARD_DET on CARD", CARD_DET, CARD),
            ("CARD_MUT on BLACK", CARD_MUT, BLACK),
            ("CARD_MUT on CHROME", CARD_MUT, CHROME),
            ("CARD_MUT on CARD", CARD_MUT, CARD),
            ("CARD_HDR on CARD_HOVER", CARD_HDR, CARD_HOVER),
            ("WHITE on RED", WHITE, RED),
            ("DANGER_TEXT on CARD", DANGER_TEXT, CARD),
            ("DANGER_TEXT on BLACK", DANGER_TEXT, BLACK),
            ("DANGER_TEXT on CHROME", DANGER_TEXT, CHROME),
            ("WHITE on DARK", WHITE, DARK),
            ("CARD_MUT on CHROME", CARD_MUT, CHROME),
        ] {
            let r = contrast(fg, bg);
            println!("CONTRAST body {name} = {r:.2}:1");
            assert!(r >= 4.5, "body {name} = {r:.2}:1 < 4.5:1");
        }
        for (name, fg, bg) in [
            ("RED on BLACK", RED, BLACK),
            ("RED on CHROME", RED, CHROME),
            ("RED on CARD", RED, CARD),
            ("EDGE on BLACK", EDGE, BLACK),
            ("EDGE on CHROME", EDGE, CHROME),
            ("EDGE on CARD", EDGE, CARD),
            ("TRACK on BLACK", TRACK, BLACK),
        ] {
            let r = contrast(fg, bg);
            println!("CONTRAST nontext {name} = {r:.2}:1");
            assert!(r >= 3.0, "non-text {name} = {r:.2}:1 < 3:1");
        }
    }

    /// The embedded faces are the identity pass's own TTFs, and the OFL licences
    #[test]
    fn embedded_faces_are_the_design_fonts() {
        assert_eq!(&DISPLAY_TTF[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert_eq!(&UI_TTF[..4], &[0x00, 0x01, 0x00, 0x00]);
        assert!(DISPLAY_TTF.len() > 80_000, "Archivo Black looks truncated");
        assert!(UI_TTF.len() > 500_000, "Inter Variable looks truncated");
        for name in ["archivoblack-OFL.txt", "inter-OFL.txt"] {
            let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../design/fonts")
                .join(name);
            assert!(path.is_file(), "missing licence {name}");
        }
    }

    #[test]
    fn embedded_faces_install() {
        let n = install_fonts().expect("AddFontMemResourceEx failed for an embedded face");
        assert!(n >= 2, "expected two faces, got {n}");
        assert!(fonts_installed());
    }

    #[test]
    fn mark_icon_loads_at_both_slot_sizes() {
        let (off, size) = crate::tray::parse_icon_entry(crate::tray::ICON_ICO).unwrap();
        assert!(
            off + size <= crate::tray::ICON_ICO.len(),
            "icon entry escapes: off {off} + size {size} > len {}",
            crate::tray::ICON_ICO.len()
        );
        let big = create_mark_icon(0, 0);
        assert!(!big.is_null(), "256px mark icon failed to load");
        let small = create_mark_icon(16, 16);
        assert!(!small.is_null(), "16px mark icon failed to load");
        unsafe {
            win32::DestroyIcon(big);
            win32::DestroyIcon(small);
        }
    }
}
