//! This computer's screen as an endless MPEG-TS "video" over HTTP: the last way to show the screen on a TV that has
//! only DLNA (no Luch, Cast, Miracast or AirPlay). DLNA has no mirroring; the renderer is given this stream's link as
//! if it were a live channel (dlna.rs `play_screen`), and it plays it the way it plays any network video: after
//! filling its buffer, which takes seconds whatever is sent (`SCREEN_MS`). The stream is made for the least of that
//! delay, as luch-win's (src/tvs/live_ts.rs, where this came from):
//!
//! - H.264 without B-frames at CBR (the encoders' low-latency settings, as for every other way), 30 pictures a
//!   second, a keyframe every `GOP` and one at once when a renderer connects, so it starts on a picture;
//! - every connection starts at a keyframe, right behind fresh PAT and PMT, so the first bytes it gets decode;
//! - each access unit and each AAC frame goes out muxed the moment it is made, as whole 188-byte TS packets, and the
//!   socket sends at once (no Nagle, no chunking, no length: the answer ends when the connection does);
//! - no seeking and no byte ranges are offered (`DLNA_LIVE`), so a renderer does not try to jump about in it.
//!
//! The muxer is the Miracast sink's (wfd/ts.rs). The PCR runs on the capture's clock, `LEAD_US` behind the PTS. The
//! capture hands over PCM, as to a Miracast sink; it is encoded to AAC here (cast_stream/aac.rs).
//!
//! The link is one of `cast::Server`'s (`Item::Screen`), answered to the TV's address only; `serve` is the session's
//! control channel, as live.rs's is for the sound alone.

use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{broadcast, mpsc, oneshot, Notify};

use super::cast_stream::aac;
use super::wfd::{
    proto::{Codec, CHP},
    ts::{Mux, VideoInfo},
};
use crate::mirror::Cmd;

/// The stream's MIME type, in the DIDL-Lite's protocolInfo and the answer's Content-Type.
pub const MIME: &str = "video/mp2t";
/// The file name in the link: some renderers look at its extension.
pub const FILE: &str = "screen.ts";
/// `contentFeatures.dlna.org` of a live stream (DLNA 7.4.1.3.17): no seeking by time or bytes (OP=00), not
/// converted (CI=0), streaming transfer, background transfer and connection stall allowed, DLNA 1.5. No profile name
/// (DLNA.ORG_PN): a TV that checks it against its list refuses what it does not know, and ours has none that fits.
pub const DLNA_LIVE: &str =
    "DLNA.ORG_OP=00;DLNA.ORG_CI=0;DLNA.ORG_FLAGS=01700000000000000000000000000000";
/// Pictures a second: a TV's network player takes 30 everywhere; 60 doubles the bytes for a delay of seconds.
pub const FPS: u32 = 30;
/// The most bitrate (kbit/s): what a TV's player takes over Wi-Fi with room to spare.
pub const KBPS: u32 = 8_000;
/// A keyframe at least this often: a renderer that connects again (many probe first, then play) waits no longer.
pub const GOP: Duration = Duration::from_secs(1);
/// About how late the screen shows on the TV (ms): its player buffers before it plays, 2.5-2.9 s on an XGIMI MoGo 4
/// (luch-win's measurement), 2-5 s on other TVs. `Devices` says it (`screen_ms`), and the front-ends mark it slow.
pub const SCREEN_MS: u32 = 3000;
/// How long a TV told to play the link may take to fetch it before it counts as never having fetched it.
pub const FETCH_WITHIN: Duration = Duration::from_secs(30);
/// How far each PTS is ahead of the PCR (µs). The sound's frames come out of the AAC encoder some 20-45 ms after the
/// picture of their moment, so their PTS stays ahead of the PCR the pictures move.
const LEAD_US: u64 = 200_000;
/// Where the stream's clock starts (µs): above zero, so the AAC encoder's priming before the first sample does not
/// wrap round.
const START_US: u64 = 1_000_000;
/// PAT and PMT at least this often, besides before every keyframe (H.222.0 recommends 100 ms).
const PSI_EVERY_US: u64 = 100_000;
/// Muxed pieces (an access unit, an AAC frame) a connection may have waiting: about 2 s of picture and sound. A
/// renderer further behind starts again at the next keyframe.
const QUEUE: usize = 128;

