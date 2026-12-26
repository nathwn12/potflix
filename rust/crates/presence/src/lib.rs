use player::control::PlayStatus;
use player::window::{APP_NAME, SUFFIX};
use titleclean::{clean, trunc};

use crate::clock::IntervalClock;

pub mod cardspec;
pub mod designer;
pub mod gate;

pub use designer::{DesignerSpec, live_designer, set_live_designer};

pub(crate) mod clock;

#[cfg(test)]
mod cardspec_test;
#[cfg(test)]
mod gate_test;
#[cfg(test)]
mod presence_test;

pub const SEEK_JUMP_MS: i64 = 1500;

pub const SETTLE_MOVE_MS: i64 = 50;

pub const MOVE_WINDOW: usize = 3;

pub const RUN_DEBOUNCE_MS: i64 = 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Action {
    pub running: bool,
    pub paused: bool,
    pub has_start: bool,
    pub start: i64,
    pub suffix: String,
    pub ct: i64,
}

impl Action {
    pub fn tag(&self) -> &'static str {
        if self.running {
            "RUN"
        } else if self.paused {
            "PAUSE"
        } else {
            "STOP"
        }
    }
}

pub fn action_tag(a: Option<&Action>) -> &'static str {
    a.map_or("null", Action::tag)
}

#[derive(Debug, Clone)]
pub struct Tracker {
    last_title: String,
    last_status: PlayStatus,
    has_last_status: bool,
    prev_ct: i64,
    frozen_ct: i64,
    have_prev: bool,

    ct_window: [i64; MOVE_WINDOW],
    ct_window_len: usize,
    ct_window_idx: usize,

    has_run_push: bool,
    last_run_push_at: i64,
    last_run_push_title: String,
    pending_run: bool,
    pending_title: String,

    last_action: Option<Action>,

    clock: IntervalClock,
}

impl Default for Tracker {
    fn default() -> Tracker {
        Tracker {
            last_title: String::new(),
            last_status: PlayStatus::STOPPED,
            has_last_status: false,
            prev_ct: 0,
            frozen_ct: 0,
            have_prev: false,
            ct_window: [0; MOVE_WINDOW],
            ct_window_len: 0,
            ct_window_idx: 0,
            has_run_push: false,
            last_run_push_at: 0,
            last_run_push_title: String::new(),
            pending_run: false,
            pending_title: String::new(),
            last_action: None,
            clock: IntervalClock::default(),
        }
    }
}

impl Tracker {
    pub fn new() -> Tracker {
        Tracker::default()
    }

    fn sample_ct(&mut self, ct: i64) {
        self.ct_window[self.ct_window_idx] = ct;
        self.ct_window_idx = (self.ct_window_idx + 1) % MOVE_WINDOW;
        if self.ct_window_len < MOVE_WINDOW {
            self.ct_window_len += 1;
        }
    }

    fn oldest_ct(&self) -> i64 {
        self.ct_window[..self.ct_window_len]
            .iter()
            .copied()
            .min()
            .unwrap_or(0)
    }

