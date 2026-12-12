use core::mem::size_of;

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
pub use windows_sys::Win32::Graphics::Gdi;

pub use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SetForegroundWindow, TrackPopupMenu, TranslateMessage,
};

use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};
pub use windows_sys::Win32::Storage::FileSystem::CreateFileW;
pub use windows_sys::Win32::System::Console::{AttachConsole, GetStdHandle};
pub use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

pub use windows_sys::Win32::UI::Shell::{
    SHBrowseForFolderW, SHGetPathFromIDListW, Shell_NotifyIconW,
};

pub use windows_sys::Win32::Graphics::Gdi::{BeginPaint, DrawTextW, EndPaint, UpdateWindow};
pub use windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
pub use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetDlgItem, LoadCursorW, MessageBoxW, SendMessageW, SetWindowTextW, ShowWindow,
};

pub use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateFontW, CreateSolidBrush, DeleteDC, DeleteObject, RoundRect,
    SelectObject, SetBkMode, SetTextColor,
};
pub use windows_sys::Win32::System::Com::CoTaskMemFree;
pub use windows_sys::Win32::System::Ole::OleInitialize;

pub use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreatePen, FillRect, GetStockObject, InvalidateRect,
};
type DpiAwarenessContext = *mut core::ffi::c_void;
type GetDpiForWindowFn = unsafe extern "system" fn(HWND) -> u32;
type GetDpiForSystemFn = unsafe extern "system" fn() -> u32;
type GetThreadDpiAwarenessContextFn = unsafe extern "system" fn() -> DpiAwarenessContext;
type GetAwarenessFromDpiAwarenessContextFn = unsafe extern "system" fn(DpiAwarenessContext) -> i32;

static USER32_MODULE: AtomicUsize = AtomicUsize::new(0);
static GET_DPI_FOR_WINDOW: OnceLock<Option<GetDpiForWindowFn>> = OnceLock::new();
static GET_DPI_FOR_SYSTEM: OnceLock<Option<GetDpiForSystemFn>> = OnceLock::new();
static GET_THREAD_DPI_AWARENESS_CONTEXT: OnceLock<Option<GetThreadDpiAwarenessContextFn>> =
    OnceLock::new();
static GET_AWARENESS_FROM_DPI_AWARENESS_CONTEXT: OnceLock<
    Option<GetAwarenessFromDpiAwarenessContextFn>,
> = OnceLock::new();

fn user32_module() -> usize {
    let cached = USER32_MODULE.load(Ordering::Acquire);
    if cached != 0 {
        return cached;
    }
    let name = utf16_z("user32.dll");
    let module = unsafe {
        let mut module = GetModuleHandleW(name.as_ptr());
        if module.is_null() {
            module = LoadLibraryW(name.as_ptr());
        }
        module as usize
    };
    if module != 0 {
        USER32_MODULE.store(module, Ordering::Release);
    }
    module
}

fn resolve_dpi_proc<F>(proc_name: &[u8]) -> Option<F> {
    let module = user32_module();
    if module == 0 {
        return None;
    }
    unsafe {
        let raw = GetProcAddress(module as *mut core::ffi::c_void, proc_name.as_ptr())?;
        let addr = raw as *const () as usize;
        if addr == 0 {
            return None;
        }
        Some(core::mem::transmute_copy(&addr))
    }
}

fn get_dpi_for_window_proc() -> Option<GetDpiForWindowFn> {
    if user32_module() == 0 {
        return None;
    }
    *GET_DPI_FOR_WINDOW.get_or_init(|| resolve_dpi_proc(b"GetDpiForWindow\x00"))
}

fn get_dpi_for_system_proc() -> Option<GetDpiForSystemFn> {
    if user32_module() == 0 {
        return None;
    }
    *GET_DPI_FOR_SYSTEM.get_or_init(|| resolve_dpi_proc(b"GetDpiForSystem\x00"))
}

fn get_thread_dpi_awareness_context_proc() -> Option<GetThreadDpiAwarenessContextFn> {
    if user32_module() == 0 {
        return None;
    }
    *GET_THREAD_DPI_AWARENESS_CONTEXT
        .get_or_init(|| resolve_dpi_proc(b"GetThreadDpiAwarenessContext\x00"))
}

fn get_awareness_from_dpi_awareness_context_proc() -> Option<GetAwarenessFromDpiAwarenessContextFn>
{
    if user32_module() == 0 {
        return None;
    }
    *GET_AWARENESS_FROM_DPI_AWARENESS_CONTEXT
        .get_or_init(|| resolve_dpi_proc(b"GetAwarenessFromDpiAwarenessContext\x00"))
}

