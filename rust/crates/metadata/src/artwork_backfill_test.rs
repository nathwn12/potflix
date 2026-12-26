use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use metadata_core::types::{Episode, Kind, Media, Query};
use metadata_http::cancel::Cancel;

use crate::cache::{cache_key, cache_load_entry};
use crate::testsupport::{FakeSource, TempDir, resolver_with};

const WINNER_TITLE: &str = "Dragon Ball Super: Beerus";
const WINNER_YEAR: i32 = 2017;
const STABLE_COVER: &str =
    "https://s4.anilist.co/file/anilistcdn/media/anime/cover/large/bx206814-AbCdEfGh.jpg";
const SECOND_COVER: &str = "https://images.metahub.space/poster/large/tt1234567/img";

fn signed_artwork() -> String {
    let mut url = String::from(
        "https://f000.backblazeb2.com/file/kitsu-prod/50497.jpg?Expires=900&X-Amz-Signature=",
    );
    while url.len() < 396 {
        url.push('a');
    }
    assert_eq!(
        url.len(),
        396,
        "backfill fixture must mirror the 396-char live URL"
    );
    url
}

fn beerus_query() -> Query {
    Query {
        kind: Kind::SERIES,
        title: WINNER_TITLE.to_string(),
        year: WINNER_YEAR,
        episode: 1,
        ..Query::default()
    }
}

fn winner_media(source: &str, title: &str, year: i32, artwork: String, kind: Kind) -> Media {
    let episodes = if kind == Kind::MOVIE {
        Vec::new()
    } else {
        vec![Episode {
            number: 1,
            title: "Episode 1".to_string(),
            synopsis: "Beerus awakens.".to_string(),
            ..Episode::default()
        }]
    };
    Media {
        source: source.to_string(),
        source_id: "50497".to_string(),
        kind,
        title: title.to_string(),
        year,
        artwork,
        synopsis: "Beerus awakens.".to_string(),
        episodes,
        fetched_at: crate::timefmt::now_rfc3339(),
        ..Media::default()
    }
}

fn series_winner(artwork: String) -> FakeSource {
    FakeSource::with_media(
        "tvmaze",
        winner_media("tvmaze", WINNER_TITLE, WINNER_YEAR, artwork, Kind::SERIES),
    )
}

fn anime_winner(artwork: String) -> FakeSource {
    FakeSource::with_media(
        "anilist",
        winner_media("anilist", WINNER_TITLE, WINNER_YEAR, artwork, Kind::SERIES),
    )
}

fn movie_winner(artwork: String) -> FakeSource {
    FakeSource::with_media(
        "cinemeta",
        winner_media("cinemeta", WINNER_TITLE, WINNER_YEAR, artwork, Kind::MOVIE),
    )
}

fn hit(source: &str, title: &str, artwork: &str, year: i32) -> FakeSource {
    FakeSource::with_media(
        source,
        Media {
            source: source.to_string(),
            source_id: "206814".to_string(),
            kind: Kind::SERIES,
            title: title.to_string(),
            year,
            artwork: artwork.to_string(),
            ..Media::default()
        },
    )
}

fn run(
    dir: &TempDir,
    winner: FakeSource,
    extras: Vec<FakeSource>,
) -> (
    Query,
    crate::Resolution,
    Vec<Arc<std::sync::atomic::AtomicI32>>,
) {
    let counters: Vec<_> = extras.iter().map(FakeSource::counter).collect();
    let mut sources = vec![winner.shared()];
    sources.extend(extras.into_iter().map(FakeSource::shared));
    let resolver = resolver_with(&dir.path(), sources);
    let q = beerus_query();
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    (q, res, counters)
}

