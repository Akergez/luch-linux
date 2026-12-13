//! `luchctl native-host`: the browser extension's way to luchd (Chrome and Firefox native messaging). The browser
//! starts it and speaks over stdin/stdout, each message a 4-byte native-endian length and then JSON.
//!
//! In:  {"id":1,"op":"receivers"}                         → {"id":1,"ok":[{"id","name","model","connected","kind",
//!                                                             "media_types"}]}
//!      {"id":2,"op":"cast","receiver":R,"items":[url],"options":{...Cast options}} → {"id":2,"ok":"media"}
//!      {"id":3,"op":"cmd","receiver":R,"cmd":{"do":"pause"}} → {"id":3,"ok":true}
//!      {"id":4,"op":"state","receiver":R}                → {"id":4,"ok":{media_state or {}}}
//!      {"id":5,"op":"stop","receiver":R}                 → {"id":5,"ok":true}
//!      {"id":6,"op":"version"}                           → {"id":6,"ok":"0.7.5"}
//!      {"id":7,"op":"levels"}                            → {"id":7,"ok":[{"id":R,"levels":{...}}]}
//!      {"id":8,"op":"nav","receiver":R,"nav":{...}|null}  → {"id":8,"ok":true} (SetNav: the TV's media_nav)
//!      {"id":9,"op":"nav","receiver":R,"failed":"why"}    → {"id":9,"ok":true} (NavFailed: the TV's nav_failed)
//!      {"id":10,"op":"move","receiver":R,"to":T}          → {"id":10,"ok":{"to":T,"words":"Moved to Bedroom TV"}}
//!                                                           once it is over (MoveShow, PROTOCOL.md 4p); a move that
//!                                                           did not happen fails with the words the person reads
//! A row of "receivers" carries "move": the TVs this computer's own show there may go to (`Devices`' entries
//! {"id","label","enabled","reason"}), [] when none; "levels": {"text":"🔊 35% · 🔋 80%","volume","muted","battery",
//! "charging"} (PROTOCOL.md 4e), the fields not known left out, {} when nothing is, and "show": {"text","buttons"} when
//! the TV shows something (4o, as Devices has it). "levels" answers with what is known and asks every TV
//! again (RefreshLevels).
//! Out, unasked: {"event":"state","receiver":R,"state":{...}} for every MediaStateChanged;
//!               {"event":"go","receiver":R,"to":"next"|"prev"} for a MediaGo of a TV this browser cast to (the TV
//!               asks for another episode; luchd sends the signal to the Cast's caller, and another browser's host
//!               passes on none of its);
//!               {"event":"moved","from":R,"to":T} for a ShowMoved that took this browser's cast to T (whoever
//!               moved it);
//!               {"event":"levels","tvs":[{"id":R,"levels":{...}}]} for 2.5 s after a "levels", for each TV whose
//!               levels changed (LevelsChanged), under its row's id.
//! A failure answers {"id":n,"error":"<luchd's reason>"}.
//!
//! A cast `via: browser` goes to luchd as one relayed through this process's gateway (gateway.rs), whose fetches the
//! extension makes: {"t":"fetch"}, "more" and "cancel" out, {"t":"head"}, "body", "end" and "fail" in
//! (browser-extension/README.md, "The host's messages").

use std::io::{self, Read, Write};
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use serde_json::{json, Value};

use crate::gateway::Gateway;
use crate::Luch1Proxy;

/// The gateway for casts through the browser, started with the first of them.
type Gateways = Arc<tokio::sync::Mutex<Option<Arc<Gateway>>>>;

/// Browsers cap a message to the host at 4 GB and from it at 1 MB; ours are small.
const MAX_IN: u32 = 1024 * 1024;

pub fn read_frame(r: &mut impl Read) -> io::Result<Option<Value>> {
    let mut len = [0u8; 4];
    match r.read_exact(&mut len) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    let n = u32::from_ne_bytes(len);
    if n > MAX_IN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "message too long",
        ));
    }
    let mut buf = vec![0u8; n as usize];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf)
        .map(Some)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// The extension's next request: a frame that is not JSON (a lone surrogate the page's text left, say) is skipped,