    pub fn poll(&mut self, raw_title: &str, ps: PlayStatus, ct: i64, now: i64) -> Option<Action> {
        let clk = self.clock.tick(now);

        if self.have_prev && self.last_title != raw_title {
            self.have_prev = false;
            self.has_last_status = false;
            self.last_status = PlayStatus::STOPPED;
            self.frozen_ct = -1;
            self.prev_ct = -1;
            self.ct_window_len = 0;
            self.ct_window_idx = 0;
            self.pending_run = false;
            self.last_action = None;
        }

        let ct_ok = ct > 0;
        let prev_ct_before = self.prev_ct;
        if ct_ok {
            self.sample_ct(ct);
            self.prev_ct = ct;
        }

        let moving = ct_ok && self.ct_window_len >= 2 && (ct - self.oldest_ct()) >= SETTLE_MOVE_MS;

        if ps == PlayStatus::UNDEFINED {
            self.have_prev = true;
            return None;
        }

        let mut eff = ps;
        if ps != PlayStatus::RUNNING
            && moving
            && self.has_last_status
            && self.last_status == PlayStatus::RUNNING
        {
            eff = PlayStatus::RUNNING;
        }

        let changed = !self.have_prev || !self.has_last_status || eff != self.last_status;
        let seeked = !changed
            && eff == PlayStatus::RUNNING
            && self.has_last_status
            && self.last_status == PlayStatus::RUNNING
            && self.have_prev
            && ct_ok
            && abs64(ct - prev_ct_before) > SEEK_JUMP_MS;
        let paused_seek = !changed
            && eff == PlayStatus::PAUSED
            && self.has_last_status
            && self.last_status == PlayStatus::PAUSED
            && self.frozen_ct >= 0
            && ct_ok
            && abs64(ct - self.frozen_ct) > SEEK_JUMP_MS;

        let mut action = if eff == PlayStatus::RUNNING {
            if (changed || seeked) && ct_ok {
                Some(Action {
                    running: true,
                    has_start: true,
                    start: now - ct,
                    ct,
                    ..Action::default()
                })
            } else {
                None
            }
        } else if eff == PlayStatus::PAUSED {
            if (changed || paused_seek) && ct_ok {
                self.frozen_ct = ct;
                Some(Action {
                    paused: true,
                    ct,
                    ..Action::default()
                })
            } else {
                None
            }
        } else if changed {
            Some(Action {
                ct,
                ..Action::default()
            })
        } else {
            None
        };

        if action.as_ref().is_some_and(|a| a.running) {
            if !changed
                && self.has_run_push
                && (clk - self.last_run_push_at) < RUN_DEBOUNCE_MS
                && raw_title == self.last_run_push_title
            {
                self.pending_run = true;
                self.pending_title = raw_title.to_string();
                action = None;
            } else {
                self.has_run_push = true;
                self.last_run_push_at = clk;
                self.last_run_push_title = raw_title.to_string();
                self.pending_run = false;
            }
        } else if action.is_some() {
            self.pending_run = false;
        }

        if action.is_none()
            && self.pending_run
            && ct_ok
            && eff == PlayStatus::RUNNING
            && raw_title == self.pending_title
            && (clk - self.last_run_push_at) >= RUN_DEBOUNCE_MS
        {
            action = Some(Action {
                running: true,
                has_start: true,
                start: now - ct,
                ct,
                ..Action::default()
            });
            self.has_run_push = true;
            self.last_run_push_at = clk;
            self.last_run_push_title = raw_title.to_string();
            self.pending_run = false;
        }

        if let Some(a) = action.as_ref() {
            self.last_title = raw_title.to_string();
            self.last_status = eff;
            self.has_last_status = true;
            self.last_action = Some(a.clone());
        }
        self.have_prev = true;
        action
    }

    pub fn current(&self) -> Option<Action> {
        self.last_action.clone()
    }

    pub fn pending_debounce(&self) -> bool {
        self.pending_run
    }
}

pub(crate) fn abs64(v: i64) -> i64 {
    if v < 0 { -v } else { v }
}

pub fn fmt_ms(ms: i64) -> String {
    let seconds = ms / 1000;
    let s = seconds % 60;
    let m = (seconds / 60) % 60;
    let h = seconds / 3600;
    if h == 0 {
        format!("{m:02}:{s:02}")
    } else {
        format!("{h}:{m:02}:{s:02}")
    }
}

pub(crate) const PAUSED_MARKER: &str = " · Paused";

pub(crate) const STATE_SYNOPSIS_BUDGET: usize = 72;

pub(crate) const NAME_BUDGET: usize = 128;
pub(crate) const DETAILS_BUDGET: usize = 128;
pub(crate) const STATE_BUDGET: usize = 128;

/// Discord caps the poster hover tooltip at 128 units; overflow is dropped.
pub(crate) const LARGE_TEXT_BUDGET: usize = 128;

/// A movie's default state line stays compact metadata, never prose: a genre
/// list that will not fit whole is dropped for the runtime, never squeezed.
pub(crate) const MOVIE_META_BUDGET: usize = 48;

pub(crate) const LARGE_IMAGE_BUDGET: usize = 300;

pub(crate) const JOINER: &str = " \u{b7} ";

pub(crate) const HUGE: usize = 1 << 28;

const JAVA_WS: [char; 6] = [' ', '\t', '\n', '\u{0b}', '\u{0c}', '\r'];

fn strip_leading_dash(s: &str) -> &str {
    let after_ws = s.trim_start_matches(|c| JAVA_WS.contains(&c));
    let after_sep = after_ws
        .strip_prefix('-')
        .or(after_ws.strip_prefix('·'))
        .unwrap_or(after_ws);
    if after_sep.len() == after_ws.len() {
        return s;
    }
    after_sep.trim_start_matches(|c| JAVA_WS.contains(&c))
}

