//! wpa_supplicant and NetworkManager, faked on a private bus, sharing one radio with scripted TVs around it.
//!
//! What they copy from the real ones, because luchd depends on it: wpa_supplicant's objects, properties and signals
//! (Find, Peers with their `IEs`, Connect with `join` and `go_intent`, Cancel, GroupStarted with the P2P IP
//! allocation, GONegotiationFailure with its status); NetworkManager's WifiP2P device, its own Connect with intent 7
//! and never a join, its 45 s limit (shortened here), its adoption of a group that starts while it activates, DHCP
//! as a client, the shared method on 10.42.0.1 as the owner, Reapply, and its WFD IEs kept from the first sighting.
//!
//! The TVs: one that negotiates (a Samsung: intent 7, DHCP on its side), one that keeps its own group and only takes
//! a join (a Roku), one that answers "not now" while it asks its person, one that says no. A TV may also leave a
//! group that is up (`lose_group`). A strict one (`strict`) puts its WFD IE only in answers to probes that carry
//! ours: wpa_supplicant's search with our `WFDIEs` set, NetworkManager's `StartFind` with `wfd-ies` (only a
//! NetworkManager with MR !2489, `nm_options`; an older one refuses the key as the real one does), or
//! NetworkManager's own search during a connection (it sets our IE on stage 2). A TV may be heard only some time into
//! a search (`appears_after`), and its IE may come later (`ies_after`): both are told by the signals the real
//! services send (PeerAdded, DeviceFound, PropertiesChanged).
//!
//! The group's subnet is 192.168.49.0/24 as on real devices; a test that runs a Miracast session over it moves it to
//! a loopback subnet (`subnet`), where both ends can really be bound.

use std::{
    collections::HashMap,
    net::Ipv4Addr,
    sync::{Arc, Mutex},
    time::Duration,
};

use zbus::{
    fdo,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
    Connection,
};

/// How a scripted TV behaves.
#[derive(Clone, Debug)]
pub enum Tv {
    /// GO negotiation with this intent; the higher one owns the group (a tie: the TV).
    Negotiates(u8),
    /// Runs its own group; ignores GO negotiation, takes a join, hands out addresses in the handshake.
    OwnGroup,
    /// "Not now" (status 1) while its person decides for this long, then negotiates with this intent.
    AsksFirst(Duration, u8),
    /// Says no (status 11).
    Refuses,
}

#[derive(Clone, Debug)]
pub struct Peer {
    pub addr: [u8; 6],
    pub name: String,
    pub ies: Vec<u8>,
    /// What NetworkManager shows: what it heard first.
    pub nm_ies: Vec<u8>,
    pub tv: Tv,
    /// Its WFD IE only to a source that sends its own.
    pub strict: bool,
    /// Heard this long into a search (from the first), not before.
    pub appears_after: Option<Duration>,
    /// Its IE heard this long into a search, none before (a sink that fills it in on a later probe).
    pub ies_after: Option<Duration>,
    /// WSC primary device category, and WSC vendor extensions (bodies with their vendor id), as wpa_supplicant gives.
    pub category: Option<u16>,
    pub vendor_ext: Vec<Vec<u8>>,
    /// Heard so far (an `appears_after` TV only once its time has come).
    pub heard: bool,
    /// Its IE heard so far (an `ies_after` TV only once its time has come).
    pub ies_heard: bool,
}

impl Peer {
    pub fn new(addr: [u8; 6], name: &str, ies: &[u8], tv: Tv) -> Peer {
        Peer {
            addr,
            name: name.into(),
            ies: ies.to_vec(),
            nm_ies: ies.to_vec(),
            tv,
            strict: false,
            appears_after: None,
            ies_after: None,
            category: None,
            vendor_ext: Vec::new(),
            heard: true,
            ies_heard: true,
        }
    }

    /// What wpa_supplicant shows of its IE now: `ours` is our WFDIEs.
    pub fn wpas_ies(&self, ours: &[u8]) -> Vec<u8> {
        if !self.ies_heard || (self.strict && ours.is_empty()) {
            return Vec::new();
        }
        self.ies.clone()
    }

