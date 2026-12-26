#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OPENFILENAMEW,
};

use crate::window::fit_scan_status;

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Marker file placed beside the exe for a dev/fresh install: the app then
/// uses <exe_dir>/potflix-data instead of %LOCALAPPDATA%\Potflix and
/// ignores its caches on every launch (see ensure_fresh_cache_wiped).
pub const FRESH_INSTALL_MARKER: &str = "potflix-fresh-install.txt";
pub const FRESH_DATA_DIR_NAME: &str = "potflix-data";

/// Pure base-dir resolution: fresh marker wins, then
/// %LOCALAPPDATA%\Potflix, then <exe_dir>/Potflix (the pre-existing
/// app_support::config potflix_dir fallback).
#[must_use]
pub fn base_dir_from(
    exe_dir: &Path,
    marker_present: bool,
    local_app_data: Option<&Path>,
) -> PathBuf {
    if marker_present {
        return exe_dir.join(FRESH_DATA_DIR_NAME);
    }
    match local_app_data {
        Some(root) if !root.as_os_str().is_empty() => {
            root.join(app_support::config::CONFIG_DIR_NAME)
        }
        _ => exe_dir.join(app_support::config::CONFIG_DIR_NAME),
    }
}

#[must_use]
pub fn exe_dir() -> PathBuf {
    match std::env::current_exe() {
        Ok(exe) => exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        Err(_) => PathBuf::from("."),
    }
}

#[must_use]
pub fn fresh_marker_present_at(exe_dir: &Path) -> bool {
    exe_dir.join(FRESH_INSTALL_MARKER).is_file()
}

#[must_use]
pub fn fresh_marker_present() -> bool {
    fresh_marker_present_at(&exe_dir())
}

fn local_app_data() -> Option<PathBuf> {
    std::env::var_os(app_support::config::LOCAL_APP_DATA_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// Effective state root for this install (fresh dir or the usual
/// %LOCALAPPDATA%\Potflix). Entering it also runs the once-per-process
/// fresh wipe when the marker is present.
#[must_use]
pub fn base_dir() -> PathBuf {
    ensure_fresh_cache_wiped();
    let dir = exe_dir();
    base_dir_from(
        &dir,
        fresh_marker_present_at(&dir),
        local_app_data().as_deref(),
    )
}

#[must_use]
pub fn config_path() -> PathBuf {
    base_dir().join(app_support::config::CONFIG_FILE_NAME)
}

#[must_use]
pub fn overrides_path() -> PathBuf {
    base_dir().join(metadata::overrides::STORE_FILE_NAME)
}

#[must_use]
pub fn search_cache_path() -> PathBuf {
    base_dir().join(metadata::searchcache::SEARCH_CACHE_FILE_NAME)
}

#[must_use]
pub fn metadata_dir_path() -> PathBuf {
    base_dir().join(app_support::config::META_DIR_NAME)
}

static FRESH_WIPE_DONE: OnceLock<()> = OnceLock::new();

/// Once per process: a fresh (marker-present) install drops its caches at
/// startup so every dev launch starts clean. No-op without the marker.
pub fn ensure_fresh_cache_wiped() {
    let _ = FRESH_WIPE_DONE.get_or_init(|| {
        let dir = exe_dir();
        if fresh_marker_present_at(&dir) {
            wipe_fresh_cache_at(&base_dir_from(&dir, true, None));
        }
    });
}

/// Seam form of the wipe gate: wipes only when the marker is present in
/// exe_dir; returns whether it wiped.
pub fn wipe_fresh_cache_if_marker(exe_dir: &Path, local_app_data: Option<&Path>) -> bool {
    if !fresh_marker_present_at(exe_dir) {
        return false;
    }
    wipe_fresh_cache_at(&base_dir_from(exe_dir, true, local_app_data));
    true
}

/// Removes only cache artifacts under a fresh base dir: the metadata store
/// index (meta.idx*, the sibling of meta), legacy per-entry meta/*.json
/// files, search-cache.json*, and meta/artwork/*. Sentinel state
/// (config.json, overrides.json, the scan/library index) is preserved.
pub fn wipe_fresh_cache_at(base: &Path) {
    fn remove_prefixed(dir: &Path, prefix: &str) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(prefix) {
                let path = entry.path();
                if path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
    remove_prefixed(base, "meta.idx");
    remove_prefixed(base, "search-cache.json");
    let meta = base.join(app_support::config::META_DIR_NAME);
    if let Ok(entries) = std::fs::read_dir(&meta) {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name();
            let is_artwork_dir = name == "artwork";
            let is_legacy_entry = path.is_file() && name.to_string_lossy().ends_with(".json");
            if is_artwork_dir {
                let _ = std::fs::remove_dir_all(&path);
            } else if is_legacy_entry {
                let _ = std::fs::remove_file(&path);
            }
        }
    }
}

#[must_use]
pub fn clear_cache_status(titles: i32, records: i32) -> String {
    format!("Cleared {titles} cached titles - {records} folder records")
}

pub const CLEAR_METADATA_STATUS: &str = "Cleared resolved metadata entries and saved search answers - artwork blobs and the file index are kept.";

#[must_use]
pub fn clear_index_status(records: i64) -> String {
    format!(
        "Cleared file index - {records} folder records dropped; the next scan re-indexes every folder."
    )
}

#[must_use]
pub fn export_bundle_status(entries: i32, dest: &str) -> String {
    fit_scan_status(&format!("Exported {entries} titles -> {dest}"))
}

#[must_use]
pub fn import_bundle_status(st: &bundle::ImportStats) -> String {
    format!(
        "Imported: {} added, {} already present, {} skipped",
        st.added,
        st.present,
        st.skipped_schema + st.invalid
    )
}

#[must_use]
pub fn export_default_name_ymd(year: i32, month: u32, day: u32) -> String {
    format!("potflix-metadata-{year:04}-{month:02}-{day:02}.json")
}

#[must_use]
pub fn export_default_name_now() -> String {
    let (y, m, d) = today_ymd();
    export_default_name_ymd(y, m, d)
}

#[must_use]
pub fn today_ymd() -> (i32, u32, u32) {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64);
    civil_from_days(secs.div_euclid(86_400))
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y as i32, m as u32, d as u32)
}

