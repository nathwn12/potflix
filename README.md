<p align="center">
  <img src="assets/icon.svg" width="120" alt="Potflix icon" />
</p>

<h1 align="center">Potflix</h1>

<p align="center"><strong>Show what PotPlayer is playing on your Discord profile, with matched artwork and episode details.</strong></p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT" /></a>
  <img src="https://img.shields.io/badge/language-Rust-orange?logo=rust&logoColor=white" alt="Rust" />
  <img src="https://img.shields.io/badge/platform-Windows--64bit-2b3137?logo=Windows&logoColor=white" alt="Platform" />
  <a href="https://github.com/nathwn12/potflix/actions/workflows/ci.yml"><img src="https://github.com/nathwn12/potflix/actions/workflows/ci.yml/badge.svg" alt="CI" /></a>
</p>

<p align="center"><a href="#quick-start">Quick Start</a> · <a href="#why-potflix">Why Potflix</a> · <a href="#features">Features</a> · <a href="#install">Install</a> · <a href="#configure-it">Configure</a> · <a href="#requirements">Requirements</a> · <a href="#development">Development</a> · <a href="#data-sources-and-attribution">Data Sources</a> · <a href="#troubleshooting">Troubleshooting</a> · <a href="#license">License</a></p>

<p align="center">
  <img src="assets/screenshot-card.png" width="462" alt="Potflix card for Dune: Part Two (2024), a film whose header shows the year, kind, and runtime, with a search field and results below and the full version label in the status bar" />
</p>

## Quick Start

