//! TVs without the Luch app (docs/other-tvs.md): DLNA/UPnP renderers and Chromecasts play what `Cast` is given,
//! fetching it over HTTP from `cast::Server` like a Luch receiver does; a Chromecast also mirrors the screen
//! (cast_stream/: Cast Streaming). They are found next to the Luch receivers
//! (SSDP, mDNS `_googlecast._tcp`), shown in the same list, one row per TV, and driven through the same D-Bus calls:
//! `Cast`, `MediaCmd`, `MediaState`, `StopCast`, `SetVolume`. What they report is told as Luch's `media_state`.
//!
//! Miracast sinks (MS-MICE, `_display._tcp`) are rows too, for mirroring only (wfd/).
//!
//! A TV with DLNA alone shows the screen too, as a live MPEG-TS it fetches (live_ts.rs): seconds late, so it is the
//! last way that mirrors, and `Devices` marks it (`screen_ms`).
//!
//! When one TV speaks several of these, the best for what is asked is used (`RANKING`); a caller may name another
//! with the `transport` option.
//!
//! AirPlay devices (airplay/) are in the list too, found over `_airplay._tcp` and `_raop._tcp`: they take this
//! computer's sound (`Mirror(id, "audio")`), and an Apple TV or an AirPlay 2 TV also the screen and links.

pub mod album;
pub mod cast_stream;
pub mod castv2;
pub mod dlna;
pub mod live;
pub mod live_ts;
pub mod mdns;
pub mod mdns_own;
pub mod ssdp;
pub mod wfd;
mod xml;

#[cfg(test)]
pub(crate) mod fake_cast;
#[cfg(test)]
pub(crate) mod fake_dlna;
#[cfg(test)]
mod tests;

use std::{
    collections::HashMap,
    net::IpAddr,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch, Notify};

/// How luchd talks to a TV, in the order that names a row: Luch (its own receiver: mirroring, the lowest latency,
/// everything), then Google Cast (mirroring through Cast Streaming at 100 ms of playout delay or so, state pushed to
/// us, subtitles, speed, about 2 s to start), then AirPlay (the screen of an Apple TV or an AirPlay 2 TV, links played
/// by the TV with their state told back, this computer's sound), then DLNA (state polled once a second, subtitles only
/// on some TVs, one speed), then Miracast (mirroring only, over MS-MICE on the LAN or over Wi-Fi Direct, p2p/: a TV
/// that also plays files keeps its row's name, and `Devices` says which way its mirroring takes). An AirPlay device
/// that takes no links (a speaker, a TV that mirrors only) goes after DLNA: `rank`. What is used for each thing asked
/// is `RANKING`'s.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Luch,
    Cast,
    AirPlay,
    Dlna,
    Miracast,
}

/// The ways to use for each thing asked, best first; the one place this order lives in code (docs/other-tvs.md, "The
/// ranking luchd uses", says why). A way is only taken when it does it (`best_for`): mirroring goes Luch, Cast
/// Streaming, Miracast, then AirPlay (its lead is longer), and last of all DLNA's live MPEG-TS (live_ts.rs: seconds
/// late, for a TV that has nothing else, or picked by hand). A TV's own browser running the web receiver is a Luch row
/// of its own (a "web-" id), so it never competes here.
pub const RANKING: &[(&str, &[Kind])] = &[
    (
        "mirror",
        &[
            Kind::Luch,
            Kind::Cast,
            Kind::Miracast,
            Kind::AirPlay,
            Kind::Dlna,
        ],
    ),
    // This computer's sound: a DLNA renderer plays it as a live HTTP stream (tv/live.rs), seconds behind.
    (
        "audio",
        &[Kind::Luch, Kind::Cast, Kind::AirPlay, Kind::Dlna],
    ),
    (
        "media",
        &[Kind::Luch, Kind::Cast, Kind::AirPlay, Kind::Dlna],
    ),
    // A presentation: a Luch receiver draws the PDF itself; the others show its pages as pictures (album.rs), a
    // turn taking a LOAD on Cast (~0.2-0.5 s), a still mirrored over AirPlay (~0.1-0.3 s, after its pairing), a
    // SetAVTransportURI on DLNA (0.3-1.5 s).
    ("doc", &[Kind::Luch, Kind::Cast, Kind::AirPlay, Kind::Dlna]),
];

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Luch => "luch",
            Kind::Cast => "cast",
            Kind::Miracast => "miracast",
            Kind::Dlna => "dlna",
            Kind::AirPlay => "airplay",
        }
    }

    pub fn parse(s: &str) -> Option<Kind> {
        [
            Kind::Luch,
            Kind::Cast,
            Kind::AirPlay,
            Kind::Dlna,
            Kind::Miracast,
        ]
        .into_iter()
        .find(|k| k.as_str() == s)
    }

    /// What can be done over it, as `Devices` lists it; an AirPlay device says it itself (`Entry::can`).
    pub fn can(self) -> &'static [&'static str] {
        match self {
            Kind::Luch => &[
                "mirror", "media", "photo", "doc", "apps", "volume", "subs", "rate", "audio",
            ],
            Kind::Cast => &[
                "mirror", "media", "photo", "doc", "volume", "subs", "rate", "audio",
            ],
            Kind::Miracast => &["mirror"],
            // The screen too, but seconds late (live_ts.rs): the last resort (RANKING), marked wherever it is offered.
            Kind::Dlna => &["mirror", "media", "photo", "doc", "volume", "subs", "audio"],
            Kind::AirPlay => &["mirror", "media", "photo", "doc", "audio", "volume", "rate"],
        }
    }

    /// About how long a press takes to show on the TV (ms): what the ranking weighs, measured on real devices of
    /// each kind (docs/other-tvs.md).
    pub fn control_ms(self) -> u32 {
        match self {
            Kind::Luch => 30,
            Kind::Cast => 150,
            // A frame shows after about this long on a TV in its low latency mode (sway-miracast's camera tests).
            Kind::Miracast => 100,
            Kind::Dlna => 600,
            // A volume step: one RTSP request on the open session.
            Kind::AirPlay => 100,
        }
    }
}

