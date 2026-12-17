//! The receiver against a sender made of the same parts luchd is made of (luch-proto's commitments, sealing and
//! shards), over 127.0.0.1: pairing with the code shown, a paired sender let in at once, a sealed session whose
//! picture and sound are decoded, sound only, and the plain port's Allow. GStreamer's fake sinks stand in for the
//! window and the speakers. Tests that need an H.264 encoder and decoder say so and pass when there is none.

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use luch_proto::{
    crypt::{
        self, commitment, fingerprint, hex, unhex, Fingerprint, Seal, NONCE, RECEIVER, SENDER, TAG,
    },
    red,
    wire::{self, F_CONFIG, F_IDR, KIND_AUDIO, KIND_VIDEO, SHARD},
};
use luch_recv::{
    desktop::{Answer, Asked, Prompt},
    player, Options, Running,
};
use serde_json::{json, Value};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    time::timeout,
};
use tokio_rustls::rustls::{
    self,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime},
    DigitallySignedStruct, SignatureScheme,
};

// ---------- the person at the receiver ----------

/// Shows codes to the test and answers questions as told.
struct Person {
    codes: UnboundedSender<String>,
    answer: Mutex<Option<Answer>>,
    told: Mutex<Vec<String>>,
}

impl Prompt for Person {
    fn code(&self, _sender: &str, code: &str) -> Asked {
        let _ = self.codes.send(code.to_string());
        Asked::new(None).0
    }
    fn ask(&self, _sender: &str, _question: &str) -> Option<Asked> {
        let a = (*self.answer.lock().unwrap())?;
        let (asked, tx) = Asked::new(None);
        let _ = tx.send(a);
        Some(asked)
    }
    fn tell(&self, _key: &str, summary: &str, body: &str) {
        self.told
            .lock()
            .unwrap()
            .push(format!("{summary} | {body}"));
    }
}

struct Tv {
    running: Running,
    person: Arc<Person>,
    codes: UnboundedReceiver<String>,
    dir: std::path::PathBuf,
}

impl Drop for Tv {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn tv(answer: Option<Answer>) -> Tv {
    tv_with(answer, false).await
}

/// `prefer_pcm`: the receiver run with `--prefer-pcm`.
async fn tv_with(answer: Option<Answer>, prefer_pcm: bool) -> Tv {
    tv_full(answer, prefer_pcm, false).await
}

/// `card`: the sound is played by the model sound card (dac.rs), 5 ms every 5 ms of the wall clock, as a real one
/// would; a fakesink takes it as fast as it comes.
async fn tv_full(answer: Option<Answer>, prefer_pcm: bool, card: bool) -> Tv {
    let dir = std::env::temp_dir().join(format!("luch-recv-test-{}", uuid::Uuid::new_v4()));
    let (tx, codes) = unbounded_channel();
    let person = Arc::new(Person {
        codes: tx,
        answer: Mutex::new(answer),
        told: Mutex::new(vec![]),
    });
    let running = luch_recv::start(
        Options {
            dir: dir.clone(),
            name: "Living room TV".into(),
            allow_plain: false,
            announce: false,
            listen: [127, 0, 0, 1].into(),
            plain_port: 0,
            tls_port: 0,
            media: Arc::new(player::Gst::new(player::Config {
                video_sink: "fakesink".into(),
                audio_sink: if card {
                    "appsink caps=audio/x-raw,format=S16LE,layout=interleaved,rate=48000,channels=2 \
                     max-buffers=4 drop=false"
                } else {
                    "fakesink"
                }
                .into(),
                // Smaller than the test picture: the window is scaled down to it.
                window: Some((200, 100)),
                display: None,
                output: None,
                audio_buffer_ms: 20,
                audio_wait_ms: 30,
                prefer_pcm,
                tap: card.then(|| dir.join("played.wav")),
            })),
        },
        person.clone(),
    )
    .await
    .unwrap();
    Tv {
        running,
        person,
        codes,
        dir,
    }
}

// ---------- the sender ----------

#[derive(Debug)]
struct AnyTv(Mutex<Option<Fingerprint>>);

fn algs() -> rustls::crypto::WebPkiSupportedAlgorithms {
    rustls::crypto::ring::default_provider().signature_verification_algorithms
}

impl ServerCertVerifier for AnyTv {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _: &[CertificateDer<'_>],
        _: &ServerName<'_>,
        _: &[u8],
        _: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.0.lock().unwrap() = Some(fingerprint(end_entity));
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &algs())
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &CertificateDer<'_>,
        d: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &algs())
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        algs().supported_schemes()
    }
}

struct Laptop {
    cert: CertificateDer<'static>,
    key: Vec<u8>,
    fp: Fingerprint,
}

impl Laptop {
    fn new() -> Laptop {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(Vec::<String>::new())
            .unwrap()
            .self_signed(&key)
            .unwrap();
        Laptop {
            fp: fingerprint(cert.der()),
            cert: cert.der().clone(),
            key: key.serialize_der(),
        }
    }
}

type Rd = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
type Wr = Box<dyn AsyncWrite + Send + Unpin>;

