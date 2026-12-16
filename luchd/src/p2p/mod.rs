//! Wi-Fi Direct (P2P) for Miracast TVs and other Wi-Fi Display sinks (docs/wifi-direct.md): finding them with
//! their WFD IEs, making a group with one (GO negotiation, or joining the group it keeps), and saying where the
//! group stands: up, on which interface, our address and the TV's. Miracast's RTSP session runs on top of that.
//!
//! Two services do it together. wpa_supplicant (wpas.rs) is asked directly for what only it can do: our WFD IE before
//! the first search, the group owner intent, the channel, fresh peer IEs, joining a TV's own group. NetworkManager
//! (nm.rs) makes every group a connection of its own, because only it may give the group's interface an address
//! without root: DHCP from the TV, or its "shared" method when we own the group. When wpa_supplicant's D-Bus is
//! closed to us (its usual policy is root only), NetworkManager alone does all of it, with its fixed choices.
//!
//! Nothing here starts by itself: a search takes the radio off its channel for a moment, and a group may take the
//! computer off its Wi-Fi network. Searches run when asked, or in short bursts while a person is choosing a screen
//! (scout.rs, by luch-proto's schedule); peers come by the services' signals and are read again when they change.

pub mod beacons;
pub mod bus;
pub mod channel;
pub mod nm;
pub mod probe;
pub mod scout;
pub mod session;
pub mod sightings;
pub mod wfd;
pub mod wpas;

#[cfg(test)]
pub(crate) mod fake;
#[cfg(test)]
pub(crate) mod session_tests;
#[cfg(test)]
pub(crate) mod tests;

use std::{collections::HashMap, net::Ipv4Addr, path::PathBuf, sync::Mutex, time::Duration};

use futures_util::{Future, StreamExt};
pub use luch_proto::scout::Discovery;
use serde_json::{json, Value};
use tokio::time::Instant;
use zbus::Connection;

use bus::Bus;
use channel::{Concurrency, Phy, Pick};
use nm::NmP2p;
use probe::Caps;
use wpas::{Event, Wpas};

/// A Wi-Fi Display sink heard over Wi-Fi Direct.
#[derive(Clone, Debug, PartialEq)]
pub struct Sink {
    /// Its Wi-Fi Direct device address ("aa:bb:cc:dd:ee:ff"): what a connection names.
    pub addr: String,
    pub name: String,
    /// Manufacturer and model, when it says.
    pub model: String,
    pub wfd: wfd::Info,
    /// It runs a group of its own all the time (a Roku): it is joined, not negotiated with.
    pub owner: bool,
    /// Signal strength, 0-100.
    pub signal: Option<u8>,
    /// Its object in the service that heard it.
    pub path: String,
    /// It answered without a WFD IE: maybe a screen (`wfd::Listing::Possible`); `wfd` is then a guess (a sink on
    /// the default port).
    pub possible: bool,
    /// How it was heard: `HEARD_P2P` (a search) or `HEARD_BEACON` (a group owner's beacon in the Wi-Fi scan).
    pub heard: &'static str,
    /// An MS-MICE sink's host name and addresses from its WSC vendor extension.
    pub mice: Option<wfd::Mice>,
}

pub const HEARD_P2P: &str = "p2p";
pub const HEARD_BEACON: &str = "beacon";

impl Sink {
    pub fn to_json(&self) -> Value {
        json!({"addr": self.addr, "name": self.name, "model": self.model, "role": self.wfd.role.as_str(),
               "available": self.wfd.available, "rtsp_port": self.wfd.rtsp_port, "max_mbps": self.wfd.max_mbps,
               "hdcp": self.wfd.hdcp, "uibc": self.wfd.uibc(), "owner": self.owner, "signal": self.signal,
               "possible": self.possible, "heard": self.heard,
               "mice": self.mice.as_ref().map(|m| json!({"host": m.host,
                   "ips": m.ips.iter().map(|i| i.to_string()).collect::<Vec<_>>()}))})
    }
}

/// What a peer without a WFD IE is taken to be until it says: a primary sink on the default port.
pub fn guessed() -> wfd::Info {
    wfd::Info {
        role: wfd::Role::PrimarySink,
        available: true,
        rtsp_port: wfd::RTSP_PORT,
        max_mbps: 0,
        hdcp: false,
        coupled_by_source: false,
        coupled_by_sink: false,
        prefers_tdls: false,
        coupled: None,
        bssid: None,
        local_ip: None,
        ext: None,
        r2: None,
    }
}

/// How one search goes: how long, how (a full scan first, or the social channels alone), who hears each peer as it
/// comes, and what ends it sooner (a picker closing: `true`).
pub struct Search<'a> {
    pub within: Duration,
    pub how: Discovery,
    pub heard: &'a (dyn Fn(&Sink) + Send + Sync),
    pub stop: Option<tokio::sync::watch::Receiver<bool>>,
}

impl Search<'_> {
    pub fn plain(within: Duration) -> Search<'static> {
        Search {
            within,
            how: Discovery::Full,
            heard: &|_| {},
            stop: None,
        }
    }
}

