use player::control::PlayStatus;
use titleclean::trunc;

use crate::cardspec::{
    CARD_DETAILS_DEFAULT, CARD_STATE_DEFAULT, CARD_STATE_NONE, CARD_STATE_SYNOPSIS, CARD_STATE_TAG,
    CardSpec,
};
use crate::{
    Action, Activity, Button, PAUSED_MARKER, Resolved, STATE_SYNOPSIS_BUDGET, Tracker, action_tag,
    build_activity, build_activity_resolved, compose_card, compose_card_scoped, fmt_ms, rp_text,
    smart_trim_synopsis, trim_word, with_state_time,
};

struct Sample {
    title: &'static str,
    status: PlayStatus,
    ct: i64,
    now: i64,
}

#[derive(Clone, Copy)]
struct Want {
    tag: &'static str,
    start: i64,
    has_start: bool,
}

fn none() -> Want {
    Want {
        tag: "",
        start: 0,
        has_start: false,
    }
}

fn run_w(start: i64) -> Want {
    Want {
        tag: "RUN",
        start,
        has_start: true,
    }
}

fn pause_w() -> Want {
    Want {
        tag: "PAUSE",
        start: 0,
        has_start: false,
    }
}

fn stop_w() -> Want {
    Want {
        tag: "STOP",
        start: 0,
        has_start: false,
    }
}

fn decision_line(s: &Sample, a: Option<&Action>) -> String {
    match a {
        None => format!(
            "decision ms={} st={} ct={} title=[{}] action=null",
            s.now, s.status, s.ct, s.title
        ),
        Some(a) => format!(
            "decision ms={} st={} ct={} title=[{}] action={} running={} paused={} hasStart={} start={} suf={} ct={}",
            s.now,
            s.status,
            s.ct,
            s.title,
            a.tag(),
            a.running,
            a.paused,
            a.has_start,
            a.start,
            a.suffix,
            a.ct
        ),
    }
}

fn run_sequence(name: &str, samples: &[Sample], wants: &[Want]) {
    assert_eq!(
        samples.len(),
        wants.len(),
        "{name}: {} samples vs {} wants",
        samples.len(),
        wants.len()
    );
    let mut tr = Tracker::default();
    let mut log: Vec<String> = Vec::with_capacity(samples.len());
    let mut failures: Vec<String> = Vec::new();
    for (i, s) in samples.iter().enumerate() {
        let a = tr.poll(s.title, s.status, s.ct, s.now);
        log.push(decision_line(s, a.as_ref()));

        let got_tag = action_tag(a.as_ref());
        let want_tag = if wants[i].tag.is_empty() {
            "null"
        } else {
            wants[i].tag
        };
        if got_tag != want_tag {
            failures.push(format!("{name}[{i}]: tag={got_tag} want={want_tag}"));
            continue;
        }
        let Some(a) = a.as_ref() else {
            continue;
        };
        if a.has_start != wants[i].has_start || a.start != wants[i].start {
            failures.push(format!(
                "{name}[{i}]: hasStart={} start={} want hasStart={} start={}",
                a.has_start, a.start, wants[i].has_start, wants[i].start
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{name} decision log:\n{}\n{}",
        log.join("\n"),
        failures.join("\n")
    );
}

#[test]
fn transition_matrix_running_advance_pause_stop() {
    const TA: &str = "A - PotPlayer";
    run_sequence(
        "A",
        &[
            Sample {
                title: TA,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 100000,
            },
            Sample {
                title: TA,
                status: PlayStatus::RUNNING,
                ct: 1250,
                now: 100250,
            },
            Sample {
                title: TA,
                status: PlayStatus::PAUSED,
                ct: 1250,
                now: 100500,
            },
            Sample {
                title: TA,
                status: PlayStatus::PAUSED,
                ct: 1250,
                now: 100750,
            },
            Sample {
                title: TA,
                status: PlayStatus::RUNNING,
                ct: 1260,
                now: 101000,
            },
            Sample {
                title: TA,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 101250,
            },
            Sample {
                title: TA,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 101500,
            },
        ],
        &[
            run_w(99000),
            none(),
            none(),
            pause_w(),
            run_w(99740),
            stop_w(),
            none(),
        ],
    );
}

#[test]
fn transition_matrix_seek_and_debounce() {
    const TB: &str = "B - PotPlayer";
    run_sequence(
        "B",
        &[
            Sample {
                title: TB,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 200000,
            },
            Sample {
                title: TB,
                status: PlayStatus::RUNNING,
                ct: 5000,
                now: 200250,
            },
            Sample {
                title: TB,
                status: PlayStatus::RUNNING,
                ct: 9000,
                now: 201000,
            },
            Sample {
                title: TB,
                status: PlayStatus::RUNNING,
                ct: 9200,
                now: 201250,
            },
        ],
        &[run_w(199000), none(), run_w(192000), none()],
    );
}

#[test]
fn transition_matrix_flap_suppression() {
    const TC: &str = "C - PotPlayer";
    run_sequence(
        "C",
        &[
            Sample {
                title: TC,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 300000,
            },
            Sample {
                title: TC,
                status: PlayStatus::RUNNING,
                ct: 1600,
                now: 300250,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 2200,
                now: 300500,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 2200,
                now: 300750,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 2200,
                now: 301000,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 2200,
                now: 301250,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 4000,
                now: 301500,
            },
            Sample {
                title: TC,
                status: PlayStatus::PAUSED,
                ct: 4000,
                now: 301750,
            },
        ],
        &[
            run_w(299000),
            none(),
            none(),
            none(),
            pause_w(),
            none(),
            pause_w(),
            none(),
        ],
    );
}

#[test]
fn transition_matrix_title_change_reset() {
    const TD: &str = "D - PotPlayer";
    const TE: &str = "E - PotPlayer";
    run_sequence(
        "D",
        &[
            Sample {
                title: TD,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 400000,
            },
            Sample {
                title: TE,
                status: PlayStatus::RUNNING,
                ct: 500,
                now: 400250,
            },
            Sample {
                title: TE,
                status: PlayStatus::RUNNING,
                ct: 750,
                now: 400500,
            },
        ],
        &[run_w(399000), run_w(399750), none()],
    );
}

#[test]
fn transition_matrix_undefined_carries_nothing() {
    const TE: &str = "E - PotPlayer";
    run_sequence(
        "E",
        &[
            Sample {
                title: TE,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 500000,
            },
            Sample {
                title: TE,
                status: PlayStatus::UNDEFINED,
                ct: 0,
                now: 500250,
            },
            Sample {
                title: TE,
                status: PlayStatus::UNDEFINED,
                ct: 0,
                now: 500500,
            },
            Sample {
                title: TE,
                status: PlayStatus::RUNNING,
                ct: 1250,
                now: 500750,
            },
            Sample {
                title: TE,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 501000,
            },
            Sample {
                title: TE,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 501250,
            },
        ],
        &[run_w(499000), none(), none(), none(), stop_w(), none()],
    );
}

#[test]
fn transition_matrix_undefined_first_then_running() {
    const TF: &str = "F - PotPlayer";
    run_sequence(
        "F",
        &[
            Sample {
                title: TF,
                status: PlayStatus::UNDEFINED,
                ct: 0,
                now: 600000,
            },
            Sample {
                title: TF,
                status: PlayStatus::RUNNING,
                ct: 1000,
                now: 600250,
            },
            Sample {
                title: TF,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 600500,
            },
            Sample {
                title: TF,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 600750,
            },
        ],
        &[none(), run_w(599250), stop_w(), none()],
    );
}

#[test]
fn transition_matrix_paused_ct_not_ok() {
    const TG: &str = "G - PotPlayer";
    run_sequence(
        "G",
        &[
            Sample {
                title: TG,
                status: PlayStatus::PAUSED,
                ct: 0,
                now: 700000,
            },
            Sample {
                title: TG,
                status: PlayStatus::PAUSED,
                ct: 0,
                now: 700250,
            },
            Sample {
                title: TG,
                status: PlayStatus::PAUSED,
                ct: 1000,
                now: 700500,
            },
        ],
        &[none(), none(), pause_w()],
    );
}

#[test]
fn transition_matrix_initial_stopped() {
    const TH: &str = "H - PotPlayer";
    run_sequence(
        "H",
        &[
            Sample {
                title: TH,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 800000,
            },
            Sample {
                title: TH,
                status: PlayStatus::STOPPED,
                ct: 0,
                now: 800250,
            },
        ],
        &[stop_w(), none()],
    );
}

#[test]
fn run_debounce() {
    const X: &str = "X - PotPlayer";
    let mut tr = Tracker::default();
    let a = tr.poll(X, PlayStatus::RUNNING, 1000, 0);
    assert!(
        a.as_ref().is_some_and(|a| a.running),
        "first RUN should emit, got {a:?}"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5000, 200);
    assert!(
        a.is_none(),
        "seek within 1s same title should be held, got {a:?}"
    );
    assert!(
        tr.pending_debounce(),
        "held seek should report pending_debounce"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5000, 900);
    assert!(
        a.is_none(),
        "seek still inside the window should be held, got {a:?}"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5200, 1001);
    match a.as_ref() {
        Some(a) if a.running => assert_eq!(
            a.start,
            1001 - 5200,
            "trailing-edge anchor start={}, want {}",
            a.start,
            1001 - 5200
        ),
        other => panic!("held seek should land after the window, got {other:?}"),
    }
    assert!(
        !tr.pending_debounce(),
        "pending flag should clear after the held seek lands"
    );

    let a = tr.poll("Y - PotPlayer", PlayStatus::RUNNING, 500, 1050);
    assert!(
        a.as_ref().is_some_and(|a| a.running),
        "title change should bypass debounce, got {a:?}"
    );

    const Z: &str = "Z - PotPlayer";
    let mut tr2 = Tracker::default();
    let _ = tr2.poll(Z, PlayStatus::RUNNING, 1000, 0);
    let a = tr2.poll(Z, PlayStatus::RUNNING, 3000, 999);
    assert!(a.is_none(), "seek at +999ms should be held, got {a:?}");
    let a = tr2.poll(Z, PlayStatus::RUNNING, 5000, 1200);
    assert!(
        a.as_ref().is_some_and(|a| a.running),
        "seek after the window should emit, got {a:?}"
    );
}

#[test]
fn run_debounce_backward_clock_step() {
    const X: &str = "X - PotPlayer";
    let mut tr = Tracker::default();
    let a = tr.poll(X, PlayStatus::RUNNING, 1000, 100000);
    assert!(
        a.as_ref().is_some_and(|a| a.running),
        "first RUN should emit, got {a:?}"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5000, 100200);
    assert!(
        a.is_none(),
        "seek inside the window should be held, got {a:?}"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5000, 45200);
    assert!(
        a.is_none(),
        "seek should still be held right after the step, got {a:?}"
    );
    let a = tr.poll(X, PlayStatus::RUNNING, 5000, 46300);
    assert!(
        a.as_ref().is_some_and(|a| a.running),
        "held seek stranded after a backward step, got {a:?}"
    );
}

#[test]
fn paused_not_debounced() {
    const S: &str = "T - PotPlayer";
    let mut tr = Tracker::default();
    let a = tr.poll(S, PlayStatus::PAUSED, 1000, 0);
    assert!(
        a.as_ref().is_some_and(|a| a.paused),
        "initial pause should emit, got {a:?}"
    );
    let a = tr.poll(S, PlayStatus::PAUSED, 4000, 100);
    assert!(
        a.as_ref().is_some_and(|a| a.paused),
        "paused seek should emit (no debounce), got {a:?}"
    );
}

#[test]
fn fmt_ms_cases() {
    let cases: [(i64, &str); 10] = [
        (0, "00:00"),
        (999, "00:00"),
        (1000, "00:01"),
        (59000, "00:59"),
        (60000, "01:00"),
        (61000, "01:01"),
        (3599000, "59:59"),
        (3600000, "1:00:00"),
        (3661000, "1:01:01"),
        (7322000, "2:02:02"),
    ];
    for (ms, want) in cases {
        assert_eq!(fmt_ms(ms), want, "fmt_ms({ms})");
    }
}

#[test]
fn with_state_time_cases() {
    let cases: [(&str, &str, &str); 7] = [
        ("S01 E01", " - 01:23", "S01 E01 - 01:23"),
        ("", " - 01:23", "01:23"),
        ("", "", ""),
        ("ctx", "", "ctx"),
        ("", " - ", ""),
        ("", "  -  01:23", "01:23"),
        ("", "\t-\t01:00", "01:00"),
    ];
    for (context, suffix, want) in cases {
        assert_eq!(
            with_state_time(context, suffix),
            want,
            "with_state_time({context:?},{suffix:?})"
        );
    }

    let long = "x".repeat(200);
    let got = with_state_time(&long, " - 00:01");
    assert_eq!(
        got,
        format!("{}{}", trunc(&long, 128 - " - 00:01".len()), " - 00:01"),
        "long context should be truncated to leave room for the suffix: {got:?}"
    );
    assert!(
        got.ends_with(" - 00:01"),
        "the suffix must survive truncation: {got:?}"
    );
    let n = java_units(&got);
    assert!(n <= 128, "state length {n} exceeds the 128 limit: {got:?}");
}

fn java_units(s: &str) -> usize {
    s.encode_utf16().count()
}

#[test]
fn paused_marker_survives_context_cap() {
    let ctx = "x".repeat(120);
    let got = with_state_time(&ctx, PAUSED_MARKER);
    assert!(
        got.ends_with(PAUSED_MARKER),
        "paused marker was truncated: {got:?}"
    );
    let n = java_units(&got);
    assert!(n <= 128, "state length {n} exceeds the 128 limit: {got:?}");
}

#[test]
fn build_activity_cases() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    const TV_TAG_ONLY_RAW: &str = "Show.S01E02.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    struct Case {
        name: &'static str,
        raw: String,
        act: Option<Action>,
        want: Activity,
        start: i64,
    }
    let running = |start: i64| {
        Some(Action {
            running: true,
            has_start: true,
            start,
            ct: 1000,
            ..Action::default()
        })
    };
    let cases = vec![
        Case {
            name: "movie running",
            raw: MOVIE_RAW.to_string(),
            act: running(12345),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Movie".to_string(),
                details: "Movie".to_string(),
                state: String::new(),
                has_start: true,
                ..Activity::default()
            },
            start: 12345,
        },
        Case {
            name: "tv with episode name and tag",
            raw: TV_RAW.to_string(),
            act: running(12345),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Show".to_string(),
                details: "Pilot".to_string(),
                state: "S1 E2".to_string(),
                has_start: true,
                ..Activity::default()
            },
            start: 12345,
        },
        Case {
            name: "tv with tag only",
            raw: TV_TAG_ONLY_RAW.to_string(),
            act: running(12345),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Show".to_string(),
                details: "S1 E2".to_string(),
                state: String::new(),
                has_start: true,
                ..Activity::default()
            },
            start: 12345,
        },
        Case {
            name: "tv paused",
            raw: TV_RAW.to_string(),
            act: Some(Action {
                paused: true,
                ct: 83000,
                ..Action::default()
            }),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Show".to_string(),
                details: "Pilot".to_string(),
                state: "S1 E2 \u{b7} Paused".to_string(),
                paused: true,
                ..Activity::default()
            },
            start: 0,
        },
        Case {
            name: "movie paused has marker alone",
            raw: MOVIE_RAW.to_string(),
            act: Some(Action {
                paused: true,
                ct: 83000,
                ..Action::default()
            }),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Movie".to_string(),
                details: "Movie".to_string(),
                state: "Paused".to_string(),
                paused: true,
                ..Activity::default()
            },
            start: 0,
        },
        Case {
            name: "tv stopped",
            raw: TV_RAW.to_string(),
            act: Some(Action {
                ct: 0,
                ..Action::default()
            }),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: "Show".to_string(),
                details: "Pilot".to_string(),
                state: "S1 E2".to_string(),
                ..Activity::default()
            },
            start: 0,
        },
        Case {
            name: "idle",
            raw: "PotPlayer".to_string(),
            act: Some(Action::default()),
            want: Activity {
                type_: "PLAYING".to_string(),
                details: "Browsing".to_string(),
                state: "Idle".to_string(),
                ..Activity::default()
            },
            start: 0,
        },
        Case {
            name: "empty media is idle",
            raw: " - PotPlayer".to_string(),
            act: Some(Action::default()),
            want: Activity {
                type_: "PLAYING".to_string(),
                details: "Browsing".to_string(),
                state: "Idle".to_string(),
                ..Activity::default()
            },
            start: 0,
        },
        Case {
            name: "long title without episode context emits no state",
            raw: format!("{}.mkv - PotPlayer", "A".repeat(200)),
            act: running(12345),
            want: Activity {
                type_: "PLAYING".to_string(),
                name: format!("{}\u{2026}", "A".repeat(99)),
                details: format!("{}\u{2026}", "A".repeat(99)),
                state: String::new(),
                has_start: true,
                ..Activity::default()
            },
            start: 12345,
        },
    ];
    for c in &cases {
        let got = build_activity(&c.raw, c.act.as_ref());
        let mut want = c.want.clone();
        want.start = c.start;
        assert_eq!(got, want, "{}: card = {got:?}, want {want:?}", c.name);
    }
}

