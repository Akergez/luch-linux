//! Miracast sinks heard lately, as rows of the device list (`Devices`, kind "miracast", id `miracast:<its Wi-Fi
//! Direct address>`). A TV that is also on the LAN (found by mDNS, SSDP, Cast, MS-MICE) is one row, not two: its
//! Wi-Fi Direct way takes the LAN row's address when it can be told to be the same TV. By the address its WFD IE
//! gives (subelement 8), by its MAC (a Wi-Fi Direct device address is mostly the Wi-Fi MAC with the "locally
//! administered" bit set), or by an exact, unique name. A possible screen (no WFD IE) is never merged: a row of its
//! own, marked. While a picker is open (scout.rs) nothing heard is forgotten.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

use super::Sink;
use crate::tv::{Entry, Kind};

/// A search runs only when asked; a sink stays listed for a while after.
const FORGET_AFTER: Duration = Duration::from_secs(300);

static SEEN: Mutex<Option<HashMap<String, (Sink, Instant)>>> = Mutex::new(None);
/// A picker is open: what was heard stays listed until it closes.
static HELD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Holds what was heard while a picker is open (`true`), or lets it age again.
pub fn hold(on: bool) {
    HELD.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// The sink a session over Wi-Fi Direct is with: listed for as long as it lasts, though nothing searches then.
static IN_USE: Mutex<Option<String>> = Mutex::new(None);

/// The sink (its Wi-Fi Direct address) a session is with now, or none.
pub fn in_use(addr: Option<&str>) {
    *IN_USE.lock().unwrap() = addr.map(str::to_string);
}

fn kept(t: &Instant) -> bool {
    HELD.load(std::sync::atomic::Ordering::Relaxed) || t.elapsed() < FORGET_AFTER
}

/// Whether the sighting of `addr` at `t` stays listed: heard lately, a picker open, or its session going on.
fn kept_at(addr: &str, t: &Instant) -> bool {
    kept(t) || IN_USE.lock().unwrap().as_deref() == Some(addr)
}

/// Held by tests that list TVs while another one notes sightings of its own.
#[cfg(test)]
pub static TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Forgets every sighting (tests).
#[cfg(test)]
pub fn forget() {
    *SEEN.lock().unwrap() = None;
}

/// A test's own sightings: what another test heard is forgotten first, nobody else notes any while it runs, and
/// what it heard is forgotten when it ends (a row of its own would show in the next test's `Devices`).
#[cfg(test)]
pub struct Isolated(#[allow(dead_code)] tokio::sync::MutexGuard<'static, ()>);

#[cfg(test)]
pub async fn isolated() -> Isolated {
    let g = TEST_LOCK.lock().await;
    forget();
    Isolated(g)
}

#[cfg(test)]
impl Drop for Isolated {
    fn drop(&mut self) {
        forget();
    }
}

pub fn note(sinks: &[Sink]) {
    let mut g = SEEN.lock().unwrap();
    let seen = g.get_or_insert_with(HashMap::new);
    for s in sinks {
        // Heard again without its WFD IE (NetworkManager keeps none for a probe without ours): what it said
        // before stands.
        let s = match seen.get(&s.addr) {
            Some((old, t)) if s.possible && !old.possible && kept_at(&s.addr, t) => old.clone(),
            _ => s.clone(),
        };
        seen.insert(s.addr.clone(), (s, Instant::now()));
    }
    seen.retain(|a, (_, t)| kept_at(a, t));
}

pub fn fresh() -> Vec<Sink> {
    let g = SEEN.lock().unwrap();
    let mut v: Vec<Sink> = g
        .iter()
        .flat_map(|m| m.values())
        .filter(|(s, t)| kept_at(&s.addr, t))
        .map(|(s, _)| s.clone())
        .collect();
    v.sort_by(|a, b| (&a.name, &a.addr).cmp(&(&b.name, &b.addr)));
    v
}

/// The sink a row id names.
pub fn by_id(id: &str) -> Option<Sink> {
    let addr = p2p_mac(id)?;
    fresh().into_iter().find(|s| s.addr == addr)
}

/// The Wi-Fi Direct address in a Miracast way's id over Wi-Fi Direct; None for any other id (an MS-MICE sink's
/// names its container id, a GUID).
pub fn p2p_mac(id: &str) -> Option<&str> {
    let mac = id.strip_prefix("miracast:")?;
    let parts: Vec<&str> = mac.split(':').collect();
    (parts.len() == 6
        && parts
            .iter()
            .all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit())))
    .then_some(mac)
}

