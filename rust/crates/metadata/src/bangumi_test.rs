use std::sync::{Arc, Mutex};
use std::time::Duration;

use metadata_core::types::{Kind, Query};
use metadata_http::cancel::Cancel;
use metadata_http::http::HttpClient;

use crate::bangumi::BangumiSource;
use crate::resolver::Source;
use crate::testsupport::{FakeServer, Request, Response, http_client};

const BGM_TV: &str = r#"{"results":2,"list":[{"id":102689,"url":"http://bgm.tv/subject/102689","type":6,"name":"Better Call Saul Season 1","name_cn":"风骚律师 第一季","summary":"2002年，Jimmy McGill从一个无名小律师转变为游走在法律边缘的Saul的故事。","eps":10,"eps_count":10,"platform":"TV","air_date":"2015-02-08","air_weekday":7,"images":{"large":"http://lain.bgm.tv/pic/cover/l/29/82/102689_T438e.jpg","common":"","medium":"","small":"","grid":""},"collection":{}},{"id":126800,"url":"http://bgm.tv/subject/126800","type":6,"name":"Better Call Saul Season 2","name_cn":"风骚律师 第二季","summary":"Saul的故事继续。","eps":10,"eps_count":10,"platform":"TV","air_date":"2016-02-15","air_weekday":1,"images":{"large":"http://lain.bgm.tv/pic/cover/l/xx/yy/126800_x.jpg","common":"","medium":"","small":"","grid":""},"collection":{}}]}"#;
const BGM_EMPTY: &str = r#"{"results":0,"list":[]}"#;
const BGM_FILM: &str = r#"{"total":1,"data":[{"id":160209,"type":2,"name":"君の名は。","name_cn":"你的名字。","platform":"剧场版","date":"2016-08-26","eps_count":null,"images":{"large":"https://lain.bgm.tv/pic/cover/l/20/15/160209_2UzU8.jpg"}}]}"#;
const BGM_V0_S2: &str = r#"{"id":126800,"type":6,"name":"Better Call Saul Season 2","name_cn":"风骚律师 第二季","platform":"TV","date":"2016-02-15","eps_count":10,"images":{"large":"https://lain.bgm.tv/pic/cover/l/xx/yy/126800_x.jpg"}}"#;
const BGM_DETAIL_S2: &str = r#"{"id":126800,"type":6,"url":"http://bgm.tv/subject/126800","name":"Better Call Saul Season 2","summary":"The lawyer story continues.","eps":[{"id":2,"sort":1,"type":0,"name":"Mijo","desc":"The first episode.","url":"http://bgm.tv/ep/2"},{"id":3,"sort":2,"type":0,"name":"Pow Pow"}],"eps_count":10,"air_date":"2016-02-15","images":{"large":"http://lain.bgm.tv/pic/cover/l/xx/yy/126800_x.jpg"}}"#;
const BGM_DETAIL: &str = r#"{"id":102689,"type":6,"url":"http://bgm.tv/subject/102689","name":"Better Call Saul Season 1","summary":"The lawyer story.","eps":[{"id":1}],"eps_count":10,"air_date":"2015-02-08","images":{"large":"http://lain.bgm.tv/pic/cover/l/29/82/102689_T438e.jpg"}}"#;

fn tv_query(title: &str, year: i32, season: i64, episode: i32) -> Query {
    Query {
        kind: Kind::SERIES,
        title: title.to_string(),
        year,
        season,
        episode,
        ..Query::default()
    }
}

/// The search round trip maps titles/year/cover/synopsis, prefers the
/// year-carrying season, and synthesizes numbered season-1 stubs from the
/// episode count.
#[test]
fn bangumi_finds_series_by_validated_title() {
    let server = FakeServer::start(|req: &Request| {
        if req.path.starts_with("/subject/") {
            return Response::json(BGM_DETAIL);
        }
        assert_eq!(req.path, "/v0/search/subjects");
        Response::json(BGM_TV)
    });
    let source = BangumiSource::new(server.url(), http_client());
    let media = source
        .find(
            &Cancel::background(),
            &tv_query("Better Call Saul", 2015, 1, 1),
        )
        .expect("Find")
        .expect("expected media, got nil");
    assert_eq!(media.title, "Better Call Saul Season 1");
    assert_eq!(media.year, 2015);
    assert_eq!(media.kind, Kind::SERIES);
    assert_eq!(media.source, "bangumi");
    assert_eq!(media.source_id, "102689");
    assert_eq!(
        media.artwork,
        "https://lain.bgm.tv/pic/cover/l/29/82/102689_T438e.jpg"
    );
    assert!(
        !media.synopsis.is_empty(),
        "synopsis must survive the cap/strip helpers"
    );
    assert_eq!(media.episodes.len(), 10, "one stub per counted episode");
    assert!(
        media
            .episodes
            .iter()
            .all(|ep| ep.season == 1 && ep.title.is_empty()),
        "stubs carry numbers only, never fabricated titles"
    );
}

