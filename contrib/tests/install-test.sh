#!/bin/sh
# The one-line install and the update, on a fresh distribution in a container (CI's "install" job, or by hand):
#
#     docker run --rm -v "$PWD/dist:/dist:ro" -v "$PWD/contrib/tests:/t:ro" fedora:43 sh /t/install-test.sh
#
# /dist holds a release as CI makes it: luch-linux-<tag>-<arch>.tar.gz for this machine's uname -m, its .sha256 and
# install.sh. Run as root:
# it adds a user with sudo, serves /dist as a release on 127.0.0.1, installs as that user through the one line
# (curl | sh), checks every program finds its libraries and GStreamer plugins, opens the window under Xvfb, starts
# luchd on a session bus, then
# publishes the same release as a newer version and lets luchd update itself to it: download, SHA-256, install.sh
# --update, restart. SPDX-License-Identifier: GPL-3.0-or-later
set -eu
DIST=${DIST:-/dist}
U=grandma
ARCH=$(uname -m)
say() { printf '\n=== %s\n' "$*"; }
# A step that takes too long fails with its name, instead of the job sitting there until CI kills it: ALT's main
# mirror once served ~25 KB/s for hours (2026-12-11), and the job took two hours instead of two minutes.
fail() { printf '::error::%s\n' "$*" >&2; exit 1; }
limit() { # seconds what command...: runs it with no input (a question gets no answer instead of waiting)
    l_s=$1 l_what=$2; shift 2
    timeout "$l_s" "$@" </dev/null && return 0
    l_code=$?
    [ "$l_code" = 124 ] && fail "$l_what took over $l_s s (a slow mirror?)"
    fail "$l_what failed ($l_code)"
}
# ALT: the image's mirror (ftp.altlinux.org), else the next of the mirrors its sources.list.d lists, whichever
# answers apt-get update in time and then gives packages too, a big one among them (2026-12-16: mirror.yandex.ru
# served the lists and small packages over http but sent the big ones to its CDN over TLS, which ALT's apt without
# apt-https refuses, "Wrong method (without TLS)"; distrib-coffee lagged behind its lists); that mirror then serves
# every package, install.sh's too.
alt_mirror() {
    for m in http://ftp.altlinux.org/pub/distributions/ALTLinux http://mirror.cs.msu.ru/alt \
        http://mirror.mephi.ru/ALTLinux http://mirror.datacenter.by/pub/ALTLinux http://mirror.yandex.ru/altlinux; do
        sed -i -E "s|^(rpm \[alt\]) [^ ]+ |\1 $m |" /etc/apt/sources.list.d/alt.list
        t0=$(date +%s)
        # apt-get update answers 0 when an index failed (datacenter.by has no aarch64): the packages are not found then.
        if timeout 180 apt-get update -qq </dev/null &&
            timeout 180 apt-get install -y -qq --download-only "$@" </dev/null >/dev/null; then
            echo "ALT mirror: $m ($(($(date +%s) - t0)) s)"
            return 0
        fi
        echo "::warning::ALT mirror $m: no lists or no packages within 180 s, trying the next"
    done
    fail "no ALT Sisyphus mirror gave its lists and packages within 180 s"
}

