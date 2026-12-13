# Miracast

luchd mirrors the screen to a TV, stick or adapter that has no Luch app but is a Miracast (Wi-Fi Display) sink.
It is the source side of Wi-Fi Display R1/R2, fed by luchd's own capture and encoder. The TS and RTP are luchd's
own too: no GStreamer or ffmpeg muxing. Code: `luchd/src/tv/wfd/`.

The sink is reached in one of two ways, both built:

- **MS-MICE** (Miracast over Infrastructure): the sink is on the normal network. It is found as `_display._tcp`
  over mDNS and invited over TCP 7250.
- **Wi-Fi Direct**: a P2P group with the sink, the way most TVs do Miracast. The group is made by `luchd/src/p2p/`
  ([wifi-direct.md](wifi-direct.md)); `p2p/session.rs` hands it to the session as a `Reach` (below).

A TV reached both ways is one row with two Miracast ways, MS-MICE first: it needs no radio change. `Mirror(<row>)`
tries MICE, and goes on to Wi-Fi Direct by itself when MICE cannot reach the sink before any picture (the 7250
connection refused, no answer within 5 s, no route): the step "MICE didn't answer, trying Wi-Fi Direct…" is said,
and a failure there names both ways' reasons ("over MS-MICE: ...; over Wi-Fi Direct: ..."). A PIN asked for, or the
TV's Deny (both close the 7250 connection), is the TV's answer: no other way is tried. Naming one way by its own id
takes that way alone.

## How a session goes

1. **Found.** Over MICE, Avahi gives the `_display._tcp` instance: the instance name is the sink's name, the TXT
   `container_id` its stable id (`miracast:<container_id>`). Over Wi-Fi Direct, a search (`luchctl find miracast`)
   hears the TV's WFD IE; its id is `miracast:<its P2P address>`. The row's kind is `miracast` and it can do `mirror`
   only. When a TV also has Luch or Cast at the same address, those win for mirroring: Luch, then Cast Streaming,
   then Miracast, then AirPlay (`tv::RANKING`, [other-tvs.md](other-tvs.md)).
2. **Invited.**
   - Over Wi-Fi Direct: the group is made first (the TV may ask its person "Allow?"), our RTSP port 7236 is bound on
     the group's interface as soon as it is up, and the TV connects to it by itself, as our WFD IE (a source,
     available, RTSP 7236) told it; see "Over Wi-Fi Direct" below.
   - Over MICE (`mice.rs`): we listen on a free TCP port on the address that reaches the sink, connect to the sink's
     7250 and send SOURCE_READY: our name (UTF-16LE), that RTSP port, and a random 16-byte source id. A sink that
     closes the 7250 connection instead wants a PIN: see below; luchd remembers that (until it restarts) and goes the
     secure way at once next time.
   - Either way RTSP is taken only from the sink's address, within 30 s.
