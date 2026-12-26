use std::sync::LazyLock;

use titleclean::Regex;
use titleclean::javacompat::port_pattern;

use crate::types::{Kind, Query};

pub(crate) const POT_PLAYER_SUFFIX: &str = " - PotPlayer";

fn re(src: &str, folded: bool) -> Regex {
    Regex::new(&port_pattern(src, folded))
}

static SEASON_EPISODE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^S[\t\n\f\r ]*(\d{1,4})[\t\n\f\r ]*E[\t\n\f\r ]*(\d{1,4})(?:[\t\n\f\r ]*-[\t\n\f\r ]*\d{1,4})?$",
        true,
    )
});
static EPISODE_ONLY_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)^E[\t\n\f\r ]*(\d{1,4})$", true));
static YEAR_SUFFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(.*)[\t\n\f\r ]+\((\d{4})\)[\t\n\f\r ]*$", false));
static THEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[\t\n\f\r ._\-;\[\(])(?:NC)?(OP|ED)[\t\n\f\r ._\-]*(\d{1,3})(?:v\d+)?(?:$|[\t\n\f\r ._\-;\]\)])",
        true,
    )
});
static NC_THEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[\t\n\f\r ._\-;\[\(])(?:NC)(OP|ED)(?:$|[\t\n\f\r ._\-;\]\)])",
        true,
    )
});
static EPISODE_RANGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[\t\n\f\r ._\-;:\[])(?:Episode|Ep)\.?[\t\n\f\r ]*(\d{1,4})[\t\n\f\r ]*\+[\t\n\f\r ]*\d{1,4}",
        true,
    )
});
static EXTRA_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(deleted scenes?|extended[\t\n\f\r ]+scenes?|trailers?|gallery|alternate endings?|interviews?|behind the scenes|behind[\t\n\f\r ]+the[\t\n\f\r ]+stor(?:y|ies)|featurettes?|music videos?|samples?|extras?|gag[\t\n\f\r ]+reels?|blooper[\t\n\f\r ]+reels?|outtakes?|tv[\t\n\f\r ]+spots?|making[\t\n\f\r ]+of|meet[\t\n\f\r ]+the[\t\n\f\r ]+cast|visual[\t\n\f\r ]+effects|in[\t\n\f\r ]+search[\t\n\f\r ]+of|how[\t\n\f\r ]+to[\t\n\f\r ]+survive|previz|production[\t\n\f\r ]+design|time[\t\n\f\r \-]*lapse[\t\n\f\r ]+videos?|secret[\t\n\f\r ]+auditions?)",
        true,
    )
});
static YEAR_ONLY_RE: LazyLock<Regex> = LazyLock::new(|| re(r"^(\d{4})$", false));
static MOVIE_MARKER_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)^(.*?)[\t\n\f\r ._\-]+(?:the[\t\n\f\r ._\-]+)?movie(?:[\t\n\f\r ._\-]+\d{1,3})?$",
        true,
    )
});
static SEASON_PACK_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)(?:^|[\t\n\f\r ._\-\[\]])(?:Season[\t\n\f\r ._\-]*(\d{1,2})|S(\d{1,2}))(?:$|[\t\n\f\r ._\-\[\]])",
        true,
    )
});
static SEASON_TOKEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)[\t\n\f\r ._\-]+(?:Season[\t\n\f\r ._\-]*\d{1,2}|S\d{1,2})(?:$|[\t\n\f\r ._\-])",
        true,
    )
});
static COMPLETE_TOKEN_RE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)[\t\n\f\r ._\-]+COMPLETE(?:$|[\t\n\f\r ._\-])", true));