#[allow(non_snake_case)]
pub unsafe fn GetDpiForWindow(hwnd: HWND) -> u32 {
    match get_dpi_for_window_proc() {
        Some(proc_) => unsafe { proc_(hwnd) },
        None => 0,
    }
}

#[allow(non_snake_case)]
pub unsafe fn GetDpiForSystem() -> u32 {
    match get_dpi_for_system_proc() {
        Some(proc_) => unsafe { proc_() },
        None => 0,
    }
}

#[allow(non_snake_case)]
pub unsafe fn GetThreadDpiAwarenessContext() -> DpiAwarenessContext {
    match get_thread_dpi_awareness_context_proc() {
        Some(proc_) => unsafe { proc_() },
        None => core::ptr::null_mut(),
    }
}

#[allow(non_snake_case)]
pub unsafe fn GetAwarenessFromDpiAwarenessContext(value: DpiAwarenessContext) -> i32 {
    match get_awareness_from_dpi_awareness_context_proc() {
        Some(proc_) => unsafe { proc_(value) },
        None => -1,
    }
}
pub use windows_sys::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent;
pub use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, DrawIconEx, GetSystemMetrics, GetWindowRect, MoveWindow, SetCursor,
    SetWindowPos,
};

pub const SWP_NOSIZE: u32 = 0x0001;
pub const SWP_NOMOVE: u32 = 0x0002;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;

pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

pub const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;

#[must_use]
pub fn dpi_awareness() -> i32 {
    let Some(get_context) = get_thread_dpi_awareness_context_proc() else {
        return -1;
    };
    let Some(get_awareness) = get_awareness_from_dpi_awareness_context_proc() else {
        return -1;
    };
    unsafe {
        let ctx = get_context();
        if ctx.is_null() {
            return -1;
        }
        get_awareness(ctx)
    }
}

pub use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmSetWindowAttribute,
};

fn dwm_set(hwnd: HWND, attr: i32, value: u32) {
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            attr as u32,
            std::ptr::from_ref(&value).cast(),
            size_of::<u32>() as u32,
        );
    }
}

pub fn apply_dark_caption(hwnd: HWND, caption: u32, text: u32) {
    dwm_set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, 1);
    dwm_set(hwnd, DWMWA_CAPTION_COLOR, caption);
    dwm_set(hwnd, DWMWA_TEXT_COLOR, text);
    dwm_set(hwnd, DWMWA_BORDER_COLOR, caption);
}

pub use windows_sys::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT};
pub use windows_sys::Win32::UI::WindowsAndMessaging::{MENUINFO, SetMenuInfo};

pub use windows_sys::Win32::UI::WindowsAndMessaging::{InsertMenuItemW, MENUITEMINFOW};

pub const MIIM_STATE: u32 = 0x0001;
pub const MIIM_ID: u32 = 0x0002;
pub const MIIM_STRING: u32 = 0x0040;
pub const MIIM_FTYPE: u32 = 0x0100;
pub const MIIM_DATA: u32 = 0x0020;
pub const MFT_STRING: u32 = 0x0000;
pub const MFT_OWNERDRAW: u32 = 0x0100;
pub const MFS_ENABLED: u32 = 0x0000;

pub const MB_OK: u32 = 0x0000_0000;
pub const MB_ICONINFORMATION: u32 = 0x0000_0040;

