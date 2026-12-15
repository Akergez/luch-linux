//! luchctl — CLI for luchd over D-Bus (dev.luch.Luch1).

use futures_util::StreamExt;
use luch_proto::ReceiverRow;
use std::io::IsTerminal;

// print!/println! that end luchctl quietly on a closed stdout (`luchctl stats | head -1`): before the `mod` lines,
// so every module has them.
macro_rules! print {
    ($($t:tt)*) => { luch_proto::out(format_args!($($t)*)) };
}
macro_rules! println {
    () => { luch_proto::out(format_args!("\n")) };
    ($($t:tt)*) => { luch_proto::out(format_args!("{}\n", format_args!($($t)*))) };
}

mod choice;
mod desktop;
mod gateway;
mod integrations;
mod native;
mod progress;
mod receive;
mod report;
mod screens;
mod ways;

#[zbus::proxy(
    interface = "dev.luch.Luch1",
    default_service = "dev.luch.Luch1",
    default_path = "/dev/luch/Luch1"
)]
trait Luch1 {
    fn receivers(&self) -> zbus::Result<Vec<ReceiverRow>>;
    fn devices(&self) -> zbus::Result<String>;
    fn refresh(&self) -> zbus::Result<()>;
    fn refresh_levels(&self) -> zbus::Result<()>;
    fn connect(&self, id: &str) -> zbus::Result<String>;
    fn disconnect(&self, id: &str) -> zbus::Result<()>;
    fn mirror(&self, id: &str, source: &str) -> zbus::Result<()>;
    fn screens(&self) -> zbus::Result<String>;
    fn stop_mirror(&self, id: &str) -> zbus::Result<()>;
    fn stats(&self, id: &str) -> zbus::Result<String>;
    fn capabilities(&self, id: &str) -> zbus::Result<String>;
    fn info(&self, id: &str) -> zbus::Result<String>;
    fn set_audio(&self, id: &str, mode: &str) -> zbus::Result<()>;
    fn set_audio_format(&self, id: &str, format: &str) -> zbus::Result<()>;
    fn get_audio_format(&self, id: &str) -> zbus::Result<String>;
    fn set_mirror_mode(&self, id: &str, mode: &str) -> zbus::Result<()>;
    fn get_mirror_mode(&self, id: &str) -> zbus::Result<String>;
    fn forget_known(&self, id: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn default_audio_format(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_default_audio_format(&self, format: &str) -> zbus::Result<()>;
    fn reports(&self) -> zbus::Result<String>;
    fn report_url(&self, id: &str) -> zbus::Result<String>;
    fn dismiss_report(&self, id: &str) -> zbus::Result<()>;
    fn report(&self, text: &str, keep_names: bool) -> zbus::Result<String>;
    fn report_with(&self, text: &str, keep_names: bool, options: &str) -> zbus::Result<String>;
    fn tv_reports(&self) -> zbus::Result<String>;
    fn send_report(&self, path: &str) -> zbus::Result<String>;
    fn known(&self) -> zbus::Result<String>;
    fn wake(&self, id: &str) -> zbus::Result<String>;
    fn learn_wake(&self, id: &str, seconds: u32) -> zbus::Result<String>;
    fn set_wake(&self, id: &str, kind: &str, value: &str) -> zbus::Result<()>;
    fn cast(&self, id: &str, items: &[String], options: &str) -> zbus::Result<String>;
    fn media_cmd(&self, id: &str, cmd: &str) -> zbus::Result<()>;
    fn media_state(&self, id: &str) -> zbus::Result<String>;
    fn show_control(&self, id: &str, what: &str, by: f64) -> zbus::Result<()>;
    fn move_show(&self, from: &str, to: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn show_moved(&self, from: &str, to: &str, moved: bool, words: &str) -> zbus::Result<()>;
    fn stop_cast(&self, id: &str) -> zbus::Result<()>;
    fn set_nav(&self, id: &str, nav: &str) -> zbus::Result<()>;
    fn nav_failed(&self, id: &str, detail: &str) -> zbus::Result<()>;
    fn sleep(&self, id: &str) -> zbus::Result<()>;
    fn set_volume(&self, id: &str, what: &str) -> zbus::Result<String>;
    fn get_volume(&self, id: &str) -> zbus::Result<String>;
    fn doc_page(&self, id: &str, what: &str) -> zbus::Result<String>;
    fn pair(&self, id: &str, code: &str) -> zbus::Result<String>;
    fn cancel_pair(&self, id: &str) -> zbus::Result<bool>;
    fn pairing(&self, id: &str) -> zbus::Result<String>;
    fn paired(&self) -> zbus::Result<String>;
    fn forget(&self, id: &str) -> zbus::Result<()>;
    fn web_clients(&self) -> zbus::Result<String>;
    fn forget_web(&self, id: &str) -> zbus::Result<()>;
    fn approve_web(&self, request: &str, allow: bool) -> zbus::Result<()>;
    fn screen_asks(&self) -> zbus::Result<String>;
    fn answer_screen_ask(&self, id: &str, answer: &str) -> zbus::Result<()>;
    fn screen_ask_setting(&self, id: &str) -> zbus::Result<String>;
    fn set_screen_ask_setting(&self, id: &str, setting: &str) -> zbus::Result<()>;
    fn find(&self, mode: &str) -> zbus::Result<()>;
    fn find_status(&self) -> zbus::Result<String>;
    fn discovered(&self) -> zbus::Result<String>;
    fn add_receiver(&self, link: &str) -> zbus::Result<String>;
    fn direct(&self, key: &str) -> zbus::Result<String>;
    fn direct_off(&self) -> zbus::Result<String>;
    fn wifi_direct(&self) -> zbus::Result<String>;
    #[zbus(signal)]
    fn direct_changed(&self, status: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn find_progress(&self, status: &str) -> zbus::Result<()>;
    fn present(&self, id: &str, file: &str) -> zbus::Result<String>;
    fn annotate(&self, id: &str, msg: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn tray_icon(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_tray_icon(&self, choice: &str) -> zbus::Result<()>;
    fn integrations(&self) -> zbus::Result<String>;
    fn install_integration(&self, id: &str) -> zbus::Result<String>;
    fn remove_integration(&self, id: &str) -> zbus::Result<String>;
    #[zbus(property)]
    fn quiet(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn set_quiet(&self, mode: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn watch_device(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_watch_device(&self, on: bool) -> zbus::Result<()>;
    #[zbus(property)]
    fn local_in_step(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_local_in_step(&self, on: bool) -> zbus::Result<()>;
    fn latency_lab(&self, id: &str, on: bool) -> zbus::Result<String>;
    fn set_playout_delay(&self, id: &str, ms: u32) -> zbus::Result<()>;
    fn mirror_group(
        &self,
        ids: &[String],
        roles: &[String],
        source: &str,
        mode: &str,
    ) -> zbus::Result<()>;
    fn add_to_group(&self, member: &str, id: &str, role: &str) -> zbus::Result<()>;
    fn remove_from_group(&self, id: &str) -> zbus::Result<()>;
    fn set_offset(&self, id: &str, ms: f64) -> zbus::Result<()>;
    #[zbus(signal)]
    fn receivers_changed(&self) -> zbus::Result<()>;
    #[zbus(signal)]
    fn levels_changed(&self, id: &str, levels: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn mirror_failed(&self, id: &str, reason: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn media_state_changed(&self, id: &str, state: &str) -> zbus::Result<()>;
    #[zbus(signal)]
    fn media_go(&self, id: &str, to: &str) -> zbus::Result<()>;
    #[zbus(property)]
    fn sender_id(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn update(&self) -> zbus::Result<String>;
    #[zbus(property)]
    fn update_check(&self) -> zbus::Result<bool>;
    #[zbus(property)]
    fn set_update_check(&self, on: bool) -> zbus::Result<()>;
    fn check_update(&self) -> zbus::Result<String>;
    fn install_update(&self) -> zbus::Result<String>;
}

const USAGE: &str = "usage: luchctl [--pick] [list | levels | refresh | find [auto|all|mdns,scan,ble,sound,qr,direct,miracast] | add <link|host[:port]> | connect [r] | disconnect [r] | mirror [r] [fast|monitor[:NAME]|window[:XID]|virtual] [--way airplay|cast|...] | screens | stop [r] | stats [r] | watch | id
                | direct [r] | direct off
                | info [r] | audio [r] auto|on|off|sync | audio format [auto|opus|pcm [r]|default <r>] | mode [auto|latency|balance|quality [r]] | known forget <r> | reports | report <n> [open|dismiss] | reports auto [on|off]
                | report [--keep-names] [--send] [--join <report id>] [--file <path>]... [what happened] | reports tv
                | known | wake [r] | wake <r> learn | wake <r> mac|ble <value>|off | sleep [r]
                | cast [r] <file|link>... [--title T] [--start m:ss] [--sub file] [--relay] [--paused] [--way kind] [--interval s]
                | ways [r]
                | media [r] [play|pause|toggle|seek m:ss|skip s|rate x|audio id|sub id|sub off|next|prev|photo n|watch]
                | control [r] [play|pause|toggle|next|prev|stop|skip <s>] | move [r] <to>
                | volume [r] [0..100|+|-|mute|unmute] | page [r] next|prev|<n> | blank [r] on|off
                | present [r] <file> | quiet [ask|on|off] | watch-device [on|off] | browser install
                | tray [auto|on|off] | desktop [install|remove gnome-shell|plasma|phosh|nautilus|dolphin]
                | pair [r] [code] | paired | forget <r> | web [allow|deny <code> | forget <n>]
                | asks [<r> allow|allow_always|deny | <r> setting [first|ask|never]]
                | receive on|off|status | update [now|check|on|off] | wifi-direct
                | latency [on|off] [r] | latency analyze <video> [--out prefix] [--fps n] [--readout-ms ms]
                | delay [r] <ms> | delay default <ms>
                | group interactive|watch <r>[=role] <r>[=role]... [--source S] | group add <r>[=role]
                | group remove <r> | offset <r>|local <ms> | in-step [on|off]]
       r = receiver id or name, optional when there is only one; mirror defaults to fast; no arguments: interactive
       --pick: for a file manager's menu, with no terminal: the desktop's dialogs ask which receiver (and the files
       for a cast or present without any), take a pairing code and show what went wrong
       find: when the list stays empty (hotel Wi-Fi, a VPN): every address of the LAN, Bluetooth, then the TV's sound
       through the microphone and its QR code through the camera; add: a receiver by its QR link or address
       wifi-direct: whether this computer can reach Miracast TVs over Wi-Fi Direct, why not, and those heard lately
       (`find miracast` looks for them)
       direct: when no network joins this computer and the TV (guest Wi-Fi, no common LAN): asked over Bluetooth, the
       TV makes its own Wi-Fi network; this computer leaves its Wi-Fi for it while showing and comes back when the
       session ends or on `direct off`; r here is the TV's name or the start of its id, as `find direct` says it
       wake: turns on a receiver luchd has talked to before (Wake-on-LAN, or the remote's Bluetooth signal that
       `wake <r> learn` picks up while you press the remote's power key with the receiver off)
       cast: photos, or a video or sound the receiver plays itself in its own quality; a link is fetched by the
       receiver, or with --relay through this computer (a VPN, a login); --interval: several photos as a slideshow
       on a TV without Luch; media: control it, no word: its state
       levels: each TV's volume and battery (a Luch TV, Google Cast, DLNA), asked now; list shows the last known in
       LEVELS: 🔊 35% (🔇 muted), 🔋 80% (🔌 charging, 🪫 low)
       control: what a Luch TV shows, whoever shows it (list says it after LEVELS: ▶ showing Film from Phone), and
       its controls; play, pause, next... are sent from any computer paired with the TV
       ways: how luchd reaches a TV (Luch, Google Cast, DLNA...), what each way is and why to pick it; list shows them
       in WAY, the one in use first, and what it can in CAN (mirror(slow): the screen goes over DLNA as a live
       video, several seconds late, a TV's last way); cast --way picks another one than luchd would
       mirror audio: this computer's sound only, the TV as a speaker showing what plays (its remote's keys control
       the player here); also to an AirPlay speaker, TV, Apple TV or Mac (kind airplay; `volume` and `stop` too),
       a Google Cast speaker or speaker group, or a DLNA renderer (a live stream they play seconds behind: CAN
       says ~3s; `volume` and `stop` too);
       mirror to an Apple TV or an AirPlay 2 TV (LG, Samsung, Sony, Vizio, a Mac) shows the screen there with its
       sound (LUCH_AIRPLAY_LATENCY=low|normal|wireless|ms); cast plays a file or link on it (the TV fetches it)
       cast also takes PDF, office files, text and code (others through LibreOffice)
       present: shows a PDF or a presentation on the receiver and opens the presenter view here (current and
       next slide, notes, timer; the mouse is a laser pointer, dragging draws, a clicker turns the slides)
       audio format: the sound as Opus (small) or raw PCM (no codec, about 1.5 Mbit/s); auto: the receiver's own
       order. Alone it is the one for every receiver; with a receiver, that one's own (default: back to the one for all)
       mode: what mirroring to a TV without Luch (Cast, Miracast) leans to: latency (the least delay: Full HD, the
       shortest buffer), quality (4K where the TV takes it, a longer buffer, always 60 fps) or balance; auto is the
       balance. Alone it is the one for every TV; with a receiver, that one's own
       known forget: luchd forgets a receiver it has talked to (no longer offered to turn on); its pairing stays
       quiet: hide notification banners while presenting or mirroring (ask: the GNOME extension asks once)
       watch-device: watch the TV's heat (off by default): on, a hot TV shows a badge over the picture
       from the next mirroring on
       tray: the tray icon; auto shows it where the desktop has a tray and neither Luch's GNOME extension nor its
       KDE widget is on
       desktop: Luch in the desktops (GNOME Shell's menu, KDE Plasma's widget, Phosh's tile, the file managers'
       menus): what is here and installed; install or remove one for you (Phosh's tile comes with luch-phosh)
       browser install: lets the Luch browser extension reach luchd (Chrome, Chromium, Brave, Edge, Yandex, Firefox)
       pair: the first connection to a receiver shows a code on the TV, typed here (any command that connects asks
       for it too); both then know each other and later connections need nothing. forget: pair again next time.
       An AirPlay device that asks for its password: `pair <r> <password>`, once, or `pair <r>` asks for it.
       `pair 1234`: the code of the AirPlay TV showing one (a lone number is never a password)
       report: one file in Downloads with the logs of this computer and of the receivers in use, what they are and
       what happened, to hand over (a chat, an issue); addresses and names are replaced unless --keep-names;
       --send also sends it to the developers (no account; when this build has a report address) and says its number;
       --file attaches a file (a video, a screenshot: sent beside it), --join makes it part of a TV's report
       reports tv: the TVs whose person is reporting a problem now (each paired TV says so), to --join
       reports auto: whether crashes and failures of luchd, luchctl and luch-recv go to the developers by themselves
       (on by default in a build with a report address): what failed, where in the code, the OS and its version, no
       logs, names or addresses
       web: the browsers allowed to watch this screen (luchd's web receiver), and the one waiting to be allowed
       latency: photon-to-photon latency with a phone filming both screens at 240 fps (docs/latency-lab.md)
       group: several receivers in step, the first one shows the picture; role video|audio|both (first: both, others:
       audio, a speaker); interactive keeps the picture as fast as alone, watch delays all alike (rooms, TV walls);
       group add: one more receiver into the group that plays (role: the picture and its sound, or a speaker when
       the group plays sound only); group remove: one out, the others play on, the last one out ends the group;
       an AirPlay device plays in a group as a speaker (role audio), the first Luch receiver leading it; a group of
       AirPlay devices only plays this computer's sound (--source audio), in step with it here;
       offset: a receiver's own correction in ms (positive = later), for its output route; `local`: this computer's
       in-step: while a group plays, this computer's own sound plays as late as the receivers (on by default); its
       screen cannot wait, it is the source";

const LAB_STEPS: &str =
    "latency lab on: the page opens in the browser, the TV draws its own pattern in a corner.
  1. click the page for full screen, mirror in the mode to test (`luchctl mirror fast`)
  2. film both screens in one shot, 240 fps, 10 s, the phone still (docs/latency-lab.md)
  3. luchctl latency analyze VIDEO   writes a report to attach to an issue
  luchctl latency off   when done";

const AUDIO: [&str; 4] = ["auto", "on", "off", "sync"];
const FORMATS: [&str; 3] = ["auto", "opus", "pcm"];
const MODES: [&str; 4] = ["auto", "latency", "balance", "quality"];

const SOURCES: [&str; 5] = ["fast", "monitor", "window", "virtual", "audio"];

/// A source word, or one naming the X11 path's monitor or window (`monitor:HDMI-1`, `window:0x3a00007`).
fn is_source(s: &str) -> bool {
    match s.split_once(':') {
        Some(("monitor" | "window", what)) => !what.is_empty(),
        Some(_) => false,
        None => SOURCES.contains(&s),
    }
}

/// How luchd reaches a receiver, from its id: TVs without Luch have "cast:", "dlna:", "airplay:" or "miracast:" ids
/// (docs/dbus.md, Devices).
pub fn kind_of(id: &str) -> &'static str {
    match id.split_once(':').map(|(k, _)| k) {
        Some("cast") => "cast",
        Some("dlna") => "dlna",
        Some("airplay") => "airplay",
        Some("miracast") => "miracast",
        _ => "luch",
    }
}

/// How a receiver was found (Discovered): "mdns+ble -48 dBm".
fn found_by(discovered: &serde_json::Value, id: &str) -> String {
    let d = &discovered[id];
    let via: Vec<&str> = d["via"]
        .as_array()
        .map(|v| v.iter().filter_map(|x| x.as_str()).collect())
        .unwrap_or_default();
    let mut s = via.join("+");
    if let Some(rssi) = d["rssi"].as_i64() {
        s += &format!(" {rssi} dBm");
    }
    if s.is_empty() {
        "-".into()
    } else {
        s
    }
}

fn print(rows: &[ReceiverRow], discovered: &serde_json::Value, devices: &serde_json::Value) {
    if rows.is_empty() {
        println!("(no receivers: `luchctl find` tries harder)");
        return;
    }
    println!(
        "{:<38} {:<20} {:<16} {:<21} {:<10} {:<14} {:<18} {:<16} {:<10} LEVELS, SHOW",
        "ID", "NAME", "MODEL", "ADDRESS", "IFACE", "WAY", "CAN", "FOUND BY", "STATE"
    );
    for (id, name, model, addr, ifname, port, connected, mirroring) in rows {
        let (way, can) = ways::columns(id, ways::device(devices, id));
        let levels = ways::with_show(ways::device(devices, id));
        let state = if *mirroring {
            "mirroring"
        } else if *connected {
            "connected"
        } else {
            "-"
        };
        println!(
            "{id:<38} {name:<20} {model:<16} {:<21} {ifname:<10} {way:<14} {can:<18} {:<16} {state:<10} {levels}",
            format!("{addr}:{port}"),
            found_by(discovered, id)
        );
    }
}

/// What changed in a FindProgress since the last one, as lines for a person: each rung that started or ended.
fn progress_lines(before: &serde_json::Value, now: &serde_json::Value) -> Vec<String> {
    let rungs = |v: &serde_json::Value| v["rungs"].as_array().cloned().unwrap_or_default();
    let old = rungs(before);
    let mut out = Vec::new();
    for r in rungs(now) {
        let same = old
            .iter()
            .any(|o| o["rung"] == r["rung"] && o["state"] == r["state"] && o["note"] == r["note"]);
        let state = r["state"].as_str().unwrap_or("");
        if same || state == "waiting" || state == "skipped" {
            continue;
        }
        let word = match state {
            "running" => "trying",
            "done" => "done",
            "failed" => "could not",
            other => other,
        };
        out.push(format!(
            "{:>5} {word}: {}",
            r["rung"].as_str().unwrap_or("?"),
            r["note"].as_str().unwrap_or("")
        ));
    }
    if before["running"] == true && now["running"] == false {
        out.push(match now["found"].as_u64() {
            Some(0) | None => {
                "nothing found; `luchctl add <address>` takes a receiver by hand".into()
            }
            Some(1) => "1 receiver found".into(),
            Some(n) => format!("{n} receivers found"),
        });
    }
    out
}

/// Every receiver luchd has talked to (Known), and one of them by id or name; with no key, the only one.
async fn known(
    p: &Luch1Proxy<'_>,
    key: Option<&str>,
) -> Result<(Vec<serde_json::Value>, Option<serde_json::Value>), String> {
    let all: Vec<serde_json::Value> =
        serde_json::from_str(&p.known().await.map_err(|e| e.to_string())?).unwrap_or_default();
    let hits: Vec<_> = all
        .iter()
        .filter(|r| match key {
            None => true,
            Some(k) => {
                r["id"] == k
                    || r["name"]
                        .as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case(k))
            }
        })
        .cloned()
        .collect();
    let one = match (key, hits.as_slice()) {
        (_, [one]) => Some(one.clone()),
        (None, _) => None,
        (Some(k), []) => {
            return Err(format!(
                "luchd has not talked to '{k}' yet (see `luchctl known`)"
            ))
        }
        (Some(k), _) => return Err(format!("'{k}' is ambiguous, use the id")),
    };
    Ok((all, one))
}

fn need_one(
    one: Option<serde_json::Value>,
    all: &[serde_json::Value],
) -> Result<serde_json::Value, String> {
    one.ok_or_else(|| {
        if all.is_empty() {
            "no known receivers: connect to one once while it is on".into()
        } else {
            format!(
                "{} known receivers, name one (see `luchctl known`)",
                all.len()
            )
        }
    })
}

/// A group's receiver as named on the command line, with its role if one was given.
type Member<'a> = (&'a str, Option<&'a str>);

/// Starts a show and waits for its first picture (the sender's stats count frames) or its failure: Mirror returns
/// once the show is started, and the portal's dialog, the capture or luch-kms can still fail it a moment later
/// (MirrorFailed). That failure, in luchd's words, is luchctl's error and exit status. While no picture has come,
/// it says that the screen-sharing dialog may be waiting for an answer on this computer.
async fn show(
    p: &Luch1Proxy<'_>,
    id: &str,
    source: &str,
    e: impl Fn(zbus::Error) -> String,
) -> Result<(), String> {
    show_on(p, id, id, source, e).await
}

/// `show`, for a way of a receiver (`mirror --way`): the way's id is shown to, `row` is the receiver's line in the
/// list, which says whether something is shown (a Mac's AirPlay way has no line of its own: it is in the Luch one).
async fn show_on(
    p: &Luch1Proxy<'_>,
    id: &str,
    row: &str,
    source: &str,
    e: impl Fn(zbus::Error) -> String,
) -> Result<(), String> {
    let mut failed = p.receive_mirror_failed().await.map_err(&e)?;
    // On an X11 desktop that luchd records itself there is no dialog: which window, or which of several monitors, is
    // asked here (without a terminal luchd takes the primary monitor, or the window clicked).
    let named;
    let source = match source {
        "window" | "monitor" => match p
            .screens()
            .await
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .and_then(|v| screens::to_ask(&v, source))
        {
            Some(all) => {
                named = screens::ask(&all, source == "window")?;
                named.as_deref().unwrap_or(source)
            }
            None => source,
        },
        _ => source,
    };
    p.mirror(id, source).await.map_err(&e)?;
    let mut waiting = Waiting::new(std::time::Instant::now());
    // A Miracast TV over Wi-Fi Direct: the group comes first, its steps said as they come.
    let mut step = String::new();
    loop {
        tokio::select! {
            Some(signal) = failed.next() => {
                let Ok(a) = signal.args() else { continue };
                if a.id() == &id {
                    return Err(format!("the show did not start: {}", a.reason()));
                }
            }
            _ = tokio::time::sleep(std::time::Duration::from_millis(250)) => {
                let stats: serde_json::Value =
                    serde_json::from_str(&p.stats(id).await.unwrap_or_default()).unwrap_or_default();
                if picture_goes(&stats) {
                    return Ok(());
                }
                let rows = p.receivers().await.map_err(&e)?;
                if !rows.iter().any(|r| (r.0 == id || r.0 == row) && r.7) {
                    // luchd lets go of the show, then says why: the reason may be a moment behind.
                    let late = tokio::time::timeout(std::time::Duration::from_secs(1), async {
                        while let Some(signal) = failed.next().await {
                            if let Ok(a) = signal.args() {
                                if a.id() == &id {
                                    return Some(a.reason().to_string());
                                }
                            }
                        }
                        None
                    });
                    return Err(match late.await.ok().flatten() {
                        Some(why) => format!("the show did not start: {why}"),
                        None => "the show ended before its first picture (see `luchctl stats`)".into(),
                    });
                }
                if let Some(now) = connecting(&stats) {
                    // A start is slow counted from its connection made.
                    waiting.since = std::time::Instant::now();
                    if now != step {
                        eprintln!("luchctl: {now}");
                        step = now.to_string();
                    }
                    continue;
                }
                if let Some(line) = waiting.step(&stats, std::time::Instant::now()) {
                    eprintln!("luchctl: {line}");
                }
            }
        }
    }
}

/// What `add` says of the receiver luchd listed (`id`): added, or already listed at another address than the link's
/// (found there first, by mDNS), which is the one shows go to.
fn added_line(link: &str, id: &str, rows: &[ReceiverRow]) -> String {
    // `host`, `host:port`, an IPv6 one alone or `[2001:db8::20]:47800`; a zone is no other address.
    let text = link.trim();
    let host = match text.strip_prefix('[') {
        Some(rest) => rest.split(']').next().unwrap_or_default(),
        None if text.matches(':').count() == 1 => text.split(':').next().unwrap_or_default(),
        None => text,
    };
    let ip = |a: &str| luch_proto::addr::Host::parse(a).map(|h| h.ip);
    match rows.iter().find(|r| r.0 == id) {
        Some(r) if ip(&r.3).is_some() && ip(&r.3) != ip(host) && !text.starts_with("luch://") => {
            format!(
                "already listed: {} at {}:{} ({id}), the address shows go to",
                r.1, r.3, r.5
            )
        }
        _ => format!("added {id}"),
    }
}

/// What a show that has no picture yet waits for, said once each: its asking (the portal's dialog, or the click an
/// X11 desktop without the portal waits for, LUCH-44), then a start slow past it (its first picture).
struct Waiting {
    /// The asking said last (its `asks`): a dialog then a click is said twice.
    asking_said: Option<String>,
    slow_said: bool,
    /// Since when nothing has been asked: a start is slow 1.5 s after the mirror began or its asking ended.
    since: std::time::Instant,
}

impl Waiting {
    const SLOW: std::time::Duration = std::time::Duration::from_millis(1500);

    fn new(now: std::time::Instant) -> Waiting {
        Waiting {
            asking_said: None,
            slow_said: false,
            since: now,
        }
    }

    /// The line to say for `stats` at `now`, if any.
    fn step(&mut self, stats: &serde_json::Value, now: std::time::Instant) -> Option<String> {
        if stats["state"] == "asking" {
            self.since = now;
            let asks = stats["asks"].as_str().unwrap_or_default().to_string();
            if self.asking_said.replace(asks.clone()) == Some(asks) {
                return None;
            }
        } else if self.slow_said || now.duration_since(self.since) <= Self::SLOW {
            return None;
        } else {
            self.slow_said = true;
        }
        Some(waiting_line(stats))
    }
}

/// The words for what a show waits for, from its Stats (docs/dbus.md: `asks` is `click` or `dialog`).
fn waiting_line(stats: &serde_json::Value) -> String {
    const LEAVE: &str = "Ctrl+C leaves the show running";
    if stats["state"] != "asking" {
        return format!("waiting for the first picture ({LEAVE})");
    }
    match (stats["asks"].as_str(), stats["waiting_for"].as_str()) {
        (Some("click"), Some(what)) => format!("waiting for {what} ({LEAVE})"),
        _ => format!(
            "waiting for the picture: answer the screen-sharing dialog on this computer, if one is open ({LEAVE})"
        ),
    }
}

/// Whether the show's picture goes out: the sender's fps above 0, written as an integer or not.
fn picture_goes(stats: &serde_json::Value) -> bool {
    stats["sender"]["fps"].as_f64().unwrap_or(0.0) > 0.0
}

/// While a show over Wi-Fi Direct makes its group (Stats: {"state": "connecting", "say": ...}): the step in words.
fn connecting(stats: &serde_json::Value) -> Option<&str> {
    (stats["state"] == "connecting")
        .then(|| stats["say"].as_str())
        .flatten()
}

/// `group`'s receivers (`name` or `name=role`) and its `--source` (default fast).
fn group_args<'a>(args: &[&'a str]) -> Result<(Vec<Member<'a>>, &'a str), String> {
    let (mut members, mut source) = (Vec::new(), "fast");
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if *a == "--source" {
            source = it.next().ok_or("--source needs a source")?;
            continue;
        }
        let (key, role) = match a.rsplit_once('=') {
            Some((k, r)) if matches!(r, "video" | "audio" | "both") => (k, Some(r)),
            Some((_, r)) => return Err(format!("role video|audio|both, not {r}")),
            None => (*a, None),
        };
        members.push((key, role));
    }
    if members.len() < 2 {
        return Err("a group has two or more receivers".into());
    }
    Ok((members, source))
}

/// `group add`'s receiver, `name` or `name=role`; no role ("") is the group's own default.
fn member_arg(a: &str) -> Result<(&str, &str), String> {
    match a.rsplit_once('=') {
        Some((k, r)) if matches!(r, "video" | "audio" | "both") => Ok((k, r)),
        Some((_, r)) => Err(format!("role video|audio|both, not {r}")),
        None => Ok((a, "")),
    }
}

/// A receiver playing in a group, which names that group: the first one mirroring whose stats have a group part.
async fn playing_group(p: &Luch1Proxy<'_>) -> Result<String, String> {
    for r in p.receivers().await.map_err(|e| e.to_string())? {
        if !r.7 {
            continue;
        }
        let stats: serde_json::Value =
            serde_json::from_str(&p.stats(&r.0).await.unwrap_or_default()).unwrap_or_default();
        if stats["group"].is_object() {
            return Ok(r.0);
        }
    }
    Err("no group is playing: start one with `luchctl group`".into())
}

/// Receiver by id or name; with no key, the only receiver on the LAN.
/// How long `move` waits for luchd's word on the move: a Cast to a TV not paired yet may wait for its PIN.
const MOVE_WAIT: std::time::Duration = std::time::Duration::from_secs(200);

async fn find_id(p: &Luch1Proxy<'_>, key: Option<&str>) -> Result<String, String> {
    let rows = p.receivers().await.map_err(|e| e.to_string())?;
    let Some(key) = key else {
        return match rows.as_slice() {
            [one] => Ok(one.0.clone()),
            [] => Err("no receivers found: open Luch on the TV, or try `luchctl find`".into()),
            _ => {
                let all: Vec<_> = rows.iter().map(|r| (r.0.clone(), r.1.clone())).collect();
                choice::ask(&all).ok_or_else(|| {
                    format!(
                        "{} receivers on the LAN, name one (see `luchctl list`)",
                        rows.len()
                    )
                })
            }
        };
    };
    let hits: Vec<_> = rows
        .iter()
        .filter(|r| r.0 == key || r.1.eq_ignore_ascii_case(key))
        .collect();
    match hits.as_slice() {
        [one] => Ok(one.0.clone()),
        [] => Err(format!("no receiver '{key}' (see `luchctl list`)")),
        _ => Err(format!("'{key}' is ambiguous, use the id")),
    }
}

/// How luchd reaches each TV (Devices); null from a luchd older than TVs without Luch: then the ids tell.
async fn devices(p: &Luch1Proxy<'_>) -> serde_json::Value {
    p.devices()
        .await
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// How luchd found each receiver; empty from a luchd older than the discovery ladder.
async fn discovered(p: &Luch1Proxy<'_>) -> serde_json::Value {
    p.discovered()
        .await
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

async fn run(args: &[String]) -> Result<(), String> {
    // This computer as a receiver (luch-recv's user service): nothing of luchd's.
    if let [what, w] = args {
        if what == "receive" {
            return receive::run(w);
        }
    }
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| e.to_string())?;
    let p = Luch1Proxy::new(&conn).await.map_err(|e| e.to_string())?;
    // luchd's own refusals as they are; "is luchd running?" only when nobody answered.
    let e = |e: zbus::Error| match &e {
        zbus::Error::MethodError(name, Some(detail), _)
            if !name.as_str().contains("ServiceUnknown")
                && !name.as_str().contains("NameHasNoOwner") =>
        {
            detail.clone()
        }
        _ => format!("{e} (is luchd running? `systemctl --user start luchd`)"),
    };
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["levels"] => {
            // Every TV asked at once; what came within the short query's time is printed.
            let mut came = p.receive_levels_changed().await.map_err(e)?;
            p.refresh_levels().await.map_err(e)?;
            let _ = tokio::time::timeout(std::time::Duration::from_millis(1800), async {
                while came.next().await.is_some() {}
            })
            .await;
            let devices = devices(&p).await;
            for (id, name, ..) in p.receivers().await.map_err(e)? {
                let levels = ways::levels(ways::device(&devices, &id));
                println!(
                    "{name:<24} {}",
                    if levels.is_empty() { "-" } else { levels }
                );
            }
        }
        ["list"] => {
            p.refresh().await.map_err(e)?;
            // For the next list (and the menus): `levels` waits for the answers.
            let _ = p.refresh_levels().await;
            print(
                &p.receivers().await.map_err(e)?,
                &discovered(&p).await,
                &devices(&p).await,
            );
            if let Some(line) = update_line(&p).await {
                println!("\n{line}");
            }
        }
        ["update"] => {
            let v = update_state(&p.check_update().await.map_err(e)?);
            println!("{}", update_text(&v));
        }
        ["update", "check"] => {
            let v = update_state(&p.check_update().await.map_err(e)?);
            println!("{}", update_text(&v));
        }
        ["update", w @ ("on" | "off")] => {
            p.set_update_check(*w == "on").await.map_err(e)?;
            println!(
                "{}",
                if *w == "on" {
                    "luchd looks for a new version once a day"
                } else {
                    "luchd no longer looks for new versions (`luchctl update` still asks once)"
                }
            );
        }
        ["update", "now"] => update_now(&p).await?,
        ["find", mode @ ..] if mode.len() <= 1 => {
            let mode = mode.first().copied().unwrap_or("all");
            let mut progress = p.receive_find_progress().await.map_err(e)?;
            let mut last = serde_json::json!({"running": true});
            let status: serde_json::Value =
                serde_json::from_str(&p.find_status().await.map_err(e)?).unwrap_or_default();
            // A climb already under way (Refresh starts the automatic one) is followed; ours comes after it when
            // it found nothing.
            let mut ours = status["running"] != true;
            if ours {
                p.find(mode).await.map_err(e)?;
            } else {
                println!(
                    "already looking ({})",
                    status["mode"].as_str().unwrap_or("")
                );
                last = status;
            }
            while let Some(signal) = progress.next().await {
                let Ok(args) = signal.args() else { continue };
                let now: serde_json::Value =
                    serde_json::from_str(args.status()).unwrap_or_default();
                for line in progress_lines(&last, &now) {
                    println!("{line}");
                }
                let done = now["running"] == false;
                let nothing = now["found"].as_u64().unwrap_or(0) == 0;
                last = now;
                if done && !ours && nothing {
                    ours = true;
                    last = serde_json::json!({"running": true});
                    p.find(mode).await.map_err(e)?;
                } else if done {
                    break;
                }
            }
            print(
                &p.receivers().await.map_err(e)?,
                &discovered(&p).await,
                &devices(&p).await,
            );
        }
        ["direct", "off"] => println!("{}", p.direct_off().await.map_err(e)?),
        ["wifi-direct"] => {
            let v = serde_json::from_str(&p.wifi_direct().await.map_err(e)?).unwrap_or_default();
            for line in wifi_direct_lines(&v) {
                println!("{line}");
            }
        }
        ["direct", key @ ..] if key.len() <= 1 => {
            direct_with(&p, key.first().copied().unwrap_or("")).await?
        }
        ["add", link] => {
            let id = p.add_receiver(link).await.map_err(e)?;
            let rows = p.receivers().await.unwrap_or_default();
            println!("{}", added_line(link, &id, &rows));
        }
        ["refresh"] => p.refresh().await.map_err(e)?,
        ["id"] => println!("{}", p.sender_id().await.map_err(e)?),
        ["connect", key @ ..] if key.len() <= 1 => {
            let id = find_id(&p, key.first().copied()).await?;
            let welcome = p.connect(&id).await.map_err(e)?;
            let pretty = serde_json::from_str::<serde_json::Value>(&welcome)
                .and_then(|v| serde_json::to_string_pretty(&v))
                .unwrap_or(welcome);
            println!("{pretty}");
        }
        ["disconnect", key @ ..] if key.len() <= 1 => p
            .disconnect(&find_id(&p, key.first().copied()).await?)
            .await
            .map_err(e)?,
        ["mirror", rest @ ..] if rest.contains(&"--way") => {
            let at = rest.iter().position(|a| *a == "--way").unwrap_or(0);
            let kind = rest
                .get(at + 1)
                .ok_or("--way needs a kind: airplay, cast, dlna...")?;
            let mut left: Vec<&str> = rest.to_vec();
            left.drain(at..at + 2);
            let (key, source) = match left.as_slice() {
                [] => (None, "fast"),
                [one] if is_source(one) => (None, *one),
                [key] => (Some(*key), "fast"),
                [key, source] => (Some(*key), *source),
                _ => return Err(USAGE.into()),
            };
            let id = find_id(&p, key).await?;
            let way = ways::way_id(&id, ways::device(&devices(&p).await, &id), kind)?;
            show_on(&p, &way, &id, source, &e).await?
        }
        ["mirror"] => show(&p, &find_id(&p, None).await?, "fast", &e).await?,
        // `mirror fast` with a single receiver: a known source word that isn't a receiver name.
        ["mirror", one] if is_source(one) && find_id(&p, Some(one)).await.is_err() => {
            show(&p, &find_id(&p, None).await?, one, &e).await?
        }
        ["mirror", key] => show(&p, &find_id(&p, Some(key)).await?, "fast", &e).await?,
        ["mirror", key, source] => show(&p, &find_id(&p, Some(key)).await?, source, &e).await?,
        ["group", "add", r] => {
            let (key, role) = member_arg(r)?;
            let id = find_id(&p, Some(key)).await?;
            let member = playing_group(&p).await?;
            p.add_to_group(&member, &id, role).await.map_err(e)?
        }
        ["group", "remove", key] => p
            .remove_from_group(&find_id(&p, Some(key)).await?)
            .await
            .map_err(e)?,
        ["group", mode, rest @ ..] if rest.len() >= 2 => {
            let (members, source) = group_args(rest)?;
            let (mut ids, mut roles) = (Vec::new(), Vec::new());
            for (i, (key, role)) in members.into_iter().enumerate() {
                ids.push(find_id(&p, Some(key)).await?);
                roles.push(
                    role.unwrap_or(if i == 0 { "both" } else { "audio" })
                        .to_string(),
                );
            }
            p.mirror_group(&ids, &roles, source, mode)
                .await
                .map_err(e)?
        }
        ["offset", key, ms] => {
            let ms: f64 = ms.parse().map_err(|_| format!("offset in ms, not {ms}"))?;
            let id = if *key == "local" {
                "local".to_string()
            } else {
                find_id(&p, Some(key)).await?
            };
            p.set_offset(&id, ms).await.map_err(e)?
        }
        ["in-step"] => {
            let on = p.local_in_step().await.map_err(e)?;
            println!("{}", if on { "on" } else { "off" })
        }
        ["in-step", w] if *w == "on" || *w == "off" => {
            p.set_local_in_step(*w == "on").await.map_err(e)?
        }
        ["stats", key @ ..] if key.len() <= 1 => {
            let id = find_id(&p, key.first().copied()).await?;
            loop {
                let json = p.stats(&id).await.map_err(e)?;
                println!("{}", stats_line(&json));
                if let Some(sound) = sound_line(&json) {
                    println!("  {sound}");
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
        ["stop", key @ ..] if key.len() <= 1 => {
            let id = find_id(&p, key.first().copied()).await?;
            // Mirroring, or else whatever was cast.
            if p.stop_mirror(&id).await.is_err() {
                p.stop_cast(&id).await.map_err(e)?;
            }
        }
        ["volume", rest @ ..] if rest.len() <= 2 => {
            let is_word = |w: &str| {
                matches!(w, "+" | "-" | "up" | "down" | "mute" | "unmute")
                    || w.trim_end_matches('%').parse::<u8>().is_ok()
            };
            let (key, what) = match rest {
                [] => (None, None),
                [w] if is_word(w) => (None, Some(*w)),
                [k] => (Some(*k), None),
                [k, w] => (Some(*k), Some(*w)),
                _ => unreachable!(),
            };
            let id = find_id(&p, key).await?;
            let v = match what {
                Some(w) => p.set_volume(&id, w).await.map_err(e)?,
                None => p.get_volume(&id).await.map_err(e)?,
            };
            let v: serde_json::Value = serde_json::from_str(&v).unwrap_or_default();
            match v["level"].as_u64() {
                Some(l) => println!("{l}%{}", if v["muted"] == true { " (muted)" } else { "" }),
                None => println!("unknown until the receiver tells (luchctl volume <r> +)"),
            }
        }
        ["page", rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let (key, what) = if rest.len() == 2 {
                (Some(rest[0]), rest[1])
            } else {
                (None, rest[0])
            };
            println!(
                "{}",
                p.doc_page(&find_id(&p, key).await?, what)
                    .await
                    .map_err(e)?
            );
        }
        ["present", rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let (key, file) = match rest {
                [k, f] => (Some(*k), *f),
                [f] => (None, *f),
                _ => unreachable!(),
            };
            let id = find_id(&p, key).await?;
            let url = p.present(&id, &absolute(file)).await.map_err(e)?;
            println!("presenter view: {url}");
            if std::process::Command::new("xdg-open")
                .arg(&url)
                .spawn()
                .is_err()
            {
                println!("(open it in a browser)");
            }
        }
        ["quiet"] => println!("{}", p.quiet().await.map_err(e)?),
        ["tray"] => println!("{}", p.tray_icon().await.map_err(e)?),
        ["tray", w] if ["auto", "on", "off"].contains(w) => p.set_tray_icon(w).await.map_err(e)?,
        ["desktop"] => {
            let v: serde_json::Value =
                serde_json::from_str(&p.integrations().await.map_err(e)?).unwrap_or_default();
            print!("{}", integrations::table(&v));
        }
        ["desktop", verb @ ("install" | "remove"), id] => {
            let out = if *verb == "install" {
                p.install_integration(id).await
            } else {
                p.remove_integration(id).await
            };
            let v: serde_json::Value = serde_json::from_str(&out.map_err(e)?).unwrap_or_default();
            println!("{}", integrations::next(&v));
        }
        ["watch-device"] => {
            let on = p.watch_device().await.map_err(e)?;
            println!("{}", if on { "on" } else { "off" })
        }
        ["watch-device", w] if *w == "on" || *w == "off" => {
            p.set_watch_device(*w == "on").await.map_err(e)?
        }
        ["quiet", mode] if ["ask", "on", "off"].contains(mode) => {
            p.set_quiet(mode).await.map_err(e)?
        }
        ["blank", rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let (key, on) = match rest {
                [k, w] => (Some(*k), *w),
                [w] => (None, *w),
                _ => unreachable!(),
            };
            let on = match on {
                "on" => true,
                "off" => false,
                w => return Err(format!("blank on|off, not {w}")),
            };
            let msg = serde_json::json!({"t": "blank", "on": on}).to_string();
            p.annotate(&find_id(&p, key).await?, &msg)
                .await
                .map_err(e)?;
        }
        ["sleep", key @ ..] if key.len() <= 1 => {
            p.sleep(&find_id(&p, key.first().copied()).await?)
                .await
                .map_err(e)?;
        }
        ["screens"] => {
            let v: serde_json::Value =
                serde_json::from_str(&p.screens().await.map_err(e)?).map_err(|x| x.to_string())?;
            println!("{}", screens::print(&v));
        }
        ["ways", key @ ..] if key.len() <= 1 => {
            let id = find_id(&p, key.first().copied()).await?;
            let rows = p.receivers().await.map_err(e)?;
            let name = rows
                .iter()
                .find(|r| r.0 == id)
                .map_or(id.as_str(), |r| r.1.as_str());
            print!(
                "{}",
                ways::explain(&id, ways::device(&devices(&p).await, &id), name)
            );
        }
        ["cast", rest @ ..] if !rest.is_empty() => {
            let (key, rest) = match rest {
                [k, more @ ..] if !more.is_empty() && !looks_like_item(k) => (Some(*k), more),
                _ => (None, rest),
            };
            let (items, options) = cast_args(rest)?;
            let id = find_id(&p, key).await?;
            let kind = p.cast(&id, &items, &options.to_string()).await.map_err(e)?;
            let state = p.media_state(&id).await.unwrap_or_default();
            println!("{}", cast_line(&kind, &state));
        }
        ["control", rest @ ..] => {
            let is_word = |w: &str| {
                matches!(
                    w,
                    "play" | "pause" | "toggle" | "next" | "prev" | "stop" | "skip"
                )
            };
            let (key, words) = match rest {
                [k, more @ ..] if !is_word(k) => (Some(*k), more),
                _ => (None, rest),
            };
            let id = find_id(&p, key).await?;
            match words {
                [] => {
                    // Asked now, as the menus do when they open.
                    let mut came = p.receive_levels_changed().await.map_err(e)?;
                    let _ = p.refresh_levels().await;
                    let _ = tokio::time::timeout(std::time::Duration::from_millis(1800), async {
                        while let Some(c) = came.next().await {
                            if c.args().is_ok_and(|a| a.id == id) {
                                break;
                            }
                        }
                    })
                    .await;
                    let devices = devices(&p).await;
                    let d = ways::device(&devices, &id);
                    match ways::show(d) {
                        "" => println!("nothing shown (or the TV does not say)"),
                        line => {
                            println!("{line}");
                            let buttons = ways::buttons(d);
                            if !buttons.is_empty() {
                                println!("controls: {}", buttons.join(", "));
                            }
                        }
                    }
                    // This computer's own show there may go to another TV (`luchctl move`).
                    let to = ways::move_labels(d);
                    if !to.is_empty() {
                        println!("move to: {}", to.join(", "));
                    }
                }
                ["skip", by] => {
                    let by: f64 = by
                        .parse()
                        .map_err(|_| format!("skip: seconds, e.g. 10 or -10, not {by}"))?;
                    p.show_control(&id, "skip", by).await.map_err(e)?;
                }
                [w] if is_word(w) && *w != "skip" => {
                    p.show_control(&id, w, 0.0).await.map_err(e)?
                }
                _ => return Err(USAGE.into()),
            }
        }
        ["move", rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let devices = devices(&p).await;
            let from = match rest {
                [from, _] => find_id(&p, Some(from)).await?,
                _ => match ways::moving_from(&devices).as_slice() {
                    [one] => one.clone(),
                    [] => return Err("nothing of this computer's plays on a TV to move".into()),
                    _ => {
                        return Err(
                            "this computer plays on several TVs: name the one to move from".into(),
                        )
                    }
                },
            };
            let to = ways::move_to(ways::device(&devices, &from), rest[rest.len() - 1])?;
            // Listened to before the move, which says how it ended only by this signal: by the rows' ids, which
            // luchd names a move by whichever of a TV's ids it was asked with.
            let rows = |id: &str| ways::row_ids(&devices, id);
            let (from_ids, to_ids) = (rows(&from), rows(&to));
            let mut ends = p.receive_show_moved().await.map_err(e)?;
            p.move_show(&from, &to).await.map_err(e)?;
            let end = tokio::time::timeout(MOVE_WAIT, async {
                while let Some(m) = ends.next().await {
                    let Ok(a) = m.args() else { continue };
                    if from_ids.iter().any(|i| i == a.from) && to_ids.iter().any(|i| i == a.to) {
                        return Some((a.moved, a.words.to_string()));
                    }
                }
                None
            })
            .await;
            match end {
                Ok(Some((true, words))) => println!("{words}"),
                Ok(Some((false, words))) => return Err(words),
                _ => return Err(
                    "luchd did not say how the move ended (`luchctl list` shows where it plays)"
                        .into(),
                ),
            }
        }
        ["media", rest @ ..] => {
            let (key, words) = match rest {
                [k, more @ ..] if !MEDIA_WORDS.contains(k) => (Some(*k), more),
                _ => (None, rest),
            };
            let id = find_id(&p, key).await?;
            match words {
                [] => println!("{}", state_line(&p.media_state(&id).await.map_err(e)?)),
                ["watch"] => {
                    let mut changes = p.receive_media_state_changed().await.map_err(e)?;
                    println!("{}", state_line(&p.media_state(&id).await.map_err(e)?));
                    while let Some(c) = changes.next().await {
                        let Ok(a) = c.args() else { continue };
                        if a.id == id {
                            println!("{}", state_line(a.state));
                        }
                    }
                }
                w => p
                    .media_cmd(&id, &media_command(w)?.to_string())
                    .await
                    .map_err(e)?,
            }
        }
        ["info", key @ ..] if key.len() <= 1 => {
            let id = find_id(&p, key.first().copied()).await?;
            let v: serde_json::Value =
                serde_json::from_str(&p.info(&id).await.map_err(e)?).unwrap_or_default();
            let android = v["android"].as_str().unwrap_or("");
            println!(
                "{}",
                if android.is_empty() {
                    "Android version unknown until connected (luchctl connect)"
                } else {
                    android
                }
            );
            println!(
                "sound format: {}, plays {}",
                v["audio_format"].as_str().unwrap_or("auto"),
                v["plays"]
                    .as_array()
                    .map(|l| l
                        .iter()
                        .filter_map(|c| c.as_str())
                        .collect::<Vec<_>>()
                        .join(", "))
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| "none of luchd's".into())
            );
            println!(
                "sound: {}{}",
                v["audio"].as_str().unwrap_or("auto"),
                v["audio_latency_ms"]
                    .as_u64()
                    .map(|ms| format!(", trails the picture by about {ms} ms"))
                    .unwrap_or_default()
            );
            for l in v["limits"].as_array().into_iter().flatten() {
                println!("  - {}", l.as_str().unwrap_or(""));
            }
        }
        ["audio", "format"] => {
            let all = p.default_audio_format().await.map_err(e)?;
            println!("sound format for every receiver: {all}");
            for (id, name, ..) in p.receivers().await.map_err(e)? {
                let own = p.get_audio_format(&id).await.map_err(e)?;
                if own != "default" {
                    println!("  {name}: {own}");
                }
            }
        }
        ["audio", "format", f] if FORMATS.contains(f) => {
            p.set_default_audio_format(f).await.map_err(e)?
        }
        ["audio", "format", f, key] if FORMATS.contains(f) || *f == "default" => p
            .set_audio_format(&find_id(&p, Some(key)).await?, f)
            .await
            .map_err(e)?,
        ["audio", "format", ..] => {
            return Err(
                "audio format auto|opus|pcm [receiver], or audio format default <receiver>".into(),
            )
        }
        ["mode"] => {
            println!(
                "mirror mode for every TV: {}",
                p.get_mirror_mode("").await.map_err(e)?
            );
            for (id, name, ..) in p.receivers().await.map_err(e)? {
                let own = p.get_mirror_mode(&id).await.map_err(e)?;
                println!("  {name}: {own}");
            }
        }
        ["mode", m] if MODES.contains(m) => p.set_mirror_mode("", m).await.map_err(e)?,
        ["mode", m, key] if MODES.contains(m) => p
            .set_mirror_mode(&find_id(&p, Some(key)).await?, m)
            .await
            .map_err(e)?,
        ["mode", ..] => return Err("mode auto|latency|balance|quality [receiver]".into()),
        ["known", "forget", key] => {
            let (all, one) = known(&p, Some(key)).await?;
            let r = need_one(one, &all)?;
            let id = r["id"].as_str().unwrap_or(key);
            p.forget_known(id).await.map_err(e)?;
            println!(
                "{} forgotten: no longer offered to turn on",
                r["name"].as_str().unwrap_or(id)
            );
        }
        ["audio", mode] if AUDIO.contains(mode) => p
            .set_audio(&find_id(&p, None).await?, mode)
            .await
            .map_err(e)?,
        ["audio", key, mode] if AUDIO.contains(mode) => p
            .set_audio(&find_id(&p, Some(key)).await?, mode)
            .await
            .map_err(e)?,
        ["reports"] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.reports().await.map_err(e)?).unwrap_or_default();
            if all.is_empty() {
                println!("no reports");
            }
            for (n, r) in all.iter().enumerate() {
                println!(
                    "{}. {} {}: {}{}",
                    n + 1,
                    r["receiver_model"]
                        .as_str()
                        .or(r["device"].as_str())
                        .unwrap_or("?"),
                    r["kind"].as_str().unwrap_or("?"),
                    r["what"].as_str().unwrap_or("?"),
                    match r["count"].as_i64() {
                        Some(c) if c > 1 => format!(" ({c} times)"),
                        _ => String::new(),
                    }
                );
            }
        }
        ["reports", "tv"] => print!("{}", report::tv_reports(&p.tv_reports().await.map_err(e)?)),
        ["report", rest @ ..] if report::is_problem(rest) => {
            let mut a = report::args(rest)?;
            if a.text.is_empty() {
                a.text = report::ask();
            }
            let options = report::options(&a)?;
            eprintln!("collecting the logs (up to 10 s for each receiver)…");
            let out = p.report_with(&a.text, a.keep, &options).await.map_err(e)?;
            let v: serde_json::Value = serde_json::from_str(&out).unwrap_or_default();
            // A report sent at once is not the person's to hand over: only where it stays (no --send, or nowhere to
            // send it) is the file told.
            if !a.send || v["can_send"] != true {
                print!("{}", report::lines(&out, a.keep));
            }
            if a.send {
                if v["can_send"] != true {
                    return Err(
                        "not sent: this build sends reports nowhere (LUCH_REPORT_DSN)".into(),
                    );
                }
                eprintln!("sending it to the developers…");
                // Not sent and not kept to go by itself (refused): the file is the person's way, where it is.
                let sent = match p.send_report(v["path"].as_str().unwrap_or("")).await {
                    Ok(sent) => sent,
                    Err(err) => {
                        print!("{}", report::lines(&out, a.keep));
                        return Err(format!("not sent: {}", e(err)));
                    }
                };
                print!("{}", report::sent(&sent));
            }
        }
        ["report", n, action @ ..] if action.len() <= 1 => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.reports().await.map_err(e)?).unwrap_or_default();
            let r = n
                .parse::<usize>()
                .ok()
                .and_then(|n| all.get(n.wrapping_sub(1)))
                .ok_or(format!("no report {n} (see `luchctl reports`)"))?;
            let id = r["id"].as_str().unwrap_or("");
            match action.first().copied() {
                None => println!("{}", serde_json::to_string_pretty(r).unwrap_or_default()),
                Some("open") => {
                    let url = p.report_url(id).await.map_err(e)?;
                    if std::process::Command::new("xdg-open")
                        .arg(&url)
                        .spawn()
                        .is_err()
                    {
                        println!("{url}");
                    }
                }
                Some("dismiss") => p.dismiss_report(id).await.map_err(e)?,
                Some(other) => return Err(format!("report {n} open|dismiss, not {other}")),
            }
        }
        // An AirPlay TV's code given up (a widget's Cancel): luchd lets it go; nothing else stops.
        ["pair", "--cancel", id] => {
            if !p.cancel_pair(id).await.map_err(e)? {
                println!("no code was waiting for {id}");
            }
        }
        ["pair", rest @ ..] if rest.len() <= 2 => {
            let waiting = match rest {
                [c] if airplay_code(c) => waiting(&p).await,
                _ => CodeWait::default(),
            };
            match pair_args(rest, &waiting)? {
                PairArgs::Waiting(id, code) => pair_with(&p, id, Some(code)).await?,
                PairArgs::Named(key, code) => {
                    // A TV's AirPlay way under another way's row (Devices' transports) is named by its id.
                    let id = match (find_id(&p, key).await, key) {
                        (Ok(id), _) => id,
                        (Err(err), Some(k))
                            if kind_of(k) == "airplay" && err.starts_with("no receiver '") =>
                        {
                            k.to_string()
                        }
                        (Err(err), _) => return Err(err),
                    };
                    if key.is_none() && code.is_some() && kind_of(&id) == "airplay" {
                        lone_code_to(&p, &id).await?;
                    }
                    pair_with(&p, &id, code).await?;
                }
            }
        }
        ["paired"] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.paired().await.map_err(e)?).unwrap_or_default();
            if all.is_empty() {
                println!("(not paired with any receiver yet: `luchctl pair`)");
            }
            for r in &all {
                println!(
                    "{:<38} {:<20} {}",
                    r["id"].as_str().unwrap_or(""),
                    r["name"].as_str().unwrap_or(""),
                    &r["fp"].as_str().unwrap_or("")[..16.min(r["fp"].as_str().unwrap_or("").len())]
                );
            }
        }
        ["forget", key] => {
            let id = match find_id(&p, Some(key)).await {
                Ok(id) => id,
                Err(_) => key.to_string(), // a receiver that is off: by its id
            };
            p.forget(&id).await.map_err(e)?;
            println!("forgotten: the next connection pairs again with a new code");
        }
        ["web"] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.web_clients().await.map_err(e)?).unwrap_or_default();
            if all.is_empty() {
                println!("(no browser allowed yet: open luchd's web receiver page and confirm the code here)");
            }
            for (n, b) in all.iter().enumerate() {
                println!(
                    "{}. {} {}{}",
                    n + 1,
                    b["name"].as_str().unwrap_or("?"),
                    b["address"].as_str().unwrap_or(""),
                    if b["waiting"] == true {
                        format!(" waiting, code {}", b["code"].as_str().unwrap_or("?"))
                    } else {
                        String::new()
                    }
                );
            }
        }
        ["web", answer @ ("allow" | "deny"), code] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.web_clients().await.map_err(e)?).unwrap_or_default();
            let b = all
                .iter()
                .find(|b| b["waiting"] == true && b["code"] == *code)
                .ok_or(format!("no browser waiting with the code {code}"))?;
            p.approve_web(b["id"].as_str().unwrap_or(""), *answer == "allow")
                .await
                .map_err(e)?;
        }
        ["web", "forget", n] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.web_clients().await.map_err(e)?).unwrap_or_default();
            let b = n
                .parse::<usize>()
                .ok()
                .and_then(|n| all.get(n.wrapping_sub(1)))
                .ok_or(format!("no browser {n} (see `luchctl web`)"))?;
            p.forget_web(b["id"].as_str().unwrap_or(""))
                .await
                .map_err(e)?;
        }
        // A TV asking for this screen (PROTOCOL.md 4n): who asks now, the answer, and the setting per TV.
        ["asks"] => {
            let all: Vec<serde_json::Value> =
                serde_json::from_str(&p.screen_asks().await.map_err(e)?).unwrap_or_default();
            if all.is_empty() {
                println!("(no TV is asking for this screen)");
            }
            for a in &all {
                println!(
                    "{} asks for this screen: luchctl asks {} allow|{}deny",
                    a["name"].as_str().unwrap_or("?"),
                    a["id"].as_str().unwrap_or("?"),
                    if a["always"] == true {
                        "allow_always|"
                    } else {
                        ""
                    }
                );
            }
        }
        ["asks", tv, answer @ ("allow" | "allow_always" | "deny")] => {
            let id = match find_id(&p, Some(tv)).await {
                Ok(id) => id,
                Err(_) => tv.to_string(),
            };
            p.answer_screen_ask(&id, answer).await.map_err(e)?;
        }
        ["asks", tv, "setting"] | ["asks", tv, "setting", _] => {
            let id = match find_id(&p, Some(tv)).await {
                Ok(id) => id,
                Err(_) => tv.to_string(),
            };
            if let [_, _, _, new] = args {
                p.set_screen_ask_setting(&id, new).await.map_err(e)?;
            }
            println!("{}", p.screen_ask_setting(&id).await.map_err(e)?);
        }
        ["known"] => {
            let (all, _) = known(&p, None).await?;
            if all.is_empty() {
                println!("(none yet: luchd remembers a receiver once it has connected to it)");
            }
            for r in &all {
                let wake: Vec<&str> = r["wake"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|m| m.as_str())
                    .collect();
                println!(
                    "{:<38} {:<20} {:<16} {:<8} wake: {}",
                    r["id"].as_str().unwrap_or(""),
                    r["name"].as_str().unwrap_or(""),
                    r["model"].as_str().unwrap_or(""),
                    if r["online"] == true { "on" } else { "off" },
                    if wake.is_empty() {
                        "-".to_string()
                    } else {
                        wake.join(", ")
                    }
                );
                if let Some(h) = r["hint"].as_str() {
                    println!("{:<38} {h}", "");
                }
            }
        }
        ["wake", key @ ..] if key.len() <= 1 => {
            let (all, one) = known(&p, key.first().copied()).await?;
            let r = need_one(one, &all)?;
            let (id, name) = (
                r["id"].as_str().unwrap_or(""),
                r["name"].as_str().unwrap_or(""),
            );
            if r["online"] == true {
                println!("{name} is already on");
                return Ok(());
            }
            let mut changes = p.receive_receivers_changed().await.map_err(e)?;
            let how = p.wake(id).await.map_err(e)?;
            println!("waking {name} ({how}), waiting for it on the LAN…");
            let up = tokio::time::timeout(std::time::Duration::from_secs(90), async {
                loop {
                    if known(&p, Some(id))
                        .await
                        .is_ok_and(|(_, one)| one.is_some_and(|r| r["online"] == true))
                    {
                        return;
                    }
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(5), changes.next())
                        .await;
                    let _ = p.refresh().await;
                }
            })
            .await;
            match up {
                Ok(()) => println!("{name} is on"),
                Err(_) => return Err(format!("{name} did not show up in 90 s")),
            }
        }
        ["wake", key, "learn"] => {
            let (all, one) = known(&p, Some(key)).await?;
            let r = need_one(one, &all)?;
            println!("listening 30 s: with {} off, press the power key on its remote near this computer…", r["name"].as_str().unwrap_or(key));
            let adv = p
                .learn_wake(r["id"].as_str().unwrap_or(""), 30)
                .await
                .map_err(e)?;
            println!("learned {adv}; `luchctl wake {key}` turns it on now");
        }
        ["wake", key, kind @ ("mac" | "ble"), value] => {
            let (all, one) = known(&p, Some(key)).await?;
            let r = need_one(one, &all)?;
            let value = if *value == "off" { "" } else { value };
            p.set_wake(r["id"].as_str().unwrap_or(""), kind, value)
                .await
                .map_err(e)?;
        }
        ["watch"] => {
            let mut changes = p.receive_receivers_changed().await.map_err(e)?;
            p.refresh().await.map_err(e)?;
            print(
                &p.receivers().await.map_err(e)?,
                &discovered(&p).await,
                &devices(&p).await,
            );
            while changes.next().await.is_some() {
                println!("--- changed");
                print(
                    &p.receivers().await.map_err(e)?,
                    &discovered(&p).await,
                    &devices(&p).await,
                );
            }
        }
        ["browser", "install"] => {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let home = std::env::var("HOME").map_err(|_| "no HOME".to_string())?;
            let done = native::install(&exe.to_string_lossy(), &home).map_err(|e| e.to_string())?;
            if done.is_empty() {
                println!("no Chrome, Chromium, Brave, Edge, Yandex or Firefox profile found");
            }
            for f in done {
                println!("{f}");
            }
            println!(
                "now add the Luch extension to the browser (browser-extension/README.md says where from)"
            );
        }
        ["latency", rest @ ..] => {
            let (on, key) = match rest {
                [] => (true, None),
                ["on" | "off", key @ ..] if key.len() <= 1 => {
                    (rest[0] == "on", key.first().copied())
                }
                [key] => (true, Some(*key)),
                _ => return Err(USAGE.into()),
            };
            let id = match key {
                Some(k) => find_id(&p, Some(k)).await?,
                None => String::new(), // luchd takes the receiver that is mirroring
            };
            let url = p.latency_lab(&id, on).await.map_err(e)?;
            if on {
                println!("{LAB_STEPS}\n\npage: {url}");
                let _ = std::process::Command::new("xdg-open").arg(&url).spawn();
            } else {
                println!("latency lab off");
            }
        }
        // A TV with Cast mirrors this long after capture: the running session's from its next frame, or the next ones'.
        ["delay", rest @ ..] if !rest.is_empty() && rest.len() <= 2 => {
            let (key, ms) = match rest {
                [ms] => (None, *ms),
                [k, ms] => (Some(*k), *ms),
                _ => unreachable!(),
            };
            let ms: u32 = ms
                .trim_end_matches("ms")
                .parse()
                .map_err(|_| format!("delay in ms, not {ms}"))?;
            let id = match key {
                Some("default") => String::new(),
                k => find_id(&p, k).await?,
            };
            p.set_playout_delay(&id, ms).await.map_err(e)?
        }
        [] => tui(&p).await.map_err(e)?,
        _ => return Err(USAGE.into()),
    }
    Ok(())
}