/// What a TV that does not take the screen as a live video is said to do (after its name), with what it answered.
pub const LIVE_REFUSED: &str = "will not play this computer's screen as a live video";
/// A TV that took the link but never fetched it.
pub const LIVE_UNFETCHED: &str = "did not fetch this computer's screen";
/// A TV that fetched it and gave up.
pub const LIVE_FAILED: &str = "could not play this computer's screen";

/// The numbers of the stream, for the log and `Stats`.
#[derive(Default, Debug)]
pub struct Counters {
    pub frames: AtomicU64,
    pub idr: AtomicU64,
    pub audio: AtomicU64,
    pub bytes: AtomicU64,
    /// GETs answered with the stream (a TV's probe counts).
    pub fetches: AtomicU64,
    /// Times a connection fell behind and started again at a keyframe.
    pub behind: AtomicU64,
}

struct Client {
    tx: mpsc::Sender<Arc<Vec<u8>>>,
    /// It has had its keyframe: everything goes to it from now on.
    joined: bool,
}

struct State {
    mux: Mux,
    /// The capture time of the first thing muxed: the stream's clock starts there (`START_US`).
    base: Option<u64>,
    /// The latest PCR sent (µs on the stream's clock): it never goes back.
    pcr: u64,
    psi: Option<u64>,
    clients: Vec<Client>,
    out: Vec<u8>,
}

/// The stream: what is muxed goes to every connection that has had its keyframe.
pub struct Live {
    keyframe: Box<dyn Fn() + Send + Sync>,
    /// Encodes the capture's PCM when the stream has sound.
    aac: Option<Mutex<aac::Encoder>>,
    st: Mutex<State>,
    /// Over (`end`): every connection ends, no new one starts.
    over: AtomicBool,
    pub counters: Counters,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Live({MIME})")
    }
}

/// One stream is only ever itself.
impl PartialEq for Live {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Live {
    /// A stream of H.264, and of AAC when `audio`; `keyframe` asks the picture for one.
    pub fn new(audio: bool, keyframe: Box<dyn Fn() + Send + Sync>) -> Result<Live, String> {
        let video = VideoInfo {
            codec: Codec::H264,
            profile: CHP,
            level: 42,
        };
        let (mux, aac) = if audio {
            (
                Mux::new(video, false).with_aac(),
                Some(Mutex::new(aac::Encoder::new()?)),
            )
        } else {
            (Mux::new(video, false), None)
        };
        Ok(Live {
            keyframe,
            aac,
            st: Mutex::new(State {
                mux,
                base: None,
                pcr: 0,
                psi: None,
                clients: Vec::new(),
                out: Vec::with_capacity(256 * 1024),
            }),
            over: AtomicBool::new(false),
            counters: Counters::default(),
        })
    }

    /// A new connection: it gets everything from the next keyframe on, which is asked for now. None once the stream
    /// is over.
    pub fn join(&self) -> Option<mpsc::Receiver<Arc<Vec<u8>>>> {
        if self.over.load(Ordering::Relaxed) {
            return None;
        }
        let (tx, rx) = mpsc::channel(QUEUE);
        self.st
            .lock()
            .unwrap()
            .clients
            .push(Client { tx, joined: false });
        self.counters.fetches.fetch_add(1, Ordering::Relaxed);
        (self.keyframe)();
        Some(rx)
    }

    /// The stream is over: every connection ends (the TV sees the end of its answer), no new one starts.
    pub fn end(&self) {
        self.over.store(true, Ordering::Relaxed);
        self.st.lock().unwrap().clients.clear();
    }

