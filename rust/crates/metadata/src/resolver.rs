use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

use metadata_core::alternate::alternate_query;
#[allow(unused_imports)]
use metadata_core::match_::{
    ShowCand, normalize_title, pick_best_show, title_similarity,
    title_similarity_normalized_query,
};
use metadata_core::types::{Button, Episode, Kind, Media, Query, Resolution, normalize_url};
use metadata_http::cancel::{Cancel, CancelError};
use metadata_http::http::{DEFAULT_HTTP_TIMEOUT, HttpClient};

use crate::artwork::{cap_synopsis, first_non_empty, strip_html};
use crate::cache::{
    cache_has, cache_key, cache_live, cache_load_entry, cache_store, cache_store_negative,
    negative_mem_expiry, resolve_cache_dir,
};
use crate::tvmaze::TvmazeSource;
use crate::{Error, anilist::AnilistSource, ann::AnnSource, bangumi::BangumiSource};
use crate::{animeschedule::AnimescheduleSource, episodate::EpisodateSource};
use crate::{cinemeta::CinemetaSource, imdb::ImdbClient, imdb::ImdbSource};
use crate::{kitsu::KitsuSource, tenrai::TenraiSource};

/// `negativeBackoff` keeps a failed key from being hammered. In-memory only; the
/// on-disk cache stays additive forever.
pub const NEGATIVE_BACKOFF: Duration = Duration::from_secs(10 * 60);

/// Discord caps `large_image` at 300 chars: an artwork URL longer than that
/// (or empty, non-http(s), or signed/expiring) degrades to the app logo
/// downstream. The backfill budget mirrors the presence guard exactly.
const ARTWORK_BUDGET: usize = 300;

/// Mirrors metadata-core's matcher floor, which is crate-private.
const SEASON_PACK_MIN_SIMILARITY: f64 = 0.5;

/// The hard cap on EXTRA provider lookups one backfill may spend. The
/// winner's own poster is free; the anime rank lists six providers, so five
/// other providers can be asked before the artwork is left untouched. TV has
/// three names and movies two, so both stay below this cap.
const MAX_ARTWORK_FALLBACK_ATTEMPTS: usize = 5;

/// The cap on rows one provider's [`Source::find_all`] returns: a picker page's
/// worth of entries, never the provider's whole answer.
pub(crate) const FIND_ALL_LIMIT: usize = 12;

/// A title this close to the query is a STRONG answer: the chain settles on it
/// at once instead of walking the remaining providers. A weaker eligible answer
/// is kept and compared across providers after the walk, so an exact title from
/// a later leg still wins.
const CHAIN_STRONG_TITLE: f64 = 0.98;

/// The top weight a collected candidate can carry. The provider's position in
/// the ordered chain subtracts from it, so an earlier provider wins a
/// within-band title tie.
const CHAIN_WEIGHT_BASE: i32 = 100;

/// Default grace a lower-priority racing find waits for a higher-priority
/// find before it settles.
const RACE_GRACE_DEFAULT: Duration = Duration::from_millis(300);

/// Speculative launch delay for racing workers behind a pending
/// higher-priority find. A higher-priority finish releases the gate at
/// once; this bound only matters while a higher-priority find is stuck,
/// so a fast strong answer still settles before lower workers ever call
/// their provider (the stagger is far above an instant fake answer and
/// far below any real provider round trip).
const RACE_SPAWN_STAGGER: Duration = Duration::from_millis(50);

/// The search path a provider belongs to: `Regular` (live-action) or `Anime`.
/// A Regular scope asks only Regular legs, an Anime scope only Anime legs,
/// All asks both. The cache key already carries the scope, so no cross-path
/// bleed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchPath {
    Regular,
    Anime,
}

/// `Source` is one keyless metadata provider. Go's `Source` interface:
/// `Name() string` and `Find(ctx, q) (*Media, error)`.
///
/// `ctx` is [`Cancel`] (`metadata-http`'s `context.Context` stand-in): a source
/// must abort a wait when the scope ends and must return the scope's error
/// rather than a miss.
pub trait Source: Send + Sync {
    /// The provider's name, as it appears in a [`Media::source`] and in the
    /// chain ranking.
    fn name(&self) -> &str;

    /// The path this leg belongs to. Every source tags its own path; the
    /// default maps the known names so test fakes without an explicit tag
    /// still route correctly.
    fn path(&self) -> SearchPath {
        match self.name() {
            "anilist" | "tenrai" | "kitsu" | "bangumi" | "animeschedule" => SearchPath::Anime,
            _ => SearchPath::Regular,
        }
    }

    /// `Find`: `Ok(None)` is a definitive miss for this source, `Err` is a
    /// transient failure, `Ok(Some)` is an answer the chain still has to check
    /// against the query.
    fn find(&self, cancel: &Cancel, q: &Query) -> Result<Option<Media>, Error>;

    /// The provider's OWN ranked answer for `q` as a list, so a manual search
    /// can offer several pickable entries instead of the one `Find` narrows to.
    /// A provider overrides this with ONE request (its search endpoint) and
    /// maps each row to a [`Media`] with an EMPTY episode table: nothing here
    /// fetches a table, so a search stays one request per leg.
    ///
    /// The default keeps every single-answer provider working unchanged: the
    /// `Find` answer as a one-row list.
    /// Fetch one provider id with its full episode table. `find` narrows by
    /// title and may pick a different id; the picker uses this id-aware path.
    fn find_by_id(&self, _cancel: &Cancel, _id: &str, _q: &Query) -> Result<Option<Media>, Error> {
        Ok(None)
    }

    fn find_all(&self, cancel: &Cancel, q: &Query) -> Result<Vec<Media>, Error> {
        Ok(self.find(cancel, q)?.into_iter().collect())
    }
}

/// `Logf`: Go's `Logf func(format string, args ...any)`, with the message
/// already formatted.
pub type LogFn = Arc<dyn Fn(&str) + Send + Sync>;

/// `Options` for [`Resolver::new`]. The zero value is usable: no dir means the
/// default cache dir, no timeout means [`DEFAULT_HTTP_TIMEOUT`], and no sources
/// means [`default_sources`].
pub struct Options {
    /// Cache directory; empty resolves to `%LOCALAPPDATA%\Potflix\meta`.
    pub dir: String,
    /// Per-request HTTP budget; zero means [`DEFAULT_HTTP_TIMEOUT`].
    pub timeout: Duration,
    /// The provider set; `None` selects the built-in seven. `Some(vec![])` is a
    /// deliberately empty chain (every lookup is a definitive miss).
    pub sources: Option<Vec<Arc<dyn Source>>>,
    /// Art-only providers, separate from title resolution. `None` uses the
    /// active `sources`; when those are the built-in seven, the dormant
    /// ANN and EpisoDate providers join the art list. An injected
    /// source set gets only itself, so injected tests stay hermetic.
    pub art_sources: Option<Vec<Arc<dyn Source>>>,
    /// A sink for the resolver's diagnostics (`metadata: source ... error: ...`).
    pub logf: Option<LogFn>,
    /// Cache-only: never touch the network, never spawn a fetch.
    pub offline: bool,
    /// Grace a lower-priority racing find waits for a higher-priority find
    /// before it settles; zero means RACE_GRACE_DEFAULT (300 ms).
    pub race_grace: Duration,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            dir: String::new(),
            timeout: Duration::ZERO,
            sources: None,
            art_sources: None,
            logf: None,
            offline: false,
            race_grace: Duration::ZERO,
        }
    }
}

/// `makeDefaultSources`: the built-in keyless providers in their ranking
/// order, sharing one connection pool. Regular primaries (Cinemeta, TVmaze,
/// IMDb) plus anime primaries (AniList, Tenrai, Kitsu, AnimeSchedule).
fn make_default_sources(timeout: Duration) -> Vec<Arc<dyn Source>> {
    let client = HttpClient::new(timeout);
    vec![
        Arc::new(TvmazeSource::new("https://api.tvmaze.com", client.clone())),
        Arc::new(AnilistSource::new(
            "https://graphql.anilist.co",
            client.clone(),
        )),
        Arc::new(TenraiSource::new("https://api.tenrai.org", client.clone())),
        Arc::new(KitsuSource::new(
            "https://kitsu.io/api/edge",
            client.clone(),
        )),
        Arc::new(CinemetaSource::new(
            "https://v3-cinemeta.strem.io",
            client.clone(),
        )),
        Arc::new(AnimescheduleSource::new(
            "https://animeschedule.net",
            client.clone(),
        )),
        Arc::new(ImdbSource::new(
            "https://api.graphql.imdb.com",
            ImdbClient::new(timeout),
        )),
    ]
}

/// The built-in source set for manual search. Bangumi contributes search rows
/// with posters but never joins the automatic title chain.
pub(crate) fn make_search_sources() -> Vec<Arc<dyn Source>> {
    let client = HttpClient::new(Duration::ZERO);
    let mut sources = make_default_sources(Duration::ZERO);
    sources.push(Arc::new(BangumiSource::new(
        crate::bangumi::BANGUMI_DEFAULT_BASE,
        client,
    )));
    sources
}

/// `DefaultSources`: the built-in keyless providers (TVmaze, AniList, Tenrai,
/// Kitsu, Cinemeta, AnimeSchedule and IMDb) in their ranking order.
pub fn default_sources() -> Vec<Arc<dyn Source>> {
    make_default_sources(Duration::ZERO)
}

