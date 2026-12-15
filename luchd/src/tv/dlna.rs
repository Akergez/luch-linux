//! DLNA/UPnP AV MediaRenderer: SOAP to its AVTransport (SetAVTransportURI, Play, Pause, Seek, Stop, and
//! GetTransportInfo/GetPositionInfo polled once a second for the state) and RenderingControl (volume).
//! Subtitles go the ways TVs read them: a second `res`, Samsung's `sec:CaptionInfoEx` (with the `CaptionInfo.sec`
//! header on the video, see `prepare`) and `pv:subtitleFileUri`.

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::{
    album::{Album, Turn},
    hms, parse_hms, session, xml, Ask, Control, Device, Ends, Media, Session,
};
use crate::cast;

const POLL: Duration = Duration::from_secs(1);
/// How long a TV may take from Play to playing before it counts as failed.
const START_WITHIN: Duration = Duration::from_secs(25);
/// PLAYING without a duration for this long: a live stream.
const LIVE_AFTER: Duration = Duration::from_secs(4);
/// One press of a volume key, in the 0..100 of RenderingControl.
const VOLUME_STEP: i64 = 5;

/// A SOAP endpoint of one service.
#[derive(Clone)]
pub struct Soap {
    http: reqwest::Client,
    url: String,
    ty: String,
}

/// The SOAP request for `action` of service type `ty`, as UDA 1.1 section 3.2.1 spells it.
pub fn envelope(ty: &str, action: &str, args: &[(&str, &str)]) -> String {
    let mut a = String::new();
    for (k, v) in args {
        a.push_str(&format!("<{k}>{}</{k}>", xml::escape(v)));
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body><u:{action} xmlns:u=\"{ty}\">{a}</u:{action}>\
         </s:Body></s:Envelope>\r\n"
    )
}

impl Soap {
    pub fn new(http: &reqwest::Client, url: &str, ty: &str) -> Soap {
        Soap {
            http: http.clone(),
            url: url.to_string(),
            ty: ty.to_string(),
        }
    }

    /// Calls `action`; the response body, or the UPnP error (code and description) as text.
    pub async fn call(&self, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
        let res = self
            .http
            .post(&self.url)
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header("SOAPAction", format!("\"{}#{action}\"", self.ty))
            .body(envelope(&self.ty, action, args))
            .timeout(Duration::from_secs(5))
            .send()
            .await
            .map_err(|e| format!("{action}: {e}"))?;
        let ok = res.status().is_success();
        let status = res.status().as_u16();
        let body = res.text().await.map_err(|e| format!("{action}: {e}"))?;
        if ok {
            return Ok(body);
        }
        Err(
            match (
                xml::text(&body, "errorCode"),
                xml::text(&body, "errorDescription"),
            ) {
                (Some(c), Some(d)) => format!("{action}: UPnP error {c} ({d})"),
                (Some(c), None) => format!("{action}: UPnP error {c}"),
                _ => format!("{action}: HTTP {status}"),
            },
        )
    }
}

/// How a DLNA sink names HLS among its `http-get` entries, in its own spelling folded to lower case: Apple's name
/// first, then application/x-mpegurl, then any other x-mpegurl; an audio/ one only for a playlist without a picture
/// (`video` false), since a TV takes an audio/ item for music.
pub fn hls_name(sink: &[String], video: bool) -> Option<String> {
    let names: Vec<String> = sink
        .iter()
        .filter_map(|e| {
            let mut f = e.split(':');
            (f.next()? == "http-get").then_some(())?;
            f.nth(1).map(str::to_ascii_lowercase)
        })
        .filter(|m| m.ends_with("mpegurl") && (!video || !m.starts_with("audio/")))
        .collect();
    ["application/vnd.apple.mpegurl", "application/x-mpegurl"]
        .iter()
        .find_map(|want| names.iter().find(|m| m == want))
        .or(names.first())
        .cloned()
}