/// What a Luch row can: a receiver's everything, or, for a browser showing luchd's web receiver (a "web-" id), the
/// screen and its sound only (web.html plays no files).
pub fn luch_can(id: &str) -> Vec<&'static str> {
    if id.starts_with("web-") {
        vec!["mirror", "audio"]
    } else {
        Kind::Luch.can().to_vec()
    }
}

/// A TV found on the network that is not (only) a Luch receiver.
#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    /// "dlna:<UDN>", "cast:<id>", "airplay:<device id>" or "miracast:<container id>": stable across restarts, never
    /// a Luch UUID.
    pub id: String,
    pub kind: Kind,
    pub name: String,
    pub model: String,
    pub address: IpAddr,
    pub port: u16,
    /// The interface it was found on; empty when that is not known (`ifname_of` works it out).
    pub ifname: String,
    pub control: Control,
}

/// The interface a TV is reached through: where it was found, else the one whose network holds its address. Every
/// socket to it is bound there, as luchd's sockets to receivers are: under a full-tunnel VPN the default route
/// would carry it into the tunnel. None when no interface holds the address (it then goes by the routes).
pub fn ifname_of(d: &Device) -> Option<String> {
    Some(d.ifname.clone())
        .filter(|i| !i.is_empty())
        .or_else(|| iface_for(d.address))
}

/// The interface whose own network holds `addr` (IPv4 or IPv6); never a tunnel.
pub fn iface_for(addr: IpAddr) -> Option<String> {
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, freed below; each entry's addresses are read by their family.
    if unsafe { libc::getifaddrs(&mut list) } != 0 {
        return None;
    }
    let mut found = None;
    let mut at = list;
    while !at.is_null() && found.is_none() {
        let i = unsafe { &*at };
        at = i.ifa_next;
        let (Some(a), Some(m)) = (unsafe { sockaddr_ip(i.ifa_addr) }, unsafe {
            sockaddr_ip(i.ifa_netmask)
        }) else {
            continue;
        };
        let same = match (addr, a, m) {
            (IpAddr::V4(x), IpAddr::V4(a), IpAddr::V4(m)) => {
                u32::from(x) & u32::from(m) == u32::from(a) & u32::from(m)
            }
            (IpAddr::V6(x), IpAddr::V6(a), IpAddr::V6(m)) => {
                u128::from(x) & u128::from(m) == u128::from(a) & u128::from(m)
            }
            _ => false,
        };
        if same {
            let name = unsafe { std::ffi::CStr::from_ptr(i.ifa_name) }
                .to_string_lossy()
                .into_owned();
            if !crate::is_tunnel(&name) {
                found = Some(name);
            }
        }
    }
    unsafe { libc::freeifaddrs(list) };
    found
}