pub fn with_state_time(context: &str, suffix: &str) -> String {
    if suffix.is_empty() {
        return context.to_string();
    }
    if context.is_empty() {
        return strip_leading_dash(suffix).to_string();
    }
    trunc(context, 128usize.saturating_sub(suffix.len())) + suffix
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Activity {
    pub type_: String,
    pub name: String,
    pub details: String,
    pub state: String,
    pub large_image: String,
    pub large_text: String,
    pub paused: bool,
    pub small_image: String,
    pub small_text: String,
    pub has_start: bool,
    pub start: i64,
    pub end: i64,
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Button {
    pub label: String,
    pub url: String,
}

pub fn build_activity(raw_title: &str, a: Option<&Action>) -> Activity {
    let empty = Action::default();
    let a = a.unwrap_or(&empty);
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    if raw.trim().is_empty() || raw == APP_NAME {
        return Activity {
            type_: "PLAYING".to_string(),
            details: "Browsing".to_string(),
            state: "Idle".to_string(),
            ..Activity::default()
        };
    }

    let c = clean(raw);
    let title = trunc(&c.title, 128);
    let mut details = title.clone();
    if !c.episode_name.is_empty() {
        details = trunc(&c.episode_name, 128);
    } else if !c.episode_tag.is_empty() {
        details = trunc(&c.episode_tag, 128);
    }
    let mut state = String::new();
    let tag = trunc(&c.episode_tag, 128);
    if !tag.is_empty() && tag != details {
        state = tag;
    }

    if a.paused {
        state = with_state_time(&state, PAUSED_MARKER);
    }
    let mut act = Activity {
        type_: "PLAYING".to_string(),
        details,
        state,
        paused: a.paused,
        ..Activity::default()
    };
    act.name = title;
    if a.has_start {
        act.has_start = true;
        act.start = a.start;
    }
    act
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolved {
    pub series: String,
    pub episode_name: String,
    pub artwork: String,
    pub synopsis: String,
    pub synopsis_is_work: bool,
    pub genres: String,
    pub length: String,
    pub year: i32,
    pub is_movie: bool,
    pub season: i64,
    pub number: i32,
    pub absolute: i32,
    pub buttons: Vec<Button>,
    pub unknown: bool,
}

pub(crate) fn rp_text(s: &str, max: usize) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let stripped: String = collapsed
        .chars()
        .filter(|c| !(*c < '\u{20}' || *c == '\u{7f}'))
        .collect();
    trunc(&stripped, max)
}

pub(crate) fn trim_word(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let full = rp_text(s, HUGE);
    if utf16_units(&full) <= max {
        return full;
    }
    if max == 1 {
        return "\u{2026}".to_string();
    }
    let runes: Vec<char> = full.chars().collect();
    let mut used = 0usize;
    let mut end = 0usize;
    for (i, r) in runes.iter().enumerate() {
        let sz = r.len_utf16();
        if used + sz > max - 1 {
            break;
        }
        used += sz;
        end = i + 1;
    }
    let prefix: String = runes[..end].iter().collect();
    if !prefix.is_empty()
        && let Some(idx) = prefix.rfind(' ')
        && idx > 0
    {
        let base = strip_cut_trail(&prefix[..idx]);
        if base.is_empty() {
            return "\u{2026}".to_string();
        }
        if let Some(last) = base.chars().next_back()
            && matches!(last, '.' | '!' | '?')
        {
            let kept = base.chars().count();
            if (kept == runes.len() || runes[kept].is_whitespace()) && utf16_units(base) <= max {
                return base.to_string();
            }
        }
        return format!("{base}\u{2026}");
    }
    let base = strip_cut_trail(&prefix);
    if base.is_empty() {
        return "\u{2026}".to_string();
    }
    if let Some(last) = base.chars().next_back()
        && matches!(last, '.' | '!' | '?')
    {
        let kept = base.chars().count();
        if (kept == runes.len() || runes[kept].is_whitespace()) && utf16_units(base) <= max {
            return base.to_string();
        }
    }
    format!("{base}\u{2026}")
}

fn strip_cut_trail(s: &str) -> &str {
    let mut out = s;
    loop {
        let trimmed = out.trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-' | '–' | '—' | '·')
        });
        if trimmed.len() == out.len() {
            return out;
        }
        out = trimmed;
    }
}

const SYNOPSIS_CONNECTORS: [&str; 34] = [
    "and", "or", "but", "the", "a", "an", "of", "to", "in", "on", "with", "for", "from", "by",
    "as", "at", "into", "than", "that", "which", "while", "when", "his", "her", "their", "its",
    "this", "these", "those", "is", "are", "was", "were", "who",
];

const CONNECTOR_TRIM: &str = ",;:.!?\"'()[]-.\u{b7}";

fn strip_dangling_connector(base: &str) -> String {
    let mut base = base.to_string();
    loop {
        let t = base.trim().to_string();
        if t.is_empty() {
            return String::new();
        }
        let idx = t.rfind(' ');
        let (last, rest) = match idx {
            Some(i) => (&t[i + 1..], &t[..i]),
            None => (t.as_str(), ""),
        };
        let clean = last
            .trim_matches(|c| CONNECTOR_TRIM.contains(c))
            .to_lowercase();
        if clean.is_empty() {
            return t;
        }
        if !SYNOPSIS_CONNECTORS.contains(&clean.as_str()) {
            return t;
        }
        if idx.is_none() {
            return String::new();
        }
        let next = rest.to_string();
        base = next;
    }
}

