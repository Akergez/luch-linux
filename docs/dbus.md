# D-Bus API — `dev.luch.Luch1`

[Русская версия](dbus.ru.md) · [Українська версія](dbus.uk.md)

`luchd` owns the well-known name **`dev.luch.Luch1`** on the **session bus** and serves one object,
**`/dev/luch/Luch1`**, with one interface, **`dev.luch.Luch1`**. Everything the CLI (`luchctl`), the
GNOME extension, the KDE widget (`packaging/plasmoid/`) and the Phosh tile (`phosh-plugin/`: `Receivers`, `Devices`, `Sources`, `Mirror`, `StopMirror`,
`Refresh`, `RefreshLevels`, and the signals `ReceiversChanged`, `LevelsChanged`, `MirrorProgress`, `MirrorFailed`) do
goes through it, so any other front-end can do the same.

```sh
gdbus introspect --session --dest dev.luch.Luch1 --object-path /dev/luch/Luch1
```

## Receivers

A receiver is a Luch device on the LAN, found through mDNS (`_luch._tcp`, via Avahi, over IPv4 and IPv6).
Receivers seen only on point-to-point links (VPN tunnels) are ignored. If one appears on several
interfaces, the one on the main LAN interface wins. Of its addresses, an IPv4 one is taken first (outside
169.254/16), else a global or unique-local IPv6 one, else its IPv6 link-local one with the interface as its
zone (`fe80::1%wlan0`), 169.254/16 last (PROTOCOL.md 2). Every socket to a receiver is bound to the
interface it was discovered on, so a full-tunnel VPN never carries the stream; the media goes from the
control connection's own address, in its family. The ask port, the file server and the web receiver listen on
IPv4 and IPv6 together.

Avahi's `ItemNew`/`ItemRemove` events drive the list. Every minute the daemon re-enumerates
the advertised services and resolves their SRV/TXT/address records again, including previous
timeouts. A temporary resolution failure preserves the last known receiver; `ItemRemove`
removes it and cancels any pending lookup.

Where mDNS does not get through (hotel and guest Wi-Fi, client isolation, some VPNs) the daemon climbs a ladder
(PROTOCOL.md section 1): together with mDNS it asks every address of each LAN interface's subnet (a /24, at most
a /22 around this computer, never through a VPN) for the control port with a probe `hello`; after 4 s with nothing
it listens for receivers' cards over Bluetooth LE (BlueZ) while advertising that it is looking. Only on request
(`Find("all")`) does it also listen on the microphone for the TV saying its card by sound, and look through the
camera for the TV's QR code. Every receiver found any way is checked with a real hello and joins the same list;
`Discovered()` says how each was found. Receivers heard over Bluetooth are listed nearest (strongest signal) first,
the others by name. One found other than by mDNS leaves the list when it no longer answers at the next climb.

Where no network joins the computer and the TV at all (client isolation, no common LAN), a TV whose Bluetooth card
offers it can be reached **directly** (`Direct`): over a Bluetooth LE channel to the TV (L2CAP, the PSM in its card)
the daemon runs the TV's usual TLS (pinned; pairing with the code if not paired yet) and asks for its Wi-Fi Direct
network; the TV asks its person, makes the network and hands over its name and passphrase; the computer joins it as
a plain Wi-Fi network through NetworkManager (a volatile connection, never the default route, so Ethernet keeps the
internet), connects to the TV there like to any receiver, and goes back to its own Wi-Fi when that session ends or
on `DirectOff` (or at the next start, after a crash). Never automatic: it takes the computer off its Wi-Fi. The
ladder's `direct` way (part of `all`) only says which TVs offer it.

### TVs without Luch

TVs that do not run Luch are in the same list and play what `Cast` gives them ([other-tvs.md](other-tvs.md)):
Chromecasts and Google TVs (mDNS `_googlecast._tcp` through Avahi, ids `cast:<id>`) and DLNA/UPnP renderers (SSDP
M-SEARCH for `MediaRenderer:1` at start, every minute and on `Refresh`, ids `dlna:<UDN>`). A TV is one row whatever
it speaks: the ways that share an address are put together, and the best one names the row and is used, Luch first,
then Cast, then DLNA. `Devices` tells the kind and every way; the `transport` option of `Cast` picks another one.
Miracast sinks are rows too, and only mirror ([miracast.md](miracast.md)): on the network (MS-MICE, mDNS
`_display._tcp`, ids `miracast:<container_id>`) and over Wi-Fi Direct (heard by `Find("miracast")`, ids
`miracast:<its P2P address>`, [wifi-direct.md](wifi-direct.md)). A TV both ways is one row; `Mirror` tries MS-MICE
(no radio change) and goes on to Wi-Fi Direct by itself when MICE cannot reach the sink (not after a PIN asked for or
a Deny); `MirrorFailed` then names both ways' reasons. A way named by its own id is used alone.

