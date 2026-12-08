use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};

use metadata_core::types::{Episode, Kind, Media, Query};
use metadata_http::cancel::Cancel;

use crate::cache::{
    CACHE_SCHEMA, CacheFile, NEGATIVE_TTL, cache_exists, cache_key, cache_live, cache_load,
    cache_load_entry, cache_record, cache_store, cache_store_negative, with_cache,
};
use crate::resolver::{NEGATIVE_BACKOFF, Options, Resolver, Source, match_episode};
use crate::testsupport::{
    FakeServer, FakeSource, Request, Response, TempDir, correct_media, mislabeled_media,
    resolver_with, series_media,
};
use crate::timefmt::{format_rfc3339, now_rfc3339};

fn show_query(season: i64, episode: i32) -> Query {
    Query {
        kind: Kind::SERIES,
        title: "Show".to_string(),
        season,
        episode,
        ..Query::default()
    }
}

/// `TestResolveNonBlockingThenMemory`: `resolve` returns at once on a miss even
/// while the fetch is stuck, then serves from memory once the fetch lands
/// without a second fetch.
#[test]
fn resolve_non_blocking_then_memory() {
    let block = crate::resolver::Done::new();
    let fake = FakeSource {
        block: Some(Arc::clone(&block)),
        media: Some(series_media()),
        ..FakeSource::new("fake")
    };
    let calls = fake.counter();
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![fake.shared()]);
    let q = show_query(1, 2);

    let res = resolver
        .resolve(&Cancel::background(), &q)
        .expect("Resolve");
    assert!(!res.found, "expected Found=false on cache miss");

    let waiter = resolver.clone();
    let waiter_q = q.clone();
    let handle = std::thread::spawn(move || waiter.lookup_now(&Cancel::background(), &waiter_q));
    std::thread::sleep(Duration::from_millis(100));
    block.close();
    let out = handle
        .join()
        .expect("LookupNow thread")
        .expect("LookupNow after fetch released");
    assert!(
        out.found && out.series == "Show" && out.episode == "Pilot",
        "LookupNow = {out:?}, want Show/Pilot found"
    );

    let res2 = resolver
        .resolve(&Cancel::background(), &q)
        .expect("Resolve after fetch");
    assert!(res2.found && res2.episode == "Pilot", "resolve = {res2:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "exactly one fetch (served from memory afterwards)"
    );
}

/// `TestResolveSingleFlight`: two concurrent Resolves on a miss fire exactly one
/// fetch.
#[test]
fn resolve_single_flight() {
    let fake = FakeSource {
        delay: Duration::from_millis(300),
        media: Some(series_media()),
        ..FakeSource::new("fake")
    };
    let calls = fake.counter();
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![fake.shared()]);
    let q = show_query(1, 2);

    let mut handles = Vec::new();
    for _ in 0..2 {
        let resolver = resolver.clone();
        let q = q.clone();
        handles.push(std::thread::spawn(move || {
            resolver
                .resolve(&Cancel::background(), &q)
                .expect("Resolve")
        }));
    }
    for handle in handles {
        handle.join().expect("Resolve thread");
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match calls.load(Ordering::SeqCst) {
            1 => break,
            n if n > 1 => panic!("HTTP calls = {n}, want 1"),
            _ => {}
        }
        assert!(Instant::now() < deadline, "background fetch never ran");
        std::thread::sleep(Duration::from_millis(20));
    }

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let res = resolver
            .resolve(&Cancel::background(), &q)
            .expect("Resolve after fetch");
        if res.found {
            assert_eq!(res.episode, "Pilot");
            break;
        }
        assert!(
            Instant::now() < deadline,
            "Resolve never served from memory"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "exactly one fetch");
}

/// `TestMatchEpisodeNeverPositional`: Numbers 51..66 must never answer Number 1
/// via a positional index; Number 51 itself must still match.
#[test]
fn match_episode_never_positional() {
    let eps = mislabeled_media().episodes;
    assert!(
        match_episode(
            &eps,
            &Query {
                kind: Kind::SERIES,
                title: "Re Zero".to_string(),
                episode: 1,
                absolute: true,
                ..Query::default()
            }
        )
        .is_none(),
        "matchEpisode(51..66, ep1) matched: positional short-circuit present"
    );
    let matched = match_episode(
        &eps,
        &Query {
            kind: Kind::SERIES,
            title: "Re Zero".to_string(),
            episode: 51,
            absolute: true,
            ..Query::default()
        },
    )
    .expect("ep51 must match");
    assert_eq!(matched.title, "Theatrical Malice");
}

/// Season-aware absolute matching: a table carrying earlier seasons that
/// numbers the wanted season continuously (S2E1 == 26) or flattens it into
/// season 0 answers by TOTAL number; a table that cannot establish that total
/// (a single-season absolute list, or the wrong season's table) stays a miss
/// and never fabricates a match.
#[test]
fn match_episode_season_aware_absolute() {
    let eps = vec![
        Episode {
            season: 1,
            number: 1,
            title: "S1E1".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 1,
            number: 2,
            title: "S1E2".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 0,
            number: 3,
            title: "S2E1".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 0,
            number: 4,
            title: "S2E2".to_string(),
            ..Episode::default()
        },
    ];
    let q = Query {
        kind: Kind::SERIES,
        title: "Show".to_string(),
        season: 2,
        episode: 1,
        ..Query::default()
    };
    let matched = match_episode(&eps, &q).expect("S2E1 must match by total number");
    assert_eq!(matched.title, "S2E1");
    assert!(
        match_episode(&mislabeled_media().episodes, &q).is_none(),
        "a single-season absolute list must not fabricate a match"
    );
    let s1_only = vec![
        Episode {
            season: 1,
            number: 1,
            ..Episode::default()
        },
        Episode {
            season: 1,
            number: 2,
            ..Episode::default()
        },
    ];
    assert!(
        match_episode(&s1_only, &q).is_none(),
        "the wrong season's table must not answer S2"
    );
}

/// A season-0 special whose number collides with the absolute fallback total
/// never binds as a genuinely absent season episode: S3E1 missing from a
/// table that already carries S3 stays a miss, while the flattened case (no
/// rows at all for the wanted season) still answers through season 0.
#[test]
fn match_episode_refuses_season_zero_special_for_present_season() {
    let eps = vec![
        Episode {
            season: 1,
            number: 1,
            title: "S1E1".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 1,
            number: 2,
            title: "S1E2".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 2,
            number: 1,
            title: "S2E1".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 2,
            number: 2,
            title: "S2E2".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 3,
            number: 2,
            title: "S3E2".to_string(),
            ..Episode::default()
        },
        Episode {
            season: 0,
            number: 5,
            title: "Special".to_string(),
            ..Episode::default()
        },
    ];
    let q = Query {
        kind: Kind::SERIES,
        title: "Show".to_string(),
        season: 3,
        episode: 1,
        ..Query::default()
    };
    assert!(
        match_episode(&eps, &q).is_none(),
        "a season-0 special must not bind as the absent S3E1"
    );
}