fn fit_runes(rs: &[char], max_units: usize) -> usize {
    if max_units == 0 {
        return 0;
    }
    let mut used = 0usize;
    for (i, r) in rs.iter().enumerate() {
        let sz = r.len_utf16();
        if used + sz > max_units {
            return i;
        }
        used += sz;
    }
    rs.len()
}

fn rune_count_for_units(rs: &[char], end: usize, target_units: usize) -> usize {
    if target_units == 0 {
        return 0;
    }
    let mut used = 0usize;
    for (i, r) in rs.iter().enumerate().take(end) {
        used += r.len_utf16();
        if used >= target_units {
            return i + 1;
        }
    }
    0
}

fn utf16_units(s: &str) -> usize {
    s.encode_utf16().count()
}

pub(crate) fn smart_trim_synopsis(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    let full = rp_text(s, HUGE);
    if utf16_units(&full) <= max {
        return full;
    }
    if max == 1 {
        return "\u{2026}".to_string();
    }
    let runes: Vec<char> = full.chars().collect();
    let end_fit = fit_runes(&runes, max);
    let half_fit = rune_count_for_units(&runes, end_fit, max / 2);
    for i in (half_fit..end_fit).rev() {
        let c = runes[i];
        if (c == '.' || c == '!' || c == '?')
            && (i + 1 == runes.len() || runes[i + 1].is_whitespace())
        {
            let cand = runes[..=i].iter().collect::<String>().trim().to_string();
            if utf16_units(&cand) <= max {
                return cand;
            }
        }
    }
    let end_ell = fit_runes(&runes, max - 1);
    let half_ell = rune_count_for_units(&runes, end_ell, (max - 1) / 2);
    let mut upper = end_ell;
    if upper >= runes.len() {
        upper = runes.len() - 1;
    }
    for i in (half_ell..=upper).rev() {
        if i < end_ell
            && (runes[i] == ',' || runes[i] == ';')
            && i + 1 < runes.len()
            && runes[i + 1].is_whitespace()
        {
            let cleaned = strip_dangling_connector(runes[..=i].iter().collect::<String>().trim());
            let base = strip_cut_trail(&cleaned);
            if base.is_empty() {
                return "\u{2026}".to_string();
            }
            return format!("{base}\u{2026}");
        }
        if (runes[i] == '-' || runes[i] == '\u{2013}' || runes[i] == '\u{2014}')
            && i >= 1
            && i + 1 < runes.len()
            && runes[i - 1] == ' '
            && runes[i + 1].is_whitespace()
        {
            let start = i - 1;
            if start >= half_ell && start < end_ell {
                let cleaned =
                    strip_dangling_connector(runes[..start].iter().collect::<String>().trim());
                let base = strip_cut_trail(&cleaned);
                if base.is_empty() {
                    return "\u{2026}".to_string();
                }
                return format!("{base}\u{2026}");
            }
        }
    }
    for i in (0..end_ell).rev() {
        if runes[i] == ' ' {
            let cleaned = strip_dangling_connector(runes[..i].iter().collect::<String>().trim());
            let base = strip_cut_trail(&cleaned);
            if base.is_empty() {
                return "\u{2026}".to_string();
            }
            return format!("{base}\u{2026}");
        }
    }
    let prefix: String = runes[..end_ell].iter().collect();
    let base = strip_cut_trail(&prefix);
    if base.is_empty() {
        return "\u{2026}".to_string();
    }
    format!("{base}\u{2026}")
}

fn compose_name_inner(raw_title: &str, r: &Resolved) -> String {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    if raw.trim().is_empty() || raw == APP_NAME {
        return String::new();
    }
    if !r.series.is_empty() {
        return trunc(&r.series, NAME_BUDGET);
    }
    let title = trunc(&clean(raw).title, NAME_BUDGET);
    if title.is_empty() {
        rp_text(raw.trim(), NAME_BUDGET)
    } else {
        title
    }
}

pub fn header_line(a: &Activity) -> String {
    if a.name.trim().is_empty() {
        return String::new();
    }
    format!("Watching {}", a.name)
}

/// The poster hover tooltip carries the note for a movie and an episode alike,
/// so the state line stays playback facts and the note is never truncated onto it.
fn compose_large_text_inner(r: &Resolved, _is_movie: bool, synopsis_on: bool) -> String {
    if !synopsis_on {
        return String::new();
    }
    let full = rp_text(&r.synopsis, HUGE);
    if full.is_empty() {
        return String::new();
    }
    trim_word(&full, LARGE_TEXT_BUDGET)
}

