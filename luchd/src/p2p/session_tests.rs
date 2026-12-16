//! Miracast over Wi-Fi Direct end to end, without a radio: the fake wpa_supplicant and NetworkManager (fake.rs) make
//! the group, and the moment it is up the fake TV (tv/wfd/fake_sink.rs) does what a TV does: takes its address, reads
//! the port from our WFD IE and connects to it. The group's subnet is a loopback one of each test's own, so both ends
//! are really bound where the group would put them, and the whole session runs: RTSP M1-M7, the stream taken apart,
//! TEARDOWN, the group removed.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde_json::json;
use tokio::sync::{broadcast, mpsc, oneshot};

use super::{
    fake::World,
    session::{self, held, Claim, Say},
    tests::{radio, rig, sink, want, Rig, ASKS, NO, ROKU, SAMSUNG},
    wfd::{self as ie, Role as IeRole},
    *,
};
use crate::mirror::Cmd;
use crate::tv::wfd::{
    fake_sink::{self, Do, FakeSink, Seen},
    ordinary_end, serve,
    tests::{
        event, h264_only, play_live, profile, ROKU as ROKU_M3, SAMSUNG as SAMSUNG_M3, SAMSUNG_AGENT,
    },
    Opened, SINK_ENDED, STOPPED,
};
use crate::tv::wfd::{
    mice::{self, Mice},
    open as open_mice,
    tests::with_pin,
};

/// A rig whose group lives on 127.0.`n`.0/24: our address there when we own it is .1.
pub(crate) async fn rig_on(n: u8) -> Option<(Rig, Arc<P2p>)> {
    let mut r = rig(true, |s| s.subnet = [127, 0, n]).await?;
    r.names.owner = Ipv4Addr::new(127, 0, n, 1);
    let p = Arc::new(P2p::open(&r.client, &r.names).await.unwrap());
    Some((r, p))
}