/// The rows of the sinks heard lately, placed next to the LAN's (`lan`), reading the neighbour table.
pub fn entries(lan: &[Entry]) -> Vec<Entry> {
    let arp = std::fs::read_to_string("/proc/net/arp").unwrap_or_default();
    place(&fresh(), lan, &arp)
}

/// Whether two MACs belong to one device: equal, or equal but for the locally administered bit.
fn same_device(p2p: &str, lan: &str) -> bool {
    let bytes = |m: &str| -> Option<Vec<u8>> {
        m.split(':')
            .map(|x| u8::from_str_radix(x, 16).ok())
            .collect()
    };
    match (bytes(p2p), bytes(lan)) {
        (Some(a), Some(b)) if a.len() == 6 && b.len() == 6 => {
            a[1..] == b[1..] && (a[0] | 2) == (b[0] | 2)
        }
        _ => false,
    }
}

/// Each sink as a row: at the address of the LAN row that is the same TV (an MS-MICE sink's too), else at
/// "p2p:<its address>" (a row of its own).
pub fn place(sinks: &[Sink], lan: &[Entry], arp: &str) -> Vec<Entry> {
    let lan: Vec<&Entry> = lan.iter().collect();
    let macs: Vec<(String, String)> = super::arp(arp)
        .into_iter()
        .map(|(ip, mac, _)| (ip.to_string(), mac))
        .collect();
    sinks
        .iter()
        .map(|s| {
            let by_ip = s
                .wfd
                .local_ip
                .map(|ip| ip.to_string())
                .filter(|ip| lan.iter().any(|e| &e.address == ip));
            let by_mac = || {
                lan.iter().find(|e| {
                    macs.iter()
                        .any(|(ip, mac)| *ip == e.address && same_device(&s.addr, mac))
                })
            };
            let by_name = || {
                let named: Vec<&&Entry> = lan
                    .iter()
                    .filter(|e| e.name.eq_ignore_ascii_case(&s.name))
                    .collect();
                (named.len() == 1).then(|| named[0])
            };
            // An MS-MICE sink's own addresses (its WSC vendor extension) tell its LAN row too.
            let by_mice = || {
                s.mice.as_ref().and_then(|m| {
                    m.ips
                        .iter()
                        .map(|ip| ip.to_string())
                        .find(|ip| lan.iter().any(|e| &e.address == ip))
                })
            };
            let address = if s.possible {
                None
            } else {
                by_ip
                    .or_else(by_mice)
                    .or_else(|| by_mac().map(|e| e.address.clone()))
                    .or_else(|| by_name().map(|e| e.address.clone()))
            }
            .unwrap_or_else(|| format!("p2p:{}", s.addr));
            Entry {
                kind: Kind::Miracast,
                id: format!("miracast:{}", s.addr),
                name: s.name.clone(),
                model: s.model.clone(),
                address,
                ifname: String::new(),
                port: s.wfd.rtsp_port,
                can: Kind::Miracast.can().to_vec(),
                screen: true,
                media_last: false,
                possible: s.possible,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{p2p::wfd, tv};

    fn sink(addr: &str, name: &str, ie: &[u8]) -> Sink {
        Sink {
            addr: addr.into(),
            name: name.into(),
            model: String::new(),
            wfd: wfd::parse(ie).unwrap(),
            owner: false,
            signal: None,
            path: String::new(),
            possible: false,
            heard: crate::p2p::HEARD_P2P,
            mice: None,
        }
    }

    fn lan(kind: Kind, id: &str, name: &str, address: &str) -> Entry {
        Entry {
            kind,
            id: id.into(),
            name: name.into(),
            model: String::new(),
            address: address.into(),
            ifname: "wlan0".into(),
            port: 0,
            can: kind.can().to_vec(),
            screen: true,
            media_last: false,
            possible: false,
        }
    }

    const SINK_IE: [u8; 9] = [0, 0, 6, 0x01, 0x11, 0x1c, 0x44, 0, 0x36];

    /// The TV a session is with stays listed however long ago it was heard (nothing searches while a group is up),
    /// and ages like any other once the session ends.
    #[tokio::test]
    async fn the_tv_a_session_is_with_stays_listed() {
        let _i = isolated().await;
        let s = sink("da:a3:5c:b1:fa:e6", "[TV] Samsung 7 Series (50)", &SINK_IE);
        let long_ago = Instant::now()
            .checked_sub(FORGET_AFTER + Duration::from_secs(60))
            .unwrap();
        SEEN.lock()
            .unwrap()
            .get_or_insert_with(HashMap::new)
            .insert(s.addr.clone(), (s.clone(), long_ago));
        in_use(Some(&s.addr));
        assert_eq!(by_id("miracast:da:a3:5c:b1:fa:e6").unwrap().name, s.name);
        note(&[]);
        assert!(
            by_id("miracast:da:a3:5c:b1:fa:e6").is_some(),
            "a search meanwhile keeps it"
        );
        in_use(None);
        assert!(by_id("miracast:da:a3:5c:b1:fa:e6").is_none());
    }

    #[test]
    fn a_tv_on_the_lan_too_is_one_row() {
        let arp = "IP address       HW type     Flags       HW address            Mask     Device
192.168.1.21     0x1         0x2         a8:23:fe:00:00:21     *        wlan0
192.168.1.30     0x1         0x2         10:00:00:00:00:30     *        wlan0
192.168.1.40     0x1         0x0         00:00:00:00:00:00     *        wlan0
";
        let mut with_ip = SINK_IE.to_vec();
        with_ip.extend([8, 0, 5, 1, 192, 168, 1, 40]);
        let sinks = [
            // Its P2P address is its MAC with the locally administered bit set.
            sink("aa:23:fe:00:00:21", "[TV] Samsung 7 Series (55)", &SINK_IE),
            // It says its LAN address in its WFD IE.
            sink("02:00:00:00:00:41", "Bedroom TV", &with_ip),
            // Only its name, and that name is unique on the LAN.
            sink("02:00:00:00:00:51", "Living room TV", &SINK_IE),
            // Nothing in common: a row of its own.
            sink("02:00:00:00:00:61", "Hotel TV", &SINK_IE),
        ];
        let lan = [
            lan(
                Kind::Dlna,
                "dlna:uuid:1",
                "[TV] Samsung 7 Series (55)",
                "192.168.1.21",
            ),
            lan(Kind::Cast, "cast:2", "Kitchen", "192.168.1.30"),
            lan(Kind::Dlna, "dlna:uuid:3", "Bedroom", "192.168.1.40"),
            lan(
                Kind::Luch,
                "0b6f1c2a-0000-4000-8000-000000000001",
                "living room tv",
                "192.168.1.50",
            ),
        ];
        let rows = place(&sinks, &lan, arp);
        let at: Vec<(&str, &str)> = rows
            .iter()
            .map(|e| (e.id.as_str(), e.address.as_str()))
            .collect();
        assert_eq!(
            at,
            vec![
                ("miracast:aa:23:fe:00:00:21", "192.168.1.21"),
                ("miracast:02:00:00:00:00:41", "192.168.1.40"),
                ("miracast:02:00:00:00:00:51", "192.168.1.50"),
                ("miracast:02:00:00:00:00:61", "p2p:02:00:00:00:00:61"),
            ]
        );
        // The list puts them together: the LAN's way names the row, Miracast is one of its ways.
        let groups = tv::group(lan.iter().cloned().chain(rows));
        assert_eq!(groups.len(), 5);
        let samsung = groups
            .iter()
            .find(|g| g.ways[0].address == "192.168.1.21")
            .unwrap();
        assert_eq!(
            samsung.ways.iter().map(|w| w.kind).collect::<Vec<_>>(),
            vec![Kind::Dlna, Kind::Miracast]
        );
        let alone = groups
            .iter()
            .find(|g| g.ways[0].name == "Hotel TV")
            .unwrap();
        assert_eq!(tv::describe(alone)["kind"], "miracast");
        assert_eq!(tv::describe(alone)["can"], serde_json::json!(["mirror"]));
    }

    /// A TV that is an MS-MICE sink on the LAN and is heard over Wi-Fi Direct too: one row, two Miracast ways, and
    /// mirroring takes MICE (no radio change) unless the Wi-Fi Direct way is named.
    #[test]
    fn a_mice_sink_heard_over_wifi_direct_too_is_one_row_that_prefers_mice() {
        let mice = lan(
            Kind::Miracast,
            "miracast:5f1c2e3d-0000-1000-8000-0123456789ab",
            "Office TV",
            "192.168.1.60",
        );
        let sinks = [sink("02:00:00:00:00:81", "Office TV", &SINK_IE)];
        let p2p = place(&sinks, std::slice::from_ref(&mice), "");
        assert_eq!(p2p[0].address, "192.168.1.60");
        assert!(p2p[0].over_p2p() && !mice.over_p2p());
        let groups = tv::group(p2p.iter().cloned().chain([mice.clone()]));
        assert_eq!(groups.len(), 1);
        let g = &groups[0];
        assert_eq!(
            g.ways.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
            vec![mice.id.as_str(), "miracast:02:00:00:00:00:81"]
        );
        assert_eq!(tv::mirror_way(g, &mice.id, "mirror").unwrap().id, mice.id);
        assert_eq!(
            tv::mirror_way(g, "miracast:02:00:00:00:00:81", "mirror")
                .unwrap()
                .id,
            "miracast:02:00:00:00:00:81"
        );
        assert_eq!(tv::describe(g)["transports"][1]["kind"], "miracast");
        // The front-ends tell the two apart: MS-MICE keeps the Wi-Fi, Wi-Fi Direct takes it.
        assert_eq!(tv::describe(g)["transports"][0]["via"], "mice");
        assert!(tv::describe(g)["transports"][1].get("via").is_none());
        // Heard only over Wi-Fi Direct: its row mirrors that way.
        let alone = tv::group(place(&sinks, &[], ""));
        assert_eq!(
            tv::mirror_way(&alone[0], "miracast:02:00:00:00:00:81", "mirror")
                .unwrap()
                .address,
            "p2p:02:00:00:00:00:81"
        );
        assert_eq!(
            p2p_mac("miracast:02:00:00:00:00:81"),
            Some("02:00:00:00:00:81")
        );
        assert_eq!(p2p_mac(&mice.id), None);
        assert_eq!(p2p_mac("cast:02:00:00:00:00:81"), None);
    }

    #[test]
    fn a_name_two_lan_rows_share_says_nothing() {
        let sinks = [sink("02:00:00:00:00:71", "TV", &SINK_IE)];
        let lan = [
            lan(Kind::Dlna, "dlna:a", "TV", "192.168.1.2"),
            lan(Kind::Cast, "cast:b", "tv", "192.168.1.3"),
        ];
        assert_eq!(place(&sinks, &lan, "")[0].address, "p2p:02:00:00:00:00:71");
        assert!(same_device("02:11:22:33:44:55", "00:11:22:33:44:55"));
        assert!(!same_device("02:11:22:33:44:55", "00:11:22:33:44:56"));
        assert!(!same_device("02:11:22:33:44:55", "not a mac"));
    }

    /// A possible screen is a row of its own even beside its LAN row; an MS-MICE sink's own address places it.
    #[test]
    fn a_possible_screen_stays_apart_and_a_mice_address_places_a_sink() {
        let arp = "IP address       HW type     Flags       HW address            Mask     Device
192.168.1.21     0x1         0x2         a8:23:fe:00:00:21     *        wlan0
";
        let mut maybe = sink("aa:23:fe:00:00:21", "[TV] Samsung 7 Series (55)", &SINK_IE);
        maybe.possible = true;
        let mut mice = sink("02:00:00:00:00:81", "DESKTOP-1", &SINK_IE);
        mice.mice = Some(wfd::Mice {
            host: "DESKTOP-1".into(),
            ips: vec!["192.168.1.60".parse().unwrap()],
        });
        let lan = [
            lan(
                Kind::Dlna,
                "dlna:uuid:1",
                "[TV] Samsung 7 Series (55)",
                "192.168.1.21",
            ),
            lan(
                Kind::Miracast,
                "miracast:desktop-1@192.168.1.60",
                "Office",
                "192.168.1.60",
            ),
        ];
        let rows = place(&[maybe, mice], &lan, arp);
        assert_eq!(rows[0].address, "p2p:aa:23:fe:00:00:21");
        assert!(rows[0].possible);
        assert_eq!(rows[1].address, "192.168.1.60");
        let groups = tv::group(lan.iter().cloned().chain(rows));
        let alone = groups.iter().find(|g| g.ways[0].possible).unwrap();
        assert_eq!(tv::describe(alone)["possible"], true);
        assert_eq!(groups.len(), 3);
    }
}
