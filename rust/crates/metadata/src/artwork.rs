pub const MAX_SYNOPSIS_UNITS: usize = 128;

pub fn first_non_empty(candidates: &[&str]) -> String {
    for candidate in candidates {
        let trimmed = candidate.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    String::new()
}

const HTML_ENTITIES: [(&str, &str); 6] = [
    ("&nbsp;", " "),
    ("&amp;", "&"),
    ("&quot;", "\""),
    ("&#39;", "'"),
    ("&lt;", "<"),
    ("&gt;", ">"),
];

pub fn strip_html(s: &str) -> String {
    if s.trim().is_empty() {
        return String::new();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            let ch = s[i..].chars().next().unwrap_or('\u{fffd}');
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        match bytes[i..].iter().position(|b| *b == b'>') {
            Some(offset) => {
                out.push(' ');
                i += offset + 1;
            }
            None => {
                out.push('<');
                i += 1;
            }
        }
    }
    let mut decoded = out;
    for (from, to) in HTML_ENTITIES {
        if decoded.contains(from) {
            decoded = decoded.replace(from, to);
        }
    }
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Caps the stored note at `MAX_SYNOPSIS_UNITS`, preferring a whole sentence,
/// then a whole word. A cut that is not a whole sentence is signalled with a
/// trailing ellipsis, so the stored note never reads as if it simply stopped.
pub fn cap_synopsis(s: &str) -> String {
    let s = s.trim();
    if s.encode_utf16().count() <= MAX_SYNOPSIS_UNITS {
        return s.to_string();
    }
    let budget = MAX_SYNOPSIS_UNITS - 1;
    let runes: Vec<char> = s.chars().collect();
    let mut used = 0usize;
    let mut end = 0usize;
    for (i, r) in runes.iter().enumerate() {
        let sz = r.len_utf16();
        if used + sz > budget {
            break;
        }
        used += sz;
        end = i + 1;
    }
    let mut acc = 0usize;
    let mut half = 0usize;
    for (i, r) in runes.iter().enumerate().take(end) {
        acc += r.len_utf16();
        if acc >= budget / 2 {
            half = i + 1;
            break;
        }
    }
    let cut = &runes[..end];
    for i in (half..cut.len()).rev() {
        let c = cut[i];
        if (c == '.' || c == '!' || c == '?') && (i + 1 == cut.len() || cut[i + 1].is_whitespace())
        {
            return cut[..=i].iter().collect::<String>().trim().to_string();
        }
    }
    let mut base = String::new();
    for i in (half..cut.len()).rev() {
        if cut[i].is_whitespace() {
            base = cut[..i].iter().collect::<String>().trim().to_string();
            break;
        }
    }
    if base.is_empty() {
        base = cut.iter().collect::<String>().trim().to_string();
    }
    if base.is_empty() {
        return "\u{2026}".to_string();
    }
    format!("{base}\u{2026}")
}

pub(crate) fn minutes(length: &str) -> i32 {
    length
        .trim()
        .trim_end_matches(" min")
        .parse()
        .unwrap_or_default()
}

pub fn runtime_conflicts(playback_minutes: i32, length: &str) -> bool {
    let runtime = minutes(length);
    playback_minutes > 0
        && runtime > 0
        && playback_minutes.abs_diff(runtime) > 15.max(playback_minutes as u32 / 5)
}

pub(crate) fn movie_art_conflicts(
    winner: &metadata_core::types::Media,
    hit: &metadata_core::types::Media,
) -> bool {
    if hit.kind == metadata_core::types::Kind::SERIES {
        return true;
    }
    let a = minutes(&winner.length);
    let b = minutes(&hit.length);
    if a > 0 && b > 0 && a.abs_diff(b) > 5 {
        return true;
    }
    let a = winner.source_id.trim();
    let b = hit.source_id.trim();
    let imdb = |id: &str| {
        id.strip_prefix("tt")
            .is_some_and(|digits| !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
    };
    !a.is_empty()
        && !b.is_empty()
        && a != b
        && ((!winner.source.is_empty() && winner.source == hit.source) || (imdb(a) && imdb(b)))
}