/// The DIDL-Lite that describes `m` in SetAVTransportURI: title, class, the protocolInfo TVs check before playing,
/// and the subtitles.
pub fn didl(m: &Media) -> String {
    let mime = if m.mime.is_empty() {
        if m.photo {
            "image/jpeg"
        } else {
            "video/mp4"
        }
    } else {
        &m.mime
    };
    let class = if m.photo {
        "object.item.imageItem.photo"
    } else if mime.starts_with("audio/") {
        "object.item.audioItem.musicTrack"
    } else {
        "object.item.videoItem"
    };
    let features = if m.photo {
        cast::DLNA_PHOTO
    } else if m.fmp4 {
        // A playlist converted here (PROTOCOL.md 4b): no byte seeks in it.
        cast::DLNA_MADE
    } else if m.ours {
        cast::DLNA_STREAM
    } else {
        "*"
    };
    let e = xml::escape;
    let mut item = format!(
        "<dc:title>{}</dc:title><upnp:class>{class}</upnp:class><res protocolInfo=\"http-get:*:{}:{features}\">{}</res>",
        e(if m.title.is_empty() { "Luch" } else { &m.title }),
        e(mime),
        e(&m.url)
    );
    if let Some(p) = &m.poster {
        item.push_str(&format!("<upnp:albumArtURI>{}</upnp:albumArtURI>", e(p)));
    }
    if let Some(s) = m.subs.first() {
        let ty = sub_type(s);
        item.push_str(&format!(
            "<res protocolInfo=\"http-get:*:{}:*\">{u}</res><sec:CaptionInfoEx sec:type=\"{ty}\">{u}</sec:CaptionInfoEx>\
             <pv:subtitleFileUri>{u}</pv:subtitleFileUri><pv:subtitleFileType>{ty}</pv:subtitleFileType>",
            e(if s.mime.is_empty() { "text/srt" } else { &s.mime }),
            u = e(&s.url)
        ));
    }
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\" xmlns:dlna=\"urn:schemas-dlna-org:metadata-1-0/\" \
         xmlns:sec=\"http://www.sec.co.kr/\" xmlns:pv=\"http://www.pv.com/pvns/\"><item id=\"luch\" parentID=\"0\" \
         restricted=\"1\">{item}</item></DIDL-Lite>"
    )
}

/// The DIDL-Lite of this computer's sound as a live stream (tv/live.rs): a music item whose protocolInfo names the
/// format as the renderer listed it, its DLNA profile, and no seeking.
pub fn didl_live(m: &Media, f: &super::live::Format) -> String {
    let e = xml::escape;
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\"><item id=\"luch\" parentID=\"0\" restricted=\"1\">\
         <dc:title>{}</dc:title><upnp:class>object.item.audioItem.musicTrack</upnp:class>\
         <res protocolInfo=\"http-get:*:{}:{}\">{}</res></item></DIDL-Lite>",
        e(if m.title.is_empty() { "Luch" } else { &m.title }),
        e(&f.mime),
        e(&f.dlna_features()),
        e(&m.url)
    )
}

/// The DIDL-Lite of this computer's screen as a live MPEG-TS (live_ts.rs): a video item without size or duration,
/// whose protocolInfo offers no seeking and names no DLNA profile (`live_ts::DLNA_LIVE`).
pub fn didl_screen(url: &str, title: &str) -> String {
    let e = xml::escape;
    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\" xmlns:dlna=\"urn:schemas-dlna-org:metadata-1-0/\">\
         <item id=\"luch-screen\" parentID=\"0\" restricted=\"1\"><dc:title>{}</dc:title>\
         <upnp:class>object.item.videoItem</upnp:class><res protocolInfo=\"http-get:*:{}:{}\">{}</res></item></DIDL-Lite>",
        e(if title.is_empty() { "Luch" } else { title }),
        super::live_ts::MIME,
        super::live_ts::DLNA_LIVE,
        e(url)
    )
}

fn sub_type(s: &super::Sub) -> &'static str {
    if s.mime.contains("vtt") {
        "vtt"
    } else if s.url.to_ascii_lowercase().ends_with(".ass") {
        "ass"
    } else {
        "srt"
    }
}

/// What the file server has to add for a DLNA TV: Samsung asks the video's response for `CaptionInfo.sec`, the
/// subtitles' link.
pub fn prepare(srv: &cast::Server, m: &Media) {
    if let Some(s) = m.subs.first() {
        srv.add_header(&m.url, "CaptionInfo.sec", &s.url);
    }
}

/// Starts `m` on the renderer; returns once it has taken the link and been told to play.
pub async fn play(
    d: &Device,
    m: Media,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let meta = didl(&m);
    play_with(d, m, meta, http, false).await
}

/// Starts this computer's sound on the renderer: `m` is the live stream's link, `f` its format.
pub async fn play_live(
    d: &Device,
    m: Media,
    f: &super::live::Format,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let meta = didl_live(&m, f);
    play_with(d, m, meta, http, true).await
}

