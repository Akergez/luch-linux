#!/bin/sh
# The fast mode's capability (CAP_SYS_ADMIN) goes only to a luch-kms root owns, in a folder root owns. A capability
# on the user's own copy is a way to root: the owner can rewrite the file in place through a shared mapping, and the
# kernel keeps the capability. Throwaway container only, as root (it writes /usr/local and /etc/sudoers.d):
#
#     docker run --rm -v "$PWD:/src:ro" debian:trixie sh /src/contrib/tests/kms-root-test.sh
#
# The release is this checkout with stand-in programs; the system counts as image-based (no packages installed).
# SPDX-License-Identifier: GPL-3.0-or-later
set -u
[ "$(id -u)" = 0 ] && [ -f /.dockerenv ] || { echo "kms-root-test: only as root in a throwaway container" >&2; exit 2; }
PASS=0 FAIL=0
check() { what=$1; shift; if "$@"; then PASS=$((PASS + 1)); echo "  ok   $what"; else FAIL=$((FAIL + 1)); echo "  FAIL $what"; fi; }
cap() { getcap "$1" 2>/dev/null | grep -q cap_sys_admin; }
nocap() { ! cap "$1"; }
owner() { stat -c %U "$1" 2>/dev/null; }
command -v sudo >/dev/null && command -v setcap >/dev/null && command -v findmnt >/dev/null ||
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq sudo libcap2-bin util-linux; } >/dev/null 2>&1
id u >/dev/null 2>&1 || useradd -m -s /bin/sh u
H=/home/u
K=/usr/local/libexec/luch/luch-kms
mkdir -p /run && touch /run/ostree-booted     # image-based: install.sh installs no packages
sudo_on() { echo 'u ALL=(ALL) NOPASSWD: ALL' >/etc/sudoers.d/zz-test; chmod 440 /etc/sudoers.d/zz-test; }
sudo_off() { rm -f /etc/sudoers.d/zz-test; }