#[must_use]
pub fn startup_toggle_label(on: bool) -> &'static str {
    if on {
        "[x] Start with Windows"
    } else {
        "[ ] Start with Windows"
    }
}

pub const SCAN_HINT_TEXT: &str = "Turbo = each provider's published limit (default). Balanced = half speed, Gentle = quarter speed - pick one if you want to be gentler on the services.";

#[must_use]
pub fn scan_segment_label(profile: &str) -> &'static str {
    match app_support::config::normalize_scan_speed(profile) {
        app_support::config::SCAN_SPEED_TURBO => "Turbo",
        app_support::config::SCAN_SPEED_GENTLE => "Gentle",
        _ => "Balanced",
    }
}

#[must_use]
pub fn scan_profile_for_button(id: i32) -> &'static str {
    match id {
        crate::window::BTN_SCAN_GENTLE => app_support::config::SCAN_SPEED_GENTLE,
        crate::window::BTN_SCAN_BALANCED => app_support::config::SCAN_SPEED_BALANCED,
        crate::window::BTN_SCAN_TURBO => app_support::config::SCAN_SPEED_TURBO,
        _ => "",
    }
}

#[must_use]
pub fn scan_button_for_profile(profile: &str) -> i32 {
    match app_support::config::normalize_scan_speed(profile) {
        app_support::config::SCAN_SPEED_GENTLE => crate::window::BTN_SCAN_GENTLE,
        app_support::config::SCAN_SPEED_TURBO => crate::window::BTN_SCAN_TURBO,
        _ => crate::window::BTN_SCAN_BALANCED,
    }
}

#[must_use]
pub fn theme_labels() -> [(&'static str, &'static str); 2] {
    [
        ("AMOLED", app_support::config::THEME_AMOLED),
        ("Dark", app_support::config::THEME_DARK),
    ]
}

#[must_use]
pub fn theme_profile_for_button(id: i32) -> &'static str {
    match id {
        crate::window::BTN_THEME_AMOLED => app_support::config::THEME_AMOLED,
        crate::window::BTN_THEME_DARK => app_support::config::THEME_DARK,
        _ => "",
    }
}

#[must_use]
pub fn theme_button_for_profile(theme: &str) -> i32 {
    match app_support::config::normalize_theme(theme) {
        app_support::config::THEME_DARK => crate::window::BTN_THEME_DARK,
        _ => crate::window::BTN_THEME_AMOLED,
    }
}

#[must_use]
pub fn theme_segment_style(theme: &str, current: &str) -> i32 {
    if app_support::config::normalize_theme(theme) == app_support::config::normalize_theme(current)
    {
        return crate::window::BTN_TAB_SEL;
    }
    crate::window::BTN_TAB
}

pub fn on_select_theme(cfg_path: &Path, theme: &str) -> Result<String, String> {
    let theme = app_support::config::normalize_theme(theme);
    let mut cfg = app_support::config::load_config_for_update(cfg_path)
        .map_err(|e| format!("settings store unreadable ({e}) - quarantined; nothing saved"))?;
    cfg.theme = theme.to_string();
    app_support::config::save_config_to(cfg_path, &cfg).map_err(|e| e.to_string())?;
    Ok(format!(
        "Theme: {}",
        if theme == app_support::config::THEME_DARK {
            "Dark"
        } else {
            "AMOLED"
        }
    ))
}

#[must_use]
pub fn scan_segment_style(seg: &str, current: &str) -> i32 {
    if app_support::config::normalize_scan_speed(seg)
        == app_support::config::normalize_scan_speed(current)
    {
        return crate::window::BTN_TAB_SEL;
    }
    crate::window::BTN_TAB
}

pub fn on_select_scan_speed(cfg_path: &Path, profile: &str) -> Result<String, String> {
    let profile = app_support::config::normalize_scan_speed(profile);
    let mut cfg = app_support::config::load_config_for_update(cfg_path)
        .map_err(|e| format!("settings store unreadable ({e}) - quarantined; nothing saved"))?;
    cfg.scan_speed = profile.to_string();
    app_support::config::save_config_to(cfg_path, &cfg).map_err(|e| e.to_string())?;
    metadata_http::set_rate_profile(profile);
    Ok(format!("Scan speed: {}", scan_segment_label(profile)))
}

pub fn clear_library_cache(
    meta_dir: &str,
    index_path: &str,
) -> (i32, i64, Result<(), repair::Error>) {
    let titles = match bundle::clear(meta_dir) {
        Ok(t) => t,
        Err(e) => return (0, 0, Err(repair::Error::new(e.to_string()))),
    };
    let (records, err) = clear_scan_index(index_path);
    (titles, records, err)
}