struct Channel {
    rd: Rd,
    wr: Wr,
    tv_fp: Option<Fingerprint>,
}

impl Channel {
    async fn tls(port: u16, me: &Laptop) -> Channel {
        let seen = Arc::new(AnyTv(Mutex::new(None)));
        let config = rustls::ClientConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(seen.clone())
        .with_client_auth_cert(
            vec![me.cert.clone()],
            PrivateKeyDer::try_from(me.key.clone()).unwrap(),
        )
        .unwrap();
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let tls = tokio_rustls::TlsConnector::from(Arc::new(config))
            .connect(
                ServerName::IpAddress(std::net::Ipv4Addr::LOCALHOST.into()),
                s,
            )
            .await
            .unwrap();
        let tv_fp = *seen.0.lock().unwrap();
        let (r, w) = tokio::io::split(tls);
        Channel {
            rd: BufReader::new(Box::new(r)),
            wr: Box::new(w),
            tv_fp,
        }
    }

    async fn plain(port: u16) -> Channel {
        let s = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
        let (r, w) = s.into_split();
        Channel {
            rd: BufReader::new(Box::new(r)),
            wr: Box::new(w),
            tv_fp: None,
        }
    }

    async fn send(&mut self, v: Value) {
        self.wr
            .write_all(luch_proto::control::line(&v).as_bytes())
            .await
            .unwrap();
        self.wr.flush().await.unwrap();
    }

    /// The next line; None when the receiver closed the connection.
    async fn recv(&mut self) -> Option<Value> {
        let mut l = String::new();
        let n = timeout(Duration::from_secs(10), self.rd.read_line(&mut l))
            .await
            .expect("the receiver answers within 10 s")
            .ok()?;
        (n > 0).then(|| serde_json::from_str(&l).unwrap())
    }

    /// The next message of type `t`, skipping stats, pings and keyframe requests.
    async fn until(&mut self, t: &str) -> Value {
        loop {
            let v = self
                .recv()
                .await
                .unwrap_or_else(|| panic!("closed before {t}"));
            if v["t"] == t {
                return v;
            }
            assert!(
                ["stats", "ping", "keyframe"].contains(&v["t"].as_str().unwrap_or("")),
                "expected {t}, got {v}"
            );
        }
    }

    async fn hello(&mut self, v: u32, pair: bool) {
        let mut h = json!({"t": "hello", "v": v, "id": "laptop-id", "name": "Linux Laptop", "app": "luchd/test",
            "want": ["mirror"]});
        if pair {
            h["pair"] = json!(true);
        }
        self.send(h).await;
    }

    /// The sender's half of the code check, as luchd's pair::code_check does it.
    async fn code_check(&mut self, code: &[u8], me: &Fingerprint) -> Result<(), String> {
        let tv = self.tv_fp.unwrap();
        for (round, &digit) in code.iter().enumerate() {
            let nonce = crypt::random::<NONCE>().unwrap();
            self.send(json!({"t": "pair_commit", "round": round,
                "c": hex(&commitment(SENDER, round, digit, &nonce, me, &tv))}))
                .await;
            let theirs = self.recv().await.ok_or("closed")?;
            if theirs["t"] != "pair_commit" {
                return Err(theirs.to_string());
            }
            self.send(json!({"t": "pair_open", "round": round, "n": hex(&nonce)}))
                .await;
            let open = self.recv().await.ok_or("closed")?;
            if open["t"] != "pair_open" {
                return Err(open.to_string());
            }
            let n = unhex(open["n"].as_str().unwrap()).unwrap();
            let c = unhex(theirs["c"].as_str().unwrap()).unwrap();
            if commitment(RECEIVER, round, digit, &n, me, &tv)[..] != c[..] {
                return Err("the receiver's opening is wrong".into());
            }
        }
        let paired = self.recv().await.ok_or("closed")?;
        if paired["t"] != "paired" {
            return Err(paired.to_string());
        }
        Ok(())
    }
}

