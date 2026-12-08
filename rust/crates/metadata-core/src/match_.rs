use std::collections::HashSet;

use titleclean::javacompat::jdk_is_mn;

/// `ShowCand` is one candidate show for title matching. Weight carries the
/// TVmaze show weight (higher ranks more popular/authoritative); EpisodeCount
/// breaks remaining ties toward the fuller catalog entry. `aliases` carries
/// the entry's other titles (an anime entry's romaji name beside its English
/// one): every alias scores exactly like `name`, so a query in one script
/// still finds the entry whose display title is in another. A provider with a
/// single title leaves it empty, which is exactly the old behaviour.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShowCand {
    pub name: String,
    pub weight: i32,
    pub episode_count: i32,
    pub aliases: Vec<String>,
}

/// Tuning for [`pick_best_show`]: candidates need at least this similarity to
/// answer at all, and candidates within [`MATCH_TIE_MARGIN`] of the top
/// similarity form a tie group broken by Weight then EpisodeCount.
pub(crate) const MATCH_MIN_SIMILARITY: f64 = 0.5;
pub(crate) const MATCH_TIE_MARGIN: f64 = 0.1;
/// A float tolerance on the band edge: a candidate exactly 0.1 below the top
/// must stay in the tie group even when the two computed scores differ by one
/// ulp (0.8 vs 0.9 - 0.1 is the motivating case).
const MATCH_TIE_EPSILON: f64 = 1e-9;

/// `foldedAccent` maps a lowercased accented/special Latin rune to ASCII.
/// `None` means the rune is not a special case.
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

/// `normalizeTitle` lowercases, folds punctuation to spaces and diacritics to
/// ASCII, folds a trailing sequel numeral (`ii`→`2`) so `Rocky II` and
/// `Rocky 2` compare equal, and collapses whitespace, so "Re:ZERO", "Mr. Robot" and "Café"
/// compare as "re zero", "mr robot" and "cafe".
///
/// Two deliberate readings of the Go text: `strings.ToLower` is a per-rune
/// simple mapping while Rust's `char::to_lowercase` is the full mapping, whose
/// only multi-char expansion (U+0130 → "i" + U+0307) loses its extra mark to
/// the Mn strip immediately below; and Go's `IsLetter || IsNumber` is read as
/// Rust's `is_alphabetic() || is_numeric()`, which differs only for the
/// Other_Alphabetic spacing marks (Mc) no real title carries.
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

/// The digit a trailing sequel numeral stands for: `i`→`1`, `ii`→`2`,
/// `iii`→`3`, `iv`→`4`, `v`→`5` (plus `vi`–`x` for the longer series), so a
/// digit spelling and the roman spelling compare equal.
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

/// `titleSimilarity` scores query against candidate in [0,1]. Exact normalized
/// equality is 1; otherwise 0.7*coverage (fraction of query tokens found in the
/// candidate) + 0.3*Jaccard, where the Jaccard term supplies the length penalty
/// for much-longer candidates. No query token in the candidate is 0, except
/// that unspaced scripts (CJK, where a comma becomes a space on one side only)
/// fall back to a character-level score so `你好，李焕英` and `你好李焕英`
/// still clear the floor. Both
/// denominators are DEDUPED token sets. The base score is multiplied by
/// the squared order ratio (LCS length of the deduped sequences over the
/// shared unit count, tokens or fallback chars), so reversed units fall
/// below the 0.5 floor, and by a length taper past a 3x size disparity,
/// so extreme containment scores below its old value and loses to a
/// closer candidate. Disparity up to 3x keeps the base score.
pub fn title_similarity(query: &str, candidate: &str) -> f64 {
    let nq = normalize_title(query);
    title_similarity_normalized_query(&nq, candidate)
}

/// Same scoring as title_similarity for a query already normalized with
/// normalize_title: the query normalization runs once for a whole
/// candidate batch instead of once per candidate.
pub fn title_similarity_normalized_query(normalized_query: &str, candidate: &str) -> f64 {
    let nc = normalize_title(candidate);
    similarity_normalized(normalized_query, &nc)
}

fn dedup_order<T: Copy + Eq + std::hash::Hash>(
    units: impl IntoIterator<Item = T>,
) -> Vec<T> {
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

/// Squared LCS ratio over the shared units. Squaring puts a fully
/// reversed two-unit pair (ratio 1/2) below the 0.5 floor, not on it.
fn order_factor<T: PartialEq>(q_seq: &[T], c_seq: &[T], inter: usize) -> f64 {
    if inter == 0 {
        return 1.0;
    }
    let ratio = (lcs_len(q_seq, c_seq) as f64 / inter as f64).min(1.0);
    ratio * ratio
}

/// No taper up to a 3x size disparity (subtitle titles keep the base
/// score); past it, shared units are weak evidence and the score tapers.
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
    let sim = base
        * order_factor(&q_seq, &c_seq, inter)
        * length_factor(q_seq.len(), c_seq.len());
    sim.clamp(0.0, 1.0)
}

/// Character-level fallback for unspaced scripts: when token overlap is empty
/// but either side carries CJK (Han, Hiragana, Katakana, Hangul), score the
/// spaceless character sets with the same 0.7/0.3 shape so a spacing-only
/// difference still clears the floor while unrelated pairs stay at 0.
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
    let base =
        0.7 * inter as f64 / q_seq.len() as f64 + 0.3 * inter as f64 / union as f64;
    let sim = base
        * order_factor(&q_seq, &c_seq, inter)
        * length_factor(q_seq.len(), c_seq.len());
    sim.clamp(0.0, 1.0)
}

/// Whether `c` sits in a CJK script block (Han, Hiragana, Katakana, Hangul,
/// Bopomofo): scripts without word spaces, where token overlap is the wrong
/// measure and characters carry the identity.
fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}'
        | '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}'
        | '\u{AC00}'..='\u{D7AF}' | '\u{1100}'..='\u{11FF}' | '\u{3100}'..='\u{312F}')
}

/// `pickBestShow` picks the candidate best matching query. Each candidate
/// scores its BEST similarity over `name` plus `aliases`, and the rest is
/// unchanged: the top-similarity candidate wins outright unless others fall
/// within [`MATCH_TIE_MARGIN`] of it (an INCLUSIVE `>= top - margin` window),
/// in which case the tie group breaks by higher Weight then higher
/// EpisodeCount then higher similarity, with a full tie keeping the earliest
/// index. The window carries a 1e-9 float tolerance at its edge, so a
/// candidate exactly on the band is not excluded by rounding. Exact normalized matches always outrank near matches: ONE `sim == 1`
/// title (name or alias) anywhere excludes every candidate whose best is not
/// exact. `None` when the list is empty or the best similarity is below
/// [`MATCH_MIN_SIMILARITY`], so the resolver falls through.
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