pub(crate) fn has_letter(s: &str) -> bool {
    s.chars().any(char::is_alphabetic)
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

pub(crate) fn word_bounded_match(re: &Regex, hay: &str) -> bool {
    let mut from = 0usize;
    loop {
        let Some((a, b)) = re.find(&hay[from..]) else {
            return false;
        };
        let start = from + a;
        let end = from + b;
        let start_ok = start == 0 || !hay[..start].chars().next_back().is_some_and(is_word_char);
        let end_ok =
            end == hay.len() || hay[end..].chars().next().is_some_and(|c| !is_word_char(c));
        if start_ok && end_ok {
            return true;
        }
        let Some(c) = hay[start..].chars().next() else {
            return false;
        };
        from = start + c.len_utf8();
    }
}

pub(crate) fn extra_re_matches(s: &str) -> bool {
    word_bounded_match(&EXTRA_RE, s)
}

pub(crate) fn is_theme(title: &str, tag: &str) -> bool {
    THEME_RE.is_match(title)
        || THEME_RE.is_match(tag)
        || NC_THEME_RE.is_match(title)
        || NC_THEME_RE.is_match(tag)
}

pub fn parse_raw(raw_title: &str) -> Query {
    let s = raw_title
        .strip_suffix(POT_PLAYER_SUFFIX)
        .unwrap_or(raw_title);
    let c = titleclean::clean(s);
    let mut q = parse(&c.title, &c.episode_tag, &c.episode_name);
    salvage_year(&mut q, &c.episode_tag, s, &c.episode_name);
    salvage_season_pack(&mut q, s);
    // The year can survive in the cleaned title when an edition follows it.
    if q.kind == Kind::MOVIE && q.year > 0 {
        static EXTENDED: LazyLock<Regex> =
            LazyLock::new(|| re(r"(?i) +extended(?: +(?:cut|edition|version))?$", true));
        if let Some((start, _)) = EXTENDED.find(&q.title) {
            let base = q.title[..start].trim_end();
            let title = base
                .strip_suffix(&format!(" {}", q.year))
                .unwrap_or(base)
                .trim_end();
            if !title.is_empty() {
                q.title = title.to_owned();
            }
        }
    }
    q
}

fn salvage_year(q: &mut Query, tag: &str, raw: &str, name: &str) {
    if q.kind == Kind::SERIES
        && q.absolute
        && q.season == 0
        && q.episode > 0
        && tag.trim() == format!("E{}", q.episode)
        && let Some((n, year, num_start)) = sequel_year_pos(raw)
        && n == q.episode
        && !is_dash_connector_before(raw, num_start)
    {
        let title = format!("{} {}", q.title, n);
        *q = Query {
            kind: Kind::MOVIE,
            title: title.trim().to_string(),
            year,
            ..Query::default()
        };
        return;
    }
    if q.kind == Kind::SERIES
        && q.absolute
        && q.season == 0
        && q.episode > 0
        && tag.trim() == format!("E{}", q.episode)
        && !q
            .title
            .trim()
            .eq_ignore_ascii_case(&format!("E{}", q.episode))
        && let Some(raw_year) = spaced_sequel_year(raw, q.episode)
    {
        let (rest, name_year) = strip_trailing_year(name);
        let year = if is_year_num(name_year) {
            name_year
        } else {
            raw_year
        };
        let title = if rest.is_empty() {
            format!("{} {}", q.title, q.episode)
        } else {
            format!("{} {} {}", q.title, q.episode, rest)
        };
        *q = Query {
            kind: Kind::MOVIE,
            title: title.trim().to_string(),
            year,
            ..Query::default()
        };
        return;
    }
    if q.kind == Kind::MOVIE
        && q.season == 0
        && q.episode == 0
        && let Some(p) = paren_year(raw)
        && q.year != p
        && q.year != 0
        && bare_year_before_paren(raw, q.year, p)
    {
        let title = format!("{} {}", q.title, q.year);
        *q = Query {
            kind: Kind::MOVIE,
            title: title.trim().to_string(),
            year: p,
            ..Query::default()
        };
        return;
    }
    if q.year == 0 && q.kind == Kind::MOVIE {
        q.year = raw_year(raw).unwrap_or(0);
    }
}

fn raw_year(s: &str) -> Option<i32> {
    if let Some(p) = paren_year(s) {
        return Some(p);
    }
    let b = s.as_bytes();
    let mut i = 0;
    let mut last: Option<i32> = None;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i - start != 4 {
            continue;
        }
        let before_ok = start == 0 || !b[start - 1].is_ascii_alphanumeric();
        let after_ok = i == b.len() || !b[i].is_ascii_alphanumeric();
        if before_ok && after_ok {
            let year: i32 = s[start..i].parse().unwrap_or(0);
            if is_year_num(year) {
                last = Some(year);
            }
        }
    }
    last
}

fn sequel_year_pos(s: &str) -> Option<(i32, i32, usize)> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'(' {
            i += 1;
            continue;
        }
        if let Some(year) = paren_year_at(b, i + 1) {
            let mut j = i;
            while j > 0 && matches!(b[j - 1], b' ' | b'\t' | b'.' | b'_' | b'-') {
                j -= 1;
            }
            let end = j;
            let mut start = j;
            while start > 0 && b[start - 1].is_ascii_digit() {
                start -= 1;
            }
            if start < end
                && end - start <= 3
                && (start == 0 || !b[start - 1].is_ascii_alphanumeric())
                && let Ok(n) = s[start..end].parse::<i32>()
                && n > 0
            {
                return Some((n, year, start));
            }
        }
        i += 1;
    }
    None
}

