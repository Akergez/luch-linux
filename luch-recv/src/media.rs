//! Where a session's picture and sound go: the receiver's network side (control.rs, session.rs) hands each access
//! unit and each sound packet to a `Media`, which decodes and shows them. luch-recv's own is GStreamer's
//! (`player::Gst`, the `gst` feature); a program that shows the picture its own way (an OBS source) brings its own.
//!
//! What every media has in common lives here, free of GStreamer: the welcome's account of the decoders, the sound
//! formats, and `Paced`, the sound's playout (playout.rs) pulled 5 ms at a time by the wall clock for a sink that
//! takes samples with a timestamp rather than at a sound card's pace.

use crate::playout::{self, Playout};
use luch_proto::msg::{Bench, VideoDecoder};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

pub use luch_proto::session::{AV1, AVC, HEVC};

/// The sound formats (PROTOCOL.md 4): Opus, or raw 16-bit little-endian PCM, interleaved, in frames of 5 ms.
pub const OPUS: &str = "audio/opus";
pub const PCM: &str = "audio/pcm";

/// Counts what reached the sink, and how long it took from the push.
#[derive(Default)]
pub struct Shown {
    pub frames: AtomicU32,
    /// Push to the sink, summed over `timed`, in µs.
    pub latency_us: AtomicU64,
    /// The frames that reached the sink with their timestamp: those `latency_us` knows about.
    pub timed: AtomicU32,
    pub decoder: Mutex<String>,
}

/// A decoder this computer has for a codec, and what it can do (PROTOCOL.md 5, `hw.video`).
#[derive(Debug, Clone, PartialEq)]
pub struct Decoder {
    pub mime: &'static str,
    /// The decoder's name: a GStreamer element (`vaav1dec`, `nvh265dec`, `dav1ddec`...) or an FFmpeg decoder.
    pub name: String,
    /// It runs on the GPU or a media engine, not on the processor.
    pub hardware: bool,
    /// The largest frame it takes, when known.
    pub max: Option<(u32, u32)>,
    /// It takes 10-bit streams.
    pub ten_bit: bool,
}

/// What a receiver says of itself beyond its decoders (the welcome, PROTOCOL.md 3 and 5).
#[derive(Debug, Clone, PartialEq)]
pub struct About {
    /// The welcome's and the TXT record's `model`.
    pub model: String,
    /// The welcome's `max`: the largest picture asked for.
    pub max: (u32, u32),
    /// The picture's window can control the sender (PROTOCOL.md 4i): keys, mouse and touch.
    pub input: bool,
}

impl Default for About {
    fn default() -> Self {
        About {
            model: "Linux".into(),
            max: (3840, 2160),
            input: true,
        }
    }
}

/// A session's picture: access units in as they are put together, shown at once.
pub trait VideoOut: Send {
    /// One access unit (Annex B for H.264 and HEVC, a temporal unit for AV1) with the sender's pts (µs, wrapping).
    fn push(&self, au: &[u8], pts_us: u32);
    /// The first failure: its message, and whether it was the person closing the picture (no failure then).
    fn error(&self) -> Option<(String, bool)>;
    fn shown(&self) -> &Shown;
    /// The decoder cannot go on without a key frame (it was opened again mid-stream): the sender is asked for one
    /// until it comes.
    fn wants_keyframe(&self) -> bool {
        false
    }
    /// Where the picture's keys, mouse and touch go, for a media that has a window to take them in.
    fn navigation(&self, _tx: std::sync::mpsc::Sender<crate::input::Nav>) {}
}

/// A session's sound: packets in as they arrive, with their sequence and pts.
pub trait AudioOut: Send {
    /// The codec-config packet (OpusHead). The format is the one `start` said; it only confirms it.
    fn config(&self, _head: &[u8]) {}
    fn push(&self, seq: u32, pts: u32, packet: &[u8]);
    /// A copy of an earlier frame from a packet's trailer, `back_us` behind that packet's own (PROTOCOL.md 4).
    fn push_copy(&self, seq: u32, pts: u32, packet: &[u8], back_us: i32);
    /// The playout's numbers for the stats (PROTOCOL.md 4, `audio`).
    fn stats(&self) -> playout::Stats;
    fn error(&self) -> Option<(String, bool)>;
    fn shown(&self) -> &Shown;
}