# release DIR VERSION: this checkout with stand-in programs, luch-kms saying VERSION
release() {
    rm -rf "$1"; mkdir -p "$1/bin"
    for d in contrib gnome-extension assets browser-extension; do [ -d /src/$d ] && cp -R /src/$d "$1/"; done
    cp /src/install.sh "$1/"
    echo "$2" >"$1/VERSION"
    for b in luchd luchctl luch-recv luch-gui; do printf '#!/bin/sh\nexit 0\n' >"$1/bin/$b"; done
    printf '#!/bin/sh\necho %s\n' "$2" >"$1/bin/luch-kms"
    chmod -R a+rX "$1"; chmod 755 "$1"/bin/*
}
# LUCH_REPORT_DSN empty: no program of this test sends a report.
as_u() { su - u -c "export LUCH_REPORT_DSN=; $*"; }

echo "install, with the password"
sudo_on; release /tmp/r1 1.0.0
as_u "sh /tmp/r1/install.sh --yes" >/tmp/i1.log 2>&1 || { tail -20 /tmp/i1.log; }
check "root's copy is there" test -x $K
check "it is root's" test "$(owner $K)" = root
check "its folder is root's" test "$(owner "$(dirname $K)")" = root
check "it has the capability" cap $K
check "it is the release's" test "$($K)" = 1.0.0
check "the user's copy has no capability" nocap $H/.local/bin/luch-kms
check "luchd is told where root's copy is" grep -q "^Environment=LUCH_KMS=$K\$" $H/.config/systemd/user/luchd.service

echo "update without a password"
sudo_off; release /tmp/r2 2.0.0
as_u "sh /tmp/r2/install.sh --update" >/tmp/u.log 2>&1 || tail -20 /tmp/u.log
check "it asks for root's copy to be renewed" grep -qx "LUCH_SETCAP=$K" /tmp/u.log
check "from the user's new copy" grep -qx "LUCH_KMS_FROM=$H/.local/bin/luch-kms" /tmp/u.log
check "the user's copy is the new one" test "$($H/.local/bin/luch-kms)" = 2.0.0
check "root's copy is left as it was" test "$($K)" = 1.0.0
check "and keeps its capability" cap $K

echo "an update never asks root without a terminal (no refused sudo in the journal); luchd asks through polkit"
sudo_on; release /tmp/r3 3.0.0
mkdir -p /tmp/shim; for r in sudo run0 pkexec doas; do printf '#!/bin/sh\necho "$0 $*" >>/tmp/root-asked\nexit 1\n' >/tmp/shim/$r; done
chmod 755 /tmp/shim/*; rm -f /tmp/root-asked
as_u "PATH=/tmp/shim:\$PATH LUCH_SUDO=sudo sh /tmp/r3/install.sh --update" >/tmp/u3.log 2>&1 || tail -20 /tmp/u3.log
check "root is not asked" test ! -e /tmp/root-asked
check "root's copy is left as it was" test "$($K)" = 1.0.0
check "the password is left for luchd's prompt" grep -qx "LUCH_SETCAP=$K" /tmp/u3.log
check "with the user's copy to make it from" grep -qx "LUCH_KMS_FROM=$H/.local/bin/luch-kms" /tmp/u3.log

echo "the same install by hand, with the password"
as_u "sh /tmp/r3/install.sh --yes" >/tmp/i3.log 2>&1 || tail -20 /tmp/i3.log
check "root's copy is renewed" test "$($K)" = 3.0.0
check "with its capability" cap $K

echo "an older install: the capability on the user's own copy"
sudo_off; rm -rf "$(dirname $K)"
setcap cap_sys_admin+ep $H/.local/bin/luch-kms
release /tmp/r4 3.0.0
as_u "sh /tmp/r4/install.sh --update" >/tmp/u4.log 2>&1 || tail -20 /tmp/u4.log
check "the user's copy loses it" nocap $H/.local/bin/luch-kms
check "and the password is asked for root's copy" grep -qx "LUCH_SETCAP=$K" /tmp/u4.log

echo "the home folder"
check "the capability is never on a file the user owns" sh -c "! getcap -r $H 2>/dev/null | grep -q cap_sys_admin"

echo "what root's step takes from its arguments (the menus hand it luchd's setcap_from, which the user can set)"
sudo_on
sed -n "s/^KMS_ROOT_SH='\(.*\)'\$/\1/p" /src/install.sh >/tmp/ks.sh; chmod 644 /tmp/ks.sh
# root's step as the menus run it: through sudo, as u (a script, so that check's sh -c can run it)
printf '#!/bin/sh\nsu - u -c "sudo sh /tmp/ks.sh $*" >/dev/null 2>&1\n' >/usr/local/bin/ks; chmod 755 /usr/local/bin/ks
as_u "printf '#!/bin/sh\necho mine\n' >$H/k; chmod 755 $H/k"
check "the user's own plain file is taken" sh -c "ks $H/k $K setcap && [ \"\$($K)\" = mine ] && getcap $K | grep -q cap_sys_admin"
as_u "ln -sf /etc/shadow $H/k-link"
check "a link to /etc/shadow is refused" sh -c "! ks $H/k-link $K setcap"
check "and root's copy is still the user's file, not /etc/shadow" sh -c "[ \"\$($K)\" = mine ] && ! cmp -s /etc/shadow $K"
check "a file of root's is refused" sh -c "! ks /etc/shadow $K setcap"
id v >/dev/null 2>&1 || useradd -m -s /bin/sh v
printf '#!/bin/sh\necho v\n' >/home/v/k; chown v: /home/v/k; chmod 755 /home/v/k /home/v
check "another user's file is refused" sh -c "! ks /home/v/k $K setcap && [ \"\$($K)\" = mine ]"
check "root's copy goes nowhere else" sh -c "! ks $H/k /etc/luch-kms setcap && [ ! -e /etc/luch-kms ]"
as_u "printf '#!/bin/sh\ntouch /pwned\n' >$H/setcap; chmod 755 $H/setcap"
check "no program of the user's runs as setcap" sh -c "! ks $H/k $K $H/setcap && [ ! -e /pwned ]"
sudo_off

echo "$PASS passed, $FAIL failed"
[ "$FAIL" = 0 ]