/// The repair cooldown: a `not_found` record written by the PRE-repair build
/// (schema 8) is a whole-record miss for the repaired build, so it no longer
/// suppresses a lookup that can now succeed -- the provider is called and the
/// winner replaces the stale miss.
#[test]
fn stale_schema_negative_never_suppresses_a_fresh_lookup() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 2);
    let key = cache_key(&q);
    let data = serde_json::to_vec(&CacheFile {
        key: key.clone(),
        schema: 8, // the schema the pre-repair build wrote; CACHE_SCHEMA is 9
        not_found: true,
        checked_at: now_rfc3339(),
        ..CacheFile::default()
    })
    .unwrap();
    crate::cache_test::store_raw_record(&d, &key, &data);

    let fake = FakeSource::with_media("fake", series_media());
    let calls = fake.counter();
    let resolver = resolver_with(&d, vec![fake.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(
        res.found && res.episode == "Pilot",
        "resolution = {res:?}, want the stale miss to stop suppressing"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "the stale negative must not suppress the fetch"
    );
    let entry = cache_load_entry(&d, &key).expect("rewritten entry");
    assert!(
        !entry.not_found && entry.media.is_some(),
        "the winner must replace the stale miss"
    );
}

/// `TestCrossSourceFallthrough`: the mislabeled first source is skipped and the
/// second source carrying Number 1 answers.
#[test]
fn cross_source_fallthrough() {
    let first = FakeSource::with_media("fake-first", mislabeled_media());
    let second = FakeSource::with_media("fake-second", correct_media());
    let first_calls = first.counter();
    let second_calls = second.counter();
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![first.shared(), second.shared()]);
    let q = Query {
        kind: Kind::SERIES,
        title: "Re Zero".to_string(),
        episode: 1,
        absolute: true,
        ..Query::default()
    };
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(
        res.found && res.episode == "True S1E1",
        "resolution = {res:?}, want True S1E1 found"
    );
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    assert_eq!(second_calls.load(Ordering::SeqCst), 1, "fallthrough");
}

/// `TestCrossSourceNotFound`: no source having the Number must return
/// Found=false (never a wrong title).
#[test]
fn cross_source_not_found() {
    let first = FakeSource::with_media("fake-first", mislabeled_media());
    let second = FakeSource::with_media("fake-second", mislabeled_media());
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![first.shared(), second.shared()]);
    let res = resolver
        .lookup_now(
            &Cancel::background(),
            &Query {
                kind: Kind::SERIES,
                title: "Re Zero".to_string(),
                episode: 1,
                absolute: true,
                ..Query::default()
            },
        )
        .expect("LookupNow");
    assert!(!res.found, "resolution = {res:?}, want Found=false");
    assert_ne!(res.episode, "The Result of the Battle for Priestella");
}

/// `TestOrderedSourcesTVMazeFirst`: TVmaze first for Absolute and for
/// !Absolute series queries.
#[test]
fn ordered_sources_tvmaze_first() {
    let dir = TempDir::new();
    let resolver = resolver_with(
        &dir.path(),
        vec![
            FakeSource::new("anilist").shared(),
            FakeSource::new("jikan").shared(),
            FakeSource::new("tvmaze").shared(),
            FakeSource::new("itunes").shared(),
        ],
    );
    for q in [
        Query {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            episode: 1,
            absolute: true,
            ..Query::default()
        },
        show_query(1, 1),
        Query {
            kind: Kind::SERIES,
            title: "Show".to_string(),
            episode: 3,
            absolute: true,
            ..Query::default()
        },
    ] {
        let names: Vec<String> = resolver
            .ordered_sources(&q)
            .iter()
            .map(|source| source.name().to_string())
            .collect();
        assert!(
            names.len() >= 3
                && names[0] == "tvmaze"
                && names[1] == "anilist"
                && names[2] == "jikan",
            "orderedSources({q:?}) = {names:?}, want [tvmaze anilist jikan ...]"
        );
    }
}

/// `TestResolutionButtonsSeriesAndMovie`: button labels, https forcing, the <=2
/// cap, and the anime/movie variants.
#[test]
fn resolution_buttons_series_and_movie() {
    let series = FakeSource::with_media(
        "tvmaze",
        Media {
            source: "tvmaze".to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            year: 2008,
            genres: "Drama \u{00b7} Crime".to_string(),
            length: "45 min".to_string(),
            show_url: "http://example.com/show".to_string(),
            episode_url: "http://example.com/ep1".to_string(),
            artwork: "https://example.com/poster.jpg".to_string(),
            episodes: vec![Episode {
                season: 1,
                number: 1,
                title: "Pilot".to_string(),
                url: "http://example.com/ep1".to_string(),
                length: "45 min".to_string(),
                artwork: "https://example.com/still.jpg".to_string(),
                ..Episode::default()
            }],
            fetched_at: now_rfc3339(),
            ..Media::default()
        },
    );
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![series.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &show_query(1, 1))
        .expect("series LookupNow");
    assert!(res.found, "series LookupNow = {res:?}");
    assert_eq!(res.genres, "Drama \u{00b7} Crime");
    assert_eq!(res.length, "45 min");
    assert_eq!(res.year, 2008);
    assert!(!res.is_movie);
    assert_eq!(res.buttons.len(), 2, "series buttons = {:?}", res.buttons);
    assert_eq!(res.buttons[0].label, "View Episode");
    assert_eq!(res.buttons[1].label, "View Show");
    for button in &res.buttons {
        assert!(
            button.url.starts_with("https://"),
            "series button not https: {button:?}"
        );
    }
    assert_eq!(res.artwork, "https://example.com/poster.jpg");

    let anime = FakeSource::with_media(
        "anilist",
        Media {
            source: "anilist".to_string(),
            source_id: "21".to_string(),
            kind: Kind::SERIES,
            title: "Anime".to_string(),
            year: 2016,
            genres: "Action".to_string(),
            length: "24 min".to_string(),
            show_url: "https://myanimelist.net/anime/21".to_string(),
            episodes: vec![Episode {
                number: 1,
                title: "First".to_string(),
                url: "http://example.com/stream1".to_string(),
                ..Episode::default()
            }],
            fetched_at: now_rfc3339(),
            ..Media::default()
        },
    );
    let dir2 = TempDir::new();
    let resolver2 = resolver_with(&dir2.path(), vec![anime.shared()]);
    let res2 = resolver2
        .lookup_now(
            &Cancel::background(),
            &Query {
                kind: Kind::SERIES,
                title: "Anime".to_string(),
                episode: 1,
                absolute: true,
                ..Query::default()
            },
        )
        .expect("anime LookupNow");
    assert!(res2.found, "anime LookupNow = {res2:?}");
    assert_eq!(res2.buttons.len(), 2, "anime buttons = {:?}", res2.buttons);
    assert_eq!(res2.buttons[0].label, "View Episode");
    assert_eq!(res2.buttons[1].label, "View Anime");

    let movie = FakeSource::with_media(
        "itunes",
        Media {
            source: "itunes".to_string(),
            source_id: "Blade Runner 2049".to_string(),
            kind: Kind::MOVIE,
            title: "Blade Runner 2049".to_string(),
            year: 2017,
            genres: "Sci-Fi".to_string(),
            length: "2h 19m".to_string(),
            movie_url: "http://itunes.apple.com/movie/id123".to_string(),
            trailer_url: "ftp://example.com/trailer".to_string(),
            artwork: "https://example.com/movie.jpg".to_string(),
            fetched_at: now_rfc3339(),
            ..Media::default()
        },
    );
    let dir3 = TempDir::new();
    let resolver3 = resolver_with(&dir3.path(), vec![movie.shared()]);
    let res3 = resolver3
        .lookup_now(
            &Cancel::background(),
            &Query {
                kind: Kind::MOVIE,
                title: "Blade Runner 2049".to_string(),
                year: 2017,
                ..Query::default()
            },
        )
        .expect("movie LookupNow");
    assert!(res3.found && res3.is_movie && res3.year == 2017);
    assert_eq!(
        res3.buttons.len(),
        1,
        "movie buttons = {:?}, want a single View Movie",
        res3.buttons
    );
    assert_eq!(res3.buttons[0].label, "View Movie");
    assert_eq!(res3.buttons[0].url, "https://itunes.apple.com/movie/id123");
}

