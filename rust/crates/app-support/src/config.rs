use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Deserializer, Serialize};

use crate::debuglog::exe_dir_or_dot;

pub const CONFIG_DIR_NAME: &str = "Potflix";

pub const CONFIG_FILE_NAME: &str = "config.json";

pub const META_DIR_NAME: &str = "meta";

pub const SCAN_INDEX_FILE_NAME: &str = "scanindex.json";

pub const LOCAL_APP_DATA_ENV: &str = "LOCALAPPDATA";

pub const SCAN_SPEED_TURBO: &str = "turbo";

pub const SCAN_SPEED_BALANCED: &str = "balanced";

pub const SCAN_SPEED_GENTLE: &str = "gentle";

pub const THEME_AMOLED: &str = "amoled";

pub const THEME_DARK: &str = "dark";

pub use presence::cardspec::{
    CARD_DETAILS_DEFAULT, CARD_DETAILS_SERIES, CARD_DETAILS_TITLE, CARD_STATE_DEFAULT,
    CARD_STATE_NONE, CARD_STATE_SYNOPSIS, CARD_STATE_TAG, CardSpec, default_card_spec,
};

pub trait CardSpecStore {
    fn is_empty(&self) -> bool;
}

impl CardSpecStore for CardSpec {
    fn is_empty(&self) -> bool {
        self.details.is_empty() && self.state.is_empty()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardKind {
    #[default]
    Series,
    Movie,
}

impl CardKind {
    pub fn is_movie(self) -> bool {
        matches!(self, CardKind::Movie)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CardLine {
    #[default]
    Details,
    State,
}

fn is_default_card_spec(spec: &CardSpec) -> bool {
    spec.is_default()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSpecs {
    #[serde(
        default,
        deserialize_with = "de::opt_spec",
        skip_serializing_if = "is_default_card_spec"
    )]
    pub series: CardSpec,
    #[serde(
        default,
        deserialize_with = "de::opt_spec",
        skip_serializing_if = "is_default_card_spec"
    )]
    pub movie: CardSpec,
}

impl CardSpecs {
    pub fn for_kind(&self, kind: CardKind) -> CardSpec {
        match kind {
            CardKind::Series => self.series.normalized(),
            CardKind::Movie => self.movie.normalized(),
        }
    }

    pub fn is_default(&self) -> bool {
        self.series.is_default() && self.movie.is_default()
    }

    pub fn set_line(&mut self, kind: CardKind, line: CardLine, id: &str) -> bool {
        let normalized_id = match line {
            CardLine::Details => {
                CardSpec {
                    details: id.to_string(),
                    state: CARD_STATE_DEFAULT.to_string(),
                }
                .normalized()
                .details
            }
            CardLine::State => {
                CardSpec {
                    details: CARD_DETAILS_DEFAULT.to_string(),
                    state: id.to_string(),
                }
                .normalized()
                .state
            }
        };
        let target = match kind {
            CardKind::Series => &mut self.series,
            CardKind::Movie => &mut self.movie,
        };
        let current = match line {
            CardLine::Details => &target.details,
            CardLine::State => &target.state,
        };
        if *current == normalized_id {
            return false;
        }
        match line {
            CardLine::Details => target.details = normalized_id,
            CardLine::State => target.state = normalized_id,
        }
        true
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default, deserialize_with = "de::dirs")]
    pub dirs: Vec<String>,
    #[serde(default, deserialize_with = "de::boolean")]
    pub start_with_windows: bool,
    #[serde(default, deserialize_with = "de::string")]
    pub scan_speed: String,
    #[serde(default, deserialize_with = "de::card")]
    pub card: CardSpecs,
    #[serde(
        default,
        deserialize_with = "de::theme",
        skip_serializing_if = "is_default_theme"
    )]
    pub theme: String,
}

fn is_default_theme(value: &str) -> bool {
    normalize_theme(value) == THEME_AMOLED
}

mod de {
    use super::{CardSpec, CardSpecs, Deserialize, Deserializer, default_card_spec};

    pub fn dirs<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<String>, D::Error> {
        Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
    }

    pub fn boolean<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
        Ok(Option::<bool>::deserialize(deserializer)?.unwrap_or(false))
    }

    pub fn string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
    }

    pub fn theme<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
        Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
    }

    pub fn opt_spec<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CardSpec, D::Error> {
        Ok(Option::<CardSpec>::deserialize(deserializer)?.unwrap_or_default())
    }

    fn nested_spec(value: &serde_json::Value) -> Result<CardSpec, serde_json::Error> {
        if value.is_null() {
            return Ok(CardSpec::default());
        }
        serde_json::from_value::<CardSpec>(value.clone())
    }

    pub fn card<'de, D: Deserializer<'de>>(deserializer: D) -> Result<CardSpecs, D::Error> {
        use serde::de::Error as _;
        let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
        let Some(value) = opt else {
            return Ok(CardSpecs::default());
        };
        let serde_json::Value::Object(map) = &value else {
            return Err(D::Error::custom("invalid type for card"));
        };
        if map.contains_key("series") || map.contains_key("movie") {
            let series = map
                .get("series")
                .map(nested_spec)
                .transpose()
                .map_err(D::Error::custom)?
                .unwrap_or_default();
            let movie = map
                .get("movie")
                .map(nested_spec)
                .transpose()
                .map_err(D::Error::custom)?
                .unwrap_or_default();
            return Ok(CardSpecs {
                series: series.migrated(),
                movie: movie.migrated(),
            });
        }
        if map.contains_key("details") || map.contains_key("state") {
            let flat: CardSpec = serde_json::from_value(value).map_err(D::Error::custom)?;
            return Ok(CardSpecs {
                series: flat.normalized().migrated(),
                movie: default_card_spec(),
            });
        }
        Ok(CardSpecs::default())
    }
}

