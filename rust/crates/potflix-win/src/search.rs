use metadata::{Candidate, Kind, Media, Override, Scope};

pub const MAX_QUERY_CHARS: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum KindFilter {
    #[default]
    All,
    Series,
    Movies,
    AnimeSeries,
    AnimeMovies,
}

pub const ANIME_PROVIDERS: &[&str] = &["anilist", "kitsu", "tenrai", "bangumi", "animeschedule"];

pub const REGULAR_PROVIDERS: &[&str] = &["cinemeta", "tvmaze", "imdb"];
/// Regular legs that only answer for movies. JustWatch carries a real
/// popularity order and is the fallback that covers a release the other
/// catalogs know but have no poster for.
pub const MOVIE_ONLY_PROVIDERS: &[&str] = &["justwatch"];
pub const ANIME_LEG_PROVIDERS: &[&str] =
    &["anilist", "tenrai", "kitsu", "bangumi", "animeschedule"];

impl KindFilter {
    #[must_use]
    pub fn kinds(self) -> &'static [Kind] {
        match self {
            KindFilter::All => &[Kind::SERIES, Kind::MOVIE],
            KindFilter::Series | KindFilter::AnimeSeries => &[Kind::SERIES],
            KindFilter::Movies | KindFilter::AnimeMovies => &[Kind::MOVIE],
        }
    }

    #[must_use]
    pub fn providers(self) -> &'static [&'static str] {
        match self {
            KindFilter::All => &[
                "tvmaze",
                "anilist",
                "tenrai",
                "kitsu",
                "bangumi",
                "animeschedule",
                "justwatch",
                "cinemeta",
                "imdb",
            ],
            KindFilter::Series => &["tvmaze", "cinemeta", "imdb"],
            KindFilter::Movies => &["justwatch", "cinemeta", "imdb"],
            KindFilter::AnimeSeries | KindFilter::AnimeMovies => {
                &["anilist", "tenrai", "kitsu", "bangumi", "animeschedule"]
            }
        }
    }

    #[must_use]
    pub fn providers_for_kind(kind: Kind) -> &'static [&'static str] {
        if kind == Kind::MOVIE {
            &[
                "justwatch",
                "cinemeta",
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

    #[must_use]
    pub fn cache_key(self) -> &'static str {
        match self {
            KindFilter::All => "all",
            KindFilter::Series => "tv",
            KindFilter::Movies => "movies",
            KindFilter::AnimeSeries => "anime-tv",
            KindFilter::AnimeMovies => "anime-movies",
        }
    }

    #[must_use]
    pub fn includes(self, kind: Kind) -> bool {
        self == KindFilter::All || self.kinds().contains(&kind)
    }

    #[must_use]
    pub fn includes_candidate(self, cand: &Candidate) -> bool {
        let anime = is_anime(cand);
        match self {
            KindFilter::All => true,
            KindFilter::Series => cand.kind == Kind::SERIES && !anime,
            KindFilter::Movies => cand.kind == Kind::MOVIE && !anime,
            KindFilter::AnimeSeries => cand.kind == Kind::SERIES && anime,
            KindFilter::AnimeMovies => cand.kind == Kind::MOVIE && anime,
        }
    }
}

#[must_use]
pub fn is_anime(cand: &Candidate) -> bool {
    let provider = cand.provider.trim().to_lowercase();
    ANIME_PROVIDERS.contains(&provider.as_str())
}

#[must_use]
pub fn search_cache_key(title: &str, year: i32, filter: KindFilter) -> String {
    format!(
        "{}|{}|{}",
        title.trim().to_lowercase(),
        year,
        filter.cache_key()
    )
}

#[must_use]
pub fn category_label(cand: &Candidate) -> &'static str {
    match (cand.kind == Kind::MOVIE, is_anime(cand)) {
        (true, true) => "Anime movie",
        (true, false) => "Regular movie",
        (false, true) => "Anime TV",
        (false, false) => "Regular TV",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryIssue {
    Empty,
    YearOnly,
    TooLong,
    NoTitleCharacters,
}

impl QueryIssue {
    #[must_use]
    pub fn message(self) -> &'static str {
        match self {
            QueryIssue::Empty => "Type a title to search.",
            QueryIssue::YearOnly => "Add a title - a year on its own has nothing to search for.",
            QueryIssue::TooLong => "That is longer than 128 characters - shorten the title.",
            QueryIssue::NoTitleCharacters => "Add at least one letter or digit.",
        }
    }
}

#[must_use]
pub fn query_issue(query: &str) -> Option<QueryIssue> {
    if query.chars().count() > MAX_QUERY_CHARS {
        return Some(QueryIssue::TooLong);
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Some(QueryIssue::Empty);
    }
    let (title, year) = crate::window::parse_title_year(trimmed);
    if title.trim().is_empty() && year > 0 {
        return Some(QueryIssue::YearOnly);
    }
    if !title.chars().any(char::is_alphanumeric) {
        return Some(QueryIssue::NoTitleCharacters);
    }
    None
}

#[derive(Clone, Debug, Default)]
pub struct MediaPicker {
    pub query: String,
    pub filter: KindFilter,
    pub local: Option<LocalEvidence>,
    pub candidates: Vec<Candidate>,
    pub selected: usize,
    pub top: usize,
    pub busy: bool,
    pub searched: bool,
    pub open: bool,
    pub status: String,
    pub generation: u64,
    pub picked: Option<String>,
}

impl MediaPicker {
    #[must_use]
    pub fn parsed(&self) -> (String, i32) {
        crate::window::parse_title_year(&self.query)
    }

    #[must_use]
    pub fn query_len(&self) -> usize {
        self.query.chars().count()
    }

    #[must_use]
    pub fn counter_text(&self) -> String {
        format!("{}/{}", self.query_len(), MAX_QUERY_CHARS)
    }

    #[must_use]
    pub fn accepts_more(&self) -> bool {
        self.query_len() < MAX_QUERY_CHARS
    }

    #[must_use]
    pub fn search_allowed(&self) -> bool {
        !self.busy && query_issue(&self.query).is_none()
    }

    #[must_use]
    pub fn selected_candidate(&self) -> Option<&Candidate> {
        self.candidates.get(self.selected)
    }

    pub fn pick_row(&mut self, key: String) {
        self.picked = Some(key);
    }

    fn invalidate_results(&mut self) {
        self.generation += 1;
        self.busy = false;
        self.candidates.clear();
        self.selected = 0;
        self.top = 0;
        self.open = false;
        self.searched = false;
        self.status.clear();
        self.picked = None;
    }

    pub fn set_query(&mut self, query: String) {
        if self.query == query {
            return;
        }
        self.query = query;
        self.invalidate_results();
    }

    pub fn set_filter(&mut self, filter: KindFilter) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        self.invalidate_results();
    }

    pub fn set_local(&mut self, local: Option<LocalEvidence>) {
        self.local = local;
    }

    pub fn begin_search(&mut self) -> Option<(u64, String, i32, KindFilter)> {
        if !self.search_allowed() {
            return None;
        }
        let (title, year) = self.parsed();
        self.invalidate_results();
        self.busy = true;
        self.status = "Searching\u{2026}".to_string();
        Some((self.generation, title, year, self.filter))
    }

    pub fn finish_search(&mut self, generation: u64, rows: Vec<Candidate>) -> bool {
        self.push_search(generation, rows) && self.finish_search_now(generation)
    }

    pub fn push_search(&mut self, generation: u64, rows: Vec<Candidate>) -> bool {
        if generation != self.generation {
            return false;
        }
        if !self.busy {
            return false;
        }
        self.searched = true;
        if rows.is_empty() {
            return true;
        }
        let (title, year) = self.parsed();
        let existing = std::mem::take(&mut self.candidates);
        let mut merged = merge_candidates_evidenced(
            &title,
            year,
            None,
            self.local.as_ref(),
            vec![existing, rows],
        );
        merged.truncate(metadata::search::SEARCH_LIMIT);
        self.candidates = merged;
        if let Some(picked) = self.picked.as_deref()
            && let Some(pos) = self
                .candidates
                .iter()
                .position(|cand| crate::window::picked_row_key(cand) == picked)
        {
            self.selected = pos;
        } else if self.selected >= self.candidates.len() {
            self.selected = 0;
        }
        if self.candidates.is_empty() {
            self.top = 0;
        } else {
            self.top = self.selected.min(self.candidates.len() - 1);
        }
        self.open = !self.candidates.is_empty();
        self.status = format!("{} so far\u{2026}", match_count(self.candidates.len()));
        true
    }

    pub fn finish_search_now(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.busy = false;
        self.searched = true;
        self.open = !self.candidates.is_empty();
        let (title, year) = self.parsed();
        let asked = if year > 0 {
            format!("{title} ({year})")
        } else {
            title.clone()
        };
        self.status = if self.candidates.is_empty() {
            format!("No matches for \"{asked}\". Try a shorter title or add the year.")
        } else {
            format!("{} for \"{asked}\"", match_count(self.candidates.len()))
        };
        true
    }

    pub fn fail_search(&mut self, generation: u64) -> bool {
        if generation != self.generation {
            return false;
        }
        self.busy = false;
        self.searched = true;
        self.candidates.clear();
        self.selected = 0;
        self.top = 0;
        self.open = false;
        self.status = crate::window::FIX_MATCH_ERROR.to_string();
        true
    }

    pub fn close_results(&mut self) {
        self.open = false;
    }
}