/// The TV's side, once the group is up: its address (as our client, the lease it took from us, which the neighbour
/// table then shows; as the owner, its own), the port from our WFD IE, and its connection there.
async fn tv_joins(world: Arc<World>, arp: PathBuf, at: Ipv4Addr, to: oneshot::Sender<SocketAddr>) {
    let (ours, owner, ies) = loop {
        let up = world.with(|s| {
            let ies = if s.wfd_ies.is_empty() {
                s.nm_wfd_ies.clone()
            } else {
                s.wfd_ies.clone()
            };
            match (s.active, s.ip4, s.owner) {
                (Some(2), Some((ip, _)), Some(owner)) if ip.octets()[..3] == at.octets()[..3] => {
                    Some((ip, owner, ies))
                }
                _ => None,
            }
        });
        if let Some(u) = up {
            break u;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    if owner {
        std::fs::write(
            &arp,
            format!(
                "IP address       HW type     Flags       HW address            Mask     Device\n\
                 {at}       0x1         0x2         02:00:00:00:00:12     *        p2p-wlan0-0\n"
            ),
        )
        .unwrap();
    }
    // What a TV reads from us before it connects: a source, available, and its RTSP port.
    let us = ie::parse(&ies).expect("our WFD IE");
    assert_eq!((us.role, us.available), (IeRole::Source, true));
    let _ = to.send(SocketAddr::new(ours.into(), us.rtsp_port));
}

/// The fake TV at `at`, joining once the group is up.
pub(crate) async fn tv(r: &Rig, at: Ipv4Addr, p: fake_sink::Profile) -> FakeSink {
    let (tx, rx) = oneshot::channel();
    tokio::spawn(tv_joins(r.world.clone(), r.names.arp.clone(), at, tx));
    FakeSink::direct(p, at.into(), rx).await
}

/// What was said to the person, in order.
fn said() -> (Arc<Mutex<Vec<Say>>>, impl Fn(Say) + Send + Sync) {
    let v = Arc::new(Mutex::new(Vec::new()));
    let w = v.clone();
    (v, move |s| w.lock().unwrap().push(s))
}

async fn open(
    p: &Arc<P2p>,
    tv: &Sink,
    say: &(dyn Fn(Say) + Send + Sync),
) -> Result<Opened, String> {
    tokio::time::timeout(
        Duration::from_secs(20),
        session::open(
            p.clone(),
            tv,
            &want(Duration::from_secs(10)),
            &h264_only(),
            say,
        ),
    )
    .await
    .expect("the session neither opened nor failed")
}

/// Plays a moment of picture and sound into the session and checks the stream the TV got.
async fn stream_is_good(o_sender: Arc<crate::tv::wfd::send::Sender>, rtp: std::net::UdpSocket) {
    let ts = fake_sink::capture_in_background(rtp);
    let taken = ts.clone();
    tokio::task::spawn_blocking(move || play_live(&o_sender, 0.3, 1_000_000, &taken))
        .await
        .unwrap();
    // The pictures sent reach the TV (a minute at most: a busy machine is slow, not wrong).
    for _ in 0..3000 {
        if ts.lock().unwrap().video.len() >= 10 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let t = ts.lock().unwrap();
    assert!(t.errors.is_empty(), "{:?}", t.errors);
    assert!(t.video.len() >= 10, "{} pictures", t.video.len());
    assert_eq!(
        t.video[0].nals(),
        [9, 7, 8, 5],
        "an IDR with its SPS and PPS first"
    );
    assert!(!t.audio.is_empty());
}

#[tokio::test]
async fn a_samsung_like_tv_negotiates_then_plays_and_stop_ends_the_session_then_the_group() {
    let _radio = radio().await;
    let Some((r, p)) = rig_on(71).await else {
        return;
    };
    let samsung = sink(&p, SAMSUNG).await;
    let at = Ipv4Addr::new(127, 0, 71, 23);
    let mut fake = tv(&r, at, profile(SAMSUNG_AGENT, SAMSUNG_M3)).await;
    let (says, say) = said();
    let o = open(&p, &samsung, &say).await.unwrap();
    assert_eq!(*says.lock().unwrap(), vec![Say::Asking, Say::Connecting]);
    // We own the group on our network's channel, on the subnet TVs expect; RTSP on it, from the TV only.
    assert_eq!(busy().as_deref(), Some("p2p-wlan0-0"));
    assert_eq!(held().as_deref(), Some("[TV] Samsung 7 Series"));
    assert_eq!(o.conn.local_port(), 7236);
    fake.until(|s| *s == Seen::Playing).await;

    let media = o.sender.clone();
    let rtp = fake.rtp.try_clone().unwrap();
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    cmd_tx.send(Cmd::Send(json!({"t": "start"}))).await.unwrap();
    event(&mut ev, |v| v["t"] == "ready").await;
    stream_is_good(media, rtp).await;
    let stats = event(&mut ev, |v| v["t"] == "stats").await;
    assert_eq!(stats["mode"], "1920x1080p60");

    // StopMirror: the TEARDOWN trigger and the TV's TEARDOWN, and only then the group.
    cmd_tx.send(Cmd::Send(json!({"t": "stop"}))).await.unwrap();
    fake.until(|s| *s == Seen::TeardownTrigger).await;
    assert_eq!(session.await.unwrap(), STOPPED);
    let calls = r.world.calls();
    assert_eq!(
        calls.last().unwrap(),
        &format!("nm deactivate {}", super::fake::NM_ACTIVE)
    );
    assert!(calls.contains(&"connect by us to [TV] Samsung 7 Series join=false intent=14".into()));
    assert_eq!((busy(), held()), (None, None));
}

#[tokio::test]
async fn a_tv_that_keeps_its_own_group_is_joined_and_its_teardown_ends_the_show() {
    let _radio = radio().await;
    let Some((r, p)) = rig_on(72).await else {
        return;
    };
    let roku = sink(&p, ROKU).await;
    // The TV owns the group: it is .1, and gave us .10 in the handshake.
    let mut fake = tv(&r, Ipv4Addr::new(127, 0, 72, 1), profile("", ROKU_M3)).await;
    let (says, say) = said();
    let o = open(&p, &roku, &say).await.unwrap();
    assert_eq!(*says.lock().unwrap(), vec![Say::Asking, Say::Connecting]);
    assert!(r
        .world
        .calls()
        .contains(&"connect by us to Roku Living join=true intent=14".into()));
    fake.until(|s| *s == Seen::Playing).await;
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    fake.todo.send(Do::Teardown).unwrap();
    assert_eq!(event(&mut ev, |v| v["t"] == "stop").await["by"], "receiver");
    let why = session.await.unwrap();
    assert_eq!(why, SINK_ENDED);
    assert!(ordinary_end(&why));
    assert!(r
        .world
        .calls()
        .contains(&format!("nm deactivate {}", super::fake::NM_ACTIVE)));
    assert_eq!((busy(), held()), (None, None));
}

#[tokio::test]
async fn a_tv_that_asks_then_loses_the_group_mid_stream_ends_the_session_with_why() {
    let _radio = radio().await;
    let Some((r, p)) = rig_on(73).await else {
        return;
    };
    let bedroom = sink(&p, ASKS).await;
    let mut fake = tv(
        &r,
        Ipv4Addr::new(127, 0, 73, 23),
        profile(SAMSUNG_AGENT, SAMSUNG_M3),
    )
    .await;
    let (says, say) = said();
    let o = open(&p, &bedroom, &say).await.unwrap();
    // "Waiting" and "not now" are one step for the person.
    assert_eq!(
        *says.lock().unwrap(),
        vec![Say::Asking, Say::Allow, Say::Connecting]
    );
    fake.until(|s| *s == Seen::Playing).await;
    let (_cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    event(&mut ev, |v| v["t"] == "stats").await;

    r.world.lose_group();
    assert_eq!(event(&mut ev, |v| v["t"] == "stop").await["by"], "receiver");
    let why = tokio::time::timeout(Duration::from_secs(5), session)
        .await
        .expect("the session outlived its group")
        .unwrap();
    assert_eq!(
        why,
        "the Wi-Fi Direct group with Bedroom TV ended (the TV was switched off, left it, or is out of reach)"
    );
    assert!(!ordinary_end(&why), "the person is told");
    // The TV's RTSP connection is closed, nothing of ours is left.
    fake.until(|s| *s == Seen::Closed).await;
    assert_eq!((busy(), held()), (None, None));
}

#[tokio::test]
async fn a_tv_that_refuses_on_its_screen_leaves_nothing_behind() {
    let _radio = radio().await;
    let Some((r, p)) = rig_on(74).await else {
        return;
    };
    let neighbour = sink(&p, NO).await;
    let (says, say) = said();
    let e = open(&p, &neighbour, &say).await.err().unwrap();
    assert_eq!(e, "Neighbour TV refused this computer (Deny on the TV)");
    assert_eq!(*says.lock().unwrap(), vec![Say::Asking]);
    assert_eq!(
        r.world.calls().last().unwrap(),
        &format!("nm deactivate {}", super::fake::NM_ACTIVE)
    );
    assert_eq!((busy(), held()), (None, None));
}

#[tokio::test]
async fn one_tv_at_a_time_and_no_direct_connection_meanwhile() {
    let _radio = radio().await;
    let claim = Claim::take("Living room TV").unwrap();
    assert_eq!(
        Claim::take("Bedroom TV").err().unwrap(),
        "this computer is showing over Wi-Fi Direct to Living room TV already: its Wi-Fi has room for one TV that way"
    );
    // A Luch direct connection is refused while the session is still connecting, before any group is up.
    let e = check_direct(0).await.unwrap_err();
    assert!(
        e.contains("in a Miracast group now (Living room TV)"),
        "{e}"
    );
    drop(claim);
    assert_eq!(held(), None);
    assert_eq!(check_direct(0).await, Ok(()));
}

#[test]
fn each_step_has_words_for_the_person() {
    let words: Vec<(&str, &str)> = [
        Say::Switching,
        Say::Looking,
        Say::Asking,
        Say::Allow,
        Say::Connecting,
        Say::Preparing,
        Say::Retrying,
        Say::Restoring,
    ]
    .iter()
    .map(|s| (s.step(), s.words()))
    .collect();
    assert_eq!(
        words,
        [
            ("switching", "MICE didn't answer, trying Wi-Fi Direct…"),
            ("looking", "Looking for the TV…"),
            ("asking", "Asking the TV…"),
            ("allow", "Waiting for Allow on the TV"),
            ("connecting", "Connecting…"),
            (
                "preparing",
                "Wi-Fi Direct on this computer is getting ready…"
            ),
            ("retrying", "Trying again…"),
            ("restoring", "The connection was lost: restoring…"),
        ]
    );
    assert_eq!(Say::of(Step::Preparing), Say::Preparing);
    assert_eq!(Say::of(Step::Joining), Say::Asking);
    assert_eq!(Say::of(Step::Waiting), Say::of(Step::Asking));
}

// ---------- a TV both ways: MS-MICE first, Wi-Fi Direct when MICE cannot reach it ----------

/// MICE to `sink` (its 7250 port) up to PLAY, or why not.
async fn over_mice(sink: SocketAddr) -> Result<Opened, String> {
    let reach = Mice::new(sink, "Linux Laptop")?;
    tokio::time::timeout(
        Duration::from_secs(15),
        open_mice(Box::new(reach), &h264_only(), "Living room TV"),
    )
    .await
    .expect("MICE neither opened nor failed")
}

/// A 7250 port nobody listens on any more: the connection is refused.
fn closed_port() -> SocketAddr {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap()
}

#[tokio::test]
async fn mice_that_cannot_reach_the_tv_gives_way_to_wifi_direct_which_plays() {
    let _radio = radio().await;
    let Some((r, p)) = rig_on(75).await else {
        return;
    };
    let why = over_mice(closed_port()).await.err().unwrap();
    assert!(mice::worth_another_way(&why), "{why}");
    // As Mirror does then: the switch said first, then the Wi-Fi Direct way to the same TV.
    let samsung = sink(&p, SAMSUNG).await;
    let mut fake = tv(
        &r,
        Ipv4Addr::new(127, 0, 75, 23),
        profile(SAMSUNG_AGENT, SAMSUNG_M3),
    )
    .await;
    let (says, say) = said();
    say(Say::Switching);
    let o = open(&p, &samsung, &say).await.unwrap();
    assert_eq!(
        *says.lock().unwrap(),
        vec![Say::Switching, Say::Asking, Say::Connecting]
    );
    fake.until(|s| *s == Seen::Playing).await;
    let (cmd_tx, cmd_rx) = mpsc::channel(8);
    let (ev_tx, mut ev) = broadcast::channel(64);
    let rtp = fake.rtp.try_clone().unwrap();
    let media = o.sender.clone();
    let session = tokio::spawn(serve(o, cmd_rx, ev_tx));
    cmd_tx.send(Cmd::Send(json!({"t": "start"}))).await.unwrap();
    event(&mut ev, |v| v["t"] == "ready").await;
    stream_is_good(media, rtp).await;
    cmd_tx.send(Cmd::Send(json!({"t": "stop"}))).await.unwrap();
    assert_eq!(session.await.unwrap(), STOPPED);

    // Both ways failing: each one's reason.
    let neighbour = sink(&p, NO).await;
    let e = open(&p, &neighbour, &say).await.err().unwrap();
    let both = session::both_failed(&why, &e);
    assert!(both.starts_with("over MS-MICE: 127.0.0.1:"), "{both}");
    assert!(both.contains("cannot be reached over MS-MICE"), "{both}");
    assert!(
        both.ends_with("; over Wi-Fi Direct: Neighbour TV refused this computer (Deny on the TV)"),
        "{both}"
    );
    assert_eq!((busy(), held()), (None, None));
}

#[tokio::test]
async fn a_pin_asked_for_over_mice_is_no_reason_to_try_wifi_direct() {
    let mut fake = FakeSink::start(with_pin(false)).await;
    let why = over_mice(fake.mice).await.err().unwrap();
    assert!(why.contains(mice::REFUSED), "{why}");
    assert!(
        !mice::worth_another_way(&why),
        "the TV answered: it wants its PIN"
    );
    fake.until(|s| *s == Seen::RefusedPlain).await;
}

#[tokio::test]
async fn a_deny_over_mice_is_no_reason_to_try_wifi_direct() {
    let mut p = profile(SAMSUNG_AGENT, SAMSUNG_M3);
    p.denies = true;
    let mut fake = FakeSink::start(p).await;
    let why = over_mice(fake.mice).await.err().unwrap();
    assert!(why.contains(mice::REFUSED), "{why}");
    assert!(!mice::worth_another_way(&why), "the TV's person said no");
    fake.until(|s| *s == Seen::Closed).await;
}

/// The role asked for on each try: on the network's own channel this computer owns the group but on the last try;
/// off it, the TV is asked to own it first, then NetworkManager's intent, then the TV again. A failure is tried again
/// only when another try may go otherwise.
#[test]
fn each_try_asks_for_a_role_and_only_a_group_that_did_not_come_up_is_tried_again() {
    let tries = |own| (0..3).map(|a| intent_for(own, a)).collect::<Vec<_>>();
    assert_eq!(tries(true), [14, 14, 0]);
    assert_eq!(tries(false), [0, 7, 0]);
    assert!(session::worth_again(
        "the group with [TV] Samsung 7 Series (50) did not form (FORMATION_FAILED): try again"
    ));
    assert!(session::worth_again(
        "[TV] Samsung 7 Series (50) joined the group but took no address from this computer within 20 s: a firewall"
    ));
    assert!(session::worth_again(&nm::failure(0, "TV")));
    assert!(session::channel_refused(
        "wpa_supplicant would not connect to 43\" Crystal UHD: fi.w1.wpa_supplicant1.ConnectChannelUnsupported: connect failed due to unsupported channel."
    ));
    assert!(!session::worth_again(
        "wpa_supplicant would not connect to TV: connect failed due to unsupported channel."
    ));
    assert!(!session::worth_again(
        "Living room TV refused this computer (Deny on the TV)"
    ));
    assert!(!session::worth_again(
        "TV did not let this computer in within 60 s: answer Allow on the TV, then try again"
    ));
    assert_eq!(session::ATTEMPTS, 3);
}

/// LUCH-9M: an Intel radio on a 5 GHz network refuses a group of its own on that channel ("connect failed due to
/// unsupported channel"). The next try asks for no channel and leaves the group to the TV, and the show plays.
#[tokio::test]
async fn a_channel_refused_by_wpa_supplicant_is_left_to_the_tv_on_the_next_try() {
    let _radio = radio().await;
    let Some(r) = rig(true, |s| {
        s.subnet = [127, 0, 76];
        s.unsupported = vec![2462];
    })
    .await
    else {
        return;
    };
    let mut r = r;
    r.names.owner = Ipv4Addr::new(127, 0, 76, 1);
    let p = Arc::new(P2p::open(&r.client, &r.names).await.unwrap());
    let samsung = sink(&p, SAMSUNG).await;
    // The TV owns the group on the second try: it is .1.
    let at = Ipv4Addr::new(127, 0, 76, 1);
    let mut fake = tv(&r, at, profile(SAMSUNG_AGENT, SAMSUNG_M3)).await;
    let (says, say) = said();
    let o = open(&p, &samsung, &say).await.unwrap();
    assert!(
        says.lock().unwrap().contains(&Say::Retrying),
        "{:?}",
        says.lock().unwrap()
    );
    let calls = r.world.calls();
    assert!(
        calls.contains(&"wpas connect freq=2462".into()),
        "{calls:?}"
    );
    assert!(calls.contains(&"wpas connect freq=-".into()), "{calls:?}");
    assert!(
        calls.contains(&"connect by us to [TV] Samsung 7 Series join=false intent=0".into()),
        "{calls:?}"
    );
    fake.until(|s| *s == Seen::Playing).await;
    drop(o);
}