/// not the end of the host; None when stdin ends or a length cannot be trusted (the stream is out of step then).
pub fn next_request(r: &mut impl Read) -> Option<Value> {
    loop {
        match read_frame(r) {
            Ok(Some(v)) => return Some(v),
            Ok(None) => return None,
            Err(e) if e.get_ref().is_some_and(|i| i.is::<serde_json::Error>()) => {
                eprintln!("luchctl native-host: a message that is not JSON, skipped: {e}");
            }
            Err(_) => return None,
        }
    }
}

pub fn write_frame(w: &mut impl Write, v: &Value) -> io::Result<()> {
    let s = v.to_string();
    w.write_all(&(s.len() as u32).to_ne_bytes())?;
    w.write_all(s.as_bytes())?;
    w.flush()
}

fn err_text(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(detail), _) => detail,
        other => other.to_string(),
    }
}

/// One request to luchd; the answer's `ok` value or the reason it failed. `gw` makes the gateway a cast through the
/// browser needs.
pub async fn handle(
    p: &Luch1Proxy<'static>,
    req: &Value,
    gw: &Gateways,
    out: &Out,
) -> Result<Value, String> {
    let receiver = || {
        req["receiver"]
            .as_str()
            .map(String::from)
            .ok_or("no receiver".to_string())
    };
    match req["op"].as_str().unwrap_or("") {
        "version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
        "receivers" => {
            let _ = p.refresh().await;
            let rows = p.receivers().await.map_err(err_text)?;
            let devices = crate::devices(p).await;
            let mut list = Vec::new();
            for (id, name, model, _, _, _, connected, mirroring) in rows {
                // Whether it plays media, from its last welcome; null until luchd has talked to it once.
                let w: Value = serde_json::from_str(&p.capabilities(&id).await.unwrap_or_default())
                    .unwrap_or(json!({}));
                let media = w["modes"]
                    .as_array()
                    .map(|m| json!(m.iter().any(|x| x == "media")))
                    .unwrap_or(Value::Null);
                let kind = crate::kind_of(&id);
                // What its media plays (DASH or not), from the same welcome.
                let types = w["media_types"].clone();
                let mut row = json!({"id": id, "name": name, "model": model, "connected": connected,
                                     "mirroring": mirroring, "media": media, "kind": kind,
                                     "media_types": types});
                add_levels(&mut row, &devices);
                row["move"] = row_move(&devices, &id);
                list.push(row);
            }
            Ok(Value::Array(list))
        }
        "levels" => {
            // Listening before asking, so no answer is missed; the answers go out for the next 2.5 s.
            let changes = p.receive_levels_changed().await.map_err(err_text)?;
            p.refresh_levels().await.map_err(err_text)?;
            let (out, p2) = (out.clone(), p.clone());
            tokio::spawn(async move {
                let mut changes = changes;
                let _ = tokio::time::timeout(LEVELS_FOR, async {
                    while let Some(c) = changes.next().await {
                        let Ok(a) = c.args() else { continue };
                        let Some(tv) = levels_of_way(&crate::devices(&p2).await, a.id) else {
                            continue;
                        };
                        let msg = json!({"event": "levels", "tvs": [tv]});
                        if write_frame(&mut *out.lock().unwrap(), &msg).is_err() {
                            return;
                        }
                    }
                })
                .await;
            });
            let devices = crate::devices(p).await;
            Ok(Value::Array(
                p.receivers()
                    .await
                    .map_err(err_text)?
                    .into_iter()
                    .map(|row| json!({"id": row.0, "levels": row_levels(&devices, &row.0)}))
                    .collect(),
            ))
        }
        "cast" => {
            let items: Vec<String> = req["items"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str().map(String::from))
                // The page may only cast links, never this computer's files.
                .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
                .collect();
            if items.is_empty() {
                return Err("nothing to cast".into());
            }
            let mut options = req["options"].clone();
            if options["via"] == "browser" {
                // luchd relays it, asking the browser through us instead of the origin.
                let g = gateway(gw, out)
                    .await
                    .map_err(|e| format!("cannot pass links on from the browser: {e}"))?;
                options["via"] = json!("sender");
                options["through"] = json!(g.prefix());
            }
            let options = if options.is_object() {
                options.to_string()
            } else {
                String::new()
            };
            let kind = p
                .cast(&receiver()?, &items, &options)
                .await
                .map_err(err_text)?;
            Ok(json!(kind))
        }
        "cmd" => {
            if !req["cmd"].is_object() {
                return Err("no cmd".into());
            }
            p.media_cmd(&receiver()?, &req["cmd"].to_string())
                .await
                .map_err(err_text)?;
            Ok(json!(true))
        }
        "state" => {
            let s = p.media_state(&receiver()?).await.map_err(err_text)?;
            Ok(serde_json::from_str(&s).unwrap_or(json!({})))
        }
        "stop" => {
            p.stop_cast(&receiver()?).await.map_err(err_text)?;
            Ok(json!(true))
        }
        "nav" => {
            let id = receiver()?;
            match nav_request(req)? {
                Nav::Set(nav) => p.set_nav(&id, &nav).await.map_err(err_text)?,
                Nav::Failed(why) => p.nav_failed(&id, &why).await.map_err(err_text)?,
            }
            Ok(json!(true))
        }
        "move" => {
            let from = receiver()?;
            let to = req["to"]
                .as_str()
                .ok_or("no TV to move to".to_string())?
                .to_string();
            // Listened to before the move, whose end comes only as this signal; it names the TVs' rows.
            let mut ends = p.receive_show_moved().await.map_err(err_text)?;
            let devices = crate::devices(p).await;
            let (from_ids, to_ids) = (
                crate::ways::row_ids(&devices, &from),
                crate::ways::row_ids(&devices, &to),
            );
            p.move_show(&from, &to).await.map_err(err_text)?;
            // A Cast to a TV not paired yet waits for its PIN (up to 180 s): the move's end comes after that.
            let end = tokio::time::timeout(std::time::Duration::from_secs(200), async {
                while let Some(m) = ends.next().await {
                    if let Ok(a) = m.args() {
                        if from_ids.iter().any(|i| i == a.from) && to_ids.iter().any(|i| i == a.to)
                        {
                            return Some((a.moved, a.words.to_string()));
                        }
                    }
                }
                None
            })
            .await;
            match end {
                Ok(Some((true, words))) => Ok(json!({"to": to, "words": words})),
                Ok(Some((false, words))) => Err(words),
                _ => Err("luchd did not say how the move ended".into()),
            }
        }
        op => Err(format!("unknown op {op}")),
    }
}

