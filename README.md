<div align="center">

<img src="assets/gogtty.svg" width="96" alt="">

# gogtty

**Your GOG library in the terminal: on any Linux desktop, on a bare console, and on Windows.**

[Install](#install) · [Use](#use) · [Your data](#your-data) · [Troubleshooting](#troubleshooting) · [Development](#development)

![The library in kitty](docs/images/desktop-library.jpg)

</div>

gogtty is an **unofficial** GOG client with a full-screen text interface. It
installs, updates and starts your games, shows the store and keeps track of your
wishlist. It needs no display manager and no desktop: on a console, every game
gets its own [gamescope](https://github.com/ValveSoftware/gamescope), and when
the game ends you are back in gogtty. On Windows it is a single file that runs in
Windows Terminal.

It is not affiliated with or endorsed by GOG sp. z o.o.

## Features

**Play**

- Native Linux games, and Windows games through GE-Proton and umu-launcher. On
  Windows, games start directly
- Frame rate limit, resolution and mouse speed for every game, on Linux. The
  default is the maximum of your monitor
- Cloud saves for Windows versions, with backups and a question on conflicts
- Achievements through [comet](https://github.com/imLinguin/comet)
- Playtime counts while you play, also offline. GOG gets it as soon as there is a
  connection
- Friends on GOG see what you play while a game runs. Settings > Games turns it
  off

**Manage**

- Library as grid or list with search, filters, sorting and playtime
- Downloads that can be paused and survive a restart
- Updates that only fetch what changed, verify and repair
- Uninstall that keeps your own files

**Discover**

- Store with search, prices, wishlist and GOG's own checkout page
- Time to beat: main story, with sides, 100%
- Links in descriptions open the linked game or page

**Friends**

- Chat with friends, with new messages and a counter for unread ones as they
  arrive
- Find people by their GOG name, send, cancel, accept and decline friend requests
- Profiles like on gog.com: picture, numbers, recently played games,
  achievements, activity, games and friends, as far as they are visible
- Sort the games of a friend, see which ones you share
- Who is online and what they play

**Feel at home in the terminal**

- Keyboard and mouse everywhere
- Real covers in terminals with the Kitty graphics protocol and on the console,
  coloured blocks everywhere else
- Sign in on this computer, or with a phone and a QR code
- While idle, only gogtty runs and uses no CPU time

## Pictures

On a bare console, without any desktop. The covers are drawn straight into the
framebuffer:

![The library on a Linux console](docs/images/console-library.jpg)

| | |
|---|---|
| ![Game page on a console](docs/images/console-game.jpg) Game page on a console | ![Game page in kitty](docs/images/desktop-game.jpg) Game page in kitty |
| ![Store](docs/images/desktop-store.jpg) Store | ![Options of a game](docs/images/desktop-options.jpg) Options of a game |
| ![Settings](docs/images/desktop-settings.jpg) Settings | ![Store on a console](docs/images/console-store.jpg) Store on a console |

Friends, with the made-up people and games of `gogtty --demo`:

| | |
|---|---|
| ![Chat with a friend](docs/images/desktop-chat.png) Chat | ![Profile of a friend](docs/images/desktop-profile.png) Profile |
| ![Friends and requests](docs/images/desktop-friends.png) Friends and requests | ![Games of a friend, sorted by playtime](docs/images/desktop-friend-games.png) Games of a friend, sorted |

Names and folders are blurred in the other pictures. Covers and screenshots of the games belong to
their owners. gogtty does not contain them, it loads them from GOG.

## Install

gogtty runs on Linux and Windows on x86_64.

### Windows

Windows 10 or 11:

1. Download [gogtty.exe](https://github.com/Pheonix6472/gogtty/releases/latest/download/gogtty.exe)
   and put it wherever you like. There is nothing to install.
2. Open it, best in Windows Terminal. Windows 11 has it, for Windows 10 it is in
   the Microsoft Store.

The file is not signed, so Windows warns about an unknown publisher at the first
start: More info > Run anyway. To check the download, compare its SHA-256 digest
with the one on the [page of the release](https://github.com/Pheonix6472/gogtty/releases/latest):

```powershell
Get-FileHash gogtty.exe
```

GOG's sign-in page needs the WebView2 runtime, which Windows 11 and up-to-date
Windows 10 have. To update gogtty, replace the file.

### Linux

If you used `./install.sh` before, run `./install.sh --uninstall` first.
Otherwise the old copy in `~/.local/bin` starts instead of the package. Your
games and settings stay.

Add the package source once. After that, gogtty is updated together with the
rest of your system, there is nothing to download by hand.

#### Arch Linux

```sh
curl -fsSLo /tmp/gogtty.asc https://pheonix6472.github.io/gogtty/gogtty.asc
sudo pacman-key --add /tmp/gogtty.asc
sudo pacman-key --lsign-key gogtty
printf '\n[gogtty]\nServer = https://pheonix6472.github.io/gogtty/arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu gogtty
```

**Planned:** a package on the AUR. It is ready in
[packaging/aur](packaging/aur/PKGBUILD) and waits for the AUR to accept new
accounts again.

#### Debian, Ubuntu

Debian 12, Ubuntu 22.04 or newer:

```sh
sudo curl -fsSLo /etc/apt/sources.list.d/gogtty.sources https://pheonix6472.github.io/gogtty/gogtty.sources
sudo apt update
sudo apt install gogtty
```

Debian 13, Ubuntu 22.04 and Ubuntu 24.04 have no gamescope. Without it, gogtty
works on a desktop, but cannot start games on a console.

#### Fedora

```sh
sudo curl -fsSLo /etc/yum.repos.d/gogtty.repo https://pheonix6472.github.io/gogtty/gogtty.repo
sudo dnf install gogtty
```

#### openSUSE Tumbleweed

```sh
sudo zypper addrepo https://pheonix6472.github.io/gogtty/gogtty.repo
sudo zypper install gogtty
```

#### NixOS

Try it without installing. The first start builds it, which takes a few minutes:

```sh
nix run github:Pheonix6472/gogtty
```

To install it, add the flake to yours. Updates come with `nix flake update`.

```nix
{
  inputs.gogtty.url = "github:Pheonix6472/gogtty";
  inputs.gogtty.inputs.nixpkgs.follows = "nixpkgs";

  # in the configuration of the system, with inputs in specialArgs
  environment.systemPackages = [ inputs.gogtty.packages.x86_64-linux.default ];
}
```

gamescope, MangoHud and umu-launcher come with it. Native games run in an
environment with the usual folders and libraries, because NixOS has none.

#### From source

| Needed | For |
|---|---|
| Rust 1.92 or newer, pkgconf | building |
| GTK 3, WebKitGTK 4.1 | GOG's sign-in and checkout pages |
| gamescope | games on a console, optional on a desktop |
| MangoHud | optional, exact frame limit for native games |

```sh
git clone https://github.com/Pheonix6472/gogtty.git
cd gogtty
./install.sh
```

This builds gogtty and puts it into `~/.local`. If something is missing, it names
the packages to install.

To update, run this in the same folder. It only fetches the changes, there is no
need to clone again:

```sh
git pull && ./install.sh
```

`./install.sh --uninstall` removes the program. Your games and settings stay.

### What has been tested

gogtty is developed and used on Arch Linux. On the other distributions, only
installing and starting it has been tested, not playing. On Windows, everything
but a real account and a real game has been tested, see
[docs/STATUS.md](docs/STATUS.md). Reports are welcome.

## Use

```sh
gogtty          # start
gogtty --demo   # look around without network and account
```

An assistant helps with the first steps: sign in, choose a folder, and on Linux
download the tools for Windows games (about 600 MB).

| Key | Action |
|---|---|
| Arrow keys | move around, also into the sidebar |
| Enter / Esc | open / back |
| `/` | search |
| `1` to `6`, Tab | switch the page |
| `s` | sort the library, the store or the games of a friend |
| `m` or right click | menu of the selected game |
| `r` | reload |
| `?` | all keys |
| `q` | quit |
| in a chat | all keys go to the message, Enter sends it, Esc leaves the field |
| **Super+Q** | close a game or a GOG page, press again to force it |

Super+Q works in gamescope, which means always on a console. On a desktop, your
window manager's own shortcut applies, on Windows Alt+F4. gogtty itself does not
use Alt+F4, because the Linux console switches to tty4 with it.

### On Windows

- Some games need things such as DirectX or an entry in the registry. gogtty sets
  them up before the first start, and Windows asks for permission.
- When you sign in with a phone, the Windows firewall asks whether gogtty may use
  the network. Allow it for private networks.
- Without Windows Terminal, some signs look simpler.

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

This section is about Linux. On Windows, use the settings of the game or of the
graphics driver.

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
- While you are signed in, gogtty stays connected to GOG to receive messages and
  friend requests. It does not report you as online to GOG. Messages are not
  stored on your computer.
- GOG shows many profiles only to visitors who are signed in on its website, even
  your own. For that, choose "Sign in on gog.com" on a profile. gogtty then takes
  the session of gog.com over from the window, stores it like the login token and
  sends it to www.gog.com only. Signing out deletes it.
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

On Windows, games are in `%USERPROFILE%\Games\gogtty` and everything else is in
`%LOCALAPPDATA%\gogtty`. The login token is protected by the access rights of
your user folder there.

## Troubleshooting

- **The sign-in window stays white or hangs:** choose "Use a browser on another
  device" instead.
- **The sign-in window does not open on Windows:** install the
  [WebView2 runtime](https://developer.microsoft.com/microsoft-edge/webview2/),
  or sign in with another device.
- **The phone cannot open the page:** phone and computer have to be in the same
  network. A VPN or a firewall can block the connection. F2 shows a way without
  the page.
- **The screen stays black on a console:** press Super+Q twice, or change to
  another console and run `pkill gamescope`. Settings > Screen lets you choose
  another monitor.
- **Broken covers on a console:** turn off Settings > Pictures.
- **A game does not start:** its log is in the menu of the game (`m`). All logs
  are in `~/.cache/gogtty`, on Windows in `%LOCALAPPDATA%\gogtty\cache`. Look through them for personal data before you post
  them in an issue.

## Limits

- GOG has no official API for clients. Things can break when GOG changes them.
- The chat is for text between two people. Groups are not shown.
- Native Linux versions have no cloud saves and no achievements.
- The bonus content and offline installers of a game are not offered.

## Development

```sh
cargo test --workspace                                  # with a stand-in GOG server
cargo clippy --workspace --all-targets --features gog-run/browser -- -D warnings
cargo test -p gog-core --test live -- --ignored         # real GOG, no account
GOGTTY_TEST_DIR=/some/dir \
  cargo test -p gog-run --test live -- --ignored        # real Proton, 600 MB
```

On Windows, Rust and the C++ build tools of Visual Studio are enough.
`cargo build --release -p gog-tui` makes `target\release\gogtty.exe`.

| Crate | Content |
|---|---|
| `gog-core` | sign-in, API, downloads, cloud saves, database |
| `gog-run` | gamescope, Proton, comet, browser window |
| `gog-tui` | interface and entry point |

- [docs/PLAN.md](docs/PLAN.md): architecture
- [docs/STATUS.md](docs/STATUS.md): what has been tested and how
- [docs/RELEASE.md](docs/RELEASE.md): how a new version is published
- [docs/CREDITS.md](docs/CREDITS.md): which parts are derived from other projects

Most of the code was written with Claude Code.

## Thanks

To the people behind [heroic-gogdl and Heroic](https://github.com/Heroic-Games-Launcher),
[comet](https://github.com/imLinguin/comet),
[lgogdownloader](https://github.com/Sude-/lgogdownloader),
[wyvern](https://github.com/nicohman/wyvern),
[gogapidocs](https://github.com/Yepoleb/gogapidocs),
[umu-launcher](https://github.com/Open-Wine-Components/umu-launcher) and
[GE-Proton](https://github.com/GloriousEggroll/proton-ge-custom).

## Licence

GPL-3.0-or-later, see [LICENSE](LICENSE). Some files are derived from
heroic-gogdl and Heroic and are only certain to be usable under version 3, see
[docs/CREDITS.md](docs/CREDITS.md).