    /// Connections open now.
    pub fn clients(&self) -> usize {
        self.st.lock().unwrap().clients.len()
    }

    /// Whether the TV fetched the link at all.
    pub fn fetched(&self) -> bool {
        self.counters.fetches.load(Ordering::Relaxed) > 0
    }

    /// The stream's numbers, as `Stats` gives them.
    pub fn stats(&self) -> Value {
        let n = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let c = &self.counters;
        json!({"way": "dlna-live", "format": MIME, "listeners": self.clients(), "fetches": n(&c.fetches),
               "frames": n(&c.frames), "idr": n(&c.idr), "audio": n(&c.audio), "bytes": n(&c.bytes),
               "behind": n(&c.behind)})
    }

    /// `pts_us` (the capture's clock) on the stream's clock.
    fn time(st: &mut State, pts_us: u64) -> u64 {
        let base = *st.base.get_or_insert(pts_us);
        (pts_us as i64 - base as i64 + START_US as i64).max(0) as u64
    }

    /// PAT and PMT when due (`psi`: now in any case), then a PCR at `t` (or the last one, if `t` is behind it).
    fn timing(st: &mut State, t: u64, psi: bool) {
        if psi || st.psi.is_none_or(|p| t.saturating_sub(p) >= PSI_EVERY_US) {
            st.mux.tables(&mut st.out);
            st.psi = Some(t);
        }
        st.pcr = st.pcr.max(t);
        st.mux.pcr(st.pcr * 27, &mut st.out);
    }

    /// One encoded picture (Annex B), a keyframe with its parameter sets when `idr`, captured at `pts_us`.
    pub fn picture(&self, au: &[u8], idr: bool, pts_us: u64) {
        let mut st = self.st.lock().unwrap();
        let st = &mut *st;
        let t = Self::time(st, pts_us);
        // A keyframe starts with the tables, so a connection that begins there has everything at once.
        Self::timing(st, t, idr);
        st.mux.video(au, (t + LEAD_US) * 9 / 100, &mut st.out);
        self.counters.frames.fetch_add(1, Ordering::Relaxed);
        if idr {
            self.counters.idr.fetch_add(1, Ordering::Relaxed);
        }
        self.send(st, idr);
    }

    /// One AAC-LC frame with its ADTS header, its first sample captured at `pts_us`.
    pub fn adts(&self, frame: &[u8], pts_us: u64) {
        if self.aac.is_none() {
            return;
        }
        let mut st = self.st.lock().unwrap();
        let st = &mut *st;
        let t = Self::time(st, pts_us);
        Self::timing(st, t, false);
        st.mux.aac(frame, (t + LEAD_US) * 9 / 100, &mut st.out);
        self.counters.audio.fetch_add(1, Ordering::Relaxed);
        self.send(st, false);
    }

    /// What was muxed, to every connection that has had a keyframe (`key`: this is one). One that is too far behind
    /// waits for the next keyframe; one that is gone is dropped.
    fn send(&self, st: &mut State, key: bool) {
        let bytes = Arc::new(std::mem::take(&mut st.out));
        st.out = Vec::with_capacity(bytes.len().max(4096));
        let mut behind = false;
        st.clients.retain_mut(|c| {
            // One still waiting for its keyframe (one that is gone is dropped at that keyframe).
            if !c.joined && !key {
                return true;
            }
            match c.tx.try_send(bytes.clone()) {
                Ok(()) => {
                    c.joined = true;
                    self.counters
                        .bytes
                        .fetch_add(bytes.len() as u64, Ordering::Relaxed);
                    true
                }
                Err(mpsc::error::TrySendError::Full(_)) => {
                    c.joined = false;
                    behind = true;
                    true
                }
                Err(mpsc::error::TrySendError::Closed(_)) => false,
            }
        });
        if behind {
            self.counters.behind.fetch_add(1, Ordering::Relaxed);
            (self.keyframe)();
        }
    }
}

impl crate::mirror::MediaSink for Live {
    fn video(&self, data: &[u8], idr: bool, pts_us: u64) {
        self.picture(data, idr, pts_us);
    }

