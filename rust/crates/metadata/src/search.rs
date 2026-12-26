use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use metadata_core::match_::normalize_title;
use metadata_core::types::{Episode, Kind, Media, Query};
use metadata_http::cancel::Cancel;
use serde::{Deserialize, Serialize};

use crate::Error;
use crate::overrides::{EpisodePin, Override, Scope, now_ms};
use crate::resolver::{Source, make_search_sources};

pub const SEARCH_LIMIT: usize = 24;

pub const REGULAR_LEGS: &[&str] = &["cinemeta", "tvmaze", "imdb"];

/// Movie-only legs. JustWatch is the one with a real popularity order, so it
/// answers for a release the other catalogs miss.
pub const MOVIE_LEGS: &[&str] = &["cinemeta", "justwatch", "imdb"];
pub const ANIME_LEGS: &[&str] = &["anilist", "tenrai", "kitsu", "bangumi", "animeschedule"];

/// How long a provider that answered with a hard refusal (403 / 401 / 410 /
/// 451 — the shapes IMDb returns when it blocks a client) is skipped. Retrying
/// it on every keystroke burns latency and quota for an answer that will not
/// change, so a refused leg goes quiet for a while instead.
const PROVIDER_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(30 * 60);

fn provider_cooldowns() -> &'static std::sync::Mutex<HashMap<String, std::time::Instant>> {
    static COOLDOWNS: std::sync::OnceLock<std::sync::Mutex<HashMap<String, std::time::Instant>>> =
        std::sync::OnceLock::new();
    COOLDOWNS.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn provider_is_cooling(provider: &str) -> bool {
    let mut map = provider_cooldowns()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    match map.get(provider) {
        Some(&until) if std::time::Instant::now() < until => true,
        Some(_) => {
            map.remove(provider);
            false
        }
        None => false,
    }
}

/// A hard refusal is a permanent-looking rejection of this client, not a
/// transient outage: 401, 403, 410 and 451. Everything else (timeouts, 429,
/// 5xx) stays retryable.
fn is_hard_refusal(err: &Error) -> bool {
    let message = err.message();
    [" 401 ", " 403 ", " 410 ", " 451 "]
        .iter()
        .any(|code| message.contains(code))
}

fn cool_provider(provider: &str) {
    provider_cooldowns()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(
            provider.to_string(),
            std::time::Instant::now() + PROVIDER_COOLDOWN,
        );
}