1. Download `Potflix-Setup-*.exe` from the [latest release](https://github.com/nathwn12/potflix/releases/latest) and run it — it installs for the current user with no admin prompt. (`potflix.exe` is the portable build: run it from any folder.)
2. Start PotPlayer and play something, with the Discord desktop app running and signed in.
3. Potflix shows `Watching <title>` on your Discord profile, with the poster, year, runtime, or episode line when a provider matches the title.

Wrong match? Pick a result in the results list, open **Not this one? Open advanced match**, and apply it to the playing title. The tray menu keeps the same entry.

## Why Potflix

PotPlayer has no built-in way to show what it is playing on Discord. Potflix reads the playing title, matches it against a provider and publishes a Rich Presence card with the artwork and details.

| Problem | Solution |
| --- | --- |
| Discord shows nothing, or a bare title, while PotPlayer plays | Potflix publishes a Rich Presence card with poster, year, runtime or episode line |
| The automatic match picked the wrong title | Search again, pick the right result, apply it to the playing title — one fix |
| A full window always in the way | Closing the window parks the app in the tray; the gear opens Settings |
| Someone else's app name on your profile | Point it at your own Discord application id for your own name and artwork |

## Features

- **Matched cards.** Poster, year, runtime or episode line appear when a provider finds the title.
- **One fix for a bad match.** Search again, pick the chosen result, and apply it to the playing title.
- **Out of the way.** Closing the window parks the app in the tray; the gear opens Settings.
- **Your own app id.** Point it at your Discord application when you want your own name and artwork.
- **Multiple metadata providers** for TV, movies and anime, with artwork fallbacks between them — see [Data sources](#data-sources-and-attribution).

## How it works

Potflix reads what PotPlayer is playing, cleans the title, matches it against the provider chain, caches the result, and publishes it to Discord Rich Presence. Closing the window parks the app in the tray; right-click the tray icon to open or exit. The gear icon in the title bar opens Settings. Title metadata is cached for up to 30 days; saved search answers persist on disk until you clear them. Potflix operates no server that stores provider data and collects no usage data.

## Install

Download `Potflix-Setup-*.exe` from the [latest release](https://github.com/nathwn12/potflix/releases/latest) and run it. It installs for the current user with no admin prompt.

`potflix.exe` is the portable build: run it from any folder.

## Configure it

| Setting | Default | Notes |
| --- | --- | --- |
| Discord connection | On | Session toggle; back on at the next launch |
| Close to tray | On | Session toggle; back on at the next launch |
| Run at startup | Off | Adds a per-user startup entry |
| Theme | AMOLED | AMOLED or Dark |
| Scan speed | Turbo | Turbo, Balanced, or Gentle provider rate |
| Library folders | None | Watched media folders |
| Card lines | Per kind | Details and State presets for series and movies |

Use your own Discord application id for your own app name and artwork. The environment variable wins over `client-id.txt` and `config.properties`:

```powershell
$env:POTFLIX_CLIENT_ID = "123456789012345678"
.\potflix.exe
```

To keep the id, put it in `client-id.txt` beside `potflix.exe`. Resolution order is the env var, then the files beside the exe, then the files in the current directory, with `client-id.txt` before `config.properties` in each.

## Requirements

- Windows, 64-bit
- PotPlayer running with media playing
- The Discord desktop app running and signed in
- To build: a stable Rust toolchain with `cargo`, and PowerShell

## Development

```powershell
powershell -ExecutionPolicy Bypass -File tools\rust-build.ps1
powershell -ExecutionPolicy Bypass -File tools\check.ps1 -Build -Selftest
```

> Optional: Whizzler is a drop-in cargo replacement using the same Cargo.toml/lock (per-build revert with `--codegen llvm` or plain cargo). Run in `rust/`: `whizzler +nightly-2026-11-13 build --release`.

The first builds `dist\potflix.exe` from the Rust workspace with `--locked`. The second runs clippy with warnings as errors, the workspace tests, the title-cleaner parity check against the frozen oracle, the build, and the headless `--selftest`.

The build gate proves wiring and the title cleaner, not feature-level behaviour against live PotPlayer and Discord (see `docs\history\RUST-PORT.md`).

### Data sources and attribution

Potflix is an unofficial app. It is not endorsed by PotPlayer, Discord, or any source below. All metadata and artwork belong to their respective owners.

| Source | Provides | Use in Potflix | Notes |
| --- | --- | --- | --- |
| [TVMaze](https://www.tvmaze.com/) | TV titles, episode tables, posters, summaries | Active provider and art fallback | Public API. No key required. |
| [AniList](https://anilist.co/) | Anime titles, episode lists, cover art | Active provider and art fallback | Public GraphQL API. Rate limits apply. |
| [Tenrai](https://tenrai.org/) | Anime and manga catalogue data, cover art | Active provider and art fallback | Public API. |
| [Kitsu](https://kitsu.io/) | Anime titles, episode counts, cover art | Active provider and art fallback | Public JSON:API. Public GET endpoints need no key. |
| [Cinemeta (Stremio)](https://cinemeta.strem.io/) | Movie and series catalog records, posters, summaries | Active provider and art fallback | Stremio catalog addon. |
| [AnimeSchedule](https://animeschedule.net/) | Anime air times and schedule data | Active provider | Public API. |
| [Bangumi](https://bgm.tv/) | Anime and live-TV subject search | Manual search only | Public API. |
| [ANN](https://www.animenewsnetwork.com/) | Anime names, episode counts, summaries, artwork | Active art fallback | Public Encyclopedia API. |
| [EpisoDate](https://www.episodate.com/) | TV titles, episode tables, posters | Active art fallback | Public API. |
| [IMDb](https://www.imdb.com/) | Title metadata for the active resolver chain | Active provider, not a poster source | GraphQL endpoint returned HTTP 403 from this environment. No artwork relies on it. |

Jikan is [discontinued](https://jikan.moe/). JustWatch and LiveChart are not used. TMDB, OMDb, TheTVDB, Fanart.tv, Trakt, IMDb, Letterboxd, and iTunes are not used as keyless poster sources.

Licence terms, required credit, and terms links live only in [Third-party notices](THIRD-PARTY-NOTICES.md).

Potflix is a free, non-commercial project. This statement grants no rights and replaces no provider agreement.

Potflix is not affiliated with any provider.

Request a correction or removal through the [issue tracker](https://github.com/nathwn12/potflix/issues).

## Troubleshooting

| Symptom | Fix |
| --- | --- |
| Nothing shows on Discord | Check the Discord desktop app is running and signed in, PotPlayer is playing media, and the Discord connection toggle in Settings is on |
| The card matched the wrong title | Pick a result in the results list, open **Not this one? Open advanced match**, and apply it to the playing title |
| The window is gone but the app is running | It parked in the tray on close; right-click the tray icon to open or exit |
| You want your own app name and artwork | Set your Discord application id via `POTFLIX_CLIENT_ID` or `client-id.txt` beside the exe |

## License

MIT. See [LICENSE](LICENSE) and [Third-party notices](THIRD-PARTY-NOTICES.md) for provider terms.

## Status

**Unverified** — as-is, use at your own risk.

## Links

- [Issues](https://github.com/nathwn12/potflix/issues)
- [Releases](https://github.com/nathwn12/potflix/releases)
- [Release procedure](docs/RELEASE.md)
- [Third-party notices](THIRD-PARTY-NOTICES.md)
- [Upstream: PotPlayer-DiscordRPC by ayunami2000](https://github.com/ayunami2000/PotPlayer-DiscordRPC)
- [MIT licence](LICENSE)

<p align="center"><sub>Built by nathwn12</sub></p>