/// SAFETY: `sa` is null or a sockaddr of its own `sa_family`'s size.
unsafe fn sockaddr_ip(sa: *const libc::sockaddr) -> Option<IpAddr> {
    if sa.is_null() {
        return None;
    }
    match (*sa).sa_family as i32 {
        libc::AF_INET => {
            let v = &*(sa as *const libc::sockaddr_in);
            Some(IpAddr::from(u32::from_be(v.sin_addr.s_addr).to_be_bytes()))
        }
        libc::AF_INET6 => {
            let v = &*(sa as *const libc::sockaddr_in6);
            Some(IpAddr::from(v.sin6_addr.s6_addr))
        }
        _ => None,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Control {
    Dlna {
        av_transport: String,
        /// The service type as announced (AVTransport:1 or :2): SOAP actions are named with it.
        av_type: String,
        rendering: Option<(String, String)>,
        /// What it says it plays (ConnectionManager's GetProtocolInfo Sink), empty when it said nothing.
        sink: Vec<String>,
    },
    Cast,
    /// A Google Cast device without a screen: a speaker, or a speaker group (`group`, its own `_googlecast` entry
    /// at its leader's address). This computer's sound only.
    CastSpeaker {
        group: bool,
    },
    /// Its announcements, merged: `_airplay._tcp` and `_raop._tcp` come apart.
    AirPlay(crate::airplay::Info),
    /// MS-MICE: told on TCP 7250 to connect to our RTSP port.
    Mice,
}

// ---------- one list ----------

/// One way to reach a TV, as the list is built from: Luch receivers and devices alike.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    pub model: String,
    pub address: String,
    pub ifname: String,
    pub port: u16,
    /// What can be done over this way: the kind's, or what the AirPlay device announces.
    pub can: Vec<&'static str>,
    /// False for a device without a screen (an AirPlay speaker, a HomePod, an AirPort): sound only.
    pub screen: bool,
    /// It plays media worse than any other way of the TV: AirPlay 1's `/play` on a device of the old way, which tells
    /// nothing of what plays (XGIMI's). Taken for them only where the TV has no other way, or when named by hand.
    pub media_last: bool,
    /// A Wi-Fi Direct peer that answered without a WFD IE: maybe a screen (p2p/sightings.rs). Marked in `Devices`.
    pub possible: bool,
}

impl From<&Device> for Entry {
    fn from(d: &Device) -> Entry {
        Entry {
            kind: d.kind,
            id: d.id.clone(),
            name: d.name.clone(),
            model: d.model.clone(),
            address: d.address.to_string(),
            ifname: String::new(),
            port: d.port,
            can: match &d.control {
                Control::AirPlay(info) if info.speaker(&d.model) => info
                    .can()
                    .into_iter()
                    .filter(|c| !["mirror", "media", "photo"].contains(c))
                    .collect(),
                // Slides are mirrored to it as stills: wherever its screen can be shown.
                Control::AirPlay(info) => {
                    let mut can = info.can();
                    if can.contains(&"mirror") {
                        can.insert(
                            can.iter().position(|c| *c == "audio").unwrap_or(can.len()),
                            "doc",
                        );
                    }
                    can
                }
                Control::CastSpeaker { .. } => vec!["audio", "volume"],
                // A renderer of sound alone: music files and this computer's sound.
                Control::Dlna { sink, .. } if live::sink_is_speaker(sink) => {
                    vec!["media", "volume", "audio"]
                }
                _ => d.kind.can().to_vec(),
            },
            screen: match &d.control {
                Control::AirPlay(info) => !info.speaker(&d.model),
                Control::CastSpeaker { .. } => false,
                Control::Dlna { sink, .. } => !live::sink_is_speaker(sink),
                _ => true,
            },
            media_last: matches!(&d.control, Control::AirPlay(info) if info.web_port().is_some()),
            possible: false,
        }
    }
}

/// Where a way stands among a TV's ways, for naming its row: the kind's order, an AirPlay device that plays no links,
/// or plays them only by AirPlay 1 telling nothing back (`media_last`), after DLNA (a TV whose AirPlay only mirrors
/// plays links best over DLNA still), Miracast last.
fn rank(e: &Entry) -> u8 {
    match e.kind {
        Kind::AirPlay if !e.can.contains(&"media") || e.media_last => Kind::Dlna as u8 + 1,
        Kind::Miracast => Kind::Miracast as u8 + 1,
        k => k as u8,
    }
}

impl Entry {
    /// A Miracast way over Wi-Fi Direct (p2p/), as against MS-MICE on the LAN: two ways of one kind.
    pub fn over_p2p(&self) -> bool {
        self.kind == Kind::Miracast && crate::p2p::sightings::p2p_mac(&self.id).is_some()
    }
}

/// A TV with every way to reach it, best first; `ways[0]` names the row.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub ways: Vec<Entry>,
}

/// Puts the ways that lead to one TV together: the same address, each kind once (two Chromecasts at one address are
/// a TV and a speaker group, two rows). Miracast counts twice: MS-MICE, then Wi-Fi Direct, which takes the radio
/// off its network and so comes second. Groups come in a stable order, by name.
pub fn group(entries: impl IntoIterator<Item = Entry>) -> Vec<Group> {
    let mut all: Vec<Entry> = entries.into_iter().collect();
    // Each kind once, Miracast over Wi-Fi Direct apart from MS-MICE.
    let kind = |e: &Entry| (e.kind, e.over_p2p());
    all.sort_by(|a, b| (rank(a), kind(a), &a.id).cmp(&(rank(b), kind(b), &b.id)));
    let mut groups: Vec<Group> = Vec::new();
    for e in all {
        // A Cast speaker group is announced from its leader's address: a row of its own, never a way to that device.
        match groups.iter_mut().find(|g| {
            !cast_group(&e)
                && !cast_group(&g.ways[0])
                && g.ways[0].address == e.address
                && g.ways.iter().all(|w| kind(w) != kind(&e))
        }) {
            Some(g) => g.ways.push(e),
            None => groups.push(Group { ways: vec![e] }),
        }
    }
    groups.sort_by(|a, b| (&a.ways[0].name, &a.ways[0].id).cmp(&(&b.ways[0].name, &b.ways[0].id)));
    groups
}

/// A Google Cast speaker group's entry.
fn cast_group(e: &Entry) -> bool {
    e.kind == Kind::Cast && e.model == live::CAST_GROUP_MODEL
}

/// About how far behind this computer a way plays its sound alone (ms), for a way of seconds: a Cast speaker
/// through Cast Streaming, a Cast group or a DLNA renderer through a live HTTP stream (tv/live.rs). None for the
/// rest (Luch's own, a Cast TV mirroring, AirPlay at its own delay).
pub fn sound_ms(e: &Entry) -> Option<u32> {
    if !e.can.contains(&"audio") {
        return None;
    }
    match e.kind {
        Kind::Cast if cast_group(e) || live::without_cast_streaming(&e.id) => {
            Some(live::CAST_HTTP_MS)
        }
        Kind::Cast if !e.screen => Some(live::CAST_STREAM_MS),
        Kind::Dlna => Some(live::DLNA_MS),
        _ => None,
    }
}

