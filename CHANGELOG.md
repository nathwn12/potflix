# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

- README screenshot, alt text, and status now match the current interface.
- Releases publish to one fixed-tag `latest` release, overwritten in place (see `docs/RELEASE.md`).

## [1.5.1] - 2026-12-26

- Fixed blank poster boxes in search rows and the selected preview: a Cinemeta catalog row now carries its own large-variant poster, so the card is never art-less before the details fetch lands.
- Fixed the movie card ignoring the state presets: the note now rides the poster hover tooltip (word-trimmed to 128 units), and the movie default state line is short metadata (Genres · Runtime); the Designer Synopsis field continues to gate all note text (no note anywhere with it off).
- Movie filenames with Extended, Extended Cut, Extended Edition or Extended Version now match the base title and year, including Rango (2011).
- Movie matching uses PotPlayer duration to distinguish namesakes and separate their cached results. Manual corrections still win.
- Potflix checks the active movie poster in the background even with the picker closed. Missing or corrupt images trigger fallback. Conflicting runtimes and catalog IDs disqualify replacement art.
- Fixed the wrong-film winner for a popular release: JustWatch now leads the movie chain and carries a real popularity order, race results settle on the highest-ranked source instead of whoever answered first, and the picker ranks an exact title plus exact year above lookalikes (Obsession (2026) now wins over a 35-minute film of the same name).
- Fixed a poster link that loads nothing and never recovers: an artwork URL that answers 404 for a stored record now demotes that record, and the movie fallback chain (JustWatch, Wikipedia, Cinemeta, AniList) fetches a working poster instead of retrying the dead URL every second.
- Cache supersede: a cache written by any build before 1.5.1 is discarded and rebuilt from scratch (record schema 9 → 10, search-cache version 2 → 3). Saved corrections in `overrides.json` are not cache and carry over.
- A catalog that answers 401/403/410/451 is skipped for 30 minutes instead of being retried on every keystroke.

Dev builds only:

- A build carrying `potflix-fresh-install.txt` beside the exe keeps all state in `potflix-data` in its own folder, starts empty, and clears its own cache on each launch, so a test build can never touch the installed build's settings or caches.

Tooling, not part of the app fix:

- `tools/rust-test.ps1` selected every testable artifact, so the plain `titleclean` CLI was executed as a test harness and its `usage:` error was read as a failed test; it now selects only artifacts compiled as harnesses (`profile.test`). The CLI stays covered by the titleclean parity step in `tools\check.ps1`.
- Build speed: the release profile now uses `lto = false`, `codegen-units = 32` and `incremental = true` (a one-file edit rebuilds in ~2 s instead of ~49 s), `rust/.cargo/config.toml` caps rustc at 8 jobs so the desktop stays responsive, and the old fat-LTO single-unit build moved to `--profile dist` (`tools/rust-build.ps1 -Dist`) for release artifacts.

## [1.5.0] - 2026-12-14

- Settings gains Add folder, Scan now, and Gentle/Balanced/Turbo scan speeds; one search entry point at rest with advanced match inside results and the tray menu.
- Faster self-test and poll path (shorter waits, throttled latch re-reads, no redundant prefetch for unchanged titles); release builds use fat LTO with stripped symbols.
- Fixed status-bar clipping, installer same-version reinstall, and segmented-control selection treatment.

## [1.4.0] - 2026-12-09

- Racing resolver (first usable provider wins), async artwork backfill, title-similarity candidate ranking, keyboard-operable folder buttons, automated tagged release workflow.
- Cache, HTTP retry/redirect, artwork URL-safety, settings-toggle, store-corruption, and DPI handling hardened; toolchain pinned to 1.99.0, windows-sys 0.101; Dependabot auto-merge removed.
- Parser fixes for seasonal and CJK titles; installer uses RestartManager and refuses downgrades.

## [1.3.3] - 2026-12-08

- Status bar shows the full version label including patch number.

## [1.3.2] - 2026-12-08

- Title parsing fixes: native-script titles keep their letters, numeric sequels and `Episode N` words no longer steal the title, season packs resolve as one series card, folder years handled by form.

## [1.3.1] - 2026-12-08

- Bangumi added to manual Fix match search (subject episodes and cover; stays out of automatic matching); licence facts centralized in `THIRD-PARTY-NOTICES.md`.
- Retry waits bounded by the HTTP total deadline; Bangumi search reads the v0 subject API.

## [1.3.0] - 2026-12-06

- Bangumi, ANN, and EpisoDate as art-only fallbacks with ranked artwork tries; Cinemeta posters request the large variant; tray Credits item and README source-credits table added.
- Fixed AnimeSchedule artwork CDN prefix and media-type classification, Cinemeta WebP decode failures, and cache loss on transient decode errors.

## [1.2.2] - 2026-11-13

- Current-window README screenshots; result thumbnails unified to one cover-crop shape; version painted in every status bar; wide card runtime restored.
- Fix match seeds names without extensions; Clear metadata also drops saved search answers; closing without a tray icon exits instead of hiding.

## [1.2.1] - 2026-11-04

- Test gate prebuilds test binaries once and runs them concurrently per package (`tools/rust-test.ps1`); icon renderer centers the P bowl arc.
- Unified movie/TV/anime search ranking; resolver prefers exact titles with local evidence breaking ties.

## [1.2.0] - 2026-11-03

- One universal search (scope row removed); poster thumbnails on results, artwork always on; settled-card line rules per kind; Settings reduced to five rows with an honest presence chip.
- Version lives once in `rust/Cargo.toml` and flows to exe VERSIONINFO and `APP_VERSION`; CI mirrors the local gate.
- Fixed config-path writes in tests, single-file correction latching, and trailing-year identity gating.

## [1.1.0] - 2026-10-19

- Manual Fix match picker with resolver pre-fill, scoped latching (file/season/show) stored in `overrides.json`, Refresh/Change/Use-automatic actions; folder-list keyboard navigation; `tools/live-check.ps1` end-to-end clear check.
- Card line defaults per kind with synopsis available via preset or hover; repair report carries app version and counts pinned entries.
- Rust port: the app is now a Cargo workspace under `rust/` (one crate per former Go package, frozen titleclean parity oracle in `rust/parity-golden.sha256`, `--locked` builds, `tools/check.ps1` gate); Go and Java trees retired.
- Original Go tray app foundation: store, library scan/index, metadata cache and catch-up, scan-speed profiles, installer, and diagnostic CLIs.
