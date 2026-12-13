#!/bin/sh
# The release on SteamOS, without a Steam Deck: SteamOS's own root filesystem from Valve's recovery image, read-only
# under a writable overlay, the release installed as the deck user, then luchd started on a session bus.
#
#     curl -fsSL https://steamdeck-images.steamos.cloud/recovery/steamdeck-repair-latest.img.bz2 | bzip2 -dc >img/steamos.img
#     docker run --rm --privileged --platform linux/amd64 -v "$PWD/img:/w" -v "$PWD/dist:/dist:ro" \
#         -v "$PWD:/src:ro" alpine:3.20 sh /src/contrib/tests/steamos-test.sh
#
# /dist holds the release tarball (CI's artifact); /src/install.sh replaces the tarball's, to test a change. The
# root partition's offset is the 2026 (3.8) image's: `sfdisk -l` tells another's. SPDX-License-Identifier: GPL-3.0-or-later
set -eu
apk add -q util-linux >/dev/null 2>&1
mkdir -p /lower /ov /r
mount -o ro,loop,offset=$((655360*512)),sizelimit=$((10485760*512)) /w/steamos.img /lower
mount -t tmpfs tmpfs /ov && mkdir -p /ov/u /ov/w
mount -t overlay overlay -o lowerdir=/lower,upperdir=/ov/u,workdir=/ov/w /r
mount --bind /dev /r/dev; mount -t proc proc /r/proc; mount -t sysfs sys /r/sys; mount -t tmpfs tmpfs /r/run; mount -t tmpfs tmpfs /r/tmp
mkdir -p /r/home/deck /r/var/tmp /r/var/lib && ln -sfn /run /r/var/run && chroot /r chown deck:deck /home/deck
cp /etc/resolv.conf /r/etc/resolv.conf 2>/dev/null || :
mkdir -p /r/tmp/luch && tar -xzf /dist/*.tar.gz -C /r/tmp/luch && d=$(ls -d /r/tmp/luch/luch-linux-*) && cp /src/install.sh "$d/install.sh"
echo 'deck ALL=(ALL) NOPASSWD: ALL' > /r/etc/sudoers.d/zz-test
chmod -R a+rX /r/tmp/luch
echo "=== install as deck"
chroot /r su - deck -c "sh ${d#/r}/install.sh --yes" 2>&1
echo "=== libraries"
chroot /r sh -c 'ldd /home/deck/.local/bin/* | grep "not found" || echo "every library found"'
chroot /r sh -c '/usr/bin/getcap /home/deck/.local/bin/luch-kms; grep -E "^disable-(user-service-)?publishing" /etc/avahi/avahi-daemon.conf'
echo "=== luchd on a session bus"
mkdir -p /r/run/dbus; chroot /r dbus-daemon --system --fork
# LUCH_REPORT_DSN empty: luchd and luchctl send no report from a test.
chroot /r su - deck -c 'export LUCH_REPORT_DSN=; dbus-run-session -- sh -c "/home/deck/.local/bin/luchd >/tmp/luchd.log 2>&1 & sleep 8; /home/deck/.local/bin/luchctl update; /home/deck/.local/bin/luchctl list | tail -3; busctl --user get-property dev.luch.Luch1 /dev/luch/Luch1 dev.luch.Luch1 Update; kill %1"; cat /tmp/luchd.log | head -20'