/// Starts this computer's screen on the renderer: `url` is its live MPEG-TS (live_ts.rs). A TV that does not take it
/// (UPnP 714 and the like) says so in words (`live_ts::LIVE_REFUSED`, with what it answered), after its name.
pub async fn play_screen(
    d: &Device,
    url: &str,
    title: &str,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let m = Media {
        url: url.to_string(),
        mime: super::live_ts::MIME.into(),
        title: title.to_string(),
        ours: true,
        ..Default::default()
    };
    let meta = didl_screen(url, title);
    play_with(d, m, meta, http, true)
        .await
        .map_err(|e| format!("{} {} ({e})", d.name, super::live_ts::LIVE_REFUSED))
}

async fn play_with(
    d: &Device,
    m: Media,
    meta: String,
    http: &reqwest::Client,
    live: bool,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let Control::Dlna {
        av_transport,
        av_type,
        rendering,
        ..
    } = &d.control
    else {
        return Err("not a DLNA renderer".into());
    };
    let av = Soap::new(http, av_transport, av_type);
    let rc = rendering.as_ref().map(|(u, t)| Soap::new(http, u, t));
    // Some TVs take a new link only when stopped; when nothing plays they answer 701, which is fine.
    let _ = av.call("Stop", &[("InstanceID", "0")]).await;
    av.call(
        "SetAVTransportURI",
        &[
            ("InstanceID", "0"),
            ("CurrentURI", &m.url),
            ("CurrentURIMetaData", &meta),
        ],
    )
    .await?;
    // Where it starts goes before Play (AVTransport lets a stopped renderer seek), so a show paused at 0:30 and cast
    // again never plays from the start first; a renderer that seeks only once it plays, or said yes and did not, is
    // sought then (`run`).
    let sought = m.start > 0.0
        && av
            .call(
                "Seek",
                &[
                    ("InstanceID", "0"),
                    ("Unit", "REL_TIME"),
                    ("Target", &hms(m.start)),
                ],
            )
            .await
            .is_ok();
    av.call("Play", &[("InstanceID", "0"), ("Speed", "1")])
        .await?;
    let (s, ends, states) = session();
    tokio::spawn(run(av, rc, ends, m, sought, live));
    Ok((s, states))
}

/// Stops the renderer, on a request of its own: what a start that was let go of left playing.
pub async fn stop(d: &Device, http: &reqwest::Client) -> Result<(), String> {
    let Control::Dlna {
        av_transport,
        av_type,
        ..
    } = &d.control
    else {
        return Err("not a DLNA renderer".into());
    };
    Soap::new(http, av_transport, av_type)
        .call("Stop", &[("InstanceID", "0")])
        .await
        .map(|_| ())
}

/// Shows the album's pictures on the renderer, each by SetAVTransportURI and Play (album.rs); returns once it took
/// the first.
pub async fn show_photos(
    d: &Device,
    a: Album,
    http: &reqwest::Client,
) -> Result<(Session, mpsc::UnboundedReceiver<Value>), String> {
    let Control::Dlna {
        av_transport,
        av_type,
        rendering,
        ..
    } = &d.control
    else {
        return Err("not a DLNA renderer".into());
    };
    let av = Soap::new(http, av_transport, av_type);
    let rc = rendering.as_ref().map(|(u, t)| Soap::new(http, u, t));
    let first = Turn::To(a.index);
    a.ready(first).await?;
    let _ = av.call("Stop", &[("InstanceID", "0")]).await;
    let label = Label::for_album(d, &a);
    show(&av, a.shows(first), &label.of(first)).await?;
    let (s, mut ends, states) = session();
    a.tell(&mut ends.tell);
    ends.tell.asked();
    ends.tell.tell("playing", 0.0, None, 0.0);
    tokio::spawn(run_album(av, rc, ends, a, label));
    Ok((s, states))
}

/// How a picture is named in the log, as every sender names it: "photo 2/5 on dlna (model)"; never its name or link.
struct Label {
    model: String,
    count: usize,
}

impl Label {
    fn for_album(d: &Device, a: &Album) -> Label {
        Label {
            model: d.model.clone(),
            count: a.items.len(),
        }
    }

    fn of(&self, t: Turn) -> String {
        match t {
            Turn::To(n) => format!("photo {}/{} on dlna ({})", n + 1, self.count, self.model),
            Turn::Blank(true) => format!("black picture on dlna ({})", self.model),
            Turn::Blank(false) => format!("photo back on dlna ({})", self.model),
        }
    }
}

/// A refusal as the log keeps it: the TV's UPnP error, else only that it was not reached (a transport error may name
/// the TV's address or the link).
fn why_refused(e: &str) -> String {
    match e.find("UPnP error") {
        Some(_) => e.to_string(),
        None => "the TV did not answer".to_string(),
    }
}