/// `TestNegativePersistedAndColdHitNoNetwork`: a not-found lookup persists a
/// negative entry and a second lookup in a NEW resolver serves the miss with
/// zero provider calls.
#[test]
fn negative_persisted_and_cold_hit_no_network() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "No Such Show Ever".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let miss = FakeSource::new("fake");
    let miss_calls = miss.counter();
    let r1 = resolver_with(&d, vec![miss.shared()]);
    let res = r1
        .lookup_now(&Cancel::background(), &q)
        .expect("run 1 LookupNow");
    assert!(!res.found, "run 1 = {res:?}, want miss");
    assert_eq!(miss_calls.load(Ordering::SeqCst), 1);

    let key = cache_key(&q);
    let data = cache_record(&d, &key).expect("negative entry missing from the store");
    let record: CacheFile = serde_json::from_slice(&data).expect("negative entry must parse");
    assert!(record.not_found, "negative entry NotFound = false");
    assert_eq!(record.key, key);
    assert_eq!(record.schema, CACHE_SCHEMA);

    let counting = FakeSource::new("fake");
    let counting_calls = counting.counter();
    let r2 = resolver_with(&d, vec![counting.shared()]);
    let res2 = r2
        .lookup_now(&Cancel::background(), &q)
        .expect("run 2 LookupNow");
    assert!(!res2.found, "run 2 = {res2:?}, want cached miss");
    assert_eq!(
        counting_calls.load(Ordering::SeqCst),
        0,
        "a cached negative must not touch the network"
    );
    let (_resolution, from_cache) = r2
        .lookup_now_force_src(&Cancel::background(), &q, false)
        .expect("provenance probe");
    assert!(!from_cache, "a blocking miss reports fromCache=false");
    assert_eq!(counting_calls.load(Ordering::SeqCst), 0);
}

/// `TestNegativeForceReattemptsAndReplaces`: force=true bypasses the persisted
/// miss, re-attempts the provider, and replaces the negative with the positive.
#[test]
fn negative_force_reattempts_and_replaces() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Late Bloomer".to_string(),
        season: 1,
        episode: 2,
        ..Query::default()
    };
    let miss = FakeSource::new("fake");
    let r1 = resolver_with(&d, vec![miss.shared()]);
    let res = r1.lookup_now(&Cancel::background(), &q).expect("seed miss");
    assert!(!res.found, "seed miss = {res:?}");
    let key = cache_key(&q);
    let entry = cache_load_entry(&d, &key).expect("seed negative entry");
    assert!(entry.not_found);

    let now = FakeSource::with_media("fake", series_media());
    let now_calls = now.counter();
    let r2 = resolver_with(&d, vec![now.shared()]);
    let res = r2
        .lookup_now_force(&Cancel::background(), &q, true)
        .expect("force LookupNow");
    assert!(res.found && res.episode == "Pilot", "force = {res:?}");
    assert_eq!(now_calls.load(Ordering::SeqCst), 1, "re-attempted");
    let entry = cache_load_entry(&d, &key).expect("replaced entry");
    assert!(!entry.not_found && entry.media.is_some());
    assert!(cache_load(&d, &key).is_some());
}

/// `TestNegativeExpiredReattempted`: an expired negative entry is treated as
/// absent, so the provider IS called again.
#[test]
fn negative_expired_reattempted() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Stale Miss Show".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let key = cache_key(&q);
    let data = serde_json::to_vec(&CacheFile {
        key: key.clone(),
        schema: CACHE_SCHEMA,
        not_found: true,
        checked_at: format_rfc3339(SystemTime::now() - NEGATIVE_TTL - Duration::from_secs(3600)),
        ..CacheFile::default()
    })
    .unwrap();
    crate::cache_test::store_raw_record(&d, &key, &data);
    let fake = FakeSource::new("fake");
    let calls = fake.counter();
    let resolver = resolver_with(&d, vec![fake.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(!res.found, "expired-negative lookup = {res:?}, want miss");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "expired entry re-attempted"
    );
}

/// `TestProviderErrorPersistsNothing`: a transport error is transient, never a
/// confirmed not-found.
#[test]
fn provider_error_persists_nothing() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Flaky Show".to_string(),
        season: 1,
        episode: 2,
        ..Query::default()
    };
    let key = cache_key(&q);
    let boom = FakeSource::with_error("fake", "boom");
    let calls = boom.counter();
    let resolver = resolver_with(&d, vec![boom.shared()]);
    let err = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("LookupNow err = nil, want ErrLookupUnavailable");
    assert!(
        err.is_lookup_unavailable(),
        "LookupNow err = {err}, want ErrLookupUnavailable"
    );
    assert!(!crate::cache::cache_has(&d, &key));
    assert!(!cache_live(&d, &key));
    assert!(
        !resolver.neg_suppressed(&key),
        "provider error set in-memory suppression, want none"
    );
    let err2 = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("second LookupNow err = nil");
    assert!(err2.is_lookup_unavailable());
    assert_eq!(calls.load(Ordering::SeqCst), 2, "no negative cached");
}

/// `TestProviderTimeoutPersistsNothing`: a timed-out fetch persists nothing.
#[test]
fn provider_timeout_persists_nothing() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Slow Show".to_string(),
        season: 1,
        episode: 2,
        ..Query::default()
    };
    let key = cache_key(&q);
    let slow = FakeSource {
        delay: Duration::from_millis(500),
        ..FakeSource::new("fake")
    };
    let resolver = resolver_with(&d, vec![slow.shared()]);
    let cancel = Cancel::with_deadline(Duration::from_millis(30));
    let err = resolver
        .lookup_now(&cancel, &q)
        .expect_err("timed-out LookupNow err = nil");
    assert!(!err.message().is_empty());
    assert!(!crate::cache::cache_has(&d, &key));
    assert!(!cache_live(&d, &key));
}

