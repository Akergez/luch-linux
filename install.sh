#!/bin/sh
# Luch for this user, in one line:
#
#     curl -fsSL https://github.com/Luch-stream/luch-linux/releases/latest/download/install.sh | sh
#
# That downloads the latest release, checks its SHA-256 and installs it. Run from an unpacked release (bin/ next to
# this file) it installs those programs; run from a source checkout it builds them first with cargo.
#
# Everything goes into the home folder: the programs (~/.local/bin, or ~/.cargo/bin for a build), luchd's user
# service, the window in the applications menu, "Show on TV" in Open With, the browser's connection to luchd. Nothing
# of a desktop's own: GNOME's extension, KDE's widget and the file managers' menus are kept in
# ~/.local/share/luch/integrations for the window to install, if the person wants them (Settings, Desktop
# integration); those installed before are kept up to date by luchd. The password is
# asked once, with one question, and only for what the system has to do: missing system packages, the fast mode's
# permission to read the screen (a copy of luch-kms root owns, with setcap), network discovery (Avahi) and the firewall.
#
#   --yes        answer yes to that question (a script, a fresh machine)
#   --no-sudo    never ask for the password: the fast mode then stays off, the rest works
#
# The password goes to sudo, or to run0 (systemd 256 and later, through polkit) where there is no sudo.
# LUCH_SUDO=run0 or LUCH_SUDO=sudo picks one by hand.
#   --update     what luchd runs to update itself: no question, no password, luchd restarts by itself
#   --uninstall  take away what this script installed (the settings in ~/.config/luch stay)
#
# SPDX-License-Identifier: GPL-3.0-or-later
set -eu

REPO=${LUCH_REPO:-https://github.com/Luch-stream/luch-linux}
UUID=luch@toxblh.github.io
UPDATE=0 YES=0 NOSUDO=0 UNINSTALL=0
for a in "$@"; do
    case $a in
        --update) UPDATE=1 NOSUDO=1 YES=1 ;;
        --yes | -y) YES=1 ;;
        --no-sudo) NOSUDO=1 ;;
        --uninstall) UNINSTALL=1 ;;
        -h | --help) sed -n '2,/^# SPDX/p' "$0" 2>/dev/null | sed 's/^# \{0,1\}//'; exit 0 ;;
        *) echo "install.sh: unknown option $a (see --help)" >&2; exit 2 ;;
    esac
done

case "${LC_ALL:-${LC_MESSAGES:-${LANG:-}}}" in ru*) LANG_UI=ru ;; uk*) LANG_UI=uk ;; *) LANG_UI=en ;; esac
# t "English" "Русский" "Українська": the line in the desktop's language.
t() { case $LANG_UI in ru) printf '%s\n' "$2" ;; uk) printf '%s\n' "${3:-$1}" ;; *) printf '%s\n' "$1" ;; esac; }
die() { printf '%s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# The way to root: sudo, else run0. run0 takes no VAR=value before the command (root env VAR=value cmd does) and runs
# the command as a new service: its input is the terminal, so a script read from a pipe (curl | sh) is not eaten and
# polkit asks for the password there. Nothing is piped into it: files go through a temporary copy.
ROOT=${LUCH_SUDO:-}
if [ -z "$ROOT" ]; then
    if have sudo; then ROOT=sudo; elif have run0; then ROOT=run0; fi
fi
have_root() { [ -n "$ROOT" ] && have "$ROOT"; }
root() {
    if [ "$ROOT" = run0 ] && { : </dev/tty; } 2>/dev/null; then
        run0 "$@" </dev/tty
    else
        "$ROOT" "$@"
    fi
}
# Without asking: only when the password was given a moment ago, or is not needed.
root_quiet() {
    case $ROOT in
        run0) run0 --no-ask-password "$@" </dev/null ;;
        "") return 1 ;;
        *) "$ROOT" -n "$@" ;;
    esac
}
# Asks for the password now: sudo keeps it a while, polkit (run0) as long as its rule says.
root_ask() {
    root_quiet true 2>/dev/null && return 0
    case $ROOT in
        sudo) sudo -v ;;
        *) root true ;;
    esac
}
# The command shown to a person who runs a step by hand.
ROOT_SHOWN=${ROOT:-sudo}

if [ "$(id -u)" = 0 ] && [ -z "${LUCH_AS_ROOT:-}" ]; then
    die "$(t "Run this as yourself, not as root: Luch is installed for your user (the password is asked when needed)." \
        "Запустите это от своего пользователя, не от root: Луч ставится для вас (пароль спросят, когда он нужен)." \
        "Запустіть це від свого користувача, не від root: Luch встановлюється для вас (пароль запитають, коли він потрібен).")"
fi

# ---------- where the programs come from ----------

here=
case $0 in */install.sh | install.sh) [ -f "$0" ] && here=$(cd "$(dirname "$0")" && pwd) ;; esac
if [ -n "$here" ] && [ -x "$here/bin/luchd" ]; then
    MODE=release SRC=$here
elif [ -n "$here" ] && [ -f "$here/Cargo.toml" ] && [ -d "$here/luchd" ]; then
    MODE=source SRC=$here
else
    MODE=fetch SRC=
fi

fetch() { # url file
    if have curl; then
        curl -fsSL --retry 3 -o "$2" "$1"
    elif have wget; then
        wget -q -O "$2" "$1"
    else
        die "$(t "Neither curl nor wget is installed." "Нет ни curl, ни wget." \
            "Немає ні curl, ні wget.")"
    fi
}

os_id() { (. /etc/os-release 2>/dev/null && echo "${ID:-}") || :; }