fn update_state(json: &str) -> serde_json::Value {
    serde_json::from_str(json).unwrap_or_default()
}

/// What `luchctl update` says: the versions, and what to do.
fn update_text(v: &serde_json::Value) -> String {
    let cur = v["current"].as_str().unwrap_or("?");
    let latest = v["latest"].as_str().unwrap_or("");
    let mut out = if v["available"].as_bool() == Some(true) {
        let todo = if v["can_install"].as_bool() == Some(true) {
            "install it: luchctl update now".to_string()
        } else {
            v["how"].as_str().unwrap_or("").to_string()
        };
        format!("Luch {latest} is out (this is {cur}): {todo}")
    } else if latest.is_empty() {
        format!("Luch {cur}")
    } else {
        format!("Luch {cur} is the latest")
    };
    if v["state"] == "failed" {
        out += &format!(
            "\nthe last attempt failed: {}",
            v["error"].as_str().unwrap_or("")
        );
    }
    if v["check"].as_bool() == Some(false) {
        out += "\n(the daily check is off: luchctl update on)";
    }
    out
}

/// The line `luchctl` and `luchctl list` add when a newer version is out; None from an older luchd.
async fn update_line(p: &Luch1Proxy<'_>) -> Option<String> {
    let v = update_state(&p.update().await.ok()?);
    (v["available"].as_bool() == Some(true)).then(|| {
        let todo = if v["can_install"].as_bool() == Some(true) {
            "luchctl update now".to_string()
        } else {
            "luchctl update".to_string()
        };
        format!(
            "Luch {} is out (this is {}): {todo}",
            v["latest"].as_str().unwrap_or("?"),
            v["current"].as_str().unwrap_or("?")
        )
    })
}