#[test]
fn backfill_replaces_signed_artwork_with_the_ranked_cover() {
    let dir = TempDir::new();
    let (q, res, calls) = run(
        &dir,
        series_winner(signed_artwork()),
        vec![
            hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR),
            hit("anilist", WINNER_TITLE, STABLE_COVER, WINNER_YEAR),
        ],
    );
    assert!(res.found, "lookup = {res:?}, want found");
    assert_eq!(
        res.artwork, SECOND_COVER,
        "TV rank: Cinemeta before AniList"
    );
    assert_eq!(calls[0].load(Ordering::SeqCst), 1, "one Cinemeta backfill");
    assert_eq!(
        calls[1].load(Ordering::SeqCst),
        0,
        "AniList is not in TV rank"
    );
    let entry = cache_load_entry(&dir.path(), &cache_key(&q)).expect("cache entry");
    assert_eq!(
        entry.media.expect("cached media").artwork,
        SECOND_COVER,
        "persisted artwork is the adopted cover"
    );
}

#[test]
fn bad_fallback_answers_leave_artwork_untouched() {
    let cases = [
        ("miss", FakeSource::new("cinemeta")),
        (
            "wrong title",
            hit("cinemeta", "Dragon Ball Super", SECOND_COVER, WINNER_YEAR),
        ),
        (
            "wrong year",
            hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR + 1),
        ),
        (
            "absent cover",
            hit("cinemeta", WINNER_TITLE, "", WINNER_YEAR),
        ),
        (
            "dead scheme",
            hit("cinemeta", WINNER_TITLE, "https://", WINNER_YEAR),
        ),
        (
            "oversized URL",
            hit(
                "cinemeta",
                WINNER_TITLE,
                &format!("https://example.com/{}", "x".repeat(301)),
                WINNER_YEAR,
            ),
        ),
        (
            "signed URL",
            hit(
                "cinemeta",
                WINNER_TITLE,
                "https://example.com/poster.jpg?Expires=123",
                WINNER_YEAR,
            ),
        ),
    ];
    for (name, fallback) in cases {
        let dir = TempDir::new();
        let signed = signed_artwork();
        let (_, res, calls) = run(&dir, series_winner(signed.clone()), vec![fallback]);
        assert!(res.found, "{name}: lookup found");
        assert_eq!(res.artwork, signed, "{name}: artwork untouched");
        assert_eq!(calls[0].load(Ordering::SeqCst), 1, "{name}: fallback ran");
    }
}

#[test]
fn backfill_usable_artwork_makes_no_fallback_call() {
    let dir = TempDir::new();
    let usable = "https://example.com/poster.jpg".to_string();
    let (_, res, calls) = run(
        &dir,
        series_winner(usable.clone()),
        vec![hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR)],
    );
    assert!(res.found, "lookup = {res:?}, want found");
    assert_eq!(res.artwork, usable, "artwork untouched");
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        0,
        "usable art needs no call"
    );
}

#[test]
fn provider_error_falls_through_to_the_next_provider() {
    let dir = TempDir::new();
    let (_, res, calls) = run(
        &dir,
        anime_winner(signed_artwork()),
        vec![
            FakeSource::with_error("tenrai", "transient"),
            hit("kitsu", WINNER_TITLE, STABLE_COVER, WINNER_YEAR),
            hit("tvmaze", WINNER_TITLE, SECOND_COVER, WINNER_YEAR),
        ],
    );
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, STABLE_COVER, "Kitsu cover after the error");
    assert_eq!(calls[0].load(Ordering::SeqCst), 1, "Tenrai error counted");
    assert_eq!(calls[1].load(Ordering::SeqCst), 1, "Kitsu adopted");
    assert_eq!(
        calls[2].load(Ordering::SeqCst),
        1,
        "TVmaze ran once in the chain, never in the backfill"
    );
}

#[test]
fn movie_rank_uses_anilist_after_cinemeta() {
    let dir = TempDir::new();
    let (_, res, calls) = run(
        &dir,
        movie_winner(signed_artwork()),
        vec![movie_hit("anilist", STABLE_COVER)],
    );
    assert!(res.found && res.is_movie, "lookup = {res:?}");
    assert_eq!(res.artwork, STABLE_COVER);
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        2,
        "one AniList chain call plus one backfill"
    );
}

