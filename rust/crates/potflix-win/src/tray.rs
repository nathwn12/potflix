use core::ptr::{null, null_mut};
use std::fmt;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use app_support::debuglog::Logger;
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::Shell::NOTIFYICONDATAW;
use windows_sys::Win32::UI::WindowsAndMessaging::{HICON, MSG, WNDCLASSEXW};

use crate::win32::{
    CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DRAWITEMSTRUCT, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, GetModuleHandleW,
    ICON_RESOURCE_VERSION, MEASUREITEMSTRUCT, MENU_INFO_BACKGROUND, MENUINFO, MENUITEMINFOW,
    MFS_ENABLED, MFT_OWNERDRAW, MIIM_DATA, MIIM_FTYPE, MIIM_ID, MIIM_STATE, MIIM_STRING, MsgT,
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NotifyIconData, ODS_DISABLED,
    ODS_SELECTED, ODT_MENU, Point, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, Shell_NotifyIconW, TPM_BOTTOM_ALIGN, TPM_RETURN_CMD, TPM_RIGHT_BUTTON,
    TrackPopupMenu, TranslateMessage, WM_APP_QUIT, WM_APP_TRAY, WM_CLOSE, WM_CONTEXT_MENU,
    WM_DESTROY, WM_DRAWITEM, WM_MEASUREITEM, WM_NULL, WM_RBUTTON_UP, WndClassEx, WndProc, utf16_z,
};

pub const TRAY_CLASS_NAME: &str = "PotflixTrayWnd";

pub const TRAY_UID: u32 = 1;

pub const TRAY_TIP: &str = "Potflix";

pub const MENU_ITEM_OPEN: usize = 2;
pub const MENU_ITEM_EXIT: usize = 1;
pub const MENU_ITEM_FIX_MATCH: usize = 3;
pub const MENU_ITEM_CREDITS: usize = 4;

pub const CREDITS_TITLE: &str = "Potflix credits";

const MFS_GRAYED: u32 = 0x0003;

pub const ICON_ICO: &[u8] = include_bytes!("../../../../assets/icon.ico");

static APP_LOG: OnceLock<&'static Logger> = OnceLock::new();

pub fn set_logger(logger: &'static Logger) -> Result<(), &'static Logger> {
    APP_LOG.set(logger)
}

static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);

static TRAY_ICON: AtomicUsize = AtomicUsize::new(0);

static TRAY_ADDED: AtomicBool = AtomicBool::new(false);

#[must_use]
pub fn tray_icon_added() -> bool {
    TRAY_ADDED.load(Ordering::SeqCst)
}

pub fn taskbar_created_message() -> u32 {
    TASKBAR_CREATED_MSG.load(Ordering::SeqCst)
}

#[must_use]
pub fn is_taskbar_created_msg(msg: u32, registered: u32) -> bool {
    registered != 0 && msg == registered
}

pub fn readd_notify_icon(hwnd: HWND) -> bool {
    let stored = TRAY_ICON.load(Ordering::SeqCst) as HICON;
    let icon = if stored.is_null() {
        load_embedded_icon()
    } else {
        stored
    };
    let ok = shell_notify_icon(NIM_ADD, &make_notify_icon_data(hwnd, icon));
    TRAY_ADDED.store(ok, Ordering::SeqCst);
    log_line(&format!(
        "notify-icon add result={ok} (TaskbarCreated re-add)"
    ));
    ok
}

static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

static TRAY_MENU_OPEN: AtomicBool = AtomicBool::new(false);

pub fn request_quit() {
    QUIT_REQUESTED.store(true, Ordering::SeqCst);
    unsafe { PostQuitMessage(0) };
}

#[must_use]
pub fn quit_requested() -> bool {
    QUIT_REQUESTED.load(Ordering::SeqCst)
}

pub fn reset_quit() {
    QUIT_REQUESTED.store(false, Ordering::SeqCst);
}

#[must_use]
pub fn try_enter_tray_menu() -> bool {
    !TRAY_MENU_OPEN.swap(true, Ordering::SeqCst)
}

pub fn leave_tray_menu() {
    TRAY_MENU_OPEN.store(false, Ordering::SeqCst);
}

#[must_use]
pub fn tray_menu_is_open() -> bool {
    TRAY_MENU_OPEN.load(Ordering::SeqCst)
}

static SHOW_MAIN_WINDOW: OnceLock<fn()> = OnceLock::new();

pub fn set_show_main_window(open: fn()) -> Result<(), fn()> {
    SHOW_MAIN_WINDOW.set(open)
}