/// `TestFailedForcedRefreshPreservesPositive`: a failed forced refresh leaves an
/// existing stored positive byte-identical, and the positive still serves.
#[test]
fn failed_forced_refresh_preserves_positive() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 2);
    let key = cache_key(&q);
    cache_store(&d, &key, &series_media()).expect("seed cacheStore");
    let before = cache_record(&d, &key).expect("seed record missing");

    let boom = FakeSource::with_error("fake", "transport down");
    let resolver = resolver_with(&d, vec![boom.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("warm LookupNow");
    assert!(res.found, "warm LookupNow = {res:?}");
    let err = resolver
        .lookup_now_force(&Cancel::background(), &q, true)
        .expect_err("failed force must be transient");
    assert!(err.is_lookup_unavailable(), "err = {err}");
    let after = cache_record(&d, &key).expect("stored record vanished");
    assert_eq!(&after[..], &before[..], "stored positive clobbered");
    assert!(cache_live(&d, &key));
    let res2 = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("post-force LookupNow");
    assert!(res2.found && res2.episode == "Pilot", "{res2:?}");
}

/// `TestCancelledBackgroundFetchStoresNothing`: a cancelled/timed-out background
/// fetch stores no negative record and sets no suppression.
#[test]
fn cancelled_background_fetch_stores_nothing() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 2);
    let key = cache_key(&q);
    let slow = FakeSource {
        delay: Duration::from_millis(500),
        ..FakeSource::new("fake")
    };
    let resolver = Resolver::new(crate::resolver::Options {
        dir: d.clone(),
        timeout: Duration::from_millis(20),
        sources: Some(vec![slow.shared()]),
        ..crate::resolver::Options::default()
    });
    let done = crate::resolver::Done::new();
    resolver.set_inflight(&key, Arc::clone(&done));
    let worker = resolver.clone();
    let worker_q = q.clone();
    let worker_key = key.clone();
    let worker_done = Arc::clone(&done);
    std::thread::spawn(move || {
        worker.background_fetch(Cancel::background(), worker_q, &worker_key, worker_done)
    });

    let gate = Cancel::with_deadline(Duration::from_secs(5));
    done.wait(&gate);
    assert!(!gate.is_cancelled(), "backgroundFetch never finished");
    assert!(
        !crate::cache::cache_has(&d, &key),
        "cancelled backgroundFetch stored a record, want nothing"
    );
    assert!(
        !resolver.neg_suppressed(&key),
        "cancelled backgroundFetch set suppression, want none"
    );
}

/// `TestNegativeBackoffBoundedByTTL`: the in-memory suppression never outlives
/// the stored TTL expiry.
#[test]
fn negative_backoff_bounded_by_ttl() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Near Expiry".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let key = cache_key(&q);
    let checked_at = SystemTime::now() - NEGATIVE_TTL + Duration::from_secs(120);
    let data = serde_json::to_vec(&CacheFile {
        key: key.clone(),
        schema: CACHE_SCHEMA,
        not_found: true,
        checked_at: format_rfc3339(checked_at),
        ..CacheFile::default()
    })
    .unwrap();
    crate::cache_test::store_raw_record(&d, &key, &data);
    let counting = FakeSource::new("fake");
    let calls = counting.counter();
    let resolver = resolver_with(&d, vec![counting.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("near-expiry LookupNow");
    assert!(
        !res.found,
        "near-expiry LookupNow = {res:?}, want cached miss"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "fresh negative, no network"
    );
    let expiry = resolver
        .neg_expiry(&key)
        .expect("near-expiry miss set no in-memory suppression");
    let ttl_expiry = checked_at + NEGATIVE_TTL;
    assert!(
        expiry <= ttl_expiry + Duration::from_secs(5),
        "in-memory expiry {expiry:?} outlives TTL expiry {ttl_expiry:?}"
    );
    assert!(
        expiry < SystemTime::now() + NEGATIVE_BACKOFF,
        "in-memory expiry must be well under now+10m"
    );
}

/// `TestTransientVsDefinitiveMissDistinguishable`: a transient failure returns
/// the sentinel (wrapping the cause) and stores nothing, while a definitive miss
/// returns a nil error and stores exactly one negative.
#[test]
fn transient_vs_definitive_miss_distinguishable() {
    let dir = TempDir::new();
    let d = dir.path();
    let count_records = || -> i32 {
        if !cache_exists(&d) {
            return 0;
        }
        let mut n = 0;
        with_cache(&d, |db| {
            n = db.len() as i32;
            Ok(())
        })
        .expect("count stored records");
        n
    };

    let flaky = resolver_with(&d, vec![FakeSource::with_error("fake", "boom").shared()]);
    let q_flaky = Query {
        kind: Kind::SERIES,
        title: "Flaky Show".to_string(),
        season: 1,
        episode: 2,
        ..Query::default()
    };
    let err = flaky
        .lookup_now(&Cancel::background(), &q_flaky)
        .expect_err("transient err = nil");
    assert!(err.is_lookup_unavailable(), "transient err = {err}");
    assert!(
        err.message().contains("boom"),
        "transient err = {err:?}, want the underlying cause propagated"
    );
    assert_eq!(count_records(), 0, "transient stored records");

    let empty = resolver_with(&d, Vec::new());
    let q_missing = Query {
        kind: Kind::SERIES,
        title: "Missing Show".to_string(),
        season: 1,
        episode: 2,
        ..Query::default()
    };
    let res = empty
        .lookup_now(&Cancel::background(), &q_missing)
        .expect("definitive miss err must be nil");
    assert!(!res.found, "definitive miss = {res:?}, want miss");
    assert_eq!(count_records(), 1, "exactly one negative");
    assert!(cache_live(&d, &cache_key(&q_missing)));
}

/// `TestProbedEntryDeletedNotServed`: an entry invalidated after `ProbeCache`
/// warmed memory is never served from that memory.
#[test]
fn probed_entry_deleted_not_served() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Probe Del".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let key = cache_key(&q);
    let media = Media {
        source: "tvmaze".to_string(),
        source_id: "1".to_string(),
        kind: Kind::SERIES,
        title: "Probe Del".to_string(),
        episodes: vec![Episode {
            season: 1,
            number: 1,
            title: "Pilot".to_string(),
            ..Episode::default()
        }],
        fetched_at: now_rfc3339(),
        ..Media::default()
    };
    cache_store(&d, &key, &media).expect("cacheStore");
    let resolver = Resolver::new(crate::resolver::Options {
        dir: d.clone(),
        sources: Some(vec![FakeSource::new("fake").shared()]),
        offline: true,
        ..crate::resolver::Options::default()
    });
    assert!(resolver.probe_cache(&key), "ProbeCache on a live positive");
    crate::cache::clear_cache(&d).expect("ClearCache");
    assert!(!crate::cache::cache_has(&d, &key));
    let res = resolver
        .resolve(&Cancel::background(), &q)
        .expect("Resolve after invalidation");
    assert!(!res.found, "want not-found, never warmed memory: {res:?}");

    cache_store(&d, &key, &media).expect("cacheStore");
    let fake = FakeSource::with_error("fake", "boom");
    let calls = fake.counter();
    let r2 = resolver_with(&d, vec![fake.shared()]);
    assert!(r2.probe_cache(&key));
    crate::cache::clear_cache(&d).expect("ClearCache");
    let err = r2
        .lookup_now_force_src(&Cancel::background(), &q, false)
        .expect_err("want a transient error (fetch re-attempted)");
    assert!(err.is_lookup_unavailable());
    assert!(
        calls.load(Ordering::SeqCst) > 0,
        "the miss must be re-attempted"
    );

    let nq = Query {
        kind: Kind::SERIES,
        title: "Probe Neg".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let nkey = cache_key(&nq);
    cache_store_negative(&d, &nkey).expect("cacheStoreNegative");
    let nfake = FakeSource::new("fake");
    let ncalls = nfake.counter();
    let r3 = resolver_with(&d, vec![nfake.shared()]);
    assert!(r3.probe_cache(&nkey), "ProbeCache on a fresh negative");
    crate::cache::clear_cache(&d).expect("ClearCache");
    let res = r3
        .lookup_now_force_src(&Cancel::background(), &nq, false)
        .expect("clean miss after a real fetch");
    assert!(!res.0.found);
    assert!(ncalls.load(Ordering::SeqCst) > 0, "want the fetch");
}

/// `TestResolverCacheDelete`: the delete removes memory, disk, and the
/// probed mark under the State lock, so a probe-warmed entry is never served
/// after its delete and the next lookup re-fetches.
#[test]
fn resolver_cache_delete_clears_mem_and_disk() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 1);
    let key = cache_key(&q);
    let media = race_media("tvmaze", "Pilot");
    cache_store(&d, &key, &media).expect("cacheStore");
    let fake = FakeSource::new("fake");
    let calls = fake.counter();
    let resolver = resolver_with(&d, vec![fake.shared()]);
    assert!(resolver.probe_cache(&key), "ProbeCache on a live positive");
    resolver.cache_delete(&key).expect("cacheDelete");
    assert!(
        !crate::cache::cache_has(&d, &key),
        "disk record must be gone"
    );
    assert!(!cache_live(&d, &key), "deleted entry must not be live");
    assert!(
        !resolver.neg_suppressed(&key),
        "delete must clear suppression marks"
    );
    let res = resolver
        .lookup_now_force_src(&Cancel::background(), &q, false)
        .expect("lookup after delete");
    assert!(!res.0.found, "deleted entry must never serve warmed memory");
    assert!(
        calls.load(Ordering::SeqCst) > 0,
        "the lookup after delete must re-fetch"
    );
}