fn is_dash_connector_before(s: &str, num_start: usize) -> bool {
    let b = s.as_bytes();
    let mut j = num_start.min(b.len());
    while j > 0 && matches!(b[j - 1], b' ' | b'\t') {
        j -= 1;
    }
    j > 0 && b[j - 1] == b'-'
}

fn episode_token_before(s: &str, end: usize) -> bool {
    let b = s.as_bytes();
    let mut start = end;
    while start > 0 && b[start - 1].is_ascii_alphabetic() {
        start -= 1;
    }
    let word = &s[start..end];
    word.eq_ignore_ascii_case("episode")
        || word.eq_ignore_ascii_case("ep")
        || word.eq_ignore_ascii_case("e")
}

fn spaced_sequel_year(s: &str, n: i32) -> Option<i32> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let start = i;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        let end = i;
        if end - start > 3 || start == 0 || end == b.len() || b[start - 1] != b' ' || b[end] != b' '
        {
            continue;
        }
        let mut j = start;
        while j > 0 && b[j - 1] == b' ' {
            j -= 1;
        }
        if j == 0 || !b[j - 1].is_ascii_alphabetic() || episode_token_before(s, j) {
            continue;
        }
        if s[start..end].parse::<i32>().ok() != Some(n) || n <= 0 {
            continue;
        }
        let year = paren_year(&s[end..]).or_else(|| raw_year(&s[end..]))?;
        if is_year_num(year) {
            return Some(year);
        }
    }
    None
}

fn strip_trailing_year(s: &str) -> (&str, i32) {
    if let Some(caps) = YEAR_SUFFIX_RE.captures(s) {
        let y = atoi(group(&caps, 2));
        if is_year_num(y) {
            return (group(&caps, 1).trim(), y);
        }
    }
    (s.trim(), 0)
}

fn season_pack_number(s: &str) -> Option<i64> {
    let mut from = 0usize;
    loop {
        let hay = &s[from..];
        let (mstart, mend) = SEASON_PACK_RE.find(hay)?;
        let caps = SEASON_PACK_RE.captures(hay)?;
        let a = group(&caps, 1);
        let b = group(&caps, 2);
        let raw = if a.is_empty() { b } else { a };
        let n = atoi64(raw);
        if n > 0 && s[..from + mstart].chars().any(char::is_alphabetic) {
            return Some(n);
        }
        if mend == 0 {
            return None;
        }
        from += mend;
    }
}

fn strip_season_pack_noise(s: &str) -> String {
    let t = SEASON_TOKEN_RE.replace_all(s, " ");
    COMPLETE_TOKEN_RE
        .replace_all(&t, " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn salvage_season_pack(q: &mut Query, raw: &str) {
    if q.kind != Kind::MOVIE || q.season != 0 || q.episode != 0 {
        return;
    }
    let Some(season) = season_pack_number(raw) else {
        return;
    };
    let title = strip_season_pack_noise(&q.title);
    if title.is_empty() || !has_letter(&title) {
        return;
    }
    *q = Query {
        kind: Kind::SERIES,
        title,
        season,
        ..Query::default()
    };
}

fn paren_year(s: &str) -> Option<i32> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'('
            && let Some(year) = paren_year_at(b, i + 1)
        {
            return Some(year);
        }
        i += 1;
    }
    None
}