/// A search's peers as they come: those listed when it starts, then each one the service's signals name (added, or
/// its properties changed: read again), until `within`, `stop`, or the one `want`ed is heard. Gone ones are dropped.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn gather<F, Fut>(
    first: Vec<String>,
    mut device: zbus::MessageStream,
    mut changed: zbus::MessageStream,
    read: F,
    within: Duration,
    want: Option<&str>,
    heard: &(dyn Fn(&Sink) + Send + Sync),
    mut stop: Option<tokio::sync::watch::Receiver<bool>>,
) -> Vec<Sink>
where
    F: Fn(String) -> Fut,
    Fut: Future<Output = Option<Sink>>,
{
    let until = Instant::now() + within;
    let mut seen: HashMap<String, Sink> = HashMap::new();
    let note = |seen: &mut HashMap<String, Sink>, path: String, s: Option<Sink>| match s {
        Some(s) => {
            if seen.get(&path) != Some(&s) {
                heard(&s);
                seen.insert(path, s);
            }
        }
        None => {
            seen.remove(&path);
        }
    };
    let got =
        |seen: &HashMap<String, Sink>| want.is_some_and(|w| seen.values().any(|s| s.addr == w));
    for p in first {
        let s = read(p.clone()).await;
        note(&mut seen, p, s);
    }
    let (mut device_ended, mut changed_ended) = (false, false);
    while !got(&seen) {
        let stopped = async {
            match stop.as_mut() {
                Some(r) => {
                    while !*r.borrow_and_update() {
                        if r.changed().await.is_err() {
                            std::future::pending::<()>().await;
                        }
                    }
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            m = device.next(), if !device_ended => {
                // The bus went away mid-search: what was heard so far, by the end of the search, without spinning.
                let Some(m) = m else { device_ended = true; continue };
                let Ok(m) = m else { continue };
                let Ok(p) = m.body().deserialize::<zbus::zvariant::OwnedObjectPath>() else { continue };
                let p = p.to_string();
                match m.header().member().map(|m| m.to_string()).as_deref() {
                    Some("PeerAdded" | "DeviceFound") => {
                        let s = read(p.clone()).await;
                        note(&mut seen, p, s);
                    }
                    Some("PeerRemoved" | "DeviceLost") => {
                        seen.remove(&p);
                    }
                    _ => {}
                }
            }
            m = changed.next(), if !changed_ended => {
                let Some(m) = m else { changed_ended = true; continue };
                let Ok(m) = m else { continue };
                let Some(p) = m.header().path().map(|p| p.to_string()) else { continue };
                let s = read(p.clone()).await;
                note(&mut seen, p, s);
            }
            _ = tokio::time::sleep_until(until) => break,
            _ = stopped => break,
        }
    }
    let mut v: Vec<Sink> = seen.into_values().collect();
    v.sort_by(|a, b| (&a.name, &a.addr).cmp(&(&b.name, &b.addr)));
    v
}

/// Who owns the group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// We do: the TV is our client, NetworkManager serves it DHCP.
    Owner,
    /// The TV does, and gave us an address.
    Client,
}

/// What wpa_supplicant says of a group that started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Started {
    pub role: Role,
    pub iface: Option<String>,
    pub ssid: Option<String>,
    pub freq: Option<u32>,
    /// Addresses handed out in the handshake (the P2P IP allocation some TVs do instead of DHCP).
    pub ours: Option<(Ipv4Addr, u8)>,
    pub go: Option<Ipv4Addr>,
}

/// How a connection goes, for the person: each step once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// GO negotiation with the TV.
    Negotiating,
    /// Joining the group the TV keeps.
    Joining,
    /// Nothing yet: a TV that asks shows its "Allow?" now.
    Waiting,
    /// The TV said "not now": its person is being asked. Not retried, only waited for.
    Asking,
    /// The group is up; addresses.
    Addressing,
    /// NetworkManager's Wi-Fi Direct device is not ready (wpa_supplicant restarting, the Wi-Fi reconnecting): waited
    /// for, before the connection is asked for or once more after it was refused for it.
    Preparing,
}

impl Step {
    pub fn as_str(self) -> &'static str {
        match self {
            Step::Negotiating => "negotiating",
            Step::Joining => "joining",
            Step::Waiting => "waiting",
            Step::Asking => "asking",
            Step::Addressing => "addressing",
            Step::Preparing => "preparing",
        }
    }
}

/// What a connection is for.
#[derive(Clone, Debug)]
pub struct Want {
    /// The name the TV shows for this computer.
    pub name: String,
    /// Where our RTSP server listens (put in our WFD IE).
    pub rtsp_port: u16,
    /// How long the TV (and its person) may take.
    pub within: Duration,
    /// Which try this is (0 the first): a later one may ask for the other role (`plan`).
    pub attempt: u8,
    /// wpa_supplicant refused the channel picked ("unsupported channel": an Intel radio on a 5 GHz network refuses
    /// a group of its own there, LUCH-9M): no channel is asked for and the TV owns the group, on one it can.
    pub any_channel: bool,
}

