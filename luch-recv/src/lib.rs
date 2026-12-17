//! luch-recv: a Luch receiver for Linux. It announces itself like a TV does, takes a sender's screen and sound (a
//! phone, another computer) and shows it in a window of its own; a compositor can float that window.

pub mod control;
#[cfg(feature = "gst")]
pub mod dac;
pub mod desktop;
pub mod gate;
pub mod input;
pub mod media;
pub mod no_picture;
pub mod opus;
#[cfg(feature = "gst")]
pub mod player;
#[cfg(feature = "gst")]
pub mod wayland_host;
pub mod playout;
pub mod session;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
pub mod tls;

use std::{net::Ipv4Addr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
#[cfg(feature = "desktop")]
use zbus::{zvariant::OwnedObjectPath, Connection};

/// What `run` needs: where it keeps its id, certificate and pins, what it says it is, how it asks.
pub struct Options {
    pub dir: PathBuf,
    pub name: String,
    pub allow_plain: bool,
    pub announce: bool,
    /// The address to listen on; `0.0.0.0` means every address of both families, IPv4 and IPv6 on the same ports
    /// (PROTOCOL.md 2).
    pub listen: Ipv4Addr,
    /// The plain and the TLS control ports to try first; any free one when taken (0: any).
    pub plain_port: u16,
    pub tls_port: u16,
    /// Where the picture and the sound go: `player::Gst` for luch-recv's own window and sound card.
    pub media: Arc<dyn media::Media>,
}

/// ~/.config/luch-recv (or under $XDG_CONFIG_HOME).
pub fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("luch-recv")
}

/// The receiver id: made once and kept. An id from before, when it lived in ~/.config/luch, is moved over so that
/// senders keep knowing this computer.
pub fn receiver_id(dir: &std::path::Path) -> String {
    let file = dir.join("receiver-id");
    let read = |f: &std::path::Path| {
        std::fs::read_to_string(f)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };
    if let Some(id) = read(&file) {
        return id;
    }
    let old = dir.parent().map(|p| p.join("luch").join("receiver-id"));
    let id = old
        .as_deref()
        .and_then(read)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(&file, &id);
    id
}

pub fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .map(|s| s.trim().to_string())
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "linux".into())
}

#[cfg(feature = "desktop")]
const AVAHI: &str = "org.freedesktop.Avahi";
#[cfg(feature = "desktop")]
const AVAHI_SERVER: &str = "org.freedesktop.Avahi.Server";

/// The TXT record of section 1a: `tls` says this receiver speaks v1 there.
pub fn txt(id: &str, name: &str, decoders: &[&str], tls_port: u16) -> Vec<String> {
    txt_of("Linux", id, name, decoders, tls_port)
}

/// The TXT record of a receiver whose model is `model` (`media::About::model`).
pub fn txt_of(model: &str, id: &str, name: &str, decoders: &[&str], tls_port: u16) -> Vec<String> {
    let dec: Vec<&str> = decoders
        .iter()
        .map(|d| match *d {
            luch_proto::session::AV1 => "av1", // as Android says it
            d => d.trim_start_matches("video/"),
        })
        .collect();
    let mut t = vec![
        format!("v={}", luch_proto::VERSION),
        format!("id={id}"),
        format!("name={name}"),
        format!("model={model}"),
        format!("dec={}", dec.join(",")),
    ];
    if tls_port > 0 {
        t.push(format!("tls={tls_port}"));
    }
    t
}

#[cfg(feature = "desktop")]
/// Avahi's interface index and protocol for each interface of `on` (-1 for both families, 0 IPv4, 1 IPv6). Nothing
/// to name (no address read, or no interface of the plan found by its name): every interface, in the families it
/// listens on (`both`), as before.
fn avahi_targets(
    on: &[(String, bool, bool)],
    both: bool,
    index: impl Fn(&str) -> u32,
) -> Vec<(i32, i32)> {
    let named: Vec<(i32, i32)> = on
        .iter()
        .filter_map(|(n, v4, v6)| {
            let i = index(n);
            (i != 0).then_some((
                i as i32,
                match (v4, v6) {
                    (true, true) => -1,
                    (true, false) => 0,
                    _ => 1,
                },
            ))
        })
        .collect();
    if named.is_empty() {
        return vec![(-1, if both { -1 } else { 0 })];
    }
    named
}

