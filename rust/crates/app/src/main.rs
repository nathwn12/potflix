#![windows_subsystem = "windows"]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use app_support::clientid;
use app_support::config;
use app_support::debuglog::{self, Logger};
use app_support::instance;
use metadata::overrides;
use player::control::PlayStatus;
use potflix::selftest;
use potflix_win::{tray, window};
use presence::Tracker;
use presence::gate::Gate;

const POLL_INTERVAL: Duration = Duration::from_millis(250);
const UNDEFINED_SLEEP: Duration = Duration::from_millis(160);
const NO_PLAYER_SLEEP: Duration = Duration::from_millis(1000);
const STOP_GRACE_MS: i64 = 15_000;
const PATH_REREAD_MS: i64 = 2_000;

static META_RESOLVER: OnceLock<metadata::Resolver> = OnceLock::new();

static DISCORD_OFF_CLEARED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn discord_off_clear_due(discord_enabled: bool, already_cleared: bool) -> bool {
    !discord_enabled && !already_cleared
}

static META_CACHE: LazyLock<Mutex<Option<(String, metadata::Query, String)>>> =
    LazyLock::new(|| Mutex::new(None));

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|since| since.as_millis() as i64)
        .unwrap_or(0)
}

fn live_card_specs() -> app_support::config::CardSpecs {
    config::live_card_specs()
}

fn query_playing_file_path() -> String {
    let mut path = String::new();
    if let Some(hwnd) = player::window::find_first()
        && let Ok(p) = player::pathquery::current_file(hwnd)
    {
        path = p;
    }
    path
}

fn published_path_for(raw_title: &str) -> Option<String> {
    config::live_now_playing()
        .filter(|np| np.raw_title == raw_title && !np.path.trim().is_empty())
        .map(|np| np.path)
}

fn cache_entry_matches(
    cached_title: &str,
    cached_path: &str,
    raw_title: &str,
    published_path: Option<&str>,
) -> bool {
    cached_title == raw_title && published_path.is_none_or(|published| published == cached_path)
}

fn meta_cache_get_or_query(raw_title: &str) -> (metadata::Query, String) {
    let published = published_path_for(raw_title);
    if let Some((cached_title, cached_query, cached_path)) = META_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        && cache_entry_matches(cached_title, cached_path, raw_title, published.as_deref())
    {
        return (cached_query.clone(), cached_path.clone());
    }
    let path = published.unwrap_or_else(query_playing_file_path);
    let query = metadata_core::context::resolve_query(raw_title, &path);
    *META_CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some((raw_title.to_string(), query.clone(), path.clone()));
    (query, path)
}

fn cached_path_for(raw_title: &str) -> String {
    META_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .filter(|(title, _, _)| title == raw_title)
        .map(|(_, _, path)| path.clone())
        .unwrap_or_default()
}

fn meta_query_for(raw_title: &str) -> metadata::Query {
    meta_cache_get_or_query(raw_title).0
}

fn playing_file_path(raw_title: &str) -> String {
    meta_cache_get_or_query(raw_title).1
}

struct LatchStore {
    path: PathBuf,
    mtime: Option<SystemTime>,
    store: overrides::Store,
    reported_bad: bool,
    checked_at: Option<Instant>,
}

impl LatchStore {
    fn new(path: PathBuf) -> LatchStore {
        LatchStore {
            mtime: None,
            store: overrides::Store::empty_at(path.clone()),
            reported_bad: false,
            checked_at: None,
            path,
        }
    }

    fn refresh(&mut self) {
        self.refresh_at(Instant::now());
    }

    fn refresh_at(&mut self, now: Instant) {
        if self
            .checked_at
            .is_some_and(|at| now.duration_since(at) < Duration::from_millis(PATH_REREAD_MS as u64))
        {
            return;
        }
        self.checked_at = Some(now);
        let mtime = std::fs::metadata(&self.path)
            .and_then(|meta| meta.modified())
            .ok();
        if mtime == self.mtime {
            return;
        }
        match overrides::load_from(&self.path) {
            Ok(store) => {
                self.store = store;
                self.reported_bad = false;
            }
            Err(err) => {
                self.store = overrides::Store::empty_at(self.path.clone());
                if !self.reported_bad {
                    eprintln!(
                        "app: overrides {}: {err} (latch ignored until the store changes)",
                        self.path.display()
                    );
                    self.reported_bad = true;
                }
            }
        }
        self.mtime = mtime;
    }
}

static LATCH_STORE: LazyLock<Mutex<Option<LatchStore>>> = LazyLock::new(|| Mutex::new(None));

fn latch_resolved(path: &str, query: &metadata::Query) -> Option<presence::Resolved> {
    let mut guard = LATCH_STORE.lock().unwrap_or_else(|e| e.into_inner());
    let store = guard.get_or_insert_with(|| LatchStore::new(override_store_path()));
    store.refresh();
    store
        .store
        .resolve_for(path)
        .map(|off| resolved_from_latch(off, query))
}

fn resolved_from_latch(off: &overrides::Override, query: &metadata::Query) -> presence::Resolved {
    match off.scope {
        overrides::Scope::Movie => {
            let mut res = presence::Resolved {
                is_movie: true,
                ..presence::Resolved::default()
            };
            if let Some(media) = off.media.as_ref() {
                res.series = media.title.clone();
                res.artwork = media.artwork.clone();
                res.synopsis = media.synopsis.clone();
                res.genres = media.genres.clone();
                res.length = media.length.clone();
                res.year = media.year;
            }
            if res.series.is_empty() {
                res.series = off.title.clone();
            }
            if res.year <= 0 {
                res.year = off.year;
            }
            if !off.poster.is_empty() {
                res.artwork = off.poster.clone();
            }
            if let (Some(resolver), Some(media)) = (META_RESOLVER.get(), off.media.as_ref()) {
                res.artwork = resolver.pinned_poster(media, &res.artwork, query.playback_minutes);
            }
            res.synopsis_is_work = true;
            res
        }
        overrides::Scope::Season | overrides::Scope::Series => {
            let mut res = presence::Resolved {
                series: off.title.clone(),
                artwork: off.poster.clone(),
                year: off.year,
                is_movie: false,
                ..presence::Resolved::default()
            };
            let pin = if query.absolute {
                off.episode_pin_absolute(query.episode)
            } else {
                i32::try_from(query.season)
                    .ok()
                    .and_then(|season| off.episode_pin(season, query.episode))
            };
            if let Some(pin) = pin {
                res.episode_name = pin.title.clone();
                res.synopsis = pin.synopsis.clone();
                res.season = i64::from(pin.season);
                res.number = pin.number;
                res.absolute = pin.absolute;
            } else if query.absolute {
                res.absolute = query.episode;
            } else {
                res.season = query.season;
                res.number = query.episode;
            }
            res
        }
    }
}

fn override_store_path() -> PathBuf {
    #[cfg(test)]
    {
        APP_OVERRIDES_PATH_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .unwrap_or_else(|| std::env::temp_dir().join("potflix-app-test-overrides-absent.json"))
    }
    #[cfg(not(test))]
    {
        potflix_win::settings::overrides_path()
    }
}

#[cfg(test)]
static APP_OVERRIDES_PATH_TEST: Mutex<Option<PathBuf>> = Mutex::new(None);

#[cfg(test)]
fn set_overrides_path_for_test(path: Option<PathBuf>) -> Option<PathBuf> {
    let previous = std::mem::replace(
        &mut *APP_OVERRIDES_PATH_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        path,
    );
    *LATCH_STORE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    previous
}

#[allow(clippy::too_many_arguments)]
fn push_activity(
    log: &Logger,
    dc: &discord::Client,
    gate: &mut Gate,
    specs: app_support::config::CardSpecs,
    record: &mut dyn FnMut(
        app_support::config::CardKind,
        String,
        Option<presence::Action>,
        presence::Resolved,
    ),
    raw_title: &str,
    action: Option<&presence::Action>,
    ct: i64,
    total: i64,
    now: i64,
    event: bool,
    debounced: bool,
) -> bool {
    let discord_enabled = window::ui().discord_enabled;
    if !discord_enabled {
        let cleared = DISCORD_OFF_CLEARED.load(std::sync::atomic::Ordering::SeqCst);
        if discord_off_clear_due(discord_enabled, cleared) {
            match dc.clear_activity() {
                Ok(()) => {
                    config::set_live_discord_up(true);
                    DISCORD_OFF_CLEARED.store(true, std::sync::atomic::Ordering::SeqCst);
                }
                Err(err) => {
                    config::set_live_discord_up(false);
                    selftest::event_send_error(log, &err);
                }
            }
        }
        return false;
    }
    DISCORD_OFF_CLEARED.store(false, std::sync::atomic::Ordering::SeqCst);
    if is_no_media_title(raw_title) {
        match dc.clear_activity() {
            Ok(()) => config::set_live_discord_up(true),
            Err(err) => {
                config::set_live_discord_up(false);
                selftest::event_send_error(log, &err);
            }
        }
        return false;
    }
    let mut query = meta_query_for(raw_title);
    if query.kind == metadata::Kind::MOVIE && total >= 60_000 {
        query.playback_minutes = i32::try_from(total.saturating_add(30_000) / 60_000).unwrap_or(0);
    }
    let mut res = presence::Resolved::default();
    let mut found = false;
    if let Some(latched) = latch_resolved(&playing_file_path(raw_title), &query) {
        res = latched;
        found = true;
    } else if let Some(resolver) = META_RESOLVER.get()
        && query.kind != metadata::Kind::UNKNOWN
    {
        let cancel = metadata_http::Cancel::background();
        if let Ok(answer) = resolver.resolve(&cancel, &query)
            && answer.found
        {
            res = presence::Resolved {
                series: answer.series,
                episode_name: answer.episode,
                artwork: answer.artwork,
                synopsis: answer.synopsis,
                synopsis_is_work: true,
                genres: answer.genres,
                length: answer.length,
                year: answer.year,
                is_movie: answer.is_movie,
                season: answer.season,
                number: answer.number,
                absolute: if query.absolute { query.episode } else { 0 },
                buttons: Vec::new(),
                unknown: false,
            };
            found = true;
        }
    }
    if !found && query.kind == metadata::Kind::UNKNOWN {
        res.unknown = true;
    }
    let is_movie = if found {
        res.is_movie
    } else {
        query.kind == metadata::Kind::MOVIE
    };
    let kind = if is_movie {
        app_support::config::CardKind::Movie
    } else {
        app_support::config::CardKind::Series
    };
    let card = presence::compose_card_scoped(
        raw_title,
        action,
        &res,
        is_movie,
        &specs.for_kind(kind),
        presence::live_designer().synopsis,
    );
    let card = presence::live_designer().apply(card);
    let (out, verdict) = gate.decide(card, ct, total, now, event, debounced);
    selftest::event_push_attempt(log, &out, &verdict);
    if !verdict.send {
        return false;
    }
    if verdict.clear {
        match dc.clear_activity() {
            Ok(()) => config::set_live_discord_up(true),
            Err(err) => {
                config::set_live_discord_up(false);
                selftest::event_send_error(log, &err);
            }
        }
        return false;
    }
    // Validate the active poster even when the picker stays closed.
    if is_movie && !out.large_image.is_empty() && out.large_image == res.artwork {
        potflix_win::artwork::ensure_async(&out.large_image);
    }
    selftest::event_push(log, &out.details, &out.state, ct, total);
    let wire = discord::Activity {
        name: out.name.clone(),
        details: out.details.clone(),
        state: out.state.clone(),
        large_image: out.large_image.clone(),
        large_text: out.large_text.clone(),
        small_image: out.small_image.clone(),
        small_text: out.small_text.clone(),
        has_start: out.has_start,
        start: out.start,
        end: out.end,
        buttons: Vec::new(),
    };
    match dc.set_activity(wire) {
        Ok(()) => {
            config::set_live_discord_up(true);
            record(kind, raw_title.to_string(), action.cloned(), res.clone());
            true
        }
        Err(err) => {
            config::set_live_discord_up(false);
            selftest::event_send_error(log, &err);
            false
        }
    }
}

fn clear_due(generation: i64, cleared_gen: i64) -> bool {
    generation != cleared_gen
}

fn is_no_media_title(raw_title: &str) -> bool {
    let mut raw = raw_title
        .strip_suffix(player::window::SUFFIX)
        .unwrap_or(raw_title);
    if let Some(stripped) = raw.strip_suffix(" - PotFlix") {
        raw = stripped;
    }
    let title = raw.trim();
    title.is_empty() || title == player::window::APP_NAME || title == "PotFlix"
}

fn sustained_stop(now_ms: i64, since_ms: i64, stopped: bool) -> (i64, bool) {
    if !stopped {
        return (0, false);
    }
    let since = if since_ms == 0 { now_ms } else { since_ms };
    (since, now_ms - since >= STOP_GRACE_MS)
}

trait PlayerProbe {
    type Handle: Copy + PartialEq;
    fn find_first(&self) -> Option<Self::Handle>;
    fn alive(&self, id: Self::Handle) -> bool;
    fn title(&self, id: Self::Handle) -> String;
    fn matches(&self, title: &str) -> bool;
    fn status(&self, id: Self::Handle) -> PlayStatus;
    fn path(&self, id: Self::Handle) -> String;
    fn current_time(&self, id: Self::Handle) -> i64;
    fn total_time(&self, id: Self::Handle) -> i64;
}

struct SystemProbe;

impl PlayerProbe for SystemProbe {
    type Handle = player::window::Handle;

    fn find_first(&self) -> Option<Self::Handle> {
        player::window::find_first()
    }

    fn alive(&self, id: Self::Handle) -> bool {
        player::window::alive(id)
    }

    fn title(&self, id: Self::Handle) -> String {
        player::window::title(id)
    }

    fn matches(&self, title: &str) -> bool {
        player::window::matches(title)
    }

    fn status(&self, id: Self::Handle) -> PlayStatus {
        player::control::get_play_status(id)
    }

    fn path(&self, id: Self::Handle) -> String {
        player::pathquery::current_file(id).unwrap_or_default()
    }

    fn current_time(&self, id: Self::Handle) -> i64 {
        player::control::get_current_time(id)
    }

    fn total_time(&self, id: Self::Handle) -> i64 {
        player::control::get_total_time(id)
    }
}

struct PollSegment<H> {
    id: H,
    tracker: Tracker,
    gate: Gate,
    path_read_at: i64,
    prefetch_key: Option<(String, String)>,
}

struct PollState<H> {
    cleared_gen: i64,
    last_gen: i64,
    stop_since: i64,
    segment: Option<PollSegment<H>>,
}

impl<H> PollState<H> {
    fn new() -> PollState<H> {
        PollState {
            cleared_gen: 0,
            last_gen: -1,
            stop_since: 0,
            segment: None,
        }
    }
}

