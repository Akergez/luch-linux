//! Wi-Fi Direct against fake wpa_supplicant and NetworkManager on a private bus (fake.rs), with scripted TVs: what
//! is asked of each service and in which order, the group and its addresses, the waits, the refusals, the cleanup.

use std::{
    sync::{
        atomic::{AtomicU32, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use zbus::Connection;

use super::{
    channel::tests::intel,
    fake::{Peer, Tv, World, NM_ACTIVE},
    *,
};

pub(crate) const SAMSUNG: [u8; 6] = [0x02, 0, 0, 0, 0, 0x11];
pub(crate) const ROKU: [u8; 6] = [0x02, 0, 0, 0, 0, 0x22];
pub(crate) const ASKS: [u8; 6] = [0x02, 0, 0, 0, 0, 0x33];
pub(crate) const NO: [u8; 6] = [0x02, 0, 0, 0, 0, 0x44];
const LG: [u8; 6] = [0x02, 0, 0, 0, 0, 0x55];

/// A Samsung TV's WFD IE (a primary sink, available, HDCP), and the same while it asks or just after a session.
const SINK: [u8; 9] = [0, 0, 6, 0x01, 0x11, 0x1c, 0x44, 0, 0x36];
const SINK_BUSY: [u8; 9] = [0, 0, 6, 0x01, 0x01, 0x1c, 0x44, 0, 0x36];
/// A phone that casts (a source) and a printer (no WFD IE at all).
const PHONE: [u8; 9] = [0, 0, 6, 0x01, 0x10, 0x1c, 0x44, 0, 0x32];

pub(crate) fn mac(a: [u8; 6]) -> String {
    a.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn tvs() -> Vec<Peer> {
    let mut samsung = Peer::new(SAMSUNG, "[TV] Samsung 7 Series", &SINK, Tv::Negotiates(7));
    // NetworkManager kept what it heard during the last session's end.
    samsung.nm_ies = SINK_BUSY.to_vec();
    vec![
        samsung,
        Peer::new(ROKU, "Roku Living", &SINK, Tv::OwnGroup),
        Peer::new(
            ASKS,
            "Bedroom TV",
            &SINK,
            Tv::AsksFirst(Duration::from_millis(1500), 7),
        ),
        Peer::new(NO, "Neighbour TV", &SINK, Tv::Refuses),
        Peer::new(
            LG,
            "LG webOS TV",
            &[0, 0, 6, 0x01, 0x13, 0x1c, 0x44, 0, 0x32],
            Tv::Negotiates(3),
        ),
        Peer::new(
            [0x02, 0, 0, 0, 0, 0x66],
            "Phone",
            &PHONE,
            Tv::Negotiates(15),
        ),
        Peer::new([0x02, 0, 0, 0, 0, 0x77], "Printer", &[], Tv::Negotiates(15)),
    ]
}

static N: AtomicU32 = AtomicU32::new(0);

/// A world, its services on the test bus under names of their own, and how luchd finds them.
pub(crate) struct Rig {
    pub world: Arc<World>,
    pub names: Names,
    pub client: Connection,
    _wpas: Option<Connection>,
    _nm: Connection,
    dir: std::path::PathBuf,
    /// What this rig's searches hear is its own: no other test lists it, none lists another's.
    _seen: super::sightings::Isolated,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `wpas`: whether wpa_supplicant is on the bus; `set` changes the world first.
pub(crate) async fn rig(wpas: bool, set: impl FnOnce(&mut fake::St)) -> Option<Rig> {
    let client = Connection::session().await.ok()?;
    let seen = super::sightings::isolated().await;
    let n = N.fetch_add(1, Ordering::SeqCst);
    let pid = std::process::id();
    let world = World::new(tvs());
    world.with(set);
    let dir = std::env::temp_dir().join(format!("luch-p2p-{pid}-{n}"));
    std::fs::create_dir_all(&dir).unwrap();
    let names = Names {
        nm: format!("org.freedesktop.NetworkManager.t{pid}x{n}"),
        wpas: format!("fi.w1.wpa_supplicant1.t{pid}x{n}"),
        phy: Some(intel()),
        // On 2.4 GHz channel 11.
        sta: Some(2462),
        arp: dir.join("arp"),
        owner: nm::OWNER_ADDRESS,
        ready_within: Duration::from_secs(3),
    };
    let w = if wpas {
        Some(world.serve_wpas(&names.wpas).await)
    } else {
        None
    };
    let nm = world.serve_nm(&names.nm).await;
    Some(Rig {
        world,
        names,
        client,
        _wpas: w,
        _nm: nm,
        dir,
        _seen: seen,
    })
}

pub(crate) fn want(within: Duration) -> Want {
    Want {
        name: "Linux Laptop".into(),
        rtsp_port: 7236,
        within,
        attempt: 0,
        any_channel: false,
    }
}

/// The steps a connection went through.
pub(crate) fn steps() -> (Arc<Mutex<Vec<Step>>>, impl Fn(Step) + Send + Sync) {
    let v = Arc::new(Mutex::new(Vec::new()));
    let w = v.clone();
    (v, move |s| w.lock().unwrap().push(s))
}

pub(crate) async fn sink(p: &P2p, addr: [u8; 6]) -> Sink {
    p.find(Duration::from_millis(300))
        .await
        .unwrap()
        .into_iter()
        .find(|s| s.addr == mac(addr))
        .unwrap()
}

/// A sink as a search hears it, for tests that need one without a search.
pub(crate) fn sample(addr: &str, name: &str) -> Sink {
    Sink {
        addr: addr.into(),
        name: name.into(),
        model: String::new(),
        wfd: wfd::parse(&SINK).unwrap(),
        owner: false,
        signal: None,
        path: String::new(),
        possible: false,
        heard: HEARD_P2P,
        mice: None,
    }
}

/// One test at a time may hold "the radio" (`busy`).
pub(crate) static RADIO: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The radio for a test of its own, without what an earlier one left on it: a test that panics with its group up
/// (a timeout on a loaded machine) must fail alone, not every test after it with "a group is up already".
pub(crate) async fn radio() -> tokio::sync::MutexGuard<'static, ()> {
    let g = RADIO.lock().await;
    super::forget_group();
    g
}

#[tokio::test]
async fn a_search_says_who_we_are_first_and_lists_only_sinks_as_they_are_now() {
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(p.caps.find, Some("wpa_supplicant"));
    let sinks = p.find(Duration::from_millis(300)).await.unwrap();
    let names: Vec<&str> = sinks.iter().map(|s| s.name.as_str()).collect();
    // The phone (a source) and the printer (no WFD) are not TVs.
    assert_eq!(names.len(), 5, "{names:?}");
    assert!(!names.contains(&"Phone") && !names.contains(&"Printer"));
    let samsung = sinks.iter().find(|s| s.addr == mac(SAMSUNG)).unwrap();
    assert!(
        samsung.wfd.available,
        "wpa_supplicant's IE is the one the TV sends now"
    );
    assert_eq!((samsung.wfd.rtsp_port, samsung.signal), (7236, Some(90)));
    assert!(sinks.iter().find(|s| s.addr == mac(ROKU)).unwrap().owner);
    // Our IE (a source, available, RTSP 7236) went to wpa_supplicant before the search.
    let calls = r.world.calls();
    let ie = calls
        .iter()
        .position(|c| c == "wfd-ies 00000600101c4400c8")
        .expect("our WFD IE");
    let find = calls
        .iter()
        .position(|c| c.starts_with("find "))
        .expect("a search");
    assert!(ie < find, "{calls:?}");
}

#[tokio::test]
async fn networkmanager_alone_searches_but_may_show_an_old_availability() {
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(
        (p.caps.find, p.caps.connect),
        (Some("NetworkManager"), Some("NetworkManager"))
    );
    let samsung = sink(&p, SAMSUNG).await;
    assert!(
        !samsung.wfd.available,
        "NetworkManager's copy is from before"
    );
    assert!(!samsung.owner, "NetworkManager cannot tell");
    assert!(r.world.calls().iter().any(|c| c == "nm find 1s"));
}

#[tokio::test]
async fn a_samsung_like_tv_negotiates_and_we_own_the_group_on_our_channel() {
    let _radio = radio().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, SAMSUNG).await;
    // On 2.4 GHz channel 11, where this Intel radio may start a group: own it there.
    let plan = p.plan(&tv, &want(Duration::from_secs(1)));
    assert_eq!(
        (plan.join, plan.intent, plan.channel.freq, plan.channel.same),
        (false, 14, Some(2462), true)
    );
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Step::Negotiating, Step::Addressing]
    );
    assert_eq!(
        (link.iface.as_str(), link.role, link.ours, link.prefix),
        (
            "p2p-wlan0-0",
            Role::Owner,
            std::net::Ipv4Addr::new(192, 168, 49, 1),
            24
        )
    );
    assert_eq!(
        (link.ssid.as_deref(), link.freq, link.how),
        (
            Some("DIRECT-SZ-Samsung"),
            Some(2462),
            "wpa_supplicant+NetworkManager"
        )
    );
    assert_eq!(busy().as_deref(), Some("p2p-wlan0-0"));

    let calls = r.world.calls();
    let order = |prefix: &str| {
        calls
            .iter()
            .position(|c| c.starts_with(prefix))
            .unwrap_or_else(|| panic!("{prefix}: {calls:?}"))
    };
    // Who we are, our intent and channel, then NetworkManager's connection (bound to us, in memory only), its own
    // request replaced by ours, the group, and our address moved onto 192.168.49.0/24.
    assert!(
        calls.contains(
            &"config DeviceName=Linux Laptop GOIntent=14 OperChannel=11 OperRegClass=81"
                .to_string()
        ),
        "{calls:?}"
    );
    assert!(calls.contains(&format!(
        "nm activate Luch Miracast: [TV] Samsung 7 Series peer={} wfd-ies=00000600101c4400c8 volatile dbus-client ipv4=auto",
        mac(SAMSUNG)
    )), "{calls:?}");
    assert!(order("config ") < order("nm activate"));
    assert!(order("connect by nm") < order("cancel"));
    assert!(order("cancel") < order("connect by us"));
    assert!(
        calls.contains(&"connect by us to [TV] Samsung 7 Series join=false intent=14".to_string())
    );
    assert!(calls.contains(&"wpas connect freq=2462".to_string()));
    assert!(calls.contains(&"nm reapply ipv4=shared 192.168.49.1".to_string()));

    // The TV takes its address from our DHCP: the neighbour table has it.
    std::fs::write(
        &r.names.arp,
        "IP address       HW type     Flags       HW address            Mask     Device\n\
         192.168.1.1      0x1         0x2         02:00:00:00:00:01     *        wlan0\n\
         192.168.49.23    0x1         0x2         02:00:00:00:00:12     *        p2p-wlan0-0\n",
    )
    .unwrap();
    assert_eq!(
        p.peer(&link, Duration::from_secs(1)).await,
        Some(std::net::Ipv4Addr::new(192, 168, 49, 23))
    );

    assert_eq!(
        p.close(&link).await,
        "left the Wi-Fi Direct group with [TV] Samsung 7 Series"
    );
    assert!(r
        .world
        .calls()
        .contains(&format!("nm deactivate {NM_ACTIVE}")));
    assert_eq!(busy(), None);
}

#[tokio::test]
async fn with_networkmanager_alone_the_tv_owns_or_we_move_to_its_subnet() {
    let _radio = radio().await;
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // Samsung at intent 7 against NetworkManager's 7: the TV owns the group and gives us an address.
    let (_, progress) = steps();
    let link = p
        .connect(
            &sink(&p, SAMSUNG).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        (link.role, link.ours, link.peer, link.how),
        (
            Role::Client,
            std::net::Ipv4Addr::new(192, 168, 49, 23),
            Some(std::net::Ipv4Addr::new(192, 168, 49, 1)),
            "NetworkManager"
        )
    );
    p.close(&link).await;
    // LG at intent 3: we own it, and NetworkManager's 10.42.0.1 is moved to 192.168.49.1.
    let link = p
        .connect(
            &sink(&p, LG).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        (link.role, link.ours, link.peer),
        (Role::Owner, std::net::Ipv4Addr::new(192, 168, 49, 1), None)
    );
    p.close(&link).await;
    let calls = r.world.calls();
    assert!(
        !calls
            .iter()
            .any(|c| c.starts_with("connect by us") || c == "cancel"),
        "{calls:?}"
    );
}

#[tokio::test]
async fn a_roku_like_tv_that_keeps_its_group_is_joined() {
    let _radio = radio().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, ROKU).await;
    assert!(p.plan(&tv, &want(Duration::from_secs(1))).join);
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(seen.lock().unwrap()[0], Step::Joining);
    // The addresses came in the handshake (P2P IP allocation): the TV's is known at once.
    assert_eq!(
        (link.role, link.ours, link.peer, link.ssid.as_deref()),
        (
            Role::Client,
            std::net::Ipv4Addr::new(192, 168, 49, 10),
            Some(std::net::Ipv4Addr::new(192, 168, 49, 1)),
            Some("DIRECT-roku-Living")
        )
    );
    let calls = r.world.calls();
    // NetworkManager's negotiation went unanswered; our join replaced it, and NetworkManager took the group.
    assert!(
        calls.contains(&"connect by nm to Roku Living join=false intent=7".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"connect by us to Roku Living join=true intent=14".to_string()),
        "{calls:?}"
    );
    assert!(
        calls.contains(&"wpas connect freq=-".to_string()),
        "a join takes the TV's channel: {calls:?}"
    );
    p.close(&link).await;
}

