use player::window::{APP_NAME, SUFFIX};
use serde::{Deserialize, Serialize};

use crate::{
    Action, PAUSED_MARKER, Resolved, compose_details_for, compose_name_inner,
    compose_state_for_scoped, unknown_code_state, with_state_time,
};

pub const CARD_DETAILS_DEFAULT: &str = "default";

pub const CARD_DETAILS_TITLE: &str = "title";

pub const CARD_DETAILS_EPISODE: &str = "episode";

pub const CARD_DETAILS_SERIES: &str = "series";

pub const CARD_STATE_DEFAULT: &str = "default";

pub const CARD_STATE_TAG: &str = "tag";

pub const CARD_STATE_SYNOPSIS: &str = "synopsis";

pub const CARD_STATE_NONE: &str = "none";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardSpec {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub details: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CardPreset {
    pub id: String,
    pub label: String,
}

pub fn default_card_spec() -> CardSpec {
    CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_DEFAULT.to_string(),
    }
}

impl CardSpec {
    pub fn normalized(&self) -> CardSpec {
        let mut out = self.clone();
        match out.details.as_str() {
            CARD_DETAILS_DEFAULT | CARD_DETAILS_TITLE | CARD_DETAILS_EPISODE
            | CARD_DETAILS_SERIES => {}
            _ => out.details = CARD_DETAILS_DEFAULT.to_string(),
        }
        match out.state.as_str() {
            CARD_STATE_DEFAULT | CARD_STATE_TAG | CARD_STATE_SYNOPSIS | CARD_STATE_NONE => {}
            _ => out.state = CARD_STATE_DEFAULT.to_string(),
        }
        out
    }

    pub fn migrated(&self) -> CardSpec {
        let mut out = self.clone();
        match out.details.as_str() {
            CARD_DETAILS_TITLE | CARD_DETAILS_SERIES | CARD_DETAILS_EPISODE => {
                out.details = CARD_DETAILS_DEFAULT.to_string();
            }
            _ => {}
        }
        out
    }

    pub fn is_default(&self) -> bool {
        let n = self.normalized();
        n.details == CARD_DETAILS_DEFAULT && n.state == CARD_STATE_DEFAULT
    }

    pub fn render(&self, raw_title: &str, a: Option<&Action>, r: &Resolved) -> (String, String) {
        self.render_kind(raw_title, a, r, r.is_movie)
    }

    pub fn render_kind(
        &self,
        raw_title: &str,
        a: Option<&Action>,
        r: &Resolved,
        is_movie: bool,
    ) -> (String, String) {
        self.render_kind_scoped(raw_title, a, r, is_movie, true)
    }

    pub fn render_kind_scoped(
        &self,
        raw_title: &str,
        a: Option<&Action>,
        r: &Resolved,
        is_movie: bool,
        synopsis_on: bool,
    ) -> (String, String) {
        if is_idle_title(raw_title) {
            return ("Browsing".to_string(), "Idle".to_string());
        }
        if r.unknown {
            let mut state = unknown_code_state(raw_title, r);
            if a.is_some_and(|x| x.paused) {
                state = with_state_time(&state, PAUSED_MARKER);
            }
            return (String::new(), state);
        }
        let spec = self.normalized();
        let mut details = compose_details_for(raw_title, r, is_movie, &spec.details);
        let mut state =
            compose_state_for_scoped(raw_title, a, r, is_movie, &spec.state, synopsis_on);
        if !is_movie
            && a.is_some_and(|x| x.paused)
            && spec.state == CARD_STATE_DEFAULT
            && state.is_empty()
        {
            if details.is_empty() {
                state = with_state_time("", PAUSED_MARKER);
            } else {
                details = with_state_time(&details, PAUSED_MARKER);
            }
        }
        let header = compose_name_inner(raw_title, r);
        if !details.is_empty() && details == header {
            details.clear();
        }
        (details, state)
    }
}

pub fn card_presets() -> (Vec<CardPreset>, Vec<CardPreset>) {
    let details = vec![CardPreset {
        id: CARD_DETAILS_DEFAULT.to_string(),
        label: "Default".to_string(),
    }];
    let states = vec![
        CardPreset {
            id: CARD_STATE_DEFAULT.to_string(),
            label: "Default".to_string(),
        },
        CardPreset {
            id: CARD_STATE_TAG.to_string(),
            label: "Tag".to_string(),
        },
        CardPreset {
            id: CARD_STATE_SYNOPSIS.to_string(),
            label: "Synopsis".to_string(),
        },
        CardPreset {
            id: CARD_STATE_NONE.to_string(),
            label: "Minimal".to_string(),
        },
    ];
    (details, states)
}

pub(crate) fn is_idle_title(raw_title: &str) -> bool {
    let raw = raw_title.strip_suffix(SUFFIX).unwrap_or(raw_title);
    raw.trim().is_empty() || raw == APP_NAME
}
