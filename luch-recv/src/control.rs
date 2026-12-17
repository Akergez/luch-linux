//! The control channel (PROTOCOL.md 3 and 3a) on its two ports. TLS (v1): every sender shows a certificate; a paired
//! one is let in at once, an unknown one pairs with the code shown on this computer. Plain (v0, older senders): the
//! welcome at once, but nothing else until the person allows that connection here (or `--allow` lets every plain
//! sender in). Then `start` runs one session at a time (`session.rs`).

use crate::{
    desktop::{Answer, Prompt},
    gate::{now_ms, Gate, Verdict},
    media::{self, Media},
    session::{self, line, Out, Session},
    tls,
};
use luch_proto::crypt::{
    self, commitment, hex, unhex, Fingerprint, DIGITS, NONCE, RECEIVER, SENDER,
};
use luch_proto::msg::{Display, Hardware, Limits, Message, Welcome};
use serde_json::{json, Value};
use std::{
    io,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering},
        Arc, Mutex, Weak,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::{
        mpsc::{unbounded_channel, UnboundedReceiver},
        Notify,
    },
    time::timeout,
};

/// How long a question waits for its answer, and the person has to type the code on the sender.
pub const ASK: Duration = Duration::from_secs(60);
pub const CODE: Duration = Duration::from_secs(120);
const IDLE: Duration = Duration::from_secs(30);
const PING: Duration = Duration::from_secs(10);
/// What anyone may send before being let in.
const FREE: &[&str] = &["hello", "ping", "pong", "bye", "error"];

/// The receiver as every connection sees it.
pub struct Receiver {
    pub id: String,
    pub name: String,
    pub tls: Option<tls::Identity>,
    /// The TLS port, once listening (0: none, older senders only).
    pub tls_port: AtomicU16,
    pub gate: Mutex<Gate>,
    pub prompt: Arc<dyn Prompt>,
    /// Lets senders without encryption in without asking (`--allow`).
    pub allow_plain: bool,
    pub media: Arc<dyn Media>,
    /// What the hardware can do, for the welcome (PROTOCOL.md 5).
    pub caps: Welcome,
    current: Mutex<Option<Current>>,
    conns: AtomicU64,
    /// Where a session's "no picture" words go up, one session's at a time (PROTOCOL.md 4).
    no_picture: Arc<crate::no_picture::Slot>,
}

/// The session on screen, and whose it is.
struct Current {
    conn: u64,
    sender_id: String,
    sender: String,
    slot: Weak<Mutex<Option<Session>>>,
    out: Out,
}

impl Receiver {
    pub fn new(
        id: String,
        name: String,
        tls: Option<tls::Identity>,
        gate: Gate,
        prompt: Arc<dyn Prompt>,
        allow_plain: bool,
        media: Arc<dyn Media>,
    ) -> Receiver {
        Receiver {
            id,
            name,
            tls,
            tls_port: AtomicU16::new(0),
            gate: Mutex::new(gate),
            prompt,
            allow_plain,
            caps: caps_of(&media.decoders(), &media.sound(), media.display()),
            media,
            current: Mutex::new(None),
            conns: AtomicU64::new(0),
            no_picture: Arc::default(),
        }
    }

    fn welcome(&self, secure: bool) -> Value {
        let about = self.media.about();
        Welcome {
            // v1 over TLS; an older sender on the plain port hears v0 and where the TLS port is.
            v: if secure {
                luch_proto::VERSION_TLS
            } else {
                luch_proto::VERSION
            },
            tls_port: Some(self.tls_port.load(Ordering::Relaxed)),
            id: self.id.clone(),
            name: self.name.clone(),
            model: Some(about.model),
            max: Some(format!("{}x{}", about.max.0, about.max.1)),
            // The picture's window drives the sender when its person allows it (PROTOCOL.md 4i); sealed over TLS.
            // A media without a window to take keys in (an OBS source) says nothing of input.
            input: about
                .input
                .then(|| crate::input::CAPTURES.map(String::from).to_vec()),
            touch_points: about.input.then_some(crate::input::TOUCH_POINTS),
            input_sealed: (about.input && secure).then_some(true),
            ..self.caps.clone()
        }
        .to_value()
    }

    /// Whether a session runs now that is not this connection's.
    fn busy_elsewhere(&self, conn: u64) -> Option<(String, String)> {
        let cur = self.current.lock().unwrap();
        let c = cur.as_ref()?;
        let alive = c
            .slot
            .upgrade()
            .is_some_and(|s| s.lock().unwrap().as_ref().is_some_and(Session::alive));
        (alive && c.conn != conn).then(|| (c.sender_id.clone(), c.sender.clone()))
    }