fn compose_large_image_inner(r: &Resolved) -> String {
    if artwork_url_unusable(&r.artwork) {
        String::new()
    } else {
        r.artwork.clone()
    }
}

#[must_use]
pub fn artwork_url_unusable(artwork: &str) -> bool {
    let art = artwork.trim();
    let Some(rest) = art
        .strip_prefix("https://")
        .or_else(|| art.strip_prefix("http://"))
    else {
        return true;
    };
    if art.len() > LARGE_IMAGE_BUDGET || rest.is_empty() || rest.starts_with('/') {
        return true;
    }
    art.contains("X-Amz-Signature") || art.contains("X-Amz-Credential") || art.contains("Expires=")
}

fn rung_tag(raw_title: &str, a: Option<&Action>) -> String {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    let mut tag_raw = String::new();
    if !(raw.trim().is_empty() || raw == APP_NAME) {
        tag_raw = clean(raw).episode_tag;
    }
    let tag = rp_text(&tag_raw, STATE_BUDGET);
    if tag.is_empty() {
        return String::new();
    }
    if a.is_some_and(|x| x.paused) {
        with_state_time(&tag, PAUSED_MARKER)
    } else {
        tag
    }
}

fn rung_genres_length(r: &Resolved, a: Option<&Action>) -> String {
    let g = rp_text(&r.genres, HUGE);
    let l = rp_text(&r.length, HUGE);
    let mut parts: Vec<&str> = Vec::new();
    if !g.is_empty() {
        parts.push(&g);
    }
    if !l.is_empty() {
        parts.push(&l);
    }
    let prefix = parts.join(JOINER);
    if prefix.is_empty() {
        return String::new();
    }
    if a.is_some_and(|x| x.paused) {
        with_state_time(
            &trim_word(&prefix, STATE_BUDGET - PAUSED_MARKER.len()),
            PAUSED_MARKER,
        )
    } else {
        trim_word(&prefix, STATE_BUDGET)
    }
}

/// Compact metadata for a movie card: "Genres · Runtime" when the pair fits
/// whole, else the runtime alone, else the genres alone. Never a cut list.
fn rung_movie_meta(r: &Resolved, a: Option<&Action>) -> String {
    let paused = a.is_some_and(|x| x.paused);
    let cap = if paused {
        MOVIE_META_BUDGET.saturating_sub(PAUSED_MARKER.len())
    } else {
        MOVIE_META_BUDGET
    };
    let g = rp_text(&r.genres, HUGE);
    let l = rp_text(&r.length, HUGE);
    let mut parts: Vec<&str> = Vec::new();
    if !g.is_empty() {
        parts.push(&g);
    }
    if !l.is_empty() {
        parts.push(&l);
    }
    let joined = parts.join(JOINER);
    let line = if !joined.is_empty() && utf16_units(&joined) <= cap {
        joined
    } else if !l.is_empty() {
        trim_word(&l, cap)
    } else if !g.is_empty() {
        trim_word(&g, cap)
    } else {
        return String::new();
    };
    if paused {
        with_state_time(&line, PAUSED_MARKER)
    } else {
        line
    }
}

fn rung_description_line_cap(paused: bool) -> usize {
    if paused {
        STATE_SYNOPSIS_BUDGET - PAUSED_MARKER.len()
    } else {
        STATE_SYNOPSIS_BUDGET
    }
}

fn rung_description_line(r: &Resolved, a: Option<&Action>, on: bool) -> String {
    if !on {
        return String::new();
    }
    let paused = a.is_some_and(|x| x.paused);
    let cap = rung_description_line_cap(paused);
    let full = rp_text(&r.synopsis, HUGE);
    if full.is_empty() {
        return String::new();
    }
    let desc = smart_trim_synopsis(&r.synopsis, cap);
    if desc.is_empty() {
        return String::new();
    }
    let line = if desc != full {
        desc
    } else {
        let mut line = desc;
        for part in [rp_text(&r.genres, HUGE), rp_text(&r.length, HUGE)] {
            if part.is_empty() {
                continue;
            }
            let cand = format!("{line}{JOINER}{part}");
            if utf16_units(&cand) <= cap {
                line = cand;
            }
        }
        line
    };
    if paused {
        with_state_time(&line, PAUSED_MARKER)
    } else {
        line
    }
}

fn rung_synopsis_alone(r: &Resolved, a: Option<&Action>) -> String {
    if rp_text(&r.synopsis, HUGE).is_empty() {
        return String::new();
    }
    if a.is_some_and(|x| x.paused) {
        with_state_time(
            &smart_trim_synopsis(&r.synopsis, STATE_SYNOPSIS_BUDGET - PAUSED_MARKER.len()),
            PAUSED_MARKER,
        )
    } else {
        smart_trim_synopsis(&r.synopsis, STATE_SYNOPSIS_BUDGET)
    }
}