/// One picture: its link, then Play; the log says which picture, and how it went (as the phone's does).
async fn show(av: &Soap, m: &Media, what: &str) -> Result<(), String> {
    let t0 = Instant::now();
    let r = show_one(av, m).await;
    match &r {
        Ok(()) => eprintln!(
            "[luchd] {what}: {}, taken in {} ms",
            if m.mime.is_empty() {
                "a picture"
            } else {
                &m.mime
            },
            t0.elapsed().as_millis()
        ),
        Err(e) => eprintln!("[luchd] {what}: refused, {}", why_refused(e)),
    }
    r
}

/// One picture: its link, then Play. A TV that takes no new link while it shows one is stopped first.
async fn show_one(av: &Soap, m: &Media) -> Result<(), String> {
    let set = |av: &Soap| {
        let (url, meta) = (m.url.clone(), didl(m));
        let av = av.clone();
        async move {
            av.call(
                "SetAVTransportURI",
                &[
                    ("InstanceID", "0"),
                    ("CurrentURI", &url),
                    ("CurrentURIMetaData", &meta),
                ],
            )
            .await
        }
    };
    if set(av).await.is_err() {
        let _ = av.call("Stop", &[("InstanceID", "0")]).await;
        set(av).await?;
    }
    av.call("Play", &[("InstanceID", "0"), ("Speed", "1")])
        .await
        .map(|_| ())
}

/// Every how often a renderer showing pictures is asked whether it is still there and still ours.
const PICTURE_POLL: Duration = Duration::from_secs(2);

/// The session of an album: turns as asked; ends when the TV is gone or shows something else. A TV says STOPPED or
/// PLAYING of a picture as it likes (many stop once it is on the screen), so neither ends it.
async fn run_album(av: Soap, rc: Option<Soap>, mut ends: Ends, mut a: Album, label: Label) {
    let mut failures = 0;
    let mut tick = tokio::time::interval(PICTURE_POLL);
    let why = loop {
        tokio::select! {
            q = ends.asks.recv() => {
                let Some((q, reply)) = q else { break "replaced" };
                match q {
                    Ask::Leave => {
                        let _ = reply.send(Ok(json!({})));
                        break "replaced";
                    }
                    Ask::Stop => {
                        let r = av.call("Stop", &[("InstanceID", "0")]).await;
                        let _ = reply.send(r.map(|_| json!({})));
                        break "sender";
                    }
                    Ask::Cmd(c) => {
                        ends.tell.asked();
                        let r = match a.turn(&c) {
                            Some(Ok(t)) if a.same(t) => Ok(json!({})),
                            Some(Ok(t)) => match a.ready(t).await {
                                Ok(()) => show(&av, a.shows(t), &label.of(t)).await.map(|_| {
                                    a.turned(t);
                                    json!({})
                                }),
                                Err(e) => Err(e),
                            },
                            Some(Err(e)) => Err(e),
                            None if c["do"] == "state" => Ok(json!({})),
                            None => Err("pictures turn with next, prev and photo_index".into()),
                        };
                        a.tell(&mut ends.tell);
                        ends.tell.tell("playing", 0.0, None, 0.0);
                        let _ = reply.send(r);
                    }
                    Ask::Volume(v) => {
                        let _ = reply.send(match &rc {
                            Some(rc) => volume(rc, &v).await,
                            None => Err("the TV keeps its volume to itself".into()),
                        });
                    }
                }
            }
            _ = tick.tick() => {
                match av.call("GetPositionInfo", &[("InstanceID", "0")]).await {
                    Ok(p) => {
                        failures = 0;
                        let uri = xml::text(&p, "TrackURI").unwrap_or_default();
                        let ours = a.items.iter().chain(a.blank.as_ref()).any(|m| same_link(&uri, &m.url));
                        if !uri.is_empty() && !ours {
                            break "replaced";
                        }
                    }
                    Err(e) => {
                        failures += 1;
                        if failures >= 3 {
                            eprintln!("[luchd] DLNA: {e}");
                            break "gone";
                        }
                    }
                }
            }
        }
    };
    ends.tell.stopped(why);
}

/// What the TV said last.
#[derive(Clone, Debug, Default, PartialEq)]
struct Seen {
    state: String,
    pos: f64,
    dur: Option<f64>,
    uri: String,
    at: Option<Instant>,
}

