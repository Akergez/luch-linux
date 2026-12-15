# luch-recv

A Luch receiver for Linux: it announces itself on the LAN like a TV does (`_luch._tcp`, with `tls=` for its TLS
port), takes a sender's screen and sound (a phone with the Android sender, a Mac, another computer running `luchd`)
and shows it in a window of its own. The window title is `luch-recv`; a compositor can float it.

    luch-recv                    # runs until stopped; senders list "<host> · Luch"
    luch-recv paired             # the senders paired with this computer
    luch-recv forget NAME|--all  # forget one (by name or id), or all

On GNOME: *Receive on this computer* in the Luch menu's *More*, or `luchctl receive on|off|status`. Both switch
the user service `luch-recv.service` (contrib/, installed by `install.sh`, off until switched on).

## What it does

- **Pairing (PROTOCOL.md 3a).** The TLS port (47802, any free one when taken) knows each sender by its
  certificate. The first time, the code check: six digits printed to the log (`journalctl --user -u luch-recv`)
  and shown as a desktop notification with Deny, typed on the sender, checked one round per digit. Then the
  sender's fingerprint is pinned in `~/.config/luch-recv/paired.json` and it comes straight in. While a session
  runs, a new sender is asked about with Allow first (nobody can flash a code over the picture). Three refusals
  (Deny, a wrong code) within an hour ban that key and that address for an hour; one question at a time, at most
  five in ten minutes, at most 20 pins. This computer's certificate is `receiver-cert.pem` there (the key readable
  only by its owner).
- **Older senders (the plain port, 47800)** get their welcome, then wait for Allow in a notification; Deny or no
  answer in a minute closes the connection. With no desktop to ask (no notification server with buttons) they are
  refused with a line in the log saying so. `--allow` lets them in without asking. Their media is not sealed.
- **Sealed media (4).** Over TLS the `ready` carries a session key; every frame is opened (AES-128-GCM, the
  header but the shard index authenticated) the moment its last shard is in. One that does not open counts as lost
  and an IDR is asked for.
- **Picture.** H.264, HEVC or AV1 (`video/av01`), reassembled as section 4 says (a loss drops frames until the next
  IDR, which it asks for), decoded by GStreamer with the decoder named for the codec: a hardware one (VA-API
  `va*dec`, NVIDIA `nv*dec`, V4L2) whenever there is one, else the best software one (`dav1ddec`, `av1dec`,
  `avdec_*`), shown with `autovideosink`.
  The window opens at the stream's proportions within 1280x800 (`--window WxH`, or `native` for the stream's own
  size) and keeps them when resized. Closing it ends the session (`screen_closed`).