pub fn clear_metadata_cache(meta_dir: &str, search_cache: &Path) -> Result<(), repair::Error> {
    metadata::cache::clear_cache_entries(meta_dir)
        .map(|_| ())
        .map_err(|e| repair::Error::new(e.message()))?;
    metadata::search_cache_clear_at(search_cache).map_err(|e| repair::Error::new(e.message()))
}

pub fn clear_scan_index(index_path: &str) -> (i64, Result<(), repair::Error>) {
    let records = library::scanindex::load_scan_index(index_path).len();
    let _ = library::index::close_index(index_path);
    for p in index_files(index_path) {
        if let Err(e) = std::fs::remove_file(&p)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            return (records, Err(repair::Error::new(e.to_string())));
        }
    }
    (records, Ok(()))
}

#[must_use]
pub fn index_files(index_path: &str) -> Vec<String> {
    let store = library::index::index_store_path(index_path);
    if store.is_empty() || store == index_path {
        return vec![index_path.to_string()];
    }
    vec![store, index_path.to_string()]
}

pub fn export_bundle_to(
    meta_dir: &str,
    dest: &str,
    schema: i32,
    ver: &str,
) -> Result<i32, repair::Error> {
    let mut f = std::fs::File::create(dest).map_err(|e| repair::Error::new(e.to_string()))?;
    let st = bundle::export(meta_dir, &mut f, schema, ver);
    let closed = f.sync_all();
    match st {
        Ok(st) => {
            if let Err(e) = closed {
                return Err(repair::Error::new(e.to_string()));
            }
            Ok(st.entries)
        }
        Err(e) => Err(repair::Error::new(e.to_string())),
    }
}

pub fn import_bundle_from(
    meta_dir: &str,
    src: &str,
    schema: i32,
) -> Result<bundle::ImportStats, repair::Error> {
    let mut f = std::fs::File::open(src).map_err(|e| repair::Error::new(e.to_string()))?;
    bundle::import(meta_dir, &mut f, schema).map_err(|e| repair::Error::new(e.to_string()))
}

const MB_YESNO: u32 = 0x0000_0004;
const MB_ICONWARNING: u32 = 0x0000_0030;
const IDYES: i32 = 6;

const OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
const OFN_NOCHANGEDIR: u32 = 0x0000_0008;
const OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
const OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
const OFN_EXPLORER: u32 = 0x0008_0000;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct OpenFileNameW {
    pub l_struct_size: u32,
    pub hwnd_owner: HWND,
    pub h_instance: usize,
    pub lpstr_filter: *const u16,
    pub lpstr_custom_filter: *mut u16,
    pub n_max_cust_filter: u32,
    pub n_filter_index: u32,
    pub lpstr_file: *mut u16,
    pub n_max_file: u32,
    pub lpstr_file_title: *mut u16,
    pub n_max_file_title: u32,
    pub lpstr_initial_dir: *const u16,
    pub lpstr_title: *const u16,
    pub flags: u32,
    pub n_file_offset: u16,
    pub n_file_extension: u16,
    pub lpstr_def_ext: *const u16,
    pub l_cust_data: usize,
    pub lpfn_hook: usize,
    pub lp_template_name: *const u16,
    pub pv_reserved: usize,
    pub dw_reserved: u32,
    pub flags_ex: u32,
}

impl Default for OpenFileNameW {
    fn default() -> Self {
        unsafe { std::mem::zeroed() }
    }
}

#[must_use]
pub fn utf16_filter(s: &str) -> Vec<u16> {
    let mut u: Vec<u16> = s.encode_utf16().collect();
    u.push(0);
    u
}

#[must_use]
pub fn json_bundle_filter() -> Vec<u16> {
    utf16_filter("Potflix metadata (*.json)\x00*.json\x00All files (*.*)\x00*.*\x00")
}

#[must_use]
pub fn desktop_dir() -> String {
    std::env::var("USERPROFILE")
        .ok()
        .filter(|h| !h.is_empty())
        .map_or_else(String::new, |h| {
            Path::new(&h).join("Desktop").to_string_lossy().into_owned()
        })
}

#[must_use]
pub fn confirm_clear(owner: HWND, title: &str, text: &str) -> bool {
    let t = crate::win32::utf16_z(text);
    let c = crate::win32::utf16_z(title);
    let r = unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
            owner,
            t.as_ptr(),
            c.as_ptr(),
            MB_YESNO | MB_ICONWARNING,
        )
    };
    r == IDYES
}

#[must_use]
pub fn clear_metadata_confirm_text() -> &'static str {
    "Delete resolved metadata entries and saved search answers? Artwork blobs, your folders and the file index are kept."
}

#[must_use]
pub fn clear_index_confirm_text() -> &'static str {
    "Delete the file index? The next scan re-walks every folder. Your folders and the cached metadata are kept."
}

fn fill_file_buffer(file: &mut [u16], name: &str) {
    let u: Vec<u16> = name.encode_utf16().take(file.len() - 1).collect();
    file[..u.len()].copy_from_slice(&u);
}