fn poll_step<P: PlayerProbe>(
    log: &Logger,
    dc: &discord::Client,
    probe: &P,
    clock: &dyn Fn() -> i64,
    state: &mut PollState<P::Handle>,
    sleep: &dyn Fn(Duration),
) {
    if state.segment.is_none() {
        if dc.generation() != state.last_gen {
            state.last_gen = dc.generation();
        }

        let Some(id) = probe.find_first() else {
            config::set_live_now_playing(None);
            if clear_due(dc.generation(), state.cleared_gen) {
                if let Err(err) = dc.clear_activity() {
                    selftest::event_send_error(log, &err);
                }
                selftest::event_cleared_no_player(log);
                state.cleared_gen = dc.generation();
            }
            sleep(NO_PLAYER_SLEEP);
            return;
        };

        if probe.status(id) == PlayStatus::UNDEFINED {
            sleep(UNDEFINED_SLEEP);
            return;
        }

        state.segment = Some(PollSegment {
            id,
            tracker: Tracker::new(),
            gate: Gate::new(),
            path_read_at: 0,
            prefetch_key: None,
        });
    }

    let mut gone = false;
    {
        let seg = state.segment.as_mut().expect("segment created above");
        if !probe.alive(seg.id) {
            gone = true;
        } else {
            if dc.generation() != state.last_gen {
                state.last_gen = dc.generation();
                seg.tracker = Tracker::new();
                seg.gate = Gate::new();
                seg.path_read_at = 0;
            }
            let title = probe.title(seg.id);
            if !probe.matches(&title) {
                gone = true;
            } else {
                let status = probe.status(seg.id);
                let ct = probe.current_time(seg.id);
                let total = probe.total_time(seg.id);
                let now = clock();
                let action = seg.tracker.poll(&title, status, ct, now);
                if let Some(a) = action.as_ref() {
                    selftest::event_decision(
                        log,
                        now,
                        &status.to_string(),
                        ct,
                        &title,
                        a.tag(),
                        a.running,
                        a.paused,
                        a.has_start,
                        a.start,
                        &a.suffix,
                    );
                }
                let cur = action.clone().or_else(|| seg.tracker.current());
                let live = cur.as_ref().is_some_and(|a| a.running || a.paused);
                let no_media = is_no_media_title(&title)
                    || (!live && playing_file_path(&title).trim().is_empty());
                if no_media {
                    config::set_live_now_playing(None);
                    state.stop_since = 0;
                    if clear_due(dc.generation(), state.cleared_gen) {
                        match dc.clear_activity() {
                            Ok(()) => config::set_live_discord_up(true),
                            Err(err) => {
                                config::set_live_discord_up(false);
                                selftest::event_send_error(log, &err);
                            }
                        }
                        log.log("cleared (idle, no media)");
                        state.cleared_gen = dc.generation();
                    }
                } else {
                    if let Some(a) = cur.as_ref()
                        && (a.running || a.paused)
                    {
                        let already = published_path_for(&title);
                        let refresh_due = now.saturating_sub(seg.path_read_at) >= PATH_REREAD_MS;
                        let path = if action.is_some() || already.is_none() || refresh_due {
                            let fresh = probe.path(seg.id);
                            seg.path_read_at = now;
                            if fresh.trim().is_empty() {
                                already.unwrap_or_else(|| cached_path_for(&title))
                            } else {
                                fresh
                            }
                        } else {
                            already.unwrap_or_default()
                        };
                        let prefetch_key = (title.clone(), path.clone());
                        config::set_live_now_playing(Some(config::NowPlaying {
                            raw_title: title.clone(),
                            path,
                        }));
                        if seg.prefetch_key.as_ref() != Some(&prefetch_key) {
                            seg.prefetch_key = Some(prefetch_key);
                            potflix_win::window::prefetch_now_playing();
                        }
                    }
                    let stopped = cur.as_ref().is_some_and(|a| !a.running && !a.paused);
                    let (since, due) = sustained_stop(now, state.stop_since, stopped);
                    state.stop_since = since;
                    if due {
                        config::set_live_now_playing(None);
                        if clear_due(dc.generation(), state.cleared_gen) {
                            match dc.clear_activity() {
                                Ok(()) => config::set_live_discord_up(true),
                                Err(err) => {
                                    config::set_live_discord_up(false);
                                    selftest::event_send_error(log, &err);
                                }
                            }
                            selftest::event_cleared_stopped(log);
                            state.cleared_gen = dc.generation();
                        }
                    } else {
                        let debounced = seg.tracker.pending_debounce();
                        if let Some(cur) = cur {
                            let mut record =
                                |kind,
                                 raw: String,
                                 act: Option<presence::Action>,
                                 res: presence::Resolved| {
                                    window::ui().record_preview(kind, raw, act, res);
                                };
                            let sent = push_activity(
                                log,
                                dc,
                                &mut seg.gate,
                                live_card_specs(),
                                &mut record,
                                &title,
                                Some(&cur),
                                ct,
                                total,
                                now,
                                action.is_some(),
                                debounced,
                            );
                            if sent {
                                state.cleared_gen = -1;
                            }
                        }
                    }
                }
            }
        }
    }
    if gone {
        state.segment = None;
        config::set_live_now_playing(None);
        match dc.clear_activity() {
            Ok(()) => config::set_live_discord_up(true),
            Err(err) => {
                config::set_live_discord_up(false);
                selftest::event_send_error(log, &err);
            }
        }
        selftest::event_cleared_window_gone(log);
        state.cleared_gen = dc.generation();
        return;
    }
    sleep(POLL_INTERVAL);
}

#[cfg(test)]
fn poll_steps<P: PlayerProbe>(
    log: &Logger,
    dc: &discord::Client,
    probe: &P,
    clock: &dyn Fn() -> i64,
    state: &mut PollState<P::Handle>,
    sleep: &dyn Fn(Duration),
    steps: usize,
) {
    for _ in 0..steps {
        poll_step(log, dc, probe, clock, state, sleep);
    }
}

fn poll_loop(log: &Logger, dc: &discord::Client) {
    let probe = SystemProbe;
    let mut state = PollState::new();
    let sleep = |d: Duration| std::thread::sleep(d);
    loop {
        if tray::quit_requested() {
            break;
        }
        poll_step(log, dc, &probe, &now_ms, &mut state, &sleep);
    }
}

fn startup_catch_up_config(cfg: &config::Config) -> library::catchup::CatchUpConfig {
    library::catchup::CatchUpConfig {
        dirs: cfg.dirs.clone(),
        cache_dir: config::metadata_dir().to_string_lossy().into_owned(),
        index_path: config::scan_index_path().to_string_lossy().into_owned(),
        app_version: potflix_win::settings::APP_VERSION.to_string(),
        ..Default::default()
    }
}

const SINGLE_INSTANCE_MAGIC: &[u8] = b"potflix-single-instance-v1\n";

const PROBE_TIMEOUT: Duration = Duration::from_millis(500);

const FOREIGN_LOCK_EXIT_CODE: i32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstanceProbe {
    Live,
    Foreign,
}

fn lock_failure_exit_code(probe: InstanceProbe) -> i32 {
    match probe {
        InstanceProbe::Live => instance::ALREADY_RUNNING_EXIT_CODE,
        InstanceProbe::Foreign => FOREIGN_LOCK_EXIT_CODE,
    }
}

fn probe_instance_port(port: u16) -> InstanceProbe {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let Ok(stream) = TcpStream::connect_timeout(&addr, PROBE_TIMEOUT) else {
        return InstanceProbe::Foreign;
    };
    let _ = stream.set_read_timeout(Some(PROBE_TIMEOUT));
    let mut buf = vec![0u8; SINGLE_INSTANCE_MAGIC.len()];
    let mut filled = 0;
    let mut stream = stream;
    while filled < buf.len() {
        match stream.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(_) => break,
        }
    }
    if filled == SINGLE_INSTANCE_MAGIC.len() && buf[..] == *SINGLE_INSTANCE_MAGIC {
        InstanceProbe::Live
    } else {
        InstanceProbe::Foreign
    }
}

fn spawn_instance_responder(listener: &TcpListener) {
    if let Ok(clone) = listener.try_clone() {
        std::thread::spawn(move || {
            for incoming in clone.incoming() {
                match incoming {
                    Ok(mut stream) => {
                        let _ = stream.set_write_timeout(Some(PROBE_TIMEOUT));
                        let _ = stream.write_all(SINGLE_INSTANCE_MAGIC);
                    }
                    Err(_) => std::thread::sleep(Duration::from_millis(50)),
                }
            }
        });
    }
}

fn handle_lock_bind_failure(log: &'static Logger, err: std::io::Error) -> ! {
    let probe = probe_instance_port(instance::LOCK_PORT);
    let code = lock_failure_exit_code(probe);
    match probe {
        InstanceProbe::Live => {
            log.log(&format!(
                "instance lock {}:{} busy: live Potflix answered the probe; exiting ({})",
                instance::LOCK_HOST,
                instance::LOCK_PORT,
                instance::ALREADY_RUNNING_MSG
            ));
            log.close();
            eprintln!("{}", instance::ALREADY_RUNNING_MSG);
            std::process::exit(code);
        }
        InstanceProbe::Foreign => {
            let msg = format!(
                "single-instance bind {}:{} failed: {err} (no live Potflix answered; refusing a foreign listener)",
                instance::LOCK_HOST,
                instance::LOCK_PORT
            );
            log.log(&msg);
            log.close();
            eprintln!("{msg}");
            std::process::exit(code);
        }
    }
}

fn run_ui(log: &'static Logger, args: &[String], client_id: i64) {
    let tray_window = match tray::create_tray_window() {
        Ok(window) => window,
        Err(err) => {
            log.log(&format!("tray init failed: {err}"));
            return;
        }
    };
    let tray_failed = !tray_window.added;
    if tray_failed {
        eprintln!("TrayIcon could not be added.");
        log.log("notify-icon add result=false");
    } else {
        log.log(&format!(
            "notify-icon add result=true tooltip=Potflix hwnd=0x{:x} icon=0x{:x}",
            tray_window.hwnd as usize, tray_window.icon as usize
        ));
    }

    let dc = discord::Client::new(discord::Config {
        client_id: client_id.to_string(),
        on_connect: Some(Box::new(move || {
            config::set_live_discord_up(true);
            selftest::event_connected(log)
        })),
        on_reply: Some(Box::new(move |reply: discord::Reply| {
            if reply.error {
                selftest::event_push_error(
                    log,
                    &reply.nonce,
                    &reply.evt,
                    reply.code,
                    &reply.message,
                );
            } else {
                selftest::event_push_ack(log, &reply.nonce);
            }
        })),
        on_ack_timeout: Some(Box::new(move |nonce: &str| {
            selftest::event_push_ack_timeout(log, nonce);
        })),
        on_drop: Some(Box::new(move |err: &discord::Error| {
            config::set_live_discord_up(false);
            selftest::event_session_dropped(log, err);
        })),
        ..Default::default()
    });
    dc.start();

    let cfg = config::load_config();
    config::set_live_card_specs(cfg.effective_card_specs());
    metadata_http::set_rate_profile(cfg.effective_scan_speed());
    log.log(&format!(
        "scan speed profile: {}",
        cfg.effective_scan_speed()
    ));

    let logf: metadata::resolver::LogFn = Arc::new(move |message: &str| log.log(message));
    let _ = META_RESOLVER.set(metadata::Resolver::new(metadata::Options {
        dir: potflix_win::settings::metadata_dir_path()
            .to_string_lossy()
            .into_owned(),
        logf: Some(logf),
        ..Default::default()
    }));
    {
        let mut state = window::ui();
        state.artwork_dead =
            Arc::new(|url: &str| META_RESOLVER.get().is_some_and(|r| r.artwork_dead(url)));
    }

    let _ = library::catchup::start_catch_up(startup_catch_up_config(&cfg), None);

    let dc = Arc::new(dc);
    let poll_dc = Arc::clone(&dc);
    tray::reset_quit();
    let poll_handle = std::thread::spawn(move || poll_loop(log, &poll_dc));

    let clear_dc = Arc::clone(&dc);
    let _ = tray::set_clear_activity(Box::new(move || {
        let _ = clear_dc.clear_activity();
        log.log("cleared (exit)");
    }));

    match window::create_main_window() {
        Err(err) => log.log(&format!("main window init failed: {err}")),
        Ok(()) => {
            if tray_failed {
                log.log("tray icon missing: window left visible");
                window::show_main_window();
            } else if potflix_win::settings::should_show_main_window(args) {
                window::show_main_window();
            } else {
                log.log("autostart launch: window kept hidden (tray only)");
            }
        }
    }

    tray::message_loop();
    if !tray::quit_requested() {
        tray::request_quit();
    }
    let _ = poll_handle.join();
    let _ = dc.clear_activity();
    log.log("cleared (exit)");
    tray::tray_delete(tray_window.hwnd);
    let _ = dc.close();
}

