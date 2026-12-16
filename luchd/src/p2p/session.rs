//! Miracast over Wi-Fi Direct: a group with the TV (mod.rs) as the way to a sink for the WFD session (tv/wfd). Once
//! the group is up the TV is the one that connects: to the RTSP port our WFD IE named, on our address in the group.
//! From there the session is the one MS-MICE gets.
//!
//! One such session at a time, from the first step to the group's end: the radio has room for one group, and a
//! direct connection to a Luch receiver (direct/) waits until it is over.

use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use futures_util::future::BoxFuture;
use tokio::{net::TcpListener, time::Interval};

use super::{nm, sightings, Link, P2p, Role, Sink, Step, Want};
use crate::tv::wfd::{self, proto::Ours, Opened, Reach};

/// How long the TV, and its person answering "Allow?", may take to let us in.
pub const ALLOW_WITHIN: Duration = Duration::from_secs(60);
/// The search for a TV not heard lately.
const LOOK_FOR: Duration = Duration::from_secs(10);
/// As the group owner: the TV's DHCP lease from us.
const LEASE_WITHIN: Duration = Duration::from_secs(20);
/// How often the group is looked at during the session.
const WATCH: Duration = Duration::from_millis(500);

/// What a Mirror over Wi-Fi Direct is doing, in the person's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Say {
    /// The same TV over MS-MICE could not be reached: Wi-Fi Direct instead.
    Switching,
    /// The TV was not heard lately: a search.
    Looking,
    /// GO negotiation, or joining the TV's group.
    Asking,
    /// The TV is quiet or said "not now": it shows "Allow?" to its person.
    Allow,
    /// The group is up: addresses, then the TV's RTSP connection and the session.
    Connecting,
    /// This computer's Wi-Fi Direct is not ready (its Wi-Fi reconnecting): waited for, then the show goes on.
    Preparing,
    /// A try failed halfway (the group did not form, or the TV took no address): another one.
    Retrying,
    /// The way to the TV gave out during the session (the group lost, the TV silent): connecting again.
    Restoring,
}

impl Say {
    pub fn of(s: Step) -> Say {
        match s {
            Step::Negotiating | Step::Joining => Say::Asking,
            Step::Waiting | Step::Asking => Say::Allow,
            Step::Addressing => Say::Connecting,
            Step::Preparing => Say::Preparing,
        }
    }

    /// The step's name for front-ends (MirrorProgress).
    pub fn step(self) -> &'static str {
        match self {
            Say::Switching => "switching",
            Say::Looking => "looking",
            Say::Asking => "asking",
            Say::Allow => "allow",
            Say::Connecting => "connecting",
            Say::Preparing => "preparing",
            Say::Retrying => "retrying",
            Say::Restoring => "restoring",
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            Say::Switching => "MICE didn't answer, trying Wi-Fi Direct…",
            Say::Looking => "Looking for the TV…",
            Say::Asking => "Asking the TV…",
            Say::Allow => "Waiting for Allow on the TV",
            Say::Connecting => "Connecting…",
            Say::Preparing => "Wi-Fi Direct on this computer is getting ready…",
            Say::Retrying => "Trying again…",
            Say::Restoring => "The connection was lost: restoring…",
        }
    }
}

/// The TV a session over Wi-Fi Direct is with, while there is one.
static HELD: Mutex<Option<String>> = Mutex::new(None);

/// The TV of the session over Wi-Fi Direct under way, from its first step to its group's end.
pub fn held() -> Option<String> {
    HELD.lock().unwrap().clone()
}

/// The radio, held for one session; let go when dropped. The sink it is with stays listed meanwhile (`with`).
pub struct Claim(String, bool);

impl Claim {
    pub fn take(tv: &str) -> Result<Claim, String> {
        let mut h = HELD.lock().unwrap();
        if let Some(other) = h.as_deref() {
            return Err(format!(
                "this computer is showing over Wi-Fi Direct to {other} already: its Wi-Fi has room for one TV that way"
            ));
        }
        *h = Some(tv.to_string());
        Ok(Claim(tv.to_string(), false))
    }