/// What an `op:"nav"` asks: the page's episodes (JSON for SetNav) or that it could not switch (NavFailed).
#[derive(Debug, PartialEq)]
pub enum Nav {
    Set(String),
    Failed(String),
}

pub fn nav_request(req: &Value) -> Result<Nav, String> {
    if let Some(why) = req.get("failed") {
        return Ok(Nav::Failed(
            why.as_str()
                .unwrap_or("the page could not switch the episode")
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(300)
                .collect(),
        ));
    }
    match req.get("nav") {
        Some(n) if n.is_object() || n.is_null() => Ok(Nav::Set(n.to_string())),
        _ => Err("nav must be an object or null".into()),
    }
}

/// A ShowMoved for the extension: `{"event":"moved","from","to"}` when what moved is this browser's cast (`from`:
/// the ids of the old TV's row, the browser's cast under one of them), which then belongs to `to`; None for a move
/// that did not happen or another's show.
pub fn moved_event(owned: &mut Owned, from: &[String], to: &str, moved: bool) -> Option<Value> {
    let ours = from
        .iter()
        .find(|i| owned.wants(i))
        .filter(|_| moved)?
        .clone();
    owned.stop(&ours);
    owned.cast(to);
    Some(json!({"event": "moved", "from": ours, "to": to}))
}

/// The receivers this browser cast to: a TV's media_go (a D-Bus signal every luchctl hears) goes only to the browser
/// that cast there, not to another browser's host on the same desktop.
#[derive(Default)]
pub struct Owned(std::collections::HashSet<String>);