3. **RTSP** (`rtsp.rs`). The source speaks first.
   - M1 OPTIONS with `Require: org.wfa.wfd1.0`; the sink's M2 is answered.
   - M3 GET_PARAMETER asks for the R1 names plus `wfd2_video_formats`, `wfd2_audio_codecs` and
     `microsoft_latency_management_capability`. A sink that refuses that (451) is asked again with the R1 names only.
   - The choice (`proto::choose`): progressive, the most pixels up to 1080p (4K when this computer encodes HEVC and
     the sink offers it in `wfd2_video_formats`), within the level the sink names. At our 60 fps when that gives
     720p or more (1280x720 pixels); otherwise the most pixels at any rate from 30 to 60, the higher rate first for
     the same picture. So 720p60 is taken over 1080p30 (a sink buffers frames, not time: half the frames is twice
     the delay), but a sink offering 1080p30 and 720p30 with only the mandatory 640x480 at 60 gets 1080p30; 24 and
     25 fps modes are never taken. The capture and the encoder then run at the mode's rate. H.264 before H.265 for
     the same picture; CHP when a tuple offers it alone, CBP otherwise.
   - M4 SET_PARAMETER:
     - video: one tuple with one mode bit, as R1 or R2, whichever the mode came from;
     - audio: LPCM 48 kHz stereo when the sink plays LPCM, else `AAC 00000001 00` with no sound sent;
     - `wfd_presentation_URL` and `wfd_client_rtp_ports` (the sink's own port back);
     - `wfd_content_protection: none`;
     - `microsoft_latency_management_capability: low` for sinks that say they support it.
   - M5 triggers SETUP. The sink's M6 SETUP is answered with `Session: <id>;timeout=30` and our `server_port`, its
     M7 PLAY with 200.
4. **Stream** (`send.rs`, `ts.rs`): MPEG-TS in RTP over UDP to the sink's port, from one socket that lives for the
   whole session.
5. **Playing** (`mod.rs::serve`):
   - The sink's `wfd_idr_request` (M13) becomes the same `keyframe` event a Luch receiver sends, so the encoder
     sends an IDR with its SPS/PPS at once.
   - M16 keep-alive every 20 s, with `Session: <id>;timeout=30`.
   - Once a second a `stats` event (shown under `receiver` in `Stats`).
   - The sink's PAUSE stops the media (the session stays, `paused` in Stats); its PLAY starts it again from a
     keyframe asked for at once, pictures before it held back.
6. **End.**
   - From us (`StopMirror`): SET_PARAMETER `wfd_trigger_method: TEARDOWN`, the sink's TEARDOWN (up to 2 s), then
     STOP_PROJECTION on 7250, or the group removed.
   - From the sink: its TEARDOWN, a closed RTSP connection, or STOP_PROJECTION. The show ends the way a Luch
     receiver's `stop` does.
   - The link lost (the group gone under the session, the RTSP connection broken): the show ends the same way, and
     `MirrorFailed` says why ("the Wi-Fi Direct group with Living room TV ended ...").

## A sink that asks for a PIN

MS-MICE's secure way (`mice.rs`, `dtls.rs`), for Windows' "Wireless Display" with "require PIN" on and sinks like it:

1. SESSION_REQUEST with both security options (stream encryption, the sink shows a PIN). The sink shows an
   8-digit PIN now.
2. A DTLS 1.2 handshake, each datagram in a SECURITY_HANDSHAKE's token on the 7250 connection. luchd is the client;
   it offers ECDHE with ECDSA or RSA and AES-128-GCM, answers a cookie and a certificate request, and checks the
   sink's key exchange signature. Certificates are self-signed on both sides: the PIN is what proves the sink.
3. Meanwhile the PIN is asked for as a Luch receiver's pairing code is: `Mirror` (or `Connect`, or `luchctl pair
   <id>`) fails with "... asks for pairing ...", `Pairing(id)` says `{"step":"code","digits":8}`, `PairChanged`
   tells the front-ends, and `Pair(id, "1234 5678")` hands it over. The GNOME dialog and `luchctl` do this
   already and run the Mirror again once it is accepted.
4. PIN_CHALLENGE: SHA-256 of the PIN and our address on that connection (MS-MICE 3.1.5.6.1). The sink's
   PIN_RESPONSE must carry the same hash made with its own address, or it is not trusted. A wrong PIN ends that
   connection; the next try shows a new PIN.
5. SOURCE_READY, STOP_PROJECTION and everything after the handshake have their TLVs sealed as DTLS application data
   records. Then RTSP as always. The proved connection waits up to 100 s for its Mirror (the sink allows 2 min).

What the spec leaves open, and what we chose (to be checked on a real sink): no cipher suite is named; "the TLVArray
is encrypted with the DTLS key" is read as DTLS application data in place of the TLVs; and how the key protects RTP
and UIBC is not defined at all, so the stream itself still goes unencrypted. `dtls::Session::export` gives keying
material for that once it is known.

## The stream

Laid out as AOSP's source does and WFD Annex D asks. Several sinks (the Microsoft adapter, LPCM-only TVs) stall on
anything else.

| | |
|---|---|
| PAT / PMT | PMT on PID 0x0100, `version_number` 1, sent with a PCR at least every 80 ms (at most 100 allowed) |
| PCR | its own PID 0x1000, every picture and at least every 30 ms (at most 40 allowed); adaptation field only |
| Video | PID 0x1011, stream type 0x1B (H.264) or 0x24 (H.265). AVC video descriptor (profile, level) and the AVC timing and HRD descriptor (0x2A) that Annex D requires. One PES per access unit, an access unit delimiter first, PTS only |
| LPCM | PID 0x1100, stream type 0x83, PES `private_stream_1` (0xBD) with 2 stuffing bytes, then WFD's 4-byte header `A0 06 00 11` and 10 ms of S16 big-endian stereo at 48 kHz (1920 bytes). PTS 900 apart, counted from the samples. PMT descriptor 0x83 |
| RTP | payload type 33, 7 TS packets per datagram, one SSRC, sequence without gaps |
| Rate | a constant rate, the mode's (60, or 30 or 50 as above): the capture repeats the last frame on a still screen, and a faster screen (120, 144 Hz) is paced down to it before encoding (`mirror::Pacer`, luch-kms `--max-fps`). luch-kms times the repeat from the previous picture's capture (a quarter frame early, as a flip, the cap keeping the rate), not from the end of its encode, so a still screen gets the full rate too (it got 48 a second at 1080p, 4.6 ms a picture). Padded with null packets up to 4 Mb/s |
| AAC (hook) | for a sink without LPCM: stream type 0x0F on PID 0x1100, one ADTS frame per PES on stream 0xC0. `send::Sender::aac` takes the frames; no AAC encoder is wired in yet |

Clock: the PCR is the computer's monotonic clock. A picture's PTS is its capture time on that clock plus a lead of
100 ms. A capture that restarts (its running time back at zero) or jumps by more than 2 s is re-anchored, not passed
on to the sink. Sound is re-anchored when it slips by more than 40 ms.

## Sink quirks

`quirks.rs` holds one table of rules, each matched on what the sink said (User-Agent, its name, its M3 answers).
The rules that applied are listed in `Stats`.

| Rule | When | What we do | Source |
|---|---|---|---|
| `samsung-sec` | `SEC-` in the User-Agent, "samsung" in the name, or any `wfd_sec_*` parameter | `wfd_sec_low_latency_mode: on`, only after the TV sent a `wfd_sec_*` parameter itself (an unknown name makes other sinks refuse the request); `wfd_sec_view_mode: full` when it says `multi` | sway-miracast's Samsung sink notes |
| `samsung-cbp` | the same | H.264 Constrained Baseline only | sway-miracast |
| `microsoft-latency` | `microsoft_latency_management_capability` in M3 | ask `low` in M4 (under 50 ms in the sink) | MS-WFDPE 2.4 |
| `microsoft-adapter` | "microsoft" in the name or User-Agent | no M16: the adapter ends the session on one | fluxcast |

Built into the session, for every sink:

- M4 always names an audio codec and `wfd_content_protection` (Samsung refuses an M4 without them).
- M16 carries `;timeout=30` (Samsung answers 454 without it). A refused M16 (LG) stops the keep-alives but not the
  stream.
- A constant rate (60 fps, or the mode's): Samsung buffers frames, not time, and tears down after ~25 s without
  pictures.
- An M3 refused for its R2 names is asked again with R1 names only.

## Latency knobs

- `LUCH_WFD_LEAD_MS` (default 100): how far each PTS runs ahead of the PCR. Lower is less delay. Below the sink's
  network jitter, it shows pictures late or drops them.
- `LUCH_WFD_FLOOR_KBPS` (default 4000): the constant TS rate kept with null packets. Some sinks size their buffer
  from the rate; 0 turns it off.
- Mode: 60 fps from 720p up, a lower rate (30 to 50) only for a bigger picture than 60 gives; 1080p unless HEVC and a
  4K sink.
- The sink's own mode: `wfd_sec_low_latency_mode` (Samsung), `microsoft_latency_management_capability: low`.
  `Stats` shows which one is in use as `latency_mode`.

## Stats

`Stats(id)` while mirroring to a sink: the usual `sender` numbers, and as `receiver`:

```json
{"way": "miracast", "sink": "Living room TV", "agent": "SVDTZ6_5/SEC-UIBC3", "mode": "1920x1080p60",
 "codec": "H264 CBP level 4.2", "sound": "lpcm", "latency_mode": "wfd_sec_low_latency_mode on",
 "idr_requests": 1, "paused": false, "mbps": 6.4, "quirks": ["samsung-sec", "samsung-cbp"], "hdcp_offered": true,
 "uibc_offered": ["GENERIC", "HIDC"], "stream": {"frames": 3600, "idr": 2, "bytes": 48000000, "nulls": 21000, "audio_pes": 6000, "resyncs": 0}}
```

## Over Wi-Fi Direct

`Mirror(<row>)` for a TV reached only over Wi-Fi Direct returns at once: the group may take a minute while the TV asks
its person. Until the picture comes the row counts as mirroring (StopMirror ends the attempt, and leaves no group), and
each step goes out as `MirrorProgress` and in `Stats` (`{"state": "connecting", "step", "say"}`):

| Step | Words | What happens |
|---|---|---|
| `switching` | MICE didn't answer, trying Wi-Fi Direct… | only after the same TV's MS-MICE way could not be reached |
| `preparing` | Wi-Fi Direct on this computer is getting ready… | NetworkManager's Wi-Fi Direct device is "unavailable" or "unmanaged" (wpa_supplicant restarting while the Wi-Fi reconnects; NetworkManager then makes the device anew): waited for up to 30 s, before the connection is asked for, or once more after NetworkManager refused it with "device is not available". Not ready by then: the show fails with "Wi-Fi Direct on this computer isn't ready (its Wi-Fi is reconnecting). Try again in a moment.", NetworkManager's own words in the log |
| `looking` | Looking for the TV… | only when the TV was not heard in the last 5 minutes: a 10 s search |
| `asking` | Asking the TV… | GO negotiation (intent 14 on our network's channel when the radio allows it), or joining the group a TV keeps (Roku) |
| `allow` | Waiting for Allow on the TV | the TV said "not now", or nothing for 3 s: its "Allow?" is on screen; it has 60 s |
| `connecting` | Connecting… | the group is up: addresses (ours 192.168.49.1 as the owner), 7236 bound on the group's interface, the TV's address (the owner's, or its lease from us in the neighbour table), its RTSP connection, M1-M7 |
| `on` | Showing on … | the stream starts as over MICE |
| `failed` | (the reason) | also `MirrorFailed`; the group is removed and the radio let go |

One TV at a time: the radio has room for one group. From the first step to the group's end, a second Mirror over
Wi-Fi Direct and Luch's own direct connection (`luchctl direct`) are refused in words. The end: `StopMirror` sends
the TEARDOWN trigger, waits for the TV's TEARDOWN, and only then removes the group. A group that ends under the
session (the TV switched off or out of reach; NetworkManager's connection no longer up, looked at twice a second) ends
the session with why.

The session's side of the link is the `Reach` trait; `p2p::session::Group` implements it for a group that is up:

```rust
pub trait Reach: Send {
    fn sink(&self) -> IpAddr;              // the peer's address in the group: RTSP only from it, RTP to it
    fn local(&self) -> IpAddr;             // ours on the group's interface
    fn rtsp_port(&self) -> u16 { 7236 }    // what our WFD IE says
    fn listener(&mut self) -> Option<TcpListener> { None } // 7236, bound the moment the group was up
    fn invite(&mut self, rtsp: SocketAddr) -> BoxFuture<'_, Result<(), String>>; // nothing to do over P2P
    fn refused(&mut self) -> BoxFuture<'_, String> { pending }  // the sink said no before connecting
    fn gone(&mut self) -> BoxFuture<'_, String>;  // resolves when the group goes away
    fn end(&mut self) -> BoxFuture<'_, ()>;       // removes the group
}
```

`tv::wfd::open(Box::new(reach), &ours, name)` runs the RTSP session up to PLAY and gives an `Opened`; on any failure it
ends the link. `serve(opened, cmd, events)` drives it alongside `mirror::run`, as `MiracastShow` in `main.rs` does
for both ways.

## Tested without hardware

- `tv/wfd/tests.rs`, golden M3 answers. The choice, the M4 string and the quirks must come out as each sink takes
  them:
  - Samsung HG50BU800 (sway-miracast's record): 1080p60 CBP 4.2, `samsung-sec`;
  - LG OLED55C21LA (fluxcast's test): its R1 formats top out at 1366x768p60, its R2 ones give 1080p60;
  - Roku (rokast's test): two profile bits in one tuple, so CBP;
  - MS-WFDPE's example: 640x480p60, `microsoft-latency`;
  - XGIMI MoGo 4 (seen live): 1080p30 and 720p30, at 60 only 640x480, so 1080p30 CBP 4.0; and the rule's edges
    (720p60 over 1080p30, 50 over 30, never 24/25 or interlaced);
  - an R2 sink with H.265 at 4K60;
  - the WFD spec's example, and broken answers.
- `fake_sink.rs` is a sink as strict as a TV:
  - MICE: it checks SOURCE_READY's TLVs. Set to ask for a PIN, it closes a plain SOURCE_READY, wants
    SESSION_REQUEST with both options, runs the DTLS server side (a cookie round, a certificate request split into
    two fragments), checks our PIN hash, proves its own, and opens SOURCE_READY and STOP_PROJECTION sealed.
  - RTSP client: CSeq, Require and Public in M1/M2, Content-Type, and that M4 names one mode, profile and level it
    offered, our port back, `content_protection none`. It checks the Session in M6/M7 and answers 454 to an M16
    without the timeout. Optionally it refuses R2 names or M16, or acts as a Samsung.
  - RTP: the TS taken apart: PIDs, PSI version and CRC, continuity counters, PCR and PAT spacing, PES lengths, one
    PES per access unit, LPCM framing.
- End to end over localhost:
  - a Samsung over MICE: M3/M4, `wfd_sec_*` asked, M13 → `keyframe` → an IDR with SPS/PPS in the stream, stats,
    `StopMirror` → TEARDOWN → STOP_PROJECTION;
  - the sink's TEARDOWN and its STOP_PROJECTION;
  - the R1 retry;
  - M16 with the session and its timeout, and stopped when refused;
  - a sink that never connects;
  - a PIN sink: the plain way refused, the PIN (with and without a client certificate) opening a sealed session to
    the end, a wrong PIN refused with words, and Pair's code reaching the sink (`main.rs` test);
  - the sink's PAUSE and PLAY: stats say paused, PLAY asks for a keyframe.
- `dtls.rs`: the PRF against its test vector, handshakes both ways agreeing on keys, a broken record or signature
  refused. `mice.rs`: the PIN hashes and PIN_CHALLENGE of MS-MICE 3.1.5.6.1 and 4.6 byte for byte.
- The sender: a paused stream sends nothing and resumes at a keyframe; AAC frames laid out as ADTS PES with a
  canned frame; a 144 Hz screen paced to 60 (`mirror::tests`).
- The sender over loopback: a second of 60 fps and sound keeps every timing rule; a restarted capture does not send
  the stream back in time.
- Over Wi-Fi Direct (`p2p/session_tests.rs`): the fake wpa_supplicant and NetworkManager (`p2p/fake.rs`) glued to the
  fake sink. When the group is up, the fake TV takes its address on a loopback subnet of the test's own (127.0.n.0/24
  standing in for 192.168.49.0/24), reads the port and the source role from our WFD IE, and connects from its own
  address. Whole sessions:
  - a Samsung-like TV negotiated with, we own the group: steps asking, connecting; M1-M7; the TS taken apart;
    StopMirror's TEARDOWN, then the group removed and the radio free;
  - a Roku-like TV that keeps its own group, joined: its TEARDOWN ends the show and the group;
  - a TV that asks "Allow?" (one prompt, the step said once), then loses the group mid-stream: the session ends with
    why, and its RTSP connection is closed;
  - a TV that refuses on its screen: the reason in words, nothing left behind;
  - MICE refused (nothing on 7250): worth another way, then Wi-Fi Direct plays, the switch said first; both ways
    failing gives both reasons; a PIN asked for, or a Deny (STOP_PROJECTION and the connection closed) over MICE: no
    other way;
  - one TV at a time, and `luchctl direct` refused while a session is only connecting.
- One row for a MICE sink heard over Wi-Fi Direct too, MICE first (`p2p/sightings.rs`).

## Not done

- **Stream encryption** after a PIN: MS-MICE does not say how the DTLS key protects RTP or UIBC, so the stream
  goes in the clear. A sink that insists may show nothing; the first real PIN sink will tell.
- **HDCP**: never; a sink that insists shows nothing. `hdcp_offered` says when a sink offers it.
- **UIBC** (the TV's remote or touch back to the computer): not offered; `uibc_offered` shows what the sink has.
- **AAC**: no encoder here (another branch brings AAC-LC); until then a sink without LPCM gets the picture only.
- The TV's own mode changes (`microsoft_format_change_capability`) are not used.
- **Mixed rows in GNOME**: `Devices` lists every way with what it does, and `Mirror(<miracast id>)` mirrors over
  Miracast even on a Cast or Luch row; the menu offering that per way comes with the transport menu.
- **Over Wi-Fi Direct**: a MICE session that is reached but then never gets the TV's RTSP connection (30 s) is not
  retried over Wi-Fi Direct (the TV may be asking its person); the WFD IE's "session available" bit is shown, not used; Roku-like TVs may want a patched wpa_supplicant
  ([wifi-direct.md](wifi-direct.md#tvs-that-keep-their-own-group-roku)).

## Real-device test plan

None of this has met real hardware yet. Mirror with `luchctl mirror <id> fast`, watch `luchctl stats <id>` and
`journalctl --user -u luchd`.

1. **Windows 11 as a MICE sink**. Install the optional feature "Wireless Display" and open the "Connect" app;
   first with "require PIN" off. `luchctl list` shows it as `miracast`. Mirror. Expect a picture within 3 s, sound, and
   `microsoft-latency` with `latency_mode` `microsoft low`. Then end the session from the Connect app
   (STOP_PROJECTION or TEARDOWN): luchd must stop cleanly. Leave it running for 5 minutes (M16 accepted).
   Then turn "require PIN" on: the first Mirror must close (logged "refused the invitation"), the PIN dialog
   opens, the PIN on the PC's screen is accepted, and the picture comes. Note whether it shows a picture at all
   with the stream unencrypted, and whatever Windows logs; try a wrong PIN once.
2. **Samsung TV over Wi-Fi Direct** (Tizen, Smart View / Screen Mirroring). First, once, as root, so luchd may choose
   the channel and intent (without it NetworkManager alone, intent 7):
   `sudo install -m 644 packaging/wifi-direct/zz-dev.luch.wpa-supplicant.conf /etc/dbus-1/system.d/ && sudo busctl
   call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus ReloadConfig`; the person must be in group
   `wheel` (or `sudo`). Then `luchctl wifi-direct` (it says "searches through wpa_supplicant"), open screen mirroring
   on the TV, `luchctl find miracast`, `luchctl mirror <TV> fast`.
   - luchctl prints Asking the TV…, Waiting for Allow on the TV (answer it), Connecting…; picture within ~5 s of
     Allow. Note the time from Mirror to picture.
   - `samsung-sec`, CBP, `wfd_sec_low_latency_mode on`, the full screen when Multi View is on. Hold a still screen for
     60 s: no teardown. Then 5 minutes: no 454.
   - `luchctl stop`: the TV leaves the mirroring screen, and `iw dev` / `nmcli connection show --active` show no
     `p2p-wlan0-*` / `Luch Miracast:` within seconds.
   - Switch the TV off mid-stream: within ~1 s luchd logs "the Wi-Fi Direct group with ... ended", GNOME tells it.
   - Deny on the TV: "refused this computer (Deny on the TV)", nothing left up.
3. **LG TV** (webOS) over Wi-Fi Direct, the same steps: LG often owns the group and hands out addresses in the
   handshake (`role` client in the `p2p: up` log line). 1080p60 through R2 (`mode` in Stats); the session survives
   past 45 s; note whether M16 is refused.
4. **Latency lab**: the flashing box on the laptop and the TV in one 240 fps shot, as for Luch
   (luch-latency notes). Count frames from the laptop's flash to the TV's.
   - Run once at the default lead of 100 ms, then with `LUCH_WFD_LEAD_MS=50` and `30`, and with
     `LUCH_WFD_FLOOR_KBPS=0` and `8000`.
   - Note where pictures start to stutter.
   - Expect 100-250 ms. Note the TV's picture mode (Game mode on/off).
5. **IDR**: walk out of Wi-Fi range for a second. The sink should send M13, `idr_requests` should rise, and the
   picture should come back within a frame or two.
6. Note every prompt the sink shows, and each User-Agent and M3 answer (`luchd` logs them) for new golden tests.

## Sources

Nothing was copied; the code is written from the specs and the facts below.

- Wi-Fi Display Technical Specification v2.1 (Wi-Fi Alliance): RTSP messages, parameters, tables 34-36 and 71,
  Annex D (TS layout).
- [MS-MICE] Miracast over Infrastructure, and [MS-WFDPE] Wi-Fi Display Protocol Extension, Microsoft Open
  Specifications: the 7250 messages (the tests use its examples byte for byte), `_display._tcp`, the latency mode.
- AOSP's Wi-Fi Display source (Apache-2.0): the PID layout and LPCM framing that sinks expect. Facts only.
- fluxcast (GPL-3.0): the LPCM details, the Microsoft adapter's M16 teardown, LG's keep-alive behaviour, the
  LG C2's M3. Facts only; no code.
- gnome-network-displays (GPL-3.0): reference behaviour only; no code.
- sway-miracast (MPL-2.0): the Samsung HG50BU800's M3 answer and Samsung's quirks. Facts only; no files.
- rokast (MIT): a Roku's M3 answer.
- miracast-mice (Apache-2.0): the shape of a DTLS 1.2 client and server for MICE's security tokens (one suite,
  self-signed P-256 certificates, a sans-I/O handshake). Rewritten in Rust; RFC 5246, 5288, 5289 and 6347 for the
  details. Its reading of "sealed TLVs" as DTLS application data is the one taken here too.