#[must_use]
#[allow(clippy::field_reassign_with_default)]
pub fn save_bundle_dialog(owner: HWND) -> String {
    let filter = json_bundle_filter();
    let mut file = vec![0u16; 260];
    fill_file_buffer(&mut file, &export_default_name_now());
    let init = desktop_dir();
    let iu = crate::win32::utf16_z(&init);
    let title = crate::win32::utf16_z("Export Potflix metadata");
    let def_ext = crate::win32::utf16_z("json");
    let mut ofn = OpenFileNameW::default();
    ofn.l_struct_size = std::mem::size_of::<OpenFileNameW>() as u32;
    ofn.hwnd_owner = owner;
    ofn.lpstr_filter = filter.as_ptr();
    ofn.lpstr_file = file.as_mut_ptr();
    ofn.n_max_file = file.len() as u32;
    ofn.lpstr_initial_dir = if init.is_empty() {
        std::ptr::null()
    } else {
        iu.as_ptr()
    };
    ofn.lpstr_title = title.as_ptr();
    ofn.flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST | OFN_OVERWRITEPROMPT;
    ofn.lpstr_def_ext = def_ext.as_ptr();
    call_file_dialog_with(ofn, true)
}

#[must_use]
#[allow(clippy::field_reassign_with_default)]
pub fn open_bundle_dialog(owner: HWND) -> String {
    let filter = json_bundle_filter();
    let mut file = vec![0u16; 260];
    let init = desktop_dir();
    let iu = crate::win32::utf16_z(&init);
    let title = crate::win32::utf16_z("Import Potflix metadata");
    let mut ofn = OpenFileNameW::default();
    ofn.l_struct_size = std::mem::size_of::<OpenFileNameW>() as u32;
    ofn.hwnd_owner = owner;
    ofn.lpstr_filter = filter.as_ptr();
    ofn.lpstr_file = file.as_mut_ptr();
    ofn.n_max_file = file.len() as u32;
    ofn.lpstr_initial_dir = if init.is_empty() {
        std::ptr::null()
    } else {
        iu.as_ptr()
    };
    ofn.lpstr_title = title.as_ptr();
    ofn.flags = OFN_EXPLORER | OFN_NOCHANGEDIR | OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST;
    call_file_dialog_with(ofn, false)
}

fn call_file_dialog_with(mut ofn: OpenFileNameW, save: bool) -> String {
    let r = unsafe {
        let p = std::ptr::from_mut(&mut ofn).cast::<OPENFILENAMEW>();
        if save {
            GetSaveFileNameW(p)
        } else {
            GetOpenFileNameW(p)
        }
    };
    if r == 0 {
        return String::new();
    }
    let file = unsafe { std::slice::from_raw_parts(ofn.lpstr_file, ofn.n_max_file as usize) };
    let end = file.iter().position(|&c| c == 0).unwrap_or(file.len());
    String::from_utf16_lossy(&file[..end])
}

const STARTUP_RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_RUN_VALUE: &str = "Potflix";

pub const AUTOSTART_ARG: &str = "--minimized";

#[must_use]
pub fn startup_command_for(exe: &str) -> String {
    format!("\"{exe}\" {AUTOSTART_ARG}")
}

#[must_use]
pub fn startup_value_for(exe: &str) -> String {
    format!("\"{exe}\"")
}

#[must_use]
pub fn startup_value_enabled(got: &str, exe: &str) -> bool {
    got == startup_command_for(exe) || got == startup_value_for(exe)
}

#[must_use]
pub fn has_arg(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

#[must_use]
pub fn launched_via_autostart(args: &[String]) -> bool {
    has_arg(args, AUTOSTART_ARG)
}

#[must_use]
pub fn should_show_main_window(args: &[String]) -> bool {
    !launched_via_autostart(args)
}

#[must_use]
pub fn startup_exe_path() -> String {
    std::env::current_exe()
        .ok()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(String::new, |p| p.to_string_lossy().into_owned())
}

#[must_use]
pub fn metadata_dir() -> String {
    metadata_dir_path().to_string_lossy().into_owned()
}

#[must_use]
pub fn scan_index_path_buf() -> PathBuf {
    base_dir().join(app_support::config::SCAN_INDEX_FILE_NAME)
}

pub fn scan_index_path() -> String {
    scan_index_path_buf().to_string_lossy().into_owned()
}

fn open_run_key(access: u32) -> Option<windows_sys::Win32::System::Registry::HKEY> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, RegOpenKeyExW};
    let sub = crate::win32::utf16_z(STARTUP_RUN_SUBKEY);
    let mut hk: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    let r = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut hk) };
    if r != 0 || hk.is_null() {
        None
    } else {
        Some(hk)
    }
}

fn read_startup_value() -> Option<String> {
    use windows_sys::Win32::System::Registry::{REG_SZ, RegQueryValueExW};
    let hk = open_run_key(windows_sys::Win32::System::Registry::KEY_QUERY_VALUE)?;
    let name = crate::win32::utf16_z(STARTUP_RUN_VALUE);
    let mut typ = 0u32;
    let mut size = 0u32;
    let r = unsafe {
        RegQueryValueExW(
            hk,
            name.as_ptr(),
            std::ptr::null(),
            &mut typ,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if r != 0 || typ != REG_SZ || size == 0 || size > 4096 {
        unsafe { windows_sys::Win32::System::Registry::RegCloseKey(hk) };
        return None;
    }
    let mut buf = vec![0u16; size as usize / 2 + 1];
    let r = unsafe {
        RegQueryValueExW(
            hk,
            name.as_ptr(),
            std::ptr::null(),
            &mut typ,
            buf.as_mut_ptr().cast::<u8>(),
            &mut size,
        )
    };
    unsafe { windows_sys::Win32::System::Registry::RegCloseKey(hk) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..end]))
}

