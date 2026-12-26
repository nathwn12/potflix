use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use metadata_core::types::Media;

use crate::Error;

const CONFIG_DIR_NAME: &str = "Potflix";

pub const STORE_FILE_NAME: &str = "overrides.json";

pub const STORE_VERSION: i32 = 2;

const STORE_VERSION_V1: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Scope {
    Movie,
    Season,
    Series,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Override {
    pub scope: Scope,
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub year: i32,
    pub provider: String,
    #[serde(default)]
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub poster: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub episodes: Vec<EpisodePin>,
    #[serde(default)]
    pub created_at_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EpisodePin {
    #[serde(default)]
    pub season: i32,
    #[serde(default)]
    pub number: i32,
    #[serde(default)]
    pub absolute: i32,
    pub title: String,
    #[serde(default)]
    pub synopsis: String,
}

impl Override {
    pub fn episode_pin(&self, season: i32, number: i32) -> Option<&EpisodePin> {
        if number <= 0 {
            return None;
        }
        self.episodes
            .iter()
            .find(|pin| pin.season == season && pin.number == number)
    }

    pub fn episode_pin_absolute(&self, absolute: i32) -> Option<&EpisodePin> {
        if absolute <= 0 {
            return None;
        }
        self.episodes.iter().find(|pin| pin.absolute == absolute)
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct StoreFile {
    #[serde(default)]
    version: i32,
    #[serde(default)]
    entries: Vec<Override>,
}

pub fn normalize_key(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_separator = false;
    for ch in path.trim().chars() {
        if ch == '\\' || ch == '/' {
            if !in_separator {
                in_separator = true;
                out.push('\\');
            }
        } else {
            in_separator = false;
            out.push(ch);
        }
    }
    out.trim_end_matches('\\').to_lowercase()
}

pub fn movie_key(path: &str) -> String {
    normalize_key(path)
}

#[must_use]
pub fn is_volume_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    bytes.len() == 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic()
}

pub fn series_key_for(path: &str) -> Option<String> {
    let normalized = normalize_key(path);
    let (parent, _) = split_parent(&normalized)?;
    if let Some((above, folder)) = split_parent(&parent)
        && is_season_folder(&folder)
    {
        if is_volume_key(&above) {
            return None;
        }
        return Some(above);
    }
    if is_volume_key(&parent) {
        return None;
    }
    Some(parent)
}

pub fn season_key_for(path: &str) -> Option<String> {
    let normalized = normalize_key(path);
    let (parent, _) = split_parent(&normalized)?;
    Some(parent)
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or(0)
}

pub fn default_path() -> PathBuf {
    if let Some(dir) = crate::cache::fresh_install_data_dir() {
        return dir.join(STORE_FILE_NAME);
    }
    if let Ok(root) = std::env::var("LOCALAPPDATA")
        && !root.is_empty()
    {
        return Path::new(&root).join(CONFIG_DIR_NAME).join(STORE_FILE_NAME);
    }
    exe_dir_or_dot().join(STORE_FILE_NAME)
}

fn exe_dir_or_dot() -> PathBuf {
    match std::env::current_exe() {
        Ok(exe) => exe
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(".")),
        Err(_) => PathBuf::from("."),
    }
}

fn split_parent(key: &str) -> Option<(String, String)> {
    let (parent, name) = key.rsplit_once('\\')?;
    if parent.is_empty() || name.is_empty() {
        return None;
    }
    Some((parent.to_string(), name.to_string()))
}

fn ancestry(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = normalize_key(path);
    while let Some((parent, _)) = split_parent(&current) {
        out.push(parent.clone());
        current = parent;
    }
    out
}

fn is_season_folder(name: &str) -> bool {
    if let Some(rest) = name.strip_prefix("season") {
        let digits = rest.trim_matches(char::is_whitespace);
        if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(digits) = name.strip_prefix('s') {
        return !digits.is_empty()
            && digits.len() <= 2
            && digits.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

#[derive(Debug, Clone)]
pub struct Store {
    path: PathBuf,
    entries: BTreeMap<(Scope, String), Override>,
}

pub fn load() -> Result<Store, Error> {
    load_from(&default_path())
}

pub fn load_from(path: &Path) -> Result<Store, Error> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Store::empty_at(path.to_path_buf()));
        }
        Err(err) => {
            let _ = quarantine_corrupt_file(path);
            return Err(Error::other(format!(
                "metadata: overrides read {}: {err}",
                path.display()
            )));
        }
    };
    let file: StoreFile = match serde_json::from_slice(&data) {
        Ok(file) => file,
        Err(err) => {
            let _ = quarantine_corrupt_file(path);
            return Err(Error::other(format!(
                "metadata: overrides decode {}: {err}",
                path.display()
            )));
        }
    };
    if file.version != STORE_VERSION_V1 && file.version != STORE_VERSION {
        let _ = quarantine_corrupt_file(path);
        return Err(Error::other(format!(
            "metadata: overrides {}: version {} is not {STORE_VERSION} or {STORE_VERSION_V1}",
            path.display(),
            file.version
        )));
    }
    let mut entries = BTreeMap::new();
    for mut entry in file.entries {
        entry.key = normalize_key(&entry.key);
        if entry.key.is_empty() {
            continue;
        }
        entries.insert((entry.scope, entry.key.clone()), entry);
    }
    Ok(Store {
        path: path.to_path_buf(),
        entries,
    })
}

impl Store {
    pub fn empty() -> Store {
        Store::empty_at(default_path())
    }

    pub fn empty_at(path: PathBuf) -> Store {
        Store {
            path,
            entries: BTreeMap::new(),
        }
    }

    pub fn save(&self) -> Result<(), Error> {
        if std::fs::metadata(&self.path).is_ok_and(|meta| meta.is_file()) {
            let refused = match std::fs::read(&self.path) {
                Ok(data) => !matches!(
                    serde_json::from_slice::<StoreFile>(&data).map(|file| {
                        file.version == STORE_VERSION || file.version == STORE_VERSION_V1
                    }),
                    Ok(true)
                ),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
                Err(_) => true,
            };
            if refused {
                let _ = quarantine_corrupt_file(&self.path);
                return Err(Error::other(format!(
                    "metadata: refusing to overwrite corrupt overrides {}",
                    self.path.display()
                )));
            }
        }
        let dir = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        std::fs::create_dir_all(&dir)?;
        let file = StoreFile {
            version: STORE_VERSION,
            entries: self.entries.values().cloned().collect(),
        };
        let data = serde_json::to_vec(&file)?;
        let (temp_path, mut temp) = create_temp(&dir)?;
        if let Err(err) = temp.write_all(&data) {
            drop(temp);
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        if let Err(err) = temp.sync_all() {
            drop(temp);
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        drop(temp);
        if let Err(err) = std::fs::rename(&temp_path, &self.path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        fsync_dir(&dir);
        Ok(())
    }

    pub fn put(&mut self, mut off: Override) -> Result<(), Error> {
        off.key = normalize_key(&off.key);
        if off.key.is_empty() {
            return Err(Error::other(
                "metadata: overrides put with an empty path key",
            ));
        }
        let key = (off.scope, off.key.clone());
        let previous = self.entries.insert(key.clone(), off);
        match self.save() {
            Ok(()) => Ok(()),
            Err(err) => {
                if let Some(previous) = previous {
                    self.entries.insert(key, previous);
                } else {
                    self.entries.remove(&key);
                }
                Err(err)
            }
        }
    }

    pub fn remove(&mut self, scope: Scope, key: &str) -> Result<(), Error> {
        let key = (scope, normalize_key(key));
        let Some(previous) = self.entries.remove(&key) else {
            return Ok(());
        };
        match self.save() {
            Ok(()) => Ok(()),
            Err(err) => {
                self.entries.insert(key, previous);
                Err(err)
            }
        }
    }

    pub fn put_correction(&mut self, path: &str, mut over: Override) -> Result<(), Error> {
        over.key = normalize_key(&over.key);
        if over.key.is_empty() {
            return Err(Error::other(
                "metadata: overrides put_correction with an empty path key",
            ));
        }
        let mut conflicting = Vec::new();
        match over.scope {
            Scope::Movie => {
                if let Some(key) = season_key_for(path) {
                    conflicting.push((Scope::Season, key));
                }
            }
            Scope::Season => {
                conflicting.push((Scope::Movie, movie_key(path)));
                let season_key = over.key.clone();
                let covered: Vec<(Scope, String)> = self
                    .entries
                    .keys()
                    .filter(|(scope, key)| {
                        *scope == Scope::Series && season_belongs_to(&season_key, key)
                    })
                    .cloned()
                    .collect();
                conflicting.extend(covered);
            }
            Scope::Series => {
                conflicting.push((Scope::Movie, movie_key(path)));
                let series_key = over.key.clone();
                let shadowed: Vec<(Scope, String)> = self
                    .entries
                    .keys()
                    .filter(|(scope, key)| {
                        *scope == Scope::Season && season_belongs_to(key, &series_key)
                    })
                    .cloned()
                    .collect();
                conflicting.extend(shadowed);
            }
        }
        let target = (over.scope, over.key.clone());
        conflicting.retain(|key| !key.1.is_empty() && *key != target);
        let backup = self.entries.clone();
        for key in &conflicting {
            self.entries.remove(key);
        }
        self.entries.insert(target, over);
        match self.save() {
            Ok(()) => Ok(()),
            Err(err) => {
                self.entries = backup;
                Err(err)
            }
        }
    }

    pub fn lookup_movie(&self, path: &str) -> Option<&Override> {
        self.entries.get(&(Scope::Movie, normalize_key(path)))
    }

    pub fn lookup_season(&self, any_path: &str) -> Option<&Override> {
        let key = season_key_for(any_path)?;
        self.entries.get(&(Scope::Season, key))
    }

    pub fn lookup_series(&self, any_path: &str) -> Option<&Override> {
        for ancestor in ancestry(any_path) {
            if let Some(off) = self.entries.get(&(Scope::Series, ancestor)) {
                return Some(off);
            }
        }
        None
    }

    pub fn season_exceptions(&self, show_key: &str) -> Vec<&Override> {
        let show = normalize_key(show_key);
        self.entries
            .values()
            .filter(|off| off.scope == Scope::Season && season_belongs_to(&off.key, &show))
            .collect()
    }

    pub fn entries(&self) -> Vec<&Override> {
        self.entries.values().collect()
    }

    pub fn resolve_for(&self, path: &str) -> Option<&Override> {
        if let Some(off) = self.lookup_movie(path) {
            return Some(off);
        }
        if let Some(off) = self.lookup_season(path) {
            return Some(off);
        }
        self.lookup_series(path)
    }
}

fn season_belongs_to(season_key: &str, show_key: &str) -> bool {
    if season_key == show_key {
        return true;
    }
    split_parent(season_key)
        .is_some_and(|(parent, folder)| parent == show_key && is_season_folder(&folder))
}

fn create_temp(dir: &Path) -> std::io::Result<(PathBuf, File)> {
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
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "could not create a unique temp file for the atomic write",
    ))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testsupport::TempDir;
    use metadata_core::types::{Episode, Kind};

    fn win(drive: char, rest: &str) -> String {
        format!("{}:{}", drive, rest)
    }

    fn sample_media() -> Media {
        Media {
            source: "tvmaze".to_string(),
            source_id: "82".to_string(),
            kind: Kind::SERIES,
            title: "Breaking Bad".to_string(),
            year: 2008,
            genres: "Drama . Crime".to_string(),
            episodes: vec![Episode {
                season: 2,
                number: 5,
                title: "Breakage".to_string(),
                ..Episode::default()
            }],
            fetched_at: "2026-10-19T00:00:00Z".to_string(),
            ..Media::default()
        }
    }

    const SHOW_POSTER: &str = "https://example.com/breaking-bad.jpg";
    const SEASON_POSTER: &str = "https://example.com/attack-on-titan-s2.jpg";

    fn episode_pin(
        season: i32,
        number: i32,
        absolute: i32,
        title: &str,
        synopsis: &str,
    ) -> EpisodePin {
        EpisodePin {
            season,
            number,
            absolute,
            title: title.to_string(),
            synopsis: synopsis.to_string(),
        }
    }

    fn movie_override(key: &str) -> Override {
        Override {
            scope: Scope::Movie,
            key: key.to_string(),
            title: "Dune: Part Two".to_string(),
            year: 2024,
            provider: "cinemeta".to_string(),
            provider_id: "tt15239678".to_string(),
            poster: String::new(),
            media: Some(Media {
                source: "cinemeta".to_string(),
                source_id: "tt15239678".to_string(),
                kind: Kind::MOVIE,
                title: "Dune: Part Two".to_string(),
                year: 2024,
                ..Media::default()
            }),
            episodes: Vec::new(),
            created_at_ms: 1_700_000_000_000,
        }
    }

    fn series_override(key: &str) -> Override {
        Override {
            scope: Scope::Series,
            key: key.to_string(),
            title: "Breaking Bad".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "82".to_string(),
            poster: SHOW_POSTER.to_string(),
            media: Some(sample_media()),
            episodes: vec![episode_pin(
                2,
                5,
                0,
                "Breakage",
                "Walt and Jesse clean up after the party.",
            )],
            created_at_ms: 1_700_000_000_001,
        }
    }

    fn season_override(key: &str) -> Override {
        Override {
            scope: Scope::Season,
            key: key.to_string(),
            title: "Attack on Titan".to_string(),
            year: 2013,
            provider: "anilist".to_string(),
            provider_id: "16498".to_string(),
            poster: SEASON_POSTER.to_string(),
            media: None,
            episodes: vec![
                episode_pin(2, 1, 26, "Beast Titan", "A hairy giant appears."),
                episode_pin(2, 2, 27, "I'm Home", "The scouts return home."),
            ],
            created_at_ms: 1_700_000_000_002,
        }
    }

    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read dir")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }

    #[test]
    fn round_trip_save_load_preserves_entries_and_the_media_snapshot() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(STORE_FILE_NAME));
        let mut store = Store::empty_at(path.clone());
        store
            .put(series_override(&win('M', r"\2SERIES\Zentaro")))
            .expect("put series");
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("put movie");

        let reloaded = load_from(&path).expect("load");
        assert_eq!(reloaded.entries().len(), 2);
        assert_eq!(
            reloaded.entries()[0].scope,
            Scope::Movie,
            "movie sorts first"
        );

        let want_movie = Override {
            key: normalize_key(&win('D', r"\Films\Dune Part Two.mkv")),
            ..movie_override(&win('D', r"\Films\Dune Part Two.mkv"))
        };
        let want_series = Override {
            key: normalize_key(&win('M', r"\2SERIES\Zentaro")),
            ..series_override(&win('M', r"\2SERIES\Zentaro"))
        };
        let movie = reloaded
            .lookup_movie(&win('d', "/films/dune part two.MKV"))
            .expect("movie latch");
        assert_eq!(movie, &want_movie);
        let series = reloaded
            .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 3\12.mkv"))
            .expect("series latch");
        assert_eq!(series, &want_series);
        assert_eq!(
            reloaded.entries(),
            store.entries(),
            "save/load round trip is lossless"
        );
        let media = series.media.as_ref().expect("media snapshot");
        assert_eq!(media.source, "tvmaze");
        assert_eq!(media.episodes.len(), 1);
        assert_eq!(media.episodes[0].title, "Breakage");
        assert_eq!(series.poster, SHOW_POSTER);
        assert_eq!(series.episodes.len(), 1);
        assert_eq!(
            series.episodes[0].synopsis,
            "Walt and Jesse clean up after the party."
        );
        assert!(movie.poster.is_empty());
        assert!(movie.episodes.is_empty());

        let wire: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("wire json");
        assert_eq!(wire["version"], serde_json::json!(2));
        assert_eq!(wire["entries"].as_array().expect("entries").len(), 2);
    }

    #[test]
    fn atomic_save_leaves_no_temp_file_behind() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(CONFIG_DIR_NAME)).join(STORE_FILE_NAME);
        let mut store = Store::empty_at(path.clone());
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("save");

        let parent = path.parent().expect("store parent");
        assert_eq!(
            dir_names(parent),
            vec![STORE_FILE_NAME.to_string()],
            "temp litter or stray files beside the store"
        );
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn failed_save_leaves_the_previous_file_intact_and_no_temp() {
        let dir = TempDir::new();
        let base = PathBuf::from(dir.path());
        let path = base.join(STORE_FILE_NAME);
        let mut store = Store::empty_at(path.clone());
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("first save");
        let before = std::fs::read(&path).expect("read previous store");

        let mut perms = std::fs::metadata(&path).expect("stat store").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).expect("make the store read-only");
        let err = store
            .put(series_override(&win('M', r"\2SERIES\Zentaro")))
            .expect_err("a save over a read-only file must fail");
        assert!(!err.to_string().is_empty(), "the failure is reported");

        assert_eq!(
            std::fs::read(&path).expect("read after"),
            before,
            "the previous file changed by a failed save"
        );
        assert_eq!(
            dir_names(&base),
            vec![STORE_FILE_NAME.to_string()],
            "temp litter after a failed save"
        );
        assert_eq!(store.entries().len(), 1);
        assert!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\01.mkv"))
                .is_none()
        );

        let mut perms = std::fs::metadata(&path).expect("stat store").permissions();
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).expect("clear the read-only attribute");
        store
            .put(series_override(&win('M', r"\2SERIES\Zentaro")))
            .expect("save after clearing");
        assert_eq!(load_from(&path).expect("reload").entries().len(), 2);
    }

    #[test]
    fn save_under_an_uncreatable_parent_reports_and_leaves_the_blocker_intact() {
        let dir = TempDir::new();
        let base = PathBuf::from(dir.path());
        let blocker = base.join("not-a-dir");
        std::fs::write(&blocker, "keep me").expect("seed blocker");
        let store = Store::empty_at(blocker.join(STORE_FILE_NAME));
        let err = store.save().expect_err("save under a file path must fail");
        assert!(!err.to_string().is_empty(), "the failure is reported");
        assert_eq!(
            std::fs::read_to_string(&blocker).expect("read blocker"),
            "keep me"
        );
        assert_eq!(
            dir_names(&base),
            vec!["not-a-dir".to_string()],
            "temp litter"
        );
    }

    #[test]
    fn malformed_store_is_reported_and_never_rewritten_by_a_load() {
        let dir = TempDir::new();
        let base = PathBuf::from(dir.path());
        let path = base.join(STORE_FILE_NAME);
        let junk = b"{not json";
        std::fs::write(&path, junk).expect("seed malformed store");
        let err = load_from(&path).expect_err("a malformed store must be reported");
        assert!(
            err.to_string().contains("overrides"),
            "the error names the store: {err}"
        );
        let backup = corrupt_backup_for(&path).expect("quarantine backup");
        assert_eq!(
            std::fs::read(&backup).expect("read backup"),
            junk.as_slice(),
            "the user's bytes survive in the backup"
        );
        assert!(!path.exists(), "the bad file is moved aside");
        std::fs::write(&path, junk).expect("seed malformed store again");
        assert!(load_from(&path).is_err());
        let backups: Vec<String> = dir_names(&base)
            .into_iter()
            .filter(|name| name.starts_with(&format!("{STORE_FILE_NAME}.corrupt-")))
            .collect();
        assert_eq!(backups.len(), 1, "one quarantine, never stacked");

        let mut store = Store::empty_at(path.clone());
        let latch_err = store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect_err("a put over corrupt bytes must refuse");
        assert!(
            latch_err.to_string().contains("corrupt"),
            "the refusal names the cause: {latch_err}"
        );
        assert_eq!(
            std::fs::read(&path).expect("read"),
            junk.as_slice(),
            "refusal leaves the corrupt bytes untouched"
        );
        assert!(store.entries().is_empty(), "refusal rolls the latch back");

        std::fs::remove_file(&path).expect("clear the corrupt target");
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("recovery save");
        assert_eq!(load_from(&path).expect("reload").entries().len(), 1);

        let absent = load_from(&base.join("absent.json")).expect("absent store");
        assert!(absent.entries().is_empty());

        let future = base.join("future.json");
        let tolerant_key = ["d:", r"\films", r"\x.mkv"].concat();
        let tolerant_seed = serde_json::to_vec(&serde_json::json!({"version":1,"revision":7,"entries":[{"scope":"movie","key":tolerant_key,"title":"X","provider":"cinemeta","providerId":"tt1","future":42}]})).expect("seed json");
        std::fs::write(&future, tolerant_seed).expect("seed tolerant store");
        let tolerant = load_from(&future).expect("unknown fields are ignored");
        assert_eq!(tolerant.entries().len(), 1);
        let entry = tolerant
            .lookup_movie(&win('d', "/films/x.MKV"))
            .expect("entry");
        assert_eq!(entry.year, 0);
        assert!(entry.media.is_none());

        let wrong_version = base.join("v3.json");
        let v3 = br#"{"version":3,"entries":[]}"#;
        std::fs::write(&wrong_version, v3).expect("seed v3 store");
        let err = load_from(&wrong_version).expect_err("an unknown future version must be refused");
        assert!(
            err.to_string().contains("version 3"),
            "the refusal names the version: {err}"
        );
        let v3_backup = corrupt_backup_for(&wrong_version).expect("v3 quarantine");
        assert_eq!(
            std::fs::read(&v3_backup).expect("read"),
            v3.as_slice(),
            "a refused load quarantines the file"
        );
        let missing = base.join("missing.json");
        let missing_key = ["d:", r"\films", r"\x.mkv"].concat();
        let missing_seed =
            serde_json::to_vec(&serde_json::json!({"version":1,"entries":[{"key":missing_key}]}))
                .expect("seed json");
        std::fs::write(&missing, missing_seed).expect("seed missing field");
        assert!(
            load_from(&missing).is_err(),
            "an entry without a scope is malformed"
        );
    }

    #[test]
    fn key_normalisation_survives_case_slash_and_a_rescan() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        store
            .put(series_override(&win('M', r"\2SERIES\Zentaro")))
            .expect("latch the show");
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("latch the movie");

        assert!(
            store
                .lookup_series(&win('m', "/2series/ZENTARO/ep.mkv"))
                .is_some()
        );
        assert!(
            store
                .lookup_movie(&win('d', r"\films\dune part two.MKV"))
                .is_some()
        );
        assert!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 2\01.mkv"))
                .is_some()
        );

        let unc_probe = [r"\\", r"server\share"].concat();
        let dotdot_probe = win('C', r"\..\..\ep.mkv");
        for odd in [
            "",
            "01.mkv",
            "C:",
            "/",
            unc_probe.as_str(),
            dotdot_probe.as_str(),
        ] {
            assert!(store.lookup_series(odd).is_none(), "series lookup {odd:?}");
            assert!(store.lookup_movie(odd).is_none(), "movie lookup {odd:?}");
            assert!(store.resolve_for(odd).is_none(), "resolve {odd:?}");
        }
    }

    #[test]
    fn series_lookup_walks_ancestors_and_the_deepest_latch_wins() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        store
            .put(series_override(&win('M', r"\2SERIES\Zentaro")))
            .expect("outer latch");
        let outer = normalize_key(&win('M', r"\2SERIES\Zentaro"));

        assert_eq!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\01.mkv"))
                .expect("direct hit")
                .key,
            outer
        );
        assert_eq!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 2\07.mkv"))
                .expect("season hit")
                .key,
            outer
        );

        store
            .put(series_override(&win('M', r"\2SERIES\Zentaro\Season 2")))
            .expect("inner latch");
        assert_eq!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 2\07.mkv"))
                .expect("inner hit")
                .key,
            normalize_key(&win('M', r"\2SERIES\Zentaro\Season 2"))
        );
        assert_eq!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 3\01.mkv"))
                .expect("outer hit")
                .key,
            outer
        );

        assert!(
            store
                .lookup_series(&win('M', r"\2SERIES\Zentaro Two\Season 2\07.mkv"))
                .is_none()
        );
    }

    #[test]
    fn movie_override_beats_the_series_override_for_the_same_file() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        store
            .put(series_override(&win('D', r"\Shows\Show")))
            .expect("series latch");
        store
            .put(movie_override(&win('D', r"\Shows\Show\Special.mkv")))
            .expect("movie latch");

        let resolved = store
            .resolve_for(&win('d', "/shows/show/SPECIAL.mkv"))
            .expect("a latch wins");
        assert_eq!(resolved.scope, Scope::Movie, "the exact-file movie latch");
        let hinted = store
            .resolve_for(&win('D', r"\Shows\Show\Special.mkv"))
            .expect("movie latch");
        assert_eq!(hinted.scope, Scope::Movie);
        assert_eq!(
            store
                .resolve_for(&win('D', r"\Shows\Show\other.mkv"))
                .expect("series latch")
                .scope,
            Scope::Series
        );
        assert_eq!(
            store
                .resolve_for(&win('D', r"\Shows\Show\Season 1\ep.mkv"))
                .expect("series latch")
                .scope,
            Scope::Series
        );
    }

    #[test]
    fn series_key_steps_over_season_folders_and_normalises() {
        assert_eq!(
            series_key_for(&win('M', r"\2SERIES\Zentaro\Season 1\01.mkv")).as_deref(),
            Some(win('m', r"\2series\zentaro").as_str())
        );
        assert_eq!(
            series_key_for(&win('M', r"\2SERIES\Zentaro\S02\01.mkv")).as_deref(),
            Some(win('m', r"\2series\zentaro").as_str())
        );
        assert_eq!(
            series_key_for(&win('M', r"\2SERIES\Zentaro\01.mkv")).as_deref(),
            Some(win('m', r"\2series\zentaro").as_str())
        );
        assert_eq!(
            series_key_for(&win('M', r"\2SERIES\Zentaro\Featurettes\clip.mkv")).as_deref(),
            Some(win('m', r"\2series\zentaro\featurettes").as_str())
        );
        assert_eq!(series_key_for("01.mkv"), None);
        assert_eq!(series_key_for(""), None);
        assert_eq!(
            movie_key(&win('D', r"\Films\Dune.MKV")),
            win('d', r"\films\dune.mkv")
        );
        assert_eq!(
            normalize_key(&[r"\\", r"SERVER\Share\Show\"].concat()),
            r"\server\share\show"
        );
        assert!(now_ms() > 1_600_000_000_000, "wall clock after 2020");
    }

    #[test]
    fn default_path_follows_the_config_directory_convention() {
        let path = default_path();
        match std::env::var("LOCALAPPDATA") {
            Ok(root) if !root.is_empty() => assert_eq!(
                path,
                Path::new(&root).join(CONFIG_DIR_NAME).join(STORE_FILE_NAME)
            ),
            _ => assert!(path.ends_with(STORE_FILE_NAME)),
        }
    }

    #[test]
    fn v1_store_loads_and_is_honoured_and_the_next_save_writes_v2() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(STORE_FILE_NAME));
        let v1_key = ["m:", r"\2series", r"\zentaro"].concat();
        let v1 = serde_json::to_vec(&serde_json::json!({"version":1,"entries":[{"scope":"series","key":v1_key,"title":"Zentaro","year":2024,"provider":"tvmaze","providerId":"77","createdAtMs":1700000000000i64}]})).expect("seed v1 json");
        std::fs::write(&path, v1).expect("seed v1 store");

        let mut store = load_from(&path).expect("a v1 store loads");
        let off = store
            .lookup_series(&win('M', r"\2SERIES\Zentaro\Season 1\01.mkv"))
            .expect("the v1 latch is honoured");
        assert_eq!(off.scope, Scope::Series);
        assert_eq!(off.title, "Zentaro");
        assert!(off.poster.is_empty(), "a v1 entry has no poster");
        assert!(off.episodes.is_empty(), "a v1 entry has no episode pins");
        assert_eq!(
            store
                .resolve_for(&win('M', r"\2SERIES\Zentaro\Season 1\01.mkv"))
                .expect("resolve honours the v1 latch")
                .scope,
            Scope::Series
        );

        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("save");
        let wire: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("read")).expect("wire json");
        assert_eq!(wire["version"], serde_json::json!(2));
        assert_eq!(wire["entries"].as_array().expect("entries").len(), 2);
        let reloaded = load_from(&path).expect("reload");
        assert_eq!(
            reloaded
                .lookup_series(&win('M', r"\2SERIES\Zentaro\S01\01.mkv"))
                .expect("the v1 latch survives the upgrade")
                .title,
            "Zentaro"
        );
    }

    #[test]
    fn season_latch_beats_the_show_latch_for_its_season_and_the_movie_latch_beats_both() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(STORE_FILE_NAME));
        let mut store = Store::empty_at(path);

        store
            .put(season_override(&win(
                'M',
                r"\2SERIES\Attack on Titan\Season 2",
            )))
            .expect("season latch");
        store
            .put(series_override(&win('M', r"\2SERIES\Attack on Titan")))
            .expect("show latch");

        let season_file = win('M', r"\2SERIES\Attack on Titan\Season 2\S02E01.mkv");
        let resolved = store.resolve_for(&season_file).expect("season latch");
        assert_eq!(
            resolved.scope,
            Scope::Season,
            "the season latch wins its own season"
        );
        assert_eq!(
            resolved.key,
            normalize_key(&win('M', r"\2SERIES\Attack on Titan\Season 2"))
        );

        let other_file = win('M', r"\2SERIES\Attack on Titan\Season 3\S03E01.mkv");
        let show = store.resolve_for(&other_file).expect("show latch");
        assert_eq!(show.scope, Scope::Series);
        assert_eq!(
            show.key,
            normalize_key(&win('M', r"\2SERIES\Attack on Titan"))
        );

        assert_eq!(
            store.resolve_for(&season_file).expect("season latch").scope,
            Scope::Season,
            "a movie-classified filename keeps the season latch"
        );

        store
            .put(movie_override(&season_file))
            .expect("movie latch");
        assert_eq!(
            store.resolve_for(&season_file).expect("movie latch").scope,
            Scope::Movie
        );
    }

    #[test]
    fn season_key_keys_the_direct_container_and_never_steps_over_it() {
        assert_eq!(
            season_key_for(&win('M', r"\2SERIES\Attack on Titan\Season 2\S02E01.mkv")).as_deref(),
            Some(win('m', r"\2series\attack on titan\season 2").as_str())
        );
        assert_eq!(
            season_key_for(&win('M', r"\2SERIES\Attack on Titan\S02\S02E01.mkv")).as_deref(),
            Some(win('m', r"\2series\attack on titan\s02").as_str())
        );
        assert_eq!(
            season_key_for(&win('M', r"\2SERIES\Atri S01 1080p BDRip\S01E02.mkv")).as_deref(),
            Some(win('m', r"\2series\atri s01 1080p bdrip").as_str())
        );
        assert_eq!(
            series_key_for(&win('M', r"\2SERIES\Attack on Titan\Season 2\S02E01.mkv")).as_deref(),
            Some(win('m', r"\2series\attack on titan").as_str())
        );
        assert_eq!(season_key_for("S02E01.mkv"), None);
        assert_eq!(season_key_for(""), None);
    }

    #[test]
    fn episode_pins_round_trip_and_look_up_by_pair_and_absolute() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(STORE_FILE_NAME));
        let mut store = Store::empty_at(path.clone());
        store
            .put(season_override(&win(
                'M',
                r"\2SERIES\Attack on Titan\Season 2",
            )))
            .expect("season latch");

        let reloaded = load_from(&path).expect("load");
        let off = reloaded
            .lookup_season(&win('M', r"\2SERIES\Attack on Titan\Season 2\S02E02.mkv"))
            .expect("season latch");
        assert_eq!(off.poster, SEASON_POSTER, "the scope's cover round-trips");

        let by_pair = off.episode_pin(2, 2).expect("(season, number) lookup");
        assert_eq!(by_pair.title, "I'm Home");
        assert_eq!(by_pair.synopsis, "The scouts return home.");
        assert_eq!(by_pair.absolute, 27);

        let by_absolute = off.episode_pin_absolute(26).expect("absolute lookup");
        assert_eq!(by_absolute.season, 2);
        assert_eq!(by_absolute.number, 1);
        assert_eq!(by_absolute.title, "Beast Titan");
        assert_eq!(by_absolute.synopsis, "A hairy giant appears.");

        assert!(off.episode_pin(2, 9).is_none());
        assert!(off.episode_pin(9, 2).is_none());
        assert!(
            off.episode_pin(2, 0).is_none(),
            "a zero number never matches"
        );
        assert!(off.episode_pin_absolute(99).is_none());
    }

    #[test]
    fn season_exceptions_lists_only_the_seasons_pinned_under_that_show() {
        let dir = TempDir::new();
        let path = PathBuf::from(dir.child(STORE_FILE_NAME));
        let mut store = Store::empty_at(path);
        store
            .put(series_override(&win('M', r"\2SERIES\Attack on Titan")))
            .expect("show latch");
        store
            .put(season_override(&win('M', r"\2SERIES\Attack on Titan\S02")))
            .expect("season 2");
        store
            .put(season_override(&win('M', r"\2SERIES\Attack on Titan\S03")))
            .expect("season 3");
        store
            .put(season_override(&win('M', r"\2SERIES\Zentaro\S01")))
            .expect("other show's season");
        store
            .put(movie_override(&win('D', r"\Films\Dune Part Two.mkv")))
            .expect("movie latch");

        let exceptions = store.season_exceptions(&win('m', "/2series/ATTACK ON TITAN/"));
        let keys: Vec<&str> = exceptions.iter().map(|off| off.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                normalize_key(&win('M', r"\2SERIES\Attack on Titan\S02")),
                normalize_key(&win('M', r"\2SERIES\Attack on Titan\S03")),
            ],
            "only this show's seasons, ordered by key"
        );
        let other = store.season_exceptions(&win('M', r"\2SERIES\Zentaro"));
        assert_eq!(other.len(), 1, "the other show keeps its own exception");
        assert_eq!(
            other[0].key,
            normalize_key(&win('M', r"\2SERIES\Zentaro\S01"))
        );
        assert!(
            store
                .season_exceptions(&win('M', r"\2SERIES\Some Other Show"))
                .is_empty(),
            "a show with no season latch of its own has no exceptions"
        );

        let atri = win('M', r"\2SERIES\Atri S01 1080p BDRip");
        store.put(series_override(&atri)).expect("show latch");
        store.put(season_override(&atri)).expect("season latch");
        let atri_exceptions = store.season_exceptions(&atri);
        assert_eq!(atri_exceptions.len(), 1);
        assert_eq!(atri_exceptions[0].scope, Scope::Season);
    }

    #[test]
    fn explicit_series_latch_wins_over_a_movie_classified_query() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        store
            .put(series_override(&win('D', r"\Shows\Show")))
            .expect("series latch");

        let resolved = store
            .resolve_for(&win('D', r"\Shows\Show\other.mkv"))
            .expect("series latch wins over the movie hint");
        assert_eq!(resolved.scope, Scope::Series);
        store
            .put(season_override(&win('D', r"\Shows\Show\Season 2")))
            .expect("season latch");
        let resolved = store
            .resolve_for(&win('D', r"\Shows\Show\Season 2\S02E01.mkv"))
            .expect("season latch wins over the movie hint");
        assert_eq!(resolved.scope, Scope::Season);
    }

    #[test]
    fn movie_latch_still_wins_when_present() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        store
            .put(series_override(&win('D', r"\Shows\Show")))
            .expect("series latch");
        let file = win('D', r"\Shows\Show\Special.mkv");
        store.put(movie_override(&file)).expect("movie latch");
        assert_eq!(
            store.resolve_for(&file).expect("movie latch").scope,
            Scope::Movie
        );
    }

    #[test]
    fn put_correction_series_clears_the_movie_latch_for_that_file() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        let file = win('D', r"\Shows\Show\Special.mkv");
        store.put(movie_override(&file)).expect("movie latch");
        assert_eq!(
            store.resolve_for(&file).expect("movie latch").scope,
            Scope::Movie
        );

        let show_key = series_key_for(&file).expect("show key");
        store
            .put_correction(&file, series_override(&show_key))
            .expect("correction saves");
        assert!(
            store.lookup_movie(&file).is_none(),
            "the old movie latch is gone"
        );
        let resolved = store.resolve_for(&file).expect("series latch");
        assert_eq!(resolved.scope, Scope::Series);
        let hinted = store.resolve_for(&file).expect("series latch");
        assert_eq!(hinted.scope, Scope::Series);
        assert_ne!(hinted.scope, Scope::Movie, "is_movie is false downstream");
    }

    #[test]
    fn put_correction_movie_keeps_the_show_latch_and_its_pins() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        let show_key = win('D', r"\Shows\Show");
        store.put(series_override(&show_key)).expect("series latch");
        store
            .put(season_override(&win('D', r"\Shows\Show\Season 1")))
            .expect("season latch");
        let file = win('D', r"\Shows\Show\Season 1\S01E01.mkv");
        let sibling = win('D', r"\Shows\Show\Season 1\S01E02.mkv");
        assert_eq!(
            store.resolve_for(&file).expect("season latch").scope,
            Scope::Season
        );

        store
            .put_correction(&file, movie_override(&file))
            .expect("correction saves");
        assert!(
            store.lookup_season(&file).is_none(),
            "the season latch for that path is gone"
        );
        let show = store.lookup_series(&file).expect("show latch survives");
        assert_eq!(show.scope, Scope::Series);
        assert_eq!(show.poster, SHOW_POSTER, "the show cover survives");
        assert_eq!(show.episodes.len(), 1, "the episode pins survive");
        assert_eq!(show.episodes[0].title, "Breakage");
        assert_eq!(
            store.resolve_for(&file).expect("movie latch").scope,
            Scope::Movie,
            "the corrected file resolves movie"
        );
        assert_eq!(
            store.resolve_for(&sibling).expect("series latch").scope,
            Scope::Series,
            "a sibling episode still resolves through the surviving show latch"
        );
    }

    #[test]
    fn put_correction_leaves_other_paths_untouched() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        let file_a = win('D', r"\Shows\Alpha\movie.mkv");
        let file_b = win('D', r"\Shows\Beta\episode.mkv");
        store.put(movie_override(&file_a)).expect("movie latch A");
        store.put(movie_override(&file_b)).expect("movie latch B");

        let show_b = series_key_for(&file_b).expect("show key B");
        store
            .put_correction(&file_b, series_override(&show_b))
            .expect("correction saves");
        assert!(
            store.lookup_movie(&file_a).is_some(),
            "the first path keeps its movie latch"
        );
        assert_eq!(
            store.resolve_for(&file_a).expect("movie latch A").scope,
            Scope::Movie
        );
        assert!(store.lookup_movie(&file_b).is_none());
        assert_eq!(
            store.resolve_for(&file_b).expect("series latch B").scope,
            Scope::Series
        );
    }

    #[cfg(windows)]
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn put_correction_failure_leaves_the_prior_store_intact() {
        let dir = TempDir::new();
        let base = PathBuf::from(dir.path());
        let path = base.join(STORE_FILE_NAME);
        let mut store = Store::empty_at(path.clone());
        let file = win('D', r"\Shows\Show\Special.mkv");
        store.put(movie_override(&file)).expect("first save");
        let before = std::fs::read(&path).expect("read previous store");

        let mut perms = std::fs::metadata(&path).expect("stat store").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&path, perms).expect("make the store read-only");
        let show_key = series_key_for(&file).expect("show key");
        let err = store
            .put_correction(&file, series_override(&show_key))
            .expect_err("a correction over a read-only file must fail");
        assert!(!err.to_string().is_empty(), "the failure is reported");

        assert_eq!(
            std::fs::read(&path).expect("read after"),
            before,
            "the previous file changed by a failed correction"
        );
        assert_eq!(
            dir_names(&base),
            vec![STORE_FILE_NAME.to_string()],
            "temp litter after a failed correction"
        );
        assert!(store.lookup_movie(&file).is_some());
        assert!(store.lookup_series(&file).is_none());
        assert_eq!(
            store.resolve_for(&file).expect("movie latch").scope,
            Scope::Movie
        );

        let mut perms = std::fs::metadata(&path).expect("stat store").permissions();
        perms.set_readonly(false);
        std::fs::set_permissions(&path, perms).expect("clear the read-only attribute");
        store
            .put_correction(&file, series_override(&show_key))
            .expect("save after clearing");
        assert!(store.lookup_movie(&file).is_none());
        assert_eq!(
            store.resolve_for(&file).expect("series latch").scope,
            Scope::Series
        );
    }

    #[test]
    fn put_correction_series_and_season_retire_each_other() {
        let dir = TempDir::new();
        let mut store = Store::empty_at(PathBuf::from(dir.child(STORE_FILE_NAME)));
        let season_key = win('D', r"\Shows\Show\Season 1");
        let show_key = win('D', r"\Shows\Show");
        let file = win('D', r"\Shows\Show\Season 1\S01E01.mkv");
        store
            .put(season_override(&season_key))
            .expect("season latch");
        store
            .put_correction(&file, series_override(&show_key))
            .expect("series correction");
        assert!(
            store.lookup_season(&file).is_none(),
            "a series correction retires the season latch"
        );
        assert_eq!(
            store.resolve_for(&file).expect("series latch").scope,
            Scope::Series,
            "the whole show wins after its correction"
        );
        store
            .put_correction(&file, season_override(&season_key))
            .expect("season correction");
        assert!(
            store.lookup_series(&file).is_none(),
            "a season correction retires the series latch"
        );
        assert_eq!(
            store.resolve_for(&file).expect("season latch").scope,
            Scope::Season,
            "the season wins after its correction"
        );
    }
}