- **Sound (4, 4d).** Opus, 5 ms packets, the OpusHead config packet honoured, or raw 16-bit PCM in 5 ms frames
  (`audio/pcm`, no decoder at all; Opus by libopus itself), played through a jitter buffer just long enough for the
  network (the 95th percentile of the packets' jitter: 12 to 15 ms from arrival to the sink on a quiet network) and
  a 20 ms device buffer (`--audio-buffer MS`). A clock regulator takes up the drift between the sender's clock and
  the sound card's, a sample at a time, so the sound never piles up nor runs dry. A packet that never came is
  concealed from the sound before it, never clicked over ([docs/audio.md](../docs/audio.md)). `hw.audio` lists Opus,
  then PCM; `--prefer-pcm` puts
  PCM first, so that a sender on auto sends it (a sender's own choice still wins: `luchctl audio format`). Sound only (`"mode":"audio"`) works too, with
  `now_playing` shown as a notification. Media keys are not sent.
- **Networks with a VPN (2).** Media sockets are bound to the address the sender connected to, and to its
  interface (`SO_BINDTODEVICE`, Linux 5.7+); datagrams from any address but the sender's are dropped. The control
  connection is pinned to that interface too.
- **IPv6 (2).** It listens on IPv4 and IPv6 at the same ports (one dual-stack socket; an IPv4 sender's mapped
  address is read as IPv4) and is announced in both families; the media sockets are of the control connection's
  family, a link-local one with its scope. Bans count a global IPv6 sender by its /64. At the start it prints the
  link a sender can be given by hand: its IPv4 address, else a stable IPv6 one in brackets (`host=[2001:db8::20]`).
- **Sound and no picture (4).** Sound (or the sender's `sender_stats`) and not one video datagram 5 s after a start
  is said in a desktop notification in plain words (English, Russian, Ukrainian or Italian, as the desktop's
  language), with the reason from the sender's stats (its shared app hidden, its screen off, no picture made, or
  sent and lost on the way), and in the log (`no picture 5 s after the start: ...`); the words go when the picture
  comes (`video from ..., N ms after the start`). The words stay up (critical, shown over a fullscreen
  window where the desktop allows) until the picture comes or the session ends. Each session's end says its counts:
  `mirror ended: in=N lost=N datagrams=N sound=M`. luchd's problem report takes this log
  (`computer/luch-recv.log`, the senders' names hidden as Sender N).
- **Stats** once a second: frames that reached the sink, the time from the push to the sink, the decoder GStreamer
  chose, frames lost, the sound's latency, and the sound playout's numbers (`audio`: concealed, late, the regulator's
  drops and repeats, the target, the latency's p50 and p99).

The welcome lists `decoders` from what GStreamer has (a parser and a decoder for each codec, software ones too),
`modes` (`mirror` and `audio`), `hw.audio` (the sound formats, best first) and in `hw.video` only the hardware decoders, as Android
does: the element, `max` and `10bit` as its caps say. A sender then picks AV1 or HEVC by itself only where the GPU
decodes it. There is no decoder benchmark: a desktop GPU decodes all three in a millisecond or two, so `bench` is just
`{"prefer": ...}`, the best codec decoded in hardware (AV1, HEVC, then H.264).

Not yet: photos, cast media, documents, input back to the sender, sync groups, holding the picture back for
`"sync":true` sound, the latency lab, guest mode, Bluetooth discovery and the QR code.

## As a library

The receiver's network side (announcement aside: control, pairing, TLS, sealed media, sessions, the sound's playout)
builds without GStreamer and D-Bus: `default-features = false`. The program then brings its own `media::Media`
(where each access unit, with the sender's pts, and each sound packet go; `media::Paced` plays the sound into a
sink that takes timestamps, 5 ms each 5 ms of the wall clock), its own `desktop::Prompt` (where the pairing code is
shown) and its own announcement (`txt_of` gives the TXT record). The OBS source
([luch-obs](https://github.com/Luch-stream/luch-obs)) is built that way. The `testing` feature adds a sender
(`testing`: pairing, sealed shards, Opus) for such a program's tests; `tests/core.rs` runs it here:
`cargo test -p luch-recv --no-default-features --features testing`.

## Needs

GStreamer 1.20 or newer (touches of the window reach the shown computer from 1.22) with `gst-plugins-base` (opus, app,
videoconvert), `-good` (the sinks), `-bad` (h264parse,
h265parse, av1parse, the `va` and `nvcodec` decoders) and a decoder (`va` or `nvcodec` with the GPU's driver, or
`gst-libav` and `dav1d` on the processor). Avahi for the announcement; without it senders
must be given the address (`luchctl add 192.168.1.2`, or the link luch-recv prints at its start).

## A floating window in niri

```kdl
window-rule {
    match title="^luch-recv$"
    open-floating true
}
```

## Trying it without a sender

`LUCH_RECV_VIDEO_SINK=fakesink LUCH_RECV_AUDIO_SINK=fakesink luch-recv --no-announce` runs it with no window and no
speakers; `LUCH_RECV_DEBUG=1` prints every datagram. The tests (`cargo test -p luch-recv`) play a sender over
127.0.0.1 with luch-proto's own pairing and sealing code: pairing, a wrong code, a sealed session decoded with forged
frames among it, sound only in Opus and in PCM, and the plain port's Allow and Deny. luchd's own check against a real receiver runs
against it too: start luch-recv, then `LUCH_TV=127.0.0.1:47802 LUCH_TV_CODE=<file with the code>
cargo test -p luchd -- --ignored real_receiver`.