#[test]
fn action_tag_forms() {
    assert_eq!(action_tag(None), "null", "nil action should tag as null");
    assert_eq!(
        action_tag(Some(&Action {
            running: true,
            ..Action::default()
        })),
        "RUN",
        "running action should tag RUN"
    );
    assert_eq!(
        action_tag(Some(&Action {
            paused: true,
            ..Action::default()
        })),
        "PAUSE",
        "paused action should tag PAUSE"
    );
    assert_eq!(
        action_tag(Some(&Action::default())),
        "STOP",
        "default action should tag STOP"
    );
}

#[test]
fn build_activity_resolved_overrides() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };

    let got = build_activity_resolved(TV_RAW, Some(&act), &Resolved::default());
    assert_eq!(got.name, "Show", "header = the clean title");
    assert_eq!(
        got.details, "",
        "details blanks: the header carries the title"
    );
    assert_eq!(
        got.state, "S1 E2 \u{b7} Pilot",
        "state = tag + episode name"
    );
    assert_eq!(got.large_text, "", "no synopsis = no tooltip");

    let got = build_activity_resolved(
        TV_RAW,
        Some(&act),
        &Resolved {
            series: "Canonical Show".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, trunc("Canonical Show", 128), "series header");
    assert_eq!(got.details, "", "details blanks under the new header");
    assert_eq!(got.state, "S1 E2 \u{b7} Pilot", "state unchanged");

    let got = build_activity_resolved(
        TV_RAW,
        Some(&act),
        &Resolved {
            episode_name: "Canonical Episode".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "header stays the series title");
    assert_eq!(got.details, "", "details stays blank");
    assert_eq!(got.state, "S1 E2 \u{b7} Canonical Episode", "episode state");

    let long = "y".repeat(200);
    let got = build_activity_resolved(
        TV_RAW,
        Some(&act),
        &Resolved {
            series: long.clone(),
            episode_name: long.clone(),
            ..Resolved::default()
        },
    );
    let n = java_units(&got.name);
    assert!(n <= 128, "header length {n} exceeds 128: {:?}", got.name);
    assert!(got.name.ends_with('\u{2026}'), "header signals the cut");
    let n = java_units(&got.state);
    assert!(n <= 128, "state length {n} exceeds 128: {:?}", got.state);
}

#[test]
fn build_activity_resolved_rich() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    const TV_TAG_ONLY_RAW: &str = "Show.S01E02.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };

    let art = "https://example.com/poster.jpg";
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            artwork: art.to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.large_image, art, "large_image");

    for art in [
        "",
        "logo",
        "ftp://example.com/x.jpg",
        "example.com/x.jpg",
        " /https://example.com/x.jpg",
    ] {
        let got = build_activity_resolved(
            TV_RAW,
            Some(&run_act),
            &Resolved {
                artwork: art.to_string(),
                ..Resolved::default()
            },
        );
        assert_eq!(
            got.large_image, "",
            "artwork {art:?}: no image slot, never the branded logo"
        );
    }

    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Canonical Series".to_string(),
            episode_name: "Canonical Episode".to_string(),
            synopsis: "A brave synopsis".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, trunc("Canonical Series", 128), "header");
    assert_eq!(
        got.details, "",
        "details blanks: the header carries the title"
    );
    assert_eq!(
        got.state, "S1 E2 \u{b7} Canonical Episode",
        "state = code + episode title"
    );
    assert!(
        !got.state.contains("A brave synopsis"),
        "default state must not carry the synopsis: {:?}",
        got.state
    );
    assert_eq!(
        got.large_text, "A brave synopsis",
        "the poster hover tooltip carries the note"
    );

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            is_movie: true,
            synopsis: "Just a synopsis".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Movie", "header");
    assert_eq!(got.details, "", "details would repeat the header");
    assert_eq!(
        got.state, "",
        "a movie default state never carries the note"
    );
    assert_eq!(
        got.large_text, "Just a synopsis",
        "the note rides the poster hover tooltip"
    );

    let got = build_activity_resolved(TV_TAG_ONLY_RAW, Some(&run_act), &Resolved::default());
    assert_eq!(got.name, "Show", "header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "S1 E2", "state");

    let long = "s".repeat(200);
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            is_movie: true,
            synopsis: long.clone(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Movie", "header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(
        got.state, "",
        "a movie default state never carries the note: {:?}",
        got.state
    );
    assert!(
        got.large_text.ends_with('…'),
        "an over-long note is cut on the tooltip, not dropped: {:?}",
        got.large_text
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );
}

#[test]
fn large_image_over_300_is_omitted() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let long_art = format!("https://example.com/{}", "x".repeat(400));
    assert!(long_art.len() > 300, "fixture must exceed the Discord cap");
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            artwork: long_art.clone(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_image, "",
        "over-budget artwork must be omitted (never the branded logo), got {:?}",
        got.large_image
    );
    assert!(
        got.large_image.len() <= 300,
        "large_image still oversized: {:?}",
        got.large_image
    );
    let edge = format!(
        "https://example.com/{}",
        "y".repeat(300 - "https://example.com/".len())
    );
    assert_eq!(edge.len(), 300, "edge fixture must be exactly 300 chars");
    let got_edge = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            artwork: edge.clone(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got_edge.large_image, edge,
        "300-char artwork must pass through, got {:?}",
        got_edge.large_image
    );
}