/// A group with a TV that is up.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub sink: Sink,
    /// The group's network interface (`p2p-wlan0-0`): bind to it.
    pub iface: String,
    pub role: Role,
    pub ours: Ipv4Addr,
    pub prefix: u8,
    /// The TV's address: known at once when it owns the group; as owner, see `P2p::peer`.
    pub peer: Option<Ipv4Addr>,
    pub freq: Option<u32>,
    pub ssid: Option<String>,
    /// "wpa_supplicant+NetworkManager" or "NetworkManager".
    pub how: &'static str,
    /// NetworkManager's activation, to end it.
    active: String,
}

impl Link {
    pub fn to_json(&self) -> Value {
        json!({"sink": self.sink.to_json(), "iface": self.iface,
               "role": if self.role == Role::Owner { "owner" } else { "client" },
               "ours": self.ours.to_string(), "prefix": self.prefix, "peer": self.peer.map(|p| p.to_string()),
               "freq": self.freq, "ssid": self.ssid, "how": self.how})
    }
}

/// Where the services are. The real ones on the system bus; tests name fakes on a private bus, give the radio
/// instead of running `iw`, and put the group on a loopback subnet of their own.
#[derive(Clone, Debug)]
pub struct Names {
    pub nm: String,
    pub wpas: String,
    pub phy: Option<Phy>,
    /// The Wi-Fi network's frequency (MHz), when connected.
    pub sta: Option<u32>,
    pub arp: PathBuf,
    /// Our address when we own the group (`nm::OWNER_ADDRESS`); the group's subnet is its /24.
    pub owner: Ipv4Addr,
    /// How long NetworkManager's Wi-Fi Direct device is waited for when it is not ready (wpa_supplicant restarting).
    pub ready_within: Duration,
}

impl Default for Names {
    fn default() -> Names {
        Names {
            nm: nm::NAME.into(),
            wpas: wpas::NAME.into(),
            phy: None,
            sta: None,
            arp: "/proc/net/arp".into(),
            owner: nm::OWNER_ADDRESS,
            ready_within: Duration::from_secs(30),
        }
    }
}

impl Names {
    pub fn real(&self) -> bool {
        self.nm == nm::NAME
    }
}

/// Our connections' names in NetworkManager: what a cleanup takes back.
pub const LABEL: &str = "Luch Miracast: ";
/// wpa_supplicant connects only to peers it heard lately: a short search for the one chosen first.
const FIND_AGAIN: Duration = Duration::from_secs(10);
/// When to say that the TV may be asking its person.
const SAY_WAITING: Duration = Duration::from_secs(3);
/// DHCP, or NetworkManager's shared method.
const ADDRESS_WITHIN: Duration = Duration::from_secs(20);
const POLL: Duration = Duration::from_millis(200);
/// How long wpa_supplicant's GroupStarted, sent before NetworkManager activates the group, is waited for once it has.
const STARTED_AFTER: Duration = Duration::from_secs(1);
/// The group owner intent for a group we want to own (not 15: a TV at 15 would make both fail).
const OWN: u8 = 14;
/// GO intent that leaves the group to the TV.
const LEAVE: u8 = 0;

/// The GO intent of a try (`attempt`, 0 the first). On the Wi-Fi network's own channel this computer owns the group
/// (one channel, no switching), the TV only on the last try. Off it, owning means a second channel, which some
/// adapters make badly (a group on 2.4 GHz beside a 5 GHz network formed one try in three): the TV is asked to own
/// it first, NetworkManager's own intent next.
pub fn intent_for(own_channel: bool, attempt: u8) -> u8 {
    match (own_channel, attempt) {
        (true, 0 | 1) => OWN,
        (true, _) => LEAVE,
        (false, 1) => nm::INTENT,
        (false, _) => LEAVE,
    }
}

/// The group up now, if any: the radio has room for one.
static UP: Mutex<Option<String>> = Mutex::new(None);

/// The interface of the group up now.
pub fn busy() -> Option<String> {
    UP.lock().unwrap().clone()
}

/// A test that failed with its group up leaves it here (nobody closed the link): the next test on the radio
/// starts without it (tests.rs, `radio`).
#[cfg(test)]
pub(crate) fn forget_group() {
    *UP.lock().unwrap() = None;
}

/// How a connection is made.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub join: bool,
    pub intent: u8,
    pub channel: Pick,
}

/// Wi-Fi Direct on this computer.
pub struct P2p {
    pub caps: Caps,
    /// The Wi-Fi interface (its scan results hold group owners' beacons).
    pub wifi: Option<String>,
    wpas: Option<Wpas>,
    nm: Option<NmP2p>,
    phy: Option<Phy>,
    sta: Option<u32>,
    arp: PathBuf,
    owner: Ipv4Addr,
    ready_within: Duration,
}