    /// What NetworkManager shows: `probed` is whether its probes carried our WFD IE.
    pub fn nm_shown(&self, probed: bool) -> Vec<u8> {
        if !self.ies_heard || (self.strict && !probed) {
            return Vec::new();
        }
        if self.strict {
            self.ies.clone()
        } else {
            self.nm_ies.clone()
        }
    }
    fn hex(&self) -> String {
        self.addr.iter().map(|b| format!("{b:02x}")).collect()
    }
    fn mac(&self) -> String {
        self.addr
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

#[derive(Default)]
pub struct St {
    pub peers: Vec<Peer>,
    /// Everything asked of either service, in order.
    pub calls: Vec<String>,
    pub wfd_ies: Vec<u8>,
    pub config: HashMap<String, String>,
    pub wpas_denied: bool,
    /// A group interface nobody owns (a crashed tool's).
    pub leftover: Option<String>,
    /// Active NetworkManager connections from before: (id, type).
    pub old: Vec<(String, String)>,
    /// Each GO negotiation request supersedes the last.
    generation: u64,
    /// Prompts a TV showed, by its name; one stays on screen however often it is asked meanwhile.
    pub prompts: HashMap<String, u32>,
    /// While a TV asks: when its person answers.
    asking: Option<std::time::Instant>,
    /// NetworkManager's activation: its state (1 activating, 2 activated, 4 gone), the device's and the reason.
    pub active: Option<u32>,
    pub dev_state: u32,
    pub dev_reason: u32,
    pub iface: String,
    pub ip4: Option<(Ipv4Addr, u8)>,
    pub dhcp: Option<HashMap<String, String>>,
    pub nm_gives_up: Duration,
    /// The first three bytes of the group's addresses.
    pub subnet: [u8; 3],
    /// Our WFD IE in NetworkManager's connection, as the TV hears it.
    pub nm_wfd_ies: Vec<u8>,
    /// Whether we own the group that is up.
    pub owner: Option<bool>,
    /// Whether luchd looked at NetworkManager's activation since it began (`NActive`'s State).
    active_looked_at: bool,
    /// NetworkManager takes `wfd-ies` and `discovery-type` in StartFind (MR !2489).
    pub nm_options: bool,
    /// Whether NetworkManager's probes carry our WFD IE now: a StartFind with `wfd-ies`, or a connection under way.
    pub nm_probed: bool,
    /// Searches running (wpa_supplicant's Find or NetworkManager's StartFind, until StopFind).
    pub finding: bool,
    /// NetworkManager's Wi-Fi Direct device object now: made anew when wpa_supplicant restarts (`supplicant_restarts`).
    pub nm_dev: String,
    /// The device each AddAndActivateConnection2 named.
    pub activated_on: Vec<String>,
    /// Activations refused as the device goes away under them ("device is not available"), then made anew at the
    /// path given, ready shortly after.
    pub refuse_activations: Vec<&'static str>,
    /// Activations during which NetworkManager drops the device and makes it anew, ready, at the path given: the
    /// one named is gone by then (UnknownDevice).
    pub moves: Vec<&'static str>,
    /// Frequencies wpa_supplicant's Connect refuses ("connect failed due to unsupported channel.").
    pub unsupported: Vec<u32>,
}

impl St {
    /// The address `last` on the group's subnet.
    pub fn at(&self, last: u8) -> Ipv4Addr {
        let [a, b, c] = self.subnet;
        Ipv4Addr::new(a, b, c, last)
    }
}

pub struct World {
    pub st: Mutex<St>,
    wpas: Mutex<Option<Connection>>,
    nm: Mutex<Option<Connection>>,
}

pub const DEV: &str = "/fi/w1/wpa_supplicant1/Interfaces/1";
const GROUP_IFACE: &str = "/fi/w1/wpa_supplicant1/Interfaces/9";
const GROUP_OBJ: &str = "/fi/w1/wpa_supplicant1/Interfaces/9/Groups/1";
const LEFTOVER: &str = "/fi/w1/wpa_supplicant1/Interfaces/5";
const NM_DEV: &str = "/org/freedesktop/NetworkManager/Devices/2";
pub const NM_ACTIVE: &str = "/org/freedesktop/NetworkManager/ActiveConnection/7";
const IP4: &str = "/org/freedesktop/NetworkManager/IP4Config/5";
const DHCP4: &str = "/org/freedesktop/NetworkManager/DHCP4Config/5";

fn path(p: &str) -> OwnedObjectPath {
    OwnedObjectPath::try_from(p).unwrap()
}

fn ov(v: Value) -> OwnedValue {
    OwnedValue::try_from(v).unwrap()
}

fn arg(m: &HashMap<String, OwnedValue>, k: &str) -> String {
    match m.get(k).map(|v| &**v) {
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::I32(n)) => n.to_string(),
        Some(Value::U32(n)) => n.to_string(),
        Some(Value::Str(s)) => s.to_string(),
        Some(Value::ObjectPath(p)) => p.to_string(),
        Some(_) => "?".into(),
        None => "-".into(),
    }
}

impl World {
    pub fn new(peers: Vec<Peer>) -> Arc<World> {
        Arc::new(World {
            st: Mutex::new(St {
                peers,
                dev_state: 30,
                nm_dev: NM_DEV.into(),
                nm_gives_up: Duration::from_secs(45),
                subnet: [192, 168, 49],
                ..Default::default()
            }),
            wpas: Mutex::new(None),
            nm: Mutex::new(None),
        })
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut St) -> R) -> R {
        f(&mut self.st.lock().unwrap())
    }

    pub fn calls(&self) -> Vec<String> {
        self.with(|s| s.calls.clone())
    }

    fn note(&self, c: String) {
        self.with(|s| s.calls.push(c));
    }

    fn peer(&self, key: &str) -> Option<Peer> {
        self.with(|s| {
            s.peers
                .iter()
                .find(|p| p.mac() == key || key.ends_with(&p.hex()))
                .cloned()
        })
    }

    /// Serves the fake wpa_supplicant under `name`.
    pub async fn serve_wpas(self: &Arc<Self>, name: &str) -> Connection {
        let mut b = zbus::connection::Builder::session()
            .unwrap()
            .name(name.to_string())
            .unwrap()
            .serve_at("/fi/w1/wpa_supplicant1", WRoot(self.clone()))
            .unwrap()
            .serve_at(DEV, WIface("p2p-dev-wlan0".into()))
            .unwrap()
            .serve_at(DEV, WP2p(self.clone(), None))
            .unwrap();
        for (i, p) in self.with(|s| s.peers.clone()).into_iter().enumerate() {
            b = b
                .serve_at(format!("{DEV}/Peers/{}", p.hex()), WPeer(self.clone(), i))
                .unwrap();
        }
        if let Some(l) = self.with(|s| s.leftover.clone()) {
            b = b
                .serve_at(LEFTOVER, WIface(l.clone()))
                .unwrap()
                .serve_at(LEFTOVER, WP2p(self.clone(), Some(l)))
                .unwrap();
        }
        let c = b.build().await.unwrap();
        *self.wpas.lock().unwrap() = Some(c.clone());
        c
    }