/// Pairs `me` with the receiver: hello, the code the person reads off the screen, six rounds, the welcome.
async fn pair(tv: &mut Tv, me: &Laptop) -> Channel {
    let mut c = Channel::tls(tv.running.tls_port, me).await;
    c.hello(1, true).await;
    let step = c.recv().await.unwrap();
    assert_eq!(step, json!({"t": "pair", "step": "code", "digits": 6}));
    let code = timeout(Duration::from_secs(5), tv.codes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(code.len(), 6);
    c.code_check(code.as_bytes(), &me.fp).await.unwrap();
    let w = c.recv().await.unwrap();
    assert_eq!(w["t"], "welcome");
    assert_eq!(w["v"], 1);
    c
}

/// Frames as a sender sends them: sealed as a whole when there is a key, then cut into shards.
struct Media {
    sock: UdpSocket,
    to: SocketAddr,
    seal: Option<Seal>,
    seq: u32,
    /// How far apart the frames' pts are (µs): 5 ms unless set.
    frame_us: u32,
}

impl Media {
    fn new(ready: &Value, port_key: &str) -> Media {
        use base64::Engine;
        let seal = ready["key"].as_str().map(|k| {
            let k = base64::engine::general_purpose::STANDARD.decode(k).unwrap();
            Seal::new(&k).unwrap()
        });
        let port = ready[port_key].as_u64().unwrap() as u16;
        Media {
            sock: UdpSocket::bind("127.0.0.1:0").unwrap(),
            to: SocketAddr::from(([127, 0, 0, 1], port)),
            seal,
            seq: 0,
            frame_us: 5_000,
        }
    }

    /// A frame that never goes out: the receiver sees a hole in the sequence.
    fn skip(&mut self) {
        self.seq += 1;
    }

    fn send(&mut self, kind: u8, flags: u8, data: &[u8]) {
        self.seq += 1;
        let pts = self.seq.wrapping_mul(self.frame_us);
        let body = match &self.seal {
            Some(s) => {
                let len = data.len() + TAG;
                let h = wire::header(
                    kind,
                    flags,
                    0,
                    len.div_ceil(SHARD).max(1) as u16,
                    self.seq,
                    pts,
                    len as u32,
                    20,
                );
                s.seal(&h, data)
            }
            None => data.to_vec(),
        };
        for (h, chunk) in wire::shards(kind, flags, self.seq, pts, 20, &body) {
            let mut p = h.to_vec();
            p.extend_from_slice(chunk);
            self.sock.send_to(&p, self.to).unwrap();
        }
    }
}

impl Media {
    /// A sound frame with copies of earlier ones after it (PROTOCOL.md 4, audio), as luchd sends it; `lose`: the
    /// network loses it, but it is copied into later packets all the same.
    fn send_red(&mut self, copies: &mut red::Sent, data: &[u8], lose: bool) {
        self.seq += 1;
        let pts = self.seq.wrapping_mul(self.frame_us);
        let flags = red::FLAG;
        let body = match &self.seal {
            Some(s) => {
                let len = (data.len() + TAG) as u32;
                s.seal(
                    &wire::header(KIND_AUDIO, flags, 0, 1, self.seq, pts, len, 20),
                    data,
                )
            }
            None => data.to_vec(),
        };
        let mut p = wire::header(
            KIND_AUDIO,
            flags,
            0,
            1,
            self.seq,
            pts,
            body.len() as u32,
            20,
        )
        .to_vec();
        p.extend_from_slice(&body);
        copies.append(&mut p, self.seq);
        if !lose {
            self.sock.send_to(&p, self.to).unwrap();
        }
    }
}

// ---------- test media ----------

fn has(elements: &[&str]) -> bool {
    gst::init().unwrap();
    let missing: Vec<&&str> = elements
        .iter()
        .filter(|e| gst::ElementFactory::find(e).is_none())
        .collect();
    if !missing.is_empty() {
        eprintln!("skipped: no {missing:?} here (gstreamer1.0-plugins-ugly, -bad, -libav)");
    }
    missing.is_empty()
}

/// Buffers of a GStreamer pipeline ending in `appsink name=out`, and whether each is a key frame.
fn pull(desc: &str) -> Vec<(Vec<u8>, bool)> {
    gst::init().unwrap();
    let p = gst::parse::launch(desc)
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    let sink = p
        .by_name("out")
        .unwrap()
        .downcast::<gst_app::AppSink>()
        .unwrap();
    p.set_state(gst::State::Playing).unwrap();
    let mut out = vec![];
    while let Ok(s) = sink.pull_sample() {
        let b = s.buffer().unwrap();
        let key = !b.flags().contains(gst::BufferFlags::DELTA_UNIT);
        out.push((b.map_readable().unwrap().to_vec(), key));
    }
    p.set_state(gst::State::Null).unwrap();
    out
}

fn h264(frames: u32) -> Vec<(Vec<u8>, bool)> {
    pull(&format!(
        "videotestsrc num-buffers={frames} ! video/x-raw,width=320,height=240,framerate=30/1 ! \
         x264enc tune=zerolatency speed-preset=ultrafast key-int-max=15 bframes=0 ! \
         video/x-h264,stream-format=byte-stream,alignment=au,profile=baseline ! appsink name=out sync=false"
    ))
}

/// AV1 as luchd sends it (av1_vaapi): one temporal unit a frame, OBUs with their sizes, a sequence header in every
/// key frame and no temporal delimiter (FFmpeg writes none). None without an AV1 encoder here.
fn av1(frames: u32) -> Option<Vec<(Vec<u8>, bool)>> {
    let enc = if has(&["svtav1enc"]) {
        "svtav1enc preset=12 intra-period-length=15"
    } else if has(&["av1enc"]) {
        "av1enc usage-profile=realtime cpu-used=10 lag-in-frames=0 keyframe-max-dist=15"
    } else {
        return None;
    };
    let tus = pull(&format!(
        "videotestsrc num-buffers={frames} ! video/x-raw,width=320,height=240,framerate=30/1,format=I420 ! {enc} ! \
         av1parse ! video/x-av1,stream-format=obu-stream,alignment=tu ! appsink name=out sync=false"
    ));
    Some(
        tus.into_iter()
            .map(|(tu, key)| (without_temporal_delimiters(&tu), key))
            .collect(),
    )
}

/// The OBUs of a temporal unit but its temporal delimiters (type 2).
fn without_temporal_delimiters(tu: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < tu.len() {
        let header = tu[i];
        let ext = (header >> 2) & 1 == 1;
        assert!((header >> 1) & 1 == 1, "OBUs carry their sizes");
        let mut at = i + 1 + ext as usize;
        let (mut size, mut shift) = (0usize, 0);
        loop {
            let b = tu[at];
            at += 1;
            size |= ((b & 0x7f) as usize) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                break;
            }
        }
        let end = at + size;
        if (header >> 3) & 0xf != 2 {
            out.extend_from_slice(&tu[i..end]);
        }
        i = end;
    }
    out
}