pub fn normalize_scan_speed(speed: &str) -> &'static str {
    match speed.trim().to_lowercase().as_str() {
        SCAN_SPEED_TURBO => SCAN_SPEED_TURBO,
        SCAN_SPEED_BALANCED => SCAN_SPEED_BALANCED,
        SCAN_SPEED_GENTLE => SCAN_SPEED_GENTLE,
        _ => SCAN_SPEED_TURBO,
    }
}

pub fn normalize_theme(theme: &str) -> &'static str {
    match theme.trim().to_lowercase().as_str() {
        THEME_DARK => THEME_DARK,
        THEME_AMOLED => THEME_AMOLED,
        _ => THEME_AMOLED,
    }
}

impl Config {
    pub fn effective_scan_speed(&self) -> &'static str {
        normalize_scan_speed(&self.scan_speed)
    }

    pub fn effective_card_spec(&self) -> CardSpec {
        self.card.for_kind(CardKind::Series)
    }

    pub fn effective_card_specs(&self) -> CardSpecs {
        CardSpecs {
            series: self.card.series.normalized(),
            movie: self.card.movie.normalized(),
        }
    }

    pub fn set_card_spec(&mut self, details: &str, state: &str) -> bool {
        let normalized = CardSpec {
            details: details.to_string(),
            state: state.to_string(),
        }
        .normalized();
        let next = CardSpecs {
            series: normalized.clone(),
            movie: normalized,
        };
        if self.card == next {
            return false;
        }
        self.card = next;
        true
    }

    pub fn set_card_line(&mut self, kind: CardKind, line: CardLine, id: &str) -> bool {
        self.card.set_line(kind, line, id)
    }

    pub fn set_scan_speed(&mut self, speed: &str) -> bool {
        let normalized = normalize_scan_speed(speed);
        if self.scan_speed == normalized {
            return false;
        }
        self.scan_speed = normalized.to_string();
        true
    }

    pub fn effective_theme(&self) -> &'static str {
        normalize_theme(&self.theme)
    }

    pub fn set_theme(&mut self, theme: &str) -> bool {
        let normalized = normalize_theme(theme);
        if self.theme == normalized {
            return false;
        }
        self.theme = normalized.to_string();
        true
    }

    pub fn add_dir(&mut self, dir: &str) -> bool {
        let dir = dir.trim();
        if dir.is_empty() {
            return false;
        }
        if self
            .dirs
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(dir))
        {
            return false;
        }
        self.dirs.push(dir.to_string());
        true
    }

    pub fn remove_dir(&mut self, dir: &str) -> bool {
        if let Some(index) = self
            .dirs
            .iter()
            .position(|existing| existing.eq_ignore_ascii_case(dir))
        {
            self.dirs.remove(index);
            return true;
        }
        false
    }
}

static LIVE_CARD_SPECS: LazyLock<Mutex<Option<CardSpecs>>> = LazyLock::new(|| Mutex::new(None));

pub fn set_live_card_specs(specs: CardSpecs) {
    *LIVE_CARD_SPECS.lock().unwrap_or_else(|e| e.into_inner()) = Some(specs);
}

pub fn live_card_specs() -> CardSpecs {
    LIVE_CARD_SPECS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

static LIVE_DISCORD_UP: LazyLock<Mutex<bool>> = LazyLock::new(|| Mutex::new(false));

pub fn set_live_discord_up(up: bool) {
    *LIVE_DISCORD_UP.lock().unwrap_or_else(|e| e.into_inner()) = up;
}

pub fn live_discord_up() -> bool {
    *LIVE_DISCORD_UP.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub raw_title: String,
    pub path: String,
}

static LIVE_NOW_PLAYING: LazyLock<Mutex<Option<NowPlaying>>> = LazyLock::new(|| Mutex::new(None));

pub fn set_live_now_playing(now: Option<NowPlaying>) {
    *LIVE_NOW_PLAYING.lock().unwrap_or_else(|e| e.into_inner()) = now;
}

pub fn live_now_playing() -> Option<NowPlaying> {
    LIVE_NOW_PLAYING
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn cache_root() -> Option<PathBuf> {
    std::env::var_os(LOCAL_APP_DATA_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn fresh_from(exe_dir: &Path, marker_present: bool) -> Option<PathBuf> {
    marker_present.then(|| exe_dir.join("potflix-data"))
}

fn fresh_data_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    fresh_from(dir, dir.join("potflix-fresh-install.txt").is_file())
}

fn potflix_dir() -> PathBuf {
    if let Some(fresh) = fresh_data_dir() {
        return fresh;
    }
    cache_root()
        .map(|root| root.join(CONFIG_DIR_NAME))
        .unwrap_or_else(|| exe_dir_or_dot().join(CONFIG_DIR_NAME))
}

pub fn config_path() -> PathBuf {
    if let Some(fresh) = fresh_data_dir() {
        return fresh.join(CONFIG_FILE_NAME);
    }
    cache_root()
        .map(|root| root.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME))
        .unwrap_or_else(|| exe_dir_or_dot().join(CONFIG_FILE_NAME))
}

pub fn metadata_dir() -> PathBuf {
    potflix_dir().join(META_DIR_NAME)
}

pub fn scan_index_path() -> PathBuf {
    if let Some(fresh) = fresh_data_dir() {
        return fresh.join(SCAN_INDEX_FILE_NAME);
    }
    cache_root()
        .map(|root| root.join(CONFIG_DIR_NAME).join(SCAN_INDEX_FILE_NAME))
        .unwrap_or_else(|| exe_dir_or_dot().join(SCAN_INDEX_FILE_NAME))
}

pub fn load_config_from(path: &Path) -> io::Result<Config> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                let _ = quarantine_corrupt_file(path);
            }
            return Err(err);
        }
    };
    let mut config: Config = match serde_json::from_slice(&data) {
        Ok(config) => config,
        Err(err) => {
            let _ = quarantine_corrupt_file(path);
            return Err(io::Error::new(io::ErrorKind::InvalidData, err));
        }
    };
    config.scan_speed = normalize_scan_speed(&config.scan_speed).to_string();
    if has_retired_fields(&data) {
        let _ = save_config_to(path, &config);
    }
    Ok(config)
}