    /// Serves the fake NetworkManager under `name`.
    pub async fn serve_nm(self: &Arc<Self>, name: &str) -> Connection {
        let mut b = zbus::connection::Builder::session()
            .unwrap()
            .name(name.to_string())
            .unwrap()
            .serve_at("/org/freedesktop/NetworkManager", NRoot(self.clone()))
            .unwrap()
            .serve_at(
                "/org/freedesktop/NetworkManager/Devices/1",
                NDev(self.clone(), false),
            )
            .unwrap()
            .serve_at(NM_DEV, NDev(self.clone(), true))
            .unwrap()
            .serve_at(NM_DEV, NP2p(self.clone()))
            .unwrap()
            .serve_at(NM_ACTIVE, NActive(self.clone(), None))
            .unwrap()
            .serve_at(IP4, NIp4(self.clone()))
            .unwrap()
            .serve_at(DHCP4, NDhcp4(self.clone()))
            .unwrap();
        for (i, p) in self.with(|s| s.peers.clone()).into_iter().enumerate() {
            let _ = p;
            b = b
                .serve_at(
                    format!("/org/freedesktop/NetworkManager/WifiP2PPeer/{i}"),
                    NPeer(self.clone(), i),
                )
                .unwrap();
        }
        for (i, old) in self.with(|s| s.old.clone()).into_iter().enumerate() {
            b = b
                .serve_at(
                    format!(
                        "/org/freedesktop/NetworkManager/ActiveConnection/{}",
                        100 + i
                    ),
                    NActive(self.clone(), Some(old)),
                )
                .unwrap();
        }
        let c = b.build().await.unwrap();
        *self.nm.lock().unwrap() = Some(c.clone());
        c
    }