/// About how late a way shows this screen (ms), for a way of seconds: DLNA's live MPEG-TS (live_ts.rs). None for
/// the rest, and for a way that shows no screen.
pub fn screen_ms(e: &Entry) -> Option<u32> {
    (e.kind == Kind::Dlna && e.can.contains(&"mirror")).then_some(live_ts::SCREEN_MS)
}

/// The way to use for a row id: the best that does `need` ("media", "mirror"; `RANKING`), or the one of kind
/// `forced`. None when the id names no row, or the TV has no such way.
pub fn pick<'a>(
    groups: &'a [Group],
    id: &str,
    forced: Option<Kind>,
    need: &str,
) -> Option<&'a Entry> {
    let g = groups.iter().find(|g| g.ways.iter().any(|w| w.id == id))?;
    match forced {
        Some(k) => g.ways.iter().find(|w| w.kind == k),
        None => best_for(g, need),
    }
}

/// The TV's best way that does `need`, by `RANKING`: one whose own `can` has it (an AirPlay speaker shows no screen);
/// "audio" is done by every way that mirrors, and by AirPlay's sound. A way that plays media last (`media_last`)
/// is taken for them only when no other way does.
pub fn best_for<'a>(g: &'a Group, need: &str) -> Option<&'a Entry> {
    let order = RANKING
        .iter()
        .find(|(n, _)| *n == need)
        .map_or(&[][..], |(_, o)| *o);
    let last = |w: &Entry| need == "media" && w.media_last;
    let by = |late: bool| {
        order.iter().find_map(|k| {
            g.ways
                .iter()
                .find(|w| w.kind == *k && does(w, need) && last(w) == late)
        })
    };
    by(false).or_else(|| by(true))
}

/// Whether a way does `need`: its kind is ranked for it and its `can` says so; for this computer's sound alone a way
/// that mirrors does it too (Luch and Cast Streaming send the sound without the picture; Miracast does not).
fn does(w: &Entry, need: &str) -> bool {
    let ranked = RANKING
        .iter()
        .any(|(n, kinds)| *n == need && kinds.contains(&w.kind));
    ranked && (w.can.contains(&need) || (need == "audio" && w.can.contains(&"mirror")))
}

/// The way `Mirror(id)` takes for `need` ("mirror", or "audio" for this computer's sound alone): a way named by its
/// own id (one of `transports`, chosen by hand) when it does that, otherwise the TV's best way that does.
pub fn mirror_way<'a>(g: &'a Group, id: &str, need: &str) -> Option<&'a Entry> {
    g.ways
        .iter()
        .skip(1)
        .find(|w| w.id == id && does(w, need))
        .or_else(|| best_for(g, need))
}

/// A row of `Devices`: what a front-end needs to show the TV and offer what it can do: what its best way can, and
/// "audio" when another way (AirPlay) takes this computer's sound.
pub fn describe(g: &Group) -> Value {
    let best = &g.ways[0];
    let mut can: Vec<&str> = best.can.clone();
    // Another way's sound, and its screen when the best way shows none (a DLNA or Cast TV that mirrors over AirPlay).
    for extra in ["mirror", "audio"] {
        if !can.contains(&extra) && g.ways.iter().any(|w| w.can.contains(&extra)) {
            can.push(extra);
        }
    }
    let mut row = json!({
        "id": best.id,
        "name": best.name,
        "model": best.model,
        "address": best.address,
        "kind": best.kind.as_str(),
        "can": can,
        // The way mirroring takes here, when it is another than the row's own (a DLNA TV that is a Miracast sink too).
        "mirror": best_for(g, "mirror").map(|w| w.kind.as_str()),
        "control_ms": best.kind.control_ms(),
        "transports": g.ways.iter().map(way).collect::<Vec<_>>(),
    });
    // A speaker's row says it has no screen (pickers show it as one); a TV's says nothing.
    if g.ways.iter().all(|w| !w.screen) {
        row["screen"] = json!(false);
    }
    // How late its screen shows, when that is seconds (DLNA's live MPEG-TS, its only way that mirrors): the
    // front-ends mark it slow wherever they offer it.
    if let Some(ms) = best_for(g, "mirror").and_then(screen_ms) {
        row["screen_ms"] = json!(ms);
    }
    // How far behind its sound alone plays, when that is seconds (the front-ends say it next to "Sound only").
    if let Some(ms) = best_for(g, "audio").and_then(sound_ms) {
        row["sound_ms"] = json!(ms);
    }
    if cast_group(best) {
        row["group"] = json!(true);
    }
    // Maybe a screen (it answered without a WFD IE): the front-ends list it under the Miracast search, marked.
    if g.ways.iter().all(|w| w.possible) {
        row["possible"] = json!(true);
    }
    row
}

/// One way to a TV as `Devices` lists it: enough for a front-end to show it and say what it would do when picked
/// by hand ("Other ways…").
fn way(w: &Entry) -> Value {
    let mut v = json!({"kind": w.kind.as_str(), "id": w.id, "can": w.can, "control_ms": w.kind.control_ms()});
    // Miracast over the LAN (MS-MICE) is a way of its own to the front-ends: the Wi-Fi stays connected.
    if w.kind == Kind::Miracast && !w.over_p2p() {
        v["via"] = json!("mice");
    }
    if let Some(ms) = sound_ms(w) {
        v["sound_ms"] = json!(ms);
    }
    if let Some(ms) = screen_ms(w) {
        v["screen_ms"] = json!(ms);
    }
    v
}