fn rung_clean_title(raw_title: &str, a: Option<&Action>) -> String {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    if raw.trim().is_empty() || raw == APP_NAME {
        return String::new();
    }
    let title = trunc(&clean(raw).title, STATE_BUDGET);
    let base = if title.is_empty() {
        rp_text(raw.trim(), STATE_BUDGET)
    } else {
        title
    };
    if base.is_empty() {
        return String::new();
    }
    if a.is_some_and(|x| x.paused) {
        with_state_time(&base, PAUSED_MARKER)
    } else {
        base
    }
}

pub(crate) fn episode_code(season: i64, number: i32, absolute: i32, tag: &str) -> String {
    if season > 0 && number > 0 {
        return format!("S{season:02}E{number:02}");
    }
    if absolute > 0 {
        return format!("E{absolute:02}");
    }
    if number > 0 {
        return format!("E{number:02}");
    }
    passthrough_sxxexx(tag).unwrap_or_default()
}

fn passthrough_sxxexx(tag: &str) -> Option<String> {
    let rest = tag
        .trim()
        .strip_prefix('S')
        .or(tag.trim().strip_prefix('s'))?;
    let (season_digits, rest) = split_digits(rest)?;
    let rest = rest.strip_prefix('E').or(rest.strip_prefix('e'))?;
    let (number_digits, rest) = split_digits(rest)?;
    if !rest.is_empty() {
        return None;
    }
    let season: u32 = season_digits.parse().ok()?;
    let number: u32 = number_digits.parse().ok()?;
    Some(format!("S{season:02}E{number:02}"))
}

fn split_digits(s: &str) -> Option<(&str, &str)> {
    let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 {
        return None;
    }
    Some(s.split_at(n))
}

fn unknown_code_state(raw_title: &str, r: &Resolved) -> String {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    if raw.trim().is_empty() || raw == APP_NAME {
        return String::new();
    }
    let tag = clean(raw).episode_tag;
    let code = episode_code(r.season, r.number, r.absolute, &tag);
    if !code.is_empty() {
        return code;
    }
    rp_text(&tag, STATE_BUDGET)
}

pub(crate) fn compose_details_for(
    raw_title: &str,
    r: &Resolved,
    is_movie: bool,
    details_preset: &str,
) -> String {
    if is_movie {
        return String::new();
    }
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    let canonical_ep = if r.episode_name.is_empty() {
        String::new()
    } else {
        trunc(&r.episode_name, DETAILS_BUDGET)
    };
    let canonical_series = if r.series.is_empty() {
        String::new()
    } else {
        trunc(&r.series, DETAILS_BUDGET)
    };
    let title_base = if !r.series.is_empty() {
        r.series.clone()
    } else {
        let t = clean(raw).title;
        if t.is_empty() {
            rp_text(raw.trim(), HUGE)
        } else {
            t
        }
    };
    let default_line = trim_word(&title_base, DETAILS_BUDGET);
    match details_preset {
        cardspec::CARD_DETAILS_TITLE => {
            let header = compose_name_inner(raw_title, r);
            if header.is_empty() {
                default_line
            } else {
                header
            }
        }
        cardspec::CARD_DETAILS_EPISODE => {
            if !canonical_ep.is_empty() {
                canonical_ep
            } else {
                default_line
            }
        }
        cardspec::CARD_DETAILS_SERIES => {
            if !canonical_series.is_empty() {
                canonical_series
            } else {
                default_line
            }
        }
        _ => default_line,
    }
}

/// The movie default rung. Short metadata only: the note lives in the poster
/// hover tooltip, so the state line never carries a sentence fragment.
fn default_movie_state(r: &Resolved, a: Option<&Action>) -> String {
    let paused = a.is_some_and(|x| x.paused);
    let base = rp_text(&r.length, STATE_BUDGET);
    if base.is_empty() {
        return String::new();
    }
    let cap = if paused {
        STATE_BUDGET - PAUSED_MARKER.len()
    } else {
        STATE_BUDGET
    };
    let line = trim_word(&base, cap);
    if paused {
        with_state_time(&line, PAUSED_MARKER)
    } else {
        line
    }
}