    /// A search began: TVs heard later are heard then, each told by the services' signals.
    fn searching(self: &Arc<Self>) {
        let first = self.with(|s| {
            let first = !s.finding;
            s.finding = true;
            first
        });
        if !first {
            return;
        }
        let later: Vec<(usize, Option<Duration>, Option<Duration>)> = self.with(|s| {
            s.peers
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.heard || !p.ies_heard)
                .map(|(i, p)| (i, p.appears_after, p.ies_after))
                .collect()
        });
        for (i, appears, ies) in later {
            let w = self.clone();
            tokio::spawn(async move {
                if let Some(d) = appears {
                    tokio::time::sleep(d).await;
                    w.with(|s| s.peers[i].heard = true);
                    w.peer_signal(i, "added").await;
                }
                if let Some(d) = ies {
                    tokio::time::sleep(d.saturating_sub(appears.unwrap_or_default())).await;
                    w.with(|s| s.peers[i].ies_heard = true);
                    w.peer_signal(i, "changed").await;
                }
            });
        }
    }

    /// What both services say of peer `i`: "added" (NetworkManager's PeerAdded, wpa_supplicant's DeviceFound) or
    /// "changed" (PropertiesChanged of its object).
    async fn peer_signal(&self, i: usize, what: &str) {
        let hex = self.with(|s| s.peers[i].hex());
        let nm_path = format!("/org/freedesktop/NetworkManager/WifiP2PPeer/{i}");
        let w_path = format!("{DEV}/Peers/{hex}");
        let (nm, wpas) = (
            self.nm.lock().unwrap().clone(),
            self.wpas.lock().unwrap().clone(),
        );
        if let Some(c) = nm {
            match what {
                "added" => {
                    let p = ObjectPath::try_from(nm_path.as_str()).unwrap();
                    let _ = c
                        .emit_signal(
                            None::<zbus::names::BusName>,
                            self.with(|s| s.nm_dev.clone()).as_str(),
                            "org.freedesktop.NetworkManager.Device.WifiP2P",
                            "PeerAdded",
                            &(p,),
                        )
                        .await;
                }
                _ => {
                    if let Ok(r) = c
                        .object_server()
                        .interface::<_, NPeer>(nm_path.as_str())
                        .await
                    {
                        let _ = r.get().await.wfd_i_es_changed(r.signal_emitter()).await;
                    }
                }
            }
        }
        if let Some(c) = wpas {
            match what {
                "added" => {
                    let p = ObjectPath::try_from(w_path.as_str()).unwrap();
                    let _ = c
                        .emit_signal(
                            None::<zbus::names::BusName>,
                            DEV,
                            "fi.w1.wpa_supplicant1.Interface.P2PDevice",
                            "DeviceFound",
                            &(p,),
                        )
                        .await;
                }
                _ => {
                    if let Ok(r) = c
                        .object_server()
                        .interface::<_, WPeer>(w_path.as_str())
                        .await
                    {
                        let _ = r.get().await.i_es_changed(r.signal_emitter()).await;
                    }
                }
            }
        }
    }

    async fn signal(&self, member: &str, body: HashMap<&str, Value<'_>>) {
        let c = self.wpas.lock().unwrap().clone();
        if let Some(c) = c {
            c.emit_signal(
                None::<zbus::names::BusName>,
                DEV,
                "fi.w1.wpa_supplicant1.Interface.P2PDevice",
                member,
                &(body,),
            )
            .await
            .unwrap();
        }
    }

    /// A GO negotiation request or a join, by "nm" (NetworkManager's own) or "us".
    fn connect(self: &Arc<Self>, by: &str, peer: Peer, join: bool, intent: u8, freq: Option<u16>) {
        let g = self.with(|s| {
            s.generation += 1;
            s.calls.push(format!(
                "connect by {by} to {} join={join} intent={intent}",
                peer.name
            ));
            s.generation
        });
        // NetworkManager's own request while wpa_supplicant is there: luchd replaces it with its own (`cancel`) before
        // it looks at the activation, or leaves it. On air the TV takes a while to answer it; here its answer comes
        // once luchd has looked, so how busy the machine is does not decide which request makes the group.
        let after_luchd_looked = by == "nm" && self.wpas.lock().unwrap().is_some();
        let w = self.clone();
        tokio::spawn(async move {
            let current = |w: &World| w.with(|s| s.generation == g);
            while after_luchd_looked && current(&w) && !w.with(|s| s.active_looked_at) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            match (&peer.tv, join) {
                (Tv::OwnGroup, true) => {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    if current(&w) {
                        let ours = w.with(|s| s.at(10));
                        w.start(false, Some(ours), "DIRECT-roku-Living", 2437).await;
                    }
                }
                // A group owner does not negotiate: the request goes unanswered.
                (Tv::OwnGroup, false) => {}
                (Tv::Negotiates(t), false) => {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    if current(&w) {
                        w.start(
                            intent > *t,
                            None,
                            "DIRECT-SZ-Samsung",
                            freq.filter(|_| intent > *t).unwrap_or(2437),
                        )
                        .await;
                    }
                }
                (Tv::AsksFirst(after, t), false) => {
                    let answered = w.with(|s| {
                        if s.asking.is_none() {
                            *s.prompts.entry(peer.name.clone()).or_default() += 1;
                            s.asking = Some(std::time::Instant::now() + *after);
                        }
                        s.asking.unwrap()
                    });
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    w.signal(
                        "GONegotiationFailure",
                        HashMap::from([("status", Value::from(1i32))]),
                    )
                    .await;
                    tokio::time::sleep_until(tokio::time::Instant::from_std(answered)).await;
                    // Allowed: the TV negotiates again itself, with the request still standing.
                    if current(&w) {
                        w.start(
                            intent > *t,
                            None,
                            "DIRECT-ab-TV",
                            freq.filter(|_| intent > *t).unwrap_or(2437),
                        )
                        .await;
                    }
                }
                (Tv::Refuses, false) => {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    w.signal(
                        "GONegotiationFailure",
                        HashMap::from([("status", Value::from(11i32))]),
                    )
                    .await;
                }
                (_, true) => {
                    tokio::time::sleep(Duration::from_millis(40)).await;
                    w.signal(
                        "GONegotiationFailure",
                        HashMap::from([("status", Value::from(8i32))]),
                    )
                    .await;
                }
            }
        });
    }

    /// The group is up: wpa_supplicant says so, and NetworkManager, activating, takes it and its addresses.
    async fn start(&self, owner: bool, eapol: Option<Ipv4Addr>, ssid: &str, freq: u16) {
        let c = self.wpas.lock().unwrap().clone();
        if let Some(c) = &c {
            let o = c.object_server();
            o.at(GROUP_IFACE, WIface("p2p-wlan0-0".into()))
                .await
                .unwrap();
            o.at(GROUP_OBJ, WGroup(ssid.as_bytes().to_vec(), freq))
                .await
                .unwrap();
            let mut d: HashMap<&str, Value> = HashMap::from([
                (
                    "interface_object",
                    Value::from(ObjectPath::try_from(GROUP_IFACE).unwrap()),
                ),
                (
                    "group_object",
                    Value::from(ObjectPath::try_from(GROUP_OBJ).unwrap()),
                ),
                ("role", Value::from(if owner { "GO" } else { "client" })),
            ]);
            if let Some(ip) = eapol {
                d.insert("IpAddr", Value::from(ip.octets().to_vec()));
                d.insert("IpAddrMask", Value::from(vec![255u8, 255, 255, 0]));
                d.insert(
                    "IpAddrGo",
                    Value::from(self.with(|s| s.at(1)).octets().to_vec()),
                );
            }
            self.signal("GroupStarted", d).await;
        }
        self.note(format!(
            "group up, {}",
            if owner { "we own it" } else { "the TV owns it" }
        ));
        tokio::time::sleep(Duration::from_millis(60)).await;
        self.with(|s| {
            if s.active != Some(1) {
                return;
            }
            s.iface = "p2p-wlan0-0".into();
            (s.ip4, s.dhcp) = match (owner, eapol) {
                (true, _) => (Some((Ipv4Addr::new(10, 42, 0, 1), 24)), None),
                (false, Some(ip)) => (Some((ip, 24)), None),
                (false, None) => (
                    Some((s.at(23), 24)),
                    Some(HashMap::from([(
                        "dhcp_server_identifier".into(),
                        s.at(1).to_string(),
                    )])),
                ),
            };
            s.owner = Some(owner);
            s.active = Some(2);
            s.dev_state = 100;
        });
    }

    /// The TV leaves the group that is up (switched off, out of reach): NetworkManager's activation is gone.
    pub fn lose_group(&self) {
        self.with(|s| {
            s.calls.push("the TV left the group".into());
            (s.active, s.dev_state, s.dev_reason) = (Some(4), 30, 36);
            (s.ip4, s.dhcp, s.owner) = (None, None, None);
            s.iface.clear();
        });
    }

    /// The Wi-Fi Direct device's state now, told as NetworkManager tells it (Device.StateChanged: new, old, reason).
    pub async fn set_nm_state(&self, state: u32) {
        let (old, dev) =
            self.with(|s| (std::mem::replace(&mut s.dev_state, state), s.nm_dev.clone()));
        self.note(format!("nm device {dev} {state}"));
        let c = self.nm.lock().unwrap().clone();
        if let Some(c) = c {
            let _ = c
                .emit_signal(
                    None::<zbus::names::BusName>,
                    dev.as_str(),
                    "org.freedesktop.NetworkManager.Device",
                    "StateChanged",
                    &(state, old, 0u32),
                )
                .await;
        }
    }

    /// NetworkManager drops its Wi-Fi Direct device and makes it anew at `to` in `state` (as it does once
    /// wpa_supplicant is back after a restart): DeviceRemoved, then DeviceAdded.
    pub async fn recreate_nm_device(self: &Arc<Self>, to: &str, state: u32) {
        let old = self.with(|s| {
            s.dev_state = state;
            std::mem::replace(&mut s.nm_dev, to.to_string())
        });
        self.note(format!("nm device {to} {state}"));
        let c = self.nm.lock().unwrap().clone();
        let Some(c) = c else { return };
        let o = c.object_server();
        let _ = o.remove::<NDev, _>(old.as_str()).await;
        let _ = o.remove::<NP2p, _>(old.as_str()).await;
        let _ = o.at(to, NDev(self.clone(), true)).await;
        let _ = o.at(to, NP2p(self.clone())).await;
        for (member, p) in [("DeviceRemoved", old.as_str()), ("DeviceAdded", to)] {
            let _ = c
                .emit_signal(
                    None::<zbus::names::BusName>,
                    "/org/freedesktop/NetworkManager",
                    "org.freedesktop.NetworkManager",
                    member,
                    &(ObjectPath::try_from(p).unwrap(),),
                )
                .await;
        }
    }

    /// wpa_supplicant restarts: the Wi-Fi Direct device is unavailable now; after `gone` NetworkManager makes it anew
    /// at `to` (unavailable still), and `ready` later it is disconnected: ready for a search or a connection.
    pub fn supplicant_restarts(
        self: &Arc<Self>,
        to: &'static str,
        gone: Duration,
        ready: Duration,
    ) {
        self.with(|s| {
            s.dev_state = 20;
            s.calls.push("wpa_supplicant restarts".into());
        });
        let w = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(gone).await;
            w.recreate_nm_device(to, 20).await;
            tokio::time::sleep(ready).await;
            w.set_nm_state(30).await;
        });
    }
}