/// A header-valid entry with a corrupt episode payload is live to the shallow
/// `cache_live` header gate but is never warmed by `probe_cache`. The full
/// decode in `probe_cache` rejects the payload, so a later lookup misses,
/// re-fetches, and self-heals the record.
#[test]
fn cache_live_header_gate_ignores_corrupt_episodes() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 1);
    let key = cache_key(&q);
    let media = Media {
        source: "tvmaze".to_string(),
        source_id: "1".to_string(),
        kind: Kind::SERIES,
        title: "Show".to_string(),
        episodes: vec![Episode {
            season: 1,
            number: 1,
            title: "Pilot".to_string(),
            ..Episode::default()
        }],
        fetched_at: now_rfc3339(),
        ..Media::default()
    };
    cache_store(&d, &key, &media).expect("cacheStore");
    let stored = cache_record(&d, &key).expect("stored record");
    let mut value: serde_json::Value = serde_json::from_slice(&stored).expect("stored JSON");
    value["media"]["episodes"] = serde_json::Value::String("corrupt".to_string());
    let raw = serde_json::to_vec(&value).expect("encode corrupt record");
    crate::cache::cache_put_raw(&d, &key, &raw).expect("put corrupt record");
    assert!(cache_live(&d, &key), "the header gate must stay live");
    assert!(
        cache_load_entry(&d, &key).is_none(),
        "the full decode must reject the payload"
    );
    let resolver = Resolver::new(crate::resolver::Options {
        dir: d.clone(),
        sources: Some(vec![FakeSource::new("fake").shared()]),
        offline: true,
        ..crate::resolver::Options::default()
    });
    assert!(
        resolver.cache_live(&key),
        "the resolver header gate must stay live"
    );
    assert!(
        !resolver.probe_cache(&key),
        "probe must not warm a corrupt payload"
    );
    assert!(
        resolver.resolve_cached(&q).is_none(),
        "a corrupt payload must miss, never serve"
    );
}

/// Finished race workers are reaped from the registry. After a completed
/// race and a reap pass the registry is empty. Reaping joins only finished
/// handles, so it never waits on a worker that has not finished.
#[test]
fn race_finished_threads_are_reaped() {
    let dir = TempDir::new();
    let d = dir.path();
    let resolver = resolver_with(
        &d,
        vec![
            FakeSource::new("fake-first").shared(),
            FakeSource::new("fake-second").shared(),
        ],
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &show_query(1, 1))
        .expect("clean all-miss race");
    assert!(!res.found, "resolution = {res:?}, want a definitive miss");
    for _ in 0..10_000 {
        resolver.reap_race_threads();
        if resolver.race_thread_count() == 0 {
            break;
        }
        std::thread::yield_now();
    }
    assert_eq!(
        resolver.race_thread_count(),
        0,
        "finished race handles must be reaped"
    );
}

/// `Source` is object-safe: the chain holds `Arc<dyn Source>`.
#[test]
fn source_trait_is_object_safe() {
    let sources: Vec<Arc<dyn Source>> = vec![FakeSource::new("x").shared()];
    assert_eq!(sources[0].name(), "x");
}

/// Completeness beats order and year never gates: the first source answers
/// the requested episode with NO synopsis (and a year disagreeing with the
/// query), the second answers the same episode WITH a synopsis (also
/// year-disagreeing). The lookup must settle on the second source's complete
/// record -- the bare match must not settle it, and neither year mismatch may
/// skip its provider.
#[test]
fn chain_prefers_complete_record_over_bare_match() {
    fn answer(name: &str, year: i32, ep_synopsis: &str) -> Media {
        Media {
            source: name.to_string(),
            source_id: "1".to_string(),
            kind: Kind::SERIES,
            title: "Breaking Bad".to_string(),
            year,
            episodes: vec![Episode {
                season: 1,
                number: 1,
                title: "Pilot".to_string(),
                synopsis: ep_synopsis.to_string(),
                ..Episode::default()
            }],
            fetched_at: now_rfc3339(),
            ..Media::default()
        }
    }
    let bare = FakeSource::with_media("fake-first", answer("fake-first", 2000, ""));
    let bare_calls = bare.counter();
    let full = FakeSource::with_media(
        "fake-second",
        answer("fake-second", 1999, "Walter White learns he has cancer."),
    );
    let full_calls = full.counter();
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![bare.shared(), full.shared()]);
    let q = Query {
        kind: Kind::SERIES,
        title: "Breaking Bad".to_string(),
        year: 2020,
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(
        res.found && res.episode == "Pilot",
        "resolution = {res:?}, want the Pilot found"
    );
    assert!(
        !res.synopsis.is_empty(),
        "the complete record must win: resolution = {res:?}"
    );
    assert_eq!(
        bare_calls.load(Ordering::SeqCst),
        1,
        "the bare match must still be tried first"
    );
    assert_eq!(
        full_calls.load(Ordering::SeqCst),
        1,
        "the walk must continue past a synopsis-less match"
    );
}