    /// 16-bit little-endian interleaved stereo at 48 kHz, made AAC here.
    fn audio(&self, pcm: &[u8], pts_us: u64) {
        let Some(enc) = &self.aac else { return };
        let frames = enc.lock().unwrap().push(pcm, pts_us, Instant::now());
        for (f, pts, _) in frames {
            self.adts(&f, pts);
        }
    }
}

/// The answer's head: no length (the stream ends with the connection), no ranges, nothing cached; DLNA's transfer
/// mode always and its content features when asked (`features`).
pub fn head(features: bool) -> String {
    let mut h = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: {MIME}\r\nCache-Control: no-cache, no-store\r\nPragma: no-cache\r\n\
         Accept-Ranges: none\r\ntransferMode.dlna.org: Streaming\r\n"
    );
    if features {
        h.push_str(&format!("contentFeatures.dlna.org: {DLNA_LIVE}\r\n"));
    }
    h.push_str("Connection: close\r\n\r\n");
    h
}

/// What the TV's end of the session (dlna.rs `run`, a failure's words) means for this stream, in words: it never
/// fetched the link, or it fetched it and gave up.
pub fn failure(fetched: bool) -> &'static str {
    if fetched {
        LIVE_FAILED
    } else {
        LIVE_UNFETCHED
    }
}