if [ "$MODE" = fetch ] && [ "$UNINSTALL" = 0 ]; then
    arch=$(uname -m)
    # The releases have x86_64 and aarch64 (64-bit ARM: Raspberry Pi 4/5, Snapdragon laptops, Asahi).
    case $arch in x86_64 | aarch64) ;; *) die "$(t "There is no ready-made Luch for $arch yet. Build it: git clone $REPO && cd luch-linux && ./install.sh" \
        "Готового Луча для $arch пока нет. Соберите его: git clone $REPO && cd luch-linux && ./install.sh" \
        "Готового Luch для $arch поки немає. Зберіть його: git clone $REPO && cd luch-linux && ./install.sh")" ;;
    esac
    # The release is built on Ubuntu 22.04 and asks for its glibc (2.35) or newer (ci.yml's GLIBC_MAX): older, or musl
    # (Alpine, Void's musl), and its programs would not even start ("GLIBC_2.35 not found").
    glibc=$(getconf GNU_LIBC_VERSION 2>/dev/null | sed -n 's/^glibc //p')
    case $glibc in
        2.[0-9] | 2.[0-9].* | 2.[12][0-9] | 2.[12][0-9].* | 2.3[0-4] | 2.3[0-4].* | "")
            die "$(t "The ready-made Luch needs glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36 and later); this system has ${glibc:-no glibc}. Build it here instead: git clone $REPO && cd luch-linux && ./install.sh" \
                "Готовому Лучу нужна glibc 2.35 или новее (Ubuntu 22.04, Debian 12, Fedora 36 и новее), а здесь ${glibc:-нет glibc}. Соберите его здесь: git clone $REPO && cd luch-linux && ./install.sh" \
                "Готовому Luch потрібна glibc 2.35 або новіша (Ubuntu 22.04, Debian 12, Fedora 36 і новіші), а тут ${glibc:-немає glibc}. Зберіть його тут: git clone $REPO && cd luch-linux && ./install.sh")" ;;
    esac
    # The latest release's tag: the page it redirects to (no API, no rate limit), or LUCH_TAG.
    tag=${LUCH_TAG:-}
    if [ -z "$tag" ] && have curl; then
        tag=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$REPO/releases/latest" | sed -n 's|.*/releases/tag/||p')
    fi
    if [ -z "$tag" ]; then
        api=$(printf '%s' "$REPO" | sed 's|https://github.com/|https://api.github.com/repos/|')/releases/latest
        tmp=$(mktemp -d)
        fetch "$api" "$tmp/latest.json" && tag=$(sed -n 's/.*"tag_name": *"\([^"]*\)".*/\1/p' "$tmp/latest.json" | head -1)
    fi
    [ -n "$tag" ] || die "$(t "Could not find the latest Luch release. Check the network and try again." \
        "Не удалось найти последнюю версию Луча. Проверьте сеть и повторите." \
        "Не вдалося знайти останню версію Luch. Перевірте мережу й повторіть.")"
    name=luch-linux-$tag-$arch.tar.gz
    base=${LUCH_RELEASE:-$REPO/releases/download/$tag}
    tmp=${tmp:-$(mktemp -d)}
    t "Downloading Luch ${tag#v}…" "Скачиваю Луч ${tag#v}…" \
        "Завантажую Luch ${tag#v}…"
    fetch "$base/$name" "$tmp/$name" && fetch "$base/$name.sha256" "$tmp/$name.sha256" ||
        die "$(t "The download failed. Check the network and try again." "Не скачалось. Проверьте сеть и повторите." \
            "Завантажити не вдалося. Перевірте мережу й повторіть.")"
    (cd "$tmp" && sha256sum -c --status "$name.sha256") ||
        die "$(t "The download is damaged (its SHA-256 does not match): nothing was installed. Try again." \
            "Файл повреждён (SHA-256 не совпадает): ничего не установлено. Повторите." \
            "Файл пошкоджений (SHA-256 не збігається): нічого не встановлено. Повторіть.")"
    tar -xzf "$tmp/$name" -C "$tmp"
    LUCH_CLEAN=$tmp exec sh "$tmp/luch-linux-$tag-$arch/install.sh" "$@"
fi

# ---------- this computer ----------

DATA=${XDG_DATA_HOME:-$HOME/.local/share}
CONF=${XDG_CONFIG_HOME:-$HOME/.config}
UNITS=$CONF/systemd/user
EXT=$DATA/gnome-shell/extensions/$UUID
MARKER=$DATA/luch/install
# The udev rule that gives the person at the seat /dev/uinput (a receiver's pen and gamepads), and its module.
UINPUT_RULE=/etc/udev/rules.d/60-luch-uinput.rules
UINPUT_LOAD=/etc/modules-load.d/luch-uinput.conf
case $MODE in
    source) BIN=${LUCH_BIN:-${CARGO_HOME:-$HOME/.cargo}/bin} ;;
    *) BIN=${LUCH_BIN:-$HOME/.local/bin} ;;
esac
FM_FILES="applications/dev.luch.Luch.desktop applications/dev.luch.Show.desktop applications/dev.luch.Present.desktop
dbus-1/services/dev.luch.Luch.service
nautilus-python/extensions/luch.py
kio/servicemenus/luch-show.desktop kio/servicemenus/luch-present.desktop
kservices5/ServiceMenus/luch-show.desktop kservices5/ServiceMenus/luch-present.desktop
icons/hicolor/scalable/apps/luch.svg"
PLASMOID=$DATA/plasma/plasmoids/toxblh.luch.panel
user_systemd() { have systemctl && systemctl --user show-environment >/dev/null 2>&1; }

