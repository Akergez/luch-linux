//! NetworkManager's Wi-Fi Direct device (`org.freedesktop.NetworkManager.Device.WifiP2P`): searching, and the
//! connection that makes the group and gives it addresses. NetworkManager is the only part of the system that may
//! set an address on the group's interface for us (root, through polkit for the person at the computer): as a
//! client it asks the TV's DHCP, as the group owner it runs its own (the "shared" method, dnsmasq). So every group
//! goes through a NetworkManager connection, even one wpa_supplicant formed at our request (it adopts a group that
//! starts while it activates).
//!
//! What it does not let us choose: it negotiates with intent 7, never joins a running group, and gives up after
//! 45 s. wpas.rs does those.

use std::{
    collections::{HashMap, HashSet},
    net::Ipv4Addr,
    sync::Mutex,
    time::Duration,
};

use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};

use super::{
    bus::{self, field, Bus},
    gather, guessed, wfd, Search, Sink, HEARD_P2P,
};

pub const NAME: &str = "org.freedesktop.NetworkManager";
pub const ROOT: &str = "/org/freedesktop/NetworkManager";
const DEVICE: &str = "org.freedesktop.NetworkManager.Device";
const WIFI_P2P: &str = "org.freedesktop.NetworkManager.Device.WifiP2P";
const PEER: &str = "org.freedesktop.NetworkManager.WifiP2PPeer";
/// Where NetworkManager keeps its peers' objects.
const PEERS: &str = "/org/freedesktop/NetworkManager/WifiP2PPeer";
const ACTIVE: &str = "org.freedesktop.NetworkManager.Connection.Active";
const IP4: &str = "org.freedesktop.NetworkManager.IP4Config";
const DHCP4: &str = "org.freedesktop.NetworkManager.DHCP4Config";
const TYPE_WIFI: u32 = 2;
const TYPE_WIFI_P2P: u32 = 30;

/// The intent NetworkManager always negotiates with.
pub const INTENT: u8 = 7;
/// Device states: "config" is where it asks wpa_supplicant to connect; "activated" when the group has addresses.
pub const DEVICE_CONFIG: u32 = 50;
pub const ACTIVATED: u32 = 2;

/// The address a group owner takes: every Miracast device lives on 192.168.49.0/24 (Android's Wi-Fi Direct does),
/// and some TVs take part in RTSP on any other subnet and then never play.
pub const OWNER_ADDRESS: Ipv4Addr = Ipv4Addr::new(192, 168, 49, 1);

/// Device states below "disconnected": NetworkManager has no wpa_supplicant to ask for this device now (it restarts,
/// or the Wi-Fi reconnects); it says "unavailable", or drops the device and makes it anew, "unmanaged" at first.
pub const UNMANAGED: u32 = 10;
pub const UNAVAILABLE: u32 = 20;
pub const DISCONNECTED: u32 = 30;
/// Why a show or a search over Wi-Fi Direct cannot start now, for the person (front-ends tell it in their language:
/// plain.js `p2pNotReady`, luch-gui's `p2p-not-ready`). NetworkManager's own words go to the log.
pub const NOT_READY: &str =
    "Wi-Fi Direct on this computer isn't ready (its Wi-Fi is reconnecting). Try again in a moment.";
/// How often the device is looked at while it is waited for, besides NetworkManager's signals.
const READY_POLL: Duration = Duration::from_millis(500);

/// Whether NetworkManager failed a call because its Wi-Fi Direct device is not ready: a search
/// (`Device.NotActive: WPA Supplicant management interface is currently unavailable.`), an activation
/// (`UnknownConnection: Connection '…' is not available on device p2p-dev-… because device is not available`), or our
/// own wait for it; also a device made anew under the call (`UnknownDevice`: the path named is gone) or not managed
/// yet ("device is strictly unmanaged").
pub fn unready(e: &str) -> bool {
    e.starts_with(NOT_READY)
        || e.contains("NetworkManager.Device.NotActive")
        || e.contains("NetworkManager.UnknownDevice")
        || (e.contains("UnknownConnection")
            && (e.contains("device is not available")
                || e.contains("device is strictly unmanaged")))
}

const POLL: Duration = Duration::from_millis(250);