/// The same completeness preference for movies: a bare title must not settle
/// the lookup when a later source has the title AND a synopsis, whatever the
/// years say.
#[test]
fn chain_prefers_complete_movie_over_bare_title() {
    fn answer(name: &str, year: i32, synopsis: &str) -> Media {
        Media {
            source: name.to_string(),
            source_id: "tt1375666".to_string(),
            kind: Kind::MOVIE,
            title: "Inception".to_string(),
            year,
            synopsis: synopsis.to_string(),
            fetched_at: now_rfc3339(),
            ..Media::default()
        }
    }
    let bare = FakeSource::with_media("fake-first", answer("fake-first", 2000, ""));
    let bare_calls = bare.counter();
    let full = FakeSource::with_media(
        "fake-second",
        answer("fake-second", 1999, "A skilled thief steals secrets."),
    );
    let full_calls = full.counter();
    let dir = TempDir::new();
    let resolver = resolver_with(&dir.path(), vec![bare.shared(), full.shared()]);
    let q = Query {
        kind: Kind::MOVIE,
        title: "Inception".to_string(),
        year: 2020,
        ..Query::default()
    };
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(
        res.found && res.is_movie && res.series == "Inception",
        "resolution = {res:?}, want Inception found"
    );
    assert!(
        !res.synopsis.is_empty(),
        "the complete movie record must win: resolution = {res:?}"
    );
    assert_eq!(bare_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        full_calls.load(Ordering::SeqCst),
        1,
        "the walk must continue past a synopsis-less movie"
    );
}

/// `LookupNow` carries a total budget (`timeout * 4`, the same order as the
/// poll path's cap): two providers that each hang past the budget still
/// resolve in bounded time with a transient outcome, never a 60 s walk and
/// never a definitive miss.
#[test]
fn lookup_now_total_budget_bounds_a_total_miss() {
    let dir = TempDir::new();
    let resolver = Resolver::new(Options {
        dir: dir.path(),
        timeout: Duration::from_millis(200),
        sources: Some(vec![
            FakeSource {
                delay: Duration::from_secs(30),
                ..FakeSource::new("slow-first")
            }
            .shared(),
            FakeSource {
                delay: Duration::from_secs(30),
                ..FakeSource::new("slow-second")
            }
            .shared(),
        ]),
        ..Options::default()
    });
    let q = show_query(1, 2);
    let start = Instant::now();
    let result = resolver.lookup_now(&Cancel::background(), &q);
    let elapsed = start.elapsed();
    assert!(
        result.is_err(),
        "a budget-expired lookup is transient, got {result:?}"
    );
    assert!(
        elapsed < Duration::from_secs(10),
        "a total miss must be bounded, took {elapsed:?}"
    );
}

/// LIVE chain (DoD 3): the REAL provider chain over the REAL network for
/// `Dragon Ball Super` (year 2026, S1E1) must settle on the 2026 Beerus
/// entity, never the 2015 series. The series walk (`ordered_sources`:
/// tvmaze, anilist, tenrai, kitsu, cinemeta) stops at the first COMPLETE
/// answer -- a number-exact episode match
/// carrying a synopsis -- so whichever leg answers Beerus-2026-complete
/// first wins; this asserts the settled record, not the leg, and prints the
/// winner. Real network, real input; a mock proves nothing here. Ignored by
/// default because it needs the real network; run it with `--ignored`.
#[test]
#[ignore = "live network; run with --ignored"]
fn chain_live_dbs_selects_beerus_2026_not_the_2015_series() {
    let dir = TempDir::new();
    let resolver = Resolver::new(Options {
        dir: dir.path(),
        ..Options::default()
    });
    let q = Query {
        kind: Kind::SERIES,
        title: "Dragon Ball Super".to_string(),
        year: 2026,
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let cancel = Cancel::with_deadline(Duration::from_secs(90));
    let res = resolver
        .lookup_now(&cancel, &q)
        .expect("live chain lookup needs the real network for Dragon Ball Super 2026 S1E1");
    assert!(
        res.found,
        "the live chain must find Dragon Ball Super 2026 S1E1, got {res:?}"
    );
    assert_eq!(
        res.year, 2026,
        "the chain must select the 2026 Beerus entity, not the 2015 series (cinemeta tt4644488 / tvmaze 2368 / tenrai mal30694 / anilist 21175): {res:?}"
    );
    assert!(
        res.series.contains("Beerus"),
        "the 2026 entity is Beerus-titled, not the bare 2015 series: {res:?}"
    );
    let key = cache_key(&q);
    let entry = cache_load_entry(&dir.path(), &key)
        .expect("the live chain must persist its winning record");
    assert!(
        !entry.not_found,
        "the live chain must persist a positive for Dragon Ball Super 2026 S1E1"
    );
    let media = entry
        .media
        .expect("the live chain must persist the winning Beerus record");
    eprintln!(
        "LIVE-CHAIN winner: source={} id={} title={:?} year={}",
        media.source, media.source_id, media.title, media.year
    );
    assert_eq!(
        media.year, 2026,
        "the persisted winner must be the 2026 entity: {media:?}"
    );
    assert!(
        media.title.contains("Beerus"),
        "the persisted winner must be Beerus-titled: {media:?}"
    );
    for wrong in ["tt4644488", "2368", "30694", "mal30694", "21175", "101"] {
        assert_ne!(
            media.source_id, wrong,
            "the winner must not be the 2015 series id {wrong}: {media:?}"
        );
    }
    match media.source.as_str() {
        "cinemeta" => assert_eq!(
            media.source_id, "tt39395275",
            "cinemeta's 2026 entity is tt39395275: {media:?}"
        ),
        "tvmaze" => assert_eq!(
            media.source_id, "93969",
            "tvmaze's 2026 entity is 93969: {media:?}"
        ),
        "tenrai" => assert!(
            media.source_id == "63367" || media.source_id == "mal63367",
            "tenrai's 2026 entity is mal63367: {media:?}"
        ),
        "anilist" => assert_eq!(
            media.source_id, "206814",
            "anilist's 2026 entity is 206814: {media:?}"
        ),
        _ => {}
    }
}

/// HIGH1/F5: a partial chain (one erroring leg beside clean misses) mints
/// no definitive negative. The errored source may be the sole carrier, so
/// the lookup is transient and a later lookup retries the sources.
#[test]
fn partial_chain_error_mints_no_definitive_negative() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "No Such Show Ever".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let key = cache_key(&q);
    let boom = FakeSource::with_error("fake-first", "boom");
    let calls = boom.counter();
    let miss = FakeSource::new("fake-second");
    let resolver = resolver_with(&d, vec![boom.shared(), miss.shared()]);
    let err = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("partial-chain lookup must be transient, got Ok");
    assert!(err.is_lookup_unavailable(), "err = {err:?}");
    assert!(err.message().contains("boom"), "err = {err:?}, want cause");
    assert!(
        !crate::cache::cache_has(&d, &key),
        "partial chain persisted a negative"
    );
    assert!(!cache_live(&d, &key));
    assert!(
        !resolver.neg_suppressed(&key),
        "partial chain set in-memory suppression"
    );
    let after_first = calls.load(Ordering::SeqCst);
    let err2 = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("later lookup must retry, got Ok");
    assert!(err2.is_lookup_unavailable(), "err2 = {err2:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        after_first + 1,
        "later lookup must retry the sources"
    );
}

