use std::time::Duration;

use metadata_core::match_::{ShowCand, pick_best_show};
use metadata_core::types::{Episode, Kind, Media, Query, normalize_url, runtime_length};
use metadata_http::cancel::Cancel;
use metadata_http::http::{HttpClient, decode_capped, drain_and_close};
use serde_json::json;
use ureq::http::StatusCode;

use crate::Error;
use crate::artwork::{cap_synopsis, strip_html};
use crate::serdeutil::null_default;

pub const JUSTWATCH_DEFAULT_BASE: &str = "https://apis.justwatch.com";

pub const JW_IMAGE_BASE: &str = "https://images.justwatch.com";

const JUSTWATCH_SEARCH_FIRST: u32 = 8;

// The picker page is wider than find()'s pick: a 2026 release can sit below
// eight POPULAR titles that share its name.
const JUSTWATCH_ROWS_FIRST: u32 = 20;

pub struct JustWatchSource {
    base: String,
    client: HttpClient,
}

impl JustWatchSource {
    pub fn new(base: impl Into<String>, client: HttpClient) -> JustWatchSource {
        JustWatchSource {
            base: base.into(),
            client,
        }
    }

    fn base_url(&self) -> &str {
        if self.base.is_empty() {
            JUSTWATCH_DEFAULT_BASE
        } else {
            &self.base
        }
    }
}

impl Default for JustWatchSource {
    fn default() -> JustWatchSource {
        JustWatchSource::new("", HttpClient::new(Duration::ZERO))
    }
}