    fn playing(&self) -> bool {
        self.busy_elsewhere(u64::MAX).is_some()
    }

    /// Ends the session on another connection, which is told `replaced`.
    fn replace_current(&self, conn: u64) {
        let old = self.current.lock().unwrap().take();
        if let Some(c) = old.filter(|c| c.conn != conn) {
            if let Some(slot) = c.slot.upgrade() {
                let s = slot.lock().unwrap().take();
                drop(s);
            }
            let _ = c.out.send(line(
                json!({"t": "stop", "by": "receiver", "reason": "replaced"}),
            ));
        }
    }
}

/// The welcome's account of a computer with these decoders that plays `sound` (hw.audio, best first).
fn caps_of(
    dec: &[media::Decoder],
    sound: &[&str],
    display: Option<(u32, u32, Option<u32>)>,
) -> Welcome {
    let (video, bench) = media::announce(dec);
    let (current, refresh) = match display {
        Some((w, h, Some(hz))) => (Some(format!("{w}x{h}@{hz}")), Some(hz)),
        Some((w, h, None)) => (Some(format!("{w}x{h}")), None),
        None => (None, None),
    };
    Welcome {
        // Every codec it decodes, on the processor too: a sender that has nothing better still gets a picture.
        decoders: Some(dec.iter().map(|d| d.mime.to_string()).collect()),
        // Sound only too: PCM needs no decoder.
        modes: Some(vec!["mirror".into(), "audio".into()]),
        hw: Some(Hardware {
            video: Some(video),
            audio: Some(sound.iter().map(|s| s.to_string()).collect()),
            audio_red: Some(true),
            display: Some(Display {
                kind: Some("desktop".into()),
                current,
                refresh,
                ..Default::default()
            }),
            ..Default::default()
        }),
        // A nominal figure, not a measurement (luchd shows it only with the `audio_lag` limit): on a good network the
        // playout holds a packet 12 to 14 ms (p50; p99 15 to 17, docs/audio.md), the sound card's buffer about 10 more.
        // The stats' audio_latency_ms is the one measured. (The Windows receiver says 30.)
        limits: Some(Limits {
            audio_latency_ms: Some(25),
            limits: Some(Vec::new()),
        }),
        bench: Some(bench),
        ..Default::default()
    }
}