#[test]
fn rp_text_cases() {
    assert_eq!(rp_text("a\n\nb  c", 128), "a b c", "collapse");
    assert_eq!(
        rp_text("eps1.1_ones-and-zer0es.mpeg", 128),
        "eps1.1_ones-and-zer0es.mpeg",
        "must preserve underscores/dots/dashes"
    );
    assert_eq!(rp_text("a\tb\rc", 128), "a b c", "tabs/newlines");
    assert_eq!(rp_text("a\x00b\x7Fc", 128), "abc", "C0 strip");
    let long = "z".repeat(200);
    assert_eq!(rp_text(&long, 128), trunc(&long, 128), "trunc");
}

#[test]
fn trim_word_cases() {
    assert_eq!(trim_word("hello world", 128), "hello world", "fits");
    let syn = format!("{}tail", "word ".repeat(40));
    let got = trim_word(&syn, 128);
    assert!(
        got.ends_with('\u{2026}'),
        "trim_word long = {got:?}, want trailing ellipsis"
    );
    assert!(
        !got.trim_end_matches('\u{2026}').ends_with("wo"),
        "trim_word ended mid-word: {got:?}"
    );
    assert!(
        got.trim_end_matches('\u{2026}').ends_with("word"),
        "trim_word should end on a whole word: {got:?}"
    );
    let n = java_units(&got);
    assert!(n <= 128, "trim_word length {n} exceeds 128: {got:?}");
    let nospace = "s".repeat(200);
    let got = trim_word(&nospace, 128);
    assert!(
        got.ends_with('\u{2026}'),
        "trim_word nospace = {got:?}, want trailing ellipsis"
    );
    assert_eq!(
        got,
        format!("{}\u{2026}", "s".repeat(127)),
        "trim_word nospace"
    );
    let n = java_units(&got);
    assert!(
        n <= 128,
        "trim_word nospace length {n} exceeds 128: {got:?}"
    );
    let cjk = "\u{6f22}".repeat(300);
    let got = trim_word(&cjk, 128);
    assert!(
        got.ends_with('\u{2026}'),
        "trim_word cjk = {got:?}, want trailing ellipsis"
    );
    let n = java_units(&got);
    assert!(n <= 128, "trim_word cjk length {n} exceeds 128: {got:?}");
    let body = got.trim_end_matches('\u{2026}');
    let last = body.chars().next_back().unwrap();
    assert!(
        last.is_alphanumeric(),
        "trim_word cjk cut ends on {last:?}, want a word character: {got:?}"
    );
    let split = format!("{}\u{1f600}{}", "a".repeat(126), "b".repeat(100));
    let got = trim_word(&split, 128);
    assert!(
        got.ends_with('\u{2026}'),
        "trim_word surrogate = {got:?}, want trailing ellipsis"
    );
    assert!(
        !got.contains('?'),
        "trim_word split a surrogate (`?`): {got:?}"
    );
    assert_eq!(
        got,
        format!("{}\u{2026}", "a".repeat(126)),
        "trim_word surrogate"
    );
    let sentence = format!("{}. {}", "x".repeat(120), "y".repeat(20));
    let got = trim_word(&sentence, 128);
    assert_eq!(got, "x".repeat(120) + ".", "trim_word sentence cut");
    assert!(
        !got.contains('\u{2026}'),
        "complete sentence needs no ellipsis: {got:?}"
    );
    let n = java_units(&got);
    assert!(
        n <= 128,
        "trim_word sentence length {n} exceeds 128: {got:?}"
    );
    assert_eq!(trim_word("", 128), "", "trim_word empty");
}

fn assert_clean_cut(full: &str, got: &str) {
    assert!(
        got.ends_with('\u{2026}'),
        "cut line must end with U+2026: {got:?}"
    );
    assert!(!got.contains("..."), "never three dots: {got:?}");
    let body = got.trim_end_matches('\u{2026}');
    assert!(!body.is_empty(), "empty cut body: {got:?}");
    let last = body.chars().next_back().unwrap();
    assert!(
        !last.is_whitespace() && !matches!(last, ',' | ';' | ':' | '-' | '–' | '—' | '·'),
        "cut leaves trailing punctuation: {got:?}"
    );
    let tail = full
        .strip_prefix(body)
        .unwrap_or_else(|| panic!("cut body is not a source prefix: {got:?}"));
    let next = tail
        .chars()
        .next()
        .unwrap_or_else(|| panic!("cut text was not cut: {got:?}"));
    assert!(
        next.is_whitespace() || matches!(next, ',' | ';' | ':' | '-' | '–' | '—' | '·'),
        "cut ends mid-word (source resumes with {next:?}): {got:?}"
    );
}

#[test]
fn trim_word_strips_cut_punctuation() {
    let s = format!("{}stop, {}", "filler ".repeat(20), "rest ".repeat(20));
    let got = trim_word(&s, 128);
    assert_clean_cut(&s, &got);
    let want = format!("{}\u{2026}", "filler ".repeat(18).trim());
    assert_eq!(got, want, "trim_word cut");
}

#[test]
fn movie_synopsis_preset_puts_the_note_on_the_state_line() {
    const MOVIE_RAW: &str = "Backrooms.2026.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let long_syn = "A lost cameraman wanders an endless office that no floor plan admits to owning, recording every corridor he crossed and every door that refused to open twice.";
    let spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let card = compose_card(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Backrooms".to_string(),
            year: 2026,
            is_movie: true,
            genres: "Horror".to_string(),
            length: "111 min".to_string(),
            synopsis: long_syn.to_string(),
            ..Resolved::default()
        },
        true,
        &spec,
    );
    assert_eq!(card.name, "Backrooms", "the header carries the title");
    assert_eq!(card.details, "", "movie details stay empty");
    assert!(
        card.state.starts_with("A lost cameraman"),
        "the preset puts the note on the state line: {:?}",
        card.state
    );
    assert!(
        !card.state.contains("Horror"),
        "a cut note owns the whole line, never a genres tail: {:?}",
        card.state
    );
    let n = java_units(&card.state);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "state length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {:?}",
        card.state
    );
    assert!(
        card.state.ends_with('\u{2026}'),
        "an over-long note is cut, never dropped: {:?}",
        card.state
    );
    assert!(
        card.large_text.starts_with("A lost cameraman"),
        "the poster hover tooltip carries the note: {:?}",
        card.large_text
    );
    assert!(
        card.large_text.ends_with('…'),
        "an over-long note is cut on the tooltip: {:?}",
        card.large_text
    );
    let n = java_units(&card.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        card.large_text
    );
    let short = compose_card(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Backrooms".to_string(),
            year: 2026,
            is_movie: true,
            length: "111 min".to_string(),
            synopsis: "Six minutes of tape survived.".to_string(),
            ..Resolved::default()
        },
        true,
        &spec,
    );
    assert_eq!(
        short.state, "Six minutes of tape survived. \u{b7} 111 min",
        "a note that fits whole keeps the runtime behind it"
    );
    assert_eq!(
        short.large_text, "Six minutes of tape survived.",
        "the tooltip carries the whole note"
    );
}

#[test]
fn movie_default_preset_is_compact_metadata_when_the_synopsis_field_is_off() {
    const MOVIE_RAW: &str = "Backrooms.2026.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let res = Resolved {
        series: "Backrooms".to_string(),
        year: 2026,
        is_movie: true,
        genres: "Horror".to_string(),
        length: "111 min".to_string(),
        synopsis: "A lost cameraman wanders an endless office.".to_string(),
        ..Resolved::default()
    };
    for preset in [CARD_STATE_DEFAULT, "retired-id"] {
        let spec = CardSpec {
            details: CARD_DETAILS_DEFAULT.to_string(),
            state: preset.to_string(),
        };
        let card = compose_card_scoped(MOVIE_RAW, Some(&run_act), &res, true, &spec, false);
        assert_eq!(
            (card.details.as_str(), card.state.as_str()),
            ("", "Horror \u{b7} 111 min"),
            "preset {preset}: with the field off the movie is compact metadata only"
        );
        assert!(
            !card.state.contains("cameraman"),
            "preset {preset}: the note reaches no line: {:?}",
            card.state
        );
        assert_eq!(card.large_text, "", "preset {preset}: no tooltip");
        let on = compose_card_scoped(MOVIE_RAW, Some(&run_act), &res, true, &spec, true);
        assert_eq!(
            (on.details.as_str(), on.state.as_str()),
            ("", "Horror \u{b7} 111 min"),
            "preset {preset}: the default state stays compact metadata with the field on"
        );
        assert_eq!(
            on.large_text, "A lost cameraman wanders an endless office.",
            "preset {preset}: the note rides the poster hover tooltip"
        );
    }
    let paused = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let card = compose_card_scoped(MOVIE_RAW, Some(&paused), &res, true, &default_spec(), false);
    assert_eq!(
        card.state,
        format!("Horror \u{b7} 111 min{PAUSED_MARKER}"),
        "the paused marker rides the default ladder"
    );
    assert!(!card.has_start, "a paused card carries no timer");
}

fn default_spec() -> CardSpec {
    CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_DEFAULT.to_string(),
    }
}

#[test]
fn movie_default_preset_keeps_the_note_off_the_state_line() {
    const MOVIE_RAW: &str = "Dragon.Ball.Movie.1990.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn = "Years after the battle with Earth's greatest enemy, Majin Buu, the world faces a new threat from beyond the stars and more";
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dragon Ball".to_string(),
            year: 1990,
            is_movie: true,
            synopsis: syn.to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "",
        "the default preset never puts the note on the state line: {:?}",
        got.state
    );
    assert_eq!(
        got.large_text, syn,
        "the whole note rides the poster hover tooltip"
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );
}