if [ "$UNINSTALL" = 1 ]; then
    # Where it went, as the install noted it.
    b=$(sed -n 's/^bin=//p' "$MARKER" 2>/dev/null)
    [ -n "$b" ] && [ -z "${LUCH_BIN:-}" ] && BIN=$b
    if user_systemd; then
        systemctl --user disable --now luchd.service luch-recv.service 2>/dev/null || :
    fi
    rm -f "$UNITS/luchd.service" "$UNITS/luch-recv.service"
    # A later install starts at login again.
    rm -f "$CONF/luch/no-autostart"
    user_systemd && systemctl --user daemon-reload || :
    for b in luchd luchctl luch-kms luch-recv luch-gui; do rm -f "$BIN/$b"; done
    if have gnome-extensions; then gnome-extensions disable "$UUID" 2>/dev/null || :; fi
    rm -rf "$EXT" "$DATA/luch" "$PLASMOID"
    for f in $FM_FILES; do rm -f "$DATA/$f"; done
    for d in .config/google-chrome .config/chromium .config/BraveSoftware/Brave-Browser .config/microsoft-edge \
        .config/yandex-browser; do rm -f "$HOME/$d/NativeMessagingHosts/dev.luch.luch.json"; done
    rm -f "$HOME/.mozilla/native-messaging-hosts/dev.luch.luch.json"
    # The pen and gamepad rule, if this script wrote it (the password is asked for it).
    if [ -f "$UINPUT_RULE" ] && grep -qs Luch "$UINPUT_RULE" && have_root; then
        root rm -f "$UINPUT_RULE" "$UINPUT_LOAD" && { root udevadm control --reload 2>/dev/null || :; }
    fi
    for d in /usr/local/libexec/luch /var/lib/luch-kms; do
        [ -x "$d/luch-kms" ] &&
            t "Left: $d (remove it with $ROOT_SHOWN rm -r $d)." "Осталось: $d (удалить: $ROOT_SHOWN rm -r $d)." \
                "Залишилося: $d (видалити: $ROOT_SHOWN rm -r $d)."
    done
    t "Luch is removed. Your settings stay in $CONF/luch." "Луч удалён. Настройки остались в $CONF/luch." \
        "Luch видалено. Налаштування залишилися в $CONF/luch."
    exit 0
fi

OS=$(os_id)
# ALT's apt-get is apt-rpm, and an ALT desktop may carry dpkg too (ALT KDE does): ALT is told by its os-release or
# by apt being an rpm package, before dpkg is asked.
if [ "$OS" = altlinux ] || { have apt-get && have rpm && rpm -q --quiet apt 2>/dev/null; }; then FAMILY=alt
elif have dpkg-query && have apt-get; then FAMILY=debian
elif have dnf; then FAMILY=fedora
elif have pacman; then FAMILY=arch
elif have zypper; then FAMILY=suse
else FAMILY=other; fi
# Systems whose packages come with the image: nothing is installed there, only told.
FIXED=0
if [ -e /run/ostree-booted ] || [ "$OS" = steamos ]; then FIXED=1; fi

# The graphics card the screen is on: its VA-API driver encodes the picture.
GPU=
for v in /sys/class/drm/card[0-9]*/device/vendor; do
    [ -r "$v" ] || continue
    case $(cat "$v") in
        0x8086) GPU=${GPU:-intel} ;;
        0x1002) GPU=amd ;;
        0x10de) GPU=${GPU:-nvidia} ;;
    esac
done

# The system packages the release's programs need, by family (the build needs more: docs/building.md).
packages() {
    case $FAMILY in
        debian)
            echo gstreamer1.0-plugins-base gstreamer1.0-plugins-good gstreamer1.0-plugins-bad gstreamer1.0-pipewire \
                gstreamer1.0-pulseaudio libva2 libva-drm2 libegl1 libgles2 avahi-daemon libcap2-bin libgl1 \
                libwayland-client0 libwayland-cursor0 libwayland-egl1 libxkbcommon0 libxkbcommon-x11-0 libx11-6 \
                libx11-xcb1 libxcursor1 libxi6 libxrandr2 fontconfig
            case $GPU in intel) echo intel-media-va-driver ;; amd) echo mesa-va-drivers ;; esac ;;
        fedora)
            echo gstreamer1-plugins-base gstreamer1-plugins-good gstreamer1-plugins-bad-free pipewire-gstreamer \
                libva mesa-libEGL libglvnd-gles avahi libcap libglvnd-glx \
                libwayland-client libwayland-cursor libwayland-egl libxkbcommon libxkbcommon-x11 libX11 libX11-xcb \
                libXcursor libXi libXrandr fontconfig
            case $GPU in intel) echo libva-intel-media-driver ;; amd) echo mesa-va-drivers ;; esac ;;
        arch)
            echo gst-plugins-base gst-plugins-good gst-plugins-bad-libs gst-plugin-va gst-plugin-pipewire libva \
                libglvnd avahi libcap wayland libxkbcommon libxkbcommon-x11 \
                libx11 libxcursor libxi libxrandr fontconfig
            case $GPU in intel) echo intel-media-driver ;; amd) echo mesa ;; esac ;;
        alt)
            echo gst-plugins-base1.0 gst-plugins-good1.0 gst-plugins-bad1.0 pipewire libva libEGL libGLES \
                avahi-daemon libcap-utils libGL libwayland-client \
                libwayland-cursor libwayland-egl libxkbcommon libxkbcommon-x11 libX11 libXcursor libXi libXrandr \
                fontconfig
            case $GPU in intel) echo libva-intel-media-driver ;; amd) echo mesa-dri-drivers ;; esac ;;
    esac
}
installed() { # package
    case $FAMILY in
        debian) [ "$(dpkg-query -W -f='${db:Status-Status}' "$1" 2>/dev/null)" = installed ] ;;
        fedora | alt | suse) rpm -q --quiet "$1" 2>/dev/null ;;
        arch) pacman -Q "$1" >/dev/null 2>&1 ;;
        *) true ;;
    esac
}
install_packages() { # packages...: the package manager's output goes to a log, shown only when it fails
    log=${TMPDIR:-/tmp}/luch-packages.log
    # A slow mirror can take a while: where to watch it.
    t "Installing system packages… (the package manager's output: $log)" \
        "Ставлю пакеты системы… (вывод менеджера пакетов: $log)" \
        "Встановлюю системні пакети… (вивід менеджера пакетів: $log)"
    if ! install_packages_ "$@" >"$log" 2>&1; then
        tail -n 15 "$log" >&2
        return 1
    fi
}
# The package manager runs with no input: a question it asks (its output is in the log, nobody would see it) gets no
# answer and fails at once instead of waiting for ever, and a script read from a pipe (curl | sh) is not eaten. Through
# sh, as run0 gives its command the terminal.
pm() { root sh -c '"$@" </dev/null' sh "$@"; }
install_packages_() {
    case $FAMILY in
        # A changed configuration file of the system's is kept as it is, not asked about.
        debian) pm apt-get update -qq && pm env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq \
            -o Dpkg::Options::=--force-confdef -o Dpkg::Options::=--force-confold "$@" ;;
        fedora) pm dnf install -y -q "$@" ;;
        arch) pm pacman -S --needed --noconfirm "$@" ;;
        alt) pm apt-get update -qq && pm apt-get install -y -qq "$@" ;;
    esac
}

