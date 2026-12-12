use metadata_core::match_::{ShowCand, pick_best_show};

pub(crate) fn tokens(s: &str) -> Vec<String> {
    s.to_lowercase()
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

fn covers_candidate(query: &str, cand: &ShowCand) -> bool {
    std::iter::once(cand.name.as_str())
        .chain(cand.aliases.iter().map(String::as_str))
        .any(|title| covers_title(query, title))
}

fn covers_title(query: &str, candidate: &str) -> bool {
    let q = tokens(query);
    if q.is_empty() {
        return false;
    }
    let c = tokens(candidate);
    q.iter().all(|t| c.contains(t))
}

pub(crate) fn prefer_year_match(
    query: &str,
    query_year: i32,
    cands: &[ShowCand],
    years: &[i32],
    winner: usize,
) -> usize {
    if query_year <= 0 || winner >= cands.len() || cands.len() != years.len() {
        return winner;
    }
    if years[winner] == query_year {
        return winner;
    }
    let mut sub: Vec<ShowCand> = Vec::new();
    let mut back: Vec<usize> = Vec::new();
    for (i, cand) in cands.iter().enumerate() {
        if years[i] == query_year && covers_candidate(query, cand) {
            sub.push(cand.clone());
            back.push(i);
        }
    }
    if sub.is_empty() {
        return winner;
    }
    let Some(alt) = pick_best_show(query, &sub) else {
        return winner;
    };
    sub.iter()
        .position(|c| *c == alt)
        .map(|at| back[at])
        .unwrap_or(winner)
}