#[must_use]
pub fn query_startup_enabled() -> bool {
    let exe = startup_exe_path();
    if exe.is_empty() {
        return false;
    }
    read_startup_value().is_some_and(|got| startup_value_enabled(&got, &exe))
}

pub fn sync_startup_cache(cfg_path: &Path) -> bool {
    sync_startup_cache_with(cfg_path, query_startup_enabled())
}

pub fn sync_startup_cache_with(cfg_path: &Path, enabled: bool) -> bool {
    if let Ok(mut cfg) = app_support::config::load_config_for_update(cfg_path)
        && cfg.start_with_windows != enabled
    {
        cfg.start_with_windows = enabled;
        let _ = app_support::config::save_config_to(cfg_path, &cfg);
    }
    enabled
}

pub fn set_startup_enabled(on: bool) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{
        KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegSetValueExW,
    };
    let hk =
        open_run_key(KEY_SET_VALUE).ok_or_else(|| "startup: cannot open Run key".to_string())?;
    let name = crate::win32::utf16_z(STARTUP_RUN_VALUE);
    if !on {
        let r = unsafe { RegDeleteValueW(hk, name.as_ptr()) };
        unsafe { RegCloseKey(hk) };
        if r != 0 && r != 2 {
            return Err(format!("startup: cannot delete Run value ({r})"));
        }
        return Ok(());
    }
    let exe = startup_exe_path();
    if exe.is_empty() {
        unsafe { RegCloseKey(hk) };
        return Err("startup: cannot resolve exe path".to_string());
    }
    let mut data: Vec<u16> = startup_command_for(&exe).encode_utf16().collect();
    data.push(0);
    data.push(0);
    let r = unsafe {
        RegSetValueExW(
            hk,
            name.as_ptr(),
            0,
            REG_SZ,
            data.as_ptr().cast::<u8>(),
            (data.len() * 2) as u32,
        )
    };
    unsafe { RegCloseKey(hk) };
    if r != 0 {
        return Err(format!("startup: cannot write Run value ({r})"));
    }
    Ok(())
}

pub fn on_open_log_folder() {
    let dir = crate::win32::utf16_z(&app_support::debuglog::exe_dir_or_dot().to_string_lossy());
    let op = crate::win32::utf16_z("open");
    unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            dir.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            crate::window::SW_SHOW_NORMAL,
        );
    }
    crate::window::app_logf("startup: opened log folder");
}

