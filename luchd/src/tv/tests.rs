//! luchd against the fake TVs (fake_dlna.rs, fake_cast.rs): found the way real ones are, fed real files through
//! `cast::Server`, driven through the session and then through the D-Bus API itself.

use std::{net::IpAddr, path::PathBuf};

use serde_json::{json, Value};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

use super::{fake_cast::FakeCast, fake_dlna::FakeRenderer, *};
use crate::cast;

const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

async fn files() -> cast::Server {
    cast::Server::serve(TcpListener::bind("127.0.0.1:0").await.unwrap()).unwrap()
}

fn temp(name: &str, data: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("luch-tv-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, data).unwrap();
    p
}

fn video_and_subs() -> Vec<String> {
    let v = temp("Holiday 2026.mp4", &vec![7u8; 50_000]);
    let s = v.with_file_name("Holiday 2026.en.srt");
    std::fs::write(&s, "1\r\n00:00:01,000 --> 00:00:02,500\r\nHello\r\n").unwrap();
    vec![v.to_string_lossy().into(), s.to_string_lossy().into()]
}

/// Waits for a state matching `want`, failing on any end that does not.
async fn until(rx: &mut mpsc::UnboundedReceiver<Value>, want: impl Fn(&Value) -> bool) -> Value {
    let mut seen = Vec::new();
    let got = timeout(Duration::from_secs(15), async {
        loop {
            let v = rx.recv().await.expect("the session ended without it");
            if want(&v) {
                return v;
            }
            assert_ne!(v["state"], "stopped", "stopped early: {v}");
            seen.push(v);
        }
    })
    .await;
    got.unwrap_or_else(|_| panic!("no such state in time; told instead: {seen:?}"))
}

fn is(state: &'static str) -> impl Fn(&Value) -> bool {
    move |v| v["state"] == state
}

fn cast_txt(port: u16) -> Device {
    let txt = crate::txt_map(&[
        b"id=1c4f3a2b9d8e7f60a1b2c3d4e5f60718".to_vec(),
        b"md=Chromecast".to_vec(),
        b"fn=Living room TV".to_vec(),
        b"ca=4101".to_vec(),
    ]);
    mdns::device("127.0.0.1", port, &txt).unwrap()
}

fn entry(kind: Kind, id: &str, address: &str) -> Entry {
    Entry {
        kind,
        id: id.into(),
        name: format!("TV {id}"),
        model: String::new(),
        address: address.into(),
        ifname: String::new(),
        port: 1,
        can: kind.can().to_vec(),
        screen: true,
        media_last: false,
        possible: false,
    }
}

#[test]
fn one_row_per_tv_with_the_best_way_first() {
    let groups = group([
        entry(Kind::Dlna, "dlna:a", "192.168.1.40"),
        entry(Kind::Cast, "cast:a", "192.168.1.40"),
        entry(Kind::Luch, "luch-a", "192.168.1.40"),
        // A speaker group at the TV's address is another Chromecast: its own row.
        entry(Kind::Cast, "cast:group", "192.168.1.40"),
        entry(Kind::Dlna, "dlna:b", "192.168.1.41"),
    ]);
    assert_eq!(groups.len(), 3, "{groups:?}");
    let tv = groups.iter().find(|g| g.ways[0].id == "luch-a").unwrap();
    let kinds: Vec<Kind> = tv.ways.iter().map(|w| w.kind).collect();
    assert_eq!(kinds, [Kind::Luch, Kind::Cast, Kind::Dlna]);
    assert_eq!(pick(&groups, "luch-a", None, "media").unwrap().id, "luch-a");
    // The hidden choice: any id of the TV, any of its ways.
    assert_eq!(
        pick(&groups, "dlna:a", Some(Kind::Cast), "media")
            .unwrap()
            .id,
        "cast:a"
    );
    assert_eq!(
        pick(&groups, "luch-a", Some(Kind::Dlna), "media")
            .unwrap()
            .id,
        "dlna:a"
    );
    assert!(pick(&groups, "dlna:b", Some(Kind::Luch), "media").is_none());
    assert!(pick(&groups, "nobody", None, "media").is_none());
    let d = describe(tv);
    assert_eq!(d["kind"], "luch");
    assert_eq!(d["transports"].as_array().unwrap().len(), 3);
    assert!(d["can"].as_array().unwrap().contains(&json!("mirror")));
    // Each way says what it would do, for "Other ways…" in the front-ends.
    let cast = &d["transports"][1];
    assert_eq!(cast["kind"], "cast");
    assert_eq!(cast["id"], "cast:a");
    assert_eq!(cast["control_ms"], 150);
    assert!(cast["can"].as_array().unwrap().contains(&json!("rate")));
    // Cast Streaming shows the screen too, so "Other ways…" offers mirroring over Cast.
    assert!(cast["can"].as_array().unwrap().contains(&json!("mirror")));
    assert_eq!(d["transports"][0]["control_ms"], 30);
    // A TV with DLNA alone shows the screen too, as a live MPEG-TS seconds late (live_ts.rs): the row says how late.
    let lone = describe(groups.iter().find(|g| g.ways[0].id == "dlna:b").unwrap());
    assert_eq!(lone["kind"], "dlna");
    assert!(lone["can"].as_array().unwrap().contains(&json!("mirror")));
    assert_eq!(lone["mirror"], "dlna");
    assert_eq!(lone["screen_ms"], crate::tv::live_ts::SCREEN_MS);
    assert_eq!(
        lone["transports"][0]["screen_ms"],
        crate::tv::live_ts::SCREEN_MS
    );
    // With Luch there, Luch mirrors: no delay of seconds is said for the row, only for its DLNA way.
    assert!(d.get("screen_ms").is_none(), "{d}");
}

#[test]
fn mirroring_and_media_each_take_their_best_way() {
    let groups = group([
        entry(Kind::Dlna, "dlna:a", "192.168.1.40"),
        entry(Kind::Miracast, "miracast:a", "192.168.1.40"),
        entry(Kind::Miracast, "miracast:pc", "192.168.1.42"),
    ]);
    assert_eq!(groups.len(), 2, "{groups:?}");
    // The TV keeps its DLNA row: files go there, the screen goes over Miracast.
    assert_eq!(pick(&groups, "dlna:a", None, "media").unwrap().id, "dlna:a");
    assert_eq!(
        pick(&groups, "dlna:a", None, "mirror").unwrap().id,
        "miracast:a"
    );
    let tv = describe(groups.iter().find(|g| g.ways[0].id == "dlna:a").unwrap());
    assert_eq!(
        (tv["kind"].as_str(), tv["mirror"].as_str()),
        (Some("dlna"), Some("miracast"))
    );
    // A computer that is only a Miracast sink: a row that mirrors and plays nothing.
    assert_eq!(
        pick(&groups, "miracast:pc", None, "mirror").unwrap().id,
        "miracast:pc"
    );
    assert!(pick(&groups, "miracast:pc", None, "media").is_none());
    // With Luch on the same TV, Luch mirrors.
    let both = group([
        entry(Kind::Miracast, "miracast:b", "192.168.1.43"),
        entry(Kind::Luch, "luch-b", "192.168.1.43"),
    ]);
    assert_eq!(
        pick(&both, "miracast:b", None, "mirror").unwrap().id,
        "luch-b"
    );
    // Mirror by a way's own id takes that way (the per-way menu); by the row's id, the best one.
    assert_eq!(
        mirror_way(&both[0], "miracast:b", "mirror").unwrap().id,
        "miracast:b"
    );
    assert_eq!(
        mirror_way(&both[0], "luch-b", "mirror").unwrap().id,
        "luch-b"
    );
    // A Cast TV that is a MICE sink too: its transports say so, with what each way does.
    let cast = group([
        entry(Kind::Cast, "cast:c", "192.168.1.44"),
        entry(Kind::Miracast, "miracast:c", "192.168.1.44"),
    ]);
    let row = describe(&cast[0]);
    // Cast Streaming mirrors before Miracast; the MICE way stays there to pick by hand.
    assert_eq!(
        (row["kind"].as_str(), row["mirror"].as_str()),
        (Some("cast"), Some("cast"))
    );
    assert_eq!(
        row["transports"][1],
        serde_json::json!({"kind": "miracast", "id": "miracast:c", "can": ["mirror"], "control_ms": 100, "via": "mice"})
    );
    assert_eq!(row["transports"][0]["can"][0], "mirror");
    assert_eq!(
        mirror_way(&cast[0], "cast:c", "mirror").unwrap().id,
        "cast:c"
    );
    assert_eq!(
        mirror_way(&cast[0], "miracast:c", "mirror").unwrap().id,
        "miracast:c"
    );
    // A way that does not mirror, named by hand, falls back to the best one that does.
    assert_eq!(
        mirror_way(&groups[0], "dlna:a", "mirror").unwrap().id,
        "miracast:a"
    );
    // The mirroring ranking: Luch, Cast Streaming, Miracast, then AirPlay, and DLNA's live MPEG-TS last. Every kind
    // that mirrors is in it.
    let mirror = RANKING.iter().find(|(n, _)| *n == "mirror").unwrap().1;
    assert_eq!(
        mirror,
        [
            Kind::Luch,
            Kind::Cast,
            Kind::Miracast,
            Kind::AirPlay,
            Kind::Dlna
        ]
    );
    for k in [
        Kind::Luch,
        Kind::Cast,
        Kind::AirPlay,
        Kind::Dlna,
        Kind::Miracast,
    ] {
        if k.can().contains(&"mirror") {
            assert!(mirror.contains(&k), "{k:?}");
        }
    }
}

#[test]
fn mirroring_and_sound_take_each_tvs_best_way_in_the_ranking() {
    let airplay = |id: &str, address: &str| entry(Kind::AirPlay, id, address);
    let speaker = |id: &str, address: &str| Entry {
        can: vec!["audio", "volume"],
        screen: false,
        ..entry(Kind::AirPlay, id, address)
    };
    // An AirPlay 2 TV that is a Miracast sink too: Miracast shows the screen (AirPlay's lead is longer), AirPlay
    // takes the sound alone, and either can be named by hand.
    let tv = group([
        airplay("airplay:a", "192.168.1.50"),
        entry(Kind::Miracast, "miracast:a", "192.168.1.50"),
    ]);
    assert_eq!(tv.len(), 1);
    assert_eq!(
        tv[0].ways[0].id, "airplay:a",
        "AirPlay names the row: it plays links"
    );
    assert_eq!(
        mirror_way(&tv[0], "airplay:a", "mirror").unwrap().id,
        "miracast:a"
    );
    assert_eq!(
        mirror_way(&tv[0], "airplay:a", "audio").unwrap().id,
        "airplay:a"
    );
    // Miracast sends no sound alone: named by hand for it, the best way that does takes it.
    assert_eq!(
        mirror_way(&tv[0], "miracast:a", "audio").unwrap().id,
        "airplay:a"
    );
    assert_eq!(
        describe(&tv[0])["mirror"],
        "miracast",
        "Devices says which way mirroring takes"
    );
    // With Google Cast as well, Cast Streaming takes both; a Luch receiver at the address takes everything.
    let cast = group([
        airplay("airplay:b", "192.168.1.51"),
        entry(Kind::Miracast, "miracast:b", "192.168.1.51"),
        entry(Kind::Cast, "cast:b", "192.168.1.51"),
    ]);
    assert_eq!(cast[0].ways[0].id, "cast:b");
    assert_eq!(
        mirror_way(&cast[0], "cast:b", "mirror").unwrap().id,
        "cast:b"
    );
    assert_eq!(
        mirror_way(&cast[0], "cast:b", "audio").unwrap().id,
        "cast:b"
    );
    // AirPlay named by hand ("Other ways…") is taken for both.
    assert_eq!(
        mirror_way(&cast[0], "airplay:b", "mirror").unwrap().id,
        "airplay:b"
    );
    assert_eq!(
        mirror_way(&cast[0], "airplay:b", "audio").unwrap().id,
        "airplay:b"
    );
    let luch = group([
        airplay("airplay:c", "192.168.1.52"),
        entry(Kind::Cast, "cast:c", "192.168.1.52"),
        entry(Kind::Luch, "luch-c", "192.168.1.52"),
    ]);
    for need in ["mirror", "audio"] {
        assert_eq!(mirror_way(&luch[0], "luch-c", need).unwrap().id, "luch-c");
    }
    // A speaker shows no screen: sound only, and the row says so.
    let alone = group([speaker("airplay:d", "192.168.1.53")]);
    assert!(mirror_way(&alone[0], "airplay:d", "mirror").is_none());
    assert_eq!(
        mirror_way(&alone[0], "airplay:d", "audio").unwrap().id,
        "airplay:d"
    );
    assert_eq!(describe(&alone[0])["screen"], false);
    // A DLNA TV shows the screen only as its last resort, a live MPEG-TS seconds late, and plays this computer's
    // sound as a live stream, seconds behind.
    let dlna = group([entry(Kind::Dlna, "dlna:e", "192.168.1.54")]);
    assert_eq!(
        mirror_way(&dlna[0], "dlna:e", "mirror").unwrap().id,
        "dlna:e"
    );
    assert_eq!(
        mirror_way(&dlna[0], "dlna:e", "audio").unwrap().id,
        "dlna:e"
    );
    assert_eq!(describe(&dlna[0])["sound_ms"], crate::tv::live::DLNA_MS);
    // A TV with Cast and DLNA plays the sound over Cast Streaming, and says no delay of seconds.
    let both = group([
        entry(Kind::Cast, "cast:f", "192.168.1.55"),
        entry(Kind::Dlna, "dlna:f", "192.168.1.55"),
    ]);
    assert_eq!(
        mirror_way(&both[0], "cast:f", "audio").unwrap().kind,
        Kind::Cast
    );
    assert!(describe(&both[0]).get("sound_ms").is_none());
    // Links: Luch, Cast, AirPlay, then DLNA.
    let media = RANKING.iter().find(|(n, _)| *n == "media").unwrap().1;
    assert_eq!(media, [Kind::Luch, Kind::Cast, Kind::AirPlay, Kind::Dlna]);
}

/// An AirPlay receiver of the old way (XGIMI's) plays links by AirPlay 1's `/play`, which tells nothing back of
/// what plays: the TV's Google Cast or DLNA way plays them where it has one, AirPlay only where it has none or when
/// named by hand. Its row is named as before, its screen still goes over AirPlay.
#[test]
fn an_old_way_airplay_tv_plays_links_last() {
    use crate::airplay::{Announce, Info};
    let a = |port: u16, features: u64| Announce {
        port,
        features,
        flags: 0x44,
        password: false,
        et: vec![0, 3, 5],
        home_only: false,
    };
    let ft: u64 = 0x1E_527F_FFF7 | 1 << 27;
    let projector = |address: &str| {
        Entry::from(&Device {
            id: format!("airplay:{address}"),
            kind: Kind::AirPlay,
            name: "Projector".into(),
            model: "AppleTV3,2".into(),
            address: address.parse().unwrap(),
            port: 7001,
            ifname: String::new(),
            control: Control::AirPlay(Info {
                ap2: Some(a(7000, ft)),
                raop: Some(a(7001, ft)),
                ifname: String::new(),
            }),
        })
    };
    let alone = group([projector("192.168.1.60")]);
    assert!(alone[0].ways[0].can.contains(&"media"));
    assert_eq!(
        pick(&alone, "airplay:192.168.1.60", None, "media")
            .unwrap()
            .id,
        "airplay:192.168.1.60"
    );
    let dlna = group([
        projector("192.168.1.61"),
        entry(Kind::Dlna, "dlna:p", "192.168.1.61"),
    ]);
    assert_eq!(dlna.len(), 1, "{dlna:?}");
    assert_eq!(dlna[0].ways[0].id, "dlna:p");
    assert_eq!(
        pick(&dlna, "airplay:192.168.1.61", None, "media")
            .unwrap()
            .id,
        "dlna:p"
    );
    assert_eq!(
        pick(&dlna, "dlna:p", None, "mirror").unwrap().kind,
        Kind::AirPlay
    );
    assert_eq!(
        pick(&dlna, "dlna:p", Some(Kind::AirPlay), "media")
            .unwrap()
            .kind,
        Kind::AirPlay
    );
    let cast = group([
        projector("192.168.1.62"),
        entry(Kind::Dlna, "dlna:q", "192.168.1.62"),
        entry(Kind::Cast, "cast:q", "192.168.1.62"),
    ]);
    assert_eq!(
        pick(&cast, "airplay:192.168.1.62", None, "media")
            .unwrap()
            .id,
        "cast:q"
    );
}

#[tokio::test]
async fn what_a_tv_is_given_comes_from_the_luch_message() {
    let srv = files().await;
    let items = video_and_subs();
    let msg = cast::build(&items, &cast::Options::default(), &srv, LOOPBACK, LOOPBACK).unwrap();
    let m = Media::from_message(&msg).unwrap();
    assert_eq!(m.mime, "video/mp4");
    assert_eq!(m.title, "Holiday 2026");
    assert!(m.ours && !m.photo);
    assert_eq!(m.subs.len(), 1);
    assert_eq!(m.subs[0].lang, "en");
    let p = temp("a.jpg", b"jpeg");
    let photo = cast::build(
        &[p.to_string_lossy().into()],
        &cast::Options::default(),
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    assert!(Media::from_message(&photo).unwrap().photo);
    let yt = json!({"t": "open_app", "app": "youtube", "id": "x"});
    assert!(Media::from_message(&yt).is_err());
    assert!(Media::from_message(&json!({"t": "doc"})).is_err());
}

#[test]
fn states_are_told_on_change_not_on_every_poll() {
    let (_s, mut ends, mut rx) = session();
    ends.tell.tell("loading", 0.0, None, 1.0);
    ends.tell.tell("playing", 0.0, Some(60.0), 1.0);
    ends.tell.tell("playing", 0.3, Some(60.0), 1.0); // just time going on
    ends.tell.tell("playing", 30.0, Some(60.0), 1.0); // a seek on the TV
    ends.tell.asked();
    ends.tell.tell("paused", 30.0, Some(60.0), 1.0);
    ends.tell.asked();
    ends.tell.tell("paused", 30.0, Some(60.0), 1.0);
    ends.tell.stopped("receiver");
    let got: Vec<Value> = std::iter::from_fn(|| rx.try_recv().ok()).collect();
    let short: Vec<(String, f64, String)> = got
        .iter()
        .map(|v| {
            (
                v["state"].as_str().unwrap().into(),
                v["pos"].as_f64().unwrap_or(-1.0),
                v["by"].as_str().unwrap_or("").into(),
            )
        })
        .collect();
    assert_eq!(
        short,
        [
            ("loading".into(), 0.0, "receiver".into()),
            ("playing".into(), 0.0, "receiver".into()),
            ("playing".into(), 30.0, "receiver".into()),
            ("paused".into(), 30.0, "sender".into()),
            ("paused".into(), 30.0, "sender".into()),
            ("stopped".into(), -1.0, "".into()),
        ]
    );
    assert_eq!(got[1]["dur"], 60.0);
    assert_eq!(got[0]["live"], false);
    assert_eq!(got[5]["reason"], "receiver");
}

/// Found over real SSDP multicast (TTL 0: only this machine hears it), then played, paused, sought, its volume
/// set, played to the end.
#[tokio::test]
async fn a_dlna_tv_is_found_and_plays_to_the_end() {
    let fake = FakeRenderer::start(4.0).await;
    let answers = ssdp::search(
        ssdp::Target {
            to: ssdp::GROUP.into(),
            ttl: 0,
        },
        Duration::from_millis(1500),
    )
    .await
    .unwrap();
    let a = answers
        .iter()
        .find(|a| a.usn.starts_with(&fake.udn))
        .unwrap_or_else(|| {
            panic!("the fake renderer did not answer the multicast search: {answers:?}")
        });
    let http = reqwest::Client::new();
    let d = ssdp::describe(&http, &a.location).await.unwrap().unwrap();
    assert_eq!((d.kind, d.name.as_str()), (Kind::Dlna, "Living room TV"));

    let srv = files().await;
    let msg = cast::build(
        &video_and_subs(),
        &cast::Options::default(),
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    let m = Media::from_message(&msg).unwrap();
    dlna::prepare(&srv, &m);
    let (s, mut rx) = play(&d, m.clone(), &http).await.unwrap();
    until(&mut rx, is("playing")).await;
    {
        let av = fake.av.lock().unwrap();
        let f = &av.fetches[0];
        assert_eq!(f.status, 206, "a TV asks for a range: {f:?}");
        assert_eq!(f.headers["contentfeatures.dlna.org"], cast::DLNA_STREAM);
        assert_eq!(f.headers["transfermode.dlna.org"], "Streaming");
        assert_eq!(f.headers["captioninfo.sec"], m.subs[0].url);
        assert_eq!(f.headers["content-range"], "bytes 0-49999/50000");
        assert!(av.meta.contains("sec:CaptionInfoEx"));
        assert_eq!(av.uri, m.url);
    }
    let acts = fake.actions();
    // What it plays was asked when it was found (the format of this computer's sound for it).
    assert_eq!(
        &acts[..4],
        ["GetProtocolInfo", "Stop", "SetAVTransportURI", "Play"],
        "{acts:?}"
    );

    let cmd = |c: Value| s.ask(Ask::Cmd(c));
    cmd(json!({"do": "pause"})).await.unwrap();
    let p = until(&mut rx, is("paused")).await;
    assert_eq!(p["by"], "sender");
    cmd(json!({"do": "seek", "pos": 2})).await.unwrap();
    until(&mut rx, |v| v["state"] == "paused" && v["pos"] == 2.0).await;
    assert_eq!(
        cmd(json!({"do": "rate", "rate": 1.5})).await.unwrap_err(),
        "this TV plays at one speed only"
    );
    let vol = |v: Value| s.ask(Ask::Volume(v));
    assert_eq!(
        vol(json!({"t": "volume", "level": 40})).await.unwrap(),
        json!({"level": 40, "muted": false})
    );
    assert_eq!(
        vol(json!({"t": "volume", "step": 1})).await.unwrap(),
        json!({"level": 45, "muted": false})
    );
    assert_eq!(
        vol(json!({"t": "volume", "muted": true})).await.unwrap(),
        json!({"level": 45, "muted": true})
    );
    cmd(json!({"do": "play"})).await.unwrap();
    until(&mut rx, is("ended")).await;
    let end = until(&mut rx, is("stopped")).await;
    assert_eq!(end["reason"], "ended");
}

#[tokio::test]
async fn a_dlna_tv_stopped_on_its_remote_or_by_us() {
    let fake = FakeRenderer::start(600.0).await;
    let http = reqwest::Client::new();
    let d = ssdp::describe(&http, &fake.location)
        .await
        .unwrap()
        .unwrap();
    let srv = files().await;
    let msg = cast::build(
        &video_and_subs()[..1],
        &cast::Options {
            start: 30.0,
            ..Default::default()
        },
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    let (_s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
        .await
        .unwrap();
    // The start position is sought once it plays.
    until(&mut rx, |v| {
        v["state"] == "playing" && v["pos"].as_f64().unwrap() >= 30.0
    })
    .await;
    fake.press_stop();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "receiver");

    let (s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
        .await
        .unwrap();
    until(&mut rx, is("playing")).await;
    s.ask(Ask::Stop).await.unwrap();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "sender");
    assert_eq!(fake.av.lock().unwrap().state, "STOPPED");
}

/// A show paused at 0:30 cast again (a re-cast, a hand-over from mirroring) starts there and stays paused: a DLNA
/// renderer is sent the Seek before Play, so it never plays from the start first; one that seeks only once it plays,
/// or says yes to a Seek while stopped and does nothing, still gets there.
#[tokio::test]
async fn a_dlna_tv_given_a_paused_show_seeks_before_it_plays() {
    let srv = files().await;
    let msg = cast::build(
        &video_and_subs()[..1],
        &cast::Options {
            start: 30.0,
            paused: true,
            ..Default::default()
        },
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    // Taken while stopped; refused (701); said yes to and not done.
    for (refuses, ignores) in [(false, false), (true, false), (false, true)] {
        let fake = FakeRenderer::start(600.0).await;
        fake.av.lock().unwrap().no_seek_stopped = refuses;
        fake.av.lock().unwrap().ignores_seek_stopped = ignores;
        let http = reqwest::Client::new();
        let d = ssdp::describe(&http, &fake.location)
            .await
            .unwrap()
            .unwrap();
        let (_s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
            .await
            .unwrap();
        let p = until(&mut rx, is("paused")).await;
        assert!(p["pos"].as_f64().unwrap() >= 30.0, "{p}");
        let a = fake.av.lock().unwrap();
        let at = |x: &str| a.actions.iter().position(|y| y == x);
        if refuses || ignores {
            assert!(
                at("Play") < a.actions.iter().rposition(|y| y == "Seek"),
                "{:?}",
                a.actions
            );
        } else {
            assert!(at("Seek").unwrap() < at("Play").unwrap(), "{:?}", a.actions);
            assert_eq!(
                a.played_from,
                [30.0],
                "played from 0:30, never from the start"
            );
            assert_eq!(
                a.actions.iter().filter(|x| *x == "Seek").count(),
                1,
                "{:?}",
                a.actions
            );
        }
    }
}

#[tokio::test]
async fn a_chromecast_plays_with_subtitles_and_obeys() {
    let fake = FakeCast::start(30.0).await;
    let d = cast_txt(fake.port);
    let srv = files().await;
    let msg = cast::build(
        &video_and_subs(),
        &cast::Options::default(),
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    let mut m = Media::from_message(&msg).unwrap();
    castv2::prepare(&srv, &mut m);
    assert_eq!(
        m.subs[0].mime, "text/vtt",
        "SubRip is served as WebVTT to a Chromecast"
    );
    let (s, mut rx) = play(&d, m, &reqwest::Client::new()).await.unwrap();
    until(&mut rx, is("playing")).await;
    {
        let tv = fake.tv.lock().unwrap();
        let log = tv.log.join(", ");
        assert!(
            log.starts_with("connection CONNECT, receiver LAUNCH, connection CONNECT, media LOAD"),
            "{log}"
        );
        assert_eq!(
            tv.tracks,
            [("text/vtt; charset=utf-8".to_string(), true)],
            "WebVTT with CORS"
        );
        assert_eq!(tv.active_tracks, [1]);
    }
    let cmd = |c: Value| s.ask(Ask::Cmd(c));
    cmd(json!({"do": "pause"})).await.unwrap();
    assert_eq!(until(&mut rx, is("paused")).await["by"], "sender");
    cmd(json!({"do": "seek", "pos": 1})).await.unwrap();
    until(&mut rx, |v| v["state"] == "paused" && v["pos"] == 1.0).await;
    cmd(json!({"do": "sub", "id": null})).await.unwrap();
    assert!(fake.tv.lock().unwrap().active_tracks.is_empty());
    cmd(json!({"do": "rate", "rate": 2.0})).await.unwrap();
    until(&mut rx, |v| v["rate"] == 2.0).await;
    assert!(cmd(json!({"do": "audio", "id": "a1"})).await.is_err());
    let vol = |v: Value| s.ask(Ask::Volume(v));
    assert_eq!(
        vol(json!({"t": "volume", "level": 40})).await.unwrap(),
        json!({"level": 40, "muted": false})
    );
    assert_eq!(
        vol(json!({"t": "volume", "step": 1})).await.unwrap(),
        json!({"level": 45, "muted": false})
    );
    assert!((fake.tv.lock().unwrap().volume - 0.45).abs() < 1e-9);
    cmd(json!({"do": "play"})).await.unwrap();
    until(&mut rx, is("playing")).await;
    // Paused with the TV's remote: told as the receiver's doing.
    tokio::time::sleep(Duration::from_secs(3)).await;
    fake.press_pause();
    assert_eq!(until(&mut rx, is("paused")).await["by"], "receiver");
    cmd(json!({"do": "seek", "pos": 28})).await.unwrap();
    cmd(json!({"do": "play"})).await.unwrap();
    until(&mut rx, is("ended")).await;
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "ended");
}

#[tokio::test]
async fn a_chromecast_session_ends_when_stopped_or_taken_over() {
    let fake = FakeCast::start(600.0).await;
    let d = cast_txt(fake.port);
    let srv = files().await;
    let msg = cast::build(
        &video_and_subs()[..1],
        &cast::Options::default(),
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    let http = reqwest::Client::new();
    let (s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
        .await
        .unwrap();
    until(&mut rx, is("playing")).await;
    s.ask(Ask::Stop).await.unwrap();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "sender");
    assert!(
        fake.tv.lock().unwrap().app.is_none(),
        "our app is closed on the TV"
    );

    let (_s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
        .await
        .unwrap();
    until(&mut rx, is("playing")).await;
    fake.take_over();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "replaced");
}

#[tokio::test]
async fn a_chromecast_refuses_what_it_cannot_fetch() {
    let fake = FakeCast::start(60.0).await;
    let d = cast_txt(fake.port);
    let m = Media {
        url: "http://127.0.0.1:9/nothing.mp4".into(),
        mime: "video/mp4".into(),
        ..Default::default()
    };
    let e = play(&d, m, &reqwest::Client::new()).await.err().unwrap();
    assert!(e.contains("LOAD_FAILED"), "{e}");
    // Nothing is left launched on it.
    assert_eq!(fake.tv.lock().unwrap().app, None);
}

/// A speaker that cannot fetch this computer's sound (the stream ended before it had any) is not left with the
/// receiver app launched.
#[tokio::test]
async fn a_speaker_that_cannot_take_the_live_stream_is_left_with_nothing_launched() {
    let fake = FakeCast::start(60.0).await;
    let d = cast_txt(fake.port);
    let m = Media {
        url: "http://127.0.0.1:9/sound.aac".into(),
        mime: "audio/aac".into(),
        ..Default::default()
    };
    let e = castv2::play_live(&d, m).await.err().unwrap();
    assert!(e.contains("LOAD_FAILED"), "{e}");
    assert_eq!(fake.tv.lock().unwrap().app, None);
}

/// A speaker that answers the live stream's LOAD as already over (it could not play it) is left with nothing
/// launched either, and the session it gives is over.
#[tokio::test]
async fn a_speaker_that_ends_the_live_stream_at_once_is_left_with_nothing_launched() {
    let fake = FakeCast::start(60.0).await;
    fake.tv.lock().unwrap().load_ends = Some("ERROR");
    let d = cast_txt(fake.port);
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let srv = cast::Server::serve(l).unwrap();
    let stream = live::Live::new(live::Format::of(live::Kind::Wav)).unwrap();
    let token = srv.share(
        cast::Item::Live(stream.clone()),
        addr.ip(),
        &stream.format.mime,
    );
    let m = Media {
        url: format!("http://{addr}/{token}/sound.wav"),
        mime: stream.format.mime.clone(),
        ..Default::default()
    };
    let pcm = stream.clone();
    let feed = tokio::spawn(async move {
        loop {
            crate::mirror::MediaSink::audio(&*pcm, &[0u8; 960], 0);
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    let (s, _states) = castv2::play_live(&d, m).await.unwrap();
    feed.abort();
    stream.end();
    assert!(s.ended(), "the session is over");
    assert_eq!(fake.tv.lock().unwrap().app, None);
}

/// A Cast receiver drops a sender that stays silent; a session that lasts longer than its timeout must keep
/// sending PINGs and answering the TV's.
#[tokio::test]
async fn a_chromecast_session_keeps_its_heartbeat() {
    let fake = FakeCast::start(600.0).await;
    let d = cast_txt(fake.port);
    let srv = files().await;
    let msg = cast::build(
        &video_and_subs()[..1],
        &cast::Options::default(),
        &srv,
        LOOPBACK,
        LOOPBACK,
    )
    .unwrap();
    let (s, mut rx) = play(
        &d,
        Media::from_message(&msg).unwrap(),
        &reqwest::Client::new(),
    )
    .await
    .unwrap();
    until(&mut rx, is("playing")).await;
    tokio::time::sleep(Duration::from_secs(11)).await;
    assert!(fake.tv.lock().unwrap().pings_from_sender >= 2);
    assert_eq!(s.state()["state"], "playing");
    s.ask(Ask::Cmd(json!({"do": "state"}))).await.unwrap();
    assert!(rx.try_recv().is_ok() || until(&mut rx, is("playing")).await["state"] == "playing");
}

// ---------- through D-Bus ----------

/// The next MediaStateChanged with state `want`.
async fn next_signal(s: &mut zbus::MessageStream, want: &'static str) -> Value {
    use futures_util::StreamExt;
    timeout(Duration::from_secs(15), async {
        loop {
            let m = s.next().await.unwrap().unwrap();
            let (_, state): (String, String) = m.body().deserialize().unwrap();
            let v: Value = serde_json::from_str(&state).unwrap();
            if v["state"] == want {
                return v;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no {want} signal"))
}

// ---------- mirroring to a Chromecast (Cast Streaming) ----------

mod cast_mirroring {
    use std::{sync::Arc, time::Instant};

    use luch_proto::session::{AV1, AVC, HEVC};
    use tokio::sync::broadcast;

    use super::*;
    use crate::{
        mirror::Cmd,
        tv::cast_stream::{self, aac, Want, AUDIO_APP, MIRRORING_APP},
        tv::fake_cast::{Got, Mirrored},
    };

    fn want(codecs: Vec<&'static str>, audio: bool) -> Want {
        Want {
            codecs,
            width: 1920,
            height: 1080,
            fps: 60,
            kbps: 20_000,
            audio,
            delay_ms: 100,
        }
    }

    /// A frame's bytes: its number over and over, so a frame put together wrong or decrypted with the wrong id shows.
    fn frame(n: u64, len: usize) -> Vec<u8> {
        (0..len).map(|i| (n as usize * 7 + i % 251) as u8).collect()
    }

    async fn event(rx: &mut broadcast::Receiver<Value>, want: impl Fn(&Value) -> bool) -> Value {
        timeout(Duration::from_secs(10), async {
            loop {
                match rx.recv().await {
                    Ok(v) if want(&v) => return v,
                    Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(e) => panic!("the session ended: {e}"),
                }
            }
        })
        .await
        .expect("no such event in time")
    }

    /// Waits until the receiver has `n` frames of `ssrc` (a minute at most: a busy machine is slow, not wrong);
    /// returns them.
    async fn frames(m: &Arc<std::sync::Mutex<Mirrored>>, video: bool, n: usize) -> Vec<Got> {
        for _ in 0..6000 {
            let got = {
                let m = m.lock().unwrap();
                m.of(if video { m.video } else { m.audio })
            };
            if got.len() >= n {
                return got;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{n} frames never came: {:?}", m.lock().unwrap().lose);
    }

    /// Sends video frames `range` (frame `key` an IDR, 6000 bytes; the others 3000) as a capture at 60 fps would:
    /// 16.7 ms apart, in pts and in time, with three 5 ms frames of sound between two pictures when `sound`.
    /// Waits until the TV has ACKed all but `n` of the frames `s` sent (a minute at most): a test that sends no
    /// faster than the fake TV takes them is never dropped for too much in flight, however busy the machine is.
    fn settled(s: &cast_stream::sender::Stream, n: u64) {
        let until = Instant::now() + Duration::from_secs(60);
        while s.stats()["in_flight"].as_u64().unwrap_or(0) > n {
            assert!(Instant::now() < until, "the TV ACKed nothing for a minute");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    fn send_video(media: &cast_stream::Media, range: std::ops::Range<u64>, key: u64, sound: bool) {
        let v = media.video.clone().unwrap();
        for i in range {
            settled(&v, 1);
            if let Some(a) = media.audio.as_ref().filter(|_| sound) {
                settled(a, 3);
            }
            let len = if i == key { 6000 } else { 3000 };
            v.send_frame(
                &frame(i, len),
                i == key,
                1_000_000 + i * 16_667,
                Instant::now(),
            );
            for j in (3 * i..3 * i + 3).filter(|_| sound) {
                let a = media.audio.as_ref().unwrap();
                a.send_frame(
                    &frame(100 + j, 160),
                    false,
                    1_000_000 + j * 5_000,
                    Instant::now(),
                );
            }
            std::thread::sleep(Duration::from_micros(16_667));
        }
    }

    /// The whole session as a Chromecast sees it: the mirroring app launched as Chrome launches it, every codec we
    /// encode offered and the one it takes used, its limits kept, the frames decrypted and whole, in order, with
    /// their references and timestamps, Sender Reports answered (a round trip), and the app closed at the end.
    #[tokio::test]
    async fn a_chromecast_mirrors_in_the_codec_it_takes() {
        let fake = FakeCast::start(600.0).await;
        fake.tv.lock().unwrap().constraints = json!({"video": {
            "maxBitRate": 8_000_000, "maxDimensions": {"width": 1280, "height": 720}}});
        let d = cast_txt(fake.port);
        let mut s = cast_stream::start(&d, want(vec![AVC, HEVC, AV1], true))
            .await
            .unwrap();
        assert_eq!(s.codec, Some(AVC));
        assert_eq!((s.width, s.height, s.kbps), (1280, 720, 8000));
        {
            let t = fake.tv.lock().unwrap();
            assert_eq!(t.app_id, MIRRORING_APP);
            assert_eq!(t.launched["supportedAppTypes"], json!(["WEB"]));
            let offered: Vec<&str> = t.offer["offer"]["supportedStreams"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["codecName"].as_str().unwrap())
                .collect();
            assert_eq!(
                offered,
                ["h264", "hevc", "av1", "opus", "aac"],
                "Opus before AAC"
            );
            assert_eq!(t.offer["offer"]["supportedStreams"][0]["targetDelay"], 100);
        }
        // The control channel as mirror::run drives it.
        s.cmd
            .send(Cmd::Send(
                json!({"t": "start", "mode": "mirror", "audio": {"codec": "audio/opus"}}),
            ))
            .await
            .unwrap();
        event(&mut s.events, |v| v["t"] == "ready").await;
        let m = fake.mirrored().unwrap();
        let media = s.media.clone();
        tokio::task::spawn_blocking(move || send_video(&media, 0..30, 0, true))
            .await
            .unwrap();
        let video = frames(&m, true, 30).await;
        let ids: Vec<i64> = video.iter().map(|f| f.id).collect();
        assert_eq!(ids, (0..30).collect::<Vec<_>>());
        for (i, f) in video.iter().enumerate() {
            assert_eq!(f.key, i == 0, "frame {i}");
            assert_eq!(f.referenced, if i == 0 { 0 } else { i as u8 - 1 });
            assert_eq!(
                f.data,
                frame(i as u64, if i == 0 { 6000 } else { 3000 }),
                "frame {i}"
            );
            if i > 0 {
                // 16.667 ms on the 90 kHz clock (the pts are whole µs: a tick either way).
                let d = f.rtp_timestamp.wrapping_sub(video[i - 1].rtp_timestamp);
                assert!((1499..=1501).contains(&d), "{d}");
            }
        }
        let sound = frames(&m, false, 90).await;
        assert!(
            sound.iter().all(|f| f.key),
            "every sound frame stands alone"
        );
        assert_eq!(sound[89].data, frame(189, 160));
        assert_eq!(
            sound[1].rtp_timestamp.wrapping_sub(sound[0].rtp_timestamp),
            240
        );
        {
            let m = m.lock().unwrap();
            assert!(
                m.reports.iter().any(|(ssrc, _)| *ssrc == m.video),
                "Sender Reports"
            );
        }
        let stats = event(&mut s.events, |v| {
            v["t"] == "stats" && v["video"]["frames"] == 30
        })
        .await;
        assert_eq!(stats["way"], "cast-stream");
        assert_eq!(stats["delay_ms"], 100);
        assert_eq!(stats["receiver_delay_ms"], 100);
        assert!(
            stats["rtt_ms"].as_f64().is_some(),
            "a round trip from the reports: {stats}"
        );
        assert_eq!(stats["video"]["in_flight"], 0, "everything ACKed: {stats}");
        assert_eq!(stats["retransmits"], 0);

        s.cmd.send(Cmd::Send(json!({"t": "stop"}))).await.unwrap();
        for _ in 0..100 {
            if fake.tv.lock().unwrap().app.is_none() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let t = fake.tv.lock().unwrap();
        assert!(
            t.app.is_none() && t.log.iter().any(|l| l == "receiver STOP"),
            "{:?}",
            t.log
        );
    }

    /// Packets the TV lost come again when it NACKs them, a frame lost whole too, and the newest frame lost whole
    /// (the TV cannot know of it) comes again by itself, as a kickstart.
    #[tokio::test]
    async fn lost_packets_come_again() {
        let fake = FakeCast::start(600.0).await;
        let s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], false))
            .await
            .unwrap();
        let m = fake.mirrored().unwrap();
        // Frame 0 (6000 bytes) is 5 packets, the others 3.
        let lose = vec![
            (0, 1),
            (0, 4),
            (2, 0),
            (4, 0),
            (4, 1),
            (4, 2),
            (9, 0),
            (9, 1),
            (9, 2),
        ];
        m.lock().unwrap().lose = lose.clone();
        let media = s.media.clone();
        tokio::task::spawn_blocking(move || send_video(&media, 0..10, 0, false))
            .await
            .unwrap();
        let video = frames(&m, true, 10).await;
        let mut ids: Vec<i64> = video.iter().map(|f| f.id).collect();
        ids.sort();
        assert_eq!(ids, (0..10).collect::<Vec<_>>());
        for f in &video {
            assert_eq!(
                f.data,
                frame(f.id as u64, if f.id == 0 { 6000 } else { 3000 }),
                "frame {}",
                f.id
            );
        }
        let mut again = m.lock().unwrap().came_again.clone();
        again.sort();
        again.dedup();
        assert_eq!(again, lose);
        let st = s.media.video.as_ref().unwrap().stats();
        assert!(st["retransmits"].as_u64().unwrap() >= 6, "{st}");
        assert!(st["kickstarts"].as_u64().unwrap() >= 1, "{st}");
    }

    /// A PLI asks the encoder for a key frame; a new playout delay goes with the next frame, and the TV's feedback
    /// says it plays at it.
    #[tokio::test]
    async fn a_lost_picture_asks_for_a_key_frame_and_the_delay_changes_live() {
        let fake = FakeCast::start(600.0).await;
        let mut s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], false))
            .await
            .unwrap();
        let m = fake.mirrored().unwrap();
        let v = s.media.video.clone().unwrap();
        tokio::task::spawn_blocking(move || {
            for i in 0..3u64 {
                v.send_frame(&frame(i, 3000), i == 0, i * 16_667, Instant::now());
            }
        })
        .await
        .unwrap();
        frames(&m, true, 3).await;
        m.lock().unwrap().picture_lost = true;
        event(&mut s.events, |v| v["t"] == "keyframe").await;
        s.media.set_delay(60);
        let v = s.media.video.clone().unwrap();
        tokio::task::spawn_blocking(move || {
            v.send_frame(&frame(3, 3000), true, 3 * 16_667, Instant::now());
            v.send_frame(&frame(4, 3000), false, 4 * 16_667, Instant::now());
        })
        .await
        .unwrap();
        let got = frames(&m, true, 5).await;
        assert_eq!(got[3].new_delay_ms, 60);
        assert_eq!(got[4].new_delay_ms, 0, "said once");
        let stats = event(&mut s.events, |v| {
            v["t"] == "stats" && v["receiver_delay_ms"] == 60
        })
        .await;
        assert_eq!(stats["delay_ms"], 60);
    }

    /// With nothing heard back, frames pile up in flight until the playout delay could not be kept: then they are
    /// dropped and a key frame is asked for, deltas wait for it, and the frame ids the TV sees have no gap.
    #[tokio::test]
    async fn too_much_in_flight_waits_for_a_key_frame() {
        let fake = FakeCast::start(600.0).await;
        let mut s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], false))
            .await
            .unwrap();
        let m = fake.mirrored().unwrap();
        m.lock().unwrap().mute = true;
        let v = s.media.video.clone().unwrap();
        let v2 = v.clone();
        tokio::task::spawn_blocking(move || {
            for i in 0..20u64 {
                v2.send_frame(&frame(i, 3000), i == 0, i * 16_667, Instant::now());
            }
        })
        .await
        .unwrap();
        event(&mut s.events, |v| v["t"] == "keyframe").await;
        assert!(
            v.stats()["dropped"].as_u64().unwrap() >= 10,
            "{}",
            v.stats()
        );
        m.lock().unwrap().mute = false;
        // The TV's feedback frees the window; the key frame the encoder makes is the next frame id.
        frames(&m, true, 5).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        tokio::task::spawn_blocking(move || {
            v.send_frame(&frame(20, 3000), false, 20 * 16_667, Instant::now());
            v.send_frame(&frame(21, 6000), true, 21 * 16_667, Instant::now());
            v.send_frame(&frame(22, 3000), false, 22 * 16_667, Instant::now());
        })
        .await
        .unwrap();
        let got = frames(&m, true, 7).await;
        let ids: Vec<i64> = got.iter().map(|f| f.id).collect();
        assert_eq!(ids, (0..7).collect::<Vec<_>>());
        assert!(
            got[5].key && got[5].data == frame(21, 6000),
            "{:?}",
            got[5].key
        );
        assert_eq!(got[6].data, frame(22, 3000));
    }

    /// A TV that takes no sound offered mirrors without it: the start's sound is refused as a Luch receiver refuses
    /// it.
    #[tokio::test]
    async fn a_tv_without_opus_mirrors_silent() {
        let fake = FakeCast::start(600.0).await;
        fake.tv.lock().unwrap().takes = vec!["h264"];
        let mut s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], true))
            .await
            .unwrap();
        assert!(s.media.audio.is_none());
        s.cmd
            .send(Cmd::Send(
                json!({"t": "start", "audio": {"codec": "audio/opus"}}),
            ))
            .await
            .unwrap();
        let e = event(&mut s.events, |v| v["t"] == "error").await;
        assert_eq!(
            (e["code"].as_str(), e["detail"].as_str()),
            (Some("codec"), Some("audio/opus"))
        );
        s.cmd.send(Cmd::Send(json!({"t": "start"}))).await.unwrap();
        event(&mut s.events, |v| v["t"] == "ready").await;
    }

    /// A TV that takes AAC and no Opus gets AAC-LC: the capture's 5 ms PCM frames come out as ADTS frames of 1024
    /// samples, each whole, decrypted, 1024 apart on the 48 kHz clock; and the start's sound is taken.
    #[tokio::test]
    async fn a_tv_without_opus_gets_aac() {
        let fake = FakeCast::start(600.0).await;
        fake.tv.lock().unwrap().takes = vec!["h264", "aac"];
        let mut s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], true))
            .await
            .unwrap();
        assert_eq!(s.media.sound, Some(aac::MIME));
        {
            let t = fake.tv.lock().unwrap();
            let aac = &t.offer["offer"]["supportedStreams"][2];
            assert_eq!(
                (aac["codecName"].as_str(), aac["rtpPayloadType"].as_u64()),
                (Some("aac"), Some(127))
            );
            assert_eq!(
                (aac["sampleRate"].as_u64(), aac["channels"].as_u64()),
                (Some(48_000), Some(2))
            );
        }
        s.cmd
            .send(Cmd::Send(
                json!({"t": "start", "audio": {"codec": "audio/pcm"}}),
            ))
            .await
            .unwrap();
        event(&mut s.events, |v| v["t"] == "ready").await;
        let a = s.media.audio.clone().unwrap();
        tokio::task::spawn_blocking(move || {
            for i in 0..200u64 {
                // The sound as fast as the TV takes it: never more in flight than the playout delay, which a
                // sender drops, however slowly a busy machine runs the fake.
                settled(&a, 1);
                let pcm: Vec<u8> = (0..240u64)
                    .flat_map(|n| {
                        let x =
                            ((i * 240 + n) as f64 * 440.0 * std::f64::consts::TAU / 48_000.0).sin();
                        let v = ((x * 8000.0) as i16).to_le_bytes();
                        [v, v].concat()
                    })
                    .collect();
                a.send_frame(&pcm, false, 1_000_000 + i * 5000, Instant::now());
            }
        })
        .await
        .unwrap();
        let m = fake.mirrored().unwrap();
        let got = frames(&m, false, 44).await;
        for f in &got {
            assert!(f.key);
            assert_eq!(&f.data[..2], &[0xff, 0xf1], "ADTS, MPEG-4, no CRC");
            assert_eq!(f.data[2], 0x4c, "AAC-LC, 48 kHz, stereo");
            let len = ((f.data[3] as usize & 3) << 11)
                | (f.data[4] as usize) << 3
                | (f.data[5] as usize >> 5);
            assert_eq!(len, f.data.len(), "frame {}", f.id);
        }
        for w in got.windows(2) {
            assert_eq!(w[1].rtp_timestamp.wrapping_sub(w[0].rtp_timestamp), 1024);
        }
    }

    /// Every socket to the TV leaves from the interface it is on, as every other luchd socket does (a full-tunnel
    /// VPN must not carry it): the CASTV2 connection and the media's UDP, here loopback's.
    #[tokio::test]
    async fn the_sockets_are_bound_to_the_tvs_interface() {
        assert_eq!(crate::tv::iface_for(LOOPBACK).as_deref(), Some("lo"));
        assert_eq!(
            crate::tv::iface_for("192.0.2.1".parse().unwrap()),
            None,
            "TEST-NET is on no interface"
        );
        let fake = FakeCast::start(600.0).await;
        let d = cast_txt(fake.port);
        assert_eq!(crate::tv::ifname_of(&d).as_deref(), Some("lo"));
        let named = Device {
            ifname: "lo".into(),
            ..d.clone()
        };
        assert_eq!(
            crate::tv::ifname_of(&named).as_deref(),
            Some("lo"),
            "where it was found"
        );

        let tls = crate::tv::castv2::connect_tls(&d).await.unwrap();
        let tcp = socket2::SockRef::from(tls.get_ref().0);
        assert_eq!(tcp.device().unwrap().as_deref(), Some(&b"lo"[..]));

        let s = cast_stream::start(&d, want(vec![AVC], true)).await.unwrap();
        let v = s.media.video.clone().unwrap();
        let udp = socket2::SockRef::from(v.socket());
        assert_eq!(udp.device().unwrap().as_deref(), Some(&b"lo"[..]));
        assert_eq!(v.socket().local_addr().unwrap().ip(), LOOPBACK);
        let media = s.media.clone();
        tokio::task::spawn_blocking(move || send_video(&media, 0..3, 0, false))
            .await
            .unwrap();
        let m = fake.mirrored().unwrap();
        frames(&m, true, 3).await;
        assert_eq!(m.lock().unwrap().from.unwrap().ip(), LOOPBACK);
    }

    /// A TV found at an IPv6 address mirrors over IPv6: the connection, the offer and the media in its family.
    #[tokio::test]
    async fn a_tv_at_an_ipv6_address_mirrors() {
        if !crate::find::tests::has_v6() {
            return;
        }
        let six: IpAddr = std::net::Ipv6Addr::LOCALHOST.into();
        let fake = FakeCast::start_on(six, 600.0).await;
        let txt = crate::txt_map(&[
            b"id=6f".to_vec(),
            b"fn=Living room TV".to_vec(),
            b"ca=4101".to_vec(),
        ]);
        let d = mdns::device("::1", fake.port, &txt).unwrap();
        let s = cast_stream::start(&d, want(vec![AVC], true)).await.unwrap();
        assert_eq!(fake.tv.lock().unwrap().peers[0].ip(), six);
        let v = s.media.video.clone().unwrap();
        assert_eq!(v.socket().local_addr().unwrap().ip(), six);
        let media = s.media.clone();
        tokio::task::spawn_blocking(move || send_video(&media, 0..5, 0, false))
            .await
            .unwrap();
        let m = fake.mirrored().unwrap();
        let got = frames(&m, true, 5).await;
        assert_eq!(got[4].data, frame(4, 3000));
        assert_eq!(m.lock().unwrap().from.unwrap().ip(), six);
    }

    /// A TV that says CAST_INIT_TIMEOUT to the LAUNCH and has the app up all the same (a TCL's Cast on Android 9)
    /// mirrors: the app is asked after, not given up on.
    #[tokio::test]
    async fn a_launch_that_timed_out_on_the_tv_but_came_up_mirrors() {
        let fake = FakeCast::start(600.0).await;
        fake.tv.lock().unwrap().slow_launch = true;
        let s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], false))
            .await
            .unwrap();
        assert!(s.media.video.is_some());
        assert_eq!(fake.tv.lock().unwrap().app_id, MIRRORING_APP);
    }

    /// A TV without the audio mirroring app (an XGIMI's mediashell says NOT_FOUND) takes the sound alone through the
    /// mirroring one.
    #[tokio::test]
    async fn sound_only_without_the_audio_app_goes_through_the_mirroring_one() {
        let fake = FakeCast::start(600.0).await;
        fake.tv.lock().unwrap().lacks = vec![AUDIO_APP];
        let s = cast_stream::start(&cast_txt(fake.port), want(vec![], true))
            .await
            .unwrap();
        assert_eq!(s.codec, None);
        assert!(s.media.video.is_none() && s.media.audio.is_some());
        assert_eq!(fake.tv.lock().unwrap().app_id, MIRRORING_APP);
    }

    /// Sound only launches the audio mirroring app and offers Opus alone; a TV that takes nothing offered says no,
    /// and its app is closed again.
    #[tokio::test]
    async fn sound_only_and_a_refusal() {
        let fake = FakeCast::start(600.0).await;
        let s = cast_stream::start(&cast_txt(fake.port), want(vec![], true))
            .await
            .unwrap();
        assert_eq!(s.codec, None);
        assert!(s.media.video.is_none() && s.media.audio.is_some());
        {
            let t = fake.tv.lock().unwrap();
            assert_eq!(t.app_id, AUDIO_APP);
            let offered: Vec<&str> = t.offer["offer"]["supportedStreams"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["codecName"].as_str().unwrap())
                .collect();
            assert_eq!(offered, ["opus", "aac"], "the sound alone");
        }
        drop(s);
        fake.tv.lock().unwrap().takes = vec!["vp8"];
        let e = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], true))
            .await
            .err()
            .unwrap();
        assert!(e.contains("no supported streams"), "{e}");
        assert!(fake.tv.lock().unwrap().app.is_none(), "closed again");
    }

    /// The TV's volume goes through the session; the mirroring app closed on the TV (or taken by another phone)
    /// stops the mirror and ends the session.
    #[tokio::test]
    async fn volume_and_the_end_on_the_tv() {
        let fake = FakeCast::start(600.0).await;
        let mut s = cast_stream::start(&cast_txt(fake.port), want(vec![AVC], false))
            .await
            .unwrap();
        let v = s
            .session
            .ask(Ask::Volume(json!({"t": "volume", "level": 40})))
            .await
            .unwrap();
        assert_eq!(v["level"], 40);
        assert!(s
            .session
            .ask(Ask::Cmd(json!({"do": "pause"})))
            .await
            .is_err());
        fake.take_over();
        let stop = event(&mut s.events, |v| v["t"] == "stop").await;
        assert_eq!(stop["reason"], "screen_closed");
        for _ in 0..100 {
            if s.session.ended() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the session did not end");
    }
}

