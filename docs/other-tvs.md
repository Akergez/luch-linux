# TVs without the Luch app

A hotel TV, a friend's Chromecast, a TV whose shop has no Luch: "cast this video", "show these photos", "present
this deck", "show this screen" and "use the TV as a second monitor" should work there too. This page compares the ways
such TVs can be reached, says which luchd uses and in what order, what each of these does on each way, what is built
(mirroring to Cast included), how it is tested without hardware, and the plan for Miracast.

## What each intent does on each way

The sender says what to show; the way to the TV decides how. Luch does everything; the others as far as they can. The
times are what a press takes to show from our side (the TV's own display adds its part), the ones in italics not yet
measured on a real TV.

| Intent | Luch | Google Cast | AirPlay | DLNA | Miracast |
|---|---|---|---|---|---|
| A file (video, sound) | the receiver plays it; ~1 s to start | Default Media Receiver, LOAD; 2-4 s to start, a command ~150 ms | the play queue (`/play` on older ones); 1-2 s | SetAVTransportURI + Play; 1-4 s, state polled | no |
| One photo | the receiver shows it | LOAD of the picture | `PUT /photo` (a JPEG), else mirrored as a still | SetAVTransportURI of an `imageItem.photo` | no |
| Several photos (an album) | the receiver turns them | one LOAD a turn, the app stays; *~0.2-0.5 s* a turn | mirrored as stills, one session; *~0.2-0.4 s* a turn | SetAVTransportURI + Play a turn; *0.3-1.5 s* | no |
| A slideshow (`interval`) | the receiver's own | luchd turns every `interval` s (at least 2); pause/play hold it | the same | the same | no |
| A presentation (`Present`, a PDF, .odp, .pptx) | the receiver draws the PDF at its resolution: laser, ink, blank; ~30 ms a turn | each page a 1920x1080 JPEG made here (bars kept), shown as a photo; blank as a black picture; *~0.2-0.5 s* a turn | each page mirrored as a still; *~0.2-0.4 s* a turn; no blank | each page a JPEG, as on Cast; blank; *0.3-1.5 s* a turn | refused with what to do instead: mirror a second screen and present there |
| This screen | 15-40 ms | Cast Streaming, ~130-250 ms at a 100 ms delay | AirPlay mirroring, 75-170 ms lead | a live MPEG-TS, seconds late: the last resort (below) | ~100-250 ms |
| A second monitor (`Mirror` "virtual") | at the receiver's own size | at the TV's size (1920x1080, or `LUCH_SIZE`), no bars | at the size the device announces | the same live MPEG-TS, 1920x1080 | at the mode the sink agreed |

How a presentation reaches a TV without Luch (`Present`, `Cast` of a document): the way is the TV's best for "doc"
(`tv::RANKING`: Luch, Cast, AirPlay, DLNA), so a TV with Luch keeps the receiver's own document view. The pages are made
here (`present::Slides`: poppler's `pdftoppm`, or `mutool`, then GStreamer fits the page into 1920x1080 with black bars
and makes a JPEG; without GStreamer's `jpegenc`, pdftoppm's own JPEG at that width), the one shown first before the TV
is asked, each next one when first shown and the two after it (and the one before) ahead, so a turn waits only for the
TV. They are served by luchd's file server to that TV only and gone with the session. The presenter view on this
computer (notes, timer, both slides) works as with Luch: its page turns go to the TV's session, and a turn from
elsewhere (`luchctl page`, `MediaCmd`, the TV's remote where it has one) comes back to it. The laser pointer and the ink
need a receiver that draws them: on these TVs they are not shown.

When the slides as pictures are not enough, mirror instead: a TV reached only by Miracast, a deck whose animations,
transitions or videos matter, or a PDF viewer the person wants to drive. `Present` to a Miracast-only TV says so;
`luchctl mirror <tv> virtual` gives a second screen at the TV's size (Cast Streaming, Miracast or AirPlay, whichever
the TV ranks first), and the presentation app's own full-screen mode goes there.

## The ways, side by side

| | Luch | Google Cast | AirPlay 2 | DLNA / UPnP AV | Miracast | Roku ECP / DIAL |
|---|---|---|---|---|---|---|
| Found by | mDNS `_luch._tcp` | mDNS `_googlecast._tcp` | mDNS `_airplay._tcp`, `_raop._tcp` | SSDP `MediaRenderer:1` | Wi-Fi Direct (P2P IE with WFD); MS-MICE: mDNS `_display._tcp` | SSDP `roku:ecp`, DIAL `urn:dial-multiscreen-org:service:dial:1` |
| Who has it | TVs with the app | Chromecast, Google TV, Android TV, some Sony/Philips/TCL/Vizio | Apple TV; Samsung, LG, Sony, Vizio, Roku TVs since ~2019 | nearly every smart TV since ~2012, Kodi, VLC (as renderer), gmrender | most Android, Samsung, LG TVs and sticks; Windows | Roku players and TVs; DIAL: many TVs (YouTube, Netflix) |
| Media (the TV fetches a link) | yes | yes (MP4, WebM, HLS, DASH) | yes (HLS, MP4) | yes, formats per TV, strict MIME | no | Play on Roku (MP4, HLS) |
| Mirroring | yes, 15-40 ms est. | Cast Streaming (built), ~130-250 ms at a 100 ms delay | yes: keyed by the HomeKit pairing on Apple TVs (tvOS 26) and AirPlay 2 TVs, FairPlay on older ones; 75-170 ms lead | no (a live MPEG-TS "video": 2-5 s) | yes, ~100-250 ms | Roku's mirroring is Miracast |
| State | pushed | pushed (MEDIA_STATUS) | pushed (/playback-info polled by most) | polled (GENA events exist, often buggy) | none | polled (`/query/media-player`) |
| Volume | yes | yes | yes | yes (RenderingControl) | the TV's own | key presses |
| Subtitles | SRT, VTT, ASS | WebVTT, TTML (CORS needed) | in the HLS only | vendor extensions: Samsung `CaptionInfo.sec`, `res text/srt`, `pv:subtitleFileUri`; many TVs ignore all | burned in | no |
| Start of a video | ~1 s | 2-4 s (launching the receiver app) | 1-2 s | 1-4 s | 2-6 s (P2P group, RTSP) | 2-4 s |
| A command shows after | ~30 ms | ~150 ms | ~150 ms | 0.2-1 s, state up to a poll later | - | ~0.5 s |
| Prompts on the TV | none after pairing | none on a Chromecast; Google TV may need "let others control cast media" | PIN on first pairing (or "allow" on Samsung/LG) | Samsung/LG/Sony ask "allow this device" once; Sony needs "renderer access" on | "allow connection from ..." every time or once (PIN/push button) | "Control by mobile apps" must allow network access (Roku OS 10+) |
| Open to implement | ours | yes: CASTV2 is TLS + protobuf + JSON, documented by many open clients; device auth optional for senders | pair-setup/pair-verify (SRP, Ed25519, ChaCha20) is reverse-engineered (pyatv); mirroring by that pairing has a clean-room spec (tvpipe, Apache-2.0); FairPlay-only devices: no clean way | yes, open standards (UPnP Forum, DLNA guidelines are paid but widely known) | yes: Wi-Fi Display spec (Wi-Fi Alliance), RTSP + MPEG-TS; gnome-network-displays is the Linux reference; MS-MICE is published by Microsoft | ECP is documented by Roku; DIAL by Netflix/YouTube |

Notes:

- **Google Cast.** TLS on 8009, each message a 4-byte length and a protobuf `CastMessage` (`cast_channel.proto`)
  carrying JSON in a namespace: `tp.connection` (CONNECT/CLOSE of a virtual connection), `tp.heartbeat`
  (PING/PONG, a silent sender is dropped after about 10 s), `receiver` (LAUNCH, STOP, GET_STATUS, SET_VOLUME on
  `receiver-0`), `media` (LOAD, PLAY, PAUSE, SEEK, SET_PLAYBACK_RATE, EDIT_TRACKS_INFO, MEDIA_STATUS on the app's
  `transportId`). The Default Media Receiver (app id `CC1AD845`) is a web page on the TV: it fetches with an
  `Origin`, so HLS/DASH and text tracks need CORS, and it reads WebVTT only. The TV's TLS certificate is self-signed;
  senders that care check it through the `deviceauth` namespace against Google's device CA.
- **AirPlay.** AirPlay 1's `POST /play` with a link still works on older Apple TVs; AirPlay 2 receivers want
  HomeKit-style pairing first, with a PIN shown on the TV (pyatv does it), then take links through the play queue.
  Mirroring after that pairing is keyed by the pairing itself on current Apple TVs and AirPlay 2 TVs; devices that
  pair only the old way need FairPlay, which is not ours to reimplement ([airplay.md](airplay.md)).
- **DLNA.** The TV fetches the link itself and is picky: it asks `getcontentFeatures.dlna.org: 1` and wants
  `contentFeatures.dlna.org` back (DLNA.ORG_OP for seeking, DLNA.ORG_FLAGS), checks the MIME type against the
  DIDL-Lite `protocolInfo`, seeks with `Range`. `ConnectionManager.GetProtocolInfo` lists what it plays.
- **Miracast** needs the Wi-Fi radio itself (a P2P group next to, or instead of, the hotel Wi-Fi), so it is for
  mirroring when nothing else is there. MS-MICE runs the same RTSP over the normal network, but few TVs have it.
- **Roku**: `POST /launch/<app>` and `/input/15985?t=v&u=<link>` (Play on Roku) on port 8060; DIAL's
  `POST /apps/YouTube` opens YouTube on most TVs, which is the way to "open in the TV's YouTube" without Luch.

## The ranking luchd uses

A TV is one row whatever it speaks: everything at one address is put together (two Chromecasts at one address are
a TV and a speaker group: two rows). The best way names the row and is used:

| | Media (a link the TV plays) | Mirroring (this screen) | This computer's sound |
|---|---|---|---|
| 1 | **Luch** | **Luch** (15-40 ms) | **Luch** |
| 2 | **Google Cast** | **Cast Streaming** (~130-250 ms at a 100 ms delay) | Google Cast (Cast Streaming, sound only) |
| 3 | **AirPlay** (play queue, `/play`) | **Miracast** (MS-MICE, then Wi-Fi Direct; ~100-250 ms) | AirPlay |
| 4 | **DLNA** | **AirPlay** (75-170 ms lead) | DLNA (a live HTTP stream, seconds) |
| 5 | Roku (planned) | the TV's browser (the web receiver, ~150-400 ms) | |
| 6 | | DLNA's live MPEG-TS (a last resort, 2-5 s) | |

1. **Luch**: everything (mirroring, media, photos, documents, the TV's apps), the lowest latency.
2. **Google Cast**: state pushed to us at once, subtitles, speed; a slower start.
3. **AirPlay**: state pushed on the events connection, speed, the TV's own player; subtitles only inside an HLS
   stream; a pairing code the first time on an Apple TV. A device whose AirPlay plays no links (a speaker, a TV that
   only mirrors) goes after DLNA, and one without a screen is marked `"screen": false` in `Devices` (sound only).
   A device of the old way (FairPlay: XGIMI's projectors) plays links by AirPlay 1's `/play`, which tells nothing
   back (no state, no end): it is the last way for media, after the TV's Google Cast and DLNA (`media_last`).
4. **DLNA**: on almost every TV, but state polled once a second, one speed, subtitles only on some TVs; the screen
   only as a live video seconds late, when the TV has nothing else (below).

`Devices` gives each row's kind, what it can do and `control_ms`; `Cast` takes
`"transport":"luch"|"cast"|"airplay"|"dlna"` to choose another way by hand: the apps show it under "Other ways…",
each way with its icon and one line on what it is (`assets/transports/`).

Mirroring has its own order, kept in one place (`tv::RANKING`) and given by `Devices` as `mirror`:

| Way | Mirroring | Why there |
|---|---|---|
| 1. Luch | yes | 15-40 ms, everything else too |
| 2. Cast Streaming | built | ~130-250 ms at a 100 ms delay, on every Chromecast and Google TV |
| 3. Miracast | built (MS-MICE first, then Wi-Fi Direct) | ~100-250 ms, but few sinks are on the LAN, and Wi-Fi Direct takes the radio |
| 4. AirPlay | built (Apple TVs, AirPlay 2 TVs, and FairPlay-only devices the old way) | 75-170 ms lead, longer than the ways above |
| 5. The TV's browser | the web receiver, a row of its own | ~150-400 ms, nothing to install |
| 6. DLNA | built (a live MPEG-TS) | plays seconds late: only for a TV with nothing else, or picked by hand (below) |

`Mirror` to a row without Luch takes the first of these the TV has; a way named by hand (its own id) goes first. This
computer's sound alone goes Luch, Cast Streaming, AirPlay, then DLNA's live sound stream (Miracast sends no sound
alone). Media keeps its order
(Luch, Cast, AirPlay, DLNA; an old-way AirPlay device's `/play` last of all); a Miracast sink plays no media.

## What is built

- Discovery: `_googlecast._tcp` through Avahi (speakers and speaker groups too: see "Speakers" below), SSDP M-SEARCH at start, every minute
  and on `Refresh` (devices not seen for 200 s are dropped). Both join `Receivers` without changing its signature;
  `Devices` is new.
- `luchd/src/tv/`: `castv2.rs` (the protobuf framing by hand, TLS, virtual connections, heartbeat, LAUNCH, LOAD with
  WebVTT tracks, commands, volume, STOP), `dlna.rs` (SOAP, DIDL-Lite with the subtitle extensions, polling,
  commands, RenderingControl volume), `ssdp.rs`, `mdns.rs`, and `mod.rs`: grouping, ranking, and the session that
  tells `media_state` like a Luch receiver (on a change, a seek, every 5 s while playing; `by` sender or receiver).
- `cast::Server`, which every TV fetches from, now also answers `getcontentFeatures.dlna.org` and
  `transferMode.dlna.org`, adds Samsung's `CaptionInfo.sec`, sends CORS to a page that asks and answers its `OPTIONS`
  preflight, and serves SubRip as WebVTT to a Chromecast.
- Speakers (`tv/live.rs`): a Google Cast device without video out (`ca` bit 1 clear) is a speaker row
  (`"screen": false`, can `audio` and `volume`); one whose model is `Google Cast Group` is a speaker group, announced
  as its own `_googlecast` entry at its leader's address and on its own port: always a row of its own (`"group":
  true`), never merged with the device it comes from. A DLNA renderer's ConnectionManager `GetProtocolInfo` is asked
  when it is found: a renderer that plays sound and nothing to look at is a speaker row too. `Mirror(id, "audio")`:
  - a Cast speaker plays through Cast Streaming's audio app (`85CDB22F`, about 0.3 s behind), as Chrome sends a
    tab's sound; one without it, and every speaker group, through the Default Media Receiver: a `LIVE` LOAD of a
    live HTTP stream of this computer's sound from `cast::Server` (AAC in ADTS frames, WAV where this build has no
    AAC encoder), about 2-4 s behind (the receiver buffers before it plays);
  - a DLNA renderer gets the same live stream by SetAVTransportURI, in the first format it lists of LPCM
    (`audio/L16;rate=48000;channels=2`, DLNA's mandatory audio format, no encoding), WAV, AAC/ADTS (by its own MIME
    spelling); a renderer that lists only MP3 is told so (there is no MP3 encoder in luchd). DIDL `res` with the DLNA
    profile, `OP=00`, streaming transfer; the HTTP answer has no length, no ranges (a later byte is 416). About 1-5 s
    behind, by renderer.

  `Devices` gives `sound_ms` (on the row and on each way) where the sound alone plays seconds late, and the menus
  say it ("Play this computer's sound (about 3 s behind)"); speakers are listed after the TVs under "Speakers".
  `SetVolume` is the speaker's own volume (Cast receiver volume, RenderingControl). Every fetch gets the sound from
  the moment it connects; one that falls behind loses what it missed (about 2.5 s kept) rather than drift further.
  Several speakers at once: each row is its own `Mirror` (each its own capture and stream; their delays differ, they
  are not in step). One stream to several DLNA renderers in step is not possible over plain UPnP AV (no shared
  clock); a Cast speaker group is how Cast plays in step.
- AirPlay: `_airplay._tcp` and `_raop._tcp`; this computer's sound with `Mirror(id, "audio")`, alone or in groups
  (of AirPlay devices only too); its screen with `Mirror(id, <source>)` on Apple TVs and AirPlay 2 TVs; links with
  `Cast` (the play queue, `/play`, `/photo`) ([airplay.md](airplay.md)).
- Photos and slides (`tv/album.rs`): several photos are an album the TV turns through (`media_cmd` `photo_index`,
  `next`, `prev`; `photo_index` and `photos` in every state), with `"interval": s` in `Cast`'s options a slideshow
  (`pause`/`play` hold it); a document cast to such a TV, or presented, is its pages as pictures. Cast: one LOAD a
  turn in the same Default Media Receiver session (the picture it interrupts ends nothing). DLNA: SetAVTransportURI
  and Play a turn, the link checked every 2 s (another link there: `replaced`); a TV that says STOPPED once the
  picture is up keeps it. AirPlay: mirrored as stills (`airplay/still.rs`).
- A second screen (`Mirror` "virtual") to a Cast TV is made at the TV's size; before, it took the shape of the
  biggest screen here and showed with bars.
- DLNA's screen, a live MPEG-TS (`tv/live_ts.rs`): below.
- Not yet: Roku, YouTube through DIAL, DLNA's `GetProtocolInfo` check before casting, GENA events, pinning a
  Chromecast's certificate.

## DLNA's screen (the last resort)

DLNA has no mirroring. A TV that has nothing else (no Luch, Cast, Miracast or AirPlay that shows the screen) is given
this computer's screen as an endless live "video": the screen is encoded as for every other way, muxed into MPEG-TS,
served by luchd's file server, and the TV is told to play that link. Its player buffers what it fetches before it
shows it, so the picture comes seconds late whatever is sent: 2.5-2.9 s on an XGIMI MoGo 4 (luch-win's measurement,
2026-12-07, against a clock with milliseconds on the sender's screen), 2-5 s on other TVs' players. Fit for slides
and pictures, not for a mouse, games or video (a video goes better as a file: `Cast`). It is the same as luch-win's
(`src/tvs/live_ts.rs`), for the parity scenario `mirror-dlna/screen-as-live-ts` (luch-parity).

- **Where it is offered**: last in the mirroring order (`tv::RANKING`), used only when the TV has no other way that
  mirrors, or when picked by hand (`Mirror` with the DLNA way's own id, "Other ways…"). `Devices` says `"mirror"`
  in the DLNA way's `can`, and `screen_ms` (3000) on that way, and on the row when its screen goes that way. The GNOME
  menu calls it *Screen (DLNA): several seconds late* («Экран (DLNA): задержка несколько секунд», «Екран (DLNA):
  затримка кілька секунд»); `luchctl list` shows `mirror(slow)` in CAN, and `luchctl ways` on the way. The sound alone
  still goes as the live sound stream ("Speakers" above), not as this video. No move of a show goes to it
  (`moving::MIRRORS`).
- **The picture** (`luchd/src/main.rs` `start_dlna_screen`): the usual capture and encoder (VA-API, else H.264 on the
  CPU) as for a Miracast sink: H.264, no B-frames, CBR, a keyframe only when asked, at a steady 30 frames a second, at
  most 8000 kbit/s, in the 16:9 box Cast gets (1920x1080, or `MirrorSized`'s size, bars around another shape). A
  keyframe is asked every second (`live_ts::GOP`) and at once when the TV connects, so a TV that probes the link and
  then connects again starts on a picture.
- **The sound**: the capture's PCM made AAC-LC in ADTS frames (`cast_stream/aac.rs`), unless the sound is off for the
  row or this build has no AAC encoder (then the video is silent).
- **The stream** (`tv/live_ts.rs`): MPEG-TS by the Miracast muxer (`wfd/ts.rs`: PMT 0x0100, PCR 0x1000, video 0x1011
  as stream type 0x1B, audio 0x1100 as 0x0F). The PCR runs on the capture's clock (it never goes back) and every PTS is
  200 ms ahead of it; the stream's clock starts at 1 s. PAT and PMT come at least every 100 ms and right before every
  keyframe. Each connection starts at the next keyframe, its first bytes PAT (`47 40 00`), PMT, a PCR and the
  keyframe with its SPS and PPS; nothing before it is sent to it. A connection more than about 2 s behind (128 muxed
  pieces waiting) waits for the next keyframe, which is asked for. Each access unit and AAC frame is written the
  moment it is muxed, as whole 188-byte packets, with Nagle off.
- **The link**: `cast::Server`'s `http://<this computer's address towards the TV>:<port>/<token>/screen.ts`
  (`Item::Screen`), answered only to the TV's address. `200 OK`, `Content-Type: video/mp2t`, no `Content-Length` (it
  ends with the connection), `Accept-Ranges: none`, no caching, `transferMode.dlna.org: Streaming`, and when asked
  `contentFeatures.dlna.org: DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000` (no seeking
  by time or bytes; streaming, background transfer, connection stall, DLNA 1.5; no `DLNA.ORG_PN`, which a strict TV
  checks against its own list). A `Range` asked is answered with the stream from now, as 200. HEAD gets the head.
- **The TV**: `Stop` (its answer ignored), `SetAVTransportURI` with a DIDL-Lite `object.item.videoItem` whose `res`
  has `protocolInfo="http-get:*:video/mp2t:<the features above>"` and no size or duration, then `Play`. The capture
  runs before the TV is told, so its first fetch finds a stream.
- **Followed** as a live stream played over DLNA (`dlna.rs` `run`): its state polled once a second. STOPPED after
  PLAYING: stopped on the TV, the show ends. Another link there: something else plays, the show ends. ERROR, or not
  playing within 25 s: "<TV> could not play this computer's screen"; no fetch within 30 s of Play (`FETCH_WITHIN`):
  "<TV> did not fetch this computer's screen" (both as `MirrorFailed`). Stopped here: `Stop` to the TV.
- **A refusal** (the TV will not take an endless MPEG-TS: UPnP 714 and the like) is `Mirror`'s error in words, "<TV>
  will not play this computer's screen as a live video (SetAVTransportURI: UPnP error 714 ...)": a person's answer,
  no crash report.

Tested against the fake renderer (`tv/tests.rs` `dlna_screen`): the ranking, the DIDL-Lite, the whole chain over
D-Bus (what the TV fetched starts with PAT, PMT and a keyframe; StopMirror stops it), the TV's own Stop, a refusal,
and a TV that never fetches; `tv/live_ts.rs` checks the muxed stream itself. Not yet measured on a real TV from
luchd.

## Tested without hardware

- `tv/fake_dlna.rs`: a renderer that answers M-SEARCH in the real group on port 1900 (the tests search with TTL 0,
  so nothing leaves the machine), serves a device description, and checks every SOAP call as a strict TV does:
  envelope and encoding style, the quoted SOAPAction against the body, arguments present and in order, InstanceID,
  the AVTransport state machine and its error codes (701, 710, 711, 714, 716, 717, 718), and it fetches the link with
  `getcontentFeatures.dlna.org` and `Range`, reading the start of the answer (32 KiB, or what comes in 3 s) as a TV
  probes it; it refuses the MIME types it is told to (`refuse`, UPnP 714).
- `tv/fake_cast.rs`: TLS with a self-signed certificate, length-prefixed CastMessages, virtual connections that must be
  opened first, PINGs to the sender and a 10 s drop for silence, LAUNCH/STOP/SET_VOLUME, LOAD with mediaSessionId
  checks, the video fetched with `Range`, text tracks fetched with an `Origin` and refused without CORS or WebVTT.
- `tv/tests.rs` drives luchd against both: found, played, paused, sought, volume, played to the end, stopped on the
  TV's remote, taken over by another app, a silent heartbeat for 11 s; an album turned on each (one LOAD or one
  SetAVTransportURI a turn, none for a turn to the picture shown, blank and back, a DLNA TV that stops after showing,
  another link there); and the whole D-Bus API with both fakes at one address (one row, two transports, the hidden
  choice; photos as a slideshow; `Present` of a 4-page PDF turned with `DocPage`, its pages fetched as JPEGs).
  `tv/album.rs` checks the slideshow on a paused clock and the presenter view's side against a session.
- `contrib/tv-test/gmediarender.sh`: the same against **gmrender-resurrect**, a real UPnP renderer, in Docker with
  fakesinks that keep time (no sound): found over SSDP, playing 1 s after `Cast`, paused, sought, volume, played out.
- There is no open Cast receiver to run (the Default Media Receiver is Google's page on Google's runtime), so Cast
  is checked against the fake and the protobuf against bytes worked out by hand from `cast_channel.proto`.

## Cast mirroring (Cast Streaming)

Built: `Mirror` on a Cast row (and `luchctl mirror <tv>`, the GNOME menu) shows this screen on a Chromecast, Google
TV or Android TV with Cast built in, no app on the TV. It is the way Chrome mirrors a tab, in
`luchd/src/tv/cast_stream/`:

1. LAUNCH the mirroring receiver `0F5096E8` with `"supportedAppTypes":["WEB"]` (sound only: `85CDB22F`), connect
   to its transport, and OFFER on `urn:x-cast:com.google.cast.webrtc` every stream we could send: each video codec
   this machine encodes (H.264 first, then HEVC, AV1), Opus, then AAC. Each has its own SSRC, AES key and IV mask,
   `targetDelay`, and the `adaptive_playout_delay` extension. The ANSWER says the UDP port, which streams it took
   and its limits: the picture is fitted to `maxDimensions`, the bitrate capped at `maxBitRate`, the delay at
   `maxDelay`.
2. Each encoded frame is encrypted (AES-128-CTR, the counter from the mask with the frame id at bytes 8..12, the
   block cipher libavutil's), cut into packets of at most 1472 bytes with the RTP header (payload type 96 video, 127
   sound, as Chrome sends them) and Cast's header (frame id, packet id, last packet id, referenced frame).
3. RTCP: a Sender Report every 500 ms; the receiver's report gives the round trip. Its Cast feedback ACKs frames
   (and the newer ones in its `CST2` bit vector) and NACKs packets or whole frames: they are sent again from the
   frames in flight, unless sent within the last round trip. A PLI asks the encoder for a key frame. As in Open
   Screen's sender: at most 120 frames unacknowledged, and video no more than `clamp(2 * rtt, 82 ms, 2/3 * delay)`
   in flight; past that a frame is dropped, a key frame is asked for and deltas wait for it. The newest frame's last
   packet is sent again when nothing comes back (a kickstart).
4. The frames come from the same capture and encoders as a Luch receiver's (`fast`, `monitor`, `window`,
   `virtual`), with each frame's capture time as its reference: the TV plays it `targetDelay` after capture.
5. Sound: Opus in 5 ms frames if the TV takes Opus. A TV without it gets AAC-LC, 48 kHz stereo at 128 kbit/s, each
   frame with an ADTS header (raw AAC crashed real receivers, castctl found): the capture hands over PCM, and
   FFmpeg's own `aac` encoder in luchd's static FFmpeg (`--enable-encoder=aac`, in CI, the Flatpak and the release
   build) makes frames of 1024 samples. They cost latency Opus does not: 21.3 ms a frame and one frame of
   lookahead, so a frame is ready about 43 ms after its first sample; below a playout delay of about 50 ms its sound
   may come too late to play. A luchd whose FFmpeg has no AAC encoder offers Opus alone, and a TV that takes neither
   mirrors silently (luchd logs it).
6. Every socket to the TV, the CASTV2 connection and the media's UDP, is bound to the interface the TV was found on
   (the one whose network holds its address for a TV found over SSDP), as luchd's sockets to receivers are: a
   full-tunnel VPN does not carry it. A TV at an IPv6 address is reached over IPv6; mDNS lists them at IPv4, which
   stays the usual way.
7. Stop, takeover (another phone casts, the app is closed on the TV), volume and `Stats` work as for a Luch
   receiver. `Stats` says `"way":"cast-stream"` with `delay_ms`, the TV's `receiver_delay_ms`, `rtt_ms`,
   `ack_lag_ms` (capture to ACK), `retransmits`, `dropped`, and per stream `video`/`audio`.

The ranking for mirroring stays Luch, then Cast Streaming, then Miracast: a TV with both shows as its Luch row.

**The delay.** `targetDelay` is how long after capture the TV plays a frame: the latency, more or less, plus the
TV's display. Chrome uses 400 ms; luchd starts at 100 ms (castctl, MIT, saw "playing" at 100 ms on Chromecasts).
To try lower:

- `LUCH_CAST_DELAY_MS=60` in luchd's environment: the delay of every Cast mirroring started (1..5000).
- `luchctl delay <tv> 60` (D-Bus `SetPlayoutDelay(id, ms)`): the running session's, from its next frame, through
  the adaptive-latency extension; and the next sessions' too. `luchctl delay default 60` sets only the next ones.

Expect 130-250 ms glass to glass at 100 ms (the delay, the TV's decoder and display); 30-60 ms on a TV that keeps
up. A Chromecast may clamp or ignore a delay below what it can keep: `receiver_delay_ms` in `luchctl stats` is
what its feedback says it plays at. Luch is 30-60 ms at all times.

References: Open Screen's `cast/streaming` (Chromium, BSD-3-Clause): the packet and RTCP layouts, the sender's
rules, and the test vectors; castctl (MIT, Peter Rekdal Khan-Sunde): the launch and the 100 ms delay that works.

Tested without hardware (`tv/tests.rs`, `cast_mirroring`): the fake Cast receiver launches the mirroring app,
answers the OFFER (the codecs it is told to take, its limits), receives on loopback UDP, decrypts and reassembles
every frame and checks ids, references, key flags, timestamps and the delay extension, answers Sender Reports,
ACKs, NACKs lost packets and sends PLIs; a TV that takes AAC alone gets whole ADTS frames 1024 samples apart; the
sockets are bound to loopback's interface; and a TV at `::1` mirrors over IPv6. The packet, RTCP and AES-CTR code is checked against Open Screen's test
bytes and NIST SP 800-38A F.5.1.

## Miracast

Built over MS-MICE and over Wi-Fi Direct: [miracast.md](miracast.md) has how it works, the sink quirks, the tests and
what is left; [wifi-direct.md](wifi-direct.md) the group (wpa_supplicant and NetworkManager, the channel, the TVs that
ask or keep their own group). A TV both ways is one row and mirrors over MS-MICE, which needs no radio change.
Risks left for real devices: drivers that cannot keep the Wi-Fi network and a group at once (the laptop goes offline
for the session), TVs that insist on HDCP, the TV's prompt each time. Expect 100-250 ms.

## Real-device test plan

Needed: a Chromecast or Google TV, and a DLNA TV. VLC is no DLNA renderer (it only plays from media servers, and
casts to a Chromecast itself); for a second renderer use Kodi with "Allow remote control via UPnP" on, or
gmediarender on another Linux machine. Laptop and TVs on one network, TCP 47810 open on the laptop.

1. `luchctl list`: the Chromecast as `cast`, the TV as `dlna`, within 2 s of `luchctl refresh`. A TV that also runs
   Luch shows once, as `luch` (`gdbus call ... Devices` lists the other ways).
2. `luchctl cast <id> film.mp4 --sub film.en.srt`: the time to the first picture (expect Cast 2-4 s, DLNA 1-4 s); the
   subtitles shown (Cast: always; DLNA: Samsung and LG with SRT, others may not).
3. `luchctl media <id> pause`, `seek 1:30`, `skip 10`, `rate 1.5` (Cast only), `luchctl volume <id> +`, then pause
   with the TV's own remote; `luchctl media <id> watch` shows each `MediaStateChanged`, and `by` should be
   `receiver` for the remote. Expect Cast states within
   0.3 s, DLNA within 1.5 s.
4. A web video from the browser extension (an HLS page): Cast needs CORS (watch the luchd log for `OPTIONS`), DLNA TVs
   often do not play HLS at all: note which do.
5. Let it play out (`ended`, then `stopped` `ended`), stop on the TV (`stopped` `receiver`), start YouTube on the
   Chromecast from a phone (`stopped` `replaced`), `StopCast` (the Chromecast back to its ambient screen).
6. Leave a Cast session paused for 10 minutes: it must stay (heartbeat).
7. Note every prompt the TV shows and which setting it needed.
8. Mirroring: `luchctl mirror <chromecast> fast`: the picture within 2 s; `luchctl stats`: `cast-stream`, the
   codec it took (luchd's log), `delay 100 ms (TV 100 ms)`, rtt, `dropped 0`. Then `luchctl latency on`, film the
   laptop and the TV together at 240 fps, `luchctl latency analyze <video>`; again after `luchctl delay <tv> 60`
   and `30`. Note where `TV ... ms` stops following, and where `dropped`/`resent` grow or the picture stutters.
   Stop from a phone's Cast, and with `luchctl stop`: the TV back to its ambient screen.
9. Photos: `luchctl cast <id> a.jpg b.jpg c.jpg`, then `luchctl media <id> next`, `prev`, `photo 3`: how long a
   turn takes to show (film it at 240 fps with the laptop's terminal in the picture). `luchctl cast <id> *.jpg
   --interval 3`: a slideshow; `luchctl media <id> pause` holds it.
10. Slides: `luchctl present <id> talk.pdf` (and a .pptx): the first slide, then turns from the presenter view and
    from `luchctl page <id> next`; `luchctl blank <id> on` on Cast and DLNA. `Present` takes the row's best way; to
    see another, `luchctl cast <id> talk.pdf --way dlna` (or `airplay`) shows the same slides without the presenter
    view, turned with `luchctl media <id> next`. Note the turn time per way.
11. A second screen: `luchctl mirror <id> virtual`: the new monitor in GNOME's settings at the TV's size (1920x1080
    on Cast unless `LUCH_SIZE`), the TV full without bars.
