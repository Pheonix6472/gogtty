# Status

Last update: 2026-12-22. All eight phases are implemented. What still needs an
account or a real console is listed in `TODO_FOR_ME.md`.

| Phase | State |
|---|---|
| 1 Plan | done |
| 2 Workspace and TUI | done |
| 3 Login and library | done, real login not tested |
| 4 Download, verify, update, uninstall | done, real owned game not tested |
| 5 Launching | done, real console not tested |
| 6 Cloud saves and achievements | done, only tested with a stand-in server |
| 7 Store, wishlist, purchase | done, real purchase never tested |
| 8 Polish, README, install script | done |

## Tested against the real thing

- GOG store: catalogue, sorting, search, prices, details, covers
- Manifests of two real games, save locations
- A real download from GOG's CDN (DOSBox), including damage and repair
- GE-Proton, umu-launcher and comet downloaded with checksum, DOSBox started
  through setup steps, umu, Proton, supervisor and headless gamescope
- comet starts, listens and stops. It had no valid login in this test
- GOG's login and checkout pages render in `gogtty-browser` (nothing entered)
- Kitty graphics in kitty
- Idle: no CPU time in 20 seconds, 13 MB of memory, no child processes
- `install.sh` into a separate directory

- Time to beat and links in descriptions with the real store
- The QR code for signing in, read by zbarimg
- Frame limit with MangoHud and vkcube in headless gamescope: 30 set, 29
  measured. Proton passes the limit on to DXVK
- Resolutions and refresh rates of the connected monitors
- The website sign-in page that comes before the checkout, signed out

## Tested with stand-ins

- Pictures on a console: written to an ordinary file instead of `/dev/fb0`
- Signing in with a phone: page, wrong and right codes, closing again
- Mouse speed per game: arrives in the gamescope command line
- Whole life of a game in a pseudo-terminal: login by pasted address, install,
  play, repair, update, offline start, uninstall, sign out (local server that
  imitates GOG)
- Cloud saves between two machines including a conflict (same server)
- Console path with a script in place of gamescope: terminal is released and
  taken back
- Super+Q on a private Xwayland: normal window, frozen window, program without a
  window. Key presses were simulated

## Not tested

- Real login, library, friends, achievements, cloud saves
- Opening the login page from the TUI. The browser and the hand-over were
  tested separately
- gamescope on DRM, Super+Q with a real keyboard, console mouse
- An owned Windows or Linux game from the real GOG
- Generation 1 builds and generation 1 setup scripts with a real game
- Signing in with a real phone and a real account
- A purchase
- Checkout without signing in again. It needs a signed-in browser
- Covers in the framebuffer of a real console
- Frame limit and mouse speed in a real game

## Decisions

- xdelta patches are not used. Updates copy unchanged chunks and download the
  rest.
- Without a choice by the user, a save conflict never overwrites anything.
- Uninstall only touches directories that gogtty created.