#[test]
fn movie_description_field_toggles_the_triple_off_on_absent() {
    const MOVIE_RAW: &str = "Backrooms.2026.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let paused_act = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let long_syn = "A lost cameraman wanders an endless office that no floor plan admits to owning, recording every corridor he crossed and every door that refused to open twice.";
    let res = Resolved {
        series: "Backrooms".to_string(),
        year: 2026,
        is_movie: true,
        genres: "Horror".to_string(),
        length: "111 min".to_string(),
        synopsis: long_syn.to_string(),
        ..Resolved::default()
    };
    for preset in [CARD_STATE_DEFAULT, CARD_STATE_SYNOPSIS] {
        let spec = CardSpec {
            details: CARD_DETAILS_DEFAULT.to_string(),
            state: preset.to_string(),
        };
        let on = compose_card_scoped(MOVIE_RAW, Some(&run_act), &res, true, &spec, true);
        let want_on = if preset == CARD_STATE_SYNOPSIS {
            "A lost cameraman wanders an endless office that no floor plan admits…"
        } else {
            "Horror \u{b7} 111 min"
        };
        assert_eq!(
            on.state, want_on,
            "preset {preset}: only the synopsis preset puts the note on the state line"
        );
        assert!(
            on.large_text.starts_with("A lost cameraman"),
            "preset {preset}: the hint carries the note head: {:?}",
            on.large_text
        );
        assert!(
            on.large_text.ends_with('…'),
            "preset {preset}: an over-long note is cut on the hint: {:?}",
            on.large_text
        );
        let n = java_units(&on.large_text);
        assert!(n <= 128, "preset {preset}: hint length {n} exceeds 128");
        let off = compose_card_scoped(MOVIE_RAW, Some(&run_act), &res, true, &spec, false);
        let want_off = if preset == CARD_STATE_SYNOPSIS {
            "111 min"
        } else {
            "Horror \u{b7} 111 min"
        };
        assert_eq!(
            (
                off.details.as_str(),
                off.state.as_str(),
                off.large_text.as_str()
            ),
            ("", want_off, ""),
            "preset {preset}: off drops the note everywhere, keeping only metadata"
        );
        assert!(
            !off.state.contains("cameraman"),
            "preset {preset}: no note word survives the off state: {:?}",
            off.state
        );
        let paused = compose_card_scoped(MOVIE_RAW, Some(&paused_act), &res, true, &spec, true);
        assert!(
            paused.state.ends_with(PAUSED_MARKER),
            "preset {preset}: the paused marker rides the state: {:?}",
            paused.state
        );
        let want_paused_head = if preset == CARD_STATE_SYNOPSIS {
            "A lost cameraman"
        } else {
            "Horror \u{b7} 111 min"
        };
        assert!(
            paused.state.starts_with(want_paused_head),
            "preset {preset}: the paused state keeps the same head: {:?}",
            paused.state
        );
        assert!(
            paused.large_text.starts_with("A lost cameraman"),
            "preset {preset}: the paused hint keeps the note head: {:?}",
            paused.large_text
        );
        let absent = compose_card_scoped(
            MOVIE_RAW,
            Some(&run_act),
            &Resolved {
                length: "111 min".to_string(),
                is_movie: true,
                ..Resolved::default()
            },
            true,
            &spec,
            true,
        );
        assert_eq!(
            absent.state, "111 min",
            "preset {preset}: on with no note falls back to the runtime"
        );
        let minimal = compose_card_scoped(
            MOVIE_RAW,
            Some(&run_act),
            &res,
            true,
            &CardSpec {
                details: CARD_DETAILS_DEFAULT.to_string(),
                state: CARD_STATE_NONE.to_string(),
            },
            true,
        );
        assert_eq!(
            minimal.state, "",
            "preset {preset}: Minimal hides the state even with the field on"
        );
    }
}

#[test]
fn series_synopsis_preset_is_gated_by_the_description_field() {
    const TV_RAW: &str = "Show.S02E04.Episode.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn = "Allsafe is controlled and the Dark Army waits for the signal";
    let res = Resolved {
        series: "Show".to_string(),
        episode_name: "Episode".to_string(),
        synopsis: syn.to_string(),
        synopsis_is_work: true,
        season: 2,
        number: 4,
        ..Resolved::default()
    };
    let spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let off = compose_card_scoped(TV_RAW, Some(&run_act), &res, false, &spec, false);
    let tag_ladder = compose_card_scoped(
        TV_RAW,
        Some(&run_act),
        &res,
        false,
        &CardSpec {
            details: CARD_DETAILS_DEFAULT.to_string(),
            state: CARD_STATE_TAG.to_string(),
        },
        false,
    );
    assert_eq!(
        off.state, tag_ladder.state,
        "with the field off the synopsis preset walks the tag ladder"
    );
    assert!(
        !off.state.contains("Allsafe"),
        "no description text reaches the state line: {:?}",
        off.state
    );
    assert_eq!(
        off.large_text, "",
        "with the field off the hover slot stays empty"
    );
    let on = compose_card_scoped(TV_RAW, Some(&run_act), &res, false, &spec, true);
    assert_eq!(
        on.state, "S02E04 - Allsafe is controlled and the Dark Army waits for the signal",
        "with the field on the series preset is unchanged"
    );
}

#[test]
fn series_default_state_is_code_plus_episode() {
    const TV_RAW: &str = "Show.S02E04.Episode.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn = "Allsafe is controlled; the Dark Army is ready to meet Elliot; the fsociety plan falls apart at midnight somehow";
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            synopsis: syn.to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert!(
        got.state.starts_with("S2 E4 \u{b7} "),
        "state = {:?}, want the code plus the episode title",
        got.state
    );
    assert!(
        !got.state.contains("Elliot"),
        "default state must not carry the synopsis: {:?}",
        got.state
    );
    let n = java_units(&got.state);
    assert!(
        n <= crate::STATE_BUDGET,
        "state length {n} exceeds {}: {:?}",
        crate::STATE_BUDGET,
        got.state
    );
    assert_eq!(
        got.large_text, syn,
        "the poster hover tooltip carries the episode note"
    );
    assert_eq!(
        got.details, "",
        "details blanks: the header carries the series title"
    );
    assert_eq!(got.name, "Show", "header = the series title");
}

#[test]
fn media_rpc_contract_movie_and_episode() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    const EP_RAW: &str = "Breaking.Bad.S04E07.Problem.Dog.1080p.mkv - PotPlayer";
    const ART: &str = "https://example.com/poster.jpg";
    let run = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let long_syn = "A retired operative living quietly is pulled back when a ruthless syndicate burns his home. He crosses continents, gathers old allies, and faces a final choice that will decide everything he loves and more.";
    let movie = build_activity_resolved(
        MOVIE_RAW,
        Some(&run),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi, Adventure".to_string(),
            length: "2h 46m".to_string(),
            synopsis: long_syn.to_string(),
            artwork: ART.to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(movie.type_, "PLAYING", "activity kind marker");
    assert_eq!(movie.name, "Dune: Part Two", "header is the movie title");
    assert_eq!(movie.details, "", "movie details stay empty");
    assert_eq!(
        movie.state, "Sci-Fi, Adventure \u{b7} 2h 46m",
        "the default preset stays compact metadata, never the note: {:?}",
        movie.state
    );
    assert!(
        !movie.state.contains("retired operative"),
        "no note word reaches a movie state line: {:?}",
        movie.state
    );
    assert!(
        movie
            .large_text
            .starts_with("A retired operative living quietly"),
        "the note rides the poster hover tooltip: {:?}",
        movie.large_text
    );
    assert!(
        movie.large_text.ends_with('…'),
        "a note over the tooltip budget is cut: {:?}",
        movie.large_text
    );
    let n = java_units(&movie.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        movie.large_text
    );
    assert_eq!(movie.large_image, ART, "movie poster");
    assert_eq!(movie.small_image, "", "no status asset");
    assert_eq!(movie.small_text, "", "no status text");

    let episode = build_activity_resolved(
        EP_RAW,
        Some(&run),
        &Resolved {
            series: "Breaking Bad".to_string(),
            episode_name: "Problem Dog".to_string(),
            season: 4,
            number: 7,
            synopsis: long_syn.to_string(),
            artwork: ART.to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(episode.type_, "PLAYING", "activity kind marker");
    assert_eq!(episode.name, "Breaking Bad", "header is the series title");
    assert_eq!(
        episode.details, "",
        "episode details blanks: the header carries the title"
    );
    assert_eq!(episode.state, "S04E07 \u{b7} Problem Dog", "episode state");
    assert_eq!(episode.large_image, ART, "series poster");
    assert_eq!(episode.small_image, "", "no status asset");
    assert_eq!(episode.small_text, "", "no status text");
    assert!(
        !episode.details.contains("Problem Dog") && !episode.state.contains("retired operative"),
        "episode identity is split correctly"
    );
    assert!(
        episode
            .large_text
            .starts_with("A retired operative living quietly"),
        "the episode note rides the poster hover tooltip: {:?}",
        episode.large_text
    );
    assert!(
        episode.large_text.ends_with('…'),
        "a note over the tooltip budget is cut: {:?}",
        episode.large_text
    );
    let n = java_units(&episode.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        episode.large_text
    );
}

#[test]
fn movie_tooltip_carries_the_note_trimmed_to_the_budget() {
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn = "Ready Player One is a 2018 American science fiction action film directed by Steven Spielberg and cowritten with Zak Penn alongside Ernest Cline. Based on the novel, Wade hunts the prize.";
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Ready Player One".to_string(),
            year: 2018,
            is_movie: true,
            synopsis: syn.to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "",
        "a movie default state never carries the note: {:?}",
        got.state
    );
    assert_eq!(got.name, "Ready Player One", "header is the movie title");
    assert!(
        got.large_text
            .starts_with("Ready Player One is a 2018 American science fiction"),
        "the hover tooltip carries the note: {:?}",
        got.large_text
    );
    assert!(
        got.large_text.ends_with('…'),
        "a note over the tooltip budget is cut: {:?}",
        got.large_text
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );
}

#[test]
fn build_activity_resolved_movie_keeps_the_note_on_the_poster_hint() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "", "state");
    assert_eq!(got.large_text, "", "no synopsis means no tooltip");
    assert_eq!(got.name, "Dune: Part Two", "header is the movie title");

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune: Part Two", "header");
    assert_eq!(got.details, "", "details would repeat the header");
    assert_eq!(got.state, "", "state");
    assert_eq!(got.large_text, "", "no synopsis means no tooltip");

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "Sci-Fi · 2h 46m",
        "the default state is compact metadata, never the note"
    );
    assert!(
        !got.state.contains("Paul"),
        "no note word reaches a movie state line: {:?}",
        got.state
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the note rides the poster hover tooltip"
    );

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            length: "2h 19m".to_string(),
            synopsis: "A quest".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune", "header");
    assert_eq!(got.details, "", "details would repeat the header");
    assert_eq!(
        got.state, "2h 19m",
        "the runtime alone is the whole default metadata"
    );
    assert_eq!(
        got.large_text, "A quest",
        "the whole note rides the poster hover tooltip"
    );

    let syn = format!("{}finale", "epic ".repeat(40));
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            genres: "Adventure".to_string(),
            length: "2h 46m".to_string(),
            synopsis: syn.clone(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune", "header");
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "Adventure · 2h 46m",
        "the runtime metadata never yields to an over-long note: {:?}",
        got.state
    );
    assert!(
        got.large_text.starts_with("epic epic epic"),
        "an over-long note is cut on the tooltip: {:?}",
        got.large_text
    );
    assert!(
        got.large_text.ends_with('…'),
        "a note over the tooltip budget ends with the ellipsis: {:?}",
        got.large_text
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&Action {
            paused: true,
            ct: 1000,
            ..Action::default()
        }),
        &Resolved {
            series: "Dune".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state,
        format!("Sci-Fi \u{b7} 2h 46m{PAUSED_MARKER}"),
        "paused state keeps the metadata and the marker, never the note"
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the paused card still carries the note on the poster hint"
    );
    let n = java_units(&got.state);
    assert!(
        n <= 128,
        "paused state length {n} exceeds 128: {:?}",
        got.state
    );

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.large_image, "", "large_image");
}

