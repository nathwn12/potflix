use crate::context::{context_from_path, resolve_query};
use crate::parse::parse_raw;
use crate::types::{Kind, Query};

fn q(kind: Kind, title: &str, year: i32, season: i64, episode: i32, absolute: bool) -> Query {
    Query {
        kind,
        title: title.to_string(),
        year,
        season,
        episode,
        absolute,
        playback_minutes: 0,
    }
}

#[test]
fn golden_detection_table() {
    let cases: &[(&str, &str, Query)] = &[
        (
            "native-cjk",
            "你好，李焕英.mkv",
            q(Kind::MOVIE, "你好，李焕英", 0, 0, 0, false),
        ),
        (
            "native-cjk-group",
            "[Group] 你好，李焕英.mkv",
            q(Kind::MOVIE, "你好，李焕英", 0, 0, 0, false),
        ),
        (
            "native-cjk-year",
            "你好，李焕英.2021.1080p.mkv",
            q(Kind::MOVIE, "你好，李焕英", 2021, 0, 0, false),
        ),
        (
            "native-japanese",
            "葬送のフリーレン.mkv",
            q(Kind::MOVIE, "葬送のフリーレン", 0, 0, 0, false),
        ),
        (
            "has-letter-floor-digits",
            "01.mkv",
            q(Kind::UNKNOWN, "01", 0, 0, 0, false),
        ),
        (
            "sequel-space",
            "Madagascar 3 Europes Most Wanted 2012.mkv",
            q(
                Kind::MOVIE,
                "Madagascar 3 Europes Most Wanted",
                2012,
                0,
                0,
                false,
            ),
        ),
        (
            "e-title-guard-5",
            "Episode 5 2019.mkv",
            q(Kind::SERIES, "E5", 0, 0, 5, true),
        ),
        (
            "e-title-guard-12",
            "Episode 12 2019.mkv",
            q(Kind::SERIES, "E12", 0, 0, 12, true),
        ),
        (
            "episode-token-guard-embedded",
            "Show Episode 3 2020.mkv",
            q(Kind::SERIES, "Show", 0, 0, 3, true),
        ),
        (
            "episode-token-guard-japanese",
            "Frieren Episode 1 2023.mkv",
            q(Kind::SERIES, "Frieren", 0, 0, 1, true),
        ),
        (
            "dot-delimited-not-spaced-sequel",
            "Harbor.Run.2.Styx.2018.mkv",
            q(Kind::SERIES, "Harbor Run", 0, 0, 2, true),
        ),
        (
            "dash-connector-not-spaced-sequel",
            "[SubsPlease] Frieren - 01 (1080p).mkv",
            q(Kind::SERIES, "Frieren", 0, 0, 1, true),
        ),
        (
            "season-pack-short",
            "Show.S01.COMPLETE.1080p.mkv",
            q(Kind::SERIES, "Show", 0, 1, 0, false),
        ),
        (
            "season-pack-word",
            "Show.Season.1.COMPLETE.1080p.mkv",
            q(Kind::SERIES, "Show", 0, 1, 0, false),
        ),
        (
            "season-pack-suffix",
            "Show.S01.COMPLETE.1080p - PotPlayer",
            q(Kind::SERIES, "Show", 0, 1, 0, false),
        ),
        (
            "has-episode-not-pack",
            "Show.S01E02.1080p.mkv",
            q(Kind::SERIES, "Show", 0, 1, 2, false),
        ),
        (
            "leading-season-not-pack",
            "Season 03 - Stop-Motion Lego Intro.mkv",
            q(Kind::MOVIE, "Stop-Motion Lego Intro", 0, 0, 0, false),
        ),
        (
            "seasonal-dash-episode",
            "[Group] Show S02 - 01 (1080p).mkv",
            q(Kind::SERIES, "Show", 0, 2, 1, false),
        ),
        (
            "seasonal-four-digit-episode",
            "Show.S02E1000.1080p.mkv",
            q(Kind::SERIES, "Show", 0, 2, 1000, false),
        ),
        (
            "native-movie-marker",
            "[Group] 葬送のフリーレン Movie 01 - Broly.mkv",
            q(Kind::MOVIE, "葬送のフリーレン: Broly", 0, 0, 0, false),
        ),
    ];
    for (name, raw, want) in cases {
        let got = parse_raw(raw);
        assert_eq!(&got, want, "ParseRaw({raw:?}) [{name}]");
    }
}

