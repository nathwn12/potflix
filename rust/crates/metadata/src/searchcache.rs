use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};

use crate::Error;
use crate::search::Candidate;

pub const SEARCH_CACHE_FILE_NAME: &str = "search-cache.json";

pub const SEARCH_CACHE_VERSION: i32 = 3;

pub const SEARCH_CACHE_TTL_SECS: u64 = 7 * 24 * 60 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheEntry {
    #[serde(default)]
    key: String,
    #[serde(default)]
    rows: Vec<Candidate>,
    #[serde(default)]
    failed: Vec<String>,
    #[serde(default)]
    stored_at_secs: u64,
}

#[derive(Debug, Clone)]
struct StoredEntry {
    answer: CachedSearch,
    stored_at_secs: u64,
}

fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or(0)
}

fn entry_is_expired(stored_at_secs: u64, now_secs: u64) -> bool {
    if stored_at_secs == 0 {
        return true;
    }
    match now_secs.checked_sub(stored_at_secs) {
        Some(age) => age > SEARCH_CACHE_TTL_SECS,
        None => true,
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedSearch {
    pub rows: Vec<Candidate>,
    pub failed: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct CacheFile {
    #[serde(default)]
    version: i32,
    #[serde(default)]
    entries: Vec<serde_json::Value>,
}

pub fn default_path() -> PathBuf {
    crate::overrides::default_path().with_file_name(SEARCH_CACHE_FILE_NAME)
}

fn cache_key(key: &str) -> String {
    key.trim().to_lowercase()
}

fn row_is_empty(cand: &Candidate) -> bool {
    cand.provider.trim().is_empty()
        && cand.provider_id.trim().is_empty()
        && cand.title.trim().is_empty()
}

fn kept_rows(rows: &[Candidate]) -> Vec<Candidate> {
    rows.iter()
        .filter(|cand| !row_is_empty(cand))
        .cloned()
        .collect()
}

fn kept_failed(failed: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(failed.len());
    for name in failed {
        let name = name.trim();
        if name.is_empty() || kept.iter().any(|kept| kept == name) {
            continue;
        }
        kept.push(name.to_string());
    }
    kept
}

#[derive(Debug, Clone)]
pub struct SearchCache {
    path: PathBuf,
    entries: BTreeMap<String, StoredEntry>,
}

pub fn search_cache_get(key: &str) -> Option<CachedSearch> {
    SearchCache::load().get(key)
}

static CACHE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));

pub fn search_cache_put(key: &str, rows: &[Candidate], failed: &[String]) {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut cache = SearchCache::load_from(&default_path());
    let _ = cache.put_inner(key, rows, failed);
}

pub fn search_cache_clear_at(path: &Path) -> Result<(), Error> {
    let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(Error::from(err)),
    }
}

impl SearchCache {
    pub fn load() -> SearchCache {
        SearchCache::load_from(&default_path())
    }

    pub fn load_from(path: &Path) -> SearchCache {
        let mut cache = SearchCache {
            path: path.to_path_buf(),
            entries: BTreeMap::new(),
        };
        let Ok(data) = std::fs::read(path) else {
            return cache;
        };
        let Ok(file) = serde_json::from_slice::<CacheFile>(&data) else {
            let _ = quarantine_corrupt_file(path);
            return cache;
        };
        if file.version != SEARCH_CACHE_VERSION {
            let _ = quarantine_corrupt_file(path);
            return cache;
        }
        for value in file.entries {
            let Ok(entry) = serde_json::from_value::<CacheEntry>(value) else {
                continue;
            };
            let key = cache_key(&entry.key);
            let rows = kept_rows(&entry.rows);
            let failed = kept_failed(&entry.failed);
            if key.is_empty() || (rows.is_empty() && failed.is_empty()) {
                continue;
            }
            if entry_is_expired(entry.stored_at_secs, now_unix_secs()) {
                continue;
            }
            cache.entries.insert(
                key,
                StoredEntry {
                    answer: CachedSearch { rows, failed },
                    stored_at_secs: entry.stored_at_secs,
                },
            );
        }
        cache
    }

    pub fn get(&self, key: &str) -> Option<CachedSearch> {
        let entry = self.entries.get(&cache_key(key))?;
        if entry_is_expired(entry.stored_at_secs, now_unix_secs()) {
            return None;
        }
        Some(entry.answer.clone())
    }

    pub fn put(&mut self, key: &str, rows: &[Candidate], failed: &[String]) -> Result<(), Error> {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.merge_disk_locked();
        self.put_inner(key, rows, failed)
    }