#[test]
fn build_activity_resolved_series_state() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Canonical Series".to_string(),
            episode_name: "Canonical Episode".to_string(),
            synopsis: "A brave new world unfolds".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Canonical Series", "header is the series title");
    assert_eq!(
        got.details, "",
        "details blanks: the header carries the series title"
    );
    assert_eq!(
        got.state, "S1 E2 \u{b7} Canonical Episode",
        "state is code + episode"
    );
    assert!(
        !got.state.contains("brave"),
        "default state must not carry the synopsis: {:?}",
        got.state
    );
    assert_eq!(
        got.large_text, "A brave new world unfolds",
        "the episode note rides the tooltip: {:?}",
        got.large_text
    );
}

#[test]
fn build_activity_resolved_buttons() {
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };

    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            buttons: vec![
                Button {
                    label: "Trailer".to_string(),
                    url: "https://example.com/trailer".to_string(),
                },
                Button {
                    label: "IMDb".to_string(),
                    url: "https://example.com/imdb".to_string(),
                },
            ],
            ..Resolved::default()
        },
    );
    assert!(
        got.buttons.is_empty(),
        "buttons = {:?}, want stripped (empty)",
        got.buttons
    );

    assert!(
        build_activity(MOVIE_RAW, Some(&run_act)).buttons.is_empty(),
        "build_activity buttons, want empty"
    );
}

#[test]
fn pristine_card_no_icons_no_buttons() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let pause_act = Action {
        paused: true,
        ct: 83000,
        ..Action::default()
    };
    let stop_act = Action {
        ct: 0,
        ..Action::default()
    };
    let res = Resolved {
        series: "Show".to_string(),
        episode_name: "Pilot".to_string(),
        artwork: "https://example.com/poster.jpg".to_string(),
        buttons: vec![Button {
            label: "Trailer".to_string(),
            url: "https://example.com/trailer".to_string(),
        }],
        ..Resolved::default()
    };
    let cards = [
        build_activity(TV_RAW, Some(&run_act)),
        build_activity(TV_RAW, Some(&pause_act)),
        build_activity(TV_RAW, Some(&stop_act)),
        build_activity("PotPlayer", Some(&Action::default())),
        build_activity_resolved(TV_RAW, Some(&run_act), &res),
        build_activity_resolved(TV_RAW, Some(&pause_act), &res),
    ];
    for (i, got) in cards.iter().enumerate() {
        assert!(
            got.buttons.is_empty(),
            "card {i}: buttons={:?}, want none",
            got.buttons
        );
    }
    for got in &cards {
        assert!(
            got.small_image.is_empty() && got.small_text.is_empty(),
            "card: smallImage={:?} smallText={:?}, want none",
            got.small_image,
            got.small_text
        );
    }
    let run = &cards[0];
    assert!(
        run.name == "Show" && run.details == "Pilot" && run.state == "S1 E2",
        "running lines = {:?}/{:?}/{:?}, want Show/Pilot/S1 E2",
        run.name,
        run.details,
        run.state
    );
    assert!(
        cards[4].name == "Show"
            && cards[4].details.is_empty()
            && cards[4].state == "S1 E2 \u{b7} Pilot",
        "resolved lines = {:?}/{:?}/{:?}",
        cards[4].name,
        cards[4].details,
        cards[4].state
    );
    assert!(
        run.has_start && run.start == 12345,
        "running timer hasStart={} start={}, want true/12345",
        run.has_start,
        run.start
    );
    assert!(
        cards[1].paused && cards[5].paused,
        "paused cards paused=false, want true (the gate's park signal)"
    );
}

#[test]
fn smart_trim_synopsis_sentence_no_ellipsis() {
    let s = "Intro filler words to push length out a bit. Second sentence continues long enough to exceed the seventy two unit budget for sure and more.";
    let got = smart_trim_synopsis(s, STATE_SYNOPSIS_BUDGET);
    let want = "Intro filler words to push length out a bit.";
    assert_eq!(got, want, "sentence cut");
    assert!(
        !got.contains('\u{2026}'),
        "complete sentence needs no ellipsis: {got:?}"
    );
    assert!(!got.contains("..."), "never three dots: {got:?}");
    let n = java_units(&got);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {got:?}"
    );
}

#[test]
fn smart_trim_synopsis_clause_ellipsis() {
    let s = format!("{}first, {}", "word ".repeat(10), "second ".repeat(20));
    let got = smart_trim_synopsis(&s, STATE_SYNOPSIS_BUDGET);
    assert!(
        got.ends_with('\u{2026}'),
        "clause cut should end with U+2026: {got:?}"
    );
    assert!(!got.contains("..."), "never three dots: {got:?}");
    let want = format!("{}first\u{2026}", "word ".repeat(10));
    assert_eq!(got, want, "clause cut");
    assert_clean_cut(&s, &got);
    let n = java_units(&got);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {got:?}"
    );
    assert!(
        !got.trim_end_matches('\u{2026}').contains('.'),
        "unexpected sentence cut: {got:?}"
    );
}

#[test]
fn smart_trim_synopsis_word_ellipsis() {
    let s = format!("{}finale", "epic ".repeat(30));
    let got = smart_trim_synopsis(&s, STATE_SYNOPSIS_BUDGET);
    assert!(
        got.ends_with('\u{2026}'),
        "word cut should end with U+2026: {got:?}"
    );
    assert!(!got.contains("..."), "never three dots: {got:?}");
    let body = got.trim_end_matches('\u{2026}');
    assert!(
        body.ends_with("epic"),
        "should land on a whole word: {got:?}"
    );
    let n = java_units(&got);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {got:?}"
    );
}

#[test]
fn smart_trim_synopsis_nospace_ellipsis() {
    let s = "y".repeat(300);
    let got = smart_trim_synopsis(&s, STATE_SYNOPSIS_BUDGET);
    assert!(
        got.ends_with('\u{2026}'),
        "nospace cut should end with U+2026: {got:?}"
    );
    assert!(!got.contains("..."), "never three dots: {got:?}");
    assert_eq!(
        got,
        format!("{}\u{2026}", "y".repeat(STATE_SYNOPSIS_BUDGET - 1)),
        "nospace cut"
    );
    let n = java_units(&got);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {got:?}"
    );
}

#[test]
fn smart_trim_synopsis_strips_connector() {
    let s = format!("{}and {}", "word ".repeat(13), "tailword ".repeat(20));
    let got = smart_trim_synopsis(&s, STATE_SYNOPSIS_BUDGET);
    assert!(
        got.ends_with('\u{2026}'),
        "connector cut should end with U+2026: {got:?}"
    );
    assert!(
        !got.ends_with("and\u{2026}") && !got.ends_with("and \u{2026}"),
        "dangling connector survived: {got:?}"
    );
    let body = got.trim_end_matches('\u{2026}');
    let fields: Vec<&str> = body.split_whitespace().collect();
    assert!(!fields.is_empty(), "empty body: {got:?}");
    let last = fields[fields.len() - 1].to_lowercase();
    for c in ["and", "or", "but", "the", "a", "of", "to"] {
        assert!(
            last != c,
            "last word {last:?} is a dangling connector: {got:?}"
        );
    }
    let n = java_units(&got);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {got:?}"
    );
}

#[test]
fn idle_card_budget() {
    let got = build_activity("PotPlayer", Some(&Action::default()));
    assert!(
        got.details == "Browsing" && got.state == "Idle",
        "idle card = {got:?}, want Browsing/Idle"
    );
    let n = java_units(&got.state);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "idle state length {n} exceeds {STATE_SYNOPSIS_BUDGET}"
    );
}

#[test]
fn synopsis_before_after_longest() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn_spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let long_syn = "Paul Atreides unites with the Fremen and wages war against House Harkonnen. As betrayal surrounds him, he faces a choice between the love of his life and the fate of the known universe, striving to prevent a terrible future only he can foresee and more beyond.";
    let before = trim_word(
        &format!("Sci-Fi \u{b7} 2h 46m \u{b7} {}", rp_text(long_syn, 1 << 28)),
        128,
    );
    let after = compose_card(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            is_movie: true,
            series: "Dune: Part Two".to_string(),
            year: 2024,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: long_syn.to_string(),
            ..Resolved::default()
        },
        true,
        &syn_spec,
    )
    .state;
    let n = java_units(&after);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "after length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {after:?}"
    );
    assert!(
        java_units(&before) > java_units(&after),
        "expected reduction: before={} after={}",
        java_units(&before),
        java_units(&after)
    );
}

#[test]
fn synopsis_state_budget_72() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let paused_act = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let long_syn = "A retired operative living quietly is pulled back when a ruthless syndicate burns his home. He crosses continents, gathers old allies, and faces a final choice that will decide everything he loves and more.";
    let syn_spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let compose = |raw: &str, act: &Action, res: &Resolved| {
        compose_card(raw, Some(act), res, res.is_movie, &syn_spec)
    };
    let movie = |act: &Action| {
        compose(
            MOVIE_RAW,
            act,
            &Resolved {
                is_movie: true,
                genres: "Action, Drama".to_string(),
                length: "2h 19m".to_string(),
                synopsis: long_syn.to_string(),
                ..Resolved::default()
            },
        )
    };
    let series = |act: &Action| {
        compose(
            TV_RAW,
            act,
            &Resolved {
                synopsis: long_syn.to_string(),
                ..Resolved::default()
            },
        )
    };
    let paused_movie = compose(
        MOVIE_RAW,
        &paused_act,
        &Resolved {
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: long_syn.to_string(),
            ..Resolved::default()
        },
    );
    let paused_series = compose(
        TV_RAW,
        &paused_act,
        &Resolved {
            synopsis: long_syn.to_string(),
            ..Resolved::default()
        },
    );
    let cases: [(&str, Activity); 5] = [
        ("movie", movie(&run_act)),
        ("series tag+synopsis", series(&run_act)),
        ("movie paused", paused_movie.clone()),
        ("series paused tag+synopsis", paused_series),
        (
            "series synopsis only",
            compose(
                MOVIE_RAW,
                &run_act,
                &Resolved {
                    synopsis: long_syn.to_string(),
                    ..Resolved::default()
                },
            ),
        ),
    ];
    for (name, act) in &cases {
        let n = java_units(&act.state);
        assert!(
            !act.state.contains("..."),
            "{name}: never three dots: {:?}",
            act.state
        );
        assert!(
            n <= STATE_SYNOPSIS_BUDGET,
            "{name}: state length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {:?}",
            act.state
        );
        assert!(
            n <= 128,
            "{name}: state length {n} exceeds 128 ceiling: {:?}",
            act.state
        );
    }
    let movie = movie(&run_act);
    assert!(
        movie
            .state
            .starts_with("A retired operative living quietly"),
        "the note leads the movie state line: {:?}",
        movie.state
    );
    assert!(
        !movie.state.contains("Action, Drama"),
        "a cut note leaves no genres tail: {:?}",
        movie.state
    );
    let series = series(&run_act);
    assert!(
        series.state.starts_with("S1 E2"),
        "episode tag lost: {:?}",
        series.state
    );
    let paused = paused_movie;
    assert!(
        paused.state.ends_with(PAUSED_MARKER),
        "paused marker lost: {:?}",
        paused.state
    );
}

