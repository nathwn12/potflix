use serde::{Deserialize, Serialize};

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Kind(i32);

impl Kind {
    pub const UNKNOWN: Kind = Kind(0);
    pub const SERIES: Kind = Kind(1);
    pub const MOVIE: Kind = Kind(2);

    pub const fn new(raw: i32) -> Kind {
        Kind(raw)
    }

    pub const fn value(self) -> i32 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Query {
    pub kind: Kind,
    pub title: String,
    pub year: i32,
    pub season: i64,
    pub episode: i32,
    pub absolute: bool,
    /// Rounded PotPlayer duration for movie matching; zero when unknown.
    pub playback_minutes: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Episode {
    #[serde(default)]
    pub season: i32,
    #[serde(default)]
    pub number: i32,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub synopsis: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub length: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Button {
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Media {
    #[serde(default)]
    pub source: String,
    #[serde(rename = "sourceId", default)]
    pub source_id: String,
    #[serde(default)]
    pub kind: Kind,
    #[serde(default)]
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub year: i32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artwork: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub synopsis: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genres: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub length: String,
    #[serde(rename = "showUrl", default, skip_serializing_if = "String::is_empty")]
    pub show_url: String,
    #[serde(
        rename = "episodeUrl",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub episode_url: String,
    #[serde(rename = "movieUrl", default, skip_serializing_if = "String::is_empty")]
    pub movie_url: String,
    #[serde(
        rename = "trailerUrl",
        default,
        skip_serializing_if = "String::is_empty"
    )]
    pub trailer_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub episodes: Vec<Episode>,
    #[serde(rename = "episodeCount", default, skip_serializing_if = "is_zero")]
    pub episode_count: i32,
    #[serde(rename = "fetchedAt", default)]
    pub fetched_at: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolution {
    pub series: String,
    pub episode: String,
    pub season: i64,
    pub number: i32,
    pub found: bool,
    pub artwork: String,
    pub synopsis: String,
    pub genres: String,
    pub length: String,
    pub year: i32,
    pub is_movie: bool,
    pub buttons: Vec<Button>,
}

fn is_zero(v: &i32) -> bool {
    *v == 0
}

pub fn join_genres(gs: &[String]) -> String {
    let out: Vec<&str> = gs
        .iter()
        .map(|g| g.trim())
        .filter(|g| !g.is_empty())
        .collect();
    out.join(" \u{00b7} ")
}

pub fn normalize_url(raw: &str) -> String {
    let u = raw.trim();
    if u.is_empty() {
        return String::new();
    }
    let u = match u.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => u.to_string(),
    };
    match u.strip_prefix("https://") {
        Some(rest) if !rest.is_empty() => u,
        _ => String::new(),
    }
}

pub fn runtime_length(mins: i32) -> String {
    if mins <= 0 {
        return String::new();
    }
    format!("{mins} min")
}

pub fn millis_length(millis: i64) -> String {
    if millis <= 0 {
        return String::new();
    }
    let total_min = (millis + 30000) / 60000;
    if total_min <= 0 {
        return String::new();
    }
    let h = total_min / 60;
    let m = total_min % 60;
    if h > 0 && m > 0 {
        format!("{h}h {m}m")
    } else if h > 0 {
        format!("{h}h")
    } else {
        format!("{total_min} min")
    }
}