/// What `Capabilities` says of a TV that has no Luch welcome: its kind and modes, as a welcome would ("mirror"
/// and "audio", sound only, where it mirrors).
pub fn capabilities(d: &Device) -> Value {
    let mut modes: Vec<&str> = Entry::from(d)
        .can
        .into_iter()
        .filter(|c| ["mirror", "media", "photo", "audio"].contains(c))
        .collect();
    if modes.contains(&"mirror") && !modes.contains(&"audio") {
        modes.push("audio");
    }
    json!({"kind": d.kind.as_str(), "modes": modes, "name": d.name, "model": d.model})
}

// ---------- what to play ----------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sub {
    pub url: String,
    pub mime: String,
    pub lang: String,
}

/// One thing for a TV to play or show, from the message `cast::build` makes for a Luch receiver.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Media {
    pub url: String,
    pub mime: String,
    pub title: String,
    pub start: f64,
    pub paused: bool,
    pub poster: Option<String>,
    pub subs: Vec<Sub>,
    /// A picture rather than something that plays.
    pub photo: bool,
    /// Served by luchd (a local file or relayed), so byte ranges work; otherwise the TV fetches a site itself.
    pub ours: bool,
    /// An HLS playlist of fMP4 pieces (a conversion, conv.rs): Cast's receiver is told so, it assumes MPEG-TS.
    pub fmp4: bool,
}

impl Media {
    /// The first (best) source of a `media` message, or the picture of a `photo` one to show first (all of them:
    /// `album::from_message`). A document is shown as pictures of its pages (main.rs `slides_to_tv`); the TV's apps
    /// are Luch's alone.
    pub fn from_message(m: &Value) -> Result<Media, String> {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match m["t"].as_str() {
            Some("media") => Ok(Media {
                url: s(&m["src"][0]["url"]),
                mime: s(&m["src"][0]["mime"]),
                title: s(&m["title"]),
                start: m["start"].as_f64().unwrap_or(0.0),
                paused: m["paused"].as_bool().unwrap_or(false),
                poster: m["poster"].as_str().map(String::from),
                subs: m["subs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|x| Sub {
                        url: s(&x["url"]),
                        mime: s(&x["mime"]),
                        lang: s(&x["lang"]),
                    })
                    .collect(),
                photo: false,
                ours: m["via"] == "sender",
                fmp4: false,
            }),
            Some("photo") => album::from_message(m).map(|a| a.items[a.index].clone()),
            Some("doc") => Err("a document goes to this TV as pictures of its pages".into()),
            Some("open_app") => {
                Err("this TV cannot open YouTube from here: only a Luch receiver can".into())
            }
            _ => Err("nothing this TV can play".into()),
        }
    }
}

// ---------- a session ----------

/// What a session is asked: a `media_cmd` (without "t"), a Luch `volume` message, to end (the TV stops), or to
/// leave (something newer plays there now: the TV is left alone).
#[derive(Debug)]
pub enum Ask {
    Cmd(Value),
    Volume(Value),
    Stop,
    Leave,
}

type Reply = oneshot::Sender<Result<Value, String>>;

/// A TV playing something for us. Its task reports `media_state`s and ends with a `stopped` one.
#[derive(Clone)]
pub struct Session {
    asks: mpsc::Sender<(Ask, Reply)>,
    state: watch::Receiver<Value>,
}

impl Session {
    pub async fn ask(&self, a: Ask) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        self.asks
            .send((a, tx))
            .await
            .map_err(|_| "the TV is no longer playing".to_string())?;
        tokio::time::timeout(Duration::from_secs(10), rx)
            .await
            .map_err(|_| "the TV did not answer".to_string())?
            .map_err(|_| "the TV is no longer playing".to_string())?
    }

    pub fn state(&self) -> Value {
        self.state.borrow().clone()
    }

    /// Its states as they change.
    pub fn watch(&self) -> watch::Receiver<Value> {
        self.state.clone()
    }

    pub fn ended(&self) -> bool {
        self.asks.is_closed()
    }

    /// Whether both handles are the one session.
    pub fn same(&self, other: &Session) -> bool {
        self.asks.same_channel(&other.asks)
    }
}

/// The ends a transport's task works with: asks to answer, states to tell.
pub struct Ends {
    pub asks: mpsc::Receiver<(Ask, Reply)>,
    pub tell: Teller,
}

pub fn session() -> (Session, Ends, mpsc::UnboundedReceiver<Value>) {
    let (atx, arx) = mpsc::channel(8);
    let (wtx, wrx) = watch::channel(json!({}));
    let (stx, srx) = mpsc::unbounded_channel();
    (
        Session {
            asks: atx,
            state: wrx,
        },
        Ends {
            asks: arx,
            tell: Teller {
                watch: wtx,
                out: stx,
                last: json!({}),
                last_sent: None,
                asked: None,
                force: false,
                extra: serde_json::Map::new(),
            },
        },
        srx,
    )
}

/// Tells states as Luch receivers do (PROTOCOL.md 4b): on every change of state or rate, on a jump of the position
/// (a seek), and every 5 s while playing; `by` says whether our ask or the TV's own remote caused it.
pub struct Teller {
    watch: watch::Sender<Value>,
    out: mpsc::UnboundedSender<Value>,
    last: Value,
    last_sent: Option<Instant>,
    asked: Option<Instant>,
    force: bool,
    /// Told with every state from now on: `tracks` and `sel`, a photo's `photo_index` and `photos`.
    extra: serde_json::Map<String, Value>,
}