static CLEAR_ACTIVITY: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();

pub fn set_clear_activity(
    clear: Box<dyn Fn() + Send + Sync>,
) -> Result<(), Box<dyn Fn() + Send + Sync>> {
    CLEAR_ACTIVITY.set(clear)
}

fn log_line(message: &str) {
    if let Some(logger) = APP_LOG.get() {
        logger.log(message);
    }
}

#[must_use]
pub fn fix_match_tray_enabled() -> bool {
    app_support::config::live_now_playing().is_some()
        && crate::window::fix_match_dialog_hwnd().is_null()
}

fn show_main_window() {
    match SHOW_MAIN_WINDOW.get() {
        Some(open) => open(),
        None => log_line("open requested (tray menu) - main window seam not installed"),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TrayWindow {
    pub hwnd: HWND,
    pub icon: HICON,
    pub added: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayError {
    RegisterClass(u32),
    CreateWindow(u32),
}

impl fmt::Display for TrayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrayError::RegisterClass(code) => write!(f, "RegisterClassExW failed: {code}"),
            TrayError::CreateWindow(code) => write!(f, "CreateWindowExW failed: {code}"),
        }
    }
}

impl std::error::Error for TrayError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconError {
    TooShort(usize),
    FrameCount(u16),
    BadEntry {
        off: usize,
        size: usize,
        total: usize,
    },
    CreateFailed {
        off: usize,
        size: usize,
        last_error: u32,
    },
}

impl fmt::Display for IconError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IconError::TooShort(len) => write!(f, "icon bytes too short: {len}"),
            IconError::FrameCount(count) => write!(f, "ico frame count = {count}"),
            IconError::BadEntry { off, size, total } => {
                write!(f, "bad ico entry: off={off} size={size} total={total}")
            }
            IconError::CreateFailed {
                off,
                size,
                last_error,
            } => write!(
                f,
                "CreateIconFromResourceEx(off={off} size={size}) failed: {last_error}"
            ),
        }
    }
}

impl std::error::Error for IconError {}

pub fn create_tray_window() -> Result<TrayWindow, TrayError> {
    let hinstance = unsafe { GetModuleHandleW(null()) };
    let class_name = utf16_z(TRAY_CLASS_NAME);

    let proc: WndProc = wnd_proc;
    let wc = WndClassEx {
        cb_size: core::mem::size_of::<WndClassEx>() as u32,
        style: 0,
        lpfn_wnd_proc: proc as usize,
        cb_cls_extra: 0,
        cb_wnd_extra: 0,
        h_instance: hinstance as usize,
        h_icon: 0,
        h_cursor: 0,
        hbr_background: 0,
        lpsz_menu_name: null(),
        lpsz_class_name: class_name.as_ptr(),
        h_icon_sm: 0,
    };
    let atom = unsafe { RegisterClassExW(&wc as *const WndClassEx as *const WNDCLASSEXW) };
    if atom == 0 {
        return Err(TrayError::RegisterClass(unsafe { GetLastError() }));
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            null(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinstance,
            null(),
        )
    };
    if hwnd.is_null() {
        return Err(TrayError::CreateWindow(unsafe { GetLastError() }));
    }

    let icon = load_embedded_icon();
    let added = shell_notify_icon(NIM_ADD, &make_notify_icon_data(hwnd, icon));
    TRAY_ICON.store(icon as usize, Ordering::SeqCst);
    TRAY_ADDED.store(added, Ordering::SeqCst);
    let name = utf16_z("TaskbarCreated");
    let taskbar_created = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(name.as_ptr())
    };
    TASKBAR_CREATED_MSG.store(taskbar_created, Ordering::SeqCst);
    Ok(TrayWindow { hwnd, icon, added })
}

pub fn load_embedded_icon() -> HICON {
    match load_embedded_icon_diag() {
        Ok(icon) => icon,
        Err(_) => null_mut(),
    }
}

pub fn load_embedded_icon_diag() -> Result<HICON, IconError> {
    let (off, size) = parse_icon_entry(ICON_ICO)?;
    let frame = &ICON_ICO[off..off + size];
    let icon = unsafe {
        CreateIconFromResourceEx(
            frame.as_ptr(),
            size as u32,
            1,
            ICON_RESOURCE_VERSION,
            0,
            0,
            0,
        )
    };
    if icon.is_null() {
        return Err(IconError::CreateFailed {
            off,
            size,
            last_error: unsafe { GetLastError() },
        });
    }
    Ok(icon)
}