#[test]
fn synopsis_state_trims_series_and_the_hint_is_capped() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn_spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let compose =
        |raw: &str, res: &Resolved| compose_card(raw, Some(&run_act), res, res.is_movie, &syn_spec);
    let mid_syn = "word ".repeat(20).trim().to_string();
    let n = java_units(&mid_syn);
    assert!(
        n > STATE_SYNOPSIS_BUDGET && n <= 128,
        "fixture setup: mid_syn units={n}, want 72 < n <= 128"
    );
    let cases: [(&str, Activity, &str); 2] = [
        (
            "movie synopsis-only",
            compose(
                MOVIE_RAW,
                &Resolved {
                    is_movie: true,
                    series: "Mid Film".to_string(),
                    synopsis: mid_syn.clone(),
                    synopsis_is_work: true,
                    ..Resolved::default()
                },
            ),
            &mid_syn,
        ),
        (
            "series tag+synopsis",
            compose(
                TV_RAW,
                &Resolved {
                    series: "Mid Series".to_string(),
                    synopsis: mid_syn.clone(),
                    synopsis_is_work: true,
                    ..Resolved::default()
                },
            ),
            &mid_syn,
        ),
    ];
    for (name, act, syn) in &cases {
        let n = java_units(&act.state);
        assert!(
            n <= STATE_SYNOPSIS_BUDGET,
            "{name}: state length {n} exceeds {STATE_SYNOPSIS_BUDGET}: {:?}",
            act.state
        );
        let n = java_units(&act.large_text);
        assert!(
            n <= 128,
            "{name}: large_text length {n} exceeds 128: {:?}",
            act.large_text
        );
        assert_eq!(
            act.large_text, *syn,
            "{name}: a note inside the tooltip budget rides whole"
        );
        if name.starts_with("movie") {
            assert_eq!(
                act.name, "Mid Film",
                "{name}: the header carries the movie title"
            );
            assert_eq!(
                act.details, "",
                "{name}: movie details stay empty: {:?}",
                act.details
            );
            assert!(
                act.state.starts_with("word word"),
                "{name}: the movie state carries the trimmed note: {:?}",
                act.state
            );
            assert!(
                act.state.ends_with('\u{2026}'),
                "{name}: a cut note ends with the ellipsis: {:?}",
                act.state
            );
            continue;
        }
        assert!(
            act.state.contains(*syn) || java_units(&act.state) <= STATE_SYNOPSIS_BUDGET,
            "{name}: series state stays inside the synopsis budget: {:?}",
            act.state
        );
        assert!(
            act.state.starts_with("S1 E2"),
            "{name}: the series state keeps the code: {:?}",
            act.state
        );
    }
    let over_syn = "s".repeat(200);
    let over = compose(
        MOVIE_RAW,
        &Resolved {
            is_movie: true,
            series: "Over Film".to_string(),
            synopsis: over_syn.clone(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    let n = java_units(&over.state);
    assert!(
        n <= STATE_SYNOPSIS_BUDGET,
        "over-cap: state length {n} exceeds {STATE_SYNOPSIS_BUDGET}"
    );
    assert_eq!(
        over.large_text,
        format!("{}\u{2026}", "s".repeat(127)),
        "over-cap: the tooltip is cut to the budget"
    );
    let n = java_units(&over.large_text);
    assert!(
        n <= 128,
        "over-cap: tooltip length {n} exceeds 128: {:?}",
        over.large_text
    );
    assert_eq!(
        over.name, "Over Film",
        "over-cap: header is the movie title"
    );
    assert_eq!(
        over.details, "",
        "over-cap: details blanks (it would repeat the header)"
    );
}

#[test]
fn wire_hover_slot_never_duplicates_the_header() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Canonical Series".to_string(),
            synopsis: "A brave synopsis".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.name, "Canonical Series",
        "name = {:?}, want the series title",
        got.name
    );
    assert!(
        got.large_text != got.name,
        "large_text {:?} duplicates name; want the synopsis",
        got.large_text
    );
    assert_eq!(
        got.large_text, "A brave synopsis",
        "the poster hover tooltip carries the note"
    );
}

#[test]
fn hover_tooltip_fallback_without_synopsis() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let with_series = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Canonical Show".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        with_series.large_text, "",
        "no synopsis means no series-title fallback"
    );
    let bare = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(bare.large_text, "", "movie tooltip is omitted");
    let movie_with_title = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Some Film".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(
        movie_with_title.large_text, "",
        "movie tooltip stays omitted with a title"
    );
    let idle = build_activity_resolved("PotPlayer", Some(&Action::default()), &Resolved::default());
    assert_eq!(idle.large_text, "", "idle card carries no asset text");
    assert_eq!(idle.large_image, "", "idle card carries no branded artwork");
}

#[test]
fn unreplaced_signed_artwork_is_omitted() {
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let mut art =
        "https://f000.backblazeb2.com/file/kitsu-prod/50497.jpg?Expires=900&X-Amz-Signature="
            .to_string();
    while art.len() < 396 {
        art.push('a');
    }
    assert_eq!(art.len(), 396, "fixture mirrors live Kitsu 50497");
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            artwork: art,
            ..Resolved::default()
        },
    );
    assert_eq!(got.large_image, "", "over-budget signed artwork");
}

#[test]
fn episode_code_formatter() {
    use crate::episode_code;
    assert_eq!(episode_code(1, 2, 0, ""), "S01E02");
    assert_eq!(episode_code(12, 34, 0, ""), "S12E34");
    assert_eq!(
        episode_code(2, 5, 27, ""),
        "S02E05",
        "season wins over absolute"
    );
    assert_eq!(episode_code(0, 0, 2, ""), "E02", "absolute only");
    assert!(
        !episode_code(0, 0, 2, "").contains('S'),
        "absolute must never fabricate a season"
    );
    assert_eq!(
        episode_code(0, 0, 0, ""),
        "",
        "nothing known omits the code"
    );
    assert_eq!(
        episode_code(1, 0, 0, ""),
        "",
        "missing number omits the code"
    );
    assert_eq!(
        episode_code(0, 0, 0, "S01E02"),
        "S01E02",
        "strict tag passes through"
    );
    assert_eq!(
        episode_code(0, 0, 0, "s1e2"),
        "S01E02",
        "case-insensitive passthrough"
    );
    assert_eq!(
        episode_code(0, 0, 0, "S1 E2"),
        "",
        "spaced tag keeps the current tag behavior"
    );
    assert_eq!(
        episode_code(0, 0, 0, "Pilot"),
        "",
        "non-code tag is no code"
    );
    assert_eq!(
        episode_code(0, 5, 5, ""),
        "E05",
        "absolute production shape (season 0, number = absolute)"
    );
    assert!(
        !episode_code(0, 5, 5, "").contains('S'),
        "season 0 must never fabricate S00"
    );
    assert_eq!(
        episode_code(0, 3, 0, ""),
        "E03",
        "season-0 number renders bare, never S00"
    );
    assert_eq!(
        episode_code(0, 7, 5, ""),
        "E05",
        "season 0 with disagreeing numbers: the absolute number wins"
    );
    assert!(
        !episode_code(0, 7, 5, "").contains('S'),
        "disagreeing season-0 numbers must never fabricate S00"
    );
    assert_eq!(
        episode_code(0, 0, 0, ""),
        "",
        "special with no number omits the code"
    );
}

#[test]
fn series_default_details_show_plus_code() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            synopsis: "A brave synopsis".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "header is the series");
    assert_eq!(
        got.details, "",
        "details blanks: the header carries the series"
    );
    assert!(
        !got.name.contains("Confrontation"),
        "the header must not carry the episode title: {:?}",
        got.name
    );
    assert!(
        !got.name.contains("S01E02") && !got.name.contains("S1 E2"),
        "the header must not carry the code: {:?}",
        got.name
    );
    assert_eq!(
        got.state, "S01E02 \u{b7} Confrontation",
        "state is the code and episode title"
    );
    let n = java_units(&got.name);
    assert!(n <= 128, "header length {n} exceeds 128: {:?}", got.name);
}

#[test]
fn series_default_details_fallbacks_and_truncation() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "series title first");
    assert_eq!(got.details, "", "details blanks: the header carries it");
    assert!(
        !got.name.contains("Confrontation") && !got.name.contains("S01E02"),
        "episode identity must not leak into the header: {:?}",
        got.name
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "clean title fallback");
    let got = build_activity_resolved(TV_RAW, Some(&run_act), &Resolved::default());
    assert_eq!(got.name, "Show", "filename title fallback");
    let long = "D".repeat(200);
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: long.clone(),
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    let n = java_units(&got.name);
    assert!(n <= 128, "header length {n} exceeds 128: {:?}", got.name);
    assert!(
        got.name.starts_with("D") && got.name.ends_with('\u{2026}'),
        "truncated header must keep the head and signal the cut: {:?}",
        got.name
    );
}

#[test]
fn series_default_details_skips_spaced_tag() {
    const RAW: &str = "Show.S01E02.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let parsed = titleclean::clean("Show.S01E02.1080p.mkv");
    assert!(
        parsed.episode_name.is_empty(),
        "fixture has no episode name: {:?}",
        parsed.episode_name
    );
    assert_eq!(parsed.episode_tag, "S1 E2", "fixture tag");
    assert_eq!(parsed.title, "Show", "fixture clean title");
    let got = build_activity_resolved(RAW, Some(&run_act), &Resolved::default());
    assert_eq!(got.name, "Show", "header is the show title");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "S1 E2", "state carries the tag");
    let ep_spec = CardSpec {
        details: crate::cardspec::CARD_DETAILS_EPISODE.to_string(),
        state: CARD_STATE_DEFAULT.to_string(),
    };
    let card = compose_card(
        RAW,
        Some(&run_act),
        &Resolved {
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
        false,
        &ep_spec,
    );
    assert_eq!(
        card.details, "Confrontation",
        "episode preset is the title alone"
    );
}

