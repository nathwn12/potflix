<p align="center">
  <img src="assets/icon.svg" width="120" alt="Potflix icon" />
</p>

<h1 align="center">Potflix</h1>

<p align="center"><strong>Show what PotPlayer is playing on your Discord profile, with matched artwork and episode details.</strong></p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows--64bit-2b3137?logo=Windows&logoColor=white" alt="Platform" />
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-green" alt="MIT" /></a>
</p>

<p align="center">
  <img src="assets/screenshot-card.png" width="420" alt="Potflix card for Dune: Part Two with its fetched poster, 2024 · Film · 2h 46m, and an empty Fix match search below" />
</p>

<p align="center">
  <img src="assets/screenshot-card-empty.png" width="420" alt="Potflix card in its initial empty state: nothing playing, no poster, and an empty Fix match search" />
</p>

<p align="center">
  <img src="assets/screenshot-settings.png" width="300" alt="Potflix settings window showing Discord connection, close to tray, run at startup, theme, and clear metadata" />
</p>

## Why Potflix

PotPlayer has no built-in way to show what it is playing on Discord. Potflix reads the playing title, matches it against a provider and publishes a Rich Presence card with the artwork and details.

- **Matched cards.** Poster, year, runtime or episode line appear when a provider finds the title.
- **One fix for a bad match.** Fix match searches again and applies the chosen result to the playing title.
- **Out of the way.** Closing the window parks the app in the tray; the gear opens Settings.
- **Your own app id.** Point it at your Discord application when you want your own name and artwork.

## Install

Download `Potflix-Setup-*.exe` from the [latest release](https://github.com/nathwn12/potflix/releases/latest) and run it. It installs for the current user with no admin prompt.

`potflix.exe` is the portable build: run it from any folder.

## Use it

Start PotPlayer and play something. Potflix shows `Watching <title>` on your Discord profile, with the poster, year, runtime, or episode line when a provider matches the title.

- **Fix match** opens the search when the automatic match is wrong; pick a result and apply it to the playing title.
- Closing the window parks the app in the tray; right-click the tray icon to open or exit.
- The gear icon in the title bar opens Settings.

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

The first builds `dist\potflix.exe` from the Rust workspace with `--locked`. The second runs clippy with warnings as errors, the workspace tests, the title-cleaner parity check against the frozen oracle, the build, and the headless `--selftest`.

## Status

**Unverified** — as-is, use at your own risk.

## Data sources and credits

Potflix is an unofficial app. It is not endorsed by PotPlayer, Discord, or any source below. All metadata and artwork belong to their respective owners.

| Source | Provides | Use in Potflix | Licence and attribution |
| --- | --- | --- | --- |
| [TVMaze](https://www.tvmaze.com/) | TV titles, episode tables, posters, summaries | Active provider and art fallback | API data is [CC BY-SA](https://www.tvmaze.com/api). Credit TVMaze and link back to it. |
| [AniList](https://anilist.co/) | Anime titles, episode lists, cover art | Active provider and art fallback | Public [GraphQL API](https://docs.anilist.co/). Follow the AniList terms for use limits. |
| [Tenrai](https://tenrai.org/) | Anime and manga catalogue data, cover art | Active provider and art fallback | Public [API](https://api.tenrai.org/faq). Credit is not required. Tenrai appreciates it. |
| [Kitsu](https://kitsu.io/) | Anime titles, episode counts, cover art | Active provider and art fallback | Public [JSON:API](https://hummingbird-me.github.io/api-docs/). Public GET endpoints need no key. No attribution duty stated. |
| [Cinemeta (Stremio)](https://cinemeta.strem.io/) | Movie and series catalog records, posters, summaries | Active provider and art fallback | Stremio addon. No separate attribution duty found. |
| [AnimeSchedule](https://animeschedule.net/) | Anime air times and schedule data | Active provider | Public API. Show a visible credit or link to AnimeSchedule.net. See the [API terms](https://animeschedule.net/api-terms-of-use). |
| [Bangumi](https://bgm.tv/) | Anime and live-TV subjects, cover art | Active art fallback | No attribution requirement found in the published [API docs](https://github.com/bangumi/api). |
| [ANN](https://www.animenewsnetwork.com/) | Anime names, episode counts, summaries, artwork | Active art fallback | List ANN as the source and link the relevant [Encyclopedia entry](https://www.animenewsnetwork.com/encyclopedia/api.php). |
| [EpisoDate](https://www.episodate.com/) | TV titles, episode tables, posters | Active art fallback | API data is [CC BY-SA](https://www.episodate.com/api). Credit EpisoDate.com with a link. |
| [IMDb](https://www.imdb.com/conditions/) | Title metadata for the active resolver chain | Active provider, not a poster source | IMDb permits data only from its datasets or with written consent. Direct GraphQL access is not a licensed route. The dataset terms require this statement: "Information courtesy of IMDb (<https://www.imdb.com>). Used with permission." That statement is not a claim of permission here. See the [data-use help page](https://help.imdb.com/article/imdb/general-information/can-i-use-imdb-data-in-my-software/G5JTRESSHJBBHTGX). The GraphQL endpoint returned HTTP 403 from this environment. No artwork relies on it. |

Jikan is [discontinued](https://jikan.moe/). JustWatch and LiveChart are not used. TMDB, OMDb, TheTVDB, Fanart.tv, Trakt, IMDb, Letterboxd, and iTunes are not used as keyless poster sources.

## Links

- [Issues](https://github.com/nathwn12/potflix/issues)
- [Releases](https://github.com/nathwn12/potflix/releases)
- [Release procedure](docs/RELEASE.md)
- [Third-party notices](THIRD-PARTY-NOTICES.md)
- [Upstream: PotPlayer-DiscordRPC by ayunami2000](https://github.com/ayunami2000/PotPlayer-DiscordRPC)
- [MIT](LICENSE)

<p align="center"><sub>Built by nathwn12</sub></p>