#[test]
fn alias_title_match_lends_a_cover() {
    let dir = TempDir::new();
    let title = "Re:ZERO -Starting Life in Another World-";
    let q = Query {
        kind: Kind::SERIES,
        title: title.to_string(),
        episode: 1,
        ..Query::default()
    };
    let winner = FakeSource::with_media(
        "tvmaze",
        winner_media("tvmaze", title, 2016, signed_artwork(), Kind::SERIES),
    );
    let cinemeta = hit("cinemeta", "Re:ZERO", SECOND_COVER, 2016);
    let calls = cinemeta.counter();
    let resolver = resolver_with(&dir.path(), vec![winner.shared(), cinemeta.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, SECOND_COVER, "alias head matched");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn backfill_attempts_are_bounded() {
    let dir = TempDir::new();
    let (_, res, calls) = run(
        &dir,
        anime_winner(signed_artwork()),
        vec![
            FakeSource::new("tenrai"),
            FakeSource::new("kitsu"),
            FakeSource::new("tvmaze"),
            hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR),
        ],
    );
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, signed_artwork(), "no provider had a cover");
    for (i, calls) in calls.iter().enumerate() {
        let want = match i {
            0 | 1 => 1,
            2 => 2,
            _ => 0,
        };
        assert_eq!(
            calls.load(Ordering::SeqCst),
            want,
            "extra {i}: at most three ranked attempts"
        );
    }
}

#[test]
fn cancelled_backfill_makes_no_fallback_call() {
    let dir = TempDir::new();
    let fallback = hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR);
    let calls = fallback.counter();
    let resolver = resolver_with(
        &dir.path(),
        vec![series_winner(signed_artwork()).shared(), fallback.shared()],
    );
    let cancel = Cancel::background();
    cancel.cancel();
    let res = resolver
        .lookup_now_force(&cancel, &beerus_query(), true)
        .expect("LookupNowForce");
    assert!(res.found, "lookup = {res:?}");
    assert_ne!(res.artwork, SECOND_COVER, "cancelled art is not backfilled");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "no call under cancellation"
    );
}
fn resolver_with_art(
    dir: &TempDir,
    sources: Vec<Arc<dyn crate::resolver::Source>>,
    art_sources: Vec<Arc<dyn crate::resolver::Source>>,
) -> crate::Resolver {
    crate::Resolver::new(crate::resolver::Options {
        dir: dir.path(),
        timeout: Duration::from_secs(5),
        sources: Some(sources),
        art_sources: Some(art_sources),
        ..crate::resolver::Options::default()
    })
}

const ANN_COVER: &str = "https://cdn.animenewsnetwork.com/thumbnails/fit200x200/encyc/A13-15.jpg";
const EPISODATE_COVER: &str = "https://static.episodate.com/images/tv-show/full/65859.jpg";

#[test]
fn dormant_episodate_supplies_tv_art_before_cinemeta() {
    let dir = TempDir::new();
    let winner = series_winner(signed_artwork()).shared();
    let episodate = hit("episodate", WINNER_TITLE, EPISODATE_COVER, WINNER_YEAR);
    let cinemeta = hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR);
    let ep_calls = episodate.counter();
    let cm_calls = cinemeta.counter();
    let resolver = resolver_with_art(
        &dir,
        vec![Arc::clone(&winner)],
        vec![Arc::clone(&winner), episodate.shared(), cinemeta.shared()],
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &beerus_query())
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, EPISODATE_COVER, "EpisoDate before Cinemeta");
    assert_eq!(ep_calls.load(Ordering::SeqCst), 1);
    assert_eq!(cm_calls.load(Ordering::SeqCst), 0, "Cinemeta not reached");
}