/// A low-confidence best is a definitive miss, never a wrong show.
#[test]
fn bangumi_low_confidence_is_miss() {
    let server = FakeServer::start(|_: &Request| Response::json(BGM_TV));
    let source = BangumiSource::new(server.url(), http_client());
    let got = source
        .find(&Cancel::background(), &tv_query("Xyzzy Qqq", 0, 1, 1))
        .expect("Find");
    assert!(got.is_none(), "got = {got:?}");
}

/// An empty result list is a definitive miss.
#[test]
fn bangumi_empty_list_is_miss() {
    let server = FakeServer::start(|_: &Request| Response::json(BGM_EMPTY));
    let source = BangumiSource::new(server.url(), http_client());
    let got = source
        .find(
            &Cancel::background(),
            &tv_query("Better Call Saul", 0, 1, 1),
        )
        .expect("Find");
    assert!(got.is_none(), "got = {got:?}");
}

/// A season-2 entry carries its own subject id and episode table. A positive
/// query season reaches the episodes; it is never dropped to the subject type.
#[test]
fn bangumi_picks_the_season_two_entry_and_maps_its_numbering() {
    let server = FakeServer::start(|req: &Request| {
        if req.path == "/v0/search/subjects" {
            return Response::json(BGM_TV);
        }
        if req.path == "/subject/126800" {
            return Response::json(BGM_DETAIL_S2);
        }
        Response::error(404, "not found")
    });
    let source = BangumiSource::new(server.url(), http_client());
    let q = tv_query("Better Call Saul Season 2", 2016, 2, 1);
    let media = source
        .find(&Cancel::background(), &q)
        .expect("Find")
        .expect("season 2 must answer");
    assert_eq!(media.source_id, "126800", "media = {media:?}");
    assert_eq!(media.episodes.len(), 2, "media = {media:?}");
    assert!(
        media.episodes.iter().all(|ep| ep.season == 2),
        "eps = {:?}",
        media.episodes
    );
    assert_eq!(media.episodes[0].number, 1);
    assert_eq!(media.episodes[0].title, "Mijo");
}

/// The picker can hold id 126800 while `find` ranks id 102689. The id-aware
/// fetch wins: the latch gets the picked subject's table, not the title pick.
#[test]
fn bangumi_pin_with_a_mismatched_find_pick_uses_the_picked_id() {
    use crate::overrides::Scope;
    use crate::search::{Candidate, pin_from_candidate_with};

    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&paths);
    let server = FakeServer::start(move |req: &Request| {
        recorded.lock().unwrap().push(req.path.clone());
        match req.path.as_str() {
            "/v0/search/subjects" => Response::json(BGM_TV),
            "/subject/102689" => Response::json(BGM_DETAIL),
            "/subject/126800" => Response::json(BGM_DETAIL_S2),
            "/v0/subjects/126800" => Response::json(BGM_V0_S2),
            _ => Response::error(404, "not found"),
        }
    });
    let source = BangumiSource::new(server.url(), http_client());
    let cand = Candidate {
        kind: Kind::SERIES,
        title: "Better Call Saul".to_string(),
        year: 0,
        provider: "bangumi".to_string(),
        provider_id: "126800".to_string(),
        poster: "https://art/bcs.jpg".to_string(),
        synopsis: String::new(),
        genres: String::new(),
        length: String::new(),
        episode_count: 10,
    };
    let over = pin_from_candidate_with(
        &[Arc::new(source) as Arc<dyn crate::resolver::Source>],
        &Cancel::background(),
        &cand,
        Scope::Series,
        "k",
    )
    .expect("the picked id must resolve its own table");
    assert_eq!(over.provider_id, "126800");
    let media = over.media.expect("media snapshot");
    assert_eq!(media.source_id, "126800", "media = {media:?}");
    assert_eq!(media.episodes.len(), 2, "media = {media:?}");
    assert_eq!(media.episodes[0].number, 1);
    assert_eq!(media.episodes[0].title, "Mijo");
    assert_eq!(over.episodes.len(), 2, "the latch carries real pins");
    assert!(
        paths
            .lock()
            .unwrap()
            .iter()
            .any(|path| path == "/subject/126800"),
        "the picked id's detail was fetched: {:?}",
        paths.lock().unwrap()
    );
}
/// LIVE: the real Bangumi endpoint answers `better call saul` (2015) with
/// the season-1 record: cover, episode count and synopsis. Real network,
/// real input; a mock proves nothing here.
///
/// Named reading: Bangumi anime entries carry native-script names
/// (`Re:ゼロ...`), which a romaji query can never title-validate, so the
/// live anime leg is proven by the stub-shape fake above while the live
/// round trip runs where the names are English.
#[test]
#[ignore = "live network; run with --ignored"]
fn bangumi_live_bcs_round_trip() {
    let source = BangumiSource::new("", HttpClient::new(Duration::from_secs(30)));
    let cancel = Cancel::with_deadline(Duration::from_secs(60));
    let media = source
        .find(&cancel, &tv_query("better call saul", 2015, 1, 1))
        .expect("live Find")
        .expect("the live endpoint must answer better call saul");
    assert_eq!(
        media.title, "Better Call Saul Season 1",
        "media = {media:?}"
    );
    assert_eq!(media.year, 2015, "media = {media:?}");
    assert_eq!(media.source_id, "102689", "media = {media:?}");
    assert_eq!(media.episode_count, 10, "media = {media:?}");
    assert!(
        media.artwork.starts_with("https://"),
        "artwork = {:?}",
        media.artwork
    );
    assert_eq!(media.episodes.len(), 10, "media = {media:?}");
    let first = &media.episodes[0];
    assert_eq!(first.number, 1, "first = {first:?}");
    assert_eq!(first.title, "Uno", "first = {first:?}");
    assert!(
        !media.synopsis.is_empty(),
        "the live synopsis must be non-empty"
    );
}
/// The search leg fetches ONE page, keeps each row's own kind, and fills no
/// episode table: a picker row never fetches a subject detail or episode list.
#[test]
fn bangumi_find_all_uses_one_search_request() {
    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&paths);
    let server = FakeServer::start(move |req: &Request| {
        recorded.lock().unwrap().push(req.path.clone());
        Response::json(BGM_TV)
    });
    let source = BangumiSource::new(server.url(), http_client());
    let rows = source
        .find_all(
            &Cancel::background(),
            &tv_query("Better Call Saul", 0, 0, 0),
        )
        .expect("FindAll");
    assert_eq!(rows.len(), 2);
    assert!(rows.iter().all(|row| row.kind == Kind::SERIES));
    assert!(rows.iter().all(|row| row.episodes.is_empty()));
    assert_eq!(
        *paths.lock().unwrap(),
        vec!["/v0/search/subjects".to_string()],
        "one search request only"
    );
}

