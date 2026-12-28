# gogtty: plan

gogtty (working title) is an unofficial GOG client that lives in the terminal.
It is not affiliated with or endorsed by GOG sp. z o.o.

## 1. Starting point

Planned on Arch Linux with an NVIDIA card next to an integrated AMD GPU, two
monitors, a Wayland session and gamescope with the logind backend.

Consequences:

- No package has to be installed with sudo. umu-launcher (zipapp), GE-Proton and
  comet are downloaded into the user's data directory and checked against the
  SHA-256 digests published by the GitHub releases API.
- With two GPUs, gogtty has to tell gamescope which one drives the monitor.
  It reads `/sys/class/drm` for this and passes `--prefer-vk-device` and `-O`.

## 2. Architecture

```
gogtty (gog-tui)      UI, input, entry point
  |-- gog-core        auth, API, manifests, downloads, cloud saves, SQLite
  `-- gog-run         session detection, gamescope, Proton, comet, kiosk browser
        `-- gogtty-browser   separate GTK/WebKit process, only alive while shown
```

- The UI never blocks. It sends `Request`s to a backend task and gets `Event`s
  back. `--demo` swaps in a backend with invented games.
- The UI redraws on events only. There is no frame loop while idle.
- GTK/WebKit is linked into `gogtty-browser` only, never into the TUI.

### On Windows

The same three crates, without gamescope, Proton and umu-launcher. comet does
the achievements here, too.

| | Linux | Windows |
|---|---|---|
| End of a game | the supervisor sees it | a job object knows all processes of the game |
| Setup of a game | Proton prefix | registry and installers of the game, with Windows' question for permission |
| Pages of GOG | `gogtty-browser` with WebKitGTK | `gogtty.exe browser` with WebView2, the same rules |
| Folders of save games | inside of the prefix | the real ones, wherever the user has moved them |

What differs is in `system/unix.rs` and `system/windows.rs` of `gog-core`, and in
`process.rs` and `webview.rs` of `gog-run`. Everything is one file: the C runtime
is linked into it, and WebView2 is part of Windows.

### On a TTY

```
gogtty (leaves raw mode, waits)
  `-- gamescope --backend drm
        `-- gogtty session        inner supervisor
              |-- grabs Super+Q on gamescope's Xwayland
              `-- umu-run / start.sh / gogtty-browser
```

The supervisor also counts the playtime, every 30 seconds and straight into the
database. So it does not need the interface or a network. On Windows, a thread of
gogtty does this and ends with it. Sessions wait in the table `sessions` until
GOG has accepted them. comet does not report any time. What versions before 0.2.1
have counted is reported once, when the table is created.

While a game runs, gogtty repeats the online status with the id of the game every
four minutes, because GOG forgets it otherwise, and removes it at the end.

The supervisor is a child subreaper. It asks the focused window to close on the
first Super+Q and ends the process tree if that does not help. An evdev watcher
covers games that grab the keyboard, provided the user may read `/dev/input`.

### Login and purchase

`gogtty-browser` shows the real pages from gog.com. It injects no scripts and
does not look at page content. The session of the website stays in it, unless
the user signs in there for profiles. For login it waits for the redirect to
`embed.gog.com/on_login_success` and hands the one-time OAuth code to gogtty.
A bar shows the current host so the user can see where they are typing.
After a checkout window closes, gogtty refreshes the library.

### Downloads

| Source | Used for | Method |
|---|---|---|
| Content system v2 | Windows builds | zlib chunks, MD5 per chunk |
| Content system v1 | old Windows builds | ranges of `main.bin`, MD5 per file |
| Linux installers | native games | ranges of the ZIP inside the installer, CRC32 |

A file is assembled as `<name>.gogpart` and renamed when complete. A restart
rehashes the part file and only fetches what is missing. Updates copy unchanged
chunks out of the old file. xdelta patches are not implemented; the chunk path
covers the same updates with more traffic.

### Friends and chat

| Service | Used for |
|---|---|
| `chat.gog.com` | friends, rooms, messages |
| `users.gog.com` | friend requests, names |
| `presence.gog.com` | who is online |
| `www.gog.com/u/<name>` | profiles, from the data in the page |
| `notifications-pusher.gog.com` | WebSocket for news of all of these |

The profile page carries its data as JSON for its own scripts. gogtty reads that
and draws it, it runs no scripts. These pages ignore the token of the API and
show its owner what strangers see. If the user signs in on the website,
`gogtty-browser` waits for the cookie `gog-al`, which only signed-in visitors
have. Then it hands the cookies of www.gog.com over (`--session`), and the pages
are loaded with them. gogtty forgets them when the website does.

Without the WebSocket, an open chat asks for new messages every five seconds, and
nothing is asked while no chat is open.
Sending a message is never repeated automatically, so it cannot arrive twice.

## 3. Phases

1. Inspect system, plan
2. Workspace, complete TUI on demo data
3. Login and library
4. Download, verify, update, uninstall
5. Launching (native, Proton), gamescope, Super+Q
6. Cloud saves, achievements
7. Store, search, wishlist, purchase
8. Polish, errors, README, install script
9. Windows

## 4. How it is tested

- Unit tests for parsers and decisions (manifests, diffs, sync rules, commands).
- Integration tests against a local mock of GOG's endpoints.
- Live tests against GOG endpoints that need no account: catalogue, product
  data, manifests, and the redistributables CDN with real chunk downloads.
- The TUI is driven in a pseudo-terminal and its screen is read back, on Windows
  through ConPTY.
- Anything that needs an account or a real TTY is tried by hand. Automated tests
  never place orders.

## 5. Known limits

- GOG has no public API contract. Endpoints can change at any time.
- The Linux console has no image protocol. gogtty draws covers into the
  framebuffer, or imitates them with blocks.
- GOG documents neither the chat nor friend requests. The routes are those of
  the website and of the Galaxy SDK. Changes there can break them.