MISSING=
if [ "$MODE" = release ] && [ "$FIXED" = 0 ]; then
    for p in $(packages); do installed "$p" || MISSING="$MISSING $p"; done
    MISSING=${MISSING# }
fi
# The GStreamer plugins luchd and luch-recv load, by file: an image-based system (SteamOS, ALT Atomic, Silverblue)
# cannot add packages, so it is told what does not work instead.
gst_missing() {
    for p in pipewire pulseaudio opus audioconvert audioresample va app coreelements videoparsersbad autodetect; do
        found=
        for d in "/usr/lib/$(uname -m)-linux-gnu/gstreamer-1.0" /usr/lib64/gstreamer-1.0 /usr/lib/gstreamer-1.0; do
            [ -e "$d/libgst$p.so" ] && found=1 && break
        done
        [ -n "$found" ] || printf '%s ' "$p"
    done
}

# The fast mode's helper needs a file capability (CAP_SYS_ADMIN). It goes only to a copy root owns, in a folder root
# owns: the owner of a file can rewrite it in place through a shared mapping and the kernel keeps the capability, so on
# the user's own copy any program of the user's would get it. The user's copy ($BIN/luch-kms) has none; root's is
# made from it when the password is given. In /usr/local, or in /var/lib where /usr is read-only (SteamOS) or nosuid.
KMS_USER=$BIN/luch-kms
KMS=/usr/local/libexec/luch/luch-kms
if have findmnt; then
    case ,$(findmnt -no OPTIONS -T /usr/local 2>/dev/null), in *,ro,* | *,nosuid,*) KMS=/var/lib/luch-kms/luch-kms ;; esac
fi
# What root runs to make its copy: the user's file is read once, into a new file in root's folder, which gets the
# capability before it takes the old one's place (a running luch-kms keeps its own). The same lines as the menus'
# "Allow the fast mode again" (luchd's Update: setcap, setcap_from). Root's copy is whatever that file holds when the
# password is given, so it is taken only from a plain file of the user who asked (no link: checked on the file opened),
# only to one of root's two places, and the capability is given by setcap only.
KMS_ROOT_SH='set -e; umask 022; case $2 in /usr/local/libexec/luch/luch-kms|/var/lib/luch-kms/luch-kms) ;; *) echo "luch: not a place for luch-kms: $2" >&2; exit 2;; esac; case $3 in setcap|/usr/sbin/setcap|/sbin/setcap|/usr/bin/setcap|/bin/setcap) ;; *) echo "luch: not setcap: $3" >&2; exit 2;; esac; [ -f "$1" ] && [ ! -L "$1" ] || { echo "luch: not a plain file: $1" >&2; exit 2; }; exec 3<"$1"; u=$(stat -L -c %u /dev/fd/3); [ -f /dev/fd/3 ] && [ ! -L "$1" ] && [ "$(stat -L -c %d:%i /dev/fd/3)" = "$(stat -c %d:%i -- "$1")" ] && [ "$u" != 0 ] && [ "$u" = "${PKEXEC_UID:-${SUDO_UID:-$u}}" ] || { echo "luch: $1 is not a file of the user who asked" >&2; exit 2; }; install -d -o root -g root -m 0755 "${2%/*}"; rm -f "$2.new"; cat <&3 >"$2.new"; chown root:root "$2.new"; chmod 0755 "$2.new"; "$3" cap_sys_admin+ep "$2.new"; mv -f "$2.new" "$2"'
kms_root() { root sh -c "$KMS_ROOT_SH" sh "$KMS_USER" "$KMS" setcap; }
kms_root_quiet() { root_quiet sh -c "$KMS_ROOT_SH" sh "$KMS_USER" "$KMS" setcap; }
has_cap() { # file: whether it already has its capability
    for g in getcap /usr/sbin/getcap /sbin/getcap; do
        if have "$g" || [ -x "$g" ]; then "$g" "$1" 2>/dev/null | grep -q cap_sys_admin; return; fi
    done
    return 1
}