#[test]
fn series_default_state_prefers_episode_title() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let res = Resolved {
        series: "Show".to_string(),
        episode_name: "Confrontation".to_string(),
        synopsis: "A brave synopsis".to_string(),
        season: 1,
        number: 2,
        ..Resolved::default()
    };
    let got = build_activity_resolved(TV_RAW, Some(&run_act), &res);
    assert_eq!(got.name, "Show", "header is the series");
    assert_eq!(got.details, "", "details blanks: the header carries it");
    assert_eq!(
        got.state, "S01E02 \u{b7} Confrontation",
        "state = code and episode title"
    );
    assert_eq!(
        got.state.matches("S01E02").count(),
        1,
        "the code appears once: {:?}",
        got.state
    );
    let paused = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(TV_RAW, Some(&paused), &res);
    assert_eq!(
        got.state, "S01E02 \u{b7} Confrontation \u{b7} Paused",
        "paused marker"
    );
    let syn_spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: CARD_STATE_SYNOPSIS.to_string(),
    };
    let card = compose_card(TV_RAW, Some(&run_act), &res, false, &syn_spec);
    assert_eq!(
        card.state, "S01E02 - A brave synopsis",
        "synopsis state uses the code"
    );
}

#[test]
fn episode_preset_is_title_only() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let ep_spec = CardSpec {
        details: "episode".to_string(),
        state: CARD_STATE_DEFAULT.to_string(),
    };
    let card = compose_card(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
        false,
        &ep_spec,
    );
    assert_eq!(
        card.details, "Confrontation",
        "episode title alone, never the code"
    );
    let card = compose_card(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
        false,
        &ep_spec,
    );
    assert_eq!(
        card.details, "",
        "fallback would repeat the header and blanks"
    );
}

#[test]
fn absolute_special_and_movie_code_shapes() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "The Second".to_string(),
            absolute: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "absolute header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "E02 \u{b7} The Second", "absolute state");
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            season: 0,
            number: 0,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "special header");
    assert_eq!(got.details, "", "special details blank");
    assert_eq!(
        got.state, "S1 E2 \u{b7} Confrontation",
        "special state keeps the filename tag and episode"
    );
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "Sci-Fi \u{b7} 2h 46m",
        "movie state is genres and runtime, ignoring the code"
    );
    assert_eq!(got.large_text, "", "movie tooltip empty without a synopsis");
}

#[test]
fn series_default_state_carries_code_plus_title() {
    const TV_RAW: &str = "Death.Note.S01E03.Dealings.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let syn = "While the world's criminals fall silent";
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            synopsis: syn.to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Death Note", "header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "S01E03 \u{b7} Dealings", "state");
    assert_eq!(
        got.large_text, syn,
        "the poster hover tooltip carries the episode note"
    );
    let n = java_units(&got.state);
    assert!(n <= 128, "state length {n} exceeds 128: {:?}", got.state);
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "S01E03 \u{b7} Dealings", "no-synopsis state");
    let got = build_activity_resolved(
        "Show.S01E03.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            synopsis: syn.to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "series header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "S01E03", "code alone");
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Title".to_string(),
            synopsis: syn.to_string(),
            absolute: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "E02 \u{b7} Title", "absolute code plus episode");
    assert!(
        !got.state.contains("S01") && !got.state.contains("S00"),
        "absolute must never fabricate a season: {:?}",
        got.state
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Title".to_string(),
            synopsis: syn.to_string(),
            season: 0,
            number: 5,
            absolute: 5,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "E05 \u{b7} Title", "absolute production shape");
    assert!(
        !got.state.contains("S00"),
        "season 0 must never fabricate a season: {:?}",
        got.state
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            synopsis: syn.to_string(),
            season: 1,
            number: 1,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "S01E01 \u{b7} Dealings", "one-season keeps S01");
    let paused = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&paused),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            synopsis: syn.to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state, "S01E03 \u{b7} Dealings \u{b7} Paused",
        "paused marker"
    );
    let n = java_units(&got.state);
    assert!(
        n <= 128,
        "paused state length {n} exceeds 128: {:?}",
        got.state
    );
    let long_syn = "A retired operative living quietly is pulled back when a ruthless syndicate burns his home. He crosses continents, gathers old allies, and faces a final choice that will decide everything he loves and more.";
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            synopsis: long_syn.to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "S01E03 \u{b7} Dealings", "long synopsis state");
    assert!(
        got.large_text
            .starts_with("A retired operative living quietly"),
        "the tooltip carries the note, however long: {:?}",
        got.large_text
    );
    assert!(
        got.large_text.ends_with('…'),
        "a note over the tooltip budget is cut: {:?}",
        got.large_text
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );
    let got = build_activity_resolved(
        "Dune.Part.Two.2024.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            season: 1,
            number: 3,
            episode_name: "Dealings".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "Sci-Fi \u{b7} 2h 46m", "movie state");
    for (preset, want) in [
        (crate::cardspec::CARD_STATE_TAG, "S1 E3"),
        (
            crate::cardspec::CARD_STATE_SYNOPSIS,
            "S01E03 - A brave synopsis",
        ),
    ] {
        let spec = CardSpec {
            details: CARD_DETAILS_DEFAULT.to_string(),
            state: preset.to_string(),
        };
        let card = compose_card(
            TV_RAW,
            Some(&run_act),
            &Resolved {
                series: "Death Note".to_string(),
                episode_name: "Dealings".to_string(),
                synopsis: "A brave synopsis".to_string(),
                season: 1,
                number: 3,
                ..Resolved::default()
            },
            false,
            &spec,
        );
        assert_eq!(card.state, want, "preset {preset} unchanged");
    }
    let spec = CardSpec {
        details: CARD_DETAILS_DEFAULT.to_string(),
        state: crate::cardspec::CARD_STATE_NONE.to_string(),
    };
    let card = compose_card(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Death Note".to_string(),
            episode_name: "Dealings".to_string(),
            season: 1,
            number: 3,
            ..Resolved::default()
        },
        false,
        &spec,
    );
    assert_eq!(card.state, "", "minimal stays empty");
}

#[test]
fn movie_t5a_details_is_synopsis_never_title() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert!(
        !got.details.contains("Paul unites the Fremen"),
        "details must never carry the synopsis: {:?}",
        got.details
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the note rides the poster hover tooltip, never details"
    );
}

#[test]
fn movie_t5a_state_is_genres_and_runtime_never_the_note() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state, "Sci-Fi \u{b7} 2h 46m",
        "movie state is genres and runtime only, never the note"
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the note rides the poster hover tooltip"
    );
    let got = build_activity_resolved(
        "Movie.2019.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Example".to_string(),
            year: 2019,
            is_movie: true,
            genres: "Crime, Drama, Thriller".to_string(),
            length: "2h 3m".to_string(),
            synopsis: "A synopsis".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state, "Crime, Drama, Thriller \u{b7} 2h 3m",
        "brief example shape: genres then runtime, never the note"
    );
    assert_eq!(got.large_text, "A synopsis", "the note rides the tooltip");
    assert_eq!(got.details, "", "movie details stay empty");
    let got = build_activity_resolved(
        "Movie.2019.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Example".to_string(),
            year: 2019,
            is_movie: true,
            genres: "Crime, Drama, Thriller".to_string(),
            length: "2h 3m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state, "Crime, Drama, Thriller \u{b7} 2h 3m",
        "no note still leaves the genres and runtime pair on the line"
    );
}

#[test]
fn movie_t5a_details_fallbacks_skip_missing_never_title() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "Sci-Fi \u{b7} 2h 46m", "state");
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune: Part Two", "header without a year");
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "Sci-Fi \u{b7} 2h 46m", "state");
    let got = build_activity_resolved(
        "Movie.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune", "bare movie header");
    assert_eq!(got.details, "", "bare movie details blank");
    assert_eq!(got.state, "", "bare movie state stays empty");
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            length: "2h 19m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune", "header");
    assert_eq!(got.details, "", "details blanks");
    assert_eq!(got.state, "2h 19m", "state carries the runtime");
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            year: 2024,
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "", "state stays empty with no runtime");
    let got = build_activity_resolved(
        "Movie.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            series: "Dune".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.state, "", "bare movie state stays empty");
    assert!(
        !got.state.contains("Dune"),
        "bare state must never be the title: {:?}",
        got.state
    );
}

#[test]
fn movie_default_details_and_state_never_repeat() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "Sci-Fi \u{b7} 2h 46m",
        "movie state is compact metadata, never the note"
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the note rides the poster hover tooltip"
    );
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "Sci-Fi \u{b7} 2h 46m", "state stays metadata");
    assert_eq!(got.large_text, "", "no synopsis means no tooltip");
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune: Part Two", "header without a year");
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(got.state, "Sci-Fi \u{b7} 2h 46m", "state");
}

#[test]
fn movie_t5a_tooltip_carries_the_note_tv_unchanged() {
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    const TV_RAW: &str = "Show.S01E02.Pilot.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Some Film".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the poster hover tooltip carries the note"
    );
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Some Film".to_string(),
            is_movie: true,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "",
        "movie tooltip stays empty without synopsis"
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Canonical Series".to_string(),
            episode_name: "Canonical Episode".to_string(),
            synopsis: "A brave synopsis".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "A brave synopsis",
        "TV tooltip carries the note too"
    );
}

#[test]
fn movie_t5a_no_title_in_details_or_state() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert!(
        !got.state.contains("Dune"),
        "title must not leak into state: {:?}",
        got.state
    );
    assert_eq!(got.name, "Dune: Part Two", "header is the movie title");
}

#[test]
fn movie_large_text_carries_the_note_capped_at_the_budget() {
    const MOVIE_RAW: &str = "Movie.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    for syn in [format!("{}tail", "word ".repeat(40)), "s".repeat(200)] {
        let got = build_activity_resolved(
            MOVIE_RAW,
            Some(&run_act),
            &Resolved {
                series: "Some Film".to_string(),
                is_movie: true,
                synopsis: syn,
                synopsis_is_work: true,
                ..Resolved::default()
            },
        );
        assert_eq!(got.name, "Some Film", "header stays the title");
        assert_eq!(got.details, "", "movie details stay empty");
        assert_eq!(
            got.state, "",
            "no runtime facts leaves the movie state empty, never the note: {:?}",
            got.state
        );
        assert!(
            got.large_text.starts_with("word word") || got.large_text.starts_with('s'),
            "the note rides the poster hover tooltip: {:?}",
            got.large_text
        );
        assert!(
            got.large_text.ends_with('…'),
            "an over-long note is cut on the tooltip: {:?}",
            got.large_text
        );
        let n = java_units(&got.large_text);
        assert!(
            n <= 128,
            "tooltip length {n} exceeds 128: {:?}",
            got.large_text
        );
    }
}