fn legs_for(want: Kind) -> &'static [&'static str] {
    if want == Kind::MOVIE {
        &[
            "cinemeta",
            "justwatch",
            "imdb",
            "anilist",
            "tenrai",
            "kitsu",
            "bangumi",
            "animeschedule",
        ]
    } else {
        &[
            "tvmaze",
            "anilist",
            "tenrai",
            "kitsu",
            "bangumi",
            "animeschedule",
            "cinemeta",
            "imdb",
        ]
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub kind: Kind,
    pub title: String,
    pub year: i32,
    pub provider: String,
    pub provider_id: String,
    pub poster: String,
    pub synopsis: String,
    pub genres: String,
    pub length: String,
    pub episode_count: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchOutcome {
    pub rows: Vec<Candidate>,
    pub failed: Vec<String>,
}

pub fn search(cancel: &Cancel, name: &str, year: i32, want: Kind) -> Vec<Candidate> {
    search_stream(cancel, name, year, want, &|_| {}).rows
}

pub fn search_stream(
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
) -> SearchOutcome {
    search_stream_with(&make_search_sources(), cancel, name, year, want, sink)
}

pub fn search_stream_only(
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    providers: &[String],
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
) -> SearchOutcome {
    search_stream_only_with(
        &make_search_sources(),
        cancel,
        name,
        year,
        want,
        providers,
        sink,
    )
}

pub fn search_stream_with_log(
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
    log: &(dyn Fn(&str) + Send + Sync),
) -> SearchOutcome {
    search_core(
        &make_search_sources(),
        cancel,
        name,
        year,
        want,
        None,
        sink,
        Some(log),
    )
}

pub fn search_stream_only_with_log(
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    providers: &[String],
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
    log: &(dyn Fn(&str) + Send + Sync),
) -> SearchOutcome {
    search_core(
        &make_search_sources(),
        cancel,
        name,
        year,
        want,
        Some(providers),
        sink,
        Some(log),
    )
}

#[cfg(test)]
pub(crate) fn search_with(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
) -> Vec<Candidate> {
    search_stream_with(sources, cancel, name, year, want, &|_| {}).rows
}

pub(crate) fn search_stream_with(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
) -> SearchOutcome {
    search_core(sources, cancel, name, year, want, None, sink, None)
}

pub(crate) fn search_stream_only_with(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    providers: &[String],
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
) -> SearchOutcome {
    search_core(
        sources,
        cancel,
        name,
        year,
        want,
        Some(providers),
        sink,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
#[cfg(test)]
pub(crate) fn search_stream_only_with_logged(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    providers: &[String],
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
    log: &(dyn Fn(&str) + Send + Sync),
) -> SearchOutcome {
    search_core(
        sources,
        cancel,
        name,
        year,
        want,
        Some(providers),
        sink,
        Some(log),
    )
}

#[allow(clippy::too_many_arguments)]
fn search_core(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
    only: Option<&[String]>,
    sink: &(dyn Fn(Vec<Candidate>) + Send + Sync),
    log: Option<&(dyn Fn(&str) + Send + Sync)>,
) -> SearchOutcome {
    let name = name.trim();
    if name.is_empty() {
        return SearchOutcome::default();
    }
    let only: Option<HashSet<String>> = only.map(|names| {
        names
            .iter()
            .map(|name| name.trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect()
    });
    let mut legs: Vec<(usize, Arc<dyn Source>)> = Vec::new();
    for leg in legs_for(want) {
        if let Some(only) = &only
            && !only.contains(*leg)
        {
            continue;
        }
        for source in sources.iter().filter(|source| source.name() == *leg) {
            if provider_is_cooling(source.name()) {
                if let Some(log) = log {
                    log(&format!(
                        "search: leg {} skipped (cooling down after a refusal)",
                        source.name()
                    ));
                }
                continue;
            }
            legs.push((legs.len(), Arc::clone(source)));
        }
    }
    if legs.is_empty() || cancel.err().is_some() {
        return SearchOutcome::default();
    }
    let per_leg: Vec<(usize, Vec<Candidate>, Option<String>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = legs
            .into_iter()
            .map(|(order, source)| {
                scope.spawn(move || {
                    let provider = source.name().to_string();
                    let started = std::time::Instant::now();
                    let outcome = leg_candidates(source.as_ref(), cancel, name, year, want);
                    let elapsed_ms = started.elapsed().as_millis();
                    let Ok(candidates) = outcome else {
                        if let Some(err) = outcome.err()
                            && is_hard_refusal(&err)
                        {
                            cool_provider(&provider);
                        }
                        if let Some(log) = log {
                            log(&format!(
                                "search: leg {provider} fail 0 rows {elapsed_ms}ms"
                            ));
                        }
                        return (order, Vec::new(), Some(provider));
                    };
                    let mut seen: HashSet<(String, String)> = HashSet::new();
                    let mut rows: Vec<Candidate> = Vec::new();
                    for candidate in candidates {
                        if !year_admits(candidate.year, year) {
                            continue;
                        }
                        if seen.insert((candidate.provider.clone(), candidate.provider_id.clone()))
                        {
                            rows.push(candidate);
                        }
                    }
                    if !rows.is_empty() {
                        sink(rows.clone());
                    }
                    if let Some(log) = log {
                        let n = rows.len();
                        log(&format!(
                            "search: leg {provider} ok {n} rows {elapsed_ms}ms"
                        ));
                    }
                    (order, rows, None)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap_or_default())
            .collect()
    });
    let mut hits: Vec<(usize, usize, Candidate)> = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut failed: Vec<String> = Vec::new();
    for (order, rows, fail) in per_leg {
        if let Some(provider) = fail
            && !failed.contains(&provider)
        {
            failed.push(provider);
        }
        for (position, candidate) in rows.into_iter().enumerate() {
            if seen.insert((candidate.provider.clone(), candidate.provider_id.clone())) {
                hits.push((order, position, candidate));
            }
        }
    }
    let mut rows = merge_same_work(rank_hits(hits, name, year, want));
    rows.truncate(SEARCH_LIMIT);
    SearchOutcome { rows, failed }
}

fn leg_candidates(
    source: &dyn Source,
    cancel: &Cancel,
    name: &str,
    year: i32,
    want: Kind,
) -> Result<Vec<Candidate>, Error> {
    let q = Query {
        kind: want,
        title: name.to_string(),
        year,
        season: 0,
        episode: 0,
        absolute: false,
        playback_minutes: 0,
    };
    let rows = source.find_all(cancel, &q)?;
    Ok(rows
        .into_iter()
        .filter(|media| !media.title.trim().is_empty())
        .map(|media| Candidate {
            kind: media.kind,
            title: media.title.trim().to_string(),
            year: media.year,
            provider: source.name().to_string(),
            provider_id: media.source_id.trim().to_string(),
            poster: media.artwork,
            synopsis: media.synopsis,
            genres: media.genres,
            length: media.length,
            episode_count: media
                .episodes
                .len()
                .max(media.episode_count.max(0) as usize),
        })
        .collect())
}

fn year_admits(candidate_year: i32, year: i32) -> bool {
    year <= 0 || candidate_year == year
}

fn rank_hits(
    hits: Vec<(usize, usize, Candidate)>,
    name: &str,
    year: i32,
    want: Kind,
) -> Vec<Candidate> {
    let mut keyed: Vec<(Closeness, usize, usize, Candidate)> = hits
        .into_iter()
        .map(|(order, position, cand)| {
            (
                closeness(name, year, Some(want), &cand),
                order,
                position,
                cand,
            )
        })
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(&b.2)));
    keyed.into_iter().map(|(_, _, _, cand)| cand).collect()
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Closeness {
    exact_year_miss: u8,
    similarity: std::cmp::Reverse<i64>,
    year_rank: u8,
    extent_miss: u8,
    shape_miss: u8,
    provider: usize,
}

#[derive(Clone, Copy, Default)]
pub struct LocalRankEvidence<'a> {
    pub show: &'a str,
    pub sibling_prefix: &'a str,
    pub local_count: usize,
    pub season_extent: i32,
}

pub const PROVIDER_ORDER: &[&str] = &[
    "tvmaze",
    "anilist",
    "tenrai",
    "kitsu",
    "bangumi",
    "animeschedule",
    "justwatch",
    "cinemeta",
    "imdb",
];

fn provider_rank(provider: &str) -> usize {
    let provider = provider.trim().to_ascii_lowercase();
    PROVIDER_ORDER
        .iter()
        .position(|known| *known == provider)
        .unwrap_or(PROVIDER_ORDER.len())
}

/// With a query year, an exact normalized title in that exact year is its
/// own tier above every exact-title row in a wrong or unknown year, so a
/// 2026 "Obsession" can never lose to an older namesake on similarity or
/// provider order alone.
fn exact_year_miss(query: &str, year: i32, cand: &Candidate) -> u8 {
    u8::from(
        !(year > 0 && cand.year == year && normalize_title(query) == normalize_title(&cand.title)),
    )
}

fn closeness(query: &str, year: i32, prefer: Option<Kind>, cand: &Candidate) -> Closeness {
    let similarity = metadata_core::match_::title_similarity(query, &cand.title);
    let year_rank = if year <= 0 || cand.year == year {
        0
    } else if cand.year <= 0 {
        1
    } else {
        2
    };
    let shape_miss = u8::from(prefer.is_some_and(|kind| cand.kind != kind));
    Closeness {
        exact_year_miss: exact_year_miss(query, year, cand),
        similarity: std::cmp::Reverse((similarity.clamp(0.0, 1.0) * 1_000_000.0).round() as i64),
        year_rank,
        extent_miss: 0,
        shape_miss,
        provider: provider_rank(&cand.provider),
    }
}

fn branch_after_query(query: &str, title: &str) -> Option<String> {
    let query = normalize_title(query);
    let query_tokens: Vec<&str> = query.split_whitespace().collect();
    if query_tokens.is_empty() {
        return None;
    }
    let title = normalize_title(title);
    let title_tokens: Vec<&str> = title.split_whitespace().collect();
    if title_tokens.len() <= query_tokens.len()
        || title_tokens[..query_tokens.len()] != query_tokens
    {
        return None;
    }
    let end = (query_tokens.len() + 3).min(title_tokens.len());
    Some(title_tokens[query_tokens.len()..end].join(" "))
}

fn prefix_clusters(query: &str, rows: &[Candidate]) -> HashMap<String, u32> {
    let mut clusters: HashMap<String, u32> = HashMap::new();
    for row in rows {
        if let Some(branch) = branch_after_query(query, &row.title) {
            *clusters.entry(branch).or_insert(0) += 1;
        }
    }
    clusters
}

fn closeness_evidenced(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    local: Option<LocalRankEvidence<'_>>,
    clusters: &HashMap<String, u32>,
    top_typed: f64,
    cand: &Candidate,
) -> Closeness {
    let typed = metadata_core::match_::title_similarity(query, &cand.title);
    let mut similarity = typed;
    let mut extent_miss = 0;
    if let Some(local) = local {
        let near = typed + 0.10 + 1e-9 >= top_typed;
        if near {
            let alt = [
                metadata_core::match_::title_similarity(local.show, &cand.title),
                metadata_core::match_::title_similarity(local.sibling_prefix, &cand.title),
            ]
            .into_iter()
            .fold(0.0_f64, f64::max);
            let gain = (alt - typed).max(0.0);
            let mut bonus = (0.05 * gain / (1.0 - typed).max(0.01)).min(0.05);
            let largest = clusters.values().copied().max().unwrap_or(1);
            if let Some(branch) = branch_after_query(query, &cand.title) {
                let group = clusters.get(&branch).copied().unwrap_or(1);
                if group >= 2 {
                    let scaled = 0.05 * f64::from(group - 1) / f64::from(largest - 1).max(1.0);
                    bonus = bonus.max(scaled.min(0.05));
                } else if largest >= 3 {
                    similarity -= 0.10;
                }
            }
            if cand.kind != Kind::SERIES {
                similarity -= 0.10;
            }
            similarity += bonus;

            let expected = if local.season_extent > 1 {
                local
                    .local_count
                    .max((local.season_extent as usize).saturating_mul(6))
            } else {
                local.local_count
            };
            if expected > 0 && cand.kind == Kind::SERIES {
                if cand.episode_count == 0 {
                    extent_miss = 1;
                } else if cand.episode_count < (expected * 2 / 3).max(1) {
                    extent_miss = 2;
                    similarity -= 0.12;
                }
            }
        }
    }
    let year_rank = if year <= 0 || cand.year == year {
        0
    } else if cand.year <= 0 {
        1
    } else {
        2
    };
    let shape_miss = u8::from(prefer.is_some_and(|kind| cand.kind != kind));
    Closeness {
        exact_year_miss: exact_year_miss(query, year, cand),
        similarity: std::cmp::Reverse((similarity.clamp(0.0, 1.0) * 1_000_000.0).round() as i64),
        year_rank,
        extent_miss,
        shape_miss,
        provider: provider_rank(&cand.provider),
    }
}

#[must_use]
pub fn rank_rows(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    rows: Vec<Candidate>,
) -> Vec<Candidate> {
    rank_rows_with(query, year, prefer, None, rows)
}

#[must_use]
pub fn rank_rows_with(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    local: Option<LocalRankEvidence<'_>>,
    rows: Vec<Candidate>,
) -> Vec<Candidate> {
    let clusters = prefix_clusters(query, &rows);
    let top_typed = rows
        .iter()
        .map(|cand| metadata_core::match_::title_similarity(query, &cand.title))
        .fold(0.0_f64, f64::max);
    let mut keyed: Vec<(Closeness, Candidate)> = rows
        .into_iter()
        .map(|cand| {
            (
                closeness_evidenced(query, year, prefer, local, &clusters, top_typed, &cand),
                cand,
            )
        })
        .collect();
    keyed.sort_by_key(|a| a.0);
    keyed.into_iter().map(|(_, cand)| cand).collect()
}

pub fn merge_same_work(rows: Vec<Candidate>) -> Vec<Candidate> {
    let mut kept: Vec<Candidate> = Vec::with_capacity(rows.len());
    for row in rows {
        match kept.iter().position(|first| same_work(first, &row)) {
            Some(at) => {
                let first = &mut kept[at];
                fill_blank(&mut first.poster, &row.poster);
                fill_blank(&mut first.synopsis, &row.synopsis);
                fill_blank(&mut first.genres, &row.genres);
                fill_blank(&mut first.length, &row.length);
                first.episode_count = first.episode_count.max(row.episode_count);
            }
            None => kept.push(row),
        }
    }
    kept
}

fn same_work(a: &Candidate, b: &Candidate) -> bool {
    if a.kind != b.kind || !years_agree(a.year, b.year) {
        return false;
    }
    let (ta, tb) = (title_tokens(&a.title), title_tokens(&b.title));
    if ta.is_empty() || tb.is_empty() {
        return false;
    }
    ta == tb
}

fn years_agree(a: i32, b: i32) -> bool {
    a <= 0 || b <= 0 || a == b
}

fn title_tokens(title: &str) -> HashSet<String> {
    let normalized = metadata_core::match_::normalize_title(title);
    let mut tokens: Vec<String> = normalized.split_whitespace().map(str::to_string).collect();
    if let Some(last) = tokens.last_mut()
        && let Some(digit) = sequel_numeral(last)
    {
        *last = digit.to_string();
    }
    tokens.into_iter().collect()
}

fn sequel_numeral(token: &str) -> Option<u32> {
    match token {
        "ii" => Some(2),
        "iii" => Some(3),
        "iv" => Some(4),
        _ => None,
    }
}

fn fill_blank(field: &mut String, from: &str) {
    if field.trim().is_empty() && !from.trim().is_empty() {
        *field = from.to_string();
    }
}

fn fill_missing_fields(
    media: &mut Media,
    poster: &str,
    synopsis: &str,
    genres: &str,
    length: &str,
    year: i32,
) {
    fill_blank(&mut media.artwork, poster);
    fill_blank(&mut media.synopsis, synopsis);
    fill_blank(&mut media.genres, genres);
    fill_blank(&mut media.length, length);
    if media.year <= 0 && year > 0 {
        media.year = year;
    }
}

pub fn pin_from_candidate(
    cancel: &Cancel,
    cand: &Candidate,
    scope: Scope,
    key: &str,
) -> Result<Override, Error> {
    pin_from_candidate_with(&make_search_sources(), cancel, cand, scope, key)
}

pub(crate) fn pin_from_candidate_with(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    cand: &Candidate,
    scope: Scope,
    key: &str,
) -> Result<Override, Error> {
    let (mut media, from_fallback) = fetch_identity(
        sources,
        cancel,
        &cand.provider,
        &cand.provider_id,
        &cand.title,
        cand.year,
        scope_kind(scope),
    )?;
    fill_missing_fields(
        &mut media,
        &cand.poster,
        &cand.synopsis,
        &cand.genres,
        &cand.length,
        cand.year,
    );
    if scope != Scope::Movie
        && from_fallback
        && media.episodes.is_empty()
        && (cand.episode_count > 0 || media.episode_count > 0)
    {
        return Err(Error::other(format!(
            "metadata: search: {:?} returned an empty episode table for {:?}; refusing to latch a candidate",
            cand.provider, cand.title,
        )));
    }
    let mut over = Override {
        scope,
        key: key.to_string(),
        title: cand.title.clone(),
        year: cand.year,
        provider: cand.provider.clone(),
        provider_id: cand.provider_id.clone(),
        poster: String::new(),
        media: None,
        episodes: Vec::new(),
        created_at_ms: now_ms(),
    };
    if scope != Scope::Movie {
        over.poster = cand.poster.clone();
        over.episodes = pins_from_table(&media.episodes);
    }
    over.media = Some(media);
    Ok(over)
}

pub fn refresh(cancel: &Cancel, over: &Override) -> Result<Override, Error> {
    refresh_with(&make_search_sources(), cancel, over)
}

pub(crate) fn refresh_with(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    over: &Override,
) -> Result<Override, Error> {
    let (mut media, _) = fetch_identity(
        sources,
        cancel,
        &over.provider,
        &over.provider_id,
        &over.title,
        over.year,
        scope_kind(over.scope),
    )?;
    if let Some(prev) = &over.media {
        fill_missing_fields(
            &mut media,
            &prev.artwork,
            &prev.synopsis,
            &prev.genres,
            &prev.length,
            prev.year,
        );
    }
    if over.scope != Scope::Movie
        && media.episodes.is_empty()
        && (!over.episodes.is_empty()
            || over
                .media
                .as_ref()
                .is_some_and(|prev| !prev.episodes.is_empty()))
    {
        return Err(Error::other(format!(
            "metadata: search: {:?} returned an empty episode table for {:?}; keeping the existing {} pins",
            over.provider,
            over.title,
            over.episodes.len(),
        )));
    }
    let mut out = over.clone();
    if over.scope == Scope::Movie {
        out.media = Some(media);
        out.episodes = Vec::new();
    } else {
        out.poster = media.artwork.clone();
        out.episodes = pins_from_table(&media.episodes);
        out.media = Some(media);
    }
    Ok(out)
}

fn scope_kind(scope: Scope) -> Kind {
    if scope == Scope::Movie {
        Kind::MOVIE
    } else {
        Kind::SERIES
    }
}

fn titles_match(answer: &str, latched: &str) -> bool {
    let (a, b) = (normalize_title(answer), normalize_title(latched));
    !a.is_empty() && a == b
}

fn fetch_identity(
    sources: &[Arc<dyn Source>],
    cancel: &Cancel,
    provider: &str,
    provider_id: &str,
    title: &str,
    year: i32,
    kind: Kind,
) -> Result<(Media, bool), Error> {
    if let Some(reason) = cancel.err() {
        return Err(Error::Cancelled(reason));
    }
    let Some(source) = sources.iter().find(|source| source.name() == provider) else {
        return Err(Error::other(format!(
            "metadata: search: no source named {provider:?}"
        )));
    };
    let q = Query {
        kind,
        title: title.to_string(),
        year,
        season: 0,
        episode: 0,
        absolute: false,
        playback_minutes: 0,
    };
    let found = source.find(cancel, &q)?;
    let want_id = provider_id.trim();
    match found {
        Some(media)
            if (!want_id.is_empty() && media.source_id.trim() == want_id)
                || (want_id.is_empty() && titles_match(&media.title, title)) =>
        {
            Ok((media, false))
        }
        other => {
            if !want_id.is_empty() {
                if let Some(media) = source.find_by_id(cancel, want_id, &q)?
                    && media.source_id.trim() == want_id
                {
                    return Ok((media, true));
                }
                let exact = source
                    .find_all(cancel, &q)?
                    .into_iter()
                    .find(|media| media.source_id.trim() == want_id);
                if let Some(media) = exact {
                    return Ok((media, true));
                }
            }
            Err(match other {
                Some(media) => Error::other(format!(
                    "metadata: search: {provider:?} answered id {:?} for {title:?}, not {provider_id:?}; \
                     refusing to latch a different entry",
                    media.source_id
                )),
                None => Error::other(format!(
                    "metadata: search: {provider:?} no longer has {title:?}"
                )),
            })
        }
    }
}

fn pins_from_table(episodes: &[Episode]) -> Vec<EpisodePin> {
    episodes
        .iter()
        .map(|ep| {
            let absolute = if ep.season <= 0 {
                ep.number
            } else {
                let earlier = episodes
                    .iter()
                    .filter(|other| other.season > 0 && other.season < ep.season)
                    .count();
                i32::try_from(earlier)
                    .unwrap_or(i32::MAX)
                    .saturating_add(ep.number)
            };
            EpisodePin {
                season: ep.season,
                number: ep.number,
                absolute,
                title: ep.title.clone(),
                synopsis: ep.synopsis.clone(),
            }
        })
        .collect()
}

#[cfg(test)]
mod provider_cooldown_tests {
    use super::{PROVIDER_COOLDOWN, cool_provider, is_hard_refusal, provider_is_cooling};
    use crate::Error;

    #[test]
    fn only_hard_refusals_cool_a_provider() {
        for code in ["401", "403", "410", "451"] {
            let err = Error::other(format!("metadata: unexpected HTTP status {code} Forbidden"));
            assert!(is_hard_refusal(&err), "{code} is a hard refusal");
        }
        for other in [
            "metadata: request failed: timeout",
            "metadata: unexpected HTTP status 429 Too Many Requests",
            "metadata: unexpected HTTP status 503 Service Unavailable",
            "metadata: decode response: eof",
        ] {
            assert!(
                !is_hard_refusal(&Error::other(other)),
                "{other} stays retryable"
            );
        }
    }

    #[test]
    fn a_cooling_provider_is_skipped_until_the_window_passes() {
        let name = "cooldown-probe-leg";
        assert!(!provider_is_cooling(name), "starts warm");
        cool_provider(name);
        assert!(provider_is_cooling(name), "cooled right after a refusal");
        assert!(
            PROVIDER_COOLDOWN.as_secs() >= 60,
            "the window is not a blink"
        );

        super::provider_cooldowns()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                name.to_string(),
                std::time::Instant::now() - std::time::Duration::from_secs(1),
            );
        assert!(
            !provider_is_cooling(name),
            "an expired entry is pruned and the leg returns"
        );
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use metadata_http::cancel::Cancel;

    use super::*;
    use crate::cinemeta::CinemetaSource;
    use crate::testsupport::{FakeServer, FakeSource, Request, Response, dead_url, http_client};
    use crate::tvmaze::TvmazeSource;

    fn cancel() -> Cancel {
        Cancel::with_deadline(Duration::from_secs(5))
    }

    fn win(drive: char, rest: &str) -> String {
        format!("{}:{}", drive, rest)
    }

    fn tvmaze_leg(url: &str) -> Arc<dyn Source> {
        Arc::new(TvmazeSource::new(url, http_client()))
    }

    fn cinemeta_leg(url: &str) -> Arc<dyn Source> {
        Arc::new(CinemetaSource::new(url, http_client()))
    }

    struct MultiSource {
        name: &'static str,
        rows: Vec<Media>,
    }

    impl MultiSource {
        fn shared(name: &'static str, rows: Vec<Media>) -> Arc<dyn Source> {
            Arc::new(MultiSource { name, rows })
        }
    }

    impl Source for MultiSource {
        fn name(&self) -> &str {
            self.name
        }

        fn find(&self, _cancel: &Cancel, _q: &Query) -> Result<Option<Media>, Error> {
            Ok(self.rows.first().cloned())
        }

        fn find_all(&self, _cancel: &Cancel, _q: &Query) -> Result<Vec<Media>, Error> {
            Ok(self.rows.clone())
        }
    }

    fn row(id: &str, title: &str, year: i32) -> Media {
        Media {
            source: "fake".to_string(),
            source_id: id.to_string(),
            kind: Kind::SERIES,
            title: title.to_string(),
            year,
            ..Media::default()
        }
    }

    fn cand(provider: &str, id: &str, title: &str, year: i32) -> Candidate {
        Candidate {
            kind: Kind::SERIES,
            title: title.to_string(),
            year,
            provider: provider.to_string(),
            provider_id: id.to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        }
    }

    fn identities(hits: &[Candidate]) -> Vec<(String, String)> {
        hits.iter()
            .map(|cand| (cand.provider.clone(), cand.provider_id.clone()))
            .collect()
    }

    const TVMAZE_2008: &str = r#"[{"score":1.0,"show":{"id":169,"name":"Show","premiered":"2008-01-20","weight":99,"image":{"original":"https://art/show.jpg"},"summary":"<p>Show.</p>","genres":["Drama"],"averageRuntime":45,"url":"https://tvmaze/169"}}]"#;

    const TVMAZE_2010: &str = r#"[{"score":1.0,"show":{"id":1,"name":"Show","premiered":"2010-01-01","weight":99,"image":{"original":"https://art/tv.jpg"},"summary":"<p>TV.</p>","genres":["Drama"],"averageRuntime":45,"url":"https://tvmaze/1"}}]"#;

    const EPISODES: &str = r#"[{"id":1,"name":"Pilot","season":1,"number":1,"summary":"<p>Walt cooks.</p>","url":"https://tvmaze/ep/1","runtime":45},
        {"id":2,"name":"Cat's in the Bag...","season":1,"number":2},
        {"id":3,"name":"Seven Thirty-Seven","season":2,"number":1,"summary":"<p>Krazy-8.</p>","url":"https://tvmaze/ep/3","runtime":45}]"#;

    const TVMAZE_MANY: &str = r#"[{"score":1.0,"show":{"id":169,"name":"Show","premiered":"2008-01-20","weight":99,"image":{"original":"https://art/show.jpg"}}},{"score":0.9,"show":{"id":300,"name":"Totally Unrelated","premiered":"1999-01-01","weight":10}},{"score":0.8,"show":{"id":200,"name":"Show: The Return","premiered":"2013-05-01","weight":50}}]"#;

    const TVMAZE_TWO_ROWS: &str = r#"[{"score":1.0,"show":{"id":1,"name":"Show","premiered":"2008-01-01","weight":99}},{"score":1.0,"show":{"id":2,"name":"Show","premiered":"2008-06-01","weight":99}}]"#;

    #[test]
    fn search_gates_the_year_hard_and_repeats_the_order() {
        let tvmaze = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_2010),
            _ => Response::error(404, "not found"),
        });
        let cinemeta = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/catalog/series/top/search=Show.json" => {
                Response::json(r#"{"metas":[{"id":"tt1","name":"Show","releaseInfo":"2008"}]}"#)
            }
            _ => Response::error(404, "not found"),
        });
        let sources = vec![tvmaze_leg(&tvmaze.url()), cinemeta_leg(&cinemeta.url())];

        for _ in 0..2 {
            let hits = search_with(&sources, &cancel(), "Show", 2008, Kind::SERIES);
            assert_eq!(
                identities(&hits),
                vec![("cinemeta".to_string(), "tt1".to_string())]
            );
            assert_eq!(hits[0].year, 2008);
        }

        for _ in 0..2 {
            let hits = search_with(&sources, &cancel(), "Show", 0, Kind::SERIES);
            assert_eq!(
                identities(&hits),
                vec![
                    ("tvmaze".to_string(), "1".to_string()),
                    ("cinemeta".to_string(), "tt1".to_string()),
                ]
            );
        }
    }

    #[test]
    fn search_prefers_the_wanted_kind_over_the_earlier_leg() {
        let series = |title: &str, id: &str| Media {
            source: "fake".to_string(),
            source_id: id.to_string(),
            kind: Kind::SERIES,
            title: title.to_string(),
            ..Media::default()
        };
        let movie = |title: &str, id: &str| Media {
            source: "fake".to_string(),
            source_id: id.to_string(),
            kind: Kind::MOVIE,
            title: title.to_string(),
            ..Media::default()
        };

        let cinemeta: Arc<dyn Source> =
            FakeSource::with_media("cinemeta", series("Show", "series-1")).shared();
        let anilist: Arc<dyn Source> =
            FakeSource::with_media("anilist", movie("Show", "movie-1")).shared();
        let hits = search_with(&[cinemeta, anilist], &cancel(), "Show", 0, Kind::MOVIE);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].kind, Kind::MOVIE);
        assert_eq!(hits[0].provider, "anilist");

        let tvmaze_movie: Arc<dyn Source> =
            FakeSource::with_media("tvmaze", movie("Show", "movie-2")).shared();
        let anilist: Arc<dyn Source> =
            FakeSource::with_media("anilist", series("Show", "series-2")).shared();
        let hits = search_with(&[tvmaze_movie, anilist], &cancel(), "Show", 0, Kind::SERIES);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].kind, Kind::SERIES);
        assert_eq!(hits[0].provider, "anilist");
    }

    #[test]
    fn search_ranks_the_better_title_above_the_provider_order() {
        let series = |title: &str, id: &str| Media {
            source: "fake".to_string(),
            source_id: id.to_string(),
            kind: Kind::SERIES,
            title: title.to_string(),
            ..Media::default()
        };
        let worse: Arc<dyn Source> =
            FakeSource::with_media("tvmaze", series("Show Commentary Special", "t1")).shared();
        let better: Arc<dyn Source> =
            FakeSource::with_media("anilist", series("Show", "a1")).shared();
        let hits = search_with(&[worse, better], &cancel(), "Show", 0, Kind::SERIES);
        assert_eq!(
            identities(&hits),
            vec![
                ("anilist".to_string(), "a1".to_string()),
                ("tvmaze".to_string(), "t1".to_string()),
            ]
        );
    }

    #[test]
    fn search_caps_at_the_limit() {
        let legs = ["tvmaze", "anilist", "tenrai", "kitsu", "cinemeta"];
        let sources: Vec<Arc<dyn Source>> = legs
            .iter()
            .enumerate()
            .map(|(leg, name)| {
                let rows = (0..6)
                    .map(|i| {
                        row(
                            &format!("{name}-{i}"),
                            "Show",
                            2000 + i32::try_from(leg * 6 + i).expect("small grid"),
                        )
                    })
                    .collect();
                MultiSource::shared(name, rows)
            })
            .collect();
        let hits = search_with(&sources, &cancel(), "Show", 0, Kind::SERIES);
        assert_eq!(SEARCH_LIMIT, 24, "the picker page's size");
        assert_eq!(hits.len(), SEARCH_LIMIT);
        assert_eq!(hits[0].provider, "tvmaze");
        assert_eq!(
            identities(&hits).last().map(|(p, _)| p.as_str()),
            Some("kitsu")
        );
        assert!(!hits.iter().any(|cand| cand.provider == "cinemeta"));
    }

    #[test]
    fn search_dedupes_by_provider_and_id_across_legs() {
        let one = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_2008),
            _ => Response::error(404, "not found"),
        });
        let two = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(
                r#"[{"score":1.0,"show":{"id":170,"name":"Show","premiered":"2009-01-01","weight":50}}]"#,
            ),
            _ => Response::error(404, "not found"),
        });
        let first = tvmaze_leg(&one.url());
        let second = tvmaze_leg(&two.url());

        let hits = search_with(
            &[Arc::clone(&first), Arc::clone(&first), second],
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
        );
        assert_eq!(
            identities(&hits),
            vec![
                ("tvmaze".to_string(), "169".to_string()),
                ("tvmaze".to_string(), "170".to_string()),
            ]
        );
        assert_eq!(
            hits[0].poster, "https://art/show.jpg",
            "the row's own cover is the tell"
        );
        assert_eq!(hits[0].year, 2008);
        assert_eq!(hits[1].year, 2009);
        assert_eq!(hits[1].poster, "");
    }

    #[test]
    fn pin_from_candidate_stores_a_movie_snapshot_with_no_pins() {
        let server = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/catalog/movie/top/search=Dune:%20Part%20Two.json" => Response::json(
                r#"{"metas":[{"id":"tt15239678","name":"Dune: Part Two","releaseInfo":"2024","poster":"https://images.metahub.space/poster/small/tt15239678/img"}]}"#,
            ),
            "/meta/movie/tt15239678.json" => Response::json(
                r#"{"meta":{"name":"Dune: Part Two","year":"2024","runtime":"166 min","genre":["Science Fiction","Adventure"],"description":"Paul Atreides unites with the Fremen.","poster":"https://art/dune.jpg","videos":[]}}"#,
            ),
            _ => Response::error(404, "not found"),
        });
        let cand = Candidate {
            kind: Kind::MOVIE,
            title: "Dune: Part Two".to_string(),
            year: 2024,
            provider: "cinemeta".to_string(),
            provider_id: "tt15239678".to_string(),
            poster: "https://art/dune-search.jpg".to_string(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        let hits = search_with(
            &[cinemeta_leg(&server.url())],
            &cancel(),
            "Dune: Part Two",
            2024,
            Kind::MOVIE,
        );
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].kind, Kind::MOVIE);
        assert_eq!(hits[0].provider_id, "tt15239678");
        assert_eq!(hits[0].episode_count, 0);
        assert_eq!(
            hits[0].poster, "https://images.metahub.space/poster/large/tt15239678/img.jpg",
            "a catalog row carries the catalog's own poster, still one request"
        );

        let over = pin_from_candidate_with(
            &[cinemeta_leg(&server.url())],
            &cancel(),
            &cand,
            Scope::Movie,
            &win('D', r"\Films\Dune Part Two.mkv"),
        )
        .expect("pin");

        assert_eq!(over.scope, Scope::Movie);
        assert_eq!(over.key, win('D', r"\Films\Dune Part Two.mkv"));
        assert_eq!(over.title, "Dune: Part Two");
        assert_eq!(over.year, 2024);
        assert_eq!(over.provider, "cinemeta");
        assert_eq!(over.provider_id, "tt15239678");
        assert!(
            over.poster.is_empty(),
            "a movie renders from its media snapshot"
        );
        assert!(over.episodes.is_empty(), "a movie latch carries no pins");
        let media = over.media.expect("media snapshot");
        assert_eq!(media.title, "Dune: Part Two");
        assert_eq!(media.source_id, "tt15239678");
        assert_eq!(media.artwork, "https://art/dune.jpg");
        assert!(!media.synopsis.is_empty());
        assert!(!media.length.is_empty());
        assert!(media.episodes.is_empty());
    }

    #[test]
    fn a_cinemeta_movie_latch_takes_its_description_from_the_identity_fetch() {
        let server = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/catalog/movie/top/search=Backrooms.json" => Response::json(
                r#"{"metas":[{"id":"tt26657236","name":"Backrooms","releaseInfo":"2026","poster":"https://images.metahub.space/poster/small/tt26657236/img"}]}"#,
            ),
            "/meta/movie/tt26657236.json" => Response::json(
                r#"{"meta":{"name":"Backrooms","year":"2026","runtime":"111 min","genre":["Horror"],"description":"A lost cameraman wanders an endless office that no floor plan admits to owning.","poster":"https://art/backrooms.jpg","videos":[]}}"#,
            ),
            _ => Response::error(404, "not found"),
        });
        let cand = Candidate {
            kind: Kind::MOVIE,
            title: "Backrooms".to_string(),
            year: 2026,
            provider: "cinemeta".to_string(),
            provider_id: "tt26657236".to_string(),
            poster: "https://images.metahub.space/poster/large/tt26657236/img.jpg".to_string(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        assert!(
            cand.synopsis.is_empty(),
            "fixture setup: a catalog row carries no description"
        );
        let over = pin_from_candidate_with(
            &[cinemeta_leg(&server.url())],
            &cancel(),
            &cand,
            Scope::Movie,
            &win('D', r"FilmsBackrooms.mkv"),
        )
        .expect("pin");
        let media = over.media.expect("media snapshot");
        assert_eq!(
            media.synopsis,
            "A lost cameraman wanders an endless office that no floor plan admits to owning.",
            "the description comes from the identity fetch, not the catalog row"
        );
        assert_eq!(media.genres, "Horror");
        assert_eq!(media.length, "111 min");
        assert_eq!(media.artwork, "https://art/backrooms.jpg");
    }

    #[test]
    fn pin_from_candidate_pins_a_table_with_absolute_numbers_and_empty_synopses() {
        let server = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_2008),
            "/shows/169/episodes" => Response::json(EPISODES),
            _ => Response::error(404, "not found"),
        });
        let sources = [tvmaze_leg(&server.url())];
        let cand = Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: "https://art/show-picked.jpg".to_string(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 3,
        };

        let show = pin_from_candidate_with(
            &sources,
            &cancel(),
            &cand,
            Scope::Series,
            &win('M', r"\2SERIES\Show"),
        )
        .expect("pin show");
        assert_eq!(show.scope, Scope::Series);
        assert_eq!(show.poster, "https://art/show-picked.jpg");
        assert_eq!(show.episodes.len(), 3);
        assert_eq!(
            show.episodes[0],
            EpisodePin {
                season: 1,
                number: 1,
                absolute: 1,
                title: "Pilot".to_string(),
                synopsis: "Walt cooks.".to_string(),
            }
        );
        assert_eq!(show.episodes[1].absolute, 2);
        assert_eq!(
            show.episodes[1].synopsis, "",
            "a missing synopsis is never fabricated"
        );
        assert_eq!(
            show.episodes[2],
            EpisodePin {
                season: 2,
                number: 1,
                absolute: 3,
                title: "Seven Thirty-Seven".to_string(),
                synopsis: "Krazy-8.".to_string(),
            }
        );
        assert_eq!(show.episode_pin(2, 1).map(|pin| pin.absolute), Some(3));
        assert_eq!(show.episode_pin_absolute(3).map(|pin| pin.number), Some(1));
        assert_eq!(
            show.media.as_ref().map(|media| media.title.as_str()),
            Some("Show")
        );

        let season = pin_from_candidate_with(
            &sources,
            &cancel(),
            &cand,
            Scope::Season,
            &win('M', r"\2SERIES\Show\Season 1"),
        )
        .expect("pin season");
        assert_eq!(season.scope, Scope::Season);
        assert_eq!(season.key, win('M', r"\2SERIES\Show\Season 1"));
        assert_eq!(season.episodes, show.episodes);
    }

    #[test]
    fn refresh_keeps_scope_key_and_created_at_and_updates_the_payload() {
        let search_body = Arc::new(Mutex::new(String::from(TVMAZE_2008)));
        let episodes_body = Arc::new(Mutex::new(String::from(
            r#"[{"id":1,"name":"Pilot v1","season":1,"number":1,"summary":"<p>One.</p>","runtime":45}]"#,
        )));
        let (search_handler, episodes_handler) =
            (Arc::clone(&search_body), Arc::clone(&episodes_body));
        let server = FakeServer::start(move |req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(&search_handler.lock().unwrap()),
            "/shows/169/episodes" => Response::json(&episodes_handler.lock().unwrap()),
            _ => Response::error(404, "not found"),
        });
        let sources = [tvmaze_leg(&server.url())];
        let cand = Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: "https://art/v1.jpg".to_string(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 1,
        };
        let over = pin_from_candidate_with(
            &sources,
            &cancel(),
            &cand,
            Scope::Series,
            &win('M', r"\2SERIES\Show"),
        )
        .expect("pin");
        assert_eq!(over.episodes[0].title, "Pilot v1");
        assert!(
            over.created_at_ms > 1_600_000_000_000,
            "the latch was stamped"
        );

        *search_body.lock().unwrap() = String::from(
            r#"[{"score":1.0,"show":{"id":169,"name":"Show","premiered":"2008-01-20","weight":99,"image":{"original":"https://art/v2.jpg"},"summary":"<p>Show.</p>","genres":["Drama"],"averageRuntime":45,"url":"https://tvmaze/169"}}]"#,
        );
        *episodes_body.lock().unwrap() = String::from(
            r#"[{"id":1,"name":"Pilot v2","season":1,"number":1,"summary":"<p>One.</p>","runtime":45}]"#,
        );

        let refreshed = refresh_with(&sources, &cancel(), &over).expect("refresh");
        assert_eq!(refreshed.scope, over.scope);
        assert_eq!(refreshed.key, over.key);
        assert_eq!(refreshed.created_at_ms, over.created_at_ms);
        assert_eq!(refreshed.title, over.title);
        assert_eq!(refreshed.year, over.year);
        assert_eq!(refreshed.provider, over.provider);
        assert_eq!(refreshed.provider_id, over.provider_id);
        assert_eq!(refreshed.poster, "https://art/v2.jpg");
        assert_eq!(refreshed.episodes[0].title, "Pilot v2");
        assert_eq!(
            refreshed.media.as_ref().map(|media| media.artwork.as_str()),
            Some("https://art/v2.jpg")
        );
        assert_eq!(over.episodes[0].title, "Pilot v1");
        assert_eq!(over.poster, "https://art/v1.jpg");
    }

    #[test]
    fn refresh_and_pin_refuse_a_mismatched_provider_id() {
        let server = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_2008),
            "/shows/169/episodes" => Response::json(EPISODES),
            _ => Response::error(404, "not found"),
        });
        let sources = [tvmaze_leg(&server.url())];
        let cand = Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 3,
        };
        let mut over =
            pin_from_candidate_with(&sources, &cancel(), &cand, Scope::Series, "k").expect("pin");

        over.provider_id = "999".to_string();
        let err = refresh_with(&sources, &cancel(), &over).expect_err("a drifted id is refused");
        assert!(
            err.to_string().contains("999"),
            "the refusal names the id: {err}"
        );
        let cand = Candidate {
            provider_id: "999".to_string(),
            ..cand
        };
        assert!(
            pin_from_candidate_with(&sources, &cancel(), &cand, Scope::Series, "k").is_err(),
            "a mismatched pin never half-builds a latch"
        );
    }

    #[test]
    fn pin_and_refresh_report_a_failing_leg_instead_of_building_a_half_latch() {
        let dead: [Arc<dyn Source>; 1] = [Arc::new(TvmazeSource::new(dead_url(), http_client()))];
        let cand = Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 3,
        };
        let over = Override {
            scope: Scope::Series,
            key: "k".to_string(),
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: "https://art/show.jpg".to_string(),
            media: None,
            episodes: Vec::new(),
            created_at_ms: 42,
        };
        assert!(pin_from_candidate_with(&dead, &cancel(), &cand, Scope::Series, "k").is_err());
        assert!(refresh_with(&dead, &cancel(), &over).is_err());
        let none: [Arc<dyn Source>; 0] = [];
        assert!(pin_from_candidate_with(&none, &cancel(), &cand, Scope::Series, "k").is_err());
        assert!(refresh_with(&none, &cancel(), &over).is_err());

        let junk = FakeServer::start(|_req: &Request| Response::json("{not json"));
        let junk_leg: [Arc<dyn Source>; 1] = [tvmaze_leg(&junk.url())];
        assert!(pin_from_candidate_with(&junk_leg, &cancel(), &cand, Scope::Series, "k").is_err());
        assert!(refresh_with(&junk_leg, &cancel(), &over).is_err());
    }

    #[test]
    fn find_all_returns_every_matching_row_in_one_request() {
        let log: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&log);
        let server = FakeServer::start(move |req: &Request| {
            seen.lock().unwrap().push(req.path.clone());
            match req.path.as_str() {
                "/search/shows" => Response::json(TVMAZE_MANY),
                _ => Response::error(404, "not found"),
            }
        });
        let source = tvmaze_leg(&server.url());
        let q = Query {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            ..Query::default()
        };
        let rows = source.find_all(&cancel(), &q).expect("find_all");
        assert_eq!(
            rows.len(),
            2,
            "both title matches, the unrelated row dropped"
        );
        assert_eq!(rows[0].source_id, "169");
        assert_eq!(rows[0].title, "Show");
        assert_eq!(rows[0].year, 2008);
        assert_eq!(rows[0].kind, Kind::SERIES);
        assert_eq!(rows[0].artwork, "https://art/show.jpg");
        assert!(rows[0].episodes.is_empty(), "a search row carries no table");
        assert_eq!(rows[1].source_id, "200");
        assert_eq!(rows[1].year, 2013);
        assert_eq!(
            *log.lock().unwrap(),
            vec!["/search/shows".to_string()],
            "one request: no episode table is fetched"
        );
    }

    #[test]
    fn find_all_caps_at_twelve_rows_per_provider() {
        let body: String = format!(
            "[{}]",
            (1..=14)
                .map(|id| {
                    format!(
                        r#"{{"score":1.0,"show":{{"id":{id},"name":"Show","premiered":"2008-01-01"}}}}"#
                    )
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let server = FakeServer::start(move |req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(&body),
            _ => Response::error(404, "not found"),
        });
        let q = Query {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            ..Query::default()
        };
        let rows = tvmaze_leg(&server.url())
            .find_all(&cancel(), &q)
            .expect("find_all");
        assert_eq!(rows.len(), crate::resolver::FIND_ALL_LIMIT);
        assert_eq!(rows.len(), 12);
        assert_eq!(rows[0].source_id, "1");
        assert_eq!(rows[11].source_id, "12");
    }

    #[test]
    fn search_stream_hands_each_leg_its_rows_as_it_finishes() {
        let sources = vec![
            MultiSource::shared(
                "tvmaze",
                vec![row("t1", "Show", 2008), row("t2", "Show: The Return", 2013)],
            ),
            MultiSource::shared("anilist", vec![row("a1", "Show", 2008)]),
        ];
        let batches: Mutex<Vec<Vec<Candidate>>> = Mutex::new(Vec::new());
        let sink = |rows: Vec<Candidate>| batches.lock().unwrap().push(rows);
        let outcome = search_stream_with(&sources, &cancel(), "Show", 0, Kind::SERIES, &sink);
        assert!(outcome.failed.is_empty(), "both legs answered");
        let hits = outcome.rows;
        let batches = batches.lock().unwrap().clone();
        assert_eq!(batches.len(), 2, "one batch per answering leg");
        let streamed: usize = batches.iter().map(Vec::len).sum();
        assert_eq!(streamed, 3, "every leg's rows reached the sink RAW");
        assert_eq!(
            identities(&hits),
            vec![
                ("tvmaze".to_string(), "t1".to_string()),
                ("tvmaze".to_string(), "t2".to_string()),
            ],
            "anilist's 2008 duplicate is spliced into tvmaze's kept row"
        );
        assert_eq!(hits[0].title, "Show", "the exact title still ranks first");
    }

    #[test]
    fn search_drops_a_wrong_year_entry_instead_of_ranking_it() {
        let sources = vec![MultiSource::shared(
            "tvmaze",
            vec![
                row("90", "Edgerunners", 1995),
                row("26", "Edgerunners", 2026),
                row("0", "Edgerunners", 0),
            ],
        )];
        let batches: Mutex<Vec<Vec<Candidate>>> = Mutex::new(Vec::new());
        let sink = |rows: Vec<Candidate>| batches.lock().unwrap().push(rows);
        let hits = search_stream_with(
            &sources,
            &cancel(),
            "Edgerunners",
            2026,
            Kind::SERIES,
            &sink,
        )
        .rows;
        assert_eq!(
            identities(&hits),
            vec![("tvmaze".to_string(), "26".to_string())]
        );
        assert_eq!(hits[0].year, 2026);
        let batches = batches.lock().unwrap().clone();
        assert_eq!(
            batches.iter().flatten().count(),
            1,
            "one row streamed, the 1990s and unknown-year rows dropped"
        );

        let sources = vec![MultiSource::shared(
            "tvmaze",
            vec![row("0", "Edgerunners", 0)],
        )];
        assert!(
            search_with(&sources, &cancel(), "Edgerunners", 2026, Kind::SERIES).is_empty(),
            "no soft preference may reintroduce a mismatch"
        );

        let sources = vec![MultiSource::shared(
            "tvmaze",
            vec![row("90", "Edgerunners", 1995)],
        )];
        assert_eq!(
            search_with(&sources, &cancel(), "Edgerunners", 0, Kind::SERIES).len(),
            1
        );
    }

    #[test]
    fn obsession_2026_ranks_the_justwatch_film_first_in_its_exact_year_tier() {
        let movie_cand =
            |provider: &str, id: &str, year: i32, poster: &str, synopsis: &str| Candidate {
                kind: Kind::MOVIE,
                title: "Obsession".to_string(),
                year,
                provider: provider.to_string(),
                provider_id: id.to_string(),
                poster: poster.to_string(),
                synopsis: synopsis.to_string(),
                genres: String::new(),
                length: String::new(),
                episode_count: 0,
            };
        let ranked = rank_rows(
            "Obsession",
            2026,
            Some(Kind::MOVIE),
            vec![
                movie_cand("cinemeta", "tt0002019", 2019, "", "Older namesake."),
                movie_cand(
                    "cinemeta",
                    "tt39060004",
                    2026,
                    "https://images.metahub.space/poster/large/tt39060004/img.jpg",
                    "Set in fictional Detroit 1984.",
                ),
                movie_cand("justwatch", "tm-unknown-year", 0, "", "Undated namesake."),
                movie_cand(
                    "justwatch",
                    "tm-obsession-2026",
                    2026,
                    "https://images.justwatch.com/poster/obsession-2026.jpg",
                    "A wish comes true at a cost.",
                ),
                movie_cand("cinemeta", "tt0002004", 2004, "", "Oldest namesake."),
            ],
        );
        assert_eq!(
            identities(&ranked),
            vec![
                ("justwatch".to_string(), "tm-obsession-2026".to_string()),
                ("cinemeta".to_string(), "tt39060004".to_string()),
                ("justwatch".to_string(), "tm-unknown-year".to_string()),
                ("cinemeta".to_string(), "tt0002019".to_string()),
                ("cinemeta".to_string(), "tt0002004".to_string()),
            ],
            "exact title + exact year first (JustWatch before Cinemeta inside              the tier), then exact-title wrong/unknown-year rows"
        );

        let merged = merge_same_work(ranked);
        assert_eq!(
            merged.len(),
            3,
            "2026 rows splice into one work: {merged:?}"
        );
        assert_eq!(merged[0].provider, "justwatch");
        assert_eq!(merged[0].provider_id, "tm-obsession-2026");
        assert_eq!(
            merged[0].poster, "https://images.justwatch.com/poster/obsession-2026.jpg",
            "the merged 2026 work keeps the JustWatch poster, not the metahub 404"
        );
        assert!(
            merged[0].synopsis.contains("wish"),
            "the merged 2026 work keeps the JustWatch synopsis: {:?}",
            merged[0].synopsis
        );
        assert_eq!(merged[1].provider_id, "tt0002019");
        assert_eq!(merged[2].provider_id, "tt0002004");
    }

    #[test]
    fn obsession_2026_search_serves_the_justwatch_row_over_the_cinemeta_namesake() {
        let movie = |source_id: &str, artwork: &str, synopsis: &str| Media {
            source: "fake".to_string(),
            source_id: source_id.to_string(),
            kind: Kind::MOVIE,
            title: "Obsession".to_string(),
            year: 2026,
            artwork: artwork.to_string(),
            synopsis: synopsis.to_string(),
            ..Media::default()
        };
        let cinemeta: Arc<dyn Source> = FakeSource::with_media(
            "cinemeta",
            movie(
                "tt39060004",
                "https://images.metahub.space/poster/large/tt39060004/img.jpg",
                "Set in fictional Detroit 1984.",
            ),
        )
        .shared();
        let justwatch: Arc<dyn Source> = FakeSource::with_media(
            "justwatch",
            movie(
                "tm-obsession-2026",
                "https://images.justwatch.com/poster/obsession-2026.jpg",
                "A wish comes true at a cost.",
            ),
        )
        .shared();
        let hits = search_with(
            &[cinemeta, justwatch],
            &cancel(),
            "Obsession",
            2026,
            Kind::MOVIE,
        );
        assert_eq!(
            hits.len(),
            1,
            "both 2026 rows splice into one work: {hits:?}"
        );
        assert_eq!(hits[0].provider, "justwatch");
        assert_eq!(hits[0].provider_id, "tm-obsession-2026");
        assert_eq!(
            hits[0].poster,
            "https://images.justwatch.com/poster/obsession-2026.jpg"
        );
    }

    #[test]
    fn refresh_takes_the_stored_id_from_find_all_when_find_picks_another_entry() {
        let server = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_TWO_ROWS),
            "/shows/1/episodes" => Response::json(
                r#"[{"id":1,"name":"Pilot","season":1,"number":1,"summary":"<p>One.</p>"}]"#,
            ),
            _ => Response::error(404, "not found"),
        });
        let sources = [tvmaze_leg(&server.url())];
        let cand = Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "2".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        let over = pin_from_candidate_with(&sources, &cancel(), &cand, Scope::Series, "k")
            .expect("the fallback finds the stored id");
        assert_eq!(over.provider_id, "2");
        assert_eq!(
            over.media.as_ref().map(|media| media.source_id.as_str()),
            Some("2")
        );

        let refreshed = refresh_with(&sources, &cancel(), &over).expect("refresh");
        assert_eq!(refreshed.provider_id, "2");
        assert_eq!(
            refreshed
                .media
                .as_ref()
                .map(|media| media.source_id.as_str()),
            Some("2"),
            "the refreshed latch keeps the stored identity"
        );
    }

    #[test]
    fn search_returns_empty_on_no_results_or_total_failure() {
        let none: [Arc<dyn Source>; 0] = [];
        assert!(search_with(&none, &cancel(), "Show", 0, Kind::SERIES).is_empty());
        let live = FakeServer::start(|req: &Request| match req.path.as_str() {
            "/search/shows" => Response::json(TVMAZE_2008),
            "/shows/169/episodes" => Response::json(EPISODES),
            _ => Response::error(404, "not found"),
        });
        let sources = [tvmaze_leg(&live.url())];
        assert!(search_with(&sources, &cancel(), "   ", 0, Kind::SERIES).is_empty());

        let miss = FakeServer::start(|_req: &Request| Response::json("[]"));
        let miss_leg = [tvmaze_leg(&miss.url())];
        assert!(search_with(&miss_leg, &cancel(), "Show", 0, Kind::SERIES).is_empty());
        let dead: [Arc<dyn Source>; 1] = [Arc::new(TvmazeSource::new(dead_url(), http_client()))];
        assert!(search_with(&dead, &cancel(), "Show", 0, Kind::SERIES).is_empty());
        let junk = FakeServer::start(|_req: &Request| Response::json("{not json"));
        let junk_leg = [tvmaze_leg(&junk.url())];
        assert!(search_with(&junk_leg, &cancel(), "Show", 0, Kind::SERIES).is_empty());

        let cancelled = Cancel::background();
        cancelled.cancel();
        assert!(search_with(&sources, &cancelled, "Show", 0, Kind::SERIES).is_empty());
    }

    #[test]
    fn subset_titles_never_merge_accents_fold() {
        let merged = merge_same_work(vec![
            cand("tvmaze", "1", "National Treasure", 2004),
            cand("cinemeta", "2", "National Treasure Book of Secrets", 2004),
        ]);
        assert_eq!(
            merged.len(),
            2,
            "a real second work must survive, got {merged:?}"
        );
        let merged = merge_same_work(vec![
            cand("tvmaze", "1", "Amélie", 2001),
            cand("cinemeta", "2", "Amelie", 2001),
        ]);
        assert_eq!(merged.len(), 1, "accents must fold, got {merged:?}");
    }

    #[test]
    fn merge_same_work_keeps_the_first_identity_and_splices_the_missing_synopsis() {
        let mut first = cand("tvmaze", "169", "Show", 2008);
        first.poster = "https://art/t.jpg".to_string();
        first.episode_count = 3;
        let mut second = cand("cinemeta", "tt1", "Show", 2008);
        second.synopsis = "Show.".to_string();
        second.genres = "Drama".to_string();
        second.length = "45 min".to_string();
        second.episode_count = 5;

        let merged = merge_same_work(vec![first, second]);
        assert_eq!(merged.len(), 1, "one work, one row");
        assert_eq!(
            merged[0].provider, "tvmaze",
            "the first row keeps the identity"
        );
        assert_eq!(merged[0].provider_id, "169");
        assert_eq!(merged[0].title, "Show");
        assert_eq!(merged[0].year, 2008);
        assert_eq!(
            merged[0].poster, "https://art/t.jpg",
            "a non-empty field is never replaced"
        );
        assert_eq!(
            merged[0].synopsis, "Show.",
            "the second provider's synopsis fills the empty one"
        );
        assert_eq!(merged[0].genres, "Drama");
        assert_eq!(merged[0].length, "45 min");
        assert_eq!(merged[0].episode_count, 5, "the larger table wins");

        let mut with_synopsis = cand("tvmaze", "169", "Show", 2008);
        with_synopsis.synopsis = "Show.".to_string();
        let merged = merge_same_work(vec![
            with_synopsis,
            cand("kitsu", "k1", "Show", 2008),
            cand("anilist", "a1", "Show", 2009),
        ]);
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[0].synopsis, "Show.");
        assert_eq!(merged[1].provider, "anilist");

        let merged = merge_same_work(vec![
            cand("tvmaze", "1", "Cyberpunk: Edgerunners II", 2022),
            cand("anilist", "2", "Cyberpunk: Edgerunners 2", 2022),
        ]);
        assert_eq!(
            identities(&merged),
            vec![("tvmaze".to_string(), "1".to_string())],
            "a trailing II folds to 2"
        );

        let merged = merge_same_work(vec![
            cand("tvmaze", "1", "National Treasure", 2004),
            cand("anilist", "2", "National Treasure: Book of Secrets", 2004),
            cand("kitsu", "3", "National Treasure: Book of Secrets", 2007),
        ]);
        assert_eq!(merged.len(), 3, "a subset title is a different work");
        let merged = merge_same_work(vec![
            cand("tvmaze", "1", "National Treasure", 2004),
            cand("kitsu", "2", "National Treasure: Book of Secrets", 0),
        ]);
        assert_eq!(
            merged.len(),
            2,
            "a yearless near title is not the same work"
        );
    }

    #[test]
    fn pin_fills_the_media_snapshot_from_the_candidate() {
        let sources = [MultiSource::shared("tvmaze", vec![row("169", "Show", 0)])];
        let mut picked = cand("tvmaze", "169", "Show", 2008);
        picked.poster = "https://art/search.jpg".to_string();
        picked.synopsis = "Spliced.".to_string();
        picked.genres = "Drama".to_string();
        picked.length = "45 min".to_string();

        let over =
            pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Movie, "k").expect("pin");
        let media = over.media.expect("media snapshot");
        assert_eq!(
            media.synopsis, "Spliced.",
            "the candidate's synopsis lands on the media"
        );
        assert_eq!(media.genres, "Drama");
        assert_eq!(media.length, "45 min");
        assert_eq!(media.artwork, "https://art/search.jpg");
        assert_eq!(
            media.year, 2008,
            "an unknown fetched year takes the candidate's"
        );
        assert_eq!(media.source_id, "169", "the fetched identity is untouched");
    }

    #[test]
    fn refresh_preserves_a_spliced_synopsis_the_provider_never_returns() {
        let sources = [MultiSource::shared(
            "tvmaze",
            vec![row("169", "Show", 2008)],
        )];
        let mut picked = cand("tvmaze", "169", "Show", 2008);
        picked.poster = "https://art/search.jpg".to_string();
        picked.synopsis = "Spliced.".to_string();
        picked.genres = "Drama".to_string();
        picked.length = "45 min".to_string();

        let over =
            pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Series, "k").expect("pin");
        assert_eq!(
            over.media.as_ref().map(|media| media.synopsis.as_str()),
            Some("Spliced.")
        );

        let refreshed = refresh_with(&sources, &cancel(), &over).expect("refresh");
        let media = refreshed.media.expect("media snapshot");
        assert_eq!(
            media.synopsis, "Spliced.",
            "a refresh never drops the spliced synopsis"
        );
        assert_eq!(media.genres, "Drama");
        assert_eq!(media.length, "45 min");
        assert_eq!(media.artwork, "https://art/search.jpg");
        assert_eq!(
            refreshed.poster, "https://art/search.jpg",
            "the show cover follows the filled media"
        );
    }

    #[test]
    fn a_failing_leg_is_named_and_the_other_legs_rows_stand() {
        let sources = vec![
            MultiSource::shared("tvmaze", vec![row("t1", "Show", 2008)]),
            FakeSource::with_error("kitsu", "kitsu is down").shared(),
        ];
        let outcome = search_stream_with(&sources, &cancel(), "Show", 0, Kind::SERIES, &|_| {});
        assert_eq!(
            identities(&outcome.rows),
            vec![("tvmaze".to_string(), "t1".to_string())],
            "the answering leg's rows stand"
        );
        assert_eq!(
            outcome.failed,
            vec!["kitsu".to_string()],
            "the failing leg is named"
        );

        let clean: Vec<Arc<dyn Source>> = vec![
            MultiSource::shared("tvmaze", vec![row("t1", "Show", 2008)]),
            MultiSource::shared("kitsu", Vec::new()),
        ];
        let outcome = search_stream_with(&clean, &cancel(), "Show", 0, Kind::SERIES, &|_| {});
        assert_eq!(outcome.rows.len(), 1);
        assert!(outcome.failed.is_empty(), "an empty answer is a success");

        let cancelled = Cancel::background();
        cancelled.cancel();
        let outcome = search_stream_with(&sources, &cancelled, "Show", 0, Kind::SERIES, &|_| {});
        assert!(outcome.rows.is_empty() && outcome.failed.is_empty());
    }

    #[test]
    fn search_stream_only_walks_only_the_named_provider() {
        let tvmaze = FakeSource::with_media("tvmaze", row("t1", "Show", 2008));
        let tvmaze_calls = tvmaze.counter();
        let anilist = FakeSource::with_media("anilist", row("a1", "Show", 2008));
        let anilist_calls = anilist.counter();
        let sources = vec![tvmaze.shared(), anilist.shared()];

        let outcome = search_stream_only_with(
            &sources,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &["anilist".to_string()],
            &|_| {},
        );
        assert_eq!(
            identities(&outcome.rows),
            vec![("anilist".to_string(), "a1".to_string())]
        );
        assert!(outcome.failed.is_empty());
        assert_eq!(
            tvmaze_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "an unnamed leg is never called"
        );
        assert_eq!(
            anilist_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the named leg is called once"
        );

        let outcome =
            search_stream_only_with(&sources, &cancel(), "Show", 0, Kind::SERIES, &[], &|_| {});
        assert!(outcome.rows.is_empty() && outcome.failed.is_empty());
        let outcome = search_stream_only_with(
            &sources,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &["wikipedia".to_string()],
            &|_| {},
        );
        assert!(outcome.rows.is_empty() && outcome.failed.is_empty());
        assert_eq!(
            anilist_calls.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no extra call was made"
        );
    }

    #[test]
    fn retrying_only_the_failed_leg_clears_the_failure() {
        let sources = vec![
            FakeSource::with_media("tvmaze", row("t1", "Show", 2008)).shared(),
            FakeSource::with_error("kitsu", "down").shared(),
        ];
        let first = search_stream_with(&sources, &cancel(), "Show", 0, Kind::SERIES, &|_| {});
        assert_eq!(first.failed, vec!["kitsu".to_string()]);
        assert_eq!(
            identities(&first.rows),
            vec![("tvmaze".to_string(), "t1".to_string())]
        );

        let retry: Vec<Arc<dyn Source>> = vec![
            FakeSource::with_media("kitsu", row("k1", "Show", 2008)).shared(),
            FakeSource::with_media("tvmaze", row("t1", "Show", 2008)).shared(),
        ];
        let second = search_stream_only_with(
            &retry,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &first.failed,
            &|_| {},
        );
        assert!(second.failed.is_empty(), "the retried leg answered");
        assert_eq!(
            identities(&second.rows),
            vec![("kitsu".to_string(), "k1".to_string())],
            "only the retried leg was walked"
        );
    }

    fn counting_media(name: &str, id: &str) -> Media {
        Media {
            source: name.to_string(),
            source_id: id.to_string(),
            kind: Kind::SERIES,
            title: format!("Show {name}"),
            year: 2008,
            ..Media::default()
        }
    }

    fn regular_providers() -> Vec<String> {
        REGULAR_LEGS.iter().map(|s| s.to_string()).collect()
    }

    fn anime_providers() -> Vec<String> {
        ANIME_LEGS.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn regular_scope_calls_all_three_regular_legs_and_zero_anime_legs() {
        use std::sync::atomic::Ordering;
        let makers = [
            ("cinemeta", "c1"),
            ("tvmaze", "t1"),
            ("imdb", "i1"),
            ("anilist", "a1"),
            ("tenrai", "te1"),
            ("kitsu", "k1"),
            ("bangumi", "b1"),
            ("animeschedule", "s1"),
        ];
        let mut sources: Vec<Arc<dyn Source>> = Vec::new();
        let mut counters: Vec<(String, Arc<std::sync::atomic::AtomicI32>)> = Vec::new();
        for (name, id) in makers {
            let fake = FakeSource::with_media(name, counting_media(name, id));
            counters.push((name.to_string(), fake.counter()));
            sources.push(fake.shared());
        }
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_clone = Arc::clone(&logs);
        let outcome = search_stream_only_with_logged(
            &sources,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &regular_providers(),
            &|_| {},
            &|line: &str| logs_clone.lock().unwrap().push(line.to_string()),
        );
        assert_eq!(outcome.rows.len(), 3, "all three regular legs answer");
        for (name, counter) in &counters {
            let calls = counter.load(Ordering::SeqCst);
            if REGULAR_LEGS.contains(&name.as_str()) {
                assert_eq!(calls, 1, "regular leg {name} is attempted");
            } else {
                assert_eq!(calls, 0, "anime leg {name} is never called");
            }
        }
        let lines = logs.lock().unwrap().clone();
        assert_eq!(lines.len(), 3, "one debug line per leg attempt");
        for line in &lines {
            assert!(
                line.starts_with("search: leg "),
                "observability line shape: {line}"
            );
            assert!(line.contains(" ok "), "regular legs succeed: {line}");
            assert!(line.contains(" rows "), "line carries row count: {line}");
            assert!(line.ends_with("ms"), "line carries timing: {line}");
        }
        assert_eq!(REGULAR_LEGS.len(), 3, "regular path source count");
        assert_eq!(ANIME_LEGS.len(), 5, "anime path source count");
    }

    #[test]
    fn anime_scope_calls_all_five_anime_legs_and_zero_regular_legs() {
        use std::sync::atomic::Ordering;
        let makers = [
            ("cinemeta", "c1"),
            ("tvmaze", "t1"),
            ("imdb", "i1"),
            ("anilist", "a1"),
            ("tenrai", "te1"),
            ("kitsu", "k1"),
            ("bangumi", "b1"),
            ("animeschedule", "s1"),
        ];
        let mut sources: Vec<Arc<dyn Source>> = Vec::new();
        let mut counters: Vec<(String, Arc<std::sync::atomic::AtomicI32>)> = Vec::new();
        for (name, id) in makers {
            let fake = FakeSource::with_media(name, counting_media(name, id));
            counters.push((name.to_string(), fake.counter()));
            sources.push(fake.shared());
        }
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_clone = Arc::clone(&logs);
        let outcome = search_stream_only_with_logged(
            &sources,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &anime_providers(),
            &|_| {},
            &|line: &str| logs_clone.lock().unwrap().push(line.to_string()),
        );
        assert_eq!(outcome.rows.len(), 5, "all five anime legs answer");
        for (name, counter) in &counters {
            let calls = counter.load(Ordering::SeqCst);
            if ANIME_LEGS.contains(&name.as_str()) {
                assert_eq!(calls, 1, "anime leg {name} is attempted");
            } else {
                assert_eq!(calls, 0, "regular leg {name} is never called");
            }
        }
        let lines = logs.lock().unwrap().clone();
        assert_eq!(lines.len(), 5, "one debug line per leg attempt");
    }

    #[test]
    fn full_cache_hit_issues_zero_leg_attempts() {
        use std::collections::HashMap;
        use std::sync::atomic::Ordering;
        let fake = FakeSource::with_media("cinemeta", counting_media("cinemeta", "c1"));
        let calls = fake.counter();
        let sources = vec![fake.shared()];
        let logs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let logs_clone = Arc::clone(&logs);
        let log = |line: &str| logs_clone.lock().unwrap().push(line.to_string());
        let mut cache: HashMap<String, Vec<Candidate>> = HashMap::new();
        let key = "show|0|tv".to_string();
        let first = search_stream_only_with_logged(
            &sources,
            &cancel(),
            "Show",
            0,
            Kind::SERIES,
            &regular_providers(),
            &|_| {},
            &log,
        );
        assert!(!first.rows.is_empty());
        cache.insert(key.clone(), first.rows.clone());
        let calls_after_first = calls.load(Ordering::SeqCst);
        assert_eq!(calls_after_first, 1);
        let lines_after_first = logs.lock().unwrap().len();
        assert_eq!(lines_after_first, 1);
        let hit = cache.get(&key).cloned().unwrap_or_default();
        assert_eq!(hit, first.rows);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            calls_after_first,
            "a full cache hit calls zero legs"
        );
        assert_eq!(
            logs.lock().unwrap().len(),
            lines_after_first,
            "a cached second search shows zero new leg lines"
        );
    }

    #[test]
    fn pin_accepts_a_direct_find_with_a_count_and_an_empty_table() {
        let media = Media {
            source: "anilist".to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2001,
            episode_count: 26,
            episodes: Vec::new(),
            ..Media::default()
        };
        let sources = [FakeSource::with_media("anilist", media).shared()];
        let picked = cand("anilist", "1", "Show", 2001);
        let over = pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Series, "k")
            .expect("a direct find with a count and no table still latches");
        assert_eq!(over.provider_id, "1");
        assert!(over.episodes.is_empty());
        assert_eq!(
            over.media.expect("media snapshot").episode_count,
            26,
            "the provider's count survives"
        );
    }

    #[test]
    fn pin_refuses_a_fallback_row_with_a_count_and_an_empty_table() {
        let direct = Media {
            source: "anilist".to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2001,
            ..Media::default()
        };
        let fallback = Media {
            source: "anilist".to_string(),
            source_id: "2".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2001,
            episode_count: 26,
            episodes: Vec::new(),
            ..Media::default()
        };
        let sources = [MultiSource::shared("anilist", vec![direct, fallback])];
        let picked = Candidate {
            episode_count: 26,
            ..cand("anilist", "2", "Show", 2001)
        };
        let err = pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Series, "k")
            .expect_err("a fallback row with no table must not latch");
        assert!(err.to_string().contains("empty"), "error = {err}");
    }

    #[test]
    fn refresh_empty_table_keeps_pins_and_reports_an_error() {
        use metadata_core::types::Episode;
        let fresh_empty = Media {
            source: "fake".to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            episodes: Vec::new(),
            ..Media::default()
        };
        let sources = [FakeSource::with_media("fake", fresh_empty).shared()];
        let prev_media = Media {
            source: "fake".to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            synopsis: "Kept.".to_string(),
            episodes: vec![Episode {
                season: 1,
                number: 1,
                title: "Pilot".to_string(),
                synopsis: "Kept ep.".to_string(),
                ..Episode::default()
            }],
            ..Media::default()
        };
        let over = Override {
            scope: Scope::Series,
            key: "k".to_string(),
            title: "Show".to_string(),
            year: 2008,
            provider: "fake".to_string(),
            provider_id: "1".to_string(),
            poster: "https://art/show.jpg".to_string(),
            media: Some(prev_media),
            episodes: vec![EpisodePin {
                season: 1,
                number: 1,
                absolute: 1,
                title: "Pilot".to_string(),
                synopsis: "Kept ep.".to_string(),
            }],
            created_at_ms: 42,
        };
        let err = refresh_with(&sources, &cancel(), &over)
            .expect_err("an empty refresh table must not report success");
        assert!(
            err.to_string().contains("empty"),
            "the refusal names the empty table: {err}"
        );
        assert_eq!(over.episodes.len(), 1, "the existing pins are kept");
    }

    #[test]
    fn empty_provider_id_rejects_a_different_title_and_keeps_media_title_equal() {
        let other = Media {
            source: "fake".to_string(),
            source_id: String::new(),
            kind: Kind::SERIES,
            title: "Other Work".to_string(),
            ..Media::default()
        };
        let sources = [FakeSource::with_media("fake", other).shared()];
        let picked = cand("fake", "", "Show", 2008);
        let err = pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Series, "k")
            .expect_err("an empty id must not latch a different-titled answer");
        assert!(
            err.to_string().contains("Other Work") || err.to_string().contains("Show"),
            "the refusal names the mismatch: {err}"
        );
        let same = Media {
            source: "fake".to_string(),
            source_id: String::new(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            ..Media::default()
        };
        let sources = [FakeSource::with_media("fake", same).shared()];
        let over = pin_from_candidate_with(&sources, &cancel(), &picked, Scope::Series, "k")
            .expect("a title-matching empty-id answer latches");
        assert_eq!(
            over.media.as_ref().map(|media| media.title.as_str()),
            Some(over.title.as_str()),
            "the latched media title equals the latch title"
        );
    }
}