/// The art-only providers: they never join title resolution, but supply a
/// poster when the ranked chain sources have none. Both are series-only and
/// self-gate movies before touching the wire.
fn make_dormant_art_sources(timeout: Duration) -> Vec<Arc<dyn Source>> {
    let client = HttpClient::new(timeout);
    vec![
        Arc::new(AnnSource::new(crate::ann::ANN_DEFAULT_BASE, client.clone())),
        Arc::new(EpisodateSource::new(
            crate::episodate::EPISODATE_DEFAULT_BASE,
            client,
        )),
    ]
}

/// A one-shot completion flag, Go's `chan struct{}`: `close` wakes every waiter.
#[derive(Debug, Default)]
pub(crate) struct Done {
    done: Mutex<bool>,
    signal: Condvar,
}

impl Done {
    pub(crate) fn new() -> Arc<Done> {
        Arc::new(Done::default())
    }

    /// `close(ch)`.
    pub(crate) fn close(&self) {
        let mut done = self.lock();
        *done = true;
        self.signal.notify_all();
    }

    /// Go's `select { case <-ch: ...; case <-ctx.Done(): ... }`: returns when the
    /// flag is closed or the scope ends, whichever happens first.
    pub(crate) fn wait(&self, cancel: &Cancel) {
        let mut done = self.lock();
        loop {
            if *done || cancel.is_cancelled() {
                return;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(done, Duration::from_millis(25))
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            done = guard;
        }
    }

    fn lock(&self) -> MutexGuard<'_, bool> {
        self.done
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Closes the flag on every exit path, Go's `defer close(done)`.
struct DoneGuard(Arc<Done>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        self.0.close();
    }
}

#[derive(Default)]
struct State {
    mem: HashMap<String, Media>,
    inflight: HashMap<String, Arc<Done>>,
    artwork_inflight: HashMap<String, Arc<Done>>,
    neg: HashMap<String, SystemTime>,
    probed: HashSet<String>,
    race_handles: Vec<std::thread::JoinHandle<()>>,
}

struct Inner {
    mu: Mutex<State>,
    dir: String,
    timeout: Duration,
    sources: Vec<Arc<dyn Source>>,
    art_sources: Vec<Arc<dyn Source>>,
    logf: Option<LogFn>,
    offline: bool,
    race_grace: Duration,
}

/// `Resolver` resolves `Query`s to episode titles without ever blocking on the
/// network in [`Resolver::resolve`]. Safe for concurrent use; cloneable, and
/// every clone shares the same memory, in-flight set and suppression map.
#[derive(Clone)]
pub struct Resolver {
    inner: Arc<Inner>,
}

impl Resolver {
    /// `New`: builds a resolver. A zero timeout takes
    /// [`DEFAULT_HTTP_TIMEOUT`]; `None` sources selects [`default_sources`].
    pub fn new(opts: Options) -> Resolver {
        let timeout = if opts.timeout.is_zero() {
            DEFAULT_HTTP_TIMEOUT
        } else {
            opts.timeout
        };
        let injected = opts.sources.is_some();
        let sources = match opts.sources {
            Some(sources) => sources,
            None => make_default_sources(timeout),
        };
        let art_sources = match opts.art_sources {
            Some(sources) => sources,
            None if injected => sources.clone(),
            None => {
                let mut sources = sources.clone();
                sources.extend(make_dormant_art_sources(timeout));
                sources
            }
        };
        Resolver {
            inner: Arc::new(Inner {
                mu: Mutex::new(State::default()),
                dir: resolve_cache_dir(&opts.dir),
                timeout,
                sources,
                art_sources,
                logf: opts.logf,
                offline: opts.offline,
                race_grace: if opts.race_grace.is_zero() {
                    RACE_GRACE_DEFAULT
                } else {
                    opts.race_grace
                },
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.inner
            .mu
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Reaps only finished race workers in the registry. A worker still
    /// blocked in its provider keeps its handle for a later pass and never
    /// blocks the current lookup. A panicked worker joins as Err and is
    /// discarded.
    pub(crate) fn reap_race_threads(&self) {
        let mut handles = {
            let mut state = self.lock();
            std::mem::take(&mut state.race_handles)
        };
        let mut pending: Vec<std::thread::JoinHandle<()>> = Vec::new();
        for handle in handles.drain(..) {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                pending.push(handle);
            }
        }
        if !pending.is_empty() {
            self.lock().race_handles.extend(pending);
        }
    }

    fn log(&self, message: &str) {
        if let Some(logf) = &self.inner.logf {
            logf(message);
        }
    }

    /// The resolver's cache directory.
    pub fn dir(&self) -> &str {
        &self.inner.dir
    }

    /// `orderedSources`: ranks providers per Kind; unknown names keep their
    /// relative order at the end so injected test sources are still tried.
    /// Series: TVmaze, AniList, Tenrai, Kitsu, AnimeSchedule, Cinemeta, IMDb.
    /// Movie: Cinemeta, AniList, Tenrai, Kitsu, AnimeSchedule, IMDb.
    pub fn ordered_sources(&self, q: &Query) -> Vec<Arc<dyn Source>> {
        let pref: &[(&str, i32)] = if q.kind == Kind::MOVIE {
            &[
                ("cinemeta", 0),
                ("anilist", 1),
                ("tenrai", 2),
                ("kitsu", 3),
                ("animeschedule", 4),
                ("imdb", 5),
            ]
        } else {
            &[
                ("tvmaze", 0),
                ("anilist", 1),
                ("tenrai", 2),
                ("kitsu", 3),
                ("animeschedule", 4),
                ("cinemeta", 5),
                ("imdb", 6),
            ]
        };
        let mut out = self.inner.sources.clone();
        out.sort_by_key(|source| {
            pref.iter()
                .find(|(name, _)| *name == source.name())
                .map_or(100, |(_, rank)| *rank)
        });
        out
    }

    /// The memory/disk precheck shared by the cache-only and blocking reads:
    /// a brief peek decides whether any disk read is needed at all, the reads
    /// (`cache_has`, `cache_load_entry`) run with no lock held, and the merge
    /// re-evaluates under a fresh lock whose guard is handed back still held,
    /// so a caller's inflight insert stays atomic with the check.
    fn cache_precheck(&self, key: &str, q: &Query) -> (CachePrecheck, MutexGuard<'_, State>) {
        let (mem_answers, probed, neg_fresh) = {
            let state = self.lock();
            let mem_answers = state
                .mem
                .get(key)
                .is_some_and(|media| media_answers(media, q));
            let probed = state.probed.contains(key);
            let neg_fresh = state
                .neg
                .get(key)
                .is_some_and(|&expiry| SystemTime::now() < expiry);
            if mem_answers && !probed {
                if let Some(media) = state.mem.get(key).cloned() {
                    return (CachePrecheck::Found(media), state);
                }
            }
            if !mem_answers && neg_fresh && !probed {
                return (CachePrecheck::Negative, state);
            }
            (mem_answers, probed, neg_fresh)
        };
        let has = cache_has(&self.inner.dir, key);
        let entry = if probed && has && (mem_answers || neg_fresh) {
            None
        } else {
            cache_load_entry(&self.inner.dir, key)
        };
        let mut state = self.lock();
        if let Some(media) = cached_answer(&mut state, key, q, has) {
            return (CachePrecheck::Found(media), state);
        }
        if let Some(expiry) = state.neg.get(key).copied() {
            if SystemTime::now() < expiry {
                if probed_live_with(&mut state, key, has) {
                    return (CachePrecheck::Negative, state);
                }
            } else {
                state.neg.remove(key);
            }
        }
        if let Some(entry) = entry {
            if entry.not_found {
                let expiry =
                    negative_mem_expiry(&entry.checked_at, SystemTime::now(), NEGATIVE_BACKOFF);
                state.neg.insert(key.to_string(), expiry);
                return (CachePrecheck::Negative, state);
            }
            if let Some(media) = entry.media
                && media_answers(&media, q)
            {
                state.mem.insert(key.to_string(), media.clone());
                return (CachePrecheck::Found(media), state);
            }
        }
        (CachePrecheck::Miss, state)
    }

    /// `ResolveCached`: [`Resolver::resolve`] without the fetch. `Some` when
    /// memory or disk can answer `q`, `None` otherwise -- never touching the
    /// network and never spawning a background fetch. A stale key (a live entry
    /// that cannot answer `q`) reports `None` so the caller routes it through its
    /// bounded fetch path instead of fanning out one uncancellable fetch per
    /// stale key.
    pub fn resolve_cached(&self, q: &Query) -> Option<Resolution> {
        let key = cache_key(q);
        let (outcome, _state) = self.cache_precheck(&key, q);
        match outcome {
            CachePrecheck::Found(media) => Some(resolve_from_media(&media, q)),
            CachePrecheck::Negative => Some(Resolution::default()),
            CachePrecheck::Miss => None,
        }
    }

    /// `Resolve` NEVER blocks on network: it returns from the memory/disk cache
    /// when present, else fires ONE background fetch per cache key
    /// (single-flight) and returns `Found=false`.
    pub fn resolve(&self, cancel: &Cancel, q: &Query) -> Result<Resolution, Error> {
        let key = cache_key(q);
        let (outcome, mut state) = self.cache_precheck(&key, q);
        match outcome {
            CachePrecheck::Found(media) => return Ok(resolve_from_media(&media, q)),
            CachePrecheck::Negative => return Ok(Resolution::default()),
            CachePrecheck::Miss => {}
        }
        if self.inner.offline {
            return Ok(Resolution::default());
        }
        if state.inflight.contains_key(&key) {
            return Ok(Resolution::default());
        }
        let done = Done::new();
        state.inflight.insert(key.clone(), Arc::clone(&done));
        drop(state);
        let me = self.clone();
        let cancel = cancel.clone();
        let q = q.clone();
        std::thread::spawn(move || me.background_fetch(cancel, q, &key, done));
        Ok(Resolution::default())
    }

    /// `backgroundFetch`: one fetch per key, in its own scope
    /// (`timeout * 4`), persisting a negative only for a definitive miss.
    pub(crate) fn background_fetch(&self, cancel: Cancel, q: Query, key: &str, done: Arc<Done>) {
        let _guard = DoneGuard(Arc::clone(&done));
        let fetch_cancel = child_scope(&cancel, self.inner.timeout * 4);
        let chain = self.fetch_media(&fetch_cancel, &q);
        let mut state = self.lock();
        state.inflight.remove(key);
        let timed_out = fetch_cancel.err().is_some();
        fetch_cancel.cancel();
        let Some(media) = chain.media else {
            if timed_out || !chain.definitive {
                return;
            }
            state
                .neg
                .insert(key.to_string(), SystemTime::now() + NEGATIVE_BACKOFF);
            drop(state);
            if let Err(err) = cache_store_negative(&self.inner.dir, key) {
                self.log(&format!("metadata: cache store negative {key:?}: {err}"));
            }
            return;
        };
        state.mem.insert(key.to_string(), media.clone());
        state.neg.remove(key);
        drop(state);
        if let Err(err) = cache_store(&self.inner.dir, key, &media) {
            self.log(&format!("metadata: cache store {key:?}: {err}"));
        }
        if let Some(art_q) = &chain.artwork_query {
            self.spawn_artwork_backfill(&cancel, key, art_q, &media);
        }
    }

    /// `LookupNow`: the blocking form for CLI/tests -- fetch if needed, then
    /// resolve.
    pub fn lookup_now(&self, cancel: &Cancel, q: &Query) -> Result<Resolution, Error> {
        self.lookup_now_force(cancel, q, false)
    }

    /// `LookupNowForce`: `force=true` bypasses the memory/disk cache and the
    /// negative backoff for this query, fetches fresh, and rewrites the cache
    /// entry on success. Offline still serves a miss.
    pub fn lookup_now_force(
        &self,
        cancel: &Cancel,
        q: &Query,
        force: bool,
    ) -> Result<Resolution, Error> {
        self.lookup_now_force_src(cancel, q, force)
            .map(|(resolution, _)| resolution)
    }

    /// `LookupNowForceSrc` with provenance: the flag reports whether a FOUND
    /// resolution was served from the memory/disk cache without a fetch.
    /// `force=true` never reports `true`; a miss reports `false`.
    pub fn lookup_now_force_src(
        &self,
        cancel: &Cancel,
        q: &Query,
        force: bool,
    ) -> Result<(Resolution, bool), Error> {
        let key = cache_key(q);
        let mut prev_neg: Option<SystemTime> = None;
        let mut state;
        if !force {
            let (outcome, guard) = self.cache_precheck(&key, q);
            match outcome {
                CachePrecheck::Found(media) => {
                    return Ok((resolve_from_media(&media, q), true));
                }
                CachePrecheck::Negative => return Ok((Resolution::default(), false)),
                CachePrecheck::Miss => state = guard,
            }
        } else {
            state = self.lock();
            prev_neg = state.neg.get(&key).copied();
            state.neg.remove(&key);
        }
        if self.inner.offline {
            return Ok((Resolution::default(), false));
        }
        if let Some(done) = state.inflight.get(&key).cloned() {
            drop(state);
            done.wait(cancel);
            if let Some(reason) = cancel.err() {
                return Err(Error::Cancelled(reason));
            }
            let state = self.lock();
            if let Some(media) = state.mem.get(&key) {
                return Ok((resolve_from_media(media, q), false));
            }
            if let Some(expiry) = state.neg.get(&key).copied()
                && SystemTime::now() < expiry
            {
                return Ok((Resolution::default(), false));
            }
            return Err(Error::unavailable(format!(
                "metadata: concurrent fetch failed transiently for {key:?}: {}",
                crate::LOOKUP_UNAVAILABLE_MESSAGE
            )));
        }
        let done = Done::new();
        state.inflight.insert(key.clone(), Arc::clone(&done));
        drop(state);

        let budget = child_scope(cancel, self.inner.timeout * 4);
        let chain = self.fetch_media(&budget, q);
        let reason = budget.err();
        budget.cancel();

        let mut state = self.lock();
        state.inflight.remove(&key);
        let _guard = DoneGuard(done);
        let Some(mut media) = chain.media else {
            if let Some(reason) = reason {
                if force && let Some(prev) = prev_neg {
                    state.neg.insert(key.clone(), prev);
                }
                if cancel.err().is_some() {
                    let parent = cancel.err().unwrap_or(reason);
                    return Err(Error::Cancelled(parent));
                }
                return Err(Error::unavailable(format!(
                    "metadata: lookup budget exceeded for {key:?} ({reason}): {}",
                    crate::LOOKUP_UNAVAILABLE_MESSAGE
                )));
            }
            if !chain.definitive {
                if force && let Some(prev) = prev_neg {
                    state.neg.insert(key.clone(), prev);
                }
                return Err(match chain.err {
                    Some(fetch_err) => Error::unavailable(format!(
                        "metadata: transient lookup failure for {key:?} ({fetch_err}): {}",
                        crate::LOOKUP_UNAVAILABLE_MESSAGE
                    )),
                    None => Error::unavailable(format!(
                        "metadata: transient lookup failure for {key:?}: {}",
                        crate::LOOKUP_UNAVAILABLE_MESSAGE
                    )),
                });
            }
            state
                .neg
                .insert(key.clone(), SystemTime::now() + NEGATIVE_BACKOFF);
            drop(state);
            if let Err(err) = cache_store_negative(&self.inner.dir, &key) {
                self.log(&format!("metadata: cache store negative {key:?}: {err}"));
            }
            return Ok((Resolution::default(), false));
        };
        state.mem.insert(key.clone(), media.clone());
        state.neg.remove(&key);
        drop(state);
        if let Err(err) = cache_store(&self.inner.dir, &key, &media) {
            self.log(&format!("metadata: cache store {key:?}: {err}"));
        }
        if let Some(art_q) = &chain.artwork_query
            && let Some(done) = self.spawn_artwork_backfill(cancel, &key, art_q, &media)
        {
            done.wait(cancel);
            let state = self.lock();
            if let Some(fresh) = state.mem.get(&key)
                && same_media_identity(fresh, &media)
            {
                media = fresh.clone();
            }
        }
        Ok((resolve_from_media(&media, q), false))
    }

    /// Removes one cache entry from memory and disk under the State lock, so
    /// the delete is serialized against the probed-live revalidation path and
    /// a probe-warmed entry never survives its own delete. The disk delete
    /// runs under the lock; callers are infrequent clears, never a hot lookup
    /// path. An absent or empty key is a no-op, and a disk error leaves memory
    /// untouched.
    pub fn cache_delete(&self, key: &str) -> Result<(), Error> {
        let mut state = self.lock();
        let _ = crate::cache::cache_delete(&self.inner.dir, key)?;
        state.mem.remove(key);
        state.neg.remove(key);
        state.probed.remove(key);
        Ok(())
    }

    /// `(*Resolver).CacheLive`: probes the resolver's own cache directory for a
    /// header-live answer to `key`. The [`cache_live`] gate reads only the
    /// record header (key, schema, not_found, checked_at freshness, and media
    /// source). Corrupt non-header payloads still report live here and heal on
    /// the next full lookup. See [`Resolver::probe_cache`].
    pub fn cache_live(&self, key: &str) -> bool {
        cache_live(&self.inner.dir, key)
    }

    /// `ProbeCache`: whether `key` has a live cache answer without ever fetching,
    /// warming the in-memory fast path so a later lookup for the same key is
    /// served without another store read. This verdict is stricter than
    /// [`cache_live`]: the entry is fully decoded here, so a header-valid entry
    /// with a corrupt episode payload reports false here while `cache_live`
    /// reports true. That split is intentional. `cache_live` is a header gate
    /// for scan-and-skip callers. A corrupt payload is never warmed into
    /// memory; it falls through to a full lookup, which re-fetches and
    /// self-heals the record. Warmed entries are marked probed so an entry
    /// removed after the probe is never served from memory.
    pub fn probe_cache(&self, key: &str) -> bool {
        if key.is_empty() {
            return false;
        }
        let Some(entry) = cache_load_entry(&self.inner.dir, key) else {
            return false;
        };
        let mut state = self.lock();
        if entry.not_found {
            let expiry =
                negative_mem_expiry(&entry.checked_at, SystemTime::now(), NEGATIVE_BACKOFF);
            state.neg.insert(key.to_string(), expiry);
            state.probed.insert(key.to_string());
            return true;
        }
        match entry.media {
            Some(media) => {
                state.mem.insert(key.to_string(), media);
                state.probed.insert(key.to_string());
                true
            }
            None => false,
        }
    }

    /// Registers an in-flight fetch for `key` (the test seam Go's direct
    /// `r.inflight[key] = done` provides).
    #[cfg(test)]
    pub(crate) fn set_inflight(&self, key: &str, done: Arc<Done>) {
        self.lock().inflight.insert(key.to_string(), done);
    }

    /// Whether `key` is suppressed in memory (Go's `_, ok := r.neg[key]`).
    #[cfg(test)]
    pub(crate) fn neg_suppressed(&self, key: &str) -> bool {
        self.lock().neg.contains_key(key)
    }

    /// The in-memory suppression expiry for `key`.
    #[cfg(test)]
    pub(crate) fn neg_expiry(&self, key: &str) -> Option<SystemTime> {
        self.lock().neg.get(key).copied()
    }

    /// Registered race-worker handles not yet reaped (the reap test seam).
    #[cfg(test)]
    pub(crate) fn race_thread_count(&self) -> usize {
        self.lock().race_handles.len()
    }
}

/// The `cache_precheck` verdict. `Found` merges go through the returned
/// guard's `mem` insert either way, so memory and disk hits share one arm.
enum CachePrecheck {
    Found(Media),
    Negative,
    Miss,
}

/// The cached positive that can answer `q`, with a probe-warmed entry
/// revalidated exactly as Go's `probedLive` does: an entry invalidated after the
/// probe must never be served from warmed memory. `has` is the presence sample
/// the caller took outside the lock.
fn cached_answer(state: &mut State, key: &str, q: &Query, has: bool) -> Option<Media> {
    if !state
        .mem
        .get(key)
        .is_some_and(|media| media_answers(media, q))
    {
        return None;
    }
    if !probed_live_with(state, key, has) {
        return None;
    }
    state.mem.get(key).cloned()
}

/// `probedLive`: revalidates a probe-warmed entry -- an entry invalidated after
/// the probe must never be served from warmed memory. Keys never warmed by
/// `ProbeCache` report true without any I/O. `has` is the presence sample the
/// caller took outside the lock, so this runs with no disk access.
fn probed_live_with(state: &mut State, key: &str, has: bool) -> bool {
    if !state.probed.contains(key) {
        return true;
    }
    if has {
        return true;
    }
    state.mem.remove(key);
    state.neg.remove(key);
    state.probed.remove(key);
    false
}

enum FoundClass {
    Strong(Media),
    Weak(Media),
    Bare(Media),
    Drop,
}

enum RaceOutcome {
    Found(Media),
    Miss,
    Err(Error),
    Aborted,
}

struct RaceMsg {
    rank: usize,
    outcome: RaceOutcome,
}

fn cancel_scopes(scopes: &[Cancel]) {
    for scope in scopes {
        scope.cancel();
    }
}

fn take_min_strong(strongs: &mut Vec<(usize, u64, Media)>) -> Option<Media> {
    let at = strongs.iter().enumerate().min_by_key(|(_, s)| s.0).map(|(i, _)| i)?;
    Some(strongs.swap_remove(at).2)
}

fn pick_weak(candidates: &[(usize, Media)], title: &str) -> Media {
    let mut sorted: Vec<(usize, Media)> = candidates
        .iter()
        .map(|(rank, media)| (*rank, media.clone()))
        .collect();
    sorted.sort_by_key(|(rank, _)| *rank);
    let mut weighted: Vec<(i32, Media)> = sorted
        .into_iter()
        .map(|(rank, media)| (CHAIN_WEIGHT_BASE - rank as i32, media))
        .collect();
    let at = pick_chain_candidate(title, &weighted).unwrap_or(0);
    weighted.swap_remove(at).1
}

/// The outcome of one chain walk: Go's `(media, definitive, error)` triple.
struct Chain {
    media: Option<Media>,
    definitive: bool,
    err: Option<Error>,
    artwork_query: Option<Query>,
}

impl Chain {
    fn found(media: Media) -> Chain {
        Chain {
            media: Some(media),
            definitive: true,
            err: None,
            artwork_query: None,
        }
    }

    fn missed() -> Chain {
        Chain {
            media: None,
            definitive: true,
            err: None,
            artwork_query: None,
        }
    }

    fn transient(err: Option<Error>) -> Chain {
        Chain {
            media: None,
            definitive: false,
            err,
            artwork_query: None,
        }
    }
}

impl Resolver {
    /// `fetchMedia`: the chain, then ONE bounded retry under the alternate title
    /// and ONLY after a definitive primary miss. A winning media whose artwork
    /// is unusable for Discord returns at once: the caller persists the
    /// winner first, then spawns the ONE background artwork backfill for
    /// its cache key, so neither path waits on the extra provider lookups.
    /// `artwork_query` carries the query the winner was found under.
    fn fetch_media(&self, cancel: &Cancel, q: &Query) -> Chain {
        let primary = self.fetch_chain(cancel, q);
        if let Some(media) = primary.media {
            let mut chain = Chain::found(media);
            chain.artwork_query = Some(q.clone());
            return chain;
        }
        if !primary.definitive {
            return Chain::transient(primary.err);
        }
        let Some(alt) = alternate_query(q) else {
            return Chain {
                media: None,
                definitive: true,
                err: primary.err,
                artwork_query: None,
            };
        };
        if cancel.err().is_some() {
            return Chain {
                media: None,
                definitive: true,
                err: primary.err,
                artwork_query: None,
            };
        }
        let secondary = self.fetch_chain(cancel, &alt);
        if let Some(media) = secondary.media {
            let mut chain = Chain::found(media);
            chain.artwork_query = Some(alt);
            return chain;
        }
        if !secondary.definitive {
            return Chain::transient(secondary.err);
        }
        Chain::missed()
    }

    /// Spawns the ONE background artwork backfill for `key`: returns media
    /// at once, and the thread runs the same bounded attempts as
    /// [`Resolver::backfill_artwork`] under a `timeout * 4` child scope of
    /// the caller's cancel token. Dedup is one slot per cache key in
    /// `State::artwork_inflight`; a second caller gets the existing done
    /// flag to wait on, never a second thread. A spawn failure releases the
    /// slot, closes the flag, and returns `None` so the lookup never fails.
    /// Offline, usable artwork, and an already-cancelled caller spawn
    /// nothing. The caller must have persisted the winner first, so the
    /// thread merges into a fresh cache entry (see
    /// [`Resolver::run_artwork_backfill`]).
    fn spawn_artwork_backfill(
        &self,
        cancel: &Cancel,
        key: &str,
        q: &Query,
        media: &Media,
    ) -> Option<Arc<Done>> {
        if self.inner.offline || !artwork_unusable(&media.artwork) || cancel.err().is_some() {
            return None;
        }
        let done = {
            let mut state = self.lock();
            if let Some(existing) = state.artwork_inflight.get(key) {
                return Some(Arc::clone(existing));
            }
            let done = Done::new();
            state.artwork_inflight.insert(key.to_string(), Arc::clone(&done));
            done
        };
        let me = self.clone();
        let key_owned = key.to_string();
        let q_owned = q.clone();
        let media_owned = media.clone();
        let parent = cancel.clone();
        let thread_done = Arc::clone(&done);
        let spawned = std::thread::Builder::new()
            .name("metadata-artwork".to_string())
            .spawn(move || {
                me.run_artwork_backfill(parent, &key_owned, q_owned, media_owned, thread_done)
            });
        if spawned.is_err() {
            self.lock().artwork_inflight.remove(key);
            done.close();
            return None;
        }
        Some(done)
    }

    /// The background backfill thread: runs the bounded attempts on a copy
    /// of the winner, then merges ONLY the artwork into the fresh cache
    /// entry for `key` -- and only when that entry is still the same media
    /// (source, id, title, kind) with artwork still unusable. A newer or
    /// different cached media, a vanished or negative entry, or an already
    /// usable cover aborts the merge untouched. The dedup slot and the done
    /// flag release on every exit.
    fn run_artwork_backfill(
        &self,
        cancel: Cancel,
        key: &str,
        q: Query,
        media: Media,
        done: Arc<Done>,
    ) {
        struct Release {
            resolver: Resolver,
            key: String,
            done: Arc<Done>,
        }
        impl Drop for Release {
            fn drop(&mut self) {
                self.resolver.lock().artwork_inflight.remove(&self.key);
                self.done.close();
            }
        }
        let _release = Release {
            resolver: self.clone(),
            key: key.to_string(),
            done,
        };
        let scope = child_scope(&cancel, self.inner.timeout * 4);
        let enriched = self.backfill_artwork(&scope, &q, media.clone());
        scope.cancel();
        if artwork_unusable(&enriched.artwork) {
            return;
        }
        let Some(entry) = cache_load_entry(&self.inner.dir, key) else {
            return;
        };
        if entry.not_found {
            return;
        }
        let Some(mut fresh) = entry.media else {
            return;
        };
        if !same_media_identity(&fresh, &media) || !artwork_unusable(&fresh.artwork) {
            return;
        }
        fresh.artwork = enriched.artwork;
        {
            let mut state = self.lock();
            if let Some(current) = state.mem.get(key)
                && (!same_media_identity(current, &media) || !artwork_unusable(&current.artwork))
            {
                return;
            }
            state.mem.insert(key.to_string(), fresh.clone());
        }
        if let Err(err) = cache_store(&self.inner.dir, key, &fresh) {
            self.log(&format!("metadata: cache store artwork {key:?}: {err}"));
        }
    }

    /// `backfillArtwork`: a winner whose own poster is unusable for Discord
    /// gets a ranked, bounded set of DIRECT provider lookups (never
    /// `fetch_media`: no recursion). The winner's own cover wins when usable;
    /// otherwise providers are tried from the separate art-source list in
    /// class order -- movie Cinemeta then AniList, TV TVmaze then EpisoDate
    /// then Cinemeta, anime AniList then Tenrai then Kitsu then ANN
    /// then TVmaze -- and the first usable cover on a real title/year
    /// match is adopted. Each lookup runs in its own bounded child scope; at
    /// most `MAX_ARTWORK_FALLBACK_ATTEMPTS` lookups happen, and cancellation
    /// ends the walk. A miss, error, wrong title/year, or unusable cover only
    /// moves to the next provider: the chain winner, its title and its
    /// identity are never changed, and the winner is always returned.
    fn backfill_artwork(&self, cancel: &Cancel, q: &Query, mut media: Media) -> Media {
        if !artwork_unusable(&media.artwork) {
            return media;
        }
        let mut attempts = 0;
        for name in artwork_fallback_names(&media, q) {
            if *name == media.source.as_str() {
                continue;
            }
            if attempts >= MAX_ARTWORK_FALLBACK_ATTEMPTS {
                break;
            }
            if cancel.err().is_some() {
                break;
            }
            let Some(source) = self.inner.art_sources.iter().find(|s| s.name() == *name) else {
                continue;
            };
            let scope = child_scope(cancel, self.inner.timeout);
            let found = source.find(&scope, q);
            scope.cancel();
            attempts += 1;
            let Ok(Some(hit)) = found else {
                continue;
            };
            if !artwork_candidate_matches(&media, &hit) || artwork_unusable(&hit.artwork) {
                continue;
            }
            media.artwork = hit.artwork;
            break;
        }
        media
    }

    /// Racing chain dispatch: zero or one source keeps the exact sequential
    /// walk; two or more sources race concurrently under the priority and
    /// grace rules in fetch_chain_race.
    fn fetch_chain(&self, cancel: &Cancel, q: &Query) -> Chain {
        self.reap_race_threads();
        let sources = self.ordered_sources(q);
        if sources.len() <= 1 {
            return self.fetch_chain_sequential(cancel, q, &sources);
        }
        self.fetch_chain_race(cancel, q, sources)
    }

    /// Classifies one raw provider answer with the sequential walk rules:
    /// a synopsis-less movie or episode answer is the bare fallback, a
    /// missing episode or season pack drops the answer, and an eligible
    /// answer is strong when its title scores at least CHAIN_STRONG_TITLE
    /// against the normalized query, otherwise weak.
    fn classify_found(
        &self,
        source_name: &str,
        mut media: Media,
        q: &Query,
        normalized_query: &str,
    ) -> FoundClass {
        if media.source.is_empty() {
            media.source = source_name.to_string();
        }
        if media.kind == Kind::MOVIE || q.kind == Kind::MOVIE {
            if media.synopsis.trim().is_empty() {
                self.log(&format!(
                    "metadata: source {} answers {:?} without a synopsis, trying next",
                    source_name, q.title
                ));
                return FoundClass::Bare(media);
            }
        } else if q.episode == 0 && q.season > 0 {
            if !season_pack_answers_normalized(&media, q, normalized_query)
                || media.synopsis.trim().is_empty()
            {
                self.log(&format!(
                    "metadata: source {} lacks season {} for {:?}, trying next",
                    source_name, q.season, q.title
                ));
                return FoundClass::Drop;
            }
        } else if let Some(ep) = match_episode_ref(&media.episodes, q) {
            if ep.synopsis.trim().is_empty() && media.synopsis.trim().is_empty() {
                self.log(&format!(
                    "metadata: source {} answers episode {} for {:?} without a synopsis, trying next",
                    source_name, q.episode, q.title
                ));
                return FoundClass::Bare(media);
            }
        } else {
            self.log(&format!(
                "metadata: source {} lacks episode {} for {:?}, trying next",
                source_name, q.episode, q.title
            ));
            return FoundClass::Drop;
        }
        if title_similarity_normalized_query(normalized_query, &media.title) >= CHAIN_STRONG_TITLE
        {
            FoundClass::Strong(media)
        } else {
            self.log(&format!(
                "metadata: source {} answers {:?} with a weaker title, keeping it for the cross-source pick",
                source_name, q.title
            ));
            FoundClass::Weak(media)
        }
    }

    /// Racing fetchChain: every source runs in its own scoped thread under
    /// its own child Cancel scope and sends its raw answer to one channel.
    /// Workers behind rank zero wait at a gate that opens when every
    /// higher-priority source has finished or after RACE_SPAWN_STAGGER, so
    /// a fast strong answer settles before lower providers are ever called.
    /// Acceptance: a strong answer settles at once when no higher-priority
    /// source is pending, beating held weak and bare answers; the first
    /// held find (any class) starts the grace clock, and on grace expiry
    /// the best held find settles (earliest strong, else the cross-source
    /// pick over held weak answers, else bare) and every scope is
    /// cancelled. Weak and bare answers otherwise wait for all sources to
    /// finish, preserving the cross-source pick and the bare fallback.
    /// With no find: any error is transient (the wave-1 rule, keeping the
    /// lowest-rank error), a clean all-miss is definitive.
    fn fetch_chain_race(&self, cancel: &Cancel, q: &Query, sources: Vec<Arc<dyn Source>>) -> Chain {
        use std::sync::mpsc;
        let n = sources.len();
        let (tx, rx) = mpsc::channel::<RaceMsg>();
        let gate_finished = Arc::new(Mutex::new(HashSet::<usize>::new()));
        let start = Instant::now();
        let mut scopes: Vec<Cancel> = Vec::with_capacity(n);
        let mut spawn_errors: Vec<(usize, Error)> = Vec::new();
        let mut race_handles: Vec<std::thread::JoinHandle<()>> = Vec::new();
        for (rank, source) in sources.iter().enumerate() {
            let scope = child_scope(cancel, self.inner.timeout * 4);
            scopes.push(scope.clone());
            let worker_tx = tx.clone();
            let worker_gate = Arc::clone(&gate_finished);
            let worker_scope = scope.clone();
            let worker_source = Arc::clone(source);
            let worker_q = q.clone();
            let spawned = std::thread::Builder::new()
                .name(format!("metadata-source-{rank}"))
                .spawn(move || {
                    if rank > 0 {
                        loop {
                            if worker_scope.err().is_some() {
                                let _ = worker_tx.send(RaceMsg {
                                    rank,
                                    outcome: RaceOutcome::Aborted,
                                });
                                return;
                            }
                            let open = {
                                let done = worker_gate
                                    .lock()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                                (0..rank).all(|r| done.contains(&r))
                            };
                            if open || start.elapsed() >= RACE_SPAWN_STAGGER {
                                break;
                            }
                            if worker_scope.wait(Duration::from_millis(2)).is_err() {
                                let _ = worker_tx.send(RaceMsg {
                                    rank,
                                    outcome: RaceOutcome::Aborted,
                                });
                                return;
                            }
                        }
                    }
                    let outcome = match worker_source.find(&worker_scope, &worker_q) {
                        Ok(Some(media)) => RaceOutcome::Found(media),
                        Ok(None) => RaceOutcome::Miss,
                        Err(err) => RaceOutcome::Err(err),
                    };
                    let _ = worker_tx.send(RaceMsg { rank, outcome });
                });
            match spawned {
                Ok(handle) => race_handles.push(handle),
                Err(_) => {
                    spawn_errors.push((rank, Error::other("metadata: source thread spawn failed")))
                }
            }
        }
        if !race_handles.is_empty() {
            self.lock().race_handles.extend(race_handles);
        }
        drop(tx);
        let normalized_query = normalize_title(&q.title);
        let mut pending = vec![true; n];
        let mut remaining = n;
        let mut strongs: Vec<(usize, u64, Media)> = Vec::new();
        let mut candidates: Vec<(usize, Media)> = Vec::new();
        let mut bare: Option<(usize, Media)> = None;
        let mut errors: Vec<(usize, Error)> = Vec::new();
        let mut seq: u64 = 0;
        let grace = self.inner.race_grace;
        let mut grace_deadline: Option<Instant> = None;
        for (rank, err) in spawn_errors {
            pending[rank] = false;
            remaining -= 1;
            self.log(&format!("metadata: source {} error: {err}", sources[rank].name()));
            errors.push((rank, err));
            gate_finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(rank);
        }
        let mut cancelled = false;
        let mut disconnected = false;
        loop {
            if remaining == 0 {
                break;
            }
            let wait = match grace_deadline {
                Some(d) => d
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(25)),
                None => Duration::from_millis(25),
            };
            let msg = match rx.recv_timeout(wait) {
                Ok(msg) => msg,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    if grace_deadline.is_some_and(|d| Instant::now() >= d) {
                        break;
                    }
                    if cancel.err().is_some() {
                        cancelled = true;
                        break;
                    }
                    continue;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            };
            let rank = msg.rank;
            if rank >= n || !pending[rank] {
                continue;
            }
            pending[rank] = false;
            remaining -= 1;
            seq += 1;
            let mut settle: Option<Media> = None;
            match msg.outcome {
                RaceOutcome::Found(media) => {
                    match self.classify_found(sources[rank].name(), media, q, &normalized_query) {
                        FoundClass::Strong(media) => {
                            strongs.push((rank, seq, media));
                            if grace_deadline.is_none() {
                                grace_deadline = Some(Instant::now() + grace);
                            }
                        }
                        FoundClass::Weak(media) => {
                            candidates.push((rank, media));
                            if grace_deadline.is_none() {
                                grace_deadline = Some(Instant::now() + grace);
                            }
                        }
                        FoundClass::Bare(media) => {
                            if bare.as_ref().is_none_or(|(r, _)| rank < *r) {
                                bare = Some((rank, media));
                            }
                            if grace_deadline.is_none() {
                                grace_deadline = Some(Instant::now() + grace);
                            }
                        }
                        FoundClass::Drop => {}
                    }
                }
                RaceOutcome::Miss => {}
                RaceOutcome::Err(err) => {
                    self.log(&format!(
                        "metadata: source {} error: {err}",
                        sources[rank].name()
                    ));
                    errors.push((rank, err));
                }
                RaceOutcome::Aborted => {
                    let reason = scopes[rank]
                        .err()
                        .or_else(|| cancel.err())
                        .unwrap_or(CancelError::Cancelled);
                    errors.push((rank, Error::Cancelled(reason)));
                }
            }
            if !strongs.is_empty() {
                let min_rank = strongs.iter().map(|s| s.0).min().unwrap_or(usize::MAX);
                if !(0..min_rank).any(|r| pending[r]) {
                    settle = take_min_strong(&mut strongs);
                }
            }
            if let Some(media) = settle {
                cancel_scopes(&scopes);
                self.reap_race_threads();
                return Chain::found(media);
            }
            gate_finished
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(rank);
        }
        cancel_scopes(&scopes);
        self.reap_race_threads();
        let grace_expired = remaining > 0
            && !cancelled
            && !disconnected
            && grace_deadline.is_some_and(|d| Instant::now() >= d);
        if grace_expired {
            if let Some(s) = strongs.iter().min_by_key(|s| s.1) {
                return Chain::found(s.2.clone());
            }
            if !candidates.is_empty() {
                return Chain::found(pick_weak(&candidates, &q.title));
            }
            if let Some((_, media)) = bare {
                return Chain::found(media);
            }
        }
        if !strongs.is_empty() {
            let media = take_min_strong(&mut strongs).unwrap_or_else(|| unreachable!());
            return Chain::found(media);
        }
        if !candidates.is_empty() {
            return Chain::found(pick_weak(&candidates, &q.title));
        }
        if let Some((_, media)) = bare {
            return Chain::found(media);
        }
        if !errors.is_empty() {
            let first = errors
                .iter()
                .min_by_key(|(rank, _)| *rank)
                .map(|(_, err)| err.clone());
            return Chain::transient(first);
        }
        if remaining > 0 || cancel.err().is_some() {
            let reason = cancel.err().unwrap_or(CancelError::Cancelled);
            return Chain::transient(Some(Error::Cancelled(reason)));
        }
        Chain::missed()
    }

    /// Sequential fetchChain (zero or one source): the original walk. An
    /// error is recorded and the walk continues (the first error is kept),
    /// a strong title settles at once, weaker answers are collected for
    /// the cross-source pick, and a synopsis-less answer is kept as bare.
    /// Any source error without a find is transient; a clean all-miss is
    /// definitive.
    fn fetch_chain_sequential(&self, cancel: &Cancel, q: &Query, sources: &[Arc<dyn Source>]) -> Chain {
        let mut saw_error = false;
        let mut first_err: Option<Error> = None;
        let mut bare: Option<Media> = None;
        let mut candidates: Vec<(i32, Media)> = Vec::new();
        let normalized_query = normalize_title(&q.title);
        for (rank, source) in sources.iter().enumerate() {
            match source.find(cancel, q) {
                Err(err) => {
                    self.log(&format!("metadata: source {} error: {err}", source.name()));
                    saw_error = true;
                    if first_err.is_none() {
                        first_err = Some(err);
                    }
                    continue;
                }
                Ok(None) => {
                    continue;
                }
                Ok(Some(mut media)) => {
                    if media.source.is_empty() {
                        media.source = source.name().to_string();
                    }
                    if media.kind == Kind::MOVIE || q.kind == Kind::MOVIE {
                        if media.synopsis.trim().is_empty() {
                            self.log(&format!(
                                "metadata: source {} answers {:?} without a synopsis, trying next",
                                source.name(),
                                q.title
                            ));
                            if bare.is_none() {
                                bare = Some(media);
                            }
                            continue;
                        }
                    } else if q.episode == 0 && q.season > 0 {
                        if !season_pack_answers_normalized(&media, q, &normalized_query)
                            || media.synopsis.trim().is_empty()
                        {
                            self.log(&format!(
                                "metadata: source {} lacks season {} for {:?}, trying next",
                                source.name(),
                                q.season,
                                q.title
                            ));
                            continue;
                        }
                    } else if let Some(ep) = match_episode_ref(&media.episodes, q) {
                        if ep.synopsis.trim().is_empty() && media.synopsis.trim().is_empty() {
                            self.log(&format!(
                                "metadata: source {} answers episode {} for {:?} without a synopsis, trying next",
                                source.name(),
                                q.episode,
                                q.title
                            ));
                            if bare.is_none() {
                                bare = Some(media);
                            }
                            continue;
                        }
                    } else {
                        self.log(&format!(
                            "metadata: source {} lacks episode {} for {:?}, trying next",
                            source.name(),
                            q.episode,
                            q.title
                        ));
                        continue;
                    }
                    if title_similarity_normalized_query(&normalized_query, &media.title)
                        >= CHAIN_STRONG_TITLE
                    {
                        return Chain::found(media);
                    }
                    self.log(&format!(
                        "metadata: source {} answers {:?} with a weaker title, keeping it for the cross-source pick",
                        source.name(),
                        q.title
                    ));
                    candidates.push((CHAIN_WEIGHT_BASE - rank as i32, media));
                }
            }
        }
        if !candidates.is_empty() {
            let at = pick_chain_candidate(&q.title, &candidates).unwrap_or(0);
            return Chain::found(candidates.swap_remove(at).1);
        }
        if let Some(media) = bare {
            return Chain::found(media);
        }
        if saw_error {
            return Chain::transient(first_err);
        }
        if let Some(reason) = cancel.err() {
            return Chain::transient(Some(Error::Cancelled(reason)));
        }
        Chain::missed()
    }
}

/// Pick the best collected cross-provider answer with [`pick_best_show`]: an
/// exact normalized title excludes near matches; otherwise candidates within a
/// 0.1 title band tie, broken by higher provider weight then a fuller episode
/// table. `None` only when every candidate is below the matcher's floor; the
/// caller then keeps the first eligible answer.
pub(crate) fn pick_chain_candidate(query: &str, cands: &[(i32, Media)]) -> Option<usize> {
    let shows: Vec<ShowCand> = cands
        .iter()
        .map(|(weight, media)| ShowCand {
            name: media.title.clone(),
            weight: *weight,
            episode_count: media.episodes.len() as i32,
            aliases: chain_aliases(&media.title),
        })
        .collect();
    let winner = pick_best_show(query, &shows)?;
    shows.iter().position(|cand| *cand == winner)
}

/// The franchise head a provider puts before a ` -Subtitle` tail
/// (`Re:ZERO -Starting Life in Another World-` -> `Re:ZERO`). It lets a short
/// query match the main entry as an alias without inventing a title: the
/// provider's own string is the only source, and the colon form
/// (`Erased: WW2's Heroes of Color`) is deliberately not split.
fn chain_aliases(title: &str) -> Vec<String> {
    match title.split_once(" -") {
        Some((head, tail)) if !head.trim().is_empty() && !tail.trim().is_empty() => {
            vec![head.trim().to_string()]
        }
        _ => Vec::new(),
    }
}

/// The artwork fallback order for one winner. Movie posters come from
/// Cinemeta first, TV posters from TVmaze then EpisoDate, and anime posters
/// from AniList, Tenrai, Kitsu and ANN before TVmaze. The winner's
/// own source is skipped by the caller: its poster was already tried and
/// found unusable. Names mirror [`Source::name`], so injected fakes join the
/// same ranking.
fn artwork_fallback_names(media: &Media, q: &Query) -> &'static [&'static str] {
    if media.kind == Kind::MOVIE || q.kind == Kind::MOVIE {
        &["cinemeta", "anilist"]
    } else if matches!(
        media.source.as_str(),
        "anilist" | "tenrai" | "kitsu" | "animeschedule" | "ann"
    ) {
        &["anilist", "tenrai", "kitsu", "ann", "tvmaze"]
    } else {
        &["tvmaze", "episodate", "cinemeta"]
    }
}

/// Two titles name the same work when they are equal after trimming, equal
/// after the matcher's exact normalization (case and punctuation), or when
/// the franchise-head alias from [`chain_aliases`] matches on either side.
fn artwork_title_matches(winner: &Media, hit: &Media) -> bool {
    let wanted = winner.title.trim();
    let offered = hit.title.trim();
    if wanted.is_empty() || offered.is_empty() {
        return false;
    }
    let wanted_normalized = normalize_title(wanted);
    let offered_normalized = normalize_title(offered);
    let same = |a: &str, a_normalized: &str, b: &str, b_normalized: &str| {
        a == b || a_normalized == b_normalized
    };
    if same(wanted, &wanted_normalized, offered, &offered_normalized) {
        return true;
    }
    let wanted_aliases = chain_aliases(wanted);
    let offered_aliases = chain_aliases(offered);
    let wanted_alias_norms: Vec<String> =
        wanted_aliases.iter().map(|a| normalize_title(a)).collect();
    let offered_alias_norms: Vec<String> =
        offered_aliases.iter().map(|a| normalize_title(a)).collect();
    wanted_aliases
        .iter()
        .zip(&wanted_alias_norms)
        .any(|(alias, alias_norm)| {
            same(alias, alias_norm, offered, &offered_normalized)
                || offered_aliases
                    .iter()
                    .zip(&offered_alias_norms)
                    .any(|(other, other_norm)| same(alias, alias_norm, other, other_norm))
        })
        || offered_aliases
            .iter()
            .zip(&offered_alias_norms)
            .any(|(alias, alias_norm)| same(alias, alias_norm, wanted, &wanted_normalized))
}

fn same_media_identity(a: &Media, b: &Media) -> bool {
    a.source == b.source && a.source_id == b.source_id && a.title == b.title && a.kind == b.kind
}

/// A provider may only lend its poster to the same work: exact (or alias)
/// title and, when both sides carry a year, that same year. An unknown year
/// on either side never blocks a cover.
fn artwork_candidate_matches(winner: &Media, hit: &Media) -> bool {
    if winner.year > 0 && hit.year > 0 && winner.year != hit.year {
        return false;
    }
    artwork_title_matches(winner, hit)
}

/// `mediaAnswers`: movies answer on presence; series require a number-exact
/// episode match.
pub(crate) fn media_answers(media: &Media, q: &Query) -> bool {
    if media.kind == Kind::MOVIE || q.kind == Kind::MOVIE {
        return true;
    }
    if q.episode == 0 && q.season > 0 {
        return season_pack_answers(media, q);
    }
    match_episode_ref(&media.episodes, q).is_some()
}

/// A season-pack query carries no episode number. It answers on a show-level
/// match when the provider table carries the wanted season.
pub(crate) fn season_pack_answers(media: &Media, q: &Query) -> bool {
    let normalized_query = normalize_title(&q.title);
    season_pack_answers_normalized(media, q, &normalized_query)
}

fn season_pack_answers_normalized(media: &Media, q: &Query, normalized_query: &str) -> bool {
    q.kind == Kind::SERIES
        && q.episode == 0
        && q.season > 0
        && media.kind != Kind::MOVIE
        && title_similarity_normalized_query(normalized_query, &media.title)
            >= SEASON_PACK_MIN_SIMILARITY
        && media
            .episodes
            .iter()
            .any(|e| i64::from(e.season) == q.season)
}

/// `episodeComplete`: the matched episode -- or, failing that, the show --
/// carries a synopsis. Mirrors [`resolve_from_media`]'s synopsis preference
/// (episode first, then show): a bare match keeps the walk going so a later
/// provider with the complete record wins.
pub(crate) fn episode_complete(media: &Media, q: &Query) -> bool {
    let Some(ep) = match_episode_ref(&media.episodes, q) else {
        return false;
    };
    !ep.synopsis.trim().is_empty() || !media.synopsis.trim().is_empty()
}

/// `artworkUnusable`: the artwork can never survive Discord -- empty, not
/// http(s), over the 300-char `large_image` budget, or a signed/expiring URL
/// (Kitsu serves Backblaze URLs carrying `Expires=`). A scheme with no host
/// is equally unusable. Public so the other two gates can be checked against
/// this exact rule in one test; no crate dependency is added.
#[must_use]
pub fn artwork_unusable(artwork: &str) -> bool {
    let art = artwork.trim();
    let Some(rest) = art
        .strip_prefix("https://")
        .or_else(|| art.strip_prefix("http://"))
    else {
        return true;
    };
    if art.len() > ARTWORK_BUDGET || rest.is_empty() || rest.starts_with('/') {
        return true;
    }
    art.contains("X-Amz-Signature") || art.contains("X-Amz-Credential") || art.contains("Expires=")
}

/// `matchEpisode` is number-exact: only `Number == q.Episode` (plus
/// `Season == q.Season` when `q.Season > 0`) answers. It never returns a
/// different episode via a positional index -- a wrong title is worse than no
/// title (AniList 21355 serves Numbers 51-66 for an episode-1 query).
///
/// Season-aware absolute fallback: a provider that numbers a multi-season
/// show's later episodes by their TOTAL number (S2E1 == 26) or flattens the
/// seasons it does carry into `season = 0` is still matchable. When no
/// season-exact episode exists, the wanted episode's total number is
/// `q.Episode + the count of episodes the SAME table reports for strictly
/// earlier seasons`, and the episode carrying that number answers. A table
/// carrying only one season (or only the wanted season) never establishes
/// such a total, so a wrong-season absolute list cannot fabricate a match.
///
/// A season-0 row never answers a wanted season above 0 when the table
/// already carries that season: a special numbered `earlier + q.Episode`
/// must not bind as the genuinely absent S3E1. The flattened case (no rows
/// at all for the wanted season) still answers through its season-0 row.
pub(crate) fn match_episode_ref<'a>(eps: &'a [Episode], q: &Query) -> Option<&'a Episode> {
    if eps.is_empty() || q.episode <= 0 {
        return None;
    }
    if q.season <= 0 {
        return eps.iter().find(|e| e.number == q.episode);
    }
    let mut earlier = 0usize;
    let mut has_wanted_season = false;
    let mut fallbacks: Vec<(i32, usize)> = Vec::new();
    for (idx, e) in eps.iter().enumerate() {
        let season = i64::from(e.season);
        if season == q.season && e.number == q.episode {
            return Some(e);
        }
        if season == q.season {
            has_wanted_season = true;
        }
        if e.season > 0 && season < q.season {
            earlier += 1;
        }
        if season <= q.season && i64::from(e.number) > i64::from(q.episode) {
            fallbacks.push((e.number, idx));
        }
    }
    if earlier == 0 {
        return None;
    }
    let total = i32::try_from(earlier).unwrap_or(i32::MAX) + q.episode;
    let idx = fallbacks
        .iter()
        .find(|(number, _)| *number == total)
        .map(|(_, idx)| *idx)?;
    let found = &eps[idx];
    if found.season == 0 && has_wanted_season {
        return None;
    }
    Some(found)
}

