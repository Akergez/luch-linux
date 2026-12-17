//! luchd — Luch v0 sender daemon: announces `_luchsrc._tcp`, browses `_luch._tcp`
//! receivers via Avahi's D-Bus API, keeps control channels, mirrors the screen, exposes dev.luch.Luch1.
//! TVs without Luch (DLNA renderers, Chromecasts) are found too and play cast media (tv.rs).

/// luchd's own `eprintln!`, in every module below: the line goes to stderr as std's does, and the last ones are kept
/// for the automatic reports (log.rs).
macro_rules! eprintln {
    () => {
        $crate::log::line(String::new())
    };
    ($($arg:tt)*) => {
        $crate::log::line(format!($($arg)*))
    };
}

mod airplay;
mod asks;
mod cast;
mod conv;
mod desktop;
mod direct;
mod discovery;
mod display;
mod enc;
mod find;
mod in_step;
mod input;
mod ladder;
mod latency;
mod levels;
mod limits;
mod log;
mod mirror;
mod modes;
mod moving;
mod mpris;
mod nav;
mod notes;
mod p2p;
mod pair;
mod present;
mod problem;
mod quiet;
mod reach;
mod report_send;
mod reports;
mod show;
#[cfg(test)]
mod sound_path;
mod sync;
mod tray;
mod tv;
mod update;
mod volume;
mod wake;
mod web_auth;
mod web_tls;
mod x11;

use std::{collections::HashMap, error::Error, io, net::SocketAddr, sync::Arc, time::Duration};

use futures_util::{SinkExt, StreamExt};
use luch_proto::{self as p, ReceiverRow};
use mirror::Cmd;
use serde_json::{json, Value};
use tokio::{
    io::{
        AsyncBufRead, AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt,
        BufReader,
    },
    net::TcpSocket,
    sync::{broadcast, mpsc, oneshot, Mutex},
    time::{timeout, Instant},
};
use tokio_tungstenite::{accept_async, tungstenite::Message, WebSocketStream};
use zbus::{
    fdo, interface, message::Type as MsgType, object_server::SignalEmitter,
    zvariant::OwnedObjectPath, Connection, MatchRule, MessageStream,
};

const AVAHI: &str = "org.freedesktop.Avahi";
const AVAHI_SERVER: &str = "org.freedesktop.Avahi.Server";
const AVAHI_IF_UNSPEC: i32 = -1;
const AVAHI_PROTO_INET: i32 = 0;
const AVAHI_PROTO_INET6: i32 = 1;
/// Both families: mDNS over IPv4 and IPv6, A and AAAA records (PROTOCOL.md 1a, 2).
const AVAHI_PROTO_UNSPEC: i32 = -1;
const PING_EVERY: Duration = Duration::from_secs(1); // also the RTT sample rate
const DEAD_AFTER: Duration = Duration::from_secs(30);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Receiver {
    id: String,
    name: String,
    model: String,
    address: String,
    /// The other addresses worth trying when `address` does not answer, in order (luch_proto::addr::order): a
    /// receiver that announces an address it does not listen on is still reached (PROTOCOL.md 2).
    others: Vec<String>,
    ifname: String,
    ifindex: i32,
    port: u16,
    /// The TLS port from the TXT "tls" (protocol v1, pairing), 0 for an older receiver.
    tls_port: u16,
    service: String, // Avahi instance name, for ItemRemove
}

/// A live control channel: commands to it, receiver messages (ready, keyframe, stop, ...) from it.
#[derive(Clone)]
struct Conn {
    cmd: mpsc::Sender<Cmd>,
    events: broadcast::Sender<Value>,
    /// Web receiver only: media frames (header + data) to its websocket writer task.
    media: Option<mirror::WebMedia>,
    /// This machine's and the receiver's address on the control connection: what a receiver fetches cast files from,
    /// and whom they are served to. None for the web receiver.
    addrs: Option<(std::net::IpAddr, std::net::IpAddr)>,
}

/// A show waiting on the TV for its screen (`screen_not_shown`).
#[derive(Clone, Debug)]
struct Wait {
    /// The desktop notification saying so, 0 when none could be shown.
    note: u32,
    /// Tells this wait from a later one of the same receiver (the timer of `open_app`, a notification answered late).
    gen: u64,
    /// What waits: "media", "photo", "doc" or "open_app".
    kind: String,
}

/// How long an app opened on the TV may wait for its screen: the protocol has no stop for `open_app`, so luchd gives
/// up by itself, as the receiver does for the others after its minute.
const APP_WAIT: Duration = if cfg!(test) {
    Duration::from_millis(400)
} else {
    Duration::from_secs(70)
};

/// MediaState's answer: the media's last state, else a show waiting for the TV's screen, else nothing.
fn waiting_state(playing: Option<&Value>, waiting: Option<&Wait>) -> Value {
    match (playing, waiting) {
        (Some(p), _) => p.clone(),
        (None, Some(w)) => json!({"state": "waiting", "reason": "screen_not_shown", "for": w.kind}),
        (None, None) => json!({}),
    }
}

#[derive(Default)]
struct State {
    found: HashMap<String, Receiver>,
    conns: HashMap<String, Conn>,
    mirrors: HashMap<String, mpsc::Sender<mirror::Ctl>>, // id -> its session (every member of a group: the group's)
    stats: HashMap<String, mirror::Stats>,               // id -> live mirroring stats
    last_stats: HashMap<String, Value>, // id -> the numbers its last session ended with, for Report
    welcomes: HashMap<String, Value>,   // id -> last welcome (hw passport, decoder bench)
    codec: HashMap<String, String>, // id -> "auto" | "avc" | "hevc" | "av1": a person's choice of the video codec
    audio: HashMap<String, String>, // id -> "auto" | "on" | "off" | "sync": a person's choice of the sound
    playing: HashMap<String, Value>, // id -> last media_state of what it plays for us (PROTOCOL.md 4b)
    /// id -> the local file it plays for us, for a converted retry when it says it cannot decode it (conv.rs).
    converts: HashMap<String, Retry>,
    volumes: HashMap<String, Value>, // id -> the receiver's last {"level","muted"} (PROTOCOL.md 4e)
    /// id (a way to a TV) -> its volume and battery for the menus (levels.rs, PROTOCOL.md 4e).
    levels: HashMap<String, levels::Levels>,
    /// id (a way to a TV) -> what it shows (show.rs, PROTOCOL.md 4o), kept as its levels are.
    shows: HashMap<String, show::Show>,
    /// This computer's hello id: a show of its own is said to be "from this device".
    own_id: String,
    /// Ways whose short query for levels is under way.
    asking: std::collections::HashSet<String>,
    /// Ways by when their short query was last made, answered or not: none is asked twice within 5 s.
    asked: HashMap<String, std::time::Instant>,
    /// Ways by when their levels were last heard (a welcome, a pushed line, an answer): a failed query keeps them
    /// for 2 minutes from then.
    heard: HashMap<String, std::time::Instant>,
    docs: HashMap<String, (u64, u64)>, // id -> (page, pages) of the document it shows for us (4g)
    /// Receivers holding a photo or a document of ours: they send no `media_state` for those.
    stills: std::collections::HashSet<String>,
    /// Receivers we stopped: a report still on its way is no longer news, until the next media_ready.
    stopped: std::collections::HashSet<String>,
    /// Receivers' media_go waiting for the browser's other episode (nav.rs).
    nav_waits: nav::Waits,
    /// Receivers that answered media_nav with "unknown" (older ones): no more of it.
    no_nav: std::collections::HashSet<String>,
    /// Receivers that answered now_playing with "unknown" (older than PROTOCOL.md 4d, LUCH-45): no more of it.
    no_now_playing: std::collections::HashSet<String>,
    /// Who cast to each receiver last, under which id (nav.rs): its MediaGo goes to that caller alone, and only that
    /// caller's SetNav and NavFailed count.
    casters: nav::Casters,
    /// Receivers whose show waits for its screen (`screen_not_shown`): id -> the desktop notification saying so
    /// (0 when none could be shown), taken away by the late ready or the stop.
    waiting: HashMap<String, Wait>,
    /// Receivers asking for pairing: where the code typed here goes, and the state for Pairing (JSON).
    codes: HashMap<String, mpsc::Sender<CodeTyped>>,
    pairing: HashMap<String, Value>,
    /// Miracast sinks that turned down a plain invitation: they ask for a PIN each time (MS-MICE's secure way).
    mice_pin: std::collections::HashSet<String>,
    /// A sink's 7250 connection with its PIN proved, waiting for the Mirror it was asked for (MS-MICE gives it two
    /// minutes from the connection).
    mice_ready: HashMap<String, (Instant, tv::wfd::mice::Mice)>,
    /// Receivers connected over TLS (pinned), for Info.
    secure: std::collections::HashSet<String>,
    /// Browsers waiting for this computer's confirmation (web receiver): request id -> what it is (for WebClients)
    /// and the way back for ApproveWeb.
    web_waiting: HashMap<String, (Value, oneshot::Sender<bool>)>,
    web_limits: web_auth::Limits,
    /// TVs asking for this screen whose question is up (asks.rs, PROTOCOL.md 4n): receiver id -> what it is (for
    /// ScreenAsks) and the way back for AnswerScreenAsk.
    screen_asks: HashMap<String, (Value, oneshot::Sender<luch_proto::screen_ask::Person>)>,
    /// Paired TVs whose person is reporting a problem there (PROTOCOL.md 6d), newest last: {id, name, report,
    /// number, time}, for TvReports.
    tv_reports: Vec<Value>,
    /// id -> how it was found: "mdns", "scan", "ble", "sound", "qr", "manual" (PROTOCOL.md 1).
    via: HashMap<String, std::collections::BTreeSet<&'static str>>,
    /// id -> its Bluetooth signal strength in dBm, when it was heard: the nearest is listed first.
    rssi: HashMap<String, i16>,
    /// id -> the one-time pairing token its QR code or sound gave, for the next hello.
    tokens: HashMap<String, String>,
    /// id -> how its running session captures ("fast", "monitor", ...), for the latency lab's QR code.
    sources: HashMap<String, String>,
    /// The latency lab, while it is on (docs/latency-lab.md).
    lab: Option<latency::Lab>,
    /// id -> the id of the group it plays in (PROTOCOL.md 4k), for every member.
    groups: HashMap<String, String>,
    /// id -> the streams of its Cast Streaming session (a TV with Cast mirroring), for SetPlayoutDelay.
    casts: HashMap<String, tv::cast_stream::Media>,
    /// AirPlay devices playing this computer's sound: where their session takes volume and stop (airplay/).
    airplay: HashMap<String, AirAsks>,
    /// AirPlay devices showing a code: their pairing, waiting for it (Pair).
    airplay_codes: HashMap<String, airplay::session::PendingCode>,
    /// AirPlay devices asking for their code or password: when they asked (`airplay_ask`), which lets the question
    /// go when its time is up; a newer ask's time replaces it.
    airplay_asked: HashMap<String, Instant>,
    /// AirPlay devices that locked pair-setup out after wrong codes: until when nothing is sent to them
    /// (`airplay_gate`), as long as the TV said (LUCH-6K, LUCH-5J).
    airplay_locked: HashMap<String, Instant>,
    /// AirPlay devices that showed a code in this run: a later try goes straight to its code (no transient pairing
    /// first, which such a TV may count as a wrong code), and a Pair with nothing pending never goes as a password.
    airplay_pin: std::collections::HashSet<String>,
    /// AirPlay devices being paired with or connected to right now (`airplay_gate` to `airplay_done`, and a typed code
    /// while the TV checks it): a second try meanwhile goes nowhere, or the TV would show a second code.
    airplay_trying: std::collections::HashSet<String>,
    /// mDNS's receivers that did not answer the last check (`check_mdns`). A TV switched off says no goodbye, and
    /// Avahi keeps it until its record expires, over an hour for Android's: listed as on, it could not be turned on.
    silent: std::collections::HashSet<String>,
    /// What this computer cast and still plays, by the id it plays under: what a move casts again (moving.rs).
    own: HashMap<String, moving::Own>,
    /// Rows whose show is being moved now: one move at a time each.
    moving: std::collections::HashSet<String>,
}

/// A receiver's TLS port: its TXT `tls`, else its last welcome's `tls_port`; 0 for one older than pairing.
fn tls_port_of(s: &State, r: &Receiver) -> u16 {
    match r.tls_port {
        0 => s
            .welcomes
            .get(&r.id)
            .and_then(|w| w["tls_port"].as_u64())
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(0),
        p => p,
    }
}

/// This computer's own show on a TV's row that may move (PROTOCOL.md 4p), and the id it runs under: a mirror or
/// this computer's sound alone (not a group's), else media it cast that has not ended.
fn own_show(s: &State, g: &tv::Group) -> Option<(&'static str, String)> {
    let ways = || g.ways.iter().map(|w| &w.id);
    let mirror = ways().find(|id| s.mirrors.contains_key(*id) && !s.groups.contains_key(*id));
    if let Some(id) = mirror {
        let kind = if s.sources.get(id).is_some_and(|x| x == "audio") {
            "audio"
        } else {
            "mirror"
        };
        return Some((kind, id.clone()));
    }
    ways()
        .find(|id| s.own.contains_key(*id) && moving::plays(id))
        .map(|id| ("media", id.clone()))
}

/// Whether a row holds a show of this computer's (a mirror, a group's member, media it cast that plays): a move there
/// would end it, so the row is no place to move to.
fn holds_ours(s: &State, g: &tv::Group) -> bool {
    g.ways.iter().any(|w| {
        s.mirrors.contains_key(&w.id)
            || s.groups.contains_key(&w.id)
            || (s.own.contains_key(&w.id) && moving::plays(&w.id))
    })
}

/// The rows left out of a show's "Move to" (moving::left_out), by row id, with why.
fn left_out(s: &State, groups: &[tv::Group], kind: &str) -> Vec<(String, &'static str)> {
    groups
        .iter()
        .filter_map(|g| {
            Some((
                g.ways[0].id.clone(),
                moving::left_out(kind, g, holds_ours(s, g))?,
            ))
        })
        .collect()
}

/// The entries under a row's "Move to" for its show of `kind`.
fn move_targets(
    s: &State,
    groups: &[tv::Group],
    kind: &str,
    row: &str,
) -> Vec<luch_proto::handover::Item> {
    let skip: Vec<String> = left_out(s, groups, kind)
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    moving::targets(kind, row, &moving::tvs(groups, &s.welcomes), &skip)
}

/// Whether a found receiver is listed: not one of mDNS's that stopped answering, unless a channel to it is open.
fn listed(s: &State, r: &Receiver) -> bool {
    !s.silent.contains(&r.id) || s.conns.contains_key(&r.id)
}

/// Asks each receiver mDNS found, but those connected now, with a connection to its port, all at once (a second
/// at most); those that do not answer are left out of the list until they do. True if that set changed.
async fn check_mdns(st: &Shared) -> bool {
    let asked: Vec<Receiver> = {
        let s = st.lock().await;
        s.found
            .values()
            .filter(|r| !r.service.is_empty() && !s.conns.contains_key(&r.id))
            .cloned()
            .collect()
    };
    // Any of its addresses (PROTOCOL.md 2): one it announced but does not listen on hides nothing.
    let answered = futures_util::future::join_all(asked.iter().map(answers_any)).await;
    let quiet: Vec<(String, String)> = asked
        .into_iter()
        .zip(answered)
        .filter(|(_, ok)| !ok)
        .map(|(r, _)| (r.id, r.name))
        .collect();
    let ids: std::collections::HashSet<String> = quiet.iter().map(|q| q.0.clone()).collect();
    let mut s = st.lock().await;
    if s.silent == ids {
        return false;
    }
    let names: Vec<&str> = quiet.iter().map(|q| q.1.as_str()).collect();
    eprintln!(
        "[luchd] find: not answering: {}",
        if names.is_empty() {
            "none".into()
        } else {
            names.join(", ")
        }
    );
    s.silent = ids;
    true
}

async fn m_name(st: &Shared, id: &str) -> String {
    receiver_name(&*st.lock().await, id)
}

/// A receiver's name for a message, its id when it is not on the list.
fn receiver_name(s: &State, id: &str) -> String {
    s.found
        .get(id)
        .map_or_else(|| id.to_string(), |r| r.name.clone())
}

/// A member left its group (removed, or by itself) while the group plays on: it is free again. Only when it still
/// belongs to this session, which it may have left long ago for another.
async fn forget_member(st: &Shared, id: &str, session: &mpsc::Sender<mirror::Ctl>) {
    let mut s = st.lock().await;
    if s.mirrors.get(id).is_some_and(|c| c.same_channel(session)) {
        s.mirrors.remove(id);
        s.groups.remove(id);
        s.stats.remove(id);
        s.sources.remove(id);
        s.airplay.remove(id);
    }
}

/// The code a person typed for a receiver, and where Pair's answer goes (the welcome, or why not).
type CodeTyped = (Vec<u8>, PairReply);
type PairReply = oneshot::Sender<Result<String, String>>;
type Shared = Arc<Mutex<State>>;

/// One fake BlueZ on the test bus at a time: the tests that make one share its well-known name.
#[cfg(test)]
pub(crate) static FAKE_BLUEZ: Mutex<()> = Mutex::const_new(());

/// Lists a receiver found another way than mDNS (find.rs). One already listed keeps its entry; what is new is
/// how it was found and how strong its signal is.
async fn found(
    st: &Shared,
    conn: &Connection,
    r: Receiver,
    via: &'static str,
    rssi: Option<i16>,
    token: Option<String>,
) {
    if discovery::is_own(&r.id) {
        return;
    }
    let mut s = st.lock().await;
    let fresh = !s.found.contains_key(&r.id);
    let id = r.id.clone();
    if fresh {
        eprintln!(
            "[luchd] found ({via}): {} id={} {}:{} via {}",
            r.name, r.id, r.address, r.port, r.ifname
        );
        s.found.insert(id.clone(), r);
    }
    let new_way = s.via.entry(id.clone()).or_default().insert(via);
    let stronger = rssi.is_some_and(|x| s.rssi.insert(id.clone(), x) != Some(x));
    if let Some(t) = token {
        s.tokens.insert(id, t);
    }
    drop(s);
    if fresh || new_way || stronger {
        changed(conn).await;
    }
}

/// AddReceiver's answer for the receiver that answered (`id`): its id in the list, where it may be listed under
/// another address it was found at first (a client tells by the list); this computer's own receiver is never listed.
fn listed_as(s: &mut State, reached: &Receiver, own: bool) -> Result<(String, bool), String> {
    let id = reached.id.as_str();
    if own {
        return Err(format!(
            "that is this computer's own receiver ({id}, luch-recv): it is not listed to show on, it would show the \
             screen inside itself"
        ));
    }
    let Some(r) = s.found.get(id) else {
        return Err(format!("receiver {id} answered, then went from the list"));
    };
    if listed(s, r) {
        return Ok((id.to_string(), false));
    }
    // Left out as not answering at its last check. A TV just switched on answers where it is listed: listed again.
    // One that answered elsewhere is mDNS's, whose record of the address it left shows and connections go by: said
    // plainly, its entry left to mDNS.
    // Kept with a zone when link-local (fe80::1%wlan0): the same address all the same.
    let ip = |a: &str| luch_proto::addr::Host::parse(a).map(|h| h.ip);
    if ip(&r.address) != ip(&reached.address) || r.port != reached.port {
        return Err(format!(
            "{} answered at {}:{}, but mDNS has it at {}:{}, where it does not answer now: shows go by mDNS's \
             address, so it stays out of the list until mDNS has the new one",
            r.name, reached.address, reached.port, r.address, r.port
        ));
    }
    s.silent.remove(id);
    Ok((id.to_string(), true))
}

async fn find_progress(conn: &Connection, json: &str) {
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::find_progress(&e, json).await;
    }
}

/// Whether something accepts TCP at `address:port` within a second: tells a receiver that is on from one Avahi
/// still lists after it went to standby.
async fn answers(address: &str, port: u16) -> bool {
    tokio::time::timeout(
        Duration::from_secs(1),
        tokio::net::TcpStream::connect((address, port)),
    )
    .await
    .is_ok_and(|c| c.is_ok())
}

/// Whether something accepts TCP at any of `r`'s addresses within a second (`answers`, raced: reach::race).
async fn answers_any(r: &Receiver) -> bool {
    let targets: Vec<SocketAddr> = std::iter::once(&r.address)
        .chain(&r.others)
        .filter_map(|a| at(a, r.port).ok())
        .collect();
    tokio::time::timeout(
        Duration::from_secs(1),
        reach::race(
            &targets,
            reach::PROBE_NEXT_AFTER,
            tokio::net::TcpStream::connect,
        ),
    )
    .await
    .is_ok_and(|c| c.is_ok())
}

#[derive(Clone)]
struct Luch {
    st: Shared,
    sender_id: String,
    host: String,
    discovery: discovery::Discovery,
    /// This computer's certificate for TLS receivers; None if it could not be made (then older receivers only).
    ident: Option<Arc<pair::Identity>>,
    finder: find::Finder,
    tvs: Arc<tv::Tvs>,
    http: reqwest::Client,
    /// The latest release and what an update is doing (update.rs).
    upd: Updates,
}

type Updates = Arc<std::sync::Mutex<update::Status>>;

type AirAsks = mpsc::Sender<(
    airplay::session::Ask,
    oneshot::Sender<Result<Value, String>>,
)>;

#[interface(name = "dev.luch.Luch1")]
impl Luch {
    /// One row per TV: a Luch receiver, or a TV without Luch (its kind is in `Devices`). `connected` is a control
    /// channel to a Luch receiver, or something a TV plays for us.
    async fn receivers(&self) -> Vec<ReceiverRow> {
        let groups = self.groups().await;
        let st = self.st.lock().await;
        let mut rows = Vec::new();
        for g in groups {
            let w = &g.ways[0];
            let playing = self.tvs.with(&w.id, |_| ()).await.is_some();
            rows.push((
                w.id.clone(),
                w.name.clone(),
                w.model.clone(),
                w.address.clone(),
                w.ifname.clone(),
                w.port,
                st.conns.contains_key(&w.id) || playing,
                st.mirrors.contains_key(&w.id),
            ));
        }
        // Heard over Bluetooth: the strongest signal, the nearest TV, first; then by name.
        rows.sort_by_cached_key(|r| {
            let rssi = st.rssi.get(&r.0).copied().unwrap_or(i16::MIN);
            (std::cmp::Reverse(rssi), r.1.to_lowercase(), r.0.clone())
        });
        rows
    }

    /// Every TV as JSON, one per row of `Receivers`: `id`, `name`, `model`, `address`, `kind` ("luch", "cast",
    /// "dlna", "miracast": the way luchd uses; a Miracast TV heard only over Wi-Fi Direct has "p2p:<its address>"), `can` (what that way does: "mirror", "media", "photo", "doc", "apps",
    /// "volume", "subs", "rate"), `control_ms` (about how long a command takes to show) and `transports`, every
    /// way to that TV, best first, as {kind, id, can, control_ms}; `screen_ms` where the screen shows seconds late
    /// (DLNA's live video, tv::screen_ms), on the row when its mirroring takes that way and on that way.
    async fn devices(&self) -> String {
        let groups = self.groups().await;
        let s = self.st.lock().await;
        let rows = groups.iter().map(|g| {
            let mut row = tv::describe(g);
            if let Some(l) = levels::of_row(&s, &g.ways) {
                row["levels"] = l;
            }
            if let Some(show) = levels::show_of_row(&s, &g.ways) {
                row["show"] = show;
            }
            // This computer's own show on it: the other TVs it may go to (PROTOCOL.md 4p, MoveShow).
            if let Some((kind, _)) = own_show(&s, g) {
                let items = move_targets(&s, &groups, kind, &g.ways[0].id);
                if !items.is_empty() {
                    row["move"] = moving::to_json(&items);
                }
            }
            row
        });
        Value::Array(rows.collect()).to_string()
    }

    /// Asks the TVs listed for their volume and battery (PROTOCOL.md 4e): a Luch receiver from 0.5 on with the short
    /// query, a Cast TV for its status, a DLNA renderer over RenderingControl; none this computer is connected or
    /// sending to, none asked in the last 5 s. Returns at once; each answer comes as LevelsChanged and in `Devices`'
    /// `levels`. A TV that does not answer within 1.5 s keeps what it had for 2 minutes from when it was last heard.
    async fn refresh_levels(&self, #[zbus(connection)] conn: &Connection) {
        tokio::spawn(levels::refresh(
            self.st.clone(),
            conn.clone(),
            self.tvs.clone(),
            self.http.clone(),
            self.ident.clone(),
            self.sender_id.clone(),
            self.host.clone(),
        ));
    }

    /// Starts an immediate Avahi rescan, a search for other TVs and, at most every 30 s, the automatic ladder (a
    /// sweep of the LAN, then Bluetooth); results arrive via ReceiversChanged, what is tried via FindProgress.
    async fn refresh(&self, #[zbus(connection)] conn: &Connection) {
        if let Some(s) = p2p::scout::get() {
            s.touch();
        }
        let (st, c) = (self.st.clone(), conn.clone());
        tokio::spawn(async move {
            if check_mdns(&st).await {
                changed(&c).await;
            }
        });
        self.discovery.refresh();
        self.tvs.refresh.notify_one();
        self.tvs.ask_mdns.notify_one();
        let _ = self.finder.start(conn, "auto", None).await;
    }

    /// Climbs the discovery ladder (PROTOCOL.md 1): "auto" (mDNS and a sweep of the LAN, then Bluetooth), "all"
    /// (then also the TV's sound through the microphone, its QR code through the camera, and which TVs offer a direct
    /// connection: only when the person asked), or some of "mdns,scan,ble,sound,qr,direct" at once. Progress comes as
    /// FindProgress.
    async fn find(
        &self,
        mode: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.tvs.ask_mdns.notify_one();
        let who = hdr.sender().map(|s| s.to_string());
        self.finder
            .start(conn, &mode, who.or(Some(String::new())))
            .await
            .map_err(fdo::Error::InvalidArgs)
    }

    /// A picker (the GNOME menu, luch-gui's window) opened or closed: while one is open, Miracast screens are
    /// searched for in short bursts (docs/wifi-direct.md, "Searching in the background"). Each caller counts once;
    /// one that leaves the bus counts as closed.
    async fn picker(&self, open: bool, #[zbus(header)] hdr: zbus::message::Header<'_>) {
        let who = hdr.sender().map(|s| s.to_string()).unwrap_or_default();
        if let Some(s) = p2p::scout::get() {
            if open {
                s.open(&who);
            } else {
                s.close(&who);
            }
        }
    }

    /// The last FindProgress (JSON).
    async fn find_status(&self) -> String {
        self.finder.status().await
    }

    /// Connects to a receiver straight over its own Wi-Fi Direct network (PROTOCOL.md, "direct"), for when no network
    /// joins this computer and the TV: over Bluetooth the TV is asked (its person allows it, or pairs), this computer
    /// leaves its Wi-Fi for the TV's network while the session lasts and comes back after. Only on a person's request.
    /// `key`: "" for the nearest TV offering it, else the start of its id or its name (DirectOffers). Returns at once
    /// with {"leaves": the Wi-Fi network it leaves, or null}; the steps come as DirectChanged.
    async fn direct(
        &self,
        key: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let ctx = direct::Ctx {
            st: self.st.clone(),
            sender_id: self.sender_id.clone(),
            host: self.host.clone(),
            ident: self.ident.clone(),
        };
        direct::start(ctx, conn, &key)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// Ends the session over a TV's network and goes back to the Wi-Fi network before; says what it did.
    async fn direct_off(&self, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        direct::off(&self.st, conn)
            .await
            .map_err(fdo::Error::Failed)
    }

    /// Where a direct connection stands (JSON, as DirectChanged).
    async fn direct_status(&self) -> String {
        direct::status().to_string()
    }

    /// The TVs heard over Bluetooth lately that offer a direct connection, nearest first, and the Wi-Fi network this
    /// computer would leave: {"offers":[{"key","name","rssi"}],"leaves":"<name>"|null}.
    async fn direct_offers(&self) -> String {
        direct::offered().await.to_string()
    }

    /// Wi-Fi Direct on this computer, for Miracast TVs (docs/wifi-direct.md): {"caps": {"find", "connect" (what does
    /// it, or null), "concurrency" (whether the Wi-Fi keeps its network meanwhile), "reasons" (why it cannot, in
    /// words), "hints"}, "up": the group's interface or null, "sinks": the TVs heard lately with their WFD IE}.
    async fn wifi_direct(&self) -> String {
        p2p::status().await.to_string()
    }

    /// How each listed receiver was found, and its Bluetooth signal: {"<id>":{"via":["mdns","ble"],"rssi":-48}}.
    async fn discovered(&self) -> String {
        let st = self.st.lock().await;
        let all: serde_json::Map<String, Value> = st
            .found
            .values()
            .filter(|r| listed(&st, r))
            .map(|r| &r.id)
            .map(|id| {
                let via: Vec<&str> = st
                    .via
                    .get(id)
                    .map(|v| v.iter().copied().collect())
                    .unwrap_or_default();
                (id.clone(), json!({"via": via, "rssi": st.rssi.get(id)}))
            })
            .collect();
        Value::Object(all).to_string()
    }

    /// Lists a receiver from what a person has: its QR link (luch://connect?...) or its address (host[:port]),
    /// checked with a hello. Returns its id.
    async fn add_receiver(
        &self,
        link: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let card = find::card::parse_link(&link).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!("not a receiver's link or address: {link}"))
        })?;
        let via = if link.trim().starts_with("luch://") {
            "qr"
        } else {
            "manual"
        };
        let ctx = find::Ctx {
            st: self.st.clone(),
            sender_id: self.sender_id.clone(),
            host: self.host.clone(),
            discovery: self.discovery.clone(),
        };
        let (_, reached) = find::reach_id(&ctx, conn, &card, via, None)
            .await
            .map_err(fdo::Error::Failed)?;
        let own = discovery::is_own(&reached.id);
        let (id, moved) =
            listed_as(&mut *self.st.lock().await, &reached, own).map_err(fdo::Error::Failed)?;
        if moved {
            changed(conn).await;
        }
        Ok(id)
    }

    /// Opens and keeps a control channel; returns the receiver's welcome as JSON. A receiver not paired yet answers
    /// with a code on its screen: this then fails with AccessDenied ("... asks for pairing ...") and the connection
    /// waits for the code (Pair), the state in Pairing and PairChanged.
    async fn connect(
        &self,
        id: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        {
            let st = self.st.lock().await;
            if st.conns.contains_key(&id) {
                return Err(fdo::Error::Failed(format!("already connected: {id}")));
            }
            if st.codes.contains_key(&id) {
                return Err(pairing_needed(&id, "the receiver", &st.pairing[&id]));
            }
            // A Miracast sink's PIN is asked for through Connect too (ask_pin), so it goes on below.
            if let Some(d) = self
                .tvs
                .device(&id)
                .filter(|d| d.kind != tv::Kind::Miracast)
            {
                return Err(fdo::Error::NotSupported(match d.kind {
                    tv::Kind::Cast => format!(
                        "{} has no Luch app: Mirror and Cast reach it without connecting",
                        d.name
                    ),
                    tv::Kind::AirPlay => format!(
                        "{} is an AirPlay device: Mirror (its screen, or `luchctl mirror {id} audio` for this \
                         computer's sound) and Cast reach it without connecting",
                        d.name
                    ),
                    _ => format!(
                        "{} has no Luch app: it plays what is cast to it, but cannot show this screen",
                        d.name
                    ),
                }));
            }
            // Over Wi-Fi Direct there is nothing to hold before the show: Mirror makes the group and the session.
            if let Some(s) = p2p::sightings::by_id(&id) {
                return Err(fdo::Error::NotSupported(format!(
                    "{} is reached over Wi-Fi Direct when it is mirrored to: Mirror it",
                    s.name
                )));
            }
            if !st.found.contains_key(&id) && self.tvs.device(&id).is_none() {
                return Err(fdo::Error::InvalidArgs(format!("unknown receiver: {id}")));
            }
        }
        // A Miracast sink has no channel to keep: connecting to it is proving the PIN it shows (`luchctl pair`).
        if let Some(d) = self.tvs.device(&id) {
            return Err(ask_pin(&self.st, conn, d, &self.host).await);
        }
        let r = self
            .discovery
            .receiver(id.clone())
            .await
            .map_err(fdo::Error::Failed)?;
        let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let pinned = pair::pinned_fp(&dir, &id);
        let ident = self.ident.as_deref().filter(|_| r.tls_port > 0);
        if ident.is_none() && pinned.is_some() {
            // Paired once, so it spoke TLS: a receiver at its name that does not is not let pass.
            return Err(fdo::Error::AccessDenied(format!(
                "{} was paired but now offers no encryption: refused (another device under its name, or an older \
                 Luch on it). `luchctl forget {id}` to use it unencrypted",
                r.name
            )));
        }
        // A token from the QR code or the sound is good for one hello only (PROTOCOL.md 1e).
        let token = self.st.lock().await.tokens.remove(&id);
        let mut r = r;
        let o = handshake(&mut r, &self.sender_id, &self.host, ident, pinned, token.as_deref())
            .await
            .map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    fdo::Error::AccessDenied(format!("{}: {e}. If it was reset or Luch was reinstalled on it, `luchctl forget {id}` and pair again", r.name))
                } else {
                    fdo::Error::Failed(format!("{} ({}%{}): {e}", r.name, r.address, r.ifname))
                }
            })?;
        // Reached at another of its addresses: that one is where it is listed and asked from now on.
        if let Some(f) = self.st.lock().await.found.get_mut(&id) {
            if f.address != r.address && f.others.contains(&r.address) {
                f.address = r.address.clone();
                f.others = r.others.clone();
            }
        }
        match o.first["t"].as_str().unwrap_or("") {
            "welcome" if ident.is_some() && pinned.is_none() => {
                Err(fdo::Error::AccessDenied(format!(
                    "{} let this computer in without pairing: not trusted, nothing sent",
                    r.name
                )))
            }
            "welcome" => {
                install(
                    &self.st,
                    conn,
                    r,
                    id,
                    o.first.clone(),
                    o.rd,
                    o.wr,
                    o.addrs,
                    ident.is_some(),
                )
                .await;
                Ok(o.first.to_string())
            }
            "pair" => {
                let (Some(theirs), Some(me)) = (o.receiver_fp, ident) else {
                    return Err(fdo::Error::Failed("pairing asked for without TLS".into()));
                };
                let (tx, rx) = mpsc::channel(1);
                let state = pair_state(&o.first, &r.name);
                {
                    let mut st = self.st.lock().await;
                    st.codes.insert(id.clone(), tx);
                    st.pairing.insert(id.clone(), state.clone());
                }
                pair_changed(conn, &id, &state).await;
                let err = pairing_needed(&id, &r.name, &state);
                tokio::spawn(pairing(
                    self.st.clone(),
                    conn.clone(),
                    r,
                    id,
                    o,
                    me.fp,
                    theirs,
                    dir,
                    rx,
                ));
                Err(err)
            }
            "pair_refused" => Err(fdo::Error::AccessDenied(pair::explain(
                &pair::refused(&o.first),
                &r.name,
            ))),
            _ => Err(fdo::Error::Failed(format!(
                "{}: expected welcome, got {}",
                r.name, o.first
            ))),
        }
    }

    /// The code shown on a receiver that asked for pairing (see Connect), as typed: six digits, spaces allowed; an
    /// AirPlay TV's code as many digits as it shows (4 to 8), or its password.
    /// Both sides then pin each other's certificate; returns the welcome. A wrong code ends this pairing: connect
    /// again for a new code.
    async fn pair(
        &self,
        id: String,
        code: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        if let Some(d) = self.tvs.device(&id).filter(|d| d.kind == tv::Kind::AirPlay) {
            return airplay_pair(&self.st, conn, &d, &code, &self.sender_id, &self.host).await;
        }
        // A Miracast sink's PIN is 8 digits; a Luch receiver's code 6.
        let pin = self
            .st
            .lock()
            .await
            .pairing
            .get(&id)
            .and_then(|v| v["digits"].as_u64())
            == Some(tv::wfd::mice::PIN_DIGITS as u64);
        let code = if pin {
            tv::wfd::mice::clean_pin(&code).map(String::into_bytes)
        } else {
            pair::clean_code(&code)
        }
        .map_err(fdo::Error::InvalidArgs)?;
        let (tx, step) = {
            let st = self.st.lock().await;
            (
                st.codes.get(&id).cloned(),
                st.pairing.get(&id).map(|v| v["step"].clone()),
            )
        };
        let tx = tx.ok_or_else(|| {
            fdo::Error::Failed(format!(
                "no pairing with {id} going on: connect to it first"
            ))
        })?;
        if step.as_ref().and_then(Value::as_str) != Some("code") {
            return Err(fdo::Error::Failed(
                "no code on the TV yet: allow the connection there first".into(),
            ));
        }
        let (rtx, rrx) = oneshot::channel();
        tx.send((code, rtx))
            .await
            .map_err(|_| fdo::Error::Failed("the pairing ended meanwhile".into()))?;
        timeout(Duration::from_secs(20), rrx)
            .await
            .map_err(|_| fdo::Error::Failed("the receiver did not finish pairing".into()))?
            .map_err(|_| fdo::Error::Failed("the pairing ended meanwhile".into()))?
            .map_err(fdo::Error::AccessDenied)
    }

    /// The person gave up an AirPlay TV's code (a dialog's Cancel): the code waits no more (pair-setup's connection
    /// closes, the TV takes it away; PairChanged "none") and the next show may ask for a new one. Nothing else is
    /// touched: a show running stays. Returns whether a code was waiting.
    async fn cancel_pair(&self, id: String, #[zbus(connection)] conn: &Connection) -> bool {
        airplay_give_up(&self.st, conn, &id).await
    }

    /// Where pairing with a receiver stands, as JSON: `step` "none", "allow" (waiting for the TV's allow), "code"
    /// (a code is on the TV: Pair), "paired" or "failed" (with `reason` in words), and `name`, `digits`; an AirPlay
    /// TV's "code" has `min_digits` and `max_digits` instead (its code is as long as the TV makes it), and "password"
    /// (`wrong`: the one typed was refused); its "code" has `wait_s` while the TV refuses tries (HomeKit's backoff):
    /// the code on its screen is checked after that. An AirPlay question is let go after AIRPLAY_ASK_FOR: "none".
    async fn pairing(&self, id: String) -> String {
        pairing_state(&*self.st.lock().await, &id).to_string()
    }

    /// The receivers this computer is paired with, as a JSON array of {id, name, fp, paired (unix time)}.
    async fn paired(&self) -> String {
        let dir = config_dir().ok();
        let all = dir.as_deref().map(pair::pinned).unwrap_or_default();
        let mut rows: Vec<Value> = all
            .into_iter()
            .map(|(id, mut v)| {
                v["id"] = json!(id);
                v
            })
            .chain(dir.as_deref().map(airplay::paired).unwrap_or_default())
            .collect();
        rows.sort_by_key(|v| v["name"].as_str().unwrap_or("").to_string());
        Value::Array(rows).to_string()
    }

    /// Forgets a receiver's pinned certificate: the next connection pairs again with a new code.
    async fn forget(&self, id: String) -> fdo::Result<()> {
        let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        // A TV forgotten is asked about from the start again once paired (PROTOCOL.md 4n).
        let _ = asks::forget(&dir, &id);
        if id.starts_with("airplay:") {
            return match airplay::forget(&dir, &id) {
                Ok(true) => Ok(()),
                Ok(false) => Err(fdo::Error::InvalidArgs(format!("not paired with {id}"))),
                Err(e) => Err(fdo::Error::Failed(e.to_string())),
            };
        }
        match pair::forget(&dir, &id) {
            Ok(true) => Ok(()),
            Ok(false) => Err(fdo::Error::InvalidArgs(format!("not paired with {id}"))),
            Err(e) => Err(fdo::Error::Failed(e.to_string())),
        }
    }

    /// Forgets a receiver Known lists (`id`): no longer offered to turn on, and what was noted about it (a TV
    /// noted for 30 pictures a second) is gone. Its pairing stays (Forget).
    async fn forget_known(&self, id: String) -> fdo::Result<()> {
        modes::forget(&id);
        match wake::forget(&id) {
            Ok(true) => Ok(()),
            Ok(false) => Err(fdo::Error::InvalidArgs(format!("{id} is not known"))),
            Err(e) => Err(fdo::Error::Failed(e)),
        }
    }

    async fn disconnect(&self, id: String) -> fdo::Result<()> {
        let c = self.st.lock().await.conns.get(&id).cloned();
        let c = c.ok_or_else(|| fdo::Error::InvalidArgs(format!("not connected: {id}")))?;
        let _ = c.cmd.send(Cmd::Bye).await;
        Ok(())
    }

    /// Mirror to a receiver (connecting first if needed). `source`:
    /// "fast" (full screen straight from KMS scanout via luch-kms, lowest latency),
    /// "monitor", "window" or "virtual" (a new GNOME virtual monitor, i.e. extend) via the
    /// screencast portal: its picker is shown the first time, later runs reuse a saved token.
    /// A TV with Google Cast and no Luch app mirrors the same way through Cast Streaming (docs/other-tvs.md).
    /// Returns once the session is set up; it then runs until StopMirror or the receiver stops it.
    async fn mirror(
        &self,
        id: String,
        source: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        if let Some(s) = p2p::scout::get() {
            s.touch();
        }
        let r = self.mirror_sized(id.clone(), source, 0, 0, conn).await;
        if let Err(e) = &r {
            eprintln!("[luchd] mirror {id}: {e}");
        }
        r
    }

    async fn mirror_sized(
        &self,
        id: String,
        source: String,
        width: u32,
        height: u32,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        if (width, height) != (0, 0)
            && (!(320..=7680).contains(&width)
                || !(240..=4320).contains(&height)
                || !width.is_multiple_of(2)
                || !height.is_multiple_of(2))
        {
            return Err(fdo::Error::InvalidArgs(format!(
                "bad size {width}x{height}"
            )));
        }
        // A TV without Luch mirrors the best way it has (tv::RANKING): Cast Streaming, then Miracast (MS-MICE on the
        // LAN, else Wi-Fi Direct), then AirPlay, and last DLNA's live MPEG-TS; a way picked by hand (named by its own
        // id) goes first. A Luch receiver at the same address wins over all of them.
        let groups = self.groups().await;
        let mut id = id;
        if let Some(g) = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id)) {
            let need = if source == "audio" { "audio" } else { "mirror" };
            let row = g.ways[0].id.clone();
            match tv::mirror_way(g, &id, need) {
                Some(w) if w.kind == tv::Kind::Luch => id = w.id.clone(),
                Some(w) if w.kind == tv::Kind::Cast => {
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    // A speaker group plays only what it fetches: the sound as a live stream. A speaker plays it
                    // through Cast Streaming's audio app (a fraction of a second behind), else the same way.
                    if let tv::Control::CastSpeaker { group } = d.control {
                        let live = |d| {
                            start_live_sound(
                                &self.st, conn, &self.tvs, &self.http, &row, d, &self.host,
                            )
                        };
                        if group || tv::live::without_cast_streaming(&d.id) {
                            return live(d).await;
                        }
                        return match start_cast_mirror(
                            &self.st,
                            conn,
                            &self.tvs,
                            &row,
                            d.clone(),
                            &source,
                            (width, height),
                        )
                        .await
                        {
                            Err(fdo::Error::Failed(e)) if tv::live::worth_the_live_stream(&e) => {
                                eprintln!("[luchd] {}: no Cast Streaming ({e}): sound as a live stream", d.name);
                                tv::live::refused_cast_streaming(&d.id);
                                live(d).await
                            }
                            r => r,
                        };
                    }
                    return start_cast_mirror(
                        &self.st,
                        conn,
                        &self.tvs,
                        &row,
                        d,
                        &source,
                        (width, height),
                    )
                    .await;
                }
                // MS-MICE when the TV is on the LAN (no radio change), else Wi-Fi Direct (`tv::group` orders them).
                Some(w) if w.kind == tv::Kind::Miracast => {
                    if w.over_p2p() {
                        return start_miracast_p2p(
                            &self.st, conn, &row, &w.id, &source, &self.host, None,
                        )
                        .await;
                    }
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    // The same TV over Wi-Fi Direct, unless MICE was named by hand: taken when MICE cannot reach
                    // the sink, never after a PIN asked for or a refusal (the TV answered).
                    let named = w.id == id && g.ways[0].id != id;
                    let other = g.ways.iter().find(|o| o.over_p2p()).filter(|_| !named);
                    return match start_miracast(&self.st, conn, &row, d, &source, &self.host).await {
                        Err(fdo::Error::Failed(why))
                            if other.is_some() && tv::wfd::mice::worth_another_way(&why) =>
                        {
                            eprintln!("[luchd] {why}: trying Wi-Fi Direct");
                            let other = other.unwrap();
                            start_miracast_p2p(
                                &self.st, conn, &row, &other.id, &source, &self.host, Some(why),
                            )
                            .await
                        }
                        r => r,
                    };
                }
                Some(w) if w.kind == tv::Kind::AirPlay => {
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    if source == "audio" {
                        return start_airplay(&self.st, conn, d, &self.sender_id, &self.host).await;
                    }
                    let cast = self.cast_way(&w.id).await;
                    wake_first(cast.as_ref(), &d.name).await;
                    return start_airplay_screen(
                        &self.st,
                        conn,
                        d,
                        &self.sender_id,
                        &self.host,
                        &source,
                        (width, height),
                        true,
                        cast,
                    )
                    .await;
                }
                // This computer's sound as a live stream the renderer fetches (tv/live.rs).
                Some(w) if w.kind == tv::Kind::Dlna && need == "audio" => {
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    return start_live_sound(
                        &self.st, conn, &self.tvs, &self.http, &row, d, &self.host,
                    )
                    .await;
                }
                // The last resort: the screen as a live MPEG-TS video the TV fetches, seconds late (tv/live_ts.rs).
                Some(w) if w.kind == tv::Kind::Dlna => {
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    let screen = DlnaScreen {
                        row: &row,
                        source: &source,
                        requested: (width, height),
                        host: &self.host,
                    };
                    return start_dlna_screen(&self.st, conn, &self.tvs, &self.http, d, screen)
                        .await;
                }
                _ => {
                    return Err(fdo::Error::NotSupported(format!(
                        "{} has no Luch app, Google Cast, Miracast or AirPlay to show this screen with: it plays \
                         what is cast to it",
                        g.ways[0].name
                    )))
                }
            }
        }
        if !self.st.lock().await.conns.contains_key(&id) {
            self.connect(id.clone(), conn).await?;
        }
        start_mirror(&self.st, conn, &id, &source, (width, height), None).await
    }

    /// Mirrors to several receivers in step (PROTOCOL.md 4k): `ids[0]` shows the picture, the others present what
    /// `roles` says ("video", "audio" or "both"; `roles[0]` is the first one's). `mode` "interactive" keeps the
    /// picture as fast as alone and lets the sound wait for it; "watch" gives everyone the same delay of at least 150
    /// ms, for rooms of speakers and walls of TVs. Every receiver must be connected and announce sync.
    async fn mirror_group(
        &self,
        ids: Vec<String>,
        roles: Vec<String>,
        source: String,
        mode: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        let mode = sync::Mode::parse(&mode).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!("mode must be interactive|watch, not {mode}"))
        })?;
        if ids.len() < 2 || ids.len() != roles.len() {
            return Err(fdo::Error::InvalidArgs(
                "two or more receivers, one role each".into(),
            ));
        }
        // AirPlay devices are speakers of it; the first Luch receiver leads (it shows the picture).
        let (mut luch, mut air) = (Vec::new(), Vec::new());
        for (id, role) in ids.into_iter().zip(roles) {
            match self.group_airplay(&id).await {
                Some(d) if air.iter().any(|a: &tv::Device| a.id == d.id) => {
                    return Err(fdo::Error::InvalidArgs(format!("{} twice", d.name)));
                }
                Some(d) => {
                    airplay_role(&d.name, &role)?;
                    air.push(d);
                }
                None => luch.push((id, role)),
            }
        }
        if luch.is_empty() {
            // AirPlay devices only: this computer leads the group (and plays in step with it when its sound is on).
            if source != "audio" {
                return Err(fdo::Error::NotSupported(
                    "a group of AirPlay devices only plays sound: source audio (a picture needs a Luch receiver in it)"
                        .into(),
                ));
            }
            return start_airplay_group(&self.st, conn, air, mode, &self.sender_id, &self.host)
                .await;
        }
        for (id, _) in &luch {
            if !self.st.lock().await.conns.contains_key(id) {
                self.connect(id.clone(), conn).await?;
            }
        }
        let mut speakers = Vec::new();
        for d in &air {
            // A session that does not open (pairing asked, refused) ends the others it opened: they are dropped.
            speakers.push(airplay_speaker(&self.st, conn, d, &self.sender_id, &self.host).await?);
        }
        let (first, role) = luch.remove(0);
        let group = GroupRequest {
            role,
            members: luch,
            mode,
            speakers,
        };
        start_mirror(&self.st, conn, &first, &source, (0, 0), Some(group)).await
    }

    /// Puts a receiver into a running group (PROTOCOL.md 4k): `member` names the group by any receiver in it. The
    /// receiver is connected when it is not (pairing as for any connection), gets the group's timeline and D, and
    /// starts from the group's next keyframe; D rises for everyone, once, if it needs more. `role` "" is the picture
    /// and its sound, or a speaker in a group of sound only.
    async fn add_to_group(
        &self,
        member: String,
        id: String,
        role: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        if !matches!(role.as_str(), "" | "video" | "audio" | "both") {
            return Err(fdo::Error::InvalidArgs(format!(
                "role video|audio|both, not {role}"
            )));
        }
        if let Some(d) = self.group_airplay(&id).await {
            return self.add_airplay(member, d, role, conn).await;
        }
        let ctl = {
            let s = self.st.lock().await;
            if !s.groups.contains_key(&member) {
                return Err(fdo::Error::InvalidArgs(format!(
                    "{member} is not playing in a group"
                )));
            }
            if s.mirrors.contains_key(&id) {
                return Err(fdo::Error::Failed(format!(
                    "{} is playing already: stop it first",
                    receiver_name(&s, &id)
                )));
            }
            s.mirrors[&member].clone()
        };
        if !self.st.lock().await.conns.contains_key(&id) {
            self.connect(id.clone(), conn).await?;
        }
        let (stats, source) = {
            let mut s = self.st.lock().await;
            let m = group_member(&s, &id, role)?;
            // Busy from now on: a second join of it, or a session of its own, is refused meanwhile.
            if s.mirrors.contains_key(&id) {
                return Err(fdo::Error::Failed(format!(
                    "{} is playing already: stop it first",
                    m.who.name
                )));
            }
            s.stills.remove(&id);
            s.mirrors.insert(id.clone(), ctl.clone());
            let (tx, rx) = tokio::sync::oneshot::channel();
            let _ = ctl.try_send(mirror::Ctl::Join(m, tx));
            let stats = s.stats.get(&member).cloned();
            let source = s.sources.get(&member).cloned();
            drop(s);
            let failed = match timeout(Duration::from_secs(10), rx).await {
                Ok(Ok(Ok(()))) => None,
                Ok(Ok(Err(e))) => Some(e),
                Ok(Err(_)) => Some("the group ended".to_string()),
                Err(_) => Some(format!("{} did not answer", m_name(&self.st, &id).await)),
            };
            if let Some(e) = failed {
                self.st.lock().await.mirrors.remove(&id);
                changed(conn).await;
                return Err(fdo::Error::Failed(e));
            }
            (stats, source)
        };
        {
            let mut s = self.st.lock().await;
            let gid = s.groups[&member].clone();
            s.groups.insert(id.clone(), gid);
            if let Some(stats) = stats {
                s.stats.insert(id.clone(), stats);
            }
            if let Some(source) = source {
                s.sources.insert(id.clone(), source);
            }
        }
        changed(conn).await;
        Ok(())
    }

    /// Takes a receiver out of the group it plays in: it stops, the others play on untouched; the last one out ends
    /// the group.
    async fn remove_from_group(
        &self,
        id: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        let ctl = {
            let s = self.st.lock().await;
            match (s.groups.contains_key(&id), s.mirrors.get(&id)) {
                (true, Some(c)) => c.clone(),
                _ => {
                    return Err(fdo::Error::InvalidArgs(format!(
                        "{} is not playing in a group",
                        receiver_name(&s, &id)
                    )))
                }
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        ctl.send(mirror::Ctl::Leave(id.clone(), tx))
            .await
            .map_err(|_| fdo::Error::Failed("the group ended".into()))?;
        match rx.await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => return Err(fdo::Error::Failed(e)),
            Err(_) => return Err(fdo::Error::Failed("the group ended".into())),
        }
        // At once, so that it can be added again right away (the session tells it too).
        forget_member(&self.st, &id, &ctl).await;
        changed(conn).await;
        Ok(())
    }

    /// A receiver's own correction in ms (positive = later), for the output route it uses now: the slider of a group.
    /// Saved, and applied at once when it is playing in a group.
    async fn set_offset(&self, id: String, ms: f64) -> fdo::Result<()> {
        if !(-1000.0..=1000.0).contains(&ms) {
            return Err(fdo::Error::InvalidArgs(format!(
                "offset {ms} ms is beyond ±1 s"
            )));
        }
        save_offset(&sync::offset_key(&id, &last_route(&id)), ms);
        if id == in_step::LOCAL_ID {
            // This computer, for the output it plays to now.
            in_step::offset_changed();
            return Ok(());
        }
        // In a group: the group applies it (an AirPlay device's delay, a receiver's offset message) and shows it.
        let group = {
            let s = self.st.lock().await;
            s.groups
                .contains_key(&id)
                .then(|| s.mirrors.get(&id).cloned())
                .flatten()
        };
        if let Some(ctl) = group {
            let _ = ctl.send(mirror::Ctl::Offset(id, ms)).await;
        } else if self.st.lock().await.conns.contains_key(&id)
            && self.st.lock().await.mirrors.contains_key(&id)
        {
            self.send_to(&id, json!({"t": "offset", "ms": ms})).await?;
        }
        Ok(())
    }

    /// Capture sources usable on this machine, best first (`fast`, `fast169`, `virtual`, `monitor`, `window`). An
    /// X11 desktop recorded by the X server (x11.rs) makes no second screen.
    async fn sources(&self) -> Vec<String> {
        let x11 = x11::route_here(false).await == x11::Route::X11;
        mirror::available_sources()
            .into_iter()
            .filter(|s| !(x11 && *s == "virtual"))
            .map(String::from)
            .collect()
    }

    /// What a show of the screen or a window can be given to show, as JSON (docs/dbus.md): `route` (`portal`: its
    /// dialog picks; `x11`: luchd records the X server, LUCH-44; `portal-then-x11`), and on the X11 route its
    /// `monitors` and `windows`, each with the `source` that shows it (`monitor:HDMI-1`, `window:0x3a00007`).
    async fn screens(&self) -> String {
        let route = x11::route_here(false).await;
        tokio::task::spawn_blocking(move || x11::screens(route))
            .await
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "{}".into())
    }

    /// The receiver's last `welcome` as JSON (decoders, `hw.display.modes`, `bench`), "{}" until
    /// the control channel has been opened once. Does not connect by itself.
    async fn capabilities(&self, id: String) -> String {
        if let Some(d) = self.tvs.device(&id) {
            return tv::capabilities(&d).to_string();
        }
        self.st
            .lock()
            .await
            .welcomes
            .get(&id)
            .map(|w| w.to_string())
            .unwrap_or_else(|| "{}".into())
    }

    /// Live mirroring numbers as JSON (sender side + the receiver's last stats), "{}" if idle.
    async fn stats(&self, id: String) -> String {
        let id = self.mirror_key(id).await;
        let s = self.st.lock().await.stats.get(&id).cloned();
        s.map(|s| s.lock().unwrap().to_string())
            .unwrap_or_else(|| "{}".into())
    }

    /// The video codec for the next show to a receiver: "auto" (AV1, else HEVC, else H.264: the most compact one
    /// both ends do in hardware that the receiver decodes about as fast, luch_proto::session::pick_codec), "av1",
    /// "hevc" or "avc" (used when both ends can, else auto). Saved per receiver.
    async fn set_codec(&self, id: String, codec: String) -> fdo::Result<()> {
        if !["auto", "avc", "hevc", "av1"].contains(&codec.as_str()) {
            return Err(fdo::Error::InvalidArgs(format!(
                "codec must be auto|avc|hevc|av1, not {codec}"
            )));
        }
        save_codec(&id, &codec);
        self.st.lock().await.codec.insert(id, codec);
        Ok(())
    }

    /// The saved choice for a receiver ("auto" when none).
    async fn get_codec(&self, id: String) -> String {
        match self.st.lock().await.codec.get(&id).cloned() {
            Some(c) => c,
            None => saved_codecs().remove(&id).unwrap_or_else(|| "auto".into()),
        }
    }

    /// The sound for the next show to a receiver: "auto" (with the picture held back to match where the receiver
    /// cannot make it short, Android 5 and 6; else as it comes), "on" (as it comes), "off" (picture only, the lowest
    /// latency) or "sync" (always held to match). Saved across restarts.
    async fn set_audio(&self, id: String, mode: String) -> fdo::Result<()> {
        if !limits::AUDIO_MODES.contains(&mode.as_str()) {
            return Err(fdo::Error::InvalidArgs(format!(
                "audio must be auto|on|off|sync, not {mode}"
            )));
        }
        save_choice("audio", &id, &mode);
        self.st.lock().await.audio.insert(id, mode);
        Ok(())
    }

    /// The saved sound choice for a receiver ("auto" when none).
    async fn get_audio(&self, id: String) -> String {
        audio_choice(&self.st, &id).await
    }

    /// What the next show to a TV without Luch leans to: "latency", "balance", "quality", or "auto" (the balance);
    /// `id` "" for every TV without a choice of its own (modes.rs). Saved across restarts.
    async fn set_mirror_mode(&self, id: String, mode: String) -> fdo::Result<()> {
        modes::set(&id, &mode).map_err(fdo::Error::InvalidArgs)
    }

    /// The mirror mode a TV's next show takes: its own choice, else the one for all, else "auto".
    async fn get_mirror_mode(&self, id: String) -> String {
        modes::choice(if id.is_empty() { modes::ALL } else { &id })
    }

    /// The sound's format for the next show to a receiver: "auto" (the receiver's own order), "opus", "pcm", or
    /// "default" (what DefaultAudioFormat says). A format the receiver does not play falls back to what it plays.
    /// Saved across restarts.
    async fn set_audio_format(&self, id: String, format: String) -> fdo::Result<()> {
        if format != "default" && !limits::AUDIO_FORMATS.contains(&format.as_str()) {
            return Err(fdo::Error::InvalidArgs(format!(
                "sound format must be auto|opus|pcm|default, not {format}"
            )));
        }
        if id.is_empty() || id == DEFAULT_FORMAT {
            return Err(fdo::Error::InvalidArgs(
                "a receiver's id; DefaultAudioFormat is the one for all".into(),
            ));
        }
        save_format(&id, &format)
    }

    /// A receiver's own sound format choice ("default" when it has none).
    async fn get_audio_format(&self, id: String) -> String {
        saved_choices(FORMATS)
            .remove(&id)
            .unwrap_or_else(|| "default".into())
    }

    /// The sound's format for receivers without a choice of their own: "auto" (each receiver's own order, the
    /// default), "opus" or "pcm". Saved across restarts.
    #[zbus(property)]
    async fn default_audio_format(&self) -> String {
        format_choice("")
    }

    #[zbus(property)]
    async fn set_default_audio_format(&self, format: String) -> fdo::Result<()> {
        if !limits::AUDIO_FORMATS.contains(&format.as_str()) {
            return Err(fdo::Error::InvalidArgs(format!(
                "sound format must be auto|opus|pcm, not {format}"
            )));
        }
        save_format(DEFAULT_FORMAT, &format)
    }

    /// The mirror mode for TVs without a choice of their own (SetMirrorMode with "").
    #[zbus(property)]
    async fn default_mirror_mode(&self) -> String {
        modes::choice(modes::ALL)
    }

    #[zbus(property)]
    async fn set_default_mirror_mode(&self, mode: String) -> fdo::Result<()> {
        modes::set("", &mode).map_err(fdo::Error::InvalidArgs)
    }

    /// What a person should know about a receiver, as JSON: `paired` (its certificate is pinned), `encrypted` (the
    /// channel now is TLS), `android` ("Android 5.1", empty until connected once),
    /// `limits` (what works worse there, in plain words), `audio_latency_ms`, `audio` (the sound mode in use).
    async fn info(&self, id: String) -> String {
        let welcome = self
            .st
            .lock()
            .await
            .welcomes
            .get(&id)
            .cloned()
            .unwrap_or(Value::Null);
        let paired = config_dir()
            .ok()
            .and_then(|d| pair::pinned_fp(&d, &id))
            .is_some();
        let encrypted = self.st.lock().await.secure.contains(&id);
        json!({
            "paired": paired,
            "encrypted": encrypted,
            "android": welcome["sdk"].as_u64().map(limits::android).unwrap_or_default(),
            "limits": limits::describe(&welcome),
            "audio_latency_ms": limits::audio_latency_ms(&welcome),
            "audio": audio_choice(&self.st, &id).await,
            "audio_format": format_choice(&id),
            "plays": limits::plays(&welcome),
        })
        .to_string()
    }

    /// Crash and error reports the receivers handed over, as a JSON array (oldest first).
    async fn reports(&self) -> String {
        Value::Array(reports::list()).to_string()
    }

    /// The link that files a report as an issue (title and body filled in), "" if there is no such report.
    async fn report_url(&self, id: String) -> String {
        reports::list()
            .iter()
            .find(|r| r["id"] == id.as_str())
            .map(reports::issue_url)
            .unwrap_or_default()
    }

    /// Forgets a report (filed or not worth it).
    async fn dismiss_report(&self, id: String) -> fdo::Result<()> {
        if reports::remove(&id) {
            Ok(())
        } else {
            Err(fdo::Error::InvalidArgs(format!("no report {id}")))
        }
    }

    /// "Report a problem": one archive in Downloads with this computer's log, the logs of the receivers in use now or
    /// lately (each asked, 10 s at most), what they are, their crash reports and `text`; addresses and names replaced
    /// unless `keep_names`. Nothing is sent anywhere. Returns JSON: `path`, `description` (a few lines for a chat),
    /// `issue` (a new-issue link, filled in) and `notes` (receivers that gave no log, and why).
    async fn report(&self, text: String, keep_names: bool) -> fdo::Result<String> {
        self.report_with(text, keep_names, String::new()).await
    }

    /// Report with `options` (JSON, both optional): `report`, a TV's report id this one joins (PROTOCOL.md 6d, from
    /// ReportStarted), and `files`, absolute paths of files the person attached, sent beside the zip by
    /// SendReport. Returns what Report does, and `report`, `number` (`LUCH-` and the report id's start) and
    /// `attached` (the files' names).
    async fn report_with(
        &self,
        text: String,
        keep_names: bool,
        options: String,
    ) -> fdo::Result<String> {
        let asked = problem::Asked::parse(&options).map_err(fdo::Error::InvalidArgs)?;
        let send = asked.send;
        let v = problem::report(self, &text, !keep_names, asked)
            .await
            .map_err(|e| fdo::Error::Failed(format!("cannot write the report: {e}")))?;
        // Made to be sent: it waits in the outbox from now on, and goes by itself if SendReport does not come.
        if let (true, Some(path)) = (send && v["can_send"] == true, v["path"].as_str()) {
            report_send::watch(&self.http, std::path::Path::new(path));
        }
        Ok(v.to_string())
    }

    /// "Report a problem"'s Send: the report at `path` (one `Report` made since luchd started) to the DSN this build
    /// carries (`LUCH_REPORT_DSN`), as an event, its files as PROTOCOL.md 6b says (small ones in it, the others to
    /// luch-files after it). Returns JSON: `number` (`LUCH-` and 8 hex digits, for the person to tell), `report`,
    /// `event_id`, `files` (each `name`, `title`, `bytes`, `way`, `sent`, `error`) and `not_sent` (the titles of
    /// the files that did not go); for a report from the outbox that cannot go now, `queued` (true), `why`, `report`
    /// and `number`: luchd sends it by itself later (report_send::send_or_keep).
    async fn send_report(&self, path: String) -> fdo::Result<String> {
        let dsn = report_send::dsn().ok_or_else(|| {
            fdo::Error::NotSupported("this build sends reports nowhere (LUCH_REPORT_DSN)".into())
        })?;
        report_send::send_or_keep(&self.http, &dsn, std::path::Path::new(&path))
            .await
            .map(|v| v.to_string())
            .map_err(fdo::Error::Failed)
    }

    /// Every receiver luchd has talked to, as a JSON array: `id`, `name`, `model`, `address`, `mac`, `ble`, `seen`
    /// (unix time), `online` (on the LAN now), `here` (on the network this computer is on now, or last seen there:
    /// worth offering to turn on), `net` (that network: `gw`, `subnet`), `wake` (the ways it can be turned on: "wol",
    /// "ble") and `hint` (what to do when there is none yet).
    async fn known(&self) -> String {
        // Avahi keeps a receiver for the record's TTL after it went to standby, so being found is not enough:
        // one not connected must also answer on its port now.
        let (found, connected) = {
            let st = self.st.lock().await;
            (
                st.found.clone(),
                st.conns.keys().cloned().collect::<Vec<_>>(),
            )
        };
        let known = wake::load();
        let probes = known.keys().map(|id| {
            let target = found.get(id).filter(|_| !connected.contains(id)).cloned();
            let up = found.contains_key(id);
            async move {
                match target {
                    Some(r) => answers_any(&r).await,
                    None => up,
                }
            }
        });
        let online = futures_util::future::join_all(probes).await;
        let lans = wake::Lan::now();
        let rows: Vec<Value> = known
            .into_iter()
            .zip(online)
            .map(|((id, mut r), online)| {
                r["id"] = json!(id);
                r["online"] = json!(online);
                r["here"] = json!(online || wake::here(&r, &lans));
                r["wake"] = json!(wake::methods(&r));
                if let Some(h) = wake::hint(&r) {
                    r["hint"] = json!(h);
                }
                r
            })
            .collect();
        Value::Array(rows).to_string()
    }

    /// Turns a known receiver on from standby, every way it can be (Wake-on-LAN, the remote's Bluetooth
    /// advertisement); returns the ways tried, e.g. "wol,ble". Takes about 2 s with Bluetooth. The receiver
    /// shows up in Receivers once it is up.
    async fn wake(&self, id: String) -> fdo::Result<String> {
        let r = wake::load()
            .remove(&id)
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("unknown receiver: {id}")))?;
        let tried = wake::wake(&r).await.map_err(fdo::Error::Failed)?;
        eprintln!(
            "[luchd] waking {} ({})",
            r["name"].as_str().unwrap_or(&id),
            tried.join(", ")
        );
        self.discovery.refresh();
        Ok(tried.join(","))
    }

    /// Listens up to `seconds` for the remote's power key over Bluetooth and keeps that advertisement for waking
    /// the receiver; returns it as hex. The receiver should be off, so that the remote advertises.
    async fn learn_wake(&self, id: String, seconds: u32) -> fdo::Result<String> {
        if !wake::load().contains_key(&id) {
            return Err(fdo::Error::InvalidArgs(format!(
                "unknown receiver {id}: connect to it once first"
            )));
        }
        let adv = wake::learn(u64::from(seconds.clamp(5, 120)))
            .await
            .map_err(fdo::Error::Failed)?;
        let hex = wake::hex(&adv);
        wake::set(&id, "ble", &hex).map_err(fdo::Error::Failed)?;
        Ok(hex)
    }

    /// Sets how to wake a known receiver by hand: `kind` "mac" (for Wake-on-LAN) or "ble" (the remote's MediaTek
    /// manufacturer data, hex); an empty `value` forgets it.
    async fn set_wake(&self, id: String, kind: String, value: String) -> fdo::Result<()> {
        wake::set(&id, &kind, &value).map_err(fdo::Error::InvalidArgs)
    }

    /// The latency lab (docs/latency-lab.md). On: returns the address of a page to open full screen on this computer,
    /// and the receiver draws its own pattern over the mirrored picture. Off: both go, and "" is returned. `id` may be
    /// "" while exactly one receiver is mirroring.
    async fn latency_lab(&self, id: String, on: bool) -> fdo::Result<String> {
        let id = if id.is_empty() {
            let s = self.st.lock().await;
            match (s.mirrors.keys().next(), s.mirrors.len()) {
                (Some(one), 1) => one.clone(),
                _ => s.lab.as_ref().map(|l| l.id.clone()).ok_or_else(|| {
                    fdo::Error::InvalidArgs(
                        "name the receiver: none or several are mirroring".into(),
                    )
                })?,
            }
        } else {
            id
        };
        // A Miracast TV met over Wi-Fi Direct is in neither list while it is mirroring: what mirrors is known too.
        let known = {
            let s = self.st.lock().await;
            s.found.contains_key(&id) || s.mirrors.contains_key(&id)
        };
        if on && !known && self.tvs.device(&id).is_none() {
            return Err(fdo::Error::InvalidArgs(format!("unknown receiver {id}")));
        }
        let url = if on {
            let lab = latency::open(self.st.clone(), id.clone())
                .await
                .map_err(|e| fdo::Error::Failed(format!("latency lab: {e}")))?;
            let url = lab.url.clone();
            self.st.lock().await.lab = Some(lab);
            url
        } else {
            self.st.lock().await.lab = None;
            String::new()
        };
        // Until a control channel is open, `start_mirror` tells the receiver.
        let _ = self.send_to(&id, json!({"t": "latency", "on": on})).await;
        Ok(url)
    }

    /// The playout delay of mirroring to a TV with Google Cast (Cast Streaming), in ms: how long after capture the
    /// TV shows a frame. With `id` "" it is where the next sessions start (until luchd restarts;
    /// `LUCH_CAST_DELAY_MS` wins over it); with a TV's id it changes its running session from the next frame on,
    /// and the next ones too. Lower is snappier and loses more to a busy network. 1..5000; the default is 100.
    async fn set_playout_delay(&self, id: String, ms: u32) -> fdo::Result<()> {
        let ms = u16::try_from(ms)
            .ok()
            .filter(|m| (1..=tv::cast_stream::offer::MAX_DELAY_MS).contains(m))
            .ok_or_else(|| fdo::Error::InvalidArgs(format!("delay in ms, 1..5000, not {ms}")))?;
        if !id.is_empty() {
            let media = self.st.lock().await.casts.get(&id).cloned();
            media
                .ok_or_else(|| {
                    fdo::Error::InvalidArgs(format!("{id} is not mirroring through Cast"))
                })?
                .set_delay(ms);
        }
        tv::cast_stream::set_start_delay(ms);
        Ok(())
    }

    async fn stop_mirror(&self, id: String) -> fdo::Result<()> {
        let id = self.mirror_key(id).await;
        let tx = self.st.lock().await.mirrors.get(&id).cloned();
        let tx = tx.ok_or_else(|| fdo::Error::InvalidArgs(format!("not mirroring: {id}")))?;
        let _ = tx.send(mirror::Ctl::Stop).await;
        Ok(())
    }

    /// Whether a receiver's touch, keyboard, mouse and gamepads may control this computer without asking:
    /// "always" (the person said so once) or "ask" (the default).
    async fn input_choice(&self, id: String) -> String {
        saved_choices(input::ask::CHOICES_FILE)
            .remove(&id)
            .unwrap_or_else(|| "ask".into())
    }

    /// Sets the choice above; "ask" takes an "always" back. Takes effect from the next session.
    async fn set_input_choice(&self, id: String, choice: String) -> fdo::Result<()> {
        if choice != "ask" && choice != "always" {
            return Err(fdo::Error::InvalidArgs(format!(
                "choice must be ask|always, not {choice}"
            )));
        }
        save_choice(input::ask::CHOICES_FILE, &id, &choice);
        Ok(())
    }

    /// Whether the sender keeps playing sound itself while mirroring. Off: its sound goes to the
    /// receiver only (a null sink is the default output for the session). Saved across restarts.
    #[zbus(property)]
    async fn local_audio(&self) -> bool {
        mirror::local_audio()
    }

    #[zbus(property)]
    async fn set_local_audio(&self, on: bool) {
        mirror::set_local_audio(on);
        let active = !self.st.lock().await.mirrors.is_empty();
        mirror::sync_mute(active, active);
    }

    /// "This computer plays in step": while a group plays, this computer's own sound plays as late as the receivers
    /// play it (its sound through luchd's null sink, played here with the group's delay). On by default; applies at
    /// once to a playing group; saved across restarts. Its screen cannot wait: it is the source.
    #[zbus(property)]
    async fn local_in_step(&self) -> bool {
        in_step::on()
    }

    #[zbus(property)]
    async fn set_local_in_step(&self, on: bool) {
        in_step::set(on);
        let active = !self.st.lock().await.mirrors.is_empty();
        mirror::sync_mute(active, active);
    }

    /// "Search for Miracast screens while a picker is open" (Picker): on by default; saved across restarts.
    #[zbus(property)]
    async fn miracast_search(&self) -> bool {
        p2p::scout::on()
    }

    #[zbus(property)]
    async fn set_miracast_search(&self, on: bool) {
        p2p::scout::set_on(on);
    }

    /// "Watch the TV's heat": the next start asks the receiver for its heat badge (PROTOCOL.md 5).
    /// Off by default; saved across restarts.
    #[zbus(property)]
    async fn watch_device(&self) -> bool {
        mirror::watch_device()
    }

    #[zbus(property)]
    async fn set_watch_device(&self, on: bool) {
        mirror::set_watch_device(on);
    }

    /// The latest release and what updating does here (JSON, update.rs): `current`, `latest`, `available`, `page`,
    /// `kind` (release | package | flatpak | source), `can_install`, `how` (what a person does when it cannot),
    /// `check`, `state` (idle | checking | downloading | installing | waiting | restarting | failed), `error`,
    /// `percent`, `setcap` (root's luch-kms to make again, with a password), `setcap_from` (from this copy), `relogin`.
    #[zbus(property)]
    async fn update(&self) -> String {
        update_json(&self.upd)
    }

    /// The daily check for a new release; on unless switched off. Saved across restarts.
    #[zbus(property)]
    async fn update_check(&self) -> bool {
        update::check_on()
    }

    #[zbus(property)]
    async fn set_update_check(&self, on: bool) {
        update::set("check", if on { "on" } else { "off" });
    }

    /// Asks for the latest release now; returns `Update`.
    async fn check_update(&self, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        check_once(conn, &self.upd, false)
            .await
            .map_err(fdo::Error::Failed)?;
        Ok(update_json(&self.upd))
    }

    /// Installs the latest release (installs by install.sh only, `can_install`); returns at once, `Update` follows
    /// it. luchd restarts itself when it is done and nothing is shown. Refused, with what to do, for a package, a
    /// Flatpak or a build from source.
    async fn install_update(&self, #[zbus(connection)] conn: &Connection) -> fdo::Result<String> {
        start_update(conn, &self.upd, &self.st, &self.tvs).map_err(fdo::Error::Failed)?;
        Ok(update_json(&self.upd))
    }

    #[zbus(property)]
    async fn sender_id(&self) -> String {
        self.sender_id.clone()
    }

    /// The built-in web receiver's page (`https://<lan-ip>:47801/`): open it in any browser with
    /// WebCodecs — a TV will do — and it becomes a receiver. Empty with no default route.
    #[zbus(property)]
    async fn web_url(&self) -> String {
        lan_ip()
            .map(|ip| format!("https://{ip}:{}/", p::WEB_PORT))
            .unwrap_or_default()
    }

    /// Shows on a receiver (connecting first if needed) local files or links: photos (all items pictures) or one
    /// video or sound, played by the receiver itself in its own quality (PROTOCOL.md 4b), with any subtitle files
    /// among the items. `options`: JSON, may be "": `title`, `start` (s), `paused`, `rate`, `subs` (paths or
    /// links), `via` ("direct": the receiver fetches a link itself, the default; "sender": luchd relays it, with
    /// `headers`), `headers` (Referer, User-Agent, Origin, Cookie, Authorization), `mime`, `poster`.
    /// Returns "media" or "photo" once the receiver has taken it.
    async fn cast(
        &self,
        id: String,
        items: Vec<String>,
        options: String,
        #[zbus(connection)] conn: &Connection,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
    ) -> fdo::Result<String> {
        let caller = hdr.sender().map(|s| s.to_string());
        if let Some(s) = p2p::scout::get() {
            s.touch();
        }
        self.cast_from(id, items, options, conn, caller).await
    }

    /// The previous and next episode of what a receiver plays for us, from the page (PROTOCOL.md 4b, "Episodes"):
    /// `nav` is JSON, an object or null (no offer). Sent as `media_nav` to a Luch receiver; others have no use for it.
    /// Taken only from the receiver's caster (`Cast`'s caller), under the id it cast to.
    async fn set_nav(
        &self,
        id: String,
        nav: String,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        let v = nav::parse(&nav).map_err(fdo::Error::InvalidArgs)?;
        let sender = hdr.sender().map(|s| s.to_string());
        let id = {
            let s = self.st.lock().await;
            if !s.casters.may(&id, sender.as_deref()) {
                return Err(fdo::Error::AccessDenied("another sender cast there".into()));
            }
            let id = s.casters.conn_of(&id);
            if !s.conns.contains_key(&id) || s.no_nav.contains(&id) {
                return Ok(());
            }
            id
        };
        self.send_to(&id, nav::media_nav(v)).await
    }

    /// The page could not switch to the episode a receiver's `media_go` asked for: the receiver hears `nav_failed`.
    async fn nav_failed(
        &self,
        id: String,
        detail: String,
        #[zbus(header)] hdr: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        let sender = hdr.sender().map(|s| s.to_string());
        let (id, connected) = {
            let mut s = self.st.lock().await;
            if !s.casters.may(&id, sender.as_deref()) {
                return Err(fdo::Error::AccessDenied("another sender cast there".into()));
            }
            let id = s.casters.conn_of(&id);
            s.nav_waits.answered(&id);
            let connected = s.conns.contains_key(&id);
            (id, connected)
        };
        if !connected {
            return Ok(());
        }
        let detail: String = nav::line(&detail).chars().take(300).collect();
        self.send_to(&id, nav::failed(&detail)).await
    }

    /// Asks the receiver about what it plays: `cmd` is a `media_cmd` (PROTOCOL.md 4b) without "t", as JSON:
    /// {"do":"pause"}, {"do":"seek","pos":90}, {"do":"rate","rate":1.5}, {"do":"sub","id":null}...
    async fn media_cmd(&self, id: String, cmd: String) -> fdo::Result<()> {
        let mut v: Value =
            serde_json::from_str(&cmd).map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        if !v["do"].is_string() {
            return Err(fdo::Error::InvalidArgs("no \"do\"".into()));
        }
        if let Some(r) = self.tvs.ask(&id, tv::Ask::Cmd(v.clone())).await {
            return r.map(|_| ()).map_err(fdo::Error::Failed);
        }
        v["t"] = json!("media_cmd");
        self.send_to(&id, v).await
    }

    /// Moves this computer's own show on the TV `from` (any id of its row) to the TV `to` (PROTOCOL.md 4p): media
    /// is cast there again at the same position, speed and tracks, a mirror or this computer's sound starts there;
    /// the old TV is stopped only once the new one plays. Returns once the move has begun; its end comes as
    /// ShowMoved and in a notification. `to` must be one of `Devices`' `move` entries that is enabled.
    async fn move_show(
        &self,
        from: String,
        to: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        let groups = self.groups().await;
        let row_of = |id: &str| {
            groups
                .iter()
                .find(|g| g.ways.iter().any(|w| w.id == id))
                .cloned()
                .ok_or_else(|| fdo::Error::InvalidArgs(format!("not a TV listed now: {id}")))
        };
        let (old, new) = (row_of(&from)?, row_of(&to)?);
        let mut s = self.st.lock().await;
        let (kind, on) = own_show(&s, &old).ok_or_else(|| {
            fdo::Error::Failed(format!(
                "nothing of this computer's plays on {} to move",
                old.ways[0].name
            ))
        })?;
        let (from_row, to_row) = (old.ways[0].id.clone(), new.ways[0].id.clone());
        if from_row == to_row {
            return Err(fdo::Error::InvalidArgs(format!(
                "{} is where it plays",
                new.ways[0].name
            )));
        }
        if let Some((_, why)) = left_out(&s, &groups, kind)
            .into_iter()
            .find(|(id, _)| *id == to_row)
        {
            return Err(fdo::Error::NotSupported(format!(
                "{} \u{2014} {why}",
                new.ways[0].name
            )));
        }
        let item = move_targets(&s, &groups, kind, &from_row)
            .into_iter()
            .find(|i| i.id == to_row)
            .ok_or_else(|| {
                fdo::Error::InvalidArgs(format!("not a TV to move to: {}", new.ways[0].name))
            })?;
        if !item.enabled {
            return Err(fdo::Error::NotSupported(item.label));
        }
        // One move at a time for either TV: the new one is not taken by another move meanwhile.
        if s.moving.contains(&from_row) || s.moving.contains(&to_row) {
            return Err(fdo::Error::Failed(format!(
                "a move of {} or {} is under way",
                old.ways[0].name, new.ways[0].name
            )));
        }
        s.moving.insert(from_row.clone());
        s.moving.insert(to_row.clone());
        // What was cast is what moves only for media: a mirror on a TV that once played our file is a mirror.
        let own = (kind == "media").then(|| s.own.get(&on).cloned()).flatten();
        let source = s.sources.get(&on).cloned().unwrap_or_else(|| "fast".into());
        drop(s);
        // A mirror to a Luch receiver or over Wi-Fi Direct is up only once the TV shows it (its session tells);
        // Cast, AirPlay and Miracast over the LAN have agreed on it when Mirror returns.
        let need = if source == "audio" { "audio" } else { "mirror" };
        let waits = tv::mirror_way(&new, &to_row, need)
            .is_none_or(|w| w.kind == tv::Kind::Luch || w.over_p2p());
        // Media starts where the old TV is by now, at the speed the new TV's way keeps.
        let plan = own.as_ref().map(|o| {
            let (state, at) = moving::state_from(moving::last(&on), &o.options);
            let way = tv::pick(&groups, &new.ways[0].id, None, "media")
                .map_or("luch", |w| w.kind.as_str());
            luch_proto::handover::plan(&state, way, at)
        });
        let steps = MoveSteps {
            luch: self.clone(),
            conn: conn.clone(),
            from: old.ways[0].id.clone(),
            to: new.ways[0].id.clone(),
            on,
            own,
            plan: plan.clone(),
            source,
            waits,
            said: std::sync::atomic::AtomicBool::new(false),
        };
        let (old_ids, new_ids): (Vec<String>, Vec<String>) = (
            old.ways.iter().map(|w| w.id.clone()).collect(),
            new.ways.iter().map(|w| w.id.clone()).collect(),
        );
        let (from_name, to_name) = (old.ways[0].name.clone(), new.ways[0].name.clone());
        // Taken before the start, so that none of the new TV's states is missed.
        let states = moving::states();
        tokio::spawn(async move {
            moving::run(
                &steps,
                &from_name,
                &to_name,
                &new_ids,
                &old_ids,
                steps.plan.as_ref(),
                states,
                luch_proto::handover::TIMEOUT,
            )
            .await;
            // Let go when it ended unsaid (say lets go itself: another move of these TVs may run by now).
            if !steps.said.load(std::sync::atomic::Ordering::SeqCst) {
                let mut s = steps.luch.st.lock().await;
                s.moving.remove(&steps.from);
                s.moving.remove(&steps.to);
            }
            changed(&steps.conn).await;
        });
        Ok(())
    }

    /// A control of what a Luch TV shows, whoever shows it (PROTOCOL.md 4o; `Devices`' `show.buttons`): `what` is
    /// `play`, `pause`, `toggle`, `seek`, `skip` (by `by` seconds, negative back), `next`, `prev` or `stop`. Sent on
    /// a connection of its own (TLS with the TV's pin when it is paired with this computer), which the TV lets in
    /// quietly; fails with the TV's refusal in words (only a paired device controls another's show, nothing shown,
    /// the show cannot do that now).
    async fn show_control(&self, id: String, what: String, by: f64) -> fdo::Result<()> {
        let cmd = show::command(&what, by).map_err(fdo::Error::InvalidArgs)?;
        // A row's id may be another way to the TV (Cast, DLNA): the show is its Luch way's.
        let luch = self
            .groups()
            .await
            .into_iter()
            .find(|g| g.ways.iter().any(|w| w.id == id))
            .and_then(|g| g.ways.into_iter().find(|w| w.kind == tv::Kind::Luch))
            .map_or(id.clone(), |w| w.id);
        let (r, tls_port, own, conn) = {
            let s = self.st.lock().await;
            let r = s.found.get(&luch).cloned().ok_or_else(|| {
                fdo::Error::InvalidArgs(format!("not a Luch receiver listed now: {id}"))
            })?;
            let own = s
                .shows
                .get(&luch)
                .and_then(|sh| sh.now.as_ref())
                .and_then(|n| n.from.as_ref())
                .is_some_and(|f| f.id == self.sender_id);
            let port = tls_port_of(&s, &r);
            (r, port, own, s.conns.contains_key(&luch))
        };
        // This computer's own show goes on the connection that started it, as before 4o.
        if own && conn {
            return self.send_to(&luch, cmd).await;
        }
        let pinned = config_dir().ok().and_then(|d| pair::pinned_fp(&d, &luch));
        let (Some(me), Some(pin)) = (self.ident.as_deref(), pinned) else {
            return Err(fdo::Error::AccessDenied(format!(
                "this computer is not paired with {}: only a paired device controls what it shows (`luchctl pair`)",
                r.name
            )));
        };
        if tls_port == 0 {
            return Err(fdo::Error::AccessDenied(format!(
                "{} was paired but now offers no encryption: refused",
                r.name
            )));
        }
        let ip: std::net::IpAddr = r
            .address
            .parse()
            .map_err(|_| fdo::Error::Failed(format!("{} has no address to reach", r.name)))?;
        let ifname = Some(r.ifname.as_str()).filter(|i| !i.is_empty());
        let at = SocketAddr::new(ip, tls_port);
        show::control(
            at,
            ifname,
            Some((me, pin)),
            &self.sender_id,
            &self.host,
            &cmd,
        )
        .await
        .map_err(|e| fdo::Error::Failed(format!("{}: {e}", r.name)))
    }

    /// The last `media_state` from the receiver as JSON, "{}" when it plays nothing for us.
    async fn media_state(&self, id: String) -> String {
        if let Some(s) = self.tvs.with(&id, |s| s.state()).await {
            return s.to_string();
        }
        let s = self.st.lock().await;
        waiting_state(s.playing.get(&id), s.waiting.get(&id)).to_string()
    }

    /// Ends what the receiver plays or shows for us (media or photos).
    async fn stop_cast(
        &self,
        id: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<()> {
        {
            let mut s = self.st.lock().await;
            let c = s.casters.conn_of(&id);
            s.casters.stop(&c);
            s.converts.remove(&c);
            s.own.remove(&c);
            s.own.remove(&id);
        }
        if let Some(r) = self.tvs.stop(&id).await {
            if let (Some(srv), Some(d)) = (FILES.get(), self.tvs.device(&id)) {
                srv.forget(d.address);
            }
            if let Some(p) = PRESENTER.get() {
                p.end(&id);
            }
            return r.map(|_| ()).map_err(fdo::Error::Failed);
        }
        self.send_to(&id, json!({"t": "stop"})).await?;
        // The receiver does not answer a sender's stop: the end is told here.
        let (was, was_still, said) = {
            let mut s = self.st.lock().await;
            s.stopped.insert(id.clone());
            let said = s.waiting.remove(&id);
            (s.playing.remove(&id).is_some(), s.stills.remove(&id), said)
        };
        if let Some(w) = said {
            close_note(conn, w.note).await;
        }
        if was_still {
            tray::changed();
        }
        if was {
            media_changed(
                conn,
                &id,
                &json!({"t": "media_state", "state": "stopped", "reason": "sender"}),
            )
            .await;
        }
        let addrs = self.st.lock().await.conns.get(&id).and_then(|c| c.addrs);
        if let (Some(srv), Some((_, tv))) = (FILES.get(), addrs) {
            srv.forget(tv);
        }
        if let Some(p) = PRESENTER.get() {
            p.end(&id);
        }
        Ok(())
    }

    /// Puts the receiver to standby (PROTOCOL.md 4c), connecting first if needed. Fails with the reason when the
    /// receiver cannot: "off" (not turned on in its accessibility settings) or "no" (Android older than 9).
    async fn sleep(&self, id: String, #[zbus(connection)] conn: &Connection) -> fdo::Result<()> {
        if !self.st.lock().await.conns.contains_key(&id) {
            self.connect(id.clone(), conn).await?;
        }
        let c = self.st.lock().await.conns.get(&id).cloned();
        let c = c.ok_or_else(|| fdo::Error::Failed("receiver went away".into()))?;
        let mut events = c.events.subscribe();
        let _ = c.cmd.send(Cmd::Send(json!({"t": "sleep"}))).await;
        let r = timeout(Duration::from_secs(5), async {
            loop {
                match events.recv().await {
                    Ok(v) if v["t"] == "sleeping" => return Ok(()),
                    Ok(v) if v["t"] == "error" && v["for"] == "sleep" => {
                        return Err(match v["sleep"].as_str() {
                            Some("off") => "sleep is off on the receiver: turn on \"Luch\" in its accessibility settings".to_string(),
                            Some("no") => "the receiver's Android is too old to be put to sleep (9 or newer)".to_string(),
                            _ if v["code"] == "unknown" => "this receiver version cannot sleep yet: update it".to_string(),
                            _ => v["code"].as_str().unwrap_or("error").to_string(),
                        })
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return Ok(()), // the channel went with the TV: it is asleep
                }
            }
        })
        .await
        .map_err(|_| fdo::Error::Failed("the receiver did not answer".into()))?;
        r.map_err(fdo::Error::Failed)
    }

    /// Sets the receiver's volume (connecting first if needed): "0".."100", "+", "-", "mute", "unmute". Returns its
    /// volume after the change as JSON {"level","muted"}.
    async fn set_volume(
        &self,
        id: String,
        what: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let msg = volume::message(&what).map_err(fdo::Error::InvalidArgs)?;
        let air = self.st.lock().await.airplay.get(&id).cloned();
        if let Some(asks) = air {
            let (tx, rx) = oneshot::channel();
            asks.send((airplay::session::Ask::Volume(msg), tx))
                .await
                .map_err(|_| fdo::Error::Failed("the AirPlay session ended".into()))?;
            let v = timeout(Duration::from_secs(10), rx)
                .await
                .map_err(|_| fdo::Error::Failed("the AirPlay device did not answer".into()))?
                .map_err(|_| fdo::Error::Failed("the AirPlay session ended".into()))?
                .map_err(fdo::Error::Failed)?;
            self.st.lock().await.volumes.insert(id.clone(), v.clone());
            return Ok(v.to_string());
        }
        if let Some(r) = self.tvs.ask(&id, tv::Ask::Volume(msg.clone())).await {
            if let Ok(v) = &r {
                // The TV's volume after the change, for its row's levels (a Cast or DLNA TV pushes none).
                let mut said = v.clone();
                said["t"] = json!("volume");
                levels::update(&self.st, conn, &id, |l| l.apply(&said)).await;
            }
            return r.map(|v| v.to_string()).map_err(fdo::Error::Failed);
        }
        if let Some(d) = self.tvs.device(&id) {
            return Err(fdo::Error::Failed(if d.kind == tv::Kind::AirPlay {
                "an AirPlay device's volume can be set while it plays this computer's sound".into()
            } else {
                "this TV's volume can be set while it plays something cast to it".into()
            }));
        }
        if !self.st.lock().await.conns.contains_key(&id) {
            self.connect(id.clone(), conn).await?;
        }
        let c = self.st.lock().await.conns.get(&id).cloned();
        let c = c.ok_or_else(|| fdo::Error::Failed("receiver went away".into()))?;
        let mut events = c.events.subscribe();
        let _ = c.cmd.send(Cmd::Send(msg)).await;
        let r = timeout(Duration::from_secs(3), async {
            loop {
                match events.recv().await {
                    Ok(v) if v["t"] == "volume" => return Ok(v),
                    Ok(v) if v["t"] == "error" && v["for"] == "volume" => {
                        return Err(if v["code"] == "unknown" {
                            "this receiver version cannot set its volume yet: update it".to_string()
                        } else {
                            "the TV keeps its volume to itself".to_string()
                        })
                    }
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return Err("channel closed".to_string()),
                }
            }
        })
        .await
        .map_err(|_| fdo::Error::Failed("the receiver did not answer".into()))?;
        let mut v = r.map_err(fdo::Error::Failed)?;
        if let Some(o) = v.as_object_mut() {
            o.remove("t");
        }
        Ok(v.to_string())
    }

    /// Turns the page of the document the receiver shows: "next", "prev" or a page number from 1. Returns
    /// "page/pages".
    async fn doc_page(&self, id: String, what: String) -> fdo::Result<String> {
        // Slides shown as pictures on a TV without Luch: its session turns them.
        let tv_state = self.tvs.with(&id, |s| s.state()).await;
        if let Some(state) = tv_state.filter(|s| s["photos"].is_u64()) {
            let (page, pages) = (
                state["photo_index"].as_u64().unwrap_or(0),
                state["photos"].as_u64().unwrap_or(0).max(1),
            );
            let to = match what.as_str() {
                "next" | "+" => (page + 1).min(pages - 1),
                "prev" | "-" => page.saturating_sub(1),
                n => n
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=pages).contains(n))
                    .map(|n| n - 1)
                    .ok_or_else(|| {
                        fdo::Error::InvalidArgs(format!("page 1..{pages}, next or prev"))
                    })?,
            };
            let cmd = json!({"do": "photo_index", "index": to});
            if let Some(r) = self.tvs.ask(&id, tv::Ask::Cmd(cmd)).await {
                r.map_err(fdo::Error::Failed)?;
            }
            return Ok(format!("{}/{pages}", to + 1));
        }
        let (page, pages) = self
            .st
            .lock()
            .await
            .docs
            .get(&id)
            .copied()
            .unwrap_or((0, 0));
        if pages == 0 {
            return Err(fdo::Error::Failed("no document on that receiver".into()));
        }
        let to = match what.as_str() {
            "next" | "+" => (page + 1).min(pages - 1),
            "prev" | "-" => page.saturating_sub(1),
            n => n
                .parse::<u64>()
                .ok()
                .filter(|n| (1..=pages).contains(n))
                .map(|n| n - 1)
                .ok_or_else(|| fdo::Error::InvalidArgs(format!("page 1..{pages}, next or prev")))?,
        };
        self.send_to(&id, json!({"t": "doc_page", "page": to}))
            .await?;
        Ok(format!("{}/{pages}", to + 1))
    }

    /// Shows a PDF or a presentation (.odp, .pptx and the other documents `Cast` takes) on a receiver, with a
    /// presenter view on this computer: current and next slide, speaker notes, timer, laser pointer and ink.
    /// Returns the view's address (http://127.0.0.1:<port>/<token>/), to open in a browser here.
    async fn present(
        &self,
        id: String,
        file: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        if cast::kind_of(&file) != cast::Kind::Document {
            return Err(fdo::Error::InvalidArgs(
                "present takes a PDF or a presentation (.odp, .pptx...)".into(),
            ));
        }
        let original = std::path::PathBuf::from(file.strip_prefix("file://").unwrap_or(&file))
            .canonicalize()
            .map_err(|e| fdo::Error::InvalidArgs(format!("{file}: {e}")))?;
        let name = original
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        // The notes come from the original: a PDF made by LibreOffice has none (notes.rs).
        let out = std::env::temp_dir().join(format!("luch-doc-{}", std::process::id()));
        let src = original.clone();
        let (pdf, notes) = tokio::task::spawn_blocking(move || {
            cast::to_pdf(&src, &out).map(|pdf| {
                let notes = notes::speaker_notes(&src, &pdf);
                (pdf, notes)
            })
        })
        .await
        .map_err(|e| fdo::Error::Failed(e.to_string()))?
        .map_err(fdo::Error::Failed)?;
        // A TV without Luch shows the slides as pictures (tv/album.rs); one that only mirrors cannot show them.
        let groups = self.groups().await;
        if let Some(g) = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id)) {
            let row = g.ways[0].id.clone();
            match tv::best_for(g, "doc") {
                Some(w) if w.kind == tv::Kind::Luch => {}
                Some(w) => {
                    let d = self
                        .tvs
                        .device(&w.id)
                        .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                    let (session, pages) = self.slides_to_tv(&row, &d, &pdf, &name, 0, conn).await?;
                    let (cmd, events) = tv::album::deck(session);
                    let srv = PRESENTER
                        .get_or_try_init(present::Server::start)
                        .await
                        .map_err(|e| fdo::Error::Failed(format!("presenter view: {e}")))?;
                    let show = present::Show::new(
                        row,
                        d.name.clone(),
                        name,
                        pdf,
                        notes,
                        false,
                        cmd,
                        events,
                        0,
                        pages as u64,
                        Some(quiet_session(conn).await),
                    );
                    return Ok(srv.add(show));
                }
                None => {
                    return Err(fdo::Error::NotSupported(format!(
                        "{} shows no pictures from here, only a mirrored screen: mirror a second screen to it \
                         (Mirror with \"virtual\") and show the presentation full screen there",
                        g.ways[0].name
                    )))
                }
            }
        }
        let options = json!({ "title": name }).to_string();
        self.cast_from(
            id.clone(),
            vec![pdf.to_string_lossy().into_owned()],
            options,
            conn,
            None,
        )
        .await?;
        let (c, welcome, doc, receiver_name) = {
            let s = self.st.lock().await;
            (
                s.conns.get(&id).cloned(),
                s.welcomes.get(&id).cloned().unwrap_or(Value::Null),
                s.docs.get(&id).copied().unwrap_or((0, 0)),
                s.found.get(&id).map(|r| r.name.clone()).unwrap_or_default(),
            )
        };
        let c = c.ok_or_else(|| fdo::Error::Failed("receiver went away".into()))?;
        let ink = welcome["modes"]
            .as_array()
            .is_some_and(|m| m.iter().any(|x| x == "ink"));
        let srv = PRESENTER
            .get_or_try_init(present::Server::start)
            .await
            .map_err(|e| fdo::Error::Failed(format!("presenter view: {e}")))?;
        let show = present::Show::new(
            id,
            receiver_name,
            name,
            pdf,
            notes,
            ink,
            c.cmd,
            c.events,
            doc.0,
            doc.1,
            Some(quiet_session(conn).await),
        );
        Ok(srv.add(show))
    }

    /// Points or draws on what the receiver shows for us (PROTOCOL.md 4h): `msg` is a `pointer`, `ink` or `blank`
    /// message as JSON. Passed on as it comes: a caller sending pointer moves keeps them to one a frame itself.
    async fn annotate(&self, id: String, msg: String) -> fdo::Result<()> {
        let v: Value =
            serde_json::from_str(&msg).map_err(|e| fdo::Error::InvalidArgs(e.to_string()))?;
        let v = present::sanitize(&v)
            .filter(|v| v["t"] != "doc_page")
            .ok_or_else(|| fdo::Error::InvalidArgs("not a pointer, ink or blank message".into()))?;
        // Slides on a TV without Luch black out with a black picture; pointer and ink need a receiver.
        if self.tvs.with(&id, |_| ()).await.is_some() {
            if v["t"] != "blank" {
                return Err(fdo::Error::NotSupported(
                    "only a Luch receiver draws a pointer or ink".into(),
                ));
            }
            let cmd = json!({"do": "blank", "on": v["on"]});
            if let Some(r) = self.tvs.ask(&id, tv::Ask::Cmd(cmd)).await {
                return r.map(|_| ()).map_err(fdo::Error::Failed);
            }
        }
        self.send_to(&id, v).await
    }

    /// Do not disturb while presenting or mirroring: "ask" (the GNOME extension asks once a login, see QuietAsk),
    /// "on" (notification banners hidden) or "off".
    #[zbus(property)]
    async fn quiet(&self) -> String {
        quiet::with(|q| q.mode().as_str().to_string())
    }

    #[zbus(property)]
    async fn set_quiet(&self, mode: String) -> fdo::Result<()> {
        let m = quiet::Mode::parse(&mode)
            .ok_or_else(|| fdo::Error::InvalidArgs("ask, on or off".into()))?;
        quiet::save_mode(m);
        quiet::with(|q| q.set_mode(m));
        Ok(())
    }

    /// The person's answer to QuietAsk: hide notifications while presenting (true) or not; kept until logout.
    async fn answer_quiet(&self, hide: bool) {
        quiet::with(|q| q.answer(hide));
    }

    /// The receiver's last known volume as JSON, "{}" until it told one.
    async fn get_volume(&self, id: String) -> String {
        let s = self.st.lock().await;
        s.volumes
            .get(&id)
            .cloned()
            .or_else(|| {
                s.welcomes
                    .get(&id)
                    .map(|w| w["volume"].clone())
                    .filter(|v| v.is_object())
            })
            .map(|mut v| {
                if let Some(o) = v.as_object_mut() {
                    o.remove("t");
                }
                v.to_string()
            })
            .unwrap_or_else(|| "{}".into())
    }

    /// Luch in the desktops and the tray icon, as JSON (docs/dbus.md, "Desktop integration"): `tray` (`choice`,
    /// `shown`, `gnome_shell`, `flatpak`, `panel_has_luch`) and `items`, one per integration (`gnome-shell`, `plasma`, `phosh`,
    /// `nautilus`, `dolphin`) with `here`, `installed` (none | user | system), `user_copy`, `enabled`, `version`,
    /// `shipped`, `update`, `can_install`, `needs`, `package`, `relogin`.
    async fn integrations(&self) -> String {
        desktop::integrations().await.to_string()
    }

    /// Installs or updates an integration for this person from the copy Luch ships, and switches it on; returns
    /// `{"id", "next", "status"}`. Phosh's tile comes with the package `luch-phosh` only: it is asked of PackageKit
    /// (`"next": "package"`), and `IntegrationsChanged` tells how that ended.
    async fn install_integration(
        &self,
        id: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let out = desktop::install(&id).await.map_err(fdo::Error::Failed)?;
        let Some(kind) = serde_json::from_str::<Value>(&out)
            .ok()
            .filter(|v| v["next"] == "package")
            .and_then(|_| luch_integrations::Kind::parse(&id))
        else {
            integrations_changed(conn, &id, "").await;
            return Ok(out);
        };
        let conn = conn.clone();
        tokio::spawn(async move {
            let error = desktop::install_package(kind)
                .await
                .err()
                .unwrap_or_default();
            if !error.is_empty() {
                eprintln!("[luchd] {error}");
            }
            integrations_changed(&conn, kind.id(), &error).await;
        });
        Ok(out)
    }

    /// Removes this person's copy of an integration (Phosh's tile: switched off; a system package's copy stays).
    async fn remove_integration(
        &self,
        id: String,
        #[zbus(connection)] conn: &Connection,
    ) -> fdo::Result<String> {
        let out = desktop::remove(&id).await.map_err(fdo::Error::Failed)?;
        integrations_changed(conn, &id, "").await;
        Ok(out)
    }

    /// The tray icon: `auto` (the default: shown where the desktop has a tray and neither GNOME's extension nor
    /// Plasma's widget is on), `on` or `off`. Saved across restarts.
    #[zbus(property)]
    async fn tray_icon(&self) -> String {
        desktop::tray_choice().as_str().into()
    }

    #[zbus(property)]
    async fn set_tray_icon(&self, choice: String) -> fdo::Result<()> {
        let c = tray::Choice::parse(&choice).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!("the tray icon is auto|on|off, not {choice}"))
        })?;
        desktop::save_tray_choice(c).map_err(|e| fdo::Error::Failed(e.to_string()))?;
        desktop::apply_tray().await;
        Ok(())
    }

    /// Whether the tray icon is shown now. Not signalled when it changes (an integration switched on or off may
    /// change it): read it, or `Integrations`' `tray.shown`.
    #[zbus(property(emits_changed_signal = "false"))]
    async fn tray_icon_shown(&self) -> bool {
        tray::is_shown()
    }

    /// An integration was installed, updated or removed (`error` empty), or its install failed (`error` says why).
    #[zbus(signal)]
    async fn integrations_changed(e: &SignalEmitter<'_>, id: &str, error: &str)
        -> zbus::Result<()>;

    #[zbus(signal)]
    async fn receivers_changed(e: &SignalEmitter<'_>) -> zbus::Result<()>;

    /// A way's volume or battery changed (`Devices`' `levels` of its row, as JSON).
    #[zbus(signal)]
    async fn levels_changed(e: &SignalEmitter<'_>, id: &str, levels: &str) -> zbus::Result<()>;

    /// The browsers allowed to watch this screen through the web receiver, and the one waiting to be (with
    /// `waiting` and its `code`), as a JSON array of {id, name, address, allowed, used}.
    async fn web_clients(&self) -> String {
        let mut rows: Vec<Value> = self
            .st
            .lock()
            .await
            .web_waiting
            .values()
            .map(|(v, _)| v.clone())
            .collect();
        if let Ok(d) = config_dir() {
            rows.extend(web_auth::list(&d));
        }
        Value::Array(rows).to_string()
    }

    /// Lets a waiting browser in (or not): `request` from WebApproval or WebClients. The notification's buttons do
    /// the same.
    async fn approve_web(&self, request: String, allow: bool) -> fdo::Result<()> {
        let w = self.st.lock().await.web_waiting.remove(&request);
        let (_, tx) =
            w.ok_or_else(|| fdo::Error::InvalidArgs(format!("no browser waiting as {request}")))?;
        let _ = tx.send(allow);
        Ok(())
    }

    /// Forgets an allowed browser: it is asked about again next time.
    async fn forget_web(&self, id: String) -> fdo::Result<()> {
        let d = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        match web_auth::forget(&d, &id) {
            Ok(true) => Ok(()),
            Ok(false) => Err(fdo::Error::InvalidArgs(format!("no browser {id}"))),
            Err(e) => Err(fdo::Error::Failed(e.to_string())),
        }
    }

    /// The TVs asking for this screen now (PROTOCOL.md 4n), as a JSON array of {id, name, always}: `always` when
    /// the question offers Allow always. Answered with AnswerScreenAsk or the notification's buttons.
    async fn screen_asks(&self) -> String {
        let rows: Vec<Value> = self
            .st
            .lock()
            .await
            .screen_asks
            .values()
            .map(|(v, _)| v.clone())
            .collect();
        Value::Array(rows).to_string()
    }

    /// Paired TVs whose person is reporting a problem there now (PROTOCOL.md 6d), as a JSON array of {id, name,
    /// report, number, time}, newest last, for an hour: ReportWith with {"report": ...} joins one.
    async fn tv_reports(&self) -> String {
        let mut st = self.st.lock().await;
        let now = unix_now();
        st.tv_reports
            .retain(|r| now.saturating_sub(r["time"].as_u64().unwrap_or(0)) < TV_REPORT_S);
        Value::Array(st.tv_reports.clone()).to_string()
    }

    /// Answers a TV's question: "allow", "allow_always" (remembered for that TV) or "deny".
    async fn answer_screen_ask(&self, id: String, answer: String) -> fdo::Result<()> {
        use luch_proto::screen_ask::Person;
        let person = match Person::parse(&answer) {
            Some(p @ (Person::Allow | Person::AllowAlways | Person::Deny)) => p,
            _ => {
                return Err(fdo::Error::InvalidArgs(format!(
                    "answer must be allow|allow_always|deny, not {answer}"
                )))
            }
        };
        let mut st = self.st.lock().await;
        let offered = st.screen_asks.get(&id).map(|(v, _)| v["always"] == true);
        match offered {
            None => return Err(fdo::Error::InvalidArgs(format!("no TV asking as {id}"))),
            // Allow always only where the question offers it (not under "ask every time").
            Some(false) if person == Person::AllowAlways => {
                return Err(fdo::Error::InvalidArgs(
                    "this question offers allow or deny only".into(),
                ))
            }
            Some(_) => {}
        }
        if let Some((_, tx)) = st.screen_asks.remove(&id) {
            let _ = tx.send(person);
        }
        Ok(())
    }

    /// What this computer answers a paired TV that asks for its screen (PROTOCOL.md 4n), as JSON:
    /// {"setting": "first" (yes after the first yes, the default) | "ask" (every time) | "never",
    ///  "always": Allow always was chosen for it}.
    async fn screen_ask_setting(&self, id: String) -> fdo::Result<String> {
        let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let (setting, always) = asks::setting(&dir, &id);
        Ok(json!({"setting": setting.as_str(), "always": always}).to_string())
    }

    /// Sets it: "first", "ask" or "never". Another setting than before also forgets Allow always.
    async fn set_screen_ask_setting(&self, id: String, setting: String) -> fdo::Result<()> {
        let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let new = luch_proto::screen_ask::Setting::parse(&setting).ok_or_else(|| {
            fdo::Error::InvalidArgs(format!("setting must be first|ask|never, not {setting}"))
        })?;
        let (old, always) = asks::setting(&dir, &id);
        asks::set(&dir, &id, new, always && old == new)
            .map_err(|e| fdo::Error::Failed(e.to_string()))
    }

    /// A paired TV asks for this screen and its person is asked: `always` when Allow always is offered.
    #[zbus(signal)]
    async fn screen_asked(
        e: &SignalEmitter<'_>,
        id: &str,
        name: &str,
        always: bool,
    ) -> zbus::Result<()>;

    /// A paired TV's person is reporting a problem there (PROTOCOL.md 6d): `report` is its id, to join with
    /// ReportWith. luchd shows a notification of its own too.
    #[zbus(signal)]
    async fn report_started(
        e: &SignalEmitter<'_>,
        id: &str,
        name: &str,
        report: &str,
    ) -> zbus::Result<()>;

    /// The person pressed "Describe it" on that notification: a UI opens its "Report a problem" form joined to
    /// `report` (ReportWith's {"report": ...}), saying it is for the TV `name`.
    #[zbus(signal)]
    async fn open_report(e: &SignalEmitter<'_>, report: &str, name: &str) -> zbus::Result<()>;

    /// A browser opened the web receiver and waits to be allowed: its page shows `code` too.
    #[zbus(signal)]
    async fn web_approval(
        e: &SignalEmitter<'_>,
        request: &str,
        name: &str,
        address: &str,
        code: &str,
    ) -> zbus::Result<()>;

    /// Pairing with a receiver moved on (JSON as in Pairing): "allow", "code", "paired" or "failed".
    #[zbus(signal)]
    async fn pair_changed(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;
    /// A show ended on an error after `Mirror` had returned; `reason` is what luchd writes to its log.
    #[zbus(signal)]
    async fn mirror_failed(e: &SignalEmitter<'_>, id: &str, reason: &str) -> zbus::Result<()>;
    /// A step of a Miracast session over Wi-Fi Direct, between `Mirror` and its picture (JSON): {"step": "preparing" |
    /// "looking" | "asking" | "allow" | "connecting", "say": the step in words}, then {"step": "on", "say"} or {"step":
    /// "failed", "reason"}.
    #[zbus(signal)]
    async fn mirror_progress(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;
    /// What the discovery ladder is trying (JSON, as FindStatus).
    #[zbus(signal)]
    async fn find_progress(e: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;
    /// A direct connection's step (JSON, as DirectStatus).
    #[zbus(signal)]
    async fn direct_changed(e: &SignalEmitter<'_>, status: &str) -> zbus::Result<()>;

    /// A receiver's `media_state` changed (JSON); {"state":"stopped"} when it ended.
    #[zbus(signal)]
    async fn media_state_changed(e: &SignalEmitter<'_>, id: &str, state: &str) -> zbus::Result<()>;

    /// A MoveShow is over: `moved` whether the show is on `to` now, `words` what the person was told.
    #[zbus(signal)]
    async fn show_moved(
        e: &SignalEmitter<'_>,
        from: &str,
        to: &str,
        moved: bool,
        words: &str,
    ) -> zbus::Result<()>;

    /// A receiver asks for the previous or next episode of what it plays: `to` is "prev" or "next". Whoever cast it
    /// (the browser) casts that episode or calls NavFailed; after 30 s luchd tells the receiver it failed itself.
    #[zbus(signal)]
    async fn media_go(e: &SignalEmitter<'_>, id: &str, to: &str) -> zbus::Result<()>;

    /// A presentation or mirroring began and Quiet is "ask": ask the person, answer with AnswerQuiet.
    #[zbus(signal)]
    async fn quiet_ask(e: &SignalEmitter<'_>) -> zbus::Result<()>;
}

impl Luch {
    /// `Cast`, from D-Bus or luchd itself (`caller`: the D-Bus caller's unique name, whose MediaGo it gets).
    async fn cast_from(
        &self,
        id: String,
        items: Vec<String>,
        options: String,
        conn: &Connection,
        caller: Option<String>,
    ) -> fdo::Result<String> {
        let asked = id.clone();
        let o = cast::Options::parse(&options).map_err(fdo::Error::InvalidArgs)?;
        // What is cast again on another TV when the show moves (MoveShow).
        let own = moving::Own {
            row: asked.clone(),
            items: items.clone(),
            options: serde_json::from_str(&options).unwrap_or(Value::Null),
            caller: caller.clone(),
        };
        let with_nav = o.nav.is_some();
        let forced = match o.transport.as_deref() {
            None | Some("") | Some("auto") => None,
            Some(t) => Some(tv::Kind::parse(t).ok_or_else(|| {
                fdo::Error::InvalidArgs(format!(
                    "transport must be luch, cast, airplay or dlna, not {t}"
                ))
            })?),
        };
        let groups = self.groups().await;
        // A TV reached only by Miracast (on the LAN or over Wi-Fi Direct) has no way that plays media.
        let mirror_only = groups
            .iter()
            .find(|g| g.ways.iter().any(|w| w.id == id))
            .filter(|g| g.ways.iter().all(|w| w.kind == tv::Kind::Miracast));
        let way = tv::pick(&groups, &id, forced, "media")
            .or(mirror_only.map(|g| &g.ways[0]))
            .cloned();
        if forced.is_some() && way.is_none() {
            return Err(fdo::Error::InvalidArgs(format!(
                "{id} cannot be reached that way: see Devices for its transports"
            )));
        }
        // Several things for one TV: the row's id stays the handle, whichever way it plays.
        let id = match way {
            Some(w) if w.kind == tv::Kind::Miracast => {
                return Err(fdo::Error::NotSupported(format!(
                    "{} is a Miracast sink: it shows a mirrored screen (Mirror), not media",
                    w.name
                )));
            }
            Some(w) if w.kind != tv::Kind::Luch => {
                let d = self
                    .tvs
                    .device(&w.id)
                    .ok_or_else(|| fdo::Error::Failed("the TV went away".into()))?;
                // A new show on it: what the TV tells from now on is this one's.
                moving::forget(&id);
                let r = self.cast_to_tv(&id, d, items, o, conn).await;
                // Media is ours to move; a photo or a document ends what was ours (a failure leaves it as it was).
                let had = {
                    let mut s = self.st.lock().await;
                    match r.as_deref() {
                        Ok("media") => {
                            s.own.insert(id.clone(), own);
                            true
                        }
                        Ok(_) => s.own.remove(&id).is_some(),
                        Err(_) => false,
                    }
                };
                if had {
                    changed(conn).await;
                }
                return r;
            }
            Some(w) => w.id,
            None => id,
        };
        if !self.st.lock().await.conns.contains_key(&id) {
            self.connect(id.clone(), conn).await?;
        }
        let c = self.st.lock().await.conns.get(&id).cloned();
        let c = c.ok_or_else(|| fdo::Error::Failed("receiver went away".into()))?;
        let (me, tv) = c
            .addrs
            .ok_or_else(|| fdo::Error::NotSupported("the web receiver cannot play media".into()))?;
        let srv = files()
            .await
            .map_err(|e| fdo::Error::Failed(format!("cannot serve files: {e}")))?;
        // Documents that are not PDF yet are turned into PDF first (LibreOffice; takes a few seconds).
        let mut items = items;
        for i in items.iter_mut() {
            if cast::kind_of(i) == cast::Kind::Document && !i.to_ascii_lowercase().ends_with(".pdf")
            {
                let path = std::path::PathBuf::from(i.strip_prefix("file://").unwrap_or(i));
                let out = std::env::temp_dir().join(format!("luch-doc-{}", std::process::id()));
                let pdf = tokio::task::spawn_blocking(move || cast::to_pdf(&path, &out))
                    .await
                    .map_err(|e| fdo::Error::Failed(e.to_string()))?
                    .map_err(fdo::Error::Failed)?;
                *i = pdf.to_string_lossy().into_owned();
            }
        }
        let base = cast::build(&items, &o, srv, tv, me).map_err(fdo::Error::InvalidArgs)?;
        // A local file the TV cannot play as it is goes converted (PROTOCOL.md 4b, "What the TV cannot play").
        let file = (base["t"] == "media" && o.sources.is_empty())
            .then(|| media_file(&items).or_else(|| media_link(&base, srv)))
            .flatten();
        let welcome = self
            .st
            .lock()
            .await
            .welcomes
            .get(&id)
            .cloned()
            .unwrap_or(Value::Null);
        let mut msg = base.clone();
        let mut converted = false;
        let link = file.as_ref().is_some_and(|p| conv::link::is(p));
        if let Some(p) = file
            .as_ref()
            .filter(|_| !link || !plays_as_is(&base, &welcome))
        {
            let began = std::time::Instant::now();
            match convert_media(&base, p, &welcome, None, srv, tv, me, None).await {
                Ok(Some(m)) => {
                    (msg, converted) = (m, true);
                    if o.moved {
                        started_later(&mut msg, began.elapsed());
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("[luchd] {}: not converted: {e}", p.display()),
            }
        }
        let wire_kind = msg["t"].as_str().unwrap_or("").to_string();
        let kind = if wire_kind == "open_app" {
            "app".to_string()
        } else {
            wire_kind.clone()
        };
        // A new show: an earlier stop no longer holds its answers back (see show_waits).
        {
            let mut s = self.st.lock().await;
            s.stopped.remove(&id);
            moving::forget(&id);
            match &file {
                Some(p) => s.converts.insert(
                    id.clone(),
                    Retry {
                        path: p.clone(),
                        base: base.clone(),
                        tried: converted,
                        tv,
                        me,
                        seq: RETRY_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                    },
                ),
                None => s.converts.remove(&id),
            };
        }
        let answer = loop {
            let mut events = c.events.subscribe();
            c.cmd
                .send(Cmd::Send(msg.clone()))
                .await
                .map_err(|_| fdo::Error::Failed("channel closed".into()))?;
            let answer = timeout(FIRST_ANSWER, async {
                loop {
                    match events.recv().await {
                        Ok(v) => {
                            if v["t"] == "error"
                                && v["why"] == "cannot_decode"
                                && v["for"] == wire_kind.as_str()
                            {
                                return Err(Answer::CannotDecode(v));
                            }
                            if let Some(a) = first_answer(&v, &wire_kind, &kind) {
                                return a.map_err(Answer::Other);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(_) => return Err(Answer::Other("channel closed".to_string())),
                    }
                }
            })
            .await
            .map_err(|_| fdo::Error::Failed("the receiver did not answer".into()))?;
            // The TV cannot decode it: once more, converted for what it says (PROTOCOL.md 4b).
            if let (Err(Answer::CannotDecode(v)), Some(p)) = (&answer, &file) {
                let codec = v["format"]["codec"].as_str().unwrap_or("").to_string();
                let again = self
                    .st
                    .lock()
                    .await
                    .converts
                    .get_mut(&id)
                    .filter(|r| !r.tried)
                    .map(|r| r.tried = true);
                if again.is_some() {
                    match convert_media(&base, p, &welcome, Some(codec), srv, tv, me, None).await {
                        Ok(Some(m)) => {
                            msg = m;
                            continue;
                        }
                        Ok(None) => {}
                        Err(e) => eprintln!("[luchd] {}: not converted: {e}", p.display()),
                    }
                }
            }
            break answer;
        };
        answer.map_err(|a| fdo::Error::Failed(a.into()))?;
        // The other episode a media_go asked for, if it was one: answered. Its next MediaGo goes to this caller.
        let other = {
            let mut s = self.st.lock().await;
            s.nav_waits.answered(&id);
            let before = s.casters.go_to(&id).and_then(|(_, who)| who);
            s.casters.cast(&id, &asked, caller.as_deref());
            if kind == "media" {
                s.own.insert(id.clone(), own);
            } else {
                s.own.remove(&id);
            }
            before.is_some() && before != caller && !s.no_nav.contains(&id)
        };
        if kind == "media" {
            changed(conn).await;
        }
        // Another sender's cast without episodes: the TV drops the last one's buttons.
        if other && !with_nav {
            let _ = self.send_to(&id, nav::media_nav(Value::Null)).await;
        }
        Ok(kind)
    }

    /// The id a mirroring is kept under, from any id of the same TV: Mirror takes a TV's row (say its DLNA or Cast
    /// id) and mirrors by one of its ways (its AirPlay device), so StopMirror and Stats by the row find it too.
    async fn mirror_key(&self, id: String) -> String {
        if self.st.lock().await.mirrors.contains_key(&id) {
            return id;
        }
        let groups = self.groups().await;
        let Some(g) = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id)) else {
            return id;
        };
        let s = self.st.lock().await;
        g.ways
            .iter()
            .find(|w| s.mirrors.contains_key(&w.id))
            .map(|w| w.id.clone())
            .unwrap_or(id)
    }

    /// The AirPlay device a group's member `id` names: an `airplay:` id, or a row that is no Luch receiver and has
    /// an AirPlay way.
    async fn group_airplay(&self, id: &str) -> Option<tv::Device> {
        if id.starts_with("airplay:") {
            return self.tvs.device(id).filter(|d| d.kind == tv::Kind::AirPlay);
        }
        self.airplay_way(id).await
    }

    /// `AddToGroup` of an AirPlay device: a speaker of the group `member` plays in, from the group's next D on.
    async fn add_airplay(
        &self,
        member: String,
        d: tv::Device,
        role: String,
        conn: &Connection,
    ) -> fdo::Result<()> {
        if !role.is_empty() {
            airplay_role(&d.name, &role)?;
        }
        let id = d.id.clone();
        let ctl = {
            let s = self.st.lock().await;
            if !s.groups.contains_key(&member) {
                return Err(fdo::Error::InvalidArgs(format!(
                    "{member} is not playing in a group"
                )));
            }
            s.mirrors[&member].clone()
        };
        let sp = airplay_speaker(&self.st, conn, &d, &self.sender_id, &self.host).await?;
        let asks = sp.asks.clone();
        {
            let mut s = self.st.lock().await;
            // Busy from now on: a second join of it, or a show of its own, is refused meanwhile.
            if s.mirrors.contains_key(&id) {
                return Err(fdo::Error::Failed(format!(
                    "{} is playing already: stop it first",
                    d.name
                )));
            }
            s.mirrors.insert(id.clone(), ctl.clone());
        }
        let (tx, rx) = oneshot::channel();
        let failed = match ctl.send(mirror::Ctl::JoinAirPlay(sp, tx)).await {
            Err(_) => Some("the group ended".to_string()),
            Ok(()) => match timeout(Duration::from_secs(10), rx).await {
                Ok(Ok(Ok(()))) => None,
                Ok(Ok(Err(e))) => Some(e),
                Ok(Err(_)) => Some("the group ended".to_string()),
                Err(_) => Some(format!("{} did not answer", d.name)),
            },
        };
        let mut s = self.st.lock().await;
        if let Some(e) = failed {
            s.mirrors.remove(&id);
            return Err(fdo::Error::Failed(e));
        }
        let gid = s.groups[&member].clone();
        s.groups.insert(id.clone(), gid);
        if let Some(stats) = s.stats.get(&member).cloned() {
            s.stats.insert(id.clone(), stats);
        }
        s.sources.insert(id.clone(), "audio".into());
        s.airplay.insert(id, asks);
        drop(s);
        changed(conn).await;
        Ok(())
    }

    /// The AirPlay device of row `id`, when that row is no Luch receiver and has an AirPlay way.
    async fn airplay_way(&self, id: &str) -> Option<tv::Device> {
        let groups = self.groups().await;
        let g = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id))?;
        if g.ways[0].kind == tv::Kind::Luch {
            return None;
        }
        let w = g.ways.iter().find(|w| w.kind == tv::Kind::AirPlay)?;
        self.tvs.device(&w.id)
    }

    /// The Google Cast device of the TV way `id` leads to, when it has one: it wakes the TV for AirPlay
    /// (`airplay_again`).
    async fn cast_way(&self, id: &str) -> Option<tv::Device> {
        let groups = self.groups().await;
        let g = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id))?;
        // A TV's Cast, never a speaker's (a speaker has no screen to wake).
        let w = g
            .ways
            .iter()
            .find(|w| w.kind == tv::Kind::Cast && w.screen)?;
        self.tvs.device(&w.id)
    }

    /// Every TV with the ways to it, from the Luch receivers and the TVs found.
    async fn groups(&self) -> Vec<tv::Group> {
        let s = self.st.lock().await;
        let luch: Vec<tv::Entry> = s
            .found
            .values()
            .filter(|r| listed(&s, r))
            .map(|r| tv::Entry {
                kind: tv::Kind::Luch,
                id: r.id.clone(),
                name: r.name.clone(),
                model: r.model.clone(),
                address: r.address.clone(),
                ifname: r.ifname.clone(),
                port: r.port,
                can: tv::luch_can(&r.id),
                screen: true,
                media_last: false,
                possible: false,
            })
            .collect();
        drop(s);
        let others = self.tvs.devices();
        let lan: Vec<tv::Entry> = luch
            .into_iter()
            .chain(others.iter().map(tv::Entry::from))
            .collect();
        // Miracast TVs heard over Wi-Fi Direct: beside the same TV's LAN row when it can be told (p2p/sightings.rs).
        let p2p = p2p::sightings::entries(&lan);
        tv::group(lan.into_iter().chain(p2p))
    }

    /// `Cast` to a TV without Luch: the same message a Luch receiver would get, played through the TV's own way.
    /// Several photos are an album the TV turns through (tv/album.rs), with `interval` a slideshow; a document is
    /// shown as pictures of its pages (`slides_to_tv`).
    async fn cast_to_tv(
        &self,
        row: &str,
        d: tv::Device,
        items: Vec<String>,
        mut o: cast::Options,
        conn: &Connection,
    ) -> fdo::Result<String> {
        if let Some(doc) = items
            .iter()
            .find(|i| cast::kind_of(i) == cast::Kind::Document)
        {
            if cast::is_url(doc) {
                return Err(fdo::Error::InvalidArgs(
                    "a document has to be a file on this computer".into(),
                ));
            }
            let path = std::path::PathBuf::from(doc.strip_prefix("file://").unwrap_or(doc));
            let name = o.title.clone().unwrap_or_else(|| {
                path.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
            let out = std::env::temp_dir().join(format!("luch-doc-{}", std::process::id()));
            let pdf = tokio::task::spawn_blocking(move || cast::to_pdf(&path, &out))
                .await
                .map_err(|e| fdo::Error::Failed(e.to_string()))?
                .map_err(fdo::Error::Failed)?;
            self.slides_to_tv(row, &d, &pdf, &name, o.start.max(0.0) as usize, conn)
                .await?;
            return Ok("doc".into());
        }
        // Such a TV cannot send a page's headers: a link that needs them goes through luchd.
        if !o.headers.is_empty() && o.via.is_none() {
            o.via = Some("sender".into());
        }
        let me = tv::local_for(d.address)
            .map_err(|e| fdo::Error::Failed(format!("no way to {}: {e}", d.address)))?;
        let srv = files()
            .await
            .map_err(|e| fdo::Error::Failed(format!("cannot serve files: {e}")))?;
        let mut msg =
            cast::build(&items, &o, srv, d.address, me).map_err(fdo::Error::InvalidArgs)?;
        // A local file the TV cannot play as it is goes converted, planned from what such a TV plays (PROTOCOL.md
        // 4b, "Cast, AirPlay and DLNA TVs").
        let mut converted = false;
        // As it is, for a DLNA TV that refuses the converted playlist.
        let orig = msg.clone();
        let file = (msg["t"] == "media" && o.sources.is_empty())
            .then(|| media_file(&items).or_else(|| media_link(&msg, srv)))
            .flatten();
        // What can fail cheaply fails before a conversion is begun.
        tv::Media::from_message(&msg).map_err(fdo::Error::NotSupported)?;
        if let (Some(welcome), Some(p)) = (tv_welcome(&d), &file) {
            let began = std::time::Instant::now();
            match convert_media(&msg, p, &welcome, None, srv, d.address, me, None).await {
                Ok(Some(c)) => {
                    (msg, converted) = (c, true);
                    if o.moved {
                        started_later(&mut msg, began.elapsed());
                    }
                }
                Ok(None) => {}
                Err(e) => eprintln!("[luchd] {}: not converted: {e}", p.display()),
            }
        }
        if !converted {
            // What it played converted before ends: it plays this now.
            srv.end_conv(d.address);
        }
        let kind = msg["t"].as_str().unwrap_or("").to_string();
        let mut m = tv::Media::from_message(&msg).map_err(fdo::Error::NotSupported)?;
        m.fmp4 = converted;
        // A DLNA TV is told the playlist under the name its sink gave HLS (x-mpegurl or Apple's).
        if let (true, tv::Control::Dlna { sink, .. }) = (converted, &d.control) {
            let video = match &file {
                Some(f) if !conv::link::is(f) => {
                    !cast::mime_of(&f.to_string_lossy()).starts_with("audio/")
                }
                _ => !orig["src"][0]["mime"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with("audio/"),
            };
            if let Some(name) = tv::dlna::hls_name(sink, video) {
                // Served under the name it is told, which some TVs compare.
                srv.set_mime(&m.url, &name);
                m.mime = name;
            }
        }
        let album = tv::album::from_message(&msg)
            .ok()
            .filter(|a| a.items.len() > 1 || o.interval.is_some());
        match d.kind {
            tv::Kind::Dlna => tv::dlna::prepare(srv, &m),
            tv::Kind::Cast => tv::castv2::prepare(srv, &mut m),
            tv::Kind::Luch | tv::Kind::AirPlay | tv::Kind::Miracast => {}
        }
        let urls: Vec<String> = msg["items"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|i| i["url"].as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        // An AirPlay device's photos come from our files, read here (`/photo` or mirrored as stills).
        let load: airplay::still::Load = {
            let (urls, http) = (Arc::new(urls.clone()), self.http.clone());
            Arc::new(move |n| {
                let (urls, http) = (urls.clone(), http.clone());
                Box::pin(async move {
                    let u = urls.get(n).ok_or("no such photo")?;
                    srv.read(u, &http).await
                })
            })
        };
        // Which way, to what, with what, as every sender logs it (no names, no links): a black screen on the TV is
        // otherwise a silent log.
        eprintln!(
            "[luchd] show: {kind} x{} to {} ({}), {}",
            urls.len().max(1),
            d.kind.as_str(),
            d.model,
            if converted { "converted" } else { "as it is" }
        );
        // A play that fails, on any TV, ends the conversion made for it.
        let mut ends = EndConv(converted.then_some((srv, d.address)));
        let (session, states) = match (d.kind, album) {
            (tv::Kind::AirPlay, Some(a)) => {
                // Several photos: mirrored as stills, which turn without a new connection each.
                self.airplay_stills(&d, a.items.len(), a.index, load, conn)
                    .await?
            }
            (_, Some(a)) => tv::show_photos(&d, a, &self.http)
                .await
                .map_err(fdo::Error::Failed)?,
            (tv::Kind::AirPlay, None) if matches!(&d.control, tv::Control::AirPlay(i) if i.old_way()) =>
            {
                // A FairPlay-only device (XGIMI, Apple TV 3): its pictures are mirrored as stills; videos and links
                // go by AirPlay 1's `/play` to its web server, its `_airplay._tcp` port, unpaired.
                let tv::Control::AirPlay(info) = &d.control else {
                    return Err(fdo::Error::Failed(format!(
                        "{} is no AirPlay device",
                        d.name
                    )));
                };
                if m.photo {
                    let index = msg["index"].as_u64().unwrap_or(0) as usize;
                    self.airplay_stills(&d, urls.len().max(1), index, load, conn)
                        .await?
                } else {
                    let port = info.web_port().ok_or_else(|| {
                        fdo::Error::NotSupported(format!(
                            "{}: its AirPlay plays videos by AirPlay 1's web server, which has not announced \
                             itself (_airplay._tcp) yet: try again in a moment, or use its Google Cast or DLNA way",
                            d.name
                        ))
                    })?;
                    let target = airplay::target(&d, info, &self.sender_id, &self.host)
                        .ok_or_else(|| {
                            fdo::Error::NotSupported(format!(
                                "{}: {}",
                                d.name,
                                airplay::FAIRPLAY_WORDS
                            ))
                        })?;
                    let fail =
                        |e: airplay::session::Fail| fdo::Error::Failed(format!("{}: {e}", d.name));
                    let link = airplay::session::web_link(&target, port)
                        .await
                        .map_err(fail)?;
                    airplay::play::play(&target, &d.id, link, m, &self.http, None)
                        .await
                        .map_err(fail)?
                }
            }
            (tv::Kind::AirPlay, None) => {
                // Its pairing is ours: a code or a password it asks for is told as for its sound.
                let (target, link) =
                    airplay_link(&self.st, conn, &d, &self.sender_id, &self.host).await?;
                // A photo goes as it is (`/photo`, a JPEG); one it cannot take that way is mirrored as a still.
                let index = msg["index"].as_u64().unwrap_or(0) as usize;
                let jpeg =
                    match (m.photo, urls.get(index)) {
                        (true, Some(u)) => Some(srv.read(u, &self.http).await.map_err(|e| {
                            fdo::Error::Failed(format!("{}: the photo: {e}", d.name))
                        })?),
                        _ => None,
                    };
                let fail =
                    |e: airplay::session::Fail| fdo::Error::Failed(format!("{}: {e}", d.name));
                match airplay::play::play(&target, &d.id, link, m, &self.http, jpeg).await {
                    Err(airplay::session::Fail::Other(w)) if w == airplay::play::NO_PHOTO => {
                        eprintln!("[luchd] {}: {w}: mirroring the photo", d.name);
                        self.airplay_stills(&d, urls.len().max(1), index, load, conn)
                            .await?
                    }
                    r => r.map_err(fail)?,
                }
            }
            (_, None) => match tv::play(&d, m, &self.http).await {
                // A DLNA TV that refuses the converted playlist gets the file as it is, once (PROTOCOL.md 4b).
                Err(e) if converted && d.kind == tv::Kind::Dlna => {
                    eprintln!(
                        "[luchd] {}: refused the converted playlist ({e}): the file as it is",
                        d.name
                    );
                    srv.end_conv(d.address);
                    let m = tv::Media::from_message(&orig).map_err(fdo::Error::NotSupported)?;
                    tv::dlna::prepare(srv, &m);
                    tv::play(&d, m, &self.http)
                        .await
                        .map_err(fdo::Error::Failed)?
                }
                r => r.map_err(fdo::Error::Failed)?,
            },
        };
        ends.0 = None;
        let (session, states) = match o.interval {
            Some(secs) if kind == "photo" => {
                tv::album::slideshow(session, states, Duration::from_secs_f64(secs))
            }
            _ => (session, states),
        };
        eprintln!("[luchd] {} plays {kind} over {}", d.name, d.kind.as_str());
        self.follow_tv(row, &d, session, states, conn).await;
        Ok(kind)
    }

    /// Photos mirrored as stills on an AirPlay device, through its pairing (airplay/still.rs).
    async fn airplay_stills(
        &self,
        d: &tv::Device,
        count: usize,
        index: usize,
        load: airplay::still::Load,
        conn: &Connection,
    ) -> fdo::Result<(tv::Session, mpsc::UnboundedReceiver<Value>)> {
        let cast = self.cast_way(&d.id).await;
        wake_first(cast.as_ref(), &d.name).await;
        let (target, link) = airplay_link(&self.st, conn, d, &self.sender_id, &self.host).await?;
        let render: airplay::still::Render = Arc::new(|b, size| airplay::still::decode(&b, size));
        let coder = tokio::task::spawn_blocking(airplay::still::Coder::best)
            .await
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let again = airplay_again(&self.st, conn, d, &self.sender_id, &self.host, cast);
        airplay::still::show(&target, link, count, index, load, render, coder, again)
            .await
            .map_err(|e| fdo::Error::Failed(format!("{}: {e}", d.name)))
    }

    /// What plays on a TV row now: StopCast, MediaCmd and SetVolume reach it, its states are told as
    /// MediaStateChanged, and its files are no longer served once it stops.
    async fn follow_tv(
        &self,
        row: &str,
        d: &tv::Device,
        session: tv::Session,
        mut states: mpsc::UnboundedReceiver<Value>,
        conn: &Connection,
    ) {
        self.tvs.start(row, session.clone()).await;
        changed(conn).await;
        let (conn, row, tvs, address) =
            (conn.clone(), row.to_string(), self.tvs.clone(), d.address);
        tokio::spawn(async move {
            while let Some(v) = states.recv().await {
                // A session something newer replaced on this TV is no longer news, and its files stay for the new one.
                if tvs.with(&row, |s| !s.same(&session)).await == Some(true) {
                    continue;
                }
                media_changed(&conn, &row, &v).await;
                if v["state"] == "stopped" {
                    if let Some(srv) = FILES.get() {
                        srv.forget(address);
                    }
                    changed(&conn).await;
                }
            }
        });
    }

    /// A PDF on a TV without Luch, its pages as pictures of the TV's size (present::Slides): Cast and DLNA show
    /// each by its link, AirPlay has each mirrored as a still. Pages are made when first shown and the next ones
    /// ahead. Returns the session (turned by `photo_index`, `next`, `prev`, `blank`) and the number of pages.
    async fn slides_to_tv(
        &self,
        row: &str,
        d: &tv::Device,
        pdf: &std::path::Path,
        name: &str,
        start: usize,
        conn: &Connection,
    ) -> fdo::Result<(tv::Session, usize)> {
        let p = pdf.to_path_buf();
        let slides =
            tokio::task::spawn_blocking(move || present::Slides::new(&p, present::TV_SLIDE))
                .await
                .map_err(|e| fdo::Error::Failed(e.to_string()))?
                .map_err(fdo::Error::Failed)?;
        let slides = Arc::new(slides);
        let pages = slides.pages;
        let start = start.min(pages.saturating_sub(1));
        // The first slide made here: a missing tool is told now, not as a TV that shows nothing.
        let t = std::time::Instant::now();
        slides.ready(start).await.map_err(fdo::Error::Failed)?;
        eprintln!(
            "[luchd] {name}: {pages} slides, the first made in {} ms",
            t.elapsed().as_millis()
        );
        let (session, states) = if d.kind == tv::Kind::AirPlay {
            let s = slides.clone();
            let load: airplay::still::Load = Arc::new(move |n| {
                let s = s.clone();
                Box::pin(async move {
                    s.ready_and_ahead(n).await?;
                    tokio::fs::read(s.path(n)).await.map_err(|e| e.to_string())
                })
            });
            self.airplay_stills(d, pages, start, load, conn).await?
        } else {
            let me = tv::local_for(d.address)
                .map_err(|e| fdo::Error::Failed(format!("no way to {}: {e}", d.address)))?;
            let srv = files()
                .await
                .map_err(|e| fdo::Error::Failed(format!("cannot serve files: {e}")))?;
            let picture = |path: std::path::PathBuf, file: &str, title: String| {
                let t = srv.share(cast::Item::File(path), d.address, "image/jpeg");
                tv::Media {
                    url: srv.url(me, &t, file),
                    mime: "image/jpeg".into(),
                    title,
                    photo: true,
                    ours: true,
                    ..Default::default()
                }
            };
            let items = (0..pages)
                .map(|n| {
                    picture(
                        slides.path(n),
                        &format!("slide-{}.jpg", n + 1),
                        format!("{name} {}/{pages}", n + 1),
                    )
                })
                .collect();
            let mut album = tv::album::Album::new(items, start);
            if slides.black().await {
                album.blank = Some(picture(slides.black_path(), "black.jpg", name.to_string()));
            }
            let s = slides.clone();
            album.prepare = Some(Arc::new(move |n| {
                let s = s.clone();
                Box::pin(async move { s.ready_and_ahead(n).await })
            }));
            tv::show_photos(d, album, &self.http)
                .await
                .map_err(fdo::Error::Failed)?
        };
        // The slides stay as long as the session: its states end with it.
        let (s2, mut st2) = (slides, states);
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(v) = st2.recv().await {
                let _ = tx.send(v);
            }
            drop(s2);
        });
        eprintln!("[luchd] {} shows {name} over {}", d.name, d.kind.as_str());
        self.follow_tv(row, d, session.clone(), rx, conn).await;
        Ok((session, pages))
    }

    async fn send_to(&self, id: &str, v: Value) -> fdo::Result<()> {
        let c = self.st.lock().await.conns.get(id).cloned();
        let c = c.ok_or_else(|| fdo::Error::InvalidArgs(format!("not connected: {id}")))?;
        c.cmd
            .send(Cmd::Send(v))
            .await
            .map_err(|_| fdo::Error::Failed("channel closed".into()))
    }
}

/// The background search for Miracast screens (p2p/scout.rs): what it hears is listed (an MS-MICE sink also at its
/// LAN address), never while this computer shows something; a picker's caller leaving the bus closes its picker.
fn start_scout(conn: &Connection, st: &Shared, tvs: &Arc<tv::Tvs>) {
    p2p::scout::load();
    let st = st.clone();
    let busy: p2p::scout::Busy = Arc::new(move || {
        let st = st.clone();
        Box::pin(async move {
            let s = st.lock().await;
            !s.mirrors.is_empty()
                || !s.casts.is_empty()
                || direct::busy()
                || p2p::busy().is_some()
                || p2p::session::held().is_some()
        })
    });
    let (c, t) = (conn.clone(), tvs.clone());
    let found: p2p::scout::Found = Arc::new(move |sinks: Vec<p2p::Sink>| {
        if sinks.is_empty() {
            return;
        }
        p2p::sightings::note(&sinks);
        for s in &sinks {
            // One row per sink, at its first IPv4 address: a link-local IPv6 one has no interface to go out on, and
            // a second address would be a second row of the same TV.
            for ip in s
                .mice
                .iter()
                .flat_map(|m| m.ips.iter().filter(|i| i.is_ipv4()).take(1))
            {
                let host = &s.mice.as_ref().unwrap().host;
                if let Some(d) = tv::wfd::mice::device(
                    &s.name,
                    &ip.to_string(),
                    0,
                    &HashMap::from([("container_id".to_string(), format!("{host}@{ip}"))]),
                ) {
                    t.saw(d);
                }
            }
        }
        let c = c.clone();
        tokio::spawn(async move { changed(&c).await });
    });
    let scout = p2p::scout::start(
        Arc::new(p2p::SystemRadio),
        Arc::new(p2p::scout::on),
        busy,
        found,
    );
    let conn = conn.clone();
    tokio::spawn(async move {
        let Ok(bus) = zbus::fdo::DBusProxy::new(&conn).await else {
            return;
        };
        let Ok(mut gone) = bus.receive_name_owner_changed().await else {
            return;
        };
        while let Some(s) = gone.next().await {
            if let Ok(a) = s.args() {
                if a.new_owner().is_none() {
                    scout.close(a.name());
                    scout.close(&format!("find {}", a.name()));
                }
            }
        }
    });
}

/// A move's steps in luchd (moving.rs): `Cast` or `Mirror` on the new TV, StopCast or StopMirror, the tracks as
/// MediaCmd, the words as a notification and ShowMoved.
struct MoveSteps {
    luch: Luch,
    conn: Connection,
    /// The rows' ids.
    from: String,
    to: String,
    /// The id the old show runs under.
    on: String,
    /// What was cast there; None for a mirror or this computer's sound.
    own: Option<moving::Own>,
    plan: Option<luch_proto::handover::Plan>,
    /// How the mirror captures ("fast", "monitor", ..., "audio").
    source: String,
    /// A mirror whose session tells when the TV shows it (moving::session): Mirror's return is not enough.
    waits: bool,
    /// The end was said, and the TVs let go then.
    said: std::sync::atomic::AtomicBool,
}

impl MoveSteps {
    /// The id the new TV's media runs under (its Luch receiver's own id, else its row's).
    async fn new_id(&self) -> String {
        let s = self.luch.st.lock().await;
        s.own
            .iter()
            .find(|(_, o)| o.row == self.to)
            .map_or(self.to.clone(), |(id, _)| id.clone())
    }
}

/// An error's words, without zbus's name for it.
fn words_of(e: fdo::Error) -> String {
    match e {
        fdo::Error::Failed(w)
        | fdo::Error::InvalidArgs(w)
        | fdo::Error::NotSupported(w)
        | fdo::Error::AccessDenied(w) => w,
        e => e.to_string(),
    }
}

impl moving::Steps for MoveSteps {
    async fn start_new(&self) -> Result<bool, String> {
        match (&self.own, &self.plan) {
            (Some(own), Some(plan)) => {
                let options = moving::options(&own.options, plan).to_string();
                self.luch
                    .cast_from(
                        self.to.clone(),
                        own.items.clone(),
                        options,
                        &self.conn,
                        own.caller.clone(),
                    )
                    .await
                    .map(|_| false)
                    .or_else(|e| match words_of(e) {
                        // Sent, but no answer in time: it may still start, so it is the move's to stop.
                        w if w == "the receiver did not answer" => Ok(false),
                        w => Err(w),
                    })
            }
            // A mirror runs as a second session while the first goes on: up once the TV shows it.
            _ => {
                let p2p_before = p2p::session::held().is_some();
                self.luch
                    .mirror_sized(self.to.clone(), self.source.clone(), 0, 0, &self.conn)
                    .await
                    .map_err(words_of)?;
                // Miracast over the LAN that went on over Wi-Fi Direct is still connecting.
                let waits = self.waits || (!p2p_before && p2p::session::held().is_some());
                if waits {
                    // Its session tells when it shows: until then (the person accepting it on the TV, a screen
                    // picker) the 30 s do not run; the session's own limits end it.
                    moving::session(
                        &self.to,
                        json!({"state": "waiting", "reason": "connecting"}),
                    );
                }
                Ok(!waits)
            }
        }
    }

    async fn stop_new(&self) {
        let r = match self.own {
            Some(_) => {
                let id = self.new_id().await;
                self.luch.stop_cast(id, &self.conn).await
            }
            None => self.luch.stop_mirror(self.to.clone()).await,
        };
        if let Err(e) = r {
            eprintln!("[luchd] move: the new TV not stopped: {e}");
        }
    }

    async fn stop_old(&self) {
        let r = match self.own {
            Some(_) => {
                // Its stop says "moved": the browser that cast it follows the show instead of ending it.
                moving::stopping(&self.on);
                self.luch.stop_cast(self.on.clone(), &self.conn).await
            }
            None => self.luch.stop_mirror(self.from.clone()).await,
        };
        if let Err(e) = r {
            eprintln!("[luchd] move: the old TV not stopped: {e}");
        }
    }

    async fn track(&self, cmd: Value) {
        let id = self.new_id().await;
        if let Err(e) = self.luch.media_cmd(id, cmd.to_string()).await {
            eprintln!("[luchd] move: track {cmd} not asked: {e}");
        }
    }

    async fn say(&self, words: &str, moved: bool) {
        eprintln!("[luchd] {words}");
        // Over once said: another move of either TV may be asked as soon as ShowMoved is heard (the tracks that
        // still follow are the new TV's own).
        if !self.said.swap(true, std::sync::atomic::Ordering::SeqCst) {
            let mut s = self.luch.st.lock().await;
            s.moving.remove(&self.from);
            s.moving.remove(&self.to);
        }
        let words = moving::words_in(update::lang(), words);
        note(&self.conn, "Luch", &words, 0).await;
        if let Ok(e) = SignalEmitter::new(&self.conn, p::DBUS_PATH) {
            let _ = Luch::show_moved(&e, &self.from, &self.to, moved, &words).await;
        }
    }
}

/// Says that an integration changed.
async fn integrations_changed(conn: &Connection, id: &str, error: &str) {
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::integrations_changed(&e, id, error).await;
    }
}

async fn changed(conn: &Connection) {
    tray::changed();
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::receivers_changed(&e).await;
    }
}

// ---------- updates (update.rs) ----------

fn update_json(upd: &Updates) -> String {
    let mut s = upd.lock().unwrap();
    let kind = update::kind();
    // Root's luch-kms waits to be made again from the user's new copy after an update, also after the restart that
    // finished it; once made (from the menu, luchctl or by hand), it is no longer asked for. The update keeps both in
    // the settings as soon as install.sh says so, so these are the settings.
    let (setcap, from) = heal_setcap(&kind);
    s.setcap = setcap;
    s.setcap_from = from;
    s.json(&kind, update::lang()).to_string()
}

/// Heals what an older luchd left about root's luch-kms ([`update::heal`]) and says what is still asked for: root's
/// copy and the user's copy it is made from.
fn heal_setcap(kind: &update::Kind) -> (Option<String>, Option<String>) {
    let mut saved = update::settings();
    let exe = std::env::current_exe().ok();
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let dir = exe.as_deref().and_then(std::path::Path::parent);
    for (k, v) in update::heal(&saved, kind, dir, uid, update::kms_ready) {
        update::set(k, &v);
        saved.insert(k.to_string(), v);
    }
    let get = |k: &str| saved.get(k).filter(|v| !v.is_empty()).cloned();
    let (setcap, from) = (get("setcap"), get("setcap_from"));
    tray::fast_asked(setcap.is_some() && from.is_some());
    (setcap, from)
}

/// Gives the fast mode its permission again (the tray, the notification): polkit asks for the password, root makes
/// its luch-kms from the user's copy (update::KMS_ROOT_SH). One at a time; nothing to do once it is made. What went
/// wrong is told in a notification (a dialog the person closed is not).
async fn allow_fast(conn: Connection, upd: Updates) {
    static ASKING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if ASKING.swap(true, std::sync::atomic::Ordering::SeqCst) {
        return;
    }
    let lang = update::lang();
    let why = match heal_setcap(&update::kind()) {
        (None, _) => None,
        (Some(_), None) => Some(update::fast_failed(lang, true).to_string()),
        (Some(kms), Some(from)) => match update::SETCAP
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())
        {
            None => Some(format!("{} (setcap)", update::fast_failed(lang, false))),
            Some(setcap) => {
                let argv = update::allow_argv(setcap, &kms, &from);
                match tokio::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .stdin(std::process::Stdio::null())
                    .output()
                    .await
                {
                    Ok(o) if o.status.success() => None,
                    // pkexec: 126, the person closed the password dialog.
                    Ok(o) if o.status.code() == Some(126) => None,
                    Ok(o) => {
                        let err = String::from_utf8_lossy(&o.stderr).trim().to_string();
                        eprintln!("[luchd] fast mode not allowed: {err}");
                        Some(format!("{}: {err}", update::fast_failed(lang, false)))
                    }
                    Err(e) => {
                        eprintln!("[luchd] fast mode: pkexec: {e}");
                        Some(format!("{}: pkexec: {e}", update::fast_failed(lang, false)))
                    }
                }
            }
        },
    };
    // Made or not, the state as it is now, for the window, the menus and the tray.
    let _ = update_json(&upd);
    update_changed(&conn).await;
    ASKING.store(false, std::sync::atomic::Ordering::SeqCst);
    if let Some(why) = why {
        note(&conn, "Luch", &markup(&why), 0).await;
    }
}

async fn update_changed(conn: &Connection) {
    if let Ok(iface) = conn
        .object_server()
        .interface::<_, Luch>(p::DBUS_PATH)
        .await
    {
        let _ = iface
            .get()
            .await
            .update_changed(iface.signal_emitter())
            .await;
    }
}

fn set_update_state(upd: &Updates, state: &str) {
    let mut s = upd.lock().unwrap();
    s.state = state.into();
    if state != "failed" {
        s.error.clear();
    }
}

/// Asks GitHub (or `LUCH_UPDATE_URL`) for the latest release once. `quiet`: a failure is only logged (the daily
/// check without network), not shown.
async fn check_once(conn: &Connection, upd: &Updates, quiet: bool) -> Result<(), String> {
    let busy = |s: &str| matches!(s, "downloading" | "installing" | "waiting" | "restarting");
    if busy(&upd.lock().unwrap().state) {
        return Ok(());
    }
    set_update_state(upd, "checking");
    update_changed(conn).await;
    let r = update::fetch(&reqwest::Client::new(), &update::url()).await;
    update::set("checked", &update::now().to_string());
    let out = match r {
        Ok(rel) => {
            update::set("latest", &rel.version);
            update::set("page", &rel.page);
            let mut s = upd.lock().unwrap();
            s.latest = Some(rel);
            s.state = "idle".into();
            s.error.clear();
            Ok(())
        }
        Err(e) => {
            eprintln!("[luchd] update check: {e}");
            let mut s = upd.lock().unwrap();
            s.state = if quiet { "idle" } else { "failed" }.into();
            s.error = if quiet { String::new() } else { e.clone() };
            Err(e)
        }
    };
    update_changed(conn).await;
    out
}

/// The daily check, and the one notification per new version. A start right after an update says it is done.
async fn check_updates(conn: Connection, upd: Updates, st: Shared, tvs: Arc<tv::Tvs>) {
    let lang = update::lang();
    // The person's copies of GNOME's extension, Plasma's widget and the menus, as this Luch ships them; then the tray.
    let (updated, ext_relogin) = desktop::update_copies().await;
    for id in updated {
        integrations_changed(&conn, id, "").await;
    }
    // Upgraded from the package that carried the file managers' menus itself: the person keeps them.
    if let Some((ids, title, body)) = desktop::restore_menus(lang).await {
        for id in ids {
            integrations_changed(&conn, id, "").await;
        }
        let _ = notify_button(&conn, &title, &body, None).await;
    }
    desktop::apply_tray().await;
    // What an older luchd left about the fast mode heals now; the one password left is offered once per version, here
    // as in the window, the menus and the tray.
    // GNOME's extension asks in its own dialog: not twice.
    if let (Some(_), Some(_)) = heal_setcap(&update::kind()) {
        if update::setting("setcap_notified").as_deref() != Some(update::current())
            && !desktop::shell_asks_fast().await
        {
            update::set("setcap_notified", update::current());
            let (title, body, button) = update::fast_notice(lang);
            let (conn, upd) = (conn.clone(), upd.clone());
            tokio::spawn(async move {
                if notify_button(&conn, title, body, Some(button)).await {
                    allow_fast(conn, upd).await;
                }
            });
        }
    }
    if let Some(v) = update::setting("updating").filter(|v| v == update::current()) {
        update::set("updating", "");
        let relogin = update::setting("relogin").as_deref() == Some("1") || ext_relogin;
        update::set("relogin", "");
        let body = match (relogin, lang) {
            (false, _) => "",
            (true, "ru") => "Меню в верхней панели обновится при следующем входе в систему.",
            (true, "uk") => "Меню у верхній панелі оновиться під час наступного входу в систему.",
            (true, _) => "The menu in the top bar updates at your next login.",
        };
        let title = match lang {
            "ru" => format!("Луч обновлён до {v}"),
            "uk" => format!("Luch оновлено до {v}"),
            _ => format!("Luch is updated to {v}"),
        };
        let _ = notify_button(&conn, &title, body, None).await;
    }
    // Not at once: the login has more urgent things to do.
    tokio::time::sleep(Duration::from_secs(60)).await;
    loop {
        if !update::check_on() {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            continue;
        }
        let last = update::setting("checked").and_then(|t| t.parse().ok());
        let wait = update::next_in(last, update::now());
        if !wait.is_zero() {
            // At most an hour at a time: a suspended laptop's clock jumps, and the switch may change.
            tokio::time::sleep(wait.min(Duration::from_secs(3600))).await;
            continue;
        }
        if check_once(&conn, &upd, true).await.is_ok() {
            let latest = upd.lock().unwrap().latest.clone();
            if let Some(rel) = latest.filter(|r| update::newer(&r.version, update::current())) {
                if update::setting("notified").as_deref() != Some(rel.version.as_str()) {
                    update::set("notified", &rel.version);
                    let kind = update::kind();
                    let (title, body, button) = update::notice(&rel.version, &kind, lang);
                    let (conn, upd, st, tvs) = (conn.clone(), upd.clone(), st.clone(), tvs.clone());
                    tokio::spawn(async move {
                        if notify_button(&conn, &title, &body, button).await {
                            if let Err(e) = start_update(&conn, &upd, &st, &tvs) {
                                eprintln!("[luchd] update: {e}");
                            }
                        }
                    });
                }
            }
        }
    }
}

/// The receiver could not bring its screen up for a show (`screen_not_shown`, PROTOCOL.md 4): the show waits on the TV
/// for a minute. The person is told in a notification and, for media, in its state; the cast goes on meanwhile.
async fn show_waits(st: &Shared, conn: &Connection, id: &str, name: &str, v: &Value) {
    static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let gen = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let kind = v["for"].as_str().unwrap_or("").to_string();
    let waiting = json!({"t": "media_state", "state": "waiting", "reason": "screen_not_shown"});
    let before = {
        let mut s = st.lock().await;
        // The person stopped it just before the TV said so: nothing waits.
        if s.stopped.contains(id) {
            return;
        }
        if kind == "media" {
            s.playing.insert(id.to_string(), waiting.clone());
        }
        let w = Wait {
            note: 0,
            gen,
            kind: kind.clone(),
        };
        s.waiting.insert(id.to_string(), w).map_or(0, |w| w.note)
    };
    if kind == "media" {
        media_changed(conn, id, &waiting).await;
    }
    let said = note(conn, name, limits::not_shown_text(update::lang()), before).await;
    let kept = match st.lock().await.waiting.get_mut(id) {
        Some(w) if w.gen == gen => {
            w.note = said;
            true
        }
        _ => false,
    };
    if !kept {
        // The wait ended while the notification was on its way (a stop, the late ready).
        close_note(conn, said).await;
        return;
    }
    if kind == "open_app" {
        // No stop comes for an app: luchd gives up by itself.
        let (st, conn, id, name) = (st.clone(), conn.clone(), id.to_string(), name.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(APP_WAIT).await;
            let w = {
                let mut s = st.lock().await;
                match s.waiting.get(&id) {
                    Some(w) if w.gen == gen => s.waiting.remove(&id),
                    _ => None,
                }
            };
            if let Some(w) = w {
                close_note(&conn, w.note).await;
                note(&conn, &name, limits::nobody_opened_text(update::lang()), 0).await;
            }
        });
    }
}

/// Another error for the show that waits (the app missing, a file the TV could not open): the wait ends in its own
/// words, as the first answer would have said it.
async fn wait_failed(st: &Shared, conn: &Connection, id: &str, name: &str, v: &Value) {
    let (w, was_media) = {
        let mut s = st.lock().await;
        let Some(w) = s.waiting.get(id) else {
            return;
        };
        if v["for"] != w.kind.as_str() && !v["for"].is_null() {
            return;
        }
        let w = s.waiting.remove(id).expect("just seen");
        let was_media = s.playing.remove(id).is_some();
        (w, was_media)
    };
    let why = match first_answer(v, &w.kind, &w.kind) {
        Some(Err(why)) => why,
        _ => v["code"].as_str().unwrap_or("error").to_string(),
    };
    if was_media {
        let end = json!({"t": "media_state", "state": "stopped", "reason": v["code"]});
        media_changed(conn, id, &end).await;
    }
    close_note(conn, w.note).await;
    note(conn, name, &why, 0).await;
}

/// The late ready of a show that waited for the TV's screen: the note goes, the media's state starts afresh.
async fn wait_over(st: &Shared, conn: &Connection, id: &str) {
    let (said, was_media) = {
        let mut s = st.lock().await;
        let Some(w) = s.waiting.remove(id) else {
            return;
        };
        let was_media = s.playing.get(id).is_some_and(|p| p["state"] == "waiting");
        let loading = json!({"t": "media_state", "state": "loading"});
        if was_media {
            s.playing.insert(id.to_string(), loading);
        }
        (w.note, was_media)
    };
    if was_media {
        media_changed(conn, id, &json!({"t": "media_state", "state": "loading"})).await;
    }
    close_note(conn, said).await;
}

/// A desktop notification from `summary` (the TV's name) replacing `replaces` (0: none); its id, 0 when none was shown.
async fn note(conn: &Connection, summary: &str, body: &str, replaces: u32) -> u32 {
    #[cfg(test)]
    {
        let _ = conn;
        let mut n = tests::NOTES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = n.iter_mut().find(|x| replaces != 0 && x.0 == replaces) {
            old.2 = body.to_string();
            return replaces;
        }
        let id = n.len() as u32 + 1;
        n.push((id, summary.to_string(), body.to_string(), false));
        id
    }
    #[cfg(not(test))]
    {
        let Ok(proxy) = zbus::Proxy::new(
            conn,
            "org.freedesktop.Notifications",
            "/org/freedesktop/Notifications",
            "org.freedesktop.Notifications",
        )
        .await
        else {
            return 0;
        };
        let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        let actions: Vec<&str> = vec![];
        proxy
            .call(
                "Notify",
                &(
                    "Luch",
                    replaces,
                    "video-display",
                    summary,
                    body,
                    actions,
                    hints,
                    -1i32,
                ),
            )
            .await
            .unwrap_or_else(|e| {
                eprintln!("[luchd] notification: {e}");
                0
            })
    }
}

/// Takes a notification of `note` away (0: none was shown).
async fn close_note(conn: &Connection, id: u32) {
    if id == 0 {
        return;
    }
    #[cfg(test)]
    {
        let _ = conn;
        let mut n = tests::NOTES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(x) = n.iter_mut().find(|x| x.0 == id) {
            x.3 = true;
        }
    }
    #[cfg(not(test))]
    if let Ok(proxy) = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await
    {
        let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
    }
}

/// A notification with one button; true when it (or the notification) is clicked. Best effort.
async fn notify_button(conn: &Connection, summary: &str, body: &str, button: Option<&str>) -> bool {
    let Ok(proxy) = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await
    else {
        return false;
    };
    let mut clicks = match button {
        Some(_) => proxy.receive_signal("ActionInvoked").await.ok(),
        None => None,
    };
    let actions: Vec<&str> = match button {
        Some(b) => vec!["default", b, "update", b],
        None => vec![],
    };
    let hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
    let id: u32 = match proxy
        .call(
            "Notify",
            &(
                "Luch",
                0u32,
                "software-update-available",
                summary,
                body,
                actions,
                hints,
                -1i32,
            ),
        )
        .await
    {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[luchd] notification: {e}");
            return false;
        }
    };
    let Some(clicks) = clicks.as_mut() else {
        return false;
    };
    let wait = timeout(Duration::from_secs(24 * 3600), async {
        while let Some(m) = clicks.next().await {
            if let Ok((nid, _)) = m.body().deserialize::<(u32, String)>() {
                if nid == id {
                    return true;
                }
            }
        }
        false
    });
    wait.await.unwrap_or(false)
}

/// Starts installing the latest release (update.rs); Err says why not, or what to do instead.
fn start_update(
    conn: &Connection,
    upd: &Updates,
    st: &Shared,
    tvs: &Arc<tv::Tvs>,
) -> Result<(), String> {
    let kind = update::kind();
    let update::Kind::Release { bin } = kind else {
        return Err(kind.how(update::lang()).into());
    };
    let rel = {
        let mut s = upd.lock().unwrap();
        if matches!(
            s.state.as_str(),
            "downloading" | "installing" | "waiting" | "restarting"
        ) {
            return Ok(());
        }
        let rel = s
            .latest
            .clone()
            .filter(|r| update::newer(&r.version, update::current()))
            .ok_or_else(|| format!("Luch {} is the latest", update::current()))?;
        s.state = "downloading".into();
        s.error.clear();
        s.percent = 0;
        rel
    };
    let (conn, upd, st, tvs) = (conn.clone(), upd.clone(), st.clone(), tvs.clone());
    tokio::spawn(async move { run_update(conn, upd, st, tvs, bin, rel).await });
    Ok(())
}

async fn run_update(
    conn: Connection,
    upd: Updates,
    st: Shared,
    tvs: Arc<tv::Tvs>,
    bin: std::path::PathBuf,
    mut rel: update::Release,
) {
    update_changed(&conn).await;
    let http = reqwest::Client::new();
    let done: Result<update::Installed, String> = async {
        if rel.tarball.is_none() {
            // Known from before a restart: the links come with a fresh answer.
            rel = update::fetch(&http, &update::url()).await?;
        }
        let mut shown = 0u8;
        let tar = update::download(&http, &rel, &update::cache_dir(), |got, total| {
            let pc = (got * 100).checked_div(total).unwrap_or(0).min(100) as u8;
            if pc >= shown.saturating_add(5) {
                shown = pc;
                upd.lock().unwrap().percent = pc;
                let conn = conn.clone();
                tokio::spawn(async move { update_changed(&conn).await });
            }
        })
        .await?;
        set_update_state(&upd, "installing");
        update_changed(&conn).await;
        let _installing = INSTALLING.lock().await;
        update::install(&tar, &bin).await
    }
    .await;
    let installed = match done {
        Ok(i) => i,
        Err(e) => {
            eprintln!("[luchd] update to {}: {e}", rel.version);
            {
                let mut s = upd.lock().unwrap();
                s.state = "failed".into();
                s.error = e;
            }
            update_changed(&conn).await;
            return;
        }
    };
    eprintln!(
        "[luchd] Luch {} installed into {}",
        rel.version,
        bin.display()
    );
    update::set("updating", &rel.version);
    update::set("relogin", if installed.relogin { "1" } else { "" });
    update::set("setcap", installed.setcap.as_deref().unwrap_or(""));
    update::set(
        "setcap_from",
        installed.setcap_from.as_deref().unwrap_or(""),
    );
    {
        let mut s = upd.lock().unwrap();
        tray::fast_asked(installed.setcap.is_some() && installed.setcap_from.is_some());
        s.setcap = installed.setcap;
        s.setcap_from = installed.setcap_from;
        s.relogin = installed.relogin;
        s.state = "waiting".into();
    }
    update_changed(&conn).await;
    // Never in the middle of a show: the new luchd takes over once nothing is mirrored, cast or measured.
    while busy(&st, &tvs).await {
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
    set_update_state(&upd, "restarting");
    update_changed(&conn).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    // Quit meanwhile: the new version is there at the next start. Decided under the same lock Quit takes, so that a
    // Quit after this look sees the restart begun and asks systemd to stop instead (best effort: see `quit`).
    {
        let mut ending = ENDING.lock().unwrap_or_else(|e| e.into_inner());
        if *ending != Ending::No {
            return;
        }
        *ending = Ending::Restarting;
    }
    restart(&bin);
}

/// Whether a cast in this `media_state` still goes on: a paused one does, a finished one does not.
fn plays(state: &Value) -> bool {
    !matches!(
        state["state"].as_str(),
        Some("stopped" | "ended" | "error" | "idle")
    )
}

/// What is shown for someone right now, for the tray icon: the screens first, a group as one, then the files.
async fn shown(st: Shared, tvs: Arc<tv::Tvs>) -> Vec<tray::Show> {
    let casting = tvs.playing().await;
    let s = st.lock().await;
    let show = |id: &str, name: String, screen| tray::Show {
        id: id.to_string(),
        name,
        screen,
        levels: s
            .levels
            .get(id)
            .map(levels::Levels::text)
            .unwrap_or_default(),
    };
    let name = |id: &str| match s.found.get(id) {
        Some(r) => r.name.clone(),
        None => tvs.device(id).map_or_else(|| id.to_string(), |d| d.name),
    };
    let by_name = |ids: &mut Vec<&String>| {
        ids.sort_by_key(|id| (name(id), id.to_string()));
        ids.dedup();
    };
    let mut out: Vec<tray::Show> = Vec::new();
    let mut screens: Vec<&String> = s.mirrors.keys().collect();
    by_name(&mut screens);
    // One entry a session: a group's members share its stop channel, also one still joining.
    let mut sessions: Vec<(&mpsc::Sender<mirror::Ctl>, usize)> = Vec::new();
    for id in screens {
        let session = &s.mirrors[id];
        match sessions
            .iter()
            .find(|(other, _)| other.same_channel(session))
        {
            Some(&(_, at)) => {
                out[at].name = format!("{}, {}", out[at].name, name(id));
            }
            None => {
                sessions.push((session, out.len()));
                out.push(show(id, name(id), true));
            }
        }
    }
    let mut files: Vec<&String> = s
        .playing
        .iter()
        .filter(|(_, state)| plays(state))
        .map(|(id, _)| id)
        .chain(&s.stills)
        .chain(&casting)
        .filter(|id| !s.mirrors.contains_key(*id))
        .collect();
    by_name(&mut files);
    out.extend(files.into_iter().map(|id| show(id, name(id), false)));
    out
}

/// The D-Bus name of Luch's window, the id of its desktop file.
const WINDOW: &str = "dev.luch.Luch";

/// Whether the window is there to be opened: running, or startable by D-Bus.
async fn window_installed(conn: Connection) -> bool {
    let Ok(bus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    let running = bus.list_names().await.unwrap_or_default();
    let startable = bus.list_activatable_names().await.unwrap_or_default();
    running
        .iter()
        .chain(&startable)
        .any(|n| n.as_str() == WINDOW)
}

/// Opens the window, or brings the running one forward (`org.freedesktop.Application`; the bus starts it if need be),
/// with an `action` of its own where given: "settings", "quit".
async fn ask_window(conn: Connection, action: Option<&str>, token: Option<String>) {
    let mut data: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
    if let Some(token) = token {
        data.insert("activation-token", token.into());
    }
    let (path, interface) = ("/dev/luch/Luch", Some("org.freedesktop.Application"));
    let done = match action {
        None => {
            conn.call_method(Some(WINDOW), path, interface, "Activate", &(data,))
                .await
        }
        Some(action) => {
            let none: Vec<zbus::zvariant::Value> = Vec::new();
            let args = (action, none, data);
            conn.call_method(Some(WINDOW), path, interface, "ActivateAction", &args)
                .await
        }
    };
    if let Err(e) = done {
        eprintln!("[luchd] cannot reach the window: {e}");
    }
}

/// Asks the window to close, where one runs; none is started for it.
async fn close_window(conn: &Connection) {
    let Ok(bus) = zbus::fdo::DBusProxy::new(conn).await else {
        return;
    };
    let Ok(name) = zbus::names::BusName::try_from(WINDOW) else {
        return;
    };
    if bus.name_has_owner(name).await.unwrap_or(false) {
        ask_window(conn.clone(), Some("quit"), None).await;
    }
}

/// Woken by "Quit Luch": serve returns, and luchd ends.
static QUIT: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// How luchd is ending, if it is: "Quit Luch", or an update's restart. Whichever comes first is the one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ending {
    No,
    Quitting,
    Restarting,
}
/// Set by "Quit Luch": an update that waits for the shows to end must not bring luchd back; set by an update's restart:
/// a Quit then stops the restart.
static ENDING: std::sync::Mutex<Ending> = std::sync::Mutex::new(Ending::No);
/// Held while an update's install.sh runs: it dies with luchd (systemd ends what is left in the service's group), so
/// "Quit Luch" waits for it however long it takes.
static INSTALLING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// "Quit Luch" from the tray: the icon gone, the window closed, receiving here stopped, what is shown stopped, and
/// luchd ended. The exit is a clean one: systemd does not start it again.
async fn quit(conn: Connection, st: Shared, tvs: Arc<tv::Tvs>) {
    eprintln!("[luchd] quit, asked from the tray");
    let was = std::mem::replace(
        &mut *ENDING.lock().unwrap_or_else(|e| e.into_inner()),
        Ending::Quitting,
    );
    tray::quit();
    if was == Ending::Restarting {
        // An update's restart is on its way, with nothing shown (an update waits for that) and its install done.
        // First, before anything that waits: luchd has no SIGTERM handler and goes as soon as systemd runs the
        // restart. The stop replaces the restart job; best effort, since that may already have run.
        stop_restart();
        let _ = timeout(Duration::from_secs(2), close_window(&conn)).await;
        // Without systemd: the exec did not happen (restart() came back), so luchd ends as any Quit does.
        QUIT.notify_one();
        return;
    }
    // Neither a window nor a TV that does not answer holds up the exit.
    let _ = timeout(Duration::from_secs(2), close_window(&conn)).await;
    let _ = timeout(Duration::from_secs(5), desktop::stop_receiver()).await;
    let stopped = timeout(Duration::from_secs(5), async {
        // Asked again while any is left: one may have started meanwhile.
        loop {
            let left = shown(st.clone(), tvs.clone()).await;
            if left.is_empty() {
                break;
            }
            for show in left {
                tokio::spawn(stop_show(conn.clone(), show));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    })
    .await;
    if stopped.is_err() {
        eprintln!("[luchd] quit: a show did not stop in time");
    }
    // What a session holds (a virtual screen, a null sink, quiet banners) is given back as its task ends.
    tokio::time::sleep(Duration::from_millis(500)).await;
    // On a TV's own network: back to this computer's Wi-Fi now. The rest is what a start undoes after a crash, here
    // for a show that did not end in time: after Quit the next start may be days away.
    let _ = timeout(Duration::from_secs(15), direct::off(&st, &conn)).await;
    mirror::restore_leftovers();
    mirror::restore_audio();
    quiet::end_all();
    let _ = timeout(Duration::from_secs(5), p2p::cleanup_after_restart()).await;
    // Kept locked to the end: no install may start under an exit, and one that runs is waited for, however long:
    // luchd's end would take install.sh with it, half done.
    if INSTALLING.try_lock().is_err() {
        eprintln!("[luchd] quit: waiting for the update being installed");
    }
    std::mem::forget(INSTALLING.lock().await);
    QUIT.notify_one();
}

/// A stop asked from the tray, done by the same methods D-Bus callers use.
async fn stop_show(conn: Connection, show: tray::Show) {
    let Ok(luch) = conn
        .object_server()
        .interface::<_, Luch>(p::DBUS_PATH)
        .await
    else {
        return;
    };
    let luch = luch.get().await;
    let done = match show.screen {
        true => luch.stop_mirror(show.id).await,
        false => luch.stop_cast(show.id, &conn).await,
    };
    if let Err(e) = done {
        eprintln!("[luchd] stop from the tray: {e}");
    }
}

/// A show of this screen asked from the tray, on the first way `Sources` names, as the window starts one.
async fn mirror_from_tray(conn: Connection, id: String) {
    let Ok(luch) = conn
        .object_server()
        .interface::<_, Luch>(p::DBUS_PATH)
        .await
    else {
        return;
    };
    let luch = luch.get().await;
    let source = luch.sources().await.into_iter().next();
    let source = source.unwrap_or_else(|| "monitor".into());
    if let Err(e) = luch.mirror(id, source, &conn).await {
        eprintln!("[luchd] show from the tray: {e}");
        let words = match e {
            fdo::Error::Failed(w) | fdo::Error::InvalidArgs(w) => w,
            e => e.to_string(),
        };
        note(&conn, "Luch", &words, 0).await;
    }
}

/// The TVs for the tray: `Devices`' rows that show a screen.
async fn tray_tvs(conn: Connection) -> Vec<tray::Tv> {
    let Ok(luch) = conn
        .object_server()
        .interface::<_, Luch>(p::DBUS_PATH)
        .await
    else {
        return Vec::new();
    };
    let devices = luch.get().await.devices().await;
    desktop::screen_tvs(&devices)
}

/// The tray icon and what it asks for; shown or not as `TrayIcon` and the desktop say (desktop.rs).
fn start_tray(conn: &Connection, st: Shared, tvs: Arc<tv::Tvs>, upd: Updates) {
    let (asked, mut asks) = mpsc::unbounded_channel::<tray::Asked>();
    let (list_st, list_tvs) = (st.clone(), tvs.clone());
    let what = move || shown(list_st.clone(), list_tvs.clone());
    let bus = conn.clone();
    let window = move || window_installed(bus.clone());
    let bus = conn.clone();
    let list = move || tray_tvs(bus.clone());
    tokio::spawn(tray::run(
        what,
        list,
        window,
        desktop::autostart,
        asked,
        update::message_locale(),
    ));
    let conn = conn.clone();
    tokio::spawn(async move {
        while let Some(ask) = asks.recv().await {
            let show = match ask {
                tray::Asked::Stop(show) => show,
                tray::Asked::Open(token) => {
                    // Starting the window takes a moment: not in the way of a Stop.
                    tokio::spawn(ask_window(conn.clone(), None, token));
                    continue;
                }
                tray::Asked::Settings(token) => {
                    tokio::spawn(ask_window(conn.clone(), Some("settings"), token));
                    continue;
                }
                tray::Asked::Autostart(on) => {
                    let conn = conn.clone();
                    tokio::spawn(async move {
                        if let Err(why) = desktop::set_autostart(on).await {
                            eprintln!("[luchd] start at login: {why}");
                            note(&conn, "Luch", &markup(&why), 0).await;
                        }
                        // The box as it is now.
                        tray::changed();
                    });
                    continue;
                }
                tray::Asked::Quit => {
                    tokio::spawn(quit(conn.clone(), st.clone(), tvs.clone()));
                    continue;
                }
                tray::Asked::AllowFast => {
                    tokio::spawn(allow_fast(conn.clone(), upd.clone()));
                    continue;
                }
                tray::Asked::Mirror(id) => {
                    tokio::spawn(mirror_from_tray(conn.clone(), id));
                    continue;
                }
            };
            // Each on its own: a TV that does not answer must not hold up "Stop all".
            tokio::spawn(stop_show(conn.clone(), show));
        }
    });
}

/// Whether anything is shown for someone right now.
async fn busy(st: &Shared, tvs: &tv::Tvs) -> bool {
    {
        let s = st.lock().await;
        if !s.mirrors.is_empty()
            || s.playing.values().any(plays)
            || !s.stills.is_empty()
            || s.lab.is_some()
        {
            return true;
        }
    }
    tvs.busy().await
}

/// A Quit that came after an update's restart began: under systemd the restart job is replaced by a stop, the
/// receiver's with it, in one call. Without systemd luchd runs the new binary in its own process (exec), which a Quit
/// cannot reach any more.
fn stop_restart() {
    if std::env::var_os("INVOCATION_ID").is_some() {
        let _ = std::process::Command::new("systemctl")
            .args([
                "--user",
                "stop",
                "--no-block",
                "luchd.service",
                "luch-recv.service",
            ])
            .status();
    }
}

/// The new luchd in place of this one: systemd restarts the unit, else this process becomes it.
fn restart(bin: &std::path::Path) {
    if std::env::var_os("INVOCATION_ID").is_some() {
        let r = std::process::Command::new("systemctl")
            .args(["--user", "restart", "--no-block", "luchd.service"])
            .status();
        if matches!(r, Ok(s) if s.success()) {
            return;
        }
    }
    use std::os::unix::process::CommandExt;
    let e = std::process::Command::new(bin.join("luchd")).exec();
    eprintln!("[luchd] restart: {e}");
    // Still this luchd: a Quit may end it.
    let mut ending = ENDING.lock().unwrap_or_else(|e| e.into_inner());
    if *ending == Ending::Restarting {
        *ending = Ending::No;
    }
}

// ---------- control channel ----------

/// A control channel's two ends, over TCP or TLS alike.
type Reader = BufReader<Box<dyn AsyncRead + Send + Unpin>>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// One JSON line, at most MAX_LINE bytes. Ok(None) on EOF.
pub(crate) async fn read_msg<R: AsyncBufRead + Unpin>(rd: &mut R) -> io::Result<Option<Value>> {
    let mut buf = Vec::new();
    let n = (&mut *rd)
        .take(p::MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 {
        return Ok(None);
    }
    p::control::parse_line(&buf)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

pub(crate) async fn send<W: AsyncWrite + Unpin>(wr: &mut W, v: &Value) -> io::Result<()> {
    wr.write_all(p::control::line(v).as_bytes()).await?;
    wr.flush().await
}

/// A control connection just opened: the receiver's first answer to hello (welcome, pair or pair_refused) and the
/// two ends, with the receiver's certificate when it is TLS.
struct Opened {
    first: Value,
    rd: Reader,
    wr: Writer,
    addrs: (std::net::IpAddr, std::net::IpAddr),
    receiver_fp: Option<pair::Fingerprint>,
}

/// What a sender says first (section 3). `token`: the one-time pairing token from the receiver's QR code or sound
/// (section 1e). `probe`: discovery only asks who is there, and says bye after the welcome. This is the plain hello;
/// open_channel makes it the TLS one.
fn hello(id: &str, host: &str, token: Option<&str>, probe: bool) -> Value {
    // `show`: the TV's show_state pushes on this connection (PROTOCOL.md 4o), for its row in the menus.
    // `input` only where control may be asked for at all: with LUCH_INPUT=off a receiver never asks, and its person
    // never meets a no for it (PROTOCOL.md 4i).
    let want: &[&str] = if input::mode() == "off" {
        &["mirror", "media", "photo", "reports", "show"]
    } else {
        &["mirror", "media", "photo", "reports", "input", "show"]
    };
    let mut h = p::control::hello(id, host, want);
    if let Some(t) = token {
        h["token"] = json!(t);
    }
    if probe {
        h["probe"] = json!(true);
        h["want"] = json!([]);
    }
    h
}

/// A listening socket on every address of both families, on `port` (0: any): IPv6 with IPV6_V6ONLY off, so that
/// IPv4 peers come as mapped addresses (luch_proto::addr::canonical reads them as IPv4), else IPv4 alone where IPv6
/// is off (PROTOCOL.md 2).
pub(crate) fn listen_both(port: u16) -> io::Result<tokio::net::TcpListener> {
    use socket2::{Domain, Socket, Type};
    let v6 = (|| {
        let s = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        s.set_only_v6(false)?;
        s.set_reuse_address(true)?;
        s.bind(&SocketAddr::from((std::net::Ipv6Addr::UNSPECIFIED, port)).into())?;
        Ok::<_, io::Error>(s)
    })();
    let s = match v6 {
        Ok(s) => s,
        // The port is taken: it would be in IPv4 too.
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => {
            let s = Socket::new(Domain::IPV4, Type::STREAM, None)?;
            s.set_reuse_address(true)?;
            s.bind(&SocketAddr::from((std::net::Ipv4Addr::UNSPECIFIED, port)).into())?;
            s
        }
    };
    s.listen(128)?;
    s.set_nonblocking(true)?;
    tokio::net::TcpListener::from_std(s.into())
}

/// A receiver's address as kept (`192.168.1.20`, `2001:db8::20`, `fe80::1%wlan0`) at `port`: a zone is the scope id
/// of its interface (luch_proto::addr::socket_addr).
pub(crate) fn at(address: &str, port: u16) -> io::Result<SocketAddr> {
    luch_proto::addr::socket_addr(address, port, if_index).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not an address: {address}"),
        )
    })
}

/// The index of the interface named so, 0 when there is none.
pub(crate) fn if_index(name: &str) -> u32 {
    std::ffi::CString::new(name)
        // SAFETY: a plain lookup by a valid C string.
        .map(|n| unsafe { libc::if_nametoindex(n.as_ptr()) })
        .unwrap_or(0)
}

/// Connects to `addr` from `ifname` (section 2: the default route may be a full-tunnel VPN, so it must never decide
/// where this goes; None only for loopback).
async fn connect_from(
    addr: SocketAddr,
    ifname: Option<&str>,
    connect_in: Duration,
) -> io::Result<tokio::net::TcpStream> {
    let sock = if addr.is_ipv4() {
        TcpSocket::new_v4()?
    } else {
        TcpSocket::new_v6()?
    };
    if let Some(i) = ifname {
        sock.bind_device(Some(i.as_bytes()))?;
    }
    timeout(connect_in, sock.connect(addr))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "connect timed out"))?
}

/// Socket pinned to the interface the receiver was discovered on. With `ident`, TLS to the receiver's TLS port, its
/// certificate taken only if it is `pinned` (when there is one); without a pin the hello asks the receiver to pair
/// even if it knows this computer. `token` (section 1e) goes either way: on the plain port it lets this computer in
/// without the Allow on the TV; over TLS the receiver uses it up but still asks for its code.
async fn handshake(
    r: &mut Receiver,
    id: &str,
    host: &str,
    ident: Option<&pair::Identity>,
    pinned: Option<pair::Fingerprint>,
    token: Option<&str>,
) -> io::Result<Opened> {
    let port = if ident.is_some() { r.tls_port } else { r.port };
    let stream = reach_receiver(r, port).await?;
    open_channel(stream, &hello(id, host, token, false), ident, pinned).await
}

/// A TCP connection to `r` at `port`: its addresses raced (reach::race), from the interface it was found on. The
/// address that answered becomes `r.address`, the others kept after it; every one that failed is logged, and said
/// in the error when none answered.
async fn reach_receiver(r: &mut Receiver, port: u16) -> io::Result<tokio::net::TcpStream> {
    let all: Vec<(String, SocketAddr)> = std::iter::once(&r.address)
        .chain(&r.others)
        .filter_map(|a| at(a, port).ok().map(|s| (a.clone(), s)))
        .collect();
    if all.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("not an address: {}", r.address),
        ));
    }
    let targets: Vec<SocketAddr> = all.iter().map(|(_, s)| *s).collect();
    let ifname = r.ifname.clone();
    let ifname = (!ifname.is_empty()).then_some(ifname.as_str());
    match reach::race(&targets, reach::NEXT_AFTER, |a| {
        connect_from(a, ifname, HANDSHAKE_TIMEOUT)
    })
    .await
    {
        Ok((stream, won, failed)) => {
            let text = &all.iter().find(|(_, s)| *s == won).expect("one of them").0;
            if !failed.is_empty() {
                eprintln!(
                    "[luchd] {} answered at {}, not at {}",
                    r.name,
                    p::addr::host_port(text, port),
                    reach::said(&failed)
                );
            }
            // Another than the first answered (the first refused, or was silent past the race's step): that one
            // is its address now, the first after it.
            if *text != r.address {
                let old = std::mem::replace(&mut r.address, text.clone());
                r.others.retain(|a| a != text);
                r.others.insert(0, old);
            }
            Ok(stream)
        }
        Err(failed) => {
            let kind = failed
                .first()
                .map(|(_, e)| e.kind())
                .unwrap_or(io::ErrorKind::NotConnected);
            Err(io::Error::new(kind, reach::said(&failed)))
        }
    }
}

/// Who answers at `addr`: the welcome of a probe hello on the plain port, then bye (discovery, find). The welcome
/// must come within the 2 s a receiver has (section 3).
async fn probe(
    addr: SocketAddr,
    ifname: Option<&str>,
    id: &str,
    host: &str,
    token: Option<&str>,
    connect_in: Duration,
) -> io::Result<Value> {
    probe_hello(
        addr,
        ifname,
        None,
        &hello(id, host, token, true),
        connect_in,
    )
    .await
}

/// The same probe, over TLS with `tls` (this computer's certificate and the receiver's pin) at `addr`, the TLS port,
/// for a receiver paired with this computer: the short query of PROTOCOL.md 4e, whose welcome then says what the TV
/// shows (4o).
pub(crate) async fn probe_over(
    addr: SocketAddr,
    ifname: Option<&str>,
    tls: Option<(&pair::Identity, pair::Fingerprint)>,
    id: &str,
    host: &str,
    connect_in: Duration,
) -> io::Result<Value> {
    probe_hello(addr, ifname, tls, &hello(id, host, None, true), connect_in).await
}

/// `h` and the first answer to it, then bye.
async fn probe_hello(
    addr: SocketAddr,
    ifname: Option<&str>,
    tls: Option<(&pair::Identity, pair::Fingerprint)>,
    h: &Value,
    connect_in: Duration,
) -> io::Result<Value> {
    let mut o = timeout(connect_in + find::scan::WELCOME_TIMEOUT, async {
        let stream = connect_from(addr, ifname, connect_in).await?;
        open_channel(stream, h, tls.map(|t| t.0), tls.map(|t| t.1)).await
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no welcome"))??;
    let _ = send(&mut o.wr, &json!({"t": "bye"})).await;
    Ok(o.first)
}

/// TLS (or not) and hello on a connected stream; the half of handshake that tests drive over localhost.
async fn open_channel(
    stream: tokio::net::TcpStream,
    hello: &Value,
    ident: Option<&pair::Identity>,
    pinned: Option<pair::Fingerprint>,
) -> io::Result<Opened> {
    stream.set_nodelay(true)?;
    let addrs = (stream.local_addr()?.ip(), stream.peer_addr()?.ip());
    let (rd, wr, receiver_fp) = match ident {
        Some(me) => tls_halves(stream, addrs.1, me, pinned).await?,
        None => {
            let (rd, wr) = stream.into_split();
            (
                Box::new(rd) as Box<dyn AsyncRead + Send + Unpin>,
                Box::new(wr) as Writer,
                None,
            )
        }
    };
    greet(rd, wr, addrs, receiver_fp, hello, ident.is_some(), pinned).await
}

/// TLS to a receiver over any stream (TCP, or the Bluetooth channel of a direct connection, direct/mod.rs): its two
/// ends and the receiver's certificate, taken only if it is `pinned` (when there is one).
async fn tls_halves<S>(
    stream: S,
    peer: std::net::IpAddr,
    me: &pair::Identity,
    pinned: Option<pair::Fingerprint>,
) -> io::Result<(
    Box<dyn AsyncRead + Send + Unpin>,
    Writer,
    Option<pair::Fingerprint>,
)>
where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (connector, pin) = me.connector(pinned)?;
    let name = tokio_rustls::rustls::pki_types::ServerName::IpAddress(peer.into());
    let tls = timeout(HANDSHAKE_TIMEOUT, connector.connect(name, stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timed out"))?
        .map_err(|e| {
            if e.to_string().contains(pair::PIN_MISMATCH) {
                io::Error::new(io::ErrorKind::PermissionDenied, pair::PIN_MISMATCH)
            } else {
                e
            }
        })?;
    let fp = *pin.seen.lock().unwrap();
    let (rd, wr) = tokio::io::split(tls);
    Ok((Box::new(rd), Box::new(wr), fp))
}

/// The hello (made the TLS one over `tls`) and the receiver's first answer.
async fn greet(
    rd: Box<dyn AsyncRead + Send + Unpin>,
    mut wr: Writer,
    addrs: (std::net::IpAddr, std::net::IpAddr),
    receiver_fp: Option<pair::Fingerprint>,
    hello: &Value,
    tls: bool,
    pinned: Option<pair::Fingerprint>,
) -> io::Result<Opened> {
    let mut rd = BufReader::new(rd);
    let mut hello = hello.clone();
    if tls {
        hello["v"] = json!(p::VERSION_TLS);
        if pinned.is_none() {
            hello["pair"] = json!(true);
        }
    }
    send(&mut wr, &hello).await?;
    let first = timeout(HANDSHAKE_TIMEOUT, read_msg(&mut rd))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "no welcome"))??
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "closed before welcome"))?;
    Ok(Opened {
        first,
        rd,
        wr,
        addrs,
        receiver_fp,
    })
}

/// A channel with its welcome becomes a receiver luchd is connected to.
#[allow(clippy::too_many_arguments)]
async fn install(
    st: &Shared,
    conn: &Connection,
    r: Receiver,
    id: String,
    welcome: Value,
    rd: Reader,
    wr: Writer,
    addrs: (std::net::IpAddr, std::net::IpAddr),
    secure: bool,
) {
    let (tx, rx) = mpsc::channel(8);
    // Room for a receiver's whole log (problem.rs: some 30 slices) besides the session's own messages.
    let (events, _) = broadcast::channel(64);
    {
        let mut st = st.lock().await;
        // A new connection may be an updated receiver: it is asked for media_nav again.
        st.no_nav.remove(&id);
        st.no_now_playing.remove(&id);
        st.conns.insert(
            id.clone(),
            Conn {
                cmd: tx,
                events: events.clone(),
                media: None,
                addrs: Some(addrs),
            },
        );
        st.welcomes.insert(id.clone(), welcome.clone());
        if secure {
            st.secure.insert(id.clone());
        } else {
            st.secure.remove(&id);
        }
    }
    // Remembered with its MAC (the handshake has just filled the ARP table), to wake it later; not on the TV's own
    // network of a direct connection, where its address and MAC wake nothing later.
    if !direct::carries(&r.address) {
        wake::remember(&id, &r.name, &r.model, &r.address);
    }
    eprintln!(
        "[luchd] connected to {} ({}:{} via {}{})",
        r.name,
        r.address,
        r.port,
        r.ifname,
        if secure { ", TLS" } else { ", not encrypted" }
    );
    levels::welcomed(st, conn, &id, &welcome).await;
    changed(conn).await;
    tokio::spawn(run_channel(
        r.name,
        id,
        rd,
        wr,
        rx,
        events,
        st.clone(),
        conn.clone(),
    ));
}

/// What Pairing says about a receiver's `pair` message.
fn pair_state(msg: &Value, name: &str) -> Value {
    json!({"step": msg["step"], "digits": msg["digits"].as_u64().unwrap_or(pair::DIGITS as u64), "name": name})
}

/// The error Connect (and everything that connects) gives while a receiver waits for its code.
fn pairing_needed(id: &str, name: &str, state: &Value) -> fdo::Error {
    let name = state["name"].as_str().unwrap_or(name);
    fdo::Error::AccessDenied(if state["step"] == "allow" {
        format!("{name} asks for pairing: allow it on the TV, then enter the code it shows (`luchctl pair {id}`)")
    } else {
        format!("{name} asks for pairing: enter the code it shows (`luchctl pair {id}`)")
    })
}

async fn pair_changed(conn: &Connection, id: &str, state: &Value) {
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::pair_changed(&e, id, &state.to_string()).await;
    }
}

async fn mirror_failed(conn: &Connection, id: &str, reason: &str) {
    eprintln!("[luchd] mirroring to {id} failed: {reason}");
    // A move to it is refused, in the failure's words.
    moving::session(id, json!({"state": "error", "detail": reason}));
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::mirror_failed(&e, id, reason).await;
    }
}

/// A receiver asking for pairing: waits for its allow (when it asks that first) and for the code typed here (Pair),
/// runs the code check, pins its certificate and goes on as a connected receiver. Gives up after two minutes.
#[allow(clippy::too_many_arguments)]
async fn pairing(
    st: Shared,
    conn: Connection,
    r: Receiver,
    id: String,
    o: Opened,
    me: pair::Fingerprint,
    theirs: pair::Fingerprint,
    dir: std::path::PathBuf,
    mut codes: mpsc::Receiver<CodeTyped>,
) {
    let Opened {
        first,
        mut rd,
        mut wr,
        addrs,
        ..
    } = o;
    let name = r.name.clone();
    let result = pair_on(
        &st, &conn, &id, &name, first, &mut rd, &mut wr, &me, &theirs, &mut codes,
    )
    .await;
    st.lock().await.codes.remove(&id);
    match result {
        Ok((welcome, reply)) => {
            if let Err(e) = pair::pin(&dir, &id, &theirs, &name) {
                eprintln!("[luchd] cannot keep the pairing with {name}: {e}");
            }
            eprintln!("[luchd] paired with {name}");
            let state = json!({"step": "paired", "name": name});
            st.lock().await.pairing.insert(id.clone(), state.clone());
            install(
                &st,
                &conn,
                r,
                id.clone(),
                welcome.clone(),
                rd,
                wr,
                addrs,
                true,
            )
            .await;
            pair_changed(&conn, &id, &state).await;
            if let Some(reply) = reply {
                let _ = reply.send(Ok(welcome.to_string()));
            }
        }
        Err((why, reply)) => {
            eprintln!("[luchd] pairing with {name}: {why}");
            let state = json!({"step": "failed", "name": name, "reason": why});
            st.lock().await.pairing.insert(id.clone(), state.clone());
            pair_changed(&conn, &id, &state).await;
            if let Some(reply) = reply {
                let _ = reply.send(Err(why));
            }
        }
    }
}

/// A receiver asking for pairing on an open channel (`first` is its `pair`): waits for its allow when it asks that
/// first and for the code typed here (Pair under `key`, the name Pairing and PairChanged use too), and runs the code
/// check. The welcome after it, or why not; and Pair's caller when a code was typed. Gives up after two minutes.
#[allow(clippy::too_many_arguments)]
async fn pair_on(
    st: &Shared,
    conn: &Connection,
    key: &str,
    name: &str,
    mut first: Value,
    rd: &mut Reader,
    wr: &mut Writer,
    me: &pair::Fingerprint,
    theirs: &pair::Fingerprint,
    codes: &mut mpsc::Receiver<CodeTyped>,
) -> Result<(Value, Option<PairReply>), (String, Option<PairReply>)> {
    let deadline = Instant::now() + Duration::from_secs(130);
    loop {
        if first["t"] == "pair_refused" {
            return Err((pair::explain(&pair::refused(&first), name), None));
        }
        if first["t"] != "pair" {
            return Err((format!("{name}: unexpected {first}"), None));
        }
        let state = pair_state(&first, name);
        st.lock()
            .await
            .pairing
            .insert(key.to_string(), state.clone());
        pair_changed(conn, key, &state).await;
        if first["step"] == "allow" {
            // The TV asks its person first; its next word is the code step or a refusal.
            first = match tokio::time::timeout_at(deadline, read_msg(&mut *rd)).await {
                Ok(Ok(Some(v))) => v,
                Ok(_) => return Err((format!("{name} closed the connection"), None)),
                Err(_) => return Err((format!("nobody answered on {name} in time"), None)),
            };
            continue;
        }
        // The code is on the TV: wait for it from here, or for the TV to give up (fill_buf is cancel-safe).
        let (code, reply) = tokio::select! {
            c = codes.recv() => match c {
                Some(c) => c,
                None => return Err(("luchd is stopping".into(), None)),
            },
            _ = rd.fill_buf() => {
                let v = read_msg(&mut *rd).await.ok().flatten().unwrap_or(Value::Null);
                return Err((pair::explain(&pair::refused(&v), name), None));
            }
            _ = tokio::time::sleep_until(deadline) => {
                let _ = send(&mut *wr, &json!({"t": "bye"})).await;
                return Err((format!("no code was entered for {name} in time"), None));
            }
        };
        return match pair::code_check(&mut *rd, &mut *wr, &code, me, theirs).await {
            Ok(()) => match timeout(HANDSHAKE_TIMEOUT, read_msg(&mut *rd)).await {
                Ok(Ok(Some(w))) if w["t"] == "welcome" => Ok((w, Some(reply))),
                _ => Err((format!("{name} paired but sent no welcome"), Some(reply))),
            },
            Err(f) => Err((pair::explain(&f, name), Some(reply))),
        };
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_channel(
    name: String,
    id: String,
    mut rd: Reader,
    mut wr: Writer,
    mut cmds: mpsc::Receiver<Cmd>,
    events: broadcast::Sender<Value>,
    st: Shared,
    conn: Connection,
) {
    // Reading lives in its own task: read_until is not cancel-safe inside select!.
    let (in_tx, mut inbox) = mpsc::channel::<Value>(16);
    let reader = tokio::spawn(async move {
        loop {
            match read_msg(&mut rd).await {
                Ok(Some(v)) => {
                    if in_tx.send(v).await.is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(e) if e.kind() == io::ErrorKind::InvalidData => {
                    eprintln!("[luchd] bad line: {e}")
                }
                Err(_) => break,
            }
        }
    });

    let mut last_rx = Instant::now();
    let mut n: u64 = 0;
    let mut ping_sent = Instant::now();
    let mut tick = tokio::time::interval(PING_EVERY);
    tick.tick().await;
    let why = loop {
        tokio::select! {
            c = cmds.recv() => match c {
                Some(Cmd::Send(v)) => {
                    if send(&mut wr, &v).await.is_err() {
                        break "write failed";
                    }
                }
                Some(Cmd::Bye) | None => {
                    let _ = send(&mut wr, &json!({"t": "bye"})).await;
                    break "disconnect requested";
                }
            },
            _ = tick.tick() => {
                if last_rx.elapsed() >= DEAD_AFTER {
                    break "silent for 30 s";
                }
                n += 1;
                ping_sent = Instant::now();
                if send(&mut wr, &json!({"t": "ping", "n": n})).await.is_err() {
                    break "write failed";
                }
            }
            m = inbox.recv() => {
                let Some(v) = m else { break "closed by receiver" };
                last_rx = Instant::now();
                match v["t"].as_str().unwrap_or("") {
                    "pong" if v["n"] == n => {
                        // Internal event for the mirror task; never sent on the wire.
                        let rtt = ping_sent.elapsed().as_secs_f64() * 1000.0;
                        let _ = events.send(json!({"t": "_rtt", "ms": rtt}));
                    }
                    "pong" | "welcome" => {}
                    "ping" => {
                        if send(&mut wr, &json!({"t": "pong", "n": v["n"]})).await.is_err() {
                            break "write failed";
                        }
                    }
                    "bye" => break "bye from receiver",
                    "error" => {
                        if unknown_to_it(&v, "media_nav") {
                            st.lock().await.no_nav.insert(id.clone()); // an older receiver
                        }
                        if unknown_to_it(&v, "now_playing") {
                            st.lock().await.no_now_playing.insert(id.clone()); // an older receiver
                        }
                        eprintln!("[luchd] {name}: error {v}");
                        if v["code"] == "screen_not_shown" {
                            show_waits(&st, &conn, &id, &name, &v).await;
                        } else {
                            wait_failed(&st, &conn, &id, &name, &v).await;
                        }
                        let _ = events.send(v);
                    }
                    "media_ready" => {
                        {
                            let mut s = st.lock().await;
                            s.stopped.remove(&id);
                            s.stills.remove(&id); // the media takes its place
                        }
                        wait_over(&st, &conn, &id).await;
                        let _ = events.send(v);
                    }
                    "doc_ready" | "doc_page" => {
                        if v["t"] == "doc_ready" {
                            wait_over(&st, &conn, &id).await;
                            st.lock().await.stills.insert(id.clone());
                            tray::changed();
                        }
                        {
                            let mut s = st.lock().await;
                            let d = s.docs.entry(id.clone()).or_insert((0, 0));
                            if let Some(n) = v["pages"].as_u64() {
                                *d = (0, n);
                            }
                            if let Some(p) = v["page"].as_u64() {
                                d.0 = p;
                            }
                        }
                        let _ = events.send(v);
                    }
                    "stats" => {
                        levels::heard(&st, &conn, &id, &v).await;
                        let _ = events.send(v);
                    }
                    // The TV's battery, pushed in a session or not (PROTOCOL.md 4e), and what it shows (4o).
                    "device" | "show_state" => levels::heard(&st, &conn, &id, &v).await,
                    "app_opened" => {
                        wait_over(&st, &conn, &id).await;
                        let _ = events.send(v);
                    }
                    "ready" | "keyframe" | "sleeping" | "blank" | "input_request" | "logs"
                    | "display" => {
                        // The TV took our mirror (its answer to mirror_start, or its ask for a key frame once the
                        // stream comes): a move to it has taken (moving::session).
                        if matches!(v["t"].as_str(), Some("ready" | "keyframe"))
                            && st.lock().await.mirrors.contains_key(&id)
                        {
                            moving::session(&id, json!({"state": "playing"}));
                        }
                        let _ = events.send(v);
                    }
                    "photo_ready" => {
                        wait_over(&st, &conn, &id).await;
                        st.lock().await.stills.insert(id.clone());
                        tray::changed();
                        let _ = events.send(v);
                    }
                    "stop" => {
                        // What it played for us is over: its files are no longer served.
                        let (was_playing, was_still, was_ours, mirrored) = {
                            let mut s = st.lock().await;
                            (
                                s.playing.remove(&id).is_some(),
                                s.stills.remove(&id),
                                s.own.remove(&id).is_some(),
                                s.mirrors.contains_key(&id),
                            )
                        };
                        if was_still {
                            tray::changed();
                        }
                        // A mirror ended on the TV: a move to it was refused (its session's end tells the rest).
                        if mirrored {
                            moving::session(&id, json!({"state": "stopped", "detail": limits::stop_reason(&v)}));
                        }
                        // Media we cast, stopped on the TV before it told any state, is over too: a move to it
                        // hears so at once.
                        if was_playing || was_ours {
                            media_changed(&conn, &id, &json!({"t": "media_state", "state": "stopped",
                                                               "reason": v["reason"],
                                                               "detail": limits::stop_reason(&v)})).await;
                        }
                        // Another device stopped our show (PROTOCOL.md 4o): the person is told who.
                        if v["reason"] == "stopped_elsewhere" {
                            // The mirror's own end is only logged: this is the one word of it.
                            let who = who_stopped(&v);
                            note(&conn, &name, &limits::stopped_elsewhere_text(update::lang(), &who), 0).await;
                        }
                        // Only a show that still waited was not opened: after a cancel nobody is told so.
                        if let Some(w) = st.lock().await.waiting.remove(&id) {
                            close_note(&conn, w.note).await;
                            if v["reason"] == "screen_not_shown" {
                                let lang = update::lang();
                                note(&conn, &name, limits::nobody_opened_text(lang), 0).await;
                            }
                        }
                        let _ = events.send(v);
                    }
                    "volume" => {
                        st.lock().await.volumes.insert(id.clone(), v.clone());
                        levels::heard(&st, &conn, &id, &v).await;
                        let _ = events.send(v);
                    }
                    "media_go" => {
                        // The receiver asks for another episode (PROTOCOL.md 4b, "Episodes"): to the browser.
                        if let Some(to) = nav::to_of(&v) {
                            let (n, to_whom) = {
                                let mut s = st.lock().await;
                                (s.nav_waits.asked(&id), s.casters.go_to(&id))
                            };
                            // To whoever cast there, under the id it cast to (a TV's row); another browser's host
                            // would not know the page. Everyone when the caller is not known or has left the bus.
                            let (as_id, mut caller) = to_whom.unwrap_or_else(|| (id.clone(), None));
                            if let Some(c) = caller.clone() {
                                let here = match zbus::fdo::DBusProxy::new(&conn).await {
                                    Ok(d) => match zbus::names::BusName::try_from(c.as_str()) {
                                        Ok(name) => d.name_has_owner(name).await.unwrap_or(true),
                                        Err(_) => false,
                                    },
                                    Err(_) => true,
                                };
                                if !here {
                                    st.lock().await.casters.gone(&c);
                                    caller = None;
                                }
                            }
                            if let Ok(e) = SignalEmitter::new(&conn, p::DBUS_PATH) {
                                let e = match caller.as_deref().map(zbus::names::BusName::try_from) {
                                    Some(Ok(name)) => e.set_destination(name),
                                    _ => e,
                                };
                                let _ = Luch::media_go(&e, &as_id, to).await;
                            }
                            let (st, id) = (st.clone(), id.clone());
                            tokio::spawn(async move {
                                tokio::time::sleep(nav::WAIT).await;
                                let cmd = {
                                    let mut s = st.lock().await;
                                    if !s.nav_waits.expired(&id, n) {
                                        return;
                                    }
                                    s.conns.get(&id).map(|c| c.cmd.clone())
                                };
                                if let Some(cmd) = cmd {
                                    let _ = cmd.send(Cmd::Send(nav::failed("the browser did not switch the episode"))).await;
                                }
                            });
                        } else {
                            eprintln!("[luchd] {name}: media_go to {}: not next or prev, ignored", v["to"]);
                        }
                    }
                    "media_key" => {
                        // The TV's remote, for the player on this computer (PROTOCOL.md 4d).
                        let key = v["key"].as_str().unwrap_or("").to_string();
                        let (st, conn, id) = (st.clone(), conn.clone(), id.clone());
                        tokio::spawn(async move {
                            if mpris::key(&conn, &key).await {
                                tokio::time::sleep(Duration::from_millis(300)).await;
                                push_now_playing(&st, &conn, Some(&id)).await;
                            }
                        });
                    }
                    "media_state" => {
                        {
                            let mut s = st.lock().await;
                            if s.stopped.contains(&id) {
                                continue;
                            }
                            s.playing.insert(id.clone(), v.clone());
                        }
                        if v["state"] == "error" && v["why"] == "cannot_decode" {
                            // A converted retry comes: a move to this TV waits for its answer to it.
                            if st.lock().await.converts.get(&id).is_some_and(|r| !r.tried) {
                                moving::will_retry(&id);
                            }
                            let (st, id, v) = (st.clone(), id.clone(), v.clone());
                            tokio::spawn(async move {
                                match files().await {
                                    Ok(srv) => retry_converted(&st, &id, &v, srv).await,
                                    Err(_) => moving::retry_failed(&id, "it cannot play this file"),
                                }
                            });
                        }
                        media_changed(&conn, &id, &v).await;
                        let _ = events.send(v);
                    }
                    "reports" => {
                        let model = st.lock().await.found.get(&id).map(|r| r.model.clone()).unwrap_or_default();
                        let items = v["items"].as_array().cloned().unwrap_or_default();
                        let (ids, new) = reports::store(&model, &items);
                        if !ids.is_empty()
                            && send(&mut wr, &json!({"t": "reports_taken", "ids": ids})).await.is_err()
                        {
                            break "write failed";
                        }
                        if new > 0 {
                            eprintln!("[luchd] {name}: {new} new report(s), see `luchctl reports`");
                            let last = reports::list().into_iter().rev().find(|r| ids.iter().any(|i| r["id"] == i.as_str()));
                            if let Some(r) = last {
                                let body = format!("{}\nClick to file it as an issue; `luchctl reports` lists them all.", reports::summary(&r));
                                reports::notify(&conn, &format!("{name} ran into a problem"), &body, Some(reports::issue_url(&r))).await;
                            }
                        }
                    }
                    t => {
                        let _ = send(&mut wr, &json!({"t": "error", "code": "unknown", "for": t})).await;
                    }
                }
            }
        }
    };
    reader.abort();
    let _ = wr.shutdown().await;
    eprintln!("[luchd] {name}: channel closed ({why})");
    let (waited, was_media) = {
        let mut s = st.lock().await;
        s.conns.remove(&id);
        s.converts.remove(&id);
        s.casters.stop(&id);
        // A converted retry a move waits for will not come now.
        moving::retry_failed(&id, "the TV closed the connection");
        let was_media = s.playing.remove(&id).is_some() | s.own.remove(&id).is_some();
        s.stills.remove(&id);
        s.secure.remove(&id);
        (s.waiting.remove(&id), was_media)
    };
    // What it played for us ended with the channel: the menus and a move to it hear so.
    if was_media {
        let end = json!({"t": "media_state", "state": "stopped", "reason": "channel_closed",
                         "detail": "the TV closed the connection"});
        media_changed(&conn, &id, &end).await;
    }
    // A show that waited for the TV's screen waits no more: its note goes too.
    if let Some(w) = waited {
        close_note(&conn, w.note).await;
    }
    changed(&conn).await;
}

/// How long a sender waits for the receiver's first answer to media, a photo, a document or an app: a TV that cannot
/// bring its screen up says `screen_not_shown` at about 6.5 s (PROTOCOL.md 4, "When the screen does not come up").
const FIRST_ANSWER: Duration = Duration::from_secs(10);

/// The receiver's first answer to a cast of `wire_kind` (`media`, `photo`, `doc`, `open_app`; `kind` as said to the
/// person): Ok when it goes on, the reason when it failed, None for a message that is no answer.
fn first_answer(v: &Value, wire_kind: &str, kind: &str) -> Option<Result<(), String>> {
    let t = v["t"].as_str().unwrap_or("");
    if matches!(
        t,
        "media_ready" | "photo_ready" | "doc_ready" | "app_opened"
    ) {
        return Some(Ok(()));
    }
    if t != "error" {
        return None;
    }
    if v["for"] == "open_app" && v["code"] == "no_app" {
        return Some(Err("the TV has no YouTube app".to_string()));
    }
    // The TV could not bring its screen up: the show waits there (run_channel tells the person), files still served.
    if v["for"] == wire_kind && v["code"] == "screen_not_shown" {
        return Some(Ok(()));
    }
    if v["for"] == wire_kind && v["code"] == "unknown" {
        return Some(Err(format!(
            "this receiver version cannot show {kind} yet: update it"
        )));
    }
    if v["for"] == wire_kind || v["for"].is_null() {
        return Some(Err(format!(
            "{}{}",
            v["code"].as_str().unwrap_or("error"),
            v["detail"]
                .as_str()
                .map(|d| format!(": {d}"))
                .unwrap_or_default()
        )));
    }
    None
}

/// A cast's first answer that is not a yes.
enum Answer {
    /// The TV cannot decode what it was sent (its error, with `format`).
    CannotDecode(Value),
    Other(String),
}

impl From<Answer> for String {
    fn from(a: Answer) -> String {
        match a {
            Answer::CannotDecode(v) => first_answer(&v, "media", "media")
                .and_then(|r| r.err())
                .unwrap_or_else(|| "cannot_decode".into()),
            Answer::Other(s) => s,
        }
    }
}

/// A local file cast as media, kept for one converted retry (conv.rs).
#[derive(Clone)]
struct Retry {
    path: std::path::PathBuf,
    /// The `media` as built for the file itself.
    base: Value,
    /// Converted already after the TV said it cannot decode it (or converted from the start and failed since).
    tried: bool,
    tv: std::net::IpAddr,
    me: std::net::IpAddr,
    /// Which cast this is: a retry sends only while the TV still shows it.
    seq: u64,
}

/// Numbers the casts that may be retried converted.
static RETRY_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// What a Cast, AirPlay or DLNA TV plays, as a welcome for the conversion's plan (PROTOCOL.md 4b, "Cast, AirPlay
/// and DLNA TVs"); None for a speaker or a Miracast sink, which take no file.
fn tv_welcome(d: &tv::Device) -> Option<Value> {
    let (way, sink) = match &d.control {
        tv::Control::Cast => ("cast", &[][..]),
        // An AirPlay speaker plays sound as it comes (as the Mac leaves a device without a screen alone).
        tv::Control::AirPlay(i) if i.speaker(&d.model) => return None,
        tv::Control::AirPlay(_) => ("airplay", &[][..]),
        tv::Control::Dlna { sink, .. } => ("dlna", &sink[..]),
        _ => return None,
    };
    Some(luch_proto::convert::tv_welcome(way, &d.model, sink))
}

/// A file `media` (built by `cast::build`) has luchd relay to the TV (a link via the sender, not a playlist): the
/// converter's path to it, read through the same relay on the loopback (its headers, cookies and browser gateway
/// kept; conv::link).
fn media_link(media: &Value, srv: &cast::Server) -> Option<std::path::PathBuf> {
    if media["via"] != "sender" {
        return None;
    }
    let src = media["src"].get(0)?;
    let mime = src["mime"].as_str().unwrap_or("");
    let url = src["url"].as_str()?;
    let item = srv.item_of(url)?;
    let cast::Item::Relay { url: origin, .. } = &item else {
        return None;
    };
    let named = origin
        .split(['?', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let playlist = ["mpegurl", "dash+xml"].iter().any(|m| mime.contains(m))
        || [".m3u8", ".m3u", ".mpd"].iter().any(|e| named.ends_with(e));
    if playlist {
        return None;
    }
    let me = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
    let t = srv.share(item, me, mime);
    Some(conv::link::path(&srv.url(me, &t, "media")))
}

/// Whether a Luch receiver is sent the link `media` names as it is, unread here first: its type is one the receiver
/// says it plays. One that then finds it cannot decode it gets it converted (retry_converted); reading every link
/// first would ask its origin once more, with the page's cookies, for each cast.
fn plays_as_is(media: &Value, welcome: &Value) -> bool {
    let mime = media["src"][0]["mime"].as_str().unwrap_or("");
    !mime.is_empty()
        && welcome["media_types"]
            .as_array()
            .is_some_and(|t| t.iter().any(|m| m == mime))
}

/// The local file among a cast's items that `cast::build` sends as media.
fn media_file(items: &[String]) -> Option<std::path::PathBuf> {
    let first = items
        .iter()
        .find(|i| cast::kind_of(i) == cast::Kind::Media)?;
    if cast::is_url(first) {
        return None;
    }
    let p = std::path::PathBuf::from(first.strip_prefix("file://").unwrap_or(first));
    std::fs::canonicalize(&p).ok().filter(|p| p.is_file())
}

/// The encoders conversions use here, found once (opening each takes a moment).
async fn conv_tools() -> conv::Tools {
    static TOOLS: tokio::sync::OnceCell<conv::Tools> = tokio::sync::OnceCell::const_new();
    TOOLS
        .get_or_init(|| async {
            tokio::task::spawn_blocking(conv::Tools::here)
                .await
                .unwrap_or_default()
        })
        .await
        .clone()
}

/// `base` (a `media` for the local file `path`) converted for the receiver of `welcome`, or None when it plays the
/// file as it is; `failed`: the codec it said it cannot decode.
#[allow(clippy::too_many_arguments)]
async fn convert_media(
    base: &Value,
    path: &std::path::Path,
    welcome: &Value,
    failed: Option<String>,
    srv: &cast::Server,
    tv: std::net::IpAddr,
    me: std::net::IpAddr,
    still: Option<(&Shared, &str, u64)>,
) -> Result<Option<Value>, String> {
    let tools = conv_tools().await;
    let (p, w) = (path.to_path_buf(), welcome.clone());
    let made =
        tokio::task::spawn_blocking(move || conv::prepare(&p, &w, 0, failed.as_deref(), &tools))
            .await
            .map_err(|e| e.to_string())??;
    let Some((job, probed)) = made else {
        return Ok(None);
    };
    let plan = job.plan.clone();
    let job_entry = job.entry();
    // A retry shares (and so ends the TV's conversion before) only while its cast is still the one on the TV.
    let guard = match still {
        Some((st, id, seq)) => {
            let s = st.lock().await;
            if s.converts.get(id).map(|x| x.seq) != Some(seq) {
                return Ok(None);
            }
            Some(s)
        }
        None => None,
    };
    let t = srv.share(cast::Item::Conv(job), tv, conv::HLS_MIME);
    drop(guard);
    let mut m = base.clone();
    m["via"] = json!("sender");
    // The master playlist when the film's subtitles go beside it (its renditions), else the media playlist.
    let entry = job_entry;
    m["src"] = json!([conv::src(&srv.url(me, &t, entry), &probed, &plan)]);
    // Its picture subtitle tracks beside it, for a receiver that shows them (PROTOCOL.md 4b), after the sender's own.
    let pics = conv::pic_subs(|name| srv.url(me, &t, name), &probed, &plan);
    if !pics.is_empty() {
        let mut subs = m["subs"].as_array().cloned().unwrap_or_default();
        subs.extend(pics);
        m["subs"] = json!(subs);
    }
    Ok(Some(m))
}

/// Ends the conversion served to a TV when dropped armed: a play that failed on its way.
struct EndConv<'a>(Option<(&'a cast::Server, std::net::IpAddr)>);

impl Drop for EndConv<'_> {
    fn drop(&mut self) {
        if let Some((srv, tv)) = self.0 {
            srv.end_conv(tv);
        }
    }
}

/// A moved show's `start` (where the old TV was when it was asked) moved on by `took`, the time its conversion took
/// to open: the old TV played on meanwhile. Not when it was paused, nor when it starts from the beginning; only for a
/// moved show (`moved`): a plain cast starts where it was asked.
fn started_later(msg: &mut Value, took: Duration) {
    if msg["paused"] == true {
        return;
    }
    if let Some(at) = msg["start"].as_f64().filter(|s| *s > 0.0) {
        // To the millisecond (PROTOCOL.md 4p).
        let later = at + took.as_secs_f64() * msg["rate"].as_f64().unwrap_or(1.0);
        msg["start"] = json!((later * 1000.0).round() / 1000.0);
    }
}

/// The TV found out while playing that it cannot decode the file (`media_state` error, `cannot_decode`): the same
/// file once more, converted, from where it was (PROTOCOL.md 4b).
async fn retry_converted(st: &Shared, id: &str, state: &Value, srv: &cast::Server) {
    let (r, welcome, cmd, pos) = {
        let mut s = st.lock().await;
        let Some(r) = s.converts.get_mut(id).filter(|r| !r.tried) else {
            return;
        };
        r.tried = true;
        let r = r.clone();
        let pos = state["pos"].as_f64().unwrap_or(0.0);
        let Some(c) = s.conns.get(id) else {
            moving::retry_failed(id, "the TV went away");
            return;
        };
        (
            r,
            s.welcomes.get(id).cloned().unwrap_or(Value::Null),
            c.cmd.clone(),
            pos,
        )
    };
    let codec = state["format"]["codec"]
        .as_str()
        .map(str::to_string)
        .unwrap_or_default();
    match convert_media(
        &r.base,
        &r.path,
        &welcome,
        Some(codec),
        srv,
        r.tv,
        r.me,
        Some((st, id, r.seq)),
    )
    .await
    {
        Ok(Some(mut m)) => {
            if pos > 0.0 {
                m["start"] = json!(pos);
            }
            // Converting took a while: sent only while the TV still shows that cast (not stopped, nothing else
            // cast since).
            let still = st.lock().await.converts.get(id).map(|x| x.seq) == Some(r.seq);
            if !still {
                moving::retry_failed(id, "it was stopped");
                return;
            }
            eprintln!(
                "[luchd] {id}: cannot decode {}: sent converted",
                r.path.display()
            );
            let _ = cmd.send(Cmd::Send(m)).await;
        }
        Ok(None) => moving::retry_failed(id, "it cannot play this file"),
        Err(e) => {
            eprintln!("[luchd] {}: not converted: {e}", r.path.display());
            moving::retry_failed(id, "it cannot play this file");
        }
    }
}

/// The presenter views (present.rs); started when first needed.
static PRESENTER: tokio::sync::OnceCell<present::Server> = tokio::sync::OnceCell::const_new();

/// Counts a presentation or a mirroring session in for do-not-disturb, and asks the person when it is time to.
async fn quiet_session(conn: &Connection) -> quiet::Session {
    let (session, ask) = tokio::task::spawn_blocking(quiet::Session::start)
        .await
        .unwrap_or_else(|_| quiet::Session::start());
    if ask {
        if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
            let _ = Luch::quiet_ask(&e).await;
        }
    }
    session
}

/// Serves cast files, relayed links and covers to receivers; started when first needed.
static FILES: tokio::sync::OnceCell<cast::Server> = tokio::sync::OnceCell::const_new();

#[cfg(not(test))]
async fn files() -> io::Result<&'static cast::Server> {
    FILES.get_or_try_init(cast::Server::start).await
}

/// In the tests every test has a runtime of its own, which takes its tasks with it when it ends: the one server
/// runs on a runtime of its own that lives as long as the tests.
#[cfg(test)]
async fn files() -> io::Result<&'static cast::Server> {
    FILES
        .get_or_try_init(|| async {
            let (tx, rx) = oneshot::channel();
            std::thread::spawn(move || {
                let rt = tokio::runtime::Runtime::new().expect("a runtime");
                let _ = tx.send(rt.block_on(cast::Server::start()));
                rt.block_on(std::future::pending::<()>());
            });
            rx.await.map_err(io::Error::other)?
        })
        .await
}

/// The rows whose show is being started: until it is in `mirrors` (after the TV answered, which may take a while),
/// a second Mirror to the same row would start a second show there. Two Cast Streaming sessions launched at once on
/// one TV (LUCH-46): the second launch closed the first one's app, and that show failed with "control channel closed".
static STARTING: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(Default::default);

/// A row's show being started (STARTING), let go when the start is over, whichever way.
struct Starting(String);

impl Drop for Starting {
    fn drop(&mut self) {
        STARTING.lock().unwrap().remove(&self.0);
    }
}

/// A show to `row` about to start; refused while one is on there (`on`) or is being started.
fn starting(on: bool, row: &str) -> fdo::Result<Starting> {
    if on || !STARTING.lock().unwrap().insert(row.to_string()) {
        return Err(fdo::Error::Failed(format!("already mirroring to {row}")));
    }
    Ok(Starting(row.to_string()))
}

/// A receiver's answer that it does not know messages of type `t` (PROTOCOL.md 2: an unknown `t` is answered so):
/// an older receiver, sent no more of them on this connection.
fn unknown_to_it(v: &Value, t: &str) -> bool {
    v["t"] == "error" && v["code"] == "unknown" && v["for"] == t
}

/// The cover's token per (receiver, cover): the same link while the cover stays.
static ART_LINKS: std::sync::LazyLock<std::sync::Mutex<HashMap<(String, String), String>>> =
    std::sync::LazyLock::new(|| std::sync::Mutex::new(HashMap::new()));

/// What the player on this computer plays, to every receiver that has a session with us (or only `only`):
/// `now_playing` (PROTOCOL.md 4d), its cover shared with each receiver.
async fn push_now_playing(st: &Shared, conn: &Connection, only: Option<&str>) {
    let targets: Vec<(String, Conn)> = {
        let s = st.lock().await;
        s.mirrors
            .keys()
            .filter(|id| only.is_none_or(|o| o == id.as_str()))
            .filter(|id| !s.no_now_playing.contains(id.as_str()))
            .filter_map(|id| s.conns.get(id).map(|c| (id.clone(), c.clone())))
            .collect()
    };
    if targets.is_empty() {
        return;
    }
    let Some((np, art)) = mpris::now(conn).await else {
        return;
    };
    for (_, c) in targets {
        let mut msg = np.clone();
        msg["t"] = json!("now_playing");
        if let (Some(a), Some((me, tv))) = (&art, c.addrs) {
            if let Ok(srv) = files().await {
                let item = if let Some(path) = a.strip_prefix("file://") {
                    let path = path.replace("%20", " ");
                    std::path::Path::new(&path)
                        .is_file()
                        .then(|| cast::Item::File(path.into()))
                } else if a.starts_with("http://") || a.starts_with("https://") {
                    Some(cast::Item::Relay {
                        url: a.clone(),
                        headers: vec![],
                        through: None,
                    })
                } else {
                    None
                };
                if let Some(item) = item {
                    // One link per cover and TV while it stays: a new token at every update (position, pause) was a
                    // new address, which the receiver loaded again, and the cover blinked.
                    let key = (tv.to_string(), a.clone());
                    let known = ART_LINKS
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&key).cloned())
                        .filter(|t| srv.has(t));
                    let t = match known {
                        Some(t) => t,
                        None => {
                            let t = srv.share(item, tv, "image/jpeg");
                            if let Ok(mut m) = ART_LINKS.lock() {
                                m.retain(|(who, _), _| who != &key.0);
                                m.insert(key, t.clone());
                            }
                            t
                        }
                    };
                    msg["art"] = json!(srv.url(me, &t, "cover.jpg"));
                }
            }
        }
        let _ = c.cmd.send(Cmd::Send(msg)).await;
    }
}

/// Follows the players' changes and tells the receivers that have a session (at most every 300 ms).
async fn follow_players(st: Shared, conn: Connection) {
    let rule = match MatchRule::builder()
        .msg_type(MsgType::Signal)
        .interface("org.freedesktop.DBus.Properties")
        .and_then(|b| b.member("PropertiesChanged"))
        .and_then(|b| b.path("/org/mpris/MediaPlayer2"))
    {
        Ok(b) => b.build(),
        Err(_) => return,
    };
    let Ok(mut stream) = MessageStream::for_match_rule(rule, &conn, None).await else {
        return;
    };
    while stream.next().await.is_some() {
        tokio::time::sleep(Duration::from_millis(300)).await;
        // Whatever came meanwhile is folded into this one push.
        while let Ok(Some(_)) = tokio::time::timeout(Duration::from_millis(1), stream.next()).await
        {
        }
        push_now_playing(&st, &conn, None).await;
    }
}

async fn media_changed(conn: &Connection, id: &str, state: &Value) {
    let state = &moving::relabel(id, state);
    let was = moving::plays(id);
    moving::told(id, state);
    tray::changed();
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::media_state_changed(&e, id, &state.to_string()).await;
    }
    // A show that ended takes its "Move to" with it (Devices).
    if was && moving::over(state) {
        changed(conn).await;
    }
}

// ---------- mirroring ----------

/// Body of the D-Bus `Mirror` method and of the web receiver's auto-start: one session to `id`.
/// A group to mirror to (PROTOCOL.md 4k): the other receivers and what each presents, and the mode.
struct GroupRequest {
    /// The target's own role, then (id, role) of every other member.
    role: String,
    members: Vec<(String, String)>,
    mode: sync::Mode,
    /// AirPlay devices as speakers, their sessions open.
    speakers: Vec<airplay::group::Speaker>,
}

async fn start_mirror(
    st: &Shared,
    conn: &Connection,
    id: &str,
    source: &str,
    requested: (u32, u32),
    group: Option<GroupRequest>,
) -> fdo::Result<()> {
    let source_name = source;
    let mirror169 = source == "fast169";
    let audio_only = source == "audio";
    let kms = source == "fast" || mirror169;
    let niri_virtual = source == "virtual" && mirror::niri_virtual_available();
    let source = mirror_source(source)?;
    let _starting = starting(st.lock().await.mirrors.contains_key(id), id)?;
    // The fast mode without its permission would only fail a moment later, in luch-kms' words.
    if kms {
        // Not installed (LUCH-2E): said before anything is started, not as a failed helper.
        if let Some(why) = mirror::kms_missing() {
            return Err(fdo::Error::NotSupported(why));
        }
        if let Some(why) = mirror::kms_permission_missing() {
            return Err(fdo::Error::AccessDenied(why));
        }
    }
    let (c, r, welcome) = {
        let s = st.lock().await;
        // Receivers are named after rooms and people: none of these names goes into a crash report.
        for f in s.found.values() {
            luch_proto::crash::private(&f.name);
        }
        (
            s.conns.get(id).cloned(),
            s.found.get(id).cloned(),
            s.welcomes.get(id).cloned().unwrap_or(Value::Null),
        )
    };
    let (c, r) = c
        .zip(r)
        .ok_or_else(|| fdo::Error::Failed("receiver went away".into()))?;
    let chosen = match st.lock().await.codec.get(id).cloned() {
        Some(c) => c,
        None => saved_codecs().get(id).cloned().unwrap_or_default(),
    };
    // What this computer's GPU encodes on this path, found once (opening each encoder takes a moment).
    let encoders = if audio_only {
        Vec::new()
    } else {
        tokio::task::spawn_blocking(move || mirror::encoders(kms))
            .await
            .unwrap_or_default()
    };
    let codec = p::session::pick_codec(&welcome, &chosen, &encoders);
    // How the picture is sized (display::rung_size): each rung of its ladder for its own codec, below.
    let aim = if requested != (0, 0) {
        display::Aim::Requested(display::Size {
            width: requested.0,
            height: requested.1,
        })
    } else if let Some(v) = std::env::var("LUCH_SIZE")
        .ok()
        .filter(|v| !v.trim().is_empty())
    {
        display::Aim::Env(v)
    } else if source == ashpd::desktop::screencast::SourceType::VIRTUAL {
        display::Aim::Virtual
    } else {
        // The receiver's own screen (a Retina iPad is 2388x1668, not 1920x1080), capped by its decoder, at the shape
        // of the screen shown here and never more pixels than it has: bars only for the shape.
        display::Aim::Shown(match source {
            ashpd::desktop::screencast::SourceType::WINDOW => None,
            _ => display::biggest_monitor().await.map(|m| m.0),
        })
    };
    let ws = c.media.clone();
    // Sound only always carries sound, whatever the person chose for mirroring.
    let chosen_audio = if audio_only {
        "on".to_string()
    } else {
        audio_choice(st, id).await
    };
    let audio = limits::start_audio(&chosen_audio, &welcome, mirror::AUDIO_FRAME_MS);
    if audio_only
        && !welcome["modes"]
            .as_array()
            .is_some_and(|m| m.iter().any(|x| x == "audio"))
    {
        return Err(fdo::Error::NotSupported(
            "this receiver version cannot play sound only yet: update it".into(),
        ));
    }
    // The media goes where the control connection went, from its own address (PROTOCOL.md 2, 4).
    let (local, address) = media_ends(&c, &r)?;
    let (group, member_ids) = match group {
        Some(g) => {
            let ids = g
                .members
                .iter()
                .map(|(i, _)| i.clone())
                .chain(g.speakers.iter().map(|s| s.who.id.clone()))
                .collect::<Vec<_>>();
            (
                Some(build_group(st, id, &r.name, &welcome, g, audio_only).await?),
                ids,
            )
        }
        None => (None, Vec::new()),
    };
    // Its AirPlay speakers take SetVolume like a device playing by itself.
    let air: Vec<(String, AirAsks)> = group
        .iter()
        .flat_map(|g| g.speakers.iter())
        .map(|s| (s.who.id.clone(), s.asks.clone()))
        .collect();
    // A group's picture is one stream: in a codec every member that shows it decodes in hardware.
    let codec = match &group {
        Some(g) => {
            let s = st.lock().await;
            let shown: Vec<&Value> = g
                .members
                .iter()
                .filter(|m| m.who.video())
                .map(|m| s.welcomes.get(&m.who.id).unwrap_or(&Value::Null))
                .collect();
            p::session::group_codec(codec, &encoders, &shown)
        }
        None => codec,
    };
    // The codecs the picture may step down to when its encoder refuses at the start (ladder.rs): what the target
    // and every member that shows the picture show. Each rung is sized for its own codec, for all of them (the
    // smallest), and H.264 on the processor at most 1080p (display::rung_size).
    let (shows, sizes) = {
        let s = st.lock().await;
        let mut shown: Vec<&Value> = vec![&welcome];
        shown.extend(
            group
                .iter()
                .flat_map(|g| g.members.iter())
                .filter(|m| m.who.video())
                .map(|m| s.welcomes.get(&m.who.id).unwrap_or(&Value::Null)),
        );
        let sizes = ladder::Sizes {
            gpu: p::session::CODECS
                .into_iter()
                .map(|m| (m, display::rung_size(&aim, &shown, m, true, mirror::FPS)))
                .collect(),
            cpu: display::rung_size(&aim, &shown, p::session::AVC, false, mirror::FPS),
        };
        // A decoder's largest picture (hw.video[codec].max) is for either way round.
        let shows = ladder::shown_by(&shown, |w, m| {
            let size = sizes.gpu_size(m);
            let (long, short) = (size.width.max(size.height), size.width.min(size.height));
            <p::msg::Welcome as p::msg::Message>::read(w)
                .video_decoder(m)
                .and_then(|d| d.max.as_deref())
                .and_then(display::dims)
                .is_none_or(|(a, b)| a.max(b) >= long && a.min(b) >= short)
        });
        (shows, sizes)
    };
    // The first rung's size; mirror::run sizes each rung it climbs to from `sizes`.
    let size = sizes.gpu_size(codec);
    // The sound is one stream too: in a format every receiver with sound plays (PCM for the iOS app, which has no
    // Opus), with copies of earlier frames when all of them read them. One that plays none of it goes without sound,
    // and says so here; AirPlay speakers take it before it is encoded and have no say (limits::agree_group).
    let mut group = group;
    let target_plays = sound_formats(&r.name, id, &welcome);
    let primary_sound = group.as_ref().is_none_or(|g| g.primary.audio()) && audio.is_some();
    let (sound, red) = {
        let mut ears = Vec::new();
        if primary_sound {
            ears.push(limits::Ear::Luch {
                plays: &target_plays,
                red: limits::reads_red(&welcome),
            });
        }
        for m in group.iter().flat_map(|g| &g.members) {
            if m.who.audio() && m.audio.is_some() {
                ears.push(limits::Ear::Luch {
                    plays: &m.plays,
                    red: m.red,
                });
            }
        }
        ears.extend(
            group
                .iter()
                .flat_map(|g| &g.speakers)
                .map(|_| limits::Ear::AirPlay),
        );
        limits::agree_group(&ears)
    };
    let audio = match limits::in_codec(audio.clone(), sound, &target_plays) {
        None if primary_sound => {
            eprintln!("[luchd] {}: plays no {sound}: no sound for it", r.name);
            None
        }
        a => a.or(audio),
    };
    for m in group.iter_mut().flat_map(|g| &mut g.members) {
        let before = m.audio.is_some();
        m.audio = limits::in_codec(m.audio.take(), sound, &m.plays);
        if before && m.audio.is_none() && m.who.audio() {
            eprintln!(
                "[luchd] {}: plays no {sound}: no sound for it in the group",
                m.who.name
            );
        }
    }
    let (left_tx, mut left_rx) = mpsc::unbounded_channel::<String>();
    let gid = group.as_ref().map(|g| g.id.clone());
    let target = mirror::Target {
        name: r.name.clone(),
        welcome: welcome.clone(),
        address,
        local,
        ifname: r.ifname.clone(),
        source,
        kms,
        codec,
        shows,
        ws,
        cast: None,
        sink: None,
        kbps: 0,
        size,
        // A virtual monitor is made once at its size: every rung shows it as it is.
        sizes: (aim != display::Aim::Virtual).then_some(sizes),
        niri_virtual,
        mirror169,
        audio,
        sound,
        red,
        audio_only,
        virtual_scale: display::virtual_scale(&welcome),
        input: (input::mode() != "off").then(|| input::Config {
            dbus: conn.clone(),
            receiver_can: welcome["input"].as_array().is_some_and(|a| !a.is_empty()),
            receiver_seals: welcome["input_sealed"] == true,
            always: input::ask::remembered(
                saved_choices(input::ask::CHOICES_FILE)
                    .get(id)
                    .map(String::as_str),
            )
            .is_some(),
        }),
        id: id.to_string(),
        group,
        left: left_tx,
        tone: mirror::Tone::from_env(),
        pick: x11::Pick::parse(source_name).ok().flatten(),
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        // Every member of a group is busy with it, with the group's numbers: StopMirror on any of them ends the group.
        for m in member_ids.iter().map(String::as_str).chain([id]) {
            s.stills.remove(m); // the picture takes its place
            s.mirrors.insert(m.to_string(), stop_tx.clone());
            s.stats.insert(m.to_string(), stats.clone());
            s.sources.insert(m.to_string(), source_name.to_string());
            if let Some(gid) = &gid {
                s.groups.insert(m.to_string(), gid.clone());
            }
        }
        for (m, asks) in air {
            s.sources.insert(m.clone(), "audio".into());
            s.airplay.insert(m, asks);
        }
        if s.lab.as_ref().is_some_and(|l| l.id == id) {
            let _ = c
                .cmd
                .try_send(Cmd::Send(json!({"t": "latency", "on": true})));
        }
    }
    changed(conn).await;
    {
        // A member that left the group playing on is free again.
        let (st, conn, session) = (st.clone(), conn.clone(), stop_tx.clone());
        tokio::spawn(async move {
            while let Some(id) = left_rx.recv().await {
                forget_member(&st, &id, &session).await;
                changed(&conn).await;
            }
        });
    }
    let (st, conn, id) = (st.clone(), conn.clone(), id.to_string());
    // Subscribe here and drop our copy of the sender: the mirror must see the channel close
    // (receiver gone or restarted) instead of streaming into the void.
    let Conn { cmd, events, .. } = c;
    let events_rx = events.subscribe();
    drop(events);
    {
        let (st, conn, id) = (st.clone(), conn.clone(), id.clone());
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(2)).await; // once the receiver is ready
            push_now_playing(&st, &conn, Some(&id)).await;
        });
    }
    tokio::spawn(run_session(
        st, conn, id, target, cmd, events_rx, stop_tx, stop_rx, stats,
    ));
    Ok(())
}

/// Runs a session that is set up until it ends, then lets go of it: every receiver still in it is free again, and its
/// failure, if it failed, is told for each.
#[allow(clippy::too_many_arguments)]
async fn run_session(
    st: Shared,
    conn: Connection,
    id: String,
    target: mirror::Target,
    cmd: mpsc::Sender<Cmd>,
    events_rx: broadcast::Receiver<Value>,
    stop_tx: mpsc::Sender<mirror::Ctl>,
    stop_rx: mpsc::Receiver<mirror::Ctl>,
    stats: mirror::Stats,
) {
    let name = target.name.clone();
    // The screen is on the TV: notifications are not for everyone in the room (sound only is not a screen).
    let _quiet = match target.audio_only {
        false => Some(quiet_session(&conn).await),
        true => None,
    };
    let res = mirror::run(target, cmd, events_rx, stop_rx, stats.clone()).await;
    let mut failure: Option<String> = None;
    match res {
        Ok(why) => {
            eprintln!("[luchd] {name}: mirroring ended ({why})");
            if why.starts_with("the receiver could not show") {
                reports::notify(
                    &conn,
                    &format!("{name} did not show the picture"),
                    why,
                    None,
                )
                .await;
            }
        }
        Err(e) => {
            eprintln!("[luchd] {name}: mirroring failed: {e}");
            // An outcome (a cancelled dialog, a receiver that ended it or is busy, what this computer lacks) is told
            // to clients, but is nobody's failure.
            if !e.is_outcome() {
                luch_proto::crash::error("session", &format!("mirroring failed: {e}"));
            }
            failure = Some(e.to_string());
        }
    }
    let members = {
        let mut s = st.lock().await;
        let last = stats.lock().unwrap().clone();
        s.last_stats.insert(id.clone(), last);
        // Everyone still in this session (a group's members come and go, and the first may have left it).
        let ours: Vec<String> = s
            .mirrors
            .iter()
            .filter(|(_, c)| c.same_channel(&stop_tx))
            .map(|(m, _)| m.clone())
            .collect();
        for m in &ours {
            s.mirrors.remove(m);
            s.stats.remove(m);
            s.sources.remove(m);
            s.groups.remove(m);
            s.casts.remove(m);
            s.airplay.remove(m);
        }
        ours
    };
    changed(&conn).await;
    match failure {
        Some(reason) => {
            for m in &members {
                mirror_failed(&conn, m, &reason).await;
            }
        }
        // Ended without a failure: a move to it that waited for its picture was not taken.
        None => {
            for m in &members {
                moving::session(m, json!({"state": "stopped"}));
            }
        }
    }
}

/// What `source` asks of the capture: the portal's source type; `fast` and `fast169` take KMS, `audio` the sound only.
/// A source may name the X11 path's monitor or window (`monitor:HDMI-1`, `window:0x3a00007`, x11.rs).
fn mirror_source(source: &str) -> fdo::Result<ashpd::desktop::screencast::SourceType> {
    use ashpd::desktop::screencast::SourceType;
    x11::Pick::parse(source).map_err(fdo::Error::InvalidArgs)?;
    match x11::base(source) {
        "" | "monitor" | "fast" | "fast169" | "audio" => Ok(SourceType::MONITOR),
        "window" => Ok(SourceType::WINDOW),
        "virtual" => Ok(SourceType::VIRTUAL),
        s => Err(fdo::Error::InvalidArgs(format!(
            "source must be fast|monitor|window|virtual|audio, not {s}"
        ))),
    }
}

/// The picture's size for Cast Streaming: as asked, else 1920x1080 (`LUCH_SIZE`), 16:9 whatever is shown. A Cast
/// receiver fills its screen with the picture it gets, so a 16:10 screen sent at its own shape lost its top and bottom
/// on a Google TV; in the 16:9 box the capture puts bars around it, as Chrome does when it mirrors a tab. A second
/// screen (`virtual`) is made at the box's size, so it fills the TV without bars.
fn cast_mirror_size(requested: (u32, u32)) -> display::Size {
    if requested != (0, 0) {
        return display::Size {
            width: requested.0,
            height: requested.1,
        };
    }
    let (width, height) = mirror::session_size(std::env::var("LUCH_SIZE").ok().as_deref(), None);
    display::Size { width, height }
}

/// Watches a Cast Streaming show's first minute: a TV that drops too many frames at the rate it got is noted for
/// 30 pictures a second from its next show on (modes::judge). Said once in the log and in its Stats (`fps_next`).
async fn note_dropped_frames(st: Shared, row: String, name: String, media: tv::cast_stream::Media) {
    let until = Instant::now() + Duration::from_secs(60);
    while Instant::now() < until {
        tokio::time::sleep(Duration::from_secs(2)).await;
        let playing = st.lock().await.casts.get(&row).is_some_and(|m| {
            m.video
                .as_ref()
                .zip(media.video.as_ref())
                .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
        });
        if !playing {
            return;
        }
        let v = media.stats();
        let n = |k: &str| v["video"][k].as_u64().unwrap_or(0);
        if let Some(fps) = modes::judge(media.fps, n("frames"), n("dropped")) {
            eprintln!(
                "[luchd] {name}: dropped {} of {} frames at {} fps: {fps} from the next show on",
                n("dropped"),
                n("frames"),
                media.fps
            );
            modes::cap(&row, fps);
            if let Some(s) = st.lock().await.stats.get(&row) {
                s.lock().unwrap()["fps_next"] = json!(fps);
            }
            return;
        }
    }
}

/// Mirrors to a TV with Google Cast and no Luch (docs/other-tvs.md): the same capture modes, the media through a Cast
/// Streaming session (tv/cast_stream) instead of Luch's UDP. `row` is the TV's row; `d` its Cast way.
async fn start_cast_mirror(
    st: &Shared,
    conn: &Connection,
    tvs: &Arc<tv::Tvs>,
    row: &str,
    d: tv::Device,
    source_name: &str,
    requested: (u32, u32),
) -> fdo::Result<()> {
    let source = mirror_source(source_name)?;
    let mirror169 = source_name == "fast169";
    let audio_only = source_name == "audio";
    let kms = source_name == "fast" || mirror169;
    let niri_virtual = source_name == "virtual" && mirror::niri_virtual_available();
    let _starting = starting(st.lock().await.mirrors.contains_key(row), row)?;
    if kms {
        // Not installed (LUCH-2E): said before anything is started, not as a failed helper.
        if let Some(why) = mirror::kms_missing() {
            return Err(fdo::Error::NotSupported(why));
        }
        if let Some(why) = mirror::kms_permission_missing() {
            return Err(fdo::Error::AccessDenied(why));
        }
    }
    luch_proto::crash::private(&d.name);
    // H.264 first, which every Cast receiver decodes; then whatever else this GPU encodes, for the TV to choose.
    let codecs = if audio_only {
        Vec::new()
    } else {
        let mut e = tokio::task::spawn_blocking(move || mirror::encoders(kms))
            .await
            .unwrap_or_default();
        e.sort_by_key(|c| *c != p::session::AVC);
        e
    };
    if !audio_only && codecs.is_empty() {
        if let Some(m) = mirror::capture_missing(
            !kms,
            if x11::route_here(matches!(x11::Pick::parse(source_name), Ok(Some(_)))).await
                == x11::Route::X11
            {
                "ximagesrc"
            } else {
                "pipewiresrc"
            },
            true,
            mirror::Tone::from_env().is_some(),
        ) {
            return Err(fdo::Error::Failed(m));
        }
        return Err(fdo::Error::Failed(
            "this computer's GPU encodes no picture a TV with Cast takes (H.264, HEVC or AV1 over VA-API)".into(),
        ));
    }
    let size = cast_mirror_size(requested);
    // Sound only always carries sound, whatever the person chose for mirroring; a Cast receiver plays Opus or AAC.
    let chosen_audio = if audio_only {
        "on".to_string()
    } else {
        audio_choice(st, row).await
    };
    let audio = limits::start_audio(&chosen_audio, &Value::Null, mirror::AUDIO_FRAME_MS);
    // The TV's mirror mode (modes.rs): the playout delay asked for, and 30 pictures a second for a TV noted dropping
    // frames at 60.
    let mode = modes::mode(row);
    let fps = mode.fps(mirror::FPS, modes::capped(row));
    let started = tv::cast_stream::start(
        &d,
        tv::cast_stream::Want {
            codecs,
            width: size.width,
            height: size.height,
            fps,
            kbps: mirror::kbps_for(size.width, size.height),
            audio: audio.is_some(),
            delay_ms: tv::cast_stream::start_delay_or(mode.cast_delay_ms()),
        },
    )
    .await
    .map_err(fdo::Error::Failed)?;
    if started.media.video.is_some() && mode != modes::Mode::Quality {
        tokio::spawn(note_dropped_frames(
            st.clone(),
            row.to_string(),
            d.name.clone(),
            started.media.clone(),
        ));
    }
    // A cast video playing there for us leaves the TV to the mirror, and SetVolume and StopCast reach it.
    tvs.start(row, started.session.clone()).await;
    let (left, _) = mpsc::unbounded_channel();
    let target = mirror::Target {
        name: d.name.clone(),
        welcome: Value::Null,
        // The media goes through `cast`'s own socket (bound to the TV's interface, in its family): not used.
        address: match d.address {
            std::net::IpAddr::V4(a) => a.into(),
            std::net::IpAddr::V6(_) => std::net::Ipv4Addr::UNSPECIFIED.into(),
        },
        local: None,
        ifname: tv::ifname_of(&d).unwrap_or_default(),
        source,
        size: display::Size {
            width: started.width,
            height: started.height,
        },
        kms,
        codec: started.codec.unwrap_or(p::session::AVC),
        shows: Vec::new(),
        sizes: None,
        niri_virtual,
        mirror169,
        ws: None,
        cast: Some(started.media.clone()),
        sink: None,
        kbps: started.kbps,
        audio: audio.filter(|_| started.media.audio.is_some()),
        // AAC is encoded on the way out (cast_stream::aac): the capture hands over PCM.
        sound: if started.media.sound == Some(tv::cast_stream::aac::MIME) {
            limits::PCM
        } else {
            limits::OPUS
        },
        // Cast Streaming carries its own retransmissions: no copies of earlier frames in a packet.
        red: false,
        audio_only,
        virtual_scale: 1.0,
        input: None,
        id: row.to_string(),
        group: None,
        left,
        tone: mirror::Tone::from_env(),
        pick: x11::Pick::parse(source_name).ok().flatten(),
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(row.to_string(), stop_tx.clone());
        s.stats.insert(row.to_string(), stats.clone());
        s.sources.insert(row.to_string(), source_name.to_string());
        s.casts.insert(row.to_string(), started.media);
    }
    changed(conn).await;
    tokio::spawn(run_session(
        st.clone(),
        conn.clone(),
        row.to_string(),
        target,
        started.cmd,
        started.events,
        stop_tx,
        stop_rx,
        stats,
    ));
    Ok(())
}

/// This computer's sound to a speaker that plays only what it fetches (tv/live.rs): a Cast speaker group (or a
/// speaker without Cast Streaming) through the Default Media Receiver, a DLNA renderer through SetAVTransportURI.
/// The capture runs as a sound-only session whose frames go into the live stream; the speaker is then told to
/// play its link. Its volume is the speaker's own (`SetVolume` on the row); StopMirror stops both, and the speaker
/// stopped on its own side (or taken by another app) ends the session. It plays seconds behind (`tv::sound_ms`).
async fn start_live_sound(
    st: &Shared,
    conn: &Connection,
    tvs: &Arc<tv::Tvs>,
    http: &reqwest::Client,
    row: &str,
    d: tv::Device,
    host: &str,
) -> fdo::Result<()> {
    use tv::live;
    let _starting = starting(st.lock().await.mirrors.contains_key(row), row)?;
    let aac_ok = tv::cast_stream::aac::available();
    let format = match &d.control {
        tv::Control::Dlna { sink, .. } => live::for_dlna(sink, aac_ok)
            .map_err(|e| fdo::Error::NotSupported(format!("{}: {e}", d.name)))?,
        _ => live::for_cast(aac_ok),
    };
    luch_proto::crash::private(&d.name);
    let stream = live::Live::new(format.clone()).map_err(fdo::Error::Failed)?;
    let srv = files()
        .await
        .map_err(|e| fdo::Error::Failed(format!("cannot serve the sound: {e}")))?;
    let me = tv::local_for(d.address)
        .map_err(|e| fdo::Error::Failed(format!("no way to {}: {e}", d.address)))?;
    let token = srv.share(cast::Item::Live(stream.clone()), d.address, &format.mime);
    let media = tv::Media {
        url: srv.url(me, &token, format.file()),
        mime: format.mime.clone(),
        title: format!("{host}: sound"),
        ours: true,
        ..Default::default()
    };
    let (left, _) = mpsc::unbounded_channel();
    let target = mirror::Target {
        name: d.name.clone(),
        welcome: Value::Null,
        address: v4(d.address).into(),
        local: None,
        ifname: tv::ifname_of(&d).unwrap_or_default(),
        source: ashpd::desktop::screencast::SourceType::MONITOR,
        size: display::Size {
            width: 0,
            height: 0,
        },
        kms: false,
        codec: p::session::AVC,
        shows: Vec::new(),
        sizes: None,
        niri_virtual: false,
        mirror169: false,
        ws: None,
        cast: None,
        sink: Some(mirror::Sink {
            media: stream.clone(),
            profile: None,
            fps: mirror::FPS,
        }),
        kbps: 0,
        audio: Some(json!({"codec": limits::PCM, "rate": 48000, "channels": 2,
                           "frame_ms": mirror::AUDIO_FRAME_MS})),
        sound: limits::PCM,
        red: false,
        audio_only: true,
        virtual_scale: 1.0,
        input: None,
        id: row.to_string(),
        group: None,
        left,
        tone: mirror::Tone::from_env(),
        pick: None,
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(row.to_string(), stop_tx.clone());
        s.stats.insert(row.to_string(), stats.clone());
        s.sources.insert(row.to_string(), "audio".to_string());
    }
    changed(conn).await;
    // The capture first: the speaker fetches the link as it is told to play, and answers once it has sound.
    let (cmd_tx, cmd_rx) = mpsc::channel(16);
    let (ev_tx, events_rx) = broadcast::channel(64);
    let (tv_tx, tv_rx) = oneshot::channel();
    // What the speaker said when it could not play it (live::serve), told once the capture ended.
    let failed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    tokio::spawn(live::serve(
        stream.clone(),
        tv_rx,
        cmd_rx,
        ev_tx,
        failed.clone(),
    ));
    // Dropped once the capture ended (stopped here, or it broke off).
    let (captured_tx, mut captured) = oneshot::channel::<()>();
    {
        let (st, conn, row, name, token, stop_tx, stream) = (
            st.clone(),
            conn.clone(),
            row.to_string(),
            d.name.clone(),
            token.clone(),
            stop_tx.clone(),
            stream.clone(),
        );
        tokio::spawn(async move {
            let _captured = captured_tx;
            #[cfg(not(test))]
            let res = mirror::run(target, cmd_tx, events_rx, stop_rx, stats.clone()).await;
            #[cfg(test)]
            let res = tests::fake_capture(target, cmd_tx, events_rx, stop_rx).await;
            srv.unshare(&token);
            // Every fetch of it ends: the speaker hears the end of its stream.
            stream.end();
            {
                let mut s = st.lock().await;
                s.last_stats
                    .insert(row.clone(), stats.lock().unwrap().clone());
                if s.mirrors
                    .get(&row)
                    .is_some_and(|c| c.same_channel(&stop_tx))
                {
                    s.mirrors.remove(&row);
                    s.stats.remove(&row);
                    s.sources.remove(&row);
                }
            }
            changed(&conn).await;
            let failed = failed.lock().unwrap().take();
            match res {
                // The speaker could not play it (its player's error): an outcome the person is told, no crash.
                Ok(_) if failed.is_some() => {
                    let why = failed.unwrap_or_default();
                    eprintln!("[luchd] {name}: the speaker failed: {why}");
                    mirror_failed(&conn, &row, &format!("{name}: {why}")).await;
                }
                Ok(why) => eprintln!("[luchd] {name}: sound ended ({why})"),
                Err(e) => {
                    eprintln!("[luchd] {name}: sound failed: {e}");
                    if !e.is_outcome() {
                        luch_proto::crash::error("session", &format!("live sound failed: {e}"));
                    }
                    mirror_failed(&conn, &row, e.text()).await;
                }
            }
        });
    }
    // A Cast speaker's start runs on its own, so that one let go of (below) still closes the app it launched once
    // that is up, and never one another sender runs there.
    let (let_go, let_go_rx) = tokio::sync::watch::channel(false);
    let mut cast_play = match &d.control {
        tv::Control::Dlna { .. } => None,
        _ => Some(tokio::spawn(tv::castv2::play_live_until(
            d.clone(),
            media.clone(),
            let_go_rx,
        ))),
    };
    // Stopped (or the sound broke off) while the speaker is being told to play: it gets a moment to answer, so its
    // session can be stopped; one that does not (a receiver may never answer a live stream that went quiet) is let
    // go of, as luch-win does. Never the LOAD's whole 30 s.
    let mut capture_ended = false;
    let played = {
        let play = async {
            match cast_play.as_mut() {
                Some(task) => task
                    .await
                    .unwrap_or_else(|e| Err(format!("its start failed: {e}"))),
                None => tv::dlna::play_live(&d, media, &format, http).await,
            }
        };
        tokio::pin!(play);
        tokio::select! {
            r = &mut play => Some(r),
            _ = &mut captured => {
                capture_ended = true;
                tokio::time::timeout(SPEAKER_GRACE, &mut play).await.ok()
            }
        }
    };
    let Some(played) = played else {
        // Let go of: the call answers at the grace's end, not after the speaker's own timeouts. A Cast start closes
        // what it launched itself; a DLNA renderer is stopped on the side.
        let _ = let_go.send(true);
        match cast_play {
            Some(task) => {
                tokio::spawn(async move {
                    // Started all the same, as it was let go of: it stops.
                    if let Ok(Ok((session, _))) = task.await {
                        let _ = session.ask(tv::Ask::Stop).await;
                    }
                });
            }
            None => {
                let (speaker, http) = (d.clone(), http.clone());
                tokio::spawn(async move {
                    if let Err(e) = tv::dlna::stop(&speaker, &http).await {
                        eprintln!("[luchd] {}: could not stop it: {e}", speaker.name);
                    }
                });
            }
        }
        return Err(fdo::Error::Failed(format!(
            "{}: the sound stopped before it played",
            d.name
        )));
    };
    // A speaker that answered the LOAD as already over could not play it: an error, not a start.
    let played = match played {
        Ok((session, _)) if session.ended() => {
            Err("it could not play this computer's sound".to_string())
        }
        p => p,
    };
    match played {
        Ok((session, mut states)) => {
            eprintln!(
                "[luchd] {} plays this computer's sound ({}, about {} s behind)",
                d.name,
                format.mime,
                match d.kind {
                    tv::Kind::Dlna => tv::live::DLNA_MS,
                    _ => tv::live::CAST_HTTP_MS,
                } / 1000
            );
            // The capture ended while the speaker took the link (stopped, or failed): the speaker stops too, and the
            // start is no start (Mirror does not answer Ok for a session that stops at once).
            let ours = session.clone();
            let ended = capture_ended
                || matches!(
                    captured.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
            let sent = if ended {
                Err(session)
            } else {
                tv_tx.send(session)
            };
            if let Err(session) = sent {
                let _ = session.ask(tv::Ask::Stop).await;
                return Err(fdo::Error::Failed(format!(
                    "{}: the sound stopped before it played",
                    d.name
                )));
            }
            // Its volume and its end go through the session, as a cast's do.
            tvs.start(row, ours).await;
            tokio::spawn(async move { while states.recv().await.is_some() {} });
            Ok(())
        }
        // The sound stopped first (a person's stop): that is what ended the start, whatever the speaker said of the
        // stream that ended under it.
        Err(_) if capture_ended => Err(fdo::Error::Failed(format!(
            "{}: the sound stopped before it played",
            d.name
        ))),
        Err(e) => {
            // The capture stops as a person's stop: the call's error says why.
            let _ = stop_tx.send(mirror::Ctl::Stop).await;
            drop(tv_tx);
            Err(fdo::Error::Failed(format!("{}: {e}", d.name)))
        }
    }
}

/// How long a speaker still being told to play gets to answer once the sound was stopped (`start_live_sound`).
const SPEAKER_GRACE: Duration = Duration::from_secs(3);

/// What a show of this screen on a DLNA TV is asked for (`start_dlna_screen`).
struct DlnaScreen<'a> {
    /// The TV's row id: what StopMirror and Stats name it by.
    row: &'a str,
    /// The source, as Mirror names it ("fast", "monitor", "window", "virtual").
    source: &'a str,
    /// MirrorSized's size, (0, 0) for the usual 1920x1080 box.
    requested: (u32, u32),
    /// This computer's name, the item's title on the TV.
    host: &'a str,
}

/// This computer's screen on a TV that has DLNA alone, the last way to mirror (docs/other-tvs.md, "DLNA's screen"):
/// H.264 at 30 pictures a second (`live_ts::KBPS` at most) and AAC when the sound is on, muxed into a live MPEG-TS
/// (tv/live_ts.rs) that the TV fetches from luchd's file server. The capture runs first, so the TV's first fetch
/// finds a stream; then the TV is told to play the link (SetAVTransportURI, Play) and is followed. It shows seconds
/// late (`live_ts::SCREEN_MS`). A refusal, a link never fetched and a TV that gave up are told in words, as a
/// person's answer (no error report). StopMirror stops the TV too; the TV stopped on its side ends the show.
async fn start_dlna_screen(
    st: &Shared,
    conn: &Connection,
    tvs: &Arc<tv::Tvs>,
    http: &reqwest::Client,
    d: tv::Device,
    o: DlnaScreen<'_>,
) -> fdo::Result<()> {
    use tv::live_ts;
    let row = o.row;
    let source = mirror_source(o.source)?;
    let mirror169 = o.source == "fast169";
    let kms = o.source == "fast" || mirror169;
    let _starting = starting(st.lock().await.mirrors.contains_key(row), row)?;
    if kms {
        // Not installed (LUCH-2E): said before anything is started, not as a failed helper.
        if let Some(why) = mirror::kms_missing() {
            return Err(fdo::Error::NotSupported(why));
        }
        if let Some(why) = mirror::kms_permission_missing() {
            return Err(fdo::Error::AccessDenied(why));
        }
    }
    luch_proto::crash::private(&d.name);
    let me = tv::local_for(d.address).map_err(|e| {
        fdo::Error::Failed(format!(
            "{}: no address of this computer it could fetch the screen from ({e})",
            d.name
        ))
    })?;
    let sound = audio_choice(st, row).await != "off" && tv::cast_stream::aac::available();
    // A keyframe for each connection, at once: the stream notifies, the control channel asks the encoder.
    let keyframes = Arc::new(tokio::sync::Notify::new());
    let asked = keyframes.clone();
    let stream = Arc::new(
        live_ts::Live::new(sound, Box::new(move || asked.notify_one()))
            .map_err(fdo::Error::Failed)?,
    );
    let srv = files()
        .await
        .map_err(|e| fdo::Error::Failed(format!("cannot serve the screen: {e}")))?;
    let token = srv.share(cast::Item::Screen(stream.clone()), d.address, live_ts::MIME);
    let url = srv.url(me, &token, live_ts::FILE);
    let (left, _) = mpsc::unbounded_channel();
    let target = mirror::Target {
        name: d.name.clone(),
        welcome: Value::Null,
        address: v4(d.address).into(),
        local: None,
        ifname: tv::ifname_of(&d).unwrap_or_default(),
        source,
        // A TV's player fills its screen with the picture: the 16:9 box Cast gets, with bars around another shape.
        size: cast_mirror_size(o.requested),
        kms,
        codec: p::session::AVC,
        shows: Vec::new(),
        sizes: None,
        niri_virtual: o.source == "virtual" && mirror::niri_virtual_available(),
        mirror169,
        ws: None,
        cast: None,
        sink: Some(mirror::Sink {
            media: stream.clone(),
            profile: None,
            fps: live_ts::FPS,
        }),
        kbps: live_ts::KBPS,
        // PCM from the capture, made AAC by the stream.
        audio: sound.then(|| {
            json!({"codec": limits::PCM, "rate": 48000, "channels": 2,
                   "frame_ms": mirror::AUDIO_FRAME_MS})
        }),
        sound: limits::PCM,
        // The TV fetches over TCP: no copies of earlier frames.
        red: false,
        audio_only: false,
        virtual_scale: 1.0,
        input: None,
        id: row.to_string(),
        group: None,
        left,
        tone: mirror::Tone::from_env(),
        pick: x11::Pick::parse(o.source).ok().flatten(),
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(row.to_string(), stop_tx.clone());
        s.stats.insert(row.to_string(), stats.clone());
        s.sources.insert(row.to_string(), o.source.to_string());
    }
    changed(conn).await;
    eprintln!(
        "[luchd] {}: the screen over DLNA as a live MPEG-TS ({} kbit/s at most{}), about {} s late",
        d.name,
        live_ts::KBPS,
        if sound { ", AAC" } else { "" },
        live_ts::SCREEN_MS / 1000
    );
    let (cmd_tx, cmd_rx) = mpsc::channel(16);
    let (ev_tx, events_rx) = broadcast::channel(64);
    let (tv_tx, tv_rx) = oneshot::channel();
    // What the TV did when it could not play it (live_ts::serve), told once the capture ended.
    let failed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    tokio::spawn(live_ts::serve(
        stream.clone(),
        tv_rx,
        cmd_rx,
        ev_tx,
        keyframes,
        failed.clone(),
        live_ts::FETCH_WITHIN,
    ));
    // Dropped once the capture ended (stopped here, or it broke off).
    let (captured_tx, mut captured) = oneshot::channel::<()>();
    {
        let (st, conn, row, name, token, stop_tx, stream) = (
            st.clone(),
            conn.clone(),
            row.to_string(),
            d.name.clone(),
            token.clone(),
            stop_tx.clone(),
            stream.clone(),
        );
        tokio::spawn(async move {
            let _captured = captured_tx;
            #[cfg(not(test))]
            let res = {
                // The screen is on the TV: notifications are not for everyone in the room.
                let _quiet = quiet_session(&conn).await;
                mirror::run(target, cmd_tx, events_rx, stop_rx, stats.clone()).await
            };
            #[cfg(test)]
            let res = tests::fake_capture(target, cmd_tx, events_rx, stop_rx).await;
            srv.unshare(&token);
            // Every fetch of it ends: the TV sees the end of its stream.
            stream.end();
            eprintln!("[luchd] {name}: DLNA stream {}", stream.stats());
            {
                let mut s = st.lock().await;
                s.last_stats
                    .insert(row.clone(), stats.lock().unwrap().clone());
                if s.mirrors
                    .get(&row)
                    .is_some_and(|c| c.same_channel(&stop_tx))
                {
                    s.mirrors.remove(&row);
                    s.stats.remove(&row);
                    s.sources.remove(&row);
                }
            }
            changed(&conn).await;
            let failed = failed.lock().unwrap().take();
            match res {
                // The TV did not fetch it, or gave up on it: an outcome the person is told, no crash.
                Ok(_) if failed.is_some() => {
                    let why = format!("{name} {}", failed.unwrap_or_default());
                    eprintln!("[luchd] {why}");
                    mirror_failed(&conn, &row, &why).await;
                }
                Ok(why) => {
                    eprintln!("[luchd] {name}: mirroring ended ({why})");
                    moving::session(&row, json!({"state": "stopped"}));
                }
                Err(e) => {
                    eprintln!("[luchd] {name}: mirroring failed: {e}");
                    if !e.is_outcome() {
                        luch_proto::crash::error("session", &format!("DLNA screen failed: {e}"));
                    }
                    mirror_failed(&conn, &row, e.text()).await;
                }
            }
        });
    }
    // The TV is told while the capture runs; a stop meanwhile gives it a moment to answer, so that it is stopped.
    let title = format!("Luch: {}", o.host);
    let mut capture_ended = false;
    let played = {
        let play = tv::dlna::play_screen(&d, &url, &title, http);
        tokio::pin!(play);
        tokio::select! {
            r = &mut play => Some(r),
            _ = &mut captured => {
                capture_ended = true;
                tokio::time::timeout(SPEAKER_GRACE, &mut play).await.ok()
            }
        }
    };
    let stopped_first =
        || fdo::Error::Failed(format!("{}: the screen stopped before it played", d.name));
    let Some(played) = played else {
        // Let go of: the call answers at the grace's end; the TV is stopped on the side.
        let (tv, http) = (d.clone(), http.clone());
        tokio::spawn(async move {
            if let Err(e) = tv::dlna::stop(&tv, &http).await {
                eprintln!("[luchd] {}: could not stop it: {e}", tv.name);
            }
        });
        return Err(stopped_first());
    };
    match played {
        Ok((session, mut states)) => {
            // The capture ended while the TV took the link (stopped, or failed): the TV stops too, and the start is
            // no start.
            let ours = session.clone();
            let ended = capture_ended
                || matches!(
                    captured.try_recv(),
                    Err(oneshot::error::TryRecvError::Closed)
                );
            let sent = if ended {
                Err(session)
            } else {
                tv_tx.send(session)
            };
            if let Err(session) = sent {
                let _ = session.ask(tv::Ask::Stop).await;
                return Err(stopped_first());
            }
            // Its volume and its end go through the session, as a cast's do.
            tvs.start(row, ours).await;
            tokio::spawn(async move { while states.recv().await.is_some() {} });
            Ok(())
        }
        Err(_) if capture_ended => Err(stopped_first()),
        // The TV would not take it (its words are in `e`): the capture stops as a person's stop.
        Err(e) => {
            let _ = stop_tx.send(mirror::Ctl::Stop).await;
            drop(tv_tx);
            eprintln!("[luchd] {e}");
            Err(fdo::Error::Failed(e))
        }
    }
}

// ---------- AirPlay (airplay/) ----------

/// An AirPlay device in a group plays the sound: role `audio` (`both` is taken as that), never the picture.
fn airplay_role(name: &str, role: &str) -> fdo::Result<()> {
    match role {
        "audio" | "both" => Ok(()),
        _ => Err(fdo::Error::NotSupported(format!(
            "{name} is an AirPlay device: it plays the sound of a group (role audio), not its picture"
        ))),
    }
}

/// An AirPlay device playing by itself is no group: one starts with `MirrorGroup`, with a Luch receiver in it.
const ALONE: &str = "this AirPlay device plays by itself, not in a group: start a group with a Luch receiver and it \
                     (`luchctl group watch <receiver> <device>=audio --source audio`)";

/// How long after it is heard here an AirPlay device plays each sound frame (`LUCH_AIRPLAY_DELAY_MS`, else 500 ms:
/// AirPlay asks for 250 ms at least, and Wi-Fi may hold a packet back).
fn airplay_delay() -> Duration {
    std::env::var("LUCH_AIRPLAY_DELAY_MS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| (100..=5000).contains(ms))
        .map(Duration::from_millis)
        .unwrap_or(Duration::from_millis(500))
}

/// How long an AirPlay device's question stays asked here, unless the TV takes its code away first (it closes
/// pair-setup's connection) or the person cancels (StopMirror): three minutes, for a person to find the remote and
/// type it. Meanwhile no new try goes to the TV (`airplay_gate`): each would make it show another code and may count
/// as a wrong one (LUCH-6K). A password asked for is let go as long after. A stale
/// "code" or "password" would steer a lone number typed later (`luchctl pair 1234`) to a TV that no longer asks.
const AIRPLAY_ASK_FOR: Duration = Duration::from_secs(180);

/// The longest a code typed waits inside Pair for a TV still refusing tries (`PendingCode::wait_left`) before it goes:
/// within a front-end's D-Bus call (25 s). Typed earlier, Pair says how long is left and the code stays.
const AIRPLAY_PAIR_WAITS: Duration = Duration::from_secs(15);

/// How often a question's pair-setup connection is looked at: the TV closing it takes its code away.
const AIRPLAY_ASK_CHECK: Duration = Duration::from_millis(500);

/// An AirPlay device asks for its code (`code`: its pairing, waiting for it) or its password: the state for Pairing
/// and PairChanged, let go (PairChanged "none") after `ttl`, when the TV closes the pairing's connection, or when a
/// session starts (`airplay_ask_over`). A code it showed before and nobody typed goes with a password asked for.
async fn airplay_ask(
    st: &Shared,
    conn: &Connection,
    id: &str,
    state: Value,
    code: Option<airplay::session::PendingCode>,
    ttl: Duration,
) {
    let at = Instant::now();
    {
        let mut s = st.lock().await;
        match code {
            Some(p) => {
                s.airplay_codes.insert(id.to_string(), p);
            }
            None => {
                s.airplay_codes.remove(id);
            }
        }
        s.pairing.insert(id.to_string(), state.clone());
        s.airplay_asked.insert(id.to_string(), at);
    }
    pair_changed(conn, id, &state).await;
    let (st, conn, id) = (st.clone(), conn.clone(), id.to_string());
    tokio::spawn(async move {
        let until = at + ttl;
        loop {
            let left = until.saturating_duration_since(Instant::now());
            tokio::time::sleep(left.min(AIRPLAY_ASK_CHECK)).await;
            // Looked at and let go under one lock: an ask made meanwhile is never taken for this one.
            let over = {
                let mut s = st.lock().await;
                // Answered (Pair), over, or asked again: no longer this ask's to let go.
                if s.airplay_asked.get(&id) != Some(&at) {
                    return;
                }
                let code = s.airplay_codes.get(&id);
                let over = Instant::now() >= until || code.is_some_and(|p| p.closed());
                // Closed while the TV still refused tries: its lockout stands, nothing goes to it until then.
                if let Some(w) = code.filter(|_| over).and_then(|p| p.wait_left()) {
                    s.airplay_locked.insert(id.clone(), Instant::now() + w);
                }
                over.then(|| take_airplay_ask(&mut s, &id))
            };
            if let Some(asked) = over {
                if asked {
                    pair_changed(&conn, &id, &json!({"step": "none"})).await;
                }
                return;
            }
        }
    });
}

/// Where pairing with `id` stands (Pairing): an AirPlay TV's `wait_s` as it is now, gone once its wait is over.
fn pairing_state(s: &State, id: &str) -> Value {
    let mut v = s
        .pairing
        .get(id)
        .cloned()
        .unwrap_or_else(|| json!({"step": "none"}));
    if v.get("wait_s").is_some() {
        match s.airplay_codes.get(id).and_then(|p| p.wait_left()) {
            Some(w) => v["wait_s"] = json!(w.as_secs_f64().ceil() as u64),
            None => {
                v.as_object_mut().map(|o| o.remove("wait_s"));
            }
        }
    }
    v
}

/// The person gave up `id`'s code (CancelPair): it waits no more; given up while the TV refuses tries, its backoff
/// stands (a new show would be one more try, doubling it). Whether a code was waiting.
async fn airplay_give_up(st: &Shared, conn: &Connection, id: &str) -> bool {
    let waiting = {
        let mut s = st.lock().await;
        if let Some(w) = s.airplay_codes.get(id).and_then(|p| p.wait_left()) {
            s.airplay_locked.insert(id.to_string(), Instant::now() + w);
        }
        s.airplay_codes.contains_key(id)
    };
    if waiting {
        eprintln!("[luchd] {id}: AirPlay pairing given up");
        airplay_ask_over(st, conn, id).await;
    }
    waiting
}

/// What an AirPlay device asked is over (its time is up, the TV took its code away, a session started): the
/// question and a code waiting go, and front-ends hear "none" when a code or a password was asked.
async fn airplay_ask_over(st: &Shared, conn: &Connection, id: &str) {
    let asked = take_airplay_ask(&mut *st.lock().await, id);
    if asked {
        pair_changed(conn, id, &json!({"step": "none"})).await;
    }
}

/// Takes away what `id` asked and a code waiting; whether a code or a password was asked (front-ends hear "none").
fn take_airplay_ask(s: &mut State, id: &str) -> bool {
    s.airplay_asked.remove(id);
    s.airplay_codes.remove(id);
    s.pairing
        .remove(id)
        .is_some_and(|v| v["step"] == "code" || v["step"] == "password")
}

/// Before any connection to AirPlay device `d` for a show or a pairing: none while its code waits to be typed (a new
/// try would make it show another code, and a TV may count each as a wrong one), none while it locked pair-setup out
/// after wrong codes, none while another try to it goes on. Its question is told again instead, for a front-end to
/// bring its field back. Ok reserves the TV for this try: `airplay_done` frees it.
async fn airplay_gate(st: &Shared, conn: &Connection, d: &tv::Device) -> fdo::Result<()> {
    let (id, name) = (d.id.as_str(), d.name.as_str());
    let state = {
        let mut s = st.lock().await;
        if let Some(until) = s.airplay_locked.get(id).copied() {
            let now = Instant::now();
            if until > now {
                let e = airplay::session::Fail::Locked(until - now, None);
                eprintln!("[luchd] {name}: AirPlay: not tried, {e}");
                return Err(fdo::Error::Failed(format!("{name}: {e}")));
            }
            s.airplay_locked.remove(id);
        }
        if s.airplay_trying.contains(id) {
            eprintln!("[luchd] {name}: AirPlay: a try is going on already: no second one");
            return Err(fdo::Error::Failed(format!(
                "{name}: connecting or pairing with it now: wait a moment"
            )));
        }
        if !s.airplay_codes.get(id).is_some_and(|p| !p.closed()) {
            s.airplay_trying.insert(id.to_string());
            return Ok(());
        }
        // Its wait as it is now (a stored `wait_s` is the one first said).
        (s.pairing.contains_key(id)).then(|| pairing_state(&s, id))
    };
    eprintln!(
        "[luchd] {name}: AirPlay: its code is on its screen, waiting to be typed: no new try"
    );
    if let Some(state) = state {
        pair_changed(conn, id, &state).await;
    }
    Err(fdo::Error::AccessDenied(format!(
        "{name} asks for pairing: type the code it shows (`luchctl pair {id}`)"
    )))
}

/// A try `airplay_gate` let through is over.
async fn airplay_done(st: &Shared, id: &str) {
    st.lock().await.airplay_trying.remove(id);
}

/// The TV locked pair-setup out for `d`: kept, for `airplay_gate` to send nothing until then.
async fn airplay_lock(st: &Shared, id: &str, d: Duration) {
    st.lock()
        .await
        .airplay_locked
        .insert(id.to_string(), Instant::now() + d);
}

/// A session that did not start, as `Mirror` answers it; a device showing a code or asking for its password is
/// told to front-ends as pairing (`PairChanged`, `Pairing`).
async fn airplay_refusal(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    e: airplay::session::Fail,
) -> fdo::Error {
    let (id, name) = (d.id.as_str(), d.name.as_str());
    use airplay::session::Fail;
    // The code is as long as the TV makes it (4 digits on an Apple TV or an LG): a range, not `digits`, for the
    // front-ends' fields; a password is any text.
    let ask = |step: &str| json!({"step": step, "name": name, "way": "airplay"});
    match e {
        Fail::Code(p) => {
            st.lock().await.airplay_pin.insert(id.to_string());
            let mut state = ask("code");
            state["min_digits"] = json!(airplay::CODE_DIGITS.start());
            state["max_digits"] = json!(airplay::CODE_DIGITS.end());
            // How many it likely has, for the field's hint alone (4 on an Apple TV or another maker's AirPlay TV).
            if let Some(n) = airplay_hint(d) {
                state["hint_digits"] = json!(n);
            }
            airplay_ask(st, conn, id, state, Some(*p), AIRPLAY_ASK_FOR).await;
            fdo::Error::AccessDenied(format!(
                "{name} asks for pairing: type the code it shows (`luchctl pair {id}`)"
            ))
        }
        Fail::Password => {
            st.lock().await.airplay_pin.remove(id);
            // A code it showed before and nobody typed is no longer asked for: what is typed now is the password.
            airplay_ask(st, conn, id, ask("password"), None, AIRPLAY_ASK_FOR).await;
            fdo::Error::AccessDenied(format!(
                "{name} asks for its AirPlay password: `luchctl pair {id} <password>`"
            ))
        }
        // The AirPlay 1 password Pair kept (unchecked: nothing to check it against then) is refused: forgotten, and
        // asked for again saying so, for the password field to say the one typed did not work.
        Fail::WrongPassword => {
            if let Ok(dir) = config_dir() {
                let _ = airplay::forget(&dir, id);
            }
            let mut state = ask("password");
            state["wrong"] = json!(true);
            airplay_ask(st, conn, id, state, None, AIRPLAY_ASK_FOR).await;
            fdo::Error::AccessDenied(format!(
                "{name} asks for its AirPlay password again, the one typed did not work: `luchctl pair {id} <password>`"
            ))
        }
        Fail::Busy(None) => {
            fdo::Error::Failed(format!("{name} is busy playing for another device"))
        }
        e @ Fail::Busy(Some(_)) => fdo::Error::Failed(format!("{name}: {e}")),
        Fail::Locked(d, step) => {
            airplay_lock(st, id, d).await;
            airplay_ask_over(st, conn, id).await;
            fdo::Error::Failed(format!("{name}: {}", Fail::Locked(d, step)))
        }
        e @ (Fail::Refused(_) | Fail::Unpaired(_)) => {
            fdo::Error::AccessDenied(format!("{name}: {e}"))
        }
        Fail::Other(e) => fdo::Error::Failed(format!("{name}: {e}")),
    }
}

/// How many digits `d`'s code likely has (airplay::code_hint): from its model and whether it is another maker's TV.
fn airplay_hint(d: &tv::Device) -> Option<usize> {
    let tv::Control::AirPlay(info) = &d.control else {
        return None;
    };
    let third = [&info.ap2, &info.raop]
        .into_iter()
        .flatten()
        .any(|a| airplay::third_party(a.features));
    airplay::code_hint(&d.model, "", third)
}

/// Opens an AirPlay session to `d` (pairing as kept, or as it asks: a code or a password is told as pairing), its
/// sound played `o.delay` after it is heard here until it is given a group's.
async fn open_airplay(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    sender_id: &str,
    host: &str,
    o: &airplay::session::Options,
) -> fdo::Result<airplay::session::Session> {
    let id = d.id.clone();
    let tv::Control::AirPlay(info) = &d.control else {
        return Err(fdo::Error::Failed(format!(
            "{} is no AirPlay device",
            d.name
        )));
    };
    let target = airplay::target(d, info, sender_id, host).ok_or_else(|| {
        fdo::Error::NotSupported(format!(
            "{} takes only encrypted AirPlay 1 sound (RSA or FairPlay) and does not say it mirrors the FairPlay way: \
             it cannot play from here",
            d.name
        ))
    })?;
    let target = airplay_pin_first(st, &id, target).await;
    airplay_gate(st, conn, d).await?;
    let r = open_airplay_gated(st, conn, d, &target, o).await;
    airplay_done(st, &id).await;
    r
}

/// `open_airplay` once `airplay_gate` let it through.
async fn open_airplay_gated(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    target: &airplay::session::Target,
    o: &airplay::session::Options,
) -> fdo::Result<airplay::session::Session> {
    use airplay::session::{Auth, Fail, Session};
    let id = d.id.clone();
    let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
    let mut auth = airplay::auth(&dir, &id);
    loop {
        match Session::start(target, &auth, o).await {
            Ok(s) => {
                airplay_ask_over(st, conn, &id).await;
                return Ok(s);
            }
            // It was reset or forgot us: the kept pairing goes, and it is asked as a stranger once more.
            Err(Fail::Unpaired(why)) if matches!(auth, Auth::Paired(_)) => {
                eprintln!(
                    "[luchd] {}: its AirPlay pairing no longer works ({why}): forgotten",
                    d.name
                );
                let _ = airplay::forget(&dir, &id);
                auth = Auth::None;
            }
            Err(e) => {
                eprintln!("[luchd] {}: AirPlay refused: {e}", d.name);
                return Err(airplay_refusal(st, conn, d, e).await);
            }
        }
    }
}

/// A TV that showed a code in this run is asked for its code straight away (its status flags as if it said so): a
/// transient pairing tried first would fail there anyway, and a TV may count it as a wrong code.
async fn airplay_pin_first(
    st: &Shared,
    id: &str,
    mut t: airplay::session::Target,
) -> airplay::session::Target {
    if st.lock().await.airplay_pin.contains(id) {
        t.flags |= airplay::session::SF_PIN;
    }
    t
}

/// An AirPlay device as a speaker of a group (airplay/group.rs): its session open, with its saved correction.
async fn airplay_speaker(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    sender_id: &str,
    host: &str,
) -> fdo::Result<airplay::group::Speaker> {
    if st.lock().await.mirrors.contains_key(&d.id) {
        return Err(fdo::Error::Failed(format!(
            "{} is playing already: stop it first",
            d.name
        )));
    }
    let o = airplay::session::Options {
        delay: Duration::from_millis(airplay::group::NEED_MS as u64),
        volume: None,
    };
    let session = open_airplay(st, conn, d, sender_id, host, &o).await?;
    eprintln!(
        "[luchd] {}: AirPlay sound for a group ({}, {})",
        d.name,
        session.proto.as_str(),
        session.how
    );
    let who = mirror::MemberId {
        id: d.id.clone(),
        name: d.name.clone(),
        role: "audio".into(),
        offset_ms: offset(&d.id),
    };
    Ok(airplay::group::Speaker::start(who, session))
}

/// `Mirror(id, "audio")` to an AirPlay device: this computer's sound plays there until `StopMirror`, the device
/// ends it or goes away. Registered as a show (`Receivers`, `Stats`, `StopMirror`), its volume through `SetVolume`.
async fn start_airplay(
    st: &Shared,
    conn: &Connection,
    d: tv::Device,
    sender_id: &str,
    host: &str,
) -> fdo::Result<()> {
    use airplay::session::Options;
    let id = d.id.clone();
    let _starting = starting(st.lock().await.mirrors.contains_key(&id), &id)
        .map_err(|_| fdo::Error::Failed(format!("already playing to {}", d.name)))?;
    let o = Options {
        delay: airplay_delay(),
        volume: None,
    };
    let session = open_airplay(st, conn, &d, sender_id, host, &o).await?;
    let (capture, pcm) = tokio::task::spawn_blocking(airplay::capture::start)
        .await
        .map_err(|e| fdo::Error::Failed(e.to_string()))?
        .map_err(fdo::Error::Failed)?;
    let (asks, asks_rx) = mpsc::channel(8);
    let (stop_tx, mut stop_rx) = mpsc::channel::<mirror::Ctl>(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(id.clone(), stop_tx.clone());
        s.stats.insert(id.clone(), stats.clone());
        s.sources.insert(id.clone(), "audio".into());
        s.airplay.insert(id.clone(), asks.clone());
    }
    eprintln!(
        "[luchd] {}: AirPlay sound ({}, {}, {} ms late)",
        d.name,
        session.proto.as_str(),
        session.how,
        o.delay.as_millis()
    );
    changed(conn).await;
    // StopMirror, and a group's asks it cannot take yet.
    tokio::spawn(async move {
        while let Some(c) = stop_rx.recv().await {
            match c {
                mirror::Ctl::Stop => {
                    let (tx, _) = oneshot::channel();
                    let _ = asks.send((airplay::session::Ask::Stop, tx)).await;
                }
                mirror::Ctl::Join(_, r) => {
                    let _ = r.send(Err(ALONE.into()));
                }
                mirror::Ctl::JoinAirPlay(_, r) => {
                    let _ = r.send(Err(ALONE.into()));
                }
                mirror::Ctl::Leave(_, r) => {
                    let _ = r.send(Err(ALONE.into()));
                }
                mirror::Ctl::Offset(..) => {}
            }
        }
    });
    let (st, conn, name) = (st.clone(), conn.clone(), d.name.clone());
    tokio::spawn(async move {
        let why = session.run(pcm, asks_rx, stats.clone()).await;
        let capture_error = capture.error.lock().unwrap().clone();
        drop(capture);
        let why = match capture_error {
            Some(e) if why == "the sound capture ended" => e,
            _ => why,
        };
        eprintln!("[luchd] {name}: AirPlay ended ({why})");
        {
            let mut s = st.lock().await;
            let last = stats.lock().unwrap().clone();
            s.last_stats.insert(id.clone(), last);
            if s.mirrors.get(&id).is_some_and(|c| c.same_channel(&stop_tx)) {
                s.mirrors.remove(&id);
                s.stats.remove(&id);
                s.sources.remove(&id);
                s.airplay.remove(&id);
            }
        }
        changed(&conn).await;
        if why != "stopped" {
            mirror_failed(&conn, &id, &format!("{name}: {why}")).await;
        }
    });
    Ok(())
}

/// The link of an AirPlay 2 session to `d` for its screen or a link (airplay/session.rs `link`): paired as kept, or
/// as it asks (a code or a password is told as pairing, as for its sound).
async fn airplay_link(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    sender_id: &str,
    host: &str,
) -> fdo::Result<(airplay::session::Target, airplay::session::Link)> {
    let tv::Control::AirPlay(info) = &d.control else {
        return Err(fdo::Error::Failed(format!(
            "{} is no AirPlay device",
            d.name
        )));
    };
    let mut target = airplay::target(d, info, sender_id, host).ok_or_else(|| {
        fdo::Error::NotSupported(format!("{}: {}", d.name, airplay::FAIRPLAY_WORDS))
    })?;
    if target.proto == airplay::session::Proto::Raop {
        return Err(fdo::Error::NotSupported(format!(
            "{}: {}",
            d.name,
            airplay::FAIRPLAY_WORDS
        )));
    }
    // The screen and links go to the AirPlay 2 port even when its sound would go another way; the old way's to its
    // RTSP port, which `way` chose.
    if let (Some(a), airplay::session::Proto::AirPlay2) = (&info.ap2, target.proto) {
        target.addr = SocketAddr::new(d.address, a.port);
    }
    let target = airplay_pin_first(st, &d.id, target).await;
    airplay_gate(st, conn, d).await?;
    let r = airplay_link_gated(st, conn, d, &target).await;
    airplay_done(st, &d.id).await;
    r.map(|l| (target, l))
}

/// `airplay_link` once `airplay_gate` let it through.
async fn airplay_link_gated(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    target: &airplay::session::Target,
) -> fdo::Result<airplay::session::Link> {
    use airplay::session::{Auth, Fail};
    let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
    let mut auth = airplay::auth(&dir, &d.id);
    loop {
        match airplay::session::link(target, &auth).await {
            Ok(l) => {
                airplay_ask_over(st, conn, &d.id).await;
                return Ok(l);
            }
            Err(Fail::Unpaired(why)) if matches!(auth, Auth::Paired(_)) => {
                eprintln!(
                    "[luchd] {}: its AirPlay pairing no longer works ({why}): forgotten",
                    d.name
                );
                let _ = airplay::forget(&dir, &d.id);
                auth = Auth::None;
            }
            Err(e) => {
                eprintln!("[luchd] {}: AirPlay refused: {e}", d.name);
                return Err(airplay_refusal(st, conn, d, e).await);
            }
        }
    }
}

/// Before an AirPlay picture on a TV that has Google Cast too (an Android TV with an AirPlay app): such a TV under its
/// screensaver ends the picture at once or keeps it hidden, and nothing tells which (Cast says the same awake or not).
/// A Cast launch wakes it, ~2-3 s; a failed wake leaves the picture to try anyway.
async fn wake_first(cast: Option<&tv::Device>, name: &str) {
    let Some(cast) = cast else { return };
    match tv::castv2::wake(cast).await {
        Ok(()) => eprintln!("[luchd] {name}: woken through Cast before AirPlay"),
        Err(e) => eprintln!("[luchd] {name}: could not wake it through Cast ({e}); AirPlay anyway"),
    }
}

/// How an AirPlay picture the TV ended at once starts again (airplay/screen.rs `run_waking`): the TV woken through its
/// Google Cast way `cast`, then linked to again. None without a Cast way.
fn airplay_again(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    sender_id: &str,
    host: &str,
    cast: Option<tv::Device>,
) -> Option<airplay::screen::Again> {
    let cast = cast?;
    let (st, conn, d, sender_id, host) = (
        st.clone(),
        conn.clone(),
        d.clone(),
        sender_id.to_string(),
        host.to_string(),
    );
    Some(Arc::new(move || {
        let (st, conn, d, sender_id, host, cast) = (
            st.clone(),
            conn.clone(),
            d.clone(),
            sender_id.clone(),
            host.clone(),
            cast.clone(),
        );
        Box::pin(async move {
            tv::castv2::wake(&cast).await?;
            eprintln!(
                "[luchd] {}: the TV ended AirPlay at once (asleep or a screensaver?); woke it through Cast, trying again",
                d.name
            );
            airplay_link(&st, &conn, &d, &sender_id, &host)
                .await
                .map(|(_, l)| l)
                .map_err(|e| e.to_string())
        })
    }))
}

/// The latency profile asked for AirPlay mirroring (`LUCH_AIRPLAY_LATENCY`: low, normal, wireless or ms), else the
/// automatic one.
fn airplay_latency() -> String {
    std::env::var("LUCH_AIRPLAY_LATENCY").unwrap_or_default()
}

/// `Mirror(id, source)` to an AirPlay device that shows screens (an Apple TV, an AirPlay 2 TV): the picture of the
/// same capture and encoder as for a Luch receiver (mirror.rs `run`, its media handed over as to a web receiver)
/// goes on as AirPlay screen mirroring (airplay/screen.rs), this computer's sound with it. `still`: a picture to show
/// instead of the screen (a photo on a device without `/photo`).
#[allow(clippy::too_many_arguments)]
async fn start_airplay_screen(
    st: &Shared,
    conn: &Connection,
    d: tv::Device,
    sender_id: &str,
    host: &str,
    source: &str,
    requested: (u32, u32),
    with_sound: bool,
    cast: Option<tv::Device>,
) -> fdo::Result<()> {
    use airplay::screen::{Codec, Frame, Options, Screen};
    use p::session::{AVC, HEVC};
    let id = d.id.clone();
    let tv::Control::AirPlay(info) = &d.control else {
        return Err(fdo::Error::Failed(format!(
            "{} is no AirPlay device",
            d.name
        )));
    };
    if let Some(why) = info.no_screen() {
        return Err(fdo::Error::NotSupported(format!("{}: {why}", d.name)));
    }
    let std::net::IpAddr::V4(address) = d.address else {
        return Err(fdo::Error::NotSupported(format!("{}: not IPv4", d.name)));
    };
    let mirror169 = source == "fast169";
    let kms = source == "fast" || mirror169;
    let niri_virtual = source == "virtual" && mirror::niri_virtual_available();
    x11::Pick::parse(source).map_err(fdo::Error::InvalidArgs)?;
    let kind = match x11::base(source) {
        "" | "monitor" | "fast" | "fast169" => ashpd::desktop::screencast::SourceType::MONITOR,
        "window" => ashpd::desktop::screencast::SourceType::WINDOW,
        "virtual" => ashpd::desktop::screencast::SourceType::VIRTUAL,
        s => {
            return Err(fdo::Error::InvalidArgs(format!(
                "source must be fast|monitor|window|virtual|audio, not {s}"
            )))
        }
    };
    let _starting = starting(st.lock().await.mirrors.contains_key(&id), &id)
        .map_err(|_| fdo::Error::Failed(format!("already playing to {}", d.name)))?;
    let encoders = tokio::task::spawn_blocking(move || mirror::encoders(kms))
        .await
        .unwrap_or_default();
    // HEVC only when asked (LUCH_AIRPLAY_HEVC=1): its codec packet follows ISO 14496-15, not yet checked on a TV.
    let hevc = std::env::var("LUCH_AIRPLAY_HEVC").is_ok_and(|v| v.trim() == "1")
        && encoders.contains(&HEVC);
    if !hevc && !encoders.contains(&AVC) {
        return Err(fdo::Error::NotSupported(
            "AirPlay shows H.264 (or HEVC), and this computer's GPU encodes neither on this path"
                .into(),
        ));
    }
    let (target, link) = airplay_link(st, conn, &d, sender_id, host).await?;
    let mut o = Options {
        latency: airplay_latency(),
        hevc,
        size: (requested != (0, 0)).then_some(requested),
        audio: with_sound,
    };
    // The fast path shows the biggest monitor: the picture takes its shape (16:10 stays 16:10, scaled into the
    // device's screen), as an iPhone's does, and the device puts the bars where its own screen needs them. A 16:9
    // picture of a 16:10 screen had bars of ours inside it, and a Mac's AirPlay receiver showed them with its own.
    if kms && !mirror169 && o.size.is_none() {
        if let Some((px, _, _)) = display::biggest_monitor().await {
            o.size = Some((px.width, px.height));
        }
    }
    // A screen chosen in the portal's dialog may come long after this: its session starts at the first picture
    // (screen::serve), at the size the device's announcement gives. The fast path has its picture at once.
    let lazy = !kms;
    let screen = if lazy {
        let size = airplay::screen::Canvas::of(&link.info, link.features(&target)).size(o.size);
        o.size = Some(size);
        Err((link, std::time::Instant::now()))
    } else {
        match Screen::start(&target, link, &o).await {
            Ok(s) => Ok(s),
            Err(e) => {
                eprintln!("[luchd] {}: AirPlay mirroring refused: {e}", d.name);
                return Err(airplay_refusal(st, conn, &d, e).await);
            }
        }
    };
    let (screen_size, screen_codec) = match &screen {
        Ok(s) => (s.size, s.codec),
        Err(_) => (
            o.size.unwrap_or((1920, 1080)),
            if hevc { Codec::Hevc } else { Codec::H264 },
        ),
    };
    let pcm = if with_sound {
        match tokio::task::spawn_blocking(airplay::capture::start).await {
            Ok(Ok((capture, pcm))) => Some((capture, pcm)),
            Ok(Err(e)) => {
                eprintln!("[luchd] {}: the picture goes without sound: {e}", d.name);
                None
            }
            Err(e) => {
                eprintln!("[luchd] {}: the picture goes without sound: {e}", d.name);
                None
            }
        }
    } else {
        None
    };
    let (capture, pcm) = match pcm {
        Some((c, p)) => (Some(c), Some(p)),
        None => (None, None),
    };
    if let Ok(screen) = &screen {
        eprintln!(
            "[luchd] {}: AirPlay mirroring ({}, {}x{} on a {}x{} screen, {}, {} ms ahead)",
            d.name,
            screen.how,
            screen.size.0,
            screen.size.1,
            screen.canvas.width,
            screen.canvas.height,
            screen.codec.mime(),
            screen.latency.video_ms,
        );
    }
    let size = display::Size {
        width: screen_size.0,
        height: screen_size.1,
    };
    let codec = match screen_codec {
        Codec::Hevc => HEVC,
        Codec::H264 => AVC,
    };
    // The stand-in receiver: it answers `start`, hands the encoded pictures over, and says what the device asks.
    let (ws, mut pictures, _sound) = mirror::WebMedia::new();
    let (cmd, mut cmd_rx) = mpsc::channel::<Cmd>(16);
    let (events, events_rx) = tokio::sync::broadcast::channel::<Value>(32);
    let (frames, frames_rx) = mpsc::channel::<Frame>(3);
    let (asks, asks_rx) = mpsc::channel(8);
    {
        let (events, asks) = (events.clone(), asks.clone());
        tokio::spawn(async move {
            while let Some(c) = cmd_rx.recv().await {
                if let Cmd::Send(v) = c {
                    match v["t"].as_str() {
                        Some("start") => {
                            let _ = events.send(json!({"t": "ready"}));
                        }
                        Some("stop") => break,
                        _ => {}
                    }
                }
            }
            let (tx, _) = oneshot::channel();
            let _ = asks.send((airplay::session::Ask::Stop, tx)).await;
        });
    }
    {
        let events = events.clone();
        tokio::spawn(async move {
            while let Some(m) = pictures.recv().await {
                let Some((h, data)) = luch_proto::wire::Header::parse(&m) else {
                    continue;
                };
                // When it was captured: now less the time it took to encode (the header's `host`, 0.1 ms).
                let at = std::time::Instant::now()
                    .checked_sub(Duration::from_micros(h.host as u64 * 100))
                    .unwrap_or_else(std::time::Instant::now);
                let f = Frame {
                    data: data.to_vec(),
                    at,
                };
                if frames.try_send(f).is_err() {
                    let _ = events.send(json!({"t": "keyframe"}));
                }
            }
        });
    }
    let air_stats = mirror::Stats::default();
    let screen_task = {
        let (events, air_stats, name) = (events.clone(), air_stats.clone(), d.name.clone());
        let keyframe = {
            let events = events.clone();
            move || {
                let _ = events.send(json!({"t": "keyframe"}));
            }
        };
        let relink = {
            let (st, conn, d, sender_id, host) = (
                st.clone(),
                conn.clone(),
                d.clone(),
                sender_id.to_string(),
                host.to_string(),
            );
            move || async move {
                airplay_link(&st, &conn, &d, &sender_id, &host)
                    .await
                    .map(|(_, l)| l)
                    .map_err(|e| e.to_string())
            }
        };
        let again = airplay_again(st, conn, &d, sender_id, host, cast);
        tokio::spawn(async move {
            let end = match screen {
                Ok(screen) => {
                    airplay::screen::run_waking(
                        screen, &target, &o, again, frames_rx, pcm, asks_rx, keyframe, air_stats,
                    )
                    .await
                }
                Err(early) => {
                    airplay::screen::serve(
                        target,
                        Some(early),
                        relink,
                        o,
                        frames_rx,
                        pcm,
                        asks_rx,
                        keyframe,
                        air_stats,
                        again,
                    )
                    .await
                }
            };
            drop(capture);
            eprintln!(
                "[luchd] {name}: AirPlay mirroring ended ({}: {})",
                end.reason, end.detail
            );
            if end.reason != "sender" {
                // As a receiver says it: the stand-in's `stop` carries the device's reason and words.
                let _ = events.send(
                    json!({"t": "stop", "by": "receiver", "reason": end.reason, "detail": end.detail}),
                );
            }
            end
        })
    };
    {
        // The device's numbers as the receiver's in `Stats`.
        let (events, air_stats) = (events.clone(), air_stats.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            while events.receiver_count() > 0 {
                tick.tick().await;
                let mut v = air_stats.lock().unwrap().clone();
                if v.is_object() {
                    v["t"] = json!("stats");
                    let _ = events.send(v);
                }
            }
        });
    }
    drop(events);
    let (left, _left_rx) = mpsc::unbounded_channel::<String>();
    let t = mirror::Target {
        name: d.name.clone(),
        welcome: Value::Null,
        address: address.into(),
        local: None,
        ifname: info.ifname.clone(),
        source: kind,
        kms,
        codec,
        shows: Vec::new(),
        sizes: None,
        ws: Some(ws),
        size,
        niri_virtual,
        mirror169,
        cast: None,
        sink: None,
        // The device's own feedback paces the picture: no cap but the size's.
        kbps: 0,
        audio: None,
        sound: limits::OPUS,
        red: false,
        audio_only: false,
        virtual_scale: 1.0,
        input: None,
        id: id.clone(),
        group: None,
        left,
        tone: None,
        pick: x11::Pick::parse(source).ok().flatten(),
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(id.clone(), stop_tx.clone());
        s.stats.insert(id.clone(), stats.clone());
        s.sources.insert(id.clone(), source.to_string());
        s.airplay.insert(id.clone(), asks);
    }
    changed(conn).await;
    let (st, conn, name) = (st.clone(), conn.clone(), d.name.clone());
    tokio::spawn(async move {
        let _quiet = quiet_session(&conn).await;
        let res = mirror::run(t, cmd, events_rx, stop_rx, stats.clone()).await;
        let end = match tokio::time::timeout(Duration::from_secs(3), screen_task).await {
            Ok(Ok(end)) => Some(end),
            _ => None,
        };
        let mut failure = match res {
            Ok(why) => {
                eprintln!("[luchd] {name}: mirroring ended ({why})");
                None
            }
            Err(e) => {
                eprintln!("[luchd] {name}: mirroring failed: {e}");
                (!mirror::quiet_end(e.text())).then(|| e.to_string())
            }
        };
        // The device's own end: a failure (it went away, refused the session) is told as one.
        if let Some(end) = end.as_ref().filter(|e| e.failed()) {
            failure.get_or_insert_with(|| end.detail.clone());
        }
        {
            let mut s = st.lock().await;
            let mut last = stats.lock().unwrap().clone();
            if last.is_null() {
                last = json!({});
            }
            if let (Some(end), Some(o)) = (&end, last.as_object_mut()) {
                o.insert(
                    "ended".into(),
                    json!({"reason": end.reason, "detail": end.detail}),
                );
            }
            s.last_stats.insert(id.clone(), last);
            if s.mirrors.get(&id).is_some_and(|c| c.same_channel(&stop_tx)) {
                s.mirrors.remove(&id);
                s.stats.remove(&id);
                s.sources.remove(&id);
                s.airplay.remove(&id);
            }
        }
        changed(&conn).await;
        if let Some(reason) = failure {
            mirror_failed(&conn, &id, &format!("{name}: {reason}")).await;
        }
    });
    Ok(())
}

/// Who leads a group of AirPlay devices only: this computer, no receiver of its own (its sound plays here in step
/// when LocalAudio is on, as in any group).
const THIS_COMPUTER: &str = "this-computer";

/// `MirrorGroup` of AirPlay devices only (sound): the group of mirror.rs `run` with a stand-in leader that takes
/// nothing, so the devices play the group's sound at its moments as they do beside a Luch receiver. The group ends
/// when its last device leaves.
async fn start_airplay_group(
    st: &Shared,
    conn: &Connection,
    air: Vec<tv::Device>,
    mode: sync::Mode,
    sender_id: &str,
    host: &str,
) -> fdo::Result<()> {
    let mut speakers = Vec::new();
    for d in &air {
        speakers.push(airplay_speaker(st, conn, d, sender_id, host).await?);
    }
    let ids: Vec<String> = air.iter().map(|d| d.id.clone()).collect();
    let air_asks: Vec<(String, AirAsks)> = speakers
        .iter()
        .map(|s| (s.who.id.clone(), s.asks.clone()))
        .collect();
    let group = mirror::Group {
        id: uuid::Uuid::new_v4().to_string(),
        timeline: u32::from_be_bytes(uuid::Uuid::new_v4().as_bytes()[..4].try_into().unwrap()),
        mode,
        tolerance_ms: 20.0,
        floor_ms: 150.0,
        primary: mirror::MemberId {
            id: THIS_COMPUTER.into(),
            name: host.to_string(),
            role: "audio".into(),
            offset_ms: 0.0,
        },
        members: Vec::new(),
        speakers,
    };
    let gid = group.id.clone();
    // The stand-in leader: it answers `start` and lets its media go.
    let (ws, mut v, mut a) = mirror::WebMedia::new();
    tokio::spawn(async move { while v.recv().await.is_some() {} });
    tokio::spawn(async move { while a.recv().await.is_some() {} });
    let (cmd, mut cmd_rx) = mpsc::channel::<Cmd>(16);
    let (events, events_rx) = tokio::sync::broadcast::channel::<Value>(16);
    tokio::spawn(async move {
        while let Some(c) = cmd_rx.recv().await {
            if let Cmd::Send(v) = c {
                if v["t"] == "start" {
                    let _ = events.send(json!({"t": "ready"}));
                }
            }
        }
    });
    let (left, mut left_rx) = mpsc::unbounded_channel::<String>();
    let (sound, red) = limits::agree_group(&vec![limits::Ear::AirPlay; ids.len()]);
    let t = mirror::Target {
        name: host.to_string(),
        welcome: Value::Null,
        address: std::net::Ipv4Addr::LOCALHOST.into(),
        local: None,
        ifname: String::new(),
        source: ashpd::desktop::screencast::SourceType::MONITOR,
        kms: false,
        codec: p::session::AVC,
        shows: Vec::new(),
        sizes: None,
        ws: Some(ws),
        size: display::Size::default(),
        niri_virtual: false,
        mirror169: false,
        cast: None,
        sink: None,
        kbps: 0,
        audio: limits::start_audio("on", &Value::Null, mirror::AUDIO_FRAME_MS),
        // The devices take the sound off the group's tee before it is encoded; this computer's own copy is Opus.
        sound,
        red,
        audio_only: true,
        virtual_scale: 1.0,
        input: None,
        id: THIS_COMPUTER.into(),
        group: Some(group),
        left,
        tone: mirror::Tone::from_env(),
        pick: None,
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        for id in &ids {
            if s.mirrors.contains_key(id) {
                return Err(fdo::Error::Failed(format!(
                    "{id} is playing already: stop it first"
                )));
            }
        }
        for id in &ids {
            s.mirrors.insert(id.clone(), stop_tx.clone());
            s.stats.insert(id.clone(), stats.clone());
            s.sources.insert(id.clone(), "audio".into());
            s.groups.insert(id.clone(), gid.clone());
        }
        for (id, asks) in air_asks {
            s.airplay.insert(id, asks);
        }
    }
    changed(conn).await;
    {
        // A device that left is free again; with the last one gone the group ends.
        let (st, conn, session) = (st.clone(), conn.clone(), stop_tx.clone());
        let mut playing = ids.len();
        tokio::spawn(async move {
            while let Some(id) = left_rx.recv().await {
                forget_member(&st, &id, &session).await;
                changed(&conn).await;
                playing = playing.saturating_sub(1);
                if playing == 0 {
                    let _ = session.send(mirror::Ctl::Stop).await;
                }
            }
        });
    }
    let (st, conn) = (st.clone(), conn.clone());
    tokio::spawn(async move {
        let res = mirror::run(t, cmd, events_rx, stop_rx, stats.clone()).await;
        let failure = match res {
            Ok(why) => {
                eprintln!("[luchd] AirPlay group ended ({why})");
                None
            }
            Err(e) => {
                eprintln!("[luchd] AirPlay group failed: {e}");
                Some(e.to_string())
            }
        };
        let members = {
            let mut s = st.lock().await;
            let ours: Vec<String> = s
                .mirrors
                .iter()
                .filter(|(_, c)| c.same_channel(&stop_tx))
                .map(|(m, _)| m.clone())
                .collect();
            let last = stats.lock().unwrap().clone();
            for m in &ours {
                s.last_stats.insert(m.clone(), last.clone());
                s.mirrors.remove(m);
                s.stats.remove(m);
                s.sources.remove(m);
                s.groups.remove(m);
                s.airplay.remove(m);
            }
            ours
        };
        changed(&conn).await;
        if let Some(reason) = failure {
            for m in &members {
                mirror_failed(&conn, m, &reason).await;
            }
        }
    });
    Ok(())
}

/// `Pair` for an AirPlay device: the code it shows (a pairing waiting for it), or its password (AirPlay 2: a
/// pairing made with it and kept; AirPlay 1: the password kept). Returns {"paired": true}; the sound is then started
/// again by the caller.
async fn airplay_pair(
    st: &Shared,
    conn: &Connection,
    d: &tv::Device,
    code: &str,
    sender_id: &str,
    host: &str,
) -> fdo::Result<String> {
    let code = code.trim();
    if code.is_empty() {
        return Err(fdo::Error::InvalidArgs(
            "type the code, or the password".into(),
        ));
    }
    let (id, name) = (d.id.as_str(), d.name.as_str());
    // Locked out after wrong codes: nothing goes to the TV until then, a code typed meanwhile neither.
    {
        let mut s = st.lock().await;
        if let Some(until) = s.airplay_locked.get(id).copied() {
            let now = Instant::now();
            if until > now {
                let e = airplay::session::Fail::Locked(until - now, None);
                eprintln!("[luchd] {name}: AirPlay pairing: the code typed is not sent, {e}");
                return Err(fdo::Error::AccessDenied(format!("{name}: {e}")));
            }
            s.airplay_locked.remove(id);
        }
        if s.airplay_trying.contains(id) {
            eprintln!("[luchd] {name}: AirPlay pairing: a try is going on already: the code typed is not sent");
            return Err(fdo::Error::Failed(format!(
                "{name}: connecting or pairing with it now: wait a moment"
            )));
        }
        // A TV that pairs with the code on its screen, none waiting now (its time was up, the TV took it away): what
        // is typed is no password, and sent as one it would count as a wrong code. Unless it asks for its password
        // now (its settings changed).
        let asks_password = s.pairing.get(id).is_some_and(|v| v["step"] == "password");
        if !s.airplay_codes.contains_key(id) && s.airplay_pin.contains(id) && !asks_password {
            eprintln!("[luchd] {name}: AirPlay pairing: a code typed with none waiting: not sent");
            return Err(fdo::Error::Failed(format!(
                "{name} no longer shows that code: start showing on it again for a new one"
            )));
        }
    }
    // The code the TV shows goes on as its digits alone (as many as the TV makes it); one that cannot be it is
    // refused here and the TV's code stays pending, for the right one. A password goes as typed. The pending code is
    // taken under one lock: a second Pair meanwhile finds none.
    let pending = {
        let mut s = st.lock().await;
        match s.airplay_codes.remove(&d.id) {
            // The TV takes no try yet: typed too early for the wait to fit in this call. The code stays.
            Some(p)
                if airplay::clean_code(code).is_ok()
                    && p.wait_left().is_some_and(|w| w > AIRPLAY_PAIR_WAITS) =>
            {
                let w = p.wait_left().unwrap_or_default();
                s.airplay_codes.insert(d.id.clone(), p);
                eprintln!("[luchd] {name}: AirPlay pairing: a code typed while the TV refuses tries: not sent yet");
                return Err(fdo::Error::Failed(airplay_code_later(name, w)));
            }
            Some(p) => match airplay::clean_code(code) {
                Ok(digits) => {
                    // Taken: the question's time no longer lets it go while the TV checks the code, and no other
                    // try goes to the TV meanwhile.
                    s.airplay_asked.remove(&d.id);
                    s.airplay_trying.insert(d.id.clone());
                    Some((p, digits))
                }
                Err(e) => {
                    s.airplay_codes.insert(d.id.clone(), p);
                    return Err(fdo::Error::InvalidArgs(e));
                }
            },
            None => None,
        }
    };
    let tv::Control::AirPlay(info) = &d.control else {
        return Err(fdo::Error::Failed(format!(
            "{} is no AirPlay device",
            d.name
        )));
    };
    let target = airplay::target(d, info, sender_id, host)
        .ok_or_else(|| fdo::Error::NotSupported(format!("{} cannot play from here", d.name)))?;
    let dir = config_dir().map_err(|e| fdo::Error::Failed(e.to_string()))?;
    let done = match (pending, target.proto) {
        (Some((p, digits)), _) => {
            eprintln!("[luchd] {name}: AirPlay pairing: the code typed goes to the TV");
            match p.finish(&digits).await {
                // The TV refuses tries longer than Pair waits: the code on its screen is asked for again with the
                // wait (its connection kept, no new code shown).
                Err(airplay::session::Fail::Code(again)) => {
                    let w = again.wait_left().unwrap_or_default();
                    let mut state = st
                        .lock()
                        .await
                        .pairing
                        .get(&d.id)
                        .cloned()
                        .filter(|v| v["step"] == "code")
                        .unwrap_or_else(|| json!({"step": "code", "name": name, "way": "airplay"}));
                    state["wait_s"] = json!(w.as_secs_f64().ceil() as u64);
                    // The code waits again before the TV is free for another try: no show slips in between.
                    airplay_ask(st, conn, &d.id, state, Some(*again), AIRPLAY_ASK_FOR + w).await;
                    st.lock().await.airplay_trying.remove(&d.id);
                    return Err(fdo::Error::Failed(airplay_code_later(name, w)));
                }
                r => airplay_paired(st, &dir, d, r).await,
            }
        }
        (None, airplay::session::Proto::AirPlay2) => {
            let r = airplay::session::pair_with_password(&target, code).await;
            airplay_paired(st, &dir, d, r).await
        }
        (None, airplay::session::Proto::Raop) => {
            airplay::save_password(&dir, &d.id, &d.name, code).map_err(|e| e.to_string())
        }
        (None, airplay::session::Proto::FairPlay) => {
            Err("it pairs by itself for each session (the old way): nothing to type".into())
        }
    };
    let state = match &done {
        Ok(()) => json!({"step": "paired", "name": d.name}),
        Err(e) => json!({"step": "failed", "name": d.name, "reason": e}),
    };
    {
        // Answered: the question's time no longer lets this state go.
        let mut s = st.lock().await;
        s.airplay_trying.remove(&d.id);
        s.airplay_asked.remove(&d.id);
        s.pairing.insert(d.id.clone(), state.clone());
    }
    pair_changed(conn, &d.id, &state).await;
    done.map(|_| json!({"paired": true}).to_string())
        .map_err(|e| fdo::Error::AccessDenied(format!("{}: {e}", d.name)))
}

/// A code typed while the TV refuses tries for `w` (HomeKit's backoff): it is kept, to be typed again then.
fn airplay_code_later(name: &str, w: Duration) -> String {
    format!(
        "{name} refuses tries for {}: then type the code on its screen again",
        airplay::session::wait_words(w)
    )
}

/// What an AirPlay pair-setup ended in: the pairing kept, or why not in words (a lockout kept for `airplay_gate`).
async fn airplay_paired(
    st: &Shared,
    dir: &std::path::Path,
    d: &tv::Device,
    r: Result<airplay::hap::Pairing, airplay::session::Fail>,
) -> Result<(), String> {
    match r {
        Ok(pairing) => {
            airplay::save_pairing(dir, &d.id, &d.name, &pairing).map_err(|e| e.to_string())
        }
        Err(airplay::session::Fail::Locked(t, step)) => {
            airplay_lock(st, &d.id, t).await;
            Err(airplay::session::Fail::Locked(t, step).to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// What a Miracast session captures and offers the sink, from `Mirror`'s source: (the capture, whether it is
/// luch-kms, our codecs and sizes).
async fn miracast_offer(
    source: &str,
    row: &str,
) -> fdo::Result<(
    ashpd::desktop::screencast::SourceType,
    bool,
    tv::wfd::proto::Ours,
)> {
    let kms = source == "fast" || source == "fast169";
    x11::Pick::parse(source).map_err(fdo::Error::InvalidArgs)?;
    let kind = match x11::base(source) {
        "" | "monitor" | "fast" | "fast169" => ashpd::desktop::screencast::SourceType::MONITOR,
        "window" => ashpd::desktop::screencast::SourceType::WINDOW,
        "virtual" => ashpd::desktop::screencast::SourceType::VIRTUAL,
        s => {
            return Err(fdo::Error::InvalidArgs(format!(
                "a Miracast sink shows a screen or a window (fast|monitor|window|virtual), not {s}"
            )))
        }
    };
    if kms {
        // Not installed (LUCH-2E): said before anything is started, not as a failed helper.
        if let Some(why) = mirror::kms_missing() {
            return Err(fdo::Error::NotSupported(why));
        }
        if let Some(why) = mirror::kms_permission_missing() {
            return Err(fdo::Error::AccessDenied(why));
        }
    }
    // The tests have no GPU: their capture (tests::fake_capture) makes H.264.
    #[cfg(test)]
    let encoders = [p::session::AVC];
    #[cfg(not(test))]
    let encoders = tokio::task::spawn_blocking(move || mirror::encoders(kms))
        .await
        .unwrap_or_default();
    let codecs: Vec<tv::wfd::proto::Codec> = encoders
        .iter()
        .filter_map(|c| match *c {
            p::session::AVC => Some(tv::wfd::proto::Codec::H264),
            p::session::HEVC => Some(tv::wfd::proto::Codec::H265),
            _ => None,
        })
        .collect();
    if codecs.is_empty() {
        return Err(fdo::Error::NotSupported(
            "this computer's GPU encodes no H.264, which every Miracast sink needs".into(),
        ));
    }
    // Full HD, or 4K by the TV's mirror mode (modes.rs): only with H.265, which only R2 sinks take.
    let shown = display::biggest_monitor()
        .await
        .map(|m| (m.0.width, m.0.height));
    let max = modes::mode(row).wfd_max(codecs.contains(&tv::wfd::proto::Codec::H265), shown);
    let ours = tv::wfd::proto::Ours {
        codecs,
        max,
        fps: mirror::FPS,
        baseline_only: false,
    };
    Ok((kind, kms, ours))
}

/// Mirrors to a Miracast sink on the LAN (MS-MICE, tv/wfd/mice.rs): the sink is invited and the stream agreed on
/// before this returns (the TV may ask the person to allow it first, or for a PIN), then the session runs. `row` is
/// the TV's row id: what StopMirror and Stats name it by.
async fn start_miracast(
    st: &Shared,
    conn: &Connection,
    row: &str,
    d: tv::Device,
    source: &str,
    host: &str,
) -> fdo::Result<()> {
    let (kind, kms, ours) = miracast_offer(source, row).await?;
    let _starting = starting(st.lock().await.mirrors.contains_key(row), row)?;
    luch_proto::crash::private(&d.name);
    // A PIN proved a moment ago (Pair) is used once, while the sink still waits for it.
    let ready = {
        let mut s = st.lock().await;
        s.mice_ready
            .remove(&d.id)
            .filter(|(at, _)| at.elapsed() < MICE_READY_FOR)
            .map(|(_, m)| m)
    };
    let reach = match ready {
        Some(m) => m,
        None if st.lock().await.mice_pin.contains(&d.id) => {
            return Err(ask_pin(st, conn, d, host).await)
        }
        None => tv::wfd::mice::Mice::new(std::net::SocketAddr::new(d.address, d.port), host)
            .map_err(|e| fdo::Error::Failed(format!("{}: {e}", d.name)))?,
    };
    let opened = match tv::wfd::open(Box::new(reach), &ours, &d.name).await {
        Ok(o) => o,
        // A sink set to ask for a PIN closes a plain invitation: the secure way, with the PIN it shows now.
        Err(e) if e.contains(tv::wfd::mice::REFUSED) => {
            eprintln!("[luchd] {e}: asking for its PIN");
            st.lock().await.mice_pin.insert(d.id.clone());
            return Err(ask_pin(st, conn, d, host).await);
        }
        Err(e) => return Err(fdo::Error::Failed(e)),
    };
    let (stop_tx, stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(row.to_string(), stop_tx);
        s.stats.insert(row.to_string(), stats.clone());
        s.sources.insert(row.to_string(), source.to_string());
    }
    changed(conn).await;
    let show = MiracastShow {
        row: row.to_string(),
        address: v4(d.address),
        source: source.to_string(),
        kind,
        kms,
    };
    tokio::spawn(show.run(st.clone(), conn.clone(), opened, stop_rx, stats));
    Ok(())
}

/// Mirrors to a Miracast sink over Wi-Fi Direct (p2p/session.rs). This returns at once: making the group may take a
/// minute while the TV asks its person, and its steps are told meanwhile (MirrorProgress, `Stats`' `say`). The row
/// counts as mirroring from now on, so StopMirror ends the attempt too, and leaves no group behind. A failure comes
/// as MirrorFailed. `after_mice`: why the same TV's MS-MICE way failed just before (said as the first step, and
/// named in a failure beside Wi-Fi Direct's own reason).
async fn start_miracast_p2p(
    st: &Shared,
    conn: &Connection,
    row: &str,
    id: &str,
    source: &str,
    host: &str,
    after_mice: Option<String>,
) -> fdo::Result<()> {
    let (kind, kms, ours) = miracast_offer(source, row).await?;
    let _starting = starting(st.lock().await.mirrors.contains_key(row), row)?;
    if let Some(tv) = p2p::session::held() {
        return Err(fdo::Error::Failed(format!(
            "this computer is showing over Wi-Fi Direct to {tv} already: its Wi-Fi has room for one TV that way"
        )));
    }
    let (sys, names) = p2p::services().await.map_err(fdo::Error::Failed)?;
    let radio = std::sync::Arc::new(
        p2p::P2p::open(&sys, &names)
            .await
            .map_err(|c| fdo::Error::NotSupported(c.why_not()))?,
    );
    let (stop_tx, mut stop_rx) = mpsc::channel(4);
    let stats = mirror::Stats::default();
    {
        let mut s = st.lock().await;
        s.mirrors.insert(row.to_string(), stop_tx);
        s.stats.insert(row.to_string(), stats.clone());
        s.sources.insert(row.to_string(), source.to_string());
    }
    changed(conn).await;
    // The steps go out in order, through one task.
    let (say_tx, mut say_rx) = mpsc::unbounded_channel::<Value>();
    {
        let (conn, row, stats) = (conn.clone(), row.to_string(), stats.clone());
        tokio::spawn(async move {
            while let Some(v) = say_rx.recv().await {
                if v["step"] != "on" && v["step"] != "failed" {
                    *stats.lock().unwrap() = json!({"state": "connecting", "way": "wifi-direct",
                                                    "step": v["step"], "say": v["say"]});
                }
                // The picture is on the TV: a move to it has taken.
                if v["step"] == "on" {
                    moving::session(&row, json!({"state": "playing"}));
                }
                mirror_progress(&conn, &row, &v).await;
            }
        });
    }
    let done = say_tx.clone();
    let say = move |s: p2p::session::Say| {
        let _ = say_tx.send(json!({"step": s.step(), "say": s.words()}));
    };
    if after_mice.is_some() {
        say(p2p::session::Say::Switching);
    }
    let want = p2p::Want {
        name: host.to_string(),
        rtsp_port: tv::wfd::RTSP_PORT,
        within: p2p::session::ALLOW_WITHIN,
        attempt: 0,
        any_channel: false,
    };
    let (st, conn, row, id, source) = (
        st.clone(),
        conn.clone(),
        row.to_string(),
        id.to_string(),
        source.to_string(),
    );
    tokio::spawn(async move {
        // StopMirror reaches the session playing now through `current`; until one plays (and between two, while
        // the TV is connected again), it ends the attempt.
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_now = Arc::new(tokio::sync::Notify::new());
        let current: Arc<std::sync::Mutex<Option<mpsc::Sender<mirror::Ctl>>>> = Arc::default();
        {
            let (stopped, stop_now, current) = (stopped.clone(), stop_now.clone(), current.clone());
            tokio::spawn(async move {
                loop {
                    let c = stop_rx.recv().await;
                    let to = current.lock().unwrap().clone();
                    match c {
                        Some(mirror::Ctl::Stop) | None => {
                            stopped.store(true, std::sync::atomic::Ordering::SeqCst);
                            stop_now.notify_waiters();
                            if let Some(to) = to {
                                let _ = to.send(mirror::Ctl::Stop).await;
                            }
                            break;
                        }
                        Some(other) => {
                            if let Some(to) = to {
                                let _ = to.send(other).await;
                            }
                        }
                    }
                }
            });
        }
        let is_stopped = || stopped.load(std::sync::atomic::Ordering::SeqCst);
        let until_stopped = || async {
            let n = stop_now.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if !is_stopped() {
                n.await;
            }
        };
        // Connections again after the way to the TV gave out: a few, counted afresh after a session that played a
        // while.
        let mut again = 0;
        let mut name = id.clone();
        loop {
            let opening = async {
                let sink = p2p::session::sink_for(&radio, &id, &say).await?;
                luch_proto::crash::private(&sink.name);
                p2p::session::open(radio.clone(), &sink, &want, &ours, &say)
                    .await
                    .map(|o| (o, sink))
            };
            let opened = tokio::select! {
                o = opening => o,
                _ = until_stopped() => Err(tv::wfd::STOPPED.to_string()),
            };
            let e = match opened {
                Ok((o, sink)) => {
                    name = sink.name.clone();
                    let _ = done
                        .send(json!({"step": "on", "say": format!("Showing on {}", sink.name)}));
                    let show = MiracastShow {
                        row: row.clone(),
                        address: v4(o.reach.sink()),
                        source: source.clone(),
                        kind,
                        kms,
                    };
                    let (to, rx) = mpsc::channel(4);
                    *current.lock().unwrap() = Some(to);
                    if is_stopped() {
                        // Stopped while the session opened: it ends at once.
                        let to = current.lock().unwrap().clone();
                        if let Some(to) = to {
                            let _ = to.send(mirror::Ctl::Stop).await;
                        }
                    }
                    let began = Instant::now();
                    let end = show.play(&conn, o, rx, stats.clone()).await;
                    *current.lock().unwrap() = None;
                    match end {
                        MiracastEnd::Lost(why) if !is_stopped() => {
                            if began.elapsed() >= PLAYED_A_WHILE {
                                again = 0;
                            }
                            if again < AGAIN {
                                again += 1;
                                eprintln!(
                                    "[luchd] {name}: {why}: connecting again ({again} of {AGAIN})"
                                );
                                say(p2p::session::Say::Restoring);
                                continue;
                            }
                            miracast_finish(
                                &st,
                                &conn,
                                &row,
                                &name,
                                &stats,
                                MiracastEnd::Lost(why),
                            )
                            .await;
                        }
                        end => miracast_finish(&st, &conn, &row, &name, &stats, end).await,
                    }
                    break;
                }
                Err(e) => e,
            };
            // A connection again that fails like a first one could go once more.
            if again > 0 && again < AGAIN && e != tv::wfd::STOPPED && !is_stopped() {
                again += 1;
                eprintln!("[luchd] {name}: {e}: connecting again ({again} of {AGAIN})");
                say(p2p::session::Say::Restoring);
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let e = match &after_mice {
                Some(m) if e != tv::wfd::STOPPED && again == 0 => p2p::session::both_failed(m, &e),
                _ => e,
            };
            // Given up halfway (StopMirror): NetworkManager may hold a connection of ours. (Every other failure
            // took its group back already; and a group another session holds is never touched.)
            if e == tv::wfd::STOPPED && p2p::session::held().is_none() {
                for g in radio.cleanup(false).await {
                    eprintln!("[luchd] p2p: ended {g}");
                }
            }
            {
                let mut s = st.lock().await;
                s.mirrors.remove(&row);
                s.stats.remove(&row);
                s.sources.remove(&row);
            }
            changed(&conn).await;
            if e == tv::wfd::STOPPED {
                // Given up (StopMirror) before the picture came: a move to it hears so at once.
                moving::session(&row, json!({"state": "stopped"}));
            } else {
                eprintln!("[luchd] miracast over Wi-Fi Direct: {e}");
                let _ = done.send(json!({"step": "failed", "reason": e}));
                mirror_failed(&conn, &row, &e).await;
            }
            break;
        }
    });
    Ok(())
}

/// How many times a Miracast session over Wi-Fi Direct whose way to the TV gave out is connected again by itself.
const AGAIN: u32 = 3;
/// A session that played this long has its count of connections again started afresh.
const PLAYED_A_WHILE: Duration = Duration::from_secs(60);

/// An IPv4 address for mirror.rs' target (unspecified for IPv6, which no Miracast sink uses).
fn v4(a: std::net::IpAddr) -> std::net::Ipv4Addr {
    match a {
        std::net::IpAddr::V4(a) => a,
        std::net::IpAddr::V6(_) => std::net::Ipv4Addr::UNSPECIFIED,
    }
}

/// A step of a Miracast session over Wi-Fi Direct, to the front-ends.
async fn mirror_progress(conn: &Connection, id: &str, v: &Value) {
    if let Ok(e) = SignalEmitter::new(conn, p::DBUS_PATH) {
        let _ = Luch::mirror_progress(&e, id, &v.to_string()).await;
    }
}

/// A Miracast session agreed on up to PLAY, run as a mirroring session.
struct MiracastShow {
    /// The TV's row id.
    row: String,
    address: std::net::Ipv4Addr,
    source: String,
    kind: ashpd::desktop::screencast::SourceType,
    kms: bool,
}

impl MiracastShow {
    /// The capture and encoder of a session to a Luch receiver, its media muxed for the sink; until either end stops
    /// it. A session that ended for another reason than a person's (the group lost, the connection broken) is told
    /// as MirrorFailed.
    async fn run(
        self,
        st: Shared,
        conn: Connection,
        opened: tv::wfd::Opened,
        stop_rx: mpsc::Receiver<mirror::Ctl>,
        stats: mirror::Stats,
    ) {
        let (row, name) = (self.row.clone(), opened.name.clone());
        let end = self.play(&conn, opened, stop_rx, stats.clone()).await;
        miracast_finish(&st, &conn, &row, &name, &stats, end).await;
    }

    /// The session played until either end stopped it; how it ended. Nothing is taken down here (`miracast_finish`).
    async fn play(
        self,
        conn: &Connection,
        opened: tv::wfd::Opened,
        stop_rx: mpsc::Receiver<mirror::Ctl>,
        stats: mirror::Stats,
    ) -> MiracastEnd {
        let MiracastShow {
            row,
            address,
            source,
            kind,
            kms,
        } = self;
        let name = opened.name.clone();
        let mode = opened.neg.video.mode;
        let audio = opened.neg.audio.then(|| {
            json!({"codec": limits::PCM, "rate": 48000, "channels": 2, "frame_ms": mirror::AUDIO_FRAME_MS})
        });
        let (left_tx, _) = mpsc::unbounded_channel::<String>();
        let target = mirror::Target {
            name: name.clone(),
            welcome: Value::Null,
            address: address.into(),
            local: None,
            ifname: String::new(),
            source: kind,
            size: display::Size {
                width: mode.width,
                height: mode.height,
            },
            kms,
            codec: opened.codec(),
            shows: Vec::new(),
            sizes: None,
            niri_virtual: source == "virtual" && mirror::niri_virtual_available(),
            mirror169: source == "fast169",
            ws: None,
            cast: None,
            sink: Some(opened.sink()),
            // The sink's mode sets the picture's bitrate (kbps_for its size).
            kbps: 0,
            audio,
            sound: limits::PCM,
            // The sink takes MPEG-TS over RTP: no copies of earlier frames.
            red: false,
            audio_only: false,
            virtual_scale: 1.0,
            input: None,
            id: row.clone(),
            group: None,
            left: left_tx,
            tone: mirror::Tone::from_env(),
            pick: x11::Pick::parse(&source).ok().flatten(),
        };
        // The session's control channel is the RTSP session: `start` is answered with `ready`, the sink's keyframe
        // requests and its end come back as a receiver's would.
        let (cmd_tx, cmd_rx) = mpsc::channel(16);
        let (ev_tx, events_rx) = broadcast::channel(64);
        let session = tokio::spawn(tv::wfd::serve(opened, cmd_rx, ev_tx));
        #[cfg(not(test))]
        let res = {
            let _quiet = quiet_session(conn).await;
            mirror::run(target, cmd_tx, events_rx, stop_rx, stats.clone()).await
        };
        // No screen to capture in the tests: pictures made up, driven the way mirror.rs drives a session.
        #[cfg(test)]
        let res = {
            let _ = (conn, &stats);
            tests::fake_capture(target, cmd_tx, events_rx, stop_rx).await
        };
        // The capture is over; the RTSP session ends with it (TEARDOWN, then the link), and says why it ended.
        let why = session.await.unwrap_or_default();
        match res {
            Ok(_) if tv::wfd::ordinary_end(&why) => MiracastEnd::Ended(why),
            Ok(_) => MiracastEnd::Lost(why),
            Err(e) => {
                if !e.is_outcome() {
                    luch_proto::crash::error("session", &format!("miracast failed: {e}"));
                }
                MiracastEnd::Failed(e.text().to_string())
            }
        }
    }
}

/// How a Miracast session ended.
#[derive(Debug)]
enum MiracastEnd {
    /// Stopped here or on the TV.
    Ended(String),
    /// The way to the TV gave out (the group lost, the RTSP connection broken or silent): worth connecting again.
    Lost(String),
    /// The capture or the encoder failed.
    Failed(String),
}

/// A Miracast session over: its row taken down, and a failure told as MirrorFailed.
async fn miracast_finish(
    st: &Shared,
    conn: &Connection,
    row: &str,
    name: &str,
    stats: &mirror::Stats,
    end: MiracastEnd,
) {
    {
        let mut s = st.lock().await;
        s.last_stats
            .insert(row.to_string(), stats.lock().unwrap().clone());
        s.mirrors.remove(row);
        s.stats.remove(row);
        s.sources.remove(row);
    }
    changed(conn).await;
    match end {
        MiracastEnd::Ended(why) => eprintln!("[luchd] {name}: mirroring ended ({why})"),
        MiracastEnd::Lost(why) => {
            eprintln!("[luchd] {name}: mirroring ended: {why}");
            mirror_failed(conn, row, &why).await;
        }
        MiracastEnd::Failed(e) => {
            eprintln!("[luchd] {name}: mirroring failed: {e}");
            mirror_failed(conn, row, &e).await;
        }
    }
}

/// The secure connection, then the PIN typed here (within `wait`) proved to the sink and the sink's proof checked.
/// Pair's caller, to answer, either way it ends.
async fn prove_pin(
    m: &mut tv::wfd::mice::Mice,
    codes: &mut mpsc::Receiver<CodeTyped>,
    wait: Duration,
    name: &str,
) -> Result<PairReply, (String, Option<PairReply>)> {
    m.secure()
        .await
        .map_err(|e| (format!("{name}: no secure connection ({e})"), None))?;
    let (code, reply) = tokio::select! {
        c = codes.recv() => c.ok_or(("luchd is stopping".to_string(), None))?,
        _ = tokio::time::sleep(wait) => {
            return Err((format!("no PIN was entered for {name} in time"), None));
        }
    };
    let pin = String::from_utf8(code).unwrap_or_default();
    match m.pin(&pin).await {
        Ok(()) => Ok(reply),
        Err(e) => Err((format!("{name}: {e}"), Some(reply))),
    }
}

/// How long a sink's proved PIN waits for its Mirror: within MS-MICE's two minutes from the connection.
const MICE_READY_FOR: Duration = Duration::from_secs(100);

/// A Miracast sink that asks for a PIN: the secure connection starts (the sink shows its PIN), the PIN is asked for
/// as a Luch receiver's code is (Pairing, PairChanged, Pair), and the error that says so is returned for Mirror or
/// Connect to give. Once the PIN is proved, the next Mirror uses that connection.
async fn ask_pin(st: &Shared, conn: &Connection, d: tv::Device, host: &str) -> fdo::Error {
    let state = json!({"step": "code", "digits": tv::wfd::mice::PIN_DIGITS, "name": d.name});
    let (tx, rx) = mpsc::channel(1);
    {
        let mut s = st.lock().await;
        if s.codes.contains_key(&d.id) {
            return pairing_needed(&d.id, &d.name, &s.pairing[&d.id]);
        }
        s.codes.insert(d.id.clone(), tx);
        s.pairing.insert(d.id.clone(), state.clone());
    }
    let m = match tv::wfd::mice::Mice::new(std::net::SocketAddr::new(d.address, d.port), host) {
        Ok(m) => m,
        Err(e) => {
            st.lock().await.codes.remove(&d.id);
            return fdo::Error::Failed(format!("{}: {e}", d.name));
        }
    };
    pair_changed(conn, &d.id, &state).await;
    let err = pairing_needed(&d.id, &d.name, &state);
    tokio::spawn(mice_pin(st.clone(), conn.clone(), d.id, d.name, m, rx));
    err
}

/// The secure way to a Miracast sink: DTLS, then the PIN typed here (Pair) proved both ways. The connection waits
/// in `mice_ready` for the Mirror that follows.
async fn mice_pin(
    st: Shared,
    conn: Connection,
    id: String,
    name: String,
    mut m: tv::wfd::mice::Mice,
    mut codes: mpsc::Receiver<CodeTyped>,
) {
    // MS-MICE gives the person two minutes from the connection to type the PIN.
    let result = prove_pin(&mut m, &mut codes, Duration::from_secs(115), &name).await;
    let state = {
        let mut s = st.lock().await;
        s.codes.remove(&id);
        let state = match &result {
            Ok(_) => {
                s.mice_ready.insert(id.clone(), (Instant::now(), m));
                json!({"step": "paired", "name": name})
            }
            Err((why, _)) => json!({"step": "failed", "name": name, "reason": why}),
        };
        s.pairing.insert(id.clone(), state.clone());
        state
    };
    pair_changed(&conn, &id, &state).await;
    match result {
        Ok(reply) => {
            eprintln!("[luchd] {name}: PIN accepted");
            let _ = reply.send(Ok(json!({"t": "pin", "accepted": true}).to_string()));
        }
        Err((why, reply)) => {
            eprintln!("[luchd] {why}");
            if let Some(r) = reply {
                let _ = r.send(Err(why));
            }
        }
    }
}

/// The members of a group, each connected, able to sync (its welcome says so) and not busy; with their saved
/// corrections. In a group of sound only (`audio_only`) every one is a speaker, the first one too.
async fn build_group(
    st: &Shared,
    id: &str,
    name: &str,
    welcome: &Value,
    g: GroupRequest,
    audio_only: bool,
) -> fdo::Result<mirror::Group> {
    let role_ok = |r: &str| matches!(r, "video" | "audio" | "both");
    if !role_ok(&g.role) || (g.role == "audio" && !audio_only) {
        return Err(fdo::Error::InvalidArgs(
            "the first receiver shows the picture: role video or both".into(),
        ));
    }
    if !sync::capable(welcome) {
        return Err(fdo::Error::NotSupported(format!(
            "{name} cannot play in step yet: update it"
        )));
    }
    let mut members = Vec::new();
    for (mid, role) in g.members {
        if !role_ok(&role) || mid == id {
            return Err(fdo::Error::InvalidArgs(format!(
                "bad member {mid} ({role})"
            )));
        }
        let s = st.lock().await;
        let m = group_member(&s, &mid, role)?;
        if s.mirrors.contains_key(&mid) || STARTING.lock().unwrap().contains(&mid) {
            return Err(fdo::Error::Failed(format!(
                "{} is playing already: stop it first",
                m.who.name
            )));
        }
        members.push(m);
    }
    Ok(mirror::Group {
        id: uuid::Uuid::new_v4().to_string(),
        timeline: u32::from_be_bytes(uuid::Uuid::new_v4().as_bytes()[..4].try_into().unwrap()),
        mode: g.mode,
        tolerance_ms: 20.0,
        floor_ms: 150.0,
        primary: mirror::MemberId {
            id: id.to_string(),
            name: name.to_string(),
            role: g.role,
            offset_ms: offset(id),
        },
        members,
        speakers: g.speakers,
    })
}

/// Where a receiver's media goes from and to: the control connection's own two addresses (PROTOCOL.md 2, 4: the
/// same family, the receiver takes media from that address alone), else the address it was found at.
fn media_ends(c: &Conn, r: &Receiver) -> fdo::Result<(Option<std::net::IpAddr>, std::net::IpAddr)> {
    if let Some((me, tv)) = c.addrs {
        return Ok((Some(p::addr::canonical(me)), p::addr::canonical(tv)));
    }
    p::addr::Host::parse(&r.address)
        .map(|h| (None, h.ip))
        .ok_or_else(|| fdo::Error::Failed(format!("not an address: {}", r.address)))
}

/// A receiver's correction as it plays now: for the output route it last reported.
fn offset(id: &str) -> f64 {
    saved_offset(&sync::offset_key(id, &last_route(id))).unwrap_or(0.0)
}

/// A connected receiver as a member of a group: able to play in step (its welcome says so), with its saved
/// correction and its own control channel.
fn group_member(s: &State, mid: &str, role: String) -> fdo::Result<mirror::Member> {
    let (c, r, w) = (s.conns.get(mid), s.found.get(mid), s.welcomes.get(mid));
    let (Some(c), Some(r)) = (c, r) else {
        return Err(fdo::Error::Failed(format!(
            "{} is not connected",
            receiver_name(s, mid)
        )));
    };
    let w = w.unwrap_or(&Value::Null);
    if !sync::capable(w) {
        return Err(fdo::Error::NotSupported(format!(
            "{} cannot play in step yet: update it",
            r.name
        )));
    }
    Ok(mirror::Member {
        who: mirror::MemberId {
            id: mid.to_string(),
            name: r.name.clone(),
            role,
            offset_ms: offset(mid),
        },
        address: media_ends(c, r)?.1,
        local: media_ends(c, r)?.0,
        ifname: r.ifname.clone(),
        audio: limits::start_audio("on", w, mirror::AUDIO_FRAME_MS),
        plays: sound_formats(&r.name, mid, w),
        red: limits::reads_red(w),
        cmd: c.cmd.clone(),
        events: c.events.subscribe(),
        shows: p::session::CODECS
            .into_iter()
            .filter(|c| p::session::shows(w, c))
            .collect(),
    })
}

/// The sound formats a receiver plays, the one its person chose first; a choice it cannot play is said in the log.
fn sound_formats(name: &str, id: &str, welcome: &Value) -> Vec<&'static str> {
    let (plays, choice) = (limits::plays(welcome), format_choice(id));
    if let Some(f) = limits::unplayed(&plays, &choice) {
        eprintln!(
            "[luchd] {name}: {f} chosen, but it plays only [{}]: its best of those instead",
            plays.join(", ")
        );
    }
    limits::prefer(plays, &choice)
}

/// A receiver's correction for one output route (sync::offset_key), saved across restarts.
pub(crate) fn saved_offset(key: &str) -> Option<f64> {
    saved_choices("sync-offsets")
        .get(key)
        .and_then(|v| v.parse().ok())
}

fn save_offset(key: &str, ms: f64) {
    save_choice("sync-offsets", key, &format!("{ms}"));
}

/// Keeps the output route a receiver reported, for the correction of its next group.
pub(crate) fn remember_route(id: &str, route: &str) {
    if last_route(id) != route {
        save_choice("sync-routes", id, route);
    }
}

/// The output route a receiver last reported ("unknown" before it ever did).
fn last_route(id: &str) -> String {
    saved_choices("sync-routes")
        .get(id)
        .cloned()
        .unwrap_or_else(|| "unknown".into())
}

// ---------- web receiver ----------

/// A socket address with an IPv4-mapped IPv6 address as the IPv4 one; an IPv6 one as it is.
fn canonical_at(a: SocketAddr) -> SocketAddr {
    match p::addr::canonical(a.ip()) {
        std::net::IpAddr::V4(v4) => SocketAddr::new(v4.into(), a.port()),
        _ => a,
    }
}

/// Where an old plain-HTTP link to the web receiver is sent on (`https://<this>/…`): this computer's address on the
/// connection, an IPv6 one in brackets; a link-local one means nothing without the browser's zone, so the Host the
/// browser asked for is kept as it wrote it.
fn redirect_host(local: SocketAddr, head: &str) -> String {
    if p::addr::is_link_local(local.ip()) && local.is_ipv6() {
        if let Some(h) = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case("host")
                .then(|| v.trim().to_string())
        }) {
            if !h.is_empty() && !h.contains(['/', ' ', '\\', '@']) {
                return h;
            }
        }
    }
    format!("{}:{}", p::addr::url_host(local.ip()), local.port())
}

/// The whole receiver in one file, served at `/`.
const PAGE: &str = include_str!("web.html");

/// Source IPv4 of the default route; a UDP connect() only picks it, no packet leaves.
fn lan_ip() -> Option<std::net::IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("8.8.8.8:53").ok()?;
    let ip = s.local_addr().ok()?.ip();
    (!ip.is_loopback()).then_some(ip)
}

async fn serve_web(st: Shared, dbus: Connection, sender_id: String, host: String) {
    let Ok(config) = config_dir() else {
        return eprintln!("[luchd] web receiver off: no config directory");
    };
    let mut identity = match config_dir()
        .map_err(Box::<dyn Error>::from)
        .and_then(|dir| web_tls::Identity::load(&dir, lan_ip()))
    {
        Ok(identity) => identity,
        Err(e) => return eprintln!("[luchd] web receiver off: TLS identity: {e}"),
    };
    let l = match listen_both(p::WEB_PORT) {
        Ok(l) => l,
        Err(e) => return eprintln!("[luchd] web receiver off: cannot bind {}: {e}", p::WEB_PORT),
    };
    eprintln!(
        "[luchd] web receiver at https://<this host>:{}/ (local self-signed certificate)",
        p::WEB_PORT
    );
    loop {
        let Ok((mut stream, peer)) = l.accept().await else {
            continue;
        };
        let Ok(local) = stream.local_addr() else {
            continue;
        };
        // The dual-stack listener says an IPv4 browser and this computer's IPv4 address as mapped ones.
        let (peer, local) = (canonical_at(peer), canonical_at(local));
        let acceptor = match identity.for_ip(local.ip()) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("[luchd] web TLS: {e}");
                continue;
            }
        };
        let (st, dbus, sid, host, dir) = (
            st.clone(),
            dbus.clone(),
            sender_id.clone(),
            host.clone(),
            config.clone(),
        );
        tokio::spawn(async move {
            let result: io::Result<()> = async {
                let mut first = [0u8; 1];
                timeout(HANDSHAKE_TIMEOUT, stream.peek(&mut first)).await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP/TLS timeout"))??;
                if first[0] != 22 { // TLS handshake record; old HTTP links redirect on the same port.
                    let head = timeout(HANDSHAKE_TIMEOUT, read_http_head(&mut stream)).await
                        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP header timeout"))??;
                    let text = String::from_utf8_lossy(&head);
                    let path = text.split_whitespace().nth(1).filter(|p| p.starts_with('/')).unwrap_or("/");
                    let response = format!("HTTP/1.1 302 Found\r\nLocation: https://{}{path}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n", redirect_host(local, &text));
                    stream.write_all(response.as_bytes()).await?;
                    return stream.shutdown().await;
                }
                let stream = timeout(HANDSHAKE_TIMEOUT, acceptor.accept(stream)).await
                    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "TLS handshake timeout"))??;
                web_session(stream, peer, st, dbus, sid, host, dir).await
            }.await;
            if let Err(e) = result {
                eprintln!("[luchd] web {peer}: {e}");
            }
        });
    }
}

/// One browser connection: any GET serves the page, `/ws` upgrades and becomes a receiver.
async fn web_session<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    mut stream: S,
    peer: SocketAddr,
    st: Shared,
    dbus: Connection,
    sender_id: String,
    host: String,
    dir: std::path::PathBuf,
) -> io::Result<()> {
    let head = timeout(HANDSHAKE_TIMEOUT, read_http_head(&mut stream))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "HTTP header timeout"))??;
    let text = String::from_utf8_lossy(&head).into_owned();
    let first = text.split("\r\n").next().unwrap_or_default().to_string();
    let path = first.split(' ').nth(1).unwrap_or_default().to_string();
    // A browser allowed before carries its cookie; any other is asked about on this computer first.
    let allowed = web_auth::cookie(&text).is_some_and(|t| web_auth::known(&dir, t));
    if first.starts_with("POST /auth ") {
        return set_cookie(stream, &text, &dir).await;
    }
    if text.to_ascii_lowercase().contains("upgrade: websocket")
        && path.split('?').next() == Some("/ws")
    {
        // Replay the consumed header so tungstenite validates the entire upgrade request.
        let stream = Prefixed {
            inner: std::io::Cursor::new(head).chain(stream),
        };
        let ws = accept_async(stream)
            .await
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        return run_web(ws, peer, st, dbus, sender_id, host, allowed, &dir).await;
    }
    // Any GET (not just /) serves the page: TV browsers append or mangle paths.
    let (code, body, ctype) = if first.starts_with("GET ") {
        ("200 OK", PAGE, "text/html; charset=utf-8")
    } else {
        ("404 Not Found", "not found", "text/plain")
    };
    let resp = format!("HTTP/1.1 {code}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n", body.len());
    stream.write_all(resp.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await
}

/// `POST /auth` with the token the page was given over its websocket: answered with that token as an HttpOnly
/// cookie, which the page's scripts cannot read and the browser sends with every later visit.
async fn set_cookie<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    head: &str,
    dir: &std::path::Path,
) -> io::Result<()> {
    let len = head
        .split("\r\n")
        .find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())?
        })
        .unwrap_or(0);
    let mut body = vec![0u8; len.min(256)];
    timeout(HANDSHAKE_TIMEOUT, stream.read_exact(&mut body))
        .await
        .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "auth body timeout"))??;
    let token = String::from_utf8_lossy(&body).trim().to_string();
    let resp = if web_auth::known(dir, &token) {
        format!("HTTP/1.1 204 No Content\r\nSet-Cookie: {}={token}; Max-Age=31536000; Path=/; Secure; HttpOnly; SameSite=Strict\r\nConnection: close\r\n\r\n", web_auth::COOKIE)
    } else {
        "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
    };
    stream.write_all(resp.as_bytes()).await?;
    stream.shutdown().await
}

/// Before a browser that is not allowed yet becomes a receiver: the code on its page and in a question here. Ok
/// with the browser let in (and given its token), Err with what its page says otherwise.
async fn approve_browser<W>(
    sink: &mut W,
    st: &Shared,
    dbus: &Connection,
    dir: &std::path::Path,
    name: &str,
    address: &str,
) -> Result<(), String>
where
    W: futures_util::Sink<Message> + Unpin,
{
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let verdict = st.lock().await.web_limits.check(address, now);
    match verdict {
        web_auth::Verdict::Banned(s) => {
            return Err(format!(
                "refused on the computer; try again in {} min",
                s.div_ceil(60)
            ))
        }
        web_auth::Verdict::Busy => {
            return Err("another browser is waiting to be allowed; try again in a minute".into())
        }
        web_auth::Verdict::Ask => {}
    }
    let code = web_auth::code();
    let request = uuid::Uuid::new_v4().to_string();
    let (tx, rx) = oneshot::channel();
    st.lock().await.web_waiting.insert(
        request.clone(),
        (
            json!({"id": request, "name": name, "address": address, "code": code, "waiting": true}),
            tx,
        ),
    );
    let _ = sink
        .send(Message::Text(
            json!({"t": "confirm", "code": code}).to_string().into(),
        ))
        .await;
    if let Ok(e) = SignalEmitter::new(dbus, p::DBUS_PATH) {
        let _ = Luch::web_approval(&e, &request, name, address, &code).await;
    }
    eprintln!("[luchd] web receiver: asking about {name} ({address}), code {code}");
    let answer = web_auth::ask(dbus, name, address, &code, rx).await;
    {
        let mut s = st.lock().await;
        s.web_waiting.remove(&request);
        s.web_limits.done();
        if answer == Some(false) {
            s.web_limits.strike(address, now);
        }
    }
    match answer {
        Some(true) => {
            let token = web_auth::allow(dir, name, address).map_err(|e| e.to_string())?;
            let _ = sink
                .send(Message::Text(
                    json!({"t": "authorized", "token": token})
                        .to_string()
                        .into(),
                ))
                .await;
            eprintln!("[luchd] web receiver: {name} ({address}) allowed");
            Ok(())
        }
        Some(false) => Err("refused on the computer".into()),
        None => Err("nobody answered on the computer".into()),
    }
}

async fn read_http_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(512);
    loop {
        if head.len() == 8192 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP header too large",
            ));
        }
        head.push(stream.read_u8().await?);
        if head.ends_with(b"\r\n\r\n") {
            return Ok(head);
        }
    }
}

/// Read the already consumed HTTP header before continuing with the underlying TCP/TLS stream.
struct Prefixed<S> {
    inner: tokio::io::Chain<std::io::Cursor<Vec<u8>>, S>,
}

impl<S: AsyncRead + Unpin> AsyncRead for Prefixed<S> {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}
impl<S: AsyncRead + AsyncWrite + Unpin> AsyncWrite for Prefixed<S> {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<io::Result<usize>> {
        std::pin::Pin::new(self.inner.get_mut().1).poll_write(cx, buf)
    }
    fn poll_flush(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(self.inner.get_mut().1).poll_flush(cx)
    }
    fn poll_shutdown(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<io::Result<()>> {
        std::pin::Pin::new(self.inner.get_mut().1).poll_shutdown(cx)
    }
}

/// A web receiver: hello/welcome over the websocket, then it behaves like any other receiver
/// The welcome a browser receiver (the web page) stands for, from its hello: what the rest of luchd reads of any
/// receiver, in protocol/schema/welcome.json's shape. Browsers: H.264 everywhere (WebCodecs HEVC support is not
/// universal); the sound formats the page plays (Opus by WebCodecs, PCM by an AudioWorklet), best first, a page
/// without the list playing Opus; `audio_red` when it reads copies of earlier sound frames (a frame dropped for a
/// full queue is played from them).
fn web_welcome(hello: &Value, sender_id: &str, host: &str) -> Value {
    let mut welcome = json!({"t": "welcome", "v": p::VERSION, "id": sender_id, "name": host, "app": p::APP,
                         "bench": {"prefer": "video/avc"}, "hw": {"display": hello["display"]}});
    if let Some(a) = hello["audio"].as_array() {
        welcome["hw"]["audio"] = json!(a);
    }
    if hello["audio_red"] == true {
        welcome["hw"]["audio_red"] = json!(true);
    }
    welcome
}

/// (start/ready, keyframe, pings); media goes back over the same socket as binary frames.
#[allow(clippy::too_many_arguments)]
async fn run_web<S: AsyncRead + AsyncWrite + Unpin + Send + 'static>(
    ws: WebSocketStream<S>,
    peer: SocketAddr,
    st: Shared,
    dbus: Connection,
    sender_id: String,
    host: String,
    // A browser allowed before (its cookie); else it is asked about here first, and remembered in `dir`.
    allowed: bool,
    dir: &std::path::Path,
) -> io::Result<()> {
    let (mut sink, mut stream) = ws.split();
    let hello = match timeout(HANDSHAKE_TIMEOUT, stream.next()).await {
        Ok(Some(Ok(Message::Text(s)))) => {
            serde_json::from_str::<Value>(s.as_str()).unwrap_or(Value::Null)
        }
        Err(_) => {
            eprintln!(
                "[luchd] web {peer}: no hello in {} s",
                HANDSHAKE_TIMEOUT.as_secs()
            );
            return Ok(());
        }
        _ => return Ok(()), // a non-text first message: just drop it
    };
    if hello["t"] != "hello" {
        eprintln!("[luchd] web {peer}: expected hello, got {hello}");
        return Ok(());
    }
    if !allowed {
        let who = hello["model"].as_str().unwrap_or("a browser").to_string();
        if let Err(why) =
            // Limits count a global IPv6 browser by its /64 (PROTOCOL.md 2).
            approve_browser(
                &mut sink,
                &st,
                &dbus,
                dir,
                &who,
                &p::addr::peer_key(peer.ip()),
            )
            .await
        {
            eprintln!("[luchd] web {peer}: not let in ({why})");
            let _ = sink
                .send(Message::Text(
                    json!({"t": "denied", "reason": why}).to_string().into(),
                ))
                .await;
            let _ = sink.close().await;
            return Ok(());
        }
    }
    let id = format!("web-{}", uuid::Uuid::new_v4());
    let name = hello["name"].as_str().unwrap_or("Web").to_string();
    let mode = hello["mode"].as_str().unwrap_or("fast").to_string();
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (events, _) = broadcast::channel(16);
    let (media_tx, mut video_rx, mut audio_rx) = mirror::WebMedia::new();
    let welcome = web_welcome(&hello, &sender_id, &host);
    {
        let mut s = st.lock().await;
        s.found.insert(
            id.clone(),
            Receiver {
                name: name.clone(),
                model: hello["model"].as_str().unwrap_or_default().to_string(),
                address: peer.ip().to_string(),
                others: Vec::new(),
                ifname: String::new(),
                ifindex: 0,
                port: p::WEB_PORT,
                tls_port: 0,
                service: String::new(),
                id: id.clone(),
            },
        );
        s.welcomes.insert(id.clone(), welcome.clone());
        s.conns.insert(
            id.clone(),
            Conn {
                cmd: cmd_tx.clone(),
                events: events.clone(),
                media: Some(media_tx),
                addrs: None,
            },
        );
    }
    eprintln!("[luchd] web receiver: {name} ({peer})");
    changed(&dbus).await;
    let _ = cmd_tx.send(Cmd::Send(welcome)).await; // completes the hello, like any other receiver

    // Writer: control JSON and media binary share the socket.
    let wname = name.clone();
    tokio::spawn(async move {
        let (mut cmd_rx, mut sink) = (cmd_rx, sink);
        let why = loop {
            tokio::select! {
                biased;
                c = cmd_rx.recv() => match c {
                    Some(Cmd::Send(v)) => { if sink.send(Message::Text(v.to_string().into())).await.is_err() { break "write failed"; } }
                    Some(Cmd::Bye) => { let _ = sink.send(Message::Text(json!({"t": "bye"}).to_string().into())).await; break "disconnect requested"; }
                    None => break "control closed",
                },
                m = audio_rx.recv() => match m {
                    Some(b) => { if sink.send(Message::Binary(b.into())).await.is_err() { break "write failed"; } }
                    None => break "media closed",
                },
                m = video_rx.recv() => match m {
                    Some(b) => { if sink.send(Message::Binary(b.into())).await.is_err() { break "write failed"; } }
                    None => break "media closed",
                },
            }
        };
        let _ = sink.close().await;
        eprintln!("[luchd] web {wname}: writer done ({why})");
    });

    // Reading lives in its own task: next() is not cancel-safe inside select!.
    let (in_tx, mut inbox) = mpsc::channel::<Value>(16);
    let reader = tokio::spawn(async move {
        loop {
            match stream.next().await {
                Some(Ok(Message::Text(s))) => {
                    if let Ok(v) = serde_json::from_str::<Value>(s.as_str()) {
                        if in_tx.send(v).await.is_err() {
                            break;
                        }
                    }
                }
                // Media flows one way; protocol-level pings are answered by tungstenite itself.
                Some(Ok(
                    Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_),
                )) => {}
                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
            }
        }
    });

    // One tap on the TV starts the whole thing; `?mode=none` keeps it manual.
    if mode != "none" {
        if let Err(e) = start_mirror(&st, &dbus, &id, &mode, (0, 0), None).await {
            let _ = cmd_tx
                .send(Cmd::Send(json!({"t": "error", "msg": e.to_string()})))
                .await;
        }
    }

    let mut last_rx = Instant::now();
    let (mut n, mut ping_sent) = (0u64, Instant::now());
    let mut tick = tokio::time::interval(PING_EVERY);
    tick.tick().await;
    let why = loop {
        tokio::select! {
            _ = tick.tick() => {
                if last_rx.elapsed() >= DEAD_AFTER {
                    break "silent for 30 s";
                }
                n += 1;
                ping_sent = Instant::now();
                if cmd_tx.send(Cmd::Send(json!({"t": "ping", "n": n}))).await.is_err() {
                    break "write failed";
                }
            }
            m = inbox.recv() => {
                let Some(v) = m else { break "closed by receiver" };
                last_rx = Instant::now();
                match v["t"].as_str().unwrap_or("") {
                    // Internal event for the mirror task; never sent on the wire.
                    "pong" if v["n"].as_u64() == Some(n) => {
                        let rtt = ping_sent.elapsed().as_secs_f64() * 1000.0;
                        let _ = events.send(json!({"t": "_rtt", "ms": rtt}));
                    }
                    "pong" | "welcome" | "hello" => {}
                    "ping" => {
                        if cmd_tx.send(Cmd::Send(json!({"t": "pong", "n": v["n"]}))).await.is_err() {
                            break "write failed";
                        }
                    }
                    "bye" => break "bye from receiver",
                    "error" => {
                        eprintln!("[luchd] web {name}: error {v}");
                        let _ = events.send(v);
                    }
                    "ready" | "keyframe" | "stop" | "stats" => {
                        let _ = events.send(v);
                    }
                    t => {
                        if cmd_tx.send(Cmd::Send(json!({"t": "error", "code": "unknown", "for": t}))).await.is_err() {
                            break "write failed";
                        }
                    }
                }
            }
        }
    };
    reader.abort();
    let _ = cmd_tx.send(Cmd::Bye).await; // tells the browser why the socket closes
    {
        let mut s = st.lock().await;
        s.conns.remove(&id);
        s.found.remove(&id); // unlike Avahi receivers, nothing re-announces a web one
        s.welcomes.remove(&id);
    }
    changed(&dbus).await;
    eprintln!("[luchd] web {name}: receiver gone ({why})");
    Ok(())
}

// ---------- Avahi ----------

fn ifname(index: i32) -> String {
    let mut buf = [0 as libc::c_char; libc::IF_NAMESIZE];
    // SAFETY: buf is IF_NAMESIZE bytes, as if_indextoname requires.
    let p = unsafe { libc::if_indextoname(index as u32, buf.as_mut_ptr()) };
    if p.is_null() {
        return String::new();
    }
    // SAFETY: on success the buffer holds a NUL-terminated name.
    unsafe { std::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

/// tun/wg/ppp: point-to-point links (IFF_POINTOPOINT = 0x10).
fn is_tunnel(ifname: &str) -> bool {
    let flags =
        std::fs::read_to_string(format!("/sys/class/net/{ifname}/flags")).unwrap_or_default();
    u32::from_str_radix(flags.trim().trim_start_matches("0x"), 16).is_ok_and(|f| f & 0x10 != 0)
}

/// Interface of the main-table default route (the physical LAN, even under a full-tunnel VPN).
fn lan_iface() -> String {
    std::fs::read_to_string("/proc/net/route")
        .unwrap_or_default()
        .lines()
        .skip(1)
        .find_map(|l| {
            let p: Vec<_> = l.split_whitespace().collect();
            (p.get(1) == Some(&"00000000")).then(|| p[0].to_string())
        })
        // An IPv6-only network has no IPv4 default route.
        .or_else(|| {
            find::scan::default_v6_iface(
                &std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default(),
                &find::scan::iface_flags(),
            )
        })
        .unwrap_or_default()
}

fn txt_map(txt: &[Vec<u8>]) -> HashMap<String, String> {
    txt.iter()
        .filter_map(|e| {
            let s = String::from_utf8_lossy(e);
            let (k, v) = s.split_once('=')?;
            Some((k.to_ascii_lowercase(), v.to_string()))
        })
        .collect()
}

async fn publish(
    sys: &Connection,
    id: &str,
    host: &str,
    ask: Option<u16>,
) -> zbus::Result<OwnedObjectPath> {
    let group: OwnedObjectPath = sys
        .call_method(Some(AVAHI), "/", Some(AVAHI_SERVER), "EntryGroupNew", &())
        .await?
        .body()
        .deserialize()?;
    let txt: Vec<Vec<u8>> = [
        format!("v={}", p::VERSION),
        format!("id={id}"),
        format!("name={host}"),
    ]
    .into_iter()
    // A TV may ask for this screen there (PROTOCOL.md 4n).
    .chain(ask.map(|port| format!("ask={port}")))
    .map(String::into_bytes)
    .collect();
    let eg = Some("org.freedesktop.Avahi.EntryGroup");
    // The sender listens on nothing yet; port 9 (discard) is a placeholder, the TXT is what matters.
    // Both families: a TV on an IPv6-only network asks for this screen at an IPv6 address (4n).
    let args = (
        AVAHI_IF_UNSPEC,
        AVAHI_PROTO_UNSPEC,
        0u32,
        host,
        p::SENDER_TYPE,
        "",
        "",
        9u16,
        txt,
    );
    sys.call_method(Some(AVAHI), &group, eg, "AddService", &args)
        .await?;
    sys.call_method(Some(AVAHI), &group, eg, "Commit", &())
        .await?;
    Ok(group)
}

/// Avahi's ResolveService reply: interface, protocol, name, type, domain, host, address protocol, address, port,
/// TXT records, flags.
type Resolved = (
    i32,
    i32,
    String,
    String,
    String,
    String,
    i32,
    String,
    u16,
    Vec<Vec<u8>>,
    u32,
);

/// A receiver announced by mDNS, at the address of it the rule picks (PROTOCOL.md 2, luch_proto::addr::pick): its A
/// record and its AAAA one asked for at once, an IPv4 address taken as soon as it comes (Avahi answers for a family
/// the host has not only when it gives up), and every AAAA record of its host when it has no usable IPv4 address (an
/// IPv6-only network: a global or unique-local one is taken before its link-local one, which keeps this interface as
/// its zone). Ok(Err): announced, but not a receiver to list, and why.
async fn resolve(
    sys: &Connection,
    iface: i32,
    proto: i32,
    name: &str,
    ty: &str,
    domain: &str,
) -> zbus::Result<Result<Receiver, String>> {
    let (v4, v6) = discovery::both_families(
        resolve_as(sys, iface, proto, name, ty, domain, AVAHI_PROTO_INET),
        resolve_as(sys, iface, proto, name, ty, domain, AVAHI_PROTO_INET6),
        |r: &Resolved| discovery::usable_v4(&r.7),
        discovery::OTHER_FAMILY_GRACE,
    )
    .await;
    let first = match (&v4, &v6) {
        (Some(Ok(r)), _) | (_, Some(Ok(r))) => r.clone(),
        (Some(Err(e)), _) | (_, Some(Err(e))) => return Err(e.clone()),
        (None, None) => return Err(zbus::Error::Failure("no answer".into())),
    };
    let (ifindex, _, service, _, _, host, _, _, port, txt, _) = first;
    let t = txt_map(&txt);
    if t.get("v").is_some_and(|v| v != "0") {
        return Ok(Err("an unsupported protocol version".into()));
    }
    let Some(id) = t.get("id").cloned() else {
        return Ok(Err("no id".into()));
    };
    let here = ifname(ifindex);
    let mut found: Vec<String> = [&v4, &v6]
        .into_iter()
        .filter_map(|r| r.as_ref()?.as_ref().ok().map(|r| r.7.clone()))
        .collect();
    // Avahi resolves one address of a family. Unless that is an IPv4 one on a LAN subnet here, which is taken
    // first, all the host's A records (the one resolved may be its Docker bridge's, or the IPv4 lookup not waited
    // for) and, without a usable IPv4 one, its AAAA records, together, as far as the cache has them (PROTOCOL.md 2).
    let own = reach::own();
    if !host.is_empty() && !found.iter().any(|a| reach::on_own_lan(a, &own)) {
        let want_v6 = !found.iter().any(|a| discovery::usable_v4(a));
        let (a, aaaa) = tokio::join!(host_records(sys, ifindex, &host, 1), async {
            if want_v6 {
                host_records(sys, ifindex, &host, 28).await
            } else {
                Vec::new()
            }
        });
        found.extend(a);
        found.extend(aaaa);
    }
    let pairs: Vec<(&str, &str)> = found.iter().map(|a| (a.as_str(), here.as_str())).collect();
    let mut tried = reach::ordered(&pairs, &own).into_iter();
    let Some(address) = tried.next() else {
        return Ok(Err(if luch_proto::addr::not_a_lan(&here) {
            format!(
                "found on {here}, which is not a LAN (a VPN, a container's or a virtual machine's network), \
                 with no address to reach it there"
            )
        } else if found.is_empty() {
            format!("found on {here} with no address resolved")
        } else {
            format!(
                "found on {here} only at addresses of this computer's own container or virtual machine \
                 bridges ({}), which lead nowhere else",
                found.join(", ")
            )
        }));
    };
    Ok(Ok(Receiver {
        name: t.get("name").cloned().unwrap_or_else(|| service.clone()),
        model: t.get("model").cloned().unwrap_or_default(),
        id,
        address,
        others: tried.collect(),
        ifname: here,
        ifindex,
        port,
        tls_port: t.get("tls").and_then(|p| p.parse().ok()).unwrap_or(0),
        service,
    }))
}

/// ResolveService for one address family (`aproto`).
async fn resolve_as(
    sys: &Connection,
    iface: i32,
    proto: i32,
    name: &str,
    ty: &str,
    domain: &str,
    aproto: i32,
) -> zbus::Result<Resolved> {
    let args = (iface, proto, name, ty, domain, aproto, 0u32);
    let reply = sys
        .call_method(
            Some(AVAHI),
            "/",
            Some(AVAHI_SERVER),
            "ResolveService",
            &args,
        )
        .await?;
    reply.body().deserialize()
}

/// Every A (`ty` 1) or AAAA (28) record of `host` on interface `iface` (Avahi's ResolveService gives one address of
/// a family), as far as the cache and one round of questions have them.
async fn host_records(sys: &Connection, iface: i32, host: &str, ty: u16) -> Vec<String> {
    let Ok(rule) = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(AVAHI)
        .and_then(|b| b.interface("org.freedesktop.Avahi.RecordBrowser"))
        .map(|b| b.build())
    else {
        return Vec::new();
    };
    // Listening first: Avahi may say what it has before the browser's path is known.
    let Ok(mut signals) = MessageStream::for_match_rule(rule, sys, None).await else {
        return Vec::new();
    };
    let path: OwnedObjectPath = match sys
        .call_method(
            Some(AVAHI),
            "/",
            Some(AVAHI_SERVER),
            "RecordBrowserNew",
            &(iface, AVAHI_PROTO_UNSPEC, host, 1u16, ty, 0u32),
        )
        .await
        .and_then(|r| r.body().deserialize())
    {
        Ok(p) => p,
        Err(_) => return Vec::new(),
    };
    let mut out = Vec::new();
    let _ = timeout(Duration::from_millis(1500), async {
        while let Some(Ok(msg)) = signals.next().await {
            let header = msg.header();
            if header.path().map(|p| p.as_str()) != Some(path.as_str()) {
                continue;
            }
            match header.member().map(|m| m.as_str()).unwrap_or_default() {
                "ItemNew" => {
                    if let Ok((_, _, _, _, got, rdata, _)) =
                        msg.body()
                            .deserialize::<(i32, i32, String, u16, u16, Vec<u8>, u32)>()
                    {
                        if let Some(a) = discovery::record(got, &rdata).filter(|_| got == ty) {
                            out.push(a);
                        }
                    }
                }
                "AllForNow" | "Failure" => break,
                _ => {}
            }
        }
    })
    .await;
    let _ = sys
        .call_method(
            Some(AVAHI),
            &path,
            Some("org.freedesktop.Avahi.RecordBrowser"),
            "Free",
            &(),
        )
        .await;
    out
}

// ---------- identity ----------

/// ~/.config/luch (created on demand).
pub(crate) fn config_dir() -> io::Result<std::path::PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| std::path::Path::new(&h).join(".config")))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no HOME"))?
        .join("luch");
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// The video codec chosen per receiver, kept in ~/.config/luch/codec (one `id=codec` line each), so that the choice
/// survives restarts and holds whichever front-end starts the show.
fn saved_codecs() -> HashMap<String, String> {
    saved_choices("codec")
}

fn save_codec(id: &str, codec: &str) {
    save_choice("codec", id, codec)
}

/// A per-receiver choice kept in ~/.config/luch/<file>, one `id=value` line each (codec, audio).
fn saved_choices(file: &str) -> HashMap<String, String> {
    let text = config_dir()
        .and_then(|d| std::fs::read_to_string(d.join(file)))
        .unwrap_or_default();
    parse_choices(&text)
}

/// A kept file's `key=value` lines.
fn parse_choices(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim().to_string()))
        .collect()
}

fn save_choice(file: &str, id: &str, value: &str) {
    let mut all = saved_choices(file);
    all.insert(id.to_string(), value.to_string());
    if let Ok(d) = config_dir() {
        let text: String = all.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let _ = std::fs::write(d.join(file), text);
    }
}

/// The sound format choices (limits::AUDIO_FORMATS), per receiver id, and under `DEFAULT_FORMAT` the one for all.
const FORMATS: &str = "audio-format";
const DEFAULT_FORMAT: &str = "*";

fn save_format(id: &str, format: &str) -> fdo::Result<()> {
    let mut all = saved_choices(FORMATS);
    if format == "default" {
        all.remove(id);
    } else {
        all.insert(id.to_string(), format.to_string());
    }
    let text: String = all.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    config_dir()
        .and_then(|d| std::fs::write(d.join(FORMATS), text))
        .map_err(|e| fdo::Error::Failed(format!("cannot save the sound format: {e}")))
}

/// The sound format for a receiver: its own choice, else the one for all, else "auto". `""`: the one for all.
fn format_choice(id: &str) -> String {
    let mut all = saved_choices(FORMATS);
    all.remove(id)
        .filter(|f| limits::AUDIO_FORMATS.contains(&f.as_str()))
        .or_else(|| all.remove(DEFAULT_FORMAT))
        .filter(|f| limits::AUDIO_FORMATS.contains(&f.as_str()))
        .unwrap_or_else(|| "auto".into())
}

/// The sound mode for a receiver: set in this run, else saved, else "auto".
async fn audio_choice(st: &Shared, id: &str) -> String {
    match st.lock().await.audio.get(id).cloned() {
        Some(m) => m,
        None => saved_choices("audio")
            .remove(id)
            .unwrap_or_else(|| "auto".into()),
    }
}

fn sender_id() -> io::Result<String> {
    let dir = config_dir()?;
    let path = dir.join("id");
    if let Ok(s) = std::fs::read_to_string(&path) {
        if !s.trim().is_empty() {
            return Ok(s.trim().to_string());
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    std::fs::write(&path, format!("{id}\n"))?;
    Ok(id)
}

fn short_host() -> String {
    let h = std::fs::read_to_string("/proc/sys/kernel/hostname").unwrap_or_default();
    h.trim()
        .split('.')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("linux")
        .to_string()
}

const USAGE: &str = "\
luchd: shows this computer's screen and plays its sound on Luch receivers and other TVs

usage: luchd              run the daemon (the luchd user service does; luchctl and the GNOME extension drive it)
       luchd --version    the version
       luchd --help       this";

/// What luchd's command line asks for.
#[derive(Debug, PartialEq)]
enum Run {
    Serve,
    /// Printed, and nothing else done.
    Print(String),
    /// A mistake: printed to stderr, and luchd exits with 2.
    Wrong(String),
}

fn command(args: &[String]) -> Run {
    match args {
        [] => Run::Serve,
        [a] if a == "--version" || a == "-V" => {
            Run::Print(format!("luchd {}", env!("CARGO_PKG_VERSION")))
        }
        [a] if a == "--help" || a == "-h" || a == "help" => Run::Print(USAGE.into()),
        [a, ..] => Run::Wrong(format!("luchd takes no {a}\n\n{USAGE}")),
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    // The command line first: `luchd --version` next to a running luchd must not touch the session it serves.
    match command(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Run::Serve => {}
        Run::Print(s) => {
            // Quietly when stdout is closed (`luchd --help | head -1`).
            luch_proto::out(format_args!("{s}\n"));
            return Ok(());
        }
        Run::Wrong(s) => {
            eprintln!("{s}");
            std::process::exit(2);
        }
    }
    // Before any thread: DISPLAY is set for the whole process.
    x11::guess_display();
    // A panic on any thread, and the failures below, reach the developers by themselves (luch_proto::crash).
    luch_proto::crash::install("luchd", env!("CARGO_PKG_VERSION"));
    // With luchd's last log lines and its setup: a report says what led to it, and where.
    luch_proto::crash::set_log(log::last);
    log::describe_setup();
    let runtime = tokio::runtime::Runtime::new()?;
    let r = runtime.block_on(serve());
    // After Quit: a blocking call still going (a TV that does not answer) must not hold the exit.
    runtime.shutdown_timeout(Duration::from_secs(2));
    match &r {
        Err(e)
            if matches!(
                e.downcast_ref::<zbus::Error>(),
                Some(zbus::Error::NameTaken)
            ) =>
        {
            // Nothing to report: another luchd serves this session, and it was left alone.
            eprintln!(
                "[luchd] already running in this session ({} is taken)",
                p::DBUS_NAME
            );
            std::process::exit(1);
        }
        Err(e) => luch_proto::crash::error("startup", &e.to_string()),
        Ok(()) => {}
    }
    r
}

/// The browser extension's way to luchd, for every browser here, on each start: a browser installed after Luch, or
/// an update that allows another copy of the extension (luchctl's native.rs CHROME_IDS), needs nothing done by hand.
/// It is the luchctl next to luchd that the browsers start; without one there (a luchd run from elsewhere), none.
fn register_browser_host() {
    let Some(ctl) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("luchctl")))
        .filter(|p| p.exists())
    else {
        return;
    };
    std::thread::spawn(move || {
        let done = std::process::Command::new(&ctl)
            .args(["browser", "install"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if !matches!(done, Ok(s) if s.success()) {
            eprintln!("[luchd] {} browser install failed", ctl.display());
        }
    });
}

/// What the ask port (asks.rs) needs of luchd: the shows, the question as a notification and through D-Bus, and
/// Mirror.
struct AskHost {
    conn: Connection,
    st: Shared,
    /// Each TV's report notification (PROTOCOL.md 6d): its id, replaced by the TV's next report rather than shown
    /// again beside it, and the task waiting for its button.
    report_notes: Arc<std::sync::Mutex<HashMap<String, ReportNote>>>,
}

struct ReportNote {
    id: Arc<std::sync::atomic::AtomicU32>,
    task: tokio::task::AbortHandle,
}

impl asks::Host for AskHost {
    fn showing(&self, tv: &str) -> futures_util::future::BoxFuture<'_, bool> {
        let tv = tv.to_string();
        Box::pin(async move { self.st.lock().await.mirrors.contains_key(&tv) })
    }

    fn ask(
        &self,
        tv: &str,
        name: &str,
        always: bool,
    ) -> futures_util::future::BoxFuture<'_, luch_proto::screen_ask::Person> {
        let (tv, name) = (tv.to_string(), name.to_string());
        Box::pin(async move {
            use luch_proto::screen_ask::Person;
            static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let gen = GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (tx, rx) = oneshot::channel();
            self.st.lock().await.screen_asks.insert(
                tv.clone(),
                (
                    json!({"id": tv, "name": name, "always": always, "gen": gen}),
                    tx,
                ),
            );
            // Whatever ends the wait (an answer, the TV going, the minute), the question goes with it.
            struct Gone {
                st: Shared,
                tv: String,
                /// This question's, so that a late cleanup never takes the TV's next question away.
                gen: u64,
                note: Arc<std::sync::Mutex<Option<(zbus::Proxy<'static>, u32)>>>,
            }
            impl Drop for Gone {
                fn drop(&mut self) {
                    let (st, tv, gen) = (self.st.clone(), self.tv.clone(), self.gen);
                    let note = self.note.lock().unwrap_or_else(|e| e.into_inner()).take();
                    tokio::spawn(async move {
                        let mut s = st.lock().await;
                        if s.screen_asks.get(&tv).is_some_and(|(v, _)| v["gen"] == gen) {
                            s.screen_asks.remove(&tv);
                        }
                        drop(s);
                        if let Some((p, id)) = note {
                            let _ = timeout(
                                Duration::from_secs(2),
                                p.call::<_, _, ()>("CloseNotification", &(id,)),
                            )
                            .await;
                        }
                    });
                }
            }
            let gone = Gone {
                st: self.st.clone(),
                tv: tv.clone(),
                gen,
                note: Arc::default(),
            };
            if let Ok(iface) = self
                .conn
                .object_server()
                .interface::<_, Luch>(p::DBUS_PATH)
                .await
            {
                let _ = Luch::screen_asked(iface.signal_emitter(), &tv, &name, always).await;
            }
            let from_note = async {
                match ask_note(&self.conn, &name, always, &gone.note).await {
                    Some(p) => p,
                    // No notification server: the answer comes through AnswerScreenAsk only.
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                p = from_note => p,
                p = rx => p.unwrap_or(Person::Dismissed),
            }
        })
    }

    fn report_started(&self, tv: &str, name: &str, report: &str) {
        let (conn, st, tv, name, report) = (
            self.conn.clone(),
            self.st.clone(),
            tv.to_string(),
            name.to_string(),
            report.to_string(),
        );
        // The TV's earlier report: its notification is replaced, its wait ends.
        let mut notes = self.report_notes.lock().unwrap_or_else(|e| e.into_inner());
        let shown = match notes.remove(&tv) {
            Some(old) => {
                old.task.abort();
                old.id
            }
            None => Arc::default(),
        };
        let id = shown.clone();
        let key = tv.clone();
        let task = tokio::spawn(async move {
            let now = unix_now();
            {
                let mut s = st.lock().await;
                s.tv_reports.retain(|r| {
                    now.saturating_sub(r["time"].as_u64().unwrap_or(0)) < TV_REPORT_S
                        && r["id"] != tv.as_str()
                });
                s.tv_reports
                    .push(json!({"id": tv, "name": name, "report": report,
                    "number": luch_proto::report_files::number(&report), "time": now}));
            }
            let Ok(iface) = conn
                .object_server()
                .interface::<_, Luch>(p::DBUS_PATH)
                .await
            else {
                return;
            };
            let _ = Luch::report_started(iface.signal_emitter(), &tv, &name, &report).await;
            if report_note(&conn, &name, &id).await {
                let _ = Luch::open_report(iface.signal_emitter(), &report, &name).await;
            }
        });
        notes.insert(
            key,
            ReportNote {
                id: shown,
                task: task.abort_handle(),
            },
        );
    }

    fn start(&self, tv: &str, name: &str) {
        let (conn, st, tv, name) = (
            self.conn.clone(),
            self.st.clone(),
            tv.to_string(),
            name.to_string(),
        );
        tokio::spawn(async move {
            let Ok(iface) = conn
                .object_server()
                .interface::<_, Luch>(p::DBUS_PATH)
                .await
            else {
                return;
            };
            let started = iface
                .get()
                .await
                .mirror(tv.clone(), "fast".into(), &conn)
                .await;
            if let Err(e) = started {
                eprintln!("[luchd] {name} asked for this screen, but it could not be shown: {e}");
                note(
                    &conn,
                    &name,
                    &format!("This screen could not be shown: {e}"),
                    0,
                )
                .await;
                return;
            }
            showing_note(&conn, &st, &tv, &name).await;
        });
    }
}

/// The name in a `stop` of `stopped_elsewhere` (PROTOCOL.md 4o), for a notification: made up on another device, so
/// one short line (as the show's line has names) and never markup; empty when it has none.
fn who_stopped(v: &Value) -> String {
    markup(&p::show::short(v["who"].as_str().unwrap_or("")))
}

/// Text for a notification, which servers may read as markup: a TV's name is shown as it is, never as a link or a
/// picture.
fn markup(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// The question as a notification: Allow, (Allow always,) Deny; closed by its person, Dismissed. None when there is
/// no notification server.
async fn ask_note(
    conn: &Connection,
    tv: &str,
    always: bool,
    shown: &std::sync::Mutex<Option<(zbus::Proxy<'static>, u32)>>,
) -> Option<luch_proto::screen_ask::Person> {
    use luch_proto::screen_ask::Person;
    let proxy = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await
    .ok()?;
    let mut clicks = proxy.receive_signal("ActionInvoked").await.ok()?;
    let mut closed = proxy.receive_signal("NotificationClosed").await.ok()?;
    let mut hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
    hints.insert("urgency", zbus::zvariant::Value::U8(2)); // stays until answered
    let mut actions = vec!["allow", "Allow"];
    if always {
        actions.extend(["allow_always", "Allow always"]);
    }
    actions.extend(["deny", "Deny"]);
    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Luch",
                0u32,
                "video-display",
                format!("{tv} asks for this screen"),
                format!("Show this computer's screen on {}?", markup(tv)),
                actions,
                hints,
                0i32,
            ),
        )
        .await
        .map_err(|e| eprintln!("[luchd] screen request question: {e}"))
        .ok()?;
    *shown.lock().unwrap_or_else(|e| e.into_inner()) = Some((proxy, id));
    loop {
        tokio::select! {
            Some(m) = clicks.next() => {
                if let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() {
                    if nid == id {
                        return Some(Person::parse(&action).unwrap_or(Person::Dismissed));
                    }
                }
            }
            Some(m) = closed.next() => {
                // 2: closed by its person. An expiry (1) or a close by luchd (3) is not their answer.
                if let Ok((nid, reason)) = m.body().deserialize::<(u32, u32)>() {
                    if nid == id && reason == 2 {
                        return Some(Person::Dismissed);
                    }
                }
            }
            else => return None,
        }
    }
}

/// A TV's report the person here may join (PROTOCOL.md 6d) lasts this long in TvReports and its notification.
const TV_REPORT_S: u64 = 3600;

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// "The TV <name> is reporting a problem: describe it here", with "Describe it": true when the person pressed it
/// (within the hour), false when it was closed, went or there is no notification server.
async fn report_note(conn: &Connection, tv: &str, shown: &std::sync::atomic::AtomicU32) -> bool {
    let Ok(proxy) = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await
    else {
        return false;
    };
    let (Ok(mut clicks), Ok(mut closed)) = (
        proxy.receive_signal("ActionInvoked").await,
        proxy.receive_signal("NotificationClosed").await,
    ) else {
        return false;
    };
    let mut hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
    hints.insert("resident", zbus::zvariant::Value::Bool(true));
    let id: u32 = match proxy
        .call(
            "Notify",
            &(
                "Luch",
                shown.load(std::sync::atomic::Ordering::Relaxed),
                "dialog-warning",
                format!("The TV {tv} is reporting a problem: describe it here"),
                "What went wrong on this computer, and files to attach: they join the TV's report. Nothing is \
                 sent until you send it."
                    .to_string(),
                vec!["default", "Describe it", "describe", "Describe it"],
                hints,
                0i32,
            ),
        )
        .await
    {
        Ok(id) => id,
        Err(e) => {
            eprintln!("[luchd] notification: {e}");
            return false;
        }
    };
    shown.store(id, std::sync::atomic::Ordering::Relaxed);
    let answer = timeout(Duration::from_secs(TV_REPORT_S), async {
        loop {
            tokio::select! {
                Some(m) = clicks.next() => {
                    if let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() {
                        if nid == id && (action == "describe" || action == "default") {
                            return true;
                        }
                    }
                }
                Some(m) = closed.next() => {
                    if let Ok((nid, _)) = m.body().deserialize::<(u32, u32)>() {
                        if nid == id {
                            return false;
                        }
                    }
                }
                else => return false,
            }
        }
    })
    .await
    .unwrap_or(false);
    let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
    answer
}

/// While a show a TV asked for goes on, a notification says so, with Stop (PROTOCOL.md 4n, 5).
async fn showing_note(conn: &Connection, st: &Shared, tv: &str, name: &str) {
    let Ok(proxy) = zbus::Proxy::new(
        conn,
        "org.freedesktop.Notifications",
        "/org/freedesktop/Notifications",
        "org.freedesktop.Notifications",
    )
    .await
    else {
        return;
    };
    let Ok(mut clicks) = proxy.receive_signal("ActionInvoked").await else {
        return;
    };
    let mut hints: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
    hints.insert("resident", zbus::zvariant::Value::Bool(true));
    let id: u32 = match proxy
        .call(
            "Notify",
            &(
                "Luch",
                0u32,
                "video-display",
                format!("{name} is showing this screen"),
                format!("{} asked for it. Stop to end the show.", markup(name)),
                vec!["stop", "Stop"],
                hints,
                0i32,
            ),
        )
        .await
    {
        Ok(id) => id,
        Err(e) => return eprintln!("[luchd] notification: {e}"),
    };
    loop {
        tokio::select! {
            Some(m) = clicks.next() => {
                if let Ok((nid, action)) = m.body().deserialize::<(u32, String)>() {
                    if nid == id && action == "stop" {
                        let tx = st.lock().await.mirrors.get(tv).cloned();
                        if let Some(tx) = tx {
                            let _ = tx.send(mirror::Ctl::Stop).await;
                        }
                        break;
                    }
                }
            }
            _ = tokio::time::sleep(Duration::from_secs(1)) => {
                if !st.lock().await.mirrors.contains_key(tv) {
                    break;
                }
            }
        }
    }
    let _: zbus::Result<()> = proxy.call("CloseNotification", &(id,)).await;
}

async fn serve() -> Result<(), Box<dyn Error>> {
    gstreamer::init()?;
    let id = sender_id()?;
    let host = short_host();
    let st = Shared::default();
    st.lock().await.own_id = id.clone();
    let ident = match config_dir()
        .map_err(Box::<dyn Error>::from)
        .and_then(|d| pair::Identity::load(&d))
    {
        Ok(i) => Some(Arc::new(i)),
        Err(e) => {
            eprintln!("[luchd] no sender certificate ({e}): older, unencrypted receivers only");
            None
        }
    };
    let ask_ident = ident.clone();
    let (discovery, worker) = discovery::Discovery::new();
    let finder = find::Finder::new(find::Ctx {
        st: st.clone(),
        sender_id: id.clone(),
        host: host.clone(),
        discovery: discovery.clone(),
    });
    let tvs = tv::Tvs::new();
    let upd: Updates = Arc::new(std::sync::Mutex::new(update::Status {
        latest: update::remembered(),
        ..Default::default()
    }));
    // The name is never handed over (zbus would by default, both ways): a second luchd, even a `luchd --version`
    // of an older build, would take it from the running one, and systemd stops a Type=dbus service that loses it.
    let conn = zbus::connection::Builder::session()?
        .name(p::DBUS_NAME)?
        .allow_name_replacements(false)
        .replace_existing_names(false)
        .serve_at(
            p::DBUS_PATH,
            Luch {
                st: st.clone(),
                sender_id: id.clone(),
                host: host.clone(),
                discovery,
                ident: ident.clone(),
                finder: finder.clone(),
                tvs: tvs.clone(),
                http: reqwest::Client::new(),
                upd: upd.clone(),
            },
        )?
        .build()
        .await?;
    // What a luchd before this one left behind is undone only once the name is ours: a second luchd (started by
    // hand next to the service) stops at the name above, and must not take the running one's virtual screen, null
    // sink, Wi-Fi or quiet banners away. Calls that came in meanwhile wait for this on the state's lock.
    {
        let _calls_wait = st.lock().await;
        mirror::restore_leftovers();
        mirror::restore_audio();
        in_step::load();
        // Notification banners back on if a crash left them off (quiet.rs).
        quiet::with(|_| ());
    }
    // Back to this computer's own Wi-Fi if luchd stopped while on a TV's network, and no Wi-Fi Direct group of ours
    // left from before.
    // Problem reports that could not go yet go on trying (report_send::outbox).
    report_send::resume(&reqwest::Client::new());
    tokio::spawn(direct::go_back_after_restart());
    tokio::spawn(p2p::cleanup_after_restart());
    start_scout(&conn, &st, &tvs);
    register_browser_host();
    // No system bus (a container, WSL): luchd runs without Avahi (receivers are found by its other rungs), and
    // without what needs the system's services (Wi-Fi Direct, waking TVs), rather than not at all (LUCH-3H).
    let sys = match Connection::system().await {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!(
                "[luchd] no system D-Bus ({e}): running without Avahi's mDNS and the system's services \
                 (Wi-Fi Direct, waking TVs)"
            );
            None
        }
    };
    // TVs asking for this screen (PROTOCOL.md 4n): only with a certificate to answer them with.
    let ask_port = match (ask_ident, config_dir()) {
        (Some(ident), Ok(dir)) => {
            let host_name = host.clone();
            let h: Arc<dyn asks::Host> = Arc::new(AskHost {
                conn: conn.clone(),
                st: st.clone(),
                report_notes: Arc::default(),
            });
            match (
                asks::Asks::new(dir, &ident, h, host_name),
                asks::Asks::bind().await,
            ) {
                (Ok(a), Ok(l)) => {
                    let port = l.local_addr().map(|a| a.port()).ok();
                    tokio::spawn(a.serve(l));
                    port
                }
                (Err(e), _) | (_, Err(e)) => {
                    eprintln!("[luchd] no ask port for TVs: {e}");
                    None
                }
            }
        }
        _ => None,
    };
    // ponytail: name collisions on the LAN are not handled (EntryGroup Collision state).
    let _group = match &sys {
        Some(sys) => match publish(sys, &id, &host, ask_port).await {
            Ok(g) => Some(g),
            Err(e) => {
                eprintln!("[luchd] cannot publish {}: {e}", p::SENDER_TYPE);
                None
            }
        },
        None => None,
    };
    {
        // The first climb right away: a network without mDNS shows its receivers without anyone asking.
        let conn = conn.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            let _ = finder.start(&conn, "auto", None).await;
        });
    }
    {
        // A TV switched off stays in Avahi's cache for over an hour: checked, it leaves the list and shows as off.
        let (st, conn) = (st.clone(), conn.clone());
        tokio::spawn(async move {
            loop {
                if check_mdns(&st).await {
                    changed(&conn).await;
                }
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
        });
    }
    let on_change = {
        let conn = conn.clone();
        move || {
            let conn = conn.clone();
            tokio::spawn(async move { changed(&conn).await });
        }
    };
    tokio::spawn(tv::search_renderers(
        tvs.clone(),
        tv::ssdp::Target::default(),
        on_change.clone(),
    ));
    // Chromecasts, Miracast sinks on the LAN (MS-MICE) and AirPlay devices, each service type followed by itself.
    for (service, make) in [
        (tv::mdns::CAST_TYPE, tv::mdns::cast as tv::mdns::Make),
        (tv::wfd::mice::SERVICE, |n, a, p, t, _| {
            tv::wfd::mice::device(n, a, p, t)
        }),
        (airplay::AIRPLAY_TYPE, airplay::from_airplay),
        (airplay::RAOP_TYPE, airplay::from_raop),
    ] {
        let Some(sys) = sys.clone() else { break };
        let (tvs, on_change) = (tvs.clone(), on_change.clone());
        tokio::spawn(async move {
            if let Err(e) = tv::mdns::browse(sys, tvs, service, make, on_change).await {
                eprintln!("[luchd] cannot browse {service}: {e}");
            }
        });
    }
    // AirPlay responders Avahi does not hear (answers from a port other than 5353): our own listener.
    tokio::spawn(tv::mdns_own::listen(tvs.clone(), on_change.clone()));
    eprintln!(
        "[luchd] {} id={id} name={host}; browsing {}",
        p::APP,
        p::RECEIVER_TYPE
    );
    tokio::spawn(follow_players(st.clone(), conn.clone()));
    start_tray(&conn, st.clone(), tvs.clone(), upd.clone());
    // Quit stopped the receiver with luchd: it comes back with luchd, where it is switched on.
    tokio::spawn(desktop::start_receiver());
    tokio::spawn(check_updates(conn.clone(), upd, st.clone(), tvs.clone()));
    {
        // The volume keys while a session sends this computer's sound: to the receivers in a session.
        let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
        tokio::spawn(volume::follow(move |v| {
            let _ = tx.send(v);
        }));
        let st = st.clone();
        tokio::spawn(async move {
            while let Some(v) = rx.recv().await {
                let s = st.lock().await;
                for id in s.mirrors.keys() {
                    if let Some(c) = s.conns.get(id) {
                        let _ = c.cmd.try_send(Cmd::Send(v.clone()));
                    }
                    // An AirPlay device steps with the keys too; its answer is not waited for.
                    if let Some(a) = s.airplay.get(id) {
                        let (tx, _) = oneshot::channel();
                        let _ = a.try_send((airplay::session::Ask::Volume(v.clone()), tx));
                    }
                }
            }
        });
    }
    tokio::spawn(serve_web(
        st.clone(),
        conn.clone(),
        id.clone(),
        host.clone(),
    ));
    let browsing = async {
        match sys {
            Some(sys) => worker.run(sys, st, conn).await?,
            // Everything else runs in its own task; this answers the receivers asked for.
            None => worker.run_without_avahi(st).await,
        }
        Err::<(), Box<dyn Error>>("avahi browse stream ended".into())
    };
    tokio::select! {
        ended = browsing => ended,
        () = QUIT.notified() => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    /// LUCH-45: a receiver older than now_playing answers it with "unknown"; it is sent no more of it.
    #[test]
    fn a_receiver_older_than_a_message_is_told_by_its_answer() {
        let older = json!({"t": "error", "code": "unknown", "for": "now_playing"});
        assert!(super::unknown_to_it(&older, "now_playing"));
        assert!(!super::unknown_to_it(&older, "media_nav"));
        assert!(!super::unknown_to_it(
            &json!({"t": "error", "code": "busy", "for": "now_playing"}),
            "now_playing"
        ));
    }

    /// LUCH-46: two Mirror calls to one Cast TV both passed the check before either show was in `mirrors` (the TV's
    /// answer is awaited in between); the second launch closed the first. A row being started is refused a second
    /// start until the first is over, whichever way it went.
    #[test]
    fn a_row_being_started_takes_no_second_start() {
        let first = super::starting(false, "cast:living-room").expect("the first start");
        let again = super::starting(false, "cast:living-room");
        assert!(
            matches!(&again, Err(zbus::fdo::Error::Failed(e)) if e == "already mirroring to cast:living-room"),
            "{:?}",
            again.err()
        );
        assert!(
            super::starting(false, "cast:kitchen").is_ok(),
            "another row starts meanwhile"
        );
        assert!(
            super::starting(true, "cast:bedroom").is_err(),
            "one on there"
        );
        drop(first);
        assert!(
            super::starting(false, "cast:living-room").is_ok(),
            "the start over: the row takes a new one"
        );
    }

    /// A Cast, DLNA or AirPlay TV's file is planned for from its kind and model (PROTOCOL.md 4b, "Cast, AirPlay and
    /// DLNA TVs"): a Cast TV is told the converted playlist's pieces are fMP4; a speaker or a Miracast sink takes none.
    #[test]
    fn a_tv_of_another_kind_is_planned_for_by_its_kind_and_model() {
        let dev = |control: crate::tv::Control, model: &str| crate::tv::Device {
            id: "x".into(),
            kind: crate::tv::Kind::Cast,
            name: "Living room TV".into(),
            model: model.into(),
            address: "192.168.1.30".parse().unwrap(),
            port: 8009,
            ifname: String::new(),
            control,
        };
        let w = tv_welcome(&dev(crate::tv::Control::Cast, "Chromecast Ultra")).unwrap();
        assert_eq!(w["hw"]["play"]["video"]["video/hevc"]["max"], "3840x2160");
        assert_eq!(w["hw"]["display"]["output"], "3840x2160@60");
        let sink = vec!["http-get:*:video/mp4:*".to_string()];
        let dlna = crate::tv::Control::Dlna {
            av_transport: String::new(),
            av_type: String::new(),
            rendering: None,
            sink,
        };
        let w = tv_welcome(&dev(dlna, "")).unwrap();
        assert_eq!(w["media_types"], json!(["video/mp4"]));
        assert!(tv_welcome(&dev(crate::tv::Control::Mice, "")).is_none());
        assert!(tv_welcome(&dev(crate::tv::Control::CastSpeaker { group: false }, "")).is_none());
    }

    /// The browser receiver's welcome, made from what web.html says in its hello, is protocol/schema's.
    #[test]
    fn the_browser_receivers_welcome_is_the_schemas() {
        let pages = [
            json!({"t": "hello", "v": 0, "name": "Web", "model": "Chrome/131.0",
                   "display": {"width": 3840, "height": 2160}, "mode": "fast",
                   "audio": ["audio/opus", "audio/pcm"], "audio_red": true}),
            json!({"t": "hello", "v": 0, "name": "Web", "display": {"width": 1170, "height": 2532}}),
        ];
        for hello in pages {
            let w = web_welcome(&hello, "0b6f1c2a-5d1e-4c33-9a57-1f2e3d4c5b6a", "laptop");
            luch_proto::schema::assert_valid("welcome", &w);
            assert_eq!(
                display::native_size(&w).map(|s| s.width),
                hello["display"]["width"].as_u64().map(|w| w as u32)
            );
        }
    }

    /// A Miracast session's capture in the tests, which have no screen: `start` answered, then a picture every
    /// 1/60 s into the sink's media until StopMirror (passed on as `stop`) or the sink's end.
    /// What the last fake capture was asked to capture, and at what size.
    pub(crate) static CAPTURED: std::sync::Mutex<
        Option<(ashpd::desktop::screencast::SourceType, crate::display::Size)>,
    > = std::sync::Mutex::new(None);

    pub(crate) async fn fake_capture(
        t: crate::mirror::Target,
        cmd: tokio::sync::mpsc::Sender<crate::mirror::Cmd>,
        mut events: tokio::sync::broadcast::Receiver<serde_json::Value>,
        mut ctl: tokio::sync::mpsc::Receiver<crate::mirror::Ctl>,
    ) -> Result<&'static str, crate::mirror::End> {
        use crate::mirror::{Cmd, Ctl};
        use serde_json::json;
        *CAPTURED.lock().unwrap() = Some((t.source, t.size));
        let audio_only = t.audio_only;
        let media = t.sink.expect("a sink's media").media;
        cmd.send(Cmd::Send(json!({"t": "start"})))
            .await
            .map_err(|e| e.to_string())?;
        while events.recv().await.map_err(|e| e.to_string())?["t"] != "ready" {}
        let mut tick = tokio::time::interval(std::time::Duration::from_micros(16_667));
        let mut frame = 0u64;
        // A keyframe asked for (a sink's request, a DLNA TV's new connection) comes next, as the encoders make it.
        let mut asked = false;
        loop {
            tokio::select! {
                c = ctl.recv() => if matches!(c, Some(Ctl::Stop) | None) {
                    let _ = cmd.send(Cmd::Send(json!({"t": "stop"}))).await;
                    return Ok("stopped");
                },
                v = events.recv() => match v {
                    Ok(v) if v["t"] == "stop" => return Ok("stopped by receiver"),
                    Ok(v) if v["t"] == "keyframe" => asked = true,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return Ok("control channel closed"),
                    _ => {}
                },
                _ = tick.tick() => {
                    if audio_only {
                        // 16.7 ms of PCM: 48 kHz stereo, 16-bit, a ramp to tell the frames apart.
                        let pcm: Vec<u8> = (0..800u32 * 4).map(|i| (i as u64 + frame) as u8).collect();
                        media.audio(&pcm, 1_000_000 + frame * 16_667);
                        frame += 1;
                        continue;
                    }
                    let idr = frame.is_multiple_of(60) || std::mem::take(&mut asked);
                    media.video(&crate::tv::wfd::tests::au(idr, 400), idr, 1_000_000 + frame * 16_667);
                    frame += 1;
                }
            }
        }
    }

    /// The whole chain over D-Bus for a TV that is an MS-MICE sink nobody can reach and a Wi-Fi Direct TV: Mirror
    /// on its row says the switch, the group is made, the fake TV gets the stream, StopMirror removes the group. Then
    /// a TV that fails both ways: MirrorFailed names both reasons.
    #[tokio::test]
    async fn mirror_goes_on_to_wifi_direct_when_mice_cannot_reach_the_tv() {
        use crate::p2p::{self, session_tests as st, tests as pt};
        use crate::tv::wfd::{fake_sink, tests::profile, tests::SAMSUNG as SAMSUNG_M3};
        use serde_json::Value;
        let _radio = pt::radio().await;
        // The rig keeps the sightings its own (p2p::sightings::isolated).
        let Some((r, radio)) = st::rig_on(76).await else {
            return;
        };
        *p2p::TEST_SERVICES.lock().unwrap() = Some((r.client.clone(), r.names.clone()));
        // Two TVs, each an MS-MICE sink on a port nothing listens on, and heard over Wi-Fi Direct.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let tvs = crate::tv::Tvs::new();
        let mut rows = Vec::new();
        for (mac, n) in [(pt::SAMSUNG, 1), (pt::NO, 2)] {
            let s = pt::sink(&radio, mac).await;
            p2p::sightings::note(std::slice::from_ref(&s));
            let txt = HashMap::from([(
                "container_id".to_string(),
                format!("5f1c2e3d-0000-1000-8000-00000000aa0{n}"),
            )]);
            let d = crate::tv::wfd::mice::device(&s.name, &format!("127.0.0.{n}"), closed, &txt)
                .unwrap();
            rows.push(d.id.clone());
            tvs.saw(d);
        }
        let (discovery, _worker) = crate::discovery::Discovery::new();
        let shared = crate::Shared::default();
        let finder = crate::find::Finder::new(crate::find::Ctx {
            st: shared.clone(),
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery: discovery.clone(),
        });
        let luch = crate::Luch {
            st: shared,
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery,
            ident: None,
            finder,
            tvs,
            http: reqwest::Client::new(),
            upd: Default::default(),
        };
        let server = zbus::connection::Builder::session()
            .unwrap()
            .serve_at(p::DBUS_PATH, luch)
            .unwrap()
            .build()
            .await
            .unwrap();
        let dest = server.unique_name().unwrap().to_owned();
        let signals = |member: &'static str| {
            let client = r.client.clone();
            async move {
                let rule = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .member(member)
                    .unwrap()
                    .build();
                zbus::MessageStream::for_match_rule(rule, &client, None)
                    .await
                    .unwrap()
            }
        };
        let mut progress = signals("MirrorProgress").await;
        let mut failed = signals("MirrorFailed").await;
        let call = |m: &'static str, id: String, source: Option<&'static str>| {
            let (client, dest) = (r.client.clone(), dest.clone());
            async move {
                match source {
                    Some(s) => {
                        client
                            .call_method(
                                Some(dest.as_str()),
                                p::DBUS_PATH,
                                Some(p::DBUS_NAME),
                                m,
                                &(id, s),
                            )
                            .await
                    }
                    None => {
                        client
                            .call_method(
                                Some(dest.as_str()),
                                p::DBUS_PATH,
                                Some(p::DBUS_NAME),
                                m,
                                &(id,),
                            )
                            .await
                    }
                }
            }
        };
        async fn next(s: &mut zbus::MessageStream) -> (String, String) {
            let m = tokio::time::timeout(Duration::from_secs(20), s.next())
                .await
                .expect("no signal")
                .unwrap()
                .unwrap();
            m.body().deserialize().unwrap()
        }
        // One row per TV, named by its MICE way, with Wi-Fi Direct as its second way.
        let devices: String = r
            .client
            .call_method(
                Some(dest.as_str()),
                p::DBUS_PATH,
                Some(p::DBUS_NAME),
                "Devices",
                &(),
            )
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        let devices: Value = serde_json::from_str(&devices).unwrap();
        let row = devices
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["id"] == rows[0])
            .unwrap_or_else(|| panic!("{devices}"));
        assert_eq!(
            row["transports"][1]["id"], "miracast:02:00:00:00:00:11",
            "{row}"
        );

        let samsung = rows[0].clone();
        let mut fake = st::tv(
            &r,
            std::net::Ipv4Addr::new(127, 0, 76, 23),
            profile("SVDTZ6_5/SEC-UIBC3", SAMSUNG_M3),
        )
        .await;
        call("Mirror", samsung.clone(), Some("monitor"))
            .await
            .unwrap();
        let mut steps = Vec::new();
        while steps.last().map(String::as_str) != Some("on") {
            let (id, v) = next(&mut progress).await;
            assert_eq!(id, samsung);
            let v: Value = serde_json::from_str(&v).unwrap();
            steps.push(v["step"].as_str().unwrap().to_string());
            if steps.len() == 1 {
                assert_eq!(v["say"], "MICE didn't answer, trying Wi-Fi Direct…");
            }
        }
        assert_eq!(steps, ["switching", "asking", "connecting", "on"]);
        fake.until(|s| *s == fake_sink::Seen::Playing).await;
        let ts = fake_sink::capture_in_background(fake.rtp.try_clone().unwrap());
        let until = Instant::now() + Duration::from_secs(5);
        while ts.lock().unwrap().video.len() < 10 {
            assert!(Instant::now() < until, "the TV got no stream");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            ts.lock().unwrap().errors.is_empty(),
            "{:?}",
            ts.lock().unwrap().errors
        );
        assert_eq!(p2p::busy().as_deref(), Some("p2p-wlan0-0"));

        // The TV leaves the group mid-stream: the session is connected again by itself, said as "restoring", and
        // no MirrorFailed.
        r.world.lose_group();
        fake.until(|s| *s == fake_sink::Seen::Closed).await;
        let mut fake = st::tv(
            &r,
            std::net::Ipv4Addr::new(127, 0, 76, 23),
            profile("SVDTZ6_5/SEC-UIBC3", SAMSUNG_M3),
        )
        .await;
        let mut again = Vec::new();
        while again.last().map(String::as_str) != Some("on") {
            let (id, v) = next(&mut progress).await;
            assert_eq!(id, samsung);
            let v: Value = serde_json::from_str(&v).unwrap();
            again.push(v["step"].as_str().unwrap().to_string());
        }
        assert_eq!(
            again.first().map(String::as_str),
            Some("restoring"),
            "{again:?}"
        );
        fake.until(|s| *s == fake_sink::Seen::Playing).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(200), failed.next())
                .await
                .is_err(),
            "a session connected again is no failure"
        );

        // StopMirror: the TEARDOWN, then the group removed.
        call("StopMirror", samsung.clone(), None).await.unwrap();
        fake.until(|s| *s == fake_sink::Seen::TeardownTrigger).await;
        let until = Instant::now() + Duration::from_secs(5);
        while p2p::busy().is_some() || p2p::session::held().is_some() {
            assert!(Instant::now() < until, "the group outlived the show");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(r
            .world
            .calls()
            .contains(&format!("nm deactivate {}", p2p::fake::NM_ACTIVE)));

        // A TV that fails both ways.
        let neighbour = rows[1].clone();
        call("Mirror", neighbour.clone(), Some("monitor"))
            .await
            .unwrap();
        let (id, why) = next(&mut failed).await;
        assert_eq!(id, neighbour);
        assert!(why.starts_with("over MS-MICE: 127.0.0.2:"), "{why}");
        assert!(why.contains("cannot be reached over MS-MICE"), "{why}");
        assert!(
            why.ends_with(
                "; over Wi-Fi Direct: Neighbour TV refused this computer (Deny on the TV)"
            ),
            "{why}"
        );
        *p2p::TEST_SERVICES.lock().unwrap() = None;
        p2p::sightings::forget();
    }

    /// A Miracast sink's PIN goes the way a Luch code goes: typed (Pair) into the channel, proved over the sealed
    /// connection, and Pair answered; a wrong one answered with why.
    #[tokio::test]
    async fn a_miracast_pin_typed_here_is_proved_to_the_sink() {
        use crate::tv::wfd::{fake_sink::FakeSink, mice::Mice};
        for (typed, good) in [("12345678", true), ("11112222", false)] {
            let mut sink = FakeSink::start(crate::tv::wfd::tests::with_pin(false)).await;
            let mut m = Mice::new(sink.mice, "Linux Laptop").unwrap();
            let (tx, mut rx) = mpsc::channel(1);
            let (rtx, rrx) = oneshot::channel();
            tx.send((typed.as_bytes().to_vec(), rtx)).await.unwrap();
            let r = super::prove_pin(&mut m, &mut rx, Duration::from_secs(5), "Office PC").await;
            match r {
                Ok(reply) => {
                    assert!(good);
                    assert!(m.secured());
                    let _ = reply.send(Ok(String::new()));
                }
                Err((why, reply)) => {
                    assert!(!good);
                    assert!(why.contains("wrong PIN"), "{why}");
                    assert!(reply.is_some(), "Pair is answered");
                }
            }
            drop(rrx);
            sink.until(|s| *s == crate::tv::wfd::fake_sink::Seen::PinChecked { ok: good })
                .await;
        }
    }

    use super::*;

    /// The web receiver's redirect names this computer as a URL may (PROTOCOL.md 2): IPv4 as it is, never mapped, an
    /// IPv6 one in brackets without a zone, a link-local one by the Host the browser used.
    #[test]
    fn the_web_receivers_redirect_is_a_valid_url() {
        let at = |s: &str| canonical_at(s.parse().unwrap());
        let head = "GET / HTTP/1.1\r\nHost: [fe80::1%25wlan0]:47801\r\n";
        assert_eq!(
            redirect_host(at("[::ffff:192.168.1.5]:47801"), head),
            "192.168.1.5:47801"
        );
        assert_eq!(
            redirect_host(at("[2001:db8::5]:47801"), head),
            "[2001:db8::5]:47801"
        );
        let ll: SocketAddr = "[fe80::5%3]:47801".parse().unwrap();
        assert_eq!(redirect_host(ll, head), "[fe80::1%25wlan0]:47801");
        assert_eq!(redirect_host(ll, "GET / HTTP/1.1\r\n"), "[fe80::5]:47801");
        assert_eq!(at("[::ffff:192.168.1.5]:9").to_string(), "192.168.1.5:9");
        // The browser's limits: one global IPv6 browser is its /64.
        assert_eq!(
            p::addr::peer_key("2001:db8:1:2::9".parse().unwrap()),
            "2001:db8:1:2::/64"
        );
    }

    /// The listeners take IPv4 and IPv6 on one port (PROTOCOL.md 2, 4n): an IPv4 peer comes mapped and is read as
    /// IPv4; a receiver's address with a zone is connected to with its scope id.
    #[tokio::test]
    async fn listeners_take_both_families_on_one_port() {
        let l = listen_both(0).unwrap();
        let port = l.local_addr().unwrap().port();
        let _c4 = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (_, from) = l.accept().await.unwrap();
        assert_eq!(
            p::addr::canonical(from.ip()),
            "127.0.0.1".parse::<std::net::IpAddr>().unwrap()
        );
        if find::tests::has_v6() {
            let _c6 = connect_from(at("::1", port).unwrap(), None, Duration::from_secs(2))
                .await
                .unwrap();
            let (_, from) = l.accept().await.unwrap();
            assert_eq!(from.ip(), "::1".parse::<std::net::IpAddr>().unwrap());
        }
        let SocketAddr::V6(z) = at("fe80::1%lo", 47800).unwrap() else {
            panic!()
        };
        assert_eq!(z.scope_id(), if_index("lo"));
        assert!(at("tv.local", 1).is_err());
    }

    /// A moved show converted starts where the old TV is by then, not where it was asked: unless it was paused.
    #[test]
    fn a_moved_show_starts_later_by_its_conversion() {
        let mut m = json!({"t": "media", "start": 100.0});
        started_later(&mut m, Duration::from_secs(3));
        assert_eq!(m["start"], 103.0);
        let mut m = json!({"t": "media", "start": 100.0, "rate": 2.0});
        started_later(&mut m, Duration::from_secs(3));
        assert_eq!(m["start"], 106.0);
        let mut m = json!({"t": "media", "start": 100.0, "paused": true});
        started_later(&mut m, Duration::from_secs(3));
        assert_eq!(m["start"], 100.0);
        let mut m = json!({"t": "media"});
        started_later(&mut m, Duration::from_secs(3));
        assert!(m["start"].is_null());
    }

    /// Tests that point XDG_CONFIG_HOME somewhere of their own hold this: the variable is one for the process.
    pub(crate) static CONFIG_HOME: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn only_no_arguments_start_the_daemon() {
        let run = |a: &[&str]| command(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(run(&[]), Run::Serve);
        let version = Run::Print(format!("luchd {}", env!("CARGO_PKG_VERSION")));
        assert_eq!(run(&["--version"]), version);
        assert_eq!(run(&["-V"]), version);
        for help in ["--help", "-h", "help"] {
            assert_eq!(run(&[help]), Run::Print(USAGE.into()));
        }
        for wrong in [&["--verbose"][..], &["--version", "x"], &["serve"]] {
            assert!(matches!(run(wrong), Run::Wrong(_)), "{wrong:?}");
        }
    }

    /// PairChanged signals for `id`, as (id, state) from the bus, for the AirPlay ask tests.
    async fn pair_signals(listener: &Connection) -> zbus::MessageStream {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("dev.luch.Luch1")
            .unwrap()
            .member("PairChanged")
            .unwrap()
            .build();
        zbus::MessageStream::for_match_rule(rule, listener, Some(64))
            .await
            .unwrap()
    }

    /// The next PairChanged of `id`'s state, within 5 s.
    async fn next_pair_state(signals: &mut zbus::MessageStream, id: &str) -> Value {
        use futures_util::StreamExt;
        loop {
            let msg = tokio::time::timeout(Duration::from_secs(5), signals.next())
                .await
                .expect("no PairChanged within 5 s")
                .unwrap()
                .unwrap();
            let (got, state): (String, String) = msg.body().deserialize().unwrap();
            if got == id {
                return serde_json::from_str(&state).unwrap();
            }
        }
    }

    /// An AirPlay TV's code or password asked for is let go as the TV lets its code go: after the time it shows it,
    /// at once when the pairing's connection closes (the TV took the code away), and when a session starts; each
    /// time PairChanged says "none", so no stale "code" or "password" steers a lone number typed later. A newer ask
    /// is not let go on the older one's time.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_pending_airplay_ask_expires_and_d_bus_clients_see_it() {
        let (Ok(conn), Ok(listener)) = (Connection::session().await, Connection::session().await)
        else {
            eprintln!("no session bus: skipped");
            return;
        };
        let mut signals = pair_signals(&listener).await;
        let st: Shared = Arc::new(Mutex::new(State::default()));
        let ask = |step: &str| json!({"step": step, "name": "TV", "way": "airplay"});
        let step = |st: &Shared, id: &'static str| {
            let st = st.clone();
            async move {
                st.lock()
                    .await
                    .pairing
                    .get(id)
                    .map(|v| v["step"].as_str().unwrap_or("").to_string())
            }
        };
        assert!(
            AIRPLAY_ASK_FOR >= Duration::from_secs(120)
                && AIRPLAY_ASK_FOR <= Duration::from_secs(300),
            "long enough to find the remote and type the code, no new try meanwhile"
        );

        // A password asked for, then asked again before the first ask's time is up: only the second's time counts.
        const A: &str = "airplay:a0";
        airplay_ask(
            &st,
            &conn,
            A,
            ask("password"),
            None,
            Duration::from_millis(400),
        )
        .await;
        assert_eq!(next_pair_state(&mut signals, A).await["step"], "password");
        tokio::time::sleep(Duration::from_millis(200)).await;
        airplay_ask(
            &st,
            &conn,
            A,
            ask("password"),
            None,
            Duration::from_millis(900),
        )
        .await;
        assert_eq!(next_pair_state(&mut signals, A).await["step"], "password");
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(
            step(&st, A).await.as_deref(),
            Some("password"),
            "the older time is no longer this ask's"
        );
        assert_eq!(
            next_pair_state(&mut signals, A).await,
            json!({"step": "none"})
        );
        assert_eq!(step(&st, A).await, None);

        // A code shown: its pending pairing goes with it when the TV closes the pairing's connection.
        const B: &str = "airplay:b0";
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = tokio::net::TcpStream::connect(l.local_addr().unwrap())
            .await
            .unwrap();
        let (tv_side, _) = l.accept().await.unwrap();
        let pending =
            airplay::session::PendingCode::on(airplay::rtsp::Client::new(client).unwrap());
        airplay_ask(
            &st,
            &conn,
            B,
            ask("code"),
            Some(pending),
            Duration::from_secs(60),
        )
        .await;
        assert_eq!(next_pair_state(&mut signals, B).await["step"], "code");
        assert!(st.lock().await.airplay_codes.contains_key(B));
        drop(tv_side);
        assert_eq!(
            next_pair_state(&mut signals, B).await,
            json!({"step": "none"})
        );
        assert!(!st.lock().await.airplay_codes.contains_key(B));
        assert_eq!(step(&st, B).await, None);

        // A session started: what it asked is over.
        const C: &str = "airplay:c0";
        airplay_ask(
            &st,
            &conn,
            C,
            ask("password"),
            None,
            Duration::from_secs(60),
        )
        .await;
        assert_eq!(next_pair_state(&mut signals, C).await["step"], "password");
        airplay_ask_over(&st, &conn, C).await;
        assert_eq!(
            next_pair_state(&mut signals, C).await,
            json!({"step": "none"})
        );
        assert_eq!(step(&st, C).await, None);
        assert!(st.lock().await.airplay_asked.is_empty());
    }

    /// An AirPlay 1 password is only kept by Pair (nothing to check it against then): the next show checks it, and a
    /// refusal of it is the password question again, saying the one typed did not work, with the kept one forgotten.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)] // held on purpose: the test points XDG_CONFIG_HOME at its own directory
    async fn a_kept_airplay_password_that_does_not_work_asks_again_saying_so() {
        let (Ok(conn), Ok(listener)) = (Connection::session().await, Connection::session().await)
        else {
            eprintln!("no session bus: skipped");
            return;
        };
        let mut signals = pair_signals(&listener).await;
        let st: Shared = Arc::new(Mutex::new(State::default()));
        let id = format!("airplay:test-{}", uuid::Uuid::new_v4().simple());
        let d = crate::tv::Device {
            id: id.clone(),
            kind: crate::tv::Kind::AirPlay,
            name: "Den speaker".into(),
            model: "AirPort10,115".into(),
            address: "192.168.1.31".parse().unwrap(),
            port: 7000,
            ifname: String::new(),
            control: crate::tv::Control::Mice,
        };
        // A config of its own, never the person's.
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("XDG_CONFIG_HOME", temp_dir("airplay-password"));
        let dir = config_dir().unwrap();
        airplay::save_password(&dir, &id, &d.name, "hunter3").unwrap();
        let e = airplay_refusal(&st, &conn, &d, airplay::session::Fail::WrongPassword).await;
        let kept = airplay::auth(&dir, &id);
        std::env::remove_var("XDG_CONFIG_HOME");
        let state = next_pair_state(&mut signals, &id).await;
        assert_eq!(state["step"], "password");
        assert_eq!(state["wrong"], true);
        let msg = match e {
            fdo::Error::AccessDenied(m) => m,
            e => panic!("{e}"),
        };
        assert_eq!(
            msg,
            format!("Den speaker asks for its AirPlay password again, the one typed did not work: `luchctl pair {id} <password>`")
        );
        assert!(matches!(kept, airplay::session::Auth::None), "forgotten");
    }

    /// An AirPlay TV like the fake at `addr` that pairs with the code on its screen, announced as an LG does (a third
    /// party's TV, "pair once" in its flags).
    fn code_tv(addr: std::net::SocketAddr) -> crate::tv::Device {
        let features = [
            airplay::F_AUDIO,
            airplay::F_COREUTILS_PAIRING,
            airplay::F_THIRD_PARTY,
        ]
        .iter()
        .fold(0u64, |f, b| f | 1 << b);
        crate::tv::Device {
            id: format!("airplay:test-{}", uuid::Uuid::new_v4().simple()),
            kind: crate::tv::Kind::AirPlay,
            name: "Living room TV".into(),
            model: "50UK6550PLD".into(),
            address: addr.ip(),
            port: addr.port(),
            ifname: String::new(),
            control: crate::tv::Control::AirPlay(airplay::Info {
                ap2: Some(airplay::Announce {
                    port: addr.port(),
                    features,
                    flags: airplay::session::SF_ONE_TIME_PAIRING,
                    password: false,
                    et: Vec::new(),
                    home_only: false,
                }),
                raop: None,
                ifname: String::new(),
            }),
        }
    }

    fn denied_or_failed(e: fdo::Error) -> String {
        match e {
            fdo::Error::AccessDenied(m) | fdo::Error::Failed(m) => m,
            e => panic!("{e}"),
        }
    }

    /// LUCH-6K: once the TV shows its code, nothing more goes to it until the code is typed (or the person gives
    /// up): shows asked for meanwhile, by any front-end and however often, ask for the same code again and send the TV
    /// nothing (each new try would put a new code on its screen, and a TV may count it as a wrong one). The code typed
    /// then pairs, on the first try. A code typed when none waits any more is not sent as a password.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)] // held on purpose: the test points XDG_CONFIG_HOME at its own directory
    async fn a_tv_showing_its_code_gets_no_new_try_until_it_is_typed() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let f = airplay::fake::Fake::start(airplay::fake::Config {
            pairing: airplay::fake::Pairing::Code("4821".into()),
            tv: true,
            ..Default::default()
        })
        .await;
        let d = code_tv(f.addr);
        let st: Shared = Arc::new(Mutex::new(State::default()));
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("XDG_CONFIG_HOME", temp_dir("airplay-code-gate"));
        let link = || airplay_link(&st, &conn, &d, "sender", "Linux Laptop");

        // Two shows at once (a double click, two front-ends): one try reaches the TV, one code on its screen.
        let (a, b) = tokio::join!(link(), link());
        let (a, b) = (
            denied_or_failed(a.err().unwrap()),
            denied_or_failed(b.err().unwrap()),
        );
        assert!(
            a.contains("asks for pairing") || b.contains("asks for pairing"),
            "{a} / {b}"
        );
        let sent = f.log.lock().unwrap().requests.len();
        assert_eq!(f.log.lock().unwrap().pin_starts, 1);
        // A front-end asking again and again (a retry, a second window, a click every second).
        for _ in 0..10 {
            let e = denied_or_failed(link().await.err().expect("still its code"));
            assert!(e.contains("asks for pairing"), "{e}");
        }
        assert_eq!(
            f.log.lock().unwrap().requests.len(),
            sent,
            "nothing went to the TV while its code waited"
        );
        assert_eq!(st.lock().await.pairing[&d.id]["step"], "code");

        let paired = airplay_pair(&st, &conn, &d, "4821", "sender", "Linux Laptop").await;
        assert!(paired.is_ok(), "{paired:?}");
        let l = link().await;
        assert!(l.is_ok(), "{:?}", l.err());
        {
            let log = f.log.lock().unwrap();
            assert_eq!((log.pin_starts, log.setup_m1s, log.wrong_codes), (1, 1, 0));
        }

        // Forgotten, asked again, and given up (CancelPair's way): a code typed now reaches nothing.
        let dir = config_dir().unwrap();
        airplay::forget(&dir, &d.id).unwrap();
        assert!(link().await.is_err());
        airplay_ask_over(&st, &conn, &d.id).await;
        let sent = f.log.lock().unwrap().requests.len();
        let e = denied_or_failed(
            airplay_pair(&st, &conn, &d, "4821", "sender", "Linux Laptop")
                .await
                .unwrap_err(),
        );
        assert!(e.contains("no longer shows that code"), "{e}");
        assert_eq!(
            f.log.lock().unwrap().requests.len(),
            sent,
            "not sent as a password"
        );
        // Its settings changed: it asks for a password now, and the one typed goes to it.
        let _ = airplay_refusal(&st, &conn, &d, airplay::session::Fail::Password).await;
        let _ = airplay_pair(&st, &conn, &d, "hunter2", "sender", "Linux Laptop").await;
        std::env::remove_var("XDG_CONFIG_HOME");
        assert!(
            f.log.lock().unwrap().requests.len() > sent,
            "a password asked for goes"
        );
    }

    /// LUCH-6K, LUCH-5J: a TV that locks pair-setup out after a wrong code is left alone for as long as it says
    /// (its retry delay, here longer than a code is kept through): shows and codes asked for meanwhile send it
    /// nothing and say how long to wait. Its lockout is heard at M1, which goes only with a code typed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)] // held on purpose: the test points XDG_CONFIG_HOME at its own directory
    async fn a_locked_out_tv_gets_nothing_until_its_time_and_says_how_long() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let f = airplay::fake::Fake::start(airplay::fake::Config {
            pairing: airplay::fake::Pairing::Code("4821".into()),
            tv: true,
            lock_after_wrong: Some(200),
            ..Default::default()
        })
        .await;
        let d = code_tv(f.addr);
        let st: Shared = Arc::new(Mutex::new(State::default()));
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("XDG_CONFIG_HOME", temp_dir("airplay-locked"));
        let link = || airplay_link(&st, &conn, &d, "sender", "Linux Laptop");

        assert!(link().await.is_err());
        let wrong = airplay_pair(&st, &conn, &d, "0000", "sender", "Linux Laptop").await;
        assert!(denied_or_failed(wrong.unwrap_err()).contains("wrong"));
        // The show asked for again after the wrong code (as every front-end does): a new code; the code typed meets
        // the lockout at M1.
        let e = denied_or_failed(link().await.err().unwrap());
        assert!(e.contains("asks for pairing"), "{e}");
        let e = denied_or_failed(
            airplay_pair(&st, &conn, &d, "4821", "sender", "Linux Laptop")
                .await
                .unwrap_err(),
        );
        assert!(
            e.contains("refuses new tries") && e.contains("try again in 4 min"),
            "{e}"
        );
        let sent = f.log.lock().unwrap().requests.len();
        for _ in 0..10 {
            let e = denied_or_failed(link().await.err().unwrap());
            assert!(e.contains("try again in"), "{e}");
            let e = denied_or_failed(
                airplay_pair(&st, &conn, &d, "4821", "sender", "Linux Laptop")
                    .await
                    .unwrap_err(),
            );
            assert!(e.contains("try again in"), "{e}");
        }
        std::env::remove_var("XDG_CONFIG_HOME");
        let l = f.log.lock().unwrap();
        assert_eq!(
            l.requests.len(),
            sent,
            "nothing went to the TV while it was locked out"
        );
        assert_eq!((l.pin_starts, l.setup_m1s, l.wrong_codes), (2, 2, 1));
    }

    /// The LG field report (0.7.3): a TV announcing "pair once" shows its code at the first show (no transient try),
    /// and pair-setup waits for the code typed. Typed at once, within the TV's first backoff (1 s), it goes after it
    /// on the same connection and pairs: one code on the screen, no wrong code. A TV still in a longer backoff gives
    /// the code back with its wait (`wait_s`, counting down in Pairing); a code typed again before it is over is kept
    /// and nothing goes to the TV.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::await_holding_lock)] // held on purpose: the test points XDG_CONFIG_HOME at its own directory
    async fn an_lg_shows_one_code_and_a_backoff_keeps_it_with_the_wait() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("XDG_CONFIG_HOME", temp_dir("airplay-backoff"));

        let f = airplay::fake::Fake::start(airplay::fake::Config::lg("6476", None)).await;
        let d = code_tv(f.addr);
        let st: Shared = Arc::new(Mutex::new(State::default()));
        let e = denied_or_failed(
            airplay_link(&st, &conn, &d, "sender", "Linux Laptop")
                .await
                .err()
                .unwrap(),
        );
        assert!(e.contains("asks for pairing"), "{e}");
        assert_eq!(pairing_state(&*st.lock().await, &d.id)["step"], "code");
        let paired = airplay_pair(&st, &conn, &d, "6476", "sender", "Linux Laptop").await;
        assert!(paired.is_ok(), "{paired:?}");
        let l = airplay_link(&st, &conn, &d, "sender", "Linux Laptop").await;
        assert!(l.is_ok(), "{:?}", l.err());
        {
            let l = f.log.lock().unwrap();
            assert_eq!(
                (l.transient_m1s, l.pin_starts, l.setup_m1s, l.wrong_codes),
                (0, 1, 2, 0),
                "{:?}",
                l.requests
            );
        }

        // Still in a 30 s backoff from tries before.
        let f = airplay::fake::Fake::start(airplay::fake::Config::lg("6476", Some(30))).await;
        let d = code_tv(f.addr);
        let st: Shared = Arc::new(Mutex::new(State::default()));
        assert!(airplay_link(&st, &conn, &d, "sender", "Linux Laptop")
            .await
            .is_err());
        let e = denied_or_failed(
            airplay_pair(&st, &conn, &d, "6476", "sender", "Linux Laptop")
                .await
                .unwrap_err(),
        );
        assert!(
            e.contains("refuses tries for") && e.contains("type the code on its screen again"),
            "{e}"
        );
        let state = pairing_state(&*st.lock().await, &d.id);
        assert_eq!(state["step"], "code");
        assert!(
            state["wait_s"]
                .as_u64()
                .is_some_and(|w| (28..=30).contains(&w)),
            "{state}"
        );
        let sent = f.log.lock().unwrap().requests.len();
        let e = denied_or_failed(
            airplay_pair(&st, &conn, &d, "6476", "sender", "Linux Laptop")
                .await
                .unwrap_err(),
        );
        assert!(e.contains("refuses tries for"), "{e}");
        let e = denied_or_failed(
            airplay_link(&st, &conn, &d, "sender", "Linux Laptop")
                .await
                .err()
                .unwrap(),
        );
        std::env::remove_var("XDG_CONFIG_HOME");
        assert!(e.contains("asks for pairing"), "{e}");
        let l = f.log.lock().unwrap();
        assert_eq!(l.requests.len(), sent, "nothing went to the TV in its wait");
        assert_eq!((l.pin_starts, l.setup_m1s, l.wrong_codes), (1, 1, 0));
        drop(l);

        // Given up in the wait (a dialog's Cancel): its backoff stands; a show now sends nothing and says the wait.
        assert!(airplay_give_up(&st, &conn, &d.id).await);
        let e = denied_or_failed(
            airplay_link(&st, &conn, &d, "sender", "Linux Laptop")
                .await
                .err()
                .unwrap(),
        );
        assert!(e.contains("try again in"), "{e}");
        assert_eq!(
            f.log.lock().unwrap().pin_starts,
            1,
            "no new code shown in its backoff"
        );
    }

    /// A show that fails after `Mirror` has returned is announced with its reason. Needs a session bus (the signal
    /// goes over it); skipped without one.
    #[tokio::test]
    async fn a_failed_show_is_announced_with_its_reason() {
        use futures_util::StreamExt;
        let (Ok(sender), Ok(listener)) = (Connection::session().await, Connection::session().await)
        else {
            eprintln!("no session bus: skipped");
            return;
        };
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .interface("dev.luch.Luch1")
            .unwrap()
            .member("MirrorFailed")
            .unwrap()
            .build();
        let mut signals = zbus::MessageStream::for_match_rule(rule, &listener, Some(8))
            .await
            .unwrap();
        mirror_failed(&sender, "tv", "portal: refused").await;
        let msg = tokio::time::timeout(std::time::Duration::from_secs(5), signals.next())
            .await
            .expect("no MirrorFailed within 5 s")
            .unwrap()
            .unwrap();
        let (id, reason): (String, String) = msg.body().deserialize().unwrap();
        assert_eq!((id.as_str(), reason.as_str()), ("tv", "portal: refused"));
    }

    /// A link luchd relays to the TV (not a playlist) that the TV cannot play goes converted like a local file, read
    /// through the same relay on the loopback (PROTOCOL.md 4b); a relayed playlist, or a local file's link, is not
    /// such a link.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_relayed_link_the_tv_cannot_play_goes_converted() {
        let lo = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let srv = cast::Server::serve(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap())
            .unwrap();
        let clip =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/media/clip-dts.mkv");
        // The origin: a site's file (here one of ours), relayed to the TV with its headers.
        let o = srv.share(cast::Item::File(clip.clone()), lo, "video/x-matroska");
        let relay = cast::Item::Relay {
            url: srv.url(lo, &o, "clip.mkv"),
            headers: vec![("Referer".into(), "http://site/".into())],
            through: None,
        };
        let t = srv.share(relay, lo, "video/x-matroska");
        let media = |mime: &str, url: String| json!({"t": "media", "via": "sender", "src": [{"url": url, "mime": mime}], "title": "clip"});
        let base = media("video/x-matroska", srv.url(lo, &t, "clip.mkv"));
        let path = media_link(&base, &srv).expect("a relayed file");
        let welcome = json!({"media_types": ["video/mp4", "application/vnd.apple.mpegurl"],
          "hw": {"display": {"current": "1920x1080@60"}, "play": {"v": 1,
            "video": {"video/avc": {"decoder": "a", "hw": true, "max": "1920x1080", "max_fps": 60,
                      "fps": {"1080": 60, "720": 60, "480": 60}}},
            "audio": {"audio/mp4a-latm": {"by": "decoder"}}}}});
        let m = convert_media(&base, &path, &welcome, None, &srv, lo, lo, None)
            .await
            .unwrap()
            .expect("converted");
        assert_eq!(m["src"][0]["mime"], "application/vnd.apple.mpegurl");
        let list = m["src"][0]["url"].as_str().unwrap().to_string();
        let piece = list.replace("index.m3u8", "1.m4s");
        let r = reqwest::get(&piece).await.unwrap();
        assert_eq!(r.status(), 200);
        assert!(!r.bytes().await.unwrap().is_empty());
        // A Luch receiver that lists the link's type is sent it as is (a cannot_decode converts it later).
        assert!(plays_as_is(
            &base,
            &json!({"media_types": ["video/x-matroska"]})
        ));
        assert!(!plays_as_is(&base, &welcome));
        // Not such a link: a relayed playlist (by its type or its name), a local file's link.
        let named = srv.share(
            cast::Item::Relay {
                url: "http://site/live/index.m3u8?s=1".into(),
                headers: Vec::new(),
                through: None,
            },
            lo,
            "",
        );
        assert!(media_link(&media("", srv.url(lo, &named, "index.m3u8")), &srv).is_none());
        let hls = media("application/vnd.apple.mpegurl", srv.url(lo, &t, "x.m3u8"));
        assert!(media_link(&hls, &srv).is_none());
        assert!(media_link(
            &media("video/x-matroska", srv.url(lo, &o, "clip.mkv")),
            &srv
        )
        .is_none());
    }

    /// A TV that finds out while playing that it cannot decode a file (media_state error, cannot_decode) gets it
    /// again, converted to what its welcome says it plays, from where it was; only once (PROTOCOL.md 4b).
    #[tokio::test]
    async fn cannot_decode_while_playing_sends_it_converted_once() {
        let lo = std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let st = Shared::default();
        let (tx, mut rx) = mpsc::channel(4);
        let (events, _) = broadcast::channel(4);
        let clip =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/media/clip-dts.mkv");
        {
            let mut s = st.lock().await;
            s.conns.insert(
                "tv".into(),
                Conn {
                    cmd: tx,
                    events,
                    media: None,
                    addrs: Some((lo, lo)),
                },
            );
            s.welcomes.insert(
                "tv".into(),
                json!({"media_types": ["video/x-matroska", "application/vnd.apple.mpegurl"],
                  "hw": {"display": {"current": "1920x1080@60"}, "play": {"v": 1,
                    "video": {"video/avc": {"decoder": "a", "hw": true, "max": "1920x1080", "max_fps": 60,
                              "fps": {"1080": 60, "720": 60, "480": 60}}},
                    "audio": {"audio/vnd.dts": {"by": "ext"}, "audio/mp4a-latm": {"by": "decoder"}}}}}),
            );
            s.converts.insert(
                "tv".into(),
                Retry {
                    path: clip,
                    base: json!({"t": "media", "via": "sender", "src": [{"url": "http://x/clip.mkv"}], "title": "clip"}),
                    tried: false,
                    tv: lo,
                    me: lo,
                    seq: 7,
                },
            );
        }
        // A server of the test's own: the daemon's (FILES) would live on this test's runtime and die with it.
        let srv = cast::Server::serve(tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap())
            .unwrap();
        let failed = json!({"t": "media_state", "state": "error", "pos": 4.5, "why": "cannot_decode",
                            "format": {"codec": "video/avc", "w": 320, "h": 180}});
        retry_converted(&st, "tv", &failed, &srv).await;
        let Ok(Cmd::Send(m)) = rx.try_recv() else {
            panic!("nothing sent");
        };
        assert_eq!(m["t"], "media");
        assert_eq!(m["via"], "sender");
        assert_eq!(m["start"], 4.5);
        assert_eq!(m["title"], "clip");
        assert_eq!(m["src"][0]["mime"], "application/vnd.apple.mpegurl");
        assert!(m["src"][0]["url"]
            .as_str()
            .unwrap()
            .ends_with("/index.m3u8"));
        retry_converted(&st, "tv", &failed, &srv).await;
        assert!(rx.try_recv().is_err(), "once only");
        // Stopped since: nothing to retry.
        st.lock().await.converts.remove("tv");
        retry_converted(&st, "tv", &failed, &srv).await;
        assert!(rx.try_recv().is_err(), "nothing after the cast is over");
    }

    /// A mirror moved to a Luch receiver is taken when the TV says it shows it (ready), and refused when the TV
    /// stops it first: the channel tells the move (moving::session), not Mirror's return.
    #[tokio::test]
    async fn a_mirror_s_ready_or_stop_on_the_channel_tells_the_move() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, (server, _)) = tokio::join!(tokio::net::TcpStream::connect(addr), async {
            listener.accept().await.unwrap()
        });
        let (rd, wr) = client.unwrap().into_split();
        let rd: Reader = BufReader::new(Box::new(rd));
        let wr: Writer = Box::new(wr);
        let (_cmd_tx, cmd_rx) = mpsc::channel(8);
        let (events, _) = broadcast::channel(16);
        let st = Shared::default();
        let (ctl, _ctl_rx) = mpsc::channel(1);
        st.lock().await.mirrors.insert("rx-moved".into(), ctl);
        let mut told = moving::states();
        tokio::spawn(run_channel(
            "TV".into(),
            "rx-moved".into(),
            rd,
            wr,
            cmd_rx,
            events,
            st,
            conn,
        ));
        let (_srd, mut swr) = server.into_split();
        let mut next = async || loop {
            let (id, v) = timeout(Duration::from_secs(5), told.recv())
                .await
                .unwrap()
                .unwrap();
            if id == "rx-moved" {
                return v;
            }
        };
        swr.write_all(b"{\"t\":\"ready\"}\n").await.unwrap();
        assert_eq!(next().await["state"], "playing");
        swr.write_all(b"{\"t\":\"stop\",\"reason\":\"user\"}\n")
            .await
            .unwrap();
        assert_eq!(next().await["state"], "stopped");
    }

    /// A receiver that has reports gets them taken over the control channel: answered with `reports_taken`, kept on
    /// disk. Needs a session bus (the channel signals changes on it); skipped without one.
    #[tokio::test]
    #[allow(clippy::await_holding_lock)] // held on purpose for the whole test; nothing else in it takes the lock
    async fn reports_from_a_receiver_are_taken_and_kept() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("luch-chan-{}", uuid::Uuid::new_v4()));
        std::env::set_var("XDG_CONFIG_HOME", &home);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, (server, _)) = tokio::join!(tokio::net::TcpStream::connect(addr), async {
            listener.accept().await.unwrap()
        });
        let (rd, wr) = client.unwrap().into_split();
        let rd: Reader = BufReader::new(Box::new(rd));
        let wr: Writer = Box::new(wr);
        let (_cmd_tx, cmd_rx) = mpsc::channel(8);
        let (events, _) = broadcast::channel(16);
        let st = Shared::default();
        tokio::spawn(run_channel(
            "TV".into(),
            "rx".into(),
            rd,
            wr,
            cmd_rx,
            events,
            st,
            conn,
        ));

        let (srd, mut swr) = server.into_split();
        let mut srd = BufReader::new(srd);
        let id = "3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47";
        let line = json!({"t": "reports", "items": [{"id": id, "kind": "crash", "time": 1, "count": 1,
                          "what": "java.lang.IllegalStateException", "stack": "", "app": "0.4", "android": "5.1", "sdk": 22}]});
        swr.write_all(format!("{line}\n").as_bytes()).await.unwrap();
        let taken = timeout(Duration::from_secs(5), async {
            loop {
                let mut l = String::new();
                if srd.read_line(&mut l).await.unwrap() == 0 {
                    return None;
                }
                let v: Value = serde_json::from_str(&l).unwrap();
                if v["t"] == "reports_taken" {
                    return Some(v);
                }
            }
        })
        .await
        .unwrap()
        .expect("channel closed");
        assert_eq!(taken["ids"], json!([id]));
        assert_eq!(reports::list().len(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    /// The TV cannot bring its screen up (PROTOCOL.md 4, "When the screen does not come up"): the cast is not a
    /// failure, it goes on while the TV waits.
    #[test]
    fn a_screen_not_shown_is_no_failed_cast() {
        let not_shown = json!({"t": "error", "code": "screen_not_shown", "for": "media"});
        assert_eq!(first_answer(&not_shown, "media", "media"), Some(Ok(())));
        let photo = json!({"t": "error", "code": "screen_not_shown", "for": "photo"});
        assert_eq!(first_answer(&photo, "photo", "photo"), Some(Ok(())));
        // Another show's: not this answer.
        assert_eq!(first_answer(&photo, "media", "media"), None);
        let failed = json!({"t": "error", "code": "media_failed", "for": "media", "detail": "404"});
        assert_eq!(
            first_answer(&failed, "media", "media"),
            Some(Err("media_failed: 404".into()))
        );
        assert_eq!(
            first_answer(&json!({"t": "doc_ready", "pages": 3}), "doc", "doc"),
            Some(Ok(()))
        );
        assert_eq!(first_answer(&json!({"t": "stats"}), "media", "media"), None);
        // The error comes at about 6.5 s: the wait for the first answer is longer.
        assert!(FIRST_ANSWER >= Duration::from_secs(10));
    }

    /// The notifications luchd would have shown in the tests: (id, summary, body, taken away).
    pub(crate) static NOTES: std::sync::Mutex<Vec<(u32, String, String, bool)>> =
        std::sync::Mutex::new(Vec::new());

    /// The notifications shown about `tv`: (body, taken away).
    fn notes_of(tv: &str) -> Vec<(String, bool)> {
        let n = NOTES.lock().unwrap_or_else(|e| e.into_inner());
        n.iter()
            .filter(|x| x.1 == tv)
            .map(|x| (x.2.clone(), x.3))
            .collect()
    }

    /// A D-Bus connection of its own (peer to peer), so these tests need no session bus; the server end is kept.
    async fn p2p() -> (Connection, Connection) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let (server, client) = tokio::join!(
            zbus::connection::Builder::unix_stream(a)
                .server(guid)
                .unwrap()
                .p2p()
                .build(),
            zbus::connection::Builder::unix_stream(b).p2p().build(),
        );
        (client.unwrap(), server.unwrap())
    }

    /// A control channel to a fake TV named `tv`: luchd's side runs run_channel; the TV's writer and luchd's events.
    async fn channel_to(
        tv: &str,
        st: &Shared,
    ) -> (
        tokio::net::tcp::OwnedWriteHalf,
        broadcast::Receiver<Value>,
        Connection,
    ) {
        let (conn, server) = p2p().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (client, (sock, _)) = tokio::join!(tokio::net::TcpStream::connect(addr), async {
            listener.accept().await.unwrap()
        });
        let (rd, wr) = client.unwrap().into_split();
        let rd: Reader = BufReader::new(Box::new(rd));
        let wr: Writer = Box::new(wr);
        let (cmd_tx, cmd_rx) = mpsc::channel(8);
        std::mem::forget(cmd_tx);
        let (events, seen) = broadcast::channel(16);
        tokio::spawn(run_channel(
            tv.into(),
            "rx".into(),
            rd,
            wr,
            cmd_rx,
            events,
            st.clone(),
            conn,
        ));
        let (srd, swr) = sock.into_split();
        std::mem::forget(srd);
        (swr, seen, server)
    }

    async fn tv_says(w: &mut tokio::net::tcp::OwnedWriteHalf, v: Value) {
        w.write_all(format!("{v}\n").as_bytes()).await.unwrap();
    }

    async fn heard(r: &mut broadcast::Receiver<Value>) -> Value {
        timeout(Duration::from_secs(5), r.recv())
            .await
            .unwrap()
            .unwrap()
    }

    /// The show waits on the TV after `screen_not_shown`: luchd tells the person (the media's state says so too),
    /// a late `media_ready` takes the note away, a `stop` with that reason says nobody opened it.
    #[tokio::test]
    async fn a_show_waits_on_the_tv_until_its_late_ready() {
        let st = Shared::default();
        let (mut tv, mut seen, _bus) = channel_to("TV late", &st).await;
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "media"}),
        )
        .await;
        assert_eq!(heard(&mut seen).await["code"], "screen_not_shown");
        {
            let s = st.lock().await;
            assert!(s.waiting.contains_key("rx"));
            assert_eq!(s.playing["rx"]["state"], "waiting");
            assert_eq!(s.playing["rx"]["reason"], "screen_not_shown");
        }
        let notes = notes_of("TV late");
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].0.is_empty(), "{notes:?}");
        tv_says(&mut tv, json!({"t": "media_ready"})).await;
        assert_eq!(heard(&mut seen).await["t"], "media_ready");
        {
            let s = st.lock().await;
            assert!(!s.waiting.contains_key("rx"), "a late ready ends the wait");
            assert_eq!(s.playing["rx"]["state"], "loading");
        }
        assert!(notes_of("TV late")[0].1, "the note is taken away");

        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "photo"}),
        )
        .await;
        heard(&mut seen).await;
        assert!(st.lock().await.waiting.contains_key("rx"));
        tv_says(
            &mut tv,
            json!({"t": "stop", "by": "receiver", "reason": "screen_not_shown"}),
        )
        .await;
        assert_eq!(heard(&mut seen).await["reason"], "screen_not_shown");
        assert!(!st.lock().await.waiting.contains_key("rx"));
        let notes = notes_of("TV late");
        assert_eq!(
            notes.last().unwrap().0,
            limits::nobody_opened_text(update::lang())
        );
    }

    /// Another error after `screen_not_shown` (the app missing, a document that could not open) ends the wait with
    /// its own words, not "nobody opened" later.
    #[tokio::test]
    async fn a_late_error_ends_the_wait_in_its_own_words() {
        let st = Shared::default();
        let (mut tv, mut seen, _bus) = channel_to("TV error", &st).await;
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "media"}),
        )
        .await;
        heard(&mut seen).await;
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "media_failed", "for": "media", "detail": "404"}),
        )
        .await;
        heard(&mut seen).await;
        {
            let s = st.lock().await;
            assert!(!s.waiting.contains_key("rx"), "the wait is over");
            assert!(!s.playing.contains_key("rx"), "nothing plays");
        }
        let notes = notes_of("TV error");
        assert!(notes[0].1, "the waiting note is taken away");
        assert_eq!(notes.last().unwrap().0, "media_failed: 404");
    }

    /// An app has no stop in the protocol: luchd gives up waiting by itself.
    #[tokio::test]
    async fn an_app_nobody_opens_ends_on_luchds_own_timer() {
        let st = Shared::default();
        let (mut tv, mut seen, _bus) = channel_to("TV app", &st).await;
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "open_app"}),
        )
        .await;
        heard(&mut seen).await;
        assert!(st.lock().await.waiting.contains_key("rx"));
        tokio::time::sleep(APP_WAIT + Duration::from_millis(400)).await;
        assert!(!st.lock().await.waiting.contains_key("rx"), "given up");
        let notes = notes_of("TV app");
        assert!(notes[0].1);
        assert_eq!(
            notes.last().unwrap().0,
            limits::nobody_opened_text(update::lang())
        );
    }

    /// The person cancelled just before the TV's screen_not_shown came: nothing waits, nobody is told it does.
    #[tokio::test]
    async fn a_cancelled_show_does_not_wait() {
        let st = Shared::default();
        let (mut tv, mut seen, _bus) = channel_to("TV cancel", &st).await;
        st.lock().await.stopped.insert("rx".into());
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "media"}),
        )
        .await;
        heard(&mut seen).await;
        {
            let s = st.lock().await;
            assert!(!s.waiting.contains_key("rx"));
            assert!(!s.playing.contains_key("rx"));
        }
        tv_says(
            &mut tv,
            json!({"t": "stop", "by": "receiver", "reason": "screen_not_shown"}),
        )
        .await;
        heard(&mut seen).await;
        assert!(
            notes_of("TV cancel").is_empty(),
            "{:?}",
            notes_of("TV cancel")
        );
    }

    /// The channel closes while a show waits (the TV went off, the network dropped): the waiting note goes with it.
    #[tokio::test]
    async fn a_closed_channel_takes_the_waiting_note_away() {
        let st = Shared::default();
        let (mut tv, mut seen, _bus) = channel_to("TV gone", &st).await;
        tv_says(
            &mut tv,
            json!({"t": "error", "code": "screen_not_shown", "for": "media"}),
        )
        .await;
        heard(&mut seen).await;
        assert!(st.lock().await.waiting.contains_key("rx"));
        assert_eq!(notes_of("TV gone").len(), 1);
        drop(tv);
        timeout(Duration::from_secs(5), async {
            while st.lock().await.conns.contains_key("rx")
                || st.lock().await.waiting.contains_key("rx")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the channel closed");
        timeout(Duration::from_secs(5), async {
            while !notes_of("TV gone")[0].1 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the waiting note is taken away");
    }

    /// MediaState says a photo, a document or an app waits too (luchctl cast reads it for any kind).
    #[test]
    fn media_state_says_what_waits() {
        let w = Wait {
            note: 0,
            gen: 1,
            kind: "photo".into(),
        };
        assert_eq!(
            waiting_state(None, Some(&w)),
            json!({"state": "waiting", "reason": "screen_not_shown", "for": "photo"})
        );
        let playing = json!({"t": "media_state", "state": "playing"});
        assert_eq!(waiting_state(Some(&playing), Some(&w)), playing);
        assert_eq!(waiting_state(None, None), json!({}));
    }

    /// A TV made of Rust for the pairing tests: its own certificate, any client certificate let through and
    /// remembered, and a script for what it says after the hello.
    pub(crate) mod tv {
        use super::*;
        use tokio_rustls::rustls::{
            self,
            client::danger::HandshakeSignatureValid,
            pki_types::{CertificateDer, PrivateKeyDer, UnixTime},
            server::danger::{ClientCertVerified, ClientCertVerifier},
            DigitallySignedStruct, DistinguishedName, SignatureScheme,
        };

        #[derive(Debug)]
        pub struct AnyClient(std::sync::Mutex<Option<pair::Fingerprint>>);

        fn algs() -> rustls::crypto::WebPkiSupportedAlgorithms {
            rustls::crypto::ring::default_provider().signature_verification_algorithms
        }

        impl ClientCertVerifier for AnyClient {
            fn root_hint_subjects(&self) -> &[DistinguishedName] {
                &[]
            }
            fn verify_client_cert(
                &self,
                end_entity: &CertificateDer<'_>,
                _: &[CertificateDer<'_>],
                _: UnixTime,
            ) -> Result<ClientCertVerified, rustls::Error> {
                *self.0.lock().unwrap() = Some(pair::fingerprint(end_entity));
                Ok(ClientCertVerified::assertion())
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

        pub struct Tv {
            pub fp: pair::Fingerprint,
            config: Arc<rustls::ServerConfig>,
            client: Arc<AnyClient>,
        }

        impl Tv {
            pub fn new() -> Tv {
                let key = rcgen::KeyPair::generate().unwrap();
                let cert = rcgen::CertificateParams::new(Vec::<String>::new())
                    .unwrap()
                    .self_signed(&key)
                    .unwrap();
                let client = Arc::new(AnyClient(std::sync::Mutex::new(None)));
                let config = rustls::ServerConfig::builder_with_provider(
                    rustls::crypto::ring::default_provider().into(),
                )
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_client_cert_verifier(client.clone())
                .with_single_cert(
                    vec![cert.der().clone()],
                    PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
                )
                .unwrap();
                Tv {
                    fp: pair::fingerprint(cert.der()),
                    config: Arc::new(config),
                    client,
                }
            }

            /// Accepts one sender; after its hello runs `script` with the hello, the two ends and the sender's
            /// fingerprint.
            pub async fn serve<F, Fut>(&self, script: F) -> std::net::SocketAddr
            where
                F: FnOnce(Value, Reader, Writer, pair::Fingerprint) -> Fut + Send + 'static,
                Fut: std::future::Future<Output = ()> + Send,
            {
                let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let addr = l.local_addr().unwrap();
                let acceptor = tokio_rustls::TlsAcceptor::from(self.config.clone());
                let client = self.client.clone();
                tokio::spawn(async move {
                    let (s, _) = l.accept().await.unwrap();
                    let Ok(tls) = acceptor.accept(s).await else {
                        return; // the sender refused our certificate
                    };
                    let (rd, wr) = tokio::io::split(tls);
                    let mut rd: Reader = BufReader::new(Box::new(rd));
                    let wr: Writer = Box::new(wr);
                    let hello = read_msg(&mut rd).await.unwrap().unwrap();
                    let fp = client.0.lock().unwrap().unwrap();
                    script(hello, rd, wr, fp).await;
                });
                addr
            }
        }
    }

    #[test]
    fn who_stopped_the_show_is_one_short_plain_line() {
        let v = json!({"t": "stop", "reason": "stopped_elsewhere", "who": " <b>Tom</b> & Jerry\n"});
        assert_eq!(who_stopped(&v), "&lt;b&gt;Tom&lt;/b&gt; &amp; Jerry");
        let long = json!({"who": "A".repeat(80)});
        assert_eq!(who_stopped(&long), format!("{}…", "A".repeat(60)));
        assert_eq!(who_stopped(&json!({"who": 3})), "");
    }

    /// An update installed while something is shown waits: luchd restarts only when nothing is mirrored or cast.
    #[tokio::test]
    async fn an_update_waits_while_anything_is_shown() {
        let st = crate::Shared::default();
        let tvs = crate::tv::Tvs::new();
        assert!(!busy(&st, &tvs).await);
        let (tx, _rx) = mpsc::channel(1);
        st.lock().await.mirrors.insert("tv".into(), tx);
        assert!(busy(&st, &tvs).await, "mirroring");
        st.lock().await.mirrors.clear();
        st.lock()
            .await
            .playing
            .insert("tv".into(), json!({"state": "paused"}));
        assert!(busy(&st, &tvs).await, "a paused cast still plays from here");
        st.lock()
            .await
            .playing
            .insert("tv".into(), json!({"state": "ended"}));
        assert!(!busy(&st, &tvs).await);
        st.lock().await.stills.insert("tv".into());
        assert!(busy(&st, &tvs).await, "a photo or document is still up");
    }

    /// The tray names each show once: a group as one, a receiver that mirrors not again for what it holds.
    #[tokio::test]
    async fn the_tray_lists_screens_then_files_and_a_group_once() {
        let st = crate::Shared::default();
        let tvs = crate::tv::Tvs::new();
        let (tx, _rx) = mpsc::channel(1);
        {
            let mut s = st.lock().await;
            // hall and bedroom play in one session, desk in its own.
            for id in ["hall", "bedroom"] {
                s.mirrors.insert(id.into(), tx.clone());
            }
            s.mirrors.insert("desk".into(), mpsc::channel(1).0);
            s.stills.insert("hall".into());
            s.stills.insert("kitchen".into());
            s.playing.insert("attic".into(), json!({"state": "paused"}));
            s.playing.insert("cellar".into(), json!({"state": "ended"}));
        }
        let list: Vec<(String, String, bool)> = shown(st, tvs)
            .await
            .into_iter()
            .map(|s| (s.id, s.name, s.screen))
            .collect();
        let want = [
            ("bedroom", "bedroom, hall", true),
            ("desk", "desk", true),
            ("attic", "attic", false),
            ("kitchen", "kitchen", false),
        ];
        assert_eq!(
            list,
            want.map(|(i, n, s)| (i.to_string(), n.to_string(), s))
        );
    }

    /// The sound format: a receiver's own choice, else the one for all, else auto; `default` takes a receiver's own
    /// back; and what a show sends follows it where the receiver plays it.
    #[test]
    fn the_sound_format_is_remembered_for_all_and_for_one() {
        let _env = CONFIG_HOME.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("XDG_CONFIG_HOME", temp_dir("format"));
        let both = json!({"hw": {"audio": ["audio/opus", "audio/pcm"]}});
        assert_eq!(format_choice("tv"), "auto");
        assert_eq!(
            sound_formats("TV", "tv", &both),
            [limits::OPUS, limits::PCM]
        );
        save_format(DEFAULT_FORMAT, "pcm").unwrap();
        assert_eq!(
            (format_choice("tv"), format_choice("")),
            ("pcm".into(), "pcm".into())
        );
        assert_eq!(
            sound_formats("TV", "tv", &both),
            [limits::PCM, limits::OPUS]
        );
        save_format("tv", "opus").unwrap();
        assert_eq!(
            (format_choice("tv"), format_choice("speaker")),
            ("opus".into(), "pcm".into())
        );
        save_format("tv", "default").unwrap();
        assert_eq!(format_choice("tv"), "pcm");
        // An older receiver plays Opus only, whatever is chosen.
        assert_eq!(
            sound_formats("TV", "tv", &json!({"hw": {}})),
            [limits::OPUS]
        );
        std::env::remove_var("XDG_CONFIG_HOME");
    }

    fn temp_dir(what: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("luch-{what}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    async fn dial(
        addr: std::net::SocketAddr,
        me: &pair::Identity,
        pinned: Option<pair::Fingerprint>,
    ) -> io::Result<Opened> {
        let s = tokio::net::TcpStream::connect(addr).await.unwrap();
        open_channel(
            s,
            &hello("sender-id", "Linux Laptop", None, false),
            Some(me),
            pinned,
        )
        .await
    }

    fn test_receiver(addr: std::net::SocketAddr) -> Receiver {
        Receiver {
            id: "tv".into(),
            name: "Living room TV".into(),
            model: String::new(),
            address: addr.ip().to_string(),
            others: Vec::new(),
            ifname: "lo".into(),
            ifindex: 1,
            port: addr.port(),
            tls_port: addr.port(),
            service: String::new(),
        }
    }

    /// A receiver added by an address it is listed under another one at (found by mDNS first) is that one, by its
    /// id; this computer's own receiver is said to be it, not "went away".
    #[test]
    fn an_added_receiver_is_known_by_its_id() {
        let mut s = State::default();
        let mut mdns = test_receiver("192.168.5.20:47800".parse().unwrap());
        mdns.service = "Living room".into();
        s.found.insert("tv".into(), mdns.clone());
        assert_eq!(listed_as(&mut s, &mdns, false), Ok(("tv".into(), false)));
        let mut own = mdns.clone();
        own.id = "c3018c2f".into();
        let e = listed_as(&mut s, &own, true).unwrap_err();
        assert!(e.contains("this computer's own receiver"), "{e}");
        let mut gone = mdns.clone();
        gone.id = "gone".into();
        assert!(listed_as(&mut s, &gone, false).is_err());
        // Left out at its last check, answering now at the same address (a TV just switched on): listed again.
        s.silent.insert("tv".into());
        assert_eq!(listed_as(&mut s, &mdns, false), Ok(("tv".into(), true)));
        assert!(listed(&s, &s.found["tv"]));
        // mDNS's record of an address it left: said plainly, the entry left as mDNS has it.
        s.silent.insert("tv".into());
        let here = test_receiver("127.0.0.1:47801".parse().unwrap());
        let e = listed_as(&mut s, &here, false).unwrap_err();
        assert!(e.contains("mDNS has it at 192.168.5.20:47800"), "{e}");
        assert_eq!(s.found["tv"], mdns);
        assert!(!listed(&s, &s.found["tv"]));
    }

    /// A TV switched off stays in Avahi's cache: the check leaves it out of the list, unless a channel to it is
    /// open, and lists it again once it answers.
    #[tokio::test]
    async fn a_tv_switched_off_leaves_the_list_though_avahi_still_has_it() {
        let on = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let off_addr = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        }; // closed again: nothing answers there
        let st: Shared = Arc::default();
        for (id, addr) in [("on", on.local_addr().unwrap()), ("off", off_addr)] {
            let mut r = test_receiver(addr);
            r.id = id.into();
            r.service = id.into();
            st.lock().await.found.insert(id.into(), r);
        }
        assert!(check_mdns(&st).await);
        assert!(!check_mdns(&st).await, "nothing changed");
        let s = st.lock().await;
        let shown: Vec<&str> = s
            .found
            .values()
            .filter(|r| listed(&s, r))
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(shown, vec!["on"]);
        drop(s);
        // Back on, at the same address: listed at the next check.
        let _back = tokio::net::TcpListener::bind(off_addr).await.unwrap();
        assert!(check_mdns(&st).await);
        assert!(st.lock().await.silent.is_empty());
    }

    /// The whole of it against a TV that asks for the code: luchd waits for the code (as Pair hands it over), both
    /// sides check it, luchd pins the TV and is connected; next time TLS alone lets it in; and a TV with another
    /// certificate under the same id is refused in the handshake, before a single line is sent.
    #[tokio::test]
    async fn pairing_pins_the_receiver_and_another_certificate_is_refused() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let dir = temp_dir("pairing");
        let me = pair::Identity::load(&dir).unwrap();
        let tv = tv::Tv::new();
        let tv_fp = tv.fp;
        let addr = tv
            .serve(move |hello, mut rd, mut wr, sender| async move {
                assert_eq!(hello["v"], 1);
                assert_eq!(hello["pair"], true, "nothing pinned yet: it asks to pair");
                send(&mut wr, &json!({"t": "pair", "step": "code", "digits": 6}))
                    .await
                    .unwrap();
                assert!(
                    pair::tests::receiver_side(&mut rd, &mut wr, b"123456", &sender, &tv_fp).await
                );
                send(&mut wr, &json!({"t": "welcome", "v": 1}))
                    .await
                    .unwrap();
                while let Ok(Some(_)) = read_msg(&mut rd).await {}
            })
            .await;
        let o = dial(addr, &me, None).await.unwrap();
        assert_eq!(o.first["t"], "pair");
        assert_eq!(o.receiver_fp, Some(tv.fp));

        let st = Shared::default();
        let (tx, rx) = mpsc::channel(1);
        st.lock().await.codes.insert("tv".into(), tx.clone());
        tokio::spawn(pairing(
            st.clone(),
            conn.clone(),
            test_receiver(addr),
            "tv".into(),
            o,
            me.fp,
            tv.fp,
            dir.clone(),
            rx,
        ));
        let (reply, answer) = oneshot::channel();
        tx.send((pair::clean_code("123 456").unwrap(), reply))
            .await
            .unwrap();
        let welcome = timeout(Duration::from_secs(5), answer)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(welcome.contains("welcome"));
        assert_eq!(pair::pinned_fp(&dir, "tv"), Some(tv.fp));
        {
            let s = st.lock().await;
            assert!(s.conns.contains_key("tv") && s.secure.contains("tv"));
            assert_eq!(s.pairing["tv"]["step"], "paired");
            assert!(!s.codes.contains_key("tv"));
        }

        // Paired: the same TV takes us at once, and the hello no longer asks to pair.
        let again = tv
            .serve(|hello, _, mut wr, _| async move {
                assert!(hello.get("pair").is_none());
                send(&mut wr, &json!({"t": "welcome", "v": 1}))
                    .await
                    .unwrap();
            })
            .await;
        assert_eq!(
            dial(again, &me, Some(tv.fp)).await.unwrap().first["t"],
            "welcome"
        );

        // Another TV (or one reset) under the paired id: refused by its certificate.
        let other = tv::Tv::new();
        let impostor =
            other
                .serve(|_, _, _, _| async move {
                    panic!("nothing may reach a TV with another certificate")
                })
                .await;
        let e = dial(impostor, &me, Some(tv.fp))
            .await
            .err()
            .expect("refused");
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A token from the QR code or the sound goes in the TLS hello too (PROTOCOL.md 1e): the receiver uses it up
    /// there, but the hello still asks to pair, since the token does not replace the code.
    #[tokio::test]
    async fn a_tls_hello_carries_the_token_and_still_pairs() {
        let dir = temp_dir("token");
        let me = pair::Identity::load(&dir).unwrap();
        let tv = tv::Tv::new();
        let addr = tv
            .serve(|hello, _, mut wr, _| async move {
                assert_eq!(hello["v"], 1);
                assert_eq!(hello["token"], "0badf00d");
                assert_eq!(hello["pair"], true);
                assert!(hello.get("probe").is_none());
                send(&mut wr, &json!({"t": "pair", "step": "code", "digits": 6}))
                    .await
                    .unwrap();
            })
            .await;
        let s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let h = hello("sender-id", "Linux Laptop", Some("0badf00d"), false);
        let o = open_channel(s, &h, Some(&me), None).await.unwrap();
        assert_eq!(o.first["t"], "pair");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A mistyped code: the TV refuses, nothing is pinned, and Pair hears why in words.
    #[tokio::test]
    async fn a_wrong_code_pins_nothing() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let dir = temp_dir("wrong-code");
        let me = pair::Identity::load(&dir).unwrap();
        let tv = tv::Tv::new();
        let tv_fp = tv.fp;
        let addr = tv
            .serve(move |_, mut rd, mut wr, sender| async move {
                send(&mut wr, &json!({"t": "pair", "step": "allow"}))
                    .await
                    .unwrap();
                send(&mut wr, &json!({"t": "pair", "step": "code", "digits": 6}))
                    .await
                    .unwrap();
                assert!(
                    !pair::tests::receiver_side(&mut rd, &mut wr, b"123456", &sender, &tv_fp).await
                );
            })
            .await;
        let o = dial(addr, &me, None).await.unwrap();
        assert_eq!(o.first["step"], "allow");
        let st = Shared::default();
        let (tx, rx) = mpsc::channel(1);
        st.lock().await.codes.insert("tv".into(), tx.clone());
        tokio::spawn(pairing(
            st.clone(),
            conn,
            test_receiver(addr),
            "tv".into(),
            o,
            me.fp,
            tv.fp,
            dir.clone(),
            rx,
        ));
        // The code is asked for only once the TV has moved on from "allow".
        timeout(Duration::from_secs(5), async {
            while st
                .lock()
                .await
                .pairing
                .get("tv")
                .map(|v| v["step"] == "code")
                != Some(true)
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let (reply, answer) = oneshot::channel();
        tx.send((b"123457".to_vec(), reply)).await.unwrap();
        let why = timeout(Duration::from_secs(5), answer)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(why, "wrong code: try again, Living room TV shows a new one");
        assert_eq!(pair::pinned_fp(&dir, "tv"), None);
        assert_eq!(st.lock().await.pairing["tv"]["step"], "failed");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A TV that says no on its screen while the code is up: told at once, in words, without waiting for a code.
    #[tokio::test]
    async fn a_denial_on_the_tv_ends_the_wait_for_the_code() {
        let Ok(conn) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let dir = temp_dir("denied");
        let me = pair::Identity::load(&dir).unwrap();
        let tv = tv::Tv::new();
        let addr = tv
            .serve(|_, _, mut wr, _| async move {
                send(&mut wr, &json!({"t": "pair", "step": "code", "digits": 6}))
                    .await
                    .unwrap();
                tokio::time::sleep(Duration::from_millis(100)).await;
                send(&mut wr, &json!({"t": "pair_refused", "reason": "denied"}))
                    .await
                    .unwrap();
            })
            .await;
        let o = dial(addr, &me, None).await.unwrap();
        let st = Shared::default();
        let (_tx, rx) = mpsc::channel(1);
        pairing(
            st.clone(),
            conn,
            test_receiver(addr),
            "tv".into(),
            o,
            me.fp,
            tv.fp,
            dir.clone(),
            rx,
        )
        .await;
        let s = st.lock().await;
        assert_eq!(
            s.pairing["tv"]["reason"],
            "Living room TV refused the connection"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The web receiver: a new browser sees a code and waits for this computer; allowed, it gets a token that comes
    /// back as an HttpOnly cookie and lets it straight in the next time; refused, its page says so.
    #[tokio::test]
    async fn a_browser_is_let_in_once_confirmed_and_keeps_its_cookie() {
        let Ok(dbus) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let dir = temp_dir("web");
        let st = Shared::default();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        {
            let (st, dbus, dir) = (st.clone(), dbus.clone(), dir.clone());
            tokio::spawn(async move {
                loop {
                    let (s, peer) = l.accept().await.unwrap();
                    let (st, dbus, dir) = (st.clone(), dbus.clone(), dir.clone());
                    tokio::spawn(web_session(
                        s,
                        peer,
                        st,
                        dbus,
                        "sid".into(),
                        "Linux Laptop".into(),
                        dir,
                    ));
                }
            });
        }
        let browser = |cookie: Option<String>| async move {
            let mut req = format!("ws://{addr}/ws?mode=none")
                .into_client_request()
                .unwrap();
            if let Some(c) = cookie {
                req.headers_mut().insert("Cookie", c.parse().unwrap());
            }
            let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
            let (mut ws, _) = tokio_tungstenite::client_async(req, tcp).await.unwrap();
            ws.send(Message::Text(
                json!({"t": "hello", "model": "Chrome/120", "mode": "none"})
                    .to_string()
                    .into(),
            ))
            .await
            .unwrap();
            ws
        };
        async fn next_json<S: AsyncRead + AsyncWrite + Unpin>(
            ws: &mut WebSocketStream<S>,
        ) -> Value {
            loop {
                match timeout(Duration::from_secs(5), ws.next()).await.unwrap() {
                    Some(Ok(Message::Text(t))) => return serde_json::from_str(t.as_str()).unwrap(),
                    Some(Ok(_)) => continue,
                    other => panic!("closed: {other:?}"),
                }
            }
        }
        let answer = |st: Shared, allow: bool| async move {
            let (req, code) = timeout(Duration::from_secs(5), async {
                loop {
                    if let Some((id, (v, _))) = st.lock().await.web_waiting.iter().next() {
                        return (id.clone(), v["code"].as_str().unwrap().to_string());
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let (_, tx) = st.lock().await.web_waiting.remove(&req).unwrap();
            tx.send(allow).unwrap();
            code
        };

        // A new browser: its page shows the same code as the question here; allowed, it gets a token.
        let mut ws = browser(None).await;
        let confirm = next_json(&mut ws).await;
        assert_eq!(confirm["t"], "confirm");
        assert_eq!(
            answer(st.clone(), true).await,
            confirm["code"].as_str().unwrap()
        );
        let ok = next_json(&mut ws).await;
        assert_eq!(ok["t"], "authorized");
        let token = ok["token"].as_str().unwrap().to_string();
        assert_eq!(next_json(&mut ws).await["t"], "welcome");
        drop(ws);

        // The page trades the token for an HttpOnly cookie.
        let mut post = tokio::net::TcpStream::connect(addr).await.unwrap();
        post.write_all(
            format!(
                "POST /auth HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\n\r\n{token}",
                token.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
        let mut resp = String::new();
        post.read_to_string(&mut resp).await.unwrap();
        assert!(resp.starts_with("HTTP/1.1 204"), "{resp}");
        assert!(
            resp.contains(&format!("Set-Cookie: luch_web={token};")) && resp.contains("HttpOnly")
        );

        // With the cookie: straight in, nothing asked.
        let mut ws = browser(Some(format!("luch_web={token}"))).await;
        assert_eq!(next_json(&mut ws).await["t"], "welcome");
        assert!(st.lock().await.web_waiting.is_empty());
        drop(ws);

        // A made-up cookie is asked about like a new browser; refused, its page says so.
        let mut ws = browser(Some("luch_web=0000".into())).await;
        assert_eq!(next_json(&mut ws).await["t"], "confirm");
        answer(st.clone(), false).await;
        let no = next_json(&mut ws).await;
        assert_eq!(no["t"], "denied");
        assert_eq!(no["reason"], "refused on the computer");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// luch-recv's person: shows codes to the test.
    struct CodeOnScreen(tokio::sync::mpsc::UnboundedSender<String>);

    impl luch_recv::desktop::Prompt for CodeOnScreen {
        fn code(&self, _sender: &str, code: &str) -> luch_recv::desktop::Asked {
            let _ = self.0.send(code.to_string());
            luch_recv::desktop::Asked::new(None).0
        }
        fn ask(&self, _sender: &str, _question: &str) -> Option<luch_recv::desktop::Asked> {
            None
        }
        fn tell(&self, _key: &str, _summary: &str, _body: &str) {}
    }

    /// End to end against luch-recv: paired once, this computer loses its pin (a new config, `luchctl forget`) and
    /// connects again. Without a pin it asks to pair; the receiver, which still knows it, pairs it again with a new
    /// code instead of a welcome this computer would refuse, and keeps one pairing for it.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_sender_that_lost_its_pin_pairs_again_with_a_receiver_that_knows_it() {
        let recv_dir = temp_dir("recv");
        let (tx, mut codes) = tokio::sync::mpsc::unbounded_channel();
        let tv = luch_recv::start(
            luch_recv::Options {
                dir: recv_dir.clone(),
                name: "Living room TV".into(),
                allow_plain: false,
                announce: false,
                listen: [127, 0, 0, 1].into(),
                plain_port: 0,
                tls_port: 0,
                media: std::sync::Arc::new(luch_recv::player::Gst::new(
                    luch_recv::player::Config {
                        video_sink: "fakesink".into(),
                        audio_sink: "fakesink".into(),
                        display: None,
                        output: None,
                        window: None,
                        audio_buffer_ms: 20,
                        audio_wait_ms: 30,
                        prefer_pcm: false,
                        tap: None,
                    },
                )),
            },
            Arc::new(CodeOnScreen(tx)),
        )
        .await
        .unwrap();
        let addr: SocketAddr = ([127, 0, 0, 1], tv.tls_port).into();
        let dir = temp_dir("lost-pin");
        let me = pair::Identity::load(&dir).unwrap();
        async fn pair_once(
            addr: SocketAddr,
            me: &pair::Identity,
            codes: &mut tokio::sync::mpsc::UnboundedReceiver<String>,
        ) -> pair::Fingerprint {
            let mut o = dial(addr, me, None).await.unwrap();
            assert_eq!(o.first["t"], "pair", "{}", o.first);
            let code = timeout(Duration::from_secs(5), codes.recv())
                .await
                .unwrap()
                .unwrap();
            let theirs = o.receiver_fp.unwrap();
            pair::code_check(&mut o.rd, &mut o.wr, code.as_bytes(), &me.fp, &theirs)
                .await
                .unwrap();
            assert_eq!(read_msg(&mut o.rd).await.unwrap().unwrap()["t"], "welcome");
            theirs
        }
        let theirs = pair_once(addr, &me, &mut codes).await;
        // The pin is gone here; the receiver still has this computer.
        let theirs_again = pair_once(addr, &me, &mut codes).await;
        assert_eq!(theirs, theirs_again);
        let o = dial(addr, &me, Some(theirs)).await.unwrap();
        assert_eq!(o.first["t"], "welcome", "pinned again: straight in");
        let paired = std::fs::read_to_string(recv_dir.join("paired.json")).unwrap();
        assert_eq!(paired.matches(&pair::hex(&me.fp)).count(), 1, "{paired}");
        drop((o, tv));
        let _ = std::fs::remove_dir_all(recv_dir);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Against a real receiver (the Android app on an emulator): `LUCH_TV=host:port` of its TLS port, and the code
    /// it shows written to the file `LUCH_TV_CODE` by whoever reads the screen. Pairs, connects again with the pin,
    /// and starts a sealed session. Run by hand: `cargo test -p luchd -- --ignored real_receiver`.
    #[tokio::test]
    #[ignore]
    async fn real_receiver_pairs_and_takes_sealed_media() {
        let tv: SocketAddr = std::env::var("LUCH_TV").unwrap().parse().unwrap();
        let code_file = std::env::var("LUCH_TV_CODE").unwrap();
        let dir = temp_dir("real");
        let me = pair::Identity::load(&dir).unwrap();
        let mut o = dial(tv, &me, None).await.unwrap();
        assert_eq!(o.first["t"], "pair", "{}", o.first);
        let code = timeout(Duration::from_secs(60), async {
            loop {
                if let Ok(c) = std::fs::read_to_string(&code_file) {
                    if let Ok(c) = pair::clean_code(c.trim()) {
                        return c;
                    }
                }
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .unwrap();
        let theirs = o.receiver_fp.unwrap();
        pair::code_check(&mut o.rd, &mut o.wr, &code, &me.fp, &theirs)
            .await
            .unwrap();
        assert_eq!(read_msg(&mut o.rd).await.unwrap().unwrap()["t"], "welcome");
        drop(o);

        let mut o = dial(tv, &me, Some(theirs)).await.unwrap();
        assert_eq!(o.first["t"], "welcome", "paired: straight in");
        send(
            &mut o.wr,
            &json!({"t": "start", "mode": "mirror",
            "video": {"codec": "video/avc", "width": 1280, "height": 720, "fps": 30}}),
        )
        .await
        .unwrap();
        let ready = loop {
            let v = read_msg(&mut o.rd).await.unwrap().unwrap();
            if v["t"] == "ready" {
                break v;
            }
        };
        assert_eq!(ready["crypt"], "aes-128-gcm");
        assert_eq!(mirror::media_key(&ready).unwrap().unwrap().len(), 16);
        eprintln!("real receiver: paired, pinned, ready with a media key");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn txt_parses_and_lowercases_keys() {
        let t = txt_map(&[
            b"v=0".to_vec(),
            b"ID=abc".to_vec(),
            b"dec=avc,hevc".to_vec(),
            b"junk".to_vec(),
        ]);
        assert_eq!(t["v"], "0");
        assert_eq!(t["id"], "abc");
        assert_eq!(t["dec"], "avc,hevc");
        assert!(!t.contains_key("junk"));
    }

    #[tokio::test]
    async fn local_https_identity_persists_and_carries_websocket_media() {
        use std::os::unix::fs::PermissionsExt;
        use tokio_rustls::rustls::{
            self,
            pki_types::{pem::PemObject, CertificateDer, ServerName},
        };
        let dir = std::env::temp_dir().join(format!("luch-tls-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let ip = "127.0.0.1".parse().unwrap();
        drop(web_tls::Identity::load(&dir, Some(ip)).unwrap());
        let original = std::fs::read(dir.join("web-cert.pem")).unwrap();
        let key = std::fs::read(dir.join("web-key.pem")).unwrap();
        assert_eq!(
            std::fs::metadata(dir.join("web-key.pem"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        let mut identity = web_tls::Identity::load(&dir, Some(ip)).unwrap();
        assert_eq!(original, std::fs::read(dir.join("web-cert.pem")).unwrap());
        identity.for_ip("192.0.2.1".parse().unwrap()).unwrap();
        assert_eq!(key, std::fs::read(dir.join("web-key.pem")).unwrap());
        let renewed = std::fs::read(dir.join("web-cert.pem")).unwrap();
        identity = web_tls::Identity::load(&dir, Some(ip)).unwrap();
        assert_eq!(renewed, std::fs::read(dir.join("web-cert.pem")).unwrap());
        let cert = CertificateDer::from_pem_file(dir.join("web-cert.pem")).unwrap();
        let mut roots = rustls::RootCertStore::empty();
        roots.add(cert).unwrap();
        let config = rustls::ClientConfig::builder_with_provider(
            rustls::crypto::ring::default_provider().into(),
        )
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = tokio_rustls::TlsConnector::from(Arc::new(config));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut tls = identity.acceptor.accept(stream).await.unwrap();
            let head = read_http_head(&mut tls).await.unwrap();
            let mut ws = accept_async(Prefixed {
                inner: std::io::Cursor::new(head).chain(tls),
            })
            .await
            .unwrap();
            let ready = ws.next().await.unwrap().unwrap();
            assert_eq!(ready, Message::Text("{\"t\":\"ready\"}".into()));
            ws.send(Message::Binary(vec![1, 2, 3].into()))
                .await
                .unwrap();
        });
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        // Verify a new LAN IP SAN as well as trust, without disabling certificate validation.
        let tls = connector
            .connect(
                ServerName::IpAddress("192.0.2.1".parse::<std::net::IpAddr>().unwrap().into()),
                stream,
            )
            .await
            .unwrap();
        let (mut ws, response) = tokio_tungstenite::client_async(format!("wss://{addr}/ws"), tls)
            .await
            .unwrap();
        assert_eq!(response.status(), 101);
        ws.send(Message::Text("{\"t\":\"ready\"}".into()))
            .await
            .unwrap();
        assert_eq!(
            ws.next().await.unwrap().unwrap(),
            Message::Binary(vec![1, 2, 3].into())
        );
        task.await.unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn fragmented_http_header_preserves_websocket_handshake() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        let request = b"GET /ws HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        let task = tokio::spawn(async move {
            let head = timeout(Duration::from_secs(2), read_http_head(&mut server))
                .await
                .unwrap()
                .unwrap();
            assert_eq!(head, request);
            accept_async(Prefixed {
                inner: std::io::Cursor::new(head).chain(server),
            })
            .await
            .unwrap()
        });
        // Keep the initial prefix pending long enough to expose repeated-peek duplication.
        client.write_all(&request[..20]).await.unwrap();
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(!task.is_finished());
        for chunk in request[20..].chunks(7) {
            client.write_all(chunk).await.unwrap();
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        let mut server = task.await.unwrap();
        let response = read_http_head(&mut client).await.unwrap();
        assert!(response.starts_with(b"HTTP/1.1 101 "));
        let mut client = WebSocketStream::from_raw_socket(
            client,
            tokio_tungstenite::tungstenite::protocol::Role::Client,
            None,
        )
        .await;
        server
            .send(Message::Binary(vec![1, 2, 3].into()))
            .await
            .unwrap();
        assert_eq!(
            client.next().await.unwrap().unwrap(),
            Message::Binary(vec![1, 2, 3].into())
        );
        client
            .send(Message::Text("{\"t\":\"ready\"}".into()))
            .await
            .unwrap();
        assert_eq!(
            server.next().await.unwrap().unwrap(),
            Message::Text("{\"t\":\"ready\"}".into())
        );
    }

    #[tokio::test]
    async fn oversized_http_header_is_rejected() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut client = tokio::net::TcpStream::connect(listener.local_addr().unwrap())
            .await
            .unwrap();
        let (mut server, _) = listener.accept().await.unwrap();
        client.write_all(&vec![b'x'; 8193]).await.unwrap();
        let err = timeout(Duration::from_secs(2), read_http_head(&mut server))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn read_msg_limits_and_eof() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.write_all(b"{\"t\":\"pong\",\"n\":1}\n").await.unwrap();
            s.write_all(&vec![b'x'; p::MAX_LINE + 10]).await.unwrap();
        });
        let s = tokio::net::TcpStream::connect(a).await.unwrap();
        let (rd, _wr) = s.into_split();
        let mut rd = BufReader::new(rd);
        assert_eq!(read_msg(&mut rd).await.unwrap().unwrap()["t"], "pong");
        assert!(read_msg(&mut rd).await.is_err());
    }

    #[test]
    fn a_cast_tv_gets_a_16_by_9_picture_whatever_is_shown() {
        use crate::display::Size;
        if std::env::var("LUCH_SIZE").is_ok_and(|v| !v.trim().is_empty()) {
            return eprintln!("LUCH_SIZE set: skipped");
        }
        let tv = Size {
            width: 1920,
            height: 1080,
        };
        // Whatever is shown (a 16:10 laptop's screen, a window, a second screen): the 16:9 box, the capture adds bars.
        assert_eq!(super::cast_mirror_size((0, 0)), tv);
        assert_eq!(
            super::cast_mirror_size((1280, 720)),
            Size {
                width: 1280,
                height: 720
            }
        );
    }

    /// `Mirror(id, "virtual")` to a Miracast sink over the network: the second screen is captured at the mode the
    /// sink agreed to, the size the TV shows full.
    #[tokio::test]
    async fn a_second_screen_over_miracast_is_the_sinks_size() {
        use crate::tv::wfd::{fake_sink, mice, tests as wt};
        use ashpd::desktop::screencast::SourceType;
        let _seen = crate::p2p::sightings::isolated().await;
        let Ok(client) = zbus::Connection::session().await else {
            return eprintln!("no session bus: skipped");
        };
        let sink = fake_sink::FakeSink::start(wt::profile(wt::SAMSUNG_AGENT, wt::SAMSUNG)).await;
        let txt = HashMap::from([(
            "container_id".to_string(),
            "5f1c2e3d-0000-1000-8000-00000000bb01".to_string(),
        )]);
        let d = mice::device("[TV] Samsung", "127.0.0.1", sink.mice.port(), &txt).unwrap();
        let id = d.id.clone();
        let tvs = crate::tv::Tvs::new();
        tvs.saw(d);
        let (discovery, _worker) = crate::discovery::Discovery::new();
        let shared = crate::Shared::default();
        let finder = crate::find::Finder::new(crate::find::Ctx {
            st: shared.clone(),
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery: discovery.clone(),
        });
        let luch = crate::Luch {
            st: shared,
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery,
            ident: None,
            finder,
            tvs,
            http: reqwest::Client::new(),
            upd: Default::default(),
        };
        let server = zbus::connection::Builder::session()
            .unwrap()
            .serve_at(p::DBUS_PATH, luch)
            .unwrap()
            .build()
            .await
            .unwrap();
        let dest = server.unique_name().unwrap().to_owned();
        let call = |m: &'static str, args: (String, &'static str)| {
            let (client, dest) = (client.clone(), dest.clone());
            async move {
                client
                    .call_method(
                        Some(dest.as_str()),
                        p::DBUS_PATH,
                        Some(p::DBUS_NAME),
                        m,
                        &args,
                    )
                    .await
            }
        };
        *CAPTURED.lock().unwrap() = None;
        call("Mirror", (id.clone(), "virtual")).await.unwrap();
        let mut got = None;
        for _ in 0..100 {
            got = *CAPTURED.lock().unwrap();
            if got.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (source, size) = got.expect("the capture started");
        assert_eq!(source, SourceType::VIRTUAL);
        assert_eq!(
            (size.width, size.height),
            (1920, 1080),
            "the sink's 1080p mode"
        );
        client
            .call_method(
                Some(dest.as_str()),
                p::DBUS_PATH,
                Some(p::DBUS_NAME),
                "StopMirror",
                &(id,),
            )
            .await
            .unwrap();
    }
}