impl Owned {
    pub fn cast(&mut self, id: &str) {
        self.0.insert(id.to_string());
    }
    pub fn stop(&mut self, id: &str) {
        self.0.remove(id);
    }
    pub fn wants(&self, id: &str) -> bool {
        self.0.contains(id)
    }
}
type Owners = Arc<Mutex<Owned>>;

/// The TV's media_go as the extension's event.
pub fn go_event(id: &str, to: &str) -> Value {
    json!({"event": "go", "receiver": id, "to": to})
}

type Out = Arc<Mutex<io::Stdout>>;

/// How long after a "levels" the TVs' answers are passed on: their 1.5 s, and some.
const LEVELS_FOR: std::time::Duration = std::time::Duration::from_millis(2500);

/// A row's levels as `Devices` has them, `{}` when nothing is known, with what the TV shows (`show`: its line and
/// buttons, PROTOCOL.md 4o) when `Devices` has it next to them, as luch-win's host sends it.
fn row_levels(devices: &Value, id: &str) -> Value {
    let d = crate::ways::device(devices, id);
    let mut l = if d["levels"].is_object() {
        d["levels"].clone()
    } else {
        json!({})
    };
    if d["show"]["text"].is_string() {
        l["show"] = d["show"].clone();
    }
    l
}

/// A row of "receivers" with its levels.
/// The row's "Move to" entries from `Devices` (PROTOCOL.md 4p), [] when it has none.
pub fn row_move(devices: &Value, id: &str) -> Value {
    devices
        .as_array()
        .and_then(|a| a.iter().find(|d| d["id"] == id))
        .and_then(|d| d["move"].as_array())
        .map_or(json!([]), |m| json!(m))
}

fn add_levels(row: &mut Value, devices: &Value) {
    let id = row["id"].as_str().unwrap_or_default().to_string();
    row["levels"] = row_levels(devices, &id);
}

/// `{"id", "levels"}` for a LevelsChanged of way `way`: under the id of the row it is a way of, with that row's levels
/// now. None for a way no row has.
fn levels_of_way(devices: &Value, way: &str) -> Option<Value> {
    let row = devices.as_array()?.iter().find(|d| {
        d["id"] == way
            || d["transports"]
                .as_array()
                .is_some_and(|t| t.iter().any(|w| w["id"] == way))
    })?;
    let id = row["id"].as_str()?;
    Some(json!({"id": id, "levels": row_levels(devices, id)}))
}

async fn gateway(gw: &Gateways, out: &Out) -> io::Result<Arc<Gateway>> {
    let mut g = gw.lock().await;
    if let Some(g) = &*g {
        return Ok(g.clone());
    }
    let out = out.clone();
    let made = Gateway::start(move |m| {
        let _ = write_frame(&mut *out.lock().unwrap(), &m);
    })
    .await?;
    *g = Some(made.clone());
    Ok(made)
}