// ---------- wpa_supplicant ----------

struct WRoot(Arc<World>);

#[zbus::interface(name = "fi.w1.wpa_supplicant1")]
impl WRoot {
    #[zbus(property, name = "Capabilities")]
    fn capabilities(&self) -> fdo::Result<Vec<String>> {
        if self.0.with(|s| s.wpas_denied) {
            return Err(fdo::Error::AccessDenied("Rejected send message".into()));
        }
        Ok(vec!["ap".into(), "p2p".into(), "pmf".into()])
    }
    #[zbus(property, name = "Interfaces")]
    fn interfaces(&self) -> fdo::Result<Vec<OwnedObjectPath>> {
        let (denied, leftover, up) = self
            .0
            .with(|s| (s.wpas_denied, s.leftover.is_some(), s.active == Some(2)));
        if denied {
            return Err(fdo::Error::AccessDenied("Rejected send message".into()));
        }
        let mut v = vec![path(DEV)];
        if leftover {
            v.push(path(LEFTOVER));
        }
        if up {
            v.push(path(GROUP_IFACE));
        }
        Ok(v)
    }
    #[zbus(property, name = "WFDIEs")]
    fn wfd_ies(&self) -> Vec<u8> {
        self.0.with(|s| s.wfd_ies.clone())
    }
    #[zbus(property, name = "WFDIEs")]
    fn set_wfd_ies(&mut self, v: Vec<u8>) {
        self.0.with(|s| {
            s.calls.push(format!(
                "wfd-ies {}",
                v.iter().map(|b| format!("{b:02x}")).collect::<String>()
            ));
            s.wfd_ies = v;
        });
    }
}

struct WIface(String);

#[zbus::interface(name = "fi.w1.wpa_supplicant1.Interface")]
impl WIface {
    #[zbus(property, name = "Ifname")]
    fn ifname(&self) -> String {
        self.0.clone()
    }
}

/// The P2P device, or (with a name) a group interface, which only takes Disconnect.
struct WP2p(Arc<World>, Option<String>);

#[zbus::interface(name = "fi.w1.wpa_supplicant1.Interface.P2PDevice")]
impl WP2p {
    #[zbus(name = "Find")]
    fn find(&self, args: HashMap<String, OwnedValue>) {
        let how = match arg(&args, "DiscoveryType").as_str() {
            "-" => String::new(),
            t => format!(" {t}"),
        };
        self.0.note(format!("find {}s{how}", arg(&args, "Timeout")));
        self.0.searching();
    }
    #[zbus(name = "StopFind")]
    fn stop_find(&self) {
        self.0.with(|s| {
            s.finding = false;
            s.calls.push("stop find".into());
        });
    }
    #[zbus(name = "Connect")]
    fn connect(&self, args: HashMap<String, OwnedValue>) -> fdo::Result<String> {
        let target = arg(&args, "peer");
        let peer = self
            .0
            .peer(&target)
            .ok_or_else(|| fdo::Error::InvalidArgs("no such peer".into()))?;
        self.0
            .note(format!("wpas connect freq={}", arg(&args, "frequency")));
        let freq: Option<u32> = arg(&args, "frequency").parse().ok();
        if freq.is_some_and(|f| self.0.with(|s| s.unsupported.contains(&f))) {
            return Err(fdo::Error::Failed(
                "connect failed due to unsupported channel.".into(),
            ));
        }
        let intent = arg(&args, "go_intent").parse().unwrap_or(7);
        self.0.connect(
            "us",
            peer,
            arg(&args, "join") == "true",
            intent,
            arg(&args, "frequency").parse().ok(),
        );
        Ok(String::new())
    }
    #[zbus(name = "Cancel")]
    fn cancel(&self) {
        self.0.with(|s| {
            s.generation += 1;
            s.calls.push("cancel".into());
        });
    }
    #[zbus(name = "Disconnect")]
    fn disconnect(&self) {
        let name = self.1.clone().unwrap_or_default();
        self.0.with(|s| {
            s.calls.push(format!("disconnect {name}"));
            if s.leftover.as_deref() == Some(name.as_str()) {
                s.leftover = None;
            }
        });
    }
    #[zbus(property, name = "Peers")]
    fn peers(&self) -> Vec<OwnedObjectPath> {
        self.0.with(|s| {
            s.peers
                .iter()
                .filter(|p| p.heard)
                .map(|p| path(&format!("{DEV}/Peers/{}", p.hex())))
                .collect()
        })
    }
    #[zbus(property, name = "P2PDeviceConfig")]
    fn config(&self) -> HashMap<String, OwnedValue> {
        HashMap::new()
    }
    #[zbus(property, name = "P2PDeviceConfig")]
    fn set_config(&mut self, v: HashMap<String, OwnedValue>) {
        let mut keys: Vec<String> = v.keys().map(|k| format!("{k}={}", arg(&v, k))).collect();
        keys.sort();
        self.0.with(|s| {
            s.calls.push(format!("config {}", keys.join(" ")));
            for k in v.keys() {
                s.config.insert(k.clone(), arg(&v, k));
            }
        });
    }
}

