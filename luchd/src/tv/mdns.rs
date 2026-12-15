//! Chromecasts and Google TVs announce `_googlecast._tcp` over mDNS; Avahi browses and resolves them for us, as it
//! does the Luch receivers. The TXT record names the device: `id` (stable), `fn` (its name), `md` (its model) and
//! `ca`, a bit set of what it can do (1: video out). AirPlay devices (`_airplay._tcp`, `_raop._tcp`) are followed the
//! same way (airplay/mod.rs reads their TXT), and so are Miracast sinks on the LAN (MS-MICE), which announce
//! `_display._tcp` (wfd/mice.rs makes their rows). AirPlay responders that answer from a port other than 5353, which
//! Avahi drops, are heard by our own listener too (mdns_own.rs).

use std::{collections::HashMap, sync::Arc};

use futures_util::StreamExt;
use zbus::{
    message::Type as MsgType, zvariant::OwnedObjectPath, Connection, MatchRule, MessageStream,
};

use super::{Control, Device, Kind, Tvs};
use crate::{AVAHI, AVAHI_IF_UNSPEC, AVAHI_PROTO_INET, AVAHI_SERVER};

pub const CAST_TYPE: &str = "_googlecast._tcp";
/// `ca` bit: the device shows video (speakers and speaker groups do not).
const VIDEO_OUT: u32 = 1;

/// A Chromecast from its resolved address, port and TXT; None for one without an id. One without a screen (a
/// speaker, or a speaker group: model "Google Cast Group") takes this computer's sound only.
pub fn device(address: &str, port: u16, txt: &HashMap<String, String>) -> Option<Device> {
    let id = txt.get("id").filter(|s| !s.is_empty())?;
    let ca: u32 = txt
        .get("ca")
        .and_then(|c| c.parse().ok())
        .unwrap_or(VIDEO_OUT);
    let model = txt.get("md").cloned().unwrap_or_default();
    let control = if ca & VIDEO_OUT == 0 {
        Control::CastSpeaker {
            group: model == super::live::CAST_GROUP_MODEL,
        }
    } else {
        Control::Cast
    };
    Some(Device {
        id: format!("cast:{id}"),
        kind: Kind::Cast,
        name: txt
            .get("fn")
            .cloned()
            .unwrap_or_else(|| "Chromecast".into()),
        model,
        address: address.parse().ok()?,
        port,
        ifname: String::new(),
        control,
    })
}

/// How often a device kept after its announcement went is asked whether it still answers.
const RECHECK: std::time::Duration = std::time::Duration::from_secs(60);

/// Whether a device takes a TCP connection on its port within a moment.
async fn answers(d: &Device) -> bool {
    let to = std::net::SocketAddr::new(d.address, d.port);
    matches!(
        tokio::time::timeout(
            std::time::Duration::from_millis(1500),
            tokio::net::TcpStream::connect(to)
        )
        .await,
        Ok(Ok(_))
    )
}

/// Makes a device from an announcement: instance name, address, port, TXT and the interface it came on.
pub type Make = fn(&str, &str, u16, &HashMap<String, String>, &str) -> Option<Device>;

/// A Chromecast as `browse` makes it.
pub fn cast(
    _name: &str,
    address: &str,
    port: u16,
    txt: &HashMap<String, String>,
    _ifname: &str,
) -> Option<Device> {
    device(address, port, txt)
}

async fn resolve(
    sys: &Connection,
    (iface, proto): (i32, i32),
    name: &str,
    service: &str,
    domain: &str,
    make: Make,
) -> zbus::Result<Option<Device>> {
    let args = (iface, proto, name, service, domain, AVAHI_PROTO_INET, 0u32);
    let reply = sys
        .call_method(
            Some(AVAHI),
            "/",
            Some(AVAHI_SERVER),
            "ResolveService",
            &args,
        )
        .await?;
    #[allow(clippy::type_complexity)]
    let (_, _, _, _, _, _, _, address, port, txt, _): (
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
    ) = reply.body().deserialize()?;
    // Every way to the device is bound to the interface it was found on (a full-tunnel VPN does not carry it).
    let ifname = crate::ifname(iface);
    Ok(make(name, &address, port, &crate::txt_map(&txt), &ifname).map(|d| Device { ifname, ..d }))
}