impl Seen {
    /// Where it is by now: a playing TV moves on between polls.
    fn pos_now(&self) -> f64 {
        match (self.state.as_str(), self.at) {
            ("PLAYING", Some(t)) => self.pos + t.elapsed().as_secs_f64(),
            _ => self.pos,
        }
    }
}

async fn poll(av: &Soap) -> Result<Seen, String> {
    let t = av.call("GetTransportInfo", &[("InstanceID", "0")]).await?;
    let p = av.call("GetPositionInfo", &[("InstanceID", "0")]).await?;
    let mut state = xml::text(&t, "CurrentTransportState").unwrap_or_default();
    if xml::text(&t, "CurrentTransportStatus").as_deref() == Some("ERROR_OCCURRED") {
        state = "ERROR".into();
    }
    Ok(Seen {
        state,
        pos: xml::text(&p, "RelTime")
            .and_then(|s| parse_hms(&s))
            .unwrap_or(0.0),
        dur: xml::text(&p, "TrackDuration")
            .and_then(|s| parse_hms(&s))
            .filter(|d| *d > 0.0),
        uri: xml::text(&p, "TrackURI").unwrap_or_default(),
        at: Some(Instant::now()),
    })
}

/// The session: polls the TV, tells its state, does what it is asked, until it ends. `sought`: the start position
/// was taken before Play, and is checked once it plays. `live`: this computer's sound (tv/live.rs), whose failure
/// ends as an error the person is told (`stopped_because("error", ..)`).
async fn run(av: Soap, rc: Option<Soap>, mut ends: Ends, m: Media, sought: bool, live: bool) {
    let started = Instant::now();
    let mut seen = Seen::default();
    let mut played = false;
    let mut playing_since: Option<Instant> = None;
    let mut failures = 0;
    // A start position and a paused start are set once the TV plays: one taken before Play (`sought`) only if the
    // renderer is not there (some say yes to a Seek while stopped and do nothing).
    let mut start_at = (m.start > 0.0).then_some(m.start);
    let mut failed: Option<&'static str> = None;
    let mut pause_once = m.paused;
    let mut tick = tokio::time::interval(POLL);
    let why = loop {
        tokio::select! {
            a = ends.asks.recv() => {
                let Some((a, reply)) = a else { break "replaced" };
                match a {
                    Ask::Leave => {
                        let _ = reply.send(Ok(json!({})));
                        break "replaced";
                    }
                    Ask::Stop => {
                        let r = av.call("Stop", &[("InstanceID", "0")]).await;
                        let _ = reply.send(r.map(|_| json!({})));
                        break "sender";
                    }
                    Ask::Cmd(c) => {
                        ends.tell.asked();
                        let r = command(&av, &c, &seen).await;
                        let _ = reply.send(r);
                        tick.reset_immediately();
                    }
                    Ask::Volume(v) => {
                        let _ = reply.send(match &rc {
                            Some(rc) => volume(rc, &v).await,
                            None => Err("the TV keeps its volume to itself".into()),
                        });
                    }
                }
            }
            _ = tick.tick() => {
                let now = match poll(&av).await {
                    Ok(s) => { failures = 0; s }
                    Err(e) => {
                        failures += 1;
                        if failures >= 3 {
                            eprintln!("[luchd] DLNA: {e}");
                            break "gone";
                        }
                        continue;
                    }
                };
                if played && !now.uri.is_empty() && !same_link(&now.uri, &m.url) {
                    break "replaced";
                }
                let state = match now.state.as_str() {
                    // Many renderers say PLAYING as soon as they are told to, and play once they know the
                    // file: until then (or for a while, for a live stream) it is still loading.
                    "PLAYING" if now.dur.is_none() && playing_since.get_or_insert_with(Instant::now).elapsed() < LIVE_AFTER => "loading",
                    "PLAYING" => {
                        played = true;
                        if let Some(t) = start_at.take().filter(|t| !sought || now.pos < t - 2.0) {
                            let _ = av.call("Seek", &[("InstanceID", "0"), ("Unit", "REL_TIME"), ("Target", &hms(t))]).await;
                        }
                        if std::mem::take(&mut pause_once) {
                            let _ = av.call("Pause", &[("InstanceID", "0")]).await;
                        }
                        "playing"
                    }
                    "PAUSED_PLAYBACK" | "PAUSED_RECORDING" => { played = true; "paused" }
                    "ERROR" => {
                        failed = Some("the TV could not play it");
                        ends.tell.error("the TV could not play it");
                        break "receiver";
                    }
                    "STOPPED" | "NO_MEDIA_PRESENT" if played => {
                        // Stopped near the end: played out. Anywhere else: stopped on the TV.
                        let end = seen.dur.is_some_and(|d| seen.pos_now() >= d - 3.0);
                        if end {
                            ends.tell.tell("ended", seen.dur.unwrap_or(seen.pos), seen.dur, 1.0);
                            break "ended";
                        }
                        break "receiver";
                    }
                    _ if started.elapsed() > START_WITHIN => {
                        failed = Some("the TV did not start playing it (it may not know this kind of file)");
                        ends.tell.error(failed.unwrap_or_default());
                        break "receiver";
                    }
                    _ => "loading",
                };
                ends.tell.tell(state, now.pos, now.dur, 1.0);
                seen = now;
            }
        }
    };
    match failed.filter(|_| live) {
        Some(f) => ends.tell.stopped_because("error", f),
        None => ends.tell.stopped(why),
    }
}