/// Installs the latest release through luchd and follows it to the end.
async fn update_now(p: &Luch1Proxy<'_>) -> Result<(), String> {
    let e = |e: zbus::Error| e.to_string();
    let v = update_state(&p.check_update().await.map_err(e)?);
    if v["available"].as_bool() != Some(true) {
        println!("{}", update_text(&v));
        return Ok(());
    }
    if v["can_install"].as_bool() != Some(true) {
        return Err(update_text(&v));
    }
    let mut changes = p.receive_update_changed().await;
    p.install_update().await.map_err(e)?;
    let mut said = String::new();
    let mut setcap_done = false;
    // On a terminal the download is one line that moves; elsewhere (a pipe, a log) it is said once.
    let tty = std::io::stdout().is_terminal();
    let style = progress::Style {
        unicode: progress::unicode(|name| std::env::var(name).ok()),
        color: std::env::var_os("NO_COLOR").is_none(),
    };
    let (mut drawn, mut flicker) = (false, false);
    loop {
        let v = update_state(&p.update().await.map_err(e)?);
        let state = v["state"].as_str().unwrap_or("");
        let latest = v["latest"].as_str().unwrap_or("");
        let percent = v["percent"].as_u64().unwrap_or(0);
        if tty && state == "downloading" {
            print_now(&progress::line(latest, percent, flicker, style));
            drawn = true;
        } else if drawn {
            // Done, or failed: the bar's line stays as it is and the next words go below it.
            if state != "failed" {
                print_now(&progress::line(latest, 100, flicker, style));
            }
            println!();
            drawn = false;
        }
        let line = match state {
            "downloading" if !tty => format!("downloading Luch {latest}…"),
            "installing" => "installing…".into(),
            "waiting" => "installed; luchd restarts when nothing is shown on a TV".into(),
            "restarting" => "restarting luchd".into(),
            "failed" => {
                return Err(format!(
                    "update failed: {}",
                    v["error"].as_str().unwrap_or("")
                ))
            }
            _ => String::new(),
        };
        if !line.is_empty() && line != said {
            println!("{line}");
            said = line;
        }
        let setcap = v["setcap"].as_str().unwrap_or("");
        let from = v["setcap_from"].as_str().unwrap_or("");
        if !setcap.is_empty() && !setcap_done {
            setcap_done = true;
            let here = std::env::current_exe().ok();
            match fast_mode_from(setcap, from, here.as_deref().and_then(std::path::Path::parent)) {
                Some(from) => {
                    println!(
                        "the fast mode needs its permission again (sudo asks for your password)"
                    );
                    let argv = fast_mode_argv("setcap", setcap, &from);
                    let ok = std::process::Command::new("sudo")
                        .args(&argv)
                        .status()
                        .is_ok_and(|s| s.success());
                    if !ok {
                        println!("not given: the other modes work; later: luchctl update now, or the install again");
                    }
                }
                None => println!(
                    "the fast mode's helper was not found: install Luch again with install.sh, which asks for the password itself (the other modes work)"
                ),
            }
        }
        if state == "restarting" {
            println!("done");
            return Ok(());
        }
        let patience = tokio::time::sleep(std::time::Duration::from_secs(30));
        tokio::pin!(patience);
        loop {
            tokio::select! {
                change = changes.next() => match change {
                    Some(_) => break,
                    None => return Err("luchd went away".into()),
                },
                // The beam shimmers while the next bytes come.
                _ = tokio::time::sleep(std::time::Duration::from_millis(200)), if drawn => {
                    flicker = !flicker;
                    print_now(&progress::line(latest, percent, flicker, style));
                }
                _ = &mut patience => break,
            }
        }
    }
}

