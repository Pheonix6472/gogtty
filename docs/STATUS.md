# Status

Last update: 2026-12-25. All eight phases are implemented. The maintainer uses
gogtty with a real account, on a desktop and on a console, and reports that it
works. That includes the chat, but not everything about friends yet. The lists
below are about the tests made during development.

| Phase | State |
|---|---|
| 1 Plan | done |
| 2 Workspace and TUI | done |
| 3 Login and library | done |
| 4 Download, verify, update, uninstall | done |
| 5 Launching | done |
| 6 Cloud saves and achievements | done |
| 7 Store, wishlist, purchase | done |
| 8 Polish, README, install script | done |
| 9 Windows | done, not yet used with a real account |

## Tested against the real thing

- Library, game pages and friends with a real account, in kitty and on a real
  console with covers in the framebuffer (the pictures in the README, except
  those of friends, which show the demo in kitty)
- GOG store: catalogue, sorting, search, prices, details, covers
- Manifests of two real games, save locations
- A real download from GOG's CDN (DOSBox), including damage and repair
- GE-Proton, umu-launcher and comet downloaded with checksum, DOSBox started
  through setup steps, umu, Proton, supervisor and headless gamescope
- comet starts, listens and stops. It had no valid login in this test
- Achievements of a Windows game with a real account, unlocked and uploaded
  through comet
- Playtime reported with a real account, GOG accepted it
- GOG's login and checkout pages render in `gogtty-browser` (nothing entered)
- Kitty graphics in kitty
- Idle: no CPU time in 20 seconds, 13 MB of memory, no child processes. Also no
  CPU time while connected for live news (debug build, local server)
- `install.sh` into a separate directory
- Packages in fresh containers, installed and started: Arch Linux, Debian 12 and
  13, Ubuntu 22.04, 24.04 and 26.04, Fedora 45, openSUSE Tumbleweed. No game was
  played there
- The package sources for pacman, apt, dnf and zypper in the same containers.
  From a local server: install, update to a newer version, refuse a changed
  list. From the real address: install 0.1.0 with the commands in the README
- The release workflow on GitHub, with 0.1.0 and without the AUR
- The Nix package in a container: gogtty starts, and comet runs in the
  environment for foreign programs. Not tried on a real NixOS
- Time to beat and links in descriptions with the real store
- The QR code for signing in, read by zbarimg
- Frame limit with MangoHud and vkcube in headless gamescope: 30 set, 29
  measured. Proton passes the limit on to DXVK
- Resolutions and refresh rates of the connected monitors
- The website sign-in page that comes before the checkout, signed out
- Reading a public profile, without an account
- The answers with friends, chats and open requests of a real account
- Signing in on gog.com for profiles, with a real account
- The same window signed out: after an error page of the website it stays open
  and shows the home page
- The server for live news: connection and answer to a wrong token

## Tested with stand-ins

- Pictures on a console: written to an ordinary file instead of `/dev/fb0`
- The games of a friend. With a real account only a hidden profile was tried
- Chat with history, unread messages, live news and the way without them, friend
  requests, who is online (local server that imitates GOG). The formats come
  from GOG's website and SDK
- Profiles that need the session of gog.com, from the button to the end of the
  session (same server, a script in place of the browser)
- `gogtty-browser` waiting for that session: normal and slow sign-in, an error
  page, a sign-in on the website itself, checkout (stand-in for gog.com with its
  own certificate, without network)
- Signing in with a phone: page, wrong and right codes, closing again
- Mouse speed per game: arrives in the gamescope command line
- Whole life of a game in a pseudo-terminal: login by pasted address, install,
  play, repair, update, offline start, uninstall, sign out (local server that
  imitates GOG)
- Playtime: counted while a game runs, without a network and after gogtty was
  closed, and reported at the next start with a connection (same server). The
  request is the one Heroic uses
- The online status with the running game, and its end (same server)
- Cloud saves between two machines including a conflict (same server)
- Console path with a script in place of gamescope: terminal is released and
  taken back
- Super+Q on a private Xwayland: normal window, frozen window, program without a
  window. Key presses were simulated

## Windows

Tried on Windows Server 2025, on the computers of GitHub:

- All tests that do not need Linux, with the interface in a real pseudo-terminal:
  sign in, install, play, repair, update, uninstall, sign out (local server that
  imitates GOG, a small program in place of the game)
- The sign-in page of GOG and the home page of gog.com in the WebView2 window,
  nothing entered. The window hands the code over and closes
- The demo in the old console window
- `gogtty.exe` needs only libraries that are part of Windows

Not tried on Windows: a real account, a real game, the questions of Windows for
permission, the firewall together with a phone, Windows 10.

## Not covered by these tests

- Cancelling a friend request on the real GOG. No route for it is documented.
  gogtty checks the list afterwards and says so if the request is still there
- Cloud saves with a real account. The online status on the real GOG
- Checkout without signing in again. It needs a signed-in browser
- Frame limit and mouse speed in a real game

## Decisions

- xdelta patches are not used. Updates copy unchanged chunks and download the
  rest.
- Without a choice by the user, a save conflict never overwrites anything.
- Uninstall only touches directories that gogtty created.