#[cfg(feature = "desktop")]
/// An interface's index and Avahi's protocol on it (`avahi_targets`).
type Target = (i32, i32);

#[cfg(feature = "desktop")]
/// What changes between two sets of targets: those to withdraw, then those to add (in that order, so that the
/// every-interface registration never meets a named one of the same service).
fn target_changes(was: &[Target], now: &[Target]) -> (Vec<Target>, Vec<Target>) {
    (
        was.iter().filter(|t| !now.contains(t)).copied().collect(),
        now.iter().filter(|t| !was.contains(t)).copied().collect(),
    )
}

#[cfg(feature = "desktop")]
/// The service in Avahi (PROTOCOL.md 2): one entry group per interface it is registered on, so that a change on one
/// interface (a cable pulled, Wi-Fi joined, an address no longer tentative) withdraws nothing on the others.
struct Avahi {
    sys: Connection,
    groups: Vec<((i32, i32), OwnedObjectPath)>,
    name: String,
    port: u16,
    txt: Vec<Vec<u8>>,
}

#[cfg(feature = "desktop")]
impl Avahi {
    async fn new(name: &str, port: u16, txt: &[String]) -> zbus::Result<Self> {
        Ok(Self {
            sys: Connection::system().await?,
            groups: Vec::new(),
            name: format!("{name} \u{b7} Luch"),
            port,
            txt: txt.iter().map(|t| t.clone().into_bytes()).collect(),
        })
    }