/// Prints without a line end, at once.
fn print_now(text: &str) {
    use std::io::Write;
    print!("{text}");
    let _ = std::io::stdout().flush();
}

const MEDIA_WORDS: [&str; 15] = [
    "play", "pause", "toggle", "seek", "skip", "rate", "speed", "audio", "sub", "state", "watch",
    "off", "next", "prev", "photo",
];

fn looks_like_item(s: &str) -> bool {
    s.starts_with("http://") || s.starts_with("https://") || std::path::Path::new(s).exists()
}

/// Items and the Cast options JSON from `cast` arguments.
fn cast_args(args: &[&str]) -> Result<(Vec<String>, serde_json::Value), String> {
    let mut items = Vec::new();
    let mut o = serde_json::json!({});
    let mut subs = Vec::new();
    let mut it = args.iter().copied();
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or(format!("{a} needs a value"));
        match a {
            "--title" => o["title"] = value()?.into(),
            "--start" => o["start"] = parse_time(value()?)?.into(),
            "--sub" => subs.push(absolute(value()?)),
            "--relay" => o["via"] = "sender".into(),
            "--paused" => o["paused"] = true.into(),
            "--way" => o["transport"] = value()?.into(),
            "--interval" => {
                let v = value()?;
                o["interval"] = v
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s > 0.0)
                    .ok_or(format!("--interval takes seconds, not {v}"))?
                    .into()
            }
            a if a.starts_with("--") => return Err(format!("unknown option {a}")),
            a => items.push(absolute(a)),
        }
    }
    if items.is_empty() {
        return Err("cast what? a file or a link".into());
    }
    if !subs.is_empty() {
        o["subs"] = subs.into();
    }
    Ok((items, o))
}

/// A path as luchd sees it (it runs elsewhere): absolute; links stay as they are.
fn absolute(s: &str) -> String {
    if s.contains("://") {
        return s.to_string();
    }
    std::fs::canonicalize(s)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| s.to_string())
}

/// "90", "1:30" or "1:02:03" in seconds.
fn parse_time(s: &str) -> Result<f64, String> {
    let mut total = 0.0;
    for part in s.split(':') {
        total = total * 60.0
            + part
                .parse::<f64>()
                .map_err(|_| format!("not a time: {s}"))?;
    }
    Ok(total)
}

/// The media_cmd for `media` words (PROTOCOL.md 4b).
fn media_command(words: &[&str]) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let num = |w: Option<&&str>| -> Result<f64, String> {
        w.ok_or("a number is missing")?
            .parse::<f64>()
            .map_err(|_| "not a number".to_string())
    };
    Ok(match words {
        [w @ ("play" | "pause" | "toggle" | "state" | "next" | "prev")] => json!({"do": w}),
        ["photo", n] => {
            json!({"do": "photo_index", "index": n.parse::<u64>().map_err(|_| "not a photo number")?})
        }
        ["seek", t] => json!({"do": "seek", "pos": parse_time(t)?}),
        ["skip", rest @ ..] => json!({"do": "skip", "by": num(rest.first())?}),
        ["rate" | "speed", rest @ ..] => json!({"do": "rate", "rate": num(rest.first())?}),
        ["audio", id] => json!({"do": "audio", "id": id}),
        ["sub", "off"] => json!({"do": "sub", "id": null}),
        ["sub", id] => json!({"do": "sub", "id": id}),
        _ => return Err(USAGE.into()),
    })
}

