//! luch-recv: a Luch receiver for Linux. It announces itself like a TV does, takes a sender's screen and sound (a
//! phone, another computer) and shows it in a window of its own; a compositor can float that window (title
//! `luch-recv`).

use luch_recv::{desktop, gate, player, Options};
use std::{net::Ipv4Addr, sync::Arc};

// println! that ends quietly on a closed stdout (`luch-recv paired | head -1`).
macro_rules! println {
    ($($t:tt)*) => { luch_proto::out(format_args!("{}\n", format_args!($($t)*))) };
}

const USAGE: &str = "\
luch-recv: shows another device's screen and plays its sound here (a Luch receiver)

usage: luch-recv [options]          run until stopped; senders list \"<host> · Luch\"
       luch-recv paired             the senders paired with this computer
       luch-recv forget NAME|--all  forget a paired sender (by name or id), or all of them
       luch-recv --version          the version

options:
  --allow            let senders without encryption (older ones, the plain port) in without asking
  --name NAME        the name senders list (default: the host name)
  --window WxH       the box the window opens within, at the stream's proportions (default 1280x800);
                     `native` opens it at the stream's own size
  --display WxH[@Hz] announce this monitor mode in hw.display (e.g. 2560x1440@240 for virtual displays)
  --output NAME      open fullscreen on this Wayland output (e.g. DP-1, DP-2)
  --audio-buffer MS  the sound device's buffer (default 20)
  --audio-wait MS    the most the sound waits for a slow network (default 30; more rides out longer Wi-Fi stalls
                     whole, at that much more delay)
  --prefer-pcm       ask senders for raw PCM sound rather than Opus (no codec in the way, about 1.5 Mbit/s)
  --no-announce      do not announce on the network (senders must be given the address)

In the window, the keyboard, mouse and touch screen control the shown computer once its person allows it
(asked there on first use); Ctrl+Alt+Esc lets go, and takes control back.

LUCH_RECV_VIDEO_SINK / LUCH_RECV_AUDIO_SINK replace autovideosink / autoaudiosink (a GStreamer description).
LUCH_RECV_AUDIO_TAP=FILE.wav writes the sound played to a WAV file (docs/audio.md).
LUCH_RECV_DEBUG=1 prints every datagram.";

fn main() {
    // Crashes and failures reach the developers by themselves (luch_proto::crash; `luchctl reports auto off`).
    luch_proto::crash::install("luch-recv", env!("CARGO_PKG_VERSION"));
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dir = luch_recv::config_dir();
    match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => return println!("{USAGE}"),
        Some("-V" | "--version") => return println!("luch-recv {}", env!("CARGO_PKG_VERSION")),
        Some("paired") => {
            let g = gate::Gate::load(Some(dir.join("paired.json")));
            let list = g.paired();
            if list.is_empty() {
                println!("no sender is paired with this computer");
            }
            for s in list {
                println!(
                    "{}  (id {}, fingerprint {}…)",
                    s.name,
                    s.id,
                    &s.fp[..16.min(s.fp.len())]
                );
            }
            return;
        }
        Some("forget") => {
            let who = match args.get(1).map(String::as_str) {
                Some("--all") => None,
                Some(w) => Some(w),
                None => {
                    eprintln!("forget whom? luch-recv forget NAME, or --all");
                    std::process::exit(2);
                }
            };
            let n = gate::Gate::load(Some(dir.join("paired.json"))).forget(who);
            println!(
                "forgot {n} sender{}; restart luch-recv if it runs",
                if n == 1 { "" } else { "s" }
            );
            return;
        }
        _ => {}
    }
    let mut media = player::Config::default();
    if let Ok(s) = std::env::var("LUCH_RECV_VIDEO_SINK") {
        media.video_sink = s;
    }
    if let Ok(s) = std::env::var("LUCH_RECV_AUDIO_SINK") {
        media.audio_sink = s;
    }
    media.tap = std::env::var_os("LUCH_RECV_AUDIO_TAP").map(Into::into);
    let mut opts = Options {
        dir,
        name: luch_recv::host_name(),
        allow_plain: false,
        announce: true,
        listen: Ipv4Addr::UNSPECIFIED,
        plain_port: luch_proto::CONTROL_PORT,
        tls_port: 47802,
        media: Arc::new(player::Gst::new(player::Config::default())),
    };
    let mut it = args.into_iter();
    while let Some(a) = it.next() {
        let mut value = |what: &str| {
            it.next().unwrap_or_else(|| {
                eprintln!("{a} needs {what}\n\n{USAGE}");
                std::process::exit(2)
            })
        };
        match a.as_str() {
            "--allow" => opts.allow_plain = true,
            "--no-announce" => opts.announce = false,
            "--prefer-pcm" => media.prefer_pcm = true,
            "--name" => opts.name = value("a name"),
            "--window" => {
                let v = value("WxH or native");
                media.window = if v == "native" {
                    None
                } else {
                    match luch_proto::session::parse_size(&v) {
                        Some(s) => Some(s),
                        None => {
                            eprintln!("--window: WxH (1280x800) or native, not {v}");
                            std::process::exit(2)
                        }
                    }
                }
            }
            "--display" => {
                let v = value("WxH or WxH@Hz");
                let (wh, hz) = match v.split_once('@') {
                    Some((s, r)) => match r.parse::<u32>() {
                        Ok(hz) if (24..=480).contains(&hz) => (s, Some(hz)),
                        _ => {
                            eprintln!("--display: refresh rate must be 24..=480 Hz, not {r}");
                            std::process::exit(2)
                        }
                    },
                    None => (v.as_str(), None),
                };
                match luch_proto::session::parse_size(wh) {
                    Some((w, h)) => media.display = Some((w, h, hz)),
                    None => {
                        eprintln!("--display: WxH[@Hz] (e.g. 2560x1440@240), not {v}");
                        std::process::exit(2)
                    }
                }
            }
            "--output" => {
                media.output = Some(value("Wayland output name (e.g. DP-1)"));
            }
            "--audio-wait" => {
                media.audio_wait_ms = match value("milliseconds").parse::<u32>() {
                    Ok(ms) if ms <= 1000 => ms,
                    _ => {
                        eprintln!("--audio-wait: 0 to 1000 ms");
                        std::process::exit(2)
                    }
                }
            }
            "--audio-buffer" => {
                media.audio_buffer_ms = match value("milliseconds").parse::<u32>() {
                    Ok(ms) if (5..=500).contains(&ms) => ms,
                    _ => {
                        eprintln!("--audio-buffer: 5 to 500 ms");
                        std::process::exit(2)
                    }
                }
            }
            other => {
                eprintln!("unknown option {other}\n\n{USAGE}");
                std::process::exit(2)
            }
        }
    }
    opts.media = Arc::new(player::Gst::new(media));
    gstreamer::glib::set_prgname(Some("luch-recv"));
    let rt = tokio::runtime::Runtime::new().expect("a tokio runtime");
    rt.block_on(async move {
        let prompt: Arc<dyn desktop::Prompt> = Arc::new(desktop::Desktop::connect().await);
        match luch_recv::start(opts, prompt).await {
            Ok(r) => r.wait().await,
            Err(e) => {
                eprintln!("[luch-recv] cannot listen: {e}");
                luch_proto::crash::error("startup", &format!("cannot listen: {e}"));
                luch_proto::crash::wait(std::time::Duration::from_secs(3));
                std::process::exit(1)
            }
        }
    });
}