# A receiver's pen and gamepads come through /dev/uinput, which most systems keep for root: a udev rule hands it to
# the person at the seat (uaccess), as Steam's controller rules do. Without it luchd keeps the portal, where a pen is
# a mouse. A Steam Deck already gives its user the device.
NEED_UINPUT=0
[ -w /dev/uinput ] || [ -f "$UINPUT_RULE" ] || NEED_UINPUT=1
uinput_rule() {
    tmp=$(mktemp -d) || return 1
    printf '%s\n' '# Luch: the pen and gamepads of a receiver (luchd uinput devices) for the person at the seat.' \
        'KERNEL=="uinput", SUBSYSTEM=="misc", TAG+="uaccess", OPTIONS+="static_node=uinput"' >"$tmp/rule"
    echo uinput >"$tmp/load"
    chmod 755 "$tmp" && chmod 644 "$tmp/rule" "$tmp/load"
    if ! root install -Dm644 "$tmp/rule" "$UINPUT_RULE" || ! root install -Dm644 "$tmp/load" "$UINPUT_LOAD"; then
        rm -rf "$tmp"
        return 1
    fi
    rm -rf "$tmp"
    root modprobe uinput 2>/dev/null || :
    if have udevadm; then
        root udevadm control --reload 2>/dev/null || :
        root udevadm trigger --name-match=uinput 2>/dev/null || :
    fi
}

NEED_AVAHI=0
case $(systemctl is-system-running 2>/dev/null || :) in
    running | degraded | starting) systemctl is-active --quiet avahi-daemon 2>/dev/null || NEED_AVAHI=1 ;;
esac
# SteamOS ships Avahi with publishing off: receivers then do not list this computer as a sender.
NEED_PUBLISH=0
grep -qsE '^disable-(user-service-)?publishing=yes' /etc/avahi/avahi-daemon.conf && NEED_PUBLISH=1