fn clock(s: f64) -> String {
    let s = s.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// One human line from a media_state.
/// The TV could not bring its screen up and waits for someone to open Luch on it (`screen_not_shown`, PROTOCOL.md 4).
const NOT_SHOWN: &str = "The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). \
                         To have it open by itself: Luch's settings on the TV, \"Open shows by itself\".";

/// What `cast` says once luchd took it: `kind` as Cast returned it, `state` MediaState's answer right after.
fn cast_line(kind: &str, state: &str) -> String {
    // The TV did not open its player, whatever it was to show: said in words.
    if state.contains("screen_not_shown") {
        return state_line(state);
    }
    match kind {
        "media" => "playing on the receiver; `luchctl media` follows it",
        "doc" => "the document is on the receiver; `luchctl page next` turns its pages",
        "app" => "opened in the TV's own app",
        _ => "on the receiver",
    }
    .into()
}

fn state_line(json: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let Some(state) = v["state"].as_str() else {
        return "(nothing playing)".into();
    };
    if v["reason"] == "screen_not_shown" {
        return match state {
            "stopped" => "stopped: Nobody opened the show on the TV".into(),
            _ => format!("{state}: {NOT_SHOWN}"),
        };
    }
    let mut line = state.to_string();
    if let Some(pos) = v["pos"].as_f64() {
        line += &format!(" {}", clock(pos));
        if let Some(d) = v["dur"].as_f64() {
            line += &format!(" / {}", clock(d));
        }
    }
    if let Some(r) = v["rate"].as_f64().filter(|r| (*r - 1.0).abs() > 0.001) {
        line += &format!(" · {r}x");
    }
    if let (Some(w), Some(h)) = (v["w"].as_u64(), v["h"].as_u64()) {
        line += &format!(" · {w}x{h}");
    }
    for (kind, word) in [("audio", "sound"), ("sub", "subtitles")] {
        let list: Vec<String> = v["tracks"][kind]
            .as_array()
            .into_iter()
            .flatten()
            .map(|t| {
                let id = t["id"].as_str().unwrap_or("");
                let mark = if v["sel"][kind] == id { "*" } else { "" };
                format!("{mark}{id} {}", t["label"].as_str().unwrap_or(""))
            })
            .collect();
        if !list.is_empty() {
            line += &format!(" · {word}: {}", list.join(", "));
        }
    }
    if v["by"] == "receiver" {
        line += " (on the TV)";
    }
    if let Some(d) = v["detail"].as_str() {
        line += &format!(" · {d}");
    }
    line
}

/// One human line from the daemon's Stats JSON.
fn stats_line(json: &str) -> String {
    let v: serde_json::Value = serde_json::from_str(json).unwrap_or_default();
    let (s, r) = (&v["sender"], &v["receiver"]);
    if v["state"] == "asking" {
        return format!(
            "asking: waiting for {}",
            v["waiting_for"].as_str().unwrap_or("an answer")
        );
    }
    if s.is_null() {
        return "(not mirroring)".into();
    }
    let n = |x: &serde_json::Value| x.as_f64().map(|f| format!("{f}")).unwrap_or("–".into());
    // Cast Streaming: the TV plays each frame a set delay after capture; what counts is whether it keeps up.
    if r["way"] == "cast-stream" {
        return format!(
            "cast-stream: delay {} ms (TV {} ms) | rtt {} ms · ack {} ms · host {} ms | send {} fps {} Mbit/s · resent {} dropped {}",
            n(&r["delay_ms"]), n(&r["receiver_delay_ms"]), n(&r["rtt_ms"]), n(&r["ack_lag_ms"]), n(&s["host_ms"]),
            n(&s["fps"]), n(&s["mbps"]), n(&r["retransmits"]), n(&r["dropped"])
        );
    }
    format!(
        "≈{} ms total | rtt {} ms · host {} ms · decode {} ms | send {} fps {} Mbit/s · shown {} fps · lost {} dropped {}",
        n(&v["est_ms"]), n(&s["rtt_ms"]), n(&s["host_ms"]), n(&r["decode_ms"]),
        n(&s["fps"]), n(&s["mbps"]), n(&r["fps"]), n(&r["lost"]), n(&r["dropped"])
    )
}

/// The sound's line from the daemon's Stats JSON (PROTOCOL.md 4, "Sound stats"): how far it trails the picture, its
/// arrival to the ear, and how the receiver's playout fares. None for a session without sound, or a way that says
/// nothing of it (Cast Streaming).
fn sound_line(json: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let r = &v["receiver"];
    let a = &r["audio"];
    // A receiver that reports the playout says how far the sound trails the picture in audio_after_video_ms, and
    // audio_latency_ms is arrival to the ear there; an older one meant the trail by audio_latency_ms.
    let after = match r.get("audio_after_video_ms") {
        Some(ms) => ms.as_f64(),
        None if a.is_object() => None,
        None => r["audio_latency_ms"].as_f64(),
    };
    if after.is_none() && !a.is_object() {
        return None;
    }
    let n = |x: &serde_json::Value| x.as_f64().map(|f| format!("{f}")).unwrap_or("–".into());
    let mut parts = Vec::new();
    if let Some(ms) = after {
        parts.push(format!("{ms} ms after the picture"));
    }
    if a.is_object() {
        parts.push(format!(
            "to the ear {} ms (p99 {} ms) · D {} ms",
            n(&a["audio_ms_p50"]),
            n(&a["audio_ms_p99"]),
            n(&a["target_ms"])
        ));
        parts.push(format!(
            "underruns {} overflow {} plc {} late {} · dropped {} repeated {} ({} ppm) · resyncs {}",
            n(&a["underruns"]),
            n(&a["overflow_dropped"]),
            n(&a["plc"]),
            n(&a["late"]),
            n(&a["dropped"]),
            n(&a["repeated"]),
            n(&a["rate_ppm"]),
            n(&a["resyncs"])
        ));
    }
    Some(format!("sound: {}", parts.join(" | ")))
}

fn draw(rows: &[ReceiverRow], stats: &[(usize, String)], note: &str) {
    print!("\x1b[2J\x1b[H"); // clear screen, cursor home
    println!("Luch — receivers on the LAN\n");
    if rows.is_empty() {
        println!("  (searching…)");
    }
    for (i, (_, name, model, addr, ifname, port, connected, mirroring)) in rows.iter().enumerate() {
        let mark = if *mirroring {
            "▶"
        } else if *connected {
            "●"
        } else {
            "○"
        };
        println!(
            "  {} {mark} {name:<24} {model:<14} {addr}:{port} ({ifname})",
            i + 1
        );
        if let Some((_, line)) = stats.iter().find(|(j, _)| *j == i) {
            println!("      {line}");
        }
    }
    println!("\n  <N> connect/disconnect · f<N> fast full screen · m<N> mirror screen · w<N> one window · e<N> extend · s<N> stop · r refresh · q quit");
    if !note.is_empty() {
        println!("  {note}");
    }
    print!("> ");
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

// ponytail: line-based screen, no raw mode; ratatui when it grows menus.
async fn tui(p: &Luch1Proxy<'_>) -> zbus::Result<()> {
    use tokio::io::AsyncBufReadExt;
    let mut changes = p.receive_receivers_changed().await?;
    p.refresh().await?;
    let mut input = tokio::io::BufReader::new(tokio::io::stdin()).lines();
    let mut rows = p.receivers().await?;
    let mut note = update_line(p).await.unwrap_or_default();
    let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        let mut stats = Vec::new();
        for (i, r) in rows.iter().enumerate().filter(|(_, r)| r.7) {
            let json = p.stats(&r.0).await?;
            let line = match sound_line(&json) {
                Some(sound) => format!("{}\n      {sound}", stats_line(&json)),
                None => stats_line(&json),
            };
            stats.push((i, line));
        }
        draw(&rows, &stats, &note);
        tokio::select! {
            _ = changes.next() => {}
            _ = tick.tick() => {}
            line = input.next_line() => {
                let Ok(Some(line)) = line else { break };
                let cmd = line.trim();
                note.clear();
                let pick = |n: &str| n.parse::<usize>().ok().filter(|n| (1..=rows.len()).contains(n)).map(|n| &rows[n - 1]);
                let action = cmd.get(..1).zip(cmd.get(1..)).and_then(|(a, n)| Some((a, pick(n)?)));
                if let Some((a @ ("f" | "m" | "w" | "e" | "s"), (id, name, ..))) = action {
                    let r = match a {
                        "s" => p.stop_mirror(id).await.map(|_| "stopped"),
                        "f" => p.mirror(id, "fast").await.map(|_| "mirroring full screen, lowest latency"),
                        "w" => p.mirror(id, "window").await.map(|_| "mirroring a window"),
                        "e" => p.mirror(id, "virtual").await.map(|_| "extending the desktop"),
                        _ => p.mirror(id, "monitor").await.map(|_| "mirroring"),
                    };
                    note = match r { Ok(s) => format!("{name}: {s}"), Err(err) => format!("{name}: {err}") };
                    rows = p.receivers().await?;
                    continue;
                }
                match (cmd, cmd.parse::<usize>()) {
                    ("q", _) => break,
                    (_, Ok(n)) if (1..=rows.len()).contains(&n) => {
                        let (id, name, _, _, _, _, connected, _) = &rows[n - 1];
                        let r: zbus::Result<&str> = if *connected { p.disconnect(id).await.map(|_| "disconnected") } else { p.connect(id).await.map(|_| "connected") };
                        note = match r {
                            Ok(s) => format!("{name}: {s}"),
                            Err(err) => format!("{name}: {err}"),
                        };
                    }
                    ("" | "r", _) => {
                        note = match p.refresh().await {
                            Ok(()) => "refreshing receivers…".into(),
                            Err(e) => e.to_string(),
                        };
                    }
                    _ => note = format!("unknown command: {cmd}"),
                }
            }
        }
        rows = p.receivers().await?;
    }
    println!();
    Ok(())
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // Answered here: no luchd, no session bus needed.
    match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["--version" | "-V"] => return println!("luchctl {}", env!("CARGO_PKG_VERSION")),
        ["--help" | "-h" | "help"] => return println!("{USAGE}"),
        _ => {}
    }
    luch_proto::crash::install("luchctl", env!("CARGO_PKG_VERSION"));
    // The switch is a file every Luch program reads: no luchd needed.
    if args.len() >= 2 && args[0] == "reports" && args[1] == "auto" {
        match reports_auto(&args[2..]) {
            Ok(s) => println!("{s}"),
            Err(e) => {
                eprintln!("luchctl: {e}");
                std::process::exit(2);
            }
        }
        return;
    }
    // Started by a browser for the extension: Chromium passes the extension's origin, Firefox the manifest's path
    // and the extension's id.
    if args
        .first()
        .is_some_and(|a| a.starts_with("chrome-extension://"))
        || args.get(1).is_some_and(|a| a == "luch@toxblh.github.io")
    {
        let r = async {
            let conn = zbus::Connection::session()
                .await
                .map_err(|e| e.to_string())?;
            let p = Luch1Proxy::new(&conn).await.map_err(|e| e.to_string())?;
            native::run(p).await
        };
        if let Err(msg) = r.await {
            eprintln!("luchctl native host: {msg}");
            std::process::exit(1);
        }
        return;
    }
    // Analysing a video needs no luchd: it may run on any computer the video was copied to.
    if args.len() >= 2 && args[0] == "latency" && args[1] == "analyze" {
        if let Err(msg) = luch_latency::cli::analyze(&args[2..]) {
            eprintln!("luchctl: {msg}");
            std::process::exit(1);
        }
        return;
    }
    let mut args = args;
    if args.first().is_some_and(|a| a == "--pick") {
        desktop::enable();
        args.remove(0);
        // The launcher's icon, not a file's menu: the files are chosen first.
        if let [what] = args.as_slice() {
            if what == "cast" || what == "present" {
                let title = if what == "cast" {
                    "Show on TV"
                } else {
                    "Present on TV"
                };
                let files = desktop::files(title).unwrap_or_default();
                args.extend(
                    files
                        .into_iter()
                        .take(if what == "cast" { usize::MAX } else { 1 }),
                );
            }
        }
    }
    let mut result = run(&args).await;
    // A receiver that asks for pairing: the code is typed here (or in a dialog), then the command goes on.
    if let Err(msg) = &result {
        let can_ask = std::io::stdin().is_terminal() || desktop::on();
        if let (Some(id), true) = (pairing_id(msg), can_ask) {
            if args.first().map(String::as_str) != Some("pair") {
                let id = id.to_string();
                result = async {
                    let conn = zbus::Connection::session()
                        .await
                        .map_err(|e| e.to_string())?;
                    let p = Luch1Proxy::new(&conn).await.map_err(|e| e.to_string())?;
                    pair_with(&p, &id, None).await
                }
                .await;
                if result.is_ok() {
                    result = run(&args).await;
                }
            }
        }
    }
    if let Err(msg) = result {
        eprintln!("luchctl: {msg}");
        if desktop::on() && !std::io::stderr().is_terminal() {
            desktop::error(&msg);
        }
        std::process::exit(1);
    }
}

/// `reports auto [on|off]`: turns automatic crash reports on or off, and says what they are now.
fn reports_auto(rest: &[String]) -> Result<String, String> {
    use luch_proto::crash;
    match rest {
        [] => {}
        [w] if w == "on" || w == "off" => {
            crash::set_enabled(w == "on").map_err(|e| e.to_string())?
        }
        _ => return Err("reports auto [on|off]".into()),
    }
    Ok(format!(
        "automatic crash reports: {}{}",
        if crash::enabled() { "on" } else { "off" },
        if crash::available() {
            ""
        } else {
            " (this build sends them nowhere: no LUCH_REPORT_DSN)"
        }
    ))
}

/// The receiver in luchd's "asks for pairing ... `luchctl pair <id>`" refusal, or in an AirPlay device's "asks for
/// its AirPlay password: `luchctl pair <id> <password>`".
fn pairing_id(msg: &str) -> Option<&str> {
    if !msg.contains("asks for pairing") && !msg.contains("asks for its AirPlay password") {
        return None;
    }
    let rest = &msg[msg.find("`luchctl pair ")? + "`luchctl pair ".len()..];
    Some(&rest[..rest.find(['`', ' '])?])
}

/// Whether a word is a pairing code (six digits, or a Miracast sink's eight-digit PIN) rather than a receiver's name.
fn pair_code(w: &str) -> bool {
    (w.len() == 6 || w.len() == 8) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Whether a word can be an AirPlay TV's code: as many digits as the TV makes it, 4 to 8.
fn airplay_code(w: &str) -> bool {
    (4..=8).contains(&w.len()) && w.bytes().all(|b| b.is_ascii_digit())
}

/// Who waits for a code typed now (Pairing's step "code").
#[derive(Debug, Default)]
struct CodeWait {
    /// The AirPlay TVs, by id: every TV's AirPlay way, also one under another way's row (Devices' transports).
    airplay: Vec<String>,
    /// A Luch receiver or a Miracast sink (a row of Receivers): its six digits or its PIN's eight.
    luch: bool,
}

/// Who waits for a code: a password asked for is no code, so a lone number never goes to it.
async fn waiting(p: &Luch1Proxy<'_>) -> CodeWait {
    let at_code = |st: String| {
        let st = serde_json::from_str::<serde_json::Value>(&st).unwrap_or_default();
        luch_proto::pair_ask::takes_lone_number(st["step"].as_str().unwrap_or_default())
    };
    let all = devices(p).await;
    let mut ids: Vec<String> = all
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["transports"].as_array().into_iter().flatten())
        .filter_map(|t| t["id"].as_str())
        .filter(|id| kind_of(id) == "airplay")
        .map(String::from)
        .collect();
    ids.sort();
    ids.dedup();
    let mut w = CodeWait::default();
    for id in ids {
        if at_code(p.pairing(&id).await.unwrap_or_default()) {
            w.airplay.push(id);
        }
    }
    for r in p.receivers().await.unwrap_or_default() {
        if kind_of(&r.0) != "airplay" && at_code(p.pairing(&r.0).await.unwrap_or_default()) {
            w.luch = true;
        }
    }
    w
}

/// What `pair`'s words mean.
#[derive(Debug, PartialEq)]
enum PairArgs<'a> {
    /// The code of the one AirPlay TV waiting for it: `pair 1234`.
    Waiting(&'a str, &'a str),
    /// A receiver by name or id (None: the only one), and its code if given.
    Named(Option<&'a str>, Option<&'a str>),
}

/// `pair`'s words, given who waits for a code: a lone 4 to 8 digits is the code of the one AirPlay TV waiting (an
/// AirPlay code is as short as 4 digits, which would else be taken for a TV's name), unless it is six or eight while
/// a Luch receiver or a Miracast sink waits for its own; with no AirPlay TV waiting, six or eight digits are a Luch
/// receiver's code or a Miracast PIN, any other word a receiver.
fn pair_args<'a>(rest: &[&'a str], waiting: &'a CodeWait) -> Result<PairArgs<'a>, String> {
    Ok(match rest {
        [c] if airplay_code(c)
            && !waiting.airplay.is_empty()
            && !(pair_code(c) && waiting.luch) =>
        {
            match waiting.airplay.as_slice() {
                [id] => PairArgs::Waiting(id, c),
                all => {
                    return Err(format!(
                    "{} AirPlay TVs are waiting for a code: name one, `luchctl pair <id> {c}` ({})",
                    all.len(),
                    all.join(", ")
                ))
                }
            }
        }
        [c] if pair_code(c) => PairArgs::Named(None, Some(c)),
        [k] => PairArgs::Named(Some(k), None),
        [k, c] => PairArgs::Named(Some(k), Some(c)),
        _ => PairArgs::Named(None, None),
    })
}

/// Pairs with a receiver: connects (the TV shows a code, maybe after its person allows it), asks for the code
/// unless given, and hands it to luchd. Already paired: says so.
async fn pair_with(p: &Luch1Proxy<'_>, id: &str, code: Option<&str>) -> Result<(), String> {
    let reason = |e: zbus::Error| match e {
        zbus::Error::MethodError(_, Some(d), _) => d,
        e => e.to_string(),
    };
    // An AirPlay device has nothing to connect to: its code (or password) goes straight to luchd.
    if kind_of(id) == "airplay" {
        if let Some(c) = code {
            send_typed(p, id, c).await?;
            println!("paired: from now on it lets this computer in");
            return Ok(());
        }
        return type_code(p, id, None).await;
    }
    match p.connect(id).await {
        Ok(_) => {
            println!("already paired: the receiver lets this computer in");
            return Ok(());
        }
        Err(e) => {
            let msg = reason(e);
            if msg.starts_with("already connected") {
                let info: serde_json::Value =
                    serde_json::from_str(&p.info(id).await.map_err(reason)?).unwrap_or_default();
                println!(
                    "{}",
                    if info["paired"] == true {
                        "already paired and connected"
                    } else {
                        "connected to an older receiver: it has no pairing and no encryption"
                    }
                );
                return Ok(());
            }
            if pairing_id(&msg).is_none() {
                return Err(msg);
            }
        }
    }
    type_code(p, id, code).await
}

/// What a pairing state asks to be typed here: the code on the TV, or an AirPlay device's password.
#[derive(Debug, PartialEq)]
enum Secret {
    Code,
    Password,
}

fn asked_for(st: &serde_json::Value) -> Option<Secret> {
    match luch_proto::pair_ask::asked(st["step"].as_str().unwrap_or_default()) {
        Some("code") => Some(Secret::Code),
        Some(_) => Some(Secret::Password),
        None => None,
    }
}