/// A clean all-miss chain still persists a definitive negative, bounded by
/// the 24-hour NEGATIVE_TTL.
#[test]
fn clean_miss_persists_negative_with_short_ttl() {
    assert_eq!(NEGATIVE_TTL, Duration::from_secs(24 * 60 * 60));
    let dir = TempDir::new();
    let d = dir.path();
    let q = Query {
        kind: Kind::SERIES,
        title: "Clean Miss Show".to_string(),
        season: 1,
        episode: 1,
        ..Query::default()
    };
    let key = cache_key(&q);
    let miss = FakeSource::new("fake-miss");
    let calls = miss.counter();
    let resolver = resolver_with(&d, vec![miss.shared()]);
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("clean miss must be Ok");
    assert!(!res.found, "resolution = {res:?}, want a definitive miss");
    assert!(cache_live(&d, &key), "clean miss must persist its negative");
    let entry = cache_load_entry(&d, &key).expect("clean miss must persist a negative");
    assert!(entry.not_found, "persisted entry = {entry:?}");
    let now = SystemTime::now();
    assert!(crate::cache::negative_fresh(&entry.checked_at, now));
    assert!(crate::cache::negative_fresh(
        &entry.checked_at,
        now + Duration::from_secs(12 * 60 * 60)
    ));
    assert!(!crate::cache::negative_fresh(
        &entry.checked_at,
        now + Duration::from_secs(25 * 60 * 60)
    ));
    let after_first = calls.load(Ordering::SeqCst);
    let res2 = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("live negative must serve clean miss");
    assert!(!res2.found, "resolution = {res2:?}, want a definitive miss");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        after_first,
        "live negative must suppress refetch"
    );
}

/// Defect 3: the resolving total-budget expiry is lookup-unavailable, never
/// `Cancelled`: indistinguishable-from-user-cancel is booked as not-found.
#[test]
fn budget_expiry_is_unavailable() {
    let dir = TempDir::new();
    let resolver = Resolver::new(Options {
        dir: dir.path(),
        timeout: Duration::from_millis(50),
        sources: Some(vec![
            FakeSource {
                delay: Duration::from_secs(30),
                ..FakeSource::new("slow-first")
            }
            .shared(),
            FakeSource {
                delay: Duration::from_secs(30),
                ..FakeSource::new("slow-second")
            }
            .shared(),
        ]),
        ..Options::default()
    });
    let q = show_query(1, 2);
    let err = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("a budget-expired lookup must be Err, got Ok");
    assert!(
        err.is_lookup_unavailable(),
        "budget expiry must be unavailable, got {err:?}"
    );
}

/// A persistent 429 with a huge Retry-After stays inside the client's total
/// request budget: retry waits share one deadline, and the last 429 is handed
/// back instead of sleeping ten seconds on every attempt.
#[test]
fn retry_after_capped_by_request_budget() {
    use crate::testsupport::http_client;
    use metadata_http::http::HttpClient;

    let server = FakeServer::start(|_req: &Request| {
        Response::error(429, "slow down").with_header("Retry-After", "3600")
    });
    let client = HttpClient::new(Duration::from_secs(2));
    let cancel = Cancel::background();
    let start = Instant::now();
    let response = client
        .get(&cancel, &server.url())
        .expect("capped 429 fetch must hand back a response");
    let elapsed = start.elapsed();
    assert_eq!(
        response.status().as_u16(),
        429,
        "the last 429 is handed back, never retried past budget"
    );
    metadata_http::http::drain_and_close(response);
    assert!(
        elapsed < Duration::from_secs(3),
        "one GET with Retry-After: 3600 must stay in budget, took {elapsed:?}"
    );
    let _ = http_client();
}

/// The search-only or art-only providers join the DEFAULT art list but never
/// the title chain. Bangumi is a search leg whose measured p50 exceeds the
/// automatic-chain budget. `Options` stays backward compatible: no call site
/// edits.
#[test]
fn dormant_art_sources_stay_out_of_the_default_chain() {
    let dir = TempDir::new();
    let resolver = Resolver::new(Options {
        dir: dir.path(),
        ..Options::default()
    });
    for q in [
        show_query(1, 1),
        Query {
            kind: Kind::MOVIE,
            title: "Inception".to_string(),
            ..Query::default()
        },
    ] {
        let names: Vec<String> = resolver
            .ordered_sources(&q)
            .iter()
            .map(|s| s.name().to_string())
            .collect();
        for dormant in ["bangumi", "ann", "episodate"] {
            assert!(
                !names.iter().any(|n| n == dormant),
                "{dormant} must stay out of title resolution: {names:?}"
            );
        }
    }
}