pub fn parse_icon_entry(bytes: &[u8]) -> Result<(usize, usize), IconError> {
    const ENTRY_SIZE: usize = 16;
    if bytes.len() < 6 + ENTRY_SIZE {
        return Err(IconError::TooShort(bytes.len()));
    }
    let count = u16::from_le_bytes([bytes[4], bytes[5]]);
    if count < 1 {
        return Err(IconError::FrameCount(count));
    }
    let size = u32::from_le_bytes([bytes[14], bytes[15], bytes[16], bytes[17]]) as usize;
    let off = u32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]) as usize;
    if off < 6 + ENTRY_SIZE || size == 0 || off + size > bytes.len() {
        return Err(IconError::BadEntry {
            off,
            size,
            total: bytes.len(),
        });
    }
    Ok((off, size))
}

pub fn make_notify_icon_data(hwnd: HWND, icon: HICON) -> NotifyIconData {
    let tip = utf16_z(TRAY_TIP);
    let mut sz_tip = [0u16; 128];
    sz_tip[..tip.len()].copy_from_slice(&tip);
    NotifyIconData {
        cb_size: core::mem::size_of::<NotifyIconData>() as u32,
        h_wnd: hwnd as usize,
        u_id: TRAY_UID,
        u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        u_callback_message: WM_APP_TRAY,
        h_icon: icon as usize,
        sz_tip,
        ..Default::default()
    }
}

pub fn shell_notify_icon(verb: u32, nid: &NotifyIconData) -> bool {
    unsafe { Shell_NotifyIconW(verb, nid as *const NotifyIconData as *const NOTIFYICONDATAW) != 0 }
}

pub fn tray_delete(hwnd: HWND) {
    shell_notify_icon(NIM_DELETE, &make_notify_icon_data(hwnd, null_mut()));
}

pub fn message_loop() {
    let mut msg = MsgT::default();
    loop {
        let r = unsafe { GetMessageW(&mut msg as *mut MsgT as *mut MSG, null_mut(), 0, 0) };
        if r == -1 {
            return;
        }
        if r == 0 {
            return;
        }
        unsafe {
            TranslateMessage(&msg as *const MsgT as *const MSG);
            DispatchMessageW(&msg as *const MsgT as *const MSG);
        }
    }
}

const WM_LBUTTONDBLCLK: u32 = 0x0203;

pub fn tray_mouse_message(wparam: WPARAM, lparam: LPARAM) -> u16 {
    let low = (lparam as usize & 0xFFFF) as u16;
    if is_dispatchable_tray_message(low) {
        return low;
    }
    let low = (wparam & 0xFFFF) as u16;
    if is_dispatchable_tray_message(low) {
        return low;
    }
    WM_NULL as u16
}

pub fn opens_tray_menu(m: u16) -> bool {
    m == WM_RBUTTON_UP as u16 || m == WM_CONTEXT_MENU as u16
}

#[must_use]
pub fn opens_main_window(m: u16) -> bool {
    m == WM_LBUTTONDBLCLK as u16
}