say "tools for the test (not Luch's dependencies: install.sh brings those)"
. /etc/os-release
case $ID in
    ubuntu | debian)
        limit 300 "apt-get update" apt-get update -qq -o Acquire::Retries=3
        limit 600 "the test's tools" env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq -o Acquire::Retries=3 \
            sudo curl python3 dbus binutils >/dev/null ;;
    fedora) limit 600 "the test's tools" dnf install -y -q sudo curl python3 dbus-daemon binutils \
        findutils util-linux shadow-utils >/dev/null ;;
    arch)
        grep -q '^DisableSandbox' /etc/pacman.conf || sed -i '/^\[options\]/a DisableSandbox' /etc/pacman.conf
        limit 600 "the test's tools" pacman -Sy --noconfirm --needed sudo curl python dbus binutils >/dev/null ;;
    # dpkg as on ALT KDE, where install.sh once took ALT for Debian.
    altlinux)
        alt_tools="sudo su glibc-utils curl python3 dbus binutils shadow-utils dpkg"
        # shellcheck disable=SC2086 # a list of packages; libGLX-mesa (install.sh's, 1 MB+) is the big one
        alt_mirror $alt_tools libGLX-mesa
        # shellcheck disable=SC2086
        limit 600 "the test's tools" apt-get install -y -qq $alt_tools >/dev/null ;;
    *) echo "unknown distribution $ID" >&2; exit 2 ;;
esac
id "$U" >/dev/null 2>&1 || useradd -m -s /bin/sh "$U"
mkdir -p /etc/sudoers.d && echo "$U ALL=(ALL) NOPASSWD: ALL" >/etc/sudoers.d/luch-test && chmod 440 /etc/sudoers.d/luch-test
# ALT keeps sudo for the wheel group only.
if [ "$ID" = altlinux ]; then
    groupadd -f wheel; usermod -aG wheel "$U"
    control sudo public 2>/dev/null || :
fi