# The ports receivers come to: the web receiver (47801) and cast files (47810) for luchd, the control, TLS and
# media ports (47800-47803) for luch-recv, mDNS (5353) for finding each other.
FW=
in_ranges() { # port proto "port[-port]/proto ..."
    for r in $3; do
        case $r in */"$2") ;; *) continue ;; esac
        r=${r%/*}; lo=${r%-*}; hi=${r#*-}
        [ "$1" -ge "$lo" ] && [ "$1" -le "$hi" ] && return 0
    done
    return 1
}
if have firewall-cmd && firewall-cmd --state >/dev/null 2>&1; then
    zone=$(firewall-cmd --get-default-zone 2>/dev/null || echo public)
    ports=$(firewall-cmd --zone="$zone" --list-ports 2>/dev/null || :)
    services=$(firewall-cmd --zone="$zone" --list-services 2>/dev/null || :)
    case " $services " in
        *" luch "*) ;;
        *) in_ranges 47801 tcp "$ports" && in_ranges 47810 tcp "$ports" || FW=firewalld ;;
    esac
    # mDNS answers come to 5353, below the high ports some zones open (SteamOS's public zone opens 1024-65535 only).
    case " $services " in
        *" mdns "*) ;;
        *) in_ranges 5353 udp "$ports" || FW=firewalld ;;
    esac
elif [ -r /etc/ufw/ufw.conf ] && grep -q '^ENABLED=yes' /etc/ufw/ufw.conf && have systemctl &&
    systemctl is-active --quiet ufw 2>/dev/null; then
    [ -r "$CONF/luch/ufw-opened" ] || FW=ufw
fi
open_firewall() {
    case $FW in
        firewalld)
            if ! root firewall-cmd --permanent --info-service=luch >/dev/null 2>&1; then
                root firewall-cmd -q --permanent --new-service=luch
                root firewall-cmd -q --permanent --service=luch --set-description="Luch: screen mirroring to a TV"
                for p in 47800-47803/tcp 47810/tcp 47802-47803/udp; do
                    root firewall-cmd -q --permanent --service=luch --add-port="$p"
                done
            fi
            root firewall-cmd -q --permanent --zone="$zone" --add-service=luch
            root firewall-cmd -q --permanent --zone="$zone" --add-service=mdns 2>/dev/null || :
            root firewall-cmd -q --reload ;;
        ufw)
            for p in 47800:47803/tcp 47810/tcp 47802:47803/udp 5353/udp; do root ufw allow "$p" comment Luch >/dev/null; done
            mkdir -p "$CONF/luch" && : >"$CONF/luch/ufw-opened" ;;
    esac
}

# ---------- the one question ----------

ask_tty() { # prompt: true for yes
    [ "$YES" = 1 ] && return 0
    { : </dev/tty; } 2>/dev/null || return 1
    printf '%s ' "$1" >/dev/tty
    read -r answer </dev/tty || return 1
    # "Yes" in the prompt's language. The Cyrillic letters are patterns of their own: dash and ash match bytes, so a set
    # like [дД] would also take "н" (no).
    case $answer in "" | [yY]* | д* | Д* | т* | Т*) return 0 ;; *) return 1 ;; esac
}

WANT_CAP=0
NEW_KMS=$KMS_USER
[ "$MODE" = release ] && NEW_KMS=$SRC/bin/luch-kms
if [ -f "$KMS" ] && has_cap "$KMS" && cmp -s "$NEW_KMS" "$KMS" && [ "$MODE" != source ]; then :; else WANT_CAP=1; fi
SUDO=0
if [ "$UPDATE" = 0 ]; then
    todo=
    if [ -n "$MISSING" ]; then
        todo="$todo
  - $(t "install the system packages it needs: $MISSING" "поставить нужные пакеты системы: $MISSING" \
      "встановити потрібні системні пакети: $MISSING")"
    fi
    if [ "$FIXED" = 1 ] && [ "$MODE" = release ]; then
        gm=$(gst_missing)
        case " $gm " in *" va "*)
            t "This system has no GStreamer VA plugin (and cannot add one): \"Show one window\" and \"Second screen\" will not work; the full screen does." \
                "В этой системе нет модуля VA для GStreamer (и его не добавить): «Показать одно окно» и «Как второй экран» работать не будут, весь экран — будет." \
                "У цій системі немає модуля VA для GStreamer (і його не додати): «Показати одне вікно» та «Як другий екран» не працюватимуть, увесь екран — працюватиме." ;;
        esac
        gm=$(for w in $gm; do [ "$w" = va ] || printf '%s ' "$w"; done)
        [ -z "$gm" ] || t "Missing GStreamer plugins (the system's image would have to bring them): $gm" \
            "Нет модулей GStreamer (их должен принести образ системы): $gm" \
            "Немає модулів GStreamer (їх має містити образ системи): $gm"
    fi
    [ "$WANT_CAP" = 1 ] && todo="$todo
  - $(t "let its fastest mode read the screen (only the small luch-kms helper gets that permission)" \
        "разрешить самому быстрому режиму читать экран (это право получит только маленький помощник luch-kms)" \
      "дозволити найшвидшому режиму читати екран (це право отримає лише маленький помічник luch-kms)")"
    [ "$NEED_UINPUT" = 1 ] && todo="$todo
  - $(t "let a tablet's pen (pressure, tilt) and gamepads reach this computer (a udev rule for /dev/uinput)" \
        "пускать перо планшета (нажим, наклон) и геймпады на этот компьютер (правило udev для /dev/uinput)" \
      "пропускати перо планшета (натиск, нахил) і геймпади на цей комп’ютер (правило udev для /dev/uinput)")"
    [ "$NEED_AVAHI" = 1 ] && todo="$todo
  - $(t "turn on finding devices on the network (Avahi)" "включить поиск устройств в сети (Avahi)" \
      "увімкнути пошук пристроїв у мережі (Avahi)")"
    [ "$NEED_PUBLISH" = 1 ] && todo="$todo
  - $(t "let TVs see this computer on the network (Avahi publishing, off on SteamOS)" \
        "дать телевизорам видеть этот компьютер в сети (публикация Avahi, на SteamOS выключена)" \
      "дати телевізорам бачити цей комп’ютер у мережі (публікація Avahi, на SteamOS вимкнена)")"
    [ -n "$FW" ] && todo="$todo
  - $(t "let the TV through the firewall ($FW)" "пропустить ТВ через файрвол ($FW)" \
      "пропустити ТБ через брандмауер ($FW)")"
    if [ -n "$todo" ] && [ "$NOSUDO" = 0 ] && have_root; then
        printf '%s%s\n' "$(t "Luch needs your password once, to:" "Луч один раз спросит пароль, чтобы:" \
            "Luch один раз запитає пароль, щоб:")" "$todo"
        if ask_tty "$(t "Go on? [Y/n]" "Продолжить? [Д/н]" \
            "Продовжити? [Т/н]")"; then
            SUDO=1
            if ! root_ask; then
                SUDO=0
                # A Steam Deck's user has no password until one is set.
                [ "$OS" = steamos ] && t "On a Steam Deck, set a password first: type passwd here, then run this line again." \
                    "На Steam Deck сначала задайте пароль: наберите здесь passwd, потом запустите эту строку снова." \
                    "На Steam Deck спершу задайте пароль: наберіть тут passwd, потім запустіть цей рядок знову."
            fi
        fi
        [ "$SUDO" = 1 ] || t "Fine: Luch is installed without these; run this again any time to add them." \
            "Хорошо: Луч ставится без этого; запустите установку снова, когда захотите." \
            "Добре: Luch встановлюється без цього; запустіть встановлення знову, коли захочете."
    fi
    if [ "$SUDO" = 1 ]; then
        if [ -n "$MISSING" ] && [ "$FIXED" = 0 ]; then
            # shellcheck disable=SC2086 # one word per package
            install_packages $MISSING || t "Some packages did not install: $MISSING" "Не все пакеты поставились: $MISSING" \
                "Не всі пакети встановилися: $MISSING"
        fi
        if [ "$NEED_UINPUT" = 1 ]; then
            uinput_rule || t "The pen and gamepad rule was not written: a pen stays a mouse." \
                "Правило для пера и геймпадов не записано: перо остаётся мышью." \
                "Правило для пера та геймпадів не записано: перо залишається мишею."
        fi
        if [ "$NEED_AVAHI" = 1 ]; then root systemctl enable --now avahi-daemon || :; fi
        if [ "$NEED_PUBLISH" = 1 ]; then
            root sed -i -E 's/^(disable-(user-service-)?publishing)=yes/\1=no/' /etc/avahi/avahi-daemon.conf &&
                root systemctl try-restart avahi-daemon || :
        fi
        [ -n "$FW" ] && { open_firewall || t "The firewall was not changed." "Файрвол не изменён." \
            "Брандмауер не змінено."; }
    fi
fi

# ---------- the programs ----------

if [ "$MODE" = source ]; then
    have cargo || die "$(t "Building needs Rust (https://rustup.rs) and the libraries listed in docs/building.md. Or use the one-line install, which builds nothing." \
        "Для сборки нужен Rust (https://rustup.rs) и библиотеки из docs/building.md. Или поставьте одной строкой: там ничего не собирается." \
        "Для збирання потрібні Rust (https://rustup.rs) і бібліотеки з docs/building.md. Або встановіть одним рядком: там нічого не збирається.")"
    for crate in luchd luchctl luch-kms luch-recv luch-gui; do
        cargo install --locked --root "${BIN%/bin}" --path "$SRC/$crate"
    done
fi

# A new file next to the old one, then renamed over it: a running luchd keeps its own. 1 when it was the same.
put() { # src dst mode
    if [ -f "$2" ] && cmp -s "$1" "$2"; then return 1; fi
    mkdir -p "$(dirname "$2")"
    install -m"$3" "$1" "$2.new" && mv -f "$2.new" "$2"
}
if [ "$MODE" = release ]; then
    mkdir -p "$BIN"
    for b in luchd luchctl luch-kms luch-recv luch-gui; do put "$SRC/bin/$b" "$BIN/$b" 755 || :; done
fi
# An older Luch gave the capability to the user's own copy: a new file in its place has none.
if [ -f "$KMS_USER" ] && has_cap "$KMS_USER"; then
    cp "$KMS_USER" "$KMS_USER.new" && mv -f "$KMS_USER.new" "$KMS_USER"
fi
# Root's copy: the user's program, with the capability. Made now when the password was given (or is not needed); in
# update mode luchd's menu asks for it otherwise (update.rs: LUCH_SETCAP, LUCH_KMS_FROM).
kms_ok() { [ -f "$KMS" ] && cmp -s "$KMS_USER" "$KMS" && has_cap "$KMS"; }
# An update runs from luchd, with no terminal: it never asks root at all (not even sudo -n, which leaves a refusal in
# the journal), and luchd offers the one password through polkit.
if [ -f "$KMS_USER" ] && ! kms_ok; then
    if [ "$SUDO" = 1 ]; then kms_root || :
    elif [ "$UPDATE" = 0 ]; then kms_root_quiet 2>/dev/null || :; fi
    if kms_ok; then :
    elif [ "$UPDATE" = 1 ]; then
        echo "LUCH_SETCAP=$KMS"
        echo "LUCH_KMS_FROM=$KMS_USER"
    else
        t "The fast mode is off until this install runs again with the password, or \"Allow the fast mode\" in Luch's menu (the other modes work)." \
            "Быстрый режим выключен, пока установка не запущена снова с паролем или не нажато «Разрешить быстрый режим» в меню Луча (остальные режимы работают)." \
            "Швидкий режим вимкнено, доки не запустити встановлення знову з паролем або не натиснути «Знову дозволити швидкий режим» у меню Luch (інші режими працюють)."
    fi
fi

# ---------- the services ----------

unit() { # name: contrib's unit with this install's paths
    sed "s|%h/.cargo/bin/|$BIN/|" "$SRC/contrib/$1"
    # Root's copy of luch-kms; while there is none, luchd takes the one next to it (without the fast mode).
    if [ "$1" = luchd.service ]; then
        printf '\n[Service]\nEnvironment=LUCH_KMS=%s\n' "$KMS"
    fi
}
mkdir -p "$UNITS"
for u in luchd.service luch-recv.service; do
    unit "$u" >"$UNITS/$u.new"
    if cmp -s "$UNITS/$u.new" "$UNITS/$u"; then rm -f "$UNITS/$u.new"; else mv -f "$UNITS/$u.new" "$UNITS/$u"; fi
done
STARTED=0
if user_systemd; then
    systemctl --user daemon-reload
    # "Start at login" switched off in the tray's menu stays off, also through an update.
    [ -e "$CONF/luch/no-autostart" ] || systemctl --user enable --quiet luchd.service
    if [ "$UPDATE" = 0 ]; then
        systemctl --user restart luchd.service && STARTED=1
        # The receiver (this computer showing another device's screen) is off until switched on: "Receive on this
        # computer" in the GNOME menu, or `luchctl receive on`.
        if systemctl --user is-active --quiet luch-recv.service; then systemctl --user restart luch-recv.service; fi
    fi
fi

# ---------- the desktop ----------

# Luch's copies of GNOME's extension, KDE's widget and the file managers' menus (the layout of `make
# install-integrations`): the window installs them for this person when asked, and luchd brings those installed up to
# date when it starts (luch-integrations).
INTEG=$DATA/luch/integrations
rm -rf "$INTEG.new"
mkdir -p "$INTEG.new/gnome-shell" "$INTEG.new/plasma/toxblh.luch.panel" "$INTEG.new/nautilus" "$INTEG.new/dolphin"
[ -d "$SRC/gnome-extension/$UUID" ] && cp -r "$SRC/gnome-extension/$UUID" "$INTEG.new/gnome-shell/"
[ -d "$SRC/packaging/plasmoid" ] &&
    cp -r "$SRC/packaging/plasmoid/metadata.json" "$SRC/packaging/plasmoid/contents" "$INTEG.new/plasma/toxblh.luch.panel/"
cp "$SRC/contrib/file-managers/nautilus/luch.py" "$INTEG.new/nautilus/"
cp "$SRC"/contrib/file-managers/dolphin/*.desktop "$INTEG.new/dolphin/"
rm -rf "$INTEG" && mv "$INTEG.new" "$INTEG"

# "Show on TV" from Open With in any file manager. It runs luchctl by its full path: a desktop session's PATH often
# lacks ~/.local/bin.
FM=$SRC/contrib/file-managers
desktop_file() { # file, where, mode
    sed "s|^Exec=luchctl |Exec=$BIN/luchctl |; s|^Exec=luch-gui$|Exec=$BIN/luch-gui|" "$1" >"$2.new" &&
        chmod "$3" "$2.new" && mv -f "$2.new" "$2"
}
mkdir -p "$DATA/icons/hicolor/scalable/apps" "$DATA/applications"
[ -f "$SRC/assets/luch.svg" ] && install -m644 "$SRC/assets/luch.svg" "$DATA/icons/hicolor/scalable/apps/luch.svg"
for f in "$FM"/applications/*.desktop; do desktop_file "$f" "$DATA/applications/${f##*/}" 644; done
# The window, in the applications menu.
desktop_file "$SRC/contrib/dev.luch.Luch.desktop" "$DATA/applications/dev.luch.Luch.desktop" 644
# And started from the tray icon, over D-Bus; the bus learns of it without a new login.
mkdir -p "$DATA/dbus-1/services"
desktop_file "$SRC/contrib/dev.luch.Luch.service" "$DATA/dbus-1/services/dev.luch.Luch.service" 644
busctl --user call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig >/dev/null 2>&1 || :
update-desktop-database "$DATA/applications" 2>/dev/null || :
# The browser extension's way to luchd (browser-extension/README.md): a manifest per browser found.
"$BIN/luchctl" browser install >/dev/null 2>&1 || :
if [ -d "$SRC/browser-extension" ]; then
    rm -rf "$DATA/luch/browser-extension"
    mkdir -p "$DATA/luch" && cp -r "$SRC/browser-extension" "$DATA/luch/browser-extension"
