# Requirements, building, packaging

Most people want the one-line install ([install.md](install.md)). This page is for building from a checkout and for distributions.

## Requirements

- Linux with Mesa EGL and a VA-API encoder (Intel iHD tested; AMD radeonsi should work), or software `libx264` or `libopenh264` for `fast` mode.
- GNOME or KDE Plasma on Wayland for the portal modes (Plasma: tested on the Steam Deck's desktop); on X11 without the
  portal (Cinnamon, MATE, Xfce, i3) GStreamer's `ximagesrc` (good plugins) instead; `fast` works under any
  compositor that scans out through KMS.
- `avahi-daemon`, PipeWire (with the Pulse server), GStreamer ≥ 1.24 with the `va`, `pipewire`,
  `pulse` and `opus` plugins, FFmpeg ≥ 6.1 libraries.
- Rust ≥ 1.96 to build.

Build dependencies:

```sh
# Ubuntu / Debian
sudo apt install build-essential pkg-config libavformat-dev libavcodec-dev libswscale-dev libswresample-dev libavutil-dev libva-dev libdrm-dev \
  libegl-dev libgles-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev
# Fedora
sudo dnf install gcc pkgconf-pkg-config ffmpeg-free-devel libva-devel libdrm-devel mesa-libEGL-devel \
  mesa-libGLES-devel gstreamer1-devel gstreamer1-plugins-base-devel
# Arch
sudo pacman -S base-devel ffmpeg libva libdrm mesa gstreamer gst-plugins-base
# ALT Linux
sudo apt-get install libavformat-devel libavcodec-devel libswscale-devel libswresample-devel libavutil-devel libva-devel libdrm-devel libglvnd-devel \
  gstreamer1.0-devel gst-plugins1.0-devel
```

Runtime plugins (names vary): `gst-plugins-bad` (va), `gst-plugin-pipewire`, `gst-plugins-good`
(pulse), `gst-plugins-base` (opus).

## Build from source

```sh
git clone https://github.com/Luch-stream/luch-linux && cd luch-linux
./install.sh
```

In a checkout, `install.sh` builds and installs `luchd`, `luchctl`, `luch-kms`, `luch-recv` and `luch-gui` into `~/.cargo/bin`, grants
a root-owned copy of `luch-kms` `CAP_SYS_ADMIN` (asks for sudo), installs and starts the `luchd` user service,
adds the window to the applications menu and keeps the desktops' parts in `~/.local/share/luch/integrations` for
the window to install ([desktop-integration.md](desktop-integration.md)).

Manual steps, if you prefer:

```sh
cargo install --path luchd && cargo install --path luchctl && cargo install --path luch-kms
sudo install -D -o root -g root -m 0755 ~/.cargo/bin/luch-kms /usr/local/libexec/luch/luch-kms  # again after every
sudo setcap cap_sys_admin+ep /usr/local/libexec/luch/luch-kms                                # rebuild of luch-kms
install -Dm644 contrib/luchd.service ~/.config/systemd/user/luchd.service
printf '[Service]\nEnvironment=LUCH_KMS=/usr/local/libexec/luch/luch-kms\n' >>~/.config/systemd/user/luchd.service
systemctl --user daemon-reload && systemctl --user enable --now luchd
make install-integrations DESTDIR= PREFIX=$HOME/.local   # the desktops' parts, for the window to install
```

Why `CAP_SYS_ADMIN`: the kernel only hands out framebuffer handles of other clients to privileged
processes (Sunshine's KMS capture needs the same). It is given to the tiny `luch-kms` binary only;
`luchd` runs unprivileged. Without it, use the portal modes. The capability goes only on a copy root owns, in a folder
root owns (`/usr/local/libexec/luch`, or `/var/lib/luch-kms` where `/usr` is read-only): never `setcap` a `luch-kms` in
your home folder. The owner of a file can rewrite it in place (through a shared mapping) and the kernel keeps the
capability, so on your own copy any program running as you would get `CAP_SYS_ADMIN`. Luch up to 0.6.2 did exactly
that; its next update moves the capability to root's copy (the menu asks for the password once). Root's copy is made
from your copy as it is at the moment you give the password (install.sh, an update, or *Allow the fast mode again*):
only from a plain file of yours (not a link), only into one of those two folders, so give the password only to a Luch
you installed yourself.

## NixOS

`flake.nix` builds the sender (`luch`), its desktop integrations and the receiver, and has a NixOS module:

```nix
{
  inputs.luch.url = "github:Luch-stream/luch-linux";

  imports = [ inputs.luch.nixosModules.default ];
  services.luch = {
    enable = true;
    # users = [ "alice" ];          # add to video and render (KMS, VA-API)
    # receive.enable = true;        # the receiver, off until asked for
    # autostart = false;            # do not start luchd/luch-recv at login
  };
}
```

`nix build .#luch` builds the package in a checkout, `nix build github:Luch-stream/luch-linux` builds it from the
repository, and `nix develop --no-pure-eval` gives `cargo` the libraries and GStreamer plugins of `docs/building.md`
above. The shell is a [devenv](https://devenv.sh/) environment with Rust from
[rust-overlay](https://github.com/oxalica/rust-overlay); `direnv allow` loads it automatically in a checkout.

The module installs `security.wrappers.luch-kms` with `cap_sys_admin+ep` for the fast mode, `luchd` as a user service
(`luch-recv` too when `receive.enable`), Avahi with publishing on, the ports Luch listens on (47800-47803/tcp,
47810/tcp, 47802-47803/udp), the `/dev/uinput` rule for a receiver's pen and gamepads, and the Wi-Fi Direct D-Bus
policy. `fastMode = false` leaves the portal modes only; `wifiDirect = false` skips the wpa_supplicant policy;
`openFirewall = false` keeps the ports closed. A Nix package updates with `nixos-rebuild`, so the service runs with
`LUCH_UPDATE_CHECK=off` instead of downloading releases of its own.

## For packagers

Luch builds as one source package with parts no desktop needs to share:

| Package | Holds | Requires |
|---|---|---|
| `luch` | `luchd`, `luchctl`, `luch-kms`, `luch-recv`, `luch-gui`, the user services, `share/luch/integrations` | Avahi, PipeWire, GStreamer's plugins; nothing of GNOME or KDE |
| `gnome-shell-extension-luch` (noarch) | `share/gnome-shell/extensions/luch@toxblh.github.io` | `luch`, `gnome-shell` ≥ the oldest `shell-version` in its `metadata.json` |
| `plasma-applet-luch` (noarch) | `share/plasma/plasmoids/toxblh.luch.panel` | `luch`, Plasma 6.2 |
| `luch-nautilus` (noarch) | `share/nautilus-python/extensions/luch.py` | `luch`, `nautilus-python` |
| `luch-dolphin` (noarch) | `share/kio/servicemenus/luch-*.desktop` | `luch` |
| `luch-phosh` | `<libdir>/phosh/plugins/libphosh-plugin-luch-quick-setting.so` and `.plugin` | `luch`, `phosh` |

None of the desktops' parts needs Rust: `make install-gnome-extension`, `install-plasmoid`, `install-nautilus`,
`install-dolphin` and `install-phosh` (meson: GTK 3, json-glib) with `DESTDIR=` and `PREFIX=/usr` install each alone,
`make install-integrations` Luch's own copies into `share/luch/integrations` (for the main package), `make
check-integrations` checks them all. The extension has no settings schema or translations of its own yet; the target
compiles them once it has. [build-aux/altlinux/luch.spec.in](../build-aux/altlinux/luch.spec.in) is ALT's spec for all of
them.

Before 0.7.0 the `luch` package carried the file managers' menus itself. A package that splits them out can keep them
for people who had them: when it replaces such a `luch`, its `%pre` writes the ids of the menus that were there
(`nautilus`, `dolphin`, one per line) to `/var/lib/luch/menus-before-upgrade`, and luchd installs those for each person
once at their next login, where the file manager is there and neither `luch-nautilus` nor `luch-dolphin` brings them,
with a notification saying so.
