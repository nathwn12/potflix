use std::time::Duration;

use metadata_core::types::{Kind, Query};
use metadata_http::cancel::Cancel;

use crate::justwatch::JustWatchSource;
use crate::resolver::Source;
use crate::testsupport::{FakeServer, Request, Response, http_client};

const JW_SEARCH: &str = r#"{"data":{"popularTitles":{"edges":[{"node":{"id":"tm421284","objectType":"MOVIE","content":{"title":"Re:ZERO -Starting Life in Another World- Memory Snow","posterUrl":"/poster/227979362/{profile}/re-zero-starting-life-in-another-world-memory-snow.{format}","shortDescription":"Subaru finally gets to take a breather on this snowy day.","originalReleaseYear":2018,"runtime":61,"genres":[{"shortName":"ani"}]}}},{"node":{"id":"tm999","objectType":"MOVIE","content":{"title":"Completely Unrelated Film","posterUrl":"","shortDescription":"Nothing to do with the query.","originalReleaseYear":2020,"runtime":90,"genres":[]}}}]}}}"#;

fn movie_query(title: &str, year: i32) -> Query {
    Query {
        kind: Kind::MOVIE,
        title: title.to_string(),
        year,
        ..Query::default()
    }
}

#[test]
fn playback_selects_the_right_namesake_and_separates_cached_posters() {
    let server = FakeServer::start(|_: &Request| {
        Response::json(
            r#"{"data":{"popularTitles":{"edges":[
        {"node":{"id":"series","objectType":"SHOW","content":{"title":"Obsession","originalReleaseYear":2026,"runtime":109}}},
        {"node":{"id":"short","objectType":"MOVIE","content":{"title":"Obsession","originalReleaseYear":2026,"runtime":35}}},
        {"node":{"id":"other","objectType":"MOVIE","content":{"title":"Obsession","originalReleaseYear":2019,"runtime":109}}},
        {"node":{"id":"feature","objectType":"MOVIE","content":{"title":"Obsession","originalReleaseYear":2026,"runtime":108,"posterUrl":"/poster/42/{profile}/feature.{format}"}}}
    ]}}}"#,
        )
    });
    let source = JustWatchSource::new(server.url(), http_client());
    let mut q = movie_query("Obsession", 2026);
    let resolve = |q: &Query| source.find(&Cancel::background(), q).unwrap().unwrap();
    assert_eq!(resolve(&q).source_id, "short");
    q.playback_minutes = 35;
    let short = crate::cache::cache_key(&q);
    assert_eq!(resolve(&q).source_id, "short");
    q.playback_minutes = 109;
    assert_ne!(short, crate::cache::cache_key(&q));
    let feature = resolve(&q);
    assert_eq!(feature.source_id, "feature");
    assert!(feature.artwork.ends_with("/feature.jpg"));
}

#[test]
fn justwatch_finds_movie_by_validated_title() {
    let server = FakeServer::start(|req: &Request| {
        assert_eq!(req.path, "/graphql");
        assert_eq!(req.method, "POST");
        Response::json(JW_SEARCH)
    });
    let source = JustWatchSource::new(server.url(), http_client());
    let media = source
        .find(
            &Cancel::background(),
            &movie_query("Re:ZERO Memory Snow", 2018),
        )
        .expect("Find")
        .expect("expected media, got nil");
    assert_eq!(
        media.title,
        "Re:ZERO -Starting Life in Another World- Memory Snow"
    );
    assert_eq!(media.year, 2018);
    assert_eq!(media.kind, Kind::MOVIE);
    assert_eq!(media.source, "justwatch");
    assert_eq!(media.source_id, "tm421284");
    assert_eq!(media.length, "61 min");
    assert_eq!(
        media.genres, "Animation",
        "genres ride find() too: {:?}",
        media.genres
    );
    assert!(
        !media.synopsis.is_empty(),
        "synopsis must survive the cap/strip helpers"
    );
    assert_eq!(
        media.artwork,
        "https://images.justwatch.com/poster/227979362/s718/re-zero-starting-life-in-another-world-memory-snow.jpg",
        "artwork = {:?}",
        media.artwork
    );
}

#[test]
fn justwatch_low_confidence_is_miss() {
    let server = FakeServer::start(|_: &Request| Response::json(JW_SEARCH));
    let source = JustWatchSource::new(server.url(), http_client());
    let got = source
        .find(&Cancel::background(), &movie_query("Xyzzy Qqq", 0))
        .expect("Find");
    assert!(got.is_none(), "got = {got:?}");
}