struct WPeer(Arc<World>, usize);

impl WPeer {
    fn p(&self) -> Peer {
        self.0.with(|s| s.peers[self.1].clone())
    }
}

#[zbus::interface(name = "fi.w1.wpa_supplicant1.Peer")]
impl WPeer {
    #[zbus(property, name = "DeviceName")]
    fn device_name(&self) -> String {
        self.p().name
    }
    #[zbus(property, name = "Manufacturer")]
    fn manufacturer(&self) -> String {
        "Acme".into()
    }
    #[zbus(property, name = "ModelName")]
    fn model_name(&self) -> String {
        "TV".into()
    }
    #[zbus(property, name = "DeviceAddress")]
    fn device_address(&self) -> Vec<u8> {
        self.p().addr.to_vec()
    }
    #[zbus(property, name = "IEs")]
    fn ies(&self) -> Vec<u8> {
        let ours = self.0.with(|s| s.wfd_ies.clone());
        self.p().wpas_ies(&ours)
    }
    #[zbus(property, name = "PrimaryDeviceType")]
    fn primary_device_type(&self) -> Vec<u8> {
        match self.p().category {
            Some(c) => [&c.to_be_bytes()[..], &[0, 0x50, 0xf2, 4, 0, 1]].concat(),
            None => vec![0; 8],
        }
    }
    #[zbus(property, name = "VendorExtension")]
    fn vendor_extension(&self) -> Vec<Vec<u8>> {
        self.p().vendor_ext
    }
    #[zbus(property, name = "groupcapability")]
    fn group_capability(&self) -> u8 {
        matches!(self.p().tv, Tv::OwnGroup) as u8
    }
    #[zbus(property, name = "level")]
    fn level(&self) -> i32 {
        -55
    }
}

struct WGroup(Vec<u8>, u16);

#[zbus::interface(name = "fi.w1.wpa_supplicant1.Group")]
impl WGroup {
    #[zbus(property, name = "SSID")]
    fn ssid(&self) -> Vec<u8> {
        self.0.clone()
    }
    #[zbus(property, name = "Frequency")]
    fn frequency(&self) -> u16 {
        self.1
    }
}

// ---------- NetworkManager ----------

struct NRoot(Arc<World>);

#[zbus::interface(name = "org.freedesktop.NetworkManager")]
impl NRoot {
    #[zbus(name = "GetDevices")]
    fn get_devices(&self) -> Vec<OwnedObjectPath> {
        vec![
            path("/org/freedesktop/NetworkManager/Devices/1"),
            path(&self.0.with(|s| s.nm_dev.clone())),
        ]
    }