/// Follows a service type (`CAST_TYPE`, `wfd::mice::SERVICE`, AirPlay's two) on the LAN for as long as Avahi runs,
/// each found service made a device by `make`; `on_change` after every change to the list.
pub async fn browse(
    sys: Connection,
    tvs: Arc<Tvs>,
    service: &'static str,
    make: Make,
    on_change: impl Fn() + Send + Sync,
) -> zbus::Result<()> {
    let rule = MatchRule::builder()
        .msg_type(MsgType::Signal)
        .sender(AVAHI)?
        .interface("org.freedesktop.Avahi.ServiceBrowser")?
        .build();
    let mut signals = MessageStream::for_match_rule(rule, &sys, None).await?;
    let browser: OwnedObjectPath = sys
        .call_method(
            Some(AVAHI),
            "/",
            Some(AVAHI_SERVER),
            "ServiceBrowserNew",
            &(AVAHI_IF_UNSPEC, AVAHI_PROTO_INET, service, "", 0u32),
        )
        .await?
        .body()
        .deserialize()?;
    // Avahi's instance name -> our id, for ItemRemove.
    let mut names: HashMap<String, String> = HashMap::new();
    // Devices Avahi said were gone that still answered on their port: kept, and asked again now and then (`held`).
    let mut held: HashMap<String, Device> = HashMap::new();
    let mut recheck = tokio::time::interval(RECHECK);
    recheck.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let msg = tokio::select! {
            m = signals.next() => match m { Some(m) => m, None => break },
            _ = recheck.tick(), if !held.is_empty() => {
                let mut gone = Vec::new();
                for (id, d) in &held {
                    if !answers(d).await {
                        gone.push(id.clone());
                    }
                }
                for id in gone {
                    held.remove(&id);
                    if tvs.remove(&id) {
                        eprintln!("[luchd] {service}: {id} answers no more: gone");
                        on_change();
                    }
                }
                continue;
            }
        };
        let msg = msg?;
        let header = msg.header();
        if header.path().map(|p| p.as_str()) != Some(browser.as_str()) {
            continue;
        }
        let member = header
            .member()
            .map(|m| m.as_str().to_string())
            .unwrap_or_default();
        if member == "Failure" {
            return Err(zbus::Error::Failure("avahi browser failed".into()));
        }
        if member != "ItemNew" && member != "ItemRemove" {
            continue;
        }
        let (iface, proto, name, _, domain, _): (i32, i32, String, String, String, u32) =
            msg.body().deserialize()?;
        if crate::is_tunnel(&crate::ifname(iface)) {
            continue;
        }
        if member == "ItemRemove" {
            if let Some(id) = names.remove(&name) {
                let gone = if id.starts_with("airplay:") {
                    tvs.remove_airplay(&id, service == crate::airplay::RAOP_TYPE)
                } else if let Some(d) = tvs.device(&id).filter(|_| !held.contains_key(&id)) {
                    // Some TVs let their announcement lapse while they are on and reachable (a TCL's Cast went
                    // every few minutes): one that still answers on its port stays.
                    if answers(&d).await {
                        eprintln!(
                            "[luchd] {service}: {} went from mDNS but answers: kept",
                            d.name
                        );
                        held.insert(id.clone(), d);
                        false
                    } else {
                        tvs.remove(&id)
                    }
                } else {
                    held.remove(&id);
                    tvs.remove(&id)
                };
                if gone {
                    on_change();
                }
            }
            continue;
        }
        match tokio::time::timeout(
            crate::HANDSHAKE_TIMEOUT,
            resolve(&sys, (iface, proto), &name, service, &domain, make),
        )
        .await
        {
            Ok(Ok(Some(d))) => {
                held.remove(&d.id);
                names.insert(name, d.id.clone());
                if d.id.starts_with("airplay:") {
                    tvs.avahi_saw(&d.id, service == crate::airplay::RAOP_TYPE);
                }
                if tvs.saw(d) {
                    on_change();
                }
            }
            // Said once per announcement: a device left out is otherwise not in the log at all.
            Ok(Ok(None)) => eprintln!("[luchd] {service}: left out {name}"),
            Ok(Err(e)) => eprintln!("[luchd] resolve {name}: {e}"),
            Err(_) => eprintln!("[luchd] resolve {name}: timed out"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_device_that_takes_a_connection_answers_and_one_that_does_not_does_not() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let txt = crate::txt_map(&[b"id=ab".to_vec(), b"fn=TV".to_vec()]);
        let d = device("127.0.0.1", port, &txt).unwrap();
        assert!(answers(&d).await);
        drop(l);
        assert!(!answers(&d).await);
    }

    #[test]
    fn a_txt_record_makes_a_chromecast_and_a_speaker_and_a_group() {
        let txt = crate::txt_map(&[
            b"id=1c4f3a2b9d8e7f60a1b2c3d4e5f60718".to_vec(),
            b"cd=0A1B2C3D4E5F".to_vec(),
            b"md=Chromecast".to_vec(),
            b"fn=Living room TV".to_vec(),
            b"ca=465413".to_vec(),
            b"ve=05".to_vec(),
        ]);
        let d = device("192.168.1.41", 8009, &txt).unwrap();
        assert_eq!(d.id, "cast:1c4f3a2b9d8e7f60a1b2c3d4e5f60718");
        assert_eq!(d.name, "Living room TV");
        assert_eq!(d.model, "Chromecast");
        assert_eq!(
            (d.address.to_string().as_str(), d.port),
            ("192.168.1.41", 8009)
        );
        assert_eq!(d.control, Control::Cast);
        let mut speaker = txt.clone();
        speaker.insert("ca".into(), "199172".into()); // audio, no video bit
        speaker.insert("md".into(), "Google Nest Mini".into());
        let s = device("192.168.1.42", 8009, &speaker).unwrap();
        assert_eq!(s.control, Control::CastSpeaker { group: false });
        let mut group = speaker.clone();
        group.insert("md".into(), "Google Cast Group".into());
        group.insert("id".into(), "9a8b".into());
        let g = device("192.168.1.42", 32187, &group).unwrap();
        assert_eq!(g.control, Control::CastSpeaker { group: true });
        assert_eq!((g.id.as_str(), g.port), ("cast:9a8b", 32187));
        let mut no_id = txt;
        no_id.remove("id");
        assert!(device("192.168.1.41", 8009, &no_id).is_none());
    }
}