#[must_use]
pub fn picker_provider_rank(provider: &str) -> usize {
    let provider = provider.trim().to_ascii_lowercase();
    KindFilter::All
        .providers()
        .iter()
        .position(|known| *known == provider)
        .unwrap_or(KindFilter::All.providers().len())
}

/// Picker tier for a year-qualified query: exact normalized title with the
/// exact year first, exact title with a wrong or unknown year next, then
/// everything else.
#[must_use]
pub fn picker_year_tier(query: &str, year: i32, cand: &Candidate) -> u8 {
    let wanted = metadata_core::match_::normalize_title(query);
    let exact = !wanted.is_empty() && wanted == metadata_core::match_::normalize_title(&cand.title);
    if exact && cand.year == year {
        0
    } else if exact {
        1
    } else {
        2
    }
}

fn rank_picker_year_rows(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    evidence: Option<metadata::search::LocalRankEvidence<'_>>,
    rows: Vec<Candidate>,
) -> Vec<Candidate> {
    let mut tiers: [Vec<(usize, usize, Candidate)>; 2] = [Vec::new(), Vec::new()];
    let mut rest: Vec<Candidate> = Vec::new();
    for (index, cand) in rows.into_iter().enumerate() {
        let tier = picker_year_tier(query, year, &cand);
        if tier < 2 {
            tiers[tier as usize].push((picker_provider_rank(&cand.provider), index, cand));
        } else {
            rest.push(cand);
        }
    }
    let mut out: Vec<Candidate> = Vec::new();
    for tier_rows in tiers {
        let mut tier_rows = tier_rows;
        tier_rows.sort_by_key(|a| (a.0, a.1));
        out.extend(tier_rows.into_iter().map(|(_, _, cand)| cand));
    }
    out.extend(metadata::search::rank_rows_with(
        query, year, prefer, evidence, rest,
    ));
    out
}
#[must_use]
pub fn merge_candidates(query: &str, passes: Vec<Vec<Candidate>>) -> Vec<Candidate> {
    merge_candidates_for(query, 0, None, passes)
}

#[must_use]
pub fn merge_candidates_for(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    passes: Vec<Vec<Candidate>>,
) -> Vec<Candidate> {
    merge_candidates_evidenced(query, year, prefer, None, passes)
}

#[must_use]
pub fn merge_candidates_evidenced(
    query: &str,
    year: i32,
    prefer: Option<Kind>,
    evidence: Option<&LocalEvidence>,
    passes: Vec<Vec<Candidate>>,
) -> Vec<Candidate> {
    let mut out: Vec<Candidate> = Vec::new();
    let mut seen: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    for pass in passes {
        for cand in pass {
            let id = (cand.provider.clone(), cand.provider_id.clone());
            if seen.insert(id) {
                out.push(cand);
            }
        }
    }
    let out = if year > 0 {
        rank_picker_year_rows(
            query,
            year,
            prefer,
            evidence
                .filter(|evidence| evidence.applies())
                .map(LocalEvidence::rank_evidence),
            out,
        )
    } else {
        metadata::search::rank_rows_with(
            query,
            year,
            prefer,
            evidence
                .filter(|evidence| evidence.applies())
                .map(LocalEvidence::rank_evidence),
            out,
        )
    };
    metadata::merge_same_work(out)
}

#[must_use]
pub fn matched_kind_is_movie(cand: &Candidate) -> bool {
    cand.kind == Kind::MOVIE
}

pub(crate) fn match_count(n: usize) -> String {
    format!("{n} match{}", if n == 1 { "" } else { "es" })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MediaShape {
    #[default]
    Movie,
    Series,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClassHint {
    Anime,
    Regular,
    #[default]
    Unknown,
}

const ANIME_DIRS: &[&str] = &["anime", "animes"];
const REGULAR_DIRS: &[&str] = &["movies", "films", "tv", "shows", "series"];

pub const DETECT_SHAPE_CAP: usize = 500;

fn has_episode_pattern(file_name: &str) -> bool {
    let lower = file_name.to_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .collect();
    for (i, token) in tokens.iter().enumerate() {
        let next_is_number = tokens
            .get(i + 1)
            .is_some_and(|next| !next.is_empty() && next.bytes().all(|b| b.is_ascii_digit()));
        if (*token == "season" || *token == "episode" || *token == "ep") && next_is_number {
            return true;
        }
        if let Some(digits) = token.strip_prefix('s')
            && !digits.is_empty()
            && digits.len() <= 2
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
        if let Some(digits) = token.strip_prefix('e')
            && !digits.is_empty()
            && digits.len() <= 4
            && digits.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
        if let Some((left, right)) = token.split_once('x')
            && !left.is_empty()
            && !right.is_empty()
            && left.bytes().all(|b| b.is_ascii_digit())
            && right.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    false
}

#[must_use]
pub fn classify_siblings(file_name: &str, siblings: &[String]) -> MediaShape {
    let cleaned = titleclean::clean(file_name);
    if !cleaned.episode_tag.trim().is_empty() || has_episode_pattern(file_name) {
        return MediaShape::Series;
    }
    let want = cleaned.title.trim().to_lowercase();
    if want.is_empty() {
        return MediaShape::Movie;
    }
    for sibling in siblings {
        if sibling.eq_ignore_ascii_case(file_name) {
            continue;
        }
        let cleaned = titleclean::clean(sibling);
        if cleaned.episode_tag.trim().is_empty() {
            continue;
        }
        if cleaned.title.trim().to_lowercase() == want {
            return MediaShape::Series;
        }
    }
    MediaShape::Movie
}

#[must_use]
pub fn detect_shape(path: &str) -> MediaShape {
    let file = std::path::Path::new(path);
    let Some(name) = file.file_name().and_then(std::ffi::OsStr::to_str) else {
        return MediaShape::Movie;
    };
    if metadata_core::context::context_from_path(path).1 > 0 {
        return MediaShape::Series;
    }
    let Some(dir) = file.parent() else {
        return classify_siblings(name, &[]);
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return classify_siblings(name, &[]);
    };
    let mut siblings: Vec<String> = Vec::new();
    for entry in entries.take(DETECT_SHAPE_CAP).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_video_name(name) {
            continue;
        }
        siblings.push(name.to_string());
    }
    classify_siblings(name, &siblings)
}

#[must_use]
pub fn detect_class(path: &str) -> ClassHint {
    let mut regular = false;
    for component in std::path::Path::new(path).components() {
        let Some(text) = component.as_os_str().to_str() else {
            continue;
        };
        let word = text.trim().to_lowercase();
        if ANIME_DIRS.iter().any(|dir| word.contains(dir)) {
            return ClassHint::Anime;
        }
        if REGULAR_DIRS.contains(&word.as_str()) {
            regular = true;
        }
    }
    if regular {
        ClassHint::Regular
    } else {
        ClassHint::Unknown
    }
}

#[must_use]
pub fn auto_filter(shape: MediaShape, class: ClassHint) -> KindFilter {
    match (class, shape) {
        (ClassHint::Anime, MediaShape::Series) => KindFilter::AnimeSeries,
        (ClassHint::Anime, MediaShape::Movie) => KindFilter::AnimeMovies,
        (ClassHint::Regular, MediaShape::Series) => KindFilter::Series,
        (ClassHint::Regular, MediaShape::Movie) => KindFilter::Movies,
        (ClassHint::Unknown, _) => KindFilter::All,
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalEvidence {
    pub show: String,
    pub sibling_prefix: String,
    pub season: i64,
    pub season_extent: i32,
    pub season_files: usize,
    pub show_files: usize,
    pub episode_title: String,
    pub shape: MediaShape,
    pub class: ClassHint,
}

impl LocalEvidence {
    #[must_use]
    pub fn from_path(path: &str) -> Self {
        let (raw_show, season) = metadata_core::context::context_from_path(path);
        let folder_show = {
            let cleaned = titleclean::clean(&raw_show).title.trim().to_string();
            if cleaned.is_empty() {
                raw_show.trim().to_string()
            } else {
                cleaned
            }
        };
        let sibling_prefix = sibling_prefix(path);
        let show = if folder_show.is_empty() {
            sibling_prefix.clone()
        } else {
            folder_show
        };
        let mut season_budget = DETECT_SHAPE_CAP;
        let season_files = count_videos(
            std::path::Path::new(path).parent(),
            false,
            0,
            &mut season_budget,
        );
        let show_files = count_show_tree(path);
        let episode_title = std::path::Path::new(path)
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .map(|name| titleclean::clean(name).episode_name.trim().to_string())
            .unwrap_or_default();
        Self {
            show,
            sibling_prefix,
            season,
            season_extent: season_extent(path).max(i32::try_from(season).unwrap_or(0)),
            season_files,
            show_files,
            episode_title,
            shape: detect_shape(path),
            class: detect_class(path),
        }
    }

    #[must_use]
    pub fn local_count(&self) -> usize {
        self.season_files
    }

    #[must_use]
    pub fn applies(&self) -> bool {
        self.shape == MediaShape::Series && self.season_files >= 3
    }

    #[must_use]
    pub fn rank_evidence(&self) -> metadata::search::LocalRankEvidence<'_> {
        metadata::search::LocalRankEvidence {
            show: &self.show,
            sibling_prefix: &self.sibling_prefix,
            local_count: self.local_count(),
            season_extent: self.season_extent,
        }
    }
}

#[must_use]
pub fn local_evidence(path: &str) -> LocalEvidence {
    LocalEvidence::from_path(path)
}

fn sibling_prefix(path: &str) -> String {
    let Some(parent) = std::path::Path::new(path).parent() else {
        return String::new();
    };
    let Ok(entries) = std::fs::read_dir(parent) else {
        return String::new();
    };
    let mut titles: Vec<Vec<String>> = Vec::new();
    for entry in entries.take(DETECT_SHAPE_CAP).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_video_name(name) {
            continue;
        }
        let cleaned = titleclean::clean(name).title;
        let normalized = metadata_core::match_::normalize_title(&cleaned);
        let tokens: Vec<String> = normalized.split_whitespace().map(str::to_string).collect();
        if !tokens.is_empty() {
            titles.push(tokens);
        }
    }
    if titles.len() < 2 {
        return String::new();
    }
    let first = &titles[0];
    let mut shared = first.len();
    for other in &titles[1..] {
        let mut at = 0;
        while at < shared && at < other.len() && first[at] == other[at] {
            at += 1;
        }
        shared = at;
    }
    if shared == 0 {
        String::new()
    } else {
        first[..shared].join(" ")
    }
}

fn season_extent(path: &str) -> i32 {
    let mut extent = 0;
    for component in path.split(['\\', '/']) {
        extent = extent.max(season_marker(component));
    }
    extent
}

fn season_marker(component: &str) -> i32 {
    let bytes = component.as_bytes();
    let mut best = 0;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at..].starts_with(b"season") {
            let mut cursor = at + "season".len();
            while cursor < bytes.len() && !bytes[cursor].is_ascii_digit() {
                cursor += 1;
            }
            if let Some((first, end)) = digits(bytes, cursor) {
                best = best.max(first);
                let mut tail = end;
                while tail < bytes.len()
                    && (bytes[tail] == b' ' || bytes[tail] == b'-' || bytes[tail] == b'_')
                {
                    tail += 1;
                }
                if bytes[tail..].starts_with(b"season") {
                    tail += "season".len();
                    while tail < bytes.len() && !bytes[tail].is_ascii_digit() {
                        tail += 1;
                    }
                }
                if let Some((last, _)) = digits(bytes, tail) {
                    best = best.max(last);
                }
                at = end;
                continue;
            }
        }
        if (bytes[at] == b's' || bytes[at] == b'S')
            && (at == 0 || !bytes[at - 1].is_ascii_alphanumeric())
            && at + 1 < bytes.len()
            && bytes[at + 1].is_ascii_digit()
            && let Some((first, end)) = digits(bytes, at + 1)
        {
            best = best.max(first);
            let mut tail = end;
            while tail < bytes.len()
                && (bytes[tail] == b' ' || bytes[tail] == b'-' || bytes[tail] == b'_')
            {
                tail += 1;
            }
            if tail < bytes.len() && (bytes[tail] == b's' || bytes[tail] == b'S') {
                tail += 1;
            }
            if let Some((last, _)) = digits(bytes, tail) {
                best = best.max(last);
            }
            at = end;
            continue;
        }
        at += 1;
    }
    best
}