/// NetworkManagers (by bus name) that refused `StartFind`'s options: asked with `timeout` alone from then on, until
/// luchd restarts.
static NO_OPTIONS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

/// The Wi-Fi devices NetworkManager has, and its Wi-Fi Direct device.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// (interface, driver) of each Wi-Fi device.
    pub wifi: Vec<(String, String)>,
    pub p2p: Option<String>,
}

pub async fn facts(b: &Bus) -> Result<Facts, String> {
    let devices: Vec<OwnedObjectPath> = b
        .call(ROOT, NAME, "GetDevices", &())
        .await?
        .body()
        .deserialize()
        .map_err(|e| e.to_string())?;
    let mut f = Facts::default();
    for d in devices {
        let d = d.as_str();
        let s = |name: &'static str| async move { b.get(d, DEVICE, name).await.ok() };
        match s("DeviceType").await.and_then(|v| bus::uint(&v)) {
            Some(TYPE_WIFI) => f.wifi.push((
                s("Interface")
                    .await
                    .and_then(|v| bus::string(&v))
                    .unwrap_or_default(),
                s("Driver")
                    .await
                    .and_then(|v| bus::string(&v))
                    .unwrap_or_default(),
            )),
            Some(TYPE_WIFI_P2P) => f.p2p = Some(d.to_string()),
            _ => {}
        }
    }
    Ok(f)
}

/// Where the group's addresses stand.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Addressing {
    pub iface: String,
    pub ours: Option<(Ipv4Addr, u8)>,
    /// The DHCP lease's options when we are a client of the TV's DHCP.
    pub dhcp: Option<HashMap<String, String>>,
}

impl Addressing {
    /// The TV's address when it is the group owner: its DHCP server.
    pub fn server(&self) -> Option<Ipv4Addr> {
        let d = self.dhcp.as_ref()?;
        ["dhcp_server_identifier", "routers"]
            .iter()
            .find_map(|k| d.get(*k)?.split_whitespace().next()?.parse().ok())
    }
}

#[derive(Clone)]
pub struct NmP2p {
    pub bus: Bus,
    pub dev: String,
}

/// The connection we ask for: the TV by its Wi-Fi Direct address, our WFD IE, IPv4 "auto" (a DHCP client, or the
/// shared method when we end up the group owner), never the default route. `owner`: as the group owner, at this
/// address (OWNER_ADDRESS).
pub fn settings<'a>(
    label: &str,
    peer: &str,
    ies: &[u8],
    owner: Option<Ipv4Addr>,
) -> HashMap<&'static str, HashMap<&'static str, Value<'a>>> {
    let mut ipv4: HashMap<&str, Value> = HashMap::from([
        (
            "method",
            Value::from(if owner.is_some() { "shared" } else { "auto" }),
        ),
        ("never-default", Value::from(true)),
    ]);
    if let Some(at) = owner {
        let a: HashMap<&str, Value> = HashMap::from([
            ("address", Value::from(at.to_string())),
            ("prefix", Value::from(24u32)),
        ]);
        ipv4.insert("address-data", Value::from(vec![a]));
    }
    HashMap::from([
        (
            "connection",
            HashMap::from([
                ("id", Value::from(label.to_string())),
                ("type", Value::from("wifi-p2p")),
                ("autoconnect", Value::from(false)),
            ]),
        ),
        (
            "wifi-p2p",
            HashMap::from([
                ("peer", Value::from(peer.to_string())),
                ("wfd-ies", Value::from(ies.to_vec())),
            ]),
        ),
        ("ipv4", ipv4),
        ("ipv6", HashMap::from([("method", Value::from("ignore"))])),
    ])
}