/// What the tests type at the prompt.
#[cfg(test)]
static TYPED: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// The code or the password typed here: in a dialog on the desktop, else at the terminal, a password unechoed.
fn read_secret(name: &str, what: &Secret) -> Result<String, String> {
    #[cfg(test)]
    if let Some(t) = TYPED.lock().unwrap().clone() {
        return Ok(t);
    }
    let password = *what == Secret::Password;
    if desktop::on() && !std::io::stdin().is_terminal() {
        return if password {
            desktop::password(name)
        } else {
            desktop::code(name)
        }
        .ok_or_else(|| "no dialog to type it in: run `luchctl pair` in a terminal".into());
    }
    use std::io::Write;
    if password {
        print!("AirPlay password of {name}: ");
    } else {
        print!("Code shown on {name}: ");
    }
    let _ = std::io::stdout().flush();
    // A password is not shown as it is typed: sh turns the terminal's echo off for the line and back on after it,
    // also when Ctrl-C ends luchctl meanwhile (its trap).
    let mut line = String::new();
    if password && std::io::stdin().is_terminal() {
        let out = std::process::Command::new("sh")
            .args([
                "-c",
                "trap 'stty echo' INT TERM HUP; stty -echo; IFS= read -r p; s=$?; stty echo; printf '%s' \"$p\"; exit $s",
            ])
            .stdin(std::process::Stdio::inherit())
            .stderr(std::process::Stdio::inherit())
            .output()
            .map_err(|e| e.to_string())?;
        println!();
        line = String::from_utf8_lossy(&out.stdout).into_owned();
    } else {
        std::io::stdin()
            .read_line(&mut line)
            .map_err(|e| e.to_string())?;
    }
    // A password is taken as typed, its spaces too; a code without the spaces around it.
    let typed = if password {
        line.trim_end_matches(['\r', '\n'])
    } else {
        line.trim()
    };
    if typed.is_empty() {
        return Err(if password {
            "no password typed".into()
        } else {
            "no code typed".into()
        });
    }
    Ok(typed.to_string())
}

/// A lone number for the only receiver, which is an AirPlay device: it takes it only while it shows its code. A
/// password goes only by name (`pair <id> <password>`), or luchd would keep the digits as an AirPlay 1 password.
async fn lone_code_to(p: &Luch1Proxy<'_>, id: &str) -> Result<(), String> {
    let st: serde_json::Value =
        serde_json::from_str(&p.pairing(id).await.map_err(|e| e.to_string())?).unwrap_or_default();
    let name = st["name"].as_str().unwrap_or(id);
    if luch_proto::pair_ask::takes_lone_number(st["step"].as_str().unwrap_or_default()) {
        return Ok(());
    }
    match asked_for(&st) {
        Some(Secret::Password) => Err(format!(
            "{name} asks for its AirPlay password, not a code: `luchctl pair {id} <password>`"
        )),
        _ => Err(format!(
            "{name} shows no AirPlay code now: start showing on it, then type the code it shows"
        )),
    }
}

/// What was typed for `id`, to luchd's Pair. A TV in HomeKit's backoff (an LG after codes shown before) takes the
/// code on its screen only after luchd's `wait_s`: waited out here, said once, and the code goes then. luchd gives a
/// code typed in a longer wait back with the wait; it goes again after it, once.
async fn send_typed(p: &Luch1Proxy<'_>, id: &str, typed: &str) -> Result<(), String> {
    let reason = |e: zbus::Error| match e {
        zbus::Error::MethodError(_, Some(d), _) => d,
        e => e.to_string(),
    };
    for last in [false, true] {
        let st: serde_json::Value =
            serde_json::from_str(&p.pairing(id).await.map_err(reason)?).unwrap_or_default();
        if let Some(n) = st["wait_s"].as_u64().filter(|n| *n > 0) {
            let name = st["name"].as_str().unwrap_or("the TV");
            println!("{name} takes the code in {n} s: it goes then");
            tokio::time::sleep(std::time::Duration::from_secs(n)).await;
        }
        match p.pair(id, typed).await.map_err(reason) {
            Err(e) if !last && e.contains("then type the code on its screen again") => continue,
            r => return r.map(drop),
        }
    }
    Ok(())
}

/// A receiver asking for pairing under `id` (Pairing): waits for its code on the TV, asks for it unless given, and
/// hands it to luchd.
async fn type_code(p: &Luch1Proxy<'_>, id: &str, code: Option<&str>) -> Result<(), String> {
    let reason = |e: zbus::Error| match e {
        zbus::Error::MethodError(_, Some(d), _) => d,
        e => e.to_string(),
    };
    let mut told = false;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(70);
    let (name, what) = loop {
        let st: serde_json::Value =
            serde_json::from_str(&p.pairing(id).await.map_err(reason)?).unwrap_or_default();
        let name = st["name"].as_str().unwrap_or("the receiver").to_string();
        // A code on the TV, or an AirPlay device's password: either is typed now.
        if let Some(what) = asked_for(&st) {
            if st["wrong"] == true && code.is_none() {
                println!("The AirPlay password typed for {name} last did not work.");
            }
            break (name, what);
        }
        match st["step"].as_str() {
            Some("allow") if !told => {
                println!("{name} is asking its viewers first: allow the connection on the TV");
                told = true;
            }
            Some("failed") => return Err(st["reason"].as_str().unwrap_or("pairing failed").into()),
            Some("paired") => return Ok(()),
            _ => {}
        }
        if std::time::Instant::now() > until {
            return Err("nobody answered on the TV".into());
        }
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    };
    let typed = match code {
        Some(c) => c.to_string(),
        None => {
            let typed = read_secret(&name, &what)?;
            // luchd lets an AirPlay TV's code go with the TV (about a minute): one typed after it would be taken
            // for a password.
            if what == Secret::Code && kind_of(id) == "airplay" {
                let st: serde_json::Value =
                    serde_json::from_str(&p.pairing(id).await.map_err(reason)?).unwrap_or_default();
                if !luch_proto::pair_ask::takes_lone_number(st["step"].as_str().unwrap_or_default())
                {
                    return Err(format!(
                        "{name} no longer shows that code: start showing on it again for a new one"
                    ));
                }
            }
            typed
        }
    };
    send_typed(p, id, &typed).await?;
    println!("paired with {name}: from now on it lets this computer in");
    Ok(())
}

/// `direct [r]`: the TV over its own Wi-Fi network, followed step by step; the code is asked here when it pairs.
async fn direct_with(p: &Luch1Proxy<'_>, key: &str) -> Result<(), String> {
    let reason = |e: zbus::Error| match e {
        zbus::Error::MethodError(_, Some(d), _) => d,
        e => e.to_string(),
    };
    let mut changes = p.receive_direct_changed().await.map_err(reason)?;
    let started: serde_json::Value =
        serde_json::from_str(&p.direct(key).await.map_err(reason)?).unwrap_or_default();
    println!(
        "{}",
        match started["leaves"].as_str() {
            Some(net) => format!(
                "this computer leaves '{net}' while showing, and comes back after (`luchctl direct off`)"
            ),
            None => "this computer's Wi-Fi joins the TV's network while showing".into(),
        }
    );
    while let Some(c) = changes.next().await {
        let Ok(a) = c.args() else { continue };
        let s: serde_json::Value = serde_json::from_str(a.status()).unwrap_or_default();
        if let Some(line) = direct_line(&s) {
            println!("{line}");
        }
        match s["step"].as_str() {
            Some("pairing") => type_code(p, s["key"].as_str().unwrap_or_default(), None).await?,
            Some("on") => return Ok(()),
            Some("failed") => return Err(s["reason"].as_str().unwrap_or("it did not work").into()),
            _ => {}
        }
    }
    Err("luchd went away (is it running?)".into())
}

/// A step of a direct connection (DirectChanged) in words; None for a failure, which is the command's error.
/// `WifiDirect` in lines: what does it or why nothing can, whether the Wi-Fi keeps its network, the hints, and the TVs
/// heard lately.
fn wifi_direct_lines(v: &serde_json::Value) -> Vec<String> {
    let c = &v["caps"];
    let s = |x: &serde_json::Value| x.as_str().unwrap_or_default().to_string();
    let mut out = vec![match (c["find"].as_str(), c["connect"].as_str()) {
        (Some(f), Some(k)) => format!("Wi-Fi Direct: searches through {f}, connects through {k}"),
        (Some(f), None) => format!("Wi-Fi Direct: searches through {f}, cannot connect"),
        _ => "Wi-Fi Direct: not available".into(),
    }];
    let each = |k: &str| c[k].as_array().cloned().unwrap_or_default();
    out.extend(each("reasons").iter().map(|r| format!("  why: {}", s(r))));
    if let Some(k) = c["concurrency"].as_str() {
        out.push(format!(
            "  keeps its Wi-Fi network meanwhile: {}",
            match k {
                "any-channel" => "yes",
                "same-channel" => "only with the group on its channel",
                "never" => "no",
                _ => "unknown",
            }
        ));
    }
    out.extend(each("hints").iter().map(|h| format!("  hint: {}", s(h))));
    if let Some(i) = v["up"].as_str() {
        out.push(format!("  a group is up on {i}"));
    }
    for t in v["sinks"].as_array().into_iter().flatten() {
        if t["possible"] == true {
            out.push(format!(
                "  {} ({}): maybe a screen (no Wi-Fi Display answer yet)",
                s(&t["name"]),
                s(&t["addr"])
            ));
            continue;
        }
        let mut more = String::new();
        if t["heard"] == "beacon" {
            more.push_str(", heard by its beacon");
        }
        if let Some(m) = t["mice"].as_object() {
            let ips: Vec<String> = m["ips"].as_array().into_iter().flatten().map(&s).collect();
            more.push_str(&format!(
                ", MS-MICE {} at {}",
                s(&m["host"]),
                ips.join(", ")
            ));
        }
        out.push(
            format!(
                "  {} ({}): {}, {}, RTSP {}{}",
                s(&t["name"]),
                s(&t["addr"]),
                s(&t["role"]),
                if t["available"] == true {
                    "available"
                } else {
                    "busy or asking"
                },
                t["rtsp_port"],
                if t["owner"] == true {
                    ", keeps its own group"
                } else {
                    ""
                }
            ) + &more,
        );
    }
    let b = &v["search"];
    if b.is_object() {
        let pickers = b["pickers"].as_u64().unwrap_or(0);
        let state = match b["state"].as_str().unwrap_or_default() {
            "searching" => "searching now".to_string(),
            "waiting" => format!("next burst in {} s", b["next_s"].as_u64().unwrap_or(0)),
            "closed" => "no picker open".to_string(),
            "busy" => "paused while this computer shows something".to_string(),
            "idle" => "stopped: nothing done in the picker for 5 minutes".to_string(),
            "off" => "switched off".to_string(),
            other => other.to_string(),
        };
        out.push(format!(
            "  background search: {}, {pickers} picker{} open, {state}{}",
            if b["on"] == true { "on" } else { "off" },
            if pickers == 1 { "" } else { "s" },
            b["how"]
                .as_str()
                .filter(|h| !h.is_empty())
                .map(|h| format!(" ({h})"))
                .unwrap_or_default()
        ));
    }
    out
}

fn direct_line(s: &serde_json::Value) -> Option<String> {
    let name = s["name"].as_str().unwrap_or("the TV");
    let ssid = s["ssid"].as_str().unwrap_or("");
    Some(match s["step"].as_str()? {
        "looking" => "listening for TVs nearby over Bluetooth".into(),
        "opening" => format!("opening the Bluetooth channel of {name}"),
        "pairing" => format!("{name} asks for pairing"),
        "asking" => format!("{name} asks its viewers: allow the direct connection on the TV"),
        "joining" => match s["band"].as_str().filter(|b| !b.is_empty()) {
            Some(band) => format!("joining the network of {name}, '{ssid}' ({band})"),
            None => format!("joining the network of {name}, '{ssid}'"),
        },
        "connecting" => format!("connecting to {name} over '{ssid}'"),
        "on" => format!(
            "connected to {name} directly: `luchctl mirror` shows this screen; `luchctl direct off` goes back{}",
            s["previous"]
                .as_str()
                .map(|p| format!(" to '{p}'"))
                .unwrap_or_default()
        ),
        "back" => s["note"].as_str().unwrap_or("back").into(),
        _ => return None,
    })
}

/// What root runs to make its luch-kms from the user's copy: the same lines as install.sh's KMS_ROOT_SH (`$1` the
/// user's copy, `$2` root's, `$3` setcap). The capability goes only to a file root owns: on the user's own, any program
/// of the user's could rewrite it in place and keep it.
pub const KMS_ROOT_SH: &str = r#"set -e; umask 022; case $2 in /usr/local/libexec/luch/luch-kms|/var/lib/luch-kms/luch-kms) ;; *) echo "luch: not a place for luch-kms: $2" >&2; exit 2;; esac; case $3 in setcap|/usr/sbin/setcap|/sbin/setcap|/usr/bin/setcap|/bin/setcap) ;; *) echo "luch: not setcap: $3" >&2; exit 2;; esac; [ -f "$1" ] && [ ! -L "$1" ] || { echo "luch: not a plain file: $1" >&2; exit 2; }; exec 3<"$1"; u=$(stat -L -c %u /dev/fd/3); [ -f /dev/fd/3 ] && [ ! -L "$1" ] && [ "$(stat -L -c %d:%i /dev/fd/3)" = "$(stat -c %d:%i -- "$1")" ] && [ "$u" != 0 ] && [ "$u" = "${PKEXEC_UID:-${SUDO_UID:-$u}}" ] || { echo "luch: $1 is not a file of the user who asked" >&2; exit 2; }; install -d -o root -g root -m 0755 "${2%/*}"; rm -f "$2.new"; cat <&3 >"$2.new"; chown root:root "$2.new"; chmod 0755 "$2.new"; "$3" cap_sys_admin+ep "$2.new"; mv -f "$2.new" "$2""#;

/// Root's two places for its luch-kms: the only ones KMS_ROOT_SH writes to.
pub const ROOT_KMS: [&str; 2] = [
    "/usr/local/libexec/luch/luch-kms",
    "/var/lib/luch-kms/luch-kms",
];

/// The copy root's luch-kms at `kms` is made from: `from`, as luchd names it, while it is there. An older luchd
/// kept only `setcap` (an install.sh that could not ask for the password, so root's file was never made): then the
/// user's luch-kms in `dir` (beside this program, where install.sh put both). `Some("")`: setcap on root's own file as
/// it is, when there is no copy to make it from. `None`: nothing to do, and setcap is never run on a file that is not
/// there, nor on one outside root's two places.
pub fn fast_mode_from(kms: &str, from: &str, dir: Option<&std::path::Path>) -> Option<String> {
    let plain =
        |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file());
    // Only root's places: setcap never goes to a file the user owns.
    if !ROOT_KMS.contains(&kms) {
        return None;
    }
    if !from.is_empty() && plain(std::path::Path::new(from)) {
        return Some(from.into());
    }
    // Whose it is, root's step checks on the file it opens.
    if let Some(mine) = dir.map(|d| d.join("luch-kms")).filter(|m| plain(m)) {
        return Some(mine.to_string_lossy().into_owned());
    }
    std::path::Path::new(kms).exists().then(String::new)
}