#[test]
fn movie_t5a_paused_keeps_marker_and_budgets() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let paused = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&paused),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            synopsis: "Paul unites the Fremen".to_string(),
            ..Resolved::default()
        },
    );
    assert!(
        got.state.ends_with(PAUSED_MARKER),
        "paused movie state keeps the marker: {:?}",
        got.state
    );
    assert_eq!(
        got.state,
        format!("Sci-Fi \u{b7} 2h 46m{PAUSED_MARKER}"),
        "paused state keeps the metadata and the marker, never the note"
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "the paused card still carries the note on the poster hint"
    );
    assert!(
        !got.state.contains("2024") && !got.state.contains("Dune"),
        "paused state must not carry the title/year: {:?}",
        got.state
    );
    let n = java_units(&got.state);
    assert!(
        n <= 128,
        "paused state length {n} exceeds 128: {:?}",
        got.state
    );
    let n = java_units(&got.details);
    assert!(
        n <= 128,
        "paused details length {n} exceeds 128: {:?}",
        got.details
    );
}

#[test]
fn movie_t5a_tv_t4_unchanged() {
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            synopsis: "A brave synopsis".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "TV header is the series title");
    assert_eq!(
        got.details, "",
        "TV details blanks: the header carries the series title"
    );
    assert_eq!(
        got.state, "S01E02 \u{b7} Confrontation",
        "TV state is code · episode"
    );
    assert_eq!(
        got.large_text, "A brave synopsis",
        "the TV tooltip carries the note"
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Title".to_string(),
            synopsis: "While the world's criminals fall silent".to_string(),
            absolute: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.state, "E02 \u{b7} Title",
        "absolute E02, no fake season"
    );
}

#[test]
fn activity_header_is_the_media_title_never_the_app_name() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    const EP_RAW: &str = "Breaking.Bad.S04E07.Problem.Dog.1080p.mkv - PotPlayer";
    let run = Action {
        running: true,
        has_start: true,
        start: 1000,
        ct: 1000,
        ..Action::default()
    };
    let movie = compose_card(
        MOVIE_RAW,
        Some(&run),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi, Adventure".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
        true,
        &crate::cardspec::default_card_spec(),
    );
    assert_eq!(
        crate::header_line(&movie),
        "Watching Dune: Part Two",
        "the movie header is the movie title"
    );
    assert_eq!(
        movie.name, "Dune: Part Two",
        "the header name is the movie title, not the app name"
    );
    assert_ne!(
        movie.name,
        player::window::APP_NAME,
        "the header name is never the application name"
    );

    let episode = compose_card(
        EP_RAW,
        Some(&run),
        &Resolved {
            series: "Breaking Bad".to_string(),
            episode_name: "Problem Dog".to_string(),
            season: 4,
            number: 7,
            ..Resolved::default()
        },
        false,
        &crate::cardspec::default_card_spec(),
    );
    assert_eq!(
        crate::header_line(&episode),
        "Watching Breaking Bad",
        "the episode header is the series title"
    );
    assert_ne!(
        episode.name,
        player::window::APP_NAME,
        "the header name is never the application name"
    );
    assert!(
        !crate::header_line(&episode).contains("Potflix"),
        "the header must never read Watching Potflix: {:?}",
        crate::header_line(&episode)
    );
    assert_eq!(
        episode.state, "S04E07 \u{b7} Problem Dog",
        "the secondary state keeps the episode code and title"
    );
    assert_ne!(
        episode.details, episode.name,
        "no body line repeats the header"
    );
}

#[test]
fn movie_card_state_is_genres_and_runtime_within_the_meta_budget() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi, Adventure".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Dune: Part Two", "header is the movie title");
    assert_eq!(got.details, "", "movie details stay empty");
    assert!(
        !got.details.contains("Dune"),
        "the title must never repeat on a body line: {:?}",
        got.details
    );
    assert_eq!(
        got.state, "Sci-Fi, Adventure \u{b7} 2h 46m",
        "a metadata pair that fits whole keeps both halves"
    );
    assert!(
        !got.state.contains("Dune"),
        "the title never reaches the state line: {:?}",
        got.state
    );
    let n = java_units(&got.state);
    assert!(
        n <= crate::MOVIE_META_BUDGET,
        "state length {n} exceeds {}: {:?}",
        crate::MOVIE_META_BUDGET,
        got.state
    );
}

#[test]
fn movie_genres_never_reach_details_even_over_budget() {
    const MOVIE_RAW: &str = "Movie.2019.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let all = [
        "Crime",
        "Drama",
        "Thriller",
        "Mystery",
        "Romance",
        "Comedy",
        "Horror",
        "Western",
        "Fantasy",
        "Science Fiction",
        "Documentary",
        "Animation",
        "Adventure",
        "Musical",
    ];
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Example".to_string(),
            year: 2019,
            is_movie: true,
            genres: all.join(", "),
            length: "2h 3m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "no year or genres on a movie card");
    assert_eq!(got.state, "2h 3m", "state is runtime only");
    for line in [&got.details, &got.state, &got.name, &got.large_text] {
        assert!(
            !line.contains("2019") && !all.iter().any(|g| line.contains(g)),
            "no year or genre leaked into {line:?}"
        );
    }
}

#[test]
fn series_card_keeps_code_and_drops_title_over_budget() {
    const TV_RAW: &str = "Show.S01E02.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let long_title = "e".repeat(200);
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: long_title,
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "header is the series title");
    assert_eq!(got.details, "", "details stays empty");
    assert_eq!(
        got.state, "S01E02",
        "the title drops whole before the code: {:?}",
        got.state
    );
    assert!(
        !got.state.contains('\u{2026}'),
        "a dropped title leaves no ellipsis: {:?}",
        got.state
    );
}

#[test]
fn paused_marks_last_populated_line_without_timestamps() {
    let paused = Action {
        paused: true,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        "Dune.Part.Two.2024.1080p.mkv - PotPlayer",
        Some(&paused),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            length: "2h 46m".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty");
    assert_eq!(
        got.state, "Sci-Fi \u{b7} 2h 46m \u{b7} Paused",
        "marker on the metadata state"
    );
    let got = build_activity_resolved(
        "Dune.Part.Two.2024.1080p.mkv - PotPlayer",
        Some(&paused),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            genres: "Sci-Fi".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "movie details stay empty when paused");
    assert_eq!(
        got.state,
        format!("Sci-Fi{PAUSED_MARKER}"),
        "with no runtime the genres alone carry the marker"
    );
    let got = build_activity_resolved(
        "Show.S01E02.Confrontation.1080p.mkv - PotPlayer",
        Some(&paused),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "line 1 stays empty");
    assert_eq!(
        got.state, "S01E02 \u{b7} Confrontation \u{b7} Paused",
        "marker on the episode line"
    );
    for raw in [
        "Dune.Part.Two.2024.1080p.mkv - PotPlayer",
        "Show.S01E02.Confrontation.1080p.mkv - PotPlayer",
    ] {
        let got = build_activity_resolved(raw, Some(&paused), &Resolved::default());
        assert!(
            !got.has_start && got.start == 0 && got.end == 0,
            "paused {raw:?} must carry no timestamps: {got:?}"
        );
    }
}

#[test]
fn unknown_card_is_title_and_code_only() {
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        "Show.S04E07.Some.Episode.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            unknown: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.name, "Show", "header is the cleaned title");
    assert_eq!(got.details, "", "no details on an unresolved card");
    assert_eq!(got.state, "S4 E7", "the parsed code, nothing else");
    assert!(
        !got.state.contains("Some Episode"),
        "no prose on an unresolved card: {:?}",
        got.state
    );
    assert_eq!(got.large_image, "", "no art");
    assert_eq!(got.large_text, "", "no prose in the tooltip");
    assert!(
        !got.has_start && got.start == 0 && got.end == 0,
        "no timestamps: {:?}",
        (got.has_start, got.start, got.end)
    );
    let got = build_activity_resolved(
        "Some.Random.Video.1080p.mkv - PotPlayer",
        Some(&run_act),
        &Resolved {
            unknown: true,
            ..Resolved::default()
        },
    );
    assert_eq!(got.details, "", "no details");
    assert_eq!(got.state, "", "no code, no state");
    assert!(
        !got.has_start && got.start == 0 && got.end == 0,
        "no timestamps: {:?}",
        (got.has_start, got.start, got.end)
    );
    assert!(!got.name.is_empty(), "the cleaned title survives");
}

#[test]
fn wire_hover_slot_carries_every_synopsis_shape() {
    const MOVIE_RAW: &str = "Dune.Part.Two.2024.1080p.mkv - PotPlayer";
    const TV_RAW: &str = "Show.S01E02.Confrontation.1080p.mkv - PotPlayer";
    let run_act = Action {
        running: true,
        has_start: true,
        start: 12345,
        ct: 1000,
        ..Action::default()
    };
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            synopsis: "Paul unites the Fremen".to_string(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "work prose rides the wire tooltip"
    );
    let got = build_activity_resolved(
        MOVIE_RAW,
        Some(&run_act),
        &Resolved {
            series: "Dune: Part Two".to_string(),
            year: 2024,
            is_movie: true,
            synopsis: "Paul unites the Fremen".to_string(),
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "Paul unites the Fremen",
        "unmarked prose rides too: {:?}",
        got.large_text
    );
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            episode_name: "Confrontation".to_string(),
            synopsis: "A very short pin.".to_string(),
            season: 1,
            number: 2,
            ..Resolved::default()
        },
    );
    assert_eq!(
        got.large_text, "A very short pin.",
        "episode prose rides: {:?}",
        got.large_text
    );
    let long = format!("{}tail", "word ".repeat(40));
    let got = build_activity_resolved(
        TV_RAW,
        Some(&run_act),
        &Resolved {
            series: "Show".to_string(),
            synopsis: long.clone(),
            synopsis_is_work: true,
            ..Resolved::default()
        },
    );
    assert!(
        got.large_text.starts_with("word word"),
        "a long work note rides the wire tooltip: {:?}",
        got.large_text
    );
    assert!(
        got.large_text.ends_with('…'),
        "a note over the tooltip budget is cut: {:?}",
        got.large_text
    );
    let n = java_units(&got.large_text);
    assert!(
        n <= 128,
        "tooltip length {n} exceeds 128: {:?}",
        got.large_text
    );
}

#[test]
fn season_pack_card_body_is_season_label_once() {
    const RAW: &str = "Show.S01.COMPLETE.1080p.mkv";
    const ART: &str = "https://example.com/poster.jpg";
    let r = Resolved {
        series: "Show".to_string(),
        episode_name: "Season 1".to_string(),
        season: 1,
        number: 0,
        synopsis: "A season synopsis".to_string(),
        artwork: ART.to_string(),
        ..Resolved::default()
    };

    let act = build_activity_resolved(RAW, None, &r);
    assert_eq!(act.name, "Show", "header is the show title");
    assert_eq!(
        act.details, "",
        "details blank: the header carries the title"
    );
    assert_eq!(act.state, "Season 1", "state carries the season label");
    assert_eq!(act.large_image, ART, "poster");
    assert_eq!(
        format!("{}{}", act.details, act.state)
            .matches("Season 1")
            .count(),
        1,
        "the season label must render once"
    );

    let (details, state) = CardSpec::default().render(RAW, None, &r);
    assert_eq!(details, "");
    assert_eq!(state, "Season 1");
}