/// Opus as luchd sends it: 5 ms packets of 48 kHz stereo.
fn opus(packets: u32) -> Vec<(Vec<u8>, bool)> {
    opus_of(packets, 5)
}

/// Opus in packets of `ms` (Mac senders send 20 ms).
fn opus_of(packets: u32, ms: u32) -> Vec<(Vec<u8>, bool)> {
    pull(&format!(
        "audiotestsrc num-buffers={packets} samplesperbuffer={} ! audio/x-raw,rate=48000,channels=2 ! \
         opusenc audio-type=restricted-lowdelay frame-size={ms} ! appsink name=out sync=false",
        48 * ms
    ))
}

// ---------- the machine's time ----------

/// The most a test machine may stall and its take still be judged for what only time spoils.
const KEPT: Duration = Duration::from_millis(5);

/// The test's sender, sending every `period` by the wall clock, and how well this machine let it and the receiver
/// keep that time: the sender's ticks (how late each came) and a thread of its own that sleeps 1 ms at a time for as
/// long as the take lasts (the receiver's threads wait for the same processors). On a machine that stalled more than
/// `KEPT` (a test machine busy with other work, an unoptimised build) packets reach the playout in bursts no network
/// of the test's made: a frame concealed or stretched, a longer wait, are then the machine's and not judged. What
/// does not depend on time (the sound decoded, the losses counted, frames repaired from their copies) always is.
struct Pace {
    period: Duration,
    /// Made at the first tick: made before the test's media were (an encoder run between), its first tick was late
    /// by that, not by the machine.
    every: Option<tokio::time::Interval>,
    late: Duration,
    probe: Arc<std::sync::atomic::AtomicU64>,
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Pace {
    fn every(period: Duration) -> Pace {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        let (probe, stop) = (
            Arc::new(AtomicU64::new(0)),
            Arc::new(AtomicBool::new(false)),
        );
        let (p, s) = (probe.clone(), stop.clone());
        std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                let t = std::time::Instant::now();
                std::thread::sleep(Duration::from_millis(1));
                let over = t.elapsed().saturating_sub(Duration::from_millis(1));
                p.fetch_max(over.as_micros() as u64, Ordering::Relaxed);
            }
        });
        Pace {
            period,
            every: None,
            late: Duration::ZERO,
            probe,
            stop,
        }
    }

    async fn tick(&mut self) {
        let period = self.period;
        let every = self
            .every
            .get_or_insert_with(|| tokio::time::interval(period));
        let due = every.tick().await;
        self.late = self.late.max(due.elapsed());
    }

    /// The longest stall seen so far.
    fn worst(&self) -> Duration {
        let probe = self.probe.load(std::sync::atomic::Ordering::Relaxed);
        self.late.max(Duration::from_micros(probe))
    }

    /// Whether the machine kept time, said either way (`note`).
    fn kept(&self) -> bool {
        let worst = self.worst();
        if worst > KEPT {
            note(&format!(
                "the machine stalled up to {worst:?} (the sender {:?}): timing not judged",
                self.late
            ));
        } else {
            note(&format!(
                "the machine kept time within {worst:?}: timing judged"
            ));
        }
        worst <= KEPT
    }
}

/// A line on the test's own stderr, past libtest's capture: seen for a test that passes too (CI's log).
fn note(line: &str) {
    use std::io::Write;
    let _ = writeln!(std::io::stderr(), "[loopback] {line}");
}

/// A take that is judged for timing only when the machine kept time (it says whether it was). Once here; with
/// LUCH_STRICT_TIMING=1 (CI) up to three times, and a failure when the machine kept time in none of them: there the
/// timing must be judged, not skipped without a word.
async fn timed<F: std::future::Future<Output = bool>>(name: &str, take: impl Fn() -> F) {
    let strict = std::env::var("LUCH_STRICT_TIMING").is_ok_and(|v| v == "1");
    let takes = if strict { 3 } else { 1 };
    for n in 1..=takes {
        if take().await {
            return;
        }
        note(&format!(
            "{name}: take {n} of {takes} not judged for timing"
        ));
    }
    assert!(
        !strict,
        "{name}: the machine never kept time in {takes} takes (LUCH_STRICT_TIMING=1)"
    );
}

