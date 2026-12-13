# Using Luch on Linux

Every way to drive Luch from this computer: the GNOME menu, Phosh, the terminal, the file manager, the browser, and what luchd does on its own.

Install and open **Luch** on the receiver (see [luch-android](https://github.com/Luch-stream/luch-android)).
It appears on the LAN by itself.

**Pairing.** The first time this computer connects to a TV, the TV shows a six-digit code in a corner of its screen
(if something is playing, it asks "Allow?" first); type it in the GNOME dialog that opens, or in the terminal
(`luchctl pair`, or any command that connects asks for it). From then on both know each other: the control channel is
TLS with pinned certificates, the picture and sound are encrypted, and nothing is asked again. `luchctl forget <tv>`
pairs again; a receiver with another certificate under a paired TV's id is refused.

**GNOME:** Quick Settings → **Luch**. A tap mirrors the whole screen in `fast` mode to the last or
only receiver; the arrow opens the list with all modes. While mirroring, the toggle shows the
estimated latency, and the list starts with **Stop mirroring to …**; do not disturb, the sound format (Auto, Opus or
raw PCM) and the web receiver's address are under **More**. A refusal is told in plain words with what to do (`plain.js`). **Show on several TVs…**
(with two receivers or more) offers *This screen on all TVs*, *Music in every room* and *Screen here, sound there*
with every TV ticked, AirPlay speakers too (they play the sound, in step, with a Luch receiver leading, or by
themselves with this computer as "Music in every room"); while it plays, its item lists the TVs with **Remove …**, says how far behind the screen they
are, and has **Add …** for the others (`luchctl group add|remove` too). **This computer plays in step** (on by
default, `luchctl in-step on|off`) plays this computer's own sound as late as the TVs play it, instead of ahead of
them; only the sound can wait, the picture on this screen is the source ([dbus.md](dbus.md), `LocalInStep`). On the TV,
press OK on the remote to show the statistics overlay.

**Phosh** (phones and tablets, Phosh 0.43 or newer): the package `luch-phosh` on ALT (the window's Desktop
integration asks the system to install it, through PackageKit, and switches the tile on), or from source with
`meson setup build phosh-plugin && meson compile -C build && sudo meson install -C build` (needs GTK 3, json-glib,
meson; no Rust). Phosh loads plugins only from its own folder (`<libdir>/phosh/plugins`), so the tile cannot be
installed for one person. Then turn it on in *Mobile Settings → Quick Settings* (`phosh-mobile-settings`), or with
`gsettings set sm.puri.phosh.plugins quick-settings "['luch-quick-setting']"` (from Phosh 0.59 on:
`mobi.phosh.shell.plugins`; keep the tiles already listed there). The **Luch** tile is on while the screen is shown, with the TV's name under it; a tap stops
the show, or shows the screen on the TV shown last (else the first Luch receiver, else the first TV that mirrors) the
first way the phone can capture; the arrow or a long press lists the TVs, each with **Show**, **Play sound** or
**Stop**, and **Open Luch** for the rest. A TV that asks for its code opens Luch's window to type it. With luchd not
running, a tap starts it. On the lock screen the tile only stops a show. The tile and the GNOME one decide alike: both are tested against
`phosh-plugin/tests/tile-cases.json`.

**Terminal:**

```sh
luchctl                                   # interactive: list, f<N> fast, m<N> screen, w<N> window, e<N> extend, s<N> stop
luchctl list
luchctl refresh                           # rescan now; updates arrive asynchronously in TUI/watch
luchctl find                              # mDNS gets nowhere: every LAN address, Bluetooth, the TV's sound, its QR code
luchctl add 192.168.1.20                  # a receiver by its address ([2001:db8::20]:47800 for IPv6) or QR link
luchctl direct "Living room TV"           # no common network: join the TV's own Wi-Fi (asked on the TV), back after
luchctl wifi-direct                       # can this computer reach Miracast TVs over Wi-Fi Direct, and if not, why
luchctl find miracast                     # Miracast TVs over Wi-Fi Direct (screen mirroring open on the TV)
luchctl mirror                            # fast mode; the receiver name is optional when there is only one
luchctl mirror "XGIMI MoGo 4 Laser" window # or monitor | window | virtual
luchctl mirror "Living room TV" --way airplay # another way than the automatic one (`luchctl ways <r>` lists them)
luchctl stats                             # live latency, fps, bitrate
luchctl delay "Living room TV" 60         # a TV with Cast (no Luch app): its playout delay, in ms (default 100)
luchctl stop
luchctl info                              # the receiver's Android and what works worse on it
luchctl audio sync                        # sound: auto | on | off | sync (per receiver, remembered)
luchctl audio format pcm                  # the sound as raw PCM (or opus | auto); `audio format pcm <r>`: one receiver
luchctl pair                              # type the code the TV shows; luchctl paired, luchctl forget <tv>
luchctl pair 1234                         # the code of the AirPlay TV waiting for one (or: pair <tv> <code>)
luchctl pair <tv>                         # an AirPlay TV asking for its password: asked for here, unechoed
luchctl web                               # browsers allowed to watch through the web receiver
luchctl reports                           # crash and error reports the receivers handed over
luchctl report 1 open                     # file one as an issue (or: report 1, report 1 dismiss)
luchctl report "HEVC stutters"            # a problem: one file in Downloads with every log, to hand over
luchctl report --send "HEVC stutters"     # the same, also sent to the developers (no account): says its number
luchctl known                             # every receiver luchd has talked to, on or off, and how to wake it
luchctl wake                              # turn a receiver on from standby and wait for it
luchctl wake "XGIMI MoGo 4 Laser" learn   # pick up its remote's power signal over Bluetooth (receiver off)
luchctl sleep                             # standby, as the remote's power key (needs Luch on in its accessibility settings)
luchctl cast film.mkv film.en.srt         # the receiver plays it itself, in the file's own quality
luchctl cast ~/Pictures/*.jpg             # photos: left and right on the remote go through them
luchctl cast https://example.com/v.m3u8   # the receiver fetches the link; add --relay to fetch it through this computer
luchctl media                             # what plays: position, speed, sound tracks, subtitles
luchctl media pause                       # play | pause | toggle | seek 1:30 | skip -10 | rate 1.5 | audio a2 | sub s0 | sub off
luchctl media watch                       # follow it, also changes made with the TV's remote
luchctl latency on                        # latency lab: a page to film with the TV at 240 fps (docs/latency-lab.md)
luchctl latency analyze clip.mov          # photon-to-photon latency from that video, as a report for an issue
```

**Casting.** A cast file is not mirrored: the receiver plays the original, picking the best version its screen can
show, so a 4K file plays in 4K on a 4K TV even from a laptop with a 1080p screen, and the laptop can be closed (for
a link) or stay free. The TV's remote controls it (OK pauses, left/right skip, down opens speed, sound track and
subtitles); luchctl and the D-Bus API see the same state. Local files are served by luchd on TCP port 47810 to that
receiver only; `--relay` passes a link through luchd too, for links only this computer can open (a company VPN, a
site that needs your login). Android receivers play MP4, MKV, WebM, MPEG-TS, HLS (fragmented MP4 too, with separate
sound tracks) and DASH (with Media3; older receivers: no DASH, no fragmented HLS). A relayed DASH manifest's pieces go
through luchd as well.

**Presenting.** `luchctl present talk.odp` (or *Present…* in the GNOME menu) shows the slides sharp on the TV and
opens a presenter view here: the next slide, your speaker notes, a timer; the mouse is a laser pointer drawn by the
TV, dragging draws, a clicker turns the slides, notifications stay hidden. See [presenting.md](presenting.md).

**From the file manager.** Right-click photos, videos, music, a PDF or an office file: *Show on Living room TV*
(with several receivers, *Show on TV* and their names), and for a PDF or a presentation also *Present on …*, which
opens the presenter view. Several photos are one slideshow. In GNOME Files the menu lists the receivers luchd sees
(the `nautilus-python` package, then `nautilus -q`; [contrib/file-managers/nautilus/luch.py](../contrib/file-managers/nautilus/luch.py));
in Dolphin *Show on TV with Luch* and *Present on TV with Luch…* ask which receiver in a dialog; anywhere else
*Open With → Show on TV* does the same. They all run `luchctl --pick cast …` or `luchctl --pick present …`: with no
terminal, luchctl asks which receiver, a pairing code and says what went wrong through zenity or kdialog. The
*Show on TV* launcher asks for the files first.

**From the browser.** The extension ([Chrome Web Store](https://chromewebstore.google.com/detail/luch-%E2%80%94-send-videos-to-a-t/ekjbcgaelnobmdedabnbedpflgphhdfk); source in [browser-extension/](../browser-extension/README.md)) puts a *To TV* button on
every web video and the TV's controls over the page's player. Each release has it as `luch-browser-extension-*`
files; luchd connects it to itself when it starts (`luchctl browser install` by hand).

**Sound on older receivers.** Android 5 and 6 cannot make the receiver's sound short: it trails the picture by
its audio buffer (`luchctl info` says how much). `auto`, the default, then holds the picture back to match
(`sync`); `on` keeps the picture fastest and lets the sound lag; `off` sends the picture only. On Android 7 and
later `auto` plays the sound as it comes, about 20 ms behind.

**Crash reports.** A receiver keeps short reports of its crashes and errors (no logs, addresses or names) and hands
them to luchd, which keeps them in `~/.config/luch/reports` and shows a notification: click it to open a filled-in
issue for the receiver's project. Nothing is sent anywhere unless you file it.

**Sending a problem report.** **Report a problem…**, say what happened, then **Send** (or `luchctl report --send`):
the report (this computer's and the receivers' logs, with the files you attached) goes at once, with no account, to
the developers' GlitchTip, and you are thanked with its number (LUCH-…) to tell in a chat. Pressing Send is the
consent; nothing goes by itself. With no connection luchd keeps it and sends it by itself later. A build that sends
nothing (`LUCH_REPORT_DSN` empty in luchd's environment) says so and leaves the file in Downloads
([dbus.md](dbus.md), `SendReport`).

**Automatic crash reports.** In a build with that address, luchd, luchctl and luch-recv also send their crashes
and the failures that end a session (the encoder did not start, a decoder failed) by themselves: what failed, where
in the code, the program's version, the OS, its version and the CPU architecture, an anonymous random id of this
computer's Luch, and from luchd its desktop, GPU, versions and last log lines. Never files, user, computer or TV
names, home directories or addresses (taken out of the log lines too), at most once an hour for the same failure and
30 a day.
`luchctl reports auto off` turns it off ([crash-reports.md](crash-reports.md)).

**Turning a receiver on.** luchd remembers every receiver it has connected to, so it can turn one on that is off
(Quick Settings: **Turn on …**, or `luchctl wake`). Nothing goes through the internet; there are two ways, and luchd
tries every one it knows for that receiver:

- *Wake-on-LAN*, for TVs that stay on the network in standby (Sony "Remote start", TCL "Network standby", LG,
  Samsung): luchd notes the TV's MAC address while it is on. Turn that setting on in the TV.
- *The remote's Bluetooth signal*, for projectors and TVs that leave the network in standby (XGIMI and other
  MediaTek-based Google TVs): with the receiver off, run `luchctl wake <r> learn` and press the power key on its
  remote near the computer. luchd then sends that signal itself (through BlueZ; the computer's Bluetooth must be
  on and in range), as the remote does it: a HID keyboard's advertisement for about 2 s. The values can also be set
  by hand: `luchctl wake <r> mac <address>`, `luchctl wake <r> ble <hex>`.

**Receive on this computer.** This computer can be the receiver too: another computer's or a phone's screen in a
window here, with its sound. Turn on *Receive on this computer* in the menu's *More* (or `luchctl receive on`):
it starts `luch-recv` as the user service `luch-recv.service`, now and at every login, and senders list this
computer as "<host> · Luch". The first time a sender connects, a notification shows the six-digit code to type on
it. Details in [luch-recv/README.md](../luch-recv/README.md).

**Your own front-end:** everything is on the session bus, see [dbus.md](dbus.md) (also `Info`,
`SetAudio`/`GetAudio`, `Reports`, `ReportUrl`, `DismissReport`, `Report`, `SendReport`, `Known`, `Wake`,
`LearnWake`, `SetWake`).
