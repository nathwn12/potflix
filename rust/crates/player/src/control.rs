use core::fmt;

use windows_sys::Win32::Foundation::{LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{SMTO_ABORTIFHUNG, SendMessageTimeoutW, WM_USER};

use crate::window::Handle;

pub(crate) const REQUEST_TYPE: u32 = WM_USER;

pub(crate) const MSG_GET_TOTAL_TIME: u32 = 20482;
pub(crate) const MSG_GET_CURRENT_TIME: u32 = 20484;
pub(crate) const MSG_GET_PLAY_STATUS: u32 = 20486;

const QUERY_TIMEOUT_MS: u32 = 1000;

pub(crate) const MSG_GET_PLAY_FILE_NAME: u32 = 24608;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PlayStatus(i32);

impl PlayStatus {
    pub const STOPPED: PlayStatus = PlayStatus(0);
    pub const PAUSED: PlayStatus = PlayStatus(1);
    pub const RUNNING: PlayStatus = PlayStatus(2);
    pub const UNDEFINED: PlayStatus = PlayStatus(3);
}

impl fmt::Display for PlayStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match *self {
            Self::STOPPED => "Stopped",
            Self::PAUSED => "Paused",
            Self::RUNNING => "Running",
            _ => "Undefined",
        })
    }
}

pub fn map_play_status(raw: i32) -> PlayStatus {
    match raw {
        -1 => PlayStatus::STOPPED,
        1 => PlayStatus::PAUSED,
        2 => PlayStatus::RUNNING,
        _ => PlayStatus::UNDEFINED,
    }
}

fn lresult_low32_signed(lresult: LRESULT) -> i32 {
    lresult as u32 as i32
}

fn send(hwnd: Handle, msg_id: u32) -> Option<LRESULT> {
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            hwnd.as_ptr(),
            REQUEST_TYPE,
            msg_id as WPARAM,
            0,
            SMTO_ABORTIFHUNG,
            QUERY_TIMEOUT_MS,
            &mut result,
        )
    };
    if ok == 0 {
        None
    } else {
        Some(result as LRESULT)
    }
}

pub fn get_play_status(hwnd: Handle) -> PlayStatus {
    match send(hwnd, MSG_GET_PLAY_STATUS) {
        Some(raw) => map_play_status(lresult_low32_signed(raw)),
        None => PlayStatus::UNDEFINED,
    }
}

pub fn get_current_time(hwnd: Handle) -> i64 {
    send(hwnd, MSG_GET_CURRENT_TIME).map_or(0, |raw| raw as i64)
}

pub fn get_total_time(hwnd: Handle) -> i64 {
    send(hwnd, MSG_GET_TOTAL_TIME).map_or(0, |raw| raw as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_play_status() {
        let cases: [(i32, PlayStatus); 7] = [
            (-1, PlayStatus::STOPPED),
            (1, PlayStatus::PAUSED),
            (2, PlayStatus::RUNNING),
            (0, PlayStatus::UNDEFINED),
            (3, PlayStatus::UNDEFINED),
            (-2, PlayStatus::UNDEFINED),
            (20486, PlayStatus::UNDEFINED),
        ];
        for (raw, want) in cases {
            assert_eq!(super::map_play_status(raw), want, "map_play_status({raw})");
        }
    }

    #[test]
    fn play_status_string() {
        assert_eq!(PlayStatus::STOPPED.to_string(), "Stopped");
        assert_eq!(PlayStatus::PAUSED.to_string(), "Paused");
        assert_eq!(PlayStatus::RUNNING.to_string(), "Running");
        assert_eq!(PlayStatus::UNDEFINED.to_string(), "Undefined");
        assert_eq!(PlayStatus(99).to_string(), "Undefined");
    }

    #[test]
    fn lresult_low32_is_signed() {
        assert_eq!(lresult_low32_signed(0xFFFF_FFFF), -1);
        assert_eq!(lresult_low32_signed(-1), -1);
        assert_eq!(lresult_low32_signed(2), 2);
        assert_eq!(
            super::map_play_status(lresult_low32_signed(0xFFFF_FFFF)),
            PlayStatus::STOPPED
        );
    }

    #[test]
    fn unanswered_query_reads_not_ready() {
        let hwnd = Handle::dangling();
        assert_eq!(get_play_status(hwnd), PlayStatus::UNDEFINED);
        assert_eq!(get_current_time(hwnd), 0);
        assert_eq!(get_total_time(hwnd), 0);
    }
}