/// The v0 platform field decides the kind. Only a theatrical film is a movie;
/// other platforms and unknown values stay series.
#[test]
fn bangumi_platform_map_marks_only_theatrical_film_as_movie() {
    use crate::bangumi::{BangumiEntry, bangumi_kind};

    let film: BangumiEntry = serde_json::from_str(r#"{"platform":"剧场版"}"#).expect("fixture");
    assert_eq!(bangumi_kind(&film), Kind::MOVIE, "platform = 剧场版");
    for platform in ["TV", "OVA", "ONA", "WEB", "特别篇", "", "Unknown"] {
        let entry: BangumiEntry =
            serde_json::from_str(&format!(r#"{{"platform":"{platform}"}}"#)).expect("fixture");
        assert_eq!(bangumi_kind(&entry), Kind::SERIES, "platform = {platform}");
    }
}

/// The v0 search row for subject 160209 carries `platform: 剧场版`, so the
/// one-request search leg returns a MOVIE with no episode table.
#[test]
fn bangumi_find_all_marks_theatrical_film_as_movie() {
    let paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&paths);
    let server = FakeServer::start(move |req: &Request| {
        recorded.lock().unwrap().push(req.path.clone());
        Response::json(BGM_FILM)
    });
    let source = BangumiSource::new(server.url(), http_client());
    let q = Query {
        kind: Kind::MOVIE,
        title: "君の名は。".to_string(),
        ..Query::default()
    };
    let rows = source.find_all(&Cancel::background(), &q).expect("FindAll");
    assert_eq!(rows.len(), 1, "rows = {rows:?}");
    assert_eq!(rows[0].source_id, "160209");
    assert_eq!(rows[0].kind, Kind::MOVIE, "row = {:?}", rows[0]);
    assert_eq!(rows[0].year, 2016);
    assert!(rows[0].episodes.is_empty());
    assert_eq!(
        *paths.lock().unwrap(),
        vec!["/v0/search/subjects".to_string()]
    );
}

#[test]
#[ignore = "live network; run with --ignored"]
fn bangumi_live_your_name_is_a_movie() {
    let source = BangumiSource::new("", HttpClient::new(Duration::from_secs(30)));
    let cancel = Cancel::with_deadline(Duration::from_secs(60));
    let q = Query {
        kind: Kind::MOVIE,
        title: "君の名は。".to_string(),
        ..Query::default()
    };
    let rows = source.find_all(&cancel, &q).expect("live FindAll");
    let film = rows
        .iter()
        .find(|row| row.source_id == "160209")
        .expect("the live v0 search must list subject 160209");
    eprintln!(
        "bangumi_live_movie_id={} kind={:?}",
        film.source_id, film.kind
    );
    assert_eq!(film.kind, Kind::MOVIE, "film = {film:?}");
}
