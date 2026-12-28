# Sources and licences

gogtty is licensed GPL-3.0-or-later. The projects below were read as references
in December 2026. None of their code was executed.

| Project | Licence | Commit | Use in gogtty |
|---|---|---|---|
| [heroic-gogdl](https://github.com/Heroic-Games-Launcher/heroic-gogdl) | GPL-3 | `b635e93` | Ported to Rust, see below |
| [HeroicGamesLauncher](https://github.com/Heroic-Games-Launcher/HeroicGamesLauncher) | GPL-3.0 | main, 2026-12-22 | Ported: prefix setup steps, save path variables |
| [comet](https://github.com/imLinguin/comet) | Apache-2.0 | `46c9152` | External program, downloaded from its releases. Endpoint for achievements, order of messages for live news |
| [lgogdownloader](https://github.com/Sude-/lgogdownloader) | WTFPL | `c74dcd3` | Endpoint reference |
| [wyvern](https://github.com/nicohman/wyvern) | GPL-3.0 | default branch | Endpoint reference |
| [gogapidocs](https://github.com/Yepoleb/gogapidocs) | CC-BY-SA-4.0 | `f2af1e3` | API documentation, no text copied |
| [gog_protocols](https://github.com/Yepoleb/gog_protocols) | CC0-1.0 | `923e8a0` | Field numbers of the messages for live news, no text copied |
| [umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) | GPL-3.0 | 1.4.4 | External program, downloaded from its releases |
| [GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom) | mixed | latest | External program, downloaded from its releases |

## Derived files

| gogtty | Derived from |
|---|---|
| `gog-core/src/auth.rs` | gogdl `auth.py` (token flow, client id) |
| `gog-core/src/manifest/v2.rs` | gogdl `dl/objects/v2.py`, `dl/managers/v2.py` |
| `gog-core/src/manifest/v1.rs` | gogdl `dl/objects/v1.py`, `dl/managers/v1.py` |
| `gog-core/src/manifest/linux.rs` | gogdl `dl/objects/linux.py`, `dl/managers/linux.py` |
| `gog-core/src/links.rs` | gogdl `dl/dl_utils.py`, `dl/workers/task_executor.py` |
| `gog-core/src/saves.rs` | gogdl `saves.py` (protocol), Heroic `save_sync.ts` (variables) |
| `gog-run/src/setup.rs` | Heroic `storeManagers/gog/setup.ts` |
| `gog-run/src/task.rs` | gogdl `launch.py` (play task selection) |

The routes for chat and friend requests were found in the scripts of gog.com and
in the text of GOG's Galaxy SDK library. No code was taken from either. The
requests for playtime and online status are those of Heroic's
`storeManagers/gog/library.ts` and `presence.ts`.

The download engine, the three-way save comparison, the session supervisor and
the UI were written for gogtty.

gogdl's metadata says "GPL-3" without "or later". The derived files above are
therefore only certain to be usable under GPL version 3. The other files are
GPL-3.0-or-later.

## Names

GOG and GOG GALAXY are trademarks of GOG sp. z o.o. gogtty uses neither their
logo nor their artwork in the program. Covers are loaded from GOG at runtime.