/// Links are equal for a TV that echoes them back percent-decoded or with its own escaping.
fn same_link(a: &str, b: &str) -> bool {
    let norm = |s: &str| xml::unescape(s).replace("%20", " ");
    norm(a) == norm(b)
}

async fn command(av: &Soap, c: &Value, seen: &Seen) -> Result<Value, String> {
    let seek = |to: f64| {
        let to = match seen.dur {
            Some(d) => to.clamp(0.0, (d - 1.0).max(0.0)),
            None => to.max(0.0),
        };
        hms(to)
    };
    let id = [("InstanceID", "0")];
    match c["do"].as_str().unwrap_or("") {
        "play" => {
            av.call("Play", &[("InstanceID", "0"), ("Speed", "1")])
                .await
        }
        "pause" => av.call("Pause", &id).await,
        "toggle" if seen.state == "PLAYING" => av.call("Pause", &id).await,
        "toggle" => {
            av.call("Play", &[("InstanceID", "0"), ("Speed", "1")])
                .await
        }
        "seek" => {
            let to = seek(c["pos"].as_f64().ok_or("seek needs pos")?);
            av.call(
                "Seek",
                &[("InstanceID", "0"), ("Unit", "REL_TIME"), ("Target", &to)],
            )
            .await
        }
        "skip" => {
            let to = seek(seen.pos_now() + c["by"].as_f64().ok_or("skip needs by")?);
            av.call(
                "Seek",
                &[("InstanceID", "0"), ("Unit", "REL_TIME"), ("Target", &to)],
            )
            .await
        }
        "rate" if c["rate"].as_f64() == Some(1.0) => {
            av.call("Play", &[("InstanceID", "0"), ("Speed", "1")])
                .await
        }
        "rate" => Err("this TV plays at one speed only".into()),
        "sub" | "audio" => Err("choose subtitles and sound tracks with the TV's remote".into()),
        "state" => Ok(String::new()),
        d => Err(format!("unknown media command {d}")),
    }
    .map(|_| json!({}))
}

/// A renderer's RenderingControl answers for its levels (PROTOCOL.md 4e): GetVolume's `CurrentVolume`, and GetMute's
/// `CurrentMute` when it can tell it. None without RenderingControl or a volume `within` the query's time. The mute is
/// asked in what is left of it (at least 0.1 s, as the Mac does), and a mute that does not come in time is only the
/// mute not told: the volume read stays.
pub async fn levels(
    d: &Device,
    http: &reqwest::Client,
    within: std::time::Duration,
) -> Option<(String, Option<String>)> {
    let Control::Dlna {
        rendering: Some((url, ty)),
        ..
    } = &d.control
    else {
        return None;
    };
    let start = std::time::Instant::now();
    let rc = Soap::new(http, url, ty);
    let master = [("InstanceID", "0"), ("Channel", "Master")];
    let volume = tokio::time::timeout(within, rc.call("GetVolume", &master));
    let level = xml::text(&volume.await.ok()?.ok()?, "CurrentVolume")?;
    let left = within
        .saturating_sub(start.elapsed())
        .max(std::time::Duration::from_millis(100));
    let muted = match tokio::time::timeout(left, rc.call("GetMute", &master)).await {
        Ok(Ok(m)) => xml::text(&m, "CurrentMute"),
        _ => None,
    };
    Some((level, muted))
}