fn snapshot_request(args: &[String]) -> Option<Result<(String, String, bool), String>> {
    let pos = args.iter().position(|a| a == "--snapshot")?;
    let frame = match args.get(pos + 1) {
        Some(f) => f.clone(),
        None => return Some(Err("snapshot: --snapshot <frame> --out <path.png>".into())),
    };
    let out_pos = args.iter().position(|a| a == "--out");
    let out = match out_pos.and_then(|i| args.get(i + 1)) {
        Some(o) => o.clone(),
        None => return Some(Err("snapshot: --snapshot <frame> --out <path.png>".into())),
    };
    Some(Ok((frame, out, potflix_win::snapshot::want_real_art(args))))
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if let Some(req) = snapshot_request(&args) {
        selftest::attach_console();
        let code = match req {
            Ok((frame, out, art_real)) => {
                match potflix_win::snapshot::capture_snapshot_with_art(&frame, &out, art_real) {
                    Ok(summary) => {
                        println!("SNAPSHOT-OK {frame} {out}");
                        if summary.real {
                            println!("ART=real");
                            println!("ART_DISTINCT={}", summary.distinct);
                            for (name, hex) in &summary.posters {
                                println!("ART_POSTER {name} {hex}");
                            }
                        } else {
                            println!("ART=seeded");
                        }
                        0
                    }
                    Err(e) => {
                        eprintln!("SNAPSHOT-FAIL: {e}");
                        if e.starts_with("art-duplicate:") {
                            println!("ART=duplicate");
                        }
                        1
                    }
                }
            }
            Err(e) => {
                eprintln!("SNAPSHOT-FAIL: {e}");
                1
            }
        };
        std::process::exit(code);
    }
    let selftest_run = potflix_win::settings::has_arg(&args, "--selftest");
    if selftest_run {
        selftest::attach_console();
    }

    let log: &'static Logger = Box::leak(Box::new(Logger::new(
        debuglog::default_log_path(),
        debuglog::DEFAULT_LOG_CAP_BYTES,
        debuglog::DEFAULT_LOG_MAX_FILES,
    )));

    let held_listener = match instance::acquire_instance_lock_on(instance::LOCK_PORT) {
        Ok(listener) => listener,
        Err(err) => handle_lock_bind_failure(log, err),
    };
    spawn_instance_responder(&held_listener);
    std::mem::forget(held_listener);
    log.log(&format!(
        "instance lock acquired {}:{} backlog={}",
        instance::LOCK_HOST,
        instance::LOCK_PORT,
        instance::LOCK_BACKLOG
    ));

    let (client_id, source) = clientid::resolve_client_id();
    clientid::log_client_id_source(log, source);

    let _ = tray::set_logger(log);
    let _ = window::set_app_log(log);
    let _ = tray::set_show_main_window(window::show_main_window);

    if selftest_run {
        selftest::run_self_test(log);
    }

    run_ui(log, &args, client_id);
    log.close();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Instant;

    static LIVE_SERIAL: Mutex<()> = Mutex::new(());

    use player::control::PlayStatus;

    fn unique_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "potflix-s13-{tag}-{}-{}",
            std::process::id(),
            now_ms()
        ));
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn gate_fake_pipe_sequence() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const IT_TITLE: &str = "Breaking Bad (2008) - S04E07 - Problem Dog (1080p BluRay x265 Silence).mkv - PotPlayer";
        const IT_TOTAL: i64 = 2_832_979;
        const IT_N: i64 = 1_000_000_000_000;

        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        let (accept_tx, accept_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = accept_tx.send(srv.accept().map_err(|e| e.to_string()));
        });

        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".to_string(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            ..Default::default()
        });
        dc.start();

        let sc = match accept_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(sc)) => sc,
            Ok(Err(err)) => panic!("fake server accept: {err}"),
            Err(_) => panic!("client did not connect to the fake pipe"),
        };

        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE, "first frame is the handshake");
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .expect("write READY");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while dc.generation() < 1 {
            assert!(
                std::time::Instant::now() < deadline,
                "client never became ready after the READY dispatch"
            );
            std::thread::sleep(Duration::from_millis(2));
        }

        let (frames_tx, frames_rx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            loop {
                match sc.read_frame() {
                    Ok((discord::OP_FRAME, payload)) => {
                        if frames_tx.send(payload).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });

        let dir = unique_dir("gate");
        let log_path = dir.join("gate-integration.log");
        let log = Logger::new(&log_path, 0, 1);

        let mut tracker = Tracker::new();
        let mut gate = Gate::new();
        {
            let mut drive = |status: PlayStatus, ct: i64, now: i64| {
                let action = tracker.poll(IT_TITLE, status, ct, now);
                let debounced = tracker.pending_debounce();
                if let Some(cur) = action.clone().or_else(|| tracker.current()) {
                    let mut record =
                        |kind,
                         raw: String,
                         act: Option<presence::Action>,
                         res: presence::Resolved| {
                            window::ui().record_preview(kind, raw, act, res);
                        };
                    push_activity(
                        &log,
                        &dc,
                        &mut gate,
                        live_card_specs(),
                        &mut record,
                        IT_TITLE,
                        Some(&cur),
                        ct,
                        IT_TOTAL,
                        now,
                        action.is_some(),
                        debounced,
                    );
                }
            };

            const R: PlayStatus = PlayStatus::RUNNING;
            const P: PlayStatus = PlayStatus::PAUSED;

            drive(R, 1000, IT_N);
            drive(R, 1250, IT_N + 250);
            drive(R, 2800, IT_N + 500);
            drive(R, 2800, IT_N + 750);
            drive(R, 2800, IT_N + 1000);
            drive(R, 3050, IT_N + 1250);
            drive(R, 9000, IT_N + 1500);
            drive(R, 9250, IT_N + 1750);
            drive(R, 15000, IT_N + 2000);
            drive(R, 15250, IT_N + 2250);
            drive(P, 15250, IT_N + 2500);
            drive(P, 15250, IT_N + 2750);
            drive(P, 15250, IT_N + 3000);
            drive(R, 15250, IT_N + 21000);
            for i in 1..=120i64 {
                drive(R, 15250 + 250 * i, IT_N + 21000 + 250 * i);
            }
        }

        gate.force_next();
        let cur = tracker.current();
        {
            let mut record =
                |kind, raw: String, act: Option<presence::Action>, res: presence::Resolved| {
                    window::ui().record_preview(kind, raw, act, res);
                };
            push_activity(
                &log,
                &dc,
                &mut gate,
                live_card_specs(),
                &mut record,
                IT_TITLE,
                cur.as_ref(),
                15250 + 250 * 120,
                IT_TOTAL,
                IT_N + 21000 + 250 * 120,
                false,
                false,
            );
        }

        std::thread::sleep(Duration::from_millis(200));

        #[derive(PartialEq, Debug, Clone, Default)]
        struct Sent {
            clear: bool,
            name: String,
            details: String,
            state: String,
            has_start: bool,
            start: i64,
            has_end: bool,
            end: i64,
        }

        let mut got: Vec<Sent> = Vec::new();
        let mut raws: Vec<String> = Vec::new();
        while let Ok(payload) = frames_rx.try_recv() {
            raws.push(String::from_utf8_lossy(&payload).into_owned());
            let wire: serde_json::Value = serde_json::from_slice(&payload).expect("decode frame");
            assert_eq!(wire["cmd"], "SET_ACTIVITY", "unexpected frame");
            if wire["args"]["activity"].is_null() {
                got.push(Sent {
                    clear: true,
                    ..Sent::default()
                });
                continue;
            }
            let activity = &wire["args"]["activity"];
            let mut sent = Sent {
                name: activity["name"].as_str().unwrap_or("").to_string(),
                details: activity["details"].as_str().unwrap_or("").to_string(),
                state: activity["state"].as_str().unwrap_or("").to_string(),
                ..Sent::default()
            };
            if let Some(start) = activity["timestamps"]["start"].as_i64() {
                sent.has_start = true;
                sent.start = start;
            }
            if let Some(end) = activity["timestamps"]["end"].as_i64() {
                sent.has_end = true;
                sent.end = end;
            }
            got.push(sent);
        }

        const START0: i64 = IT_N - 1000;
        const START1: i64 = IT_N - 1800;
        const START2: i64 = IT_N - 7500;
        const START3: i64 = IT_N - 13000;
        const START4: i64 = IT_N + 5750;
        const END0: i64 = IT_N + (IT_TOTAL - 1000);
        const END1: i64 = IT_N + 1000 + (IT_TOTAL - 2800);
        const END2: i64 = IT_N + 1500 + (IT_TOTAL - 9000);
        const END3: i64 = IT_N + 2000 + (IT_TOTAL - 15000);
        const END5: i64 = IT_N + 21000 + (IT_TOTAL - 15250);
        const END6: i64 = IT_N + 51000 + (IT_TOTAL - 45250);

        let playing = |title: &str, state: &str, start: i64, end: i64| Sent {
            clear: false,
            name: title.to_string(),
            details: String::new(),
            state: state.to_string(),
            has_start: true,
            start,
            has_end: true,
            end,
        };
        let want = [
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START0, END0),
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START1, END1),
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START2, END2),
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START3, END3),
            Sent {
                clear: false,
                name: "Breaking Bad".to_string(),
                details: String::new(),
                state: "S4 E7 \u{b7} Problem Dog \u{b7} Paused".to_string(),
                has_start: false,
                start: 0,
                has_end: false,
                end: 0,
            },
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START4, END5),
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START4, END6),
            playing("Breaking Bad", "S4 E7 \u{b7} Problem Dog", START4, END6),
        ];

        assert_eq!(
            got.len(),
            want.len(),
            "sent {} frames, want {}\n got: {got:?}",
            got.len(),
            want.len()
        );
        for (i, wanted) in want.iter().enumerate() {
            assert_eq!(&got[i], wanted, "frame {i} raw: {}", raws[i]);
        }

        for (i, sent) in got.iter().enumerate() {
            if i == 4 {
                assert!(
                    !sent.has_start && !sent.has_end,
                    "paused frame {i} carries timestamps: {}",
                    raws[i]
                );
                continue;
            }
            assert!(
                sent.has_start && sent.has_end,
                "playing frame {i} must carry both timestamps: {}",
                raws[i]
            );
        }
        assert!(
            !got[4].clear
                && got[4].name == "Breaking Bad"
                && got[4].state == "S4 E7 \u{b7} Problem Dog \u{b7} Paused",
            "frame 4 is not the parked paused card: {got:?}"
        );
        for (i, sent) in got.iter().enumerate() {
            assert!(
                !sent.clear,
                "frame {i} is an activity:null clear, want a card"
            );
        }
        for (i, raw) in raws.iter().enumerate() {
            assert!(
                !raw.contains("00:15"),
                "frame {i} looks like a frozen-position paused card: {raw}"
            );
        }
        const RESUME_NOW: i64 = IT_N + 21000;
        const RESUME_CT: i64 = 15250;
        assert_eq!(
            got[5].start,
            RESUME_NOW - RESUME_CT,
            "resume start must re-anchor to now-ct"
        );
        const SEEK_NOW: i64 = IT_N + 2000;
        const SEEK_CT: i64 = 15000;
        assert_eq!(
            got[3].start,
            SEEK_NOW - SEEK_CT,
            "post-seek start must re-anchor to now-ct"
        );

        let log_text = std::fs::read_to_string(&log_path).expect("read log");
        const TOTAL_POLLS: usize = 14 + 120 + 1;
        assert_eq!(
            log_text.matches("gate=sent").count(),
            want.len(),
            "log gate=sent lines (every frame, the parked pause included)"
        );
        assert_eq!(log_text.matches("gate=clear").count(), 0, "no clear lines");
        assert_eq!(
            log_text.matches("gate=suppressed").count(),
            TOTAL_POLLS - want.len(),
            "gate=suppressed lines"
        );
        assert!(
            log_text.contains("reason=debounce"),
            "missing reason=debounce"
        );
        assert!(
            log_text.contains("reason=heartbeat-not-due"),
            "missing reason=heartbeat-not-due"
        );
        assert!(log_text.contains("reason=paused"), "missing reason=paused");

        let mut logged_ends: Vec<(bool, i64)> = Vec::new();
        for line in log_text.split('\n') {
            if !line.contains("gate=sent") {
                continue;
            }
            let at = line.find("payload=").expect("sent line carries payload=");
            let decoded: serde_json::Value =
                serde_json::from_str(line[at + "payload=".len()..].trim())
                    .unwrap_or_else(|e| panic!("decode logged payload {line:?}: {e}"));
            match decoded["timestamps"]["end"].as_i64() {
                Some(end) => logged_ends.push((true, end)),
                None => logged_ends.push((false, 0)),
            }
        }
        assert_eq!(
            logged_ends.len(),
            got.len(),
            "logged sent payloads (one per frame)"
        );
        for (i, sent) in got.iter().enumerate() {
            assert!(
                logged_ends[i].0 == sent.has_end && (!sent.has_end || logged_ends[i].1 == sent.end),
                "frame {i}: logged end must match the wire"
            );
        }

        let _ = dc.close();
        let _ = reader.join();
        drop(log);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn push_reply_logged_verbatim() {
        fn wait_log_contains(path: &std::path::Path, want: &str, within: Duration) {
            let deadline = std::time::Instant::now() + within;
            loop {
                let text = std::fs::read_to_string(path).unwrap_or_default();
                if text.contains(want) {
                    return;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "log {} missing {want:?}; contents:\n{text}",
                    path.display()
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn frame_nonce(payload: &[u8]) -> String {
            let value: serde_json::Value = serde_json::from_slice(payload).expect("decode frame");
            let nonce = value["nonce"].as_str().unwrap_or("").to_string();
            assert!(!nonce.is_empty(), "frame carries no nonce");
            nonce
        }

        let dir = unique_dir("m3-reply");
        let log_path = dir.join("potflix-m3-reply.log");
        let log: &'static Logger = Box::leak(Box::new(Logger::new(&log_path, 1 << 20, 2)));

        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        const CLIENT_ID: &str = "123456789012345678";
        let (accept_tx, accept_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = accept_tx.send(srv.accept().map_err(|e| e.to_string()));
        });

        let act = discord::Activity {
            details: "Show".to_string(),
            state: r#"S1 E2 "Pilot""#.to_string(),
            small_image: "play".to_string(),
            has_start: true,
            start: 12345,
            ..Default::default()
        };

        let c = discord::Client::new(discord::Config {
            client_id: CLIENT_ID.to_string(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            on_connect: Some(Box::new(move || selftest::event_connected(log))),
            on_reply: Some(Box::new(move |reply: discord::Reply| {
                if reply.error {
                    selftest::event_push_error(
                        log,
                        &reply.nonce,
                        &reply.evt,
                        reply.code,
                        &reply.message,
                    );
                } else {
                    selftest::event_push_ack(log, &reply.nonce);
                }
            })),
            ..Default::default()
        });
        match c.set_activity(act.clone()) {
            Err(discord::Error::NotConnected) => {}
            other => panic!("pre-connect SetActivity = {other:?}, want NotConnected"),
        }
        c.start();

        let sc = match accept_rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(sc)) => sc,
            Ok(Err(err)) => panic!("fake server accept: {err}"),
            Err(_) => panic!("client did not connect to the fake pipe"),
        };

        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE);

        let pre_ready_deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match c.set_activity(act.clone()) {
                Err(discord::Error::NotReady) => break,
                Err(discord::Error::NotConnected)
                    if std::time::Instant::now() < pre_ready_deadline =>
                {
                    std::thread::yield_now();
                    continue;
                }
                other => panic!("pre-READY SetActivity = {other:?}, want NotReady"),
            }
        }

        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .expect("write READY");
        wait_log_contains(
            &log_path,
            "connected clientId=<redacted>",
            Duration::from_secs(3),
        );

        c.set_activity(act.clone()).expect("SetActivity");
        let (op, frame) = sc.read_frame().expect("read SET_ACTIVITY");
        assert_eq!(op, discord::OP_FRAME);
        let nonce1 = frame_nonce(&frame);
        let ack = format!(r#"{{"cmd":"SET_ACTIVITY","evt":null,"nonce":"{nonce1}","data":null}}"#);
        sc.write_frame(discord::OP_FRAME, ack.as_bytes())
            .expect("write ack");
        wait_log_contains(
            &log_path,
            &format!("push ack nonce={nonce1}"),
            Duration::from_secs(3),
        );

        c.set_activity(act).expect("SetActivity 2");
        let (op, frame) = sc.read_frame().expect("read SET_ACTIVITY 2");
        assert_eq!(op, discord::OP_FRAME);
        let nonce2 = frame_nonce(&frame);
        let raw = format!("Invalid activity for client {CLIENT_ID}: bad assets");
        let err_frame = format!(
            r#"{{"cmd":"SET_ACTIVITY","evt":"ERROR","nonce":"{nonce2}","data":{{"code":4003,"message":"{raw}"}}}}"#
        );
        sc.write_frame(discord::OP_FRAME, err_frame.as_bytes())
            .expect("write error frame");
        let want = format!(
            "push error nonce={nonce2} evt=ERROR code=4003 message=Invalid activity for client <redacted>: bad assets"
        );
        wait_log_contains(&log_path, &want, Duration::from_secs(3));

        let _ = c.close();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_is_payload_through_send() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(srv.accept());
        });
        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".into(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            ..Default::default()
        });
        dc.start();
        let sc = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client connects")
            .expect("accept");
        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE);
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while dc.generation() < 1 {
            assert!(Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(2));
        }
        let (ftx, frx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            loop {
                match sc.read_frame() {
                    Ok((discord::OP_FRAME, payload)) => {
                        if ftx.send(payload).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });

        let dir = unique_dir("preview");
        let log = Logger::new(dir.join("preview.log"), 0, 1);
        let now = 1_000_000_000_000i64;
        let drive = |specs: config::CardSpecs,
                     raw: &str,
                     act: &presence::Action,
                     ct: i64|
         -> (presence::Activity, serde_json::Value, Vec<u8>) {
            let mut st = window::UiState::default();
            st.card_specs_state = specs.clone();
            let mut gate = Gate::new();
            let mut record =
                |kind, raw: String, a: Option<presence::Action>, res: presence::Resolved| {
                    st.record_preview(kind, raw, a, res);
                };
            push_activity(
                &log,
                &dc,
                &mut gate,
                specs,
                &mut record,
                raw,
                Some(act),
                ct,
                2_832_979,
                now,
                true,
                false,
            );
            drop(record);
            let payload = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("SET_ACTIVITY frame");
            let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(v["cmd"], "SET_ACTIVITY");
            assert!(!v["args"]["activity"].is_null());
            let mut matched: Option<presence::Activity> = None;
            for kind in [config::CardKind::Series, config::CardKind::Movie] {
                st.set_card_kind(kind);
                let (got, have) = st.preview_activity();
                if have {
                    assert!(
                        matched.is_none(),
                        "both kinds recorded for {raw:?}, want exactly one"
                    );
                    matched = Some(got);
                }
            }
            let got = matched.expect("preview not recorded after a successful send");
            (got, v, payload)
        };
        let check = |got: &presence::Activity, v: &serde_json::Value| {
            let a = &v["args"]["activity"];
            assert_eq!(got.name, a["name"].as_str().unwrap_or(""));
            assert_eq!(got.details, a["details"].as_str().unwrap_or(""));
            assert_eq!(got.state, a["state"].as_str().unwrap_or(""));
            let assets = &a["assets"];
            let want_large = if got.large_image.starts_with("http") {
                got.large_image.as_str()
            } else {
                ""
            };
            assert_eq!(assets["large_image"].as_str().unwrap_or(""), want_large);
            assert_eq!(assets["large_text"].as_str().unwrap_or(""), got.large_text);
            assert!(
                assets["small_image"].as_str().unwrap_or("").is_empty()
                    && assets["small_text"].as_str().unwrap_or("").is_empty(),
                "no icon rides the preview/wire: {assets}"
            );
            if got.has_start {
                assert_eq!(a["timestamps"]["start"].as_i64(), Some(got.start));
            }
            assert_eq!(got.end, 0, "preview carries no gate-projected end");
            assert!(
                a["timestamps"]["end"].as_i64().is_some(),
                "running wire frame must carry the gate-projected end"
            );
            assert_eq!(
                a["buttons"].as_array().map_or(0, Vec::len),
                got.buttons.len()
            );
        };

        let series_raw = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
        let act = presence::Action {
            running: true,
            has_start: true,
            start: now - 1000,
            ct: 1000,
            ..presence::Action::default()
        };
        let (got, v, _) = drive(config::CardSpecs::default(), series_raw, &act, 1000);
        check(&got, &v);

        let act2 = presence::Action {
            running: true,
            has_start: true,
            start: now - 2000,
            ct: 2000,
            ..presence::Action::default()
        };
        let mut series_specs = config::CardSpecs::default();
        assert!(series_specs.set_line(
            config::CardKind::Series,
            config::CardLine::Details,
            "title"
        ));
        assert!(series_specs.set_line(config::CardKind::Series, config::CardLine::State, "tag"));
        let (got2, v2, _) = drive(series_specs, series_raw, &act2, 2000);
        check(&got2, &v2);
        assert!(
            got2.details.is_empty(),
            "the title preset repeats the header and blanks: {:?}",
            got2.details
        );
        assert_eq!(got2.state, "S1 E2", "the tag preset rides the wire");

        let act3 = presence::Action {
            running: true,
            has_start: true,
            start: now - 3000,
            ct: 3000,
            ..presence::Action::default()
        };
        let mut minimal_specs = config::CardSpecs::default();
        assert!(minimal_specs.set_line(config::CardKind::Series, config::CardLine::State, "none"));
        let (got3, v3, frame) = drive(minimal_specs, series_raw, &act3, 3000);
        check(&got3, &v3);
        assert_eq!(got3.state, "");
        let env: serde_json::Value = serde_json::from_slice(&frame).unwrap();
        assert!(
            env["args"]["activity"].get("state").is_none(),
            "empty state reached the wire"
        );
        assert!(
            env["args"]["activity"].get("details").is_none(),
            "empty details reached the wire"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn designer_field_choices_reach_the_wire_and_the_preview() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        presence::set_live_designer(presence::designer::DesignerSpec::default());
        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(srv.accept());
        });
        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".into(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            ..Default::default()
        });
        dc.start();
        let sc = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client connects")
            .expect("accept");
        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE);
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while dc.generation() < 1 {
            assert!(Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(2));
        }
        let (ftx, frx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            loop {
                match sc.read_frame() {
                    Ok((discord::OP_FRAME, payload)) => {
                        if ftx.send(payload).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });

        let dir = unique_dir("designer-wire");
        let log = Logger::new(dir.join("designer.log"), 0, 1);
        let now = 1_000_000_000_000i64;
        let mut st = window::UiState::default();
        st.record_preview(
            config::CardKind::Movie,
            "Dune.Part.Two.2024.1080p.mkv - PotPlayer".to_string(),
            None,
            presence::Resolved::default(),
        );
        presence::set_live_designer(presence::designer::DesignerSpec {
            artwork: false,
            details: false,
            state: false,
            synopsis: false,
            timers: false,
        });
        let mut gate = Gate::new();
        let mut record =
            |kind, raw: String, a: Option<presence::Action>, res: presence::Resolved| {
                st.record_preview(kind, raw, a, res);
            };
        let act = presence::Action {
            running: true,
            has_start: true,
            start: now - 1000,
            ct: 1000,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            "Dune.Part.Two.2024.1080p.mkv - PotPlayer",
            Some(&act),
            1000,
            2_832_979,
            now,
            true,
            false,
        );
        drop(record);
        let payload = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("SET_ACTIVITY frame");
        let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        let a = &v["args"]["activity"];
        let header = a["name"].as_str().unwrap_or("");
        assert!(
            header.contains("Dune Part Two") && !header.is_empty(),
            "the header is the media title, got {header:?}"
        );
        assert!(a.get("details").is_none(), "details toggle reached wire");
        assert!(a.get("state").is_none(), "state toggle reached wire");
        assert!(a.get("assets").is_none(), "artwork toggle reached wire");
        assert!(a.get("timestamps").is_none(), "timer toggle reached wire");
        assert_ne!(a["name"], "Potflix");
        assert_eq!(
            a["name"].as_str().unwrap_or(""),
            st.preview_activity().0.name,
            "the preview and the wire share the header"
        );
        presence::set_live_designer(presence::designer::DesignerSpec::default());
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_kind_specs_reach_the_wire() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(srv.accept());
        });
        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".into(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            ..Default::default()
        });
        dc.start();
        let sc = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client connects")
            .expect("accept");
        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE);
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while dc.generation() < 1 {
            assert!(Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(2));
        }
        let (ftx, frx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            loop {
                match sc.read_frame() {
                    Ok((discord::OP_FRAME, payload)) => {
                        if ftx.send(payload).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });

        let dir = unique_dir("per-kind");
        let log = Logger::new(dir.join("per-kind.log"), 0, 1);
        let now = 1_000_000_000_000i64;
        let mut specs = config::CardSpecs::default();
        assert!(specs.set_line(config::CardKind::Series, config::CardLine::State, "tag"));
        assert!(specs.set_line(config::CardKind::Movie, config::CardLine::State, "none"));

        let drive_raw = |raw: &str, ct: i64| -> serde_json::Value {
            let mut st = window::UiState::default();
            st.card_specs_state = specs.clone();
            let mut gate = Gate::new();
            let act = presence::Action {
                running: true,
                has_start: true,
                start: now - ct,
                ct,
                ..presence::Action::default()
            };
            let mut record =
                |kind, raw: String, a: Option<presence::Action>, res: presence::Resolved| {
                    st.record_preview(kind, raw, a, res);
                };
            push_activity(
                &log,
                &dc,
                &mut gate,
                specs.clone(),
                &mut record,
                raw,
                Some(&act),
                ct,
                2_832_979,
                now,
                true,
                false,
            );
            drop(record);
            let payload = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("SET_ACTIVITY frame");
            let v: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            assert_eq!(v["cmd"], "SET_ACTIVITY");
            let mut matched = false;
            for kind in [config::CardKind::Series, config::CardKind::Movie] {
                st.set_card_kind(kind);
                let (got, have) = st.preview_activity();
                if have {
                    assert!(!matched, "both kinds recorded for {raw:?}");
                    assert_eq!(
                        got.details,
                        v["args"]["activity"]["details"].as_str().unwrap_or("")
                    );
                    if got.state.is_empty() {
                        assert!(
                            v["args"]["activity"].get("state").is_none(),
                            "empty state reached the wire for {raw:?}"
                        );
                    } else {
                        assert_eq!(
                            got.state,
                            v["args"]["activity"]["state"].as_str().unwrap_or("")
                        );
                    }
                    matched = true;
                }
            }
            assert!(matched, "no preview recorded for {raw:?}");
            v
        };

        let series_raw = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
        let movie_raw = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        assert_eq!(
            meta_query_for(series_raw).kind,
            metadata::Kind::SERIES,
            "series fixture query kind"
        );
        assert_eq!(
            meta_query_for(movie_raw).kind,
            metadata::Kind::MOVIE,
            "movie fixture query kind"
        );

        let v_series = drive_raw(series_raw, 1000);
        assert!(
            v_series["args"]["activity"].get("state").is_some(),
            "series title must carry the series (tag) state, got {v_series}"
        );
        let v_movie = drive_raw(movie_raw, 2000);
        assert!(
            v_movie["args"]["activity"].get("state").is_none(),
            "movie title must carry the movie (none) state, got {v_movie}"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preview_not_recorded_on_send_failure() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let dir = unique_dir("preview-fail");
        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".into(),
            pipe_base: format!("{}-no-pipe-", dir.display()),
            retry_delay: Duration::from_secs(3600),
            ..Default::default()
        });
        let log = Logger::new(dir.join("preview-fail.log"), 0, 1);
        let mut st = window::UiState::default();
        let mut gate = Gate::new();
        let act = presence::Action {
            running: true,
            has_start: true,
            start: 999,
            ct: 1000,
            ..presence::Action::default()
        };
        let mut record =
            |kind, raw: String, a: Option<presence::Action>, res: presence::Resolved| {
                st.record_preview(kind, raw, a, res);
            };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            "Show.S01E02.Pilot.1080p.mkv - PotPlayer",
            Some(&act),
            1000,
            2_832_979,
            1_000_000_000_000,
            true,
            false,
        );
        drop(record);
        assert!(
            !st.preview_activity().1,
            "preview recorded after a failed send"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_single_correction_sends_and_previews() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (dc, frx, reader, dir) = live_pipe_harness("rate-single");
        let log = Logger::new(dir.join("rate-single.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        let mut gate = Gate::new();
        let raw_a = "Rate.Show.S01E01.First.1080p.mkv - PotPlayer";
        let raw_b = "Rate.Show.S01E02.Second.1080p.mkv - PotPlayer";
        let act = presence::Action {
            running: true,
            has_start: true,
            start: NOW - 1000,
            ct: 1000,
            ..presence::Action::default()
        };
        let previews = std::cell::Cell::new(0);
        let mut record =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {
                previews.set(previews.get() + 1);
            };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            raw_a,
            Some(&act),
            1000,
            TOTAL,
            NOW,
            true,
            false,
        );
        let first = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("first card");
        let (d1, s1) = wire_lines(&first);
        let act2 = presence::Action {
            running: true,
            has_start: true,
            start: NOW + 250 - 1250,
            ct: 1250,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            raw_b,
            Some(&act2),
            1250,
            TOTAL,
            NOW + 250,
            true,
            false,
        );
        let second = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("correction must send immediately");
        let (d2, s2) = wire_lines(&second);
        assert_ne!(
            (d1, s1),
            (d2, s2),
            "the wire must carry the corrected lines"
        );
        assert_eq!(
            previews.get(),
            2,
            "preview records after each successful send"
        );
        assert!(
            frx.recv_timeout(Duration::from_millis(250)).is_err(),
            "no duplicate frame"
        );
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_burst_coalesces_latest_through_push() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (dc, frx, reader, dir) = live_pipe_harness("rate-burst");
        let log = Logger::new(dir.join("rate-burst.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        let mut gate = Gate::new();
        let previews = std::cell::Cell::new(0);
        let mut record =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {
                previews.set(previews.get() + 1);
            };
        let raws = [
            "Rate.Burst.S01E01.A.1080p.mkv - PotPlayer",
            "Rate.Burst.S01E02.B.1080p.mkv - PotPlayer",
            "Rate.Burst.S01E03.C.1080p.mkv - PotPlayer",
            "Rate.Burst.S01E04.D.1080p.mkv - PotPlayer",
            "Rate.Burst.S01E05.E.1080p.mkv - PotPlayer",
            "Rate.Burst.S01E06.F.1080p.mkv - PotPlayer",
        ];
        for (i, raw) in raws.iter().enumerate() {
            let ct = 1000 + 250 * i as i64;
            let now = NOW + 250 * i as i64;
            let act = presence::Action {
                running: true,
                has_start: true,
                start: now - ct,
                ct,
                ..presence::Action::default()
            };
            push_activity(
                &log,
                &dc,
                &mut gate,
                config::CardSpecs::default(),
                &mut record,
                raw,
                Some(&act),
                ct,
                TOTAL,
                now,
                true,
                false,
            );
        }
        let mut got_details = Vec::new();
        for _ in 0..5 {
            let frame = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("burst frame");
            got_details.push(wire_lines(&frame).0);
        }
        assert!(
            frx.recv_timeout(Duration::from_millis(250)).is_err(),
            "6th change must hold, not send a 6th frame"
        );
        assert_eq!(previews.get(), 5, "held poll records no preview");
        let flush_now = NOW + 20_000 + 250;
        let flush_ct = 1000 + 250 * 5 + 20_000;
        let flush_act = presence::Action {
            running: true,
            has_start: true,
            start: flush_now - flush_ct,
            ct: flush_ct,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            raws[5],
            Some(&flush_act),
            flush_ct,
            TOTAL,
            flush_now,
            false,
            false,
        );
        let flushed = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("newest must flush after the window");
        let (fd, _) = wire_lines(&flushed);
        let (want_d, _) = expect_lines(raws[5], &flush_act, &config::CardSpecs::default());
        assert_eq!(fd, want_d, "flush carries the newest lines");
        assert_eq!(previews.get(), 6, "flush records the preview");
        assert!(
            !got_details.contains(&fd) || got_details.len() == 5,
            "flush is the coalesced newest"
        );
        assert!(
            frx.recv_timeout(Duration::from_millis(250)).is_err(),
            "no duplicate after flush"
        );
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_stop_resume_still_works() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (dc, frx, reader, dir) = live_pipe_harness("rate-stop");
        let log = Logger::new(dir.join("rate-stop.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        const RAW: &str = "Rate.Stop.S01E02.Pilot.1080p.mkv - PotPlayer";
        let mut tracker = Tracker::new();
        let mut gate = Gate::new();
        let mut stop_since = 0i64;
        let mut cleared_gen = -1i64;
        let previews = std::cell::Cell::new(0);
        let mut drive = |status: PlayStatus, ct: i64, now: i64| {
            let action = tracker.poll(RAW, status, ct, now);
            let cur = action.clone().or_else(|| tracker.current());
            let stopped = cur.as_ref().is_some_and(|a| !a.running && !a.paused);
            let (since, due) = sustained_stop(now, stop_since, stopped);
            stop_since = since;
            if due {
                if clear_due(dc.generation(), cleared_gen) {
                    dc.clear_activity().expect("clear after the sustained stop");
                    cleared_gen = dc.generation();
                }
                return;
            }
            if let Some(cur) = cur {
                let mut record = |_: config::CardKind,
                                  _: String,
                                  _: Option<presence::Action>,
                                  _: presence::Resolved| {
                    previews.set(previews.get() + 1);
                };
                push_activity(
                    &log,
                    &dc,
                    &mut gate,
                    live_card_specs(),
                    &mut record,
                    RAW,
                    Some(&cur),
                    ct,
                    TOTAL,
                    now,
                    action.is_some(),
                    tracker.pending_debounce(),
                );
            }
        };
        drive(PlayStatus::RUNNING, 1000, NOW);
        drive(PlayStatus::RUNNING, 1250, NOW + 250);
        drive(PlayStatus::STOPPED, 1250, NOW + 500);
        drive(PlayStatus::STOPPED, 1250, NOW + 750);
        let _ = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("running card");
        let _ = frx.recv_timeout(Duration::from_secs(2)).expect("stop card");
        drive(PlayStatus::STOPPED, 1250, NOW + 16_000);
        let cleared: serde_json::Value =
            serde_json::from_slice(&frx.recv_timeout(Duration::from_secs(2)).expect("clear"))
                .expect("decode clear");
        assert!(
            cleared["args"]["activity"].is_null(),
            "sustained stop clears"
        );
        drive(PlayStatus::RUNNING, 1300, NOW + 16_250);
        let resume = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("resume sends under the rate guard");
        let resume: serde_json::Value = serde_json::from_slice(&resume).expect("decode resume");
        assert_eq!(
            resume["args"]["activity"]["timestamps"]["start"].as_i64(),
            Some(NOW + 16_250 - 1300)
        );
        assert!(
            previews.get() >= 3,
            "running, stop and resume previews recorded, got {}",
            previews.get()
        );
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn live_pipe_harness(
        tag: &str,
    ) -> (
        discord::Client,
        mpsc::Receiver<Vec<u8>>,
        std::thread::JoinHandle<()>,
        std::path::PathBuf,
    ) {
        let srv = discord::FakeServer::new(0);
        let base = srv.base.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(srv.accept());
        });
        let dc = discord::Client::new(discord::Config {
            client_id: "123456789012345678".into(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            ..Default::default()
        });
        dc.start();
        let sc = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("client connects")
            .expect("accept");
        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE);
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while dc.generation() < 1 {
            assert!(Instant::now() < deadline, "never became ready");
            std::thread::sleep(Duration::from_millis(2));
        }
        let (ftx, frx) = mpsc::channel::<Vec<u8>>();
        let reader = std::thread::spawn(move || {
            loop {
                match sc.read_frame() {
                    Ok((discord::OP_FRAME, payload)) => {
                        if ftx.send(payload).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => return,
                }
            }
        });
        let dir = unique_dir(tag);
        (dc, frx, reader, dir)
    }

    fn wire_lines(payload: &[u8]) -> (String, Option<String>) {
        let v: serde_json::Value = serde_json::from_slice(payload).expect("decode frame");
        assert_eq!(v["cmd"], "SET_ACTIVITY");
        let a = &v["args"]["activity"];
        (
            a["details"].as_str().unwrap_or("").to_string(),
            a.get("state").and_then(|s| s.as_str()).map(str::to_string),
        )
    }

    fn expect_lines(
        raw: &str,
        act: &presence::Action,
        specs: &config::CardSpecs,
    ) -> (String, String) {
        let is_movie = meta_query_for(raw).kind == metadata::Kind::MOVIE;
        let kind = if is_movie {
            config::CardKind::Movie
        } else {
            config::CardKind::Series
        };
        let card = presence::compose_card(
            raw,
            Some(act),
            &presence::Resolved::default(),
            is_movie,
            &specs.for_kind(kind),
        );
        (card.details, card.state)
    }

    #[test]
    fn live_spec_change_reaches_next_poll_series_and_movie() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        let (dc, frx, reader, dir) = live_pipe_harness("live-specs");
        let log = Logger::new(dir.join("live-specs.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        let mut noop =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {};
        let mut gate = Gate::new();
        let series_raw = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
        let act = presence::Action {
            running: true,
            has_start: true,
            start: NOW - 1000,
            ct: 1000,
            ..presence::Action::default()
        };

        push_activity(
            &log,
            &dc,
            &mut gate,
            live_card_specs(),
            &mut noop,
            series_raw,
            Some(&act),
            1000,
            TOTAL,
            NOW,
            true,
            false,
        );
        let first = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("first SET_ACTIVITY");
        let (d1, s1) = wire_lines(&first);
        let (ed1, es1) = expect_lines(series_raw, &act, &config::CardSpecs::default());
        assert_eq!(d1, ed1);
        assert_eq!(s1.as_deref().unwrap_or(""), es1);

        let mut specs_b = config::CardSpecs::default();
        assert!(specs_b.set_line(config::CardKind::Series, config::CardLine::Details, "title"));
        assert!(specs_b.set_line(config::CardKind::Series, config::CardLine::State, "tag"));
        config::set_live_card_specs(specs_b.clone());
        push_activity(
            &log,
            &dc,
            &mut gate,
            live_card_specs(),
            &mut noop,
            series_raw,
            Some(&act),
            1000,
            TOTAL,
            NOW + 250,
            false,
            false,
        );
        let second = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("a spec change must send on the next poll with no event");
        let (d2, s2) = wire_lines(&second);
        let (ed2, es2) = expect_lines(series_raw, &act, &specs_b);
        assert_eq!(d2, ed2);
        assert_eq!(s2.as_deref().unwrap_or(""), es2);
        assert_ne!((d1, s1), (d2, s2), "the wire must carry the new lines");

        let movie_raw = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        let act_m = presence::Action {
            running: true,
            has_start: true,
            start: NOW + 500 - 2000,
            ct: 2000,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            live_card_specs(),
            &mut noop,
            movie_raw,
            Some(&act_m),
            2000,
            TOTAL,
            NOW + 500,
            true,
            false,
        );
        let movie_first = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("movie baseline SET_ACTIVITY");
        let (dm1, sm1) = wire_lines(&movie_first);
        let (edm1, esm1) = expect_lines(movie_raw, &act_m, &specs_b);
        assert_eq!(dm1, edm1);
        assert_eq!(sm1.as_deref().unwrap_or(""), esm1);

        let mut specs_c = specs_b.clone();
        assert!(specs_c.set_line(config::CardKind::Movie, config::CardLine::Details, "title"));
        config::set_live_card_specs(specs_c.clone());
        assert_eq!(
            live_card_specs().for_kind(config::CardKind::Movie).details,
            "title",
            "the published movie spec is visible to the composer"
        );
        let resolved_movie = presence::Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..presence::Resolved::default()
        };
        let movie_card = presence::compose_card(
            movie_raw,
            Some(&act_m),
            &resolved_movie,
            true,
            &live_card_specs().for_kind(config::CardKind::Movie),
        );
        assert_eq!(
            movie_card.name, "Dune: Part Two",
            "the header carries the movie title"
        );
        assert_eq!(
            movie_card.details, "",
            "the title preset repeats the header and blanks"
        );
        assert_eq!(
            movie_card.state, "Sci-Fi \u{b7} 2h 46m",
            "the default movie state survives the details preset"
        );

        config::set_live_card_specs(config::CardSpecs::default());
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_spec_change_reaches_paused_card() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        let (dc, frx, reader, dir) = live_pipe_harness("live-paused");
        let log = Logger::new(dir.join("live-paused.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        let mut noop =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {};
        let mut gate = Gate::new();
        let raw = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
        let paused = presence::Action {
            paused: true,
            ct: 1000,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            live_card_specs(),
            &mut noop,
            raw,
            Some(&paused),
            1000,
            TOTAL,
            NOW,
            true,
            false,
        );
        let first = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("paused SET_ACTIVITY");
        let (d1, s1) = wire_lines(&first);
        let parked = s1.as_deref().unwrap_or("");
        assert!(
            parked.ends_with(" \u{b7} Paused"),
            "first frame is the parked pause card, got {parked:?}"
        );
        let mut specs = config::CardSpecs::default();
        assert!(specs.set_line(config::CardKind::Series, config::CardLine::State, "none"));
        config::set_live_card_specs(specs.clone());
        push_activity(
            &log,
            &dc,
            &mut gate,
            live_card_specs(),
            &mut noop,
            raw,
            Some(&paused),
            1000,
            TOTAL,
            NOW + 250,
            false,
            false,
        );
        let second = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("a paused spec change must still go out with no event");
        let (d2, s2) = wire_lines(&second);
        let (ed2, es2) = expect_lines(raw, &paused, &specs);
        assert_eq!(d2, ed2);
        assert_eq!(s2.as_deref().unwrap_or(""), es2);
        assert_eq!(d2, d1, "details unchanged");
        assert!(s2.is_none(), "paused 'none' state must omit the state line");

        config::set_live_card_specs(config::CardSpecs::default());
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_due_reasserts_after_reconnect() {
        assert!(
            !clear_due(0, 0),
            "the pre-connect generation carries no clear"
        );
        assert!(clear_due(1, 0), "the first connected session clears");
        assert!(!clear_due(1, 1), "already cleared on this session");
        assert!(clear_due(2, 1), "a reconnect re-asserts the clear");
    }

    #[test]
    fn sustained_stop_grace() {
        const NOW: i64 = 1_000_000_000_000;
        assert_eq!(
            sustained_stop(NOW, 0, false),
            (0, false),
            "a live poll carries no anchor"
        );
        assert_eq!(
            sustained_stop(NOW, 0, true),
            (NOW, false),
            "the first stopped poll arms the anchor, not due yet"
        );
        assert_eq!(
            sustained_stop(NOW + 14_999, NOW, true),
            (NOW, false),
            "inside the grace"
        );
        assert_eq!(
            sustained_stop(NOW + 15_000, NOW, true),
            (NOW, true),
            "the grace elapsed"
        );
        assert_eq!(
            sustained_stop(NOW + 60_000, NOW, true),
            (NOW, true),
            "a stop past the grace stays due"
        );
        assert_eq!(
            sustained_stop(NOW + 60_000, NOW, false),
            (0, false),
            "a live poll resets the anchor"
        );
        assert_eq!(
            sustained_stop(NOW + 60_250, 0, true),
            (NOW + 60_250, false),
            "a fresh stop re-arms from scratch"
        );
    }

    #[test]
    fn sustained_stop_then_resume_resends_live_card() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (dc, frx, reader, dir) = live_pipe_harness("stop-resume");
        let log = Logger::new(dir.join("stop-resume.log"), 0, 1);
        const TOTAL: i64 = 2_832_979;
        const NOW: i64 = 1_000_000_000_000;
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        let mut tracker = Tracker::new();
        let mut gate = Gate::new();
        let mut stop_since = 0i64;
        let mut cleared_gen = -1i64;

        {
            let mut drive = |status: PlayStatus, ct: i64, now: i64| {
                let action = tracker.poll(RAW, status, ct, now);
                let cur = action.clone().or_else(|| tracker.current());
                let stopped = cur.as_ref().is_some_and(|a| !a.running && !a.paused);
                let (since, due) = sustained_stop(now, stop_since, stopped);
                stop_since = since;
                if due {
                    if clear_due(dc.generation(), cleared_gen) {
                        dc.clear_activity().expect("clear after the sustained stop");
                        cleared_gen = dc.generation();
                    }
                    return;
                }
                if let Some(cur) = cur {
                    let mut record =
                        |kind,
                         raw: String,
                         act: Option<presence::Action>,
                         res: presence::Resolved| {
                            window::ui().record_preview(kind, raw, act, res);
                        };
                    push_activity(
                        &log,
                        &dc,
                        &mut gate,
                        live_card_specs(),
                        &mut record,
                        RAW,
                        Some(&cur),
                        ct,
                        TOTAL,
                        now,
                        action.is_some(),
                        tracker.pending_debounce(),
                    );
                }
            };

            drive(PlayStatus::RUNNING, 1000, NOW);
            drive(PlayStatus::RUNNING, 1250, NOW + 250);
            drive(PlayStatus::STOPPED, 1250, NOW + 500);
            drive(PlayStatus::STOPPED, 1250, NOW + 750);

            let playing = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("frame 1: the running card");
            let playing: serde_json::Value =
                serde_json::from_slice(&playing).expect("decode frame 1");
            assert!(
                playing["args"]["activity"]["timestamps"]["start"]
                    .as_i64()
                    .is_some(),
                "frame 1 must be the running card: {playing}"
            );
            let stop = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("frame 2: the stop card");
            let stop: serde_json::Value = serde_json::from_slice(&stop).expect("decode frame 2");
            assert!(
                stop["args"]["activity"].get("timestamps").is_none(),
                "frame 2 must be the stop card with no anchor: {stop}"
            );

            drive(PlayStatus::STOPPED, 1250, NOW + 16_000);
            let cleared = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("frame 3: the clear after the grace");
            let cleared: serde_json::Value =
                serde_json::from_slice(&cleared).expect("decode frame 3");
            assert!(
                cleared["args"]["activity"].is_null(),
                "frame 3 must be the null clear: {cleared}"
            );

            drive(PlayStatus::RUNNING, 1300, NOW + 16_250);
            let resume = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("the resume must send a live card");
            let resume: serde_json::Value =
                serde_json::from_slice(&resume).expect("decode frame 4");
            assert_eq!(
                resume["args"]["activity"]["timestamps"]["start"].as_i64(),
                Some(NOW + 16_250 - 1300),
                "the resume card must re-anchor to now - ct: {resume}"
            );
            assert!(
                frx.recv_timeout(Duration::from_millis(250)).is_err(),
                "exactly four frames go out (running, stop, clear, resume)"
            );
        }

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn startup_catch_up_render_carries_the_app_version() {
        let c = startup_catch_up_config(&config::Config::default());
        assert_eq!(c.app_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(c.app_version, potflix_win::settings::APP_VERSION);
        let dir = unique_dir("startup-version");
        let r = repair::report::Report {
            app_version: c.app_version.clone(),
            ..Default::default()
        };
        let (_, txt) = repair::report::write_report(&dir, &r).expect("write report");
        let body = std::fs::read_to_string(&txt).expect("read txt");
        assert!(
            body.contains(&format!("app version: {}", env!("CARGO_PKG_VERSION"))),
            "rendered report lost the app version:\n{body}"
        );
        assert!(
            !body.contains("app version: \n") && !body.contains("app version:\n"),
            "rendered report carries an empty app version:\n{body}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    struct OverridesFixture(Option<PathBuf>);

    impl OverridesFixture {
        fn install(path: PathBuf) -> OverridesFixture {
            OverridesFixture(set_overrides_path_for_test(Some(path)))
        }
    }

    impl Drop for OverridesFixture {
        fn drop(&mut self) {
            set_overrides_path_for_test(self.0.take());
        }
    }

    fn seed_playing_file(raw: &str, path: &str) -> metadata::Query {
        let query = metadata_core::context::resolve_query(raw, path);
        *META_CACHE.lock().unwrap_or_else(|e| e.into_inner()) =
            Some((raw.to_string(), query.clone(), path.to_string()));
        query
    }

    #[test]
    fn cache_entry_matches_invalidation_decision() {
        let cases: &[(&str, &str, &str, Option<&str>, bool)] = &[
            ("05.mkv", r"M:\S\Season 1\05.mkv", "05.mkv", None, true),
            (
                "05.mkv",
                r"M:\S\Season 1\05.mkv",
                "05.mkv",
                Some(r"M:\S\Season 1\05.mkv"),
                true,
            ),
            (
                "05.mkv",
                r"M:\S\Season 1\05.mkv",
                "05.mkv",
                Some(r"M:\S\Season 2\05.mkv"),
                false,
            ),
            ("05.mkv", r"M:\S\Season 1\05.mkv", "06.mkv", None, false),
        ];
        for (cached_title, cached_path, raw, published, want) in cases {
            assert_eq!(
                cache_entry_matches(cached_title, cached_path, raw, *published),
                *want,
                "cached=({cached_title:?},{cached_path:?}) raw={raw:?} published={published:?}"
            );
        }
    }

    #[test]
    fn meta_cache_re_resolves_when_published_path_changes() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        const RAW: &str = "05.mkv";
        const SEASON_1: &str = r"M:\2SERIES\Show\Season 1\05.mkv";
        const SEASON_2: &str = r"M:\2SERIES\Show\Season 2\05.mkv";

        config::set_live_now_playing(None);
        let first = seed_playing_file(RAW, SEASON_1);
        assert_eq!(
            (first.kind, first.season, first.episode),
            (metadata::Kind::SERIES, 1, 5)
        );

        config::set_live_now_playing(Some(config::NowPlaying {
            raw_title: RAW.to_string(),
            path: SEASON_2.to_string(),
        }));
        let (query, path) = meta_cache_get_or_query(RAW);
        assert_eq!(
            (query.kind, query.season, query.episode),
            (metadata::Kind::SERIES, 2, 5),
            "published path invalidated the season-1 entry: {query:?}"
        );
        assert_eq!(path, SEASON_2, "latch lookup must see the new file's path");
        assert_eq!(meta_query_for(RAW), query, "query and path agree");
        assert_eq!(playing_file_path(RAW), SEASON_2, "no second resolution");

        config::set_live_now_playing(None);
        *META_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    #[test]
    fn poll_same_title_file_switch_reseasons_without_action() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "05.mkv - PotPlayer";
        const SEASON_1: &str = r"M:\2SERIES\Show\Season 1\05.mkv";
        const SEASON_2: &str = r"M:\2SERIES\Show\Season 2\05.mkv";
        const NOW: i64 = 1_000_000_000_000;

        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, _frx) = mpsc::channel::<PeerFrame>();
        let reader = spawn_frame_reader(sc, 1, true, ftx);
        let dir = unique_dir("poll-same-title-switch");
        let log = Logger::new(dir.join("poll-same-title-switch.log"), 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new(RAW);
        let mut state = PollState::new();

        config::set_live_now_playing(None);
        *META_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;

        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.title = RAW.to_string();
            w.status = PlayStatus::RUNNING;
            w.path = SEASON_1.to_string();
            w.ct = 1000;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        assert_eq!(
            (meta_query_for(RAW).season, playing_file_path(RAW)),
            (1, SEASON_1.to_string()),
            "first file resolves to Season 1"
        );

        now_clock.set(NOW + PATH_REREAD_MS);
        player.set(|w| {
            w.path = SEASON_2.to_string();
            w.ct = 1250;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);

        assert_eq!(
            config::live_now_playing().map(|np| np.path),
            Some(SEASON_2.to_string()),
            "the poll loop must publish the second file's path"
        );
        assert_eq!(
            (meta_query_for(RAW).season, meta_query_for(RAW).episode),
            (2, 5),
            "the resolved folder season must change"
        );
        assert_eq!(
            playing_file_path(RAW),
            SEASON_2,
            "the latch path must change"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
        config::set_live_now_playing(None);
        *META_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn set_store_mtime(path: &std::path::Path, secs: u64) {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .expect("open the store to stamp its mtime");
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .expect("stamp the store mtime");
    }

    #[test]
    fn latched_series_file_renders_the_pin_and_poster() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = unique_dir("latch-series");
        let show_dir = root.join("Latch Show");
        let file = show_dir.join("Season 2").join("S02E05.mkv");
        std::fs::create_dir_all(file.parent().expect("episode parent")).expect("media dirs");
        std::fs::write(&file, "x").expect("media file");

        let store_path = root.join("overrides.json");
        let mut store = metadata::overrides::Store::empty_at(store_path.clone());
        store
            .put(metadata::overrides::Override {
                scope: metadata::overrides::Scope::Series,
                key: show_dir.to_string_lossy().into_owned(),
                title: "Latch Show".to_string(),
                year: 2011,
                provider: "tvmaze".to_string(),
                provider_id: "7".to_string(),
                poster: "https://example.com/latch-series.jpg".to_string(),
                media: None,
                episodes: vec![metadata::overrides::EpisodePin {
                    season: 2,
                    number: 5,
                    absolute: 0,
                    title: "The Pin Episode".to_string(),
                    synopsis: "A synopsis from the pin.".to_string(),
                }],
                created_at_ms: 1_700_000_000_000,
            })
            .expect("latch the show folder");
        let _fixture = OverridesFixture::install(store_path);

        let raw = "Latch.Show.S02E05.The.Pin.Episode.1080p.mkv - PotPlayer";
        let query = seed_playing_file(raw, &file.to_string_lossy());
        assert_eq!(query.kind, metadata::Kind::SERIES, "series fixture kind");
        assert_eq!((query.season, query.episode), (2, 5), "pinned episode");
        assert!(
            META_RESOLVER.get().is_none(),
            "a test binary never installs the resolver"
        );

        let (dc, frx, reader, dir) = live_pipe_harness("latch-series");
        let log = Logger::new(dir.join("latch-series.log"), 0, 1);
        const NOW: i64 = 1_000_000_000_000;
        let act = presence::Action {
            running: true,
            has_start: true,
            start: NOW - 1000,
            ct: 1000,
            ..presence::Action::default()
        };
        let mut gate = Gate::new();
        let mut noop =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {};
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut noop,
            raw,
            Some(&act),
            1000,
            2_832_979,
            NOW,
            true,
            false,
        );
        let frame = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("a latched series card must go out");
        let v: serde_json::Value = serde_json::from_slice(&frame).expect("decode frame");
        let a = &v["args"]["activity"];
        assert_eq!(
            a["name"].as_str().unwrap_or(""),
            "Latch Show",
            "the latch's series name is the header: {v}"
        );
        assert!(
            a.get("details").is_none() || a["details"].as_str() == Some(""),
            "line 1 blanks: the header carries the series title: {v}"
        );
        assert_eq!(
            a["state"].as_str().unwrap_or(""),
            "S02E05 \u{b7} The Pin Episode",
            "the pin's episode code and title are line 2: {v}"
        );
        assert_eq!(
            a["assets"]["large_text"].as_str().unwrap_or(""),
            "A synopsis from the pin.",
            "the pin's episode prose rides the poster hover tooltip: {v}"
        );
        assert_eq!(
            a["assets"]["large_image"].as_str().unwrap_or(""),
            "https://example.com/latch-series.jpg",
            "the latch poster: {v}"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn latched_movie_file_renders_its_media_snapshot() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = unique_dir("latch-movie");
        let file = root.join("Latch Movie (2019).mkv");
        std::fs::write(&file, "x").expect("media file");

        let movie = |artwork: &str| metadata::overrides::Override {
            scope: metadata::overrides::Scope::Movie,
            key: file.to_string_lossy().into_owned(),
            title: "Latch Movie".to_string(),
            year: 2019,
            provider: "cinemeta".to_string(),
            provider_id: "tt1".to_string(),
            poster: "https://example.com/latch-movie.jpg".to_string(),
            media: Some(metadata::Media {
                source: "cinemeta".to_string(),
                source_id: "tt1".to_string(),
                kind: metadata::Kind::MOVIE,
                title: "Latch Movie".to_string(),
                year: 2019,
                artwork: artwork.to_string(),
                synopsis: "The media snapshot's synopsis.".to_string(),
                genres: "Action".to_string(),
                length: "1h 40m".to_string(),
                ..metadata::Media::default()
            }),
            episodes: Vec::new(),
            created_at_ms: 1_700_000_000_001,
        };

        let store_path = root.join("overrides.json");
        let mut store = metadata::overrides::Store::empty_at(store_path.clone());
        store
            .put(movie("https://example.com/latch-media.jpg"))
            .expect("latch the movie");
        set_store_mtime(&store_path, 1_000_000);
        let _fixture = OverridesFixture::install(store_path.clone());

        let raw = "Latch.Movie.2019.1080p.mkv - PotPlayer";
        let query = seed_playing_file(raw, &file.to_string_lossy());
        assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");

        let (dc, frx, reader, dir) = live_pipe_harness("latch-movie");
        let log = Logger::new(dir.join("latch-movie.log"), 0, 1);
        const NOW: i64 = 1_000_000_000_000;
        let act = presence::Action {
            running: true,
            has_start: true,
            start: NOW - 2000,
            ct: 2000,
            ..presence::Action::default()
        };
        let mut gate = Gate::new();
        let mut noop =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {};
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut noop,
            raw,
            Some(&act),
            2000,
            2_832_979,
            NOW,
            true,
            false,
        );
        let frame = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("a latched movie card must go out");
        let v: serde_json::Value = serde_json::from_slice(&frame).expect("decode frame");
        let a = &v["args"]["activity"];
        assert_eq!(
            a["name"].as_str().unwrap_or(""),
            "Latch Movie",
            "the snapshot's title is the header: {v}"
        );
        assert_eq!(
            a["details"].as_str().unwrap_or(""),
            "",
            "the movie card carries no year or genres: {v}"
        );
        assert_eq!(
            a["state"].as_str().unwrap_or(""),
            "Action \u{b7} 1h 40m",
            "the movie default preset is the compact genre and runtime pair: {v}"
        );
        assert_eq!(
            a["assets"]["large_text"].as_str().unwrap_or(""),
            "The media snapshot's synopsis.",
            "the snapshot note rides the poster hover tooltip: {v}"
        );
        assert_eq!(
            a["assets"]["large_image"].as_str().unwrap_or(""),
            "https://example.com/latch-movie.jpg",
            "the owner's latch poster wins over the snapshot artwork: {v}"
        );

        store.put(movie("")).expect("rewrite the movie latch");
        set_store_mtime(&store_path, 2_000_000);
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut noop,
            raw,
            Some(&act),
            2000,
            2_832_979,
            NOW + 250,
            true,
            false,
        );
        let frame = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("the rewritten latch must reach the card");
        let v: serde_json::Value = serde_json::from_slice(&frame).expect("decode frame");
        assert_eq!(
            v["args"]["activity"]["assets"]["large_image"]
                .as_str()
                .unwrap_or(""),
            "https://example.com/latch-movie.jpg",
            "the latch poster fallback after reload: {v}"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn movie_description_field_gates_the_wire_tooltip() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = unique_dir("wire-synopsis");
        let store_path = root.join("overrides.json");
        let latch = |file: &std::path::Path, note: &str| metadata::overrides::Override {
            scope: metadata::overrides::Scope::Movie,
            key: file.to_string_lossy().into_owned(),
            title: "Wire Movie".to_string(),
            year: 2019,
            provider: "cinemeta".to_string(),
            provider_id: "tt9".to_string(),
            poster: "https://example.com/wire-movie.jpg".to_string(),
            media: Some(metadata::Media {
                source: "cinemeta".to_string(),
                source_id: "tt9".to_string(),
                kind: metadata::Kind::MOVIE,
                title: "Wire Movie".to_string(),
                year: 2019,
                artwork: "https://example.com/wire-movie.jpg".to_string(),
                synopsis: note.to_string(),
                genres: "Sci-Fi".to_string(),
                length: "1h 52m".to_string(),
                ..metadata::Media::default()
            }),
            episodes: Vec::new(),
            created_at_ms: 1_700_000_000_009,
        };
        let with_note = root.join("Wire Movie (2019).mkv");
        let bare = root.join("Bare Movie (2018).mkv");
        std::fs::write(&with_note, "x").expect("media file");
        std::fs::write(&bare, "x").expect("media file");
        let mut store = metadata::overrides::Store::empty_at(store_path.clone());
        store
            .put(latch(&with_note, "A courier crosses a broken city."))
            .expect("latch the movie");
        store
            .put(latch(&bare, ""))
            .expect("latch the note-less movie");
        set_store_mtime(&store_path, 1_000_000);
        let _fixture = OverridesFixture::install(store_path);

        let raw = "Wire.Movie.2019.1080p.mkv - PotPlayer";
        seed_playing_file(raw, &with_note.to_string_lossy());
        let (dc, frx, reader, dir) = live_pipe_harness("wire-synopsis");
        let log = Logger::new(dir.join("wire-synopsis.log"), 0, 1);
        const NOW: i64 = 1_000_000_000_000;
        let act = presence::Action {
            running: true,
            has_start: true,
            start: NOW - 3000,
            ct: 3000,
            ..presence::Action::default()
        };
        let mut noop =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {};
        let mut send = |gate: &mut Gate, title: &str, now: i64| {
            push_activity(
                &log,
                &dc,
                gate,
                config::CardSpecs::default(),
                &mut noop,
                title,
                Some(&act),
                3000,
                2_832_979,
                now,
                true,
                false,
            );
            let frame = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("the movie card must reach the wire");
            serde_json::from_slice::<serde_json::Value>(&frame).expect("decode frame")
        };

        presence::set_live_designer(presence::designer::DesignerSpec {
            synopsis: false,
            ..presence::designer::DesignerSpec::default()
        });
        let mut gate = Gate::new();
        let off = send(&mut gate, raw, NOW);
        assert_eq!(
            off["args"]["activity"]["state"].as_str().unwrap_or(""),
            "Sci-Fi \u{b7} 1h 52m",
            "with the field off the default preset is the compact genre and runtime pair: {off}"
        );
        assert!(
            !off["args"]["activity"].to_string().contains("courier"),
            "no description text reaches Discord anywhere: {off}"
        );
        assert!(
            off["args"]["activity"]["assets"]
                .get("large_text")
                .is_none(),
            "the hover slot is empty with the field off: {off}"
        );

        presence::set_live_designer(presence::designer::DesignerSpec::default());
        let mut gate = Gate::new();
        let on = send(&mut gate, raw, NOW + 250);
        assert_eq!(
            on["args"]["activity"]["state"].as_str().unwrap_or(""),
            "Sci-Fi \u{b7} 1h 52m",
            "with the field on the default preset still keeps the note off the state line: {on}"
        );
        assert_eq!(
            on["args"]["activity"]["assets"]["large_text"]
                .as_str()
                .unwrap_or(""),
            "A courier crosses a broken city.",
            "with the field on the description rides the Discord hover slot: {on}"
        );

        let bare_raw = "Bare.Movie.2018.1080p.mkv - PotPlayer";
        seed_playing_file(bare_raw, &bare.to_string_lossy());
        let mut gate = Gate::new();
        let none = send(&mut gate, bare_raw, NOW + 500);
        assert_eq!(
            none["args"]["activity"]["state"].as_str().unwrap_or(""),
            "Sci-Fi \u{b7} 1h 52m",
            "a note-less movie still carries the genre and runtime pair: {none}"
        );
        assert!(
            none["args"]["activity"]["assets"]
                .get("large_text")
                .is_none(),
            "a note-less movie has no hover text: {none}"
        );

        presence::set_live_designer(presence::designer::DesignerSpec::default());
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&root);
    }

    struct ScriptedPlayer {
        id: player::window::Handle,
        state: std::cell::RefCell<ScriptedWindow>,
    }

    struct ScriptedWindow {
        present: bool,
        alive: bool,
        title: String,
        status: PlayStatus,
        path: String,
        ct: i64,
        total: i64,
    }

    impl ScriptedPlayer {
        fn new(title: &str) -> ScriptedPlayer {
            ScriptedPlayer {
                id: player::window::Handle::dangling(),
                state: std::cell::RefCell::new(ScriptedWindow {
                    present: false,
                    alive: false,
                    title: title.to_string(),
                    status: PlayStatus::RUNNING,
                    path: String::new(),
                    ct: 0,
                    total: 2_832_979,
                }),
            }
        }

        fn set(&self, f: impl FnOnce(&mut ScriptedWindow)) {
            f(&mut self.state.borrow_mut());
        }
    }

    impl PlayerProbe for ScriptedPlayer {
        type Handle = player::window::Handle;

        fn find_first(&self) -> Option<Self::Handle> {
            self.state.borrow().present.then_some(self.id)
        }

        fn alive(&self, _id: Self::Handle) -> bool {
            self.state.borrow().alive
        }

        fn title(&self, _id: Self::Handle) -> String {
            self.state.borrow().title.clone()
        }

        fn matches(&self, title: &str) -> bool {
            player::window::matches(title)
        }

        fn status(&self, _id: Self::Handle) -> PlayStatus {
            self.state.borrow().status
        }

        fn path(&self, _id: Self::Handle) -> String {
            self.state.borrow().path.clone()
        }

        fn current_time(&self, _id: Self::Handle) -> i64 {
            self.state.borrow().ct
        }

        fn total_time(&self, _id: Self::Handle) -> i64 {
            self.state.borrow().total
        }
    }

    struct PeerFrame {
        conn: usize,
        clear: bool,
        raw: Vec<u8>,
    }

    fn accept_ready(
        srv: &discord::FakeServer,
        dc: &discord::Client,
        want: i64,
    ) -> discord::FakeConn {
        let sc = srv.accept().expect("client connects to the fake pipe");
        let (op, _) = sc.read_frame().expect("handshake frame");
        assert_eq!(op, discord::OP_HANDSHAKE, "first frame is the handshake");
        sc.write_frame(
            discord::OP_FRAME,
            br#"{"cmd":"DISPATCH","evt":"READY","data":{"v":1}}"#,
        )
        .expect("write READY");
        let deadline = Instant::now() + Duration::from_secs(5);
        while dc.generation() < want {
            assert!(
                Instant::now() < deadline,
                "client never reached generation {want}"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        sc
    }

    fn spawn_frame_reader(
        sc: discord::FakeConn,
        conn: usize,
        ack_clears: bool,
        tx: mpsc::Sender<PeerFrame>,
    ) -> std::thread::JoinHandle<()> {
        std::thread::spawn(move || {
            loop {
                let Ok((op, payload)) = sc.read_frame() else {
                    return;
                };
                if op != discord::OP_FRAME {
                    continue;
                }
                let Ok(v) = serde_json::from_slice::<serde_json::Value>(&payload) else {
                    continue;
                };
                let clear = v["args"]["activity"].is_null();
                if (!clear || ack_clears)
                    && let Some(nonce) = v["nonce"].as_str()
                    && !nonce.is_empty()
                {
                    let reply = format!(r#"{{"cmd":"SET_ACTIVITY","nonce":"{nonce}"}}"#);
                    let _ = sc.write_frame(discord::OP_FRAME, reply.as_bytes());
                }
                if tx
                    .send(PeerFrame {
                        conn,
                        clear,
                        raw: payload,
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
    }

    fn poll_test_client(base: String) -> discord::Client {
        discord::Client::new(discord::Config {
            client_id: "123456789012345678".to_string(),
            pipe_base: base,
            retry_delay: Duration::from_millis(30),
            on_reply: Some(Box::new(|_: discord::Reply| {})),
            on_ack_timeout: Some(Box::new(|_: &str| {})),
            ..Default::default()
        })
    }

    fn drain_frames(rx: &mpsc::Receiver<PeerFrame>) -> Vec<PeerFrame> {
        std::thread::sleep(Duration::from_millis(150));
        let mut frames = Vec::new();
        while let Ok(f) = rx.try_recv() {
            frames.push(f);
        }
        frames
    }

    #[test]
    fn poll_window_gone_clears_once_per_generation() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        const NOW: i64 = 1_000_000_000_000;
        let query = seed_playing_file(RAW, r"Q:\Media\Dune.Part.Two.2024.1080p.BluRay.x264.mkv");
        assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");

        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, frx) = mpsc::channel::<PeerFrame>();
        let reader = spawn_frame_reader(sc, 1, true, ftx);

        let dir = unique_dir("poll-clear-once");
        let log_path = dir.join("poll-clear-once.log");
        let log = Logger::new(&log_path, 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new(RAW);
        let mut state = PollState::new();

        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.status = PlayStatus::RUNNING;
            w.ct = 1000;
        });
        for i in 0..3i64 {
            if i > 0 {
                now_clock.set(NOW + 250 * i);
                player.set(|w| w.ct = 1000 + 250 * i);
            }
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }

        player.set(|w| {
            w.alive = false;
            w.present = false;
        });
        for i in 0..6i64 {
            now_clock.set(NOW + 1000 + 250 * i);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }

        let frames = drain_frames(&frx);
        assert_eq!(
            frames.len(),
            2,
            "want exactly the card and one clear, got {} frames ({} clears)",
            frames.len(),
            frames.iter().filter(|f| f.clear).count()
        );
        assert!(!frames[0].clear, "frame 1 is the playing card");
        assert!(frames[1].clear, "frame 2 is the clear");
        assert_eq!(frames[1].conn, 1, "the clear goes out on the live session");
        let v: serde_json::Value = serde_json::from_slice(&frames[1].raw).expect("decode clear");
        assert_eq!(
            v["cmd"], "SET_ACTIVITY",
            "the clear is a SET_ACTIVITY command"
        );
        assert!(
            v["args"]["activity"].is_null(),
            "the clear carries a null activity: {v}"
        );

        let log_text = std::fs::read_to_string(&log_path).expect("read log");
        assert_eq!(
            log_text.matches("cleared (player window gone)").count(),
            1,
            "the window-gone clear must be logged exactly once:\n{log_text}"
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_clear_reasserted_after_deaf_pipe_reconnect() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        const NOW: i64 = 1_000_000_000_000;
        let query = seed_playing_file(RAW, r"Q:\Media\Dune.Part.Two.2024.1080p.BluRay.x264.mkv");
        assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");

        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, frx) = mpsc::channel::<PeerFrame>();
        let reader1 = spawn_frame_reader(sc, 1, false, ftx.clone());

        let dir = unique_dir("poll-deaf-pipe");
        let log_path = dir.join("poll-deaf-pipe.log");
        let log = Logger::new(&log_path, 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new(RAW);
        let mut state = PollState::new();

        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.status = PlayStatus::RUNNING;
            w.ct = 1000;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let card = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("the playing card");
        assert!(!card.clear && card.conn == 1, "frame 1 is the card");

        player.set(|w| {
            w.alive = false;
            w.present = false;
        });
        now_clock.set(NOW + 1000);
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let first_clear = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("the clear on generation 1");
        assert!(
            first_clear.clear && first_clear.conn == 1,
            "frame 2 is the clear on the first session"
        );

        for i in 1..=4i64 {
            now_clock.set(NOW + 1000 + 250 * i);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }
        let repeated = drain_frames(&frx);
        assert!(
            repeated.is_empty(),
            "the clear repeated on the same generation: {} frames",
            repeated.len()
        );

        let sc2 = accept_ready(&srv, &dc, 2);
        let reader2 = spawn_frame_reader(sc2, 2, true, ftx);

        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let reasserted = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("the clear re-asserted after the reconnect");
        assert!(
            reasserted.clear && reasserted.conn == 2,
            "the re-asserted clear must arrive on the new session"
        );

        for i in 1..=4i64 {
            now_clock.set(NOW + 4000 + 250 * i);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }
        let repeated2 = drain_frames(&frx);
        assert!(
            repeated2.is_empty(),
            "the re-asserted clear repeated: {} frames",
            repeated2.len()
        );

        let log_text = std::fs::read_to_string(&log_path).expect("read log");
        assert_eq!(
            log_text.matches("cleared (player window gone)").count(),
            1,
            "the window-gone clear must be logged once:\n{log_text}"
        );
        assert_eq!(
            log_text.matches("cleared (no PotPlayer)").count(),
            1,
            "the re-asserted no-player clear must be logged once:\n{log_text}"
        );

        let _ = dc.close();
        let _ = reader1.join();
        let _ = reader2.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn poll_sustained_stop_clears_and_flicker_does_not() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        const NOW: i64 = 1_000_000_000_000;

        {
            let query =
                seed_playing_file(RAW, r"Q:\Media\Dune.Part.Two.2024.1080p.BluRay.x264.mkv");
            assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");
            let srv = discord::FakeServer::new(0);
            let dc = poll_test_client(srv.base.clone());
            dc.start();
            let sc = accept_ready(&srv, &dc, 1);
            let (ftx, frx) = mpsc::channel::<PeerFrame>();
            let reader = spawn_frame_reader(sc, 1, true, ftx);
            let dir = unique_dir("poll-stop-grace");
            let log_path = dir.join("poll-stop-grace.log");
            let log = Logger::new(&log_path, 0, 1);
            let now_clock = std::cell::Cell::new(NOW);
            let clock = || now_clock.get();
            let sleep = |_: Duration| {};
            let player = ScriptedPlayer::new(RAW);
            let mut state = PollState::new();

            player.set(|w| {
                w.present = true;
                w.alive = true;
                w.status = PlayStatus::RUNNING;
                w.ct = 1000;
            });
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            now_clock.set(NOW + 250);
            player.set(|w| w.ct = 1250);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            player.set(|w| w.status = PlayStatus::STOPPED);
            now_clock.set(NOW + 500);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            now_clock.set(NOW + 750);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);

            for i in 4..=62i64 {
                now_clock.set(NOW + 250 * i);
                poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            }
            let before = drain_frames(&frx);
            assert!(
                before.iter().all(|f| !f.clear),
                "a clear fired inside the grace: {}",
                before.iter().filter(|f| f.clear).count()
            );

            now_clock.set(NOW + 15_750);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            let cleared = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("the sustained-stop clear");
            assert!(cleared.clear, "the grace elapsed, so the clear goes out");

            for i in 1..=3i64 {
                now_clock.set(NOW + 15_750 + 250 * i);
                poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            }
            let after = drain_frames(&frx);
            assert!(
                after.is_empty(),
                "the sustained-stop clear repeated: {} frames",
                after.len()
            );

            let log_text = std::fs::read_to_string(&log_path).expect("read log");
            assert!(
                log_text.contains("action=STOP"),
                "the script never reached a stop decision:\n{log_text}"
            );
            assert_eq!(
                log_text.matches("cleared (stopped player)").count(),
                1,
                "the sustained-stop clear must be logged once:\n{log_text}"
            );

            let _ = dc.close();
            let _ = reader.join();
            let _ = std::fs::remove_dir_all(&dir);
        }

        {
            let query =
                seed_playing_file(RAW, r"Q:\Media\Dune.Part.Two.2024.1080p.BluRay.x264.mkv");
            assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");
            let srv = discord::FakeServer::new(0);
            let dc = poll_test_client(srv.base.clone());
            dc.start();
            let sc = accept_ready(&srv, &dc, 1);
            let (ftx, frx) = mpsc::channel::<PeerFrame>();
            let reader = spawn_frame_reader(sc, 1, true, ftx);
            let dir = unique_dir("poll-flicker");
            let log_path = dir.join("poll-flicker.log");
            let log = Logger::new(&log_path, 0, 1);
            let now_clock = std::cell::Cell::new(NOW);
            let clock = || now_clock.get();
            let sleep = |_: Duration| {};
            let player = ScriptedPlayer::new(RAW);
            let mut state = PollState::new();

            player.set(|w| {
                w.present = true;
                w.alive = true;
                w.status = PlayStatus::RUNNING;
                w.ct = 1000;
            });
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            let card = frx
                .recv_timeout(Duration::from_secs(2))
                .expect("the running card");
            assert!(!card.clear, "frame 1 is the running card");

            for i in 1..=80i64 {
                now_clock.set(NOW + 250 * i);
                let phase = (i - 1) % 8;
                if phase == 1 {
                    player.set(|w| {
                        w.status = PlayStatus::PAUSED;
                        w.ct = 1000 + 250 * i;
                    });
                } else if phase >= 3 {
                    let frozen = 1000 + 250 * (i - phase + 2);
                    player.set(|w| {
                        w.status = PlayStatus::STOPPED;
                        w.ct = frozen;
                    });
                } else {
                    player.set(|w| {
                        w.status = PlayStatus::RUNNING;
                        w.ct = 1000 + 250 * i;
                    });
                }
                poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
            }

            let frames = drain_frames(&frx);
            assert!(
                frames.iter().all(|f| !f.clear),
                "the flickering window cleared {} times",
                frames.iter().filter(|f| f.clear).count()
            );
            let log_text = std::fs::read_to_string(&log_path).expect("read log");
            assert!(
                log_text.contains("action=STOP"),
                "the flicker script never reached a stop decision:\n{log_text}"
            );
            assert_eq!(
                log_text.matches("cleared (stopped player)").count(),
                0,
                "a clear fired across the flicker:\n{log_text}"
            );

            let _ = dc.close();
            let _ = reader.join();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn series_latch_without_pin_resolves_show_and_code() {
        let latch = overrides::Override {
            scope: overrides::Scope::Series,
            key: "show".to_string(),
            title: "Latch Show".to_string(),
            year: 2011,
            provider: "tvmaze".to_string(),
            provider_id: "7".to_string(),
            poster: "https://example.com/latch-series.jpg".to_string(),
            media: None,
            episodes: Vec::new(),
            created_at_ms: 1_700_000_000_000,
        };
        let query = metadata::Query {
            kind: metadata::Kind::SERIES,
            title: "Latch Show".to_string(),
            season: 1,
            episode: 2,
            ..metadata::Query::default()
        };
        let res = resolved_from_latch(&latch, &query);
        assert_eq!(res.series, "Latch Show", "show title");
        assert_eq!(
            res.artwork, "https://example.com/latch-series.jpg",
            "poster"
        );
        assert!(!res.is_movie, "a series latch is never a movie");
        assert_eq!((res.season, res.number), (1, 2), "code from the query");
        assert!(res.episode_name.is_empty(), "no pin means no episode title");
        let absolute = metadata::Query {
            kind: metadata::Kind::SERIES,
            title: "Latch Show".to_string(),
            episode: 7,
            absolute: true,
            ..metadata::Query::default()
        };
        let res = resolved_from_latch(&latch, &absolute);
        assert!(!res.is_movie, "absolute series latch is never a movie");
        assert_eq!(res.absolute, 7, "absolute from the query");
        assert_eq!((res.season, res.number), (0, 0), "no fabricated season");
        let card = presence::compose_card(
            "Latch.Show.07.1080p.mkv - PotPlayer",
            None,
            &res,
            res.is_movie,
            &presence::cardspec::default_card_spec(),
        );
        assert_eq!(card.name, "Latch Show", "provisional header");
        assert_eq!(card.details, "", "provisional details blank");
        assert_eq!(card.state, "E07", "provisional state carries the code");
    }

    #[test]
    fn latch_movie_owner_poster_wins_over_snapshot() {
        let latch = overrides::Override {
            scope: overrides::Scope::Movie,
            key: "movie".to_string(),
            title: "Latch Movie".to_string(),
            year: 2019,
            provider: "cinemeta".to_string(),
            provider_id: "tt1".to_string(),
            poster: "https://example.com/latch-movie.jpg".to_string(),
            media: Some(metadata::Media {
                source: "cinemeta".to_string(),
                source_id: "tt1".to_string(),
                kind: metadata::Kind::MOVIE,
                title: "Latch Movie".to_string(),
                year: 2019,
                artwork: "https://example.com/latch-media.jpg".to_string(),
                synopsis: "The media snapshot's synopsis.".to_string(),
                genres: "Action".to_string(),
                length: "1h 40m".to_string(),
                ..metadata::Media::default()
            }),
            episodes: Vec::new(),
            created_at_ms: 1_700_000_000_001,
        };
        let query = metadata::Query {
            kind: metadata::Kind::MOVIE,
            title: "Latch Movie".to_string(),
            year: 2019,
            ..metadata::Query::default()
        };
        let res = resolved_from_latch(&latch, &query);
        assert!(res.is_movie, "a movie latch stays a movie");
        assert_eq!(res.series, "Latch Movie", "the snapshot title");
        assert_eq!(
            res.artwork, "https://example.com/latch-movie.jpg",
            "the owner's poster wins over the snapshot"
        );
        assert!(
            res.synopsis_is_work,
            "a snapshot synopsis is work-level and rides the tooltip"
        );
        let mut bare = latch.clone();
        bare.poster.clear();
        let res = resolved_from_latch(&bare, &query);
        assert_eq!(
            res.artwork, "https://example.com/latch-media.jpg",
            "the snapshot is the fallback with no latch poster"
        );
    }

    #[test]
    fn latch_series_pin_synopsis_is_episode_level() {
        let latch = overrides::Override {
            scope: overrides::Scope::Series,
            key: "show".to_string(),
            title: "Latch Show".to_string(),
            year: 2011,
            provider: "tvmaze".to_string(),
            provider_id: "7".to_string(),
            poster: "https://example.com/latch-series.jpg".to_string(),
            media: None,
            episodes: vec![metadata::overrides::EpisodePin {
                season: 2,
                number: 5,
                absolute: 0,
                title: "The Pin Episode".to_string(),
                synopsis: "A synopsis from the pin.".to_string(),
            }],
            created_at_ms: 1_700_000_000_000,
        };
        let query = metadata::Query {
            kind: metadata::Kind::SERIES,
            title: "Latch Show".to_string(),
            season: 2,
            episode: 5,
            ..metadata::Query::default()
        };
        let res = resolved_from_latch(&latch, &query);
        assert!(!res.is_movie, "a series latch is never a movie");
        assert_eq!(res.episode_name, "The Pin Episode", "the pin title");
        assert_eq!(res.synopsis, "A synopsis from the pin.", "the pin note");
        assert!(
            !res.synopsis_is_work,
            "a pin synopsis is episode-level and never rides"
        );
    }

    #[test]
    fn explicit_series_latch_beats_movie_classified_file() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let root = unique_dir("latch-beats-movie");
        let show_dir = root.join("Latch Show");
        std::fs::create_dir_all(&show_dir).expect("media dirs");
        let file = show_dir.join("Latch.Movie.2019.1080p.mkv");
        std::fs::write(&file, "x").expect("media file");

        let store_path = root.join("overrides.json");
        let mut store = metadata::overrides::Store::empty_at(store_path.clone());
        store
            .put(overrides::Override {
                scope: overrides::Scope::Series,
                key: show_dir.to_string_lossy().into_owned(),
                title: "Latch Show".to_string(),
                year: 2011,
                provider: "tvmaze".to_string(),
                provider_id: "7".to_string(),
                poster: String::new(),
                media: None,
                episodes: Vec::new(),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("latch the show folder");
        let _fixture = OverridesFixture::install(store_path);

        let query = metadata::Query {
            kind: metadata::Kind::MOVIE,
            title: "Latch Movie".to_string(),
            year: 2019,
            ..metadata::Query::default()
        };
        let latched = latch_resolved(&file.to_string_lossy(), &query)
            .expect("the series latch wins over the movie hint");
        assert!(
            !latched.is_movie,
            "is_movie follows the latch, not the filename"
        );
        assert_eq!(latched.series, "Latch Show", "the latch's series name");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn latch_store_refresh_is_throttled_to_path_reread_cadence() {
        let root = unique_dir("latch-throttle");
        let store_path = root.join("overrides.json");
        let mut latch = LatchStore::new(store_path.clone());
        let t0 = Instant::now();
        latch.refresh_at(t0);
        assert!(
            latch.store.entries().is_empty(),
            "absent store starts empty"
        );

        let mut store = metadata::overrides::Store::empty_at(store_path.clone());
        store
            .put(overrides::Override {
                scope: overrides::Scope::Movie,
                key: r"D:\films\x.mkv".to_string(),
                title: "X".to_string(),
                year: 2000,
                provider: "cinemeta".to_string(),
                provider_id: "tt1".to_string(),
                poster: String::new(),
                media: None,
                episodes: Vec::new(),
                created_at_ms: 1_700_000_000_000,
            })
            .expect("seed one latch");

        latch.refresh_at(t0 + Duration::from_millis(100));
        assert!(
            latch.store.entries().is_empty(),
            "within the cadence the cached store is kept"
        );
        latch.refresh_at(t0 + Duration::from_millis(PATH_REREAD_MS as u64));
        assert_eq!(
            latch.store.entries().len(),
            1,
            "due refresh reloads the store"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn t5c_idle_title_predicate() {
        for raw in [
            "",
            "   ",
            "\t\n ",
            "PotPlayer",
            "PotFlix",
            " - PotPlayer",
            "PotPlayer - PotPlayer",
            "PotFlix - PotPlayer",
            "  PotPlayer  ",
        ] {
            assert!(
                is_no_media_title(raw),
                "idle title {raw:?} must gate, got live"
            );
        }
        for raw in [
            "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer",
            "Show.S01E02.Pilot.1080p.mkv - PotPlayer",
            "Some Movie - PotPlayer",
        ] {
            assert!(
                !is_no_media_title(raw),
                "real media {raw:?} must not gate, got idle"
            );
        }
    }

    #[test]
    fn discord_off_clears_once_until_reenabled() {
        assert!(discord_off_clear_due(false, false));
        assert!(!discord_off_clear_due(false, true));
        assert!(!discord_off_clear_due(true, false));
        assert!(!discord_off_clear_due(true, true));
    }

    #[test]
    fn t5c_push_idle_title_sends_no_card() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        for raw in ["PotPlayer", "PotFlix", "", "   "] {
            let (dc, frx, reader, dir) = live_pipe_harness("t5c-idle-push");
            let log = Logger::new(dir.join("t5c-idle-push.log"), 0, 1);
            let mut gate = Gate::new();
            let previews = std::cell::Cell::new(0);
            let mut record = |_: config::CardKind,
                              _: String,
                              _: Option<presence::Action>,
                              _: presence::Resolved| {
                previews.set(previews.get() + 1);
            };
            let act = presence::Action {
                running: true,
                has_start: true,
                start: 1_000_000_000_000 - 1000,
                ct: 1000,
                ..presence::Action::default()
            };
            push_activity(
                &log,
                &dc,
                &mut gate,
                config::CardSpecs::default(),
                &mut record,
                raw,
                Some(&act),
                1000,
                2_832_979,
                1_000_000_000_000,
                true,
                false,
            );
            std::thread::sleep(Duration::from_millis(150));
            let mut frames = Vec::new();
            while let Ok(payload) = frx.try_recv() {
                frames.push(payload);
            }
            for payload in &frames {
                let v: serde_json::Value = serde_json::from_slice(payload).expect("decode frame");
                assert_eq!(v["cmd"], "SET_ACTIVITY", "raw {raw:?}: {v}");
                let activity = &v["args"]["activity"];
                if activity.is_null() {
                    continue;
                }
                let details = activity["details"].as_str().unwrap_or("");
                let state = activity.get("state").and_then(|s| s.as_str()).unwrap_or("");
                let name = activity["name"].as_str().unwrap_or("");
                let text = format!("{name} {details} {state} {v}");
                assert!(
                    !text.contains("Browsing")
                        && !text.contains("Idle")
                        && !text.contains("PotPlayer")
                        && !text.contains("PotFlix"),
                    "raw {raw:?}: idle payload reached the wire: {v}"
                );
                panic!("raw {raw:?}: idle title sent a card, want no card (clear only): {v}");
            }
            assert_eq!(
                previews.get(),
                0,
                "raw {raw:?}: idle push recorded a preview"
            );
            let _ = dc.close();
            let _ = reader.join();
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn t5c_push_real_media_still_sends() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let (dc, frx, reader, dir) = live_pipe_harness("t5c-real-push");
        let log = Logger::new(dir.join("t5c-real-push.log"), 0, 1);
        let mut gate = Gate::new();
        let previews = std::cell::Cell::new(0);
        let mut record =
            |_: config::CardKind, _: String, _: Option<presence::Action>, _: presence::Resolved| {
                previews.set(previews.get() + 1);
            };
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        let act = presence::Action {
            running: true,
            has_start: true,
            start: 1_000_000_000_000 - 1000,
            ct: 1000,
            ..presence::Action::default()
        };
        push_activity(
            &log,
            &dc,
            &mut gate,
            config::CardSpecs::default(),
            &mut record,
            RAW,
            Some(&act),
            1000,
            2_832_979,
            1_000_000_000_000,
            true,
            false,
        );
        let frame = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("real media must send a card");
        let v: serde_json::Value = serde_json::from_slice(&frame).expect("decode frame");
        assert!(
            !v["args"]["activity"].is_null(),
            "real media must send a card, got a clear: {v}"
        );
        assert_eq!(previews.get(), 1, "real media must record the preview");
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t5c_poll_idle_title_clears_no_card() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const NOW: i64 = 1_000_000_000_000;
        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, frx) = mpsc::channel::<PeerFrame>();
        let reader = spawn_frame_reader(sc, 1, true, ftx);
        let dir = unique_dir("t5c-poll-idle");
        let log = Logger::new(dir.join("t5c-poll-idle.log"), 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new("PotPlayer");
        let mut state = PollState::new();
        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.title = "PotPlayer".to_string();
            w.status = PlayStatus::RUNNING;
            w.ct = 1000;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let frames = drain_frames(&frx);
        assert!(
            !frames.is_empty(),
            "idle window must clear (no frames at all)"
        );
        for f in &frames {
            let v: serde_json::Value = serde_json::from_slice(&f.raw).expect("decode frame");
            if v["args"]["activity"].is_null() {
                continue;
            }
            let text = String::from_utf8_lossy(&f.raw).into_owned();
            assert!(
                !text.contains("Browsing") && !text.contains("Idle"),
                "idle window sent a card: {text}"
            );
            panic!("idle window sent a card, want clear only: {text}");
        }
        assert!(
            frames.iter().any(|f| f.clear),
            "idle window must emit the null clear, got {} card frame(s)",
            frames.len()
        );
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t5c_poll_window_with_no_file_clears() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        const NOW: i64 = 1_000_000_000_000;
        let query = seed_playing_file(RAW, "");
        assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");
        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, frx) = mpsc::channel::<PeerFrame>();
        let reader = spawn_frame_reader(sc, 1, true, ftx);
        let dir = unique_dir("t5c-poll-nofile");
        let log = Logger::new(dir.join("t5c-poll-nofile.log"), 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new(RAW);
        let mut state = PollState::new();
        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.status = PlayStatus::STOPPED;
            w.ct = 1250;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let frames = drain_frames(&frx);
        assert!(
            !frames.is_empty(),
            "window with no file must clear (no frames at all)"
        );
        for f in &frames {
            assert!(
                f.clear,
                "window with no file must send only the clear, got card: {}",
                String::from_utf8_lossy(&f.raw)
            );
        }
        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn t5e_idle_media_idle_clears_twice_on_one_generation() {
        let _live_serial = LIVE_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        config::set_live_card_specs(config::CardSpecs::default());
        const RAW: &str = "Dune.Part.Two.2024.1080p.BluRay.x264.mkv - PotPlayer";
        const NOW: i64 = 1_000_000_000_000;
        let query = seed_playing_file(RAW, r"Q:\Media\Dune.Part.Two.2024.1080p.BluRay.x264.mkv");
        assert_eq!(query.kind, metadata::Kind::MOVIE, "movie fixture kind");

        let srv = discord::FakeServer::new(0);
        let dc = poll_test_client(srv.base.clone());
        dc.start();
        let sc = accept_ready(&srv, &dc, 1);
        let (ftx, frx) = mpsc::channel::<PeerFrame>();
        let reader = spawn_frame_reader(sc, 1, true, ftx);
        let dir = unique_dir("t5e-rearm");
        let log = Logger::new(dir.join("t5e-rearm.log"), 0, 1);
        let now_clock = std::cell::Cell::new(NOW);
        let clock = || now_clock.get();
        let sleep = |_: Duration| {};
        let player = ScriptedPlayer::new("PotPlayer");
        let mut state = PollState::new();

        player.set(|w| {
            w.present = true;
            w.alive = true;
            w.title = "PotPlayer".to_string();
            w.status = PlayStatus::RUNNING;
            w.ct = 1000;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let first = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("phase 1: the first idle must clear");
        assert!(
            first.clear && first.conn == 1,
            "phase 1: want the null clear"
        );
        for i in 1..=2i64 {
            now_clock.set(NOW + 250 * i);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }
        let silent = drain_frames(&frx);
        assert!(
            silent.is_empty(),
            "phase 1: idle must clear once per generation, got {} extra frame(s)",
            silent.len()
        );

        now_clock.set(NOW + 1000);
        player.set(|w| {
            w.title = RAW.to_string();
            w.status = PlayStatus::RUNNING;
            w.ct = 2000;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let card = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("phase 2: real media must send a card");
        assert!(
            !card.clear,
            "phase 2: real media must send a card, got a clear"
        );
        let v: serde_json::Value =
            serde_json::from_slice(&card.raw).expect("decode the media card");
        assert!(
            !v["args"]["activity"].is_null(),
            "phase 2: the card must be present: {v}"
        );
        let text = String::from_utf8_lossy(&card.raw).into_owned();
        assert!(
            !text.contains("Browsing") && !text.contains("Idle"),
            "phase 2: media card carries idle lines: {text}"
        );

        now_clock.set(NOW + 1250);
        player.set(|w| {
            w.title = "PotPlayer".to_string();
            w.status = PlayStatus::RUNNING;
            w.ct = 2250;
        });
        poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        let second = frx
            .recv_timeout(Duration::from_secs(2))
            .expect("phase 3: idle after media must clear again");
        assert!(
            second.clear && second.conn == 1,
            "phase 3: want the second null clear on the same generation"
        );
        for i in 1..=2i64 {
            now_clock.set(NOW + 1250 + 250 * i);
            poll_steps(&log, &dc, &player, &clock, &mut state, &sleep, 1);
        }
        let tail = drain_frames(&frx);
        assert!(
            tail.is_empty(),
            "phase 3: the second clear must fire once, got {} extra frame(s)",
            tail.len()
        );

        let _ = dc.close();
        let _ = reader.join();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_instance_probe_distinguishes_live_from_foreign() {
        let live =
            app_support::instance::acquire_instance_lock_on(0).expect("ephemeral live holder");
        let live_port = live.local_addr().expect("live port").port();
        assert_ne!(
            live_port,
            app_support::instance::LOCK_PORT,
            "a test must never stage the live lock port"
        );
        spawn_instance_responder(&live);
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(
            probe_instance_port(live_port),
            InstanceProbe::Live,
            "live responder must probe Live"
        );

        let foreign =
            app_support::instance::acquire_instance_lock_on(0).expect("ephemeral foreign holder");
        let foreign_port = foreign.local_addr().expect("foreign port").port();
        assert_ne!(
            foreign_port,
            app_support::instance::LOCK_PORT,
            "a test must never stage the live lock port"
        );
        assert_ne!(foreign_port, live_port, "staged ports collided");
        assert_eq!(
            probe_instance_port(foreign_port),
            InstanceProbe::Foreign,
            "silent holder must probe Foreign"
        );
    }

    #[test]
    fn lock_failure_exit_codes_are_0_for_live_1_for_foreign() {
        assert_eq!(
            lock_failure_exit_code(InstanceProbe::Live),
            app_support::instance::ALREADY_RUNNING_EXIT_CODE
        );
        assert_eq!(app_support::instance::ALREADY_RUNNING_EXIT_CODE, 0);
        assert_eq!(
            lock_failure_exit_code(InstanceProbe::Foreign),
            FOREIGN_LOCK_EXIT_CODE
        );
        assert_ne!(FOREIGN_LOCK_EXIT_CODE, 0);
    }

    #[test]
    fn probe_unreachable_port_is_foreign() {
        let stage = app_support::instance::acquire_instance_lock_on(0).expect("stage free port");
        let port = stage.local_addr().expect("port").port();
        assert_ne!(
            port,
            app_support::instance::LOCK_PORT,
            "a test must never stage the live lock port"
        );
        drop(stage);
        let probe = probe_instance_port(port);
        assert_eq!(
            probe,
            InstanceProbe::Foreign,
            "free port {port} must probe Foreign"
        );
    }
}
