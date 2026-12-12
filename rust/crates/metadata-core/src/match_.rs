use std::collections::HashSet;

use titleclean::javacompat::jdk_is_mn;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShowCand {
    pub name: String,
    pub weight: i32,
    pub episode_count: i32,
    pub aliases: Vec<String>,
}

pub(crate) const MATCH_MIN_SIMILARITY: f64 = 0.5;
pub(crate) const MATCH_TIE_MARGIN: f64 = 0.1;
const MATCH_TIE_EPSILON: f64 = 1e-9;

fn folded_accent(r: char) -> Option<&'static str> {
    match r {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ȁ' | 'ȃ' => {
            Some("a")
        }
        'æ' => Some("ae"),
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => Some("c"),
        'ď' => Some("d"),
        'ð' => Some("d"),
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ȅ' | 'ȇ' => Some("e"),
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => Some("g"),
        'ĥ' => Some("h"),
        'ì' | 'í' | 'î' | 'ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ǐ' | 'ȉ' | 'ȋ' | 'ı' => {
            Some("i")
        }
        'ĵ' => Some("j"),
        'ķ' => Some("k"),
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => Some("l"),
        'ñ' | 'ń' | 'ņ' | 'ň' | 'ŉ' => Some("n"),
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ǒ' | 'ȍ' | 'ȏ' => {
            Some("o")
        }
        'œ' => Some("oe"),
        'ŕ' | 'ŗ' | 'ř' => Some("r"),
        'ß' => Some("ss"),
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => Some("s"),
        'ţ' | 'ť' | 'ŧ' | 'ț' => Some("t"),
        'þ' => Some("th"),
        'ù' | 'ú' | 'û' | 'ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ǔ' | 'ȕ' | 'ȗ' => {
            Some("u")
        }
        'ŵ' => Some("w"),
        'ý' | 'ÿ' | 'ŷ' => Some("y"),
        'ź' | 'ż' | 'ž' => Some("z"),
        _ => None,
    }
}

pub fn normalize_title(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for r in s.to_lowercase().chars() {
        if jdk_is_mn(r) {
            continue;
        }
        if let Some(rep) = folded_accent(r) {
            out.push_str(rep);
            continue;
        }
        if r.is_alphabetic() || r.is_numeric() {
            out.push(r);
            continue;
        }
        out.push(' ');
    }
    let mut tokens: Vec<String> = out.split_whitespace().map(str::to_string).collect();
    if let Some(last) = tokens.last_mut()
        && let Some(digit) = sequel_numeral(last)
    {
        *last = digit.to_string();
    }
    tokens.join(" ")
}

fn sequel_numeral(token: &str) -> Option<u32> {
    match token {
        "i" => Some(1),
        "ii" => Some(2),
        "iii" => Some(3),
        "iv" => Some(4),
        "v" => Some(5),
        "vi" => Some(6),
        "vii" => Some(7),
        "viii" => Some(8),
        "ix" => Some(9),
        "x" => Some(10),
        _ => None,
    }
}

pub fn title_similarity(query: &str, candidate: &str) -> f64 {
    let nq = normalize_title(query);
    title_similarity_normalized_query(&nq, candidate)
}

pub fn title_similarity_normalized_query(normalized_query: &str, candidate: &str) -> f64 {
    let nc = normalize_title(candidate);
    similarity_normalized(normalized_query, &nc)
}

fn dedup_order<T: Copy + Eq + std::hash::Hash>(units: impl IntoIterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for u in units {
        if seen.insert(u) {
            out.push(u);
        }
    }
    out
}

fn lcs_len<T: PartialEq>(a: &[T], b: &[T]) -> usize {
    let mut prev = vec![0; b.len() + 1];
    let mut cur = vec![0; b.len() + 1];
    for x in a {
        for (j, y) in b.iter().enumerate() {
            cur[j + 1] = if x == y {
                prev[j] + 1
            } else {
                prev[j + 1].max(cur[j])
            };
        }
        std::mem::swap(&mut prev, &mut cur);
        cur.fill(0);
    }
    prev[b.len()]
}

