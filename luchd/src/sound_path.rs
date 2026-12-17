//! The sound path end to end, proven free of crackle (docs/audio.md). luchd sends its test tone (997 Hz) to a real
//! luch-recv on 127.0.0.1; what is played is checked by luch-latency's `tone`, which finds every discontinuity. The
//! numbers are printed (`--nocapture`).
//!
//! Two ways:
//! - **Live**: through a UDP shim, the receiver playing into a model sound card that writes what it plays to a WAV,
//!   all by the wall clock. The whole chain (session, player, sink) on a good network. A test machine too busy to
//!   keep time (the card woke late, or the receiver's output thread did not feed it) spoils the take without any
//!   fault of the sound path: then the take is not judged for crackle, only for the tone being there.
//! - **Recorded**: luchd's packets as it sent them (its encoder, its packets, its timestamps), the tone made a 5 ms
//!   buffer at a time as each packet comes in (`mirror::Gate`), so a busy machine changes nothing in them; then the bad network,
//!   the receiver's playout and the card on a simulated clock: the sender's clock drifting, the network losing,
//!   delaying and reordering by a seeded generator, the card taking 5 ms every 5 ms. The same every run, whatever
//!   else the machine does; the tests assert no discontinuity at all.

use crate::{hello, mirror, open_channel, read_msg, send};
use serde_json::{json, Value};
use std::{
    collections::BinaryHeap,
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::{broadcast, mpsc};

/// The network between the two: what netem's `loss 1% delay 5ms 10ms distribution pareto reorder 2%` does.
#[derive(Clone, Copy)]
pub struct Bad {
    pub loss: f64,
    pub delay_ms: f64,
    pub jitter_ms: f64,
    /// Sent at once, ahead of the packets still held back.
    pub reorder: f64,
}

#[derive(Default)]
pub struct ShimCount {
    pub passed: AtomicU32,
    pub lost: AtomicU32,
    pub reordered: AtomicU32,
}

/// A small, seeded generator: the same bad network every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }

    /// Pareto (α 3), shifted and scaled to mean 0 and deviation 1: a long tail of late packets, like netem's table.
    fn pareto(&mut self) -> f64 {
        let x = 1.0 / (1.0 - self.next()).powf(1.0 / 3.0);
        (x - 1.5) / 0.866
    }
}