pub(crate) fn match_episode(eps: &[Episode], q: &Query) -> Option<Episode> {
    match_episode_ref(eps, q).cloned()
}

/// `resolveFromMedia`: the user-facing [`Resolution`]. Artwork is ALWAYS the
/// series/movie poster -- episode stills never override (they look
/// unofficial) -- while the synopsis and length prefer the matched episode.
pub(crate) fn resolve_from_media(media: &Media, q: &Query) -> Resolution {
    let is_movie = media.kind == Kind::MOVIE || q.kind == Kind::MOVIE;
    let mut resolution = Resolution {
        series: media.title.clone(),
        episode: String::new(),
        season: q.season,
        number: q.episode,
        found: false,
        artwork: media.artwork.clone(),
        synopsis: cap_synopsis(&strip_html(&media.synopsis)),
        genres: media.genres.clone(),
        length: media.length.clone(),
        year: media.year,
        is_movie,
        buttons: Vec::new(),
    };
    if is_movie {
        resolution.season = 0;
        resolution.number = 0;
        resolution.found = true;
        resolution.buttons = resolution_buttons(media, None, false, true);
        return resolution;
    }
    if q.episode == 0 && q.season > 0 && season_pack_answers(media, q) {
        resolution.episode = format!("Season {}", q.season);
        resolution.found = true;
        resolution.buttons = resolution_buttons(media, None, false, false);
        return resolution;
    }
    if let Some(ep) = match_episode_ref(&media.episodes, q) {
        resolution.season = i64::from(ep.season);
        resolution.number = ep.number;
        resolution.episode = ep.title.clone();
        let synopsis = first_non_empty(&[&ep.synopsis, &media.synopsis]);
        if !synopsis.is_empty() {
            resolution.synopsis = cap_synopsis(&strip_html(&synopsis));
        }
        if !ep.length.trim().is_empty() {
            resolution.length = ep.length.trim().to_string();
        }
        resolution.buttons = resolution_buttons(media, Some(ep), true, false);
        resolution.found = true;
        return resolution;
    }
    resolution
}