impl P2p {
    /// What this computer can do; Err with the reasons when it cannot even search.
    pub async fn open(sys: &Connection, names: &Names) -> Result<P2p, Caps> {
        let facts = probe::facts(sys, names).await;
        let mut caps = probe::verdict(&facts);
        if caps.find.is_none() {
            return Err(caps);
        }
        let nm = facts
            .nm
            .as_ref()
            .and_then(|n| n.p2p.clone())
            .map(|dev| NmP2p {
                bus: Bus::new(sys, &names.nm),
                dev,
            });
        let wifi = facts
            .nm
            .as_ref()
            .and_then(|n| n.wifi.first().map(|w| w.0.clone()));
        let wpas = match caps.find {
            Some("wpa_supplicant") => {
                match Wpas::open(Bus::new(sys, &names.wpas), wifi.as_deref()).await {
                    Ok(w) => Some(w),
                    Err(e) => {
                        caps.hints.push(e);
                        caps.find = nm.as_ref().map(|_| "NetworkManager");
                        caps.connect = caps.find;
                        None
                    }
                }
            }
            _ => None,
        };
        if caps.find.is_none() {
            return Err(caps);
        }
        Ok(P2p {
            caps,
            wifi,
            wpas,
            nm,
            phy: facts.phy,
            sta: facts.sta,
            arp: names.arp.clone(),
            owner: names.owner,
            ready_within: names.ready_within,
        })
    }

    /// The Miracast sinks heard within `within` (and the possible screens).
    pub async fn find(&self, within: Duration) -> Result<Vec<Sink>, String> {
        self.search(Search::plain(within)).await
    }

    /// One search, as `s` says. Through wpa_supplicant: our WFD IE first, so TVs that answer only sources answer
    /// it, and the listen phase on the Wi-Fi network's own channel when that is a social one. Through
    /// NetworkManager: our IE and the discovery type when it takes them (MR !2489).
    pub async fn search(&self, s: Search<'_>) -> Result<Vec<Sink>, String> {
        let ours = wfd::source(wfd::RTSP_PORT, MAX_MBPS);
        match (&self.wpas, &self.nm) {
            (Some(w), _) => {
                if let Err(e) = w.set_wfd_ies(&ours).await {
                    eprintln!("[luchd] p2p: our WFD IE not set: {e}");
                }
                if let Some(ch) = self.sta.and_then(channel::social) {
                    if let Err(e) = w.listen_on(ch).await {
                        eprintln!("[luchd] p2p: listen channel not set: {e}");
                    }
                }
                w.find(&s, None).await
            }
            (None, Some(n)) => {
                // Not asked blindly of a device that is not ready (it would say NotActive): waited for within the
                // search's own time, which a picker closing ends too.
                let mut s = s;
                let begun = Instant::now();
                // Said as NOT_READY first, NetworkManager's words after it (the background search logs them once; a
                // show that searched for its TV says only NOT_READY: session::sink_for).
                let plain = |e: String| {
                    if nm::unready(&e) && !e.starts_with(nm::NOT_READY) {
                        format!("{} ({e})", nm::NOT_READY)
                    } else {
                        e
                    }
                };
                let wait = n.ready(self.ready_within.min(s.within), &|_| {});
                let n = match s.stop.clone() {
                    // A stop whose sender went away ends nothing: only `true` does.
                    Some(mut stop) => tokio::select! {
                        n = wait => n.map_err(plain)?,
                        Ok(_) = stop.wait_for(|v| *v) => return Ok(Vec::new()),
                    },
                    None => wait.await.map_err(plain)?,
                };
                s.within = s
                    .within
                    .saturating_sub(begun.elapsed())
                    .max(Duration::from_secs(1));
                n.find(&s, None, &ours).await.map_err(plain)
            }
            (None, None) => Err(self.caps.why_not()),
        }
    }

    /// NetworkManager's Wi-Fi Direct device, once it is ready: waited for when it is not (`Step::Preparing` to
    /// `progress`), NOT_READY when it does not come. NetworkManager's own words go to the log.
    async fn nm_ready(
        &self,
        nm: &NmP2p,
        progress: &(dyn Fn(Step) + Send + Sync),
    ) -> Result<NmP2p, String> {
        nm.ready(self.ready_within, &|what| {
            eprintln!(
                "[luchd] p2p: NetworkManager's Wi-Fi Direct device is {what} (wpa_supplicant restarting, or the Wi-Fi \
                 reconnecting): waiting up to {} s for it",
                self.ready_within.as_secs()
            );
            progress(Step::Preparing);
        })
        .await
        .map_err(|e| {
            eprintln!("[luchd] p2p: {e}");
            nm::NOT_READY.to_string()
        })
    }

    /// Before a search for a TV to connect to: through NetworkManager alone its device must be ready, and is waited
    /// for (`Step::Preparing`) when it is not.
    pub async fn ready_to_search(
        &self,
        progress: &(dyn Fn(Step) + Send + Sync),
    ) -> Result<(), String> {
        match (&self.wpas, &self.nm) {
            (None, Some(n)) => self.nm_ready(n, progress).await.map(|_| ()),
            _ => Ok(()),
        }
    }