pub(crate) fn message_box(owner: HWND, text: &str, caption: &str) {
    let text = utf16_z(text);
    let caption = utf16_z(caption);
    unsafe {
        MessageBoxW(
            owner,
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub const WM_MEASUREITEM: u32 = 0x002C;
pub const WM_DRAWITEM: u32 = 0x002B;

pub const MENU_INFO_BACKGROUND: u32 = 2 | 0x8000_0000;
pub const MF_OWNERDRAW: u32 = 0x0000_0100;
pub const MF_SEPARATOR: u32 = 0x0000_0800;
pub const ODS_SELECTED: u32 = 0x0001;
pub const ODS_DISABLED: u32 = 0x0004;
pub const ODS_HOTLIGHT: u32 = 0x0040;
pub const ODS_FOCUS: u32 = 0x0010;
pub const ODT_MENU: u32 = 1;
pub const ODT_LISTBOX: u32 = 2;
pub const ODT_BUTTON: u32 = 4;
pub const ODT_STATIC: u32 = 5;

pub use windows_sys::Win32::Graphics::GdiPlus::{
    CombineModeReplace, FillModeAlternate, GdipAddPathArcI, GdipClosePathFigure,
    GdipCreateBitmapFromFile, GdipCreateFromHDC, GdipCreatePath, GdipCreatePath2I, GdipCreatePen1,
    GdipCreateSolidFill, GdipDeleteBrush, GdipDeleteGraphics, GdipDeletePath, GdipDeletePen,
    GdipDisposeImage, GdipDrawImageRectI, GdipDrawPath, GdipFillPath, GdipGetImageHeight,
    GdipGetImageWidth, GdipResetClip, GdipSetClipPath, GdipSetInterpolationMode,
    GdipSetSmoothingMode, GdiplusShutdown, GdiplusStartup, InterpolationModeHighQualityBicubic,
    SmoothingModeAntiAlias, UnitPixel,
};

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GdiplusStartupInput {
    pub gdiplus_version: u32,
    pub debug_event_callback: usize,
    pub suppress_background_thread: i32,
    pub suppress_external_codecs: i32,
}

impl Default for GdiplusStartupInput {
    fn default() -> Self {
        Self {
            gdiplus_version: 1,
            debug_event_callback: 0,
            suppress_background_thread: 0,
            suppress_external_codecs: 0,
        }
    }
}

#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<GdiplusStartupInput>() == 24);
#[cfg(target_arch = "x86_64")]
const _: () =
    assert!(size_of::<windows_sys::Win32::Graphics::GdiPlus::GdiplusStartupInput>() == 24);

pub const WM_NULL: u32 = 0x0000;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_RBUTTON_UP: u32 = 0x0205;
pub const WM_CONTEXT_MENU: u32 = 0x007B;

pub const WM_APP: u32 = 0x8000;
pub const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_QUIT: u32 = WM_APP + 2;

pub const NIM_ADD: u32 = 0x00000000;
pub const NIM_DELETE: u32 = 0x00000002;

pub const NIF_MESSAGE: u32 = 0x00000001;
pub const NIF_ICON: u32 = 0x00000002;
pub const NIF_TIP: u32 = 0x00000004;

pub const MF_STRING: u32 = 0x00000000;
pub const TPM_RIGHT_BUTTON: u32 = 0x0002;
pub const TPM_BOTTOM_ALIGN: u32 = 0x0020;
pub const TPM_RETURN_CMD: u32 = 0x0100;

pub const ICON_RESOURCE_VERSION: u32 = 0x00030000;
pub const GENERIC_WRITE: u32 = 0x40000000;
pub const FILE_SHARE_READ_WRITE: u32 = 0x00000001 | 0x00000002;
pub const OPEN_EXISTING: u32 = 3;

pub const ATTACH_PARENT_PROCESS: u32 = !0;

pub const STD_OUTPUT_HANDLE: u32 = !10;

pub const STD_ERROR_HANDLE: u32 = !11;

pub const SW_HIDE: i32 = 0;
pub const SW_SHOW: i32 = 5;

pub const WM_PAINT: u32 = 0x000F;

pub const WM_PRINT: u32 = 0x0317;

pub const WM_PRINTCLIENT: u32 = 0x0318;

pub const WM_COMMAND: u32 = 0x0111;
pub const WM_SET_ICON: u32 = 0x0080;

pub const WM_GET_ICON: u32 = 0x007F;

pub const ICON_SMALL: u32 = 0;
pub const ICON_BIG: u32 = 1;

pub const WS_CAPTION: u32 = 0x00C00000;
pub const WS_SYS_MENU: u32 = 0x00080000;
pub const WS_MINIMIZE_BOX: u32 = 0x00020000;
pub const WS_CHILD: u32 = 0x40000000;
pub const WS_VISIBLE: u32 = 0x10000000;
pub const WS_BORDER: u32 = 0x00800000;
pub const WS_V_SCROLL: u32 = 0x00200000;
pub const WS_TAB_STOP: u32 = 0x00010000;

pub const LBS_NOTIFY: u32 = 0x0001;
pub const BN_CLICKED: u32 = 0;
pub const BS_OWNERDRAW: u32 = 0x000B;
pub const LBS_OWNERDRAWFIXED: u32 = 0x0010;
pub const LBS_HASSTRINGS: u32 = 0x0040;
pub const SS_OWNERDRAW: u32 = 0x000D;
pub const EN_CHANGE: u32 = 0x0300;
pub const EN_SETFOCUS: u32 = 0x0100;
pub const EN_KILLFOCUS: u32 = 0x0200;

pub const LB_ADD_STRING: u32 = 0x0180;
pub const LB_DELETE_STRING: u32 = 0x0182;
pub const LB_RESET_CONTENT: u32 = 0x0184;
pub const LB_GET_CUR_SEL: u32 = 0x0188;
pub const LB_GET_TEXT: u32 = 0x0189;

pub const DT_LEFT: u32 = 0x0000;
pub const DT_SINGLE_LINE: u32 = 0x0020;
pub const DT_NO_PREFIX: u32 = 0x0800;

pub const TRANSPARENT: i32 = 1;

pub const FW_NORMAL: i32 = 400;
pub const FW_BOLD: i32 = 700;

pub const DEFAULT_CHARSET: u32 = 1;

pub const IDC_ARROW: u32 = 32512;

pub const BIF_RETURN_ONLY_FS_DIRS: u32 = 0x0001;
pub const BIF_NEW_DIALOG_STYLE: u32 = 0x0040;

pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;

pub const WM_MOUSE_MOVE: u32 = 0x0200;
pub const WM_L_BUTTON_DOWN: u32 = 0x0201;
pub const WM_L_BUTTON_UP: u32 = 0x0202;
pub const WM_SET_CURSOR: u32 = 0x0020;
pub const WM_ERASE_BKGND: u32 = 0x0014;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_DPI_CHANGED: u32 = 0x02E0;
pub const WM_MOUSE_LEAVE: u32 = 0x02A3;
pub const WM_CANCELMODE: u32 = 0x001F;
pub const PW_RENDERFULLCONTENT: u32 = 2;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WHEEL_DELTA: i32 = 120;

#[must_use]
pub fn wheel_delta(wparam: usize) -> i32 {
    let hi = ((wparam >> 16) & 0xFFFF) as u16;
    i32::from(hi as i16)
}

pub const DT_CENTER: u32 = 0x0001;
pub const DT_RIGHT: u32 = 0x0002;
pub const DT_V_CENTER: u32 = 0x0004;
pub const DT_END_ELLIPSIS: u32 = 0x8000;
pub const DT_EDITCONTROL: u32 = 0x2000;

pub const PS_SOLID: i32 = 0;

pub const SRCCOPY: u32 = 0x00CC0020;

pub const DI_NORMAL: u32 = 0x0003;

pub const IDC_HAND: u32 = 32649;

pub const SM_CX_SCREEN: i32 = 0;
pub const SM_CY_SCREEN: i32 = 1;

pub const TME_LEAVE: u32 = 0x00000002;

pub const FW_SEMI_BOLD: i32 = 600;

pub const CLEARTYPE_QUALITY: u32 = 5;
pub const OUT_TT_PRECIS: u32 = 4;
pub const CLIP_DEFAULT_PRECIS: u32 = 0;

pub const NULL_BRUSH_STOCK: i32 = 5;

pub type WndProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct WndClassEx {
    pub cb_size: u32,
    pub style: u32,
    pub lpfn_wnd_proc: usize,
    pub cb_cls_extra: i32,
    pub cb_wnd_extra: i32,
    pub h_instance: usize,
    pub h_icon: usize,
    pub h_cursor: usize,
    pub hbr_background: usize,
    pub lpsz_menu_name: *const u16,
    pub lpsz_class_name: *const u16,
    pub h_icon_sm: usize,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Guid {
    pub data1: u32,
    pub data2: u16,
    pub data3: u16,
    pub data4: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct NotifyIconData {
    pub cb_size: u32,
    pub h_wnd: usize,
    pub u_id: u32,
    pub u_flags: u32,
    pub u_callback_message: u32,
    pub h_icon: usize,
    pub sz_tip: [u16; 128],
    pub dw_state: u32,
    pub dw_state_mask: u32,
    pub sz_info: [u16; 256],
    pub u_timeout: u32,
    pub sz_info_title: [u16; 64],
    pub dw_info_flags: u32,
    pub guid_item: Guid,
    pub h_balloon_icon: usize,
}

impl Default for NotifyIconData {
    fn default() -> Self {
        unsafe { core::mem::zeroed() }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct MsgT {
    pub hwnd: usize,
    pub message: u32,
    pub w_param: usize,
    pub l_param: usize,
    pub time: u32,
    pub pt: Point,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct PaintStruct {
    pub hdc: usize,
    pub erase: i32,
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub restore: i32,
    pub inc_update: i32,
    pub reserved: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct BrowseInfoW {
    pub hwnd_owner: usize,
    pub pidl_root: usize,
    pub display_name: *const u16,
    pub title: *const u16,
    pub flags: u32,
    pub _pad0: u32,
    pub callback: usize,
    pub l_param: usize,
    pub image: i32,
    pub _pad1: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct TrackMouseEventMirror {
    pub cb_size: u32,
    pub dw_flags: u32,
    pub hwnd_track: usize,
    pub dw_hover_time: u32,
}

pub use windows_sys::Win32::Graphics::Gdi::AddFontMemResourceEx;
pub use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, GetClassLongPtrW, SetClassLongPtrW,
};

pub use windows_sys::Win32::Graphics::Gdi::GetTextFaceW;

pub const GCLP_HICON: i32 = -14;
pub const GCLP_HICONSM: i32 = -34;

pub const SM_CXSMICON: i32 = 49;
pub const SM_CYSMICON: i32 = 50;

pub const FW_BLACK: i32 = 900;
pub const FW_MEDIUM: i32 = 500;

pub const LR_DEFAULTCOLOR: u32 = 0;

pub use windows_sys::Win32::Graphics::Gdi::SetTextCharacterExtra;

#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<WndClassEx>() == 80);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<Guid>() == 16);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<NotifyIconData>() == 976);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<Point>() == 8);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<MsgT>() == 48);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<Rect>() == 16);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<PaintStruct>() == 72);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<BrowseInfoW>() == 64);
#[cfg(target_arch = "x86_64")]
const _: () = assert!(size_of::<TrackMouseEventMirror>() == 24);

pub fn utf16_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(core::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::mem::{offset_of, size_of};

    use windows_sys::Win32::Graphics::Gdi as gdi;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse as kbm;
    use windows_sys::Win32::UI::Shell as shell;
    use windows_sys::Win32::UI::WindowsAndMessaging as wam;

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn struct_sizes_match_the_go_measurement() {
        assert_eq!(size_of::<WndClassEx>(), 80);
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(size_of::<NotifyIconData>(), 976);
        assert_eq!(size_of::<Point>(), 8);
        assert_eq!(size_of::<MsgT>(), 48);
        assert_eq!(size_of::<Rect>(), 16);
        assert_eq!(size_of::<PaintStruct>(), 72);
        assert_eq!(size_of::<BrowseInfoW>(), 64);
        assert_eq!(size_of::<TrackMouseEventMirror>(), 24);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn notify_icon_data_offsets_match_the_vista_layout() {
        assert_eq!(offset_of!(NotifyIconData, cb_size), 0);
        assert_eq!(offset_of!(NotifyIconData, h_wnd), 8);
        assert_eq!(offset_of!(NotifyIconData, u_id), 16);
        assert_eq!(offset_of!(NotifyIconData, u_flags), 20);
        assert_eq!(offset_of!(NotifyIconData, u_callback_message), 24);
        assert_eq!(offset_of!(NotifyIconData, h_icon), 32);
        assert_eq!(offset_of!(NotifyIconData, sz_tip), 40);
        assert_eq!(offset_of!(NotifyIconData, dw_state), 296);
        assert_eq!(offset_of!(NotifyIconData, dw_state_mask), 300);
        assert_eq!(offset_of!(NotifyIconData, sz_info), 304);
        assert_eq!(offset_of!(NotifyIconData, u_timeout), 816);
        assert_eq!(offset_of!(NotifyIconData, sz_info_title), 820);
        assert_eq!(offset_of!(NotifyIconData, dw_info_flags), 948);
        assert_eq!(offset_of!(NotifyIconData, guid_item), 952);
        assert_eq!(offset_of!(NotifyIconData, h_balloon_icon), 968);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn wnd_class_ex_offsets_match_the_go_field_order() {
        assert_eq!(offset_of!(WndClassEx, cb_size), 0);
        assert_eq!(offset_of!(WndClassEx, style), 4);
        assert_eq!(offset_of!(WndClassEx, lpfn_wnd_proc), 8);
        assert_eq!(offset_of!(WndClassEx, cb_cls_extra), 16);
        assert_eq!(offset_of!(WndClassEx, cb_wnd_extra), 20);
        assert_eq!(offset_of!(WndClassEx, h_instance), 24);
        assert_eq!(offset_of!(WndClassEx, h_icon), 32);
        assert_eq!(offset_of!(WndClassEx, h_cursor), 40);
        assert_eq!(offset_of!(WndClassEx, hbr_background), 48);
        assert_eq!(offset_of!(WndClassEx, lpsz_menu_name), 56);
        assert_eq!(offset_of!(WndClassEx, lpsz_class_name), 64);
        assert_eq!(offset_of!(WndClassEx, h_icon_sm), 72);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn paint_struct_offsets_match_the_go_field_order() {
        assert_eq!(offset_of!(PaintStruct, hdc), 0);
        assert_eq!(offset_of!(PaintStruct, erase), 8);
        assert_eq!(offset_of!(PaintStruct, left), 12);
        assert_eq!(offset_of!(PaintStruct, top), 16);
        assert_eq!(offset_of!(PaintStruct, right), 20);
        assert_eq!(offset_of!(PaintStruct, bottom), 24);
        assert_eq!(offset_of!(PaintStruct, restore), 28);
        assert_eq!(offset_of!(PaintStruct, inc_update), 32);
        assert_eq!(offset_of!(PaintStruct, reserved), 36);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn msg_and_tracking_offsets_match_the_go_field_order() {
        assert_eq!(offset_of!(MsgT, hwnd), 0);
        assert_eq!(offset_of!(MsgT, message), 8);
        assert_eq!(offset_of!(MsgT, w_param), 16);
        assert_eq!(offset_of!(MsgT, l_param), 24);
        assert_eq!(offset_of!(MsgT, time), 32);
        assert_eq!(offset_of!(MsgT, pt), 36);
        assert_eq!(offset_of!(TrackMouseEventMirror, cb_size), 0);
        assert_eq!(offset_of!(TrackMouseEventMirror, dw_flags), 4);
        assert_eq!(offset_of!(TrackMouseEventMirror, hwnd_track), 8);
        assert_eq!(offset_of!(TrackMouseEventMirror, dw_hover_time), 16);
        assert_eq!(offset_of!(BrowseInfoW, flags), 32);
        assert_eq!(offset_of!(BrowseInfoW, _pad0), 36);
        assert_eq!(offset_of!(BrowseInfoW, callback), 40);
        assert_eq!(offset_of!(BrowseInfoW, l_param), 48);
        assert_eq!(offset_of!(BrowseInfoW, image), 56);
        assert_eq!(offset_of!(BrowseInfoW, _pad1), 60);
    }

    #[cfg(target_arch = "x86_64")]
    #[test]
    fn mirrors_are_the_same_size_as_the_windows_sys_structs() {
        assert_eq!(size_of::<WndClassEx>(), size_of::<wam::WNDCLASSEXW>());
        assert_eq!(
            size_of::<NotifyIconData>(),
            size_of::<shell::NOTIFYICONDATAW>()
        );
        assert_eq!(size_of::<MsgT>(), size_of::<wam::MSG>());
        assert_eq!(
            size_of::<Point>(),
            size_of::<windows_sys::Win32::Foundation::POINT>()
        );
        assert_eq!(
            size_of::<Rect>(),
            size_of::<windows_sys::Win32::Foundation::RECT>()
        );
        assert_eq!(size_of::<PaintStruct>(), size_of::<gdi::PAINTSTRUCT>());
        assert_eq!(
            size_of::<TrackMouseEventMirror>(),
            size_of::<kbm::TRACKMOUSEEVENT>()
        );
        assert_eq!(size_of::<BrowseInfoW>(), size_of::<shell::BROWSEINFOW>());
        assert_eq!(size_of::<Guid>(), size_of::<windows_sys::core::GUID>());
    }

    #[test]
    fn cw_use_default_sign_extends() {
        assert_eq!(CW_USEDEFAULT, i32::MIN);
        assert_eq!(CW_USEDEFAULT as u32, 0x8000_0000);
        assert_eq!(CW_USEDEFAULT as i64, -2147483648);
        assert_eq!(CW_USEDEFAULT as i64 as u64, 0xFFFF_FFFF_8000_0000);
        assert_ne!(CW_USEDEFAULT as i64 as u64, 0x0000_0000_8000_0000);
        assert_ne!(
            (CW_USEDEFAULT as u32) as i64 as u64,
            CW_USEDEFAULT as i64 as u64
        );
        assert_eq!(CW_USEDEFAULT, wam::CW_USEDEFAULT);
    }

    #[test]
    fn complement_constants_are_the_negative_dwords() {
        assert_eq!(ATTACH_PARENT_PROCESS, !0u32);
        assert_eq!(STD_OUTPUT_HANDLE, !10u32);
        assert_eq!(STD_ERROR_HANDLE, !11u32);
        assert_eq!(ATTACH_PARENT_PROCESS, 0xFFFF_FFFF);
        assert_eq!(STD_OUTPUT_HANDLE, 0xFFFF_FFF5);
        assert_eq!(STD_ERROR_HANDLE, 0xFFFF_FFF4);
        assert_eq!(STD_OUTPUT_HANDLE, -11i32 as u32);
        assert_eq!(STD_ERROR_HANDLE, -12i32 as u32);
    }

    #[test]
    fn message_ids_are_the_go_values() {
        assert_eq!(WM_APP, 0x8000);
        assert_eq!(WM_APP_TRAY, 0x8001);
        assert_eq!(WM_APP_QUIT, 0x8002);
        assert_eq!(WM_NULL, 0x0000);
        assert_eq!(WM_DESTROY, 0x0002);
        assert_eq!(WM_CLOSE, 0x0010);
        assert_eq!(WM_RBUTTON_UP, 0x0205);
        assert_eq!(WM_CONTEXT_MENU, 0x007B);
        assert_eq!(WM_MOUSE_MOVE, 0x0200);
        assert_eq!(WM_MOUSE_LEAVE, 0x02A3);
        assert_eq!(WM_DPI_CHANGED, 0x02E0);
        assert_eq!(WM_ERASE_BKGND, 0x0014);
        assert_eq!(WM_SIZE, 0x0005);
        assert_eq!(WM_SET_CURSOR, 0x0020);
        assert_eq!(WM_SET_ICON, 0x0080);
        assert_eq!(WM_PAINT, 0x000F);
        assert_eq!(WM_COMMAND, 0x0111);
    }

    #[test]
    fn flag_and_style_constants_agree_with_windows_sys() {
        assert_eq!(NIM_ADD, shell::NIM_ADD);
        assert_eq!(NIM_DELETE, shell::NIM_DELETE);
        assert_eq!(NIF_MESSAGE, shell::NIF_MESSAGE);
        assert_eq!(NIF_ICON, shell::NIF_ICON);
        assert_eq!(NIF_TIP, shell::NIF_TIP);
        assert_eq!(BIF_RETURN_ONLY_FS_DIRS, shell::BIF_RETURNONLYFSDIRS);
        assert_eq!(BIF_NEW_DIALOG_STYLE, shell::BIF_NEWDIALOGSTYLE);

        assert_eq!(MF_STRING, wam::MF_STRING);
        assert_eq!(TPM_RIGHT_BUTTON, wam::TPM_RIGHTBUTTON);
        assert_eq!(TPM_BOTTOM_ALIGN, wam::TPM_BOTTOMALIGN);
        assert_eq!(TPM_RETURN_CMD, wam::TPM_RETURNCMD);
        assert_eq!(ICON_SMALL, wam::ICON_SMALL);
        assert_eq!(ICON_BIG, wam::ICON_BIG);
        assert_eq!(SW_HIDE, wam::SW_HIDE);
        assert_eq!(SW_SHOW, wam::SW_SHOW);
        assert_eq!(LBS_NOTIFY as i32, wam::LBS_NOTIFY);
        assert_eq!(BN_CLICKED, wam::BN_CLICKED);
        assert_eq!(WS_CAPTION, wam::WS_CAPTION);
        assert_eq!(WS_SYS_MENU, wam::WS_SYSMENU);
        assert_eq!(WS_MINIMIZE_BOX, wam::WS_MINIMIZEBOX);
        assert_eq!(WS_CHILD, wam::WS_CHILD);
        assert_eq!(WS_VISIBLE, wam::WS_VISIBLE);
        assert_eq!(WS_BORDER, wam::WS_BORDER);
        assert_eq!(WS_V_SCROLL, wam::WS_VSCROLL);
        assert_eq!(WS_TAB_STOP, wam::WS_TABSTOP);
        assert_eq!(IDC_ARROW as usize, wam::IDC_ARROW as usize);
        assert_eq!(IDC_HAND as usize, wam::IDC_HAND as usize);
        assert_eq!(WM_NULL, wam::WM_NULL);
        assert_eq!(WM_DESTROY, wam::WM_DESTROY);
        assert_eq!(WM_CLOSE, wam::WM_CLOSE);
        assert_eq!(WM_RBUTTON_UP, wam::WM_RBUTTONUP);
        assert_eq!(WM_CONTEXT_MENU, wam::WM_CONTEXTMENU);
        assert_eq!(WM_APP, wam::WM_APP);
        assert_eq!(WM_PAINT, wam::WM_PAINT);
        assert_eq!(WM_PRINT, wam::WM_PRINT);
        assert_eq!(WM_PRINTCLIENT, wam::WM_PRINTCLIENT);
        assert_eq!(WM_COMMAND, wam::WM_COMMAND);
        assert_eq!(WM_SET_ICON, wam::WM_SETICON);
        assert_eq!(WM_MOUSE_MOVE, wam::WM_MOUSEMOVE);
        assert_eq!(WM_L_BUTTON_DOWN, wam::WM_LBUTTONDOWN);
        assert_eq!(WM_L_BUTTON_UP, wam::WM_LBUTTONUP);
        assert_eq!(WM_SET_CURSOR, wam::WM_SETCURSOR);
        assert_eq!(GCLP_HICON, wam::GCLP_HICON);
        assert_eq!(GCLP_HICONSM, wam::GCLP_HICONSM);
        assert_eq!(SM_CXSMICON, wam::SM_CXSMICON);
        assert_eq!(SM_CYSMICON, wam::SM_CYSMICON);
        assert_eq!(FW_BLACK, gdi::FW_BLACK as i32);
        assert_eq!(FW_MEDIUM, gdi::FW_MEDIUM as i32);
        assert_eq!(LR_DEFAULTCOLOR, 0);
        assert_eq!(WM_ERASE_BKGND, wam::WM_ERASEBKGND);
        assert_eq!(WM_SIZE, wam::WM_SIZE);
        assert_eq!(WM_DPI_CHANGED, wam::WM_DPICHANGED);
        assert_eq!(LB_ADD_STRING, wam::LB_ADDSTRING);
        assert_eq!(LB_DELETE_STRING, wam::LB_DELETESTRING);
        assert_eq!(LB_RESET_CONTENT, wam::LB_RESETCONTENT);
        assert_eq!(LB_GET_CUR_SEL, wam::LB_GETCURSEL);
        assert_eq!(LB_GET_TEXT, wam::LB_GETTEXT);

        assert_eq!(DT_LEFT, gdi::DT_LEFT);
        assert_eq!(DT_CENTER, gdi::DT_CENTER);
        assert_eq!(DT_RIGHT, gdi::DT_RIGHT);
        assert_eq!(DT_V_CENTER, gdi::DT_VCENTER);
        assert_eq!(DT_SINGLE_LINE, gdi::DT_SINGLELINE);
        assert_eq!(DT_NO_PREFIX, gdi::DT_NOPREFIX);
        assert_eq!(DT_END_ELLIPSIS, gdi::DT_END_ELLIPSIS);
        assert_eq!(DT_EDITCONTROL, gdi::DT_EDITCONTROL);
        assert_eq!(PS_SOLID, gdi::PS_SOLID);
        assert_eq!(SRCCOPY, gdi::SRCCOPY);
        assert_eq!(DI_NORMAL, wam::DI_NORMAL);
        assert_eq!(NULL_BRUSH_STOCK, gdi::NULL_BRUSH);
        assert_eq!(DEFAULT_CHARSET as u8, gdi::DEFAULT_CHARSET);
        assert_eq!(TRANSPARENT as u32, gdi::TRANSPARENT);
        assert_eq!(FW_NORMAL as u32, gdi::FW_NORMAL);
        assert_eq!(FW_BOLD as u32, gdi::FW_BOLD);
        assert_eq!(FW_SEMI_BOLD as u32, gdi::FW_SEMIBOLD);
        assert_eq!(SM_CX_SCREEN, wam::SM_CXSCREEN);
        assert_eq!(SM_CY_SCREEN, wam::SM_CYSCREEN);
        assert_eq!(TME_LEAVE, kbm::TME_LEAVE);
        assert_eq!(ICON_RESOURCE_VERSION, 0x0003_0000);
        assert_eq!(GENERIC_WRITE, windows_sys::Win32::Foundation::GENERIC_WRITE);
        assert_eq!(FILE_SHARE_READ_WRITE, 3);
        assert_eq!(
            OPEN_EXISTING,
            windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING
        );
        assert_eq!(ODS_SELECTED, windows_sys::Win32::UI::Controls::ODS_SELECTED);
        assert_eq!(ODS_DISABLED, windows_sys::Win32::UI::Controls::ODS_DISABLED);
        assert_eq!(ODS_HOTLIGHT, windows_sys::Win32::UI::Controls::ODS_HOTLIGHT);
        assert_eq!(ODS_FOCUS, windows_sys::Win32::UI::Controls::ODS_FOCUS);
        assert_eq!(ODT_MENU, windows_sys::Win32::UI::Controls::ODT_MENU);
        assert_eq!(ODT_LISTBOX, windows_sys::Win32::UI::Controls::ODT_LISTBOX);
        assert_eq!(ODT_BUTTON, windows_sys::Win32::UI::Controls::ODT_BUTTON);
        assert_eq!(ODT_STATIC, windows_sys::Win32::UI::Controls::ODT_STATIC);
        assert_eq!(LBS_OWNERDRAWFIXED as i32, wam::LBS_OWNERDRAWFIXED);
        assert_eq!(LBS_HASSTRINGS as i32, wam::LBS_HASSTRINGS);
        assert_eq!(BS_OWNERDRAW as i32, wam::BS_OWNERDRAW);
        assert_eq!(SS_OWNERDRAW, 0x000D);
        assert_eq!(EN_CHANGE, wam::EN_CHANGE);
        assert_eq!(EN_SETFOCUS, wam::EN_SETFOCUS);
        assert_eq!(EN_KILLFOCUS, wam::EN_KILLFOCUS);
        assert_eq!(WM_DRAWITEM, wam::WM_DRAWITEM);
        assert_eq!(WM_MEASUREITEM, wam::WM_MEASUREITEM);
    }

    #[test]
    fn dpi_procs_resolve_on_modern_windows() {
        assert_ne!(unsafe { GetDpiForSystem() }, 0);
        assert_ne!(dpi_awareness(), -1);
    }

    #[test]
    fn utf16_z_is_nul_terminated() {
        assert_eq!(utf16_z(""), [0]);
        assert_eq!(utf16_z("Potflix"), [80, 111, 116, 102, 108, 105, 120, 0]);
        assert_eq!(utf16_z("PotflixTrayWnd").len(), 14 + 1);
    }
}
