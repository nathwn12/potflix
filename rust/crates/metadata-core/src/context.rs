use std::sync::LazyLock;

use titleclean::Regex;
use titleclean::clean;
use titleclean::javacompat::port_pattern;

use crate::parse::{
    POT_PLAYER_SUFFIX, atoi64, extra_re_matches, group, has_letter, is_theme, is_year_num,
    word_bounded_match,
};
use crate::types::{Kind, Query};

fn re(src: &str, folded: bool) -> Regex {
    Regex::new(&port_pattern(src, folded))
}

static SEASON_DIR_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^Season[\t\n\f\r ]*(\d+)$", true));
static SEASON_SHORT_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)^S(\d{1,2})$", true));
static SEASON_EMBEDDED_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[.\t\n\f\r _\-])(?:Season[\t\n\f\r ]*(\d{1,2})|S(\d{1,2}))(?:$|[.\t\n\f\r _\-])",
        true,
    )
});
static GENERIC_FOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(featurettes?|extras?|specials?|subs?|subtitles?|bonus|season[\t\n\f\r ]*\d+|series[\t\n\f\r ]*\d+|s\d{1,2}|bd|bdrip|brrip|1080p|720p|480p|2160p|4k|nc|ncop|nced|op|ed|disc[\t\n\f\r ]*\d*|disk[\t\n\f\r ]*\d*|part[\t\n\f\r ]*\d+|cour[\t\n\f\r ]*\d+|vol[\t\n\f\r ]*\d*|\d{1,2}[\t\n\f\r ]*[.\-][\t\n\f\r ]*(series|season|disc|disk|part|cour))$",
        true,
    )
});
static EXTRAS_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(deleted[\t\n\f\r ]+scenes?|extended[\t\n\f\r ]+scenes?|trailers?|gallery|alternate[\t\n\f\r ]+endings?|interviews?|behind[\t\n\f\r ]+the[\t\n\f\r ]+scenes|behind[\t\n\f\r ]+the[\t\n\f\r ]+stor(?:y|ies)|featurettes?|music[\t\n\f\r ]+videos?|samples?|extras?|specials?|gag[\t\n\f\r ]+reels?|blooper[\t\n\f\r ]+reels?|outtakes?|tv[\t\n\f\r ]+spots?|making[\t\n\f\r ]+of|meet[\t\n\f\r ]+the[\t\n\f\r ]+cast|visual[\t\n\f\r ]+effects|in[\t\n\f\r ]+search[\t\n\f\r ]+of|how[\t\n\f\r ]+to[\t\n\f\r ]+survive|previz|production[\t\n\f\r ]+design|time[\t\n\f\r \-]*lapse[\t\n\f\r ]+videos?|secret[\t\n\f\r ]+auditions?|ncop|nced|nc)",
        true,
    )
});
static QUALITY_TITLE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(\d+|1080p|720p|480p|360p|2160p|4k|uhd|bd|bdrip|brrip|10bit|8bit)$",
        true,
    )
});
static DRIVE_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^[A-Za-z]:$", false));
fn root_look(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_lowercase() || (c.is_alphabetic() && !c.is_uppercase() && !c.is_lowercase()))
}
static SEASON_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)[\t\n\f\r ]+S\d{1,2}$", true));
static SEASON_PACK_FOLDER_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)[\t\n\f\r ._\-]+S\d{1,2}[\t\n\f\r ._\-]+COMPLETE$",
        true,
    )
});
static TRAIL_PAREN_YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"[\t\n\f\r ._\-]*\((?:19|20)\d{2}\)$", false));
static CLEAN_TRAIL_YEAR_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"[\t\n\f\r ._\-]*\((19\d{2}|20\d{2})\)$", false));
static RAW_DOT_RELEASE_YEAR_RE: LazyLock<Regex> = LazyLock::new(|| {
    let pat = format!(
        r"\.(?:19\d{{2}}|20\d{{2}})\.(?:{})(?:$|[._\- ])",
        titleclean::clean::TAGS_ALT
    );
    re(&pat, true)
});

fn unparenthesize_trailing_year(s: &str) -> String {
    let Some((a, _)) = CLEAN_TRAIL_YEAR_RE.find(s) else {
        return s.to_string();
    };
    let caps = CLEAN_TRAIL_YEAR_RE.captures(s).expect("find agreed");
    format!("{} {}", &s[..a], group(&caps, 1))
}
static VIDEO_EXT_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\.(mkv|mp4|avi|m4v|mov|wmv|ts|flv|webm|mpg|mpeg|m4v|ass|srt)$",
        true,
    )
});
static EP_NUM_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?:^|[\t\n\f\r _\-\[\]();]+)(\d{1,4})(?:$|[\t\n\f\r _\-\[\]();]+)",
        false,
    )
});
static EP_NUM_TAIL_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?:[\t\n\f\r _\-\[\]();]+)(\d{1,4})(?:$|[\t\n\f\r _\-\[\]();]+)",
        false,
    )
});

pub(crate) fn split_dirs(path: &str) -> (Vec<&str>, usize) {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return (Vec::new(), 0);
    }
    let dirs = parts[..parts.len() - 1].to_vec();
    let mut top = 0;
    while top < dirs.len() && (DRIVE_RE.is_match(dirs[top]) || dirs[top] == ".") {
        top += 1;
    }
    (dirs, top)
}

fn extras_word_matches(s: &str) -> bool {
    word_bounded_match(&EXTRAS_WORD_RE, s)
}

