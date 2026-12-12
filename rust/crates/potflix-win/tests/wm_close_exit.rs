use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
use std::time::{Duration, Instant};

use potflix_win::tray;
use potflix_win::window;
use windows_sys::Win32::Foundation::{HWND, LPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetWindowThreadProcessId, PostMessageW, WM_CLOSE,
};

const CHILD_ENV: &str = "POTFLIX_WM_CLOSE_CHILD";

const CHILD_TEST: &str = "wm_close_child_creates_the_main_window";

const WINDOW_WAIT: Duration = Duration::from_secs(20);

const EXIT_WAIT: Duration = Duration::from_secs(10);

static FOUND: AtomicIsize = AtomicIsize::new(0);

static WANT_PID: AtomicU32 = AtomicU32::new(0);

unsafe extern "system" fn enum_child_window(hwnd: HWND, _lparam: LPARAM) -> i32 {
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    if pid != WANT_PID.load(Ordering::SeqCst) {
        return 1;
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32) };
    if n <= 0 {
        return 1;
    }
    if String::from_utf16_lossy(&buf[..n as usize]) == window::MAIN_CLASS_NAME {
        FOUND.store(hwnd as isize, Ordering::SeqCst);
        return 0;
    }
    1
}

fn child_window(pid: u32) -> Option<HWND> {
    FOUND.store(0, Ordering::SeqCst);
    WANT_PID.store(pid, Ordering::SeqCst);
    unsafe { EnumWindows(Some(enum_child_window), 0) };
    let found = FOUND.load(Ordering::SeqCst);
    if found == 0 {
        None
    } else {
        Some(found as HWND)
    }
}

fn wait_for_child_window(pid: u32) -> Option<HWND> {
    let deadline = Instant::now() + WINDOW_WAIT;
    while Instant::now() < deadline {
        if let Some(hwnd) = child_window(pid) {
            return Some(hwnd);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    None
}

fn wait_for_exit(child: &mut Child) -> bool {
    let deadline = Instant::now() + EXIT_WAIT;
    while Instant::now() < deadline {
        match child.try_wait() {
            Ok(Some(_)) => return true,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return false,
        }
    }
    false
}

fn child_local_app_data() -> std::path::PathBuf {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let dir = std::env::temp_dir().join(format!("potflix-wmclose-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn wm_close_child_creates_the_main_window() {
    if std::env::var_os(CHILD_ENV).is_none() {
        return;
    }
    window::create_main_window().expect("the child creates the real main window");
    tray::message_loop();
}

#[test]
fn wm_close_ends_the_process_when_no_tray_icon_is_installed() {
    if std::env::var_os(CHILD_ENV).is_some() {
        return;
    }
    let exe = std::env::current_exe().expect("the test binary's own path");
    let local_app_data = child_local_app_data();
    let mut child = Command::new(&exe)
        .args(["--exact", CHILD_TEST, "--nocapture", "--test-threads=1"])
        .env(CHILD_ENV, "1")
        .env("LOCALAPPDATA", &local_app_data)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn the child test process");

    let hwnd = wait_for_child_window(child.id());
    if hwnd.is_none() {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&local_app_data);
        panic!("the child never created its main window ({CHILD_TEST})");
    }
    unsafe { PostMessageW(hwnd.expect("checked above"), WM_CLOSE, 0, 0) };

    let gone = wait_for_exit(&mut child);
    if !gone {
        let _ = child.kill();
        let _ = child.wait();
    }
    let _ = std::fs::remove_dir_all(&local_app_data);
    assert!(
        gone,
        "the child process is still alive {EXIT_WAIT:?} after WM_CLOSE: the window was hidden, \
         not closed, so a tray-less process has no icon, no window and still holds the \
         single-instance port"
    );
}