    #[zbus(name = "AddAndActivateConnection2")]
    fn add_and_activate_connection2(
        &self,
        settings: HashMap<String, HashMap<String, OwnedValue>>,
        device: OwnedObjectPath,
        _specific: OwnedObjectPath,
        opts: HashMap<String, OwnedValue>,
    ) -> Result<
        (
            OwnedObjectPath,
            OwnedObjectPath,
            HashMap<String, OwnedValue>,
        ),
        NmRoot,
    > {
        let id = arg(&settings["connection"], "id");
        // NetworkManager's own refusals (nm-manager.c): a device it does not have, and one that is not ready (its
        // wpa_supplicant away), or goes away as the activation starts.
        let moved = self.0.with(|s| {
            (!s.moves.is_empty()).then(|| {
                let to = s.moves.remove(0);
                s.nm_dev = to.to_string();
                to
            })
        });
        if let Some(to) = moved {
            let w = self.0.clone();
            tokio::spawn(async move { w.recreate_nm_device(to, 30).await });
        }
        let (current, refused) = self.0.with(|s| {
            s.activated_on.push(device.to_string());
            let refused = if s.dev_state < 30 {
                Some(None)
            } else if !s.refuse_activations.is_empty() {
                Some(Some(s.refuse_activations.remove(0)))
            } else {
                None
            };
            (s.nm_dev.clone(), refused)
        });
        if device.as_str() != current {
            self.0.note(format!(
                "nm activate refused: no device {}",
                device.as_str()
            ));
            return Err(NmRoot::UnknownDevice(
                "No device found for the requested iface.".into(),
            ));
        }
        if let Some(anew) = refused {
            self.0
                .note(format!("nm activate refused: {id}: device not available"));
            if let Some(to) = anew {
                self.0.supplicant_restarts(
                    to,
                    Duration::from_millis(150),
                    Duration::from_millis(150),
                );
            }
            return Err(NmRoot::UnknownConnection(format!(
                "Connection '{id}' is not available on device p2p-dev-wlan0 because device is not available"
            )));
        }
        let p2p = &settings["wifi-p2p"];
        let peer = arg(p2p, "peer");
        let ours: Vec<u8> = match p2p.get("wfd-ies").map(|v| &**v) {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|b| match b {
                    Value::U8(b) => Some(*b),
                    _ => None,
                })
                .collect(),
            _ => Vec::new(),
        };
        let ies: String = ours.iter().map(|b| format!("{b:02x}")).collect();
        let gives_up = self.0.with(|s| {
            // Stage 2: NetworkManager gives wpa_supplicant our WFD IE before it looks for the peer and negotiates.
            s.nm_probed = !ours.is_empty();
            s.nm_wfd_ies = ours;
            s.calls.push(format!(
                "nm activate {} peer={peer} wfd-ies={ies} {} {} ipv4={}",
                arg(&settings["connection"], "id"),
                arg(&opts, "persist"),
                arg(&opts, "bind-activation"),
                arg(&settings["ipv4"], "method")
            ));
            s.active = Some(1);
            s.active_looked_at = false;
            s.dev_state = 40;
            s.nm_gives_up
        });
        let w = self.0.clone();
        tokio::spawn(async move {
            // Its own search for the peer, then its request: intent 7, never a join.
            tokio::time::sleep(Duration::from_millis(60)).await;
            match w.peer(&peer) {
                Some(p) => {
                    w.with(|s| s.dev_state = 50);
                    w.connect("nm", p, false, 7, None);
                }
                None => {
                    w.with(|s| (s.active, s.dev_state, s.dev_reason) = (Some(4), 120, 67));
                    return;
                }
            }
            tokio::time::sleep(gives_up).await;
            w.with(|s| {
                if s.active == Some(1) {
                    (s.active, s.dev_state, s.dev_reason) = (Some(4), 120, 11);
                    s.generation += 1;
                }
            });
        });
        Ok((
            path("/org/freedesktop/NetworkManager/Settings/7"),
            path(NM_ACTIVE),
            HashMap::new(),
        ))
    }

    #[zbus(name = "DeactivateConnection")]
    fn deactivate_connection(&self, active: OwnedObjectPath) {
        self.0.with(|s| {
            s.calls.push(format!("nm deactivate {}", active.as_str()));
            if active.as_str() == NM_ACTIVE {
                (s.active, s.dev_state, s.ip4, s.dhcp, s.owner) = (Some(4), 30, None, None, None);
                s.iface.clear();
                s.generation += 1;
            } else {
                let n: usize = active.as_str().rsplit('/').next().unwrap().parse().unwrap();
                s.old[n - 100].1 = "gone".into();
            }
        });
    }

    #[zbus(property, name = "ActiveConnections")]
    fn active_connections(&self) -> Vec<OwnedObjectPath> {
        self.0.with(|s| {
            let mut v: Vec<OwnedObjectPath> = s
                .old
                .iter()
                .enumerate()
                .filter(|(_, o)| o.1 != "gone")
                .map(|(i, _)| {
                    path(&format!(
                        "/org/freedesktop/NetworkManager/ActiveConnection/{}",
                        100 + i
                    ))
                })
                .collect();
            if matches!(s.active, Some(1) | Some(2)) {
                v.push(path(NM_ACTIVE));
            }
            v
        })
    }
}

struct NDev(Arc<World>, bool);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device")]
impl NDev {
    #[zbus(property, name = "DeviceType")]
    fn device_type(&self) -> u32 {
        if self.1 {
            30
        } else {
            2
        }
    }
    #[zbus(property, name = "Interface")]
    fn interface(&self) -> String {
        if self.1 {
            "p2p-dev-wlan0".into()
        } else {
            "wlan0".into()
        }
    }
    #[zbus(property, name = "Driver")]
    fn driver(&self) -> String {
        "iwlwifi".into()
    }
    #[zbus(property, name = "State")]
    fn state(&self) -> u32 {
        if self.1 {
            self.0.with(|s| s.dev_state)
        } else {
            100
        }
    }
    #[zbus(property, name = "StateReason")]
    fn state_reason(&self) -> (u32, u32) {
        self.0.with(|s| (s.dev_state, s.dev_reason))
    }
    #[zbus(property, name = "IpInterface")]
    fn ip_interface(&self) -> String {
        self.0.with(|s| s.iface.clone())
    }
    #[zbus(property, name = "Ip4Config")]
    fn ip4_config(&self) -> OwnedObjectPath {
        path(if self.0.with(|s| s.ip4.is_some()) {
            IP4
        } else {
            "/"
        })
    }
    #[zbus(property, name = "Dhcp4Config")]
    fn dhcp4_config(&self) -> OwnedObjectPath {
        path(if self.0.with(|s| s.dhcp.is_some()) {
            DHCP4
        } else {
            "/"
        })
    }
    #[zbus(name = "Reapply")]
    fn reapply(
        &self,
        settings: HashMap<String, HashMap<String, OwnedValue>>,
        _version: u64,
        _flags: u32,
    ) {
        let ipv4 = &settings["ipv4"];
        let addr = match ipv4.get("address-data").map(|v| &**v) {
            Some(Value::Array(a)) => a
                .iter()
                .find_map(|d| {
                    crate::p2p::bus::dict(d)
                        .get("address")
                        .and_then(|v| crate::p2p::bus::string(v))
                })
                .unwrap_or_default(),
            _ => String::new(),
        };
        self.0.with(|s| {
            s.calls
                .push(format!("nm reapply ipv4={} {addr}", arg(ipv4, "method")));
            s.ip4 = addr.parse().ok().map(|a| (a, 24));
        });
    }
}

struct NP2p(Arc<World>);