    fn merge_disk_locked(&mut self) {
        let Ok(data) = std::fs::read(&self.path) else {
            return;
        };
        let Ok(file) = serde_json::from_slice::<CacheFile>(&data) else {
            return;
        };
        if file.version != SEARCH_CACHE_VERSION {
            return;
        }
        for value in file.entries {
            let Ok(entry) = serde_json::from_value::<CacheEntry>(value) else {
                continue;
            };
            let key = cache_key(&entry.key);
            let rows = kept_rows(&entry.rows);
            let failed = kept_failed(&entry.failed);
            if key.is_empty() || (rows.is_empty() && failed.is_empty()) {
                continue;
            }
            if entry_is_expired(entry.stored_at_secs, now_unix_secs()) {
                continue;
            }
            self.entries.entry(key).or_insert(StoredEntry {
                answer: CachedSearch { rows, failed },
                stored_at_secs: entry.stored_at_secs,
            });
        }
    }

    fn put_inner(&mut self, key: &str, rows: &[Candidate], failed: &[String]) -> Result<(), Error> {
        let key = cache_key(key);
        let rows = kept_rows(rows);
        let failed = kept_failed(failed);
        if key.is_empty() || (rows.is_empty() && failed.is_empty()) {
            return Ok(());
        }
        let previous = self.entries.insert(
            key.clone(),
            StoredEntry {
                answer: CachedSearch { rows, failed },
                stored_at_secs: now_unix_secs(),
            },
        );
        match self.save_inner() {
            Ok(()) => Ok(()),
            Err(err) => {
                match previous {
                    Some(previous) => {
                        self.entries.insert(key, previous);
                    }
                    None => {
                        self.entries.remove(&key);
                    }
                }
                Err(err)
            }
        }
    }

    pub fn save(&self) -> Result<(), Error> {
        let _guard = CACHE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        self.save_inner()
    }

    fn save_inner(&self) -> Result<(), Error> {
        let dir = match self.path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
            _ => PathBuf::from("."),
        };
        std::fs::create_dir_all(&dir)?;
        let entries: Vec<CacheEntry> = self
            .entries
            .iter()
            .filter(|(_, entry)| !entry_is_expired(entry.stored_at_secs, now_unix_secs()))
            .map(|(key, entry)| CacheEntry {
                key: key.clone(),
                rows: entry.answer.rows.clone(),
                failed: entry.answer.failed.clone(),
                stored_at_secs: entry.stored_at_secs,
            })
            .collect();
        let data = serde_json::to_vec(&serde_json::json!({
            "version": SEARCH_CACHE_VERSION,
            "entries": entries,
        }))?;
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
        if let Err(err) = rename_with_retry(&temp_path, &self.path) {
            let _ = std::fs::remove_file(&temp_path);
            return Err(err.into());
        }
        fsync_dir(&dir);
        Ok(())
    }
}

fn rename_with_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut wait_ms = 10u64;
    for attempt in 0..6 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(err) if attempt + 1 >= 6 => return Err(err),
            Err(_) => {
                std::thread::sleep(std::time::Duration::from_millis(wait_ms));
                wait_ms = (wait_ms * 2).min(200);
            }
        }
    }
    Err(std::io::Error::other("rename retries exhausted"))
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