    /// What NetworkManager's search can take: whether it was refused `wfd-ies` and `discovery-type`.
    pub fn how(&self) -> String {
        match (&self.wpas, &self.nm) {
            (Some(_), _) => "wpa_supplicant".into(),
            (None, Some(n)) if n.takes_options() => "NetworkManager, options".into(),
            (None, Some(_)) => "NetworkManager".into(),
            _ => String::new(),
        }
    }

    /// How to connect to `sink`: join the group it keeps; otherwise own the group when that keeps the radio on one
    /// channel (the Wi-Fi network's), and leave it to the negotiation when it does not.
    pub fn plan(&self, sink: &Sink, want: &Want) -> Plan {
        if want.any_channel {
            return Plan {
                join: sink.owner,
                intent: LEAVE,
                channel: channel::Pick {
                    freq: None,
                    same: false,
                    why: "wpa_supplicant refused the channel picked: the TV chooses one".into(),
                },
            };
        }
        let attempt = want.attempt;
        let channel = channel::pick_go(self.sta, self.phy.as_ref());
        let keeps = self
            .phy
            .as_ref()
            .is_none_or(|p| p.concurrency() != Concurrency::Never);
        let intent = intent_for(channel.same && keeps, attempt);
        Plan {
            join: sink.owner,
            intent,
            channel,
        }
    }

