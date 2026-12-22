# gogtty

An unofficial GOG client for the terminal. Install, update and play your GOG
games from a full-screen text interface, on any desktop or on a bare Linux
console without one.

gogtty is not affiliated with or endorsed by GOG sp. z o.o.

![Library](docs/images/library.png)
![Game page](docs/images/game.png)

The pictures show the demo mode with invented games.

## Features

- Library as grid or list with covers, search, filters and playtime
- Downloads that can be paused and survive a restart, updates that only fetch
  what changed, verify and repair, uninstall that keeps your own files
- Native Linux games and Windows games through GE-Proton and umu-launcher
- Cloud saves for Windows versions, with backups and a question on conflicts
- Achievements through [comet](https://github.com/imLinguin/comet)
- Store with search, prices, wishlist and GOG's real checkout page
- Time to beat on every game page: main story, with sides, 100%
- Links in descriptions open the linked game, or the page in a window
- Frame rate limit, resolution and mouse speed for every game
- Keyboard and mouse everywhere, covers through the Kitty graphics protocol
- On a console, every game gets its own gamescope. When it ends you are back
  in gogtty. While idle, only gogtty runs and uses no CPU time

`docs/STATUS.md` says what has been tested so far and how.

## Install

Needed: x86_64 Linux, Rust 1.92 or newer, GTK 3 and WebKitGTK 4.1. gamescope is
needed for games on a console. On Arch Linux:

    sudo pacman -S --needed rust pkgconf gtk3 webkit2gtk-4.1 gamescope

Then, as your normal user:

    ./install.sh

This builds gogtty and puts it into `~/.local`. `./install.sh --uninstall`
removes it again. Your games and settings stay.

## Use

    gogtty

The assistant helps with the first steps. Everything is reachable with the
arrow keys, Enter and Esc. Press `?` for all keys. `gogtty --demo` shows the
interface without network and account.

In a game or a GOG page, Super+Q closes the window and returns to gogtty. This
works in gamescope, which means always on a console. On a desktop, your window
manager's own shortcut applies. Alt+F4 is not used, because the Linux console
switches to tty4 with it.

### On a console

Log in on a console, for example with Ctrl+Alt+F3, and run `gogtty`. Being in
the `input` group adds two things: the mouse in gogtty itself, and Super+Q for
games that grab the whole keyboard.

    sudo usermod -aG input $USER

Covers are drawn into the framebuffer. That needs the `video` group:

    sudo usermod -aG video $USER

Without it, gogtty imitates the pictures with coloured blocks. Settings >
Pictures turns them off.

### Frame rate, resolution and mouse

Games are limited to the refresh rate of the monitor. On a console they also
get its full resolution and highest refresh rate. Change it on the game page
under Options.

- Windows games are limited through DXVK and VKD3D, which covers Direct3D 8 to
  12. Native games need MangoHud, or gamescope with a coarser limit.
- On a desktop, the game itself picks its resolution. Choosing one in the
  options, or a mouse speed other than 100%, starts the game in gamescope.
- The mouse speed affects games that capture the mouse, not a visible pointer.

## Your data

- To sign in with a phone, gogtty serves a small page in your home network while
  the QR code is on the screen, for 15 minutes at most. It passes GOG's one-time
  code on, never a password. The connection to it is not encrypted.
- You sign in on GOG's own page. gogtty never sees your password or card
  number. It stores a login token that only your user can read.
- The purchase happens on GOG's own checkout page. gogtty opens it and reloads
  your library afterwards. The browser window keeps its own cookies, so that you
  do not have to sign in for every purchase. Signing out deletes them.
- Proton, umu-launcher and comet come from their GitHub releases and are
  checked against the published SHA-256 digests. umu-launcher downloads the
  Steam Linux Runtime to `~/.local/share/umu` on the first start.

| Path | Content |
|---|---|
| `~/Games/gogtty` | games, can be changed |
| `~/.local/share/gogtty` | database, login, Proton, prefixes, save backups |
| `~/.cache/gogtty` | covers and logs |

## Limits

- GOG has no official API for clients. Things can break when GOG changes them.
- Friends are shown, chat is not supported.
- Native Linux versions have no cloud saves and no achievements.
- The bonus content and offline installers of a game are not offered.

## Development

    cargo test --workspace                                  # with a stand-in GOG server
    cargo test -p gog-core --test live -- --ignored         # real GOG, no account
    GOGTTY_TEST_DIR=/some/dir \
      cargo test -p gog-run --test live -- --ignored        # real Proton, 600 MB

`docs/PLAN.md` describes the architecture, `docs/CREDITS.md` which parts are
derived from other projects.

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE). Some files are derived from
heroic-gogdl and Heroic and are only certain to be usable under version 3, see
[docs/CREDITS.md](docs/CREDITS.md).