fi

# How this install updates (luchd/src/update.rs): a release by itself, a build with git pull.
mkdir -p "$DATA/luch"
version=$(cat "$SRC/VERSION" 2>/dev/null || sed -n 's/^version = "\(.*\)"/\1/p' "$SRC/luchd/Cargo.toml" 2>/dev/null | head -1)
case $MODE in release) kind=release ;; *) kind=source ;; esac
printf 'kind=%s\nbin=%s\nversion=%s\nkms=%s\n' "$kind" "$BIN" "$version" "$KMS" >"$MARKER"
# Kept for --uninstall: sh ~/.local/share/luch/install.sh --uninstall
[ "$SRC/install.sh" = "$DATA/luch/install.sh" ] || install -m644 "$SRC/install.sh" "$DATA/luch/install.sh"

[ -n "${LUCH_CLEAN:-}" ] && rm -rf "$LUCH_CLEAN"
if [ "$UPDATE" = 1 ]; then
    echo "Luch $version installed into $BIN"
    exit 0
fi

# ---------- what next ----------

echo
t "Luch $version is installed." "Луч $version установлен." \
    "Luch $version встановлено."
[ "$STARTED" = 1 ] || t "Its service did not start here: log out and back in, or run: $BIN/luchd" \
    "Его служба здесь не запустилась: выйдите из сеанса и войдите снова, или запустите: $BIN/luchd" \
    "Його служба тут не запустилася: вийдіть із сеансу та ввійдіть знову або запустіть: $BIN/luchd"