/// `buttonOK`: a non-empty label (<= 32 runes) plus an http(s) URL forced to
/// https. Invalid pairs are dropped.
fn button_ok(label: &str, raw_url: &str) -> Option<Button> {
    let label = label.trim();
    if label.is_empty() || label.chars().count() > 32 {
        return None;
    }
    let url = normalize_url(raw_url);
    if url.is_empty() {
        return None;
    }
    Some(Button {
        label: label.to_string(),
        url,
    })
}

/// `resolutionButtons`: the max-2 card buttons.
///
/// * movie: `[View Movie, MovieURL]` + `[View Trailer, TrailerURL]`
/// * anime (anilist): `[View Episode, streaming URL]` + `[View Anime, ShowURL]`
/// * series (tvmaze + others): `[View Episode, episode URL]` + `[View Show, ShowURL]`
fn resolution_buttons(
    media: &Media,
    ep: Option<&Episode>,
    has_ep: bool,
    is_movie: bool,
) -> Vec<Button> {
    let candidates: [(&str, String); 2] = if is_movie {
        [
            ("View Movie", media.movie_url.clone()),
            ("View Trailer", media.trailer_url.clone()),
        ]
    } else if media.source == "anilist" {
        let episode_url = if has_ep {
            ep.map(|ep| ep.url.clone()).unwrap_or_default()
        } else {
            String::new()
        };
        [
            ("View Episode", episode_url),
            ("View Anime", media.show_url.clone()),
        ]
    } else {
        let mut episode_url = media.episode_url.clone();
        if let Some(ep) = ep
            && has_ep
            && !ep.url.trim().is_empty()
        {
            episode_url = ep.url.clone();
        }
        [
            ("View Episode", episode_url),
            ("View Show", media.show_url.clone()),
        ]
    };
    let mut out: Vec<Button> = Vec::with_capacity(2);
    for (label, url) in candidates {
        if let Some(button) = button_ok(label, &url) {
            out.push(button);
            if out.len() == 2 {
                break;
            }
        }
    }
    out
}