    /// Makes a group with `sink` and waits until it has addresses. Steps go to `progress`. On failure nothing is
    /// left behind.
    pub async fn connect(
        &self,
        sink: &Sink,
        want: &Want,
        progress: &(dyn Fn(Step) + Send + Sync),
    ) -> Result<Link, String> {
        let nm = self.nm.as_ref().ok_or_else(|| {
            format!(
                "{}: NetworkManager's Wi-Fi Direct device is needed to give the group addresses",
                self.caps.why_not()
            )
        })?;
        if let Some(i) = busy() {
            return Err(format!(
                "a Wi-Fi Direct group is up already ({i}): this Wi-Fi has room for one"
            ));
        }
        // While wpa_supplicant restarts (the Wi-Fi reconnecting) the device is "unavailable" and NetworkManager
        // refuses any connection on it; then it makes the device anew, at another path.
        let nm = &self.nm_ready(nm, progress).await?;
        self.cleanup(true).await;
        let ies = wfd::source(want.rtsp_port, MAX_MBPS);
        let mut sink = sink.clone();
        let (plan, events) = match &self.wpas {
            Some(w) => {
                let plan = self.plan(&sink, want);
                if let Err(e) = w.set_wfd_ies(&ies).await {
                    eprintln!("[luchd] p2p: our WFD IE not set: {e}");
                }
                let oper = plan.channel.freq.and_then(channel::class_and_channel);
                if let Err(e) = w.configure(Some(&want.name), Some(plan.intent), oper).await {
                    eprintln!("[luchd] p2p: channel and intent not set: {e}");
                }
                eprintln!(
                    "[luchd] p2p: {} through {} (intent {}, {})",
                    sink.name, w.ifname, plan.intent, plan.channel.why
                );
                // Heard again: wpa_supplicant knows it, and what it says now.
                sink = w
                    .find(&Search::plain(FIND_AGAIN), Some(&sink.addr))
                    .await?
                    .into_iter()
                    .find(|s| s.addr == sink.addr)
                    .ok_or_else(|| format!("{} is not heard over Wi-Fi Direct now: is screen mirroring open on it?", sink.name))?;
                let plan = Plan {
                    join: sink.owner,
                    ..plan
                };
                (plan, Some(w.events().await?))
            }
            None => (
                Plan {
                    join: false,
                    intent: nm::INTENT,
                    channel: channel::pick_go(None, None),
                },
                None,
            ),
        };
        let asking = if plan.join {
            Step::Joining
        } else {
            Step::Negotiating
        };
        progress(asking);
        let label = format!("{LABEL}{}", sink.name);
        // The device may go away as the connection is asked for (the field's "Connection … is not available on device
        // p2p-dev-… because device is not available"): waited for, and asked once more.
        let again;
        let (nm, active) = match nm.activate(&label, &sink.addr, &ies).await {
            Ok((_, a)) => (nm, a),
            Err(e) if nm::unready(&e) => {
                eprintln!(
                    "[luchd] p2p: {e}: waiting for the Wi-Fi Direct device, then asking once more"
                );
                again = self.nm_ready(nm, progress).await?;
                progress(asking);
                match again.activate(&label, &sink.addr, &ies).await {
                    Ok((_, a)) => (&again, a),
                    Err(e) if nm::unready(&e) => {
                        eprintln!("[luchd] p2p: {e}");
                        return Err(nm::NOT_READY.into());
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(e) => return Err(e),
        };
        match self
            .bring_up(nm, &sink, want, &plan, &active, events, &ies, progress)
            .await
        {
            Ok(mut link) => {
                // A possible screen tells what it is once our IE reached it (NetworkManager set it for the
                // connection): read it again.
                if link.sink.possible {
                    let again = match &self.wpas {
                        Some(w) => w.sink(&link.sink.path).await,
                        None => nm.sink(&link.sink.path).await,
                    };
                    if let Some(s) = again.filter(|s| !s.possible) {
                        eprintln!(
                            "[luchd] p2p: {} says it is a {} now",
                            s.name,
                            s.wfd.role.as_str()
                        );
                        sightings::note(std::slice::from_ref(&s));
                        link.sink = s;
                    }
                }
                *UP.lock().unwrap() = Some(link.iface.clone());
                eprintln!("[luchd] p2p: up: {}", link.to_json());
                Ok(link)
            }
            Err(e) => {
                let _ = nm.deactivate(&active).await;
                Err(e)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn bring_up(
        &self,
        nm: &NmP2p,
        sink: &Sink,
        want: &Want,
        plan: &Plan,
        active: &str,
        mut events: Option<zbus::MessageStream>,
        ies: &[u8],
        progress: &(dyn Fn(Step) + Send + Sync),
    ) -> Result<Link, String> {
        let tv = sink.name.as_str();
        let begun = Instant::now();
        let until = begun + want.within;
        // NetworkManager always negotiates, with intent 7. To join, or to negotiate as we planned, ours replaces
        // its request once it has made it; the group that starts is still its connection.
        if let Some(w) = self
            .wpas
            .as_ref()
            .filter(|_| plan.join || plan.intent != nm::INTENT)
        {
            if !nm.wait_config(want.within).await {
                return Err(nm::failure(nm.device_state().await.1, tv));
            }
            w.cancel().await;
            w.connect(&sink.path, plan.join, plan.intent, plan.channel.freq)
                .await
                .map_err(|e| format!("wpa_supplicant would not connect to {tv}: {e}"))?;
        }
        let mut started: Option<Started> = None;
        let (mut asked, mut said_waiting) = (false, false);
        // The device's last reason other than none: by the time the connection is seen failed, the device may have
        // gone on to "disconnected" with none (a supplicant timeout read as "reason 0").
        let mut why = 0;
        loop {
            let next = async {
                match events.as_mut() {
                    Some(s) => s.next().await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                m = next => {
                    let Some(Ok(m)) = m else { events = None; continue };
                    match wpas::event(&m) {
                        Some(Event::Started(d)) => {
                            if let Some(w) = &self.wpas {
                                started = Some(w.started(&d).await);
                            }
                        }
                        // The TV asks its person: wait for the answer; asking again would show it twice.
                        Some(Event::Refused(1)) if !asked => {
                            asked = true;
                            progress(Step::Asking);
                        }
                        Some(Event::Refused(1)) => {}
                        Some(Event::Refused(s)) => return Err(wpas::refusal(s, tv)),
                        Some(Event::Formation(why)) => {
                            return Err(format!("the group with {tv} did not form ({why}): try again"));
                        }
                        None => {}
                    }
                }
                _ = tokio::time::sleep(POLL) => {
                    let state = nm.active_state(active).await;
                    let now = nm.device_state().await.1;
                    if now != 0 {
                        why = now;
                    }
                    match state {
                        Some(nm::ACTIVATED) => break,
                        Some(s) if s < 3 => {}
                        _ => return Err(nm::failure(why, tv)),
                    }
                    if !said_waiting && !asked && begun.elapsed() >= SAY_WAITING {
                        said_waiting = true;
                        progress(Step::Waiting);
                    }
                    if Instant::now() >= until {
                        return Err(format!(
                            "{tv} did not let this computer in within {} s: answer Allow on the TV, then try again",
                            want.within.as_secs()
                        ));
                    }
                }
            }
        }
        // wpa_supplicant says the group started before NetworkManager activates it, but its signal may not have been
        // read yet when the poll saw the activation (a busy computer): what it says of the group (its role, SSID and
        // channel) is waited for a little.
        if let (Some(w), Some(s), None) = (&self.wpas, events.as_mut(), &started) {
            let _ = tokio::time::timeout(STARTED_AFTER, async {
                while let Some(Ok(m)) = s.next().await {
                    if let Some(Event::Started(d)) = wpas::event(&m) {
                        started = Some(w.started(&d).await);
                        return;
                    }
                }
            })
            .await;
        }
        progress(Step::Addressing);
        let mut a = nm.addressing().await;
        let role = started
            .as_ref()
            .map(|s| s.role)
            .unwrap_or(if a.dhcp.is_some() {
                Role::Client
            } else {
                Role::Owner
            });
        let mut moved =
            role == Role::Client || a.ours.is_some_and(|(ip, _)| self.on_owner_subnet(ip));
        if !moved {
            if let Err(e) = nm
                .reapply_owner(&format!("{LABEL}{tv}"), &sink.addr, ies, self.owner)
                .await
            {
                eprintln!("[luchd] p2p: our address stays where NetworkManager put it: {e}");
                moved = true;
            }
        }
        let by = Instant::now() + ADDRESS_WITHIN;
        let (ours, prefix) = loop {
            if let Some((ip, p)) = a.ours.filter(|(ip, _)| moved || self.on_owner_subnet(*ip)) {
                break (ip, p);
            }
            if Instant::now() >= by {
                return Err(format!(
                    "the group with {tv} is up on {} but got no address in {} s: a firewall may block DHCP on p2p-* \
                     interfaces (docs/wifi-direct.md)",
                    if a.iface.is_empty() { "its interface" } else { &a.iface },
                    ADDRESS_WITHIN.as_secs()
                ));
            }
            tokio::time::sleep(POLL).await;
            a = nm.addressing().await;
        };
        let s = started.unwrap_or(Started {
            role,
            iface: None,
            ssid: None,
            freq: None,
            ours: None,
            go: None,
        });
        Ok(Link {
            sink: sink.clone(),
            iface: if a.iface.is_empty() {
                s.iface.unwrap_or_default()
            } else {
                a.iface.clone()
            },
            role,
            ours,
            prefix,
            peer: if role == Role::Client {
                s.go.or(a.server())
            } else {
                None
            },
            freq: s.freq,
            ssid: s.ssid,
            how: if self.wpas.is_some() {
                "wpa_supplicant+NetworkManager"
            } else {
                "NetworkManager"
            },
            active: active.to_string(),
        })
    }

    /// The TV's address when we own the group: the one it took from our DHCP, as the neighbour table shows it.
    pub async fn peer(&self, link: &Link, within: Duration) -> Option<Ipv4Addr> {
        if link.peer.is_some() {
            return link.peer;
        }
        let until = Instant::now() + within;
        loop {
            if let Some(ip) = std::fs::read_to_string(&self.arp)
                .ok()
                .and_then(|t| arp_peer(&t, &link.iface))
            {
                return Some(ip);
            }
            if Instant::now() >= until {
                return None;
            }
            tokio::time::sleep(POLL).await;
        }
    }

    /// Ends the group; says what it did.
    pub async fn close(&self, link: &Link) -> String {
        {
            let mut up = UP.lock().unwrap();
            if up.as_deref() == Some(link.iface.as_str()) {
                *up = None;
            }
        }
        match &self.nm {
            Some(n) => match n.deactivate(&link.active).await {
                Ok(()) => format!("left the Wi-Fi Direct group with {}", link.sink.name),
                Err(e) => format!("could not end the group with {} ({e})", link.sink.name),
            },
            None => "no NetworkManager to end the group".into(),
        }
    }

    /// Takes back what an earlier luchd left: our NetworkManager connections; with `others`, also group interfaces
    /// that nothing owns any more (a crashed tool's), which would keep the radio's only group slot. Their names.
    pub async fn cleanup(&self, others: bool) -> Vec<String> {
        let mut gone = Vec::new();
        let Some(n) = &self.nm else { return gone };
        for a in n.ours(LABEL).await {
            if n.deactivate(&a).await.is_ok() {
                gone.push(a);
            }
        }
        // None of our groups is up after this (a connection given up halfway leaves its mark otherwise).
        if !gone.is_empty() {
            *UP.lock().unwrap() = None;
        }
        if let (true, Some(w)) = (others, &self.wpas) {
            // A group NetworkManager knows belongs to someone; one it does not, to no one.
            if n.ours("").await.is_empty() {
                for (path, name) in w.groups().await {
                    if w.disconnect(&path).await.is_ok() {
                        eprintln!("[luchd] p2p: removed a leftover group, {name}");
                        gone.push(name);
                    }
                }
            }
        }
        gone
    }
}

/// What we say we take, in Mbps (advice to the TV only).
const MAX_MBPS: u16 = 200;

impl P2p {
    /// Whether `ip` is on the subnet every Miracast device expects (192.168.49.0/24).
    fn on_owner_subnet(&self, ip: Ipv4Addr) -> bool {
        ip.octets()[..3] == self.owner.octets()[..3]
    }
}

/// The first complete neighbour on `iface` in /proc/net/arp.
pub fn arp_peer(text: &str, iface: &str) -> Option<Ipv4Addr> {
    arp(text)
        .into_iter()
        .find(|(_, _, dev)| dev == iface)
        .map(|(ip, ..)| ip)
}

/// /proc/net/arp: (address, MAC, interface) of each complete entry.
pub fn arp(text: &str) -> Vec<(Ipv4Addr, String, String)> {
    text.lines()
        .skip(1)
        .filter_map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            let flags = u32::from_str_radix(f.get(2)?.trim_start_matches("0x"), 16).ok()?;
            if flags & 2 == 0 {
                return None;
            }
            Some((
                f.first()?.parse().ok()?,
                f.get(3)?.to_lowercase(),
                f.get(5)?.to_string(),
            ))
        })
        .collect()
}

/// The services a session uses: wpa_supplicant and NetworkManager on the system bus; in tests, the fakes a test put
/// in `TEST_SERVICES`.
pub async fn services() -> Result<(Connection, Names), String> {
    #[cfg(test)]
    if let Some(t) = TEST_SERVICES.lock().unwrap().clone() {
        return Ok(t);
    }
    let sys = Connection::system()
        .await
        .map_err(|e| format!("no system bus: {e}"))?;
    Ok((sys, Names::default()))
}

#[cfg(test)]
pub static TEST_SERVICES: Mutex<Option<(Connection, Names)>> = Mutex::new(None);

/// On the system bus: what this computer can do, and the sinks heard lately (`WifiDirect`).
pub async fn status() -> Value {
    let caps = match Connection::system().await {
        Ok(sys) => match P2p::open(&sys, &Names::default()).await {
            Ok(p) => p.caps,
            Err(c) => c,
        },
        Err(e) => Caps {
            reasons: vec![format!("no system bus: {e}")],
            ..Default::default()
        },
    };
    json!({"caps": caps.to_json(), "up": busy(),
           "sinks": sightings::fresh().iter().map(Sink::to_json).collect::<Vec<_>>(),
           "search": scout::get().map(|s| s.status())})
}

/// The find ladder's Wi-Fi Direct rung: Miracast TVs nearby, listed in their own rows. Through the scout when it
/// runs (one search on the radio at a time, counted by its schedule).
pub async fn discover(within: Duration) -> Result<String, String> {
    let sinks = match scout::get() {
        Some(s) => s.search_now(within).await?,
        None => {
            let sys = Connection::system().await.map_err(|e| e.to_string())?;
            let p = P2p::open(&sys, &Names::default())
                .await
                .map_err(|c| c.why_not())?;
            p.find(within).await?
        }
    };
    sightings::note(&sinks);
    let sinks: Vec<Sink> = sinks.into_iter().filter(|s| !s.possible).collect();
    Ok(match sinks.len() {
        0 => "no Miracast TV answered (is screen mirroring open on the TV?)".into(),
        _ => format!(
            "found {} over Wi-Fi Direct",
            sinks
                .iter()
                .map(|s| s.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}

/// The radio of the background search on the system's services: a search by `P2p::search`, and the group owners'
/// beacons the Wi-Fi's scan results hold (`beacons`).
pub struct SystemRadio;

impl scout::Radio for SystemRadio {
    fn burst(
        &self,
        within: Duration,
        how: Discovery,
        stop: tokio::sync::watch::Receiver<bool>,
        heard: std::sync::Arc<dyn Fn(&Sink) + Send + Sync>,
    ) -> futures_util::future::BoxFuture<'static, Result<Vec<Sink>, String>> {
        Box::pin(async move {
            let (sys, names) = services().await?;
            let p = P2p::open(&sys, &names).await.map_err(|c| c.why_not())?;
            let mut got = match &p.wifi {
                Some(w) => beacons::heard(w.clone()).await,
                None => Vec::new(),
            };
            for s in &got {
                heard(s);
            }
            let h = heard.clone();
            got.extend(
                p.search(Search {
                    within,
                    how,
                    heard: &move |s: &Sink| h(s),
                    stop: Some(stop),
                })
                .await?,
            );
            *HOW.lock().unwrap() = p.how();
            Ok(got)
        })
    }

    fn how(&self) -> String {
        HOW.lock().unwrap().clone()
    }
}

/// What the last search went through.
static HOW: Mutex<String> = Mutex::new(String::new());

/// At start: our groups left by a luchd that stopped without ending them.
pub async fn cleanup_after_restart() {
    let Ok(sys) = Connection::system().await else {
        return;
    };
    if let Ok(p) = P2p::open(&sys, &Names::default()).await {
        for g in p.cleanup(false).await {
            eprintln!("[luchd] p2p: ended a group left from before ({g})");
        }
    }
}

/// Before a direct connection (direct/mod.rs) takes the Wi-Fi to a TV's own network: not while a Miracast group
/// holds the radio, and not to a channel this Wi-Fi cannot use (said now, before leaving the network).
pub fn before_direct(freq: u32, phy: Option<&Phy>, busy: Option<&str>) -> Result<(), String> {
    if let Some(i) = busy {
        return Err(format!(
            "this computer's Wi-Fi is in a Miracast group now ({i}): stop showing there first"
        ));
    }
    if freq != 0 {
        channel::can_join(freq, phy).map_err(|e| format!("cannot join the TV's network: {e}"))?;
    }
    Ok(())
}

/// The same, reading the radio.
pub async fn check_direct(freq: u32) -> Result<(), String> {
    let phy = if freq != 0 {
        tokio::task::spawn_blocking(channel::read)
            .await
            .ok()
            .and_then(|r| r.0)
    } else {
        None
    };
    // A Miracast session over Wi-Fi Direct holds the radio from its first step, before its group is up.
    before_direct(freq, phy.as_ref(), busy().or_else(session::held).as_deref())
}