    /// Keeps the sink at `addr` listed while the session lasts (sightings.rs), though no search hears it then.
    pub fn with(mut self, addr: &str) -> Claim {
        super::sightings::in_use(Some(addr));
        self.1 = true;
        self
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        let mut h = HELD.lock().unwrap();
        if h.as_deref() == Some(self.0.as_str()) {
            *h = None;
            if self.1 {
                super::sightings::in_use(None);
            }
        }
    }
}

/// Why a TV could not be shown on either way, each way's reason in words.
pub fn both_failed(mice: &str, p2p: &str) -> String {
    format!("over MS-MICE: {mice}; over Wi-Fi Direct: {p2p}")
}

/// The sink a row id names: heard lately, else searched for now.
pub async fn sink_for(
    p2p: &P2p,
    id: &str,
    say: &(dyn Fn(Say) + Send + Sync),
) -> Result<Sink, String> {
    if let Some(s) = sightings::by_id(id) {
        return Ok(s);
    }
    p2p.ready_to_search(&|s| say(Say::of(s))).await?;
    say(Say::Looking);
    let sinks = p2p.find(LOOK_FOR).await.map_err(|e| {
        if nm::unready(&e) {
            eprintln!("[luchd] p2p: {e}");
            nm::NOT_READY.to_string()
        } else {
            e
        }
    })?;
    sightings::note(&sinks);
    sightings::by_id(id).ok_or_else(|| {
        format!(
            "{id} is not heard over Wi-Fi Direct now: open screen mirroring on the TV, then try again"
        )
    })
}

/// A Miracast session over Wi-Fi Direct up to PLAY: the radio claimed, the group with `sink` made (its steps to
/// `say`), our RTSP port open on it, the TV's connection taken and the stream agreed. Nothing is left behind when it
/// fails: the group is removed and the radio let go.
pub async fn open(
    p2p: Arc<P2p>,
    sink: &Sink,
    want: &Want,
    ours: &Ours,
    say: &(dyn Fn(Say) + Send + Sync),
) -> Result<Opened, String> {
    // Each step said once: "waiting" and "asking" are one thing for the person.
    let last = Mutex::new(None);
    let step = |s: Step| {
        eprintln!("[luchd] p2p: {}: {}", sink.name, s.as_str());
        let s = Say::of(s);
        if last.lock().unwrap().replace(s) != Some(s) {
            say(s);
        }
    };
    // The background search lets the radio go for the connection (its StopFind would break the negotiation) and
    // stays off it until the group is up; then this computer is busy and it searches no more.
    let scout = super::scout::get();
    let _quiet = match &scout {
        Some(s) => Some(s.quiet().await),
        None => None,
    };
    let mut attempt = 0;
    let mut any_channel = false;
    let group = loop {
        let claim = Claim::take(&sink.name)?.with(&sink.addr);
        let want = Want {
            attempt,
            any_channel,
            ..want.clone()
        };
        let tried = match p2p.connect(sink, &want, &step).await {
            Ok(link) => match Group::new(p2p.clone(), link.clone(), want.rtsp_port, claim).await {
                Ok(g) => Ok(g),
                Err(e) => {
                    eprintln!("[luchd] p2p: {}", p2p.close(&link).await);
                    Err(e)
                }
            },
            Err(e) => Err(e),
        };
        match tried {
            Ok(g) => break g,
            Err(e)
                if attempt + 1 < ATTEMPTS
                    && (worth_again(&e) || (!any_channel && channel_refused(&e))) =>
            {
                any_channel |= channel_refused(&e);
                attempt += 1;
                eprintln!(
                    "[luchd] p2p: {}: {e}: try {} of {ATTEMPTS}",
                    sink.name,
                    attempt + 1
                );
                *last.lock().unwrap() = Some(Say::Retrying);
                say(Say::Retrying);
            }
            Err(e) => return Err(e),
        }
    };
    wfd::open(Box::new(group), ours, &sink.name).await
}