/// The picture and the sound of every session of one receiver.
pub trait Media: Send + Sync {
    /// The video decoders, for the welcome: every codec it takes, the best decoder each.
    fn decoders(&self) -> Vec<Decoder>;
    /// `hw.audio`: the sound formats played, best first.
    fn sound(&self) -> Vec<&'static str>;
    fn about(&self) -> About {
        About::default()
    }
    /// Optional target display mode `(width, height, refresh_hz)` reported in `hw.display`.
    fn display(&self) -> Option<(u32, u32, Option<u32>)> {
        None
    }
    /// The picture of a `start` (`msg`) from `sender` (its name), in `codec`.
    fn video(
        &self,
        codec: &str,
        msg: &serde_json::Value,
        sender: &str,
    ) -> Result<Box<dyn VideoOut>, String>;
    /// The sound: `codec` OPUS or PCM (the session refuses any other first), `channels` 1 or 2, packets of
    /// `frame_ms` (2.5 to 60; packets of another length are played at their own).
    fn audio(
        &self,
        codec: &str,
        rate: u32,
        channels: u32,
        frame_ms: f64,
        sender: &str,
    ) -> Result<Box<dyn AudioOut>, String>;
}

/// The largest size of `w`x`h`'s proportions within the box, never larger than it is, even (4:2:0 chroma).
pub fn fit(w: u32, h: u32, max: (u32, u32)) -> (u32, u32) {
    if w == 0 || h == 0 || (w <= max.0 && h <= max.1) {
        return (w, h);
    }
    let scale = (max.0 as f64 / w as f64).min(max.1 as f64 / h as f64);
    let even = |v: f64| ((v.round() as u32) & !1).max(2);
    (even(w as f64 * scale), even(h as f64 * scale))
}

/// Rate and channels of a 19-byte OpusHead (RFC 7845): the codec-config packet.
pub fn opus_head(b: &[u8]) -> Option<(u32, u32)> {
    if b.len() < 19 || &b[..8] != b"OpusHead" {
        return None;
    }
    let channels = b[9] as u32;
    let rate = u32::from_le_bytes([b[12], b[13], b[14], b[15]]);
    (channels > 0 && channels <= 2).then_some((if rate == 0 { 48_000 } else { rate }, channels))
}

/// `hw.video` and `bench` of the welcome. Only hardware decoders go into `hw.video`, as on Android: a sender picks HEVC
/// or AV1 by itself only where the GPU decodes it. There is no decoder benchmark, but a desktop GPU decodes all three
/// in a millisecond or two, so `prefer` is the best codec it decodes in hardware (AV1, HEVC, then H.264).
pub fn announce(dec: &[Decoder]) -> (BTreeMap<String, VideoDecoder>, Bench) {
    let video: BTreeMap<String, VideoDecoder> = dec
        .iter()
        .filter(|d| d.hardware)
        .map(|d| {
            let c = VideoDecoder {
                decoder: Some(d.name.clone()),
                hardware: Some(true),
                low_latency: Some(true),
                ten_bit: Some(d.ten_bit),
                max: d.max.map(|(w, h)| format!("{w}x{h}")),
                ..Default::default()
            };
            (d.mime.to_string(), c)
        })
        .collect();
    let prefer = luch_proto::session::CODECS
        .into_iter()
        .find(|m| video.contains_key(*m))
        .unwrap_or(AVC);
    let bench = Bench {
        prefer: Some(prefer.to_string()),
        ..Default::default()
    };
    (video, bench)
}