#[must_use]
pub fn browse_for_folder(owner: HWND) -> String {
    use windows_sys::Win32::UI::Shell::{SHBrowseForFolderW, SHGetPathFromIDListW};
    let mut display = [0u16; 260];
    let title = crate::win32::utf16_z("Choose a media folder");
    let bi = crate::win32::BrowseInfoW {
        hwnd_owner: owner as usize,
        pidl_root: 0,
        display_name: display.as_mut_ptr(),
        title: title.as_ptr(),
        flags: crate::win32::BIF_RETURN_ONLY_FS_DIRS | crate::win32::BIF_NEW_DIALOG_STYLE,
        _pad0: 0,
        callback: 0,
        l_param: 0,
        image: 0,
        _pad1: 0,
    };
    unsafe {
        let bi_ptr = std::ptr::from_ref(&bi).cast::<windows_sys::Win32::UI::Shell::BROWSEINFOW>();
        let pidl = SHBrowseForFolderW(bi_ptr);
        if pidl.is_null() {
            return String::new();
        }
        let mut path = [0u16; 260];
        let r = SHGetPathFromIDListW(pidl, path.as_mut_ptr());
        crate::win32::CoTaskMemFree(pidl.cast::<core::ffi::c_void>() as *const core::ffi::c_void);
        if r == 0 {
            return String::new();
        }
        let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
        String::from_utf16_lossy(&path[..end])
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;

    struct Scratch {
        dir: std::path::PathBuf,
    }
    impl Scratch {
        fn new(tag: &str) -> Self {
            let n = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir =
                std::env::temp_dir().join(format!("potflix-win-{tag}-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir }
        }
        fn path(&self) -> &std::path::Path {
            &self.dir
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn seed_sixteen_hex(dir: &std::path::Path, key: &str, schema: i32, media: &str) -> String {
        let name = metadata::cache::cache_file_name_for(key);
        let body = format!(r#"{{"key":"{key}","schema":{schema},"media":{media}}}"#);
        std::fs::write(dir.join(&name), body).unwrap();
        name
    }

    #[test]
    fn export_default_name_formats() {
        assert_eq!(
            export_default_name_ymd(2026, 10, 9),
            "potflix-metadata-2026-10-09.json"
        );
    }

    #[test]
    fn import_bundle_status_summary() {
        let st = bundle::ImportStats {
            added: 2,
            present: 5,
            skipped_schema: 1,
            invalid: 3,
            total: 11,
        };
        assert_eq!(
            import_bundle_status(&st),
            "Imported: 2 added, 5 already present, 4 skipped"
        );
        assert_eq!(
            import_bundle_status(&bundle::ImportStats::default()),
            "Imported: 0 added, 0 already present, 0 skipped"
        );
    }

    #[test]
    fn clear_export_status_strings() {
        assert_eq!(
            clear_cache_status(383, 716),
            "Cleared 383 cached titles - 716 folder records"
        );
        let got = export_bundle_status(3, r"C:\Users\x\Desktop\potflix-metadata-2026-10-09.json");
        assert!(got.starts_with("Exported 3 titles -> "), "{got}");
    }

    #[test]
    fn startup_toggle_label_text() {
        assert_eq!(startup_toggle_label(true), "[x] Start with Windows");
        assert_eq!(startup_toggle_label(false), "[ ] Start with Windows");
    }

    #[test]
    fn startup_value_for_quotes_exe() {
        let exe = r"C:\Program Files\Potflix\potflix.exe";
        assert_eq!(startup_value_for(exe), format!("\"{exe}\""));
    }

    #[test]
    fn bundle_rule_tracks_metadata() {
        let scratch = Scratch::new("bundle-rule");
        let dir = scratch.path();
        let key = "movie|tracked|2001";
        let name = metadata::cache::cache_file_name_for(key);
        assert_eq!(name.len(), 16 + ".json".len());
        assert!(name.ends_with(".json"));
        std::fs::write(
            dir.join(&name),
            format!(
                r#"{{"key":"{key}","schema":{},"media":{{"title":"T"}}}}"#,
                metadata::cache::CACHE_SCHEMA
            ),
        )
        .unwrap();
        assert_eq!(bundle::count(&dir.to_string_lossy()).unwrap(), 1);
        assert_eq!(bundle::clear(&dir.to_string_lossy()).unwrap(), 1);
    }

    #[test]
    fn metadata_dir_and_scan_index_path_conventions() {
        let meta = metadata_dir();
        assert!(
            Path::new(&meta).ends_with(std::path::Path::new("Potflix").join("meta")),
            "{meta}"
        );
        let idx = scan_index_path();
        assert!(
            Path::new(&idx).ends_with(std::path::Path::new("Potflix").join("scanindex.json")),
            "{idx}"
        );
    }

    fn seed_fresh_base(base: &std::path::Path) {
        std::fs::create_dir_all(base.join("meta").join("artwork").join("sub")).unwrap();
        for rel in [
            "meta.idx",
            "meta.idx.bak",
            "search-cache.json",
            "search-cache.json.tmp",
            "config.json",
            "overrides.json",
            "scanindex.json",
            "library.idx",
        ] {
            std::fs::write(base.join(rel), b"seed").unwrap();
        }
        std::fs::write(base.join("meta").join("0123456789abcdef.json"), b"{}").unwrap();
        std::fs::write(base.join("meta").join("keep.txt"), b"keep").unwrap();
        std::fs::write(base.join("meta").join("artwork").join("a.img"), b"img").unwrap();
        std::fs::write(
            base.join("meta").join("artwork").join("sub").join("b.img"),
            b"img",
        )
        .unwrap();
    }

    #[test]
    fn base_dir_from_marker_lad_and_fallback() {
        let exe = Path::new(r"C:\dev");
        let lad = Path::new(r"C:\Users\x\AppData\Local");
        assert_eq!(
            base_dir_from(exe, true, Some(lad)),
            Path::new(r"C:\dev").join("potflix-data"),
            "marker beside the exe isolates the install"
        );
        assert_eq!(
            base_dir_from(exe, false, Some(lad)),
            lad.join("Potflix"),
            "no marker keeps %LOCALAPPDATA%\\Potflix"
        );
        assert_eq!(
            base_dir_from(exe, false, None),
            Path::new(r"C:\dev").join("Potflix"),
            "no marker and no LOCALAPPDATA keeps the exe/Potflix fallback"
        );
        assert_eq!(
            base_dir_from(exe, false, Some(Path::new(""))),
            Path::new(r"C:\dev").join("Potflix"),
            "empty LOCALAPPDATA is the fallback too"
        );
    }

    #[test]
    fn fresh_wipe_removes_only_caches_and_preserves_sentinels() {
        let scratch = Scratch::new("fresh-wipe");
        let exe_dir = scratch.path().join("exe");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(exe_dir.join(FRESH_INSTALL_MARKER), b"").unwrap();
        let base = base_dir_from(&exe_dir, true, None);
        seed_fresh_base(&base);

        assert!(
            wipe_fresh_cache_if_marker(&exe_dir, None),
            "marker present: wipe runs"
        );
        for rel in [
            "meta.idx",
            "meta.idx.bak",
            "search-cache.json",
            "search-cache.json.tmp",
        ] {
            assert!(!base.join(rel).exists(), "cache removed: {rel}");
        }
        assert!(
            !base.join("meta").join("artwork").exists(),
            "artwork cache removed"
        );
        assert!(
            !base.join("meta").join("0123456789abcdef.json").exists(),
            "legacy meta entry removed"
        );
        for rel in [
            "config.json",
            "overrides.json",
            "scanindex.json",
            "library.idx",
        ] {
            assert!(base.join(rel).exists(), "sentinel preserved: {rel}");
        }
        assert!(
            base.join("meta").join("keep.txt").exists(),
            "non-cache meta files are preserved"
        );
    }

    #[test]
    fn no_marker_means_no_wipe_and_prod_paths_stay() {
        let scratch = Scratch::new("fresh-nowipe");
        let exe_dir = scratch.path().join("exe");
        let lad = scratch.path().join("lad");
        std::fs::create_dir_all(&exe_dir).unwrap();
        let base = base_dir_from(&exe_dir, false, Some(&lad));
        seed_fresh_base(&base);

        assert!(!fresh_marker_present_at(&exe_dir));
        assert!(
            !wipe_fresh_cache_if_marker(&exe_dir, Some(&lad)),
            "no marker: nothing is wiped"
        );
        for rel in [
            "meta.idx",
            "search-cache.json",
            "config.json",
            "overrides.json",
        ] {
            assert!(base.join(rel).exists(), "untouched without marker: {rel}");
        }
        assert!(
            base.join("meta").join("artwork").join("a.img").exists(),
            "artwork untouched without marker"
        );
    }
    #[test]
    fn startup_registry_is_source_of_truth_for_config_cache() {
        let scratch = Scratch::new("startup-truth");
        let path = scratch.path().join("config.json");
        let stale = app_support::config::Config {
            dirs: vec![r"C:\Media".into()],
            ..app_support::config::Config::default()
        };
        app_support::config::save_config_to(&path, &stale).unwrap();
        assert!(sync_startup_cache_with(&path, true));
        let cached = app_support::config::load_config_from(&path).unwrap();
        assert!(cached.start_with_windows, "cache follows the registry");
        assert_eq!(cached.dirs, vec![r"C:\Media".to_string()], "dirs kept");

        assert!(!sync_startup_cache_with(&path, false));
        assert!(
            !app_support::config::load_config_from(&path)
                .unwrap()
                .start_with_windows
        );
        let fresh = scratch.path().join("fresh.json");
        assert!(sync_startup_cache_with(&fresh, true));
        assert!(
            app_support::config::load_config_from(&fresh)
                .unwrap()
                .start_with_windows
        );
    }

    #[test]
    fn config_start_with_windows_round_trip() {
        let scratch = Scratch::new("cfg-round-trip");
        let path = scratch.path().join("Potflix").join("config.json");
        let want = app_support::config::Config {
            dirs: vec![r"C:\Media".into()],
            start_with_windows: true,
            ..app_support::config::Config::default()
        };
        app_support::config::save_config_to(&path, &want).unwrap();
        let got = app_support::config::load_config_from(&path).unwrap();
        assert!(got.start_with_windows);
        assert_eq!(got.dirs.len(), 1);

        let legacy = scratch.path().join("legacy.json");
        std::fs::write(&legacy, r#"{"dirs":[]}"#).unwrap();
        let old = app_support::config::load_config_from(&legacy).unwrap();
        assert!(!old.start_with_windows);
    }

    #[test]
    fn clear_library_cache_core() {
        let scratch = Scratch::new("clear-lib");
        let meta = scratch.path().join("meta");
        std::fs::create_dir_all(&meta).unwrap();
        seed_sixteen_hex(
            &meta,
            "movie|alpha|2001",
            metadata::cache::CACHE_SCHEMA,
            r#"{"title":"Alpha"}"#,
        );
        seed_sixteen_hex(
            &meta,
            "movie|beta|2002",
            metadata::cache::CACHE_SCHEMA,
            r#"{"title":"Beta"}"#,
        );
        std::fs::write(meta.join("notes.json"), r#"{"keep":true}"#).unwrap();

        let idx_path = scratch.path().join("scanindex.json");
        let idx = idx_path.to_string_lossy().into_owned();
        let meta_s = meta.to_string_lossy().into_owned();
        {
            let ix = library::scanindex::load_scan_index(&idx);
            ix.record(
                r"C:\Media",
                "fp",
                metadata::cache::CACHE_SCHEMA,
                &["k1".to_string()],
            );
            ix.save(&idx).unwrap();
        }

        let (titles, records, err) = clear_library_cache(&meta_s, &idx);
        assert!(err.is_ok(), "{err:?}");
        assert_eq!((titles, records), (2, 1));
        assert!(!idx_path.exists(), "scan index file was not deleted");
        assert_eq!(
            std::fs::read_to_string(meta.join("notes.json")).unwrap(),
            r#"{"keep":true}"#
        );
        assert_eq!(bundle::count(&meta_s).unwrap(), 0);

        let (_, _, err) = clear_library_cache(&meta_s, &idx);
        assert!(err.is_ok(), "missing index must not error");
    }

    #[test]
    fn clear_metadata_cache_drops_answers_but_keeps_artwork() {
        let scratch = Scratch::new("clear-meta-search");
        let meta = scratch.path().join("meta");
        std::fs::create_dir_all(&meta).unwrap();
        let meta_s = meta.to_string_lossy().into_owned();
        let key = "the office|2005|series";
        metadata::cache::cache_put_raw(
            &meta_s,
            key,
            format!(
                "{{\"key\":\"{key}\",\"schema\":{},\"media\":{{\"title\":\"The Office\"}}}}",
                metadata::cache::CACHE_SCHEMA
            )
            .as_bytes(),
        )
        .unwrap();
        assert!(
            metadata::cache::cache_has(&meta_s, key),
            "fixture: stored entry"
        );

        let url = "https://example.com/office-poster.bmp";
        let blob = crate::artwork::cache_path(url)
            .file_name()
            .map(std::ffi::OsStr::to_os_string)
            .map(|name| meta.join("artwork").join(name))
            .unwrap();
        std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
        std::fs::write(&blob, b"seeded cover bytes").unwrap();
        assert!(blob.is_file(), "fixture: artwork blob under meta");

        let path = scratch.path().join("search-cache.json");
        let rows = [metadata::Candidate {
            kind: metadata::Kind::SERIES,
            title: "The Office (2005)".to_string(),
            year: 2005,
            provider: "tvmaze".to_string(),
            provider_id: "tvmaze-office".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 188,
        }];
        let mut cache = metadata::SearchCache::load_from(&path);
        cache.put(key, &rows, &[]).expect("seed the picker cache");
        assert!(
            metadata::SearchCache::load_from(&path).get(key).is_some(),
            "fixture: the picker cache holds one saved answer"
        );

        clear_metadata_cache(&meta_s, &path).expect("ClearMetadataCache");

        assert!(
            !metadata::cache::cache_has(&meta_s, key),
            "resolved metadata entries must be dropped"
        );
        assert!(
            metadata::SearchCache::load_from(&path).get(key).is_none(),
            "the picker still serves its saved answer after Clear metadata"
        );
        assert!(
            blob.is_file() && std::fs::read(&blob).unwrap() == b"seeded cover bytes",
            "Clear metadata must keep artwork blobs and their bytes"
        );
    }

    #[test]
    fn export_import_cores_round_trip() {
        let src = Scratch::new("export-src");
        seed_sixteen_hex(
            src.path(),
            "movie|alpha|2001",
            metadata::cache::CACHE_SCHEMA,
            r#"{"title":"Alpha"}"#,
        );
        seed_sixteen_hex(
            src.path(),
            "series|beta|2020|2",
            metadata::cache::CACHE_SCHEMA,
            r#"{"title":"Beta"}"#,
        );

        let dest_dir = Scratch::new("export-dest");
        let dest = dest_dir.path().join(export_default_name_now());
        let dest_s = dest.to_string_lossy().into_owned();
        let n = export_bundle_to(
            &src.path().to_string_lossy(),
            &dest_s,
            metadata::cache::CACHE_SCHEMA,
            APP_VERSION,
        )
        .unwrap();
        assert_eq!(n, 2);

        let dst = Scratch::new("import-dst");
        let dst_s = dst.path().to_string_lossy().into_owned();
        let st = import_bundle_from(&dst_s, &dest_s, metadata::cache::CACHE_SCHEMA).unwrap();
        assert_eq!((st.added, st.total, st.present), (2, 2, 0));
        let again = import_bundle_from(&dst_s, &dest_s, metadata::cache::CACHE_SCHEMA).unwrap();
        assert_eq!((again.added, again.present), (0, 2));
        assert_eq!(bundle::count(&dst_s).unwrap(), 2);

        let nope = Scratch::new("import-nope").path().join("nope.json");
        assert!(
            import_bundle_from(
                &dst_s,
                &nope.to_string_lossy(),
                metadata::cache::CACHE_SCHEMA
            )
            .is_err()
        );
    }

    #[test]
    fn on_select_scan_speed_applies_live() {
        let scratch = Scratch::new("scan-speed");
        let cfg = scratch.path().join("Potflix").join("config.json");
        for profile in [
            app_support::config::SCAN_SPEED_GENTLE,
            app_support::config::SCAN_SPEED_BALANCED,
            app_support::config::SCAN_SPEED_TURBO,
        ] {
            let status = on_select_scan_speed(&cfg, profile).unwrap();
            assert_eq!(
                metadata_http::current_rate_profile(),
                profile,
                "live profile after selecting {profile}"
            );
            assert_eq!(
                status,
                format!("Scan speed: {}", scan_segment_label(profile))
            );
            let saved = app_support::config::load_config_from(&cfg).unwrap();
            assert_eq!(saved.scan_speed, profile, "persisted {profile}");
        }
        assert_eq!(
            on_select_scan_speed(&cfg, " GENTLE ").unwrap(),
            "Scan speed: Gentle"
        );
        assert_eq!(metadata_http::current_rate_profile(), "gentle");
    }

    #[test]
    fn json_bundle_filter_encoding() {
        let f = json_bundle_filter();
        assert!(f.len() >= 4 && f[f.len() - 1] == 0 && f[f.len() - 2] == 0);
        let nuls = f.iter().filter(|&&u| u == 0).count();
        assert!(nuls >= 4, "filter holds {nuls} NULs");
    }

    #[test]
    fn open_file_name_w_matches_binding_size() {
        assert_eq!(
            std::mem::size_of::<OpenFileNameW>(),
            std::mem::size_of::<OPENFILENAMEW>()
        );
    }

    #[test]
    fn launched_via_autostart_flag() {
        assert!(!launched_via_autostart(&["potflix.exe".to_string()]));
        assert!(launched_via_autostart(&[
            "potflix.exe".to_string(),
            AUTOSTART_ARG.to_string()
        ]));
    }

    #[test]
    fn should_show_main_window_policy() {
        assert!(should_show_main_window(&["potflix.exe".to_string()]));
        assert!(!should_show_main_window(&[
            "potflix.exe".to_string(),
            AUTOSTART_ARG.to_string()
        ]));
    }

    #[test]
    fn startup_command_for_flagged() {
        let exe = r"C:\Program Files\Potflix\potflix.exe";
        assert_eq!(
            startup_command_for(exe),
            format!("\"{exe}\" {AUTOSTART_ARG}")
        );
    }

    #[test]
    fn startup_value_enabled_tolerant() {
        let exe = r"C:\Program Files\Potflix\potflix.exe";
        assert!(startup_value_enabled(&startup_command_for(exe), exe));
        assert!(startup_value_enabled(&startup_value_for(exe), exe));
        assert!(!startup_value_enabled(r#""C:\Other\app.exe""#, exe));
        assert!(!startup_value_enabled("", exe));
    }
}
