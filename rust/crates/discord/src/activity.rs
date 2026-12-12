use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

#[derive(Debug, Clone, Default)]
pub struct Activity {
    pub name: String,
    pub details: String,
    pub state: String,
    pub large_image: String,
    pub large_text: String,
    pub small_image: String,
    pub small_text: String,
    pub has_start: bool,
    pub start: i64,
    pub end: i64,
    pub buttons: Vec<ActivityButton>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ActivityButton {
    pub label: String,
    pub url: String,
}

const ACTIVITY_TYPE_WATCHING: i32 = 3;

const LARGE_IMAGE_BUDGET: usize = 300;

#[derive(Debug, Serialize)]
pub(crate) struct ActivityPayload {
    #[serde(rename = "type")]
    pub(crate) activity_type: i32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) details: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) timestamps: Option<Timestamps>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) assets: Option<ActivityAssets>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Timestamps {
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) start: i64,
    #[serde(skip_serializing_if = "is_zero")]
    pub(crate) end: i64,
}

#[derive(Debug, Serialize)]
pub(crate) struct ActivityAssets {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) large_image: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(crate) large_text: String,
}

impl ActivityAssets {
    fn is_empty(&self) -> bool {
        self.large_image.is_empty() && self.large_text.is_empty()
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct SetActivityArgs {
    pub(crate) pid: i32,
    pub(crate) activity: Option<ActivityPayload>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Command {
    pub(crate) cmd: &'static str,
    pub(crate) args: SetActivityArgs,
    pub(crate) nonce: String,
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

pub(crate) fn new_activity(a: &Activity) -> ActivityPayload {
    let large_image = if (a.large_image.starts_with("http://")
        || a.large_image.starts_with("https://"))
        && a.large_image.len() <= LARGE_IMAGE_BUDGET
    {
        a.large_image.clone()
    } else {
        String::new()
    };
    let assets = ActivityAssets {
        large_image,
        large_text: a.large_text.clone(),
    };
    let assets = if assets.is_empty() {
        None
    } else {
        Some(assets)
    };
    let mut p = ActivityPayload {
        activity_type: ACTIVITY_TYPE_WATCHING,
        name: a.name.clone(),
        details: a.details.clone(),
        state: a.state.clone(),
        timestamps: None,
        assets,
    };
    if a.has_start {
        let mut ts = Timestamps {
            start: a.start,
            end: 0,
        };
        if a.end > 0 {
            ts.end = a.end;
        }
        p.timestamps = Some(ts);
    }
    p
}

pub fn wire_json(a: &Activity) -> String {
    serde_json::to_string(&new_activity(a)).unwrap_or_else(|_| "{}".to_string())
}

pub(crate) fn pid() -> i32 {
    std::process::id() as i32
}

static NONCE_SEQ: AtomicI64 = AtomicI64::new(0);

pub(crate) fn new_nonce() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64);
    format!("{}-{}", nanos, NONCE_SEQ.fetch_add(1, Ordering::SeqCst) + 1)
}
