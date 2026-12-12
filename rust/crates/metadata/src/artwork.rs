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

pub fn cap_synopsis(s: &str) -> String {
    let s = s.trim();
    if s.encode_utf16().count() <= MAX_SYNOPSIS_UNITS {
        return s.to_string();
    }
    let runes: Vec<char> = s.chars().collect();
    let mut used = 0usize;
    let mut end = 0usize;
    for (i, r) in runes.iter().enumerate() {
        let sz = r.len_utf16();
        if used + sz > MAX_SYNOPSIS_UNITS {
            break;
        }
        used += sz;
        end = i + 1;
    }
    let mut acc = 0usize;
    let mut half = 0usize;
    for (i, r) in runes.iter().enumerate().take(end) {
        acc += r.len_utf16();
        if acc >= MAX_SYNOPSIS_UNITS / 2 {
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
    for i in (half..cut.len()).rev() {
        if cut[i].is_whitespace() {
            return cut[..i].iter().collect::<String>().trim().to_string();
        }
    }
    cut.iter().collect::<String>().trim().to_string()
}