impl NmP2p {
    /// Whether this NetworkManager has not refused `wfd-ies` and `discovery-type` (MR !2489).
    pub fn takes_options(&self) -> bool {
        !NO_OPTIONS
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|n| n.contains(&self.bus.dest))
    }

    /// Searches as `s` says (or until the peer at `want` is heard). `ours` goes into the probes where this
    /// NetworkManager takes it; one that does not says "Unsupported options key" and is asked plainly.
    pub async fn find(
        &self,
        s: &Search<'_>,
        want: Option<&str>,
        ours: &[u8],
    ) -> Result<Vec<Sink>, String> {
        let secs = s.within.as_secs().clamp(1, 600) as i32;
        // From before the search, so that no peer it hears is missed.
        let device = self.bus.signals(&self.dev, WIFI_P2P).await?;
        let changed = self
            .bus
            .signals_under(
                PEERS,
                "org.freedesktop.DBus.Properties",
                "PropertiesChanged",
            )
            .await?;
        let plain: HashMap<&str, Value> = HashMap::from([("timeout", Value::from(secs))]);
        let started = if self.takes_options() {
            let mut opts = plain.clone();
            opts.insert("wfd-ies", Value::from(ours.to_vec()));
            opts.insert("discovery-type", Value::from(s.how.as_str()));
            match self
                .bus
                .call(&self.dev, WIFI_P2P, "StartFind", &(opts,))
                .await
            {
                Err(e) if e.contains("Unsupported options key") => {
                    eprintln!("[luchd] p2p: NetworkManager takes no WFD IE in its search ({e}): searching without");
                    NO_OPTIONS
                        .lock()
                        .unwrap()
                        .get_or_insert_with(HashSet::new)
                        .insert(self.bus.dest.clone());
                    None
                }
                r => Some(r),
            }
        } else {
            None
        };
        match started {
            Some(r) => r?,
            None => {
                self.bus
                    .call(&self.dev, WIFI_P2P, "StartFind", &(plain,))
                    .await?
            }
        };
        let first = self
            .bus
            .get(&self.dev, WIFI_P2P, "Peers")
            .await
            .map(|v| bus::paths(&v))
            .unwrap_or_default();
        let sinks = gather(
            first,
            device,
            changed,
            |p| async move { self.sink(&p).await },
            s.within,
            want,
            s.heard,
            s.stop.clone(),
        )
        .await;
        let _ = self.bus.call(&self.dev, WIFI_P2P, "StopFind", &()).await;
        Ok(sinks)
    }

    /// A peer as a picker lists it (`wfd::listing`): a sink, a possible screen without a WFD IE, or None.
    /// NetworkManager gives no WSC device category (NM #1828): a printer is told by its name.
    pub async fn sink(&self, path: &str) -> Option<Sink> {
        let p = self.bus.get_all(path, PEER).await.ok()?;
        let ie = wfd::parse(&field(&p, "WfdIEs", bus::bytes).unwrap_or_default());
        let addr = field(&p, "HwAddress", bus::string)?.to_lowercase();
        let (maker, model) = (
            field(&p, "Manufacturer", bus::string).unwrap_or_default(),
            field(&p, "Model", bus::string).unwrap_or_default(),
        );
        let name = field(&p, "Name", bus::string)
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| addr.clone());
        let possible = match wfd::listing(ie.as_ref(), None, &name, &format!("{maker} {model}")) {
            wfd::Listing::Sink => false,
            wfd::Listing::Possible => true,
            wfd::Listing::No => return None,
        };
        Some(Sink {
            name,
            addr,
            model: [maker, model]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" "),
            wfd: ie.unwrap_or_else(guessed),
            // NetworkManager does not say whether a peer runs its own group.
            owner: false,
            signal: field(&p, "Strength", bus::uint).map(|s| s.min(100) as u8),
            path: path.to_string(),
            possible,
            heard: HEARD_P2P,
            mice: None,
        })
    }

    /// Asks for the group: (our connection, its activation). It lives in NetworkManager's memory only, and goes
    /// when this luchd leaves the bus (a crash leaves no group behind).
    pub async fn activate(
        &self,
        label: &str,
        peer: &str,
        ies: &[u8],
    ) -> Result<(String, String), String> {
        let opts: HashMap<&str, Value> = HashMap::from([
            ("persist", Value::from("volatile")),
            ("bind-activation", Value::from("dbus-client")),
        ]);
        let dev = ObjectPath::try_from(self.dev.as_str()).map_err(|e| e.to_string())?;
        let (conn, active, _): (
            OwnedObjectPath,
            OwnedObjectPath,
            HashMap<String, OwnedValue>,
        ) = self
            .bus
            .call(
                ROOT,
                NAME,
                "AddAndActivateConnection2",
                &(
                    settings(label, peer, ies, None),
                    dev,
                    ObjectPath::from_static_str_unchecked("/"),
                    opts,
                ),
            )
            .await
            .map_err(|e| format!("NetworkManager refused the Wi-Fi Direct connection: {e}"))?
            .body()
            .deserialize()
            .map_err(|e| e.to_string())?;
        Ok((conn.to_string(), active.to_string()))
    }

    /// The activation's state; None once it is gone.
    pub async fn active_state(&self, active: &str) -> Option<u32> {
        self.bus
            .get(active, ACTIVE, "State")
            .await
            .ok()
            .and_then(|v| bus::uint(&v))
    }

    /// The Wi-Fi Direct device's state and the reason for it.
    pub async fn device_state(&self) -> (u32, u32) {
        let state = self
            .bus
            .get(&self.dev, DEVICE, "State")
            .await
            .ok()
            .and_then(|v| bus::uint(&v))
            .unwrap_or(0);
        let reason = match self.bus.get(&self.dev, DEVICE, "StateReason").await {
            Ok(v) => <(u32, u32)>::try_from(v).map(|r| r.1).unwrap_or(0),
            Err(_) => 0,
        };
        (state, reason)
    }

    /// The Wi-Fi Direct device NetworkManager has now, once it is ready for a search or a connection ("disconnected"
    /// or further). While wpa_supplicant restarts it is "unavailable", and NetworkManager may drop it and make it anew
    /// at another path: it is waited for, up to `within`, by NetworkManager's signals (DeviceAdded, StateChanged) and
    /// a look now and then; `waiting` hears once that it is. Err(NOT_READY, and what the device was) when it is not
    /// ready by then.
    pub async fn ready(
        &self,
        within: Duration,
        waiting: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<NmP2p, String> {
        // From before the first look, so that no change is missed. Without them (a bus that refuses the match), the
        // looks alone.
        let added = self.bus.signals(ROOT, NAME).await;
        let changed = self
            .bus
            .signals_under(
                "/org/freedesktop/NetworkManager/Devices",
                DEVICE,
                "StateChanged",
            )
            .await;
        let (mut added_on, mut changed_on) = (added.is_ok(), changed.is_ok());
        let (mut added, mut changed) = (added.ok(), changed.ok());
        let until = tokio::time::Instant::now() + within;
        let mut told = false;
        loop {
            let now = self.current().await;
            if let Some((dev, state)) = &now {
                if *state >= DISCONNECTED {
                    if *dev != self.dev {
                        eprintln!("[luchd] p2p: NetworkManager's Wi-Fi Direct device is {dev} now");
                    }
                    return Ok(NmP2p {
                        bus: self.bus.clone(),
                        dev: dev.clone(),
                    });
                }
            }
            let what = match &now {
                Some((_, UNMANAGED)) => "unmanaged".to_string(),
                Some((_, UNAVAILABLE)) => "unavailable".to_string(),
                Some((_, s)) => format!("in state {s}"),
                None => "gone".to_string(),
            };
            if !told {
                told = true;
                waiting(&what);
            }
            tokio::select! {
                m = next_of(&mut added), if added_on => if m.is_none() { added_on = false },
                m = next_of(&mut changed), if changed_on => if m.is_none() { changed_on = false },
                _ = tokio::time::sleep(READY_POLL) => {}
                _ = tokio::time::sleep_until(until) => {
                    return Err(format!("{NOT_READY} (NetworkManager's Wi-Fi Direct device is {what})"));
                }
            }
        }
    }

    /// NetworkManager's Wi-Fi Direct device now (its path) and its state; None while it has none.
    async fn current(&self) -> Option<(String, u32)> {
        let dev = facts(&self.bus).await.ok()?.p2p?;
        let state = self
            .bus
            .get(&dev, DEVICE, "State")
            .await
            .ok()
            .and_then(|v| bus::uint(&v))?;
        Some((dev, state))
    }

    /// Waits until NetworkManager has asked wpa_supplicant to connect (or failed).
    pub async fn wait_config(&self, within: Duration) -> bool {
        let until = tokio::time::Instant::now() + within;
        while tokio::time::Instant::now() < until {
            if self.device_state().await.0 >= DEVICE_CONFIG {
                return true;
            }
            tokio::time::sleep(POLL / 2).await;
        }
        false
    }

    pub async fn addressing(&self) -> Addressing {
        let get =
            |name: &'static str| async move { self.bus.get(&self.dev, DEVICE, name).await.ok() };
        let iface = get("IpInterface")
            .await
            .and_then(|v| bus::string(&v))
            .unwrap_or_default();
        let ours = match get("Ip4Config")
            .await
            .and_then(|v| bus::string(&v))
            .filter(|p| p != "/")
        {
            Some(p) => self
                .bus
                .get(&p, IP4, "AddressData")
                .await
                .ok()
                .and_then(|v| first_address(&v)),
            None => None,
        };
        let dhcp = match get("Dhcp4Config")
            .await
            .and_then(|v| bus::string(&v))
            .filter(|p| p != "/")
        {
            Some(p) => self.bus.get(&p, DHCP4, "Options").await.ok().map(|v| {
                bus::dict(&v)
                    .into_iter()
                    .filter_map(|(k, v)| Some((k, bus::string(&v)?)))
                    .collect()
            }),
            None => None,
        };
        Addressing { iface, ours, dhcp }
    }

    /// As the group owner: our address `at` (OWNER_ADDRESS, on 192.168.49.0/24), changed in place.
    pub async fn reapply_owner(
        &self,
        label: &str,
        peer: &str,
        ies: &[u8],
        at: Ipv4Addr,
    ) -> Result<(), String> {
        self.bus
            .call(
                &self.dev,
                DEVICE,
                "Reapply",
                &(settings(label, peer, ies, Some(at)), 0u64, 0u32),
            )
            .await
            .map(|_| ())
    }

    pub async fn deactivate(&self, active: &str) -> Result<(), String> {
        let p = ObjectPath::try_from(active).map_err(|e| e.to_string())?;
        self.bus
            .call(ROOT, NAME, "DeactivateConnection", &(p,))
            .await
            .map(|_| ())
    }

    /// Our Wi-Fi Direct connections still active (by their name): what a luchd before this one left.
    pub async fn ours(&self, prefix: &str) -> Vec<String> {
        let all = self
            .bus
            .get(ROOT, NAME, "ActiveConnections")
            .await
            .map(|v| bus::paths(&v))
            .unwrap_or_default();
        let mut out = Vec::new();
        for a in all {
            let Ok(p) = self.bus.get_all(&a, ACTIVE).await else {
                continue;
            };
            if field(&p, "Type", bus::string).as_deref() == Some("wifi-p2p")
                && field(&p, "Id", bus::string).is_some_and(|id| id.starts_with(prefix))
            {
                out.push(a);
            }
        }
        out
    }
}