fn digits(bytes: &[u8], mut at: usize) -> Option<(i32, usize)> {
    let start = at;
    let mut value: i64 = 0;
    while at < bytes.len() && bytes[at].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add(i64::from(bytes[at] - b'0'));
        at += 1;
        if value > 10_000 {
            break;
        }
    }
    if at == start {
        None
    } else {
        Some((i32::try_from(value).unwrap_or(i32::MAX), at))
    }
}

fn is_season_folder(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name.starts_with("season ")
        || (name.len() >= 2 && name.as_bytes()[0] == b's' && name.as_bytes()[1].is_ascii_digit())
}

fn count_videos(
    dir: Option<&std::path::Path>,
    recursive: bool,
    depth: usize,
    budget: &mut usize,
) -> usize {
    let Some(dir) = dir else {
        return 0;
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut count = 0;
    for entry in entries.flatten() {
        if *budget == 0 || depth > 3 {
            break;
        }
        let path = entry.path();
        if path.is_file() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if is_video_name(name) {
                count += 1;
                *budget = budget.saturating_sub(1);
            }
        } else if recursive && path.is_dir() {
            count += count_videos(Some(&path), true, depth + 1, budget);
        }
    }
    count
}

fn count_show_tree(path: &str) -> usize {
    let Some(parent) = std::path::Path::new(path).parent() else {
        return 0;
    };
    let parent_name = parent
        .file_name()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("");
    let (root, recursive) = if is_season_folder(parent_name) {
        (parent.parent().unwrap_or(parent), true)
    } else if has_season_subdir(parent) {
        (parent, true)
    } else {
        (parent, false)
    };
    let mut budget = DETECT_SHAPE_CAP;
    count_videos(Some(root), recursive, 0, &mut budget)
}

fn has_season_subdir(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.take(64).flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name.to_str().is_some_and(is_season_folder) {
            return true;
        }
    }
    false
}

fn is_video_name(name: &str) -> bool {
    let ext = std::path::Path::new(name)
        .extension()
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("")
        .to_lowercase();
    matches!(
        ext.as_str(),
        "mkv" | "mp4" | "avi" | "m4v" | "mov" | "wmv" | "ts" | "flv" | "webm" | "mpg" | "mpeg"
    )
}

#[must_use]
pub fn provisional_override(cand: &Candidate, scope: Scope, key: String) -> Override {
    Override {
        scope,
        key,
        title: cand.title.clone(),
        year: cand.year,
        provider: cand.provider.clone(),
        provider_id: cand.provider_id.clone(),
        poster: if scope == Scope::Movie {
            String::new()
        } else {
            cand.poster.clone()
        },
        media: Some(Media {
            source: cand.provider.clone(),
            source_id: cand.provider_id.clone(),
            kind: cand.kind,
            title: cand.title.clone(),
            year: cand.year,
            artwork: cand.poster.clone(),
            synopsis: cand.synopsis.clone(),
            genres: cand.genres.clone(),
            length: cand.length.clone(),
            ..Media::default()
        }),
        episodes: Vec::new(),
        created_at_ms: metadata::overrides::now_ms(),
    }
}

#[cfg(test)]
mod tests {
    use metadata::Candidate;
    use metadata::Scope;
    use metadata_core::types::Kind;

    use super::provisional_override;

    fn series_candidate() -> Candidate {
        Candidate {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            provider: "tvmaze".to_string(),
            provider_id: "169".to_string(),
            poster: "https://art/show-picked.jpg".to_string(),
            synopsis: "A show about a show.".to_string(),
            genres: "Drama".to_string(),
            length: "45 min".to_string(),
            episode_count: 3,
        }
    }

    fn movie_candidate() -> Candidate {
        Candidate {
            kind: Kind::MOVIE,
            title: "Dune: Part Two".to_string(),
            year: 2024,
            provider: "cinemeta".to_string(),
            provider_id: "tt15239678".to_string(),
            poster: "https://art/dune-search.jpg".to_string(),
            synopsis: "Paul Atreides unites with the Fremen.".to_string(),
            genres: "Sci-Fi . Adventure".to_string(),
            length: "2h 46m".to_string(),
            episode_count: 0,
        }
    }