/// Forwards UDP from its own port to `to` through the bad network, until `stop`.
pub fn shim(bad: Bad, to: SocketAddr, stop: Arc<AtomicBool>) -> (u16, Arc<ShimCount>) {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    let count = Arc::new(ShimCount::default());
    let c = count.clone();
    std::thread::spawn(move || {
        let mut rng = Rng(0x5eed_1e55);
        // Held packets by when they go: a min-heap on (due, order).
        let mut held: BinaryHeap<std::cmp::Reverse<(Instant, u64, Vec<u8>)>> = BinaryHeap::new();
        let mut n = 0u64;
        let mut buf = [0u8; 2048];
        while !stop.load(Ordering::Relaxed) {
            let wait = held
                .peek()
                .map(|h| h.0 .0.saturating_duration_since(Instant::now()))
                .unwrap_or(Duration::from_millis(50))
                .max(Duration::from_micros(100));
            sock.set_read_timeout(Some(wait)).unwrap();
            if let Ok(len) = sock.recv(&mut buf) {
                n += 1;
                if rng.next() < bad.loss {
                    c.lost.fetch_add(1, Ordering::Relaxed);
                } else {
                    let delay = if rng.next() < bad.reorder {
                        c.reordered.fetch_add(1, Ordering::Relaxed);
                        0.0
                    } else {
                        (bad.delay_ms + bad.jitter_ms * rng.pareto()).max(0.0)
                    };
                    let due = Instant::now() + Duration::from_secs_f64(delay / 1000.0);
                    held.push(std::cmp::Reverse((due, n, buf[..len].to_vec())));
                }
            }
            while held.peek().is_some_and(|h| h.0 .0 <= Instant::now()) {
                let p = held.pop().unwrap().0 .2;
                let _ = sock.send_to(&p, to);
                c.passed.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    (port, count)
}

/// One run's numbers.
pub struct Run {
    pub report: luch_latency::tone::Report,
    /// The receiver's last stats.
    pub receiver: Value,
    pub shim: (u32, u32, u32),
    /// The model card's own numbers (luch-recv dac.rs): underruns, late wakes, push to play.
    pub card: Value,
    /// The packets luchd sent (recorded runs).
    pub sent: Vec<Sent>,
}

/// A sound packet as luchd sent it.
pub struct Sent {
    pub seq: u32,
    pub pts: u32,
    pub flags: u8,
    pub data: Vec<u8>,
    /// What follows the frame: copies of earlier ones (PROTOCOL.md 4, audio), or nothing.
    pub copies: Vec<u8>,
}

/// Where luchd's packets go.
#[derive(Clone, Copy)]
pub enum Way {
    /// To the receiver through the shim.
    Live(Bad),
    /// Kept, the receiver getting none.
    Record,
}

type Kept = Arc<Mutex<Vec<Sent>>>;

/// Buffers of the paced tone let through ahead of the packets come back: enough for the encoder's own delay, few
/// enough that a socket never has more than a handful waiting.
const AHEAD: u64 = 8;

/// Keeps every sound packet sent to its port, until `stop`; each one lets the paced tone (`gate`) make the next 5 ms,
/// up to `frames` of them.
fn collector(stop: Arc<AtomicBool>, gate: &'static mirror::Gate, frames: u64) -> (u16, Kept) {
    let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = sock.local_addr().unwrap().port();
    sock.set_read_timeout(Some(Duration::from_millis(200)))
        .unwrap();
    let kept: Arc<Mutex<Vec<Sent>>> = Arc::default();
    let k = kept.clone();
    std::thread::spawn(move || {
        let mut buf = [0u8; 2048];
        let mut let_go = AHEAD;
        gate.allow(AHEAD);
        while !stop.load(Ordering::Relaxed) {
            let Ok(n) = sock.recv(&mut buf) else {
                // Nothing for a while: the first buffers went before the session knew where to send (lost), or the
                // machine is slow. One more keeps the tone going; what is sent stays the same.
                if let_go < frames {
                    let_go += 1;
                    gate.allow(1);
                }
                continue;
            };
            if let Some((h, d)) = luch_proto::wire::Header::parse(&buf[..n]) {
                if h.kind == luch_proto::wire::KIND_AUDIO && h.data_shards == 1 {
                    let len = d.len().min(h.len as usize);
                    k.lock().unwrap().push(Sent {
                        seq: h.seq,
                        pts: h.pts_us,
                        flags: h.flags,
                        data: d[..len].to_vec(),
                        copies: d[len..].to_vec(),
                    });
                    if h.flags & luch_proto::wire::F_CONFIG == 0 && let_go < frames {
                        let_go += 1;
                        gate.allow(1);
                    }
                }
            }
        }
    });
    (port, kept)
}

/// luchd's test tone to luch-recv for `secs`, the sender's clock `drift_ppm` off, through `way`.
pub async fn run(codec: &'static str, secs: u64, drift_ppm: f64, way: Way) -> Run {
    // One at a time: runs side by side share the CPU, and a stall of the test machine is not the sound path's.
    static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one = ONE.lock().await;
    let dir = std::env::temp_dir().join(format!("luch-sound-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let wav = dir.join("played.wav");
    let tv = luch_recv::start(
        luch_recv::Options {
            dir: dir.clone(),
            name: "Living room TV".into(),
            allow_plain: true,
            announce: false,
            listen: [127, 0, 0, 1].into(),
            plain_port: 0,
            tls_port: 0,
            media: std::sync::Arc::new(luch_recv::player::Gst::new(luch_recv::player::Config {
                video_sink: "fakesink".into(),
                // The model sound card (luch-recv's dac.rs): a 20 ms ring, played by the wall clock.
                audio_sink: "appsink caps=audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2 \
                             max-buffers=4 drop=false"
                    .into(),
                display: None,
                output: None,
                window: None,
                audio_buffer_ms: 20,
                audio_wait_ms: 30,
                prefer_pcm: codec == crate::limits::PCM,
                tap: Some(wav.clone()),
            })),
        },
        Arc::new(NoOne),
    )
    .await
    .unwrap();

    // The control channel, bridged to the session as luchd's own connection task does; `ready` is pointed at the shim.
    let addr: SocketAddr = ([127, 0, 0, 1], tv.plain_port).into();
    let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let o = open_channel(
        stream,
        &hello("sender-id", "Linux Laptop", None, false),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(o.first["t"], "welcome", "{}", o.first);
    let (mut rd, mut wr) = (o.rd, o.wr);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<mirror::Cmd>(64);
    let (ev_tx, ev_rx) = broadcast::channel::<Value>(256);
    let stop = Arc::new(AtomicBool::new(false));
    let shim_count: Arc<Mutex<Option<Arc<ShimCount>>>> = Arc::default();
    let kept: Arc<Mutex<Option<Kept>>> = Arc::default();
    // A recorded run's tone is paced by what comes in: `secs` of it, whatever the wall clock does.
    let gate: Option<&'static mirror::Gate> = match way {
        Way::Record => Some(Box::leak(Box::default())),
        Way::Live(_) => None,
    };
    let frames = secs * 1000 / mirror::AUDIO_FRAME_MS as u64;
    tokio::spawn(async move {
        while let Some(c) = cmd_rx.recv().await {
            match c {
                mirror::Cmd::Send(v) => {
                    let _ = send(&mut wr, &v).await;
                }
                mirror::Cmd::Bye => break,
            }
        }
    });
    {
        let (stop, shim_count, kept) = (stop.clone(), shim_count.clone(), kept.clone());
        tokio::spawn(async move {
            while let Ok(Some(mut v)) = read_msg(&mut rd).await {
                if v["t"] == "ready" {
                    if let Some(p) = v["audio_port"].as_u64() {
                        let port = match way {
                            Way::Live(bad) => {
                                let (port, count) =
                                    shim(bad, ([127, 0, 0, 1], p as u16).into(), stop.clone());
                                *shim_count.lock().unwrap() = Some(count);
                                port
                            }
                            Way::Record => {
                                let (port, k) = collector(stop.clone(), gate.unwrap(), frames);
                                *kept.lock().unwrap() = Some(k);
                                port
                            }
                        };
                        v["audio_port"] = json!(port);
                    }
                }
                let _ = ev_tx.send(v);
            }
        });
    }
    let (left, _left_rx) = mpsc::unbounded_channel();
    let target = mirror::Target {
        name: "Living room TV".into(),
        welcome: Value::Null,
        address: [127, 0, 0, 1].into(),
        local: None,
        ifname: "lo".into(),
        source: ashpd::desktop::screencast::SourceType::MONITOR,
        size: Default::default(),
        kms: false,
        codec: "video/avc",
        shows: Vec::new(),
        sizes: None,
        niri_virtual: false,
        mirror169: false,
        ws: None,
        cast: None,
        sink: None,
        kbps: 0,
        audio: Some(json!({"codec": codec, "rate": 48000, "channels": 2, "frame_ms": 5})),
        sound: codec,
        red: crate::limits::agree_red(codec, &[crate::limits::reads_red(&o.first)]),
        audio_only: true,
        virtual_scale: 1.0,
        input: None,
        id: "tv".into(),
        group: None,
        left,
        tone: Some(mirror::Tone {
            freq: 997.0,
            drift_ppm,
            gate,
        }),
        pick: None,
    };
    let stats = mirror::Stats::default();
    let (ctl_tx, ctl_rx) = mpsc::channel(4);
    let session = tokio::spawn(mirror::run(target, cmd_tx, ev_rx, ctl_rx, stats.clone()));
    let mut receiver = Value::Null;
    let until = Instant::now() + Duration::from_secs(secs);
    // Recorded: until every frame came back (however long a busy machine takes); live: `secs` of the wall clock.
    let recorded = || {
        kept.lock().unwrap().as_ref().map_or(0, |k| {
            k.lock()
                .unwrap()
                .iter()
                .filter(|s| s.flags & luch_proto::wire::F_CONFIG == 0)
                .count() as u64
        })
    };
    while match way {
        Way::Live(_) => Instant::now() < until,
        Way::Record => recorded() < frames,
    } {
        tokio::time::sleep(Duration::from_millis(match way {
            Way::Live(_) => 1000,
            Way::Record => 100,
        }))
        .await;
        // A frame that never came back would leave the count short for ever: a failure, not a hang.
        assert!(
            Instant::now() < until + Duration::from_secs(120),
            "{} of {frames} frames came back",
            recorded()
        );
        assert!(
            !session.is_finished(),
            "the session ended early: {:?}",
            session.await
        );
        let r = stats.lock().unwrap()["receiver"].clone();
        if r.is_object() {
            receiver = r;
        }
    }
    // What the card played until the stop is the run; the stop itself (the sender gone, the playout fading out over
    // what it still holds) is not. The file is behind the card by its write buffer at most, so this is all before it.
    let played = std::fs::metadata(&wav).map_or(0, |m| m.len().saturating_sub(44)) as usize / 4;
    if let Some(g) = gate {
        g.close();
    }
    let _ = ctl_tx.send(mirror::Ctl::Stop).await;
    let ended = tokio::time::timeout(Duration::from_secs(10), session).await;
    assert!(ended.is_ok(), "the session did not stop");
    stop.store(true, Ordering::Relaxed);
    // The receiver ends its session at the stop: the card's file is complete once its sizes are written.
    let bytes = loop {
        let b = std::fs::read(&wav).unwrap_or_default();
        if b.len() > 44 && b[40..44] != [0, 0, 0, 0] {
            break b;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    drop(tv);
    let (mut x, rate) = luch_latency::tone::read_wav(&bytes).unwrap();
    x.truncate(played);
    let report = luch_latency::tone::analyse(&x, rate, &Default::default());
    let card = std::fs::read_to_string(wav.with_extension("json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    if let Ok(keep) = std::env::var("LUCH_SOUND_TEST_KEEP") {
        let _ = std::fs::copy(
            &wav,
            format!("{keep}/{}-{drift_ppm}.wav", codec.replace('/', "-")),
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
    let shim = shim_count
        .lock()
        .unwrap()
        .as_ref()
        .map(|c| {
            (
                c.passed.load(Ordering::Relaxed),
                c.lost.load(Ordering::Relaxed),
                c.reordered.load(Ordering::Relaxed),
            )
        })
        .unwrap_or_default();
    let sent = kept
        .lock()
        .unwrap()
        .take()
        .map(|k| std::mem::take(&mut *k.lock().unwrap()))
        .unwrap_or_default();
    Run {
        report,
        receiver,
        shim,
        card,
        sent,
    }
}

/// A recorded run played back: what luchd sent, through `bad`, the sender's clock `drift_ppm` off, into luch-recv's
/// playout and a card that takes 5 ms every 5 ms, all on a simulated clock (µs). `red`: the copies of earlier frames
/// in each packet are read, as luch-recv's session reads them; else they are left unread, as an older receiver would.
pub fn replay(sent: &[Sent], codec: &str, drift_ppm: f64, bad: Bad, red: bool) -> Replayed {
    use luch_recv::playout::{self, Playout};
    let dec: Box<dyn playout::Decode> = if codec == crate::limits::PCM {
        Box::new(playout::Pcm)
    } else {
        Box::new(playout::Opus::new(
            luch_recv::opus::Decoder::new(playout::RATE, 2).unwrap(),
        ))
    };
    let mut p = Playout::new(2, dec);
    let media: Vec<&Sent> = sent
        .iter()
        .filter(|s| s.flags & luch_proto::wire::F_CONFIG == 0)
        .collect();
    let Some(first) = media.first() else {
        return Replayed::default();
    };
    // Sent when the sender's clock says its pts (it runs `drift_ppm` fast), then the network: as the shim does it.
    let mut rng = Rng(0x5eed_1e55);
    let mut net = (0u32, 0u32, 0u32);
    let mut arrivals: Vec<(i64, usize)> = Vec::new();
    for (i, s) in media.iter().enumerate() {
        let sent_us = s.pts.wrapping_sub(first.pts) as f64 / (1.0 + drift_ppm * 1e-6);
        if rng.next() < bad.loss {
            net.1 += 1;
            continue;
        }
        let delay = if rng.next() < bad.reorder {
            net.2 += 1;
            0.0
        } else {
            (bad.delay_ms + bad.jitter_ms * rng.pareto()).max(0.0)
        };
        net.0 += 1;
        arrivals.push(((sent_us + delay * 1000.0) as i64, i));
    }
    arrivals.sort();
    // Played until the last packets are due: the end of the stream (nothing after it) is not the stream.
    let end = arrivals.last().map_or(0, |a| a.0) - 100_000;
    let mut out = Vec::new();
    let mut frame = vec![0i16; playout::FRAME * 2];
    let mut next = arrivals.into_iter().peekable();
    // The card's buffer after the playout, for the latency.
    const AHEAD_US: i64 = 20_000;
    let mut now = 0i64;
    let trace = std::env::var_os("LUCH_SOUND_TRACE").is_some();
    while now <= end {
        while let Some(&(at, i)) = next.peek() {
            if at > now {
                break;
            }
            let s = media[i];
            p.push(s.seq, s.pts, s.data.clone(), at);
            if red && s.flags & luch_proto::red::FLAG != 0 {
                let datagram = [&s.data[..], &s.copies[..]].concat();
                for (c, body) in luch_proto::red::copies(&datagram, s.data.len()) {
                    let back = s.pts.wrapping_sub(c.pts_us) as i32 as i64;
                    p.push_copy(c.seq, c.pts_us, body.to_vec(), back, at);
                }
            }
            next.next();
        }
        let before = trace.then(|| p.stats.clone());
        p.pull(&mut frame, now, AHEAD_US);
        if let Some(b) = before {
            let a = &p.stats;
            let d = (
                a.plc - b.plc + a.repaired - b.repaired,
                a.stretched - b.stretched,
                a.late - b.late,
                a.dropped - b.dropped,
                a.repeated - b.repeated,
                a.resyncs - b.resyncs,
                a.overflow_dropped - b.overflow_dropped,
                a.underruns - b.underruns,
            );
            if d != (0, 0, 0, 0, 0, 0, 0, 0) {
                eprintln!(
                    "[trace] {:.3} s plc+repaired {} stretched {} late {} dropped {} repeated {} resyncs {} overflow {} underruns {}",
                    out.len() as f64 / 48000.0,
                    d.0,
                    d.1,
                    d.2,
                    d.3,
                    d.4,
                    d.5,
                    d.6,
                    d.7
                );
            }
        }
        out.extend(frame.iter().step_by(2).map(|&v| v as f64 / 32768.0));
        now += 5_000;
    }
    if let Ok(keep) = std::env::var("LUCH_SOUND_TEST_KEEP") {
        let path = std::path::PathBuf::from(format!(
            "{keep}/replay-{}{}.wav",
            codec.replace('/', "-"),
            if red { "-copies" } else { "" }
        ));
        if let Ok(mut w) = luch_recv::dac::Wav::create(&path, playout::RATE, 1) {
            let b: Vec<u8> = out
                .iter()
                .flat_map(|v| ((v * 32768.0) as i16).to_le_bytes())
                .collect();
            w.write(&b);
        }
    }
    let report = luch_latency::tone::analyse(&out, playout::RATE, &Default::default());
    Replayed {
        report: Some(report),
        stats: p.stats.clone(),
        net,
        packets: media.len(),
    }
}

fn pack(sent: &[Sent]) -> Vec<u8> {
    let mut b = Vec::new();
    for s in sent {
        b.extend_from_slice(&s.seq.to_le_bytes());
        b.extend_from_slice(&s.pts.to_le_bytes());
        b.push(s.flags);
        b.extend_from_slice(&(s.data.len() as u32).to_le_bytes());
        b.extend_from_slice(&s.data);
        b.extend_from_slice(&(s.copies.len() as u32).to_le_bytes());
        b.extend_from_slice(&s.copies);
    }
    b
}

fn unpack(mut b: &[u8]) -> Vec<Sent> {
    let mut out = Vec::new();
    let u32at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    while b.len() >= 17 {
        let len = u32at(b, 9) as usize;
        let more = u32at(b, 13 + len) as usize;
        out.push(Sent {
            seq: u32at(b, 0),
            pts: u32at(b, 4),
            flags: b[8],
            data: b[13..13 + len].to_vec(),
            copies: b[17 + len..17 + len + more].to_vec(),
        });
        b = &b[17 + len + more..];
    }
    out
}

/// A replay's numbers.
#[derive(Default)]
pub struct Replayed {
    pub report: Option<luch_latency::tone::Report>,
    pub stats: luch_recv::playout::Stats,
    /// The network: passed, lost, reordered.
    pub net: (u32, u32, u32),
    pub packets: usize,
}

/// Nobody at the receiver: the plain port lets this sender in by `allow_plain`.
struct NoOne;

impl luch_recv::desktop::Prompt for NoOne {
    fn code(&self, _sender: &str, _code: &str) -> luch_recv::desktop::Asked {
        luch_recv::desktop::Asked::new(None).0
    }
    fn ask(&self, _sender: &str, _question: &str) -> Option<luch_recv::desktop::Asked> {
        None
    }
    fn tell(&self, _key: &str, _summary: &str, _body: &str) {}
}

pub const NETEM: Bad = Bad {
    loss: 0.01,
    delay_ms: 5.0,
    jitter_ms: 10.0,
    reorder: 0.02,
};

fn secs() -> u64 {
    std::env::var("LUCH_SOUND_TEST_SECS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(60)
}

fn print(name: &str, r: &Run) {
    eprintln!(
        "[sound path] {name}: {}\n[sound path] {name}: shim passed {} lost {} reordered {}; card {}; receiver {}",
        r.report.summary(),
        r.shim.0,
        r.shim.1,
        r.shim.2,
        r.card,
        r.receiver
    );
    events(&r.report);
}

fn events(r: &luch_latency::tone::Report) {
    for e in r.events.iter().take(10) {
        eprintln!("[sound path]   {:8.3} s {:?} {:.3}", e.at_s, e.kind, e.size);
    }
}

/// The whole chain on a good network, by the wall clock: the tone comes out of the card, at its level, and without a
/// crackle when the machine kept time (docs/audio.md).
#[tokio::test(flavor = "multi_thread")]
async fn a_good_network_and_one_clock_are_clean() {
    if !luch_recv::player::plays_opus() {
        return eprintln!("no Opus here: skipped");
    }
    let good = Bad {
        loss: 0.0,
        delay_ms: 1.0,
        jitter_ms: 0.0,
        reorder: 0.0,
    };
    let r = run(crate::limits::OPUS, 8, 0.0, Way::Live(good)).await;
    print("opus, good network", &r);
    assert!(r.report.seconds > 5.0, "{}", r.report.summary());
    assert!(
        (r.report.level_dbfs + 6.0).abs() < 0.5,
        "{}",
        r.report.summary()
    );
    let kept_time = r.card["underruns"] == 0 && r.card["late_wakes"] == 0;
    if kept_time {
        assert!(r.report.events.is_empty(), "{}", r.report.summary());
        assert!(r.report.thdn_db < -40.0, "{}", r.report.summary());
    } else {
        eprintln!(
            "[sound path] the machine did not keep time (card {}): crackle not judged",
            r.card
        );
    }
}

/// luchd's tone recorded for `secs`, its clock `ppm` off: the packets as it sent them.
async fn recorded(codec: &'static str, secs: u64, ppm: f64) -> Vec<Sent> {
    // LUCH_SOUND_TEST_KEEP: the packets kept there, and taken from there by the next run (a replay to look into).
    let file = std::env::var("LUCH_SOUND_TEST_KEEP")
        .ok()
        .map(|d| format!("{d}/sent-{}-{secs}.bin", codec.replace('/', "-")));
    let sent = match file.as_deref().and_then(|f| std::fs::read(f).ok()) {
        Some(b) => unpack(&b),
        None => {
            let sent = run(codec, secs, ppm, Way::Record).await.sent;
            if let Some(f) = &file {
                let _ = std::fs::write(f, pack(&sent));
            }
            sent
        }
    };
    assert!(
        sent.len() as u64 > secs * 190,
        "{} packets in {secs} s",
        sent.len()
    );
    sent
}

/// The packets played through the bad network on the simulated clock, the copies in them read or not.
fn replayed(sent: &[Sent], codec: &str, secs: u64, ppm: f64, red: bool) -> Replayed {
    let p = replay(sent, codec, ppm, NETEM, red);
    let report = p.report.as_ref().unwrap();
    let how = format!(
        "{codec} {ppm:+} ppm{}",
        if red { ", copies read" } else { "" }
    );
    eprintln!(
        "[sound path] {how}: {}\n[sound path] {how}: {} packets; network passed {} lost {} reordered {}; playout {:?} \
         audio_ms p50 {:.1} p99 {:.1}",
        report.summary(),
        p.packets,
        p.net.0,
        p.net.1,
        p.net.2,
        luch_recv::playout::Stats {
            audio_ms: Default::default(),
            ..p.stats.clone()
        },
        p.stats.audio_ms_at(0.5),
        p.stats.audio_ms_at(0.99)
    );
    events(report);
    assert!(report.seconds > secs as f64 * 0.8, "{}", report.summary());
    p
}

/// Opus's packets played without and with their copies: the numbers side by side, and the copies' take checked.
fn with_and_without_copies(sent: &[Sent], secs: u64, ppm: f64) -> Replayed {
    let codec = crate::limits::OPUS;
    assert!(
        sent.iter()
            .filter(|s| s.flags & luch_proto::wire::F_CONFIG == 0)
            .all(|s| s.flags & luch_proto::red::FLAG != 0),
        "luch-recv lists hw.audio_red: every frame carries copies"
    );
    let without = replayed(sent, codec, secs, ppm, false);
    let with = replayed(sent, codec, secs, ppm, true);
    let per_min = |p: &Replayed| {
        let r = p.report.as_ref().unwrap();
        r.events.len() as f64 * 60.0 / r.seconds
    };
    eprintln!(
        "[sound path] copies: clicks {} -> {} ({:.2} -> {:.2} a minute), concealed {} -> {}, repaired {}, \
         target {:.1} -> {:.1} ms, audio_ms p99 {:.1} -> {:.1}",
        without.report.as_ref().unwrap().events.len(),
        with.report.as_ref().unwrap().events.len(),
        per_min(&without),
        per_min(&with),
        without.stats.plc,
        with.stats.plc,
        with.stats.repaired,
        without.stats.target_ms,
        with.stats.target_ms,
        without.stats.audio_ms_at(0.99),
        with.stats.audio_ms_at(0.99)
    );
    assert!(
        with.stats.repaired * 10 > with.net.1 * 8,
        "most lost frames are played from copies: {:?}",
        with.stats
    );
    assert!(with.stats.plc < without.stats.plc, "{:?}", with.stats);
    with
}

/// The playout kept to its target through the drift: never dry, never a jump, the latency bounded. The bound is the
/// Pareto tail's: a packet that came after its turn is held for a minute, up to 5 ms past the quantile of its moment,
/// which here lies up to 25 ms (p99 66 ms with copies, 58 without; 56 and 49 before the hold).
fn kept_up(s: &luch_recv::playout::Stats) {
    assert_eq!((s.underruns, s.resyncs), (0, 0), "{s:?}");
    assert!(s.dropped + s.repeated > 0, "{s:?}");
    assert!(s.audio_ms_at(0.99) < 72.0, "{}", s.audio_ms_at(0.99));
}

/// A minute of Opus, the sender 200 ppm fast, through loss, jitter and reordering: not one discontinuity.
#[tokio::test(flavor = "multi_thread")]
async fn opus_through_a_bad_network_and_a_fast_clock_has_no_crackle() {
    if !luch_recv::player::plays_opus() {
        return eprintln!("no Opus here: skipped");
    }
    let sent = recorded(crate::limits::OPUS, secs(), 200.0).await;
    let p = with_and_without_copies(&sent, secs(), 200.0);
    let r = p.report.unwrap();
    assert!(r.events.is_empty(), "{}", r.summary());
    kept_up(&p.stats);
}

/// The same with raw PCM, the sender 200 ppm slow.
#[tokio::test(flavor = "multi_thread")]
async fn pcm_through_a_bad_network_and_a_slow_clock_has_no_crackle() {
    let sent = recorded(crate::limits::PCM, secs(), -200.0).await;
    assert!(
        sent.iter().all(|s| s.copies.is_empty()),
        "no copy fits beside a PCM frame: none are sent"
    );
    let p = replayed(&sent, crate::limits::PCM, secs(), -200.0, false);
    let r = p.report.unwrap();
    assert!(r.events.is_empty(), "{}", r.summary());
    kept_up(&p.stats);
}

/// Copies on the bad network, its loss 1 and 3 %, over 60 s and 10 min of luchd's Opus: the numbers for
/// docs/audio.md. `LUCH_SOUND_TEST_KEEP=dir cargo test -p luchd --release -- --ignored copies_table --nocapture` (the
/// packets recorded once, kept there, and replayed from there by the next run).
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn copies_table() {
    for secs in [60, 600] {
        let sent = recorded(crate::limits::OPUS, secs, 200.0).await;
        for loss in [0.01, 0.03] {
            for red in [false, true] {
                let p = replay(
                    &sent,
                    crate::limits::OPUS,
                    200.0,
                    Bad { loss, ..NETEM },
                    red,
                );
                let r = p.report.unwrap();
                let s = &p.stats;
                eprintln!(
                    "[copies table] {secs} s, loss {loss}, copies {}: discontinuities {}, lost {}, concealed {}, \
                     repaired {}, stretched {}, accelerated {}, target {:.1} ms, arrival to card p50 {:.1} p99 {:.1} ms",
                    if red { "read" } else { "unread" },
                    r.events.len(),
                    p.net.1,
                    s.plc - s.stretched,
                    s.repaired,
                    s.stretched,
                    s.accelerated,
                    s.target_ms,
                    s.audio_ms_at(0.5),
                    s.audio_ms_at(0.99)
                );
            }
        }
    }
}

/// Ten minutes of each: `cargo test -p luchd -- --ignored ten_minutes --nocapture`.
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn ten_minutes_of_each_have_no_crackle() {
    let opus = recorded(crate::limits::OPUS, 600, 200.0).await;
    let r = with_and_without_copies(&opus, 600, 200.0).report.unwrap();
    assert!(r.events.is_empty(), "{}", r.summary());
    let pcm = recorded(crate::limits::PCM, 600, -200.0).await;
    let r = replayed(&pcm, crate::limits::PCM, 600, -200.0, false)
        .report
        .unwrap();
    assert!(r.events.is_empty(), "{}", r.summary());
}