fn is_dispatchable_tray_message(m: u16) -> bool {
    opens_tray_menu(m) || opens_main_window(m)
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if is_taskbar_created_msg(msg, taskbar_created_message()) {
        readd_notify_icon(hwnd);
        return 0;
    }
    match msg {
        WM_APP_TRAY => {
            if !tray_menu_is_open() {
                let m = tray_mouse_message(wparam, lparam);
                if opens_tray_menu(m) {
                    unsafe { show_tray_menu(hwnd) };
                } else if opens_main_window(m) {
                    show_main_window();
                }
            }
            0
        }
        WM_APP_QUIT => {
            unsafe { PostQuitMessage(0) };
            0
        }
        WM_MEASUREITEM => {
            if wparam == 0 && lparam != 0 {
                let mis = unsafe { &mut *(lparam as *mut MEASUREITEMSTRUCT) };
                if mis.CtlType == ODT_MENU {
                    measure_menu_item(mis, mis.itemData, crate::window::system_dpi());
                    return 1;
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_DRAWITEM => {
            if lparam != 0 {
                let dis = lparam as *const DRAWITEMSTRUCT;
                if unsafe { (*dis).CtlType } == ODT_MENU {
                    unsafe { draw_menu_item(dis) };
                    return 1;
                }
            }
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
        WM_CLOSE => {
            unsafe { DestroyWindow(hwnd) };
            0
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

pub fn credits_text() -> &'static str {
    "Potflix is unofficial and is not affiliated with these services.\n\
     All metadata and artwork belong to their respective owners.\n\
     \n\
     Sources:\n\
     TVMaze (CC BY-SA) - https://www.tvmaze.com/\n\
     AniList - https://anilist.co/\n\
     Tenrai - https://tenrai.org/\n\
     Kitsu - https://kitsu.io/\n\
     Cinemeta - https://cinemeta.strem.io/\n\
     AnimeSchedule - https://animeschedule.net/\n\
     Bangumi - https://bgm.tv/\n\
     ANN - https://www.animenewsnetwork.com/\n\
     EpisoDate - https://www.episodate.com/"
}

fn show_credits() {
    crate::win32::message_box(null_mut(), credits_text(), CREDITS_TITLE);
}

fn dispatch_menu_selection(selection: usize, credits: impl FnOnce()) {
    match selection {
        MENU_ITEM_OPEN => show_main_window(),
        MENU_ITEM_FIX_MATCH => crate::window::open_fix_match(),
        MENU_ITEM_CREDITS => credits(),
        MENU_ITEM_EXIT => on_exit(),
        _ => {}
    }
}

pub fn tray_menu_items() -> [(&'static str, usize); 4] {
    [
        ("Open Potflix", MENU_ITEM_OPEN),
        ("Fix match\u{2026}", MENU_ITEM_FIX_MATCH),
        ("Credits", MENU_ITEM_CREDITS),
        ("Exit Potflix", MENU_ITEM_EXIT),
    ]
}

pub fn menu_item_height(dpi: i32) -> i32 {
    crate::window::scale_px(dpi, crate::window::FS_BODY + 2 * 6)
}

#[must_use]
pub fn menu_text_width(dpi: i32, label: &str) -> Option<i32> {
    use windows_sys::Win32::Foundation::SIZE;
    use windows_sys::Win32::Graphics::Gdi::{
        DeleteObject, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject,
    };
    if label.is_empty() {
        return Some(0);
    }
    unsafe {
        let hdc = GetDC(null_mut());
        if hdc.is_null() {
            return None;
        }
        let font = crate::window::create_ui_font(
            -crate::window::scale_px(dpi, crate::window::FS_BODY),
            crate::win32::FW_NORMAL,
        );
        if font.is_null() {
            ReleaseDC(null_mut(), hdc);
            return None;
        }
        let old = SelectObject(hdc, font);
        let u: Vec<u16> = label.encode_utf16().collect();
        let mut sz = SIZE { cx: 0, cy: 0 };
        let r = GetTextExtentPoint32W(hdc, u.as_ptr(), u.len() as i32, &mut sz);
        SelectObject(hdc, old);
        DeleteObject(font);
        ReleaseDC(null_mut(), hdc);
        if r == 0 { None } else { Some(sz.cx) }
    }
}

pub fn measure_menu_item(mis: &mut MEASUREITEMSTRUCT, index: usize, dpi: i32) {
    let items = tray_menu_items();
    let label = items.get(index).map_or("", |(s, _)| *s);
    let pad = crate::window::scale_px(dpi, 28);
    let w = menu_text_width(dpi, label).unwrap_or(crate::window::scale_px(dpi, 140));
    mis.itemWidth = (w + pad) as u32;
    mis.itemHeight = menu_item_height(dpi) as u32;
}

pub unsafe fn draw_menu_item(dis: *const DRAWITEMSTRUCT) {
    use windows_sys::Win32::Graphics::Gdi::{
        CreateSolidBrush, DeleteObject, DrawTextW, FillRect, SelectObject, SetBkMode, SetTextColor,
    };
    unsafe {
        let dis = &*dis;
        if dis.CtlType != ODT_MENU {
            return;
        }
        let items = tray_menu_items();
        let label = items.get(dis.itemData).map_or("", |(s, _)| *s);
        let dpi = crate::window::system_dpi();
        let selected = dis.itemState & ODS_SELECTED != 0;
        let bg = CreateSolidBrush(if selected {
            crate::window::COL_ROW_HOVER
        } else {
            crate::window::COL_CARD
        });
        FillRect(dis.hDC, &dis.rcItem, bg);
        DeleteObject(bg);
        if selected {
            let bar = windows_sys::Win32::Foundation::RECT {
                left: dis.rcItem.left,
                top: dis.rcItem.top,
                right: dis.rcItem.left + crate::window::scale_px(dpi, crate::window::SELECT_BAR_W),
                bottom: dis.rcItem.bottom,
            };
            let accent = CreateSolidBrush(crate::window::COL_ACCENT);
            FillRect(dis.hDC, &bar, accent);
            DeleteObject(accent);
        }
        let font = crate::window::create_ui_font(
            -crate::window::scale_px(dpi, crate::window::FS_BODY),
            crate::win32::FW_NORMAL,
        );
        if !font.is_null() {
            let disabled = dis.itemState & ODS_DISABLED != 0;
            SetTextColor(
                dis.hDC,
                if disabled {
                    crate::window::COL_MUTED_DIM
                } else {
                    crate::window::COL_TEXT
                },
            );
            SetBkMode(dis.hDC, crate::win32::TRANSPARENT);
            let old = SelectObject(dis.hDC, font);
            let u = utf16_z(label);
            let gutter = crate::window::scale_px(dpi, 14);
            let mut bx = windows_sys::Win32::Foundation::RECT {
                left: dis.rcItem.left + gutter,
                top: dis.rcItem.top,
                right: dis.rcItem.right - gutter,
                bottom: dis.rcItem.bottom,
            };
            DrawTextW(
                dis.hDC,
                u.as_ptr(),
                -1,
                &mut bx,
                crate::win32::DT_LEFT
                    | crate::win32::DT_SINGLE_LINE
                    | crate::win32::DT_NO_PREFIX
                    | crate::win32::DT_V_CENTER,
            );
            SelectObject(dis.hDC, old);
            DeleteObject(font);
        }
    }
}

pub unsafe fn show_tray_menu(hwnd: HWND) {
    if !try_enter_tray_menu() {
        log_line("tray menu re-entered while open; ignoring");
        return;
    }
    struct Guard;
    impl Drop for Guard {
        fn drop(&mut self) {
            leave_tray_menu();
        }
    }
    let _guard = Guard;
    let menu = unsafe { CreatePopupMenu() };
    if menu.is_null() {
        return;
    }

    let bg = unsafe { crate::win32::CreateSolidBrush(crate::window::COL_CARD) };
    unsafe {
        let mut info: MENUINFO = core::mem::zeroed();
        info.cbSize = core::mem::size_of::<MENUINFO>() as u32;
        info.fMask = MENU_INFO_BACKGROUND;
        info.hbrBack = bg;
        crate::win32::SetMenuInfo(menu, &info);

        for (i, (label, id)) in tray_menu_items().iter().enumerate() {
            let text = utf16_z(label);
            let mut item: MENUITEMINFOW = core::mem::zeroed();
            item.cbSize = core::mem::size_of::<MENUITEMINFOW>() as u32;
            item.fMask = MIIM_STRING | MIIM_ID | MIIM_FTYPE | MIIM_STATE | MIIM_DATA;
            item.fType = MFT_OWNERDRAW;
            item.fState = if *id == MENU_ITEM_FIX_MATCH && !fix_match_tray_enabled() {
                MFS_GRAYED
            } else {
                MFS_ENABLED
            };
            item.wID = *id as u32;
            item.dwTypeData = text.as_ptr() as *mut u16;
            item.cch = text.len().saturating_sub(1) as u32;
            item.dwItemData = i;
            crate::win32::InsertMenuItemW(menu, i as u32, 1, &item);
        }

        let mut cursor = Point::default();
        GetCursorPos(&mut cursor as *mut Point as *mut POINT);
        SetForegroundWindow(hwnd);
        let selection = TrackPopupMenu(
            menu,
            TPM_RIGHT_BUTTON | TPM_BOTTOM_ALIGN | TPM_RETURN_CMD,
            cursor.x,
            cursor.y,
            0,
            hwnd,
            null(),
        );
        PostMessageW(hwnd, WM_NULL, 0, 0);

        dispatch_menu_selection(selection as usize, show_credits);
        DestroyMenu(menu);
        crate::win32::DeleteObject(bg);
    }
}

pub fn clear_activity() {
    match CLEAR_ACTIVITY.get() {
        Some(clear) => clear(),
        None => log_line("cleared (exit)"),
    }
}

pub fn on_exit_steps() {
    log_line("exit requested (tray menu)");
}

pub fn on_exit() {
    on_exit_steps();
    request_quit();
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::size_of;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static TRAY_STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    static SHOW_CALLS: AtomicUsize = AtomicUsize::new(0);

    fn counting_show_main_window() {
        SHOW_CALLS.fetch_add(1, Ordering::SeqCst);
    }

    #[test]
    fn tray_mouse_message_legacy_shape() {
        let got = tray_mouse_message(TRAY_UID as usize, WM_RBUTTON_UP as isize);
        assert_eq!(got, WM_RBUTTON_UP as u16);
    }

    #[test]
    fn tray_mouse_message_v4_shape() {
        let coords: LPARAM = 0x00C80064;
        let got = tray_mouse_message(WM_CONTEXT_MENU as usize, coords);
        assert_eq!(got, WM_CONTEXT_MENU as u16);
    }

    #[test]
    fn tray_mouse_message_non_mouse_opens_no_menu() {
        let cases: [(&str, WPARAM, LPARAM); 3] = [
            ("hover", 1, 0x0200),
            ("zero", 0, 0),
            ("coords-only", 0, 0x00C80064),
        ];
        for (name, wparam, lparam) in cases {
            let got = tray_mouse_message(wparam, lparam);
            assert!(
                !opens_tray_menu(got),
                "{name}: tray_mouse_message({wparam:#x}, {lparam:#x}) = {got:#06x} opens a menu, want none"
            );
        }
    }

    #[test]
    fn left_double_click_is_extracted_but_single_clicks_are_not() {
        const WM_LBUTTONDOWN: u16 = 0x0201;
        const WM_LBUTTONUP: u16 = 0x0202;
        const WM_LBUTTONDBLCLK: u16 = 0x0203;

        let double = tray_mouse_message(TRAY_UID as WPARAM, WM_LBUTTONDBLCLK as LPARAM);
        assert_eq!(double, WM_LBUTTONDBLCLK, "double-click must be extracted");
        assert!(!opens_tray_menu(double), "a double-click opens no popup");
        assert!(
            opens_main_window(double),
            "a double-click opens the main window"
        );

        for (name, m) in [("down", WM_LBUTTONDOWN), ("up", WM_LBUTTONUP)] {
            let got = tray_mouse_message(TRAY_UID as WPARAM, m as LPARAM);
            assert_eq!(got, WM_NULL as u16, "{name} must be ignored");
            assert!(!opens_main_window(got), "{name} must not open the window");
        }
    }

    #[test]
    fn left_double_click_dispatches_one_show_and_no_menu() {
        const WM_LBUTTONDOWN: LPARAM = 0x0201;
        const WM_LBUTTONUP: LPARAM = 0x0202;
        const WM_LBUTTONDBLCLK: LPARAM = 0x0203;

        let _state = TRAY_STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        leave_tray_menu();
        SHOW_CALLS.store(0, Ordering::SeqCst);
        assert!(
            set_show_main_window(counting_show_main_window).is_ok(),
            "one test owns the show seam"
        );

        unsafe {
            wnd_proc(
                null_mut(),
                WM_APP_TRAY,
                TRAY_UID as WPARAM,
                WM_LBUTTONDBLCLK,
            );
            assert_eq!(
                SHOW_CALLS.load(Ordering::SeqCst),
                1,
                "one double-click must show once"
            );
            assert!(!tray_menu_is_open(), "double-click must not open the popup");

            wnd_proc(null_mut(), WM_APP_TRAY, TRAY_UID as WPARAM, WM_LBUTTONDOWN);
            wnd_proc(null_mut(), WM_APP_TRAY, TRAY_UID as WPARAM, WM_LBUTTONUP);
            assert_eq!(
                SHOW_CALLS.load(Ordering::SeqCst),
                1,
                "single clicks must do nothing"
            );
            assert!(
                !tray_menu_is_open(),
                "single clicks must not open the popup"
            );
        }
    }

    #[test]
    fn taskbar_created_dispatch_is_the_registered_id() {
        assert!(is_taskbar_created_msg(0xC000, 0xC000));
        assert!(!is_taskbar_created_msg(0xC001, 0xC000));
        assert!(!is_taskbar_created_msg(0xC000, 0));
        assert!(!is_taskbar_created_msg(0x8001, 0xC000));
    }

    #[test]
    fn taskbar_created_registers() {
        let name: Vec<u16> = "TaskbarCreated"
            .encode_utf16()
            .chain(core::iter::once(0))
            .collect();
        let id = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(name.as_ptr())
        };
        assert!(id >= 0xC000, "TaskbarCreated id = {id:#x}");
    }

    #[test]
    fn notify_icon_data_cb_size_is_the_compiled_size() {
        let nid = make_notify_icon_data(null_mut(), null_mut());
        assert_eq!(nid.cb_size, 976);
        assert_eq!(nid.cb_size as usize, size_of::<NotifyIconData>());
        assert_eq!(size_of::<NotifyIconData>(), size_of::<NOTIFYICONDATAW>());
    }

    #[test]
    fn notify_icon_data_carries_the_go_add_payload() {
        let nid = make_notify_icon_data(1usize as HWND, 2usize as HICON);
        assert_eq!(nid.u_id, TRAY_UID);
        assert_eq!(nid.u_flags, NIF_MESSAGE | NIF_ICON | NIF_TIP);
        assert_eq!(nid.u_callback_message, 0x8001);
        assert_eq!(nid.h_wnd, 1);
        assert_eq!(nid.h_icon, 2);
        assert_eq!(
            String::from_utf16(&nid.sz_tip[..TRAY_TIP.len()]).unwrap(),
            TRAY_TIP
        );
        assert_eq!(nid.sz_tip[TRAY_TIP.len()], 0);
    }

    #[test]
    fn embedded_icon_is_the_repo_icon() {
        assert!(
            ICON_ICO.len() >= 6 + 16,
            "embedded icon too short: {} bytes",
            ICON_ICO.len()
        );
        assert_eq!(ICON_ICO[0], 0, "ICONDIR reserved must be 0");
        assert_eq!(ICON_ICO[1], 0, "ICONDIR reserved must be 0");
        let icon_type = u16::from_le_bytes([ICON_ICO[2], ICON_ICO[3]]);
        assert_eq!(icon_type, 1, "ICONDIR type must be 1 (ICO)");
        let count = u16::from_le_bytes([ICON_ICO[4], ICON_ICO[5]]);
        assert!(
            count >= 1,
            "ICONDIR must hold at least one frame, got {count}"
        );
        let (off, size) = parse_icon_entry(ICON_ICO).expect("the embedded icon parses");
        assert!(
            off + size <= ICON_ICO.len(),
            "first entry escapes: off {off} + size {size} > len {}",
            ICON_ICO.len()
        );
    }

    #[test]
    fn icon_entry_traps_are_checked() {
        assert_eq!(parse_icon_entry(&[]), Err(IconError::TooShort(0)));
        assert_eq!(parse_icon_entry(&[0u8; 21]), Err(IconError::TooShort(21)));

        let no_frames = [0u8; 22];
        assert_eq!(parse_icon_entry(&no_frames), Err(IconError::FrameCount(0)));

        let mut before_directory = [0u8; 22];
        before_directory[4] = 1;
        before_directory[14] = 4;
        before_directory[18] = 6;
        assert_eq!(
            parse_icon_entry(&before_directory),
            Err(IconError::BadEntry {
                off: 6,
                size: 4,
                total: 22
            })
        );

        let mut zero_size = [0u8; 22];
        zero_size[4] = 1;
        zero_size[18] = 22;
        assert_eq!(
            parse_icon_entry(&zero_size),
            Err(IconError::BadEntry {
                off: 22,
                size: 0,
                total: 22
            })
        );

        let mut past_end = [0u8; 22];
        past_end[4] = 1;
        past_end[14] = 8;
        past_end[18] = 20;
        assert_eq!(
            parse_icon_entry(&past_end),
            Err(IconError::BadEntry {
                off: 20,
                size: 8,
                total: 22
            })
        );
    }

    #[test]
    fn menu_shape_matches_go() {
        assert_eq!(TRAY_CLASS_NAME, "PotflixTrayWnd");
        assert_eq!(MENU_ITEM_OPEN, 2);
        assert_eq!(MENU_ITEM_EXIT, 1);
        assert_eq!(MENU_ITEM_FIX_MATCH, 3);
        assert_eq!(MENU_ITEM_CREDITS, 4);
        assert_eq!(crate::win32::MF_STRING, 0);
        assert_eq!(TPM_RIGHT_BUTTON | TPM_BOTTOM_ALIGN | TPM_RETURN_CMD, 0x0122);
        assert_eq!(WM_APP_TRAY, 0x8001);
        assert_eq!(WM_APP_QUIT, 0x8002);
        assert_eq!(ICON_RESOURCE_VERSION, 0x0003_0000);
        assert_eq!(NIM_ADD, 0);
        assert_eq!(NIM_DELETE, 2);
    }

    #[test]
    fn menu_model_matches_go() {
        let items = tray_menu_items();
        assert_eq!(items.len(), 4);
        assert_eq!(items[0], ("Open Potflix", MENU_ITEM_OPEN));
        assert_eq!(items[1], ("Fix match\u{2026}", MENU_ITEM_FIX_MATCH));
        assert_eq!(items[2], ("Credits", MENU_ITEM_CREDITS));
        assert_eq!(items[3], ("Exit Potflix", MENU_ITEM_EXIT));
        assert_eq!(MENU_ITEM_OPEN, 2);
        assert_eq!(MENU_ITEM_FIX_MATCH, 3);
        assert_eq!(MENU_ITEM_CREDITS, 4);
        assert_eq!(MENU_ITEM_EXIT, 1);
    }

    #[test]
    fn credits_text_names_every_source() {
        let text = credits_text();
        for phrase in [
            "unofficial",
            "All metadata and artwork belong to their respective owners",
            "TVMaze (CC BY-SA) - https://www.tvmaze.com/",
            "AniList - https://anilist.co/",
            "Tenrai - https://tenrai.org/",
            "Kitsu - https://kitsu.io/",
            "Cinemeta - https://cinemeta.strem.io/",
            "AnimeSchedule - https://animeschedule.net/",
            "Bangumi - https://bgm.tv/",
            "ANN - https://www.animenewsnetwork.com/",
            "EpisoDate - https://www.episodate.com/",
        ] {
            assert!(text.contains(phrase), "credits lack {phrase:?}: {text:?}");
        }
        assert_eq!(CREDITS_TITLE, "Potflix credits");
    }

    #[test]
    fn credits_menu_item_routes_without_panicking() {
        let handler: fn() = show_credits;
        let _ = handler;
        let mut shown = 0;
        dispatch_menu_selection(MENU_ITEM_CREDITS, || shown += 1);
        assert_eq!(shown, 1, "Credits selection must reach its handler");
        dispatch_menu_selection(0xFFFF, || shown += 1);
        assert_eq!(shown, 1, "an unknown id must reach no handler");
    }

    #[test]
    fn fix_match_row_tracks_now_playing() {
        use app_support::config::{NowPlaying, set_live_now_playing};
        set_live_now_playing(Some(NowPlaying {
            raw_title: "Dune.Part.Two.2024.1080p.mkv - PotPlayer".to_string(),
            path: format!("{}:{}", 'C', r"\Media\Dune.Part.Two.2024.1080p.mkv"),
        }));
        assert!(fix_match_tray_enabled());
        set_live_now_playing(None);
        assert!(!fix_match_tray_enabled());
    }

    #[test]
    fn menu_measure_sizes_items() {
        for dpi in [96, 144] {
            for (i, (label, _)) in tray_menu_items().iter().enumerate() {
                let mut mis: MEASUREITEMSTRUCT = unsafe { core::mem::zeroed() };
                mis.CtlType = ODT_MENU;
                measure_menu_item(&mut mis, i, dpi);
                println!(
                    "menu item {i} ({label}) at {dpi}dpi: {}x{}",
                    mis.itemWidth, mis.itemHeight
                );
                assert!(mis.itemWidth > 0, "item {i} width at {dpi}dpi");
                assert!(mis.itemHeight > 0, "item {i} height at {dpi}dpi");
            }
            let mut mis: MEASUREITEMSTRUCT = unsafe { core::mem::zeroed() };
            measure_menu_item(&mut mis, 99, dpi);
            assert!(mis.itemWidth > 0 && mis.itemHeight > 0);
        }
    }

    #[test]
    fn exit_requests_quit_and_returns() {
        reset_quit();
        assert!(!quit_requested(), "quit flag starts clear");
        on_exit();
        assert!(quit_requested(), "Exit must request quit");
        reset_quit();
        assert!(!quit_requested(), "quit flag resets");
    }

    #[test]
    fn tray_menu_reentry_guard_refuses_nested_open() {
        let _state = TRAY_STATE_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        leave_tray_menu();
        assert!(try_enter_tray_menu(), "first entry must succeed");
        assert!(tray_menu_is_open(), "menu reads open inside the guard");
        assert!(
            !try_enter_tray_menu(),
            "nested entry must be refused while open"
        );
        leave_tray_menu();
        assert!(!tray_menu_is_open(), "menu reads closed after leave");
        assert!(try_enter_tray_menu(), "entry must succeed after leave");
        leave_tray_menu();
    }

    #[test]
    fn installed_clear_fires_when_driven_directly() {
        let hits = Arc::new(AtomicUsize::new(0));
        let h = Arc::clone(&hits);
        assert!(
            set_clear_activity(Box::new(move || {
                h.fetch_add(1, Ordering::SeqCst);
            }))
            .is_ok(),
            "the clear seam installs once"
        );
        clear_activity();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "direct drive did not fire the installed clear"
        );
    }
}