/// Go's `context.WithTimeout(parent, d)`: a scope that ends when the parent is
/// cancelled or when its own deadline passes.
///
/// `metadata-http`'s [`Cancel`] has no child constructor, so the propagation is a
/// bounded watcher thread that exits as soon as either scope ends -- the same
/// work Go's `propagateCancel` goroutine does. The caller cancels the child when
/// the fetch finishes, which ends the watcher immediately.
fn child_scope(parent: &Cancel, timeout: Duration) -> Cancel {
    let child = Cancel::with_deadline(timeout);
    if parent.is_cancelled() {
        child.cancel();
        return child;
    }
    let parent = parent.clone();
    let watcher = child.clone();
    std::thread::spawn(move || {
        loop {
            if parent.is_cancelled() {
                watcher.cancel();
                return;
            }
            if watcher.wait(Duration::from_millis(25)).is_err() {
                return;
            }
        }
    });
    child
}

#[cfg(test)]
mod chain_pick_tests {
    use std::sync::atomic::Ordering;

    use super::*;
    use crate::testsupport::{FakeSource, TempDir, resolver_with};
    use crate::timefmt::now_rfc3339;

    /// One provider answer with a synopsis and a number-exact first episode.
    fn chain_media(source: &str, kind: Kind, title: &str, episodes: usize) -> Media {
        let table: Vec<Episode> = if kind == Kind::MOVIE {
            Vec::new()
        } else {
            (1..=episodes)
                .map(|number| Episode {
                    season: 1,
                    number: number as i32,
                    title: format!("Episode {number}"),
                    ..Episode::default()
                })
                .collect()
        };
        Media {
            source: source.to_string(),
            source_id: title.to_string(),
            kind,
            title: title.to_string(),
            synopsis: format!("{title} synopsis"),
            artwork: "https://example.com/poster.jpg".to_string(),
            episodes: table,
            fetched_at: now_rfc3339(),
            ..Media::default()
        }
    }