#[test]
fn justwatch_find_all_returns_every_row_in_popular_order() {
    let server = FakeServer::start(|req: &Request| {
        assert_eq!(req.path, "/graphql");
        Response::json(JW_SEARCH)
    });
    let source = JustWatchSource::new(server.url(), http_client());
    let rows = source
        .find_all(
            &Cancel::background(),
            &movie_query("Re:ZERO Memory Snow", 2018),
        )
        .expect("FindAll");
    assert_eq!(rows.len(), 2, "rows = {rows:?}");
    assert_eq!(rows[0].source_id, "tm421284");
    assert_eq!(
        rows[0].artwork,
        "https://images.justwatch.com/poster/227979362/s718/re-zero-starting-life-in-another-world-memory-snow.jpg",
        "a search row carries its own poster so it is never a blank box"
    );
    assert_eq!(
        rows[0].genres, "Animation",
        "genres ride the row for the card"
    );
    assert_eq!(rows[1].source_id, "tm999");
    assert!(
        rows[1].artwork.is_empty(),
        "a row with no poster stays empty instead of borrowing one"
    );
}

#[test]
fn justwatch_find_all_drops_show_rows_for_a_movie_query() {
    let mixed = r#"{"data":{"popularTitles":{"edges":[
        {"node":{"id":"ts1","objectType":"SHOW","content":{"title":"A Show","originalReleaseYear":2016}}},
        {"node":{"id":"tm1","objectType":"MOVIE","content":{"title":"A Movie","originalReleaseYear":2016}}},
        {"node":{"id":"tm2","objectType":"EPISODE","content":{"title":"An Episode","originalReleaseYear":2016}}}
    ]}}}"#;
    let server = FakeServer::start(|_: &Request| Response::json(mixed));
    let source = JustWatchSource::new(server.url(), http_client());
    let rows = source
        .find_all(&Cancel::background(), &movie_query("A Movie", 2016))
        .expect("FindAll");
    assert_eq!(rows.len(), 1, "only the movie row survives: {rows:?}");
    assert_eq!(rows[0].source_id, "tm1");
    assert_eq!(rows[0].kind, Kind::MOVIE);
}

#[test]
fn justwatch_genre_codes_map_to_names_and_unknown_passes_through() {
    let body = r#"{"data":{"popularTitles":{"edges":[{"node":{"id":"tm1674759","objectType":"MOVIE","content":{"title":"Obsession","originalReleaseYear":2026,"genres":[{"shortName":"hrr"},{"shortName":"trl"},{"shortName":"fnt"},{"shortName":"hrr"},{"shortName":"zzz"},{"shortName":"  "}]}}}]}}}"#;
    let server = FakeServer::start(|_: &Request| Response::json(body));
    let source = JustWatchSource::new(server.url(), http_client());
    let rows = source
        .find_all(&Cancel::background(), &movie_query("Obsession", 2026))
        .expect("FindAll");
    assert_eq!(rows.len(), 1, "rows = {rows:?}");
    assert_eq!(
        rows[0].genres, "Horror, Thriller, Fantasy, zzz",
        "known codes become names, duplicates/blank drop, unknown passes through"
    );
}

#[test]
fn justwatch_series_gates_before_wire() {
    let server = FakeServer::start(|_: &Request| Response::json(JW_SEARCH));
    let source = JustWatchSource::new(server.url(), http_client());
    let q = Query {
        kind: Kind::SERIES,
        title: "Re:ZERO".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let got = source.find(&Cancel::background(), &q).expect("Find");
    assert!(got.is_none(), "got = {got:?}");
}

#[test]
#[ignore = "live network; run with --ignored"]
fn justwatch_live_rezero_round_trip() {
    let source = JustWatchSource::new("", http_client());
    let cancel = Cancel::with_deadline(Duration::from_secs(25));
    let q = Query {
        kind: Kind::UNKNOWN,
        title: "re zero".to_string(),
        ..Query::default()
    };
    let media = source
        .find(&cancel, &q)
        .expect("live Find")
        .expect("the live endpoint must answer re zero");
    assert_eq!(media.source_id, "ts41257", "media = {media:?}");
    assert_eq!(media.year, 2016, "media = {media:?}");
    assert!(
        !media.synopsis.is_empty(),
        "the live synopsis must be non-empty"
    );
    assert!(
        media
            .artwork
            .starts_with("https://images.justwatch.com/poster/"),
        "artwork = {:?}",
        media.artwork
    );
}
