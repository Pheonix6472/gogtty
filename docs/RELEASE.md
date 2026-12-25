# Releases and packages

    ./tools/release.sh 0.2.0

The script sets the version, commits, tags and pushes `main`. The workflow
`.github/workflows/release.yml` then

1. runs the tests and builds the Nix package
2. builds the `.deb` and the `.rpm` and installs them on Debian, Ubuntu, Fedora
   and openSUSE
3. builds, checks and installs the package in a fresh Arch Linux
4. makes signed package sources for pacman, apt, dnf and zypper
5. builds `gogtty.exe` on Windows
6. creates the release on GitHub, with all packages and the `.exe`
7. puts the package sources on GitHub Pages, where the computers of the users
   look for updates
8. pushes `PKGBUILD` and `.SRCINFO` to the AUR, as soon as there is a key for it

If a step fails, the later ones do not run. If the cause is not in the code,
`gh run rerun --failed` goes on from there. A mistake in the code needs a new
version.

| Folder | Package |
|---|---|
| `packaging/aur` | Arch Linux. The workflow fills in version and checksum. Change it here and not on the AUR, the next release overwrites changes there |
| `packaging/nix`, `flake.nix` | NixOS. Comes straight from `main`, without a release. `nix flake update` renews `flake.lock` |
| `packaging/repo` | The package sources. They only have the newest version |
| `packaging/linux` | `.deb` and `.rpm`. `./packaging/linux/build.sh dist` does all of step 2 on your computer, with docker |

The `.exe` is not signed, because a certificate costs money. Windows warns about
it at the first start.

## Once, before the first release

    ./tools/setup-packages.sh

It creates the key for the package sources, gives it to the workflow as the
secret `SIGNING_KEY` and turns on GitHub Pages. The key stays in your keyring,
too. Keep a copy: without it, all users have to trust a new one.

    gpg --armor --export-secret-keys "gogtty packages" > gogtty-key.asc

## The AUR

Not set up yet, because the AUR does not accept new accounts at the moment
(December 2026). Until then, the workflow skips it. Once that works again:

1. Create an account on <https://aur.archlinux.org/register>
2. Create a key that is used for nothing else, without a passphrase:

       ssh-keygen -t ed25519 -N "" -C "gogtty AUR" -f ~/.ssh/aur_gogtty

3. Add the content of `~/.ssh/aur_gogtty.pub` to the account, under My Account >
   SSH Public Key
4. Give the private key to the workflow:

       gh secret set AUR_SSH_KEY < ~/.ssh/aur_gogtty

5. Publish the next version, or run the workflow of the last one again with
   `gh run rerun`
6. Change the section about Arch Linux in the README

The first push creates the package on the AUR.