/// How many times a group is tried before the failure is told.
pub const ATTEMPTS: u8 = 3;

/// Whether a failed try is worth another: the group did not form or come up, or the TV took no address. Never a
/// refusal, a PIN, Allow not answered in time, or this computer unable to do it at all.
pub fn worth_again(e: &str) -> bool {
    [
        "did not form",
        "did not come up",
        "took no address",
        "got no address",
        "did not finish the Wi-Fi Direct handshake",
    ]
    .iter()
    .any(|w| e.contains(w))
}

/// wpa_supplicant would not make a group on the channel asked for (`ConnectChannelUnsupported`): worth a try with
/// the channel left to the TV.
pub fn channel_refused(e: &str) -> bool {
    e.contains("ConnectChannelUnsupported") || e.contains("unsupported channel")
}

/// A group with a TV, as the way to it for the WFD session.
pub struct Group {
    p2p: Arc<P2p>,
    link: Link,
    /// The TV's address in the group.
    sink: Ipv4Addr,
    listener: Option<TcpListener>,
    port: u16,
    watch: Interval,
    up: bool,
    _claim: Claim,
}

impl Group {
    /// Our RTSP port opened on the group at once (the TV connects as soon as it has an address; until we accept, its
    /// connection waits in the listener's queue), then the TV's address: as a client the owner's, as the owner the
    /// one it took from our DHCP.
    async fn new(p2p: Arc<P2p>, link: Link, port: u16, claim: Claim) -> Result<Group, String> {
        let listener = TcpListener::bind((link.ours, port))
            .await
            .map_err(|e| format!("RTSP port {port} on {} ({}): {e}", link.iface, link.ours))?;
        let sink = match link.role {
            Role::Client => link.peer,
            Role::Owner => p2p.peer(&link, LEASE_WITHIN).await,
        }
        .ok_or_else(|| {
            format!(
                "{} joined the group but took no address from this computer within {} s: a firewall may block \
                 DHCP on {} (docs/wifi-direct.md)",
                link.sink.name,
                LEASE_WITHIN.as_secs(),
                link.iface
            )
        })?;
        eprintln!(
            "[luchd] p2p: waiting for {} at {sink} on {}:{port}",
            link.sink.name, link.ours
        );
        let mut watch = tokio::time::interval(WATCH);
        watch.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Ok(Group {
            p2p,
            link,
            sink,
            listener: Some(listener),
            port,
            watch,
            up: true,
            _claim: claim,
        })
    }
}

impl Reach for Group {
    fn sink(&self) -> IpAddr {
        IpAddr::V4(self.sink)
    }

    fn local(&self) -> IpAddr {
        IpAddr::V4(self.link.ours)
    }

    fn rtsp_port(&self) -> u16 {
        self.port
    }

    fn listener(&mut self) -> Option<TcpListener> {
        self.listener.take()
    }

    /// Nothing to do: our WFD IE told the TV the port, and it connects once it has an address.
    fn invite(&mut self, _rtsp: SocketAddr) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    /// The group ended under the session: NetworkManager's connection for it is no longer up.
    fn gone(&mut self) -> BoxFuture<'_, String> {
        Box::pin(async move {
            let Some(nm) = self.p2p.nm.as_ref() else {
                return std::future::pending().await;
            };
            loop {
                self.watch.tick().await;
                if nm.active_state(&self.link.active).await != Some(nm::ACTIVATED) {
                    return format!(
                        "the Wi-Fi Direct group with {} ended (the TV was switched off, left it, or is out of reach)",
                        self.link.sink.name
                    );
                }
            }
        })
    }

    fn end(&mut self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            if std::mem::take(&mut self.up) {
                eprintln!("[luchd] p2p: {}", self.p2p.close(&self.link).await);
            }
        })
    }
}