    #[test]
    fn year_qualified_picker_puts_exact_title_and_year_first_jw_before_cinemeta() {
        use super::{Candidate, Kind, merge_candidates_for};

        let cand = |title: &str, year: i32, provider: &str, id: &str| Candidate {
            kind: Kind::MOVIE,
            title: title.to_string(),
            year,
            provider: provider.to_string(),
            provider_id: id.to_string(),
            poster: format!("https://example.com/{id}.jpg"),
            synopsis: String::new(),
            genres: String::new(),
            length: "109m".to_string(),
            episode_count: 0,
        };
        let older = cand("Obsession", 1976, "cinemeta", "tt-older");
        let cop = cand("Obsession Cop", 2026, "cinemeta", "tt-cop");
        let mut unknown_year = cand("Obsession", 0, "imdb", "tt-unknown");
        unknown_year.kind = Kind::SERIES; // series kind keeps it from splicing into the movie row
        let jw = cand("Obsession", 2026, "justwatch", "jw-2026");
        let same_year_cinemeta = cand("Obsession", 2026, "cinemeta", "tt-2026");

        let merged = merge_candidates_for(
            "Obsession",
            2026,
            None,
            vec![vec![older, cop, unknown_year, jw, same_year_cinemeta]],
        );

        assert_eq!(
            merged[0].provider, "justwatch",
            "exact title + exact year tier first, JustWatch before Cinemeta: {merged:?}"
        );
        assert_eq!(merged[0].provider_id, "jw-2026");
        assert_eq!(merged[0].year, 2026);
        assert_eq!(
            merged[1].year, 1976,
            "exact title with a wrong year sits below the exact-year tier"
        );
        assert_eq!(
            merged[2].provider, "imdb",
            "exact title with an unknown year is in the same below tier, provider order inside it"
        );
        assert_eq!(
            merged[3].title, "Obsession Cop",
            "non-exact titles rank last"
        );
        assert_eq!(
            merged.len(),
            4,
            "the two 2026 Obsessions splice into one work"
        );
    }
    #[test]
    fn closeness_puts_the_exact_work_first_regardless_of_year() {
        use super::{merge_candidates, merge_candidates_for};

        let riff = Candidate {
            kind: Kind::MOVIE,
            title: "Rifftrax: Avengers: Endgame".to_string(),
            year: 2020,
            provider: "tvmaze".to_string(),
            provider_id: "riff-1".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        let real = Candidate {
            kind: Kind::MOVIE,
            title: "Avengers: Endgame".to_string(),
            year: 2019,
            provider: "cinemeta".to_string(),
            provider_id: "tt4154796".to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        for merged in [
            merge_candidates("avengers - endgame", vec![vec![riff.clone(), real.clone()]]),
            merge_candidates_for(
                "avengers - endgame",
                0,
                None,
                vec![vec![riff.clone()], vec![real.clone()]],
            ),
        ] {
            assert_eq!(
                merged[0].title, "Avengers: Endgame",
                "the exact normalized title is the strongest signal: {merged:?}"
            );
            assert_eq!(merged[0].provider_id, "tt4154796");
        }
        let merged = merge_candidates_for("avengers - endgame", 2019, None, vec![vec![riff, real]]);
        assert_eq!(merged[0].year, 2019);
    }

    #[test]
    fn a_series_file_keeps_movie_answers_ranked_below_shows() {
        use super::{Candidate, merge_candidates_for};

        let cand = |kind: Kind, id: &str| Candidate {
            kind,
            title: "Dune".to_string(),
            year: 0,
            provider: "cinemeta".to_string(),
            provider_id: id.to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        let show = cand(Kind::SERIES, "tt-show");
        let film = cand(Kind::MOVIE, "tt-film");
        let with_prior = merge_candidates_for(
            "Dune",
            0,
            Some(Kind::SERIES),
            vec![vec![film.clone(), show.clone()]],
        );
        assert_eq!(with_prior.len(), 2, "no kind is filtered out");
        assert_eq!(
            with_prior[0].kind,
            Kind::SERIES,
            "the shape prior lifts the show"
        );
        let no_prior = merge_candidates_for("Dune", 0, None, vec![vec![film, show]]);
        assert_eq!(
            no_prior[0].kind,
            Kind::MOVIE,
            "without a prior, arrival order holds"
        );
    }

    #[test]
    fn universal_scope_runs_both_kinds_in_the_ranks_provider_order() {
        use super::KindFilter;

        assert_eq!(
            KindFilter::All.kinds(),
            [Kind::SERIES, Kind::MOVIE],
            "every search asks both kind-scoped chains"
        );
        assert_eq!(
            KindFilter::All.providers(),
            &[
                "tvmaze",
                "anilist",
                "tenrai",
                "kitsu",
                "bangumi",
                "animeschedule",
                "justwatch",
                "cinemeta",
                "imdb"
            ],
            "JustWatch runs before Cinemeta for movies"
        );
    }

    #[test]
    fn media_picker_keeps_one_query_and_rejects_a_stale_generation() {
        use super::MediaPicker;

        let mut picker = MediaPicker::default();
        picker.set_query("Dune 2021".to_string());
        assert_eq!(picker.parsed(), ("Dune".to_string(), 2021));
        assert_eq!(
            picker.filter,
            super::KindFilter::All,
            "the main search defaults to All types, never to a stale kind"
        );
        let (generation, title, year, want) = picker.begin_search().expect("search starts");
        assert_eq!(
            (title.as_str(), year, want),
            ("Dune", 2021, super::KindFilter::All)
        );
        assert!(picker.busy);
        assert!(
            !picker.finish_search(generation + 1, Vec::new()),
            "stale result rejected"
        );
        assert!(
            picker.busy,
            "a stale result must not clear the running state"
        );
        let cand = Candidate {
            kind: Kind::MOVIE,
            title: "Dune".to_string(),
            year: 2021,
            provider: "cinemeta".to_string(),
            provider_id: "tt1".to_string(),
            poster: "https://example.com/dune.jpg".to_string(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count: 0,
        };
        assert!(picker.finish_search(generation, vec![cand]));
        assert!(picker.open && !picker.busy);
        assert_eq!(picker.status, "1 match for \"Dune (2021)\"");
        picker.set_filter(super::KindFilter::Movies);
        assert_eq!(picker.filter, super::KindFilter::Movies);
        assert!(picker.candidates.is_empty() && !picker.open);
        picker.set_query("Dune: Part Two 2024".to_string());
        assert_eq!(picker.parsed(), ("Dune: Part Two".to_string(), 2024));
    }

    #[test]
    fn scope_change_during_an_in_flight_search_cannot_publish_stale_results() {
        use super::{KindFilter, MediaPicker};

        let mut picker = MediaPicker::default();
        picker.set_query("Dune".to_string());
        let (generation, ..) = picker.begin_search().expect("search starts");
        assert!(picker.busy, "the job is running");
        picker.set_filter(KindFilter::Movies);
        assert!(!picker.busy, "the abandoned job no longer blocks Search");
        assert!(
            !picker.finish_search(generation, vec![movie_candidate()]),
            "the old scope's completion must be refused"
        );
        assert!(
            picker.candidates.is_empty() && !picker.open && !picker.searched,
            "no stale row can populate the list"
        );
        let (next, _, _, want) = picker.begin_search().expect("search starts again");
        assert_eq!(want, KindFilter::Movies, "the new scope is what is asked");
        assert!(
            next > generation,
            "the generation moved past the abandoned job"
        );
        assert!(picker.finish_search(next, vec![movie_candidate()]));
        assert_eq!(picker.candidates.len(), 1);
        let (stale, ..) = picker.begin_search().expect("search starts");
        picker.set_query("Dune: Part Two".to_string());
        assert!(
            !picker.finish_search(stale, vec![movie_candidate()]),
            "a completion for the old query is refused after the text changed"
        );
    }

    #[test]
    fn an_explicit_pick_is_cleared_by_a_query_edit_scope_change_or_new_search() {
        use super::{KindFilter, MediaPicker};

        let key = "cinemeta:tt15239678".to_string();
        let mut picker = MediaPicker::default();
        picker.set_query("Dune".to_string());
        let (generation, ..) = picker.begin_search().expect("search starts");
        assert!(picker.finish_search(generation, vec![movie_candidate()]));

        picker.pick_row(key.clone());
        assert_eq!(picker.picked.as_deref(), Some(key.as_str()));

        picker.set_filter(KindFilter::Movies);
        assert_eq!(picker.picked, None, "a scope change drops the pick");

        picker.pick_row(key.clone());
        picker.set_query("Dune 2021".to_string());
        assert_eq!(picker.picked, None, "a query edit drops the pick");

        let (generation, ..) = picker.begin_search().expect("search starts");
        assert!(picker.finish_search(generation, Vec::new()));
        picker.pick_row(key.clone());
        let (generation, ..) = picker.begin_search().expect("search starts");
        assert_eq!(picker.picked, None, "a new search drops the pick");
        assert!(picker.finish_search(generation, vec![movie_candidate()]));
        assert_eq!(picker.picked, None, "the fresh list carries no pick");
    }

    #[test]
    fn query_issue_names_empty_year_only_long_and_malformed_queries() {
        use super::{KindFilter, MediaPicker, QueryIssue, query_issue};

        assert_eq!(query_issue(""), Some(QueryIssue::Empty));
        assert_eq!(query_issue("   "), Some(QueryIssue::Empty));
        assert_eq!(query_issue("2024"), Some(QueryIssue::YearOnly));
        assert_eq!(query_issue(" 1999 "), Some(QueryIssue::YearOnly));
        assert_eq!(query_issue("%%%"), Some(QueryIssue::NoTitleCharacters));
        assert_eq!(query_issue("Dune"), None);
        assert_eq!(query_issue("Dune 2021"), None);
        assert_eq!(query_issue("1899"), None, "1899 is a title, not a year");
        let long: String = "a".repeat(super::MAX_QUERY_CHARS);
        assert_eq!(query_issue(&long), None, "exactly the cap is accepted");
        let over: String = "a".repeat(super::MAX_QUERY_CHARS + 1);
        assert_eq!(query_issue(&over), Some(QueryIssue::TooLong));
        for (query, issue) in [
            ("", QueryIssue::Empty),
            ("2024", QueryIssue::YearOnly),
            ("%%%", QueryIssue::NoTitleCharacters),
        ] {
            let mut p = MediaPicker::default();
            p.set_query(query.to_string());
            assert!(!p.search_allowed(), "{query:?} must not search");
            assert!(!issue.message().is_empty());
            assert_eq!(p.filter, KindFilter::All);
        }
    }

    #[test]
    fn mixed_search_merges_both_kinds_and_keeps_kind_truthful() {
        use super::{KindFilter, merge_candidates};

        assert_eq!(KindFilter::All.kinds(), &[Kind::SERIES, Kind::MOVIE]);
        assert_eq!(KindFilter::Series.kinds(), &[Kind::SERIES]);
        assert_eq!(KindFilter::Movies.kinds(), &[Kind::MOVIE]);
        assert_eq!(KindFilter::AnimeSeries.kinds(), &[Kind::SERIES]);
        assert_eq!(KindFilter::AnimeMovies.kinds(), &[Kind::MOVIE]);
        assert!(KindFilter::All.includes(Kind::MOVIE) && KindFilter::All.includes(Kind::SERIES));
        assert!(!KindFilter::Movies.includes(Kind::SERIES));
        assert_eq!(
            KindFilter::All.providers(),
            &[
                "tvmaze",
                "anilist",
                "tenrai",
                "kitsu",
                "bangumi",
                "animeschedule",
                "justwatch",
                "cinemeta",
                "imdb"
            ],
            "All runs both chains in one query"
        );

        let series = vec![Candidate {
            kind: Kind::SERIES,
            title: "Dune: Prophecy".to_string(),
            year: 2024,
            provider: "tvmaze".to_string(),
            provider_id: "tvmaze-1".to_string(),
            poster: String::new(),
            synopsis: "The Bene Gesserit origin.".to_string(),
            genres: String::new(),
            length: String::new(),
            episode_count: 6,
        }];
        let movies = vec![
            Candidate {
                kind: Kind::MOVIE,
                title: "Dune".to_string(),
                year: 2021,
                provider: "cinemeta".to_string(),
                provider_id: "tt1160419".to_string(),
                poster: String::new(),
                synopsis: String::new(),
                genres: String::new(),
                length: String::new(),
                episode_count: 0,
            },
            Candidate {
                kind: Kind::MOVIE,
                title: "Dune".to_string(),
                year: 1984,
                provider: "cinemeta".to_string(),
                provider_id: "tt0087182".to_string(),
                poster: String::new(),
                synopsis: String::new(),
                genres: String::new(),
                length: String::new(),
                episode_count: 0,
            },
        ];
        let merged = merge_candidates("Dune", vec![series, movies]);
        assert_eq!(merged.len(), 3, "every leg's rows survive the merge");
        assert_eq!(merged[0].year, 2021, "exact title, newest year first");
        assert_eq!(merged[1].year, 1984);
        assert_eq!(merged[2].title, "Dune: Prophecy");
        assert!(
            merged.iter().any(|c| c.kind == Kind::SERIES)
                && merged.iter().any(|c| c.kind == Kind::MOVIE),
            "an All-types search returns both kinds in one list"
        );

        let again = merge_candidates(
            "Dune",
            vec![vec![merged[0].clone()], vec![merged[0].clone()]],
        );
        assert_eq!(again.len(), 1, "provider+provider_id de-duplicates");
    }

    #[test]
    fn failed_search_is_its_own_state_and_keeps_the_query() {
        use super::MediaPicker;

        let mut p = MediaPicker::default();
        p.set_query("Dune".to_string());
        let (generation, ..) = p.begin_search().expect("search starts");
        assert!(p.fail_search(generation));
        assert!(!p.busy && !p.open && p.candidates.is_empty());
        assert_eq!(p.status, crate::window::FIX_MATCH_ERROR);
        assert_eq!(p.query, "Dune", "a failure never eats what was typed");
        assert!(!p.fail_search(generation + 1), "a stale failure is ignored");
    }

    #[test]
    fn series_candidate_yields_provisional_series_override_without_network() {
        let cand = series_candidate();
        let over = provisional_override(&cand, Scope::Series, "M:\\2SERIES\\Show".to_string());
        assert_eq!(over.scope, Scope::Series);
        assert_eq!(over.key, "M:\\2SERIES\\Show");
        assert_eq!(over.title, "Show");
        assert_eq!(over.year, 2008);
        assert_eq!(over.provider, "tvmaze");
        assert_eq!(over.provider_id, "169");
        assert_eq!(over.poster, "https://art/show-picked.jpg");
        let media = over.media.as_ref().expect("the candidate snapshot rides");
        assert_eq!(media.source, "tvmaze");
        assert_eq!(media.source_id, "169");
        assert_eq!(media.kind, Kind::SERIES);
        assert_eq!(media.title, "Show");
        assert_eq!(media.year, 2008);
        assert_eq!(media.artwork, "https://art/show-picked.jpg");
        assert_eq!(media.synopsis, "A show about a show.");
        assert_eq!(media.genres, "Drama");
        assert_eq!(media.length, "45 min");
        assert!(over.episodes.is_empty(), "provisional: no episode table");
        assert!(over.created_at_ms > 0, "the provisional latch is stamped");
    }

    #[test]
    fn movie_candidate_carries_no_poster_like_a_pinned_movie() {
        let cand = movie_candidate();
        let over = provisional_override(
            &cand,
            Scope::Movie,
            "D:\\Films\\Dune Part Two.mkv".to_string(),
        );
        assert_eq!(over.scope, Scope::Movie);
        assert_eq!(over.title, "Dune: Part Two");
        assert_eq!(over.year, 2024);
        assert_eq!(over.provider, "cinemeta");
        assert_eq!(over.provider_id, "tt15239678");
        assert!(
            over.poster.is_empty(),
            "a movie renders from its media snapshot, never the candidate cover"
        );
        let media = over.media.as_ref().expect("the candidate snapshot rides");
        assert_eq!(media.kind, Kind::MOVIE);
        assert_eq!(media.artwork, "https://art/dune-search.jpg");
        assert_eq!(media.synopsis, "Paul Atreides unites with the Fremen.");
        assert_eq!(media.genres, "Sci-Fi . Adventure");
        assert_eq!(media.length, "2h 46m");
        assert!(over.episodes.is_empty());
        assert!(over.created_at_ms > 0);
    }

    #[test]
    fn key_and_scope_pass_through_exactly() {
        let cand = series_candidate();
        let key = "M:/2SERIES/Show".to_string();
        let over = provisional_override(&cand, Scope::Season, key.clone());
        assert_eq!(over.scope, Scope::Season);
        assert_eq!(over.key, key, "key passes through byte-for-byte");
        assert_eq!(over.poster, "https://art/show-picked.jpg");
        assert!(over.media.is_some(), "the candidate snapshot rides");
        assert!(over.episodes.is_empty(), "provisional: no episode table");
        assert!(over.created_at_ms > 0);
    }

    #[test]
    fn anime_is_a_provider_class_and_the_five_scopes_partition_the_rows() {
        use super::{KindFilter, category_label, is_anime};
        let anime_series = Candidate {
            kind: Kind::SERIES,
            title: "Cyberpunk: Edgerunners".to_string(),
            year: 2022,
            provider: "anilist".to_string(),
            provider_id: "120377".to_string(),
            poster: String::new(),
            synopsis: "A street kid in Night City.".to_string(),
            genres: "Action".to_string(),
            length: "25 min".to_string(),
            episode_count: 10,
        };
        let anime_movie = Candidate {
            kind: Kind::MOVIE,
            title: "Akira".to_string(),
            year: 1988,
            provider: "kitsu".to_string(),
            provider_id: "1".to_string(),
            poster: String::new(),
            synopsis: "Neo-Tokyo, 2019.".to_string(),
            genres: "Sci-Fi".to_string(),
            length: "2h 4m".to_string(),
            episode_count: 0,
        };
        let tv_series = series_candidate();
        let movie = movie_candidate();
        assert!(is_anime(&anime_series) && is_anime(&anime_movie));
        assert!(!is_anime(&tv_series) && !is_anime(&movie));
        assert_eq!(category_label(&anime_series), "Anime TV");
        assert_eq!(category_label(&anime_movie), "Anime movie");
        assert_eq!(category_label(&tv_series), "Regular TV");
        assert_eq!(category_label(&movie), "Regular movie");
        let rows = [&anime_series, &anime_movie, &tv_series, &movie];
        let count = |f: KindFilter| rows.iter().filter(|c| f.includes_candidate(c)).count();
        assert_eq!(count(KindFilter::All), 4, "All shows every answer");
        assert_eq!(count(KindFilter::Series), 1, "TV is regular series only");
        assert_eq!(
            count(KindFilter::Movies),
            1,
            "Movies is regular movies only"
        );
        assert_eq!(
            count(KindFilter::AnimeSeries),
            1,
            "Anime TV is the anime leg's series"
        );
        assert_eq!(
            count(KindFilter::AnimeMovies),
            1,
            "Anime Movies is the anime leg's movie"
        );
        let mut tenrai = anime_series;
        tenrai.provider = "tenrai".to_string();
        assert!(KindFilter::AnimeSeries.includes_candidate(&tenrai));
        assert!(!KindFilter::Series.includes_candidate(&tenrai));
        let mut spaced = anime_movie;
        spaced.provider = " AniList ".to_string();
        assert!(KindFilter::AnimeMovies.includes_candidate(&spaced));
        let keys: std::collections::HashSet<&str> = [
            KindFilter::All,
            KindFilter::Series,
            KindFilter::Movies,
            KindFilter::AnimeSeries,
            KindFilter::AnimeMovies,
        ]
        .iter()
        .map(|f| f.cache_key())
        .collect();
        assert_eq!(keys.len(), 5, "the preload cache keys the scopes apart");
        assert_eq!(KindFilter::All.cache_key(), "all");
        assert_eq!(KindFilter::Series.cache_key(), "tv");
        assert_eq!(KindFilter::Movies.cache_key(), "movies");
        assert_eq!(KindFilter::AnimeSeries.cache_key(), "anime-tv");
        assert_eq!(KindFilter::AnimeMovies.cache_key(), "anime-movies");
        assert_eq!(
            KindFilter::All.providers(),
            &[
                "tvmaze",
                "anilist",
                "tenrai",
                "kitsu",
                "bangumi",
                "animeschedule",
                "justwatch",
                "cinemeta",
                "imdb"
            ]
        );
        assert_eq!(
            KindFilter::Series.providers(),
            &["tvmaze", "cinemeta", "imdb"]
        );
        assert_eq!(
            KindFilter::Movies.providers(),
            &["justwatch", "cinemeta", "imdb"]
        );
        assert_eq!(
            KindFilter::AnimeSeries.providers(),
            &["anilist", "tenrai", "kitsu", "bangumi", "animeschedule"]
        );
        assert_eq!(
            KindFilter::AnimeMovies.providers(),
            &["anilist", "tenrai", "kitsu", "bangumi", "animeschedule"]
        );
        assert_eq!(
            super::search_cache_key("  Dune  ", 2021, KindFilter::Movies),
            "dune|2021|movies"
        );
        assert_ne!(
            super::search_cache_key("Dune", 2021, KindFilter::Movies),
            super::search_cache_key("Dune", 2024, KindFilter::Movies)
        );
        assert_ne!(
            super::search_cache_key("Dune", 0, KindFilter::Movies),
            super::search_cache_key("Dune", 0, KindFilter::All)
        );
    }

    #[test]
    fn auto_filter_crosses_the_folder_class_with_the_file_shape() {
        use super::{ClassHint, KindFilter, MediaShape, auto_filter, detect_class};

        assert_eq!(
            auto_filter(MediaShape::Series, ClassHint::Anime),
            KindFilter::AnimeSeries
        );
        assert_eq!(
            auto_filter(MediaShape::Movie, ClassHint::Anime),
            KindFilter::AnimeMovies
        );
        assert_eq!(
            auto_filter(MediaShape::Series, ClassHint::Regular),
            KindFilter::Series
        );
        assert_eq!(
            auto_filter(MediaShape::Movie, ClassHint::Regular),
            KindFilter::Movies
        );
        assert_eq!(
            auto_filter(MediaShape::Series, ClassHint::Unknown),
            KindFilter::All
        );
        assert_eq!(
            auto_filter(MediaShape::Movie, ClassHint::Unknown),
            KindFilter::All
        );

        assert_eq!(detect_class("M:\\Anime\\Show S01E01.mkv"), ClassHint::Anime);
        assert_eq!(detect_class("M:\\ANIMES\\Akira.mkv"), ClassHint::Anime);
        assert_eq!(
            detect_class("D:\\2ANIMES\\Cyberpunk Edgerunners\\S2\\S02E01.mkv"),
            ClassHint::Anime
        );
        assert_eq!(detect_class("M:\\Movies\\Dune.mkv"), ClassHint::Regular);
        assert_eq!(detect_class("M:\\Films\\Dune.mkv"), ClassHint::Regular);
        assert_eq!(
            detect_class("M:\\TV Shows\\Show S01E01.mkv"),
            ClassHint::Unknown
        );
        assert_eq!(detect_class("M:\\TV\\Show S01E01.mkv"), ClassHint::Regular);
        assert_eq!(
            detect_class("M:\\Series\\Show S01E01.mkv"),
            ClassHint::Regular
        );
        assert_eq!(
            detect_class("M:\\Downloads\\Show S01E01.mkv"),
            ClassHint::Unknown
        );
        assert_eq!(
            detect_class("M:\\TV\\Anime\\Show S01E01.mkv"),
            ClassHint::Anime
        );
    }

    #[test]
    fn merge_candidates_splices_one_work_into_the_ranked_row() {
        use super::merge_candidates;

        let mut tvdb = movie_candidate();
        tvdb.provider = "tvdb".to_string();
        tvdb.provider_id = "42".to_string();
        tvdb.poster = String::new();
        tvdb.synopsis = String::new();
        tvdb.genres = String::new();
        tvdb.length = String::new();
        let mut cinemeta = movie_candidate();
        cinemeta.synopsis = "Spliced synopsis.".to_string();
        cinemeta.genres = "Sci-Fi".to_string();
        let merged = merge_candidates("Dune: Part Two", vec![vec![tvdb], vec![cinemeta]]);
        assert_eq!(merged.len(), 1, "one work is one row");
        assert_eq!(
            merged[0].provider, "cinemeta",
            "the ranked row keeps its identity"
        );
        assert_eq!(merged[0].provider_id, "tt15239678");
        assert_eq!(merged[0].synopsis, "Spliced synopsis.");
        assert_eq!(merged[0].genres, "Sci-Fi");
        assert_eq!(merged[0].poster, "https://art/dune-search.jpg");
    }

    #[test]
    fn streamed_batches_fill_the_list_before_the_job_finishes() {
        use super::MediaPicker;

        let mut picker = MediaPicker::default();
        picker.set_query("Dune".to_string());
        let (generation, ..) = picker.begin_search().expect("search starts");
        assert!(picker.push_search(generation, vec![movie_candidate()]));
        assert!(picker.busy, "the job keeps running after the first batch");
        assert!(picker.open && picker.searched);
        assert_eq!(picker.candidates.len(), 1);
        assert_eq!(picker.status, "1 match so far\u{2026}");
        let duplicate = movie_candidate();
        let series = series_candidate();
        assert!(picker.push_search(generation, vec![duplicate, series.clone()]));
        assert_eq!(
            picker.candidates.len(),
            2,
            "dedupe on provider + provider id"
        );
        assert_eq!(picker.status, "2 matches so far\u{2026}");
        assert!(picker.busy, "still running");
        let show_key = crate::window::picked_row_key(&picker.candidates[1]);
        picker.selected = 1;
        picker.pick_row(show_key.clone());
        let mut older = movie_candidate();
        older.title = "Dune".to_string();
        older.provider_id = "tt1160419".to_string();
        older.year = 2019;
        assert!(picker.push_search(generation, vec![older]));
        assert_eq!(picker.candidates.len(), 3);
        assert_eq!(picker.selected, 2, "the pick moved with its row");
        assert_eq!(
            picker
                .selected_candidate()
                .map(crate::window::picked_row_key),
            Some(show_key)
        );
        assert!(picker.finish_search_now(generation));
        assert!(!picker.busy && picker.open);
        assert_eq!(picker.status, "3 matches for \"Dune\"");
        let (generation, ..) = picker.begin_search().expect("search starts");
        assert!(picker.push_search(generation, Vec::new()));
        assert!(picker.finish_search_now(generation));
        assert!(
            picker.status.starts_with("No matches for \"Dune\""),
            "{}",
            picker.status
        );
        assert!(!picker.open);
        assert!(!picker.push_search(generation + 1, vec![series]));
        assert!(!picker.finish_search_now(generation + 1));
    }

    #[test]
    fn sibling_episodes_make_a_series_and_anything_else_stays_a_movie() {
        use super::{MediaShape, classify_siblings};

        let siblings = |names: &[&str]| names.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        let cyberpunk = siblings(&[
            "Cyberpunk Edgerunners S02E01.mkv",
            "Cyberpunk Edgerunners S02E02.mkv",
            "Cyberpunk Edgerunners S02E03.mkv",
            "Cyberpunk Edgerunners S02E04.mkv",
            "Cyberpunk Edgerunners S02E05.mkv",
            "Cyberpunk Edgerunners S02E06.mkv",
            "Cyberpunk Edgerunners S02E07.mkv",
            "Cyberpunk Edgerunners S02E08.mkv",
            "Cyberpunk Edgerunners S02E09.mkv",
            "Cyberpunk Edgerunners S02E10.mkv",
        ]);
        assert_eq!(
            classify_siblings("Cyberpunk Edgerunners S02E01.mkv", &cyberpunk),
            MediaShape::Series,
            "ten episodes of one show are a series"
        );
        assert_eq!(
            classify_siblings("Dune Part Two.mkv", &siblings(&["Dune Part Two.mkv"])),
            MediaShape::Movie,
            "a single movie file is a movie"
        );
        assert_eq!(
            classify_siblings(
                "Dune Part Two.mkv",
                &siblings(&["Dune Part Two.mkv", "Arrival.mkv"])
            ),
            MediaShape::Movie,
            "two unrelated movies are still movies"
        );
        assert_eq!(
            classify_siblings(
                "Show S01E01.mkv",
                &siblings(&["Show S01E01.mkv", "Show S01E02.mkv"])
            ),
            MediaShape::Series
        );
        assert_eq!(
            classify_siblings("Show S01E01.mkv", &siblings(&["Show S01E01.mkv"])),
            MediaShape::Series,
            "the file's own episode tag is enough, even alone"
        );
        assert_eq!(
            classify_siblings("Show S1.mkv", &siblings(&["Show S1.mkv"])),
            MediaShape::Series,
            "a season tag is an episode pattern"
        );
        assert_eq!(
            classify_siblings("Show E01.mkv", &siblings(&["Show E01.mkv"])),
            MediaShape::Series,
            "a bare episode tag is an episode pattern"
        );
        assert_eq!(
            classify_siblings("Show Episode 01.mkv", &siblings(&["Show Episode 01.mkv"])),
            MediaShape::Series,
            "the spelled-out episode word is an episode pattern"
        );
        assert_eq!(
            classify_siblings("Show 1x02.mkv", &siblings(&["Show 1x02.mkv"])),
            MediaShape::Series,
            "the 1x02 form is an episode pattern"
        );
        assert_eq!(
            classify_siblings("Show.mkv", &siblings(&["Show.mkv", "Show S01E01.mkv"])),
            MediaShape::Series,
            "the episode sibling tags the folder as a series"
        );
        assert_eq!(
            classify_siblings("Show.mkv", &siblings(&["Show.mkv", "Show 2.mkv"])),
            MediaShape::Movie
        );
    }

    #[test]
    fn detect_shape_reads_the_real_folder_and_ignores_non_video_files() {
        use super::{MediaShape, detect_shape};

        crate::test_env::EnvGuard::with_scratch("search-shape", |dir| {
            for n in 1..=10 {
                std::fs::write(
                    dir.join(format!("Cyberpunk Edgerunners S02E{n:02}.mkv")),
                    "x",
                )
                .unwrap();
            }
            std::fs::write(dir.join("notes.txt"), "x").unwrap();
            let first = dir.join("Cyberpunk Edgerunners S02E01.mkv");
            assert_eq!(
                detect_shape(&first.to_string_lossy()),
                MediaShape::Series,
                "the real folder's episode siblings make the show a series"
            );
            let lone_dir = dir.join("films");
            std::fs::create_dir_all(&lone_dir).unwrap();
            std::fs::write(lone_dir.join("Dune Part Two.mkv"), "x").unwrap();
            assert_eq!(
                detect_shape(&lone_dir.join("Dune Part Two.mkv").to_string_lossy()),
                MediaShape::Movie
            );
            assert_eq!(
                detect_shape(
                    &dir.join("missing")
                        .join("Show S01E01.mkv")
                        .to_string_lossy()
                ),
                MediaShape::Series,
                "an unreadable folder still reads the file's own episode tag"
            );
            assert_eq!(
                detect_shape(&dir.join("missing").join("Show.mkv").to_string_lossy()),
                MediaShape::Movie,
                "an unreadable folder and a bare title are no evidence"
            );
            let season_dir = dir.join("Show").join("Season 2");
            std::fs::create_dir_all(&season_dir).unwrap();
            std::fs::write(season_dir.join("ep.mkv"), "x").unwrap();
            assert_eq!(
                detect_shape(&season_dir.join("ep.mkv").to_string_lossy()),
                MediaShape::Series,
                "the season folder names the shape"
            );
        });
    }

    #[test]
    fn provisional_override_persists_through_the_caller_store_write() {
        crate::test_env::EnvGuard::with_scratch("search-persist", |dir| {
            let store_path = metadata::overrides::default_path();
            assert!(
                store_path.starts_with(dir),
                "the store resolves under scratch: {}",
                store_path.display()
            );
            let path = crate::window::fix_series_path();
            let key = metadata::overrides::series_key_for(&path).expect("series key");
            let cand = series_candidate();
            let over = provisional_override(&cand, Scope::Series, key.clone());
            assert_eq!(over.key, key);
            assert!(over.media.is_some(), "the candidate snapshot rides");
            assert!(over.episodes.is_empty(), "provisional: no episode table");
            let mut store =
                metadata::overrides::load().unwrap_or_else(|_| metadata::overrides::Store::empty());
            store
                .put_correction(&path, over.clone())
                .expect("caller save");
            let reloaded = metadata::overrides::load().expect("reload");
            let got = reloaded.resolve_for(&path).expect("persisted latch");
            assert_eq!(got.title, "Show");
            assert_eq!(got.provider_id, "169");
            assert_eq!(got.poster, "https://art/show-picked.jpg");
            let got_media = got
                .media
                .as_ref()
                .expect("the snapshot survives the reload");
            assert_eq!(got_media.synopsis, "A show about a show.");
            assert!(got.episodes.is_empty());
        });
    }

    #[test]
    fn regular_scope_calls_zero_anime_legs_and_anime_scope_zero_regular() {
        use super::{
            ANIME_LEG_PROVIDERS, ANIME_PROVIDERS, KindFilter, MOVIE_ONLY_PROVIDERS,
            REGULAR_PROVIDERS,
        };

        assert_eq!(REGULAR_PROVIDERS.len(), 3, "regular path source count");
        assert_eq!(MOVIE_ONLY_PROVIDERS.len(), 1, "movie-only source count");
        assert_eq!(ANIME_LEG_PROVIDERS.len(), 5, "anime path source count");
        for name in REGULAR_PROVIDERS.iter().chain(MOVIE_ONLY_PROVIDERS) {
            assert!(
                !ANIME_PROVIDERS.contains(name),
                "regular leg {name} is never classed anime"
            );
        }
        for name in ANIME_LEG_PROVIDERS {
            assert!(
                ANIME_PROVIDERS.contains(name),
                "anime leg {name} is classed anime"
            );
        }
        for filter in [KindFilter::Series, KindFilter::Movies] {
            for name in filter.providers() {
                assert!(
                    REGULAR_PROVIDERS.contains(name) || MOVIE_ONLY_PROVIDERS.contains(name),
                    "{filter:?} asks regular leg {name}"
                );
                assert!(
                    !ANIME_PROVIDERS.contains(name),
                    "{filter:?} calls zero anime legs"
                );
            }
        }
        assert!(
            KindFilter::Movies
                .providers()
                .iter()
                .any(|name| MOVIE_ONLY_PROVIDERS.contains(name)),
            "Movies includes the movie-only leg"
        );
        assert!(
            !KindFilter::Series
                .providers()
                .iter()
                .any(|name| MOVIE_ONLY_PROVIDERS.contains(name)),
            "Series never asks the movie-only leg"
        );
        assert_eq!(
            KindFilter::Series.providers().len(),
            3,
            "regular TV walks all three regular legs"
        );
        for filter in [KindFilter::AnimeSeries, KindFilter::AnimeMovies] {
            assert_eq!(
                filter.providers().len(),
                5,
                "{filter:?} walks all five anime legs"
            );
            for name in filter.providers() {
                assert!(
                    ANIME_PROVIDERS.contains(name),
                    "{filter:?} asks anime leg {name}"
                );
                assert!(
                    !REGULAR_PROVIDERS.contains(name),
                    "{filter:?} calls zero regular legs"
                );
            }
        }
        assert_eq!(KindFilter::All.providers().len(), 9);
        let tv = super::search_cache_key("Show", 2008, KindFilter::Series);
        let anime = super::search_cache_key("Show", 2008, KindFilter::AnimeSeries);
        assert_ne!(tv, anime, "scope is part of the cache key");
    }

    #[test]
    fn full_cache_hit_issues_zero_leg_attempts() {
        use super::{KindFilter, search_cache_key};
        use std::collections::{HashMap, HashSet};

        let key = search_cache_key("Show", 2008, KindFilter::Series);
        let mut cache: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
        cache.insert(key.clone(), (vec!["tvmaze:169".to_string()], Vec::new()));
        let mut leg_attempts: HashSet<String> = HashSet::new();
        let mut log_lines: Vec<String> = Vec::new();
        let hit = cache.get(&key).cloned();
        let served = if let Some((rows, failed)) = hit
            && failed.is_empty()
            && !rows.is_empty()
        {
            rows
        } else {
            for leg in KindFilter::Series.providers() {
                leg_attempts.insert((*leg).to_string());
                log_lines.push(format!("search: leg {leg} ok 1 rows 1ms"));
            }
            Vec::new()
        };
        assert_eq!(served, vec!["tvmaze:169".to_string()]);
        assert!(
            leg_attempts.is_empty(),
            "a full cache hit issues zero leg attempts"
        );
        assert!(
            log_lines.is_empty(),
            "a cached second search shows zero new leg lines"
        );
    }

    fn row(
        title: &str,
        provider: &str,
        provider_id: &str,
        year: i32,
        episode_count: usize,
    ) -> Candidate {
        Candidate {
            kind: Kind::SERIES,
            title: title.to_string(),
            year,
            provider: provider.to_string(),
            provider_id: provider_id.to_string(),
            poster: String::new(),
            synopsis: String::new(),
            genres: String::new(),
            length: String::new(),
            episode_count,
        }
    }

    #[test]
    fn local_evidence_puts_the_re_zero_main_over_the_petit_spinoff() {
        use super::{LocalEvidence, merge_candidates_evidenced};

        crate::test_env::EnvGuard::with_scratch("local-rezero", |dir| {
            let season = dir.join("ReZero [S1-S2]").join("Season 1");
            std::fs::create_dir_all(&season).unwrap();
            for n in 1..=12 {
                std::fs::write(season.join(format!("Re Zero - {n:02}.mkv")), "x").unwrap();
            }
            let path = season
                .join("Re Zero - 01.mkv")
                .to_string_lossy()
                .into_owned();
            let evidence = LocalEvidence::from_path(&path);
            assert!(
                evidence.show.contains("ReZero"),
                "folder show = {:?}",
                evidence.show
            );
            assert_eq!(evidence.season_extent, 2, "[S1-S2] span");
            assert_eq!(evidence.sibling_prefix, "re zero");
            assert!(evidence.local_count() >= 12, "12 season files");

            let petit = row("Re:ZERO PETIT", "tenrai", "33569", 2016, 12);
            let english = row(
                "Re:ZERO -Starting Life in Another World-",
                "tvmaze",
                "1",
                2016,
                25,
            );
            let break_time = row(
                "Re:ZERO ~Starting Break Time From Zero~",
                "anilist",
                "2",
                2016,
                4,
            );
            let season_two = row(
                "Re:ZERO -Starting Life in Another World- Season 2",
                "anilist",
                "3",
                2020,
                12,
            );
            let season_three = row(
                "Re:ZERO -Starting Life in Another World- Season 3",
                "anilist",
                "4",
                2024,
                12,
            );
            let japanese = row(
                "Re:Zero kara Hajimeru Isekai Seikatsu",
                "animeschedule",
                "5",
                2016,
                25,
            );
            let japanese_two = row(
                "Re:Zero kara Hajimeru Isekai Seikatsu 2",
                "animeschedule",
                "6",
                2020,
                12,
            );
            let ranked = merge_candidates_evidenced(
                "Re Zero",
                0,
                Some(Kind::SERIES),
                Some(&evidence),
                vec![vec![
                    petit,
                    english,
                    break_time,
                    season_two,
                    season_three,
                    japanese,
                    japanese_two,
                ]],
            );
            assert!(
                ranked[0].title.contains("Starting Life in Another World")
                    || ranked[0]
                        .title
                        .contains("Re:Zero kara Hajimeru Isekai Seikatsu"),
                "main first, got {:?}",
                ranked[0].title
            );
            assert_ne!(ranked[0].title, "Re:ZERO PETIT");
        });
    }

    #[test]
    fn movie_paths_get_no_local_evidence_bonus() {
        use super::{LocalEvidence, merge_candidates_evidenced};

        crate::test_env::EnvGuard::with_scratch("local-dune", |dir| {
            let folder = dir.join("Dune Part Two");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("Dune Part Two.mkv"), "x").unwrap();
            std::fs::write(folder.join("Dune Part Two - Feature.mkv"), "x").unwrap();
            std::fs::write(folder.join("Dune Part Two - Trailer.mkv"), "x").unwrap();
            let path = folder
                .join("Dune Part Two.mkv")
                .to_string_lossy()
                .into_owned();
            let evidence = LocalEvidence::from_path(&path);
            assert!(!evidence.applies(), "a movie path never applies local rank");
            let mut first = row("Dune", "cinemeta", "tt1", 2021, 0);
            first.kind = Kind::MOVIE;
            let mut sequel = row("Dune: Part Two", "cinemeta", "tt2", 2024, 0);
            sequel.kind = Kind::MOVIE;
            let ranked = merge_candidates_evidenced(
                "Dune",
                2021,
                Some(Kind::MOVIE),
                Some(&evidence),
                vec![vec![sequel, first]],
            );
            assert_eq!(ranked[0].title, "Dune", "the typed exact movie wins");
        });
    }

    #[test]
    fn local_evidence_parses_season_extents() {
        use super::LocalEvidence;

        for (path, want) in [
            (r"D:\2ANIMES\ReZero [S1-S2]\Season 1\ep.mkv", 2),
            (r"D:\TV\Show\Season 3\ep.mkv", 3),
            (r"D:\TV\Show\S01\ep.mkv", 1),
            (r"D:\TV\Show S01-S04\ep.mkv", 4),
        ] {
            assert_eq!(LocalEvidence::from_path(path).season_extent, want, "{path}");
        }
    }

    #[test]
    fn local_extent_penalizes_a_too_small_candidate() {
        use metadata::search::{LocalRankEvidence, rank_rows_with};

        let small = row("Show", "tvmaze", "1", 2008, 12);
        let full = row("Show", "cinemeta", "2", 2008, 30);
        let local = LocalRankEvidence {
            show: "Show",
            sibling_prefix: "",
            local_count: 24,
            season_extent: 2,
        };
        let ranked = rank_rows_with(
            "Show",
            0,
            Some(Kind::SERIES),
            Some(local),
            vec![small.clone(), full],
        );
        assert_eq!(ranked[0].provider, "cinemeta", "30 covers 24 files");

        let unknown = row("Show", "cinemeta", "2", 2008, 0);
        let ranked = rank_rows_with(
            "Show",
            0,
            Some(Kind::SERIES),
            Some(local),
            vec![small, unknown],
        );
        assert_eq!(
            ranked[0].episode_count, 0,
            "an unknown count is neutral, not too small"
        );
    }

    #[test]
    fn local_evidence_rescues_an_episode_title_with_the_folder_show() {
        use super::{LocalEvidence, merge_candidates_evidenced};

        crate::test_env::EnvGuard::with_scratch("local-baki", |dir| {
            let folder = dir.join("Baki");
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(
                folder.join("Baki - S02E01 - Begin! The Centennial Tournament.mkv"),
                "x",
            )
            .unwrap();
            std::fs::write(folder.join("Baki - S02E02.mkv"), "x").unwrap();
            std::fs::write(folder.join("Baki - S02E03.mkv"), "x").unwrap();
            let path = folder
                .join("Baki - S02E01 - Begin! The Centennial Tournament.mkv")
                .to_string_lossy()
                .into_owned();
            let evidence = LocalEvidence::from_path(&path);
            let main = row("Baki", "tvmaze", "1", 2018, 26);
            let hanma = row("Baki Hanma", "tvmaze", "2", 2021, 12);
            let ranked = merge_candidates_evidenced(
                "The Centennial Tournament",
                0,
                Some(Kind::SERIES),
                Some(&evidence),
                vec![vec![hanma, main]],
            );
            assert_eq!(ranked[0].title, "Baki");
        });
    }
}