Such a TV plays media and photos (the first picture), with subtitles where it reads them; it cannot show documents
or open its YouTube app from here, and `Connect` fails with `NotSupported` (`Mirror` and `Cast` reach it without
connecting). `Mirror` goes over the TV's best way that mirrors (`mirror` in `Devices`: Cast Streaming, then
Miracast, then AirPlay, and last of all DLNA, as a live MPEG-TS the TV plays several seconds late,
[other-tvs.md](other-tvs.md#dlnas-screen-the-last-resort); the `audio` source goes over Cast, AirPlay or DLNA's live
sound stream, not Miracast); without one it fails with `NotSupported`. A DLNA TV that will not take the live video
answers `Mirror` with its refusal in words ("<TV> will not play this computer's screen as a live video (...)"); one
that never fetches it, or gives up on it, ends the show with `MirrorFailed` ("<TV> did not fetch this computer's
screen", "<TV> could not play this computer's screen"). A Miracast sink set to ask for a PIN is paired like a Luch receiver:
`Mirror` (or `Connect`) fails with "... asks for pairing ...", `Pairing` says `"digits": 8`, `Pair(id, pin)` with the
8 digits it shows, then `Mirror` again ([miracast.md](miracast.md#a-sink-that-asks-for-a-pin)). Over Wi-Fi Direct
`Mirror` returns at once and the group is made meanwhile (up to a minute while the TV asks "Allow?"): its steps come
as `MirrorProgress`, a failure as `MirrorFailed`, and the row counts as mirroring (`StopMirror` ends the attempt). One
TV at a time that way. A cast TV's state comes
as `media_state` in `MediaState`/`MediaStateChanged` like a Luch receiver's, polled once a second over DLNA. Its
volume can be set with `SetVolume` while it plays for us.

### AirPlay devices

AirPlay speakers, TVs, Apple TVs, HomePods and Macs with "AirPlay Receiver" on (mDNS `_airplay._tcp` and
`_raop._tcp` through Avahi, ids `airplay:<device id>`, kind `airplay`, between Cast and DLNA; after DLNA when it
plays no links) take this computer's sound: `Mirror(id, "audio")` plays it there, as the audio-only show to a Luch
receiver, until `StopMirror`; it shows as mirroring in `Receivers`, `Stats` has its numbers, `SetVolume` (and the
volume keys) its volume. AirPlay 2 where the device pairs the HomeKit way, else AirPlay 1 (RAOP):
[airplay.md](airplay.md).

An Apple TV or an AirPlay 2 TV (LG, Samsung, Sony, Vizio, a Mac) also shows this screen: `Mirror(id, "fast" |
"monitor" | "window" | "virtual")` (and `MirrorSized`) mirrors it there with its sound, H.264 at the device's screen
size, until `StopMirror`; `Stats`' `receiver` part then has `way` `airplay-mirror`, `latency` (`low`, `normal`,
`wireless`, `lg`, `fixed`: `LUCH_AIRPLAY_LATENCY`), `video_lead_ms`, `audio_lead_ms`, `fps`, `mbps`, `frames`,
`dropped`, `keyframes_asked`, `feedback`. A device that mirrors only with FairPlay (an Apple TV 3, a Roku, a receiver
app) answers `NotSupported` in words, as does a speaker. `Cast` plays a video, a song or a link there (the play
queue, or `/play` on older Apple TVs; a photo with `/photo` where it takes it, else mirrored as a still picture that
`photo_index`/`next`/`prev` turn), its state as `MediaStateChanged` and `MediaCommand` as for a Chromecast (subtitle
and sound track choice only for HLS streams, whose renditions it reads: a file has no `tracks`). Its `stopped`
carries the TV's `reason` and a `detail` in words; a mirroring the device ended says its reason in the same way
(`MirrorFailed` when it went away or failed). For `monitor`/`window`/`virtual` the mirroring session starts at the
first picture, however long the screen-sharing dialog takes. `Connect` is refused: there
is nothing to connect to first. A TV that speaks DLNA or Cast and AirPlay is one row named by the better way; `Mirror`
on it goes over AirPlay. A device of its Home's people only (`acl` 1) answers `AccessDenied` saying to allow everyone
on the same network.

A device that asks for a code or its password answers `Mirror` with `AccessDenied`
("... asks for pairing: type the code it shows (`luchctl pair <id>`)", "... asks for its AirPlay password: ...") and
`PairChanged` (`step` `code` or `password`, `way` `airplay`). The code is as long as the TV makes it: nothing in
AirPlay says it (it is SRP's password); an Apple TV and the AirPlay 2 TVs of LG, Samsung, Sony, Vizio and Roku show 4
digits. So `code` has `min_digits` 4 and `max_digits` 8, and `hint_digits` 4 where the TV is known to show 4 (its model
AppleTV..., or another maker's TV by its feature bits): a hint for the field, never a limit; front-ends send it on OK
or Enter only, never by themselves at some length. `Pair(id, code)` takes the code's digits (spaces and dashes between
them dropped; fewer than 4 or more than 8, or anything but digits, is `InvalidArgs` and the TV's code stays pending) or
the password as typed; it pairs, the pairing is kept
in `~/.config/luch/airplay.json`, and the next `Mirror` needs nothing. An AirPlay 1 password is kept unchecked
(nothing to check it against then): the next `Mirror` checks it, and a refusal of it forgets it and asks again ("...
asks for its AirPlay password again, the one typed did not work: ...", `password` with `wrong` true). A `code` or
`password` asked is let go after 3 min, at once when the TV closes the pairing's connection, on `CancelPair(id)` (the
person gave up), and when a session starts: `PairChanged` then says `{"step": "none"}`. While a TV's code waits, nothing
is sent to it: a `Mirror` (or a cast) meanwhile answers the same "asks for pairing" and repeats `PairChanged` `code`,
with no new code on the TV; a second try while one goes on (connecting, or a typed code being checked) answers
"connecting or pairing with it now: wait a moment". A TV that refuses new tries after wrong codes (HomeKit's backoff) gets nothing until the
time it said is over: `Mirror` and `Pair` answer "... refuses new tries for a while after wrong codes: try again in N
s". A code typed for a TV that asked for one, with none waiting any more, is refused ("no longer shows that code"),
never sent as a password. `luchctl pair <digits>` gives a
lone number only to an AirPlay TV at step `code`, never as a password. A device that refuses this computer (a Mac whose
"Allow AirPlay for" is "Current User") is told with the setting to change; a busy one with `Failed`.
Its `Stats`: `sender` (`fps`: packets a second, `mbps`) and `airplay`: `proto` (`airplay2` or `raop`), `pairing`
(`transient`, `paired`, `raop`), `delay_ms` (how long after it is heard here each sound plays), `margin_ms` (how early
the newest packet went out), `packets`, `resent`, `timing_asks` (the device's clock requests) and `volume`.

In a group (`MirrorGroup`, `AddToGroup`, `RemoveFromGroup`) an AirPlay device is a speaker, role `audio` (`both` is
taken as that, `video` is refused), with a Luch receiver leading, or AirPlay devices alone with source `audio` (this
computer leads them and plays in step with them when `LocalInStep` is on; the group ends with its last device): it plays each sound frame when the receivers present
it, at the group's D plus its own `SetOffset`. It needs D to be 300 ms at least (`need_ms`), so a group with one
plays that late (in `interactive` the picture then waits for it beyond the tolerance, as for any slow speaker). Its
entry in the group's `members` has `airplay` too: the numbers above, `delay_ms` being D plus its offset, `timed`
`pts` and `flushes` (the clean jumps a change of D or of its offset made). `SetVolume` works on it as alone.

## Methods

### `Receivers() → a(sssssqbb)`

Returns every known receiver as a tuple:

| # | Type | Meaning |
|---|------|---------|
| 0 | `s` | receiver id (stable UUID from its TXT record) |
| 1 | `s` | human name, e.g. `XGIMI MoGo 4 Laser` |
| 2 | `s` | model |
| 3 | `s` | address: IPv4, or IPv6 (`2001:db8::20`, a link-local one with its zone: `fe80::1%wlan0`) |
| 4 | `s` | network interface it was found on |
| 5 | `q` | control port |
| 6 | `b` | a control channel is open (a TV without Luch: it plays something for us) |
| 7 | `b` | mirroring is running |

### `Devices() → s`

Every row of `Receivers` as JSON, with how luchd reaches it: `id`, `name`, `model`, `address`, `kind` (`luch`,
`cast`, `dlna`, `airplay`, `miracast`: the way used; a TV heard only over Wi-Fi Direct has the address
`p2p:<its address>`), `can` (what that way does: `mirror`, `media`, `photo`, `doc`, `apps`, `volume`, `subs`, `rate`,
and `audio`: this computer's sound over AirPlay, also on a row whose other way names it; `mirror` likewise when
another way shows the screen), `control_ms` (about how long a command takes to show on the TV), `mirror` (the kind of
the way `Mirror` uses, or `null` when the TV cannot mirror; it may differ from `kind`), `transports` (every way to
this TV, best first, as `{"kind","id","can","control_ms"}`: what each would do when picked by hand; Miracast over
the network adds `"via": "mice"`), and
`levels` once the TV told its volume or battery (PROTOCOL.md 4e, `RefreshLevels`): `{"text": "🔊 35% · 🔋 80%",
"volume": 35, "muted": false, "battery": 80, "charging": false}`, the numbers it has (no `volume` from a TV that keeps
it in its amplifier, no `battery` without one), `text` as every Luch sender shows it next to the TV's name (no battery in it at 100%: a TV that told only a full battery has no `levels`);
`show` when a Luch TV shows something (PROTOCOL.md 4o; told only to a computer paired with it, over TLS; an
unpaired one hears only that it is busy): `{"text": "▶ showing Big Buck Bunny from Linux Laptop", "buttons":
[{"do": "pause", "label": "Pause"}, {"do": "skip", "by": -10, "label": "Back 10 s"}, ...]}`, `text` as every Luch
sender shows it after the levels (`⏸ paused …`, `▶ busy`, `from this device` for this computer's own show), each
button what `ShowControl` sends for it, in the menu's order;
`move` on the row where this computer's own show plays (media it cast that has not ended, a mirror, its sound alone;
PROTOCOL.md 4p): the other TVs it may go to with `MoveShow`, in the list's order, as `[{"id": "luch-2", "label":
"Bedroom TV", "enabled": true}, {"id": "dlna:5f1c…", "label": "Kitchen TV — cannot show this screen", "enabled":
false, "reason": "cannot show this screen"}]` (the reasons: `does not play videos`, `cannot show this screen`,
`cannot play this sound`; luch-proto's `handover::targets` over the rows, a Luch receiver by its welcome's `modes`),
left out: a row without a screen (a speaker) for media or a mirror (for this computer's sound the rule above decides),
and a row that holds a show of this computer's already (a mirror, a group's member, media it cast that plays), which a
move would end; missing when there is nothing to move or nowhere to go; and
`"possible": true` on a row heard over Wi-Fi Direct that answered without a WFD IE (a TV that tells only sources
sending theirs, which NetworkManager cannot send before it connects): maybe a screen, a row of its own (never merged
into a LAN row), shown under the Miracast search; `Mirror` on it connects as on any Miracast row, and once connected
its WFD IE is read again; `"screen": false` on a device without a screen (a HomePod, an AirPort, an AirPlay speaker: its `can` has no
`mirror`, `media` or `photo`; TVs have no `screen` field; a Google Cast speaker or speaker group and a DLNA renderer
that plays sound alone are such rows too, their `can` `audio` and `volume`, a renderer's also `media`), `"group":
true` on a Google Cast speaker group (a row of its own, never merged with the device it is announced from), and
`sound_ms` (on the row and on each way of `transports`) where this computer's sound alone plays seconds late: a Cast
group or a DLNA renderer through a live HTTP stream (about 3000), a Cast speaker through Cast Streaming (about 300;
3000 once it refused Cast Streaming); `screen_ms` where the screen shows seconds late (about 3000: DLNA's live
MPEG-TS), on that way of `transports` and on the row when its mirroring takes it (`"mirror": "dlna"`), which the apps
mark slow wherever they offer it. `Mirror(id, "audio")` on such a row plays this computer's sound there
(docs/other-tvs.md, "Speakers"); `SetVolume` is the speaker's own volume. `Mirror` with a way's own id from `transports` uses that
way when it mirrors (a Cast or Luch TV that is a Miracast sink too). The apps show each way with its icon and a line
from `assets/transports/` (`ways.json`), and a row without a screen as a speaker.

```json
[{"id": "cast:1c4f…", "name": "Living room TV", "model": "Chromecast", "address": "192.168.1.41", "kind": "cast",
  "can": ["mirror", "media", "photo", "volume", "subs", "rate"], "control_ms": 150, "mirror": "cast",
  "transports": [{"kind": "cast", "id": "cast:1c4f…", "can": ["mirror", "media", "photo", "volume", "subs", "rate"], "control_ms": 150},
                 {"kind": "dlna", "id": "dlna:5f1c…", "can": ["media", "photo", "volume", "subs"], "control_ms": 600}]}]
```

### `Refresh()`

Requests an immediate Avahi rescan and resolution of advertised services, and an SSDP search. Returns immediately;
read `Receivers()` for the current cache and listen for `ReceiversChanged()` for updates.
Overlapping requests share in-flight lookups. This does not connect to receivers or interrupt
active streams. The GNOME menu calls it when opened; the TUI calls it on entry and on `r`/Enter.
The CLI also exposes `luchctl refresh`. It also starts the automatic discovery ladder (`Find("auto")`), at most
once every 30 s; luchd climbs it once by itself a second after it starts.

### `RefreshLevels()`

Asks every TV listed for its volume, and its battery when it has one (PROTOCOL.md 4e), and returns at once: a Luch
receiver not connected with a probe `hello` (the TV shows and keeps nothing; over TLS with its pin when it is paired
with this computer, so that its welcome also says what it shows, `show`; when TLS fails otherwise than by time, the
plain port in the time left, for the levels only), a Google Cast TV for its status
(`GET_STATUS`), a DLNA renderer over RenderingControl (`GetVolume`, `GetMute`). All at once, each given 1.5 s; each
answer comes as `LevelsChanged` and in `Devices`' `levels`, one that does not come leaves the old values. A connected
receiver is not asked: it pushes every change (`volume`, `device`, the battery in `stats`), and `SetVolume`'s answer
counts too. The GNOME menu, the window and the browser's popup call it when they open; `luchctl levels` waits for the
answers, `luchctl list` shows the last known.

### `Find(s mode)`

Climbs the discovery ladder; returns at once, progress comes as `FindProgress`. `mode`: `auto` (mDNS and the
sweep of the LAN, then Bluetooth), `all` (then also sound and the camera, which need the person: the TV says its
address when asked, the code is held up to the camera; and which TVs nearby offer a direct connection), or a
comma-separated list of `mdns`, `scan`, `ble`, `sound`, `qr`, `direct`, `miracast` (Miracast TVs over Wi-Fi Direct,
also part of `all`: the search takes the radio off its channel for a moment) to try at once. A climb already running is left to finish. Invalid modes fail with `InvalidArgs`.
`luchctl find [mode]` (default `all`) prints what it tries. A climb a client asked for counts as an open picker while it
runs (`Picker`): Miracast screens are searched for in the background meanwhile; its own `miracast` rung is one of
the schedule's bursts (a full one), never a second search beside it.

### `Picker(b open)`

A front-end where a person chooses a screen (the GNOME menu, luch-gui's window, the browser's popup) says that it
opened (`true`) or closed (`false`). While at least one is open, luchd searches for Miracast screens over Wi-Fi
Direct by itself, in bursts, so that TVs with screen mirroring open show up without "Search harder"
([wifi-direct.md](wifi-direct.md#searching-in-the-background)): 12 s when the first picker opens, then 8 s every
42 s, every 75 s once it has been open 2 minutes, and none after 5 minutes without anything done in it (`Picker(true)`
again, a `Find`, a `Mirror` or `Cast` from it). Never while this computer shows something (any way), holds a direct
connection or a Miracast group, and never with `MiracastSearch` off. The last picker closing stops a burst at once.
Each caller on the bus counts once however often it says `true`; a caller that leaves the bus counts as closed. A TV
found during an open picker stays listed until the last picker closes, or until the search stops for a picker left
idle (5 minutes with nothing done in it); then what was heard is forgotten 5 minutes after it was last heard, as
always. Returns at once.

### `FindStatus() → s`

The last `FindProgress` as JSON (see below); `"running": false` with no rungs before the first climb.

### `Discovered() → s`

How each listed receiver was found: `{"<id>":{"via":["mdns","scan"],"rssi":-48}}`. `via` holds `mdns`, `scan`,
`ble`, `sound`, `qr` (its QR link through `AddReceiver`), `manual` or `direct` (over its own Wi-Fi network);
`rssi` (dBm) is the Bluetooth signal when it was heard, else `null`.

### `Direct(s key) → s`

Connects to a TV over its own Wi-Fi Direct network (see above). `key`: `""` for the nearest TV offering it, else
the start of its id (as its Bluetooth card says it, 8 hex digits) or its name; a TV not heard lately is listened
for first (12 s). Returns at once with `{"leaves": "<the Wi-Fi network this computer leaves>"|null}`; the steps
come as `DirectChanged`. A TV not paired yet asks for pairing: `PairChanged` and `Pair` then use `key`'s 8 hex
digits as the id. Fails at once without NetworkManager or Wi-Fi, while another one is under way, or while on a TV's
network already. `luchctl direct [r]`.

### `WifiDirect() → s`

Wi-Fi Direct on this computer, for Miracast TVs ([wifi-direct.md](wifi-direct.md)), as JSON:
`{"caps": {"find", "connect", "concurrency", "reasons", "hints"}, "up", "sinks"}`. `find` and `connect` name what
does it (`"wpa_supplicant"`, `"wpa_supplicant+NetworkManager"`, `"NetworkManager"`) or are `null`; `reasons` say
in words why not (no P2P in the driver, iwd, wpa_supplicant built without it, the Flatpak sandbox, no
NetworkManager); `concurrency` is whether the Wi-Fi keeps its network while a group is up (`any-channel`,
`same-channel`, `never`, `unknown`); `hints` what would make it better (wpa_supplicant's D-Bus policy, a firewall).
`up` is the interface of a group up now; `sinks` the TVs heard lately with what their WFD IE says (`role`,
`available`, `rtsp_port`, `max_mbps`, `hdcp`, `uibc`, `owner`: keeps its own group), `possible` (answered without a
WFD IE: maybe a screen, see `Devices`), `heard` (`p2p`: a Wi-Fi Direct search; `beacon`: a group owner's beacon in the
Wi-Fi scan, no search needed) and `mice` (`{"host", "ips"}`: an MS-MICE sink's own words in its WSC vendor
extension; it is mirrored over the LAN then). `search` says where the background search stands: `{"on"
(MiracastSearch), "pickers" (open now), "state" ("searching", "waiting", "closed", "off", "busy" or "idle"),
"next_s" (when waiting), "how" ("NetworkManager" or "wpa_supplicant", and whether NetworkManager took our WFD IE and
discovery type: "options")}`. Those TVs are also rows of `Devices` with kind `miracast`, beside the same TV's LAN row
when it can be told. `luchctl wifi-direct`.

### `DirectOff() → s`

Ends the session over the TV's network and goes back to the Wi-Fi network before; returns what it did ("back on
'Home'"). `luchctl direct off`.

### `DirectStatus() → s`

Where it stands, as `DirectChanged` says it.

### `DirectOffers() → s`

`{"offers": [{"key": "0b6f1c2a", "name": "Living room TV", "rssi": -52}], "leaves": "Home"|null}`: the TVs heard
over Bluetooth in the last 2 minutes that offer a direct connection, nearest first (named when this computer knows
them), and the Wi-Fi network a direct connection would leave, for the question to ask first.

### `AddReceiver(s link) → s`

Lists a receiver from what a person has: its QR link (`luch://connect?host=…&port=…&t=…`, an IPv6 host in
brackets: `host=[2001:db8::20]`) or its address (`host`, `host:port`, an IPv6 one alone or as `[2001:db8::20]:47800`;
a zone is dropped, a link-local address tried through each LAN; a name is refused). It is checked with a probe hello from the interface that reaches it (never a VPN); a
pairing token in the link goes with the next `Connect`. Returns the receiver's id; one already listed keeps its
entry, at the address it was found at first (`Receivers` says which; `luchctl add` says so), and one left out as not
answering there is listed again when it answers at that address (elsewhere, AddReceiver says mDNS still has the
old one). This computer's own receiver (luch-recv) fails with words saying it is. `luchctl add <link|address>`.

### `Connect(s id) → s`

Opens the control channel (JSON lines; TLS to a receiver that offers it, PROTOCOL.md 3a) and keeps it alive with a
ping every second.
Returns the receiver's `welcome` message as a JSON string: decoders, maximum size, hardware
passport (`hw`) and decoder benchmark (`bench`). `Mirror` connects by itself, so calling this is
optional.

Before connecting, resolves the selected receiver again to obtain its current address and port,
sharing an existing lookup if one is running. A resolution error fails the connection attempt
but keeps the last known entry in the list.

A receiver this computer has not paired with yet shows a code on its screen (maybe after its person allows the
connection there): `Connect`, and everything that connects by itself (`Mirror`, `Cast`, `Sleep`, `SetVolume`), then
fails with `AccessDenied` saying "… asks for pairing … (`luchctl pair <id>`)" while the connection waits for the code
(`Pair`); `PairChanged` tells front-ends to ask for it. A paired receiver is checked against its pinned certificate:
another one under its id, or no TLS where there was TLS, is refused with `AccessDenied`.

Errors: `org.freedesktop.DBus.Error.InvalidArgs` for an unknown id, `org.freedesktop.DBus.Error.Failed`
if already connected or the handshake fails, `org.freedesktop.DBus.Error.AccessDenied` for pairing (above).

### `Pair(s id, s code) → s`

The code shown on a receiver that asked for pairing, as typed (six digits, spaces allowed). luchd and the receiver
check it digit by digit and pin each other's certificate; returns the `welcome`, and the receiver is connected. A
wrong code ends this pairing (the TV shows a new code on the next `Connect`). Errors read as they are meant to be
shown: "wrong code …", "Living room TV refused the connection", "… ignores this computer for 59 min".

For a Miracast sink (`Pairing` says `"digits": 8`) it is the PIN on the sink's screen; it returns
`{"t":"pin","accepted":true}`, and the next `Mirror` uses the proved connection. A wrong PIN fails with "wrong PIN …".

### `Pairing(s id) → s`

Where pairing stands, as JSON: `step` `none`, `allow` (the TV asks its person first), `code` (call `Pair`), `paired`
or `failed` (with `reason` in words); `name`, `digits`. An AirPlay TV's `code` has `min_digits`, `max_digits` and maybe
`hint_digits` instead of `digits` (above), and it may ask `password`. Its `code` has `wait_s` while the TV refuses
tries (HomeKit's backoff: an LG after codes shown before): the code on its screen is checked after that many seconds,
and a `Pair` sooner is refused with the wait ("... refuses tries for N s: then type the code on its screen again"),
the code kept.

### `Paired() → s`, `Forget(s id)`

The receivers this computer is paired with (`id`, `name`, `fp`: the SHA-256 of their certificate, `paired`: unix
time), and forgetting one: the next `Connect` pairs again.

### `Disconnect(s id)`

Sends `bye` and closes the control channel. Running mirroring stops with it.

### `Mirror(s id, s source)`

Starts mirroring to the receiver, connecting first if needed. Returns as soon as the session is set
up. `source` selects how the screen is captured:

| `source` | Capture | Latency | Notes |
|----------|---------|---------|-------|
| `fast` | KMS scanout via the `luch-kms` helper, EGL→NV12, VA-API encode | lowest (≈5–6 ms on the sender) | whole primary monitor; `luch-kms` needs `CAP_SYS_ADMIN` |
| `monitor` | screencast portal (PipeWire, DMA-BUF) | ≈15–25 ms on the sender | GNOME asks which screen once, then remembers it |
| `window` | screencast portal | as `monitor` | a single window |
| `virtual` | screencast portal, virtual monitor | as `monitor` | extends the desktop with a new display. Under Niri with virtual outputs (`niri-virtual`): a headless output of exactly the stream size is created for the session and removed afterwards, recorded through Niri's ScreenCast without a picker |
| `fast169` | as `fast` | as `fast` | Niri only: the monitor is switched to a 16:9 mode (the closest one at least as wide as the stream) for the session and restored afterwards, also after a `luchd` crash or restart; no letterbox, no scaling |
| `monitor:NAME`, `window:XID` | the X server (below) | as `monitor` | the monitor (`monitor:HDMI-1`) or window (`window:0x3a00007`, hex or decimal) to show, from `Screens` |

**X11 without the portal** (LUCH-44). An X11 session (Cinnamon, MATE, Xfce, i3, GNOME or KDE on Xorg) whose
xdg-desktop-portal has no `org.freedesktop.portal.ScreenCast` is recorded from the X server itself: GStreamer's
`ximagesrc` (without XDamage, the pointer drawn in), one monitor's area by XRandR or one window by its XID, which it
follows as it moves and is resized; the frames come in memory and go to the same encoders (VA-API through
`vapostproc` where it works, H.264 on the CPU otherwise). There is no dialog: `monitor` shows the monitor named, else
the primary one; `window` shows the window named, else the one the person clicks (the pointer becomes a crosshair,
a right click cancels; `Stats` says `{"state": "asking", "asks": "click", "waiting_for": ...}` meanwhile, as it says
`"asks": "dialog"` while the portal's dialog is up, and turns to `click` where the portal did not share and the X
server is asked instead; a named monitor or window asks nobody). A dialog given up on (nobody answered in 2 minutes,
or the show was stopped) is closed with its request (`Request.Close`), then its session. A window that is closed
ends the show (`MirrorFailed` says so); one minimized keeps its last picture where the window manager unmaps it, and
goes on being shown where it does not (Cinnamon's Muffin keeps minimized and covered windows drawn). Where the portal has ScreenCast (GNOME, KDE on Xorg) it is asked
first, and the X server is the way when it refuses or fails (not when the person cancels its dialog). A named
monitor or window always goes the X server's way, and is refused in words where luchd does not record the X server
(Wayland, `LUCH_CAPTURE=portal`). A Wayland session whose user unit only has XWayland's `DISPLAY` is told by the
compositor's socket in `XDG_RUNTIME_DIR` and is not taken for X11. `virtual` is refused there (no second screen). The
receiver's input goes in by XTest (docs/input.md). `LUCH_CAPTURE=x11` or `portal` decides it by hand. Needs `ximagesrc`
(gstreamer1.0-plugins-good).

The codec is the most compact one this GPU encodes on that path and the receiver decodes in hardware
about as fast as the others by its own benchmark (`welcome.bench`): AV1, else HEVC, else H.264 (`fast`
encodes all three, the portal modes AV1 and H.264). `SetCodec(s id, s codec)` (`auto`, `av1`, `hevc`,
`avc`) forces one for a receiver when both ends can do it; `GetCodec(s id)` reads the choice. Audio (Opus, 5 ms frames) is captured from the default output's
monitor in every mode.

In `virtual` mode, the receiver’s display size is used for the virtual monitor, capture and
encoded stream. Android receivers supply physical display modes (`hw.display.modes`, the largest
resolution wins); browser receivers supply screen dimensions in physical pixels. Decoder `max`
is not used as the display size. Older receivers without display information fall back to
1920×1080; NV12 dimensions are rounded down to even pixels. GNOME places the new monitor to the
right of the rightmost active monitor, aligned at its top edge, using a temporary configuration.
The GNOME extension draws the real cursor texture over this monitor to work around missing
cursor repaints in Mutter, while keeping capture and encoding on the GPU. The stream stats
identify this connector as `sender.virtual_monitor` (null for other capture modes).
GNOME 50 still labels portal-created monitors `MetaVendor`: its API has no display-name setter.

Errors: `InvalidArgs` for a bad `source` or unknown id, `Failed` if already mirroring. A failure after the call has
returned comes as `MirrorFailed`.

On a TV with Google Cast (a `cast:` id) the same sources mirror through Cast Streaming, with no app on the TV: the
TV's mirroring receiver is launched, and takes one of the codecs this computer encodes (H.264 first) and Opus sound,
or AAC when it takes no Opus. Its sockets are bound to the interface the TV was found on, in its address's family. The picture is fitted to what the TV asks for, at most its `maxBitRate`. The TV plays every frame a set
playout delay after capture: 100 ms unless `LUCH_CAST_DELAY_MS` or `SetPlayoutDelay` says otherwise. Stop,
`SetVolume`, another phone casting, and the app closed on the TV work as for a Luch receiver. `Failed` when the TV
takes none of the codecs offered.

While a session runs, `luchd` holds `org.freedesktop.ScreenSaver.Inhibit` (KDE, GNOME and Steam answer it), so the
screen does not go to sleep under the stream: a sleeping screen has nothing to capture. Nothing happens where nothing
answers that interface.

### `MirrorSized(s id, s source, u width, u height)`

Like `Mirror`, with the stream size in pixels (even numbers, 320x240 to 7680x4320). `Mirror` is
`MirrorSized` with 0x0, which means the default size (`LUCH_SIZE` when set; otherwise the receiver’s native display size for `virtual`, 1920x1080 for other modes). The video bitrate grows with the square root of the pixel count (4K gets
twice the 1080p rate). The sizes a receiver can show are in `welcome.hw.display.modes` and
`welcome.hw.video`; a receiver's decoder may not keep up with 4K at 60 fps, so check `Stats`.

### `MirrorGroup(as ids, as roles, s source, s mode)`

Mirrors to several receivers in step (PROTOCOL.md 4k): `ids[0]` shows the picture, every receiver presents what its
role says (AirPlay devices among `ids` are speakers, `audio`, and the first Luch receiver is `ids[0]`'s place; a group
of AirPlay devices only plays sound, source `audio`) (`video`, `audio` or `both`; the first one's is `video` or `both`, or `audio` with source `audio`). `mode` `interactive` keeps the picture
as fast as alone and lets the sound wait for it (a TV and a speaker); `watch` gives every receiver the same playout
delay, at least 150 ms (speakers in several rooms, a wall of TVs). Every receiver must be connected (it is connected
when it is not) and announce `sync` in its welcome; a busy or older one is refused. `StopMirror` on any member ends the
group; a member that leaves by itself (the first one too) is dropped and the others go on; the last one out ends it.
The picture is H.264 when a member that shows it cannot decode HEVC. `Stats` of any member then has a `group` part:
`id`, `mode`, `sound_only`, `d_video_ms`, `d_audio_ms` and the members playing now, each with `id`, `name`, `role`,
`need_ms`, `video_pts_ms`, `route`, `offset_ms` (an AirPlay device: `need_ms` 300, and `airplay`); and `local`, this computer (`LocalInStep`): `in_step` (the setting),
`playing`, and while it plays `sink` (the output it plays to), `offset_ms`, `delay_ms` (D plus the offset: how late
it plays), `latency_ms` (what the capture adds), `sink_latency_ms` (the output's own, as PulseAudio or PipeWire
report it), `need_ms` (what D must at least be for it, counted with the receivers' up to 500 ms), `late` (its
output needs more than the group waits), or `why` it does not:
`off`, `local_audio_off`, `no_cast_sink` (no `pactl`, the null sink not made), `no_output`, `recording_elsewhere`
(luchd records something else than the null sink at the moment), `no_sink` (no `pulsesink`).

### `AddToGroup(s member, s id, s role)`

Puts receiver `id` into the running group that `member` (any receiver in it) plays in. It is connected when it is not
(and asks for pairing as any connection does), must announce `sync` and not be playing anything; it gets the group's
`timeline` and current D, and its picture starts at the group's next keyframe (one is asked for at once, merged with
any other request) and its sound at the next OpusHead: never a P-frame of a picture it did not have. When it needs a
larger D, D rises once for everyone at the same frame. `role` is `video`, `audio` or `both`; `""` is `both`, or
`audio` in a group of sound only (where a picture role is refused). A group playing HEVC refuses a receiver without an
HEVC decoder for a picture role. Answered once it plays, or with why not (10 s at most). An AirPlay device joins as a
speaker (`""` or `audio`): its session opens first (pairing as for `Mirror`), and it plays from the group's next D on,
which its need is part of already.

### `RemoveFromGroup(s id)`

Takes receiver `id` out of the group it plays in: it gets `stop` (an AirPlay device: `TEARDOWN`), the others play on
untouched; the last one out ends the group. `InvalidArgs` when it is in none.

### `SetOffset(s id, d ms)`

A receiver's own correction in ms, positive = later, within ±1000 (the slider of a group, or a calibration's
result). It is kept per receiver and output route (a TV with and without its soundbar are two entries), saved, and
applied at once when the receiver is playing in a group (the group's `Stats` show it). An AirPlay device's is one entry
(its route is `unknown`): it plays at D plus it, from a clean jump (`FLUSH`). `id` `local` is this computer playing in step
(`LocalInStep`), kept per output (its PulseAudio sink name: the speakers and a headset are two entries) and applied
within a second. A route without a saved value starts from a preset: HDMI ARC
+40 ms, a Bluetooth speaker whose delay the platform does not report +150 ms.

### `Sources() → as`

Capture sources usable on this machine, best first: `fast` (only when `luch-kms` is installed),
`fast169` (Niri), `virtual` (Niri with virtual outputs, otherwise the portal one; not on X11 without the portal),
`monitor`, `window`. Front-ends should offer just these.

### `Screens() → s`

What `monitor` and `window` can show, as JSON: `route` is `portal` (the desktop's dialog picks: both lists empty),
`x11` (luchd records the X server, see `Mirror`) or `portal-then-x11`. On `x11`, `monitors` (`name`, `x`, `y`,
`width`, `height`, `primary`) and `windows` (`id` as `0x…`, `title`, `app` from WM_CLASS, `width`, `height`; the
window manager's list without docks, the desktop and minimized windows), each with the `source` that shows it:

```json
{"route":"x11",
 "monitors":[{"id":"HDMI-1","name":"HDMI-1","x":1920,"y":0,"width":1920,"height":1080,"primary":false,"source":"monitor:HDMI-1"}],
 "windows":[{"id":"0x3a00007","title":"Notes","app":"Xed","width":800,"height":600,"source":"window:0x3a00007"}]}
```

Luch's window asks from these when a window, or one of several monitors, is shown; `luchctl screens` lists them and
`luchctl mirror [r] window` asks on the terminal.

### `Capabilities(s id) → s`

The receiver's last `welcome` as JSON (`hw`, `bench`, decoders), `{}` until the control channel has
been opened once (`Connect` or `Mirror`). It never connects by itself. For a TV without Luch:
`{"kind","modes","name","model"}`, `modes` being `media` and `photo`.

### `StopMirror(s id)`

Stops mirroring and tells the receiver (`stop`). The control channel stays open.

### `CancelPair(s id) → b`

The person gave up an AirPlay TV's code (a dialog's Cancel, `luchctl pair --cancel <id>`): the code waits no more,
the TV takes it away, `PairChanged` says `none`, and the next `Mirror` may ask for a new one. Nothing else stops.
Returns whether a code was waiting.

### `Stats(s id) → s`

Live numbers as JSON, refreshed every second while mirroring, `{}` otherwise. While a show over Wi-Fi Direct makes its
group: `{"state": "connecting", "way": "wifi-direct", "step", "say"}` (as `MirrorProgress`).

```json
{
  "est_ms": 13.5,
  "sender":   {"rtt_ms": 3.7, "host_ms": 5.6, "fps": 45, "mbps": 2.1, "encoder": "hevc_vaapi", "res": "1920x1080"},
  "receiver": {"decode_ms": 6.0, "fps": 47, "lost": 0, "dropped": 3, "decoder": "OMX.MS.HEVC.Decoder"}
}
```

- `rtt_ms` — round trip of the control-channel ping.
- `host_ms` — capture → encoded packet on the sender (scanout flip time in `fast` mode).
- `decode_ms` — the receiver's decoder time, as it reports it.
- `est_ms` — `host_ms + rtt_ms / 2 + decode_ms`; the display's own latency is not included.
- `receiver.audio` — from a receiver that reports it (luch-recv), its sound playout: `underruns`,
  `overflow_dropped`, `plc` (frames concealed), `stretched`, `late`, `repaired` (frames played from a copy in a later
  packet), `dropped`/`repeated` (samples the clock
  regulator took out or put in), `resyncs`, `target_ms`, `jitter_ms`, `audio_ms_p50`/`audio_ms_p99` (arrival to the
  device). [docs/audio.md](audio.md) says what each one means.
- On a TV mirrored through Cast Streaming, `receiver` is the sender's view of it instead:
  `{"way": "cast-stream", "delay_ms", "receiver_delay_ms", "rtt_ms", "ack_lag_ms", "retransmits", "dropped",
  "video": {...}, "audio": {...}}`. `delay_ms` is the playout delay asked for, `receiver_delay_ms` the one the TV's
  feedback says it plays at, `ack_lag_ms` capture to the TV's ACK, `retransmits` packets sent again on its NACKs,
  `dropped` frames not sent because too many were unacknowledged (a key frame follows). Per stream: `frames`,
  `in_flight`, `kickstarts`, `plis`.
- `idr` — keyframe requests: `asked`, `merged` (into one already pending: a group's members that lost the same
  frame) and `sent` (IDRs forced). At most one IDR per 500 ms for the whole session; a request within that wait is
  kept and served at its end.

The same sender numbers are sent to the receiver (`sender_stats`, protocol/schema/sender_stats.json) for its on-screen
overlay, with `capture` (`screen`, or `screen_off` when the screen saver says the screen is off or locked) so that a
receiver that gets sound and no picture can say why; there `virtual_monitor` is true or false, here its connector.

Mirroring to a Miracast sink, `receiver` holds the session instead: `way` (`miracast`), `sink`, `agent`, `mode`,
`codec`, `sound`, `latency_mode`, `idr_requests`, `mbps`, `quirks`, `hdcp_offered`, `uibc_offered` and the stream's
counters ([miracast.md](miracast.md#stats)).

### `Info(s id) → s`

What a person should know about a receiver, as JSON: `paired` (its certificate is pinned), `encrypted` (the
channel open now is TLS), `android` (e.g. `Android 5.1`; empty until it has been
connected once), `limits` (what works worse on its Android, in plain words), `audio_latency_ms` (how far its sound
trails the picture), `audio` (the sound mode in use), `audio_format` (the sound format chosen for it,
`SetAudioFormat`) and `plays` (the sound formats it plays that luchd sends, best first). From the receiver's `welcome` (`sdk`, `limits`).

### `SetAudio(s id, s mode)` / `GetAudio(s id) → s`

The sound for the next show to a receiver, remembered in `~/.config/luch/audio`:

| `mode` | Sound |
|--------|-------|
| `auto` (default) | `sync` where the receiver cannot make its sound short (`audio_lag`: Android 5 and 6), else `on` |
| `on` | played as it arrives, `audio_latency_ms` after the picture |
| `off` | not sent: the picture only, the lowest latency |
| `sync` | the receiver holds each picture back by its audio delay, so both come out together |

### `SetAudioFormat(s id, s format)` / `GetAudioFormat(s id) → s`, property `DefaultAudioFormat` (s, read-write)

The format the sound goes in (PROTOCOL.md 4), remembered in `~/.config/luch/audio-format`. `DefaultAudioFormat` is
the one for every receiver; `SetAudioFormat` gives one receiver its own, and `default` takes it back to the one for
all (`GetAudioFormat` says `default` for a receiver without its own).

| `format` | Sound |
|----------|-------|
| `auto` (default) | the receiver's own order: the first of its welcome's `hw.audio` that luchd sends (Opus on Android and luch-recv, PCM on the iOS app) |
| `opus` | Opus, 5 ms packets at 128 kbit/s: small, the network barely notices it |
| `pcm` | raw 16-bit PCM, 48 kHz stereo, 5 ms frames (960 bytes): no encoder or decoder in the way, about 1.5 Mbit/s |

A format the receiver does not play falls back to the best one it does, said in the log. A group's sound is one
stream: the format of the receiver that leads (the first one with sound), when every member with sound plays it, else
the next it has that they all play. The web receiver lists what the browser plays (Opus by WebCodecs, PCM by an
AudioWorklet); its id is new each visit, so only `DefaultAudioFormat` reaches it.

### `SetInputChoice(s id, s choice)` / `InputChoice(s id) → s`

Whether a receiver's touch screen, keyboard, mouse and gamepads may control this computer without asking
(PROTOCOL.md 4i, [input.md](input.md)): `ask` (default: a notification asks at its first use in a session, with
allow once / always / don't allow) or `always` (what "Always allow" saves). Kept in `~/.config/luch/input`;
`ask` takes an `always` back from the next session.
### `SetPlayoutDelay(s id, u ms)`

The playout delay for mirroring through Cast Streaming, 1 to 5000 ms: how long after capture a TV with Cast shows a
frame. With an `id` mirroring through Cast it changes that session from its next frame (the TV is told in the frame
itself), and the next sessions too; with `""` only the next sessions. Not kept across restarts of luchd
(`LUCH_CAST_DELAY_MS` is). A TV may keep a longer delay than asked: `Stats` says what it plays at. Errors:
`InvalidArgs` out of range, or for an id not mirroring through Cast.

### `LatencyLab(s id, b on) → s`

The latency lab ([latency-lab.md](latency-lab.md)). `on`: serves a page on `127.0.0.1` (a free port) and returns its
address; opened full screen, it counts this screen's refreshes in Gray code under a QR code of the stream's setup
(version, capture mode, codec, bitrate, size, ping, luchd's own figures). The receiver is told
`{"t":"latency","on":true}` (PROTOCOL.md 4j, now or when mirroring to it starts) and draws its own pattern in the TV's
bottom right corner. Off: the page's server stops, the receiver takes its pattern away, `""` is returned. `id` may be
empty while exactly one receiver is mirroring.

### `Reports() → s`, `ReportUrl(s id) → s`, `DismissReport(s id)`

Crash and error reports the receivers handed over (luchd asks for them with `"want": ["reports"]`), as a JSON array,
oldest first; each as the receiver sent it plus `receiver_model`. Kept in `~/.config/luch/reports` and announced
with a desktop notification that opens the issue. `ReportUrl` is that link (the receiver project's new-issue page
with title and body filled in); `DismissReport` forgets one.

### `Report(s text, b keep_names) → s`

"Report a problem": one file for a person to hand over (a chat, an issue), `Luch-report-YYYY-MM-DD-HHMM.zip` in the
XDG Downloads folder. Nothing is sent anywhere. Inside: `about.txt` (`text`, the versions of Luch, the OS, the desktop,
the machine; each receiver's model, Android, Luch version, decoders and caps from its welcome, the numbers of its
session now or of the last one), `computer/luchd.log` (the last ~1 MB of `journalctl --user -u luchd`),
`computer/gnome-shell.log` (the GNOME extension's lines), `receivers/<name>.log` and `crash-reports/` (the reports
of `Reports`). Each receiver connected now, and each known one on the network that is paired (a short TLS channel of
its own, so the TV shows nothing), is asked for its log (`{"t":"logs"}`, luch-android PROTOCOL.md) at once, 10 s at
most each; one that does not answer, an older one and an unpaired one are noted instead. Unless `keep_names`, IPv4
addresses become `192.0.2.N`, IPv6 `2001:db8::N`, MACs `02:00:00:00:00:NN`, this computer's name and id
`Computer`, the receivers' names and ids `Receiver N`, the login name `user` and the home folder `~`, the same
stand-in each time within the file. Returns JSON: `path`, `description` (a few lines for a chat: what happened,
versions, receivers, the file's name), `issue` (luch-linux's new-issue page with title and body filled in, asking for
the file), `notes` (who gave no log, and why), `can_send` (this build has a report address: `SendReport` works),
`report` (the report's id, 32 hex digits, PROTOCOL.md 6b), `number` (`LUCH-` and its first 8, upper case) and
`attached` (the names of the files attached). Takes up to ~12 s.

### `ReportWith(s text, b keep_names, s options) → s`

`Report` with `options` (JSON, both optional): `files`, absolute paths of files the person attached (a video, a
screenshot: they are sent beside the zip, not put in it), and `report`, a TV's report id to join (PROTOCOL.md 6d, from
`ReportStarted` or `TvReports`): the report then carries that id, so its number is the TV's; and `send` (true: the
report is made to be sent at once, the window's and the extension's Send: in a build that sends it is written to
`$XDG_CACHE_HOME/luch/reports`, not Downloads, and goes from there; without a report address it goes to Downloads as
usual, `can_send` false, the file the person's only way). `Report(text, k)` is
`ReportWith(text, k, "")`. Any program on the session bus may call it, so a file is taken only as a person would
pick one: an absolute path to a regular file, not a link and not empty, with no part of its path (as given and as it
really is) starting with a dot, and nothing under `~/.ssh`, `~/.gnupg`, `~/.config` or `~/.local/share/keyrings`.
Its size and time are noted: `SendReport` does not send a file that changed or went since. Errors: `InvalidArgs` for
a report id that is not 32 lowercase hex digits or a file not taken.

### `SendReport(s path) → s`

The person's Send: the report at `path` (one `Report`
made since luchd started, and the files attached to it; no other file) goes to the developers' GlitchTip (Sentry-compatible), no account needed.
The address is a DSN (`https://<key>@<host>/<project>`) built in with `LUCH_REPORT_DSN=... cargo build`, or the same
variable in luchd's environment (empty: off); a build given none sends to Luch's own project
(`luch_proto::crash::FALLBACK_DSN`) with `environment` `dev`, a release's is `production`. Without one this fails
and `can_send` is false. One Sentry envelope is POSTed to
`https://<host>/api/<project>/envelope/` (`X-Sentry-Auth: Sentry sentry_version=7, sentry_key=<key>,
sentry_client=luch/<version>`): an `event` (level `info`, "Problem report: <first line of what happened>", release
`luch-linux@<version>`, `environment`, tags `app`, `os`, `receivers` (models), `codec`, `report` (the report id) and `uploads`,
contexts `os` and `device`, and in `extra` what happened, `about.txt` and each log of the file by its name, the last
64 KB of each; these texts and the base64 of the files in the event together at most 700 KiB, so the event stays
under GlitchTip's 1 MB: as redacted as the file). Each send is a new event id. The
files (those attached, then the zip) go as PROTOCOL.md 6b says (`luch_proto::report_files`): in their order, each in
the event (base64 under `extra["file:<name>"]`, listed in `extra.attachments`) while those in it stay within 280 KiB,
else `PUT <scheme>://<the DSN's host>/luch-files/<event id>/<name>` after the event is in (listed beforehand in
`extra.uploads`; 200 MiB each, 12 and 400 MiB per event, the rest left out), streamed with its `Content-Length` (no progress for
60 s is a network error; a file over 1 MiB is asked about first with `OPTIONS <its address>?size=<bytes>`, and only
a 2xx (a proxy's own answer too, never taken as done) or a 405/501 lets the PUT go, any other answer counts as the
PUT's; after a 405/501 no file of that report is asked about, and a retry after the PUT's 429 or 503 goes straight to the PUT) and tried again on a network error, `400 incomplete`, 429 and 503 (after `Retry-After`, at most 60 s, or 2, 4, 8, 16 s)
and on `403 event_unknown` (5, 10, 20, 40 s: GlitchTip's queue). No Sentry attachment: GlitchTip drops them. The
report is sent once the event is in. Returns JSON: `number` (`LUCH-` and the report id's first 8 hex digits, for the
person to tell in a chat), `report`, `event_id`, `files` (each `name`, `title`, `bytes`, `way`: `inline`, `upload`
or `left_out`, `sent`, and `error` when it did not go) and `not_sent` (the titles of those). Errors say why
(unreachable, refused key, too many reports now, the same report being sent already: one send of a report at a time).
A report from the outbox (`ReportWith`'s `send`) waits there from the moment it is made, with what is needed to send
it (`<zip>.json`, and its event's id, the same on every try: GlitchTip takes an id once, luch-files answers 409 to a
file it has). luchd sends it by itself if no `SendReport` comes, and tries again (after 1, 2, 4… minutes, then hourly,
also after it restarts) while it cannot go (no connection, 429, 5xx) or a file of it may still go to its event, until
it is in, refused, or a week old. Such a `SendReport` is not an error: the answer is `queued` (true), `why`, `report`
and `number`; with a file that may still go, the usual answer and `later` (true). One that is in leaves the outbox;
one refused stays until luchd's next start, for a Send again. It answers only once the uploads are
done, which can take long: call it with a long timeout.

### `TvReports() → s`

The paired TVs whose person is reporting a problem there now (PROTOCOL.md 6d), as a JSON array of `{id, name,
report, number, time}`, for an hour after each said so. A TV says `report_started` on the ask port (see
`ScreenAsks`): taken only from the TV whose certificate is pinned under its id (anything else is closed, shown
nowhere and not kept), once per report id and at most 5 per TV in 10 minutes; nothing is answered. luchd then shows
"The TV <name> is reporting a problem: describe it here" with "Describe it" (`OpenReport`). Nothing leaves this
computer unless the person sends that report. `luchctl reports tv` lists them, `luchctl report --join <id>` joins.

### `SetMirrorMode(s id, s mode)` / `GetMirrorMode(s id) → s`, property `DefaultMirrorMode` (s, read-write)

What the next show to a TV without Luch leans to, remembered in `~/.config/luch/mirror-mode`. `DefaultMirrorMode`
(or `id` "") is the one for every TV; `SetMirrorMode` gives one TV its own, and `GetMirrorMode` says the one a TV's
next show takes.

| `mode` | Miracast | Google Cast |
|--------|----------|-------------|
| `latency` | Full HD at most | the TV asked for a 40 ms playout delay |
| `balance` (and `auto`, the default) | 4K (H.265, R2 sinks) only for a screen here bigger than 1920x1200 | 100 ms |
| `quality` | 4K wherever the sink and the GPU take it | 250 ms, and always 60 fps |

A Cast TV that drops more than 5% of the frames in the first minute at 60 fps (a TCL's Cast on Android 9 dropped
18%) is noted in `~/.config/luch/mirror-fps` and gets 30 pictures a second from its next show on, but with
`quality`; `Stats` says `fps_next` then. The picture's size is never lowered for it. `ForgetKnown` forgets the note.

### `Known() → s`

Every receiver luchd has connected to (kept in `~/.config/luch/known.json`), as a JSON array: `id`, `name`, `model`,
`address`, `seen` (unix time of the last connection), `mac` and `ble` when known, `online` (on the LAN now), `wake`
(the ways it can be turned on: `wol`, `ble`) and `hint` when it needs something first (an XGIMI without a learned
remote signal).

### `ForgetKnown(s id)`

Takes a receiver out of `Known` (no longer offered to turn on) and forgets what was noted about it (a Cast TV noted
for 30 fps). Its pairing stays: that is `Forget`. `luchctl known forget <receiver>`.

### `Wake(s id) → s`

Turns a known receiver on from standby, every way known for it, and returns those ways (`wol,ble`). `wol`: a
Wake-on-LAN magic packet to the MAC noted from the ARP table while the receiver was on. `ble`: the remote's power-key
advertisement (Bluetooth company id 0x0046, MediaTek) through BlueZ on the system bus, as learned, for 2 s, in a
packet like the remote's own (connectable, discoverable, HID service, keyboard appearance). Fails when there is no
way yet or none of them could be sent (no Bluetooth adapter, Bluetooth off). The receiver then appears through
`ReceiversChanged`.

### `LearnWake(s id, u seconds) → s`

Scans Bluetooth LE for up to `seconds` (5–120) for a MediaTek remote's power-key advertisement, keeps it as the
receiver's `ble` and returns it as hex. The receiver should be off, so that its remote advertises instead of
connecting.

### `SetWake(s id, s kind, s value)`

Sets `kind` `mac` (`aa:bb:cc:dd:ee:ff`) or `ble` (the manufacturer data in hex, without the company id) by hand; an
empty `value` forgets it.

### `Cast(s id, as items, s options) → s`

Shows on the receiver (connecting first if needed) local files or links, played or shown by the receiver itself in their
own quality: a 4K file plays in 4K on a 4K TV whatever this screen is (PROTOCOL.md, section 4b). If every item is a
picture they are photos (left/right on the remote goes through them); otherwise the first video or sound is played,
with any subtitle files (`.srt`, `.vtt`) among the items. Returns `"media"` or `"photo"` once the receiver has taken
it; fails with the receiver's reason (`bad_link`, `media_failed`, `busy`) otherwise. luchd waits 10 s for that first
answer. A TV that could not bring its screen up (`screen_not_shown`, PROTOCOL.md 4, "When the screen does not come
up") does not fail it: the show waits on the TV for a minute while its files stay served, luchd tells the person in
a desktop notification and, for media, in `MediaStateChanged` as `{"state":"waiting","reason":"screen_not_shown"}`. The
late ready takes the notification away; nobody opening it ends the show with `{"state":"stopped","reason":
"screen_not_shown"}` and a notification saying so (an app, which has no stop, after 70 s of luchd's own). Another
error for the waiting show (`no_app`, `photo_failed`...) ends the wait in its own words. While a photo, a document or
an app waits, `MediaState` answers `{"state":"waiting","reason":"screen_not_shown","for":kind}`.

`options` is JSON or `""`: `title`, `start` (seconds), `paused`, `rate`, `subs` (paths or links), `mime` (for a link
without an extension), `poster`, `page` (the browser tab it comes from: `{"title", "icon"}`, the title one line of at most
200 code points, the icon an http(s) link of at most 2048 characters, relayed with the media; PROTOCOL.md 4b, "The page"), `via`, `headers` and `transport` (`luch`, `cast` or `dlna`: another way to the same TV
than the one luchd picks; `InvalidArgs` when the TV has none such). A link is fetched by the receiver itself (`"via":"direct"`, the
default; the computer may go to sleep meanwhile), with `headers` (only `Referer`, `User-Agent`, `Origin`, `Cookie`,
`Authorization`). `"via":"sender"` relays it through luchd: luchd fetches it with those headers and passes the
bytes on unchanged, rewriting HLS playlists to point back at itself. That is for links only this computer can reach:
a company VPN, a site that needs the browser's login, Wi-Fi Direct. Local files always go through luchd.

`through` (with `"via":"sender"`) makes the relay fetch through the browser instead of with this computer's own
network: it is the address of a gateway on `127.0.0.1` (and nothing else) that `luchctl` opens when the browser
extension casts `via: browser`, and luchd asks it for `through` followed by the link, percent-encoded. The gateway
answers with what the browser fetched (its proxy or VPN extension, its cookies) and says where the link ended up in
`X-Luch-URL`; luchd rewrites playlists and manifests against that, and their pieces go through the gateway too
(browser-extension/README.md, "The host's messages").

Files are served on TCP port 47810 (any free port if it is taken), each under a random token and only to the receiver
it was cast to; open that port in a firewall. Nothing is served once the cast ends. For TVs without Luch the server
also answers DLNA's `getcontentFeatures.dlna.org` and `transferMode.dlna.org`, Samsung's `CaptionInfo.sec`, CORS for
a Chromecast's page (with its `OPTIONS` preflight), and serves SubRip files as WebVTT to a Chromecast.

A TV without Luch cannot send a page's headers, so a link with `headers` goes through luchd there unless `via` says
otherwise. On such a TV several photos are an album turned with `MediaCmd` `next`, `prev` and
`{"do":"photo_index","index":n}`, and `"interval": s` (at least 2) in `options` makes it a slideshow (`pause` and `play`
hold it; states carry `interval`); a document is shown as pictures of its pages and returns `"doc"`
([other-tvs.md](other-tvs.md), "What each intent does on each way").

### `MediaCmd(s id, s cmd)`

Controls what the receiver plays: `cmd` is a `media_cmd` without `"t"`, as JSON: `{"do":"play"}`, `pause`, `toggle`,
`{"do":"seek","pos":90}`, `{"do":"skip","by":-10}`, `{"do":"rate","rate":1.5}`, `{"do":"audio","id":"a2"}`,
`{"do":"sub","id":"s0"}` (`null`: off), `{"do":"state"}` (report now).

### `ShowControl(s id, s what, d by)`

Controls what a Luch TV shows, whoever shows it (PROTOCOL.md 4o): `what` is `play`, `pause`, `toggle`, `skip` (by
`by` seconds, negative back; `by` is read for `skip` only), `next`, `prev` or `stop`, as the row's `show.buttons`
offer them. `id` is the row's id or any of its ways: the show is the TV's Luch way's. This computer's own show goes
on the connection that started it. Another's goes on a connection of its own, over TLS with the TV's pin, whose hello
wants only `control`: the TV lets it in quietly (no toast, not listed as connected), and luchd waits 1.5 s for a
refusal. A TV this computer is not paired with is not asked: `AccessDenied`, "not paired" (on its plain port it would
refuse anyway, and an older receiver would take the hello for a sender and ask its person). Fails with the TV's
refusal in words (`nothing is shown on the TV`, `the show cannot do that now`), or when it hung up without an
answer. The new state comes as `LevelsChanged` and in `Devices`. When another device stops this computer's show,
luchd tells the person who did ("Phone stopped the show").

### `MoveShow(s from, s to)`

Moves this computer's own show on the TV `from` (any id of its row) to the TV `to`, one of the row's `move` entries
that is enabled (PROTOCOL.md 4p); returns once the move has begun. Media is cast again to `to` as `Cast` gave it (the
same items, title, subtitles, headers, poster and episodes; converted again for that TV when it cannot decode it and
luchd has a converted retry to send), at the old TV's position moved on by the time since its last `media_state`
(before any, the media sent counts as `loading` at its `start`), its speed on Luch and Cast, paused if it was; once
`to` lists some tracks (empty lists while it loads are none), up to 5 s after the move, the same audio and subtitles are
asked for by language and label (`MediaCmd`). What `to` told before it was asked (a show of ours that ended there) is
not the move's. A mirror or this computer's sound starts on `to` (`Mirror` with the same source) as a second session
while the first goes on: on Cast, AirPlay and Miracast over the LAN it is taken when `Mirror` returns, on a Luch
receiver once it says `ready` (or sends its first keyframe) and over Wi-Fi Direct once the picture is on. The old TV
gets `StopCast` or `StopMirror` only once the new one plays (or holds it paused); its `MediaStateChanged` `stopped`
then says `"reason": "moved"`, so that a client that cast it keeps the show for the `ShowMoved` that follows. While
a mirror still connects there (Wi-Fi Direct, the person accepting it) the 30 s do not run: the session's own limits
end it. A converted retry that cannot be made is a refusal at once. A refusal (`Cast` or `Mirror` failing,
a `media_state` `error` or `ended`, a stop or a closed connection on that TV before it played, a mirror's session
failing or ending there) or 30 s from when it took the request without playing (not counting the time it waits for
someone to open its screen, `screen_not_shown`) stops what the move started there, nothing else (a start it never took
is not stopped), and leaves the old one as it was. The end comes as `ShowMoved` and a desktop notification in the person's language (English, Russian,
Ukrainian): `Moved to Bedroom TV`, or `Could not move to Bedroom TV: <why>. Still on Living room TV.` Fails at once
with `InvalidArgs` for a TV not listed or the one it plays on, `NotSupported` with the greyed entry's label or, for a
TV left out, `<name> — has no screen` or `<name> — shows something of this computer's already`, `Failed` when nothing
of this computer's plays on `from` or a move of either TV is under way. `luchctl move [from] <to>` (by id or name)
waits for the end (200 s at most) and prints it.

### `MediaState(s id) → s`

The last `media_state` (JSON): `state` (`loading`, `playing`, `paused`, `ended`, `error`; `waiting` while the TV has
not opened its player, see `Cast`), `pos`, `dur` (null when
live), `rate`, `w`/`h`, `tracks` (`audio`, `sub` with `id`, `label`), `sel`, `by` (`receiver` when changed on the TV).
`{}` when nothing plays.

### `StopCast(s id)`

Ends what was cast (media or photos) and stops serving its files.

### `Present(s id, s file) → s`

Shows a PDF or a presentation (`.odp`, `.pptx` and the other documents `Cast` turns into PDF) on the receiver and
returns the address of its presenter view, `http://127.0.0.1:<port>/<token>/`, to open in a browser on this computer:
current and next slide, speaker notes, timer, slide counter, laser pointer and ink. On a TV without Luch (Cast,
AirPlay, DLNA) the slides go as pictures, without the laser and the ink; a TV that only mirrors (Miracast) is refused
with `NotSupported`. See [presenting.md](presenting.md). Counts as presenting for `Quiet`.

### `Annotate(s id, s msg)`

Points or draws on what the receiver shows for us: `msg` is a `pointer`, `ink` or `blank` message of PROTOCOL.md 4h
as JSON (coordinates are fractions of the picture). Cleaned (known fields only, coordinates clamped) and passed on
as it comes: a caller sending pointer moves keeps them to one a frame itself. On a TV without Luch showing slides
only `blank` works (a black picture); a pointer or ink is `NotSupported`.

### `SetNav(s id, s nav)`, `NavFailed(s id, s detail)`

The previous and next episode of what a receiver plays for us (PROTOCOL.md 4b, "Episodes"). `nav` is the page's JSON,
an object (`show`, `season`, `episode`, `title`, `prev`, `next`, `outro_at`, `by`) or `null` for none; a Luch receiver
gets it as `media_nav` and offers those episodes; another way to the TV ignores it, as does a receiver that answered
`media_nav` with `unknown` on its current connection (a new connection asks again). Only those fields go on, by
PROTOCOL.md 4b's rule: JSON numbers from 0 to 2^53 - 1, text one plain line of at most 200 code points (control,
invisible and direction characters become spaces). `Cast`'s options take the same `nav` for the first `media`.
`NavFailed` answers a `MediaGo` the caller could not carry out: the receiver hears `nav_failed`. Both are taken only
from the caller of the last `Cast` to that receiver (`AccessDenied` from anyone else), by the id it cast to; another
sender's `Cast` without `nav` takes the last one's episodes off the TV (`media_nav` null).

### `AnswerQuiet(b hide)`

The answer to `QuietAsk`: hide notification banners while presenting or mirroring, or not. Kept until `luchd` stops.

### `Sleep(s id)`

Puts the receiver to standby, as its remote's power key (PROTOCOL.md 4c). Fails with what is missing: the receiver's
accessibility switch for Luch is off, or its Android is older than 9. `Wake` turns it on again.

### `WebClients() → s`, `ApproveWeb(s request, b allow)`, `ForgetWeb(s id)`

The browsers allowed to watch this screen through the web receiver (`id`, `name`, `address`, `allowed`, `used`),
and the one waiting to be (`waiting`, `code`); letting it in or not (the notification's buttons do the same);
forgetting an allowed one (it is asked about again next time).

### `ScreenAsks() → s`, `AnswerScreenAsk(s id, s answer)`, `ScreenAskSetting(s id) → s`, `SetScreenAskSetting(s id, s setting)`

A paired TV may ask for this screen (PROTOCOL.md 4n, in luch-android): luchd takes its request on the ask port
(47804, or any free one), announced as `ask=<port>` in this computer's `_luchsrc._tcp` TXT, over TLS with the
certificates of the pairing. An unpaired TV is answered `not_paired` and nobody is asked. `ScreenAsks` lists the TVs
whose question is up (`id`, `name`, `always`: Allow always is offered); `AnswerScreenAsk` answers one with `allow`,
`allow_always` or `deny`, as the notification's buttons do. On a yes luchd mirrors to that TV as `Mirror(id, "fast")`
does, and a notification with Stop stays while it shows. The setting per TV (JSON `{"setting", "always"}`):
`first` (the default: asked with Allow, Allow always and Deny until Allow always is chosen, then yes at once), `ask`
(asked every time, Allow and Deny) or `never`; another setting forgets Allow always, and so does `Forget`. Kept in
`~/.config/luch/screen-asks.json`. `luchctl asks` does all of it.

## Signals

### `PairChanged(s id, s state)`

Pairing moved on; `state` as in `Pairing`. The GNOME extension asks for the code on `code`.

### `WebApproval(s request, s name, s address, s code)`

A browser opened the web receiver and waits: its page shows `code`. luchd also asks with a desktop notification
(Allow / Deny).

### `ScreenAsked(s id, s name, b always)`

A paired TV asks for this screen and its person is asked (`always`: Allow always is offered). Answered with
`AnswerScreenAsk`; luchd also asks with a desktop notification.

### `ReportStarted(s id, s name, s report)`, `OpenReport(s report, s name)`

A paired TV's person is reporting a problem there (see `TvReports`); and the person pressed "Describe it" on luchd's
notification of it: a UI (the GNOME extension, Luch's window) opens its "Report a problem" form joined to `report`
(`ReportWith` with `{"report": ...}`).

### `MediaStateChanged(s id, s state)`

Every `media_state` from a receiver, and `{"state":"stopped","reason":...}` when it ends.

### `ShowMoved(s from, s to, b moved, s words)`

A `MoveShow` is over: `from` and `to` are the rows' ids, `moved` whether the show is on `to` now, `words` what the
person was told (`Moved to Bedroom TV`, `Could not move to Bedroom TV: it did not start within 30 s. Still on Living
room TV.`), in the person's language). `luchctl native-host` passes it on as `{"event":"moved","from","to"}` when
the show moved and `from` is a receiver its own browser cast to; luch-gui shows "Moving…" on the card until it comes.

### `MediaGo(s id, s to)`

A receiver asks for the other episode (`to`: `"next"` or `"prev"`) of what `Cast` gave it with `nav`. The caller casts
that episode (a new `Cast` to the same id) or calls `NavFailed`; with neither within 30 s luchd tells the receiver it
failed itself. The signal goes to the last caller of `Cast` for that id alone (to everyone when that is not known), and
`luchctl native-host` passes it on as `{"event":"go"}` only for a receiver its own browser cast to. A `to` other than
those two is logged and ignored.

### `FindProgress(s status)`

What the discovery ladder is trying, on every change:

```json
{"running": true, "mode": "all", "found": 0, "elapsed": 4.3,
 "rungs": [{"rung": "mdns", "state": "done", "note": "0 found"},
           {"rung": "scan", "state": "done", "note": "asked 253 addresses on wlan0: no receiver"},
           {"rung": "ble", "state": "running", "note": "listening for receivers over Bluetooth"},
           {"rung": "sound", "state": "waiting", "note": ""}, {"rung": "qr", "state": "waiting", "note": ""}]}
```

`state`: `waiting`, `running`, `done`, `failed` (the note says why: "Bluetooth is off", "no Bluetooth adapter"),
`skipped` (a receiver was found before it was needed). The last one has `"running": false`. The GNOME menu shows
the running rungs instead of "Searching…", and offers "Search harder" (`Find("all")`) when the list is empty.

### `DirectChanged(s status)`

A direct connection's step: `{"step": "...", "name": "Living room TV", ...}`. `step`: `idle`, `looking` (listening
over Bluetooth), `opening` (the TV's Bluetooth channel), `pairing` (with `key`, for `Pair`), `asking` (the TV asks
its person), `joining` (with `ssid`, `band`), `connecting`, `on` (with `id`, `ssid`, `previous`: the network to go
back to), `back` (with `note`) or `failed` (with `reason`). The GNOME menu follows it, offers "Connect directly
(Wi-Fi Direct)…" (asking first) and then "Leave the TV's network".
### `QuietAsk()`

A presentation or a mirroring session began, `Quiet` is `ask` and nobody has answered yet: ask the person (the GNOME
extension does, once a login) and call `AnswerQuiet`.

### `MirrorFailed(s id, s reason)`

A show ended on an error after `Mirror` had returned, for example the portal refusing the capture or the pipeline not
linking, a Miracast TV over Wi-Fi Direct refusing or not answering, or its group lost mid-show. `reason` is what luchd
writes to its log, in English, fit to show as details. One signal for each receiver
that was in the show, after `ReceiversChanged` has reported it gone. It is not sent when a person or the receiver ended
the show, and it does not replace the error of a call such as `Mirror`.

### `MirrorProgress(s id, s state)`

A show to a Miracast TV over Wi-Fi Direct on its way, between `Mirror` and its picture ([miracast.md](miracast.md#over-wi-fi-direct)).
`state` is JSON: `{"step": "switching" | "preparing" | "looking" | "asking" | "allow" | "connecting", "say": the step in
words}` ("MICE didn't answer, trying Wi-Fi Direct…", "Wi-Fi Direct on this computer is getting ready…", "Looking for
the TV…", "Asking the TV…", "Waiting for Allow on the TV", "Connecting…"), then `{"step": "on", "say"}` or `{"step":
"failed", "reason"}`. The same step is in `Stats` meanwhile. luchctl prints the words; the GNOME menu shows them in the
row and tells the TV's Allow.

A try that fails halfway (the group did not form, the TV took no address) is tried again, up to three in all, each
asking the TV for the other role first: `"retrying"` ("Trying again…"). A show whose way to the TV gives out while it
plays (the group lost, the RTSP connection broken or silent) is connected again by itself, up to three times (counted
afresh after a minute of play): `"restoring"` ("The connection was lost: restoring…"), the steps again, then `"on"`.
Only when that does not take is it `MirrorFailed`.

### `LevelsChanged(s id, s levels)`

A TV's volume, battery or show changed: `id` is the way that told it (a row's id, or another of its `transports`),
`levels` the way's own as JSON, in the shape of `Devices`' `levels`, with `show` (as in `Devices`) while it shows
something. The row's `levels` and `show` in `Devices` are those of its first way that has any.

### `ReceiversChanged()`

Emitted when a receiver appears, disappears or changes its metadata, or a connection or mirroring session starts or ends.
Call `Receivers()` again to get the new state.

## Properties

### `LocalAudio` (`b`, read/write, default `true`)

Whether the sender keeps playing sound itself while mirroring. Set to `false`: while a session runs, the
sender's sound goes to a null sink (`luch_cast`), `luchd` records its monitor, the receiver plays it and the
sender stays silent (no echo with the receiver, no Bluetooth delay or A2DP artefacts). The default sink and the
streams that were on it are put back when the session ends, and after a crash on the next `luchd` start. It
applies at once to a running session. Saved in `~/.config/luch/local-audio`. Needs `pactl`; without it nothing changes.
In a group with `LocalInStep` on, the sound goes through `luch_cast` either way; `LocalAudio` then says whether this
computer plays it too, in step.

### `LocalInStep` (`b`, read/write, default `true`)

"This computer plays in step": while a group plays (`MirrorGroup`), this computer's own sound is not played at once
but as late as the receivers play it, so the room hears one sound and not an echo. For the session the default
output is the null sink `luch_cast` (the streams on the old default move to it, as with `LocalAudio` off); `luchd`
records its monitor for the receivers and plays the same capture to the old default output, on the pipeline's clock,
at pts + D + this computer's offset: the very moment each receiver presents that sound. The output's own latency, as
the sound server reports it to GStreamer's sink, is taken off; PipeWire's PulseAudio server reports none for a
built-in (ALSA) output, so the last of its buffer, about one quantum, is not: on the test laptop (PipeWire 1.6.4,
SOF speakers) the sound came 12–18 ms after the phone it played with, and `SetOffset("local", -15)` brought both
within 3 ms at the microphone. When the output needs more than D gives, D rises for the whole group as for a receiver that needs more, up to 500 ms (an output that
reports more plays late instead, `late` in `Stats`). The offset (`SetOffset` with
`local`) is kept per output. Choosing another output in the sound menu meanwhile makes that one play in step (and it
is the one put back); the volume keys move `luch_cast`, this computer's output follows them and the receivers step
with them (as with `LocalAudio` off). The branch never plays while luchd might record its output (a moment after the
default changes, or if anything luchd records is not `luch_cast`'s monitor). Everything is put back when the group
ends, and after a crash on the next start, as for `LocalAudio`. Only the sound waits: the picture on this screen is
the source and cannot. It applies at once to a playing group. Saved in `~/.config/luch/local-in-step`. Needs
`pactl` and GStreamer's `pulsesink` (both there with PipeWire's PulseAudio server or PulseAudio itself); without
them this computer plays at once as before and `Stats` says why.

### `Quiet` (`s`, read/write, default `ask`)

Do not disturb while presenting (`Present`) or mirroring (not sound only): `on` turns GNOME's notification banners off
(`org.gnome.desktop.notifications show-banners`) for the session and back on afterwards, `off` leaves them, `ask`
signals `QuietAsk`. Banners the person had turned off stay off. A crash mid-session is undone at the next `luchd`
start (`~/.config/luch/restore-banners`). Saved in `~/.config/luch/quiet`.

### `MiracastSearch` (`b`, read/write, default `true`)

"Search for Miracast screens while a picker is open": the bursts `Picker` starts. Off, Miracast TVs are searched for
only when asked (`Find("miracast")`, `Find("all")`, `Mirror` on a row not heard lately). Applies at once (a burst
running stops). Saved in `~/.config/luch/miracast-search`.

### `WatchDevice` (`b`, read/write, default `false`)

"Watch the TV's heat": a mirroring start asks the receiver for its heat badge over the picture
(`"watch_device":true`, PROTOCOL.md in luch-android, section 5). Off, a hot receiver shows nothing; it reports its
battery and heat in `Stats` either way, and its battery next to its name (`Devices` `levels`, shown below 100%) does not depend on it.
Applies from the next start. Saved in `~/.config/luch/watch-device`.

### `Update` (`s`, read), `UpdateCheck` (`b`, read/write, default `true`), `CheckUpdate() → s`, `InstallUpdate() → s`

Updates (`luchd/src/update.rs`). Once a day, and on `CheckUpdate`, luchd asks GitHub for the latest release
(`GET https://api.github.com/repos/Luch-stream/luch-linux/releases/latest` with `User-Agent: luchd` and nothing else
about this computer; `LUCH_UPDATE_URL` points it elsewhere). When it is newer, one notification says so (with an
*Update* button where luchd can update itself). `UpdateCheck` off stops the daily check; saved in
`~/.config/luch/update` with the last check and the version notified.

`Update` (and the answer of both methods) is JSON, and changes are signalled as `PropertiesChanged`:

| Field | Meaning |
|-------|---------|
| `current`, `latest` | this luchd's version, the latest release's (empty before the first check) |
| `available` | the latest is newer |
| `page` | the release's page |
| `kind` | how this luchd was installed: `release` (install.sh from a release: luchd updates it), `package` (a distribution's package), `flatpak`, `source` |
| `can_install` | `InstallUpdate` will do it (`release`, and the release has a tarball for this architecture) |
| `how` | otherwise: what to do, one sentence in the desktop's language |
| `check` | `UpdateCheck` |
| `state` | `idle`, `checking`, `downloading` (with `percent`), `installing`, `waiting` (installed, luchd restarts when nothing is mirrored, cast or measured), `restarting`, `failed` (with `error`) |
| `setcap` | root's `luch-kms` (the copy with the capability, `/usr/local/libexec/luch/luch-kms` or `/var/lib/luch-kms/luch-kms`) when the update brought a new one: root makes it again from `setcap_from` with a password (the menus run install.sh's `KMS_ROOT_SH` through polkit or sudo); empty when it is the new program and has the capability |
| `setcap_from` | the user's copy root's is made from (`~/.local/bin/luch-kms`); empty from an older luchd, whose `setcap` was the file to `setcap` itself. The capability never goes on a file the user owns: the owner can rewrite it in place and keep it |
| `relogin` | the GNOME extension changed: GNOME Shell loads it at the next login |

`InstallUpdate` returns at once: it downloads the release's `luch-linux-<tag>-<arch>.tar.gz` (HTTPS only), checks it
against its `.sha256` (or GitHub's digest of it), unpacks it and runs its `install.sh --update` into the directory of
the running luchd, which renames the new files into place. Then luchd waits until nothing is shown and restarts
(`systemctl --user restart luchd`, or it executes the new luchd). For the other kinds it fails with `how`.

### `SenderId` (`s`, read)

This machine's id (UUID kept in `~/.config/luch/id`). It is also announced as `_luchsrc._tcp`, so
receivers can show which senders are nearby.

### `WebUrl` (`s`, read)

`https://<lan-ip>:47801/` — the built-in web receiver, or an empty string with no default route.
Open it in any browser with WebCodecs (a TV browser will do); the page connects back over a
secure websocket, appears in `Receivers()` like any other receiver and starts mirroring after pressing Watch
(add `?mode=none` to stay manual, `?mode=monitor|window|virtual` to pick the source).

HTTPS runs locally without a domain or internet access. On first opening, the browser warns about
the self-signed certificate; proceed if the browser allows it. Some browsers require importing the
certificate as trusted before enabling WebCodecs; if the TV cannot do that, use the Android receiver.
Plain LAN HTTP cannot enable WebCodecs and redirects to HTTPS.

The first time a browser connects, its page shows a 4-digit code and this computer asks (a notification with Allow
and Deny, or `luchctl web allow <code>`) whether to let it watch: allow it only if the page in front of you shows
the same code. An allowed browser keeps a cookie (a year, HttpOnly) and is let straight in afterwards; at most 20
are remembered (`luchctl web`, `luchctl web forget <n>`). Three refusals from an address and it is not asked about
for an hour; one question at a time.
The certificate and private key live in `~/.config/luch/web-cert.pem` and `web-key.pem`
(or `$XDG_CONFIG_HOME/luch/`). The key is owner-only. The certificate survives restarts; connecting
through a new IP reissues it with the same key, so the browser may ask for trust again.
To check the certificate fingerprint on the laptop:

```sh
openssl x509 -in "${XDG_CONFIG_HOME:-$HOME/.config}/luch/web-cert.pem" -noout -fingerprint -sha256
```

## Desktop integration

Luch in the desktops' own places, each optional ([desktop-integration.md](desktop-integration.md); luch-integrations): GNOME Shell's
extension, KDE Plasma's widget, Phosh's tile, the menus of GNOME Files and Dolphin, and the tray icon.

### `Integrations() → s`

JSON: `tray` and `items`.

`tray`: `choice` (`TrayIcon`), `shown` (whether the icon is there now), `gnome_shell` (the desktop is GNOME Shell,
which shows no tray icon without an extension: front-ends offer Luch's own extension there), `flatpak` (never an icon),
`panel_has_luch` (this session's panel has Luch's menu: GNOME's extension on in GNOME Shell, or Plasma's widget in a
panel or the tray in Plasma; `auto` then hides the icon). Asking also decides the icon again (an extension or widget switched on or off since).

`items`, one per integration, whether its desktop is on this computer or not:

| Key | |
|---|---|
| `id` | `gnome-shell`, `plasma`, `phosh`, `nautilus`, `dolphin` |
| `here` | its desktop or file manager is installed (`gnome-shell`, `plasmashell`, `phosh`, `nautilus`, `dolphin`): offer it only then |
| `installed` | `none`, `user` (for this person, in `~/.local/share`), `system` (by a package, in `XDG_DATA_DIRS` or Phosh's plugin folder) |
| `user_copy` | a copy of the person's own exists, also beside a system one (which it then hides) |
| `enabled` | GNOME: `gnome-extensions info` (or, before the next login, `org.gnome.shell enabled-extensions`); Plasma: the widget in a panel or the system tray (`plasma-org.kde.plasma.desktop-appletsrc`); Phosh: the tile in `mobi.phosh.shell.plugins` / `sm.puri.phosh.plugins` `quick-settings`; `null` where unknown or not a thing |
| `version`, `shipped` | the installed copy's version and the one this Luch carries (`metadata.json`; empty for the menus and the tile) |
| `update` | the person's copy differs from the one this Luch carries |
| `can_install` | Luch carries a copy (`share/luch/integrations` beside its programs, or `LUCH_INTEGRATIONS`); `false` for Phosh, which loads plugins only from its own folder |
| `needs` | a package it needs that is missing (`nautilus-python`) |
| `package` | the system package that brings it (`gnome-shell-extension-luch`, `plasma-applet-luch`, `luch-phosh`, `luch-nautilus`, `luch-dolphin`) |
| `relogin` | installed, but the running GNOME Shell has not loaded it, or runs another version: it shows after the next login |

### `InstallIntegration(s id) → s`, `RemoveIntegration(s id) → s`

Install (or update) for this person from the copy Luch carries, and switch on: GNOME by `gnome-extensions enable`,
else in `enabled-extensions` for the next login; Plasma with `kpackagetool6` (else the same files copied); the menus
with luchctl's full path where it is not in `/usr/bin` (quoted as the Desktop Entry Specification says). Never over a
system package's copy: that one is only switched on (GNOME), or nothing is done (`Failed` for the menus). Phosh's tile
is the package `luch-phosh`'s: luchd asks PackageKit (system bus, `interactive`: its own password dialog) and returns
at once with `"next": "package"`; `IntegrationsChanged` tells how it ended, and then the tile is switched on.
`RemoveIntegration` takes the person's copy away (`gnome-extensions uninstall`, `kpackagetool6 -r`); a system copy
stays, Phosh's tile is only switched off.

Both return `{"id", "next", "status"}`: `status` the item as `Integrations` has it, `next` what the person does now:
`relogin` (GNOME Shell loads it at login), `add-widget` (it is in the system tray; *Add Widgets…* for a panel),
`restart-files` (`nautilus -q`), `turn-on-tile` (Phosh had no setting luchd could write), `package`, or empty.

When luchd starts, the person's copies that differ from the ones this Luch carries are updated, switched on or off as
they were: those Luch installed (listed in `~/.local/share/luch/installed-integrations`), or older versions from before
it kept the list; a symbolic link or a copy of the person's own making is updated only by `InstallIntegration`
(after an update of Luch: the update notification says when GNOME Shell needs a new login). After the system's `luch`
package replaced one from before 0.7.0, which carried the file managers' menus itself
(`/var/lib/luch/menus-before-upgrade`), the menus it had are installed for the person once, where the file manager is
there and no package brings them, with one notification and `IntegrationsChanged`.

### `IntegrationsChanged(s id, s error)` (signal)

An integration was installed, updated or removed (`error` empty), or the system's packages failed to install it
(`error` says why, with what to do).

### `TrayIcon` (`s`, read/write, default `auto`), `TrayIconShown` (`b`, read)

The tray icon (StatusNotifierItem): `on`, `off`, or `auto`: shown where the desktop has a tray (not GNOME Shell, which
has none without an extension) and neither Luch's GNOME extension nor its KDE widget is on. Saved in
`~/.config/luch/tray`. `TrayIconShown` sends no change signal: read it, or `Integrations`' `tray.shown`. Never in a Flatpak. The icon is there all the time while shown: its menu names what is shown
with **Stop** (one for each, and **Stop all**), lists the TVs this screen can be shown on (`Devices`' rows that mirror
and have a screen; a click shows the screen there the first way `Sources` names), **Open Luch** and **Settings** where
the window is installed, **Start at login** (`luchd.service` enabled for this person) where that can be switched, and
**Quit Luch**; a click on the icon opens the window.

The menu asks the window (`dev.luch.Luch`) through `org.freedesktop.Application`: `Activate` for **Open Luch**,
`ActivateAction` `settings` for **Settings**, and `quit` on **Quit Luch**, which also stops what is shown and
`luch-recv.service` and ends luchd. Quitting is the menu's only: no method of this interface does it.

## Examples

```sh
# list
gdbus call --session --dest dev.luch.Luch1 --object-path /dev/luch/Luch1 --method dev.luch.Luch1.Receivers

# mirror the whole screen with the lowest latency, then stop
gdbus call --session --dest dev.luch.Luch1 --object-path /dev/luch/Luch1 --method dev.luch.Luch1.Mirror "$ID" fast
gdbus call --session --dest dev.luch.Luch1 --object-path /dev/luch/Luch1 --method dev.luch.Luch1.StopMirror "$ID"

# watch for changes
gdbus monitor --session --dest dev.luch.Luch1 --object-path /dev/luch/Luch1
```

From GJS (as the GNOME extension does):

```js
const proxy = Gio.DBusProxy.new_for_bus_sync(Gio.BusType.SESSION, Gio.DBusProxyFlags.NONE, null,
    'dev.luch.Luch1', '/dev/luch/Luch1', 'dev.luch.Luch1', null);
const [rows] = proxy.call_sync('Receivers', null, Gio.DBusCallFlags.NONE, -1, null).deepUnpack();
proxy.call('Mirror', new GLib.Variant('(ss)', [rows[0][0], 'fast']), Gio.DBusCallFlags.NONE, -1, null, null);
proxy.connectSignal('ReceiversChanged', () => { /* refresh */ });
```

## Files and environment

| Path / variable | Purpose |
|-----------------|---------|
| `~/.config/luch/id` | sender id |
| `~/.config/luch/sender-cert.pem`, `sender-key.pem` | this computer's certificate for TLS receivers (the key owner-only) |
| `~/.config/luch/paired.json` | receivers paired with: their certificate's SHA-256, pinned |
| `~/.config/luch/web-browsers.json` | browsers allowed to watch through the web receiver (a hash of each one's cookie) |
| `~/.config/luch/known.json` | receivers luchd has connected to, with the ways to wake them |
| `~/.config/luch/restore-token` | screencast portal restore token (no picker after the first time) |
| `LUCH_KMS_SOCKET` | a privileged `luch-kms --serve SOCKET [--uid N]` that `luchd` uses for the `fast` mode instead of running `luch-kms` itself (default `$XDG_RUNTIME_DIR/luch/kms.sock`, used when it exists): for a `luchd` in a sandbox (Flatpak), where file capabilities do not work. The socket is owned by `--uid`, mode 0600 |
| `LUCH_KMS` | the `luch-kms` to run (default: the one next to `luchd`, then `PATH`): root's copy with the capability, which install.sh puts in `/usr/local/libexec/luch` (or `/var/lib/luch-kms`) and names in luchd's unit; the one next to `luchd` while it is not there |
| `LUCH_DRM_FORMAT` | the one NV12 DRM format the screen capture asks `vapostproc` for (e.g. `NV12:0x0100000000000009`); by default the NV12 modifiers `vapostproc` offers on this GPU, from its caps |
| `LUCH_KMS_CARD`, `LUCH_KMS_RENDER` | DRM card and render node for `luch-kms` (default: the card with an active plane, and the render node of the same GPU) |
| `LUCH_PROBE=1` | per-stage latency probes in the `luchd` log |
| `~/.config/luch/update` | the update check: `check=on/off`, when it last ran, the latest version, the version notified |
| `~/.local/share/luch/install` | left by `install.sh`: how Luch was installed (`kind=release` or `source`), where (`bin=`), which version |
| `LUCH_UPDATE_URL` | where the update check asks (default GitHub's latest release); HTTP only to `127.0.0.1`/`localhost` (tests) |
| `LUCH_UPDATE_CHECK=0` | no daily check, whatever `UpdateCheck` says |