#[test]
fn ann_art_rank_precedes_tvmaze() {
    let dir = TempDir::new();
    let winner = anime_winner(signed_artwork()).shared();
    let ann = hit("ann", WINNER_TITLE, ANN_COVER, WINNER_YEAR);
    let tvmaze = hit("tvmaze", WINNER_TITLE, SECOND_COVER, WINNER_YEAR);
    let ann_calls = ann.counter();
    let tv_calls = tvmaze.counter();
    let resolver = resolver_with_art(
        &dir,
        vec![Arc::clone(&winner)],
        vec![
            Arc::clone(&winner),
            FakeSource::new("tenrai").shared(),
            FakeSource::new("kitsu").shared(),
            ann.shared(),
            tvmaze.shared(),
        ],
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &beerus_query())
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, ANN_COVER, "ANN is the last-resort anime cover");
    assert_eq!(ann_calls.load(Ordering::SeqCst), 1);
    assert_eq!(tv_calls.load(Ordering::SeqCst), 0, "TVmaze not reached");
}

#[test]
fn art_attempts_stay_bounded_with_all_dormant_sources() {
    let dir = TempDir::new();
    let winner = anime_winner(signed_artwork()).shared();
    let tenrai = FakeSource::new("tenrai");
    let kitsu = FakeSource::new("kitsu");
    let ann = FakeSource::new("ann");
    let tvmaze = FakeSource::new("tvmaze");
    let cinemeta = hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR);
    let counters = [
        tenrai.counter(),
        kitsu.counter(),
        ann.counter(),
        tvmaze.counter(),
        cinemeta.counter(),
    ];
    let resolver = resolver_with_art(
        &dir,
        vec![Arc::clone(&winner)],
        vec![
            Arc::clone(&winner),
            tenrai.shared(),
            kitsu.shared(),
            ann.shared(),
            tvmaze.shared(),
            cinemeta.shared(),
        ],
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &beerus_query())
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, signed_artwork(), "no ranked art was usable");
    for (i, counter) in counters.iter().take(4).enumerate() {
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "ranked extra {i} ran once"
        );
    }
    assert_eq!(
        counters[4].load(Ordering::SeqCst),
        0,
        "unranked Cinemeta never ran"
    );
}

#[test]
fn cancelled_art_walk_skips_dormant_source() {
    let dir = TempDir::new();
    let winner = series_winner(signed_artwork()).shared();
    let episodate = hit("episodate", WINNER_TITLE, EPISODATE_COVER, WINNER_YEAR);
    let calls = episodate.counter();
    let resolver = resolver_with_art(
        &dir,
        vec![Arc::clone(&winner)],
        vec![Arc::clone(&winner), episodate.shared()],
    );
    let cancel = Cancel::background();
    cancel.cancel();
    let res = resolver
        .lookup_now_force(&cancel, &beerus_query(), true)
        .expect("LookupNowForce");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, signed_artwork(), "no art under cancellation");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no dormant call");
}
const DEAD_COVER: &str = "https://images.metahub.space/poster/large/tt39060004/img.jpg";
const JW_COVER: &str = "https://images.justwatch.com/poster/50497/s718/beerus.jpg";

fn movie_hit(source: &str, artwork: &str) -> FakeSource {
    let mut media = winner_media(
        source,
        WINNER_TITLE,
        WINNER_YEAR,
        artwork.into(),
        Kind::MOVIE,
    );
    media.synopsis.clear();
    FakeSource::with_media(source, media)
}

fn justwatch_movie_hit(artwork: &str) -> FakeSource {
    FakeSource::with_media(
        "justwatch",
        Media {
            source: "justwatch".to_string(),
            source_id: "tm50497".to_string(),
            kind: Kind::MOVIE,
            title: WINNER_TITLE.to_string(),
            year: WINNER_YEAR,
            artwork: artwork.to_string(),
            ..Media::default()
        },
    )
}

