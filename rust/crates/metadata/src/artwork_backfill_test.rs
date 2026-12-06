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

/// A 396-char signed Backblaze-style URL, mirroring live Kitsu id 50497
/// (`posterImage.original` with `Expires=900`).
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

/// A complete (episode + synopsis) winner, so the chain settles on it
/// immediately. The source is named `tvmaze` so it outranks the fakes and
/// every call counted below is the backfill itself.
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

/// The chain winner plus the providers it may backfill from. Counters are in
/// the same order as `extras`, so a test can prove which provider ran.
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

/// A signed TV winner with a Cinemeta hit: the TV rank runs, adopts that
/// cover, and the AniList provider (outside the TV rank) is never asked. The
/// persisted entry carries the adopted cover too.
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

/// Every rejection on the TV leg leaves the signed winner artwork untouched:
/// a miss, a different title, a different year, an absent cover, a dead
/// scheme, an oversized URL and a short signed URL.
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

/// A usable winner (short, unsigned http cover) makes no fallback call at all.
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

/// A provider error moves to the next ranked provider. The anime rank has
/// room for it: AniList (winner) -> Tenrai (error) -> Kitsu (cover).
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

/// The movie rank starts at Cinemeta (the winner's own source) and falls to
/// AniList; the winner identity stays unchanged.
#[test]
fn movie_rank_uses_anilist_after_cinemeta() {
    let dir = TempDir::new();
    let (_, res, calls) = run(
        &dir,
        movie_winner(signed_artwork()),
        vec![hit("anilist", WINNER_TITLE, STABLE_COVER, WINNER_YEAR)],
    );
    assert!(res.found && res.is_movie, "lookup = {res:?}");
    assert_eq!(res.artwork, STABLE_COVER);
    assert_eq!(
        calls[0].load(Ordering::SeqCst),
        2,
        "one AniList chain call plus one backfill"
    );
}

/// The alias rule from `chain_aliases` lets a franchise-head title lend its
/// cover to the full ` -Subtitle` winner title.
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

/// Three ranked extras is the hard bound: the anime provider list ends at
/// TVmaze, and a fourth, unranked provider is never consulted.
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
        // TVmaze also runs once in the chain before the AniList winner.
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

/// A cancelled scope stops the backfill before any extra provider is asked.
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
/// A resolver whose art-only list differs from its title chain. The dormant
/// fake is NOT in `sources`, so any call to it can only come from backfill.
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

const BANGUMI_COVER: &str = "https://p.sda1.dev/20/bangumi-large-cover.jpg";
const ANN_COVER: &str = "https://cdn.animenewsnetwork.com/thumbnails/fit200x200/encyc/A13-15.jpg";
const EPISODATE_COVER: &str = "https://static.episodate.com/images/tv-show/full/65859.jpg";

/// A dormant art source supplies the poster when the active chain has none,
/// without entering title resolution. The winner's title, year and identity
/// stay untouched; the dormant source is called exactly once.
#[test]
fn dormant_bangumi_supplies_art_without_joining_title_resolution() {
    let dir = TempDir::new();
    let winner = anime_winner(signed_artwork()).shared();
    let bangumi = hit("bangumi", WINNER_TITLE, BANGUMI_COVER, WINNER_YEAR);
    let calls = bangumi.counter();
    let resolver = resolver_with_art(
        &dir,
        vec![Arc::clone(&winner)],
        vec![Arc::clone(&winner), bangumi.shared()],
    );
    let q = beerus_query();
    let names: Vec<_> = resolver
        .ordered_sources(&q)
        .iter()
        .map(|s| s.name().to_string())
        .collect();
    assert!(!names.iter().any(|n| n == "bangumi"), "chain = {names:?}");

    let res = resolver
        .lookup_now(&Cancel::background(), &q)
        .expect("LookupNow");
    assert!(res.found, "lookup = {res:?}");
    assert_eq!(res.artwork, BANGUMI_COVER, "dormant Bangumi cover adopted");
    assert_eq!(res.series, WINNER_TITLE, "winner title unchanged");
    assert_eq!(res.year, WINNER_YEAR, "winner year unchanged");
    assert_eq!(calls.load(Ordering::SeqCst), 1, "one Bangumi art call");
}

/// The same dormancy rule for TV: EpisoDate is ranked between TVmaze and
/// Cinemeta, so it supplies a cover before Cinemeta is asked.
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

/// ANN sits after Bangumi and before TVmaze in the anime art rank: a usable
/// ANN cover wins and TVmaze is never asked.
#[test]
fn ann_art_rank_precedes_tvmaze() {
    let dir = TempDir::new();
    let winner = anime_winner(signed_artwork()).shared();
    let bangumi = FakeSource::new("bangumi");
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
            bangumi.shared(),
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

/// Five extras is the hard bound even with every art-only source present:
/// the unranked Cinemeta cover behind the anime rank is never consulted.
#[test]
fn art_attempts_stay_bounded_with_all_dormant_sources() {
    let dir = TempDir::new();
    let winner = anime_winner(signed_artwork()).shared();
    let tenrai = FakeSource::new("tenrai");
    let kitsu = FakeSource::new("kitsu");
    let bangumi = FakeSource::new("bangumi");
    let ann = FakeSource::new("ann");
    let tvmaze = FakeSource::new("tvmaze");
    let cinemeta = hit("cinemeta", WINNER_TITLE, SECOND_COVER, WINNER_YEAR);
    let counters = [
        tenrai.counter(),
        kitsu.counter(),
        bangumi.counter(),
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
            bangumi.shared(),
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
    for (i, counter) in counters.iter().take(5).enumerate() {
        assert_eq!(
            counter.load(Ordering::SeqCst),
            1,
            "ranked extra {i} ran once"
        );
    }
    assert_eq!(
        counters[5].load(Ordering::SeqCst),
        0,
        "unranked Cinemeta never ran"
    );
}

/// Cancellation still ends the art walk before a dormant source is asked.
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