impl Teller {
    /// Adds `k` to every state told from now on (Null removes it); the next state is told even if the same.
    pub fn with(&mut self, k: &str, v: Value) {
        if v.is_null() {
            self.extra.remove(k);
        } else {
            self.extra.insert(k.to_string(), v);
        }
        self.force = true;
    }

    /// Tells the last state again now, with what `with` added since (a choice made that the TV does not echo).
    pub fn again(&mut self) {
        let Some(state) = self.last["state"].as_str().map(String::from) else {
            return;
        };
        if state == "stopped" {
            return;
        }
        self.force = true;
        let (pos, dur, rate) = (
            self.last["pos"].as_f64().unwrap_or(0.0),
            self.last["dur"].as_f64(),
            self.last["rate"].as_f64().unwrap_or(0.0),
        );
        self.tell(&state, pos, dur, rate);
    }

    /// We just asked the TV something: the next state is told even if it looks the same (a short seek, "do":
    /// "state"), and what follows is "by" the sender.
    pub fn asked(&mut self) {
        self.asked = Some(Instant::now());
        self.force = true;
    }

    /// The TV's state now: "loading", "playing", "paused", "ended" or "error", where it is and how long it is.
    pub fn tell(&mut self, state: &str, pos: f64, dur: Option<f64>, rate: f64) {
        let pos = (pos * 10.0).round() / 10.0;
        let since = self.last_sent.map(|t| t.elapsed().as_secs_f64());
        let was = self.last["state"].as_str().unwrap_or("");
        let expected = match (was, since) {
            ("playing", Some(s)) => {
                self.last["pos"].as_f64().unwrap_or(0.0)
                    + s * self.last["rate"].as_f64().unwrap_or(1.0)
            }
            _ => self.last["pos"].as_f64().unwrap_or(0.0),
        };
        let changed = was != state
            || self.last["rate"].as_f64() != Some(rate)
            || (pos - expected).abs() > 2.5
            || self.last["dur"].as_f64() != dur;
        let due = self.force || (state == "playing" && since.is_none_or(|s| s >= 5.0));
        if !changed && !due {
            return;
        }
        let by = if self
            .asked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(3))
        {
            "sender"
        } else {
            "receiver"
        };
        let mut v = json!({"t": "media_state", "state": state, "pos": pos, "dur": dur, "rate": rate,
                       "live": dur.is_none() && !matches!(state, "loading" | "error"), "by": by});
        for (k, x) in &self.extra {
            v[k] = x.clone();
        }
        self.send(v);
    }

    /// The end: `reason` "ended" (played to the end), "sender" (StopCast), "receiver" (stopped on the TV),
    /// "replaced" (something else plays there now), "gone" (the TV went away) or "error" (it could not play this
    /// computer's sound, its words the `detail`: `stopped_because`).
    pub fn stopped(&mut self, reason: &str) {
        self.send(json!({"t": "media_state", "state": "stopped", "reason": reason}));
    }

    /// The end, with what the TV said of it in words (`detail`), when it said anything.
    pub fn stopped_because(&mut self, reason: &str, detail: &str) {
        if detail.is_empty() {
            return self.stopped(reason);
        }
        self.send(
            json!({"t": "media_state", "state": "stopped", "reason": reason, "detail": detail}),
        );
    }

    /// Tells a state as it is: a session in front of another passes that one's states on (album.rs).
    pub fn pass(&mut self, v: Value) {
        self.send(v);
    }

    pub fn error(&mut self, detail: &str) {
        self.send(json!({"t": "media_state", "state": "error", "detail": detail}));
    }

    fn send(&mut self, v: Value) {
        self.force = false;
        self.last = v.clone();
        self.last_sent = Some(Instant::now());
        let _ = self.watch.send(v.clone());
        let _ = self.out.send(v);
    }
}

/// Starts playing `m` on `d`; returns once the TV has taken it, with the session and its states.
pub async fn play(
    d: &Device,
    m: Media,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    match &d.control {
        Control::Dlna { .. } => dlna::play(d, m, http).await,
        Control::Cast | Control::CastSpeaker { .. } => castv2::play(d, m).await,
        // Its pairing is luchd's (main.rs `cast_to_tv`): it never comes here.
        Control::AirPlay(_) => Err(format!(
            "{}: an AirPlay device plays links through its pairing",
            d.name
        )),
        Control::Mice => {
            Err("a Miracast sink shows only a mirrored screen: Mirror it instead".into())
        }
    }
}

/// Shows the pictures of `a` on `d` one at a time (album.rs); returns once the TV shows the first, with the session
/// and its states.
pub async fn show_photos(
    d: &Device,
    a: album::Album,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    match &d.control {
        Control::Dlna { .. } => dlna::show_photos(d, a, http).await,
        Control::Cast => castv2::show_photos(d, a).await,
        Control::CastSpeaker { .. } => Err(format!("{} is a speaker: it has no screen", d.name)),
        // Mirrored as stills through its pairing (main.rs `cast_to_tv`): it never comes here.
        Control::AirPlay(_) => Err(format!(
            "{}: an AirPlay device shows pictures through its pairing",
            d.name
        )),
        Control::Mice => {
            Err("a Miracast sink shows only a mirrored screen: Mirror it instead".into())
        }
    }
}