    fn series_query(title: &str) -> Query {
        Query {
            kind: Kind::SERIES,
            title: title.to_string(),
            episode: 1,
            absolute: true,
            ..Query::default()
        }
    }

    fn movie_query(title: &str, year: i32) -> Query {
        Query {
            kind: Kind::MOVIE,
            title: title.to_string(),
            year,
            ..Query::default()
        }
    }

    fn lookup(resolver: &Resolver, q: &Query) -> Resolution {
        resolver
            .lookup_now(&Cancel::background(), q)
            .expect("LookupNow")
    }

    #[test]
    fn season_pack_resolves_to_show_level_card() {
        let dir = TempDir::new();
        let q = metadata_core::parse::parse_raw("Show.S01.COMPLETE.1080p.mkv");
        assert_eq!((q.kind, q.season, q.episode), (Kind::SERIES, 1, 0));
        let media = chain_media("tvmaze", Kind::SERIES, "Show", 2);
        let fake = FakeSource::with_media("tvmaze", media.clone());
        let resolver = resolver_with(&dir.path(), vec![fake.shared()]);

        let res = lookup(&resolver, &q);
        assert!(res.found, "season pack must answer: {res:?}");
        assert_eq!(res.series, "Show");
        assert_eq!(res.season, 1);
        assert_eq!(res.artwork, media.artwork);
        assert_eq!(res.number, 0);
        assert_eq!(res.episode, "Season 1");
        assert!(!res.is_movie);

        let q = metadata_core::parse::parse_raw("Show.S01E02.1080p.mkv");
        let res = lookup(&resolver, &q);
        assert!(res.found, "episode-exact path unchanged: {res:?}");
        assert_eq!((res.season, res.number), (1, 2));
        assert_eq!(res.episode, "Episode 2");
    }