fn default_episode_state(raw_title: &str, a: Option<&Action>, r: &Resolved) -> String {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    let c = clean(raw);
    let code = episode_code(r.season, r.number, r.absolute, &c.episode_tag);
    let code = if code.is_empty() {
        rp_text(&c.episode_tag, STATE_BUDGET)
    } else {
        code
    };
    let ep = if r.episode_name.is_empty() {
        rp_text(&c.episode_name, HUGE)
    } else {
        rp_text(&r.episode_name, HUGE)
    };
    let joined = if !code.is_empty() && !ep.is_empty() {
        format!("{code}{JOINER}{ep}")
    } else if !code.is_empty() {
        code.clone()
    } else if !ep.is_empty() {
        ep
    } else {
        rp_text(&c.episode_tag, STATE_BUDGET)
    };
    let paused = a.is_some_and(|x| x.paused);
    if joined.is_empty() {
        return String::new();
    }
    let cap = if paused {
        STATE_BUDGET - PAUSED_MARKER.len()
    } else {
        STATE_BUDGET
    };
    let line = if utf16_units(&joined) <= cap {
        joined
    } else if !code.is_empty() && utf16_units(&code) <= cap {
        code
    } else {
        trim_word(&joined, cap)
    };
    if paused {
        with_state_time(&line, PAUSED_MARKER)
    } else {
        line
    }
}

pub(crate) fn compose_state_for_scoped(
    raw_title: &str,
    a: Option<&Action>,
    r: &Resolved,
    is_movie: bool,
    state_preset: &str,
    synopsis_on: bool,
) -> String {
    let line = compose_state_inner(raw_title, a, r, is_movie, state_preset, synopsis_on);
    if line.is_empty() {
        return line;
    }
    let header = compose_name_inner(raw_title, r);
    if header.is_empty() {
        return line;
    }
    if line == header {
        return String::new();
    }
    if line == with_state_time(&header, PAUSED_MARKER) {
        return with_state_time("", PAUSED_MARKER);
    }
    line
}

fn compose_state_inner(
    raw_title: &str,
    a: Option<&Action>,
    r: &Resolved,
    is_movie: bool,
    state_preset: &str,
    synopsis_on: bool,
) -> String {
    if state_preset == cardspec::CARD_STATE_NONE {
        return String::new();
    }
    let paused = a.is_some_and(|x| x.paused);
    let mut shadow = r.clone();
    shadow.is_movie = is_movie;
    let combined = if rp_text(&r.synopsis, HUGE).is_empty() {
        String::new()
    } else {
        synopsis_state(raw_title, a, &shadow)
    };
    let tag = rung_tag(raw_title, a);
    let synopsis = rung_synopsis_alone(r, a);
    let clean = rung_clean_title(raw_title, a);
    // Series rungs keep the existing synopsis gate; the movie ladder loses the
    // note entirely (tooltip only), so only the presets that ask for it reach desc.
    if is_movie {
        let desc = rung_description_line(r, a, synopsis_on);
        match state_preset {
            cardspec::CARD_STATE_TAG => {
                if !tag.is_empty() {
                    return tag;
                }
                if !desc.is_empty() {
                    return desc;
                }
                let gl = rung_genres_length(r, a);
                if !gl.is_empty() {
                    return gl;
                }
                return default_movie_state(r, a);
            }
            cardspec::CARD_STATE_SYNOPSIS => {
                if !desc.is_empty() {
                    return desc;
                }
                return default_movie_state(r, a);
            }
            _ => {
                let meta = rung_movie_meta(r, a);
                if !meta.is_empty() {
                    return meta;
                }
                return default_movie_state(r, a);
            }
        }
    } else {
        match state_preset {
            cardspec::CARD_STATE_TAG => {
                if !tag.is_empty() {
                    return tag;
                }
                if !synopsis_on {
                    if !clean.is_empty() {
                        return clean;
                    }
                    return default_episode_state(raw_title, a, r);
                }
                if !synopsis.is_empty() {
                    return synopsis;
                }
                if !clean.is_empty() {
                    return clean;
                }
            }
            cardspec::CARD_STATE_SYNOPSIS => {
                if !synopsis_on {
                    if !tag.is_empty() {
                        return tag;
                    }
                    if !clean.is_empty() {
                        return clean;
                    }
                    return default_episode_state(raw_title, a, r);
                }
                if !combined.is_empty() {
                    return combined;
                }
                if !tag.is_empty() {
                    return tag;
                }
                if !clean.is_empty() {
                    return clean;
                }
            }
            _ => {
                return default_episode_state(raw_title, a, r);
            }
        }
    }
    if paused {
        return with_state_time("", PAUSED_MARKER);
    }
    String::new()
}

pub fn compose_card(
    raw_title: &str,
    a: Option<&Action>,
    r: &Resolved,
    is_movie: bool,
    spec: &CardSpec,
) -> Activity {
    compose_card_scoped(raw_title, a, r, is_movie, spec, true)
}