/// The address of this machine the TV reaches: the source the routing table picks for it.
pub fn local_for(tv: IpAddr) -> std::io::Result<IpAddr> {
    let s = std::net::UdpSocket::bind(if tv.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" })?;
    s.connect((tv, 9))?;
    Ok(s.local_addr()?.ip())
}

/// The TVs found so far and what they play for us; shared by the D-Bus object and the discovery tasks.
#[derive(Default)]
pub struct Tvs {
    devices: Mutex<HashMap<String, (Device, Instant)>>,
    sessions: tokio::sync::Mutex<HashMap<String, Session>>,
    pub refresh: Notify,
    /// AirPlay announcements (the id their announcement makes, RAOP or not) known from our own mDNS listener alone
    /// (mdns_own.rs), not from Avahi.
    own: Mutex<std::collections::HashSet<(String, bool)>>,
    /// Asks our own mDNS listener to ask the LAN again.
    pub ask_mdns: Notify,
}

/// A device not seen again for this long is gone (SSDP has no reliable bye; Avahi tells removals itself).
const FORGET_AFTER: Duration = Duration::from_secs(200);

impl Tvs {
    pub fn new() -> Arc<Tvs> {
        Arc::new(Tvs::default())
    }

    /// Notes a device; true when it is new or changed. An AirPlay device's announcements add up.
    pub fn saw(&self, mut d: Device) -> bool {
        let mut all = self.devices.lock().unwrap();
        let mut merged = None;
        if let Control::AirPlay(new) = &mut d.control {
            // An announcement without a device id joins the device at its address; the one with the id takes
            // over what was known by the address alone.
            let by_address = |all: &HashMap<String, (Device, Instant)>, id_known: bool| {
                all.iter()
                    .find(|(id, (o, _))| {
                        o.kind == Kind::AirPlay
                            && o.address == d.address
                            && crate::airplay::at(id).is_some() != id_known
                    })
                    .map(|(id, _)| id.clone())
            };
            if crate::airplay::at(&d.id).is_some() {
                if let Some(id) = by_address(&all, true) {
                    d.id = id;
                }
            } else if let Some(at) = by_address(&all, false) {
                if let Some((
                    Device {
                        control: Control::AirPlay(had),
                        name,
                        ..
                    },
                    _,
                )) = all.remove(&at)
                {
                    let mut info = had;
                    info.merge(new);
                    *new = info;
                    // The `_airplay._tcp` instance is the device's own name; `_raop._tcp`'s has its MAC before it.
                    d.name = name;
                }
            }
        }
        // A renderer whose GetProtocolInfo failed this time keeps what it said before: a speaker stays one.
        if let Control::Dlna { sink, .. } = &mut d.control {
            if sink.is_empty() {
                if let Some((
                    Device {
                        control: Control::Dlna { sink: had, .. },
                        ..
                    },
                    _,
                )) = all.get(&d.id)
                {
                    sink.clone_from(had);
                }
            }
        }
        if let Control::AirPlay(new) = &d.control {
            if let Some((
                Device {
                    control: Control::AirPlay(had),
                    ..
                },
                _,
            )) = all.get(&d.id)
            {
                let mut info = had.clone();
                info.merge(new);
                merged = Some(info);
            }
        }
        if let Some(info) = merged {
            d.port = info.way().map_or(d.port, |(_, p, _)| p);
            d.control = Control::AirPlay(info);
        }
        let new = all.get(&d.id).is_none_or(|(old, _)| old != &d);
        if new {
            eprintln!(
                "[luchd] found {}: {} ({}) at {}",
                d.kind.as_str(),
                d.name,
                d.model,
                d.address
            );
        }
        all.insert(d.id.clone(), (d, Instant::now()));
        new
    }

    pub fn remove(&self, id: &str) -> bool {
        self.devices.lock().unwrap().remove(id).is_some()
    }

    /// The id an AirPlay device known by `id` goes by now: known by its address when it was announced, it may have
    /// been named by its MAC since.
    fn airplay_id(all: &HashMap<String, (Device, Instant)>, id: &str) -> String {
        match crate::airplay::at(id) {
            Some(addr) if !all.contains_key(id) => all
                .iter()
                .find(|(_, (d, _))| d.kind == Kind::AirPlay && d.address == addr)
                .map_or(id.to_string(), |(id, _)| id.clone()),
            _ => id.to_string(),
        }
    }

    /// Avahi tells an AirPlay announcement (`raop`: `_raop._tcp`): from now on it is Avahi's, whatever our own
    /// listener hears.
    pub fn avahi_saw(&self, id: &str, raop: bool) {
        self.own.lock().unwrap().remove(&(id.to_string(), raop));
    }

    /// An AirPlay announcement our own mDNS listener heard: noted like Avahi's unless Avahi already has it. True when
    /// the list changed.
    pub fn saw_own(&self, d: Device, raop: bool) -> bool {
        let mut own = self.own.lock().unwrap();
        let k = (d.id.clone(), raop);
        if !own.contains(&k) {
            let all = self.devices.lock().unwrap();
            let avahis = all.get(&Self::airplay_id(&all, &d.id)).is_some_and(|(o, _)| {
                matches!(&o.control, Control::AirPlay(i) if if raop { i.raop.is_some() } else { i.ap2.is_some() })
            });
            if avahis {
                return false;
            }
        }
        own.insert(k);
        drop(own);
        self.saw(d)
    }

    /// An announcement our own listener heard ran out or said goodbye: it goes unless it is Avahi's.
    pub fn forget_own(&self, id: &str, raop: bool) -> bool {
        if !self.own.lock().unwrap().remove(&(id.to_string(), raop)) {
            return false;
        }
        self.remove_airplay(id, raop)
    }

    /// One of an AirPlay device's announcements went away (`raop`: `_raop._tcp`, else `_airplay._tcp`); the device
    /// goes with the last one. True when the list changed.
    pub fn remove_airplay(&self, id: &str, raop: bool) -> bool {
        let mut all = self.devices.lock().unwrap();
        let id = Self::airplay_id(&all, id);
        let id = id.as_str();
        let Some((d, _)) = all.get_mut(id) else {
            return false;
        };
        if let Control::AirPlay(info) = &mut d.control {
            if raop {
                info.raop = None;
            } else {
                info.ap2 = None;
            }
            if info.ap2.is_some() || info.raop.is_some() {
                return false;
            }
        }
        all.remove(id);
        true
    }

    /// Forgets devices of `kind` not seen for a while; true when any went.
    pub fn prune(&self, kind: Kind) -> bool {
        let mut all = self.devices.lock().unwrap();
        let before = all.len();
        all.retain(|_, (d, seen)| d.kind != kind || seen.elapsed() < FORGET_AFTER);
        all.len() != before
    }

    pub fn device(&self, id: &str) -> Option<Device> {
        self.devices.lock().unwrap().get(id).map(|(d, _)| d.clone())
    }

    pub fn devices(&self) -> Vec<Device> {
        self.devices
            .lock()
            .unwrap()
            .values()
            .map(|(d, _)| d.clone())
            .collect()
    }

    /// `s` plays for `row` now; one that played there before leaves the TV to it.
    pub async fn start(&self, row: &str, s: Session) {
        let old = self.sessions.lock().await.insert(row.to_string(), s);
        if let Some(old) = old {
            let _ = old.ask(Ask::Leave).await;
        }
    }

    /// Whether anything still plays for us on a TV without Luch.
    pub async fn busy(&self) -> bool {
        self.sessions.lock().await.values().any(|s| !s.ended())
    }

    /// The rows something plays for right now.
    pub async fn playing(&self) -> Vec<String> {
        let all = self.sessions.lock().await;
        all.iter()
            .filter(|(_, s)| !s.ended() && crate::plays(&s.state()))
            .map(|(row, _)| row.clone())
            .collect()
    }

    /// The session playing for row `row`, if one still runs.
    pub async fn with<R>(&self, row: &str, f: impl FnOnce(&Session) -> R) -> Option<R> {
        let mut all = self.sessions.lock().await;
        if all.get(row).is_some_and(Session::ended) {
            all.remove(row);
        }
        all.get(row).map(f)
    }

    /// Asks the session playing for `row`; None when nothing plays there for us.
    pub async fn ask(&self, row: &str, a: Ask) -> Option<Result<Value, String>> {
        let s = self
            .sessions
            .lock()
            .await
            .get(row)
            .filter(|s| !s.ended())
            .cloned()?;
        Some(s.ask(a).await)
    }

    pub async fn stop(&self, row: &str) -> Option<Result<Value, String>> {
        let r = self.ask(row, Ask::Stop).await;
        self.sessions.lock().await.remove(row);
        r
    }
}

/// Keeps finding DLNA renderers: a search at start, every minute and on `refresh`.
pub async fn search_renderers(
    tvs: Arc<Tvs>,
    target: ssdp::Target,
    on_change: impl Fn() + Send + Sync,
) {
    let http = reqwest::Client::new();
    loop {
        let mut changed = false;
        match ssdp::search(target, Duration::from_secs(2)).await {
            Ok(answers) => {
                for a in answers {
                    match ssdp::describe(&http, &a.location).await {
                        Ok(Some(d)) => changed |= tvs.saw(d),
                        Ok(None) => {}
                        Err(e) => eprintln!("[luchd] renderer {}: {e}", a.location),
                    }
                }
            }
            Err(e) => eprintln!("[luchd] SSDP search failed: {e}"),
        }
        changed |= tvs.prune(Kind::Dlna);
        if changed {
            on_change();
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(60)) => {}
            _ = tvs.refresh.notified() => {}
        }
    }
}

/// "H:MM:SS", the time format of AVTransport.
pub fn hms(t: f64) -> String {
    let t = t.max(0.0) as u64;
    format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60)
}

/// "H+:MM:SS[.F+]" (also "MM:SS", fractions as decimals or "F0/F1") in seconds; None for "NOT_IMPLEMENTED" or "".
pub fn parse_hms(s: &str) -> Option<f64> {
    let s = s.trim();
    let (whole, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut t = 0.0;
    for part in whole.split(':') {
        t = t * 60.0 + part.parse::<u64>().ok()? as f64;
    }
    let f = match frac.split_once('/') {
        Some((a, b)) => a.parse::<f64>().ok()? / b.parse::<f64>().ok().filter(|b| *b > 0.0)?,
        None if frac.is_empty() => 0.0,
        None => format!("0.{frac}").parse().ok()?,
    };
    Some(t + f)
}