    #[test]
    fn season_path_negatives_do_not_answer() {
        let q = metadata_core::parse::parse_raw("Inception (2010).mkv");
        let dir = TempDir::new();
        let media = chain_media("cinemeta", Kind::MOVIE, "Inception", 0);
        let resolver = resolver_with(
            &dir.path(),
            vec![FakeSource::with_media("cinemeta", media).shared()],
        );
        let res = lookup(&resolver, &q);
        assert!(res.found && res.is_movie, "movie path unchanged: {res:?}");
        assert_eq!(res.season, 0);
        assert!(res.episode.is_empty(), "no season card: {res:?}");

        let q = Query {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            ..Query::default()
        };
        let dir = TempDir::new();
        let media = chain_media("tvmaze", Kind::SERIES, "Show", 2);
        let resolver = resolver_with(
            &dir.path(),
            vec![FakeSource::with_media("tvmaze", media).shared()],
        );
        let res = lookup(&resolver, &q);
        assert!(!res.found, "season-0 query must not answer: {res:?}");
        assert!(res.episode.is_empty());

        let q = metadata_core::parse::parse_raw("Show.S02.COMPLETE.1080p.mkv");
        let dir = TempDir::new();
        let media = chain_media("tvmaze", Kind::SERIES, "Show", 2);
        let resolver = resolver_with(
            &dir.path(),
            vec![FakeSource::with_media("tvmaze", media).shared()],
        );
        let res = lookup(&resolver, &q);
        assert!(
            !res.found,
            "provider without season 2 must not answer: {res:?}"
        );
        assert!(res.episode.is_empty());

        let q = metadata_core::parse::parse_raw("Show.S01.COMPLETE.1080p.mkv");
        let dir = TempDir::new();
        let media = chain_media("tvmaze", Kind::SERIES, "Other", 2);
        let resolver = resolver_with(
            &dir.path(),
            vec![FakeSource::with_media("tvmaze", media).shared()],
        );
        let res = lookup(&resolver, &q);
        assert!(!res.found, "wrong-title provider must not answer: {res:?}");
        assert!(res.episode.is_empty());
    }
    /// The two automatic misses: a later exact title must beat the earlier
    /// fuzzy answer the chain used to settle on.
    #[test]
    fn exact_later_answer_beats_earlier_weak_answer() {
        let dir = TempDir::new();
        let weak = FakeSource::with_media(
            "tvmaze",
            chain_media("tvmaze", Kind::SERIES, "Erased: WW2's Heroes of Color", 1),
        );
        let exact =
            FakeSource::with_media("anilist", chain_media("anilist", Kind::SERIES, "ERASED", 1));
        let weak_calls = weak.counter();
        let exact_calls = exact.counter();
        let resolver = resolver_with(&dir.path(), vec![weak.shared(), exact.shared()]);

        let res = lookup(&resolver, &series_query("Erased"));
        assert!(res.found, "resolution = {res:?}, want ERASED found");
        assert_eq!(res.series, "ERASED");
        assert_eq!(weak_calls.load(Ordering::SeqCst), 1);
        assert_eq!(exact_calls.load(Ordering::SeqCst), 1);

        let dir = TempDir::new();
        let weak = FakeSource::with_media(
            "cinemeta",
            chain_media("cinemeta", Kind::MOVIE, "They Talk to Me", 0),
        );
        let exact =
            FakeSource::with_media("imdb", chain_media("imdb", Kind::MOVIE, "Talk to Me", 0));
        let resolver = resolver_with(&dir.path(), vec![weak.shared(), exact.shared()]);

        let res = lookup(&resolver, &movie_query("Talk to Me", 2022));
        assert!(res.found && res.is_movie, "resolution = {res:?}");
        assert_eq!(res.series, "Talk to Me");
    }