fn quarantine_corrupt_file(path: &Path) -> Option<PathBuf> {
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

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use metadata_core::types::Kind;

    use super::*;
    use crate::testsupport::TempDir;

    fn cand(provider: &str, id: &str, title: &str) -> Candidate {
        Candidate {
            kind: Kind::SERIES,
            title: title.to_string(),
            year: 2008,
            provider: provider.to_string(),
            provider_id: id.to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        }
    }

    fn cache_path(dir: &TempDir) -> PathBuf {
        PathBuf::from(dir.child(SEARCH_CACHE_FILE_NAME))
    }

    #[test]
    fn the_store_lives_beside_the_latch_store() {
        let path = default_path();
        assert_eq!(
            path.file_name().and_then(|name| name.to_str()),
            Some(SEARCH_CACHE_FILE_NAME)
        );
        assert_eq!(
            path.parent(),
            crate::overrides::default_path().parent(),
            "one config directory, whichever fallback it resolved to"
        );
    }

    #[test]
    fn round_trip_stores_and_serves_the_rows() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let mut cache = SearchCache::load_from(&path);
        assert!(
            cache.get("Show|2008|series").is_none(),
            "a fresh cache is empty"
        );

        let rows = vec![cand("tvmaze", "169", "Show")];
        cache.put("Show|2008|series", &rows, &[]).expect("put");
        assert_eq!(
            cache.get("  show|2008|SERIES "),
            Some(CachedSearch {
                rows: rows.clone(),
                failed: Vec::new(),
            }),
            "keys compare trimmed and case-insensitively"
        );

        let raw = std::fs::read_to_string(&path).expect("read the cache");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("the envelope is JSON");
        assert_eq!(value["version"], SEARCH_CACHE_VERSION);
        assert_eq!(value["entries"][0]["key"], "show|2008|series");
        assert_eq!(
            value["entries"][0]["rows"][0]["provider_id"], "169",
            "the row travels whole"
        );
        assert_eq!(
            value["entries"][0]["failed"],
            serde_json::json!([]),
            "a clean answer writes an empty failed list"
        );

        let reloaded = SearchCache::load_from(&path);
        assert_eq!(
            reloaded.get("Show|2008|series"),
            Some(CachedSearch {
                rows,
                failed: Vec::new(),
            })
        );
    }

    #[test]
    fn a_broken_file_loads_empty_and_the_next_put_rewrites_it() {
        let dir = TempDir::new();
        let path = cache_path(&dir);

        std::fs::write(&path, "{not json").expect("seed a broken file");
        let mut cache = SearchCache::load_from(&path);
        assert!(cache.get("Show|2008|series").is_none());
        let rows = vec![cand("tvmaze", "169", "Show")];
        cache
            .put("Show|2008|series", &rows, &[])
            .expect("put over a broken file");
        assert_eq!(
            SearchCache::load_from(&path).get("Show|2008|series"),
            Some(CachedSearch {
                rows,
                failed: Vec::new(),
            }),
            "the next put replaces the broken file with a clean one"
        );

        std::fs::write(&path, "{not json").expect("break it again");
        let good = serde_json::json!({
            "key": "Show|2009|series",
            "rows": [serde_json::to_value(cand("tvmaze", "170", "Show")).expect("row")],
            "stored_at_secs": now_unix_secs(),
        });
        let file = serde_json::json!({
            "version": SEARCH_CACHE_VERSION,
            "entries": [
                {"key": 7, "rows": "nope"},
                {"key": "Show", "rows": [], "failed": []},
                good,
            ],
        });
        std::fs::write(&path, serde_json::to_vec(&file).expect("json")).expect("write");
        let loaded = SearchCache::load_from(&path);
        assert!(
            loaded.get("Show|2009|series").is_some(),
            "the sane entry survives its broken neighbours"
        );
        assert!(
            loaded.get("Show").is_none(),
            "an entry with no rows and no failed legs is dropped"
        );

        std::fs::write(&path, r#"{"version":99,"entries":[]}"#).expect("write v99");
        assert!(
            SearchCache::load_from(&path)
                .get("Show|2009|series")
                .is_none()
        );
    }

    #[test]
    fn a_version_one_file_is_discarded_whole_so_stale_blank_posters_never_serve() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let stale = serde_json::json!({
            "version": 1,
            "entries": [{
                "key": "backrooms|2026|movie",
                "rows": [
                    {
                        "kind": "MOVIE",
                        "title": "Backrooms",
                        "year": 2026,
                        "provider": "cinemeta",
                        "provider_id": "tt26657236",
                        "poster": "",
                        "synopsis": String::new(),
                        "genres": String::new(),
                        "length": String::new(),
                        "episode_count": 0
                    },
                    {
                        "kind": "MOVIE",
                        "title": "Backrooms",
                        "year": 2022,
                        "provider": "cinemeta",
                        "provider_id": "tt15999880",
                        "poster": "",
                        "synopsis": String::new(),
                        "genres": String::new(),
                        "length": String::new(),
                        "episode_count": 0
                    }
                ],
                "failed": [],
                "stored_at_secs": now_unix_secs()
            }]
        });
        std::fs::write(&path, serde_json::to_vec(&stale).expect("stale json")).expect("seed v1");

        let cache = SearchCache::load_from(&path);
        assert!(
            cache.get("backrooms|2026|movie").is_none(),
            "a v1 page of poster-less rows must not answer after the upgrade"
        );
        assert!(!path.exists(), "the stale file is quarantined, not merged");
        assert!(
            corrupt_backup_for(&path).is_some(),
            "the discarded page is kept aside for diagnosis"
        );

        let mut fresh = SearchCache::load_from(&path);
        let mut rows = vec![cand("cinemeta", "tt26657236", "Backrooms")];
        rows[0].poster = "https://images.metahub.space/poster/large/tt26657236/img.jpg".to_string();
        fresh.put("backrooms|2026|movie", &rows, &[]).expect("put");
        let served = SearchCache::load_from(&path)
            .get("backrooms|2026|movie")
            .expect("the fresh page serves");
        assert_eq!(
            served.rows[0].poster, "https://images.metahub.space/poster/large/tt26657236/img.jpg",
            "the rebuilt page carries the poster"
        );
    }

    #[test]
    fn a_previous_version_file_is_discarded_whole_so_no_row_serves() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let stale = serde_json::json!({
            "version": SEARCH_CACHE_VERSION - 1,
            "entries": [{
                "key": "obsession|2026|movie",
                "rows": [
                    {
                        "kind": "MOVIE",
                        "title": "Obsession",
                        "year": 2026,
                        "provider": "cinemeta",
                        "provider_id": "tt39060004",
                        "poster": "https://images.metahub.space/poster/large/tt39060004/img.jpg",
                        "synopsis": "Set in fictional Detroit 1984.",
                        "genres": "Horror",
                        "length": "35 min",
                        "episode_count": 0
                    }
                ],
                "failed": [],
                "stored_at_secs": now_unix_secs()
            }]
        });
        assert_eq!(
            SEARCH_CACHE_VERSION, 3,
            "the bumped-away search cache version is 2"
        );
        std::fs::write(&path, serde_json::to_vec(&stale).expect("stale json")).expect("seed v2");

        let cache = SearchCache::load_from(&path);
        assert!(
            cache.get("obsession|2026|movie").is_none(),
            "a v2 page must not answer after the bump"
        );
        assert!(
            !path.exists(),
            "the stale file is quarantined, not merged row by row"
        );
        assert!(
            corrupt_backup_for(&path).is_some(),
            "the discarded page is kept aside for diagnosis"
        );
        assert!(
            SearchCache::load_from(&path)
                .get("obsession|2026|movie")
                .is_none()
        );
    }

    #[test]
    fn an_empty_result_is_never_cached() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let mut cache = SearchCache::load_from(&path);

        cache.put("Show|2008|series", &[], &[]).expect("put empty");
        assert!(
            cache.get("Show|2008|series").is_none(),
            "a miss is not an answer"
        );
        assert!(!path.exists(), "an empty result writes no file");

        let blank = Candidate {
            kind: Kind::SERIES,
            title: String::new(),
            year: 0,
            provider: String::new(),
            provider_id: String::new(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        cache
            .put("Show|2008|series", std::slice::from_ref(&blank), &[])
            .expect("put blanks");
        assert!(!path.exists(), "blank rows are not a cached answer");

        cache
            .put("   ", &[cand("tvmaze", "169", "Show")], &[])
            .expect("blank key");
        assert!(!path.exists());

        cache
            .put(
                "Show|2008|series",
                &[blank, cand("tvmaze", "169", "Show")],
                &[],
            )
            .expect("put mixed");
        let stored = cache.get("Show|2008|series").expect("stored");
        assert_eq!(
            stored.rows.len(),
            1,
            "the blank row is dropped, the real one kept"
        );
        assert_eq!(stored.rows[0].provider_id, "169");

        cache
            .put("Show|2008|series", &[], &[])
            .expect("put empty again");
        assert_eq!(
            cache
                .get("Show|2008|series")
                .map(|answer| answer.rows.len()),
            Some(1),
            "an empty result never clears a stored answer"
        );
    }

    #[test]
    fn a_partial_answer_keeps_its_failed_legs_and_a_clean_retry_clears_them() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let mut cache = SearchCache::load_from(&path);

        let rows = vec![cand("tvmaze", "169", "Show")];
        cache
            .put(
                "Show|2008|series",
                &rows,
                &["kitsu".to_string(), " kitsu ".to_string(), String::new()],
            )
            .expect("put partial");
        let stored = cache
            .get("Show|2008|series")
            .expect("a partial answer is stored");
        assert_eq!(stored.rows, rows);
        assert_eq!(
            stored.failed,
            vec!["kitsu".to_string()],
            "one trimmed name, once"
        );

        let stored = SearchCache::load_from(&path)
            .get("show|2008|series")
            .expect("the partial answer reloads");
        assert_eq!(stored.rows.len(), 1);
        assert_eq!(stored.failed, vec!["kitsu".to_string()]);
        let raw = std::fs::read_to_string(&path).expect("read the cache");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("json");
        assert_eq!(value["entries"][0]["failed"], serde_json::json!(["kitsu"]));

        let retried = vec![cand("tvmaze", "169", "Show"), cand("kitsu", "k1", "Show")];
        cache.put("Show|2008|series", &retried, &[]).expect("retry");
        let stored = SearchCache::load_from(&path)
            .get("Show|2008|series")
            .expect("the retry is stored");
        assert_eq!(
            stored.failed,
            Vec::<String>::new(),
            "a clean retry clears failed"
        );
        assert_eq!(stored.rows, retried);
    }

    #[test]
    fn a_failed_only_answer_is_stored_and_served() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let mut cache = SearchCache::load_from(&path);

        cache
            .put("Show|2008|series", &[], &["tvmaze".to_string()])
            .expect("put failed-only");
        assert!(path.exists(), "a failure is an answer worth remembering");
        let stored = cache.get("Show|2008|series").expect("stored");
        assert!(stored.rows.is_empty());
        assert_eq!(stored.failed, vec!["tvmaze".to_string()]);
        assert_eq!(
            SearchCache::load_from(&path)
                .get("Show|2008|series")
                .map(|answer| answer.failed),
            Some(vec!["tvmaze".to_string()])
        );

        cache
            .put("Show|2009|series", &[], &[])
            .expect("put nothing");
        assert!(cache.get("Show|2009|series").is_none());
    }

    #[test]
    fn an_entry_written_before_failed_existed_loads_with_no_failures() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let file = serde_json::json!({
            "version": SEARCH_CACHE_VERSION,
            "entries": [{
                "key": "Show|2008|series",
                "rows": [serde_json::to_value(cand("tvmaze", "169", "Show")).expect("row")],
                "stored_at_secs": now_unix_secs(),
            }],
        });
        std::fs::write(&path, serde_json::to_vec(&file).expect("json")).expect("write");
        let stored = SearchCache::load_from(&path)
            .get("Show|2008|series")
            .expect("an old entry still loads");
        assert_eq!(stored.rows.len(), 1);
        assert!(
            stored.failed.is_empty(),
            "the missing field defaults to no failures"
        );
    }

    #[test]
    fn expired_entries_are_misses_and_fresh_entries_are_served() {
        let dir = TempDir::new();
        let path = cache_path(&dir);
        let now = now_unix_secs();
        let fresh_row = serde_json::to_value(cand("tvmaze", "169", "Fresh")).expect("row");
        let stale_row = serde_json::to_value(cand("tvmaze", "170", "Stale")).expect("row");
        let legacy_row = serde_json::to_value(cand("tvmaze", "171", "Legacy")).expect("row");
        let file = serde_json::json!({
            "version": SEARCH_CACHE_VERSION,
            "entries": [
                {"key": "Fresh|2008|series", "rows": [fresh_row], "failed": [], "stored_at_secs": now},
                {"key": "Stale|2008|series", "rows": [stale_row], "failed": [], "stored_at_secs": now - SEARCH_CACHE_TTL_SECS - 3600},
                {"key": "Legacy|2008|series", "rows": [legacy_row], "failed": []},
            ],
        });
        std::fs::write(&path, serde_json::to_vec(&file).expect("json")).expect("write");
        let loaded = SearchCache::load_from(&path);
        assert!(
            loaded.get("Fresh|2008|series").is_some(),
            "a fresh entry is served"
        );
        assert!(
            loaded.get("Stale|2008|series").is_none(),
            "an entry past the 7 day TTL is a miss"
        );
        assert!(
            loaded.get("Legacy|2008|series").is_none(),
            "a legacy entry without stored_at_secs decodes as 0 and is expired, so it refetches once"
        );
        assert_eq!(
            loaded.entries.len(),
            1,
            "expired entries are dropped on load"
        );

        let mut cache = SearchCache::load_from(&path);
        cache
            .put(
                "Fresh2|2008|series",
                &[cand("tvmaze", "172", "Fresh2")],
                &[],
            )
            .expect("put");
        assert!(cache.get("Fresh2|2008|series").is_some());
        let raw = std::fs::read_to_string(&path).expect("read the cache");
        let value: serde_json::Value = serde_json::from_str(&raw).expect("json");
        for entry in value["entries"].as_array().expect("entries") {
            assert!(
                entry["stored_at_secs"].as_u64().is_some_and(|v| v > 0),
                "put writes stored_at_secs"
            );
        }
        if let Some(entry) = cache.entries.get_mut("fresh2|2008|series") {
            entry.stored_at_secs = now_unix_secs() - SEARCH_CACHE_TTL_SECS - 1;
        }
        assert!(
            cache.get("Fresh2|2008|series").is_none(),
            "an in-memory entry past TTL is a miss on get"
        );
    }
}
