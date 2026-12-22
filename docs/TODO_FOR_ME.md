# Steps that need you

All commands work in fish and bash. Logs: `~/.cache/gogtty/`.

## 1. Install

    cd ~/Projects/gogtty; ./install.sh
    gogtty

If the shell does not find `gogtty`: `fish_add_path ~/.local/bin`

## 2. Sign in (on the desktop)

In the assistant: Start, then "Open GOG's sign-in page". Sign in, the window
closes by itself. Let the assistant download the tools (about 600 MB).

Expected: your name in the sidebar and your games in the library.

If the window stays white or a captcha does not work, use "Use a browser on
another device", scan the QR code and
follow the page on your phone.

## 3. A Linux game and a small Windows game

Install one of each, play a few minutes, close them.

Expected: playtime on the game page. The first start of a Windows game takes a
few minutes longer.

For the Windows game also check: Achievements tab, "Sync cloud saves" in the
Manage menu, and whether the saves show up in another client. Back up saves you
care about first:

    cp -r ~/.local/share/gogtty/prefixes ~/gogtty-prefix-backup

## 4. Console

Ctrl+Alt+F3, log in, run `gogtty`, start a game.

Expected: gogtty shows real covers. If they look broken, turn them off in
Settings > Pictures.

The game fills the largest monitor. Super+Q closes it and gogtty is
back. Also try the mouse in gogtty and open a checkout page from the store.

If the screen stays black, press Super+Q twice, or go back with Ctrl+Alt+F2 and
run `pkill gamescope`. The log of the game is in the Manage menu. Settings >
Screen lets you choose another monitor.

You are already in the `input` group, nothing to do there.

## 5. Purchase page

Open a game in the store, choose Buy, look at the page, close it with
"Return to gogtty". You do not have to buy anything.

Expected: you are signed in on the page and the right game is in the order. If
GOG asks for your login once more, sign in. The next purchase should not ask.

## 6. Before publishing on GitHub

- The name is a working title. "gog" is part of a trademark, consider another
  name.
- Commits carry your git name and e-mail address.