fn order_factor<T: PartialEq>(q_seq: &[T], c_seq: &[T], inter: usize) -> f64 {
    if inter == 0 {
        return 1.0;
    }
    let ratio = (lcs_len(q_seq, c_seq) as f64 / inter as f64).min(1.0);
    ratio * ratio
}

fn length_factor(q_len: usize, c_len: usize) -> f64 {
    if q_len == 0 || c_len == 0 {
        return 1.0;
    }
    let ratio = q_len.max(c_len) as f64 / q_len.min(c_len) as f64;
    if ratio <= 3.0 {
        1.0
    } else {
        1.0 / (1.0 + 0.15 * (ratio - 3.0))
    }
}

fn similarity_normalized(nq: &str, nc: &str) -> f64 {
    if nq == nc {
        return 1.0;
    }
    if nq.is_empty() || nc.is_empty() {
        return 0.0;
    }
    let q_seq = dedup_order(nq.split_whitespace());
    let c_seq = dedup_order(nc.split_whitespace());
    let qset: HashSet<&str> = q_seq.iter().copied().collect();
    let cset: HashSet<&str> = c_seq.iter().copied().collect();
    let inter = qset.iter().filter(|t| cset.contains(*t)).count();
    if inter == 0 {
        return unspaced_fallback(nq, nc);
    }
    let union = qset.len() + cset.len() - inter;
    let base = 0.7 * inter as f64 / qset.len() as f64 + 0.3 * inter as f64 / union as f64;
    let sim = base * order_factor(&q_seq, &c_seq, inter) * length_factor(q_seq.len(), c_seq.len());
    sim.clamp(0.0, 1.0)
}

fn unspaced_fallback(nq: &str, nc: &str) -> f64 {
    if !nq.chars().any(is_cjk) && !nc.chars().any(is_cjk) {
        return 0.0;
    }
    let q_seq = dedup_order(nq.chars().filter(|c| *c != ' '));
    let c_seq = dedup_order(nc.chars().filter(|c| *c != ' '));
    if q_seq.is_empty() || c_seq.is_empty() {
        return 0.0;
    }
    let qchars: HashSet<char> = q_seq.iter().copied().collect();
    let cchars: HashSet<char> = c_seq.iter().copied().collect();
    let inter = qchars.intersection(&cchars).count();
    if inter == 0 {
        return 0.0;
    }
    let union = q_seq.len() + c_seq.len() - inter;
    let base = 0.7 * inter as f64 / q_seq.len() as f64 + 0.3 * inter as f64 / union as f64;
    let sim = base * order_factor(&q_seq, &c_seq, inter) * length_factor(q_seq.len(), c_seq.len());
    sim.clamp(0.0, 1.0)
}

fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}'
        | '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3100}'..='\u{312F}')
}

pub fn pick_best_show(query: &str, cands: &[ShowCand]) -> Option<ShowCand> {
    if cands.is_empty() {
        return None;
    }
    let normalized_query = normalize_title(query);
    let sims: Vec<f64> = cands
        .iter()
        .map(|c| {
            let mut best = title_similarity_normalized_query(&normalized_query, &c.name);
            for alias in &c.aliases {
                best = best.max(title_similarity_normalized_query(&normalized_query, alias));
            }
            best
        })
        .collect();
    let top = sims.iter().copied().fold(-1.0f64, f64::max);
    if top < MATCH_MIN_SIMILARITY {
        return None;
    }
    let has_exact = sims.contains(&1.0);
    let mut idx: Option<usize> = None;
    for (i, c) in cands.iter().enumerate() {
        if has_exact {
            if sims[i] != 1.0 {
                continue;
            }
        } else if sims[i] < top - MATCH_TIE_MARGIN - MATCH_TIE_EPSILON {
            continue;
        }
        let Some(j) = idx else {
            idx = Some(i);
            continue;
        };
        let b = &cands[j];
        if c.weight != b.weight {
            if c.weight > b.weight {
                idx = Some(i);
            }
        } else if c.episode_count != b.episode_count {
            if c.episode_count > b.episode_count {
                idx = Some(i);
            }
        } else if sims[i] > sims[j] {
            idx = Some(i);
        }
    }
    idx.map(|i| cands[i].clone())
}