    /// Registered on `now` alone: the groups of targets gone freed first, then one made for each new target.
    async fn sync(&mut self, now: &[(i32, i32)]) -> zbus::Result<()> {
        let was: Vec<(i32, i32)> = self.groups.iter().map(|g| g.0).collect();
        let (gone, new) = target_changes(&was, now);
        let eg = Some("org.freedesktop.Avahi.EntryGroup");
        for t in gone {
            if let Some(i) = self.groups.iter().position(|g| g.0 == t) {
                let (_, path) = self.groups.remove(i);
                let _ = self
                    .sys
                    .call_method(Some(AVAHI), &path, eg, "Free", &())
                    .await;
            }
        }
        for (iface, proto) in new {
            let group: OwnedObjectPath = self
                .sys
                .call_method(Some(AVAHI), "/", Some(AVAHI_SERVER), "EntryGroupNew", &())
                .await?
                .body()
                .deserialize()?;
            let args = (
                iface,
                proto,
                0u32,
                self.name.as_str(),
                luch_proto::RECEIVER_TYPE,
                "",
                "",
                self.port,
                self.txt.clone(),
            );
            let added = async {
                self.sys
                    .call_method(Some(AVAHI), &group, eg, "AddService", &args)
                    .await?;
                self.sys
                    .call_method(Some(AVAHI), &group, eg, "Commit", &())
                    .await
            }
            .await;
            match added {
                Ok(_) => self.groups.push(((iface, proto), group)),
                Err(e) => {
                    let _ = self
                        .sys
                        .call_method(Some(AVAHI), &group, eg, "Free", &())
                        .await;
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

#[cfg(feature = "desktop")]
fn index_of(n: &str) -> u32 {
    std::ffi::CString::new(n)
        // SAFETY: a plain lookup by a valid C string.
        .map(|c| unsafe { libc::if_nametoindex(c.as_ptr()) })
        .unwrap_or(0)
}

#[cfg(feature = "desktop")]
/// Announces the receiver and keeps it on the interfaces of now: Wi-Fi joined after the start, a cable pulled, an
/// interface made anew under its name (another index) are registered anew within `every`; a registration that
/// failed is tried again then.
async fn announce_and_follow(mut av: Avahi, listen: Ipv4Addr, every: std::time::Duration) {
    let both = listen.is_unspecified();
    let mut told = None;
    loop {
        let on = announce_ifaces(&announced_on(listen, None));
        let now = avahi_targets(&on, both, index_of);
        let was: Vec<(i32, i32)> = av.groups.iter().map(|g| g.0).collect();
        if now != was || told.is_none() {
            match av.sync(&now).await {
                Ok(()) => {
                    if told.as_ref() != Some(&on) {
                        eprintln!("[luch-recv] announced on {}", names(&on));
                    }
                    told = Some(on);
                }
                Err(e) => {
                    eprintln!("[luch-recv] cannot announce on the network ({e}); tried again")
                }
            }
        }
        tokio::time::sleep(every).await;
    }
}

/// `wlan0, eth0` for a log, or what it means when there is none.
pub fn names(on: &[(String, bool, bool)]) -> String {
    if on.is_empty() {
        return "every interface (none read)".into();
    }
    on.iter()
        .map(|(n, _, _)| n.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

async fn listen(ip: Ipv4Addr, port: u16) -> std::io::Result<TcpListener> {
    if ip.is_unspecified() {
        return both(port).or_else(|_| both(0));
    }
    match TcpListener::bind((ip, port)).await {
        Ok(l) => Ok(l),
        Err(_) => TcpListener::bind((ip, 0)).await,
    }
}

/// A listener on every address of both families on `port` (0: any): IPv6 with IPV6_V6ONLY off, so that an IPv4
/// sender comes as `::ffff:a.b.c.d` (control::canonical reads it as IPv4), else IPv4 alone where IPv6 is off.
fn both(port: u16) -> std::io::Result<TcpListener> {
    use socket2::{Domain, Socket, Type};
    use std::net::{Ipv6Addr, SocketAddr};
    let v6 = (|| {
        let s = Socket::new(Domain::IPV6, Type::STREAM, None)?;
        s.set_only_v6(false)?;
        s.set_reuse_address(true)?;
        s.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
        Ok::<_, std::io::Error>(s)
    })();
    let s = match v6 {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => return Err(e),
        Err(_) => {
            let s = Socket::new(Domain::IPV4, Type::STREAM, None)?;
            s.set_reuse_address(true)?;
            s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, port)).into())?;
            s
        }
    };
    s.listen(128)?;
    s.set_nonblocking(true)?;
    TcpListener::from_std(s.into())
}

/// This computer's own addresses, IPv6 ones with their flags (/proc/net/if_inet6: a temporary or deprecated one is
/// never put in a link).
pub fn own_addresses() -> Vec<luch_proto::addr::Own> {
    let mut out = Vec::new();
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, freed below; each entry is read by its family.
    unsafe {
        if libc::getifaddrs(&mut list) == 0 {
            let mut cur = list;
            while !cur.is_null() {
                let a = (*cur).ifa_addr;
                if !a.is_null() && (*a).sa_family as i32 == libc::AF_INET {
                    let sin = &*(a as *const libc::sockaddr_in);
                    out.push(luch_proto::addr::Own {
                        ip: Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).into(),
                        iface: std::ffi::CStr::from_ptr((*cur).ifa_name)
                            .to_string_lossy()
                            .into_owned(),
                        temporary: false,
                    });
                }
                cur = (*cur).ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    let v6 = std::fs::read_to_string("/proc/net/if_inet6").unwrap_or_default();
    out.extend(own_v6(&v6));
    out
}

/// The interfaces of the IPv4 and the IPv6 default routes (/proc/net/route, /proc/net/ipv6_route): an IPv6 reject
/// route (RTF_REJECT, the kernel's own on lo) is none.
pub fn default_route_ifaces(v4: &str, v6: &str) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for l in v4.lines().skip(1) {
        let f: Vec<_> = l.split_whitespace().collect();
        if f.len() >= 8 && f[1] == "00000000" && f[7] == "00000000" {
            out.insert(f[0].to_string());
        }
    }
    for l in v6.lines() {
        let f: Vec<_> = l.split_whitespace().collect();
        let reject = f
            .get(8)
            .and_then(|x| u32::from_str_radix(x, 16).ok())
            .is_none_or(|x| x & 0x0200 != 0);
        if f.len() >= 10 && f[0].bytes().all(|b| b == b'0') && f[1] == "00" && !reject {
            out.insert(f[9].to_string());
        }
    }
    out
}

/// This computer's interfaces for `announce_plan`: up and running or not, loopback or not, their addresses (a
/// tentative IPv6 one left out), whether a default route goes through them.
pub fn interfaces() -> Vec<luch_proto::addr::Iface> {
    let mut out: Vec<luch_proto::addr::Iface> = Vec::new();
    let defaults = default_route_ifaces(
        &std::fs::read_to_string("/proc/net/route").unwrap_or_default(),
        &std::fs::read_to_string("/proc/net/ipv6_route").unwrap_or_default(),
    );
    let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
    // SAFETY: getifaddrs fills `list`, freed below; each entry is read by its family.
    unsafe {
        if libc::getifaddrs(&mut list) == 0 {
            let mut cur = list;
            while !cur.is_null() {
                let name = std::ffi::CStr::from_ptr((*cur).ifa_name)
                    .to_string_lossy()
                    .into_owned();
                let flags = (*cur).ifa_flags;
                let a = (*cur).ifa_addr;
                let ip: Option<std::net::IpAddr> = if a.is_null() {
                    None
                } else if (*a).sa_family as i32 == libc::AF_INET {
                    let sin = &*(a as *const libc::sockaddr_in);
                    Some(Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr)).into())
                } else if (*a).sa_family as i32 == libc::AF_INET6 {
                    let sin = &*(a as *const libc::sockaddr_in6);
                    Some(std::net::Ipv6Addr::from(sin.sin6_addr.s6_addr).into())
                } else {
                    None
                };
                let i = match out.iter().position(|i| i.name == name) {
                    Some(i) => i,
                    None => {
                        out.push(luch_proto::addr::Iface {
                            up: flags & libc::IFF_UP as u32 != 0
                                && flags & libc::IFF_RUNNING as u32 != 0,
                            loopback: flags & libc::IFF_LOOPBACK as u32 != 0,
                            default_route: defaults.contains(&name),
                            name,
                            addrs: Vec::new(),
                        });
                        out.len() - 1
                    }
                };
                if let Some(ip) = ip.filter(|ip| !out[i].addrs.contains(ip)) {
                    out[i].addrs.push(ip);
                }
                cur = (*cur).ifa_next;
            }
            libc::freeifaddrs(list);
        }
    }
    let tentative: Vec<std::net::IpAddr> = std::fs::read_to_string("/proc/net/if_inet6")
        .unwrap_or_default()
        .lines()
        .filter_map(|l| {
            let f: Vec<_> = l.split_whitespace().collect();
            let flags = u32::from_str_radix(f.get(4)?, 16).ok()?;
            (flags & 0x40 != 0)
                .then(|| u128::from_str_radix(f.first()?, 16).ok())
                .flatten()
                .map(|b| std::net::Ipv6Addr::from(b).into())
        })
        .collect();
    for i in &mut out {
        i.addrs.retain(|a| !tentative.contains(a));
    }
    out
}

/// Which of this computer's addresses a receiver listening on `listen` announces, on which interface (PROTOCOL.md 2,
/// luch_proto::addr::announce): on every address (`0.0.0.0`, both families), its LAN interfaces' (never a Docker or a
/// VM's bridge, a VPN's tunnel unless it is the only network), `only` alone when it names one of them; on one IPv4
/// address, that one alone.
pub fn announce_plan(
    ifaces: &[luch_proto::addr::Iface],
    listen: Ipv4Addr,
    only: Option<&str>,
) -> Vec<(String, std::net::IpAddr)> {
    if listen.is_unspecified() {
        return luch_proto::addr::announce(ifaces, luch_proto::addr::Listens::Both, only);
    }
    ifaces
        .iter()
        .filter(|i| i.addrs.contains(&std::net::IpAddr::V4(listen)))
        .map(|i| (i.name.clone(), std::net::IpAddr::V4(listen)))
        .take(1)
        .collect()
}

/// The interfaces of a plan, once each in its order, with whether it has an IPv4 and an IPv6 address there: what the
/// service is registered on.
pub fn announce_ifaces(plan: &[(String, std::net::IpAddr)]) -> Vec<(String, bool, bool)> {
    let mut out: Vec<(String, bool, bool)> = Vec::new();
    for (name, ip) in plan {
        let i = match out.iter().position(|(n, _, _)| n == name) {
            Some(i) => i,
            None => {
                out.push((name.clone(), false, false));
                out.len() - 1
            }
        };
        if ip.is_ipv4() {
            out[i].1 = true;
        } else {
            out[i].2 = true;
        }
    }
    out
}

/// What this computer announces listening on `listen` (`announce_plan` of its own interfaces).
pub fn announced_on(listen: Ipv4Addr, only: Option<&str>) -> Vec<(String, std::net::IpAddr)> {
    announce_plan(&interfaces(), listen, only)
}

/// The lines of /proc/net/if_inet6 (`<32 hex> <index> <prefix> <scope> <flags> <name>`); IFA_F_TEMPORARY 0x01,
/// IFA_F_DEPRECATED 0x20, IFA_F_TENTATIVE 0x40.
fn own_v6(text: &str) -> Vec<luch_proto::addr::Own> {
    text.lines()
        .filter_map(|l| {
            let f: Vec<_> = l.split_whitespace().collect();
            let bits = u128::from_str_radix(f.first()?, 16).ok()?;
            let flags = u32::from_str_radix(f.get(4)?, 16).ok()?;
            Some(luch_proto::addr::Own {
                ip: std::net::Ipv6Addr::from(bits).into(),
                iface: f.get(5)?.to_string(),
                temporary: flags & (0x01 | 0x20 | 0x40) != 0,
            })
        })
        .collect()
}

/// The link a person gives a sender for this receiver (PROTOCOL.md 1e, no token: luch-recv shows no QR code): its
/// IPv4 address, else a stable global or unique-local IPv6 one, else its link-local one, in brackets and without a
/// zone. None without an address on a LAN.
pub fn own_link(addrs: &[luch_proto::addr::Own], port: u16) -> Option<String> {
    let host = luch_proto::addr::url_host(luch_proto::addr::own_host(addrs)?);
    Some(format!("luch://connect?host={host}&port={port}"))
}

/// A receiver listening and announced: the ports it took, and the tasks that serve them.
pub struct Running {
    pub receiver: Arc<control::Receiver>,
    pub plain_port: u16,
    pub tls_port: u16,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Running {
    /// Serves until the process is stopped.
    pub async fn wait(mut self) {
        for t in std::mem::take(&mut self.tasks) {
            let _ = t.await;
        }
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

pub async fn start(opts: Options, prompt: Arc<dyn desktop::Prompt>) -> std::io::Result<Running> {
    let id = receiver_id(&opts.dir);
    let identity = match tls::Identity::load(&opts.dir) {
        Ok(i) => Some(i),
        Err(e) => {
            eprintln!("[luch-recv] no TLS port, older senders only: {e}");
            None
        }
    };
    let gate = gate::Gate::load(Some(opts.dir.join("paired.json")));
    let rx = Arc::new(control::Receiver::new(
        id,
        opts.name.clone(),
        identity,
        gate,
        prompt,
        opts.allow_plain,
        opts.media,
    ));
    let plain = listen(opts.listen, opts.plain_port).await?;
    let plain_port = plain.local_addr()?.port();
    let mut tasks = vec![tokio::spawn(control::serve_plain(plain, rx.clone()))];
    let mut tls_port = 0;
    if rx.tls.is_some() {
        let l = listen(opts.listen, opts.tls_port).await?;
        tls_port = l.local_addr()?.port();
        rx.tls_port
            .store(tls_port, std::sync::atomic::Ordering::Relaxed);
        tasks.push(tokio::spawn(control::serve_tls(l, rx.clone())));
    }
    let decoders: Vec<&str> = rx
        .caps
        .decoders
        .iter()
        .flatten()
        .map(String::as_str)
        .collect();
    let hw = rx.caps.hw.clone().unwrap_or_default();
    let hardware: Vec<String> = hw
        .video
        .iter()
        .flatten()
        .map(|(m, d)| format!("{m} by {}", d.decoder.as_deref().unwrap_or("?")))
        .collect();
    let sound: Vec<&str> = hw.audio.iter().flatten().map(String::as_str).collect();
    eprintln!(
        "[luch-recv] {} id={} on port {plain_port}, TLS {tls_port}, decodes {}{}, sound {}",
        rx.name,
        rx.id,
        if decoders.is_empty() {
            "nothing (install the GStreamer plugins)".to_string()
        } else {
            decoders.join(", ")
        },
        if hardware.is_empty() {
            ", none in hardware".to_string()
        } else {
            format!(" (in hardware: {})", hardware.join(", "))
        },
        sound.join(", ")
    );
    // What it is reached at: every address when it listens on all, else the one it listens on.
    let reached: Vec<luch_proto::addr::Own> = if opts.listen.is_unspecified() {
        own_addresses()
    } else {
        own_addresses()
            .into_iter()
            .filter(|o| o.ip == std::net::IpAddr::V4(opts.listen))
            .collect()
    };
    if let Some(link) = own_link(&reached, plain_port) {
        eprintln!("[luch-recv] senders add it by hand with `luchctl add {link}`");
    }
    #[cfg(feature = "desktop")]
    if opts.announce {
        let model = rx.media.about().model;
        let txt = txt_of(&model, &rx.id, &rx.name, &decoders, tls_port);
        match Avahi::new(&rx.name, plain_port, &txt).await {
            Ok(av) => tasks.push(tokio::spawn(announce_and_follow(
                av,
                opts.listen,
                std::time::Duration::from_secs(15),
            ))),
            Err(e) => eprintln!(
                "[luch-recv] cannot announce on the network ({e}); senders must use the address"
            ),
        }
    }
    #[cfg(not(feature = "desktop"))]
    if opts.announce {
        eprintln!("[luch-recv] built without Avahi (the desktop feature): the program announces this receiver itself");
    }
    Ok(Running {
        receiver: rx,
        plain_port,
        tls_port,
        tasks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iface(name: &str, addrs: &[&str], default_route: bool) -> luch_proto::addr::Iface {
        luch_proto::addr::Iface {
            name: name.into(),
            addrs: addrs.iter().map(|a| a.parse().unwrap()).collect(),
            up: true,
            loopback: name == "lo",
            default_route,
        }
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn avahi_is_given_each_interface_in_its_families() {
        let index = |n: &str| match n {
            "wlan0" => 3,
            "eth0" => 2,
            _ => 0,
        };
        let on = vec![
            ("wlan0".to_string(), true, true),
            ("eth0".to_string(), true, false),
            ("gone0".to_string(), true, true),
        ];
        assert_eq!(avahi_targets(&on, true, index), [(3, -1), (2, 0)]);
        assert_eq!(
            avahi_targets(&[("wlan0".into(), false, true)], true, index),
            [(3, 1)]
        );
        // Nothing read: every interface, in the families it listens on.
        assert_eq!(avahi_targets(&[], true, index), [(-1, -1)]);
        assert_eq!(avahi_targets(&[], false, index), [(-1, 0)]);
        // Nothing found by its name either.
        assert_eq!(
            avahi_targets(&[("gone0".into(), true, true)], false, index),
            [(-1, 0)]
        );
    }

    /// Only what changed is withdrawn and added: Ethernet pulled leaves Wi-Fi's registration alone; an interface made
    /// anew under its name (another index) is registered anew; the every-interface one goes before named ones come.
    #[cfg(feature = "desktop")]
    #[test]
    fn only_what_changed_is_registered_anew() {
        assert_eq!(
            target_changes(&[(3, -1), (2, 0)], &[(3, -1)]),
            (vec![(2, 0)], vec![])
        );
        assert_eq!(
            target_changes(&[(3, -1)], &[(7, -1)]),
            (vec![(3, -1)], vec![(7, -1)])
        );
        assert_eq!(
            target_changes(&[(-1, -1)], &[(3, -1)]),
            (vec![(-1, -1)], vec![(3, -1)])
        );
        // An IPv6 address no longer tentative: that interface alone, in both families now.
        assert_eq!(
            target_changes(&[(3, 0), (2, 0)], &[(3, -1), (2, 0)]),
            (vec![(3, 0)], vec![(3, -1)])
        );
        // The same set in another order (the default route moved): nothing.
        assert_eq!(
            target_changes(&[(3, -1), (2, 0)], &[(2, 0), (3, -1)]),
            (vec![], vec![])
        );
    }

    /// The interfaces of the default routes, IPv4's and IPv6's: a reject route on lo (the kernel's own) is none.
    #[test]
    fn the_default_routes_interfaces() {
        let v4 =
            "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
                  wlan0\t00000000\t0100A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
                  docker0\t000011AC\t00000000\t0001\t0\t0\t0\t0000FFFF\t0\t0\t0\n";
        let v6 = "00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                  fe800000000000000000000000000001 00000258 00000001 00000000 00450003   eth1\n\
                  00000000000000000000000000000000 00 00000000000000000000000000000000 00 \
                  00000000000000000000000000000000 ffffffff 00000001 00000000 00200200       lo\n";
        let mut got: Vec<String> = default_route_ifaces(v4, v6).into_iter().collect();
        got.sort();
        assert_eq!(got, ["eth1", "wlan0"]);
    }

    /// The field report's case (PROTOCOL.md 2, spec/addresses.json `announce`): announced on Wi-Fi alone, never on
    /// Docker's bridges, and only the address it listens on when it listens on one.
    #[test]
    fn it_is_announced_only_where_it_is_reached() {
        let ifaces = [
            iface("lo", &["127.0.0.1", "::1"], false),
            iface("wlan0", &["192.168.0.26", "fe80::649:ab55:1ba4:f7dc"], true),
            iface("docker0", &["172.17.0.1", "fe80::42:acff:fe11:1"], false),
            iface(
                "br-3f2a9c",
                &["172.18.0.1", "fe80::1c78:19ff:fe7f:d6dd"],
                false,
            ),
            iface("veth12ab", &["fe80::9c3b:aff:fe00:1"], false),
        ];
        let at = |l: &str| {
            announce_plan(&ifaces, l.parse().unwrap(), None)
                .into_iter()
                .map(|(i, a)| format!("{i} {a}"))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            at("0.0.0.0"),
            ["wlan0 192.168.0.26", "wlan0 fe80::649:ab55:1ba4:f7dc"]
        );
        assert_eq!(at("192.168.0.26"), ["wlan0 192.168.0.26"]);
        assert_eq!(at("10.9.9.9"), Vec::<String>::new());
        // The interface each is registered on, by name, once.
        assert_eq!(
            announce_ifaces(&announce_plan(&ifaces, "0.0.0.0".parse().unwrap(), None)),
            [("wlan0".to_string(), true, true)]
        );
        assert_eq!(
            announce_ifaces(&announce_plan(
                &ifaces,
                "192.168.0.26".parse().unwrap(),
                None
            )),
            [("wlan0".to_string(), true, false)]
        );
    }

    /// The link written for a person (PROTOCOL.md 1e): IPv4 first, a stable IPv6 one in brackets, else link-local
    /// without its zone; never a temporary one, a VPN's or loopback.
    #[test]
    fn the_link_names_ipv4_then_a_stable_ipv6_in_brackets() {
        let v6 = own_v6(
            "00000000000000000000000000000001 01 80 10 80       lo\n\
             fe800000000000000000000000000001 02 40 20 80    wlan0\n\
             20010db8000000000000000000000099 02 40 00 01    wlan0\n\
             20010db8000000000000000000000020 02 40 00 00    wlan0\n\
             fd000008000000000000000000000005 03 40 00 00      wg0\n",
        );
        assert_eq!(
            own_link(&v6, 47800).as_deref(),
            Some("luch://connect?host=[2001:db8::20]&port=47800")
        );
        assert_eq!(
            own_link(&v6[..3], 47800).as_deref(),
            Some("luch://connect?host=[fe80::1]&port=47800")
        );
        let mut all = v6.clone();
        all.push(luch_proto::addr::Own {
            ip: [192, 168, 1, 20].into(),
            iface: "wlan0".into(),
            temporary: false,
        });
        assert_eq!(
            own_link(&all, 47800).as_deref(),
            Some("luch://connect?host=192.168.1.20&port=47800")
        );
        assert_eq!(own_link(&v6[..1], 47800), None);
        // What luchd reads back from it.
        let l =
            luch_proto::addr::read_link("luch://connect?host=[2001:db8::20]&port=47800").unwrap();
        assert_eq!(l.host.to_string(), "2001:db8::20");
    }

    #[test]
    fn the_txt_record_names_the_tls_port() {
        let t = txt(
            "abc",
            "Linux Laptop",
            &["video/avc", "video/hevc", "video/av01"],
            47802,
        );
        assert_eq!(
            t,
            vec![
                "v=0",
                "id=abc",
                "name=Linux Laptop",
                "model=Linux",
                "dec=avc,hevc,av1",
                "tls=47802"
            ]
        );
        assert!(!txt("abc", "x", &["video/avc"], 0)
            .iter()
            .any(|e| e.starts_with("tls=")));
    }

    #[test]
    fn the_receiver_id_is_kept_and_an_older_one_moved_over() {
        let base = std::env::temp_dir().join(format!("luch-recv-cfg-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(base.join("luch")).unwrap();
        std::fs::write(base.join("luch").join("receiver-id"), "old-id\n").unwrap();
        let dir = base.join("luch-recv");
        assert_eq!(receiver_id(&dir), "old-id");
        std::fs::remove_dir_all(base.join("luch")).unwrap();
        assert_eq!(receiver_id(&dir), "old-id", "kept in its own directory now");
        std::fs::remove_dir_all(base).unwrap();
    }
}