/// NetworkManager's own error for a key its `StartFind` does not know (NetworkManager 1.56 says
/// `org.freedesktop.NetworkManager.Device.InvalidArgument: Unsupported options key "discovery-type"`).
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager.Device")]
enum NmDevice {
    #[zbus(error)]
    ZBus(zbus::Error),
    InvalidArgument(String),
    /// The device has no wpa_supplicant to ask now (NetworkManager 1.4x says
    /// `org.freedesktop.NetworkManager.Device.NotActive: WPA Supplicant management interface is currently unavailable.`).
    NotActive(String),
}

/// NetworkManager's own errors for an activation it cannot start.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.NetworkManager")]
enum NmRoot {
    #[zbus(error)]
    ZBus(zbus::Error),
    UnknownConnection(String),
    UnknownDevice(String),
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.Device.WifiP2P")]
impl NP2p {
    #[zbus(name = "StartFind")]
    fn start_find(&self, opts: HashMap<String, OwnedValue>) -> Result<(), NmDevice> {
        if self.0.with(|s| s.dev_state < 30) {
            self.0.note("nm find not active".into());
            return Err(NmDevice::NotActive(
                "WPA Supplicant management interface is currently unavailable.".into(),
            ));
        }
        let mut keys: Vec<&String> = opts.keys().filter(|k| *k != "timeout").collect();
        keys.sort();
        let takes = self.0.with(|s| s.nm_options);
        // NetworkManager before MR !2489 knows `timeout` alone (nm-device-wifi-p2p.c).
        if let (Some(k), false) = (keys.first(), takes) {
            self.0.note(format!("nm find refused {k}"));
            return Err(NmDevice::InvalidArgument(format!(
                "Unsupported options key \"{k}\""
            )));
        }
        let wfd = opts.contains_key("wfd-ies");
        let how = match arg(&opts, "discovery-type").as_str() {
            "-" => String::new(),
            t => format!(" {t}"),
        };
        self.0.with(|s| {
            s.nm_probed = wfd;
            s.calls.push(format!(
                "nm find {}s{}{how}",
                arg(&opts, "timeout"),
                if wfd { " wfd-ies" } else { "" }
            ));
        });
        self.0.searching();
        Ok(())
    }
    #[zbus(name = "StopFind")]
    fn stop_find(&self) {
        self.0.with(|s| {
            s.finding = false;
            s.nm_probed = s.active.is_some_and(|a| a == 1 || a == 2) && !s.nm_wfd_ies.is_empty();
            s.calls.push("nm stop find".into());
        });
    }
    #[zbus(property, name = "Peers")]
    fn peers(&self) -> Vec<OwnedObjectPath> {
        self.0.with(|s| {
            s.peers
                .iter()
                .enumerate()
                .filter(|(_, p)| p.heard)
                .map(|(i, _)| path(&format!("/org/freedesktop/NetworkManager/WifiP2PPeer/{i}")))
                .collect()
        })
    }
}

struct NPeer(Arc<World>, usize);

impl NPeer {
    fn p(&self) -> Peer {
        self.0.with(|s| s.peers[self.1].clone())
    }
}

#[zbus::interface(name = "org.freedesktop.NetworkManager.WifiP2PPeer")]
impl NPeer {
    #[zbus(property, name = "Name")]
    fn name(&self) -> String {
        self.p().name
    }
    #[zbus(property, name = "Manufacturer")]
    fn manufacturer(&self) -> String {
        "Acme".into()
    }
    #[zbus(property, name = "Model")]
    fn model(&self) -> String {
        "TV".into()
    }
    #[zbus(property, name = "HwAddress")]
    fn hw_address(&self) -> String {
        self.p().mac().to_uppercase()
    }
    #[zbus(property, name = "WfdIEs")]
    fn wfd_ies(&self) -> Vec<u8> {
        let probed = self.0.with(|s| s.nm_probed);
        self.p().nm_shown(probed)
    }
    #[zbus(property, name = "Strength")]
    fn strength(&self) -> u8 {
        let _ = &self.0;
        90
    }
}

struct NActive(Arc<World>, Option<(String, String)>);

#[zbus::interface(name = "org.freedesktop.NetworkManager.Connection.Active")]
impl NActive {
    #[zbus(property, name = "State")]
    fn state(&self) -> fdo::Result<u32> {
        match &self.1 {
            Some(_) => Ok(2),
            None => self
                .0
                .with(|s| {
                    s.active_looked_at = true;
                    s.active
                })
                .ok_or_else(|| fdo::Error::UnknownObject("gone".into())),
        }
    }
    #[zbus(property, name = "Id")]
    fn id(&self) -> String {
        self.1
            .as_ref()
            .map(|o| o.0.clone())
            .unwrap_or_else(|| "Luch Miracast: TV".into())
    }
    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        self.1
            .as_ref()
            .map(|o| o.1.clone())
            .unwrap_or_else(|| "wifi-p2p".into())
    }
}

struct NIp4(Arc<World>);

#[zbus::interface(name = "org.freedesktop.NetworkManager.IP4Config")]
impl NIp4 {
    #[zbus(property, name = "AddressData")]
    fn address_data(&self) -> Vec<HashMap<String, OwnedValue>> {
        self.0
            .with(|s| s.ip4)
            .map(|(a, p)| {
                vec![HashMap::from([
                    ("address".to_string(), ov(Value::from(a.to_string()))),
                    ("prefix".to_string(), ov(Value::from(p as u32))),
                ])]
            })
            .unwrap_or_default()
    }
}

struct NDhcp4(Arc<World>);

#[zbus::interface(name = "org.freedesktop.NetworkManager.DHCP4Config")]
impl NDhcp4 {
    #[zbus(property, name = "Options")]
    fn options(&self) -> HashMap<String, OwnedValue> {
        self.0
            .with(|s| s.dhcp.clone())
            .unwrap_or_default()
            .into_iter()
            .map(|(k, v)| (k, ov(Value::from(v))))
            .collect()
    }
}