#[test]
fn golden_context_table() {
    let cases: &[(&str, &str, &str, &str, i64, Query)] = &[
        (
            "native-show-folder",
            "01.mkv",
            r"M:\2SERIES\你好，李焕英\01.mkv",
            "你好，李焕英",
            0,
            q(Kind::SERIES, "你好，李焕英", 0, 0, 1, true),
        ),
        (
            "native-show-folder-season",
            "05.mkv",
            r"M:\动画\葬送のフリーレン\S02\05.mkv",
            "葬送のフリーレン",
            2,
            q(Kind::SERIES, "葬送のフリーレン", 0, 2, 5, false),
        ),
        (
            "folder-spaced-year-kept",
            "01.mkv",
            r"M:\2SERIES\Show 2021\01.mkv",
            "Show 2021",
            0,
            q(Kind::SERIES, "Show 2021", 0, 0, 1, true),
        ),
        (
            "folder-title-number-year-kept",
            "01.mkv",
            r"M:\2SERIES\Blade Runner 2049\01.mkv",
            "Blade Runner 2049",
            0,
            q(Kind::SERIES, "Blade Runner 2049", 0, 0, 1, true),
        ),
        (
            "folder-paren-release-year-stripped",
            "01.mkv",
            r"M:\2SERIES\Blade Runner 2049 (2017)\01.mkv",
            "Blade Runner 2049",
            0,
            q(Kind::SERIES, "Blade Runner 2049", 0, 0, 1, true),
        ),
        (
            "folder-spaced-year-dot-quality-kept",
            "01.mkv",
            r"M:\2SERIES\Show 2021.1080p\01.mkv",
            "Show 2021",
            0,
            q(Kind::SERIES, "Show 2021", 0, 0, 1, true),
        ),
        (
            "folder-spaced-year-720p-kept",
            "01.mkv",
            r"M:\2SERIES\Show 2021.720p\01.mkv",
            "Show 2021",
            0,
            q(Kind::SERIES, "Show 2021", 0, 0, 1, true),
        ),
        (
            "folder-spaced-year-space-quality-kept",
            "01.mkv",
            r"M:\2SERIES\Show 2021 1080p\01.mkv",
            "Show 2021",
            0,
            q(Kind::SERIES, "Show 2021", 0, 0, 1, true),
        ),
        (
            "folder-spaced-year-bluray-kept",
            "01.mkv",
            r"M:\2SERIES\Show 2021.BluRay\01.mkv",
            "Show 2021",
            0,
            q(Kind::SERIES, "Show 2021", 0, 0, 1, true),
        ),
        (
            "folder-title-number-space-quality-kept",
            "01.mkv",
            r"M:\2SERIES\Blade Runner 2049 1080p\01.mkv",
            "Blade Runner 2049",
            0,
            q(Kind::SERIES, "Blade Runner 2049", 0, 0, 1, true),
        ),
        (
            "folder-dot-release-year-stripped",
            "01.mkv",
            r"M:\2SERIES\Blade Runner 2049.2017.1080p\01.mkv",
            "Blade Runner 2049",
            0,
            q(Kind::SERIES, "Blade Runner 2049", 0, 0, 1, true),
        ),
        (
            "folder-season-complete-stripped",
            "01.mkv",
            r"M:\2SERIES\葬送のフリーレン S01 COMPLETE\01.mkv",
            "葬送のフリーレン",
            1,
            q(Kind::SERIES, "葬送のフリーレン", 0, 1, 1, false),
        ),
        (
            "folder-paren-year-stripped",
            "01.mkv",
            r"M:\2SERIES\你好，李焕英.2021.1080p\01.mkv",
            "你好，李焕英",
            0,
            q(Kind::SERIES, "你好，李焕英", 0, 0, 1, true),
        ),
        (
            "latin-show-folder",
            "01.mkv",
            r"M:\2SERIES\Show\Season 1\01.mkv",
            "Show",
            1,
            q(Kind::SERIES, "Show", 0, 1, 1, false),
        ),
        (
            "drive-root-caseless-show",
            "01.mkv",
            r"M:\葬送のフリーレン\01.mkv",
            "葬送のフリーレン",
            0,
            q(Kind::SERIES, "葬送のフリーレン", 0, 0, 1, true),
        ),
    ];
    for (name, raw, path, show, season, want) in cases {
        let got_ctx = context_from_path(path);
        assert_eq!(
            got_ctx,
            (show.to_string(), *season),
            "ContextFromPath({path:?}) [{name}]"
        );
        let got = resolve_query(raw, path);
        assert_eq!(&got, want, "ResolveQuery({raw:?},{path:?}) [{name}]");
    }
}