pub async fn run(p: Luch1Proxy<'static>) -> Result<(), String> {
    let out: Out = Arc::new(Mutex::new(io::stdout()));
    let gw: Gateways = Arc::default();
    let owners: Owners = Arc::default();
    // Media state from luchd, passed on as it comes.
    {
        let out = out.clone();
        let mut changes = p
            .receive_media_state_changed()
            .await
            .map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            while let Some(c) = changes.next().await {
                let Ok(a) = c.args() else { continue };
                let state: Value = serde_json::from_str(a.state).unwrap_or(json!({}));
                let msg = json!({"event": "state", "receiver": a.id, "state": state});
                if write_frame(&mut *out.lock().unwrap(), &msg).is_err() {
                    std::process::exit(0); // the browser has gone
                }
            }
        });
    }
    // The TV asks for another episode: the extension switches it.
    {
        let out = out.clone();
        let owners = owners.clone();
        let mut gos = p.receive_media_go().await.map_err(|e| e.to_string())?;
        tokio::spawn(async move {
            while let Some(g) = gos.next().await {
                let Ok(a) = g.args() else { continue };
                if !owners.lock().unwrap().wants(a.id) {
                    continue; // another browser's cast: its host answers
                }
                if write_frame(&mut *out.lock().unwrap(), &go_event(a.id, a.to)).is_err() {
                    std::process::exit(0);
                }
            }
        });
    }
    // The show moved to another TV, whoever moved it (GNOME, luch-gui, luchctl, this browser): what this browser cast
    // there follows it, its episodes too.
    {
        let out = out.clone();
        let owners = owners.clone();
        let mut moves = p.receive_show_moved().await.map_err(|e| e.to_string())?;
        let p = p.clone();
        tokio::spawn(async move {
            while let Some(m) = moves.next().await {
                let Ok(a) = m.args() else { continue };
                if !a.moved {
                    continue;
                }
                let from = crate::ways::row_ids(&crate::devices(&p).await, a.from);
                let Some(ev) = moved_event(&mut owners.lock().unwrap(), &from, a.to, true) else {
                    continue;
                };
                if write_frame(&mut *out.lock().unwrap(), &ev).is_err() {
                    std::process::exit(0);
                }
            }
        });
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel::<Value>(16);
    std::thread::spawn(move || {
        let mut stdin = io::stdin().lock();
        while let Some(v) = next_request(&mut stdin) {
            if tx.blocking_send(v).is_err() {
                break;
            }
        }
    });
    while let Some(req) = rx.recv().await {
        if req["t"].is_string() {
            // The extension's answer to one of the gateway's fetches: in order, right here.
            if let Some(g) = &*gw.lock().await {
                g.take(&req);
            }
            continue;
        }
        let p = p.clone();
        let out = out.clone();
        let gw = gw.clone();
        let owners = owners.clone();
        tokio::spawn(async move {
            let id = req["id"].clone();
            let msg = match handle(&p, &req, &gw, &out).await {
                Ok(v) => {
                    if let Some(r) = req["receiver"].as_str() {
                        match req["op"].as_str() {
                            Some("cast") => owners.lock().unwrap().cast(r),
                            Some("stop") => owners.lock().unwrap().stop(r),
                            // What this browser cast is on the new TV now: its episodes' asks come from there.
                            Some("move") => {
                                let mut o = owners.lock().unwrap();
                                o.stop(r);
                                if let Some(to) = v["to"].as_str() {
                                    o.cast(to);
                                }
                            }
                            _ => {}
                        }
                    }
                    json!({"id": id, "ok": v})
                }
                Err(e) => json!({"id": id, "error": e}),
            };
            let _ = write_frame(&mut *out.lock().unwrap(), &msg);
        });
    }
    // stdin closed: the extension let go of us. What the browser passed on stops, and the TV hears so from luchd.
    if let Some(g) = &*gw.lock().await {
        g.close();
    }
    Ok(())
}

/// The browsers' host manifest, for `luchctl native-host install`.
pub fn manifest(path: &str, firefox: bool) -> Value {
    let mut m = json!({
        "name": "dev.luch.host",
        "description": "Luch: cast a video from a web page to a TV",
        "path": path,
        "type": "stdio",
    });
    if firefox {
        m["allowed_extensions"] = json!(["luch@toxblh.github.io"]);
    } else {
        let origins: Vec<String> = CHROME_IDS
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect();
        m["allowed_origins"] = json!(origins);
    }
    m
}

/// The ids Chromium browsers give the extension: a copy loaded unpacked (the release's zip, the repository's folder)
/// has the one the `key` in its manifest.json fixes; one from the Chrome Web Store has the store's. Each copy may
/// talk to the host only when its id is here, and the same list is in luch-mac's NativeHost.swift and luch-win's
/// browser.rs (browser-extension/store/README.md, "Extension ids").
pub const CHROME_IDS: &[&str] = &[
    "enoggfebgncdlpimolmheljkneecempd",
    "ekjbcgaelnobmdedabnbedpflgphhdfk",
];

/// Where each browser looks for host manifests of the current user.
pub fn manifest_dirs(home: &str) -> Vec<(String, bool)> {
    [
        (".config/google-chrome/NativeMessagingHosts", false),
        (".config/chromium/NativeMessagingHosts", false),
        (
            ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
            false,
        ),
        (".config/microsoft-edge/NativeMessagingHosts", false),
        (".config/yandex-browser/NativeMessagingHosts", false),
        (".mozilla/native-messaging-hosts", true),
        (
            ".var/app/org.mozilla.firefox/.mozilla/native-messaging-hosts",
            true,
        ),
        (
            ".var/app/org.chromium.Chromium/config/chromium/NativeMessagingHosts",
            false,
        ),
    ]
    .iter()
    .map(|(d, f)| (format!("{home}/{d}"), *f))
    .collect()
}