#[tokio::test]
async fn without_wpa_supplicant_a_roku_like_tv_fails_with_the_way_out() {
    let _radio = radio().await;
    let Some(r) = rig(false, |s| s.nm_gives_up = Duration::from_millis(800)).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (_, progress) = steps();
    let e = p
        .connect(
            &sink(&p, ROKU).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap_err();
    assert!(
        e.starts_with(
            "Roku Living did not finish the Wi-Fi Direct handshake within NetworkManager's 45 s"
        ),
        "{e}"
    );
    assert!(e.contains("wpa_supplicant access"), "{e}");
    assert_eq!(busy(), None);
}

#[tokio::test]
async fn a_tv_that_asks_its_person_is_waited_for_not_asked_again() {
    let _radio = radio().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sink(&p, ASKS).await;
    let (seen, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap();
    assert_eq!(
        *seen.lock().unwrap(),
        vec![Step::Negotiating, Step::Asking, Step::Addressing]
    );
    assert_eq!(
        r.world.with(|s| s.prompts["Bedroom TV"]),
        1,
        "one prompt on the TV"
    );
    // Our one request (replacing NetworkManager's), none after the "not now".
    let ours = r
        .world
        .calls()
        .iter()
        .filter(|c| c.starts_with("connect by us"))
        .count();
    assert_eq!(ours, 1);
    p.close(&link).await;
}

#[tokio::test]
async fn refusals_and_silence_are_said_and_leave_nothing_behind() {
    let _radio = radio().await;
    let Some(r) = rig(true, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (_, progress) = steps();
    let e = p
        .connect(
            &sink(&p, NO).await,
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap_err();
    assert_eq!(e, "Neighbour TV refused this computer (Deny on the TV)");
    assert_eq!(
        r.world.calls().last().unwrap(),
        &format!("nm deactivate {NM_ACTIVE}")
    );

    // Nobody answers the TV's "Allow?" in time.
    let (seen, progress) = steps();
    let e = p
        .connect(
            &sink(&p, ASKS).await,
            &want(Duration::from_millis(1200)),
            &progress,
        )
        .await
        .unwrap_err();
    assert_eq!(e, "Bedroom TV did not let this computer in within 1 s: answer Allow on the TV, then try again");
    assert!(seen.lock().unwrap().contains(&Step::Asking));
    assert_eq!(
        r.world.calls().last().unwrap(),
        &format!("nm deactivate {NM_ACTIVE}")
    );
    assert_eq!(busy(), None);

    // A TV that is not around any more.
    let gone = Sink {
        addr: "02:00:00:00:00:99".into(),
        name: "Gone TV".into(),
        ..sink(&p, SAMSUNG).await
    };
    let e = p
        .connect(&gone, &want(Duration::from_secs(5)), &progress)
        .await
        .unwrap_err();
    assert_eq!(
        e,
        "Gone TV is not heard over Wi-Fi Direct now: is screen mirroring open on it?"
    );
}

#[tokio::test]
async fn what_an_earlier_run_left_is_taken_back() {
    let Some(r) = rig(true, |s| {
        s.old = vec![
            ("Luch Miracast: Old TV".into(), "wifi-p2p".into()),
            ("Home".into(), "802-11-wireless".into()),
        ];
        s.leftover = Some("p2p-wlan0-3".into());
    })
    .await
    else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // At start only ours; before a connection also a group nothing owns, which holds the radio's only group slot.
    assert_eq!(
        p.cleanup(false).await,
        vec!["/org/freedesktop/NetworkManager/ActiveConnection/100"]
    );
    assert_eq!(p.cleanup(true).await, vec!["p2p-wlan0-3"]);
    let calls = r.world.calls();
    assert!(calls.contains(
        &"nm deactivate /org/freedesktop/NetworkManager/ActiveConnection/100".to_string()
    ));
    assert!(calls.contains(&"disconnect p2p-wlan0-3".to_string()));
    assert!(
        !calls.iter().any(|c| c.contains("ActiveConnection/101")),
        "the Wi-Fi network stays: {calls:?}"
    );
}

#[tokio::test]
async fn wpa_supplicant_closed_to_us_leaves_networkmanager_and_says_how_to_open_it() {
    let Some(r) = rig(true, |s| s.wpas_denied = true).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(p.caps.connect, Some("NetworkManager"));
    assert!(
        p.caps.hints[0].contains("D-Bus policy"),
        "{:?}",
        p.caps.hints
    );
    assert!(!p.caps.to_json()["hints"].as_array().unwrap().is_empty());
}

#[test]
fn a_direct_connection_is_checked_before_the_wifi_is_left() {
    let phy = intel();
    assert_eq!(before_direct(5180, Some(&phy), None), Ok(()));
    assert_eq!(before_direct(0, Some(&phy), None), Ok(()));
    assert_eq!(
        before_direct(5340, Some(&phy), None),
        Err("cannot join the TV's network: 5 GHz channel 68 is switched off on this computer's Wi-Fi (its country rules)".into())
    );
    assert_eq!(
        before_direct(5180, Some(&phy), Some("p2p-wlan0-0")),
        Err("this computer's Wi-Fi is in a Miracast group now (p2p-wlan0-0): stop showing there first".into())
    );
}

#[test]
fn the_neighbour_table_is_read() {
    let t = "IP address       HW type     Flags       HW address            Mask     Device\n\
             192.168.49.23    0x1         0x2         02:00:00:00:00:12     *        p2p-wlan0-0\n\
             192.168.49.24    0x1         0x0         00:00:00:00:00:00     *        p2p-wlan0-0\n\
             garbage\n";
    assert_eq!(
        arp_peer(t, "p2p-wlan0-0"),
        Some(std::net::Ipv4Addr::new(192, 168, 49, 23))
    );
    assert_eq!(arp_peer(t, "wlan0"), None);
    assert_eq!(arp(t).len(), 1);
}

const STRICT: [u8; 6] = [0x02, 0, 0, 0, 0, 0x88];
const LATE: [u8; 6] = [0x02, 0, 0, 0, 0, 0x99];

/// A TV that puts its WFD IE only in answers to probes carrying ours (the Wi-Fi Display spec allows it).
fn strict() -> Peer {
    Peer {
        strict: true,
        ..Peer::new(STRICT, "Strict TV", &SINK, Tv::Negotiates(7))
    }
}

/// What a search said it heard: each TV's name and whether it was only a possible screen.
type Said = Arc<Mutex<Vec<(String, bool)>>>;

fn heard() -> (Said, impl Fn(&Sink) + Send + Sync) {
    let v = Arc::new(Mutex::new(Vec::new()));
    let w = v.clone();
    (v, move |s: &Sink| {
        w.lock().unwrap().push((s.name.clone(), s.possible))
    })
}

#[tokio::test]
async fn a_strict_sink_is_a_possible_screen_through_an_older_networkmanager_and_connects_all_the_same(
) {
    let _radio = radio().await;
    let Some(r) = rig(false, |s| s.peers.push(strict())).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let sinks = p.find(Duration::from_millis(300)).await.unwrap();
    let tv = sinks
        .iter()
        .find(|s| s.addr == mac(STRICT))
        .unwrap()
        .clone();
    assert!(tv.possible, "no WFD IE in NetworkManager's answer");
    assert_eq!(
        tv.wfd.rtsp_port, 7236,
        "taken for a sink on the default port"
    );
    // The printer (no IE either) is not listed even so; nor the phone.
    assert!(!sinks
        .iter()
        .any(|s| s.name == "Printer" || s.name == "Phone"));
    // NetworkManager without MR !2489 refuses the options once, and is asked plainly from then on.
    let calls = r.world.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.starts_with("nm find"))
            .collect::<Vec<_>>(),
        vec!["nm find refused discovery-type", "nm find 1s"]
    );
    p.find(Duration::from_millis(100)).await.unwrap();
    assert_eq!(
        r.world
            .calls()
            .iter()
            .filter(|c| c.contains("refused"))
            .count(),
        1
    );
    assert!(r.world.calls().iter().any(|c| c == "nm stop find"));
    // Connecting: NetworkManager sets our IE for the connection, the TV answers with its own, read again.
    let (_, progress) = steps();
    let link = p
        .connect(&tv, &want(Duration::from_secs(5)), &progress)
        .await
        .unwrap();
    assert!(
        !link.sink.possible && link.sink.wfd.is_sink(),
        "{:?}",
        link.sink
    );
    assert!(
        !sightings::by_id(&format!("miracast:{}", mac(STRICT)))
            .unwrap()
            .possible
    );
    p.close(&link).await;
}

#[tokio::test]
async fn networkmanager_with_the_search_options_sends_our_ie_and_hears_the_strict_sink() {
    let Some(r) = rig(false, |s| {
        s.nm_options = true;
        s.peers.push(strict());
    })
    .await
    else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    assert_eq!(p.how(), "NetworkManager, options");
    let (said, h) = heard();
    let sinks = p
        .search(Search {
            within: Duration::from_millis(300),
            how: Discovery::Social,
            heard: &h,
            stop: None,
        })
        .await
        .unwrap();
    assert!(
        !sinks
            .iter()
            .find(|s| s.addr == mac(STRICT))
            .unwrap()
            .possible
    );
    assert!(r
        .world
        .calls()
        .iter()
        .any(|c| c == "nm find 1s wfd-ies social"));
    assert!(said
        .lock()
        .unwrap()
        .iter()
        .any(|(n, possible)| n == "Strict TV" && !possible));
}

#[tokio::test]
async fn wpa_supplicant_s_search_carries_our_ie_searches_socially_and_listens_on_the_network_s_channel(
) {
    let Some(r) = rig(true, |s| s.peers.push(strict())).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let sinks = p
        .search(Search {
            within: Duration::from_millis(300),
            how: Discovery::Social,
            heard: &|_| {},
            stop: None,
        })
        .await
        .unwrap();
    assert!(
        !sinks
            .iter()
            .find(|s| s.addr == mac(STRICT))
            .unwrap()
            .possible
    );
    let calls = r.world.calls();
    // On channel 11 (the rig's network): the listen phase there, then the search of the social channels.
    let listen = calls
        .iter()
        .position(|c| c == "config ListenChannel=11 ListenRegClass=81")
        .expect("listen channel");
    let find = calls
        .iter()
        .position(|c| c == "find 1s social")
        .unwrap_or_else(|| panic!("{calls:?}"));
    assert!(listen < find);
    // The first burst and asked-for searches scan every channel first: no type given.
    p.find(Duration::from_millis(100)).await.unwrap();
    assert!(r.world.calls().iter().any(|c| c == "find 1s"));
}

#[tokio::test]
async fn peers_come_by_signals_and_a_late_ie_makes_a_possible_screen_a_sink() {
    let Some(r) = rig(false, |s| {
        s.peers.push(Peer {
            heard: false,
            ies_heard: false,
            appears_after: Some(Duration::from_millis(150)),
            ies_after: Some(Duration::from_millis(400)),
            ..Peer::new(LATE, "Late TV", &SINK, Tv::Negotiates(7))
        })
    })
    .await
    else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (said, h) = heard();
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    let t0 = std::time::Instant::now();
    let search = p.search(Search {
        within: Duration::from_secs(5),
        how: Discovery::Full,
        heard: &h,
        stop: Some(stop),
    });
    let stopper = async {
        tokio::time::sleep(Duration::from_millis(900)).await;
        let _ = stop_tx.send(true);
    };
    let (sinks, _) = tokio::join!(search, stopper);
    let sinks = sinks.unwrap();
    // Stopped by the picker closing, not at 5 s.
    assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
    let late: Vec<bool> = said
        .lock()
        .unwrap()
        .iter()
        .filter(|(n, _)| n == "Late TV")
        .map(|(_, p)| *p)
        .collect();
    assert_eq!(
        late,
        vec![true, false],
        "heard without its IE first, then with it"
    );
    assert!(!sinks.iter().find(|s| s.addr == mac(LATE)).unwrap().possible);
}

#[tokio::test]
async fn a_windows_wireless_display_says_where_it_is_on_the_lan_in_its_vendor_extension() {
    let mut ext = wfd::MICE_VENDOR.to_vec();
    ext.extend([0x20, 0x02, 0, 9]);
    ext.extend(b"DESKTOP-1");
    ext.extend([0x20, 0x05, 0, 12]);
    ext.extend(b"192.168.1.60");
    let Some(r) = rig(true, |s| {
        s.peers.push(Peer {
            category: Some(wfd::CATEGORY_COMPUTER),
            vendor_ext: vec![vec![0x00, 0x50, 0xf2, 0x05], ext.clone()],
            ..Peer::new(
                [0x02, 0, 0, 0, 0, 0xaa],
                "DESKTOP-1",
                &SINK,
                Tv::Negotiates(7),
            )
        })
    })
    .await
    else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let s = sink(&p, [0x02, 0, 0, 0, 0, 0xaa]).await;
    let m = s.mice.clone().unwrap();
    assert_eq!(
        (m.host.as_str(), m.ips[0].to_string().as_str()),
        ("DESKTOP-1", "192.168.1.60")
    );
    assert_eq!(s.to_json()["mice"]["host"], "DESKTOP-1");
}

// ---------- NetworkManager's Wi-Fi Direct device not ready: wpa_supplicant restarting under it ----------

const ANEW: &str = "/org/freedesktop/NetworkManager/Devices/3";
const ANEW_AGAIN: &str = "/org/freedesktop/NetworkManager/Devices/4";

#[tokio::test]
async fn a_device_that_is_not_ready_is_waited_for_and_the_show_goes_on_once_networkmanager_made_it_anew(
) {
    let _radio = radio().await;
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // The field log's laptop: the Wi-Fi reconnects, wpa_supplicant restarts, NetworkManager's device is
    // "unavailable", then made anew and "disconnected".
    r.world
        .supplicant_restarts(ANEW, Duration::from_millis(300), Duration::from_millis(300));
    let (seen, progress) = steps();
    let link = p
        .connect(
            &sample(&mac(SAMSUNG), "[TV] Samsung 7 Series"),
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(link.role, Role::Client);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[..2], [Step::Preparing, Step::Negotiating], "{seen:?}");
    // Asked once, once the device was ready, of the device as it is now.
    let calls = r.world.calls();
    let ready = calls
        .iter()
        .position(|c| c == &format!("nm device {ANEW} 30"))
        .expect("ready");
    let asked: Vec<usize> = (0..calls.len())
        .filter(|i| calls[*i].starts_with("nm activate"))
        .collect();
    assert_eq!(asked.len(), 1, "{calls:?}");
    assert!(asked[0] > ready, "{calls:?}");
    assert_eq!(
        r.world.with(|s| s.activated_on.clone()),
        vec![ANEW.to_string()]
    );
    p.close(&link).await;
}

#[tokio::test]
async fn a_connection_refused_as_the_device_went_away_is_asked_once_more_of_the_device_made_anew() {
    let _radio = radio().await;
    let Some(r) = rig(false, |s| s.refuse_activations = vec![ANEW]).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (seen, progress) = steps();
    let link = p
        .connect(
            &sample(&mac(SAMSUNG), "[TV] Samsung 7 Series"),
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(link.role, Role::Client);
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen[..2], [Step::Negotiating, Step::Preparing], "{seen:?}");
    assert_eq!(
        r.world.with(|s| s.activated_on.clone()),
        vec![fake_dev(), ANEW.to_string()]
    );
    p.close(&link).await;
}

fn fake_dev() -> String {
    "/org/freedesktop/NetworkManager/Devices/2".into()
}

#[tokio::test]
async fn a_device_that_stays_unready_or_goes_away_twice_is_said_in_plain_words_and_leaves_nothing()
{
    let _radio = radio().await;
    let Some(r) = rig(false, |s| s.dev_state = 20).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let tv = sample(&mac(SAMSUNG), "[TV] Samsung 7 Series");
    let (seen, progress) = steps();
    let begun = std::time::Instant::now();
    let e = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap_err();
    assert_eq!(e, nm::NOT_READY);
    assert!(begun.elapsed() >= Duration::from_secs(3), "waited for it");
    assert_eq!(*seen.lock().unwrap(), [Step::Preparing]);
    assert!(
        !r.world.calls().iter().any(|c| c.starts_with("nm activate")),
        "nothing asked of a device that is not there"
    );
    assert_eq!(busy(), None);

    // Ready, but gone under each activation, twice: tried once more, then said.
    r.world.with(|s| {
        s.dev_state = 30;
        s.refuse_activations = vec![ANEW, ANEW_AGAIN];
    });
    let (_, progress) = steps();
    let e = p
        .connect(&tv, &want(Duration::from_secs(10)), &progress)
        .await
        .unwrap_err();
    assert_eq!(e, nm::NOT_READY);
    assert_eq!(r.world.with(|s| s.activated_on.len()), 2);
    assert_eq!(busy(), None);
}

#[tokio::test]
async fn a_search_waits_for_a_device_that_is_not_ready_instead_of_failing() {
    let Some(r) = rig(false, |_| {}).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    r.world
        .supplicant_restarts(ANEW, Duration::from_millis(200), Duration::from_millis(200));
    let sinks = p.find(Duration::from_secs(2)).await.unwrap();
    assert!(sinks.iter().any(|s| s.addr == mac(SAMSUNG)), "{sinks:?}");
    let calls = r.world.calls();
    assert!(
        !calls.iter().any(|c| c == "nm find not active"),
        "{calls:?}"
    );
    assert!(calls.iter().any(|c| c.starts_with("nm find ")), "{calls:?}");

    // One that stays unavailable: no StartFind at all, and the plain words.
    r.world.with(|s| s.dev_state = 20);
    let e = p.find(Duration::from_millis(800)).await.unwrap_err();
    assert!(e.starts_with(nm::NOT_READY), "{e}");
    assert!(
        !r.world.calls().iter().any(|c| c == "nm find not active"),
        "never asked blindly"
    );
}

#[tokio::test]
async fn a_device_made_anew_as_the_connection_is_asked_for_is_asked_once_more_at_its_new_path() {
    let _radio = radio().await;
    let Some(r) = rig(false, |s| s.moves = vec![ANEW]).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    let (_, progress) = steps();
    let link = p
        .connect(
            &sample(&mac(SAMSUNG), "[TV] Samsung 7 Series"),
            &want(Duration::from_secs(10)),
            &progress,
        )
        .await
        .unwrap();
    assert_eq!(
        r.world.with(|s| s.activated_on.clone()),
        vec![fake_dev(), ANEW.to_string()]
    );
    p.close(&link).await;
}

#[tokio::test]
async fn a_search_for_the_tv_of_a_show_says_only_the_plain_words_when_the_device_does_not_come() {
    let Some(r) = rig(false, |s| s.dev_state = 20).await else {
        return;
    };
    let p = P2p::open(&r.client, &r.names).await.unwrap();
    // What sink_for gives a show as its failure: never NetworkManager's words.
    let e = super::session::sink_for(&p, "miracast:02:00:00:00:00:11", &|_| {})
        .await
        .unwrap_err();
    assert_eq!(e, nm::NOT_READY);
}

#[test]
fn networkmanager_s_words_for_a_device_not_ready_are_told() {
    for e in [
        "org.freedesktop.NetworkManager.Device.NotActive: WPA Supplicant management interface is currently unavailable.",
        "NetworkManager refused the Wi-Fi Direct connection: org.freedesktop.NetworkManager.UnknownConnection: \
         Connection 'Luch Miracast: Smart TV Pro' is not available on device p2p-dev-wlp0s20f3 because device is not \
         available",
        nm::NOT_READY,
        // The device the call named was dropped and made anew just before it.
        "NetworkManager refused the Wi-Fi Direct connection: org.freedesktop.NetworkManager.UnknownDevice: No device \
         found for the requested iface.",
        // Made anew, not managed yet (nm-manager.c's words for an unmanaged device).
        "org.freedesktop.NetworkManager.UnknownConnection: Connection 'Luch Miracast: TV' is not available on device \
         p2p-dev-wlan0 because device is strictly unmanaged",
    ] {
        assert!(nm::unready(e), "{e}");
    }
    for e in [
        "org.freedesktop.NetworkManager.UnknownConnection: no such connection",
        "org.freedesktop.NetworkManager.Device.InvalidArgument: Unsupported options key \"wfd-ies\"",
        "Neighbour TV refused this computer (Deny on the TV)",
    ] {
        assert!(!nm::unready(e), "{e}");
    }
}