[ "$GPU" = nvidia ] && t "Note: NVIDIA graphics cannot send the picture yet (no VA-API encoder); casting files works." \
    "Учтите: видеокарты NVIDIA пока не могут передавать картинку (нет кодировщика VA-API); показ файлов работает." \
    "Зауважте: відеокарти NVIDIA поки не можуть передавати картинку (немає кодувальника VA-API); показ файлів працює."
# The VA plugin registers vapostproc only when a VA-API driver for the GPU answers: the packages alone do not show it.
if [ "$GPU" != nvidia ] && have gst-inspect-1.0 && ! gst-inspect-1.0 vapostproc >/dev/null 2>&1; then
    t "GStreamer finds no VA-API video processing (vapostproc): showing the screen will not work until the GPU's VA-API driver works (vainfo tells). The packages for it: $(packages | tr ' ' '\n' | grep -E 'plugins-bad|plugin-va|^libva|va-driver|media-driver|mesa' | tr '\n' ' ')" \
        "GStreamer не находит обработку видео VA-API (vapostproc): показ экрана не заработает, пока не заработает драйвер VA-API видеокарты (покажет vainfo). Пакеты для этого: $(packages | tr ' ' '\n' | grep -E 'plugins-bad|plugin-va|^libva|va-driver|media-driver|mesa' | tr '\n' ' ')" \
        "GStreamer не знаходить обробку відео VA-API (vapostproc): показ екрана не запрацює, доки не запрацює драйвер VA-API відеокарти (покаже vainfo). Пакети для цього: $(packages | tr ' ' '\n' | grep -E 'plugins-bad|plugin-va|^libva|va-driver|media-driver|mesa' | tr '\n' ' ')"
fi
[ "$FAMILY" = fedora ] && [ "$GPU" = amd ] &&
    t "Fedora's AMD video driver has no H.264/HEVC encoder: for older Radeons install mesa-va-drivers-freeworld from RPM Fusion." \
        "В драйвере AMD у Fedora нет кодировщика H.264/HEVC: для старых Radeon поставьте mesa-va-drivers-freeworld из RPM Fusion." \
        "У драйвері AMD у Fedora немає кодувальника H.264/HEVC: для старих Radeon встановіть mesa-va-drivers-freeworld з RPM Fusion."
if [ -d "$EXT" ]; then
    t "  Open Luch on the TV, then pick the TV in the menu in the top-right corner (Luch)." \
        "  Откройте Луч на телевизоре и выберите телевизор в меню в правом верхнем углу (Луч)." \
        "  Відкрийте Luch на телевізорі й виберіть його в меню у правому верхньому куті (Luch)."
else
    t "  Open Luch on the TV, then Luch in the applications menu of this computer." \
        "  Откройте Луч на телевизоре, затем Луч в меню приложений этого компьютера." \
        "  Відкрийте Luch на телевізорі, потім Luch у меню застосунків цього комп’ютера."
    if have gnome-shell || have plasmashell || have nautilus || have dolphin; then
        t "  Luch in GNOME's top bar, KDE's panel or the file manager's menu, if you like: Luch, Settings, Desktop integration." \
            "  Луч в верхней панели GNOME, на панели KDE или в меню файлового менеджера, по желанию: Луч, Настройки, Встраивание в рабочий стол." \
            "  Luch у верхній панелі GNOME, на панелі KDE чи в меню файлового менеджера, за бажанням: Luch, Налаштування, Вбудовування в робочий стіл."
    fi
fi
case ":$PATH:" in *":$BIN:"*) ;; *) t "  (luchctl is in $BIN, which is not in PATH yet: a new login adds it on most systems.)" \
    "  (luchctl лежит в $BIN, его пока нет в PATH: на большинстве систем он появится после нового входа.)" \
    "  (luchctl лежить у $BIN, а цієї теки ще немає в PATH: на більшості систем вона з’явиться там після нового входу.)" ;; esac