pub fn compose_card_scoped(
    raw_title: &str,
    a: Option<&Action>,
    r: &Resolved,
    is_movie: bool,
    spec: &CardSpec,
    synopsis_on: bool,
) -> Activity {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    if raw.trim().is_empty() || raw == APP_NAME {
        return Activity {
            type_: "PLAYING".to_string(),
            details: "Browsing".to_string(),
            state: "Idle".to_string(),
            ..Activity::default()
        };
    }
    let (details, state) = spec.render_kind_scoped(raw_title, a, r, is_movie, synopsis_on);
    let name = compose_name_inner(raw_title, r);
    let paused = a.is_some_and(|x| x.paused);
    let mut act = Activity {
        type_: "PLAYING".to_string(),
        name,
        details,
        state,
        large_image: compose_large_image_inner(r),
        large_text: compose_large_text_inner(r, is_movie, synopsis_on),
        paused,
        ..Activity::default()
    };
    if let Some(x) = a
        && x.has_start
    {
        act.has_start = true;
        act.start = x.start;
    }
    if paused || r.unknown {
        act.has_start = false;
        act.start = 0;
        act.end = 0;
    }
    if r.unknown {
        act.large_image.clear();
        act.large_text.clear();
    }
    act
}

pub fn build_activity_resolved(raw_title: &str, a: Option<&Action>, r: &Resolved) -> Activity {
    compose_card(raw_title, a, r, r.is_movie, &cardspec::default_card_spec())
}

pub(crate) fn synopsis_state(raw_title: &str, a: Option<&Action>, r: &Resolved) -> String {
    let paused = a.is_some_and(|x| x.paused);
    let s_full = rp_text(&r.synopsis, HUGE);
    if s_full.is_empty() {
        if paused {
            return with_state_time("", PAUSED_MARKER);
        }
        return String::new();
    }
    if r.is_movie {
        let g = rp_text(&r.genres, HUGE);
        let l = rp_text(&r.length, HUGE);
        let mut prefix_parts: Vec<&str> = Vec::new();
        if !g.is_empty() {
            prefix_parts.push(&g);
        }
        if !l.is_empty() {
            prefix_parts.push(&l);
        }
        let prefix = prefix_parts.join(" \u{b7} ");
        let join_budget = if paused {
            STATE_SYNOPSIS_BUDGET - PAUSED_MARKER.len()
        } else {
            STATE_SYNOPSIS_BUDGET
        };
        let sep = if prefix.is_empty() { "" } else { " \u{b7} " };
        let prefix_units = utf16_units(&prefix);
        let sep_units = utf16_units(sep);
        if prefix_units + sep_units >= join_budget {
            let full_joined = format!("{prefix}{sep}{s_full}");
            return if paused {
                with_state_time(&trim_word(&full_joined, join_budget), PAUSED_MARKER)
            } else {
                trim_word(&full_joined, join_budget)
            };
        }
        let trimmed = smart_trim_synopsis(&s_full, join_budget - prefix_units - sep_units);
        let joined = format!("{prefix}{sep}{trimmed}");
        if paused {
            with_state_time(&joined, PAUSED_MARKER)
        } else {
            joined
        }
    } else {
        let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
        let mut tag_raw = String::new();
        if !(raw.trim().is_empty() || raw == APP_NAME) {
            tag_raw = clean(raw).episode_tag;
        }
        let code = episode_code(r.season, r.number, r.absolute, &tag_raw);
        let tag_t = if code.is_empty() {
            rp_text(&tag_raw, STATE_BUDGET)
        } else {
            code
        };
        if tag_t.is_empty() {
            if paused {
                return with_state_time(
                    &smart_trim_synopsis(&s_full, STATE_SYNOPSIS_BUDGET - PAUSED_MARKER.len()),
                    PAUSED_MARKER,
                );
            }
            return smart_trim_synopsis(&s_full, STATE_SYNOPSIS_BUDGET);
        }
        if paused {
            let join_budget = STATE_SYNOPSIS_BUDGET - PAUSED_MARKER.len();
            let sep = " - ";
            let prefix_units = utf16_units(&tag_t);
            let sep_units = utf16_units(sep);
            if prefix_units + sep_units >= join_budget {
                return with_state_time(
                    &trim_word(&format!("{tag_t}{sep}{s_full}"), join_budget),
                    PAUSED_MARKER,
                );
            }
            let trimmed = smart_trim_synopsis(&s_full, join_budget - prefix_units - sep_units);
            return with_state_time(&format!("{tag_t}{sep}{trimmed}"), PAUSED_MARKER);
        }
        let join_budget = STATE_SYNOPSIS_BUDGET;
        let prefix_units = utf16_units(&tag_t);
        let sep_units = utf16_units(" - ");
        if prefix_units + sep_units >= join_budget {
            trim_word(&format!("{tag_t} - {s_full}"), join_budget)
        } else {
            let trimmed = smart_trim_synopsis(&s_full, join_budget - prefix_units - sep_units);
            format!("{tag_t} - {trimmed}")
        }
    }
}

pub use cardspec::{CardPreset, CardSpec};