pub fn load_config() -> Config {
    load_config_from(&config_path()).unwrap_or_default()
}

pub fn load_config_for_update(path: &Path) -> io::Result<Config> {
    match load_config_from(path) {
        Ok(config) => Ok(config),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(Config::default()),
        Err(err) => Err(err),
    }
}

pub fn save_config(config: &Config) -> io::Result<()> {
    save_config_to(&config_path(), config)
}

pub fn save_config_to(path: &Path, config: &Config) -> io::Result<()> {
    if std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        match std::fs::read(path) {
            Ok(data) => {
                if serde_json::from_slice::<Config>(&data).is_err() {
                    let _ = quarantine_corrupt_file(path);
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        format!("refusing to overwrite corrupt store: {}", path.display()),
                    ));
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => {
                let _ = quarantine_corrupt_file(path);
                return Err(err);
            }
        }
    }
    let mut out = config.clone();
    out.scan_speed = normalize_scan_speed(&out.scan_speed).to_string();
    out.theme = normalize_theme(&out.theme).to_string();
    out.card.series = out.card.series.migrated();
    out.card.movie = out.card.movie.migrated();

    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => PathBuf::from("."),
    };
    std::fs::create_dir_all(&dir)?;
    let data = serde_json::to_vec(&out).map_err(io::Error::other)?;

    let (temp_path, mut temp) = create_temp(&dir)?;
    if let Err(err) = temp.write_all(&data) {
        drop(temp);
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }
    if let Err(err) = temp.sync_all() {
        drop(temp);
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }
    drop(temp);
    if let Err(err) = std::fs::rename(&temp_path, path) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(err);
    }
    fsync_dir(&dir);
    Ok(())
}

fn fsync_dir(dir: &Path) {
    if let Ok(file) = File::open(dir) {
        let _ = file.sync_all();
    }
}

pub fn corrupt_backup_for(path: &Path) -> Option<PathBuf> {
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let prefix = format!("{name}.corrupt-");
    let mut hits: Vec<PathBuf> = std::fs::read_dir(parent)
        .ok()?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|candidate| {
            candidate
                .file_name()
                .is_some_and(|file| file.to_string_lossy().starts_with(&prefix))
        })
        .collect();
    hits.sort();
    hits.into_iter().next()
}

pub fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
    if let Some(existing) = corrupt_backup_for(path) {
        return Some(existing);
    }
    if !std::fs::metadata(path).is_ok_and(|meta| meta.is_file()) {
        return None;
    }
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty())?;
    let name = path.file_name()?.to_string_lossy().into_owned();
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis())
        .unwrap_or(0);
    let backup = parent.join(format!("{name}.corrupt-{millis}"));
    std::fs::rename(path, &backup).ok()?;
    Some(backup)
}

fn retired_field_names() -> [String; 2] {
    let prefix = "api";
    [format!("{prefix}_keys"), format!("{prefix}Key")]
}

pub fn has_retired_fields(data: &[u8]) -> bool {
    let Ok(object) = serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(data)
    else {
        return false;
    };
    retired_field_names()
        .iter()
        .any(|name| object.contains_key(name))
}