/// A Luch `volume` message ({"level"}, {"step"}, {"muted"}) done over RenderingControl; the volume after it.
async fn volume(rc: &Soap, v: &Value) -> Result<Value, String> {
    let master = [("InstanceID", "0"), ("Channel", "Master")];
    let get = || async {
        let level = rc.call("GetVolume", &master).await?;
        let level: i64 = xml::text(&level, "CurrentVolume")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        // Not every TV can tell its mute.
        let muted = match rc.call("GetMute", &master).await {
            Ok(m) => matches!(
                xml::text(&m, "CurrentMute").as_deref(),
                Some("1" | "true" | "True")
            ),
            Err(_) => false,
        };
        Ok::<_, String>((level, muted))
    };
    let set = |level: i64| {
        let l = level.clamp(0, 100).to_string();
        async move {
            rc.call(
                "SetVolume",
                &[
                    ("InstanceID", "0"),
                    ("Channel", "Master"),
                    ("DesiredVolume", &l),
                ],
            )
            .await
        }
    };
    if let Some(l) = v["level"].as_i64() {
        set(l).await?;
    } else if let Some(s) = v["step"].as_i64() {
        let (l, _) = get().await?;
        set(l + s.signum() * VOLUME_STEP).await?;
    } else if let Some(m) = v["muted"].as_bool() {
        let m = if m { "1" } else { "0" };
        rc.call(
            "SetMute",
            &[
                ("InstanceID", "0"),
                ("Channel", "Master"),
                ("DesiredMute", m),
            ],
        )
        .await?;
    }
    let (level, muted) = get().await?;
    Ok(json!({"level": level, "muted": muted}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_envelope_is_the_one_uda_spells() {
        let e = envelope(
            "urn:schemas-upnp-org:service:AVTransport:1",
            "Seek",
            &[
                ("InstanceID", "0"),
                ("Unit", "REL_TIME"),
                ("Target", "0:01:30"),
            ],
        );
        assert!(e.contains("<u:Seek xmlns:u=\"urn:schemas-upnp-org:service:AVTransport:1\"><InstanceID>0</InstanceID><Unit>REL_TIME</Unit><Target>0:01:30</Target></u:Seek>"), "{e}");
        assert!(e.contains("s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\""));
    }

    #[test]
    fn didl_carries_type_features_and_subtitles() {
        let m = Media {
            url: "http://192.168.1.20:47810/t/Film & Co.mkv".into(),
            mime: "video/x-matroska".into(),
            title: "Film & Co".into(),
            ours: true,
            subs: vec![super::super::Sub {
                url: "http://192.168.1.20:47810/u/film.en.srt".into(),
                mime: "application/x-subrip".into(),
                lang: "en".into(),
            }],
            ..Default::default()
        };
        let d = didl(&m);
        assert!(d.contains("<dc:title>Film &amp; Co</dc:title>"));
        assert!(d.contains("<upnp:class>object.item.videoItem</upnp:class>"));
        assert!(d.contains(&format!(
            "protocolInfo=\"http-get:*:video/x-matroska:{}\"",
            cast::DLNA_STREAM
        )));
        assert!(d.contains("<sec:CaptionInfoEx sec:type=\"srt\">http://192.168.1.20:47810/u/film.en.srt</sec:CaptionInfoEx>"));
        let photo = didl(&Media {
            url: "http://x/a.jpg".into(),
            mime: "image/jpeg".into(),
            photo: true,
            ..Default::default()
        });
        assert!(photo.contains("object.item.imageItem.photo") && photo.contains(cast::DLNA_PHOTO));
        let song = didl(&Media {
            url: "http://x/a.mp3".into(),
            mime: "audio/mpeg".into(),
            ..Default::default()
        });
        assert!(
            song.contains("object.item.audioItem.musicTrack") && song.contains("audio/mpeg:*\"")
        );
    }

    /// A RenderingControl that answers GetVolume at once and GetMute after `mute_after`.
    async fn renderer(mute_after: std::time::Duration) -> Device {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut req = Vec::new();
                    let mut buf = [0u8; 4096];
                    // The whole request, envelope and all, before the answer.
                    while !String::from_utf8_lossy(&req).contains("</s:Envelope>") {
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                        }
                    }
                    let req = String::from_utf8_lossy(&req).to_string();
                    let body = if req.contains("#GetMute") {
                        tokio::time::sleep(mute_after).await;
                        "<CurrentMute>1</CurrentMute>"
                    } else {
                        "<CurrentVolume>35</CurrentVolume>"
                    };
                    let body = format!("<s:Envelope><s:Body>{body}</s:Body></s:Envelope>");
                    let _ = s
                        .write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: text/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        Device {
            id: "dlna:uuid:slow".into(),
            kind: super::super::Kind::Dlna,
            name: "Living room TV".into(),
            model: String::new(),
            address: at.ip(),
            port: at.port(),
            ifname: String::new(),
            control: Control::Dlna {
                av_transport: format!("http://{at}/av"),
                av_type: "urn:schemas-upnp-org:service:AVTransport:1".into(),
                rendering: Some((
                    format!("http://{at}/rc"),
                    "urn:schemas-upnp-org:service:RenderingControl:1".into(),
                )),
                sink: Vec::new(),
            },
        }
    }

    #[tokio::test]
    async fn levels_read_the_volume_and_the_mute() {
        let d = renderer(std::time::Duration::ZERO).await;
        let got = levels(
            &d,
            &reqwest::Client::new(),
            std::time::Duration::from_millis(1500),
        )
        .await;
        assert_eq!(got, Some(("35".to_string(), Some("1".to_string()))));
    }

    /// A TV slow to tell its mute keeps the volume it told (the Mac does the same): the mute is asked in what is left
    /// of the 1.5 s, and only the mute is given up.
    #[tokio::test]
    async fn a_slow_mute_keeps_the_volume() {
        // A mute that never comes in time, and time enough for the volume on a busy machine: what is checked is that
        // the wait ends with `within`, not at the mute.
        let d = renderer(std::time::Duration::from_secs(120)).await;
        let (within, http) = (std::time::Duration::from_secs(3), reqwest::Client::new());
        let t = std::time::Instant::now();
        let got = levels(&d, &http, within).await;
        assert_eq!(got, Some(("35".to_string(), None)));
        assert!(t.elapsed() < within * 10, "{:?}", t.elapsed());
    }

    #[test]
    fn times_go_both_ways() {
        assert_eq!(hms(3723.9), "1:02:03");
        assert_eq!(parse_hms("1:02:03"), Some(3723.0));
        assert_eq!(parse_hms("00:00:05.500"), Some(5.5));
        assert_eq!(parse_hms("0:00:01.1/2"), Some(1.5));
        assert_eq!(parse_hms("NOT_IMPLEMENTED"), None);
        assert_eq!(parse_hms(""), None);
    }

    /// A converted playlist is named as the sink names HLS, and told without byte seeks (PROTOCOL.md 4b).
    #[test]
    fn a_converted_playlist_is_named_as_the_sink_names_hls() {
        let sink = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            hls_name(
                &sink(&[
                    "http-get:*:video/mp4:*",
                    "http-get:*:application/x-mpegURL:*"
                ]),
                true
            )
            .as_deref(),
            Some("application/x-mpegurl")
        );
        assert_eq!(
            hls_name(&sink(&["rtsp-rtp-udp:*:application/x-mpegurl:*"]), true),
            None
        );
        // An audio/ name listed first is passed over for a video (a TV would take it for music), kept for sound.
        let both = sink(&[
            "http-get:*:audio/x-mpegurl:*",
            "http-get:*:application/x-mpegurl:*",
        ]);
        assert_eq!(
            hls_name(&both, true).as_deref(),
            Some("application/x-mpegurl")
        );
        assert_eq!(hls_name(&sink(&["http-get:*:audio/mpegurl:*"]), true), None);
        assert_eq!(
            hls_name(&sink(&["http-get:*:audio/mpegurl:*"]), false).as_deref(),
            Some("audio/mpegurl")
        );
        let m = Media {
            url: "http://192.168.1.20:47810/t/index.m3u8".into(),
            mime: "application/x-mpegurl".into(),
            ours: true,
            fmp4: true,
            ..Default::default()
        };
        assert!(didl(&m).contains(&format!("application/x-mpegurl:{}", cast::DLNA_MADE)));
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;

    #[test]
    fn a_picture_is_named_by_its_place_and_the_tvs_model_only() {
        let l = Label {
            model: "50UK6550PLD".into(),
            count: 5,
        };
        assert_eq!(l.of(Turn::To(1)), "photo 2/5 on dlna (50UK6550PLD)");
        assert_eq!(
            l.of(Turn::Blank(true)),
            "black picture on dlna (50UK6550PLD)"
        );
    }

    #[test]
    fn a_refusal_keeps_the_upnp_error_and_nothing_that_names_an_address() {
        assert_eq!(
            why_refused("Play: UPnP error 701 (Transition not available)"),
            "Play: UPnP error 701 (Transition not available)"
        );
        assert_eq!(
            why_refused(
                "error sending request for url (http://192.0.2.7:1400/AVTransport/Control)"
            ),
            "the TV did not answer"
        );
    }
}
