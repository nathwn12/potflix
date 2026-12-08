use std::time::Duration;

use metadata_core::match_::{ShowCand, pick_best_show};
use metadata_core::parse::date_year;
use metadata_core::types::{Episode, Kind, Media, Query, normalize_url};
use metadata_http::cancel::Cancel;
use metadata_http::http::{HttpClient, decode_capped, drain_and_close};
use ureq::http::StatusCode;

use crate::Error;
use crate::artwork::{cap_synopsis, first_non_empty, strip_html};
use crate::justwatch::episode_stubs;
use crate::serdeutil::null_default;

/// The provider's default host.
pub const BANGUMI_DEFAULT_BASE: &str = "https://api.bgm.tv";

/// Bangumi subject type: anime.
const BANGUMI_TYPE_ANIME: u32 = 2;
/// Bangumi subject type: live TV.
const BANGUMI_TYPE_TV: u32 = 6;
/// Bangumi platform for theatrical films.
const BANGUMI_PLATFORM_MOVIE: &str = "剧场版";

/// How many search candidates one lookup ranks per type.
const BANGUMI_SEARCH_LIMIT: u32 = 10;

/// `bangumiSource`.
pub struct BangumiSource {
    base: String,
    client: HttpClient,
}

/// A positive query season wins. Bangumi subjects are per-season entries, so
/// a query with no season keeps the provider's own TV or anime numbering.
fn episode_season(q: &Query, entry: &BangumiEntry) -> i32 {
    if q.season > 0 {
        i32::try_from(q.season).unwrap_or(0)
    } else if entry.subject_type == BANGUMI_TYPE_ANIME {
        0
    } else {
        1
    }
}

/// The full record for one detail row: detail supplies the episode table,
/// and a subject with no public table keeps numbered stubs.
fn resolved_media(entry: &BangumiEntry, season: i32) -> Media {
    let mut media = bangumi_media(entry, bangumi_kind(entry));
    let table = bangumi_episodes(entry, season);
    media.episodes = if table.is_empty() {
        episode_stubs(bangumi_count(entry), season)
    } else {
        table
    };
    media
}

impl BangumiSource {
    /// A source pointed at `base` (`""` means [`BANGUMI_DEFAULT_BASE`]).
    pub fn new(base: impl Into<String>, client: HttpClient) -> BangumiSource {
        BangumiSource {
            base: base.into(),
            client,
        }
    }

    fn base_url(&self) -> &str {
        if self.base.is_empty() {
            BANGUMI_DEFAULT_BASE
        } else {
            &self.base
        }
    }
}

impl Default for BangumiSource {
    fn default() -> BangumiSource {
        BangumiSource::new("", HttpClient::new(Duration::ZERO))
    }
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BangumiEpisode {
    #[serde(default, deserialize_with = "null_default")]
    sort: i32,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    episode_type: u32,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(rename = "name_cn", default, deserialize_with = "null_default")]
    name_cn: String,
    #[serde(default, deserialize_with = "null_default")]
    desc: String,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(untagged)]
