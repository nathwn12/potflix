use core::ffi::c_void;
use core::ptr::{NonNull, null_mut};

use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowTextW, IsWindow};
use windows_sys::core::BOOL;

pub type Handle = NonNull<c_void>;

pub const APP_NAME: &str = "PotPlayer";
pub const SUFFIX: &str = " - PotPlayer";

const MAX_WINDOW_TEXT: usize = 1024;

pub fn matches(title: &str) -> bool {
    title.ends_with(SUFFIX) || title == APP_NAME
}

static mut ENUM_TARGET: HWND = null_mut();

unsafe extern "system" fn enum_windows_callback(hwnd: HWND, _lparam: LPARAM) -> BOOL {
    let Some(handle) = NonNull::new(hwnd) else {
        return 1;
    };
    if matches(&title(handle)) {
        unsafe { ENUM_TARGET = hwnd };
        0
    } else {
        1
    }
}

pub fn find_first() -> Option<Handle> {
    unsafe {
        ENUM_TARGET = null_mut();
        EnumWindows(Some(enum_windows_callback), 0);
        NonNull::new(ENUM_TARGET)
    }
}

pub fn title(hwnd: Handle) -> String {
    let mut buf = [0u16; MAX_WINDOW_TEXT];
    let n = unsafe { GetWindowTextW(hwnd.as_ptr(), buf.as_mut_ptr(), MAX_WINDOW_TEXT as i32) };
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub fn alive(hwnd: Handle) -> bool {
    unsafe { IsWindow(hwnd.as_ptr()) != 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_title() {
        let cases: [(&str, bool); 10] = [
            ("Some Movie - PotPlayer", true),
            ("PotPlayer", true),
            ("Show.S01E02.1080p - PotPlayer", true),
            ("- PotPlayer", false),
            ("PotPlayer - PotPlayer", true),
            ("Some Movie", false),
            ("Some Movie - PotPlayer extra", false),
            ("PotPlayer2", false),
            ("", false),
            ("PotPlayer ", false),
        ];
        for (title, want) in cases {
            assert_eq!(matches(title), want, "matches({title:?})");
        }
    }
}