/// Browsers installed as a Flatpak: (app id, where it looks for host manifests inside its data, Firefox).
pub const FLATPAKS: [(&str, &str, bool); 5] = [
    (
        "com.google.Chrome",
        "config/google-chrome/NativeMessagingHosts",
        false,
    ),
    (
        "org.chromium.Chromium",
        "config/chromium/NativeMessagingHosts",
        false,
    ),
    (
        "com.brave.Browser",
        "config/BraveSoftware/Brave-Browser/NativeMessagingHosts",
        false,
    ),
    (
        "com.microsoft.Edge",
        "config/microsoft-edge/NativeMessagingHosts",
        false,
    ),
    (
        "org.mozilla.firefox",
        ".mozilla/native-messaging-hosts",
        true,
    ),
];

/// The script a sandboxed browser starts: it runs luchctl outside the sandbox, which needs the browser to be allowed
/// to talk to org.freedesktop.Flatpak (`flatpak override --user --talk-name=org.freedesktop.Flatpak <app>`).
pub fn flatpak_wrapper(exe: &str) -> String {
    format!("#!/bin/sh\n# Luch: the browser extension's host, run outside the Flatpak sandbox.\nexec flatpak-spawn --host '{}' \"$@\"\n", exe.replace('\'', ""))
}

/// Writes the host manifest for every browser whose profile directory exists; returns where. For a Flatpak browser
/// also a wrapper script inside its data, and the line that lets it run it (`needs`).
pub fn install(exe: &str, home: &str) -> io::Result<Vec<String>> {
    let mut done = Vec::new();
    for (app, dir, firefox) in FLATPAKS {
        let data = format!("{home}/.var/app/{app}");
        if !std::path::Path::new(&data).exists() {
            continue;
        }
        let wrapper = format!("{data}/luch-host.sh");
        std::fs::write(&wrapper, flatpak_wrapper(exe))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))?;
        }
        let dir = format!("{data}/{dir}");
        std::fs::create_dir_all(&dir)?;
        let file = format!("{dir}/dev.luch.host.json");
        std::fs::write(
            &file,
            serde_json::to_string_pretty(&manifest(&wrapper, firefox)).unwrap(),
        )?;
        done.push(format!("{file} (Flatpak; also run: flatpak override --user --talk-name=org.freedesktop.Flatpak {app})"));
    }
    for (dir, firefox) in manifest_dirs(home) {
        let parent = std::path::Path::new(&dir).parent().map(|p| p.to_path_buf());
        if !parent.is_some_and(|p| p.exists()) {
            continue;
        }
        std::fs::create_dir_all(&dir)?;
        let file = format!("{dir}/dev.luch.host.json");
        std::fs::write(
            &file,
            serde_json::to_string_pretty(&manifest(exe, firefox)).unwrap(),
        )?;
        done.push(file);
    }
    Ok(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A move of this browser's cast, made anywhere, is passed on and the cast belongs to the new TV; another's or
    /// one that did not happen is not.
    #[test]
    fn a_move_of_this_browsers_cast_is_passed_on() {
        let mut o = Owned::default();
        o.cast("tv1");
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(moved_event(&mut o, &ids(&["tv1"]), "tv2", false), None);
        assert_eq!(moved_event(&mut o, &ids(&["other"]), "tv2", true), None);
        // ShowMoved names the row; the browser cast under another of its ways.
        assert_eq!(
            moved_event(&mut o, &ids(&["row1", "tv1"]), "tv2", true),
            Some(json!({"event": "moved", "from": "tv1", "to": "tv2"}))
        );
        assert!(o.wants("tv2") && !o.wants("tv1"));
    }

    /// A row's "Move to" entries come as `Devices` has them; none is [].
    #[test]
    fn a_row_says_where_its_show_may_move() {
        let devices = json!([{"id": "cast:1", "move": [{"id": "luch-2", "label": "Bedroom TV", "enabled": true}]},
            {"id": "luch-2"}]);
        assert_eq!(row_move(&devices, "cast:1")[0]["label"], "Bedroom TV");
        assert_eq!(row_move(&devices, "luch-2"), json!([]));
        assert_eq!(row_move(&Value::Null, "x"), json!([]));
    }

    #[test]
    fn a_ways_levels_reach_the_popup_under_its_rows_id() {
        let devices = json!([
            {"id": "cast:1", "transports": [{"id": "cast:1"}, {"id": "dlna:2"}],
             "levels": {"text": "🔊 35%", "volume": 35, "muted": false}},
            {"id": "r", "transports": [{"id": "r"}]}
        ]);
        // The DLNA way of the Cast TV told it: the popup knows the row by the Cast id.
        assert_eq!(
            levels_of_way(&devices, "dlna:2"),
            Some(
                json!({"id": "cast:1", "levels": {"text": "🔊 35%", "volume": 35, "muted": false}})
            )
        );
        // A row that has none (any more) says so with {}.
        assert_eq!(
            levels_of_way(&devices, "r"),
            Some(json!({"id": "r", "levels": {}}))
        );
        assert_eq!(levels_of_way(&devices, "gone"), None);
    }

    /// What the TV shows rides in its row's levels, as luchd's Devices puts it next to them: the line and buttons.
    #[test]
    fn rows_carry_the_show_in_their_levels() {
        let show = json!({"text": "▶ showing Film from Phone", "buttons": [{"do": "stop", "label": "Stop the show"}]});
        let devices = json!([
            {"id": "r", "levels": {"text": "🔊 35%", "volume": 35}, "show": show},
            {"id": "s", "show": {"text": "▶ busy", "buttons": []}},
            {"id": "t", "levels": {"text": "🔊 5%"}, "show": {}}
        ]);
        assert_eq!(row_levels(&devices, "r")["show"], show);
        assert_eq!(row_levels(&devices, "r")["text"], "🔊 35%");
        assert_eq!(
            row_levels(&devices, "s"),
            json!({"show": {"text": "▶ busy", "buttons": []}})
        );
        assert_eq!(row_levels(&devices, "t"), json!({"text": "🔊 5%"}));
        assert_eq!(
            levels_of_way(&devices, "r").unwrap()["levels"]["show"]["text"],
            "▶ showing Film from Phone"
        );
    }

    #[test]
    fn rows_carry_their_levels_when_known() {
        let devices =
            json!([{"id": "r", "levels": {"text": "🔇 12%", "volume": 12, "muted": true}}]);
        let mut row = json!({"id": "r"});
        add_levels(&mut row, &devices);
        assert_eq!(row["levels"]["text"], "🔇 12%");
        let mut other = json!({"id": "x"});
        add_levels(&mut other, &devices);
        assert_eq!(other["levels"], json!({}));
    }

    #[test]
    fn frames_round_trip_and_end() {
        let mut buf = Vec::new();
        write_frame(&mut buf, &json!({"id": 1, "op": "receivers"})).unwrap();
        write_frame(&mut buf, &json!({"id": 2, "op": "état"})).unwrap();
        let mut r = io::Cursor::new(buf);
        assert_eq!(read_frame(&mut r).unwrap().unwrap()["op"], "receivers");
        assert_eq!(read_frame(&mut r).unwrap().unwrap()["op"], "état");
        assert!(read_frame(&mut r).unwrap().is_none());
    }

    #[test]
    fn a_go_is_passed_on_only_for_a_tv_this_browser_cast_to() {
        let mut o = Owned::default();
        assert!(!o.wants("tv"), "another browser's cast");
        o.cast("tv");
        assert!(o.wants("tv"));
        assert!(!o.wants("other"));
        o.stop("tv");
        assert!(!o.wants("tv"));
    }

    #[test]
    fn nav_requests_and_go_events() {
        let set = nav_request(
            &json!({"op": "nav", "receiver": "tv", "nav": {"episode": 5, "next": {"episode": 6}}}),
        )
        .unwrap();
        let Nav::Set(text) = set else {
            panic!("{set:?}")
        };
        assert_eq!(
            serde_json::from_str::<Value>(&text).unwrap()["next"]["episode"],
            6
        );
        assert_eq!(
            nav_request(&json!({"nav": null})).unwrap(),
            Nav::Set("null".into())
        );
        assert_eq!(
            nav_request(&json!({"failed": "no list"})).unwrap(),
            Nav::Failed("no list".into())
        );
        assert!(matches!(
            nav_request(&json!({"failed": 5})).unwrap(),
            Nav::Failed(_)
        ));
        assert!(nav_request(&json!({"nav": "next"})).is_err());
        assert!(nav_request(&json!({})).is_err());
        assert_eq!(
            go_event("tv", "next"),
            json!({"event": "go", "receiver": "tv", "to": "next"})
        );
    }

    #[test]
    fn a_frame_that_is_not_json_is_skipped_not_the_end() {
        let frame = |b: &[u8]| {
            let mut v = (b.len() as u32).to_ne_bytes().to_vec();
            v.extend_from_slice(b);
            v
        };
        let mut all = frame(br#"{"id":1,"op":"nav","nav":{"title":"\ud800"}}"#); // a lone surrogate
        all.extend(frame(b"{x}"));
        all.extend(frame(br#"{"id":2,"op":"receivers"}"#));
        let mut r = io::Cursor::new(all);
        assert_eq!(next_request(&mut r).unwrap()["id"], 2);
        assert!(next_request(&mut r).is_none());
        let mut huge = io::Cursor::new((MAX_IN + 1).to_ne_bytes().to_vec());
        assert!(
            next_request(&mut huge).is_none(),
            "a length it cannot trust ends it"
        );
    }

    #[test]
    fn oversized_and_broken_frames_are_refused() {
        let mut r = io::Cursor::new((MAX_IN + 1).to_ne_bytes().to_vec());
        assert!(read_frame(&mut r).is_err());
        let mut bad = 3u32.to_ne_bytes().to_vec();
        bad.extend_from_slice(b"{x}");
        assert!(read_frame(&mut io::Cursor::new(bad)).is_err());
    }

    #[test]
    fn manifests_and_where_they_go() {
        let home = std::env::temp_dir().join(format!("luch-nm-{}", std::process::id()));
        std::fs::create_dir_all(home.join(".mozilla")).unwrap();
        std::fs::create_dir_all(home.join(".config/chromium")).unwrap();
        let h = home.to_string_lossy();
        std::fs::create_dir_all(home.join(".var/app/com.google.Chrome")).unwrap();
        let done = install("/usr/bin/luchctl-host", &h).unwrap();
        assert_eq!(done.len(), 3, "{done:?}");
        let wrapper = home.join(".var/app/com.google.Chrome/luch-host.sh");
        let script = std::fs::read_to_string(&wrapper).unwrap();
        assert!(
            script.contains("exec flatpak-spawn --host '/usr/bin/luchctl-host' \"$@\""),
            "{script}"
        );
        let fp: Value = serde_json::from_str(
            &std::fs::read_to_string(
                home.join(".var/app/com.google.Chrome/config/google-chrome/NativeMessagingHosts/dev.luch.host.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(fp["path"], wrapper.to_string_lossy().as_ref());
        let ff: Value = serde_json::from_str(
            &std::fs::read_to_string(
                home.join(".mozilla/native-messaging-hosts/dev.luch.host.json"),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(ff["allowed_extensions"][0], "luch@toxblh.github.io");
        assert_eq!(ff["path"], "/usr/bin/luchctl-host");
        let cr: Value = serde_json::from_str(
            &std::fs::read_to_string(
                home.join(".config/chromium/NativeMessagingHosts/dev.luch.host.json"),
            )
            .unwrap(),
        )
        .unwrap();
        let origins: Vec<String> = CHROME_IDS
            .iter()
            .map(|id| format!("chrome-extension://{id}/"))
            .collect();
        assert_eq!(cr["allowed_origins"], json!(origins));
        let _ = std::fs::remove_dir_all(home);
    }
}