fn wait_for_cached_artwork(dir: &TempDir, q: &Query, want: &str) {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(entry) = cache_load_entry(&dir.path(), &cache_key(q))
            && let Some(media) = entry.media
            && media.artwork == want
        {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "cached artwork never became {want}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn dead_art_resolver(
    dir: &TempDir,
    fallback: FakeSource,
) -> (crate::Resolver, Arc<std::sync::atomic::AtomicI32>) {
    let calls = fallback.counter();
    let winner = movie_winner(DEAD_COVER.to_string()).shared();
    let resolver = resolver_with_art(
        dir,
        vec![Arc::clone(&winner)],
        vec![winner, fallback.shared()],
    );
    (resolver, calls)
}

#[test]
fn artwork_dead_replaces_dead_art_via_fallback_and_ignores_unknown_urls() {
    let dir = TempDir::new();
    let (resolver, calls) = dead_art_resolver(&dir, justwatch_movie_hit(JW_COVER));
    let q = beerus_query();
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(
        res.artwork, DEAD_COVER,
        "the dead poster serves until reported"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "usable art needs no fallback"
    );

    assert!(
        !resolver.artwork_dead("https://example.com/never-served.jpg"),
        "an unknown URL matches nothing"
    );
    assert!(!resolver.artwork_dead(""), "an empty URL matches nothing");
    assert_eq!(calls.load(Ordering::SeqCst), 0, "no fallback for a miss");

    assert!(
        resolver.artwork_dead(DEAD_COVER),
        "the served dead URL matches"
    );
    wait_for_cached_artwork(&dir, &q, JW_COVER);
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one fallback call");

    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow after backfill");
    assert_eq!(res.artwork, JW_COVER, "the replacement poster now serves");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the replacement is served from memory/cache, not refetched"
    );
    assert!(
        !resolver.artwork_dead(DEAD_COVER),
        "once replaced, the dead URL no longer matches"
    );
}

#[test]
fn artwork_dead_during_backfill_does_not_spawn_a_second_one() {
    let dir = TempDir::new();
    let mut fallback = justwatch_movie_hit(JW_COVER);
    fallback.delay = Duration::from_millis(600);
    let (resolver, calls) = dead_art_resolver(&dir, fallback);
    let q = beerus_query();
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert_eq!(res.artwork, DEAD_COVER);

    assert!(
        resolver.artwork_dead(DEAD_COVER),
        "first report spawns backfill"
    );
    assert!(
        resolver.artwork_dead(DEAD_COVER),
        "a repeat report while in flight still matches"
    );
    wait_for_cached_artwork(&dir, &q, JW_COVER);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the in-flight backfill was reused, not spawned twice"
    );
}

#[test]
fn movie_art_checks_shared_ids_and_runtime() {
    use crate::artwork::{movie_art_conflicts, runtime_conflicts};
    let mut winner = winner_media(
        "imdb",
        WINNER_TITLE,
        WINNER_YEAR,
        String::new(),
        Kind::MOVIE,
    );
    winner.source_id = "tt1234567".into();
    winner.length = "100 min".into();
    let mut hit = winner.clone();
    hit.source = "cinemeta".into();
    hit.source_id = "tt1234568".into();
    assert!(movie_art_conflicts(&winner, &hit));
    hit.source = "justwatch".into();
    hit.source_id = "tm50497".into();
    hit.length = "105 min".into();
    assert!(!movie_art_conflicts(&winner, &hit));
    hit.kind = Kind::SERIES;
    assert!(movie_art_conflicts(&winner, &hit));
    hit.kind = Kind::MOVIE;
    hit.length = "106 min".into();
    assert!(movie_art_conflicts(&winner, &hit));
    assert!(!runtime_conflicts(100, "120 min"));
    assert!(runtime_conflicts(100, "121 min"));
    assert!(!runtime_conflicts(100, ""));
    assert!(!runtime_conflicts(0, "100 min"));
}