    /// Within the 0.1 title band, the earlier provider wins the tie.
    #[test]
    fn within_band_tie_prefers_earlier_provider() {
        let first = chain_media("tvmaze", Kind::SERIES, "Erased Extra", 1);
        let second = chain_media("anilist", Kind::SERIES, "Erased Special", 1);
        let a = title_similarity("Erased", &first.title);
        let b = title_similarity("Erased", &second.title);
        assert!((a - b).abs() < 0.1, "fixture must tie: {a} vs {b}");
        assert_eq!(
            pick_chain_candidate("Erased", &[(100, first), (99, second)]),
            Some(0)
        );
    }

    /// Within the band at equal weight, the fuller episode table wins.
    #[test]
    fn within_band_tie_prefers_fuller_episode_table() {
        let small = chain_media("tvmaze", Kind::SERIES, "Erased", 1);
        let full = chain_media("anilist", Kind::SERIES, "Erased", 12);
        assert_eq!(
            pick_chain_candidate("Erased", &[(100, small), (100, full)]),
            Some(1)
        );
    }

    /// A strong TVmaze answer still settles at once: Fallout is exact, so the
    /// later leg is never asked.
    #[test]
    fn fallout_exact_tvmaze_is_not_displaced() {
        let dir = TempDir::new();
        let first =
            FakeSource::with_media("tvmaze", chain_media("tvmaze", Kind::SERIES, "Fallout", 8));
        let later = FakeSource::with_media(
            "anilist",
            chain_media("anilist", Kind::SERIES, "Fallout: The Series", 4),
        );
        let later_calls = later.counter();
        let resolver = resolver_with(&dir.path(), vec![first.shared(), later.shared()]);

        let res = lookup(&resolver, &series_query("Fallout"));
        assert!(res.found, "resolution = {res:?}");
        assert_eq!(res.series, "Fallout");
        assert_eq!(
            later_calls.load(Ordering::SeqCst),
            0,
            "an exact title settles before the weaker later leg"
        );
    }

    /// The main Re:ZERO must survive the PETIT spinoff: within the band, the
    /// earlier TVmaze provider wins.
    #[test]
    fn re_zero_main_show_is_not_displaced_by_the_spinoff() {
        let dir = TempDir::new();
        let first = FakeSource::with_media(
            "tvmaze",
            chain_media(
                "tvmaze",
                Kind::SERIES,
                "Re:ZERO -Starting Life in Another World-",
                25,
            ),
        );
        let later = FakeSource::with_media(
            "anilist",
            chain_media("anilist", Kind::SERIES, "Re:ZERO PETIT", 12),
        );
        let resolver = resolver_with(&dir.path(), vec![first.shared(), later.shared()]);

        let res = lookup(&resolver, &series_query("Re Zero"));
        assert!(res.found, "resolution = {res:?}");
        assert_eq!(res.series, "Re:ZERO -Starting Life in Another World-");
    }

    /// The helper is only a view over `pick_best_show`; an empty list has no
    /// winner.
    #[test]
    fn no_candidates_has_no_chain_winner() {
        assert_eq!(pick_chain_candidate("Erased", &[]), None);
    }
}