/// The command (after `sudo` or `pkexec`) that gives the fast mode its permission: root's copy made from `from`, or,
/// from an older luchd that names no copy, setcap on `kms` itself.
pub fn fast_mode_argv(setcap: &str, kms: &str, from: &str) -> Vec<String> {
    if from.is_empty() {
        return [setcap, "cap_sys_admin+ep", kms].map(String::from).to_vec();
    }
    ["/bin/sh", "-c", KMS_ROOT_SH, "sh", from, kms, setcap]
        .map(String::from)
        .to_vec()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_show_waiting_says_what_it_waits_for() {
        use serde_json::json;
        let dialog = super::waiting_line(&json!({"state": "asking", "asks": "dialog",
            "waiting_for": "the screen-sharing dialog on this computer"}));
        assert!(
            dialog.contains("answer the screen-sharing dialog on this computer, if one is open"),
            "{dialog}"
        );
        // An older luchd says only that it asks: its dialog, as before.
        let old = super::waiting_line(&json!({"state": "asking"}));
        assert!(old.contains("screen-sharing dialog"), "{old}");
        // An X11 desktop without the portal (LUCH-44): a click on the window, and no dialog anywhere.
        let click = super::waiting_line(&json!({"state": "asking", "asks": "click",
            "waiting_for": "a click on the window to show, on this computer (a right click cancels)"}));
        assert!(click.contains("a click on the window to show"), "{click}");
        assert!(!click.contains("dialog"), "{click}");
        // A start slow past any asking (software encoding) waits for its first picture: no dialog is open.
        let slow = super::waiting_line(&json!({}));
        assert!(
            slow.contains("first picture") && !slow.contains("dialog"),
            "{slow}"
        );
    }

    #[test]
    fn each_wait_is_said_once_and_slowness_counts_from_the_answer() {
        use serde_json::json;
        use std::time::{Duration, Instant};
        let ms = |t: Instant, n: u64| t + Duration::from_millis(n);
        let (t, asking, none) = (
            Instant::now(),
            json!({"state": "asking", "asks": "dialog"}),
            json!({}),
        );
        // A dialog answered after 10 s, the picture within 1.5 s of the answer: one line.
        let mut w = super::Waiting::new(t);
        assert!(w.step(&asking, ms(t, 250)).unwrap().contains("dialog"));
        assert_eq!(w.step(&asking, ms(t, 10_000)), None);
        assert_eq!(w.step(&none, ms(t, 10_250)), None, "just answered");
        assert_eq!(w.step(&none, ms(t, 11_400)), None);
        // Slow past the answer: said once.
        assert!(w
            .step(&none, ms(t, 11_600))
            .unwrap()
            .contains("first picture"));
        assert_eq!(w.step(&none, ms(t, 20_000)), None);
        // A named X11 monitor asks nobody: only a slow start is said, after 1.5 s.
        let mut w = super::Waiting::new(t);
        assert_eq!(w.step(&none, ms(t, 1_000)), None);
        assert!(w
            .step(&none, ms(t, 1_600))
            .unwrap()
            .contains("first picture"));
        // The portal's dialog, then the X server's click where the portal did not share: each said.
        let click = json!({"state": "asking", "asks": "click", "waiting_for": "a click on the window to show"});
        let mut w = super::Waiting::new(t);
        assert!(w.step(&asking, ms(t, 250)).unwrap().contains("dialog"));
        assert!(w.step(&click, ms(t, 5_000)).unwrap().contains("a click"));
        assert_eq!(w.step(&click, ms(t, 6_000)), None);
    }

    /// A receiver added by an address it is already listed under another one at says so (it was "receiver went
    /// away" before).
    #[test]
    fn an_add_of_a_receiver_listed_elsewhere_says_where() {
        let row = |address: &str| -> luch_proto::ReceiverRow {
            (
                "tv-id".into(),
                "Living room".into(),
                String::new(),
                address.into(),
                "eth0".into(),
                47800,
                false,
                false,
            )
        };
        assert_eq!(
            super::added_line("127.0.0.1:47800", "tv-id", &[row("192.168.5.20")]),
            "already listed: Living room at 192.168.5.20:47800 (tv-id), the address shows go to"
        );
        assert_eq!(
            super::added_line("192.168.5.20:47800", "tv-id", &[row("192.168.5.20")]),
            "added tv-id"
        );
        assert_eq!(
            super::added_line("192.168.5.20", "tv-id", &[]),
            "added tv-id"
        );
        assert_eq!(
            super::added_line("[fe80::1%eth0]:47800", "tv-id", &[row("fe80::1%wlan0")]),
            "added tv-id"
        );
        assert!(
            super::added_line("2001:db8::20", "tv-id", &[row("192.168.5.20")])
                .starts_with("already listed")
        );
    }

    /// An older luchd kept only `setcap` (install.sh could not ask for the password, so root's file was never made):
    /// the copy is the user's luch-kms beside luchctl; setcap alone only on a file that is there.
    #[test]
    fn without_a_copy_named_root_file_is_made_from_the_one_beside() {
        use super::fast_mode_from as from;
        let var = "/var/lib/luch-kms/luch-kms";
        if std::path::Path::new(var).exists() {
            eprintln!("{var} is there: this test needs a computer without it");
            return;
        }
        // Root's places are the ones root's step takes.
        let places = format!("case $2 in {}|{})", super::ROOT_KMS[0], super::ROOT_KMS[1]);
        assert!(super::KMS_ROOT_SH.contains(&places));
        let dir = std::env::temp_dir().join(format!("luch-kms-from-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Nothing beside, nothing named, root's file not there: nothing to run.
        assert_eq!(from(var, "", Some(&dir)), None);
        assert_eq!(from(var, "", None), None);
        // Named, but gone since: nothing either.
        assert_eq!(from(var, "/home/a/.local/bin/luch-kms", Some(&dir)), None);
        let named = dir.join("named");
        std::fs::write(&named, b"kms").unwrap();
        let named = named.to_string_lossy().into_owned();
        assert_eq!(from(var, &named, Some(&dir)), Some(named.clone()));
        let mine = dir.join("luch-kms");
        std::fs::write(&mine, b"kms").unwrap();
        let mine_s = mine.to_string_lossy().into_owned();
        assert_eq!(from(var, "", Some(&dir)), Some(mine_s.clone()));
        assert_eq!(
            from(var, "/home/a/.local/bin/luch-kms", Some(&dir)),
            Some(mine_s)
        );
        // Not one of root's places (an older Luch's own file, there or not): setcap never goes to it.
        assert_eq!(from(&mine.to_string_lossy(), "", Some(&dir)), None);
        assert_eq!(from(&mine.to_string_lossy(), &named, None), None);
        assert_eq!(from("/tmp/nowhere/luch-kms", "", Some(&dir)), None);
        // A link is not a plain file.
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&mine, other.join("luch-kms")).unwrap();
        assert_eq!(from(var, "", Some(&other)), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_fast_mode_is_given_to_roots_copy_only() {
        let argv = super::fast_mode_argv(
            "/usr/sbin/setcap",
            "/usr/local/libexec/luch/luch-kms",
            "/home/a/.local/bin/luch-kms",
        );
        assert_eq!(argv[..3], ["/bin/sh", "-c", super::KMS_ROOT_SH]);
        assert_eq!(
            argv[3..],
            [
                "sh",
                "/home/a/.local/bin/luch-kms",
                "/usr/local/libexec/luch/luch-kms",
                "/usr/sbin/setcap"
            ]
        );
        let install =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../install.sh")).unwrap();
        assert!(
            install.contains(&format!("KMS_ROOT_SH='{}'", super::KMS_ROOT_SH)),
            "the same lines as install.sh"
        );
    }
    #[test]
    fn wifi_direct_is_said_in_lines() {
        use super::wifi_direct_lines;
        use serde_json::json;
        let v = json!({"caps": {"find": "NetworkManager", "connect": "NetworkManager", "concurrency": "same-channel",
                                "reasons": [], "hints": ["wpa_supplicant answers only root here"]},
                       "up": null,
                       "sinks": [{"name": "Living room TV", "addr": "02:00:00:00:00:11", "role": "sink",
                                  "available": false, "rtsp_port": 7236, "owner": true},
                                 {"name": "Bedroom TV", "addr": "02:00:00:00:00:88", "role": "sink",
                                  "available": true, "rtsp_port": 7236, "possible": true, "heard": "p2p"},
                                 {"name": "DESKTOP-1", "addr": "02:00:00:00:00:aa", "role": "sink",
                                  "available": true, "rtsp_port": 7236, "heard": "beacon",
                                  "mice": {"host": "DESKTOP-1", "ips": ["192.168.1.60"]}}],
                       "search": {"on": true, "pickers": 1, "state": "waiting", "next_s": 30,
                                  "how": "NetworkManager"}});
        assert_eq!(
            wifi_direct_lines(&v),
            vec![
                "Wi-Fi Direct: searches through NetworkManager, connects through NetworkManager",
                "  keeps its Wi-Fi network meanwhile: only with the group on its channel",
                "  hint: wpa_supplicant answers only root here",
                "  Living room TV (02:00:00:00:00:11): sink, busy or asking, RTSP 7236, keeps its own group",
                "  Bedroom TV (02:00:00:00:00:88): maybe a screen (no Wi-Fi Display answer yet)",
                "  DESKTOP-1 (02:00:00:00:00:aa): sink, available, RTSP 7236, heard by its beacon, MS-MICE DESKTOP-1 at 192.168.1.60",
                "  background search: on, 1 picker open, next burst in 30 s (NetworkManager)",
            ]
        );
        let no = json!({"caps": {"find": null, "connect": null, "reasons": ["this computer's Wi-Fi (rtw88) cannot do Wi-Fi Direct"], "hints": []}, "sinks": []});
        assert_eq!(
            wifi_direct_lines(&no),
            vec![
                "Wi-Fi Direct: not available",
                "  why: this computer's Wi-Fi (rtw88) cannot do Wi-Fi Direct"
            ]
        );
    }

    use super::*;

    #[test]
    fn a_source_may_name_the_x11_monitor_or_window() {
        assert!(is_source("window"));
        assert!(is_source("window:0x3a00007"));
        assert!(is_source("monitor:HDMI-1"));
        assert!(!is_source("monitor:"));
        assert!(!is_source("virtual:x"));
        assert!(!is_source("Living room TV"));
    }

    /// A luchd whose shows fail after Mirror has returned (`fail`), or show a picture.
    struct FakeLuchd {
        fail: bool,
        showing: std::sync::Arc<std::sync::atomic::AtomicBool>,
        /// The sources Mirror was asked for.
        asked: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        /// The sound formats set: (id, format), "" for the one for all.
        formats: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
        /// Where pairing with the AirPlay way of the TV "tv" stands: "none", "code" or "password".
        airplay_step: &'static str,
        /// The receiver "tv" shows its six digits and waits for them.
        luch_waits: bool,
        /// What Pair was given: (id, code).
        paired: std::sync::Arc<std::sync::Mutex<Vec<(String, String)>>>,
        /// The only row of Receivers is the AirPlay TV itself (no Cast way in front of it).
        only_airplay: bool,
        /// Until when the AirPlay TV refuses tries (HomeKit's backoff, `wait_s`), and when Pair was called.
        airplay_wait: Option<std::time::Instant>,
        paired_at: std::sync::Arc<std::sync::Mutex<Vec<std::time::Instant>>>,
    }

    impl FakeLuchd {
        fn new(fail: bool) -> FakeLuchd {
            FakeLuchd {
                fail,
                showing: Default::default(),
                asked: Default::default(),
                formats: Default::default(),
                airplay_step: "none",
                luch_waits: false,
                paired: Default::default(),
                only_airplay: false,
                airplay_wait: None,
                paired_at: Default::default(),
            }
        }
    }

    /// The tests that take luchd's name on the private bus, one at a time.
    static BUS_NAME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

    /// Serves `fake` as luchd on the session bus; None (the test skipped) without one or with the name taken.
    async fn serve(fake: FakeLuchd) -> Option<zbus::Connection> {
        let server = zbus::connection::Builder::session()
            .and_then(|b| b.name("dev.luch.Luch1"))
            .map(|b| {
                b.allow_name_replacements(false)
                    .replace_existing_names(false)
            })
            .and_then(|b| b.serve_at("/dev/luch/Luch1", fake));
        match server {
            Ok(b) => match b.build().await {
                Ok(c) => Some(c),
                Err(e) => {
                    eprintln!("luchd's name is not free here ({e}): skipped");
                    None
                }
            },
            Err(e) => {
                eprintln!("no session bus ({e}): skipped");
                None
            }
        }
    }

    #[zbus::interface(name = "dev.luch.Luch1")]
    impl FakeLuchd {
        async fn mirror(
            &self,
            id: String,
            source: String,
            #[zbus(signal_emitter)] e: zbus::object_server::SignalEmitter<'_>,
        ) {
            self.asked.lock().unwrap().push(source);
            self.showing
                .store(true, std::sync::atomic::Ordering::SeqCst);
            if self.fail {
                let (e, showing) = (e.to_owned(), self.showing.clone());
                tokio::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    showing.store(false, std::sync::atomic::Ordering::SeqCst);
                    let _ =
                        Self::mirror_failed(&e, &id, "luch-kms: the screen is off or asleep").await;
                });
            }
        }

        async fn set_audio_format(&self, id: String, format: String) {
            self.formats.lock().unwrap().push((id, format));
        }

        async fn set_mirror_mode(&self, id: String, mode: String) {
            self.formats
                .lock()
                .unwrap()
                .push((format!("mode {id}"), mode));
        }

        async fn get_mirror_mode(&self, id: String) -> String {
            let f = self.formats.lock().unwrap();
            f.iter()
                .rev()
                .find(|(i, _)| *i == format!("mode {id}"))
                .map_or("auto".into(), |(_, m)| m.clone())
        }

        async fn forget_known(&self, id: String) {
            self.formats
                .lock()
                .unwrap()
                .push((format!("forget {id}"), String::new()));
        }

        async fn get_audio_format(&self, id: String) -> String {
            let f = self.formats.lock().unwrap();
            f.iter()
                .rev()
                .find(|(i, _)| *i == id)
                .map_or("default".into(), |(_, f)| f.clone())
        }

        #[zbus(property)]
        async fn default_audio_format(&self) -> String {
            self.get_audio_format(String::new()).await
        }

        #[zbus(property)]
        async fn set_default_audio_format(&self, format: String) {
            self.formats.lock().unwrap().push((String::new(), format));
        }

        async fn stats(&self, _id: String) -> String {
            if self.showing.load(std::sync::atomic::Ordering::SeqCst) && !self.fail {
                r#"{"sender":{"fps":30}}"#.into()
            } else {
                "{}".into()
            }
        }

        async fn known(&self) -> String {
            r#"[{"id":"tv","name":"TV"},{"id":"bedroom","name":"Bedroom TV"}]"#.into()
        }

        async fn receivers(&self) -> Vec<ReceiverRow> {
            let on = self.showing.load(std::sync::atomic::Ordering::SeqCst);
            vec![(
                if self.only_airplay { AIRPLAY_TV } else { "tv" }.into(),
                "TV".into(),
                String::new(),
                String::new(),
                String::new(),
                0,
                true,
                on,
            )]
        }

        /// The TV "tv" reached over Cast first, and over AirPlay too: its AirPlay id is in no row of Receivers.
        async fn devices(&self) -> String {
            serde_json::json!([{"id": "tv", "name": "TV", "kind": "cast", "transports": [
                {"kind": "cast", "id": "tv"}, {"kind": "airplay", "id": AIRPLAY_TV}]}])
            .to_string()
        }

        async fn pairing(&self, id: String) -> String {
            match id.as_str() {
                AIRPLAY_TV => {
                    let mut v = serde_json::json!({"step": self.airplay_step, "name": "TV",
                        "way": "airplay", "min_digits": 4, "max_digits": 8});
                    let left = self
                        .airplay_wait
                        .map(|t| t.saturating_duration_since(std::time::Instant::now()))
                        .filter(|d| !d.is_zero());
                    if let Some(d) = left {
                        v["wait_s"] = serde_json::json!(d.as_secs_f64().ceil() as u64);
                    }
                    v.to_string()
                }
                "tv" if self.luch_waits => r#"{"step":"code","name":"TV","digits":6}"#.into(),
                _ => r#"{"step":"none"}"#.into(),
            }
        }

        async fn connect(&self, id: String) -> zbus::fdo::Result<String> {
            Err(zbus::fdo::Error::AccessDenied(format!(
                "TV asks for pairing: enter the code it shows (`luchctl pair {id}`)"
            )))
        }

        async fn pair(&self, id: String, code: String) -> String {
            self.paired_at
                .lock()
                .unwrap()
                .push(std::time::Instant::now());
            self.paired.lock().unwrap().push((id, code));
            "{}".into()
        }

        #[zbus(signal)]
        async fn mirror_failed(
            e: &zbus::object_server::SignalEmitter<'_>,
            id: &str,
            reason: &str,
        ) -> zbus::Result<()>;
    }

    const AIRPLAY_TV: &str = "airplay:a28cc9004060";

    /// An LG in HomeKit's backoff (luchd's `wait_s`): the code typed goes once the TV takes it, the wait said.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_code_typed_for_a_tv_in_its_backoff_goes_after_the_wait() {
        let _bus = BUS_NAME.lock().await;
        let mut fake = FakeLuchd::new(false);
        fake.airplay_step = "code";
        let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        fake.airplay_wait = Some(until);
        let (paired, paired_at) = (fake.paired.clone(), fake.paired_at.clone());
        let Some(_server) = serve(fake).await else {
            return;
        };
        let args: Vec<String> = ["pair", AIRPLAY_TV, "6476"]
            .iter()
            .map(|a| a.to_string())
            .collect();
        tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            paired.lock().unwrap().as_slice(),
            [(AIRPLAY_TV.to_string(), "6476".to_string())]
        );
        assert!(
            paired_at.lock().unwrap()[0] >= until,
            "sent within the TV's wait"
        );
    }

    /// `luchctl pair 1234` while an AirPlay TV waits for its code: the code is that TV's (its 4 digits are no
    /// receiver's name); `pair <id> <code>` names the TV, even an AirPlay way no row of Receivers shows. With nothing
    /// waiting, or the AirPlay TV waiting for its password, the word is still a receiver's name; six digits while a
    /// Luch receiver shows its code are that receiver's.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lone_code_goes_to_the_airplay_tv_that_waits_for_it() {
        let _bus = BUS_NAME.lock().await;
        for (airplay_step, luch_waits) in [
            ("code", false),
            ("none", false),
            ("password", false),
            ("code", true),
        ] {
            let mut fake = FakeLuchd::new(false);
            (fake.airplay_step, fake.luch_waits) = (airplay_step, luch_waits);
            let paired = fake.paired.clone();
            let Some(_server) = serve(fake).await else {
                return;
            };
            let luchctl = |args: &[&str]| {
                let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                async move {
                    tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
                        .await
                        .unwrap()
                }
            };
            let pair = |i: &str, c: &str| (i.to_string(), c.to_string());
            match (airplay_step, luch_waits) {
                ("code", false) => {
                    luchctl(&["pair", "1234"]).await.unwrap();
                    luchctl(&["pair", AIRPLAY_TV, "56781234"]).await.unwrap();
                    assert_eq!(
                        paired.lock().unwrap().as_slice(),
                        [pair(AIRPLAY_TV, "1234"), pair(AIRPLAY_TV, "56781234")]
                    );
                }
                ("code", true) => {
                    luchctl(&["pair", "123456"]).await.unwrap();
                    luchctl(&["pair", "1234"]).await.unwrap();
                    assert_eq!(
                        paired.lock().unwrap().as_slice(),
                        [pair("tv", "123456"), pair(AIRPLAY_TV, "1234")]
                    );
                }
                _ => {
                    let r = luchctl(&["pair", "1234"]).await;
                    assert_eq!(
                        r,
                        Err("no receiver '1234' (see `luchctl list`)".into()),
                        "{airplay_step}"
                    );
                    assert!(paired.lock().unwrap().is_empty());
                }
            }
        }
    }

    /// A lone number never reaches an AirPlay TV that is not showing its code, even when it is the only receiver:
    /// at step "password" luchd would keep the digits as its AirPlay 1 password. Only `pair <id> <password>` (or the
    /// password field) gives a password.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_lone_number_never_goes_to_an_airplay_tv_asking_for_its_password() {
        let _bus = BUS_NAME.lock().await;
        for (step, number) in [
            ("password", "123456"),
            ("password", "12345678"),
            ("password", "1234"),
            ("none", "123456"),
        ] {
            let mut fake = FakeLuchd::new(false);
            (fake.airplay_step, fake.only_airplay) = (step, true);
            let paired = fake.paired.clone();
            let Some(_server) = serve(fake).await else {
                return;
            };
            let args = vec!["pair".to_string(), number.to_string()];
            let r = tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
                .await
                .unwrap();
            assert!(r.is_err(), "{step} {number}: {r:?}");
            assert!(paired.lock().unwrap().is_empty(), "{step} {number}");
            if step == "none" {
                assert_eq!(
                    r,
                    Err("TV shows no AirPlay code now: start showing on it, then type the code it shows".into())
                );
            }
            if step == "password" && number != "1234" {
                assert_eq!(
                    r,
                    Err(format!(
                        "TV asks for its AirPlay password, not a code: `luchctl pair {AIRPLAY_TV} <password>`"
                    ))
                );
            }
        }
    }

    /// `luchctl pair <airplay-id>` with no code, the TV asking for its password: the password is asked for at once
    /// (hidden in a terminal, a password dialog on the desktop) and goes to luchd as typed, no 70 s wait for a code.
    #[tokio::test(flavor = "multi_thread")]
    async fn pair_with_an_airplay_tv_asking_for_its_password_asks_for_it() {
        let _bus = BUS_NAME.lock().await;
        let mut fake = FakeLuchd::new(false);
        fake.airplay_step = "password";
        let paired = fake.paired.clone();
        let Some(_server) = serve(fake).await else {
            return;
        };
        *TYPED.lock().unwrap() = Some("open sesame 7".into());
        let args = vec!["pair".to_string(), AIRPLAY_TV.to_string()];
        let r = tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
            .await
            .expect("asked for the password, not waiting for a code");
        *TYPED.lock().unwrap() = None;
        assert_eq!(r, Ok(()));
        assert_eq!(
            paired.lock().unwrap().as_slice(),
            [(AIRPLAY_TV.to_string(), "open sesame 7".to_string())]
        );
        assert_eq!(
            asked_for(&serde_json::json!({"step": "password", "name": "TV"})),
            Some(Secret::Password)
        );
        assert_eq!(
            asked_for(&serde_json::json!({"step": "code", "name": "TV"})),
            Some(Secret::Code)
        );
        assert_eq!(asked_for(&serde_json::json!({"step": "allow"})), None);
    }

    #[test]
    fn a_lone_code_is_the_waiting_airplay_tvs_or_a_receivers_name() {
        let w = |airplay: &[&str], luch: bool| CodeWait {
            airplay: airplay.iter().map(|s| s.to_string()).collect(),
            luch,
        };
        let (none, one, two) = (
            w(&[], false),
            w(&[AIRPLAY_TV], false),
            w(&[AIRPLAY_TV, "airplay:b0"], false),
        );
        assert_eq!(
            pair_args(&["1234"], &one),
            Ok(PairArgs::Waiting(AIRPLAY_TV, "1234"))
        );
        assert_eq!(
            pair_args(&["12345678"], &one),
            Ok(PairArgs::Waiting(AIRPLAY_TV, "12345678"))
        );
        assert_eq!(
            pair_args(&["1234"], &none),
            Ok(PairArgs::Named(Some("1234"), None)),
            "nothing waits: a name"
        );
        assert_eq!(
            pair_args(&["123456"], &none),
            Ok(PairArgs::Named(None, Some("123456"))),
            "a Luch receiver's code"
        );
        assert_eq!(
            pair_args(&["123456"], &w(&[AIRPLAY_TV], true)),
            Ok(PairArgs::Named(None, Some("123456"))),
            "six digits while a Luch receiver waits are its code"
        );
        assert_eq!(
            pair_args(&["12345678"], &w(&[AIRPLAY_TV, "airplay:b0"], true)),
            Ok(PairArgs::Named(None, Some("12345678"))),
            "eight while a sink waits for its PIN"
        );
        assert_eq!(
            pair_args(&["1234"], &w(&[AIRPLAY_TV], true)),
            Ok(PairArgs::Waiting(AIRPLAY_TV, "1234")),
            "four are no Luch code"
        );
        assert_eq!(
            pair_args(&["123456789"], &one),
            Ok(PairArgs::Named(Some("123456789"), None)),
            "9 digits are no AirPlay code"
        );
        assert_eq!(
            pair_args(&["Living"], &one),
            Ok(PairArgs::Named(Some("Living"), None))
        );
        assert_eq!(
            pair_args(&["Living", "1234"], &one),
            Ok(PairArgs::Named(Some("Living"), Some("1234")))
        );
        assert!(pair_args(&["1234"], &two)
            .unwrap_err()
            .contains("luchctl pair <id> 1234"));
    }

    /// `luchctl mirror` fails, with luchd's reason, when the show fails after Mirror returned; and succeeds once
    /// the picture flows. Needs a private session bus (dbus-run-session): it takes luchd's name, never from a real one.
    #[tokio::test(flavor = "multi_thread")]
    async fn mirror_waits_for_the_picture_or_the_failure() {
        let _bus = BUS_NAME.lock().await;
        for fail in [true, false] {
            let fake = FakeLuchd::new(fail);
            let asked = fake.asked.clone();
            let Some(_server) = serve(fake).await else {
                return;
            };
            let conn = zbus::Connection::session().await.unwrap();
            let p = Luch1Proxy::new(&conn).await.unwrap();
            let r = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                show(&p, "tv", "fast", |e: zbus::Error| e.to_string()),
            )
            .await
            .unwrap();
            if fail {
                assert_eq!(
                    r,
                    Err("the show did not start: luch-kms: the screen is off or asleep".into())
                );
            } else {
                assert_eq!(r, Ok(()));
                // The source word goes to luchd as it was typed: `mirror tv virtual` is never the fast mode.
                for (args, want) in [
                    (&["mirror", "tv", "virtual"][..], "virtual"),
                    (&["mirror", "tv", "window"], "window"),
                    (&["mirror", "virtual"], "virtual"),
                    (&["mirror", "tv"], "fast"),
                ] {
                    asked.lock().unwrap().clear();
                    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
                    tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(asked.lock().unwrap().as_slice(), [want], "{args:?}");
                }
            }
        }
    }

    /// `luchctl audio format`: alone the one for every receiver, with a receiver its own, `default` back to the one
    /// for all; a word it does not know is refused before luchd is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_sound_format_is_set_for_all_or_for_one() {
        let _bus = BUS_NAME.lock().await;
        let fake = FakeLuchd::new(false);
        let formats = fake.formats.clone();
        let Some(_server) = serve(fake).await else {
            return;
        };
        let luchctl = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            async move {
                tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
                    .await
                    .unwrap()
            }
        };
        luchctl(&["audio", "format", "pcm"]).await.unwrap();
        luchctl(&["audio", "format", "opus", "TV"]).await.unwrap();
        luchctl(&["audio", "format", "default", "tv"])
            .await
            .unwrap();
        luchctl(&["audio", "format"]).await.unwrap();
        assert!(luchctl(&["audio", "format", "aac"]).await.is_err());
        assert!(luchctl(&["audio", "format", "default"]).await.is_err());
        let set = |i: &str, f: &str| (i.to_string(), f.to_string());
        assert_eq!(
            formats.lock().unwrap().as_slice(),
            [set("", "pcm"), set("tv", "opus"), set("tv", "default")]
        );
    }

    /// `luchctl mode`: alone the one for every TV and each one's, with a word the one for all, with a receiver its
    /// own; a word it does not know is refused before luchd is asked.
    #[tokio::test(flavor = "multi_thread")]
    async fn the_mirror_mode_is_set_for_all_or_for_one() {
        let _bus = BUS_NAME.lock().await;
        let fake = FakeLuchd::new(false);
        let set = fake.formats.clone();
        let Some(_server) = serve(fake).await else {
            return;
        };
        let luchctl = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            async move {
                tokio::time::timeout(std::time::Duration::from_secs(10), run(&args))
                    .await
                    .unwrap()
            }
        };
        luchctl(&["mode", "latency"]).await.unwrap();
        luchctl(&["mode", "quality", "TV"]).await.unwrap();
        luchctl(&["mode"]).await.unwrap();
        assert!(luchctl(&["mode", "fast"]).await.is_err());
        // `known forget`: by name, as Known lists it; one luchd never talked to is not asked about.
        luchctl(&["known", "forget", "bedroom tv"]).await.unwrap();
        assert!(luchctl(&["known", "forget", "kitchen"]).await.is_err());
        let s = |i: &str, f: &str| (i.to_string(), f.to_string());
        assert_eq!(
            set.lock().unwrap().as_slice(),
            [
                s("mode ", "latency"),
                s("mode tv", "quality"),
                s("forget bedroom", "")
            ]
        );
    }

    #[test]
    fn a_picture_goes_at_any_fps_above_0() {
        use serde_json::json;
        assert!(picture_goes(&json!({"sender": {"fps": 60}})));
        assert!(picture_goes(&json!({"sender": {"fps": 60.0}})));
        assert!(picture_goes(&json!({"sender": {"fps": 0.5}})));
        assert!(!picture_goes(&json!({"sender": {"fps": 0}})));
        assert!(!picture_goes(&json!({"sender": {}})));
    }

    #[test]
    fn a_show_over_wifi_direct_says_its_steps() {
        use serde_json::json;
        let allow = json!({"state": "connecting", "way": "wifi-direct", "step": "allow",
                           "say": "Waiting for Allow on the TV"});
        assert_eq!(connecting(&allow), Some("Waiting for Allow on the TV"));
        // This computer's Wi-Fi Direct not ready yet (wpa_supplicant restarting): luchd's words, not NetworkManager's.
        let preparing = json!({"state": "connecting", "way": "wifi-direct", "step": "preparing",
                               "say": "Wi-Fi Direct on this computer is getting ready…"});
        assert_eq!(
            connecting(&preparing),
            Some("Wi-Fi Direct on this computer is getting ready…")
        );
        assert_eq!(connecting(&json!({"state": "asking"})), None);
        assert_eq!(connecting(&json!({"sender": {"fps": 60}})), None);
    }

    #[test]
    fn a_refusal_that_asks_for_pairing_names_the_receiver() {
        let msg =
            "Living room TV asks for pairing: enter the code it shows (`luchctl pair 0b6f-tv`)";
        assert_eq!(pairing_id(msg), Some("0b6f-tv"));
        assert_eq!(pairing_id("Living room TV refused the connection"), None);
        // An AirPlay device asking for its password is asked the same way: its password is typed, then the command
        // goes on.
        let pw = "Living room TV asks for its AirPlay password: `luchctl pair airplay:a28cc9004060 <password>`";
        assert_eq!(pairing_id(pw), Some("airplay:a28cc9004060"));
        assert!(pair_code("123456") && !pair_code("Living") && !pair_code("12345"));
        assert!(pair_code("12345678"), "a Miracast sink's PIN");
    }

    #[test]
    fn the_sound_line_reads_the_trail_from_the_new_key_and_the_old_one() {
        use serde_json::json;
        // A receiver with the playout's stats: audio_latency_ms is arrival to the ear, not the trail.
        let new = json!({"sender": {"fps": 60}, "receiver": {"fps": 60, "audio_latency_ms": 31,
            "audio_after_video_ms": 18, "audio": {"underruns": 0, "overflow_dropped": 0, "plc": 2, "late": 1,
            "dropped": 3, "repeated": 0, "resyncs": 1, "rate_ppm": 120, "target_ms": 25, "audio_ms_p50": 31,
            "audio_ms_p99": 44}}});
        assert_eq!(
            sound_line(&new.to_string()).unwrap(),
            "sound: 18 ms after the picture | to the ear 31 ms (p99 44 ms) · D 25 ms | underruns 0 overflow 0 plc 2 \
             late 1 · dropped 3 repeated 0 (120 ppm) · resyncs 1"
        );
        // An older receiver: audio_latency_ms is how far the sound trails the picture, and there is no audio block.
        let old = json!({"sender": {"fps": 60}, "receiver": {"audio_latency_ms": 120}});
        assert_eq!(
            sound_line(&old.to_string()).unwrap(),
            "sound: 120 ms after the picture"
        );
        // luch-recv reports the playout without either key; a session without sound has no line.
        let recv = json!({"receiver": {"audio": {"audio_ms_p50": 12}}});
        assert!(sound_line(&recv.to_string())
            .unwrap()
            .starts_with("sound: to the ear 12 ms (p99 – ms)"));
        assert_eq!(
            sound_line(&json!({"receiver": {"fps": 60}}).to_string()),
            None
        );
        assert_eq!(sound_line("not json"), None);
    }

    #[test]
    fn cast_mirroring_stats_say_the_delay_and_how_it_keeps_up() {
        let v = serde_json::json!({"sender": {"host_ms": 9.5, "fps": 60, "mbps": 7.9},
            "receiver": {"way": "cast-stream", "delay_ms": 60, "receiver_delay_ms": 60, "rtt_ms": 4.2,
                         "ack_lag_ms": 12.5, "retransmits": 3, "dropped": 0}});
        assert_eq!(
            stats_line(&v.to_string()),
            "cast-stream: delay 60 ms (TV 60 ms) | rtt 4.2 ms · ack 12.5 ms · host 9.5 ms | send 60 fps 7.9 Mbit/s · \
             resent 3 dropped 0"
        );
    }

    #[test]
    fn a_direct_connection_says_each_step() {
        use serde_json::json;
        assert_eq!(
            direct_line(&json!({"step": "joining", "name": "Living room TV", "ssid": "DIRECT-xy", "band": "5 GHz"}))
                .unwrap(),
            "joining the network of Living room TV, 'DIRECT-xy' (5 GHz)"
        );
        assert_eq!(
            direct_line(&json!({"step": "on", "name": "Living room TV", "previous": "Home"})).unwrap(),
            "connected to Living room TV directly: `luchctl mirror` shows this screen; `luchctl direct off` goes \
             back to 'Home'"
        );
        assert_eq!(
            direct_line(&json!({"step": "back", "note": "back on 'Home'"})).unwrap(),
            "back on 'Home'"
        );
        assert_eq!(
            direct_line(&json!({"step": "failed", "reason": "no"})),
            None
        );
    }

    #[test]
    fn find_progress_says_what_starts_and_ends() {
        use serde_json::json;
        let start = json!({"running": true, "found": 0, "rungs": [
            {"rung": "mdns", "state": "running", "note": "asking the network (mDNS)"},
            {"rung": "scan", "state": "running", "note": "asking every address of this network"},
            {"rung": "ble", "state": "waiting", "note": ""}]});
        assert_eq!(
            progress_lines(&json!({"running": true}), &start),
            vec![
                " mdns trying: asking the network (mDNS)",
                " scan trying: asking every address of this network"
            ]
        );
        let mut later = start.clone();
        later["rungs"][1] = json!({"rung": "scan", "state": "done", "note": "asked 253 addresses on wlan0: no receiver"});
        later["rungs"][2] = json!({"rung": "ble", "state": "running", "note": "listening for receivers over Bluetooth"});
        assert_eq!(
            progress_lines(&start, &later),
            vec![
                " scan done: asked 253 addresses on wlan0: no receiver",
                "  ble trying: listening for receivers over Bluetooth"
            ]
        );
        let mut end = later.clone();
        end["running"] = json!(false);
        end["found"] = json!(1);
        end["rungs"][2] = json!({"rung": "ble", "state": "done", "note": "Living room TV"});
        assert_eq!(
            progress_lines(&later, &end),
            vec!["  ble done: Living room TV", "1 receiver found"]
        );
    }

    #[test]
    fn group_add_takes_a_receiver_and_maybe_its_role() {
        assert_eq!(member_arg("Den TV").unwrap(), ("Den TV", ""));
        assert_eq!(member_arg("Kitchen=audio").unwrap(), ("Kitchen", "audio"));
        assert!(member_arg("Kitchen=loud").is_err());
    }

    #[test]
    fn group_arguments() {
        let (m, source) =
            group_args(&["Living room TV", "Kitchen=audio", "--source", "monitor"]).unwrap();
        assert_eq!(
            m,
            vec![("Living room TV", None), ("Kitchen", Some("audio"))]
        );
        assert_eq!(source, "monitor");
        assert!(group_args(&["TV"]).is_err());
        assert!(group_args(&["TV", "B=loud"]).is_err());
        // A name with "=" in it that is not a role stays a name only when it has no role after it.
        assert_eq!(
            group_args(&["TV=both", "Den=video"]).unwrap().0[1],
            ("Den", Some("video"))
        );
    }

    #[test]
    fn found_by_column() {
        let d = serde_json::json!({"a": {"via": ["ble", "mdns"], "rssi": -48}, "b": {"via": ["scan"], "rssi": null}});
        assert_eq!(found_by(&d, "a"), "ble+mdns -48 dBm");
        assert_eq!(found_by(&d, "b"), "scan");
        assert_eq!(found_by(&d, "c"), "-");
    }

    #[test]
    fn the_kind_comes_from_the_id() {
        assert_eq!(kind_of("cast:1c4f3a2b9d8e7f60a1b2c3d4e5f60718"), "cast");
        assert_eq!(kind_of("dlna:5f1c2e3d-0000-1000-8000-0123456789ab"), "dlna");
        assert_eq!(kind_of("airplay:a28cc9004060"), "airplay");
        assert_eq!(
            kind_of("miracast:5f1c2e3d-0000-1000-8000-0123456789ab"),
            "miracast"
        );
        assert_eq!(kind_of("3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47"), "luch");
    }

    #[test]
    fn cast_arguments() {
        let (items, o) = cast_args(&[
            "https://x.example/a.m3u8",
            "--start",
            "1:30",
            "--relay",
            "--title",
            "A",
        ])
        .unwrap();
        assert_eq!(items, vec!["https://x.example/a.m3u8"]);
        assert_eq!(o["start"], 90.0);
        assert_eq!(o["via"], "sender");
        assert_eq!(o["title"], "A");
        assert!(cast_args(&["--paused"]).is_err());
        assert!(cast_args(&["a.mp4", "--title"]).is_err());
        // Another way than luchd's own pick: the TV's DLNA instead of its Google Cast.
        let (_, o) = cast_args(&["https://x.example/a.mp4", "--way", "dlna"]).unwrap();
        assert_eq!(o["transport"], "dlna");
        // Photos as a slideshow on a TV without Luch.
        let (_, o) = cast_args(&["https://x.example/a.jpg", "--interval", "4"]).unwrap();
        assert_eq!(o["interval"], 4.0);
        assert!(cast_args(&["https://x.example/a.jpg", "--interval", "soon"]).is_err());
    }

    #[test]
    fn media_words() {
        assert_eq!(media_command(&["seek", "2:00"]).unwrap()["pos"], 120.0);
        assert_eq!(
            media_command(&["sub", "off"]).unwrap()["id"],
            serde_json::Value::Null
        );
        assert_eq!(
            media_command(&["photo", "2"]).unwrap(),
            serde_json::json!({"do": "photo_index", "index": 2})
        );
        assert_eq!(media_command(&["next"]).unwrap()["do"], "next");
        assert!(media_command(&["fly"]).is_err());
    }

    #[test]
    fn a_cast_that_waits_for_the_tv_says_so_whatever_it_shows() {
        let waiting = r#"{"state":"waiting","reason":"screen_not_shown","for":"photo"}"#;
        for kind in ["media", "photo", "doc", "app"] {
            assert!(
                cast_line(kind, waiting).starts_with("waiting: The TV did not open the player."),
                "{kind}"
            );
        }
        assert_eq!(cast_line("photo", "{}"), "on the receiver");
    }

    #[test]
    fn state_lines() {
        let s = r#"{"state":"playing","pos":75.2,"dur":3600,"rate":1.5,"w":3840,"h":2160,"by":"receiver",
            "tracks":{"audio":[{"id":"a1","label":"English"},{"id":"a2","label":"Русский"}],"sub":[]},
            "sel":{"audio":"a2","sub":null}}"#;
        assert_eq!(state_line(s),
            "playing 1:15 / 1:00:00 · 1.5x · 3840x2160 · sound: a1 English, *a2 Русский (on the TV)");
        assert_eq!(state_line("{}"), "(nothing playing)");
        // The TV did not open its player (PROTOCOL.md 4, "When the screen does not come up").
        assert_eq!(
            state_line(r#"{"t":"media_state","state":"waiting","reason":"screen_not_shown"}"#),
            "waiting: The TV did not open the player. Open Luch on the TV and the show opens (it waits a minute). \
             To have it open by itself: Luch's settings on the TV, \"Open shows by itself\"."
        );
        assert_eq!(
            state_line(r#"{"state":"stopped","reason":"screen_not_shown"}"#),
            "stopped: Nobody opened the show on the TV"
        );
    }
}