pub(crate) fn is_generic_folder(name: &str) -> bool {
    if SEASON_DIR_RE.is_match(name) || SEASON_SHORT_RE.is_match(name) {
        return true;
    }
    if GENERIC_FOLDER_RE.is_match(name) || extras_word_matches(name) {
        return true;
    }
    let t = clean(name).title;
    !t.is_empty() && (GENERIC_FOLDER_RE.is_match(&t) || extras_word_matches(&t))
}

pub fn under_extras_folder(path: &str) -> bool {
    let (dirs, _) = split_dirs(path);
    for d in dirs {
        if extras_word_matches(d) {
            return true;
        }
        let t = clean(d).title;
        if !t.is_empty() && extras_word_matches(&t) {
            return true;
        }
    }
    false
}

pub fn context_from_path(path: &str) -> (String, i64) {
    if path.trim().is_empty() {
        return (String::new(), 0);
    }
    let (dirs, top) = split_dirs(path);
    if dirs.is_empty() {
        return (String::new(), 0);
    }
    let mut season = 0;
    for d in &dirs {
        if let Some(caps) = SEASON_DIR_RE.captures(d) {
            season = atoi64(group(&caps, 1));
            break;
        }
        if let Some(caps) = SEASON_SHORT_RE.captures(d) {
            season = atoi64(group(&caps, 1));
            break;
        }
    }
    if season == 0 {
        for d in dirs.iter().rev() {
            if let Some(caps) = SEASON_EMBEDDED_RE.captures(d) {
                let s = group(&caps, 1);
                let s = if s.is_empty() { group(&caps, 2) } else { s };
                let n = atoi64(s);
                if n > 0 {
                    season = n;
                    break;
                }
            }
        }
    }
    let mut show = String::new();
    for (i, d) in dirs.iter().enumerate().rev() {
        if d.is_empty() || *d == "." || *d == ".." || DRIVE_RE.is_match(d) {
            continue;
        }
        if i == top && root_look(d) {
            continue;
        }
        if is_generic_folder(d) {
            continue;
        }
        let t = clean(d).title;
        let t = SEASON_SUFFIX_RE.replace_all(t.trim(), "");
        let t = SEASON_PACK_FOLDER_RE.replace_all(&t, "");
        let t = t.trim();
        let t = if RAW_DOT_RELEASE_YEAR_RE.is_match(d) {
            TRAIL_PAREN_YEAR_RE.replace_all(t, "")
        } else {
            unparenthesize_trailing_year(t)
        };
        let t = t.trim();
        if t.is_empty() || QUALITY_TITLE_RE.is_match(t) || !has_letter(t) {
            continue;
        }
        show = t.to_string();
        break;
    }
    if show.is_empty() {
        return (String::new(), 0);
    }
    (show, season)
}

pub(crate) fn bare_episode_number(raw_title: &str) -> i32 {
    let mut s = raw_title
        .strip_suffix(POT_PLAYER_SUFFIX)
        .unwrap_or(raw_title);
    if let Some(i) = s.rfind(['/', '\\']) {
        s = &s[i + 1..];
    }
    let s = s.trim();
    let s = match VIDEO_EXT_RE.find(s) {
        Some((a, _)) => &s[..a],
        None => s,
    };
    for n in ep_numbers(s) {
        if n > 0 && !is_year_num(n) {
            return n;
        }
    }
    0
}

fn ep_numbers(s: &str) -> Vec<i32> {
    let mut out = Vec::new();
    let mut from = 0usize;
    loop {
        let (hay, re) = if from == 0 {
            (s, &*EP_NUM_RE)
        } else {
            (&s[from..], &*EP_NUM_TAIL_RE)
        };
        let Some((_, end)) = re.find(hay) else {
            break;
        };
        let caps = re.captures(hay).expect("find agreed");
        out.push(atoi(group(&caps, 1)));
        let end = from + end;
        if end <= from {
            break;
        }
        from = end;
    }
    out
}

pub fn resolve_query(raw_title: &str, path: &str) -> Query {
    let q = crate::parse::parse_raw(raw_title);
    if path.trim().is_empty() {
        return q;
    }
    let (show, season) = context_from_path(path);
    match q.kind {
        Kind::UNKNOWN => {
            if show.is_empty() || under_extras_folder(path) {
                return q;
            }
            let c = clean(
                raw_title
                    .strip_suffix(POT_PLAYER_SUFFIX)
                    .unwrap_or(raw_title),
            );
            if is_theme(&c.title, &c.episode_tag) || extra_re_matches(&c.title) {
                return q;
            }
            let n = bare_episode_number(raw_title);
            if n > 0 {
                return Query {
                    kind: Kind::SERIES,
                    title: show,
                    season,
                    episode: n,
                    absolute: season == 0,
                    ..Query::default()
                };
            }
            q
        }
        Kind::SERIES => {
            let mut q = q;
            if q.title.is_empty() {
                q.title = show;
            }
            if q.season == 0 && season > 0 && !q.absolute {
                q.season = season;
            }
            if q.title.is_empty() {
                q.kind = Kind::UNKNOWN;
            }
            q
        }
        _ => {
            let mut q = q;
            if q.title.is_empty() && !show.is_empty() {
                q.title = show;
            }
            q
        }
    }
}

fn atoi(s: &str) -> i32 {
    s.parse().unwrap_or(0)
}