/// Whether Opus can be played here: libopus, opened at run time (opus.rs).
pub fn plays_opus() -> bool {
    crate::opus::available()
}

/// The welcome's `hw.audio`: the sound formats played here, best first. PCM needs no decoder, so it is always there;
/// Opus first (a fraction of the bits) unless PCM is preferred.
pub fn sound_formats(opus: bool, prefer_pcm: bool) -> Vec<&'static str> {
    match (opus, prefer_pcm) {
        (false, _) => vec![PCM],
        (true, false) => vec![OPUS, PCM],
        (true, true) => vec![PCM, OPUS],
    }
}

/// The playout's decoder for `codec` at 48 kHz.
pub fn decoder_for(
    codec: &str,
    rate: u32,
    channels: usize,
) -> Result<Box<dyn playout::Decode>, String> {
    if codec == PCM {
        if rate != playout::RATE {
            return Err(format!("PCM at {rate} Hz is not played, only at 48000"));
        }
        Ok(Box::new(playout::Pcm))
    } else {
        // Opus decodes to 48 kHz whatever it was made from.
        Ok(Box::new(playout::Opus::new(crate::opus::Decoder::new(
            playout::RATE,
            channels,
        )?)))
    }
}

/// Where `Paced` puts each 5 ms of sound: 16-bit interleaved samples at 48 kHz, its channels, and the moment it is
/// due (the wall clock's, a monotonic one).
pub type SoundSink = Box<dyn FnMut(&[i16], usize, Instant) + Send>;

/// The sound for a sink that takes samples with a timestamp (OBS's mixer) rather than at a sound card's pace: the
/// playout (jitter buffer, concealment, copies, the regulator) pulled 5 ms at a time by the wall clock on a thread of
/// its own, which plays the sound card the playout was made for.
pub struct Paced {
    playout: Arc<Mutex<Playout>>,
    clock: Instant,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    shown: Arc<Shown>,
}

impl Paced {
    /// `wait_ms`: the most the sound waits for a slow network (30 is luch-recv's default).
    pub fn new(
        codec: &str,
        rate: u32,
        channels: u32,
        frame_ms: f64,
        wait_ms: u32,
        mut sink: SoundSink,
    ) -> Result<Paced, String> {
        let ch = channels.clamp(1, 2) as usize;
        let dec = decoder_for(codec, rate, ch)?;
        let playout = Arc::new(Mutex::new(
            Playout::new(ch, dec)
                .with_frame_ms(frame_ms)
                .with_max_wait(wait_ms as f64),
        ));
        let shown = Arc::new(Shown::default());
        *shown.decoder.lock().unwrap() = if codec == PCM { "pcm" } else { "libopus" }.into();
        let clock = Instant::now();
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (playout, stop, shown) = (playout.clone(), stop.clone(), shown.clone());
            std::thread::Builder::new()
                .name("luch-recv-paced".into())
                .spawn(move || {
                    let period = Duration::from_micros(5_000);
                    let mut frame = vec![0i16; playout::FRAME * ch];
                    let mut next = Instant::now();
                    while !stop.load(Ordering::Relaxed) {
                        let now = Instant::now();
                        if next > now {
                            std::thread::sleep(next - now);
                        } else if now - next > Duration::from_millis(100) {
                            // The machine stalled: start the schedule again rather than catch up in a burst.
                            next = now;
                        }
                        let at = next;
                        let us = at.saturating_duration_since(clock).as_micros() as i64;
                        playout.lock().unwrap().pull(&mut frame, us, 0);
                        sink(&frame, ch, at);
                        shown.frames.fetch_add(1, Ordering::Relaxed);
                        next += period;
                    }
                })
                .map_err(|e| e.to_string())?
        };
        Ok(Paced {
            playout,
            clock,
            stop,
            thread: Some(thread),
            shown,
        })
    }

    fn now(&self) -> i64 {
        self.clock.elapsed().as_micros() as i64
    }
}

