# Installing

## Release downloads

Each [GitHub release](https://github.com/joshzcold/riptide/releases) has four Linux downloads for x86_64, and the same four for ARM (aarch64), with `SHA256SUMS`. Each contains the binary and the CEF runtime it needs.

| Download | Install |
|---|---|
| `riptide_X.Y.Z_amd64.deb` | Ubuntu 22.04+ and Debian 12+: `sudo apt install ./riptide_X.Y.Z_amd64.deb`. It installs to `/opt/riptide` with `riptide` on your `PATH`, a desktop entry, and apt-managed dependencies. Its setuid sandbox helper works even where user namespaces are blocked. |
| `riptide-X.Y.Z-1.x86_64.rpm` | Fedora and other RPM distributions: `sudo dnf install ./riptide-X.Y.Z-1.x86_64.rpm`. It installs the same files as the `.deb`. Each release is tested on Fedora and openSUSE Tumbleweed. |
| `riptide-X.Y.Z-linux-x86_64.AppImage` | Any distribution with glibc 2.35 or later: `chmod +x` it and run it. |
| `riptide-X.Y.Z-linux-x86_64.tar.gz` | Any distribution with glibc 2.35 or later: unpack it anywhere and run `riptide`. |

On ARM, the names say `aarch64` (`arm64` for the `.deb`): `riptide_X.Y.Z_arm64.deb`, `riptide-X.Y.Z-1.aarch64.rpm`, `riptide-X.Y.Z-linux-aarch64.AppImage` and `riptide-X.Y.Z-linux-aarch64.tar.gz`. The ARM build is experimental: each release passes the same smoke tests as x86_64 on CI's ARM runners, but nobody has used it by hand yet. It isn't in the AUR or Nix packages yet, and Widevine may not be available, since Chromium downloads it only where Google publishes it.

To check a download, run `sha256sum -c SHA256SUMS --ignore-missing`, or verify where it was built with `gh attestation verify <file> --repo joshzcold/riptide`.

The [`nightly` pre-release](https://github.com/joshzcold/riptide/releases/tag/nightly) is rebuilt from `main` every night it changes. It has the newest features, and may be broken.

## Package repositories

Add riptide's repository and your package manager installs it and keeps it updated with the rest of your system. Each release is built into it on the [openSUSE Build Service](https://build.opensuse.org/package/show/home:joshzcold/riptide), from the same Linux tarball as the downloads above.

**Debian and Ubuntu** (x86_64 only). There's a repository for each release: `Debian_12`, `Debian_13`, `xUbuntu_22.04` and `xUbuntu_24.04`. Use your own release's repository, since the packages depend on that release's library names. The first lines pick it from `/etc/os-release`. On a derivative such as Linux Mint, set `repo` to the release it's based on.

```sh
. /etc/os-release
case $ID in
  ubuntu) repo=xUbuntu_$VERSION_ID ;;
  debian) repo=Debian_$VERSION_ID ;;
esac
curl -fsSL https://download.opensuse.org/repositories/home:/joshzcold/$repo/Release.key \
  | gpg --dearmor | sudo tee /usr/share/keyrings/riptide.gpg >/dev/null
echo "deb [signed-by=/usr/share/keyrings/riptide.gpg] https://download.opensuse.org/repositories/home:/joshzcold/$repo/ /" \
  | sudo tee /etc/apt/sources.list.d/riptide.list
sudo apt update && sudo apt install riptide
```

**Fedora** 43 and 44, x86_64 and aarch64:

```sh
sudo dnf config-manager addrepo --from-repofile=https://download.opensuse.org/repositories/home:/joshzcold/Fedora_$(rpm -E %fedora)/home:joshzcold.repo
sudo dnf install riptide
```

**openSUSE Tumbleweed** (x86_64). The sandbox helper isn't setuid there, since openSUSE only allows setuid files it lists itself, so the sandbox uses user namespaces, which openSUSE allows.

```sh
sudo zypper addrepo https://download.opensuse.org/repositories/home:/joshzcold/openSUSE_Tumbleweed/home:joshzcold.repo
sudo zypper refresh && sudo zypper install riptide
```

The packages install the same files as the `.deb` and `.rpm` downloads. On ARM Debian and Ubuntu, use the `_arm64.deb` download instead.

Restart riptide after an upgrade. Until you do, new tabs and their images or video can fail to load, because the running browser can't use the new version's files. When riptide notices it has been replaced on disk, the status bar tells you to restart it, and repeats that every hour.

## Windows (experimental)

The Windows build starts, and CI checks that it opens a window and quits, but it hasn't been used by hand yet. Each release and nightly has two x86_64 downloads:

| Download | Install |
|---|---|
| `riptide-X.Y.Z-windows-x86_64-setup.exe` | Run it. It installs for you alone without admin rights (to `%LOCALAPPDATA%\Programs\riptide`), or for everyone if you choose. It adds a Start menu entry and an uninstaller. Unless you untick it, it also lists riptide in **Settings → Apps → Default apps**, where you can make it your browser. |
| `riptide-X.Y.Z-windows-x86_64.zip` | Unpack it anywhere and run `riptide.exe`. |

Uninstalling keeps your config and profile (see [Where things live](#where-things-live)).

## macOS

macOS on Apple silicon is supported and used day to day, and since 0.12.0 each release is tried by hand on it. CI checks that the app opens a window and quits. The Intel build hasn't been used by hand yet. Each release and nightly has `riptide-X.Y.Z-macos-aarch64.dmg` for Apple silicon Macs and `riptide-X.Y.Z-macos-x86_64.dmg` for Intel Macs. Open it and drag riptide onto Applications. For a `riptide` command too, link to the launcher inside the app (not to the binary, which finds CEF relative to itself):

```sh
ln -s /Applications/riptide.app/Contents/Resources/bin/riptide /usr/local/bin/riptide
```

Or install it with [Homebrew](https://brew.sh) from riptide's tap, which also adds the `riptide` command and clears the quarantine flag described below:

```sh
brew install --cask joshzcold/riptide/riptide
```

riptide is signed ad hoc but not notarized by Apple, so macOS blocks its first start. Open it once, then choose **Open Anyway** in **System Settings → Privacy & Security**. Or clear the quarantine flag yourself:

```sh
xattr -dr com.apple.quarantine /Applications/riptide.app
```

Each update has a new signature, so macOS may ask again for the camera, microphone and keychain.

## Nix and Arch Linux

Both install the latest release's Linux tarball.

- **Nix** (flakes): `nix run github:joshzcold/riptide`, or add `github:joshzcold/riptide` as a flake input and use its `packages.x86_64-linux.default`. The package ([`packaging/nix/package.nix`](https://github.com/joshzcold/riptide/blob/main/packaging/nix/package.nix)) patches the binaries for NixOS. The Nix store can't hold a setuid sandbox helper, so it relies on user namespaces for the sandbox, which NixOS allows. To build riptide from source instead, use `github:joshzcold/riptide#riptide-source` ([`packaging/nix/source.nix`](https://github.com/joshzcold/riptide/blob/main/packaging/nix/source.nix)), which builds against nixpkgs' `cef-binary`.
- **Arch Linux:** install [`riptide-browser-bin`](https://aur.archlinux.org/packages/riptide-browser-bin) from the AUR, for example `yay -S riptide-browser-bin`. It installs to `/opt/riptide` with `riptide` on your `PATH`, plus a desktop entry and icon. [`riptide-browser`](https://aur.archlinux.org/packages/riptide-browser) installs the same files built from the release's source, against the CEF build riptide pins; the build takes a while and about 6 GB of disk. The AUR's `riptide` and `riptide-bin` are different programs that also install a `riptide` command, so they conflict with these.

To package a tarball you built yourself with Nix:

```sh
./task package
nix-build -E 'with import <nixpkgs> {}; callPackage ./packaging/nix/package.nix {
  tarball = ./dist/riptide-0.1.0-linux-x86_64.tar.gz; }'
```

## Building from source

Requirements: Rust 1.89+ (edition 2024).

Tasks run through [Task](https://taskfile.dev). The `./task` wrapper uses your installed `task` if there is one. Otherwise it downloads a pinned, checksum-verified release into `.bin/`.

```sh
./task setup          # once: download CEF (~1.5 GB) into $CEF_PATH, default ~/.local/share/cef
./task run            # build and launch; or: ./task run -- example.com
```

The [developer guide](../dev/building.md) covers the build in more detail, including building without Task.

## The sandbox

On Linux, Chromium's sandbox needs unprivileged user namespaces or a setuid-root `chrome-sandbox` next to the binary. Riptide checks at startup. If neither is available, it runs without the sandbox and logs a warning. The help page (`:help`) shows the result under "Sandbox". `--no-sandbox` turns it off on purpose.

Ubuntu 23.10 and later block user namespaces through AppArmor unless a program has a profile that allows them. Pick one of these fixes:

- **An AppArmor profile (recommended).** It only affects this binary. Save it as `/etc/apparmor.d/riptide`, then load it with `sudo apparmor_parser -r /etc/apparmor.d/riptide`:
  ```
  abi <abi/4.0>,
  include <tunables/global>

  profile riptide /path/to/riptide/target/*/riptide flags=(unconfined) {
    userns,
    include if exists <local/riptide>
  }
  ```
- **Setuid helper:** `sudo chown root:root target/debug/chrome-sandbox && sudo chmod 4755 target/debug/chrome-sandbox`. A rebuild that copies the file again undoes this.
- **System-wide:** `sudo sysctl kernel.apparmor_restrict_unprivileged_userns=0`. It lowers the hardening for every program.

Inside an AppImage, `chrome-sandbox` can't be setuid, so the sandbox needs user namespaces.

macOS and Windows builds run without the sandbox for now.

## Window managers

riptide's windows have the class `riptide` (`WM_CLASS` `riptide`, `Riptide`) for window manager rules and docks, and riptide's logo as their icon. They can be resized, so tiling window managers tile them, call windows included. Before 2026-10-07 they asked for a fixed 1280×800, which made dwm and similar window managers float them.

If another browser's screen-share picker doesn't list riptide's window, check its state with `xprop WM_STATE` and click the window. Programs that list windows skip any that aren't in the `Normal` state. dwm's swallow patch leaves a program started from a terminal in the `Withdrawn` state, because it marks the program's window instead of the terminal's. Either fix the patch (in `swallow()`, mark `p` instead of `c` as withdrawn), or exclude riptide from swallowing with a rule for the class `Riptide`.

## Wayland

On a Wayland desktop riptide runs through Xwayland, as an X11 app. To run it as a native Wayland app, start it with `--ozone-platform=wayland`:

```sh
riptide --ozone-platform=wayland
```

Native Wayland is less tested than Xwayland. Yanking and pasting work with other Wayland apps on compositors with the data-control protocol (sway, Hyprland, KDE and other wlroots compositors); on GNOME riptide uses the X11 clipboard instead.

## Where things live

Run `riptide --paths` to see the config and data directories.

| Platform | Config directory | Data directory (profile, cookies, cache) |
|---|---|---|
| Linux | `$XDG_CONFIG_HOME/riptide`, default `~/.config/riptide` | `$XDG_DATA_HOME/riptide`, default `~/.local/share/riptide` |
| macOS | `~/.config/riptide` (like Neovim, WezTerm, Zed) | `~/Library/Application Support/riptide` |
| Windows | `%APPDATA%\riptide\config` | `%LOCALAPPDATA%\riptide\data` |

`XDG_CONFIG_HOME` and `XDG_DATA_HOME` are honoured on every platform. `--basedir DIR` puts everything under `DIR/config` and `DIR/data`, which is handy for a separate profile.