enum BangumiEps {
    Count(i32),
    List(Vec<BangumiEpisode>),
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BangumiImages {
    #[serde(default, deserialize_with = "null_default")]
    large: String,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
pub(crate) struct BangumiEntry {
    #[serde(default, deserialize_with = "null_default")]
    id: i32,
    #[serde(rename = "type", default, deserialize_with = "null_default")]
    subject_type: u32,
    #[serde(default, deserialize_with = "null_default")]
    url: String,
    #[serde(default, deserialize_with = "null_default")]
    name: String,
    #[serde(rename = "name_cn", default, deserialize_with = "null_default")]
    name_cn: String,
    #[serde(default, deserialize_with = "null_default")]
    summary: String,
    #[serde(default)]
    eps: Option<BangumiEps>,
    #[serde(rename = "eps_count", default)]
    eps_count: Option<i32>,
    #[serde(rename = "air_date", default, deserialize_with = "null_default")]
    air_date: String,
    #[serde(default, deserialize_with = "null_default")]
    date: String,
    #[serde(default, deserialize_with = "null_default")]
    platform: String,
    #[serde(default)]
    images: Option<BangumiImages>,
}

#[derive(Debug, Clone, Default, serde::Deserialize)]
struct BangumiSearchResp {
    #[serde(default, deserialize_with = "null_default", alias = "data")]
    list: Vec<BangumiEntry>,
}

/// The display title: the native `name`, falling back to the Chinese title.
fn bangumi_title(entry: &BangumiEntry) -> String {
    if !entry.name.trim().is_empty() {
        return entry.name.trim().to_string();
    }
    entry.name_cn.trim().to_string()
}

/// The provider's own platform: a theatrical film is a movie; TV, OVA, ONA,
/// WEB, specials and unknown platforms stay series.
pub(crate) fn bangumi_kind(entry: &BangumiEntry) -> Kind {
    if entry.platform.trim() == BANGUMI_PLATFORM_MOVIE {
        Kind::MOVIE
    } else {
        Kind::SERIES
    }
}

/// The episode count: `eps_count` wins. A detail `eps` array carries
/// specials, so its length is only a fallback and only main episodes count.
fn bangumi_count(entry: &BangumiEntry) -> i32 {
    let declared = entry.eps_count.unwrap_or(0);
    if declared > 0 {
        return declared;
    }
    match &entry.eps {
        Some(BangumiEps::Count(n)) => *n,
        Some(BangumiEps::List(list)) => list
            .iter()
            .filter(|ep| ep.episode_type == 0 && ep.sort > 0)
            .count() as i32,
        None => 0,
    }
}

/// The public episode table from a detail row. Only main episodes carry a
/// positive `sort`; specials and themes never enter the table.
fn bangumi_episodes(entry: &BangumiEntry, season: i32) -> Vec<Episode> {
    let Some(BangumiEps::List(list)) = &entry.eps else {
        return Vec::new();
    };
    let mut out: Vec<Episode> = list
        .iter()
        .filter(|ep| ep.episode_type == 0 && ep.sort > 0)
        .map(|ep| Episode {
            season,
            number: ep.sort,
            title: first_non_empty(&[&ep.name, &ep.name_cn]),
            artwork: String::new(),
            synopsis: cap_synopsis(&strip_html(&ep.desc)),
            url: normalize_url(&ep.url),
            length: String::new(),
        })
        .collect();
    out.sort_by_key(|episode| episode.number);
    out
}

/// The media record for one subject. Its episode table is the caller's to fill.
fn bangumi_media(entry: &BangumiEntry, kind: Kind) -> Media {
    Media {
        source: "bangumi".to_string(),
        source_id: entry.id.to_string(),
        kind,
        title: bangumi_title(entry),
        year: date_year(&first_non_empty(&[&entry.air_date, &entry.date])),
        artwork: entry
            .images
            .as_ref()
            .map(|images| normalize_url(&images.large))
            .unwrap_or_default(),
        synopsis: cap_synopsis(&strip_html(&entry.summary)),
        genres: String::new(),
        length: String::new(),
        show_url: normalize_url(&entry.url),
        episode_url: String::new(),
        movie_url: String::new(),
        trailer_url: String::new(),
        episodes: Vec::new(),
        episode_count: bangumi_count(entry),
        fetched_at: crate::timefmt::now_rfc3339(),
    }
}

impl BangumiSource {
    /// One anime subject type's rows from the ONE v0 search request. The v0
    /// payload carries `platform`, which the legacy search endpoint omits.
    fn search_rows(
        &self,
        cancel: &Cancel,
        subject_type: u32,
        title: &str,
    ) -> Result<Vec<BangumiEntry>, Error> {
        let url = format!("{}/v0/search/subjects", self.base_url());
        let body = serde_json::json!({
            "keyword": title,
            "filter": { "type": [subject_type] },
            "limit": BANGUMI_SEARCH_LIMIT,
        });
        let response = self.client.post_json_idempotent(cancel, &url, &body)?;
        if response.status() == StatusCode::NOT_FOUND {
            drain_and_close(response);
            return Ok(Vec::new());
        }
        let parsed: BangumiSearchResp = decode_capped(response)?;
        Ok(parsed
            .list
            .into_iter()
            .filter(|entry| entry.id != 0 && !bangumi_title(entry).is_empty())
            .collect())
    }

    /// One validated search pick of `subject_type`: the title-ranked best,
    /// with a known query year preferring any challenger that both carries
    /// it and fully covers the query title. `Ok(None)` is a definitive miss.
    /// Year never gates.
    fn pick(
        &self,
        cancel: &Cancel,
        q: &Query,
        subject_type: u32,
    ) -> Result<Option<BangumiEntry>, Error> {
        let rows = self.search_rows(cancel, subject_type, &q.title)?;
        let mut cands: Vec<ShowCand> = Vec::with_capacity(rows.len());
        let mut years: Vec<i32> = Vec::with_capacity(rows.len());
        for entry in &rows {
            cands.push(ShowCand {
                name: bangumi_title(entry),
                weight: 0,
                episode_count: bangumi_count(entry),
                aliases: Vec::new(),
            });
            years.push(date_year(&first_non_empty(&[&entry.air_date, &entry.date])));
        }
        if cands.is_empty() {
            return Ok(None);
        }
        let Some(winner) = pick_best_show(&q.title, &cands) else {
            return Ok(None);
        };
        let Some(winner_idx) = cands.iter().position(|cand| *cand == winner) else {
            return Ok(None);
        };
        let take = crate::yearpref::prefer_year_match(&q.title, q.year, &cands, &years, winner_idx);
        Ok(rows.get(take).cloned())
    }

    /// The subject's detail row. Search rows omit air dates and counts on the
    /// live API; the detail endpoint carries both. A 404 keeps the search row.
    fn detail(&self, cancel: &Cancel, id: i32) -> Result<Option<BangumiEntry>, Error> {
        let url = format!("{}/subject/{}?responseGroup=large", self.base_url(), id);
        let response = self.client.get(cancel, &url)?;
        if response.status() == StatusCode::NOT_FOUND {
            drain_and_close(response);
            return Ok(None);
        }
        let entry: BangumiEntry = decode_capped(response)?;
        if entry.id == 0 || bangumi_title(&entry).is_empty() {
            return Ok(None);
        }
        Ok(Some(entry))
    }

    /// The v0 detail row supplies `platform` for the id-aware path. The legacy
    /// detail row supplies the episode table; v0 has no episode array.
    fn v0_detail(&self, cancel: &Cancel, id: i32) -> Result<Option<BangumiEntry>, Error> {
        let url = format!("{}/v0/subjects/{}", self.base_url(), id);
        let response = self.client.get(cancel, &url)?;
        if response.status() == StatusCode::NOT_FOUND {
            drain_and_close(response);
            return Ok(None);
        }
        let entry: BangumiEntry = decode_capped(response)?;
        if entry.id == 0 || bangumi_title(&entry).is_empty() {
            return Ok(None);
        }
        Ok(Some(entry))
    }
}

impl crate::resolver::Source for BangumiSource {
    fn name(&self) -> &str {
        "bangumi"
    }

    fn path(&self) -> crate::resolver::SearchPath {
        crate::resolver::SearchPath::Anime
    }

    /// `Find`: series only (movies never reach the anime/TV legs through the
    /// resolver, and a series-only source self-gates a ruled-out kind before
    /// touching the wire). Absolute and unknown queries search anime first,
    /// season-qualified ones live TV first; the first validated pick answers.
    fn find(&self, cancel: &Cancel, q: &Query) -> Result<Option<Media>, Error> {
        if q.kind == Kind::MOVIE || q.title.is_empty() {
            return Ok(None);
        }
        let types: [u32; 2] = if q.season > 0 && !q.absolute {
            [BANGUMI_TYPE_TV, BANGUMI_TYPE_ANIME]
        } else {
            [BANGUMI_TYPE_ANIME, BANGUMI_TYPE_TV]
        };
        let mut picked: Option<BangumiEntry> = None;
        for subject_type in types {
            if let Some(entry) = self.pick(cancel, q, subject_type)? {
                picked = Some(entry);
                break;
            }
        }
        let Some(picked) = picked else {
            return Ok(None);
        };
        let picked = picked.clone();
        let mut entry = self
            .detail(cancel, picked.id)?
            .filter(|detail| !bangumi_title(detail).is_empty())
            .unwrap_or(picked.clone());
        if entry.platform.trim().is_empty() {
            entry.platform = picked.platform.clone();
        }
        if entry.date.trim().is_empty() {
            entry.date = picked.date.clone();
        }
        if bangumi_title(&entry).is_empty() {
            return Ok(None);
        }
        Ok(Some(resolved_media(&entry, episode_season(q, &entry))))
    }

    /// The id-aware path used by the picker when `find` picked another entry.
    /// It fetches this subject's own detail and episode table.
    fn find_by_id(&self, cancel: &Cancel, id: &str, q: &Query) -> Result<Option<Media>, Error> {
        let Ok(id) = id.trim().parse::<i32>() else {
            return Ok(None);
        };
        let Some(v0) = self.v0_detail(cancel, id)? else {
            return Ok(None);
        };
        let mut entry = self.detail(cancel, id)?.unwrap_or_else(|| v0.clone());
        if entry.platform.trim().is_empty() {
            entry.platform = v0.platform.clone();
        }
        if entry.date.trim().is_empty() {
            entry.date = v0.date.clone();
        }
        if bangumi_title(&entry).is_empty() {
            return Ok(None);
        }
        Ok(Some(resolved_media(&entry, episode_season(q, &entry))))
    }

    /// The manual search's rows: ONE anime search request, each entry whose
    /// title clears the matcher's floor as its own pickable row, with an EMPTY
    /// episode table. Each row's own platform decides its kind.
    fn find_all(&self, cancel: &Cancel, q: &Query) -> Result<Vec<Media>, Error> {
        if q.title.is_empty() {
            return Ok(Vec::new());
        }
        let mut out: Vec<Media> = Vec::new();
        for entry in self.search_rows(cancel, BANGUMI_TYPE_ANIME, &q.title)? {
            let cand = ShowCand {
                name: bangumi_title(&entry),
                weight: 0,
                episode_count: bangumi_count(&entry),
                aliases: Vec::new(),
            };
            if pick_best_show(&q.title, std::slice::from_ref(&cand)).is_none() {
                continue;
            }
            out.push(bangumi_media(&entry, bangumi_kind(&entry)));
            if out.len() == crate::resolver::FIND_ALL_LIMIT {
                break;
            }
        }
        Ok(out)
    }
}