impl AudioOut for Paced {
    fn push(&self, seq: u32, pts: u32, packet: &[u8]) {
        let now = self.now();
        self.playout
            .lock()
            .unwrap()
            .push(seq, pts, packet.to_vec(), now);
    }

    fn push_copy(&self, seq: u32, pts: u32, packet: &[u8], back_us: i32) {
        let now = self.now();
        self.playout
            .lock()
            .unwrap()
            .push_copy(seq, pts, packet.to_vec(), back_us as i64, now);
    }

    fn stats(&self) -> playout::Stats {
        self.playout.lock().unwrap().stats.clone()
    }

    fn error(&self) -> Option<(String, bool)> {
        None
    }

    fn shown(&self) -> &Shown {
        &self.shown
    }
}

impl Drop for Paced {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The sender's pts (µs, wrapping at 2³²) on this computer's clock, keeping the sender's own spacing: each frame is
/// due at its pts plus the least delay any frame has had from its pts to its arrival. So a frame is never due after
/// it arrived (one that came sooner than any before lowers that delay, and is due as it arrives), a late one keeps
/// its place, and the times only go forward while the pts do. A frame more than `SLIP` later than its place (a long
/// stall, a sender whose clock runs slower than this one's) starts the mapping again from its arrival.
pub struct PtsClock {
    /// The least arrival − pts seen (µs on this clock), as an instant and the pts it went with.
    base: Option<(i64, Instant)>,
    last_pts: u32,
    unwrapped: i64,
}

impl Default for PtsClock {
    fn default() -> Self {
        Self::new()
    }
}

impl PtsClock {
    pub const SLIP: Duration = Duration::from_millis(250);

    pub fn new() -> PtsClock {
        PtsClock {
            base: None,
            last_pts: 0,
            unwrapped: 0,
        }
    }