/// The next message of a stream, if there is one.
async fn next_of(s: &mut Option<zbus::MessageStream>) -> Option<zbus::Result<zbus::Message>> {
    match s {
        Some(s) => futures_util::StreamExt::next(s).await,
        None => std::future::pending().await,
    }
}

/// The first of NetworkManager's `AddressData` (aa{sv}).
fn first_address(v: &Value) -> Option<(Ipv4Addr, u8)> {
    let Value::Array(a) = (match v {
        Value::Value(i) => i,
        x => x,
    }) else {
        return None;
    };
    a.iter().find_map(|x| {
        let d = bus::dict(x);
        let ip = field(&d, "address", bus::string)?.parse().ok()?;
        Some((ip, field(&d, "prefix", bus::uint).unwrap_or(24) as u8))
    })
}

/// Why NetworkManager failed the connection, from the device's state reason.
pub fn failure(reason: u32, tv: &str) -> String {
    match reason {
        11 => format!(
            "{tv} did not finish the Wi-Fi Direct handshake within NetworkManager's 45 s (answer Allow on the TV \
             sooner; a TV that keeps its own group, like a Roku, needs wpa_supplicant access: docs/wifi-direct.md)"
        ),
        67 => format!("NetworkManager did not find {tv} over Wi-Fi Direct: is screen mirroring open on it?"),
        5 | 15 | 16 | 17 => format!(
            "the group with {tv} came up but got no address (DHCP): a firewall may block it on p2p-* interfaces \
             (docs/wifi-direct.md)"
        ),
        7 => format!("{tv} wants a PIN"),
        0 => format!("the Wi-Fi Direct group with {tv} did not come up (NetworkManager gave no reason): try again"),
        r => format!("NetworkManager could not connect to {tv} (reason {r})"),
    }
}