const JUSTWATCH_QUERY: &str = "query GetSearchTitles($searchTitlesFilter: TitleFilter!, $country: Country!, $language: Language!, $first: Int!) { popularTitles(country: $country, filter: $searchTitlesFilter, first: $first, sortBy: POPULAR, sortRandomSeed: 0) { edges { node { id objectId objectType content(country: $country, language: $language) { title posterUrl shortDescription originalReleaseYear runtime genres { shortName } } __typename } __typename } } }";

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwContent {
    #[serde(default, deserialize_with = "null_default")]
    title: String,
    #[serde(rename = "posterUrl", default, deserialize_with = "null_default")]
    poster_url: String,
    #[serde(
        rename = "shortDescription",
        default,
        deserialize_with = "null_default"
    )]
    short_description: String,
    #[serde(rename = "originalReleaseYear", default)]
    original_release_year: Option<i32>,
    #[serde(default)]
    runtime: Option<i32>,
    #[serde(default, deserialize_with = "null_default")]
    genres: Vec<JwGenre>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwGenre {
    #[serde(rename = "shortName", default, deserialize_with = "null_default")]
    short_name: String,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwNode {
    #[serde(default, deserialize_with = "null_default")]
    id: String,
    #[serde(rename = "objectType", default, deserialize_with = "null_default")]
    object_type: String,
    #[serde(default)]
    content: Option<JwContent>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwEdge {
    #[serde(default)]
    node: Option<JwNode>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwPopular {
    #[serde(default, deserialize_with = "null_default")]
    edges: Vec<JwEdge>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwData {
    #[serde(rename = "popularTitles", default)]
    popular_titles: Option<JwPopular>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct JwResp {
    #[serde(default)]
    data: Option<JwData>,
}

fn jw_artwork(template: &str) -> String {
    let url = template
        .trim()
        .replace("{profile}", "s718")
        .replace("{format}", "jpg");
    if url.trim().is_empty() || url.contains('{') {
        return String::new();
    }
    if url.starts_with("http") {
        return normalize_url(&url);
    }
    normalize_url(&format!("{JW_IMAGE_BASE}{url}"))
}

impl JustWatchSource {
    fn pick(&self, cancel: &Cancel, q: &Query) -> Result<Option<(JwNode, JwContent)>, Error> {
        let mut filter = json!({
            "searchQuery": q.title,
            "includeTitlesWithoutUrl": true,
        });
        if q.kind == Kind::MOVIE
            && let Some(obj) = filter.as_object_mut()
        {
            obj.insert("objectTypes".to_string(), json!(["MOVIE"]));
        }
        let payload = json!({
            "operationName": "GetSearchTitles",
            "variables": {
                "searchTitlesFilter": filter,
                "country": "US",
                "language": "en",
                "first": JUSTWATCH_SEARCH_FIRST,
            },
            "query": JUSTWATCH_QUERY,
        });
        let url = format!("{}/graphql", self.base_url());
        let response = self.client.post_json_idempotent(cancel, &url, &payload)?;
        if response.status() == StatusCode::NOT_FOUND {
            drain_and_close(response);
            return Ok(None);
        }
        let parsed: JwResp = decode_capped(response)?;
        let mut cands: Vec<ShowCand> = Vec::new();
        let mut entries: Vec<(JwNode, JwContent)> = Vec::new();
        let mut years: Vec<i32> = Vec::new();
        let edges = parsed
            .data
            .and_then(|data| data.popular_titles)
            .map(|popular| popular.edges)
            .unwrap_or_default();
        for edge in edges {
            let Some(node) = edge.node else { continue };
            let Some(content) = node.content.clone() else {
                continue;
            };
            if q.kind == Kind::MOVIE && node.object_type.eq_ignore_ascii_case("SHOW") {
                continue;
            }
            if node.id.trim().is_empty() {
                continue;
            }
            let name = content.title.trim().to_string();
            if name.is_empty() {
                continue;
            }
            cands.push(ShowCand {
                name,
                weight: 0,
                episode_count: 0,
                aliases: Vec::new(),
            });
            years.push(content.original_release_year.unwrap_or(0));
            entries.push((node, content));
        }
        if cands.is_empty() {
            return Ok(None);
        }
        let Some(winner) = pick_best_show(&q.title, &cands) else {
            return Ok(None);
        };
        let mut winner_idx = None;
        for (i, cand) in cands.iter().enumerate() {
            if *cand == winner {
                winner_idx = Some(i);
                break;
            }
        }
        let Some(winner_idx) = winner_idx else {
            return Ok(None);
        };
        let take = crate::yearpref::prefer_year_match(&q.title, q.year, &cands, &years, winner_idx);
        // Keep popularity order on ties. Duration can only promote a namesake.
        let mut best = take;
        if q.kind == Kind::MOVIE && q.playback_minutes > 0 {
            let title = crate::yearpref::tokens(&cands[take].name);
            let distance = |i: usize| {
                entries[i]
                    .1
                    .runtime
                    .filter(|&m| m > 0)
                    .map_or(u32::MAX, |m| m.abs_diff(q.playback_minutes))
            };
            for i in 0..entries.len() {
                if years[i] == years[take]
                    && distance(i) <= 5
                    && distance(i) < distance(best)
                    && crate::yearpref::tokens(&cands[i].name) == title
                {
                    best = i;
                }
            }
        }
        Ok(Some(entries.swap_remove(best)))
    }
}

impl crate::resolver::Source for JustWatchSource {
    fn name(&self) -> &str {
        "justwatch"
    }

    fn find_all(&self, cancel: &Cancel, q: &Query) -> Result<Vec<Media>, Error> {
        self.rows(cancel, q)
    }

    fn find(&self, cancel: &Cancel, q: &Query) -> Result<Option<Media>, Error> {
        if q.kind == Kind::SERIES || q.title.is_empty() {
            return Ok(None);
        }
        let Some((node, content)) = self.pick(cancel, q)? else {
            return Ok(None);
        };
        let title = content.title.trim().to_string();
        if title.is_empty() {
            return Ok(None);
        }
        let year = content.original_release_year.unwrap_or(0);
        let artwork = jw_artwork(&content.poster_url);
        let synopsis = cap_synopsis(&strip_html(&content.short_description));
        let length = runtime_length(content.runtime.unwrap_or(0));
        let genres = jw_genres(&content.genres);
        let object_type = node.object_type.trim().to_ascii_uppercase();
        if q.kind == Kind::MOVIE || object_type == "MOVIE" {
            return Ok(Some(Media {
                source: "justwatch".to_string(),
                source_id: node.id.trim().to_string(),
                kind: Kind::MOVIE,
                title,
                year,
                artwork,
                synopsis,
                genres,
                length,
                show_url: String::new(),
                episode_url: String::new(),
                movie_url: String::new(),
                trailer_url: String::new(),
                episodes: Vec::new(),
                episode_count: 0,
                fetched_at: crate::timefmt::now_rfc3339(),
            }));
        }
        if object_type == "SHOW" {
            return Ok(Some(Media {
                source: "justwatch".to_string(),
                source_id: node.id.trim().to_string(),
                kind: Kind::SERIES,
                title,
                year,
                artwork,
                synopsis,
                genres,
                length,
                show_url: String::new(),
                episode_url: String::new(),
                movie_url: String::new(),
                trailer_url: String::new(),
                episodes: Vec::new(),
                episode_count: 0,
                fetched_at: crate::timefmt::now_rfc3339(),
            }));
        }
        Ok(None)
    }
}

impl JustWatchSource {
    /// Every row the search returns, in JustWatch's own POPULAR order. The
    /// order is the popularity signal, so the caller keeps it on a tie.
    fn rows(&self, cancel: &Cancel, q: &Query) -> Result<Vec<Media>, Error> {
        let mut filter = json!({
            "searchQuery": q.title,
            "includeTitlesWithoutUrl": true,
        });
        if q.kind == Kind::MOVIE
            && let Some(obj) = filter.as_object_mut()
        {
            obj.insert("objectTypes".to_string(), json!(["MOVIE"]));
        }
        let payload = json!({
            "operationName": "GetSearchTitles",
            "variables": {
                "searchTitlesFilter": filter,
                "country": "US",
                "language": "en",
                "first": JUSTWATCH_ROWS_FIRST,
            },
            "query": JUSTWATCH_QUERY,
        });
        let url = format!("{}/graphql", self.base_url());
        let response = self.client.post_json_idempotent(cancel, &url, &payload)?;
        if response.status() == StatusCode::NOT_FOUND {
            drain_and_close(response);
            return Ok(Vec::new());
        }
        let parsed: JwResp = decode_capped(response)?;
        let edges = parsed
            .data
            .and_then(|data| data.popular_titles)
            .map(|popular| popular.edges)
            .unwrap_or_default();
        let mut out: Vec<Media> = Vec::new();
        for edge in edges {
            let Some(node) = edge.node else { continue };
            let Some(content) = node.content else {
                continue;
            };
            let id = node.id.trim();
            let title = content.title.trim();
            if id.is_empty() || title.is_empty() {
                continue;
            }
            let object_type = node.object_type.trim().to_ascii_uppercase();
            let kind = match object_type.as_str() {
                "MOVIE" => Kind::MOVIE,
                "SHOW" => Kind::SERIES,
                _ => continue,
            };
            if q.kind == Kind::MOVIE && kind != Kind::MOVIE {
                continue;
            }
            out.push(Media {
                source: "justwatch".to_string(),
                source_id: id.to_string(),
                kind,
                title: title.to_string(),
                year: content.original_release_year.unwrap_or(0),
                artwork: jw_artwork(&content.poster_url),
                synopsis: cap_synopsis(&strip_html(&content.short_description)),
                genres: jw_genres(&content.genres),
                length: runtime_length(content.runtime.unwrap_or(0)),
                episodes: Vec::new(),
                episode_count: 0,
                fetched_at: crate::timefmt::now_rfc3339(),
                ..Media::default()
            });
        }
        out.truncate(crate::resolver::FIND_ALL_LIMIT);
        Ok(out)
    }
}

// JustWatch GraphQL returns genre shortName codes. The live genre catalog
// (apis.justwatch.com/content/genres/locale/en_US) and title pages confirm
// these codes; an unlisted code passes through unchanged so nothing is lost.
fn jw_genre_name(code: &str) -> &str {
    match code {
        "act" => "Action",
        "ani" => "Animation",
        "cmy" => "Comedy",
        "crm" => "Crime",
        "doc" => "Documentary",
        "drm" => "Drama",
        "eur" => "European",
        "fml" => "Family",
        "fnt" => "Fantasy",
        "hrr" => "Horror",
        "hst" => "History",
        "msc" => "Music",
        "rly" => "Reality",
        "rma" => "Romance",
        "scf" => "Sci-Fi",
        "spt" => "Sport",
        "trl" => "Thriller",
        "war" => "War",
        "wsn" => "Western",
        other => other,
    }
}

fn jw_genres(genres: &[JwGenre]) -> String {
    let mut names: Vec<&str> = Vec::new();
    for genre in genres {
        let name = jw_genre_name(genre.short_name.trim());
        if name.is_empty() || names.contains(&name) {
            continue;
        }
        names.push(name);
    }
    names.join(", ")
}

pub(crate) fn episode_stubs(count: i32, season: i32) -> Vec<Episode> {
    if count <= 0 {
        return Vec::new();
    }
    (1..=count)
        .map(|number| Episode {
            season,
            number,
            ..Episode::default()
        })
        .collect()
}