#[test]
fn library_warm_hit_requires_a_matching_movie_duration() {
    let dir = TempDir::new();
    let (resolver, _) = dead_art_resolver(&dir, justwatch_movie_hit(JW_COVER));
    let mut q = Query {
        kind: Kind::MOVIE,
        episode: 0,
        ..beerus_query()
    };
    let mut media = winner_media(
        "cinemeta",
        WINNER_TITLE,
        WINNER_YEAR,
        JW_COVER.into(),
        Kind::MOVIE,
    );
    media.length = "109 min".into();
    crate::cache::cache_store(&dir.path(), &crate::cache::cache_key(&q), &media).unwrap();
    q.playback_minutes = 35;
    assert!(resolver.resolve_cached(&q).is_none());
    q.playback_minutes = 108;
    assert_eq!(resolver.resolve_cached(&q).unwrap().artwork, JW_COVER);
}

#[test]
fn dead_manual_movie_poster_repairs_without_changing_the_pin() {
    let dir = TempDir::new();
    let (resolver, calls) = dead_art_resolver(&dir, justwatch_movie_hit(JW_COVER));
    let media = winner_media(
        "cinemeta",
        WINNER_TITLE,
        WINNER_YEAR,
        DEAD_COVER.into(),
        Kind::MOVIE,
    );
    assert_eq!(resolver.pinned_poster(&media, DEAD_COVER, 109), DEAD_COVER);
    resolver.artwork_dead(DEAD_COVER);
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while resolver.pinned_poster(&media, DEAD_COVER, 109) != JW_COVER {
        assert!(std::time::Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(media.artwork, DEAD_COVER);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn picker_failure_before_playback_repairs_the_duration_specific_record() {
    let dir = TempDir::new();
    let (resolver, calls) = dead_art_resolver(&dir, justwatch_movie_hit(JW_COVER));
    let q = Query {
        kind: Kind::MOVIE,
        playback_minutes: 109,
        episode: 0,
        ..beerus_query()
    };
    assert!(!resolver.artwork_dead(DEAD_COVER));
    let cancel = Cancel::background();
    resolver.lookup_now(&cancel, &q).unwrap();
    assert!(resolver.resolve(&cancel, &q).unwrap().artwork.is_empty());
    wait_for_cached_artwork(&dir, &q, JW_COVER);
    assert_eq!(resolver.resolve(&cancel, &q).unwrap().artwork, JW_COVER);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn dead_poster_echo_falls_through_to_next_source() {
    let dir = TempDir::new();
    let resolver = resolver_with_art(
        &dir,
        vec![movie_winner(DEAD_COVER.into()).shared()],
        vec![
            justwatch_movie_hit(DEAD_COVER).shared(),
            movie_hit("wikipedia", JW_COVER).shared(),
        ],
    );
    let q = beerus_query();
    assert_eq!(
        resolver
            .lookup_now(&Cancel::background(), &q)
            .unwrap()
            .artwork,
        DEAD_COVER
    );
    assert!(resolver.artwork_dead(DEAD_COVER));
    wait_for_cached_artwork(&dir, &q, JW_COVER);
}

#[test]
fn search_registers_justwatch_once() {
    assert_eq!(
        crate::resolver::make_search_sources()
            .iter()
            .filter(|s| s.name() == "justwatch")
            .count(),
        1
    );
}

#[test]
fn serial_and_racing_movie_lookups_drop_runtime_conflicts() {
    for count in [1, 2] {
        let dir = TempDir::new();
        let sources = ["justwatch", "cinemeta"]
            .into_iter()
            .take(count)
            .map(|source| {
                let mut media = winner_media(
                    source,
                    WINNER_TITLE,
                    WINNER_YEAR,
                    JW_COVER.into(),
                    Kind::MOVIE,
                );
                media.length = "60 min".into();
                FakeSource::with_media(source, media).shared()
            })
            .collect();
        let resolver = resolver_with(&dir.path(), sources);
        let q = Query {
            kind: Kind::MOVIE,
            title: WINNER_TITLE.into(),
            year: WINNER_YEAR,
            playback_minutes: 120,
            ..Query::default()
        };
        assert!(
            !resolver
                .lookup_now(&Cancel::background(), &q)
                .unwrap()
                .found
        );
    }
}