fn bare_year_before_paren(raw: &str, year: i32, paren: i32) -> bool {
    let b = raw.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'(' && paren_year_at(b, i + 1) == Some(paren) {
            let mut j = i;
            while j > 0 && matches!(b[j - 1], b' ' | b'\t' | b'.' | b'_' | b'-') {
                j -= 1;
            }
            if j >= 4 && b[j - 4..j].iter().all(u8::is_ascii_digit) {
                let before_ok = j == 4 || !b[j - 5].is_ascii_alphanumeric();
                if before_ok
                    && let Ok(y) = std::str::from_utf8(&b[j - 4..j])
                        .unwrap_or("")
                        .parse::<i32>()
                    && y == year
                {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

fn paren_year_at(b: &[u8], i: usize) -> Option<i32> {
    if i + 5 > b.len() || !b[i..i + 4].iter().all(u8::is_ascii_digit) || b[i + 4] != b')' {
        return None;
    }
    let year: i32 = std::str::from_utf8(&b[i..i + 4]).ok()?.parse().ok()?;
    if is_year_num(year) { Some(year) } else { None }
}

pub fn parse(title: &str, episode_tag: &str, episode_name: &str) -> Query {
    let mut t = title.trim().to_string();
    let mut year = 0;
    if let Some(caps) = YEAR_SUFFIX_RE.captures(&t) {
        let y = atoi(group(&caps, 2));
        if is_year_num(y) {
            year = y;
            t = group(&caps, 1).trim().to_string();
        }
    }
    if is_theme(&t, episode_tag.trim()) {
        return Query {
            kind: Kind::UNKNOWN,
            title: t,
            year,
            ..Query::default()
        };
    }
    let mut q = Query {
        kind: Kind::MOVIE,
        title: t,
        year,
        ..Query::default()
    };
    let tag = episode_tag.trim();
    let mut strong = false;
    if !tag.is_empty() {
        if SEASON_EPISODE_RE.is_match(tag) {
            let caps = SEASON_EPISODE_RE.captures(tag).expect("is_match agreed");
            q.season = atoi64(group(&caps, 1));
            q.episode = atoi(group(&caps, 2));
            strong = true;
        } else if EPISODE_ONLY_RE.is_match(tag) {
            let caps = EPISODE_ONLY_RE.captures(tag).expect("is_match agreed");
            let n = atoi(group(&caps, 1));
            if !is_year_num(n) {
                q.episode = n;
                q.absolute = true;
            }
        }
    }
    if !strong
        && let Some((n, head)) = range_episode(&q.title)
        && n > 0
    {
        q.season = 0;
        q.episode = n;
        q.absolute = true;
        q.kind = Kind::SERIES;
        if !head.is_empty() {
            q.title = head;
        }
        return q;
    }
    if !strong
        && !extra_re_matches(&q.title)
        && let Some(base) = movie_marker(&q.title)
        && (q.season > 0 || q.episode > 0 || !episode_name.trim().is_empty())
    {
        let sub = episode_name.trim();
        let base = if sub.is_empty() {
            base
        } else {
            format!("{base}: {sub}")
        };
        return Query {
            kind: Kind::MOVIE,
            title: base,
            year,
            ..Query::default()
        };
    }
    if q.episode > 0 || q.season > 0 {
        q.kind = Kind::SERIES;
        return q;
    }
    if extra_re_matches(&q.title) {
        return Query {
            kind: Kind::UNKNOWN,
            title: q.title,
            year,
            ..Query::default()
        };
    }
    if q.title.is_empty() || !has_letter(&q.title) {
        if let Some(caps) = YEAR_ONLY_RE.captures(&q.title) {
            let y = atoi(group(&caps, 1));
            if is_year_num(y) {
                return Query {
                    kind: Kind::MOVIE,
                    title: q.title,
                    year: y,
                    ..Query::default()
                };
            }
        }
        return Query {
            kind: Kind::UNKNOWN,
            title: q.title,
            year,
            ..Query::default()
        };
    }
    q
}

fn movie_marker(t: &str) -> Option<String> {
    let caps = MOVIE_MARKER_RE.captures(t)?;
    let base = group(&caps, 1).trim();
    if base.is_empty() || !has_letter(base) {
        return None;
    }
    Some(base.to_string())
}

fn range_episode(t: &str) -> Option<(i32, String)> {
    let (mstart, _) = EPISODE_RANGE_RE.find(t)?;
    let caps = EPISODE_RANGE_RE.captures(t).expect("find agreed");
    let n = atoi(group(&caps, 1));
    if n <= 0 || is_year_num(n) {
        return None;
    }
    let head = t[..mstart]
        .trim()
        .trim_end_matches([' ', '\t', '.', '_', '-', ';', ':', '(', '[']);
    Some((n, head.to_string()))
}

pub(crate) fn is_year_num(n: i32) -> bool {
    (1900..=2100).contains(&n)
}

pub(crate) fn atoi64(s: &str) -> i64 {
    match s.parse::<i64>() {
        Ok(n) => n,
        Err(_) if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) => i64::MAX,
        Err(_) => 0,
    }
}

fn atoi(s: &str) -> i32 {
    s.parse().unwrap_or(0)
}

pub(crate) fn group<'a>(caps: &[Option<&'a str>], i: usize) -> &'a str {
    caps.get(i).copied().flatten().unwrap_or("")
}

pub fn date_year(s: &str) -> i32 {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() < 4 {
        return 0;
    }
    let mut y = 0i32;
    for &c in &b[..4] {
        if !c.is_ascii_digit() {
            return 0;
        }
        y = y * 10 + i32::from(c - b'0');
    }
    if is_year_num(y) { y } else { 0 }
}