/// The session's control channel for a TV playing the screen: the capture's `start` is answered with `ready` at once
/// (the TV fetches the link only once the capture runs), a keyframe is asked every `GOP` and whenever a connection
/// joins (`keyframes`, notified by the stream). Once the TV plays (`tv`) its end (stopped on the TV, another link
/// there) stops the capture, and the capture's end stops the TV. A TV that could not play it leaves its words in
/// `failed` (`failure`), as does one that never fetched the link within `fetch_within`.
pub async fn serve(
    live: Arc<Live>,
    tv: oneshot::Receiver<super::Session>,
    mut cmd: mpsc::Receiver<Cmd>,
    events: broadcast::Sender<Value>,
    keyframes: Arc<Notify>,
    failed: Arc<Mutex<Option<String>>>,
    fetch_within: Duration,
) {
    let mut tv = tv;
    let mut session: Option<super::Session> = None;
    let mut state: Option<tokio::sync::watch::Receiver<Value>> = None;
    let mut second = tokio::time::interval(Duration::from_secs(1));
    let mut gop = tokio::time::interval(GOP);
    let mut played_at: Option<tokio::time::Instant> = None;
    let stopped = |events: &broadcast::Sender<Value>| {
        let _ = events.send(json!({"t": "stop", "by": "receiver", "reason": "screen_closed"}));
    };
    let keyframe = |events: &broadcast::Sender<Value>| {
        let _ = events.send(json!({"t": "keyframe"}));
    };
    loop {
        let unfetched = async {
            match played_at {
                Some(at) if !live.fetched() => tokio::time::sleep_until(at + fetch_within).await,
                _ => std::future::pending().await,
            }
        };
        tokio::select! {
            c = cmd.recv() => match c {
                Some(Cmd::Send(v)) if v["t"] == "start" => {
                    let _ = events.send(json!({"t": "ready", "way": "http"}));
                }
                Some(Cmd::Send(v)) if v["t"] != "stop" => {}
                Some(_) | None => {
                    // A TV that took the link just now, its session not yet taken here, is stopped too.
                    if session.is_none() {
                        tv.close();
                        session = tv.try_recv().ok();
                    }
                    if let Some(s) = &session {
                        let _ = s.ask(super::Ask::Stop).await;
                    }
                    return;
                }
            },
            _ = keyframes.notified() => keyframe(&events),
            _ = gop.tick() => keyframe(&events),
            s = &mut tv, if session.is_none() => match s {
                Ok(s) => {
                    state = Some(s.watch());
                    session = Some(s);
                    played_at = Some(tokio::time::Instant::now());
                }
                Err(_) => {
                    stopped(&events);
                    return;
                }
            },
            Some(changed) = async {
                match state.as_mut() {
                    Some(w) => Some(w.changed().await),
                    None => std::future::pending().await,
                }
            } => {
                let end = state.as_ref().map(|w| w.borrow().clone()).unwrap_or_default();
                if end["state"] == "stopped" && end["reason"] == "error" {
                    *failed.lock().unwrap() = Some(failure(live.fetched()).to_string());
                }
                if changed.is_err() || end["state"] == "stopped" {
                    stopped(&events);
                    return;
                }
            }
            _ = unfetched => {
                *failed.lock().unwrap() = Some(LIVE_UNFETCHED.to_string());
                if let Some(s) = &session {
                    let _ = s.ask(super::Ask::Stop).await;
                }
                stopped(&events);
                return;
            }
            _ = second.tick() => {
                let mut v = live.stats();
                v["t"] = json!("stats");
                let _ = events.send(v);
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::tv::wfd::{
        tests::au,
        ts::{AUDIO_PID, PAT_PID, PCR_PID, PMT_PID, TS, VIDEO_PID},
    };

    /// An ADTS frame of AAC-LC, 48 kHz stereo, with no sound in it.
    const ADTS: [u8; 7] = [0xff, 0xf1, 0x4c, 0x80, 0x00, 0xff, 0xfc];

    /// One TS packet read back: its PID, whether a PES or section starts in it, its payload, and its PCR (27 MHz).
    pub struct Packet<'a> {
        pub pid: u16,
        pub start: bool,
        pub payload: &'a [u8],
        pub pcr: Option<u64>,
    }

    pub fn packets(b: &[u8]) -> Vec<Packet<'_>> {
        assert_eq!(b.len() % TS, 0, "whole packets only");
        b.as_chunks::<TS>()
            .0
            .iter()
            .map(|p| {
                assert_eq!(p[0], 0x47, "sync byte");
                let afc = (p[3] >> 4) & 3;
                let mut at = 4;
                let mut pcr = None;
                if afc & 2 != 0 {
                    let len = p[4] as usize;
                    if len > 0 && p[5] & 0x10 != 0 {
                        let b = &p[6..12];
                        let base = (b[0] as u64) << 25
                            | (b[1] as u64) << 17
                            | (b[2] as u64) << 9
                            | (b[3] as u64) << 1
                            | (b[4] as u64) >> 7;
                        let ext = ((b[4] as u64 & 1) << 8) | b[5] as u64;
                        pcr = Some(base * 300 + ext);
                    }
                    at = 5 + len;
                }
                Packet {
                    pid: ((p[1] as u16 & 0x1f) << 8) | p[2] as u16,
                    start: p[1] & 0x40 != 0,
                    payload: if afc & 1 != 0 { &p[at..] } else { &[] },
                    pcr,
                }
            })
            .collect()
    }

    /// The PES (header and all) that start on `pid`, put back together.
    pub fn pes(b: &[u8], pid: u16) -> Vec<Vec<u8>> {
        let mut out: Vec<Vec<u8>> = Vec::new();
        for p in packets(b).into_iter().filter(|p| p.pid == pid) {
            if p.start {
                out.push(p.payload.to_vec());
            } else if let Some(last) = out.last_mut() {
                last.extend_from_slice(p.payload);
            }
        }
        out
    }

    /// The NAL unit types of an Annex B access unit (the PES's payload after its header).
    pub fn nal_types(pes: &[u8]) -> Vec<u8> {
        let es = &pes[9 + pes[8] as usize..];
        let mut types = Vec::new();
        let mut i = 0;
        while i + 3 < es.len() {
            if es[i] == 0 && es[i + 1] == 0 && es[i + 2] == 1 {
                types.push(es[i + 3] & 0x1f);
                i += 3;
            }
            i += 1;
        }
        types
    }

    /// The PTS of a PES (90 kHz).
    pub fn pts(pes: &[u8]) -> u64 {
        let b = &pes[9..14];
        ((b[0] as u64 >> 1) & 7) << 30
            | (b[1] as u64) << 22
            | (b[2] as u64 >> 1) << 15
            | (b[3] as u64) << 7
            | b[4] as u64 >> 1
    }

    fn drain(rx: &mut mpsc::Receiver<Arc<Vec<u8>>>) -> Vec<u8> {
        let mut all = Vec::new();
        while let Ok(b) = rx.try_recv() {
            all.extend_from_slice(&b);
        }
        all
    }

    /// A stream (with sound where this build encodes AAC, when `audio`), counting the keyframes asked for. The AAC
    /// frames are fed here as they come out of the encoder, tested in cast_stream/aac.rs.
    fn counted(audio: bool) -> (Live, Arc<AtomicU64>) {
        let asked = Arc::new(AtomicU64::new(0));
        let a = asked.clone();
        let live = Live::new(
            audio && aac::available(),
            Box::new(move || {
                a.fetch_add(1, Ordering::Relaxed);
            }),
        )
        .unwrap();
        (live, asked)
    }

    /// A connection that comes mid-stream asks for a keyframe and gets nothing before it: its first packets are
    /// PAT, PMT, the PCR, then the keyframe with its SPS and PPS; sound before that keyframe is not sent to it.
    #[test]
    fn a_connection_starts_at_tables_and_a_keyframe() {
        let (live, asked) = counted(true);
        if live.aac.is_none() {
            eprintln!("no AAC encoder: skipped");
            return;
        }
        live.picture(&au(true, 400), true, 5_000_000);
        live.picture(&au(false, 400), false, 5_033_333);
        let mut rx = live.join().unwrap();
        assert_eq!(asked.load(Ordering::Relaxed), 1, "a keyframe is asked for");
        live.picture(&au(false, 400), false, 5_066_666);
        live.adts(&ADTS, 5_050_000);
        assert!(drain(&mut rx).is_empty(), "nothing before the keyframe");
        live.picture(&au(true, 400), true, 5_100_000);
        live.adts(&ADTS, 5_090_000);
        live.picture(&au(false, 400), false, 5_133_333);
        let got = drain(&mut rx);
        let p = packets(&got);
        assert_eq!(
            p.iter().take(3).map(|p| p.pid).collect::<Vec<_>>(),
            [PAT_PID, PMT_PID, PCR_PID]
        );
        assert_eq!(got[..3], [0x47, 0x40, 0x00], "PAT first");
        assert!(p[2].pcr.is_some());
        let video = pes(&got, VIDEO_PID);
        assert_eq!(video.len(), 2);
        let first = nal_types(&video[0]);
        assert!(
            first.contains(&7) && first.contains(&8) && first.contains(&5),
            "{first:?}"
        );
        assert_eq!(pes(&got, AUDIO_PID).len(), 1);
        // The PMT names H.264 and AAC in ADTS.
        let pmt = p[1].payload;
        assert!(
            pmt.windows(3).any(|w| w == [0x1b, 0xf0, 0x11]),
            "{pmt:02x?}"
        );
        assert!(
            pmt.windows(3).any(|w| w == [0x0f, 0xf1, 0x00]),
            "{pmt:02x?}"
        );
    }

    /// The clock: PTS step with the capture times and stay `LEAD_US` ahead of the PCR, which never goes back even
    /// when the sound comes later than the picture of its moment.
    #[test]
    fn pts_follow_the_capture_and_the_pcr_never_goes_back() {
        let (live, _) = counted(true);
        if live.aac.is_none() {
            eprintln!("no AAC encoder: skipped");
            return;
        }
        let mut rx = live.join().unwrap();
        let mut pcrs = Vec::new();
        let mut all = Vec::new();
        for n in 0..30u64 {
            let at = 7_000_000 + n * 33_333;
            live.picture(&au(n == 0, 400), n == 0, at);
            // AAC comes out ~45 ms after the picture of its moment.
            if n >= 2 {
                live.adts(&ADTS, at - 45_000);
            }
            let b = drain(&mut rx);
            pcrs.extend(packets(&b).iter().filter_map(|p| p.pcr));
            all.extend(b);
        }
        assert!(pcrs.windows(2).all(|w| w[1] >= w[0]), "{pcrs:?}");
        let video = pes(&all, VIDEO_PID);
        assert_eq!(video.len(), 30);
        let first = pts(&video[0]);
        assert_eq!(first, (START_US + LEAD_US) * 9 / 100);
        assert!(
            (8_999..=9_000).contains(&(pts(&video[3]) - first)),
            "100 ms later"
        );
        // Every PES's PTS is ahead of the PCR sent before it, the sound's too.
        let mut pcr = 0;
        for p in packets(&all) {
            if let Some(c) = p.pcr {
                pcr = c;
            }
            if p.start && (p.pid == VIDEO_PID || p.pid == AUDIO_PID) {
                assert!(pts(p.payload) * 300 > pcr, "{} {pcr}", pts(p.payload));
            }
        }
        assert_eq!(pes(&all, AUDIO_PID).len(), 28);
    }

    /// A connection that stops reading falls behind: it is dropped back to wait for a keyframe (asked for) and
    /// starts there again, with fresh tables; one that is gone is dropped, and an ended stream takes no one.
    #[test]
    fn a_connection_that_falls_behind_starts_again_at_a_keyframe() {
        let (live, asked) = counted(false);
        let mut rx = live.join().unwrap();
        for n in 0..(QUEUE as u64 + 10) {
            live.picture(&au(n == 0, 400), n == 0, n * 33_333);
        }
        assert!(asked.load(Ordering::Relaxed) >= 2);
        assert!(live.counters.behind.load(Ordering::Relaxed) >= 1);
        let _ = drain(&mut rx);
        live.picture(&au(false, 400), false, 20_000_000);
        assert!(drain(&mut rx).is_empty(), "nothing until the keyframe");
        live.picture(&au(true, 400), true, 20_033_333);
        let got = drain(&mut rx);
        assert_eq!(packets(&got)[0].pid, PAT_PID);
        assert!(nal_types(&pes(&got, VIDEO_PID)[0]).contains(&5));
        drop(rx);
        live.picture(&au(false, 400), false, 20_066_666);
        assert_eq!(live.clients(), 0);
        let mut rx = live.join().unwrap();
        live.end();
        assert!(rx.try_recv().is_err() && live.join().is_none());
        assert!(live.fetched());
    }

    /// The head of a live DLNA stream: 200, video/mp2t, no length and no ranges, the content features (no seeking)
    /// only when asked; and a failure is told as what the TV did.
    #[test]
    fn the_head_says_a_live_stream_and_the_failures_say_what_the_tv_did() {
        let h = head(true);
        assert!(h.starts_with("HTTP/1.1 200 OK\r\n"), "{h}");
        assert!(h.contains("Content-Type: video/mp2t\r\n"));
        assert!(!h.to_ascii_lowercase().contains("content-length"));
        assert!(h.contains("Accept-Ranges: none\r\n"));
        assert!(h.contains(&format!("contentFeatures.dlna.org: {DLNA_LIVE}\r\n")));
        assert!(h.contains("transferMode.dlna.org: Streaming\r\n"));
        assert!(DLNA_LIVE.starts_with("DLNA.ORG_OP=00;"));
        assert!(!head(false).contains("contentFeatures"));
        assert_eq!(failure(false), LIVE_UNFETCHED);
        assert_eq!(failure(true), LIVE_FAILED);
    }
}