    /// When the frame with `pts` is due, given that it arrived `now`.
    pub fn at(&mut self, pts: u32, now: Instant) -> Instant {
        if self.base.is_some() {
            self.unwrapped += pts.wrapping_sub(self.last_pts) as i32 as i64;
        } else {
            self.unwrapped = 0;
        }
        self.last_pts = pts;
        let (p0, t0) = *self.base.get_or_insert((self.unwrapped, now));
        let d = self.unwrapped - p0;
        let at = if d >= 0 {
            t0.checked_add(Duration::from_micros(d as u64))
        } else {
            t0.checked_sub(Duration::from_micros((-d) as u64))
        };
        match at {
            // In its place: on time, or late by less than SLIP.
            Some(at) if at <= now && now - at <= Self::SLIP => at,
            // Sooner than any frame before (a lower delay), or much later than its place: from its arrival on.
            _ => {
                self.base = Some((self.unwrapped, now));
                now
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_window_keeps_the_streams_proportions_within_its_box() {
        let b = (1280, 800);
        assert_eq!(fit(1920, 1080, b), (1280, 720));
        assert_eq!(fit(1080, 2400, b), (360, 800), "a phone held upright");
        assert_eq!(fit(1280, 720, b), (1280, 720), "never larger");
        assert_eq!(fit(640, 480, b), (640, 480));
        let (w, h) = fit(2560, 1080, b);
        assert!(w % 2 == 0 && h % 2 == 0);
    }

    #[test]
    fn the_senders_pts_keeps_its_spacing_on_this_clock() {
        let mut c = PtsClock::new();
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let pts0 = u32::MAX - 10_000; // wraps within the test
        assert_eq!(c.at(pts0, t0 + ms(5)), t0 + ms(5));
        // 16.7 ms later by the sender, arriving 3 ms late: due at its own spacing.
        let at = c.at(
            pts0.wrapping_add(16_667),
            t0 + ms(5) + Duration::from_micros(19_667),
        );
        assert_eq!(at, t0 + ms(5) + Duration::from_micros(16_667));
        // One that came sooner than the first did: the delay is lower from now on, due as it arrives.
        let at = c.at(
            pts0.wrapping_add(33_333),
            t0 + Duration::from_micros(34_333),
        );
        assert_eq!(at, t0 + Duration::from_micros(34_333));
        let at = c.at(pts0.wrapping_add(50_000), t0 + ms(53));
        assert_eq!(at, t0 + Duration::from_micros(51_000));
        // The sender's clock jumped by a minute: mapped again from the arrival.
        let now = t0 + ms(60);
        assert_eq!(c.at(pts0.wrapping_add(60_000_000), now), now);
        let at = c.at(pts0.wrapping_add(60_010_000), now + ms(12));
        assert_eq!(at, now + ms(10));
    }

    /// A stall, then the sender catching up and going on at its pace: the times only go forward, and a stall
    /// longer than SLIP does not leave the picture behind.
    #[test]
    fn a_stall_and_the_catch_up_keep_the_times_in_order() {
        let mut c = PtsClock::new();
        let t0 = Instant::now();
        let frame = 33_333u32;
        let mut last = None;
        let mut arrivals: Vec<(u32, Duration)> = (0..10)
            .map(|i| (i * frame, Duration::from_micros((i * frame) as u64)))
            .collect();
        // Frames 10 to 19 held 400 ms and coming at once, then on time again.
        arrivals.extend((10..20).map(|i| (i * frame, Duration::from_millis(733))));
        arrivals.extend((20..40).map(|i| {
            let own = Duration::from_micros((i * frame) as u64);
            (i * frame, own.max(Duration::from_millis(733)))
        }));
        for (pts, arrived) in arrivals {
            let now = t0 + arrived;
            let at = c.at(pts, now);
            assert!(at <= now, "never due after it came");
            if let Some(l) = last {
                assert!(at >= l, "in order");
            }
            last = Some(at);
        }
        let at = c.at(40 * frame, t0 + Duration::from_micros((40 * frame) as u64));
        assert_eq!(
            at,
            t0 + Duration::from_micros((40 * frame) as u64),
            "on time again"
        );
    }

    /// The paced sound plays 5 ms each 5 ms of the wall clock, stamped with when it is due, and plays what was sent:
    /// PCM in, the same samples out once the playout has started.
    #[test]
    fn paced_sound_comes_out_every_5_ms_with_its_time() {
        type Got = Arc<Mutex<Vec<(Vec<i16>, Instant)>>>;
        let got: Got = Arc::default();
        let g = got.clone();
        let p = Paced::new(
            PCM,
            48_000,
            2,
            5.0,
            30,
            Box::new(move |s, ch, at| {
                assert_eq!(ch, 2);
                g.lock().unwrap().push((s.to_vec(), at));
            }),
        )
        .unwrap();
        let stalls = crate::testing::Stalls::watch();
        let start = Instant::now();
        let mut seq = 0u32;
        // A tone of steady level, 5 ms a packet, sent on time for 800 ms.
        while start.elapsed() < Duration::from_millis(800) {
            let due = start + Duration::from_millis(5 * seq as u64);
            if let Some(w) = due.checked_duration_since(Instant::now()) {
                std::thread::sleep(w);
            }
            let pcm: Vec<u8> = (0..240 * 2).flat_map(|_| 8000i16.to_le_bytes()).collect();
            p.push(seq, seq.wrapping_mul(5_000), &pcm);
            seq += 1;
        }
        drop(p);
        let got = got.lock().unwrap();
        for w in got.windows(2) {
            assert!(
                w[1].1 - w[0].1 >= Duration::from_millis(5),
                "stamped 5 ms apart, or more after a stall"
            );
        }
        if !stalls.kept() {
            return;
        }
        assert!(
            got.len() >= 140,
            "about 160 frames of 5 ms, got {}",
            got.len()
        );
        let loud = got
            .iter()
            .filter(|(s, _)| s.iter().all(|&v| v == 8000))
            .count();
        assert!(loud > 50, "the sent level comes out whole ({loud} frames)");
    }
}