/// The whole way a front-end goes: both fakes at one address are one row with two transports; Cast plays on the
/// best (Cast), the hidden choice on the other (DLNA); MediaState, MediaCmd, SetVolume and StopCast work on both,
/// MediaStateChanged tells; the row offers mirroring, and the playout delay can be set.
#[tokio::test]
async fn tvs_play_through_the_dbus_api() {
    use zbus::Connection;
    // No Wi-Fi Direct sightings from another test in this list.
    let _seen = crate::p2p::sightings::isolated().await;
    let Ok(client) = Connection::session().await else {
        eprintln!("no session bus: skipped");
        return;
    };
    let dlna_tv = FakeRenderer::start(600.0).await;
    let cast_tv = FakeCast::start(600.0).await;
    let tvs = Tvs::new();
    let http = reqwest::Client::new();
    tvs.saw(
        ssdp::describe(&http, &dlna_tv.location)
            .await
            .unwrap()
            .unwrap(),
    );
    tvs.saw(cast_txt(cast_tv.port));
    let (discovery, _worker) = crate::discovery::Discovery::new();
    let st = crate::Shared::default();
    let finder = crate::find::Finder::new(crate::find::Ctx {
        st: st.clone(),
        sender_id: "test".into(),
        host: "Linux Laptop".into(),
        discovery: discovery.clone(),
    });
    let luch = crate::Luch {
        st,
        sender_id: "test".into(),
        host: "Linux Laptop".into(),
        discovery,
        ident: None,
        finder,
        tvs: tvs.clone(),
        http,
        upd: Default::default(),
    };
    let server = zbus::connection::Builder::session()
        .unwrap()
        .serve_at(luch_proto::DBUS_PATH, luch)
        .unwrap()
        .build()
        .await
        .unwrap();
    let dest = server.unique_name().unwrap().to_owned();
    let rule = zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .member("MediaStateChanged")
        .unwrap()
        .build();
    let mut signals = zbus::MessageStream::for_match_rule(rule, &client, None)
        .await
        .unwrap();
    macro_rules! call {
        ($m:expr, $args:expr) => {
            client
                .call_method(
                    Some(dest.as_str()),
                    luch_proto::DBUS_PATH,
                    Some(luch_proto::DBUS_NAME),
                    $m,
                    $args,
                )
                .await
        };
    }
    let rows: Vec<luch_proto::ReceiverRow> = call!("Receivers", &())
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(rows.len(), 1, "one TV, one row: {rows:?}");
    let id = rows[0].0.clone();
    assert!(id.starts_with("cast:"), "Cast ranks above DLNA: {rows:?}");
    assert_eq!(rows[0].1, "Living room TV");
    let devices: String = call!("Devices", &()).unwrap().body().deserialize().unwrap();
    let devices: Value = serde_json::from_str(&devices).unwrap();
    assert_eq!(devices[0]["kind"], "cast");
    assert_eq!(devices[0]["transports"][1]["kind"], "dlna");
    let caps: String = call!("Capabilities", &(id.as_str()))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert!(caps.contains("\"media\""), "{caps}");

    let items = video_and_subs();
    let kind: String = call!(
        "Cast",
        &(id.as_str(), &items[..1], r#"{"title":"Holiday"}"#)
    )
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    assert_eq!(kind, "media");
    next_signal(&mut signals, "playing").await;
    assert!(cast_tv
        .tv
        .lock()
        .unwrap()
        .log
        .iter()
        .any(|l| l == "media LOAD"));
    let state: String = call!("MediaState", &(id.as_str()))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert!(state.contains("\"playing\""), "{state}");
    call!("MediaCmd", &(id.as_str(), r#"{"do":"pause"}"#)).unwrap();
    next_signal(&mut signals, "paused").await;
    let vol: String = call!("SetVolume", &(id.as_str(), "40"))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(serde_json::from_str::<Value>(&vol).unwrap()["level"], 40);
    // It mirrors without a Luch app (the session itself is tested above: a real capture is not for a test).
    assert!(caps.contains("\"mirror\""), "{caps}");
    let connect = call!("Connect", &(id.as_str())).unwrap_err().to_string();
    assert!(connect.contains("Mirror and Cast reach it"), "{connect}");
    let bad = call!("Mirror", &(id.as_str(), "nonsense"))
        .unwrap_err()
        .to_string();
    assert!(bad.contains("source must be"), "{bad}");
    call!("SetPlayoutDelay", &("", 60u32)).unwrap();
    let not = call!("SetPlayoutDelay", &(id.as_str(), 60u32))
        .unwrap_err()
        .to_string();
    assert!(not.contains("is not mirroring through Cast"), "{not}");
    let range = call!("SetPlayoutDelay", &("", 0u32))
        .unwrap_err()
        .to_string();
    assert!(range.contains("1..5000"), "{range}");
    call!("SetPlayoutDelay", &("", 100u32)).unwrap();
    call!("StopCast", &(id.as_str())).unwrap();
    assert_eq!(
        next_signal(&mut signals, "stopped").await["reason"],
        "sender"
    );

    // The hidden choice: the same row over DLNA.
    let kind: String = call!(
        "Cast",
        &(id.as_str(), &items[..1], r#"{"transport":"dlna"}"#)
    )
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    assert_eq!(kind, "media");
    next_signal(&mut signals, "playing").await;
    assert!(dlna_tv.actions().contains(&"SetAVTransportURI".to_string()));
    call!("MediaCmd", &(id.as_str(), r#"{"do":"seek","pos":120}"#)).unwrap();
    call!("StopCast", &(id.as_str())).unwrap();
    assert_eq!(
        next_signal(&mut signals, "stopped").await["reason"],
        "sender"
    );
    assert_eq!(dlna_tv.av.lock().unwrap().state, "STOPPED");
    let e = call!(
        "Cast",
        &(id.as_str(), &items[..1], r#"{"transport":"luch"}"#)
    )
    .unwrap_err()
    .to_string();
    assert!(e.contains("cannot be reached that way"), "{e}");
    let state: String = call!("MediaState", &(id.as_str()))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(state, "{}");

    // Photos and slides, in the same test: luchd's file server is one for the process, on the first test's runtime.
    let devices: String = call!("Devices", &()).unwrap().body().deserialize().unwrap();
    assert!(
        devices.contains("\"doc\""),
        "a Cast row shows documents: {devices}"
    );

    // Three photos, a slideshow every 2 s: they turn on their own; pause holds them.
    let photos = pictures(3);
    let kind: String = call!("Cast", &(id.as_str(), &photos, r#"{"interval":2}"#))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    assert_eq!(kind, "photo");
    let v = next_signal(&mut signals, "playing").await;
    assert_eq!(
        (v["photos"].as_u64(), v["interval"].as_f64()),
        (Some(3), Some(2.0))
    );
    let turned = timeout(Duration::from_secs(5), async {
        loop {
            let v = next_signal(&mut signals, "playing").await;
            if v["photo_index"] == 1 {
                return v;
            }
        }
    })
    .await
    .expect("the slideshow turned");
    assert_eq!(turned["by"], "sender");
    call!("MediaCmd", &(id.as_str(), r#"{"do":"pause"}"#)).unwrap();
    next_signal(&mut signals, "paused").await;
    call!("StopCast", &(id.as_str())).unwrap();
    assert_eq!(
        next_signal(&mut signals, "stopped").await["reason"],
        "sender"
    );

    // A presentation: its pages as pictures, turned from the presenter view or with DocPage.
    if std::process::Command::new("pdftoppm")
        .arg("-v")
        .output()
        .is_err()
    {
        eprintln!("pdftoppm missing: the presentation skipped");
        return;
    }
    let dir = std::env::temp_dir().join(format!("luch-deck-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("talk.pdf");
    std::fs::write(&file, pdf(4)).unwrap();
    let loads_before = cast_tv.tv.lock().unwrap().loads.len();
    let t = std::time::Instant::now();
    let url: String = call!("Present", &(id.as_str(), file.to_string_lossy().as_ref()))
        .unwrap()
        .body()
        .deserialize()
        .unwrap();
    eprintln!("Present to the fake Chromecast took {:?}", t.elapsed());
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let v = next_signal(&mut signals, "playing").await;
    assert_eq!(
        (v["photos"].as_u64(), v["photo_index"].as_u64()),
        (Some(4), Some(0))
    );
    for (what, want) in [
        ("next", "2/4"),
        ("4", "4/4"),
        ("next", "4/4"),
        ("prev", "3/4"),
    ] {
        let t = std::time::Instant::now();
        let r: String = call!("DocPage", &(id.as_str(), what))
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        eprintln!("DocPage {what}: {r} in {:?}", t.elapsed());
        assert_eq!(r, want);
    }
    {
        let tv = cast_tv.tv.lock().unwrap();
        let loads = &tv.loads[loads_before..];
        assert_eq!(loads.len(), 4, "{loads:?}");
        for (l, n) in loads.iter().zip([1, 2, 4, 3]) {
            assert!(l.ends_with(&format!("/slide-{n}.jpg")), "{l}");
        }
    }
    // The page is the TV's own picture: fetched from luchd's file server as a JPEG.
    let last = cast_tv.tv.lock().unwrap().loads.last().unwrap().clone();
    let jpeg = reqwest::get(&last).await.unwrap().bytes().await.unwrap();
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    // B in the presenter view, `luchctl blank`: a black picture, where GStreamer can make one.
    match call!("Annotate", &(id.as_str(), r#"{"t":"blank","on":true}"#)) {
        Ok(_) => {
            let last = cast_tv.tv.lock().unwrap().loads.last().unwrap().clone();
            assert!(last.ends_with("/black.jpg"), "{last}");
            call!("Annotate", &(id.as_str(), r#"{"t":"blank","on":false}"#)).unwrap();
            let last = cast_tv.tv.lock().unwrap().loads.last().unwrap().clone();
            assert!(last.ends_with("/slide-3.jpg"), "{last}");
        }
        Err(e) => assert!(e.to_string().contains("cannot black"), "{e}"),
    }
    let ink = call!(
        "Annotate",
        &(id.as_str(), r#"{"t":"pointer","x":0.5,"y":0.5}"#)
    )
    .unwrap_err()
    .to_string();
    assert!(ink.contains("only a Luch receiver"), "{ink}");
    call!("StopCast", &(id.as_str())).unwrap();
    assert_eq!(
        next_signal(&mut signals, "stopped").await["reason"],
        "sender"
    );
    let over = reqwest::get(&url).await.unwrap().status();
    assert_eq!(over, 404, "the presenter view ends with the slides");
}

// ---------- against a real renderer ----------

/// A WAV of `secs` seconds of silence (8 kHz, 8-bit mono): something any renderer decodes.
fn silence(secs: u32) -> Vec<u8> {
    let n = 8000 * secs;
    let mut w = Vec::with_capacity(44 + n as usize);
    w.extend_from_slice(b"RIFF");
    w.extend_from_slice(&(36 + n).to_le_bytes());
    w.extend_from_slice(b"WAVEfmt ");
    w.extend_from_slice(&[16, 0, 0, 0, 1, 0, 1, 0]);
    w.extend_from_slice(&8000u32.to_le_bytes());
    w.extend_from_slice(&8000u32.to_le_bytes());
    w.extend_from_slice(&[1, 0, 8, 0]);
    w.extend_from_slice(b"data");
    w.extend_from_slice(&n.to_le_bytes());
    w.resize(44 + n as usize, 128);
    w
}

/// luchd against gmediarender (gmrender-resurrect), a real UPnP renderer, found over SSDP like a TV. Run by
/// contrib/tv-test/gmediarender.sh in Docker, with its sinks faked: no sound comes out.
#[tokio::test]
#[ignore]
async fn a_real_renderer_plays_what_luchd_casts() {
    let name =
        std::env::var("LUCH_REAL_RENDERER").expect("LUCH_REAL_RENDERER: the renderer's name");
    let http = reqwest::Client::new();
    let mut found = None;
    for _ in 0..5 {
        for a in ssdp::search(
            ssdp::Target {
                to: ssdp::GROUP.into(),
                ttl: 0,
            },
            Duration::from_secs(2),
        )
        .await
        .unwrap()
        {
            if let Ok(Some(d)) = ssdp::describe(&http, &a.location).await {
                if d.name == name {
                    found = Some(d);
                }
            }
        }
        if found.is_some() {
            break;
        }
    }
    let d = found.expect("the renderer did not answer");
    eprintln!("found {} ({}) at {}:{}", d.name, d.model, d.address, d.port);
    let me = local_for(d.address).unwrap();
    let srv = cast::Server::serve(TcpListener::bind((me, 0)).await.unwrap()).unwrap();
    let wav = temp("Silence.wav", &silence(20));
    let msg = cast::build(
        &[wav.to_string_lossy().into()],
        &cast::Options::default(),
        &srv,
        d.address,
        me,
    )
    .unwrap();
    let started = std::time::Instant::now();
    let (s, mut rx) = play(&d, Media::from_message(&msg).unwrap(), &http)
        .await
        .unwrap();
    // A renderer says PLAYING at once; it plays once it knows how long the file is.
    let p = until(&mut rx, |v| v["state"] == "playing" && v["dur"].is_number()).await;
    eprintln!("playing after {} ms: {p}", started.elapsed().as_millis());
    let cmd = |c: Value| s.ask(Ask::Cmd(c));
    let t = std::time::Instant::now();
    cmd(json!({"do": "pause"})).await.unwrap();
    until(&mut rx, is("paused")).await;
    eprintln!("paused after {} ms", t.elapsed().as_millis());
    cmd(json!({"do": "seek", "pos": 15})).await.unwrap();
    until(&mut rx, |v| {
        v["pos"].as_f64().is_some_and(|p| (p - 15.0).abs() < 1.5)
    })
    .await;
    let v = s
        .ask(Ask::Volume(json!({"t": "volume", "level": 30})))
        .await
        .unwrap();
    assert_eq!(v["level"], 30);
    cmd(json!({"do": "play"})).await.unwrap();
    until(&mut rx, is("playing")).await;
    let end = until(&mut rx, is("stopped")).await;
    eprintln!("ended: {end}");
    assert_eq!(end["reason"], "ended");
}

#[test]
fn airplay_rows_rank_between_cast_and_dlna_and_speakers_have_no_screen() {
    let txt = |model: &str, features: &str| {
        crate::txt_map(&[
            b"deviceid=A2:8C:C9:00:40:60".to_vec(),
            format!("model={model}").into_bytes(),
            format!("features={features}").into_bytes(),
        ])
    };
    let air = |name: &str, address: &str, model: &str, features: &str| {
        crate::airplay::from_airplay(name, address, 7000, &txt(model, features), "eth0").unwrap()
    };
    // An Apple TV: screen mirroring (7), the play queue (49), photos (1), transient pairing (48), sound (9).
    let tv_bits = format!(
        "{:#x},{:#x}",
        1u32 << 0 | 1 << 1 | 1 << 7 | 1 << 9,
        1u32 << (48 - 32) | 1 << (49 - 32)
    );
    let apple_tv = air("Living room TV", "192.168.1.50", "AppleTV14,1", &tv_bits);
    let row = describe(&group([Entry::from(&apple_tv)])[0]);
    assert!(row.get("screen").is_none(), "{row}");
    for c in ["mirror", "media", "photo", "audio"] {
        assert!(
            row["can"].as_array().unwrap().contains(&json!(c)),
            "{c}: {row}"
        );
    }
    // A HomePod says it has video bits like any Apple device, but its model is a speaker's.
    let homepod = air("Kitchen", "192.168.1.51", "AudioAccessory5,1", &tv_bits);
    // A speaker of another maker: sound only by its features.
    let speaker_bits = format!("{:#x},{:#x}", 1u32 << 9, 1u32 << (48 - 32));
    let speaker = air("Bedroom speaker", "192.168.1.52", "Speaker1", &speaker_bits);
    for d in [&homepod, &speaker] {
        let row = describe(&group([Entry::from(d)])[0]);
        assert_eq!(row["screen"], json!(false), "{row}");
        let can = row["can"].as_array().unwrap();
        assert!(can.contains(&json!("audio")), "{row}");
        for c in ["mirror", "media", "photo"] {
            assert!(!can.contains(&json!(c)), "{c}: {row}");
        }
    }
    // A TV with Cast, AirPlay and DLNA: Cast leads, AirPlay before DLNA.
    let mut tv = apple_tv.clone();
    tv.address = "192.168.1.40".parse().unwrap();
    let groups = group([
        entry(Kind::Dlna, "dlna:a", "192.168.1.40"),
        Entry::from(&tv),
        entry(Kind::Cast, "cast:a", "192.168.1.40"),
    ]);
    let kinds: Vec<Kind> = groups[0].ways.iter().map(|w| w.kind).collect();
    assert_eq!(kinds, [Kind::Cast, Kind::AirPlay, Kind::Dlna]);
    // Without Cast, AirPlay plays links before DLNA; an AirPlay that only mirrors comes after DLNA, which still
    // shows its screen in the row.
    let groups = group([
        entry(Kind::Dlna, "dlna:a", "192.168.1.40"),
        Entry::from(&tv),
    ]);
    assert_eq!(groups[0].ways[0].kind, Kind::AirPlay);
    let mirror_only = format!("{:#x},{:#x}", 1u32 << 7 | 1 << 9, 1u32 << (48 - 32));
    let mut m = air("Living room TV", "192.168.1.40", "OLED65C5", &mirror_only);
    m.address = "192.168.1.40".parse().unwrap();
    let groups = group([Entry::from(&m), entry(Kind::Dlna, "dlna:a", "192.168.1.40")]);
    assert_eq!(groups[0].ways[0].kind, Kind::Dlna);
    let row = describe(&groups[0]);
    assert!(
        row["can"].as_array().unwrap().contains(&json!("mirror")),
        "{row}"
    );
    assert!(row.get("screen").is_none());
}

/// assets/transports/ways.json is what every app shows of a way when luchd says nothing (an older luchd, the Mac,
/// Windows and Android copies): each way's `can` there is what luchd sends for a row of that way.
#[test]
fn the_shared_words_can_what_luchd_says() {
    let ways: Value =
        serde_json::from_str(include_str!("../../../assets/transports/ways.json")).unwrap();
    let shared = |way: &str| -> std::collections::BTreeSet<String> {
        ways["ways"][way]["can"]
            .as_array()
            .unwrap_or_else(|| panic!("{way} has no can"))
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect()
    };
    let ours = |can: &[&str]| -> std::collections::BTreeSet<String> {
        can.iter().map(|c| c.to_string()).collect()
    };
    // Each kind luchd has is a way of the same name; Miracast over the network ("via": "mice") is one more.
    for k in [
        Kind::Luch,
        Kind::Cast,
        Kind::AirPlay,
        Kind::Dlna,
        Kind::Miracast,
    ] {
        assert_eq!(shared(k.as_str()), ours(k.can()), "{k:?}");
    }
    assert_eq!(shared("mice"), ours(Kind::Miracast.can()));
    // A browser running the web receiver is a Luch row with its own can.
    assert_eq!(shared("browser"), ours(&luch_can("web-0b6f")));
    assert_eq!(shared("luch"), ours(&luch_can("3f0c2a8e-9d1b-4c7e")));
    // And the rows luchd sends say the same: one of each, as Devices gives them.
    let rows = group([
        entry(Kind::Cast, "cast:a", "192.168.1.70"),
        entry(Kind::AirPlay, "airplay:b", "192.168.1.71"),
        entry(Kind::Dlna, "dlna:c", "192.168.1.72"),
        entry(Kind::Miracast, "miracast:d", "192.168.1.73"),
    ]);
    for g in &rows {
        let t = &describe(g)["transports"][0];
        let way = match (t["kind"].as_str().unwrap(), t["via"].as_str()) {
            ("miracast", Some("mice")) => "mice",
            (k, _) => k,
        };
        let sent: std::collections::BTreeSet<String> = t["can"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect();
        assert_eq!(shared(way), sent, "{way}");
    }
}

// ---------- several pictures, slides ----------

/// `n` files that pass for JPEG pictures (the fakes fetch them, they do not decode them).
fn pictures(n: usize) -> Vec<String> {
    let dir = std::env::temp_dir().join(format!("luch-album-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    (0..n)
        .map(|i| {
            let p = dir.join(format!("photo {i}.jpg"));
            let mut b = vec![0xff, 0xd8, 0xff, 0xe0];
            b.extend(std::iter::repeat_n(i as u8, 2000));
            std::fs::write(&p, b).unwrap();
            p.to_string_lossy().into_owned()
        })
        .collect()
}

/// A PDF of `pages` empty 16:9 pages, its cross-reference table right.
fn pdf(pages: usize) -> Vec<u8> {
    let mut objs = vec![
        "<</Type/Catalog/Pages 2 0 R>>".to_string(),
        format!(
            "<</Type/Pages/Kids[{}]/Count {pages}>>",
            (0..pages)
                .map(|i| format!("{} 0 R", i + 3))
                .collect::<Vec<_>>()
                .join(" ")
        ),
    ];
    for _ in 0..pages {
        objs.push("<</Type/Page/Parent 2 0 R/MediaBox[0 0 480 270]>>".into());
    }
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut at = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        at.push(out.len());
        out.extend(format!("{} 0 obj{o}endobj\n", i + 1).bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).bytes());
    for a in at {
        out.extend(format!("{a:010} 00000 n \n").bytes());
    }
    out.extend(
        format!(
            "trailer<</Size {}/Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            objs.len() + 1
        )
        .bytes(),
    );
    out
}

/// An album of `n` pictures served to loopback, a black one for blanking, and a log of what was readied.
async fn album_of(srv: &cast::Server, n: usize) -> (album::Album, Arc<Mutex<Vec<usize>>>) {
    let mut files = pictures(n + 1);
    let black = files.pop().unwrap();
    let msg = cast::build(&files, &cast::Options::default(), srv, LOOPBACK, LOOPBACK).unwrap();
    let mut a = album::from_message(&msg).unwrap();
    let b = cast::build(&[black], &cast::Options::default(), srv, LOOPBACK, LOOPBACK).unwrap();
    a.blank = Some(album::from_message(&b).unwrap().items.remove(0));
    let readied = Arc::new(Mutex::new(Vec::new()));
    let r = readied.clone();
    a.prepare = Some(Arc::new(move |n| {
        r.lock().unwrap().push(n);
        Box::pin(async { Ok(()) })
    }));
    (a, readied)
}

#[tokio::test]
async fn a_chromecast_turns_through_an_album() {
    let fake = FakeCast::start(30.0).await;
    let d = cast_txt(fake.port);
    let srv = files().await;
    let (a, readied) = album_of(&srv, 3).await;
    let urls: Vec<String> = a.items.iter().map(|m| m.url.clone()).collect();
    let black = a.blank.clone().unwrap().url;
    let (s, mut rx) = show_photos(&d, a, &reqwest::Client::new()).await.unwrap();
    let v = until(&mut rx, is("playing")).await;
    assert_eq!(
        (v["photo_index"].as_u64(), v["photos"].as_u64()),
        (Some(0), Some(3))
    );
    let cmd = |c: Value| s.ask(Ask::Cmd(c));
    // Each turn is one LOAD of a picture (streamType NONE); the picture interrupted before it ends nothing.
    for (c, want) in [
        (json!({"do": "next"}), 1),
        (json!({"do": "photo_index", "index": 2}), 2),
        (json!({"do": "prev"}), 1),
    ] {
        let t = std::time::Instant::now();
        cmd(c).await.unwrap();
        eprintln!("a turn on the fake Chromecast took {:?}", t.elapsed());
        until(&mut rx, |v| v["photo_index"] == want).await;
    }
    // Next on the last picture, or the one shown, loads nothing.
    cmd(json!({"do": "photo_index", "index": 1})).await.unwrap();
    assert_eq!(
        fake.tv.lock().unwrap().loads,
        [&urls[0], &urls[1], &urls[2], &urls[1]].map(String::clone)
    );
    // Black, and back to the same picture.
    cmd(json!({"do": "blank", "on": true})).await.unwrap();
    until(&mut rx, |v| v["blank"] == true).await;
    cmd(json!({"do": "blank", "on": false})).await.unwrap();
    until(&mut rx, |v| v["blank"].is_null() && v["photo_index"] == 1).await;
    {
        let tv = fake.tv.lock().unwrap();
        assert_eq!(tv.loads[4..], [black, urls[1].clone()]);
        assert!(tv.loads.iter().all(|u| !u.is_empty()));
        assert!(
            tv.log.iter().filter(|l| *l == "receiver LAUNCH").count() == 1,
            "one launch"
        );
    }
    assert_eq!(*readied.lock().unwrap(), [0, 1, 2, 1, 1]);
    assert!(cmd(json!({"do": "photo_index", "index": 3})).await.is_err());
    assert!(cmd(json!({"do": "seek", "pos": 3})).await.is_err());
    // Stays while shown (no time passes on a picture), ends on Stop.
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!s.ended());
    s.ask(Ask::Stop).await.unwrap();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "sender");
}

#[tokio::test]
async fn a_dlna_tv_turns_through_an_album() {
    // A renderer that "plays" a picture for half a second and stops, as many do: the album stays.
    let fake = FakeRenderer::start(0.5).await;
    let http = reqwest::Client::new();
    let d = ssdp::describe(&http, &fake.location)
        .await
        .unwrap()
        .unwrap();
    let srv = files().await;
    let (a, _) = album_of(&srv, 3).await;
    let urls: Vec<String> = a.items.iter().map(|m| m.url.clone()).collect();
    let (s, mut rx) = show_photos(&d, a, &http).await.unwrap();
    let v = until(&mut rx, is("playing")).await;
    assert_eq!(v["photos"], 3);
    assert_eq!(fake.av.lock().unwrap().uri, urls[0]);
    let f = fake.av.lock().unwrap().fetches[0].clone();
    assert_eq!(f.headers["contentfeatures.dlna.org"], cast::DLNA_PHOTO);
    assert!(fake
        .av
        .lock()
        .unwrap()
        .meta
        .contains("object.item.imageItem.photo"));
    let t = std::time::Instant::now();
    s.ask(Ask::Cmd(json!({"do": "next"}))).await.unwrap();
    eprintln!("a turn on the fake DLNA TV took {:?}", t.elapsed());
    until(&mut rx, |v| v["photo_index"] == 1).await;
    assert_eq!(fake.av.lock().unwrap().uri, urls[1]);
    let acts = fake.actions();
    let tail: Vec<&str> = acts
        .iter()
        .map(String::as_str)
        .filter(|a| !a.starts_with("Get"))
        .collect();
    assert_eq!(
        tail,
        [
            "Stop",
            "SetAVTransportURI",
            "Play",
            "SetAVTransportURI",
            "Play"
        ]
    );
    // STOPPED after a while ends nothing; the TV showing something else does.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert!(!s.ended());
    s.ask(Ask::Cmd(json!({"do": "blank", "on": true})))
        .await
        .unwrap();
    until(&mut rx, |v| v["blank"] == true).await;
    fake.av.lock().unwrap().uri = "http://192.0.2.9/other.mp4".into();
    assert_eq!(until(&mut rx, is("stopped")).await["reason"], "replaced");
}

// ---------- this computer's sound to speakers without Luch (tv/live.rs) ----------

mod speakers {
    use super::*;
    use crate::tv::{
        cast_stream::{AUDIO_APP, MIRRORING_APP},
        live,
    };

    fn cast_speaker(port: u16, id: &str, name: &str, model: &str) -> Device {
        let txt = crate::txt_map(&[
            format!("id={id}").into_bytes(),
            format!("md={model}").into_bytes(),
            format!("fn={name}").into_bytes(),
            b"ca=199204".to_vec(),
        ]);
        mdns::device("127.0.0.1", port, &txt).unwrap()
    }

    /// Speakers are rows of their own: a Cast group never joins the device it is announced from, a Cast speaker
    /// and a DLNA renderer of sound alone say they have no screen, and how far behind they play.
    #[test]
    fn speakers_and_groups_are_rows_that_say_their_delay() {
        let mut tv = cast_speaker(8009, "tv", "Living room TV", "Chromecast");
        tv.control = Control::Cast;
        let group_at_tv = cast_speaker(32187, "g1", "Whole house", live::CAST_GROUP_MODEL);
        let nest = cast_speaker(8009, "n1", "Kitchen", "Google Nest Mini");
        let mut nest_entry = Entry::from(&nest);
        nest_entry.address = "192.168.1.90".into();
        let rows = group([Entry::from(&tv), Entry::from(&group_at_tv), nest_entry]);
        assert_eq!(rows.len(), 3, "{rows:?}");
        let by = |id: &str| rows.iter().find(|g| g.ways[0].id == id).unwrap();
        let g = describe(by("cast:g1"));
        assert_eq!(g["screen"], false);
        assert_eq!(g["group"], true);
        assert_eq!(g["can"], json!(["audio", "volume"]));
        assert_eq!(g["sound_ms"], live::CAST_HTTP_MS);
        assert_eq!(g["transports"][0]["sound_ms"], live::CAST_HTTP_MS);
        let n = describe(by("cast:n1"));
        assert_eq!(n["screen"], false);
        assert!(n.get("group").is_none());
        assert_eq!(n["sound_ms"], live::CAST_STREAM_MS);
        assert!(mirror_way(by("cast:n1"), "cast:n1", "mirror").is_none());
        assert_eq!(
            mirror_way(by("cast:g1"), "cast:g1", "audio").unwrap().id,
            "cast:g1"
        );
        let t = describe(by("cast:tv"));
        assert!(
            t.get("screen").is_none() && t.get("sound_ms").is_none(),
            "{t}"
        );
    }

    /// A renderer that does not answer GetProtocolInfo this time stays the speaker it said it was; a Cast speaker
    /// that refused Cast Streaming says the live stream's delay from then on.
    #[test]
    fn what_a_speaker_said_is_kept() {
        let tvs = Tvs::new();
        let speaker = |sink: Vec<String>| Device {
            id: "dlna:kept".into(),
            kind: Kind::Dlna,
            name: "Kitchen".into(),
            model: String::new(),
            address: "192.168.1.91".parse().unwrap(),
            port: 80,
            ifname: String::new(),
            control: Control::Dlna {
                av_transport: "http://192.168.1.91/av".into(),
                av_type: "urn:schemas-upnp-org:service:AVTransport:1".into(),
                rendering: None,
                sink,
            },
        };
        tvs.saw(speaker(vec!["http-get:*:audio/mpeg:*".into()]));
        tvs.saw(speaker(Vec::new()));
        assert!(!Entry::from(&tvs.device("dlna:kept").unwrap()).screen);
        let nest = Entry::from(&cast_speaker(8009, "n9", "Den", "Google Nest Audio"));
        assert_eq!(sound_ms(&nest), Some(live::CAST_STREAM_MS));
        live::refused_cast_streaming("cast:n9");
        assert_eq!(sound_ms(&nest), Some(live::CAST_HTTP_MS));
        assert!(live::worth_the_live_stream(
            "the Chromecast could not start its player: NOT_FOUND"
        ));
        assert!(!live::worth_the_live_stream(
            "Den (192.168.1.9:8009): connection refused"
        ));
    }

    /// The whole chain over D-Bus: a Cast speaker group and a DLNA speaker are listed as speakers; Mirror(…,
    /// "audio") has each play this computer's sound from a live stream (the group a LIVE LOAD of AAC or WAV, the
    /// renderer the WAV it said it plays), SetVolume reaches the speaker, StopMirror stops it.
    #[tokio::test]
    async fn a_cast_group_and_a_dlna_speaker_play_this_computers_sound() {
        use zbus::Connection;
        let _seen = crate::p2p::sightings::isolated().await;
        let Ok(client) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let dlna = FakeRenderer::start(600.0).await;
        dlna.av.lock().unwrap().sink = "http-get:*:audio/mpeg:*,http-get:*:audio/x-wav:*".into();
        let cast = FakeCast::start(600.0).await;
        let tvs = Tvs::new();
        let http = reqwest::Client::new();
        tvs.saw(
            ssdp::describe(&http, &dlna.location)
                .await
                .unwrap()
                .unwrap(),
        );
        tvs.saw(cast_speaker(
            cast.port,
            "g1",
            "Whole house",
            live::CAST_GROUP_MODEL,
        ));
        let (discovery, _worker) = crate::discovery::Discovery::new();
        let st = crate::Shared::default();
        let finder = crate::find::Finder::new(crate::find::Ctx {
            st: st.clone(),
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery: discovery.clone(),
        });
        let luch = crate::Luch {
            st,
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery,
            ident: None,
            finder,
            tvs: tvs.clone(),
            http,
            upd: Default::default(),
        };
        let server = zbus::connection::Builder::session()
            .unwrap()
            .serve_at(luch_proto::DBUS_PATH, luch)
            .unwrap()
            .build()
            .await
            .unwrap();
        let dest = server.unique_name().unwrap().to_owned();
        macro_rules! call {
            ($m:expr, $args:expr) => {
                client
                    .call_method(
                        Some(dest.as_str()),
                        luch_proto::DBUS_PATH,
                        Some(luch_proto::DBUS_NAME),
                        $m,
                        $args,
                    )
                    .await
            };
        }
        let devices: String = call!("Devices", &()).unwrap().body().deserialize().unwrap();
        let devices: Value = serde_json::from_str(&devices).unwrap();
        let rows = devices.as_array().unwrap();
        assert_eq!(rows.len(), 2, "{devices}");
        let row = |kind: &str| rows.iter().find(|r| r["kind"] == kind).unwrap().clone();
        let (g, d) = (row("cast"), row("dlna"));
        assert_eq!(
            (g["screen"].clone(), d["screen"].clone()),
            (json!(false), json!(false))
        );
        assert_eq!(g["group"], true);
        assert_eq!(d["sound_ms"], live::DLNA_MS);
        assert!(d["can"].as_array().unwrap().contains(&json!("audio")));
        let (gid, did) = (g["id"].as_str().unwrap(), d["id"].as_str().unwrap());

        // The group: a LIVE LOAD of the stream, fetched.
        call!("Mirror", &(gid, "audio")).unwrap();
        let want = live::for_cast(crate::tv::cast_stream::aac::available()).mime;
        {
            let t = cast.tv.lock().unwrap();
            assert_eq!(t.app_id, crate::tv::castv2::DEFAULT_MEDIA_RECEIVER);
            assert_eq!(t.load["streamType"], "LIVE");
            assert_eq!(t.load["contentType"], want.as_str());
            assert_eq!(t.fetched_type, want);
        }
        let again = call!("Mirror", &(gid, "audio")).unwrap_err().to_string();
        assert!(again.contains("already"), "{again}");
        let vol: String = call!("SetVolume", &(gid, "40"))
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&vol).unwrap()["level"], 40);
        call!("StopMirror", &(gid)).unwrap();
        timeout(Duration::from_secs(5), async {
            while cast.tv.lock().unwrap().app.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the group's player closed");

        // The DLNA speaker: the WAV it said it plays, with DLNA's live headers.
        call!("Mirror", &(did, "audio")).unwrap();
        {
            let a = dlna.av.lock().unwrap();
            assert!(
                a.meta.contains("http-get:*:audio/x-wav:DLNA.ORG_OP=00"),
                "{}",
                a.meta
            );
            let f = a.fetches.last().unwrap();
            assert_eq!(f.status, 200);
            assert_eq!(f.headers["content-type"], "audio/x-wav");
            assert_eq!(f.headers["transfermode.dlna.org"], "Streaming");
            assert!(!f.headers.contains_key("content-length"));
            assert!(a.actions.iter().any(|x| x == "Play"));
        }
        call!("StopMirror", &(did)).unwrap();
        timeout(Duration::from_secs(5), async {
            while dlna.av.lock().unwrap().actions.last().map(String::as_str) != Some("Stop") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the renderer stopped");

        // A renderer that plays only MP3 is told so.
        dlna.av.lock().unwrap().sink = "http-get:*:audio/mpeg:*".into();
        tvs.saw(
            ssdp::describe(&reqwest::Client::new(), &dlna.location)
                .await
                .unwrap()
                .unwrap(),
        );
        let e = call!("Mirror", &(did, "audio")).unwrap_err().to_string();
        assert!(e.contains("LPCM, WAV or AAC"), "{e}");
    }

    /// A Cast speaker without Cast Streaming's apps plays the sound from the live stream instead.
    #[tokio::test]
    async fn a_speaker_without_cast_streaming_takes_the_live_stream() {
        use zbus::Connection;
        let _seen = crate::p2p::sightings::isolated().await;
        let Ok(client) = Connection::session().await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let cast = FakeCast::start(600.0).await;
        cast.tv.lock().unwrap().lacks = vec![AUDIO_APP, MIRRORING_APP];
        let tvs = Tvs::new();
        // An id of its own: what it refused is remembered for the whole process.
        tvs.saw(cast_speaker(cast.port, "n2", "Kitchen", "Google Nest Mini"));
        let (discovery, _worker) = crate::discovery::Discovery::new();
        let st = crate::Shared::default();
        let finder = crate::find::Finder::new(crate::find::Ctx {
            st: st.clone(),
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery: discovery.clone(),
        });
        let luch = crate::Luch {
            st,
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
            .serve_at(luch_proto::DBUS_PATH, luch)
            .unwrap()
            .build()
            .await
            .unwrap();
        let dest = server.unique_name().unwrap().to_owned();
        client
            .call_method(
                Some(dest.as_str()),
                luch_proto::DBUS_PATH,
                Some(luch_proto::DBUS_NAME),
                "Mirror",
                &("cast:n2", "audio"),
            )
            .await
            .unwrap();
        let t = cast.tv.lock().unwrap();
        assert_eq!(t.load["streamType"], "LIVE");
        assert!(t.log.iter().any(|l| l.contains("LAUNCH")), "{:?}", t.log);
    }

    /// luchd on its own bus name with `tvs` listed: (the client's connection, the server's, its name).
    pub(super) async fn luchd_with(
        tvs: std::sync::Arc<Tvs>,
    ) -> Option<(zbus::Connection, zbus::Connection, String)> {
        let client = zbus::Connection::session().await.ok()?;
        let (discovery, _worker) = crate::discovery::Discovery::new();
        let st = crate::Shared::default();
        let finder = crate::find::Finder::new(crate::find::Ctx {
            st: st.clone(),
            sender_id: "test".into(),
            host: "Linux Laptop".into(),
            discovery: discovery.clone(),
        });
        let luch = crate::Luch {
            st,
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
            .serve_at(luch_proto::DBUS_PATH, luch)
            .unwrap()
            .build()
            .await
            .unwrap();
        let dest = server.unique_name().unwrap().to_string();
        Some((client, server, dest))
    }

    pub(super) async fn call(
        client: &zbus::Connection,
        dest: &str,
        method: &'static str,
        args: &(impl serde::Serialize + zbus::zvariant::DynamicType + Sync),
    ) -> zbus::Result<zbus::Message> {
        client
            .call_method(
                Some(dest),
                luch_proto::DBUS_PATH,
                Some(luch_proto::DBUS_NAME),
                method,
                args,
            )
            .await
    }

    /// Waits up to `secs` for the fake speaker's receiver app to be closed.
    async fn closed_within(cast: &FakeCast, secs: u64) -> bool {
        timeout(Duration::from_secs(secs), async {
            while cast.tv.lock().unwrap().app.is_some() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .is_ok()
    }

    /// A stop while the speaker is still being told to play (its LOAD in flight, never answered: a receiver may
    /// never answer a live stream that went quiet) ends the start within about 3 s, not at the LOAD's 30 s timeout,
    /// and the receiver app is closed on a connection of its own, as luch-win does.
    #[tokio::test]
    async fn a_speaker_stopped_while_its_load_hangs_is_let_go_and_closed() {
        let _seen = crate::p2p::sightings::isolated().await;
        let cast = FakeCast::start(600.0).await;
        cast.tv.lock().unwrap().load_takes = Duration::from_secs(60);
        let tvs = Tvs::new();
        tvs.saw(cast_speaker(
            cast.port,
            "g7",
            "Upstairs",
            live::CAST_GROUP_MODEL,
        ));
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let mirror = {
            let (client, dest) = (client.clone(), dest.clone());
            tokio::spawn(async move {
                call(&client, &dest, "Mirror", &("cast:g7", "audio"))
                    .await
                    .map(|_| ())
            })
        };
        // The LOAD is in: the speaker fetched the stream and holds its answer back.
        timeout(Duration::from_secs(20), async {
            while !cast
                .tv
                .lock()
                .unwrap()
                .log
                .iter()
                .any(|l| l == "media LOAD")
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the LOAD came");
        call(&client, &dest, "StopMirror", &("cast:g7"))
            .await
            .unwrap();
        let ended = timeout(Duration::from_secs(8), mirror)
            .await
            .expect("Mirror ended within 8 s of the stop, not at the LOAD's 30 s")
            .unwrap();
        let e = ended.unwrap_err().to_string();
        assert!(e.contains("stopped before it played"), "{e}");
        assert!(closed_within(&cast, 5).await, "the receiver app was closed");
    }

    /// Starts Mirror on the fake speaker `id`, waits for `ready` (what the fake got so far), then stops it: what
    /// Mirror answered, within `secs`.
    async fn mirror_stopped_when(
        cast: &FakeCast,
        id: &'static str,
        name: &'static str,
        ready: impl Fn(&super::fake_cast::Tv) -> bool,
        secs: u64,
    ) -> Option<String> {
        let tvs = Tvs::new();
        tvs.saw(cast_speaker(cast.port, id, name, live::CAST_GROUP_MODEL));
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return None;
        };
        let mirror = {
            let (client, dest) = (client.clone(), dest.clone());
            tokio::spawn(async move {
                call(&client, &dest, "Mirror", &(format!("cast:{id}"), "audio"))
                    .await
                    .map(|_| ())
            })
        };
        timeout(Duration::from_secs(60), async {
            while !ready(&cast.tv.lock().unwrap()) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the speaker got as far as the test wants");
        call(&client, &dest, "StopMirror", &(format!("cast:{id}")))
            .await
            .unwrap();
        let ended = timeout(Duration::from_secs(secs), mirror)
            .await
            .expect("Mirror answered")
            .unwrap();
        Some(ended.unwrap_err().to_string())
    }

    fn logged(t: &super::fake_cast::Tv, what: &str) -> bool {
        t.log.iter().any(|l| l == what)
    }

    /// A speaker start stopped before its LAUNCH went out (the speaker slow to take the connection) launches
    /// nothing, and leaves the receiver app another sender runs there alone (it is not ours to close).
    #[tokio::test]
    async fn a_speaker_start_let_go_of_before_its_launch_leaves_another_senders_app_alone() {
        let _seen = crate::p2p::sightings::TEST_LOCK.lock().await;
        let cast = FakeCast::start(600.0).await;
        {
            let mut t = cast.tv.lock().unwrap();
            t.app = Some("theirs".into());
            t.app_id = castv2::DEFAULT_MEDIA_RECEIVER.into();
            // Past the grace a stopped start gets.
            t.accept_takes = Duration::from_secs(5);
        }
        let Some(e) = mirror_stopped_when(&cast, "g11", "Hall", |t| !t.peers.is_empty(), 60).await
        else {
            return;
        };
        assert!(e.contains("stopped before it played"), "{e}");
        // Every connection it opened was taken and is done with.
        tokio::time::sleep(Duration::from_secs(7)).await;
        let t = cast.tv.lock().unwrap();
        assert!(!logged(&t, "receiver LAUNCH"), "{:?}", t.log);
        assert!(!logged(&t, "receiver STOP"), "{:?}", t.log);
        assert_eq!(t.app.as_deref(), Some("theirs"));
    }

    /// A speaker start stopped after its LAUNCH went out, before the app came up (a slow speaker), has that app
    /// closed once it is up: nothing of ours is left on the speaker.
    #[tokio::test]
    async fn a_speaker_start_let_go_of_while_its_app_comes_up_closes_it_once_up() {
        let _seen = crate::p2p::sightings::TEST_LOCK.lock().await;
        let cast = FakeCast::start(600.0).await;
        // Past the grace a stopped start gets, within the 20 s a LAUNCH is waited for.
        cast.tv.lock().unwrap().launch_takes = Duration::from_secs(6);
        let Some(e) =
            mirror_stopped_when(&cast, "g12", "Study", |t| logged(t, "receiver LAUNCH"), 60).await
        else {
            return;
        };
        assert!(e.contains("stopped before it played"), "{e}");
        // Up, then closed: by our own start, as soon as it saw it up.
        timeout(Duration::from_secs(60), async {
            while !logged(&cast.tv.lock().unwrap(), "receiver STOP") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the app it launched was closed");
        assert!(
            closed_within(&cast, 10).await,
            "the receiver app was closed"
        );
        assert!(!logged(&cast.tv.lock().unwrap(), "media LOAD"));
    }

    /// The sound stopped while the speaker was told to play, and the speaker answered within the grace: Mirror
    /// does not answer Ok for a session that stops at once; the speaker's app is closed.
    #[tokio::test]
    async fn a_speaker_that_answers_after_the_sound_stopped_is_no_start() {
        let _seen = crate::p2p::sightings::TEST_LOCK.lock().await;
        let cast = FakeCast::start(600.0).await;
        cast.tv.lock().unwrap().load_takes = Duration::from_millis(500);
        // Not Ok, and in the person's words: the sound stopped first, whatever the speaker said of the stream that
        // ended under it.
        let Some(e) =
            mirror_stopped_when(&cast, "g13", "Porch", |t| logged(t, "media LOAD"), 60).await
        else {
            return;
        };
        assert!(e.contains("stopped before it played"), "{e}");
        assert!(
            closed_within(&cast, 30).await,
            "the receiver app was closed"
        );
    }

    /// A speaker whose player fails while it plays the live stream (MEDIA_STATUS IDLE, ERROR) ends the session as
    /// an error the person is told (MirrorFailed, in the speaker's words) and has its receiver app closed, as
    /// luch-win does; one stopped on the speaker itself is a stop, with nothing to tell.
    #[tokio::test]
    async fn a_speaker_that_fails_while_it_plays_is_closed_and_the_person_told() {
        use futures_util::StreamExt;
        let _seen = crate::p2p::sightings::isolated().await;
        let cast = FakeCast::start(600.0).await;
        let tvs = Tvs::new();
        tvs.saw(cast_speaker(
            cast.port,
            "g8",
            "Garden",
            live::CAST_GROUP_MODEL,
        ));
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .member("MirrorFailed")
            .unwrap()
            .build();
        let mut failed = zbus::MessageStream::for_match_rule(rule, &client, Some(8))
            .await
            .unwrap();
        call(&client, &dest, "Mirror", &("cast:g8", "audio"))
            .await
            .unwrap();
        cast.fail("ERROR");
        let msg = timeout(Duration::from_secs(10), async {
            loop {
                let m = failed.next().await.unwrap().unwrap();
                let (id, _): (String, String) = m.body().deserialize().unwrap();
                if id == "cast:g8" {
                    return m;
                }
            }
        })
        .await
        .expect("MirrorFailed for the speaker");
        let (_, reason): (String, String) = msg.body().deserialize().unwrap();
        assert!(reason.contains("Garden"), "{reason}");
        assert!(reason.contains("could not play"), "{reason}");
        assert!(closed_within(&cast, 5).await, "the receiver app was closed");

        // Stopped on the speaker (CANCELLED): the session ends, no failure is told, the app is the speaker's.
        call(&client, &dest, "Mirror", &("cast:g8", "audio"))
            .await
            .unwrap();
        cast.fail("CANCELLED");
        timeout(Duration::from_secs(10), async {
            loop {
                let r: String = call(&client, &dest, "Devices", &())
                    .await
                    .unwrap()
                    .body()
                    .deserialize()
                    .unwrap();
                let v: Value = serde_json::from_str(&r).unwrap();
                let row = v
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| r["id"] == "cast:g8")
                    .cloned();
                if row.is_some_and(|r| r["mirroring"] != true) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the session ended");
        assert!(
            timeout(Duration::from_millis(500), failed.next())
                .await
                .is_err(),
            "a stop on the speaker is no failure"
        );
        assert!(
            cast.tv.lock().unwrap().app.is_some(),
            "the receiver app stopped on the speaker is the speaker's to keep"
        );
    }

    /// A DLNA speaker whose renderer fails while it plays the live stream (its transport in ERROR) ends the session as
    /// an error the person is told, as a Cast speaker's does.
    #[tokio::test]
    async fn a_dlna_speaker_that_fails_while_it_plays_is_told() {
        use futures_util::StreamExt;
        let _seen = crate::p2p::sightings::isolated().await;
        let dlna = FakeRenderer::start(600.0).await;
        dlna.av.lock().unwrap().sink = "http-get:*:audio/x-wav:*".into();
        let http = reqwest::Client::new();
        let d = ssdp::describe(&http, &dlna.location)
            .await
            .unwrap()
            .unwrap();
        let id = d.id.clone();
        let name = d.name.clone();
        let tvs = Tvs::new();
        tvs.saw(d);
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .member("MirrorFailed")
            .unwrap()
            .build();
        let mut failed = zbus::MessageStream::for_match_rule(rule, &client, Some(8))
            .await
            .unwrap();
        call(&client, &dest, "Mirror", &(id.as_str(), "audio"))
            .await
            .unwrap();
        dlna.av.lock().unwrap().state = "ERROR";
        let reason = timeout(Duration::from_secs(10), async {
            loop {
                let m = failed.next().await.unwrap().unwrap();
                let (from, reason): (String, String) = m.body().deserialize().unwrap();
                if from == id {
                    return reason;
                }
            }
        })
        .await
        .expect("MirrorFailed for the DLNA speaker");
        assert!(reason.contains(&name), "{reason}");
        assert!(reason.contains("could not play"), "{reason}");
    }
}

// ---------- moving the show to another TV (PROTOCOL.md 4p, MoveShow) ----------

/// A Chromecast named `name` on `at`, with an id of its own.
fn cast_named(at: &str, port: u16, id: &str, name: &str) -> Device {
    let txt = crate::txt_map(&[
        format!("id={id}").into_bytes(),
        b"md=Chromecast".to_vec(),
        format!("fn={name}").into_bytes(),
        b"ca=4101".to_vec(),
    ]);
    mdns::device(at, port, &txt).unwrap()
}

/// Two TVs over D-Bus: what plays on the first moves to the second, which starts where the first was and plays
/// before the first one is stopped; then a move the TV refuses leaves the show where it was, and the person reads why.
#[tokio::test]
async fn the_show_moves_to_another_tv_through_the_dbus_api() {
    use futures_util::StreamExt;
    use zbus::Connection;
    let _seen = crate::p2p::sightings::isolated().await;
    let Ok(client) = Connection::session().await else {
        eprintln!("no session bus: skipped");
        return;
    };
    let living = FakeCast::start(600.0).await;
    let bedroom = FakeCast::start_on(std::net::Ipv4Addr::new(127, 0, 0, 2).into(), 600.0).await;
    let tvs = Tvs::new();
    let a = cast_named("127.0.0.1", living.port, "aa01", "Living room TV");
    let b = cast_named("127.0.0.2", bedroom.port, "bb02", "Bedroom TV");
    let (a_id, b_id) = (a.id.clone(), b.id.clone());
    tvs.saw(a);
    tvs.saw(b);
    let (discovery, _worker) = crate::discovery::Discovery::new();
    let st = crate::Shared::default();
    let finder = crate::find::Finder::new(crate::find::Ctx {
        st: st.clone(),
        sender_id: "test".into(),
        host: "Linux Laptop".into(),
        discovery: discovery.clone(),
    });
    let luch = crate::Luch {
        st,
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
        .serve_at(luch_proto::DBUS_PATH, luch)
        .unwrap()
        .build()
        .await
        .unwrap();
    let dest = server.unique_name().unwrap().to_owned();
    let signals = |member: &'static str| {
        let client = client.clone();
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
    let mut states = signals("MediaStateChanged").await;
    let mut moved = signals("ShowMoved").await;
    macro_rules! call {
        ($m:expr, $args:expr) => {
            client
                .call_method(
                    Some(dest.as_str()),
                    luch_proto::DBUS_PATH,
                    Some(luch_proto::DBUS_NAME),
                    $m,
                    $args,
                )
                .await
        };
    }
    let devices = || async {
        let d: String = call!("Devices", &()).unwrap().body().deserialize().unwrap();
        serde_json::from_str::<Value>(&d).unwrap()
    };
    let row = |d: &Value, id: &str| {
        d.as_array()
            .unwrap()
            .iter()
            .find(|r| r["id"] == id)
            .cloned()
            .unwrap_or_else(|| panic!("no {id} in {d}"))
    };
    macro_rules! next_move {
        () => {{
            let m = timeout(Duration::from_secs(40), moved.next())
                .await
                .expect("no ShowMoved")
                .unwrap()
                .unwrap();
            m.body()
                .deserialize::<(String, String, bool, String)>()
                .unwrap()
        }};
    }

    // Nothing of ours plays: nothing to move, no entries.
    assert!(row(&devices().await, &a_id).get("move").is_none());
    let e = call!("MoveShow", &(a_id.as_str(), b_id.as_str()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("nothing of this computer's plays"), "{e}");

    let items = video_and_subs();
    let kind: String = call!(
        "Cast",
        &(
            a_id.as_str(),
            &items[..1],
            r#"{"title":"Holiday","start":100}"#
        )
    )
    .unwrap()
    .body()
    .deserialize()
    .unwrap();
    assert_eq!(kind, "media");
    next_signal(&mut states, "playing").await;
    let d = devices().await;
    // The two fakes' entries alone: rows other tests on the same daemon state left (a Wi-Fi Direct TV) are theirs.
    let ours = |m: &Value| -> Vec<Value> {
        m.as_array()
            .unwrap()
            .iter()
            .filter(|e| e["id"] == a_id || e["id"] == b_id)
            .cloned()
            .collect()
    };
    assert_eq!(
        ours(&row(&d, &a_id)["move"]),
        [json!({"id": b_id, "label": "Bedroom TV", "enabled": true})]
    );
    assert!(row(&d, &b_id).get("move").is_none(), "nothing plays there");
    let e = call!("MoveShow", &(a_id.as_str(), a_id.as_str()))
        .unwrap_err()
        .to_string();
    assert!(e.contains("is where it plays"), "{e}");

    call!("MoveShow", &(a_id.as_str(), b_id.as_str())).unwrap();
    let (from, to, ok, words) = next_move!();
    assert_eq!((from.as_str(), to.as_str()), (a_id.as_str(), b_id.as_str()));
    assert!(ok, "{words}");
    assert_eq!(words, "Moved to Bedroom TV");
    {
        let b = bedroom.tv.lock().unwrap();
        assert!(b.log.iter().any(|l| l == "media LOAD"), "{:?}", b.log);
        assert_eq!(b.state, "PLAYING");
        assert!(b.pos >= 100.0, "started where the first TV was: {}", b.pos);
    }
    {
        let a = living.tv.lock().unwrap();
        assert!(a.log.iter().any(|l| l == "receiver STOP"), "{:?}", a.log);
        assert_eq!(a.app, None, "the old TV's player is closed");
    }
    // The show is on the second TV now: its row offers the first.
    let d = devices().await;
    assert!(row(&d, &a_id).get("move").is_none(), "{d}");
    assert_eq!(ours(&row(&d, &b_id)["move"])[0]["id"], a_id.as_str());
    let notes = crate::tests::NOTES.lock().unwrap().clone();
    assert!(
        notes.iter().any(|n| n.2 == "Moved to Bedroom TV"),
        "{notes:?}"
    );

    // The first TV now cannot play it: the second one plays on and is not stopped.
    living.tv.lock().unwrap().load_ends = Some("ERROR");
    let stops = |t: &FakeCast| {
        t.tv.lock()
            .unwrap()
            .log
            .iter()
            .filter(|l| *l == "receiver STOP")
            .count()
    };
    let before = stops(&bedroom);
    call!("MoveShow", &(b_id.as_str(), a_id.as_str())).unwrap();
    let (_, _, ok, words) = next_move!();
    assert!(!ok);
    assert!(
        words.starts_with("Could not move to Living room TV: ")
            && words.ends_with(". Still on Bedroom TV."),
        "{words}"
    );
    assert_eq!(stops(&bedroom), before, "the old TV got nothing");
    assert_eq!(bedroom.tv.lock().unwrap().state, "PLAYING");
    call!("StopCast", &(b_id.as_str())).unwrap();
}

// ---------- this computer's screen to a TV with DLNA alone (tv/live_ts.rs) ----------

mod dlna_screen {
    use super::speakers::{call, luchd_with};
    use super::*;
    use crate::tv::live_ts::{
        self,
        tests::{nal_types, packets, pes},
    };
    use crate::tv::wfd::ts::{PAT_PID, PMT_PID, TS, VIDEO_PID};

    /// DLNA mirrors last: any other way that mirrors goes first, DLNA only when there is none or when picked by hand,
    /// and the row says its screen is seconds late only when DLNA is the way its screen takes.
    #[test]
    fn dlna_mirrors_only_when_nothing_else_does_or_when_picked() {
        let tv = group([
            entry(Kind::Dlna, "dlna:a", "192.168.1.60"),
            entry(Kind::AirPlay, "airplay:a", "192.168.1.60"),
        ]);
        let tv = &tv[0];
        assert_eq!(
            mirror_way(tv, &tv.ways[0].id, "mirror").unwrap().kind,
            Kind::AirPlay
        );
        assert_eq!(mirror_way(tv, "dlna:a", "mirror").unwrap().id, "dlna:a");
        let row = describe(tv);
        assert_eq!(row["mirror"], "airplay");
        assert!(row.get("screen_ms").is_none(), "{row}");
        let dlna = row["transports"]
            .as_array()
            .unwrap()
            .iter()
            .find(|w| w["kind"] == "dlna")
            .unwrap();
        assert_eq!(dlna["screen_ms"], live_ts::SCREEN_MS);
        // Every other kind that mirrors is ranked above it.
        let mirror = RANKING.iter().find(|(n, _)| *n == "mirror").unwrap().1;
        assert_eq!(mirror.last(), Some(&Kind::Dlna));
        // A renderer of sound alone shows no screen: no mirroring over it, and nothing said of a screen.
        let speaker = Entry {
            can: vec!["media", "volume", "audio"],
            screen: false,
            ..entry(Kind::Dlna, "dlna:s", "192.168.1.61")
        };
        let g = group([speaker]);
        assert!(mirror_way(&g[0], "dlna:s", "mirror").is_none());
        assert!(describe(&g[0]).get("screen_ms").is_none());
    }

    /// The DIDL-Lite of the screen: a video item whose protocolInfo is DLNA's live one, the link escaped.
    #[test]
    fn the_screen_is_offered_as_a_live_video_item() {
        let d = dlna::didl_screen(
            "http://192.168.1.5:4000/t0k/screen.ts?a=1&b=2",
            "Luch: Laptop",
        );
        assert!(
            d.contains("<upnp:class>object.item.videoItem</upnp:class>"),
            "{d}"
        );
        assert!(
            d.contains(&format!(
                "protocolInfo=\"http-get:*:video/mp2t:{}\"",
                live_ts::DLNA_LIVE
            )),
            "{d}"
        );
        assert!(d.contains("screen.ts?a=1&amp;b=2</res>"), "{d}");
        assert!(
            !d.contains("DLNA.ORG_PN"),
            "no profile a strict TV would check: {d}"
        );
    }

    async fn dlna_tv(tvs: &Tvs) -> FakeRenderer {
        // A long "video": the fake plays it until it is stopped.
        let fake = FakeRenderer::start(36_000.0).await;
        tvs.saw(
            ssdp::describe(&reqwest::Client::new(), &fake.location)
                .await
                .unwrap()
                .unwrap(),
        );
        fake
    }

    /// The id of the first row of Devices.
    async fn first_row(client: &zbus::Connection, dest: &str) -> String {
        let devices: String = call(client, dest, "Devices", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        let devices: Value = serde_json::from_str(&devices).unwrap();
        devices[0]["id"].as_str().unwrap().to_string()
    }

    async fn row_mirroring(client: &zbus::Connection, dest: &str, id: &str) -> bool {
        let rows: Vec<luch_proto::ReceiverRow> = call(client, dest, "Receivers", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        rows.iter().any(|r| r.0 == id && r.7)
    }

    /// The whole chain over D-Bus for a TV with DLNA alone: Devices says it mirrors, seconds late; Mirror has it play
    /// a live MPEG-TS of the screen (SetAVTransportURI with DLNA's live protocolInfo, then Play), whose first bytes
    /// are PAT, PMT and a keyframe with its SPS and PPS, served as an endless video/mp2t; StopMirror stops the TV.
    /// The parity scenario `mirror-dlna/screen-as-live-ts` (luch-parity).
    #[tokio::test]
    async fn a_dlna_tv_plays_the_screen_as_a_live_stream() {
        let _seen = crate::p2p::sightings::isolated().await;
        let tvs = Tvs::new();
        let fake = dlna_tv(&tvs).await;
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let devices: String = call(&client, &dest, "Devices", &())
            .await
            .unwrap()
            .body()
            .deserialize()
            .unwrap();
        let devices: Value = serde_json::from_str(&devices).unwrap();
        let row = &devices[0];
        assert_eq!(row["kind"], "dlna", "{devices}");
        assert_eq!(row["mirror"], "dlna");
        assert_eq!(row["screen_ms"], live_ts::SCREEN_MS);
        assert!(row["can"].as_array().unwrap().contains(&json!("mirror")));
        let id = row["id"].as_str().unwrap().to_string();

        call(&client, &dest, "Mirror", &(id.as_str(), "monitor"))
            .await
            .unwrap();
        {
            let a = fake.av.lock().unwrap();
            let set = a.actions.iter().position(|x| x == "SetAVTransportURI");
            let play = a.actions.iter().rposition(|x| x == "Play");
            assert!(
                set.is_some() && play.is_some_and(|p| Some(p) > set),
                "{:?}",
                a.actions
            );
            assert!(a.uri.ends_with("/screen.ts"), "{}", a.uri);
            assert!(
                a.meta.contains("object.item.videoItem")
                    && a.meta
                        .contains(&format!("http-get:*:video/mp2t:{}", live_ts::DLNA_LIVE)),
                "{}",
                a.meta
            );
            let f = a.fetches.last().unwrap();
            assert_eq!(f.status, 200);
            assert_eq!(f.headers["content-type"], "video/mp2t");
            assert!(!f.headers.contains_key("content-length"), "{:?}", f.headers);
            assert_eq!(f.headers["transfermode.dlna.org"], "Streaming");
            assert!(f.headers["contentfeatures.dlna.org"].starts_with("DLNA.ORG_OP=00;"));
            // Its first bytes: PAT (47 40 00), PMT, then a keyframe with its parameter sets.
            assert_eq!(
                f.start.get(..3),
                Some(&[0x47, 0x40, 0x00][..]),
                "{} bytes",
                f.start.len()
            );
            let whole = &f.start[..f.start.len() / TS * TS];
            let p = packets(whole);
            assert_eq!((p[0].pid, p[1].pid), (PAT_PID, PMT_PID));
            let first = nal_types(&pes(whole, VIDEO_PID)[0]);
            assert!(
                first.contains(&7) && first.contains(&8) && first.contains(&5),
                "{first:?}"
            );
        }
        assert!(
            row_mirroring(&client, &dest, &id).await,
            "the row shows as mirroring"
        );
        // A second Mirror while it shows is refused.
        let again = call(&client, &dest, "Mirror", &(id.as_str(), "monitor"))
            .await
            .unwrap_err()
            .to_string();
        assert!(again.contains("already"), "{again}");
        call(&client, &dest, "StopMirror", &(id.as_str()))
            .await
            .unwrap();
        timeout(Duration::from_secs(5), async {
            while fake.av.lock().unwrap().actions.last().map(String::as_str) != Some("Stop") {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the TV was stopped");
        timeout(Duration::from_secs(5), async {
            while row_mirroring(&client, &dest, &id).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the row no longer mirrors");
    }

    /// Stopped with the TV's remote: the show ends here too.
    #[tokio::test]
    async fn a_dlna_screen_stopped_on_the_tv_ends() {
        let _seen = crate::p2p::sightings::isolated().await;
        let tvs = Tvs::new();
        let fake = dlna_tv(&tvs).await;
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let id = first_row(&client, &dest).await;
        call(&client, &dest, "Mirror", &(id.as_str(), "monitor"))
            .await
            .unwrap();
        timeout(Duration::from_secs(10), async {
            while fake.av.lock().unwrap().state != "PLAYING" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the TV plays");
        fake.press_stop();
        timeout(Duration::from_secs(10), async {
            while row_mirroring(&client, &dest, &id).await {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .expect("the show ended with the TV's stop");
    }

    /// A TV whose player takes no endless MPEG-TS refuses the link: Mirror says so in words, with what the TV
    /// answered, and nothing is left running.
    #[tokio::test]
    async fn a_dlna_tv_that_will_not_play_the_stream_says_so_in_words() {
        let _seen = crate::p2p::sightings::isolated().await;
        let tvs = Tvs::new();
        let fake = dlna_tv(&tvs).await;
        fake.av.lock().unwrap().refuse.push(live_ts::MIME.into());
        let Some((client, _server, dest)) = luchd_with(tvs).await else {
            eprintln!("no session bus: skipped");
            return;
        };
        let id = first_row(&client, &dest).await;
        let e = call(&client, &dest, "Mirror", &(id.as_str(), "monitor"))
            .await
            .unwrap_err()
            .to_string();
        assert!(
            e.contains(&format!("Living room TV {}", live_ts::LIVE_REFUSED)),
            "{e}"
        );
        assert!(e.contains("714"), "{e}");
        timeout(Duration::from_secs(5), async {
            while row_mirroring(&client, &dest, &id).await {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("nothing left running");
    }

    /// A TV that takes the link and never fetches it: after `fetch_within` the session ends with words that say
    /// so, and the TV is stopped; one that fetched and then failed is told as having given up.
    #[tokio::test]
    async fn a_tv_that_never_fetches_the_screen_is_told_so() {
        let fake = FakeRenderer::start(36_000.0).await;
        let d = ssdp::describe(&reqwest::Client::new(), &fake.location)
            .await
            .unwrap()
            .unwrap();
        let live = Arc::new(live_ts::Live::new(false, Box::new(|| {})).unwrap());
        // The TV is given another link than the stream's (its own description): the stream is never fetched.
        let (session, _states) = dlna::play(
            &d,
            Media {
                url: fake.location.clone(),
                mime: "text/xml".into(),
                ..Default::default()
            },
            &reqwest::Client::new(),
        )
        .await
        .unwrap();
        let (tv_tx, tv_rx) = tokio::sync::oneshot::channel();
        let (_cmd_tx, cmd_rx) = mpsc::channel(4);
        let (ev_tx, mut events) = tokio::sync::broadcast::channel(64);
        let failed: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
        tv_tx.send(session).ok().unwrap();
        let served = tokio::spawn(live_ts::serve(
            live,
            tv_rx,
            cmd_rx,
            ev_tx,
            Arc::new(tokio::sync::Notify::new()),
            failed.clone(),
            Duration::from_millis(300),
        ));
        let stop = timeout(Duration::from_secs(5), async {
            loop {
                let v = events.recv().await.unwrap();
                if v["t"] == "stop" {
                    return v;
                }
            }
        })
        .await
        .expect("the session ended");
        assert_eq!(stop["reason"], "screen_closed");
        served.await.unwrap();
        assert_eq!(
            failed.lock().unwrap().as_deref(),
            Some(live_ts::LIVE_UNFETCHED)
        );
        assert_eq!(fake.actions().last().map(String::as_str), Some("Stop"));
    }
}