fn create_temp(dir: &Path) -> io::Result<(PathBuf, File)> {
    static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
    for _ in 0..64 {
        let sequence = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|since| since.subsec_nanos())
            .unwrap_or(0);
        let name = format!(".tmp-{}-{nanos}-{sequence}.json", std::process::id());
        let candidate = dir.join(name);
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(file) => return Ok((candidate, file)),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not create a unique temp file for the atomic write",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::Scratch;
    use std::sync::Mutex;

    static LIVE_SPECS_SERIAL: Mutex<()> = Mutex::new(());

    fn store_path(scratch: &Scratch) -> PathBuf {
        scratch.join("Potflix").join(CONFIG_FILE_NAME)
    }

    fn retired_fixture_names() -> [String; 2] {
        let prefix = "api";
        [format!("{prefix}_keys"), format!("{prefix}Key")]
    }

    fn quote_json(value: &str) -> String {
        let mut out = String::with_capacity(value.len() + 2);
        out.push('"');
        for ch in value.chars() {
            if ch == '"' || ch == '\\' {
                out.push('\\');
            }
            out.push(ch);
        }
        out.push('"');
        out
    }

    #[test]
    fn round_trip_preserves_dirs_and_scan_speed() {
        let scratch = Scratch::new("config-round-trip");
        let path = store_path(&scratch);
        let want = Config {
            dirs: vec![
                format!("{}:{}", 'C', r"\Media\Movies"),
                format!("{}:{}", 'D', r"\Shows"),
            ],
            scan_speed: SCAN_SPEED_BALANCED.to_string(),
            ..Config::default()
        };
        save_config_to(&path, &want).expect("saveConfigTo");
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(got, want);
    }

    #[test]
    fn corrupt_or_missing_yields_the_defaults() {
        let scratch = Scratch::new("config-corrupt");
        let missing = load_config_from(&scratch.join("nope.json"));
        assert!(missing.is_err(), "a missing file must report an error");
        assert_eq!(Config::default().dirs, Vec::<String>::new());

        let bad = scratch.write(CONFIG_FILE_NAME, "{not json");
        assert!(load_config_from(&bad).is_err(), "corrupt file must error");

        assert_eq!(
            load_config_from(&scratch.join("missing-store.json")).unwrap_or_default(),
            Config::default()
        );
    }

    #[test]
    fn corrupt_config_is_quarantined_and_save_refuses_to_clobber() {
        let scratch = Scratch::new("config-quarantine");
        for (tag, junk) in [("junk", "{not json"), ("wrong-type", r#"{"dirs":7}"#)] {
            let path = scratch.write(&format!("{tag}.json"), junk);
            assert!(
                load_config_from(&path).is_err(),
                "{tag}: corrupt file must error"
            );
            let backup = corrupt_backup_for(&path).expect("quarantine backup");
            assert_eq!(
                std::fs::read(&backup).expect("read backup"),
                junk.as_bytes(),
                "{tag}: the user's bytes survive in the backup"
            );
            assert!(!path.exists(), "{tag}: the corrupt file is moved aside");
            std::fs::write(&path, junk).expect("re-seed corrupt");
            assert!(load_config_from(&path).is_err());
            let backups: Vec<_> = std::fs::read_dir(scratch.path())
                .expect("read scratch")
                .filter_map(|entry| entry.ok().map(|entry| entry.path()))
                .filter(|p| {
                    p.file_name().is_some_and(|n| {
                        n.to_string_lossy()
                            .starts_with(&format!("{tag}.json.corrupt-"))
                    })
                })
                .collect();
            assert_eq!(
                backups.len(),
                1,
                "one quarantine, never stacked: {backups:?}"
            );

            let err = save_config_to(
                &path,
                &Config {
                    dirs: vec![r"C:\Media".to_string()],
                    ..Config::default()
                },
            )
            .expect_err("a write over corrupt bytes must refuse");
            assert!(
                err.to_string().contains("corrupt"),
                "the refusal names the cause: {err}"
            );
            assert_eq!(
                std::fs::read(&path).expect("read target"),
                junk.as_bytes(),
                "refusal leaves the corrupt bytes untouched"
            );
            let _ = std::fs::remove_file(&path);
            let _ = std::fs::remove_file(&backup);
        }
    }

    #[test]
    fn power_cut_zero_length_config_is_quarantined() {
        let scratch = Scratch::new("config-zero-length");
        let path = store_path(&scratch);
        std::fs::create_dir_all(path.parent().expect("store parent")).expect("mkdir");
        std::fs::write(&path, b"").expect("seed torn write");
        assert!(
            load_config_from(&path).is_err(),
            "zero-length must error, never default"
        );
        let backup = corrupt_backup_for(&path).expect("quarantine backup");
        assert!(std::fs::read(&backup).expect("read backup").is_empty());
        assert!(!path.exists());

        let want = Config {
            dirs: vec![r"C:\Media".to_string()],
            scan_speed: SCAN_SPEED_TURBO.to_string(),
            ..Config::default()
        };
        save_config_to(&path, &want).expect("saveConfigTo");
        let parent = path.parent().expect("store parent");
        let names: Vec<String> = std::fs::read_dir(parent)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        assert_eq!(
            names.iter().filter(|n| n.starts_with(".tmp-")).count(),
            0,
            "temp litter: {names:?}"
        );
        assert!(
            names.contains(&CONFIG_FILE_NAME.to_string()),
            "store written: {names:?}"
        );
        assert_eq!(load_config_from(&path).expect("reload"), want);
    }

    #[test]
    fn scan_speed_round_trips_every_profile() {
        for profile in [SCAN_SPEED_GENTLE, SCAN_SPEED_BALANCED, SCAN_SPEED_TURBO] {
            let scratch = Scratch::new("config-speed");
            let path = store_path(&scratch);
            let want = Config {
                dirs: vec![r"C:\Media".to_string()],
                scan_speed: profile.to_string(),
                ..Config::default()
            };
            save_config_to(&path, &want).unwrap_or_else(|err| panic!("save {profile}: {err}"));
            let got = load_config_from(&path).unwrap_or_else(|err| panic!("load {profile}: {err}"));
            assert_eq!(got.scan_speed, profile);
            assert_eq!(got.effective_scan_speed(), profile);
        }
    }

    #[test]
    fn scan_speed_normalises_bad_and_empty_values() {
        for bad in ["", "   ", "ludicrous", "TURBO-fast"] {
            let scratch = Scratch::new("config-speed-bad");
            let path = scratch.write(
                CONFIG_FILE_NAME,
                &format!(r#"{{"dirs":[],"scan_speed":{}}}"#, quote_json(bad)),
            );
            let got = load_config_from(&path).unwrap_or_else(|err| panic!("load {bad:?}: {err}"));
            assert_eq!(
                got.scan_speed, SCAN_SPEED_TURBO,
                "stored {bad:?} must load as turbo"
            );
        }
        assert_eq!(normalize_scan_speed("Turbo"), SCAN_SPEED_TURBO);
        assert_eq!(normalize_scan_speed("GENTLE"), SCAN_SPEED_GENTLE);
        assert_eq!(normalize_scan_speed(" Balanced "), SCAN_SPEED_BALANCED);

        let scratch = Scratch::new("config-speed-legacy");
        let legacy = scratch.write("legacy.json", r#"{"dirs":[]}"#);
        let old = load_config_from(&legacy).expect("load legacy store");
        assert_eq!(old.effective_scan_speed(), SCAN_SPEED_TURBO);

        assert_eq!(Config::default().effective_scan_speed(), SCAN_SPEED_TURBO);

        let mut config = Config::default();
        assert!(config.set_scan_speed("TURBO"));
        assert_eq!(config.scan_speed, SCAN_SPEED_TURBO);
        assert!(
            !config.set_scan_speed("turbo"),
            "same value reports no change"
        );
        assert!(config.set_scan_speed("gentle"));
        assert_eq!(config.scan_speed, SCAN_SPEED_GENTLE);
        assert!(config.set_scan_speed("bogus"));
        assert_eq!(config.scan_speed, SCAN_SPEED_TURBO);
        let mut raw = Config {
            scan_speed: "TURBO".to_string(),
            ..Config::default()
        };
        assert!(raw.set_scan_speed("turbo"));
        assert_eq!(raw.scan_speed, SCAN_SPEED_TURBO);
    }

    #[test]
    fn add_and_remove_dir_are_case_insensitive() {
        let mut config = Config::default();
        assert!(config.add_dir(r"C:\Media"), "first insert");
        assert!(!config.add_dir(r"c:\media"), "case-insensitive duplicate");
        assert!(!config.add_dir("   "), "blank");
        assert_eq!(config.dirs.len(), 1);

        assert!(!config.remove_dir(r"D:\Elsewhere"), "absent");
        assert!(config.remove_dir(r"C:\MEDIA"), "case-insensitive hit");
        assert!(config.dirs.is_empty());
    }

    #[test]
    fn card_spec_round_trips_and_falls_back() {
        let scratch = Scratch::new("config-card");
        let path = store_path(&scratch);
        let mut want = Config {
            dirs: vec![r"C:\Media".to_string()],
            scan_speed: SCAN_SPEED_TURBO.to_string(),
            ..Config::default()
        };
        assert!(want.set_card_spec("default", "tag"), "first set");
        assert!(
            !want.set_card_spec("default", "tag"),
            "same value is unchanged"
        );

        save_config_to(&path, &want).expect("saveConfigTo");
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(got, want);
        let effective = got.effective_card_spec();
        assert_eq!(
            (effective.details.as_str(), effective.state.as_str()),
            ("default", "tag")
        );

        assert_eq!(Config::default().effective_card_spec(), default_card_spec());

        let mut unknown = Config::default();
        unknown.set_card_spec("fancy-template", "");
        assert_eq!(unknown.effective_card_spec(), default_card_spec());
        assert_eq!(unknown.card.series.details, CARD_DETAILS_DEFAULT);
        assert_eq!(unknown.card.movie.details, CARD_DETAILS_DEFAULT);
        assert!(!unknown.card.series.is_empty());
    }

    #[test]
    fn card_lines_omit_empty_but_the_card_key_always_writes() {
        let scratch = Scratch::new("config-card-wire");
        let path = store_path(&scratch);

        let details_only = Config {
            card: CardSpecs {
                series: CardSpec {
                    details: CARD_DETAILS_DEFAULT.to_string(),
                    state: String::new(),
                },
                movie: CardSpec::default(),
            },
            ..Config::default()
        };
        save_config_to(&path, &details_only).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{}}"#
        );

        let state_only = Config {
            card: CardSpecs {
                series: CardSpec {
                    details: String::new(),
                    state: CARD_STATE_TAG.to_string(),
                },
                movie: CardSpec::default(),
            },
            ..Config::default()
        };
        save_config_to(&path, &state_only).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"series":{"state":"tag"}}}"#
        );
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(
            got.effective_card_spec(),
            CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_TAG.to_string(),
            }
        );

        let empty = Config {
            card: CardSpecs::default(),
            ..Config::default()
        };
        save_config_to(&path, &empty).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{}}"#
        );
    }

    #[test]
    fn card_per_kind_wire_shapes() {
        let scratch = Scratch::new("config-card-kinds-wire");
        let path = store_path(&scratch);
        let read_wire = |path: &PathBuf| {
            String::from_utf8(std::fs::read(path).expect("read store")).expect("utf-8")
        };

        save_config_to(&path, &Config::default()).expect("saveConfigTo");
        assert_eq!(
            read_wire(&path),
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{}}"#
        );

        let mut series_only = Config::default();
        assert!(series_only.set_card_line(CardKind::Series, CardLine::Details, "default"));
        assert!(series_only.set_card_line(CardKind::Series, CardLine::State, "tag"));
        save_config_to(&path, &series_only).expect("saveConfigTo");
        assert_eq!(
            read_wire(&path),
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"series":{"details":"default","state":"tag"}}}"#
        );

        let mut both = Config::default();
        assert!(both.set_card_line(CardKind::Series, CardLine::Details, "default"));
        assert!(both.set_card_line(CardKind::Series, CardLine::State, "tag"));
        assert!(both.set_card_line(CardKind::Movie, CardLine::Details, "default"));
        assert!(both.set_card_line(CardKind::Movie, CardLine::State, "synopsis"));
        save_config_to(&path, &both).expect("saveConfigTo");
        assert_eq!(
            read_wire(&path),
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"series":{"details":"default","state":"tag"},"movie":{"details":"default","state":"synopsis"}}}"#
        );
    }

    #[test]
    fn card_per_kind_round_trip() {
        let scratch = Scratch::new("config-card-kinds-round-trip");
        let path = store_path(&scratch);
        let mut want = Config {
            dirs: vec![r"C:\Media".to_string()],
            scan_speed: SCAN_SPEED_TURBO.to_string(),
            ..Config::default()
        };
        assert!(want.set_card_line(CardKind::Series, CardLine::Details, "default"));
        assert!(want.set_card_line(CardKind::Series, CardLine::State, "tag"));
        assert!(want.set_card_line(CardKind::Movie, CardLine::Details, "default"));
        assert!(want.set_card_line(CardKind::Movie, CardLine::State, "synopsis"));

        save_config_to(&path, &want).expect("saveConfigTo");
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(got, want);
        assert_eq!(
            got.card.for_kind(CardKind::Series),
            CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_TAG.to_string(),
            }
        );
        assert_eq!(
            got.card.for_kind(CardKind::Movie),
            CardSpec {
                details: "default".to_string(),
                state: "synopsis".to_string(),
            }
        );
        assert!(!got.card.is_default());
        let effective = got.effective_card_specs();
        assert_eq!(effective.series, got.card.for_kind(CardKind::Series));
        assert_eq!(effective.movie, got.card.for_kind(CardKind::Movie));
    }

    #[test]
    fn card_legacy_flat_read() {
        let scratch = Scratch::new("config-card-legacy");
        let legacy = scratch.write(
            "legacy-card.json",
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"details":"episode","state":"tag"}}"#,
        );
        let got = load_config_from(&legacy).expect("load legacy flat card");
        assert_eq!(
            got.card.series,
            CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_TAG.to_string(),
            }
        );
        assert_eq!(got.card.movie, default_card_spec());
        assert_eq!(
            got.effective_card_spec(),
            CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_TAG.to_string(),
            }
        );
        assert_eq!(
            got.effective_card_specs().movie,
            default_card_spec(),
            "movie defaults to the shipped pair"
        );

        let path = store_path(&scratch);
        save_config_to(&path, &got).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"series":{"details":"default","state":"tag"}}}"#
        );
    }

    #[test]
    fn card_absent_null_empty_and_unknown_load_default() {
        let scratch = Scratch::new("config-card-default-loads");

        let absent = scratch.write("absent.json", r#"{"dirs":[]}"#);
        let got = load_config_from(&absent).expect("absent card");
        assert_eq!(got.card, CardSpecs::default());
        assert!(got.card.is_default());

        let null = scratch.write("null.json", r#"{"dirs":[],"card":null}"#);
        let got = load_config_from(&null).expect("null card");
        assert_eq!(got.card, CardSpecs::default());
        assert!(got.card.is_default());

        let empty = scratch.write("empty.json", r#"{"dirs":[],"card":{}}"#);
        let got = load_config_from(&empty).expect("empty card");
        assert_eq!(got.card, CardSpecs::default());
        assert!(got.card.is_default());

        let unknown = scratch.write("unknown.json", r#"{"dirs":[],"card":{"future":"ignored"}}"#);
        let got = load_config_from(&unknown).expect("unknown card keys");
        assert_eq!(got.card, CardSpecs::default());
        assert!(got.card.is_default());

        assert!(!CardKind::Series.is_movie());
        assert!(CardKind::Movie.is_movie());
    }

    #[test]
    fn card_unknown_ids_normalise_and_set_line_reports_change() {
        let stored_typo = CardSpecs {
            series: CardSpec {
                details: "fancy-template".to_string(),
                state: String::new(),
            },
            movie: CardSpec::default(),
        };
        assert_eq!(stored_typo.for_kind(CardKind::Series), default_card_spec());
        assert_eq!(stored_typo.for_kind(CardKind::Movie), default_card_spec());

        let mut config = Config::default();
        assert!(
            config.set_card_line(CardKind::Series, CardLine::Details, "fancy-template"),
            "unknown details id stores the default"
        );
        assert_eq!(config.effective_card_spec(), default_card_spec());
        assert!(
            !config.set_card_line(CardKind::Series, CardLine::Details, "fancy-template"),
            "same unknown id is no change"
        );
        assert!(
            !config.set_card_line(CardKind::Series, CardLine::Details, "default"),
            "explicit default over normalised default is no change"
        );
        assert!(
            config.set_card_line(CardKind::Movie, CardLine::State, "tag"),
            "movie state change"
        );
        assert!(
            !config.set_card_line(CardKind::Movie, CardLine::State, "tag"),
            "same movie value is no change"
        );
    }

    #[test]
    fn live_card_specs_default_when_nothing_published() {
        let _serial = LIVE_SPECS_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *LIVE_CARD_SPECS.lock().unwrap_or_else(|e| e.into_inner()) = None;
        assert_eq!(live_card_specs(), CardSpecs::default());
        assert!(live_card_specs().is_default());
    }

    #[test]
    fn live_card_specs_publish_read_round_trip() {
        let _serial = LIVE_SPECS_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut specs = CardSpecs::default();
        assert!(specs.set_line(CardKind::Series, CardLine::Details, "title"));
        assert!(specs.set_line(CardKind::Movie, CardLine::State, "synopsis"));
        set_live_card_specs(specs.clone());
        assert_eq!(live_card_specs(), specs);
        assert_eq!(
            live_card_specs().for_kind(CardKind::Series).details,
            CARD_DETAILS_TITLE
        );
        assert_eq!(
            live_card_specs().for_kind(CardKind::Movie).state,
            CARD_STATE_SYNOPSIS
        );
        set_live_card_specs(CardSpecs::default());
        assert_eq!(live_card_specs(), CardSpecs::default());
    }

    #[test]
    fn live_now_playing_publishes_and_clears() {
        let _serial = LIVE_SPECS_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        *LIVE_NOW_PLAYING.lock().unwrap_or_else(|e| e.into_inner()) = None;

        assert_eq!(live_now_playing(), None, "nothing published reads None");

        let playing = NowPlaying {
            raw_title: "Breaking.Bad.S01E02.1080p.mkv - PotPlayer".to_string(),
            path: format!("{}:{}", 'M', r"\2SERIES\Breaking Bad\Season 1\S01E02.mkv"),
        };
        set_live_now_playing(Some(playing.clone()));
        assert_eq!(live_now_playing(), Some(playing.clone()));

        let next = NowPlaying {
            raw_title: "Dune.Part.Two.2024.1080p.mkv - PotPlayer".to_string(),
            path: format!("{}:{}", 'D', r"\Films\Dune Part Two.mkv"),
        };
        set_live_now_playing(Some(next.clone()));
        assert_eq!(live_now_playing(), Some(next));

        set_live_now_playing(None);
        assert_eq!(live_now_playing(), None);
    }

    #[test]
    fn card_retired_details_ids_migrate_on_load_and_save() {
        let scratch = Scratch::new("config-card-migrate");

        let retired = scratch.write(
            "retired.json",
            r#"{"dirs":[],"card":{"series":{"details":"title","state":"tag"},"movie":{"details":"series","state":"none"}}}"#,
        );
        let got = load_config_from(&retired).expect("load retired card");
        assert_eq!(got.card.series.details, CARD_DETAILS_DEFAULT);
        assert_eq!(got.card.series.state, CARD_STATE_TAG);
        assert_eq!(got.card.movie.details, CARD_DETAILS_DEFAULT);
        assert_eq!(got.card.movie.state, CARD_STATE_NONE);

        let path = store_path(&scratch);
        let raw = Config {
            card: CardSpecs {
                series: CardSpec {
                    details: "title".to_string(),
                    state: CARD_STATE_TAG.to_string(),
                },
                movie: CardSpec::default(),
            },
            ..Config::default()
        };
        save_config_to(&path, &raw).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert!(
            !wire.contains("\"details\":\"title\"") && !wire.contains("\"details\":\"series\""),
            "a retired id persisted: {wire}"
        );
        let reloaded = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(reloaded.card.series.details, CARD_DETAILS_DEFAULT);
        assert_eq!(reloaded.card.series.state, CARD_STATE_TAG);
        assert!(reloaded.card.movie.is_default());

        let legacy = scratch.write(
            "legacy-retired.json",
            r#"{"dirs":[],"card":{"details":"series","state":"tag"}}"#,
        );
        let got = load_config_from(&legacy).expect("load legacy retired card");
        assert_eq!(got.card.series.details, CARD_DETAILS_DEFAULT);
        assert_eq!(got.card.series.state, CARD_STATE_TAG);
        assert_eq!(got.card.movie, default_card_spec());
    }

    #[test]
    fn card_set_card_spec_sets_both_kinds() {
        let mut config = Config::default();
        assert!(config.set_card_spec("title", "tag"), "first set");
        assert!(
            !config.set_card_spec("title", "tag"),
            "same value is unchanged"
        );
        let pair = CardSpec {
            details: CARD_DETAILS_TITLE.to_string(),
            state: CARD_STATE_TAG.to_string(),
        };
        assert_eq!(config.card.series, pair);
        assert_eq!(config.card.movie, pair);
        assert_eq!(config.effective_card_specs().series, pair);
        assert_eq!(config.effective_card_specs().movie, pair);
    }

    #[test]
    fn retired_credential_fields_are_scrubbed() {
        let retired = retired_fixture_names();
        let scratch = Scratch::new("config-scrub");
        let path = scratch.write(
            CONFIG_FILE_NAME,
            &format!(
                r#"{{"dirs":["C:\\Media"],"scan_speed":"turbo","{}":"s3cr3t","{}":"s3cr3t"}}"#,
                retired[0], retired[1]
            ),
        );
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert_eq!(got.dirs, vec![r"C:\Media".to_string()]);

        let wire = serde_json::to_string(&got).expect("marshal loaded config");
        for name in &retired {
            assert!(
                !wire.contains(name),
                "in-memory config still carries {name}: {wire}"
            );
        }
        let after = String::from_utf8(scratch.read(CONFIG_FILE_NAME)).expect("utf-8 store");
        for name in &retired {
            assert!(
                !after.contains(name),
                "file on disk still contains {name}: {after}"
            );
        }
        assert!(has_retired_fields(
            format!(r#"{{"{}":1}}"#, retired[0]).as_bytes()
        ));
        assert!(!has_retired_fields(b"{not json"));
    }

    #[test]
    fn clean_store_is_not_rewritten() {
        let scratch = Scratch::new("config-clean");
        let path = store_path(&scratch);
        let want = Config {
            dirs: vec![r"C:\Media".to_string()],
            scan_speed: SCAN_SPEED_TURBO.to_string(),
            ..Config::default()
        };
        save_config_to(&path, &want).expect("saveConfigTo");
        let before = std::fs::read(&path).expect("read before");
        load_config_from(&path).expect("loadConfigFrom");
        let after = std::fs::read(&path).expect("read after");
        assert_eq!(after, before, "a clean config must not be rewritten");
    }

    #[test]
    fn schema_and_defaults_are_the_go_contract() {
        let scratch = Scratch::new("config-schema");
        let path = store_path(&scratch);
        save_config_to(&path, &Config::default()).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{}}"#
        );

        let mut with_card = Config::default();
        with_card.set_card_spec("default", "synopsis");
        save_config_to(&path, &with_card).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{"series":{"details":"default","state":"synopsis"},"movie":{"details":"default","state":"synopsis"}}}"#
        );

        let autostart = Config {
            start_with_windows: true,
            ..Config::default()
        };
        save_config_to(&path, &autostart).expect("saveConfigTo");
        assert!(load_config_from(&path).expect("load").start_with_windows);
    }

    #[test]
    fn partial_null_and_unknown_fields_load_tolerantly() {
        let scratch = Scratch::new("config-tolerant");

        let partial = scratch.write(CONFIG_FILE_NAME, r#"{"dirs":["C:\\Media"]}"#);
        let got = load_config_from(&partial).expect("partial load");
        assert_eq!(got.dirs, vec![r"C:\Media".to_string()]);
        assert!(!got.start_with_windows);
        assert_eq!(got.effective_scan_speed(), SCAN_SPEED_TURBO);
        assert_eq!(got.effective_card_spec(), default_card_spec());

        let nulls = scratch.write(
            "nulls.json",
            r#"{"dirs":null,"start_with_windows":null,"scan_speed":null,"card":null,"future":"ignored"}"#,
        );
        let got = load_config_from(&nulls).expect("null load");
        assert_eq!(
            got,
            Config {
                scan_speed: SCAN_SPEED_TURBO.to_string(),
                ..Config::default()
            }
        );

        let wrong = scratch.write("wrong.json", r#"{"dirs":"C:\\Media"}"#);
        assert!(load_config_from(&wrong).is_err());
        let wrong = scratch.write("wrong2.json", r#"{"scan_speed":7}"#);
        assert!(load_config_from(&wrong).is_err());
    }

    #[test]
    fn start_with_windows_round_trips_and_legacy_loads_false() {
        let scratch = Scratch::new("config-autostart");
        let path = store_path(&scratch);
        let want = Config {
            dirs: vec![r"C:\Media".to_string()],
            start_with_windows: true,
            ..Config::default()
        };
        save_config_to(&path, &want).expect("saveConfigTo");
        let got = load_config_from(&path).expect("loadConfigFrom");
        assert!(got.start_with_windows, "round-trip lost the flag");
        assert_eq!(got.dirs.len(), 1, "round-trip lost dirs: {got:?}");

        let legacy = scratch.write("legacy-autostart.json", r#"{"dirs":[]}"#);
        let old = load_config_from(&legacy).expect("load legacy store");
        assert!(
            !old.start_with_windows,
            "legacy store must load tolerant false"
        );
    }

    #[test]
    fn go_written_shape_round_trips_without_key_loss() {
        let fixture = r#"{"dirs":["/synth/movies","/synth/shows"],"start_with_windows":true,"scan_speed":"balanced","card":{"details":"title","state":"tag"}}"#;
        let parsed: Config = serde_json::from_str(fixture).expect("parse Go shape");
        assert_eq!(
            parsed.dirs,
            vec!["/synth/movies".to_string(), "/synth/shows".to_string()]
        );
        assert!(parsed.start_with_windows);
        assert_eq!(parsed.effective_scan_speed(), SCAN_SPEED_BALANCED);
        assert_eq!(
            parsed.effective_card_spec(),
            CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_TAG.to_string(),
            }
        );

        let scratch = Scratch::new("config-golden");
        let fixture_path = scratch.write("golden.json", fixture);
        let loaded = load_config_from(&fixture_path).expect("loadConfigFrom");
        let path = store_path(&scratch);
        save_config_to(&path, &loaded).expect("saveConfigTo");
        let wire = String::from_utf8(std::fs::read(&path).expect("read store")).expect("utf-8");
        assert_eq!(
            wire,
            r#"{"dirs":["/synth/movies","/synth/shows"],"start_with_windows":true,"scan_speed":"balanced","card":{"series":{"details":"default","state":"tag"}}}"#,
            "legacy flat card must migrate to the nested series shape"
        );
        let wire_value: serde_json::Value = serde_json::from_str(&wire).expect("wire JSON");
        let mut keys: Vec<&str> = wire_value
            .as_object()
            .expect("wire object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            vec!["card", "dirs", "scan_speed", "start_with_windows"],
            "wire key set is the Go contract, nothing added, nothing lost (byte order pinned above)"
        );

        let fresh = Scratch::new("config-golden-fresh");
        let fresh_path = store_path(&fresh);
        save_config_to(&fresh_path, &Config::default()).expect("saveConfigTo");
        let fresh_wire =
            String::from_utf8(std::fs::read(&fresh_path).expect("read store")).expect("utf-8");
        assert_eq!(
            fresh_wire,
            r#"{"dirs":[],"start_with_windows":false,"scan_speed":"turbo","card":{}}"#
        );
    }

    #[test]
    fn atomic_write_leaves_no_temp_file() {
        let scratch = Scratch::new("config-atomic");
        let path = store_path(&scratch);
        save_config_to(&path, &Config::default()).expect("saveConfigTo");

        let dir = path.parent().expect("store parent");
        let leftovers: Vec<String> = std::fs::read_dir(dir)
            .expect("read store dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(".tmp-"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
        assert_eq!(
            std::fs::read_dir(dir).expect("read store dir").count(),
            1,
            "the store directory holds the store alone"
        );
    }

    #[test]
    fn fresh_marker_routes_to_potflix_data_beside_exe() {
        let exe_dir = Path::new("C:\\dev\\potflix-1.5.1-dev");
        assert_eq!(
            fresh_from(exe_dir, true),
            Some(exe_dir.join("potflix-data")),
            "dev marker: isolated fresh dir"
        );
        assert_eq!(
            fresh_from(exe_dir, false),
            None,
            "no marker: prod LAD paths"
        );
        assert!(
            fresh_data_dir().is_none(),
            "test exe carries no marker, so prod resolution is untouched"
        );
    }

    #[test]
    fn paths_are_local_app_data_potflix() {
        let config = config_path();
        assert!(config.ends_with(Path::new(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME)));
        assert!(metadata_dir().ends_with(Path::new(CONFIG_DIR_NAME).join(META_DIR_NAME)));
        assert!(scan_index_path().ends_with(Path::new(CONFIG_DIR_NAME).join(SCAN_INDEX_FILE_NAME)));

        match cache_root() {
            Some(root) => {
                assert_eq!(config, root.join(CONFIG_DIR_NAME).join(CONFIG_FILE_NAME));
                assert_eq!(
                    metadata_dir(),
                    root.join(CONFIG_DIR_NAME).join(META_DIR_NAME)
                );
                assert_eq!(
                    scan_index_path(),
                    root.join(CONFIG_DIR_NAME).join(SCAN_INDEX_FILE_NAME)
                );
            }
            None => {
                assert_eq!(config, exe_dir_or_dot().join(CONFIG_FILE_NAME));
                assert_eq!(metadata_dir(), exe_dir_or_dot().join(META_DIR_NAME));
                assert_eq!(
                    scan_index_path(),
                    exe_dir_or_dot().join(SCAN_INDEX_FILE_NAME)
                );
            }
        }
    }
}