/// The winner returns and persists while the artwork fallback is still
/// blocked on its latch; releasing the latch lets the one background
/// thread persist the stable cover. The fallback signals entry by its
/// call counter and blocks on a [`Done`] latch, so no step sleeps and
/// hopes: every wait polls a counter or the cache under a deadline.
#[test]
fn artwork_backfill_returns_winner_while_fallback_is_blocked() {
    let latch = crate::resolver::Done::new();
    let signed = "https://example.com/poster.jpg?Expires=123".to_string();
    let winner_media = Media {
        source: "fake".to_string(),
        source_id: "1".to_string(),
        kind: Kind::SERIES,
        title: "Show".to_string(),
        artwork: signed.clone(),
        synopsis: "A show.".to_string(),
        episodes: vec![Episode {
            season: 1,
            number: 1,
            title: "Pilot".to_string(),
            synopsis: "Pilot.".to_string(),
            ..Episode::default()
        }],
        fetched_at: now_rfc3339(),
        ..Media::default()
    };
    let fallback = FakeSource {
        block: Some(Arc::clone(&latch)),
        media: Some(Media {
            source: "tvmaze".to_string(),
            source_id: "9".to_string(),
            kind: Kind::SERIES,
            title: "Show".to_string(),
            artwork: "https://example.com/stable.jpg".to_string(),
            ..Media::default()
        }),
        ..FakeSource::new("tvmaze")
    };
    let fallback_calls = fallback.counter();
    let dir = TempDir::new();
    let resolver = Resolver::new(Options {
        dir: dir.path(),
        timeout: Duration::from_secs(5),
        sources: Some(vec![
            FakeSource::with_media("fake", winner_media.clone()).shared(),
        ]),
        art_sources: Some(vec![
            FakeSource::with_media("fake", winner_media.clone()).shared(),
            fallback.shared(),
        ]),
        ..Options::default()
    });
    let q = show_query(1, 1);
    let res = resolver
        .resolve(&Cancel::background(), &q)
        .expect("Resolve");
    assert!(!res.found, "first Resolve is a miss: {res:?}");

    let deadline = Instant::now() + Duration::from_secs(5);
    while fallback_calls.load(Ordering::SeqCst) < 1 {
        assert!(Instant::now() < deadline, "fallback never started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let cached = resolver
        .resolve_cached(&q)
        .expect("winner cached while fallback blocked");
    assert!(
        cached.found,
        "winner served while fallback blocked: {cached:?}"
    );
    assert_eq!(cached.artwork, signed, "winner returns before backfill");

    latch.close();
    let key = cache_key(&q);
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let entry = cache_load_entry(&dir.path(), &key).expect("cache entry");
        let art = entry.media.map(|m| m.artwork).unwrap_or_default();
        if art == "https://example.com/stable.jpg" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "backfill never persisted, artwork={art:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let cached = resolver.resolve_cached(&q).expect("winner after backfill");
    assert_eq!(cached.artwork, "https://example.com/stable.jpg");
}

/// Latch-gated fake for the race tests: blocks on a Done gate (which also
/// wakes on cancel), records whether its scope was cancelled, and can
/// signal right before returning a canned answer.
struct LatchSource {
    name: String,
    gate: Arc<crate::resolver::Done>,
    media: Option<Media>,
    calls: Arc<std::sync::atomic::AtomicI32>,
    cancelled: Arc<std::sync::atomic::AtomicBool>,
    returned: Option<Arc<crate::resolver::Done>>,
}

impl LatchSource {
    fn new(name: &str, media: Media) -> LatchSource {
        LatchSource {
            name: name.to_string(),
            gate: crate::resolver::Done::new(),
            media: Some(media),
            calls: Arc::new(std::sync::atomic::AtomicI32::new(0)),
            cancelled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            returned: None,
        }
    }

    fn shared(self) -> Arc<dyn Source> {
        Arc::new(self)
    }
}

impl Source for LatchSource {
    fn name(&self) -> &str {
        &self.name
    }

    fn find(&self, cancel: &Cancel, _q: &Query) -> Result<Option<Media>, crate::Error> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.gate.wait(cancel);
        if let Some(reason) = cancel.err() {
            self.cancelled.store(true, Ordering::SeqCst);
            return Err(crate::Error::Cancelled(reason));
        }
        if let Some(done) = &self.returned {
            done.close();
        }
        Ok(self.media.clone())
    }
}

fn race_media(source: &str, episode_title: &str) -> Media {
    Media {
        source: source.to_string(),
        source_id: episode_title.to_string(),
        kind: Kind::SERIES,
        title: "Show".to_string(),
        synopsis: "Show synopsis".to_string(),
        artwork: "https://example.com/poster.jpg".to_string(),
        episodes: vec![Episode {
            season: 1,
            number: 1,
            title: episode_title.to_string(),
            synopsis: "Episode synopsis".to_string(),
            ..Episode::default()
        }],
        ..Media::default()
    }
}

fn resolver_with_grace(dir: &str, sources: Vec<Arc<dyn Source>>, grace: Duration) -> Resolver {
    Resolver::new(Options {
        dir: dir.to_string(),
        timeout: Duration::from_secs(5),
        sources: Some(sources),
        race_grace: grace,
        ..Options::default()
    })
}

/// Race (1): a fast low-priority find settles after the grace while the
/// high-priority source stays blocked, and the blocked scope is cancelled.
#[test]
fn race_fast_low_beats_blocked_high_after_grace() {
    let dir = TempDir::new();
    let high = LatchSource::new("tvmaze", race_media("tvmaze", "High Pilot"));
    let high_calls = Arc::clone(&high.calls);
    let high_cancelled = Arc::clone(&high.cancelled);
    let low = FakeSource::with_media("anilist", race_media("anilist", "Low Pilot"));
    let resolver = resolver_with_grace(
        &dir.path(),
        vec![high.shared(), low.shared()],
        Duration::from_millis(150),
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &show_query(1, 1))
        .expect("race lookup");
    assert!(res.found, "resolution = {res:?}, want a find");
    assert_eq!(res.episode, "Low Pilot");
    assert_eq!(high_calls.load(Ordering::SeqCst), 1, "high find started");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !high_cancelled.load(Ordering::SeqCst) {
        assert!(
            Instant::now() < deadline,
            "blocked high source never observed cancel"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Race (2): a high-priority find arriving within the grace wins over an
/// earlier low-priority find. The grace is long and latches order the
/// arrivals, so no timing guess is involved.
#[test]
fn race_high_within_grace_beats_earlier_low() {
    let dir = TempDir::new();
    let high_gate = crate::resolver::Done::new();
    let mut high = LatchSource::new("tvmaze", race_media("tvmaze", "High Pilot"));
    high.gate = Arc::clone(&high_gate);
    let low_returned = crate::resolver::Done::new();
    let mut low = LatchSource::new("anilist", race_media("anilist", "Low Pilot"));
    let low_gate = crate::resolver::Done::new();
    low_gate.close();
    low.gate = low_gate;
    low.returned = Some(Arc::clone(&low_returned));
    let resolver = resolver_with_grace(
        &dir.path(),
        vec![high.shared(), low.shared()],
        Duration::from_secs(10),
    );
    let q = show_query(1, 1);
    let handle = std::thread::spawn(move || resolver.lookup_now(&Cancel::background(), &q));
    low_returned.wait(&Cancel::background());
    high_gate.close();
    let res = handle.join().expect("lookup thread").expect("race lookup");
    assert!(res.found, "resolution = {res:?}, want a find");
    assert_eq!(res.episode, "High Pilot");
}

/// Race (3): an all-error chain and a some-error chain with no find are
/// both transient: no definitive negative is minted and a later lookup
/// retries the sources.
#[test]
fn race_no_find_with_errors_is_transient() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 1);
    let key = cache_key(&q);
    let boom = FakeSource::with_error("fake-first", "boom-one");
    let boom_calls = boom.counter();
    let bust = FakeSource::with_error("fake-second", "boom-two");
    let resolver = resolver_with(&d, vec![boom.shared(), bust.shared()]);
    let err = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("all-error lookup must be transient, got Ok");
    assert!(err.is_lookup_unavailable(), "err = {err:?}");
    assert!(err.message().contains("boom-one"), "err = {err:?}");
    assert!(
        !crate::cache::cache_has(&d, &key),
        "all-error persisted a negative"
    );
    assert!(!resolver.neg_suppressed(&key), "all-error set suppression");
    let after_first = boom_calls.load(Ordering::SeqCst);
    resolver
        .lookup_now(&Cancel::background(), &q)
        .expect_err("later lookup must retry, got Ok");
    assert_eq!(
        boom_calls.load(Ordering::SeqCst),
        after_first + 1,
        "later lookup must retry the sources"
    );

    let dir2 = TempDir::new();
    let d2 = dir2.path();
    let resolver2 = resolver_with(
        &d2,
        vec![
            FakeSource::with_error("fake-first", "boom").shared(),
            FakeSource::new("fake-second").shared(),
        ],
    );
    let err2 = resolver2
        .lookup_now(&Cancel::background(), &q)
        .expect_err("some-error lookup must be transient, got Ok");
    assert!(err2.is_lookup_unavailable(), "err2 = {err2:?}");
    assert!(
        !crate::cache::cache_has(&d2, &key),
        "some-error persisted a negative"
    );
    assert!(
        !resolver2.neg_suppressed(&key),
        "some-error set suppression"
    );
}

/// Race (4): a clean all-miss racing chain is definitive: the negative is
/// persisted and a later lookup serves it without refetching.
#[test]
fn race_clean_all_miss_is_definitive() {
    let dir = TempDir::new();
    let d = dir.path();
    let q = show_query(1, 1);
    let key = cache_key(&q);
    let miss = FakeSource::new("fake-first");
    let calls = miss.counter();
    let resolver = resolver_with(
        &d,
        vec![miss.shared(), FakeSource::new("fake-second").shared()],
    );
    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("clean all-miss must be Ok");
    assert!(!res.found, "resolution = {res:?}, want a definitive miss");
    assert!(
        cache_live(&d, &key),
        "clean all-miss must persist a negative"
    );
    assert!(
        resolver.neg_suppressed(&key),
        "clean all-miss must set suppression"
    );
    let after_first = calls.load(Ordering::SeqCst);
    let res2 = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("live negative must serve clean miss");
    assert!(!res2.found, "resolution = {res2:?}, want a definitive miss");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        after_first,
        "live negative must suppress refetch"
    );
}