impl Drop for Pace {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Stats until one says `ok`, at most 10 s.
async fn stats_until(c: &mut Channel, ok: impl Fn(&Value) -> bool) -> Value {
    timeout(Duration::from_secs(10), async {
        loop {
            let v = c.recv().await.expect("stats");
            if v["t"] == "stats" && ok(&v) {
                return v;
            }
        }
    })
    .await
    .expect("stats that show it decoded")
}

// ---------- the tests ----------

#[tokio::test(flavor = "multi_thread")]
async fn a_sender_pairs_with_the_code_and_is_let_in_at_once_after() {
    let mut tv = tv(None).await;
    let me = Laptop::new();
    drop(pair(&mut tv, &me).await);
    assert!(tv
        .person
        .told
        .lock()
        .unwrap()
        .iter()
        .any(|t| t.contains("Paired with Linux Laptop")));

    let mut c = Channel::tls(tv.running.tls_port, &me).await;
    c.hello(1, false).await;
    let w = c.recv().await.unwrap();
    assert_eq!(w["t"], "welcome", "paired: straight in, nothing asked");
    assert_eq!(w["tls_port"], tv.running.tls_port);
    // As this computer's GStreamer has it, the welcome is protocol/schema's.
    luch_proto::schema::assert_valid("welcome", &w);
    assert!(
        tv.codes.try_recv().is_err(),
        "no code shown the second time"
    );
    let paired = std::fs::read_to_string(tv.dir.join("paired.json")).unwrap();
    assert!(paired.contains(&hex(&me.fp)) && paired.contains("Linux Laptop"));
}

/// A sender that lost its pin says so (`"pair": true`): it pairs again with a new code, though it is known here, and
/// its pairing is replaced, not added to.
#[tokio::test(flavor = "multi_thread")]
async fn a_known_sender_that_asks_to_pair_pairs_again() {
    let mut tv = tv(None).await;
    let me = Laptop::new();
    drop(pair(&mut tv, &me).await);
    // The second time the code is shown again (pair waits for it), though the sender is paired.
    drop(pair(&mut tv, &me).await);
    assert_eq!(tv.codes.try_recv().ok(), None, "one code each time");
    let paired = std::fs::read_to_string(tv.dir.join("paired.json")).unwrap();
    assert_eq!(paired.matches(&hex(&me.fp)).count(), 1, "{paired}");
    let mut c = Channel::tls(tv.running.tls_port, &me).await;
    c.hello(1, false).await;
    assert_eq!(
        c.recv().await.unwrap()["t"],
        "welcome",
        "and in at once after"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_wrong_code_is_refused_and_nothing_is_pinned() {
    let mut tv = tv(None).await;
    let me = Laptop::new();
    let mut c = Channel::tls(tv.running.tls_port, &me).await;
    c.hello(1, true).await;
    assert_eq!(c.recv().await.unwrap()["step"], "code");
    let code = tv.codes.recv().await.unwrap();
    let wrong: String = code
        .bytes()
        .map(|b| (b'0' + (b - b'0' + 1) % 10) as char)
        .collect();
    let err = c.code_check(wrong.as_bytes(), &me.fp).await.unwrap_err();
    let refused: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(refused["t"], "pair_refused");
    assert_eq!(refused["reason"], "wrong_code");
    assert!(c.recv().await.is_none(), "then the connection is closed");
    let mut again = Channel::tls(tv.running.tls_port, &me).await;
    again.hello(1, false).await;
    assert_eq!(
        again.recv().await.unwrap()["t"],
        "pair",
        "asked again: not paired"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_paired_session_is_sealed_and_its_picture_and_sound_decoded() {
    if !has(&["x264enc", "h264parse", "opusenc", "opusdec"])
        || luch_recv::player::decoders().is_empty()
    {
        return;
    }
    let mut tv = tv(None).await;
    let me = Laptop::new();
    let mut c = pair(&mut tv, &me).await;
    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/avc", "width": 320, "height": 240, "fps": 30},
        "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5, "sync": false}}))
        .await;
    let ready = c.until("ready").await;
    assert_eq!(ready["crypt"], "aes-128-gcm");
    let mut video = Media::new(&ready, "video_port");
    let mut audio = Media::new(&ready, "audio_port");
    let frames = h264(45);
    let sound = opus(400);
    assert!(frames[0].1, "the encoder starts with an IDR");
    audio.send(KIND_AUDIO, F_CONFIG, &wire::opus_head());
    // Forged frames first: one not sealed at all, one sealed with another key. Neither opens, both count as lost,
    // and they break nothing.
    let session_seal = video.seal.take();
    video.send(
        KIND_VIDEO,
        F_IDR,
        b"not sealed at all, only as long as a tag and some",
    );
    video.seal = Some(Seal::new(&[0u8; 16]).unwrap());
    video.send(KIND_VIDEO, F_IDR, b"sealed with another key");
    video.seal = session_seal;
    let mut sound_iter = sound.iter();
    for (f, key) in &frames {
        video.send(KIND_VIDEO, if *key { F_IDR } else { 0 }, f);
        for (p, _) in sound_iter.by_ref().take(7) {
            audio.send(KIND_AUDIO, 0, p);
        }
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
    let s = stats_until(&mut c, |s| {
        s["audio_decoded"].as_u64() > Some(0) && s["shown_seq"].as_u64() > Some(10)
    })
    .await;
    eprintln!("stats: {s}");
    assert!(!s["decoder"].as_str().unwrap().is_empty(), "{s}");
    assert_eq!(s["lost"], 2, "the forged frames count as lost: {s}");
    assert!(s["fps"].as_u64() > Some(10), "{s}");
    // Each picture shown as soon as it is decoded: a decoder that kept one back (GStreamer's hardware H.264
    // decoders before 1.30, without luch_proto::h264) would be a frame, 33 ms, late.
    assert!(s["decode_ms"].as_f64().unwrap() < 20.0, "{s}");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_av1_picture_is_decoded_and_announced() {
    let decoders = luch_recv::player::decoders();
    let Some(dec) = decoders.iter().find(|d| d.mime == "video/av01") else {
        return eprintln!("skipped: no AV1 decoder here (va, nvcodec, dav1d or aom)");
    };
    let Some(frames) = av1(45) else {
        return;
    };
    let mut tv = tv(None).await;
    let me = Laptop::new();
    drop(pair(&mut tv, &me).await);
    let mut c = Channel::tls(tv.running.tls_port, &me).await;
    c.hello(1, false).await;
    let w = c.recv().await.unwrap();
    assert!(
        w["decoders"]
            .as_array()
            .unwrap()
            .contains(&json!("video/av01")),
        "{w}"
    );
    // In hw.video only when the GPU decodes it, as on Android.
    assert_eq!(
        w["hw"]["video"].get("video/av01").is_some(),
        dec.hardware,
        "{w}"
    );
    c.send(json!({"t": "start", "mode": "mirror",
        "video": {"codec": "video/av01", "width": 320, "height": 240, "fps": 30}}))
        .await;
    let ready = c.until("ready").await;
    let mut video = Media::new(&ready, "video_port");
    assert!(frames[0].1, "the encoder starts with a key frame");
    for (f, key) in &frames {
        video.send(KIND_VIDEO, if *key { F_IDR } else { 0 }, f);
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
    let s = stats_until(&mut c, |s| s["shown_seq"].as_u64() > Some(10)).await;
    eprintln!("stats: {s}");
    assert_eq!(s["decoder"], dec.name.as_str(), "{s}");
    assert_eq!(s["lost"], 0, "{s}");
    // The pictures keep their timestamps through the decoder: how long each took is known.
    assert!(s["decode_ms"].as_f64().unwrap() > 0.0, "{s}");
}

/// Redundant sound, sealed: the welcome says copies are read, and a frame lost on the way is played from its copy in
/// a later packet (opened under the copy's own header) instead of being concealed.
#[tokio::test(flavor = "multi_thread")]
async fn a_lost_sound_frame_is_played_from_its_copy() {
    if !has(&["opusenc", "opusdec"]) {
        return;
    }
    timed("a lost frame from its copy", a_lost_sound_frame_take).await;
}

async fn a_lost_sound_frame_take() -> bool {
    let mut tv = tv_full(None, false, true).await;
    let me = Laptop::new();
    let mut c = pair(&mut tv, &me).await;
    c.send(json!({"t": "hello", "v": 1, "id": "x", "name": "x", "probe": true}))
        .await;
    assert_eq!(c.until("welcome").await["hw"]["audio_red"], true);
    c.send(json!({"t": "start", "mode": "audio",
        "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5}}))
        .await;
    let ready = c.until("ready").await;
    assert_eq!(ready["crypt"], "aes-128-gcm");
    let mut audio = Media::new(&ready, "audio_port");
    audio.send(KIND_AUDIO, F_CONFIG, &wire::opus_head());
    let mut copies = red::Sent::new(5);
    let mut every = Pace::every(Duration::from_millis(5));
    let mut lost = 0;
    for (i, (p, _)) in opus(600).iter().enumerate() {
        every.tick().await;
        let lose = i % 50 == 25;
        lost += lose as u64;
        audio.send_red(&mut copies, p, lose);
    }
    let s = stats_until(&mut c, |s| {
        s["lost"].as_u64() == Some(lost) && s["audio_decoded"].as_u64() > Some(500)
    })
    .await;
    eprintln!("stats: {s}");
    let a = &s["audio"];
    let n = |k: &str| a[k].as_u64().unwrap();
    // Judged only when the machine kept time (else tried again under LUCH_STRICT_TIMING): a stall longer than the
    // copies reach back (a sender late by tens of ms) has a frame's turn come before its copy, which is then concealed.
    if !every.kept() {
        return false;
    }
    // Most, and all but the first: it may come before the sound starts (it is measured for 300 ms first).
    assert!(n("repaired") * 10 >= lost * 8, "{s}");
    assert!(n("repaired") >= lost - 1, "{s}");
    // Nothing concealed but the stream's end (up to 90 ms, before it fades out). The sound may be stretched by a
    // period while the lost frame's turn comes before the packet with its copy (that frame is then repaired, not
    // concealed): no more than once a loss. (Before December 2026 nothing was stretched, and 40 ms concealed.)
    assert!(n("plc") - n("stretched") <= 18 * n("underruns"), "{s}");
    assert!(n("stretched") <= lost, "{s}");
    true
}

/// 20 ms Opus packets of a 997 Hz tone, as a Mac sends them (`frame_ms` 20), played by the model card in real
/// time: each is decoded whole, and what the card played is the tone without a click. Decoded into 5 ms, every one
/// failed and was concealed from silence: the card played nothing at all.
#[tokio::test(flavor = "multi_thread")]
async fn twenty_ms_opus_packets_are_played_whole() {
    if !has(&["opusenc", "opusdec"]) {
        return;
    }
    timed("20 ms Opus packets", twenty_ms_take).await;
}

async fn twenty_ms_take() -> bool {
    let mut tv = tv_full(None, false, true).await;
    let me = Laptop::new();
    let mut c = pair(&mut tv, &me).await;
    c.send(json!({"t": "start", "mode": "audio",
        "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 20}}))
        .await;
    let ready = c.until("ready").await;
    let mut audio = Media::new(&ready, "audio_port");
    audio.frame_us = 20_000;
    audio.send(KIND_AUDIO, F_CONFIG, &wire::opus_head());
    let sound = pull(
        "audiotestsrc wave=sine freq=997 volume=0.5 num-buffers=200 samplesperbuffer=960 ! \
         audio/x-raw,rate=48000,channels=2 ! opusenc audio-type=restricted-lowdelay frame-size=20 ! \
         appsink name=out sync=false",
    );
    assert!(sound.len() >= 200);
    let mut every = Pace::every(Duration::from_millis(20));
    for (p, _) in &sound {
        every.tick().await;
        audio.send(KIND_AUDIO, 0, p);
    }
    let s = stats_until(&mut c, |s| s["audio"]["audio_ms_p50"].as_f64() > Some(0.0)).await;
    eprintln!("stats: {s}");
    let a = &s["audio"];
    let n = |k: &str| a[k].as_u64().unwrap();
    assert_eq!(s["lost"], 0, "{s}");
    // Decoded whole: a 20 ms packet decoded into 5 ms failed and was concealed, every one of them.
    assert!(n("plc") * 10 < sound.len() as u64, "{s}");
    // The card's file so far, 16-bit stereo after a 44-byte header: the tone up to 100 ms before the end.
    let bytes = std::fs::read(tv.dir.join("played.wav")).unwrap();
    let left: Vec<f64> = bytes[44..]
        .as_chunks::<4>()
        .0
        .iter()
        .map(|f| i16::from_le_bytes([f[0], f[1]]) as f64 / 32768.0)
        .collect();
    let last = left
        .iter()
        .rposition(|v| v.abs() > 0.01)
        .expect("the card played the tone");
    let r = luch_latency::tone::analyse(
        &left[..last.saturating_sub(4_800)],
        48_000,
        &Default::default(),
    );
    eprintln!("played: {}", r.summary());
    assert!(r.seconds > 2.0, "{}", r.summary());
    if !every.kept() {
        return false;
    }
    assert_eq!(
        (n("plc"), n("late"), n("resyncs"), n("underruns")),
        (0, 0, 0, 0),
        "{s}"
    );
    assert!(r.events.is_empty(), "{}", r.summary());
    true
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_only_plays_and_now_playing_is_shown() {
    if !has(&["opusenc", "opusdec"]) {
        return;
    }
    timed("sound only", sound_only_take).await;
}

async fn sound_only_take() -> bool {
    let mut tv = tv(None).await;
    let me = Laptop::new();
    let mut c = pair(&mut tv, &me).await;
    assert!(c.recv_welcome_modes_has_audio().await);
    c.send(json!({"t": "start", "mode": "audio",
        "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2, "frame_ms": 5}}))
        .await;
    let ready = c.until("ready").await;
    let mut audio = Media::new(&ready, "audio_port");
    audio.send(KIND_AUDIO, F_CONFIG, &wire::opus_head());
    c.send(json!({"t": "now_playing", "title": "Song", "artist": "Band", "app": "Spotify", "state": "playing"}))
        .await;
    // In real time, as a sender sends: the playout follows the sender's clock.
    let mut every = Pace::every(Duration::from_millis(5));
    for (p, _) in opus(400) {
        every.tick().await;
        audio.send(KIND_AUDIO, 0, &p);
    }
    let s = stats_until(&mut c, |s| s["audio_decoded"].as_u64() > Some(50)).await;
    assert_eq!(s["lost"], 0, "{s}");
    assert!(tv
        .person
        .told
        .lock()
        .unwrap()
        .iter()
        .any(|t| t == "Song | Band (Spotify)"));
    if !every.kept() {
        return false;
    }
    assert!(s["audio_latency_ms"].as_u64().unwrap() <= 40, "{s}");
    true
}

/// Raw PCM sound only: listed after Opus (first with --prefer-pcm), played without a decoder or OpusHead, and the
/// frames that never came counted as lost (the playout conceals them: playout.rs's own tests).
#[tokio::test(flavor = "multi_thread")]
async fn raw_pcm_sound_plays_and_is_listed() {
    timed("raw PCM", raw_pcm_take).await;
}

async fn raw_pcm_take() -> bool {
    let mut kept = true;
    for prefer in [false, true] {
        let mut tv = tv_with(None, prefer).await;
        let me = Laptop::new();
        let mut c = pair(&mut tv, &me).await;
        c.send(json!({"t": "hello", "v": 1, "id": "x", "name": "x", "probe": true}))
            .await;
        let w = c.until("welcome").await;
        let sound: Vec<&str> = w["hw"]["audio"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c.as_str())
            .collect();
        let want: &[&str] = match (player::plays_opus(), prefer) {
            (false, _) => &["audio/pcm"],
            (true, false) => &["audio/opus", "audio/pcm"],
            (true, true) => &["audio/pcm", "audio/opus"],
        };
        assert_eq!(sound, want, "{w}");
        assert!(w["modes"].as_array().unwrap().iter().any(|m| m == "audio"));
        if prefer {
            continue;
        }
        c.send(json!({"t": "start", "mode": "audio",
            "audio": {"codec": "audio/pcm", "rate": 48000, "channels": 2, "frame_ms": 5}}))
            .await;
        let ready = c.until("ready").await;
        let mut audio = Media::new(&ready, "audio_port");
        let mut every = Pace::every(Duration::from_millis(5));
        for n in 0..400u32 {
            every.tick().await;
            let frame: Vec<u8> = (0..960u32).map(|i| ((i + n) % 251) as u8).collect();
            if n % 100 == 50 {
                audio.skip(); // never sent: lost
                continue;
            }
            audio.send(KIND_AUDIO, 0, &frame);
        }
        let s = stats_until(&mut c, |s| {
            s["audio_decoded"].as_u64() > Some(50) && s["lost"].as_u64() >= Some(3)
        })
        .await;
        assert_eq!(s["decoder"], "pcm", "{s}");
        assert!(s["lost"].as_u64() <= Some(4), "{s}");
        kept &= every.kept();
        if kept {
            assert!(s["audio_latency_ms"].as_u64().unwrap() <= 40, "{s}");
        }
    }
    kept
}

impl Channel {
    /// Asks again for the welcome (a probe on the same connection) and says whether sound only is offered.
    async fn recv_welcome_modes_has_audio(&mut self) -> bool {
        self.send(json!({"t": "hello", "v": 1, "id": "x", "name": "x", "probe": true}))
            .await;
        let w = self.until("welcome").await;
        w["modes"].as_array().unwrap().iter().any(|m| m == "audio")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_sender_waits_for_allow_and_its_media_is_not_sealed() {
    if !has(&["opusdec"]) {
        return;
    }
    let tv = tv(Some(Answer::Allow)).await;
    let mut c = Channel::plain(tv.running.plain_port).await;
    c.hello(0, false).await;
    let w = c.recv().await.unwrap();
    assert_eq!(
        (w["t"].as_str(), w["v"].as_u64()),
        (Some("welcome"), Some(0))
    );
    assert_eq!(w["tls_port"], tv.running.tls_port, "where the TLS port is");
    luch_proto::schema::assert_valid("welcome", &w);
    // Allowed by the person (the test's answer comes at once): start goes through, without a key.
    tokio::time::sleep(Duration::from_millis(100)).await;
    c.send(json!({"t": "start", "mode": "audio", "audio": {"codec": "audio/opus", "rate": 48000, "channels": 2}}))
        .await;
    let ready = c.until("ready").await;
    assert!(
        ready.get("key").is_none() && ready.get("crypt").is_none(),
        "{ready}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plain_sender_denied_or_with_nobody_to_ask_is_refused() {
    for answer in [Some(Answer::Deny), None] {
        let tv = tv(answer).await;
        let mut c = Channel::plain(tv.running.plain_port).await;
        c.hello(0, false).await;
        assert_eq!(c.recv().await.unwrap()["t"], "welcome");
        let no = c.recv().await.unwrap();
        assert_eq!(no["code"], "not_allowed", "{answer:?}: {no}");
        assert!(c.recv().await.is_none(), "{answer:?}: then closed");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_but_hello_and_pings_before_a_plain_sender_is_let_in() {
    let tv = tv(None).await;
    let mut c = Channel::plain(tv.running.plain_port).await;
    c.send(json!({"t": "start", "mode": "audio"})).await;
    let no = c.recv().await.unwrap();
    assert_eq!(
        (no["code"].as_str(), no["for"].as_str()),
        (Some("not_allowed"), Some("start"))
    );
    c.send(json!({"t": "ping", "n": 7})).await;
    assert_eq!(c.recv().await.unwrap(), json!({"t": "pong", "n": 7}));
}