pub async fn serve_plain(listener: TcpListener, rx: Arc<Receiver>) {
    loop {
        match listener.accept().await {
            Ok((sock, peer)) => {
                let rx = rx.clone();
                tokio::spawn(async move {
                    let local = match prepare(&sock) {
                        Ok(l) => l,
                        Err(e) => return eprintln!("[luch-recv] {peer}: {e}"),
                    };
                    handle(sock, canonical(peer), local, None, rx).await;
                });
            }
            Err(e) => {
                eprintln!("[luch-recv] accept: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

pub async fn serve_tls(listener: TcpListener, rx: Arc<Receiver>) {
    let Some(acceptor) = rx.tls.as_ref().map(|t| t.acceptor.clone()) else {
        return;
    };
    loop {
        match listener.accept().await {
            Ok((sock, peer)) => {
                let (rx, acceptor) = (rx.clone(), acceptor.clone());
                tokio::spawn(async move {
                    let local = match prepare(&sock) {
                        Ok(l) => l,
                        Err(e) => return eprintln!("[luch-recv] {peer}: {e}"),
                    };
                    // A client that never finishes the handshake does not keep a task.
                    let tls = match timeout(Duration::from_secs(5), acceptor.accept(sock)).await {
                        Ok(Ok(t)) => t,
                        Ok(Err(e)) => return eprintln!("[luch-recv] {peer}: TLS: {e}"),
                        Err(_) => return eprintln!("[luch-recv] {peer}: TLS handshake timed out"),
                    };
                    match tls::peer_fp(&tls) {
                        Ok(fp) => handle(tls, canonical(peer), local, Some(fp), rx).await,
                        Err(e) => eprintln!("[luch-recv] {peer}: {e}"),
                    }
                });
            }
            Err(e) => {
                eprintln!("[luch-recv] accept: {e}");
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
    }
}

/// The address the sender reached this computer at; the connection is pinned to its interface (section 2) so that
/// a VPN's default route never carries the answers.
fn prepare(sock: &TcpStream) -> io::Result<SocketAddr> {
    sock.set_nodelay(true)?;
    let local = canonical(sock.local_addr()?);
    let scope = match local {
        SocketAddr::V6(a) => a.scope_id(),
        SocketAddr::V4(_) => 0,
    };
    if let Some(dev) = session::ifname_at(local.ip(), scope).filter(|n| n != "lo") {
        let _ = socket2::SockRef::from(sock).bind_device(Some(dev.as_bytes()));
    }
    Ok(local)
}

/// A dual-stack socket's address of an IPv4 peer (`::ffff:a.b.c.d`) as the IPv4 one (PROTOCOL.md 2); an IPv6 one as
/// it is, its scope id kept.
pub fn canonical(a: SocketAddr) -> SocketAddr {
    match a {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            None => a,
        },
        v4 => v4,
    }
}

/// Lines from the sender, read by a task of their own so that waiting for them can be given up at any point.
type Lines = UnboundedReceiver<Result<Value, String>>;

fn read_lines<R: AsyncRead + Unpin + Send + 'static>(r: R) -> Lines {
    let (tx, rx) = unbounded_channel();
    tokio::spawn(async move {
        let mut rd = BufReader::new(r);
        loop {
            let mut buf = Vec::new();
            match (&mut rd)
                .take(luch_proto::MAX_LINE as u64 + 1)
                .read_until(b'\n', &mut buf)
                .await
            {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if buf.trim_ascii().is_empty() {
                continue;
            }
            if !buf.ends_with(b"\n") && buf.len() > luch_proto::MAX_LINE {
                let _ = tx.send(Err("line too long".into()));
                break;
            }
            if !buf.ends_with(b"\n") {
                buf.push(b'\n');
            }
            let v = luch_proto::control::parse_line(&buf).map_err(|e| e.to_string());
            if tx.send(v).is_err() {
                break;
            }
        }
    });
    rx
}

/// One connection, plain (`fp` None) or TLS with the sender's certificate.
async fn handle<S>(
    stream: S,
    peer: SocketAddr,
    local: SocketAddr,
    fp: Option<Fingerprint>,
    rx: Arc<Receiver>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let conn = rx.conns.fetch_add(1, Ordering::Relaxed);
    let (r, mut w) = tokio::io::split(stream);
    let mut lines = read_lines(r);
    let (out, mut outq) = unbounded_channel::<String>();
    let writer = tokio::spawn(async move {
        while let Some(l) = outq.recv().await {
            if w.write_all(l.as_bytes()).await.is_err() || w.flush().await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    let mut c = Conn {
        rx: rx.clone(),
        conn,
        peer,
        local,
        fp,
        out: out.clone(),
        id: None,
        name: peer.ip().to_string(),
        allowed: Arc::new(AtomicBool::new(false)),
        close: Arc::new(Notify::new()),
        session: Arc::new(Mutex::new(None)),
        wants_input: false,
        asking: None,
        shown: None,
    };
    c.serve(&mut lines).await;
    if let Some(a) = c.asking.take() {
        a.abort();
    }
    // Our session goes with the connection, and so does our claim on the screen.
    let s = c.session.lock().unwrap().take();
    drop(s);
    {
        let mut cur = rx.current.lock().unwrap();
        if cur.as_ref().is_some_and(|x| x.conn == conn) {
            *cur = None;
        }
    }
    let name = c.name.clone();
    drop(c);
    drop(out);
    // What is still queued (a refusal, a last stop) goes out before the connection closes.
    let _ = timeout(Duration::from_secs(2), writer).await;
    eprintln!("[luch-recv] {name} disconnected");
}

struct Conn {
    rx: Arc<Receiver>,
    conn: u64,
    peer: SocketAddr,
    local: SocketAddr,
    fp: Option<Fingerprint>,
    out: Out,
    id: Option<String>,
    name: String,
    /// Let in: paired (TLS), or allowed here (plain). Set by the question's task.
    allowed: Arc<AtomicBool>,
    /// Ends the connection from elsewhere (a Deny for a plain sender).
    close: Arc<Notify>,
    session: Arc<Mutex<Option<Session>>>,
    /// The sender's hello wants "input": the window may ask to control it.
    wants_input: bool,
    /// The question about a plain sender, while it is up.
    asking: Option<tokio::task::JoinHandle<()>>,
    /// The start of this connection's session, while it runs: a later one says what changed.
    shown: Option<Value>,
}

/// What a start shows, as the log says it: `video/avc 1920x1080`, or `sound only`.
fn showing(start: &Value) -> String {
    match start.get("video") {
        Some(v) => format!(
            "{} {}x{}",
            v["codec"].as_str().unwrap_or("?"),
            v["width"],
            v["height"]
        ),
        None => "sound only".into(),
    }
}

/// The log's line of a start after the first on one connection (PROTOCOL.md 4, "A later start"): the sender changed
/// its encoder (one refused or broke) or its size, and the decoder was made again for it.
fn again_line(sender: &str, before: &Value, now: &Value) -> String {
    format!(
        "[luch-recv] {sender}: start again in this session: {} -> {}; decoder reopened",
        showing(before),
        showing(now)
    )
}

/// What a refused sender is told (section 3a), and how long it should wait.
fn refusal(reason: &str, retry_ms: u64) -> Value {
    let mut m = json!({"t": "pair_refused", "reason": reason});
    if retry_ms > 0 {
        m["retry_s"] = json!(retry_ms.div_ceil(1000));
    }
    m
}

/// Ends the question `check` allowed when it goes, however it goes.
struct PromptEnd(Arc<Receiver>);

impl Drop for PromptEnd {
    fn drop(&mut self) {
        self.0.gate.lock().unwrap().prompt_ended();
    }
}

enum Next {
    Line(Value),
    /// A line that is not JSON, or too long.
    Bad,
    Gone,
}

impl Conn {
    fn send(&self, v: Value) {
        let _ = self.out.send(line(v));
    }

    fn ip(&self) -> String {
        self.peer.ip().to_string()
    }

    /// What the gate counts this sender's address by (luch_proto::addr::peer_key).
    fn peer_key(&self) -> String {
        luch_proto::addr::peer_key(self.peer.ip())
    }

    /// The next line, answering pings on the way; Gone after 30 s of silence, or when the sender left.
    async fn next(&self, lines: &mut Lines, wait: Duration) -> Next {
        match timeout(wait, lines.recv()).await {
            Ok(Some(Ok(v))) => Next::Line(v),
            Ok(Some(Err(_))) => Next::Bad,
            Ok(None) | Err(_) => Next::Gone,
        }
    }

    async fn serve(&mut self, lines: &mut Lines) {
        let mut pings = 0u64;
        let mut quiet = Duration::ZERO;
        loop {
            let msg = tokio::select! {
                m = timeout(PING, lines.recv()) => m,
                _ = self.close.notified() => return,
            };
            let v = match msg {
                Err(_) => {
                    quiet += PING;
                    if quiet >= IDLE {
                        return;
                    }
                    pings += 1;
                    self.send(json!({"t": "ping", "n": pings}));
                    continue;
                }
                Ok(None) => return,
                Ok(Some(Err(e))) => {
                    if e.contains("too long") {
                        return;
                    }
                    self.send(json!({"t": "error", "code": "bad_json"}));
                    continue;
                }
                Ok(Some(Ok(v))) => v,
            };
            quiet = Duration::ZERO;
            let t = v["t"].as_str().unwrap_or("").to_string();
            if !FREE.contains(&t.as_str()) && !self.allowed.load(Ordering::Relaxed) {
                self.send(json!({"t": "error", "code": "not_allowed", "for": t,
                    "detail": "allow it on this computer first"}));
                continue;
            }
            match t.as_str() {
                "hello" => {
                    if !self.hello(&v, lines).await {
                        return;
                    }
                }
                "ping" => self.send(json!({"t": "pong", "n": v["n"]})),
                "pong" | "error" => {}
                "bye" => return,
                "sender_stats" => {
                    if std::env::var_os("LUCH_RECV_DEBUG").is_some() {
                        eprintln!("[luch-recv] sender: {v}");
                    }
                    if let Some(s) = self.session.lock().unwrap().as_ref() {
                        s.sender_stats(&v);
                    }
                }
                "start" => self.start(&v).await,
                "stop" => {
                    let s = self.session.lock().unwrap().take();
                    drop(s);
                }
                "now_playing" => self.now_playing(&v),
                "input" => {
                    if let Some(s) = self.session.lock().unwrap().as_ref() {
                        s.input(&v);
                    }
                }
                other => self.send(json!({"t": "error", "code": "unknown", "for": other})),
            }
        }
    }

    /// The hello: a probe is answered and forgotten; otherwise the sender is let in, paired, or asked about. False:
    /// refused, the connection closes.
    async fn hello(&mut self, v: &Value, lines: &mut Lines) -> bool {
        let secure = self.fp.is_some();
        if v["probe"].as_bool() == Some(true) {
            let mut w = self.rx.welcome(secure);
            w["probe"] = json!(true);
            self.send(w);
            return true;
        }
        if self.id.is_some() {
            return true; // one hello per connection
        }
        self.id = Some(v["id"].as_str().unwrap_or(&self.ip()).to_string());
        self.wants_input = v["want"]
            .as_array()
            .is_some_and(|w| w.iter().any(|x| x == "input"));
        self.name = v["name"]
            .as_str()
            .filter(|n| !n.trim().is_empty())
            .map(|n| n.chars().take(64).collect())
            .unwrap_or_else(|| self.ip());
        // Senders are named after people: kept out of crash reports.
        luch_proto::crash::private(&self.name);
        eprintln!(
            "[luch-recv] hello from {} {} app={}{}",
            self.name,
            self.peer.ip(),
            v["app"].as_str().unwrap_or("?"),
            if secure { " (TLS)" } else { " (plain)" }
        );
        if let Some(fp) = self.fp {
            let pair = v["pair"].as_bool() == Some(true);
            if !self.admit(fp, pair, lines).await {
                return false;
            }
            self.send(self.rx.welcome(true));
            self.allowed.store(true, Ordering::Relaxed);
            return true;
        }
        // An older sender: the welcome as before, then the person decides here.
        self.send(self.rx.welcome(false));
        self.ask_plain();
        true
    }

    /// A sender without TLS cannot pair: each of its connections is allowed here, or by `--allow`.
    fn ask_plain(&mut self) {
        // Bans count a global IPv6 sender by its /64 (PROTOCOL.md 2): it has the whole of it.
        let (rx, ip, name) = (self.rx.clone(), self.peer_key(), self.name.clone());
        if rx.allow_plain {
            eprintln!("[luch-recv] {name} {ip} without encryption: let in (--allow)");
            self.allowed.store(true, Ordering::Relaxed);
            return;
        }
        let now = now_ms();
        let verdict = rx.gate.lock().unwrap().check(None, &ip, now);
        if verdict != Verdict::Prompt {
            let wait = rx.gate.lock().unwrap().retry_ms(None, &ip, now);
            eprintln!("[luch-recv] {name} {ip} without encryption, not asked: {verdict:?}");
            self.send(json!({"t": "error", "code": "not_allowed", "detail": if verdict == Verdict::Banned {
                format!("refused on this computer; try again in {} min", wait.div_ceil(60_000))
            } else {
                format!("this computer is asking about someone else; try again in {} s", wait.div_ceil(1000))
            }}));
            self.close.notify_one();
            return;
        }
        let guard = PromptEnd(rx.clone());
        let Some(mut asked) = rx.prompt.ask(&name, "wants to connect without encryption") else {
            drop(guard);
            eprintln!(
                "[luch-recv] {name} {ip} connected without encryption and nobody is here to allow it: refused. \
                 A sender that pairs (TLS) shows a code instead; luch-recv --allow lets senders without encryption in"
            );
            self.send(json!({"t": "error", "code": "not_allowed",
                "detail": "nobody can allow it on this computer; pair over TLS instead"}));
            self.close.notify_one();
            return;
        };
        let (allowed, close, out) = (self.allowed.clone(), self.close.clone(), self.out.clone());
        self.asking = Some(tokio::spawn(async move {
            let _guard = guard;
            let a = timeout(ASK, asked.answers.recv()).await;
            drop(asked);
            let why = match a {
                Ok(Some(Answer::Allow)) => {
                    eprintln!("[luch-recv] {name} {ip} without encryption: allowed here");
                    allowed.store(true, Ordering::Relaxed);
                    return;
                }
                Ok(Some(Answer::Deny)) => {
                    rx.gate.lock().unwrap().strike(None, &ip, now_ms());
                    "refused on this computer"
                }
                _ => "not allowed on this computer",
            };
            eprintln!("[luch-recv] {name} {ip} without encryption: {why}");
            let _ = out.send(line(
                json!({"t": "error", "code": "not_allowed", "detail": why}),
            ));
            close.notify_one();
        }));
    }

    /// A TLS sender's way in: paired, or asked about here and paired with the code shown. False: refused (and told).
    /// `pair`: the sender asked to pair (it has no pin for this receiver), so it pairs again even if known here: a
    /// welcome alone would be refused by it, and it could not get in until it was forgotten here.
    async fn admit(&mut self, fp: Fingerprint, pair: bool, lines: &mut Lines) -> bool {
        let rx = self.rx.clone();
        let (fph, ip, name) = (hex(&fp), self.peer_key(), self.name.clone());
        let now = now_ms();
        let verdict = if pair {
            rx.gate.lock().unwrap().check_pairing(&fph, &ip, now)
        } else {
            rx.gate.lock().unwrap().check(Some(&fph), &ip, now)
        };
        match verdict {
            Verdict::Paired => return true,
            Verdict::Banned | Verdict::Busy => {
                let wait = rx.gate.lock().unwrap().retry_ms(Some(&fph), &ip, now);
                eprintln!("[luch-recv] pairing from {name} {ip} not asked: {verdict:?}");
                let reason = if verdict == Verdict::Banned {
                    "banned"
                } else {
                    "busy"
                };
                self.send(refusal(reason, wait));
                return false;
            }
            Verdict::Prompt => {}
        }
        let _guard = PromptEnd(rx.clone());
        let Some(code) = crypt::new_code() else {
            self.send(refusal("busy", 0));
            return false;
        };
        let code_str = String::from_utf8_lossy(&code).to_string();
        // Something plays: a stranger cannot flash a code over it; Allow first, then the code.
        if rx.playing() {
            if let Some(mut asked) = rx.prompt.ask(&name, "wants to pair with this computer") {
                self.send(json!({"t": "pair", "step": "allow"}));
                let answer = tokio::select! {
                    a = timeout(ASK, asked.answers.recv()) => a.ok().flatten(),
                    _ = sender_left(lines) => return false,
                };
                match answer {
                    Some(Answer::Allow) => {}
                    Some(Answer::Deny) => {
                        rx.gate.lock().unwrap().strike(Some(&fph), &ip, now_ms());
                        self.send(refusal("denied", 0));
                        return false;
                    }
                    Some(Answer::Dismissed) => {
                        self.send(refusal("dismissed", 0));
                        return false;
                    }
                    None => {
                        self.send(refusal("timeout", 0));
                        return false;
                    }
                }
            }
        }
        let mut shown = rx.prompt.code(&name, &code_str);
        self.send(json!({"t": "pair", "step": "code", "digits": DIGITS}));
        let me = rx.tls.as_ref().map(|t| t.fp).unwrap_or_default();
        let result = tokio::select! {
            r = self.rounds(lines, &code, &fp, &me) => r,
            a = shown.answers.recv() => match a {
                Some(Answer::Deny) => {
                    rx.gate.lock().unwrap().strike(Some(&fph), &ip, now_ms());
                    self.send(refusal("denied", 0));
                    return false;
                }
                _ => {
                    self.send(refusal("dismissed", 0));
                    return false;
                }
            },
        };
        drop(shown);
        match result {
            Ok(true) => {
                let id = self.id.clone().unwrap_or_default();
                rx.gate.lock().unwrap().pair(&fph, &id, &name, now_ms());
                self.send(json!({"t": "paired"}));
                rx.prompt.tell("paired", &format!("Paired with {name}"), "");
                true
            }
            Ok(false) => {
                let now = now_ms();
                let mut g = rx.gate.lock().unwrap();
                g.strike(Some(&fph), &ip, now);
                // The question is over, so what the sender is told to wait is only a ban's.
                g.prompt_ended();
                let wait = g.retry_ms(Some(&fph), &ip, now);
                drop(g);
                eprintln!("[luch-recv] pairing with {name} {ip}: wrong code");
                self.send(refusal("wrong_code", wait));
                false
            }
            Err(Some(why)) => {
                eprintln!("[luch-recv] pairing with {name} {ip}: {why}");
                self.send(refusal("timeout", 0));
                false
            }
            Err(None) => false,
        }
    }

    /// The code check, one round per digit, the sender committing and opening first (section 3a). Ok(false): a wrong
    /// code; Err(Some): too slow; Err(None): the sender left or broke the order.
    async fn rounds(
        &self,
        lines: &mut Lines,
        code: &[u8; DIGITS],
        sender: &Fingerprint,
        me: &Fingerprint,
    ) -> Result<bool, Option<String>> {
        for (round, &digit) in code.iter().enumerate() {
            // The first commitment comes once the person has typed the code; the rest follow at once.
            let wait = if round == 0 {
                CODE
            } else {
                Duration::from_secs(5)
            };
            let c = self.expect(lines, "pair_commit", round, wait).await?;
            let nonce = crypt::random::<NONCE>().ok_or(None)?;
            let mine = commitment(RECEIVER, round, digit, &nonce, sender, me);
            self.send(json!({"t": "pair_commit", "round": round, "c": hex(&mine)}));
            let o = self
                .expect(lines, "pair_open", round, Duration::from_secs(5))
                .await?;
            let (Some(theirs), Some(n)) = (
                c["c"].as_str().and_then(unhex),
                o["n"].as_str().and_then(unhex),
            ) else {
                return Ok(false);
            };
            if n.len() != NONCE
                || commitment(SENDER, round, digit, &n, sender, me)[..] != theirs[..]
            {
                return Ok(false);
            }
            self.send(json!({"t": "pair_open", "round": round, "n": hex(&nonce)}));
        }
        Ok(true)
    }

    async fn expect(
        &self,
        lines: &mut Lines,
        t: &str,
        round: usize,
        wait: Duration,
    ) -> Result<Value, Option<String>> {
        loop {
            match self.next(lines, wait).await {
                Next::Line(v) => match v["t"].as_str().unwrap_or("") {
                    "ping" => self.send(json!({"t": "pong", "n": v["n"]})),
                    "pong" => {}
                    x if x == t && v["round"].as_u64() == Some(round as u64) => return Ok(v),
                    "bye" => return Err(None),
                    other => {
                        eprintln!("[luch-recv] pairing: expected {t} {round}, got {other}");
                        return Err(None);
                    }
                },
                Next::Bad => return Err(None),
                Next::Gone => {
                    return Err(Some(if round == 0 && t == "pair_commit" {
                        "nobody typed the code in time".into()
                    } else {
                        "the sender went quiet".into()
                    }))
                }
            }
        }
    }

    /// A mirroring or sound-only session from this connection (PROTOCOL.md 4, 4d).
    async fn start(&mut self, v: &Value) {
        let rx = self.rx.clone();
        let my_id = self.id.clone().unwrap_or_default();
        if let Some((other_id, other)) = rx.busy_elsewhere(self.conn) {
            // The same computer wants something else shown: the old show ends. Another one asks first.
            if other_id != my_id {
                let allowed = match rx.prompt.ask(
                    &self.name,
                    &format!("wants to show its screen instead of {other}"),
                ) {
                    Some(mut asked) => matches!(
                        timeout(ASK, asked.answers.recv()).await,
                        Ok(Some(Answer::Allow))
                    ),
                    None => false,
                };
                if !allowed {
                    self.send(json!({"t": "error", "code": "busy", "for": "start",
                        "detail": format!("{other} is showing its screen here")}));
                    return;
                }
            }
            rx.replace_current(self.conn);
        }
        // Another quality, or the screen switched: this connection's own session makes way.
        let old = self.session.lock().unwrap().take();
        let before = old.is_some().then(|| self.shown.take()).flatten();
        drop(old);
        let key = if self.fp.is_some() {
            match crypt::random::<{ crypt::KEY }>() {
                Some(k) => Some(k),
                None => {
                    self.send(json!({"t": "error", "code": "start_failed", "detail": "no randomness for a key"}));
                    return;
                }
            }
        } else {
            None
        };
        let params = session::Params {
            out: self.out.clone(),
            sender: self.name.clone(),
            peer: self.peer.ip(),
            local: if self.local.ip().is_unspecified() {
                IpAddr::from([0, 0, 0, 0])
            } else {
                self.local.ip()
            },
            scope: match self.local {
                SocketAddr::V6(a) => a.scope_id(),
                SocketAddr::V4(_) => 0,
            },
            key,
            media: rx.media.clone(),
            wants_input: self.wants_input && rx.media.about().input,
            prompt: rx.prompt.clone(),
            no_picture: rx.no_picture.clone(),
        };
        let msg = v.clone();
        // GStreamer's pipelines start on a thread that may block for a moment.
        let started = tokio::task::spawn_blocking(move || Session::start(&msg, params))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match started {
            Ok(s) => {
                let mut ready =
                    json!({"t": "ready", "video_port": s.video_port, "audio_port": s.audio_port});
                if let Some(k) = key {
                    use base64::Engine;
                    ready["crypt"] = json!("aes-128-gcm");
                    ready["key"] = json!(base64::engine::general_purpose::STANDARD.encode(k));
                }
                self.send(ready);
                if v["mode"].as_str() != Some("audio") {
                    self.send(json!({"t": "keyframe"}));
                }
                if let Some(before) = &before {
                    eprintln!("{}", again_line(&self.name, before, v));
                }
                self.shown = Some(v.clone());
                *self.session.lock().unwrap() = Some(s);
                *rx.current.lock().unwrap() = Some(Current {
                    conn: self.conn,
                    sender_id: my_id,
                    sender: self.name.clone(),
                    slot: Arc::downgrade(&self.session),
                    out: self.out.clone(),
                });
            }
            Err(e) => {
                eprintln!("[luch-recv] {}: cannot start: {e}", self.name);
                luch_proto::crash::error("session", &format!("cannot start: {e}"));
                self.send(json!({"t": "error", "code": "start_failed", "detail": e}));
            }
        }
    }

    /// What the sender's player plays (section 4d), from the sender of the running session only.
    fn now_playing(&self, v: &Value) {
        if !self
            .session
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(Session::alive)
        {
            return;
        }
        let f = |k: &str| v[k].as_str().filter(|s| !s.trim().is_empty());
        let Some(title) = f("title") else { return };
        let mut body = [f("artist"), f("album")]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(" \u{2014} ");
        if let Some(app) = f("app") {
            body = if body.is_empty() {
                app.to_string()
            } else {
                format!("{body} ({app})")
            };
        }
        let state = v["state"].as_str().unwrap_or("playing");
        let summary = if state == "playing" {
            title.to_string()
        } else {
            format!("{title} ({state})")
        };
        self.rx.prompt.tell("now_playing", &summary, &body);
    }
}

/// Resolves when the sender gives up while a question is up: it left, said bye, or broke the line.
async fn sender_left(lines: &mut Lines) {
    loop {
        match lines.recv().await {
            Some(Ok(v)) if v["t"] != "bye" => continue,
            _ => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoder(mime: &'static str, hardware: bool, max: Option<(u32, u32)>) -> media::Decoder {
        media::Decoder {
            mime,
            name: format!("{}dec", &mime[6..]),
            hardware,
            max,
            ten_bit: false,
        }
    }

    /// What this computer says of itself is a welcome by protocol/schema, whatever it decodes and plays.
    #[test]
    fn the_welcomes_account_of_this_computer_is_the_schemas() {
        use luch_proto::session::{AV1, AVC, HEVC};
        for (dec, sound) in [
            (
                vec![
                    decoder(AVC, true, Some((4096, 4096))),
                    decoder(HEVC, true, None),
                    decoder(AV1, false, None),
                ],
                vec![media::OPUS, media::PCM],
            ),
            (vec![decoder(AVC, false, None)], vec![media::PCM]),
            (vec![], vec![media::PCM, media::OPUS]),
        ] {
            for secure in [false, true] {
                let w = Welcome {
                    v: u32::from(secure),
                    id: "9e8d7c6b-5a49-4382-9170-6f5e4d3c2b1a".into(),
                    name: "Linux Laptop".into(),
                    input_sealed: secure.then_some(true),
                    ..caps_of(&dec, &sound, None)
                };
                luch_proto::schema::assert_valid("welcome", &w.to_value());
            }
        }
    }

    #[test]
    fn refusals_carry_their_wait_in_whole_seconds() {
        assert_eq!(
            refusal("banned", 3_500_001),
            json!({"t": "pair_refused", "reason": "banned", "retry_s": 3501})
        );
        assert_eq!(
            refusal("denied", 0),
            json!({"t": "pair_refused", "reason": "denied"})
        );
    }

    #[test]
    fn the_codes_shown_read_in_halves() {
        assert_eq!(crate::desktop::spaced("042117"), "042 117");
    }

    /// A start after the first on the same connection: the sender changed its encoder or size (PROTOCOL.md 4), and
    /// the log says from what to what.
    #[test]
    fn a_later_start_says_what_changed() {
        let av1 =
            json!({"t": "start", "video": {"codec": "video/av01", "width": 1920, "height": 1080}});
        let avc =
            json!({"t": "start", "video": {"codec": "video/avc", "width": 1920, "height": 1080}});
        assert_eq!(
            again_line("Linux Laptop", &av1, &avc),
            "[luch-recv] Linux Laptop: start again in this session: video/av01 1920x1080 -> video/avc 1920x1080; \
             decoder reopened"
        );
        let sound = json!({"t": "start", "mode": "audio", "audio": {"codec": "audio/opus"}});
        assert_eq!(
            again_line("Linux Laptop", &sound, &avc),
            "[luch-recv] Linux Laptop: start again in this session: sound only -> video/avc 1920x1080; \
             decoder reopened"
        );
    }
}