tar_=$(ls "$DIST"/luch-linux-*-$ARCH.tar.gz | head -1)
name=${tar_##*/}
tag=${name#luch-linux-}; tag=${tag%-$ARCH.tar.gz}
WEB=/srv/luch
mkdir -p "$WEB/$tag" && cp "$DIST/$name" "$DIST/$name.sha256" "$WEB/$tag/" && cp "$DIST/install.sh" "$WEB/"
(cd "$WEB" && python3 -m http.server 8000 --bind 127.0.0.1 >/tmp/http.log 2>&1 &)
sleep 1

say "the one line, as $U ($ID)"
# Twenty minutes for what takes one or two: the system packages come from the distribution's mirror. Into a file, not
# a pipe: timeout ends su, while install.sh's package manager may live on and would hold a pipe open.
code=0
# No program of this test sends a report (LUCH_REPORT_DSN empty: off; su - starts with a clean environment).
timeout 1200 su - "$U" -c "export LUCH_REPORT_DSN=; curl -fsSL http://127.0.0.1:8000/install.sh | LUCH_TAG=$tag LUCH_RELEASE=http://127.0.0.1:8000/$tag sh -s -- --yes" </dev/null >/tmp/install.log 2>&1 || code=$?
cat /tmp/install.log
if [ "$code" = 124 ]; then
    # The package manager's log, in the user's TMPDIR (ALT's is /tmp/.private/<user>).
    find /tmp -name luch-packages.log -exec tail -n 20 {} \; 2>/dev/null
    fail "the one line took over 20 minutes (a slow mirror?)"
fi
H=$(getent passwd "$U" | cut -d: -f6)
for b in luchd luchctl luch-kms luch-recv luch-gui; do test -x "$H/.local/bin/$b" || { echo "missing $b"; exit 1; }; done
if ldd "$H"/.local/bin/* | grep 'not found'; then echo "libraries missing"; exit 1; fi
echo "every library found"
miss=
for p in libgstpipewire libgstpulseaudio libgstopus libgstaudioconvert libgstaudioresample libgstva libgstapp \
    libgstcoreelements libgstvideoparsersbad libgstautodetect; do
    find /usr/lib /usr/lib64 -name "$p.so" 2>/dev/null | grep -q . || miss="$miss $p"
done
[ -z "$miss" ] || { echo "GStreamer plugins missing:$miss"; exit 1; }
echo "every GStreamer plugin found"
# The window loads these while it runs, which ldd does not show.
for lib in libwayland-client.so.0 libxkbcommon.so.0 libxkbcommon-x11.so.0 libEGL.so.1 libX11.so.6; do
    find /usr/lib /usr/lib64 -name "$lib*" 2>/dev/null | grep -q . || { echo "missing $lib"; exit 1; }
done
echo "every library of the window found"
grep -qx "Exec=$H/.local/bin/luch-gui" "$H/.local/share/applications/dev.luch.Luch.desktop"
grep -qx "Exec=$H/.local/bin/luch-gui" "$H/.local/share/dbus-1/services/dev.luch.Luch.service"
test -f "$H/.config/systemd/user/luchd.service" && grep -q "ExecStart=$H/.local/bin/luchd" "$H/.config/systemd/user/luchd.service"
grep -q '^kind=release' "$H/.local/share/luch/install"
# The password was given (sudo without one here): the pen and gamepad rule is written.
grep -q 'TAG+="uaccess"' /etc/udev/rules.d/60-luch-uinput.rules && grep -qx uinput /etc/modules-load.d/luch-uinput.conf
echo "the uinput rule is there"
# Nothing of a desktop is installed by itself: Luch's copies wait for the window (Settings, Desktop integration).
I=$H/.local/share/luch/integrations
for f in gnome-shell/luch@toxblh.github.io/metadata.json plasma/toxblh.luch.panel/metadata.json \
    plasma/toxblh.luch.panel/contents/ui/main.qml nautilus/luch.py dolphin/luch-show.desktop; do
    test -f "$I/$f" || { echo "missing integrations/$f"; exit 1; }
done
for f in gnome-shell/extensions/luch@toxblh.github.io nautilus-python/extensions/luch.py kio/servicemenus/luch-show.desktop; do
    test ! -e "$H/.local/share/$f" || { echo "$f installed without being asked"; exit 1; }
done
echo "the desktops' parts are there to install, and none is installed"

say "the window opens"
# A virtual screen with software GL, only for the test.
case $ID in
    ubuntu | debian) limit 600 Xvfb env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq -o Acquire::Retries=3 \
        xvfb libgl1-mesa-dri >/dev/null ;;
    fedora) limit 600 Xvfb dnf install -y -q xorg-x11-server-Xvfb mesa-dri-drivers >/dev/null ;;
    arch) limit 600 Xvfb pacman -S --noconfirm --needed xorg-server-xvfb mesa >/dev/null ;;
    altlinux) limit 600 Xvfb apt-get install -y -qq xorg-xvfb xorg-dri-swrast >/dev/null ;;
esac
Xvfb :99 -ac -screen 0 1024x768x24 >/tmp/xvfb.log 2>&1 &
xvfb=$!
sleep 2
# Without luchd it shows how to start it; still running after ten seconds, it opened.
code=0
su - "$U" -c "export LUCH_REPORT_DSN=; DISPLAY=:99 timeout 10 dbus-run-session -- .local/bin/luch-gui" >/tmp/gui.log 2>&1 || code=$?
kill $xvfb
[ "$code" = 124 ] || { echo "the window ended by itself ($code)"; cat /tmp/gui.log /tmp/xvfb.log; exit 1; }
echo "the window stayed open"

say "luchd starts and answers on its session bus"
mkdir -p /run/dbus
dbus-daemon --system --fork 2>/dev/null || dbus-daemon --system --fork --nopidfile
# The newer release: the same programs with a mark at the end of luchd, so that the update is seen to land.
next=v99.0.0
mkdir -p /tmp/next && tar -xzf "$DIST/$name" -C /tmp/next
mv "/tmp/next/luch-linux-$tag-$ARCH" "/tmp/next/luch-linux-$next-$ARCH"
printf 'LUCH-TEST-MARK' >>"/tmp/next/luch-linux-$next-$ARCH/bin/luchd"
echo 99.0.0 >"/tmp/next/luch-linux-$next-$ARCH/VERSION"
mkdir -p "$WEB/$next"
(cd /tmp/next && tar czf "$WEB/$next/luch-linux-$next-$ARCH.tar.gz" "luch-linux-$next-$ARCH")
(cd "$WEB/$next" && sha256sum "luch-linux-$next-$ARCH.tar.gz" >"luch-linux-$next-$ARCH.tar.gz.sha256")
cat >"$WEB/latest.json" <<EOF
{"tag_name": "$next", "html_url": "http://127.0.0.1:8000/$next", "draft": false, "prerelease": false, "assets": [
 {"name": "luch-linux-$next-$ARCH.tar.gz", "browser_download_url": "http://127.0.0.1:8000/$next/luch-linux-$next-$ARCH.tar.gz"},
 {"name": "luch-linux-$next-$ARCH.tar.gz.sha256", "browser_download_url": "http://127.0.0.1:8000/$next/luch-linux-$next-$ARCH.tar.gz.sha256"}]}
EOF
cat >/tmp/session.sh <<'EOF'
set -u
export LUCH_REPORT_DSN=
B=$HOME/.local/bin
# A Dolphin that is only there, for luchd to offer its menu.
mkdir -p "$HOME/fake" && printf '#!/bin/sh\nexit 0\n' >"$HOME/fake/dolphin" && chmod 755 "$HOME/fake/dolphin"
PATH=$HOME/fake:$PATH LUCH_UPDATE_URL=http://127.0.0.1:8000/latest.json "$B/luchd" >/tmp/luchd.log 2>&1 &
for i in $(seq 1 30); do "$B/luchctl" update >/tmp/u.txt 2>&1 && break; sleep 1; done
echo "--- desktop integration"
"$B/luchctl" desktop | tee /tmp/desktop.txt
grep -q '^dolphin  *not installed' /tmp/desktop.txt || { echo "Dolphin's menu not offered"; exit 1; }
grep -q '^gnome-shell' /tmp/desktop.txt && { echo "GNOME's extension offered without GNOME"; exit 1; }
"$B/luchctl" desktop install dolphin
grep -qx "Exec=$B/luchctl --pick cast %F" "$HOME/.local/share/kio/servicemenus/luch-show.desktop" ||
    { echo "Dolphin's menu not installed"; exit 1; }
"$B/luchctl" desktop | grep -q '^dolphin  *installed for you' || { echo "Dolphin's menu not seen"; exit 1; }
"$B/luchctl" tray off || { echo "tray off refused"; exit 1; }
[ "$("$B/luchctl" tray)" = off ] || { echo "the tray choice is not kept"; exit 1; }
"$B/luchctl" tray auto || { echo "tray auto refused"; exit 1; }
cat /tmp/u.txt
grep -q "99.0.0 is out" /tmp/u.txt || { echo "no update seen"; cat /tmp/luchd.log; exit 1; }
"$B/luchctl" list | tail -2
echo "--- update now"
timeout 120 "$B/luchctl" update now || { echo "update failed"; cat /tmp/luchd.log; exit 1; }
for i in $(seq 1 30); do
    [ "$(grep -c 'browsing _luch._tcp' /tmp/luchd.log)" -ge 2 ] && break; sleep 1
done
grep -c 'browsing _luch._tcp' /tmp/luchd.log
tail -c 14 "$B/luchd"; echo
grep -q '^version=99.0.0' "$HOME/.local/share/luch/install"
"$B/luchctl" update
grep -E 'update|installed|restart' /tmp/luchd.log
EOF
chmod 755 /tmp/session.sh
su - "$U" -c "dbus-run-session -- sh /tmp/session.sh" 2>&1 | tee /tmp/session.log
grep -q 'LUCH-TEST-MARK' /tmp/session.log || { echo "the update did not land"; exit 1; }
say "uninstall"
su - "$U" -c "sh .local/share/luch/install.sh --uninstall"
test ! -e "$H/.local/bin/luchd"
test ! -e "$H/.local/share/kio/servicemenus/luch-show.desktop"
say "OK: $ID"
