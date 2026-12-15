//! "Report a problem"'s Send (docs/dbus.md, SendReport): a report Report made goes, at the person's press, to the
//! developers' GlitchTip (a Sentry-compatible server) as one Sentry event (what happened, about.txt and the tails of
//! the logs, as redacted as the file), and its files (the files the person attached, then the zip) as PROTOCOL.md 6b
//! says (luch_proto::report_files): the small ones in the event, the others PUT to luch-files next to GlitchTip once
//! the event is in, each tried again after a pause as its answer says. GlitchTip throws Sentry `attachment` items
//! away, so none is sent. No account: the DSN's key is baked into the build and only says "this is Luch". Nothing is
//! sent without the person's press; a report pressed for that could not go then waits in the outbox and is tried again
//! by itself.

use futures_util::future::BoxFuture;
use luch_proto::report_files::{self as files, Next, Reply, Way};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Each text in the event at most (its tail), and all of them: GlitchTip takes events up to 1 MB.
const EACH: usize = 64 * 1024;
const TOTAL: usize = 700 * 1024;
const WAIT: Duration = Duration::from_secs(60);

/// The DSN (`LUCH_REPORT_DSN`, built in or at run time; empty hides the button), the envelope and its dates are
/// the automatic crash reports' (luch_proto::crash).
pub use luch_proto::crash::{dsn, envelope, utc, Dsn};

/// What a report made by this luchd holds for its event, all as redacted as the file.
#[derive(Clone)]
pub struct Made {
    pub file: String,
    pub what: String,
    /// The archive's texts (name, text), about.txt first.
    pub texts: Vec<(String, String)>,
    /// "luchd/0.4.0".
    pub app: String,
    pub os: String,
    pub kernel: String,
    pub machine: String,
    pub models: Vec<String>,
    pub codec: String,
    /// The report's id (PROTOCOL.md 6b): this computer's own, or the TV's this report joins (6d).
    pub report: String,
    /// The files the person attached, in their order.
    pub attached: Vec<Attached>,
}

/// A file the person attached to a report: where it is, what it is called (as redacted as the report) and its size
/// and time when it was attached: one that changed since is not sent.
#[derive(Clone, Debug, PartialEq)]
pub struct Attached {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub mtime: Option<SystemTime>,
}

/// A file checked for attaching (see [`check_file`]): its real path, size and time.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub path: PathBuf,
    pub bytes: u64,
    pub mtime: Option<SystemTime>,
}

/// The folders under the home folder no file is attached from (besides every hidden one).
const SECRET: [&str; 4] = [".ssh", ".gnupg", ".config", ".local/share/keyrings"];

/// Whether a file may be attached to a report (ReportWith): any program on the session bus can ask, so only a plain
/// file the person could have picked: an absolute path to a regular file that is not a link and not empty, with no
/// part of its path (as given and as it really is) starting with a dot, and nothing under `home`'s `.ssh`,
/// `.gnupg`, `.config` or `.local/share/keyrings`.
pub fn check_file(path: &Path, home: Option<&Path>) -> Result<Checked, String> {
    let shown = path.display();
    let not_file = || format!("{shown} is not a file");
    if !path.is_absolute() {
        return Err(not_file());
    }
    let md = std::fs::symlink_metadata(path).map_err(|_| not_file())?;
    if !md.file_type().is_file() {
        return Err(not_file());
    }
    let real = path.canonicalize().map_err(|_| not_file())?;
    let hidden = |p: &Path| {
        p.components().any(|c| {
            matches!(c, std::path::Component::Normal(n) if n.to_string_lossy().starts_with('.'))
        })
    };
    let secret = |p: &Path| home.is_some_and(|h| SECRET.iter().any(|d| p.starts_with(h.join(d))));
    if hidden(path) || hidden(&real) || secret(path) || secret(&real) {
        return Err(format!(
            "{shown} is not attached: files in hidden or secret folders are not"
        ));
    }
    if md.len() == 0 {
        return Err(format!("{shown} is empty"));
    }
    Ok(Checked {
        path: real,
        bytes: md.len(),
        mtime: md.modified().ok(),
    })
}

/// The reports this luchd made, by path: only these and the files attached to them (checked by [`check_file`] when
/// they were) are sent through SendReport.
static MADE: Mutex<Option<HashMap<PathBuf, Made>>> = Mutex::new(None);

pub fn keep(path: &Path, made: Made) {
    MADE.lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), made);
}

fn made(path: &Path) -> Option<Made> {
    MADE.lock().unwrap().as_ref()?.get(path).cloned()
}

/// "LUCH-" and the report id's first 8 hex digits: what the person tells in a chat, and finds the events by.
pub use luch_proto::report_files::number;

/// A new report id: 32 lowercase hex digits.
pub fn new_report_id() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}

/// At most `max` bytes of `s`'s end, from a char boundary.
fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut i = s.len() - max;
    while !s.is_char_boundary(i) {
        i += 1;
    }
    &s[i..]
}

/// A tag's value: one line, 200 characters at most (Sentry's limit).
fn tag(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(200)
        .collect()
}

/// The event for a report: its title is what happened's first line, its `extra` the texts of the file (tails), in
/// what `files` (the base64 of the files in it) leaves of the event's room.
pub fn event(m: &Made, event_id: &str, now: u64, files: usize) -> Value {
    let first = m.what.trim().lines().next().unwrap_or("").trim();
    let title: String = first.chars().take(100).collect();
    let mut tags = Map::new();
    for (k, v) in [
        ("app", m.app.clone()),
        ("os", m.os.clone()),
        ("receivers", m.models.join("; ")),
        ("codec", m.codec.clone()),
    ] {
        if !v.is_empty() {
            tags.insert(k.into(), json!(tag(&v)));
        }
    }
    let mut extra = Map::new();
    let mut left = TOTAL.saturating_sub(files);
    let what = tail(m.what.trim(), EACH.min(left));
    left -= what.len();
    extra.insert("what happened".into(), json!(what));
    for (name, text) in &m.texts {
        let t = tail(text, EACH.min(left));
        left -= t.len();
        extra.insert(name.clone(), json!(t));
    }
    let version = m.app.split('/').nth(1).unwrap_or("?");
    json!({
        "event_id": event_id,
        "timestamp": now,
        "level": "info",
        "platform": "other",
        "logger": "luch.report",
        "message": if title.is_empty() { "Problem report".to_string() } else { format!("Problem report: {title}") },
        "release": format!("luch-linux@{version}"),
        "environment": luch_proto::crash::environment(),
        "tags": tags,
        "contexts": {
            "os": {"name": m.os, "kernel_version": m.kernel},
            "device": {"model": m.machine},
        },
        "extra": extra,
    })
}

/// What the server answered, for the person: nothing on a 2xx, else why not.
pub fn answer(status: u16, body: &str, retry_after: Option<&str>) -> Result<(), String> {
    if (200..300).contains(&status) {
        return Ok(());
    }
    // GlitchTip says why in `detail`; a proxy in front of it may answer with a page instead.
    let detail = match serde_json::from_str::<Value>(body) {
        Ok(v) => v["detail"]
            .as_str()
            .or(v["error"].as_str())
            .unwrap_or("")
            .to_string(),
        Err(_) => tag(body),
    };
    Err(match status {
        429 => format!(
            "the developers' server takes no more reports now, try again {}",
            match retry_after.and_then(|s| s.trim().parse::<u64>().ok()) {
                Some(s) if s >= 90 => format!("in {} min", s.div_ceil(60)),
                Some(s) => format!("in {s} s"),
                None => "later".into(),
            }
        ),
        401 | 403 => {
            format!("the developers' server did not take this build's key (HTTP {status})")
        }
        413 => "the report is too big for the developers' server".into(),
        _ if detail.is_empty() => format!("the developers' server answered HTTP {status}"),
        _ => format!("the developers' server answered HTTP {status}: {detail}"),
    })
}

/// Why a send did not go, and whether trying again later may (no connection, the server busy or down) or cannot
/// (the server refused this report, or the report is not one luchd can send).
#[derive(Debug)]
pub struct Failed {
    pub why: String,
    pub retry: bool,
    /// The report is being sent now by another call: neither done nor refused.
    pub busy: bool,
}

impl Failed {
    fn no(why: impl Into<String>) -> Failed {
        Failed {
            why: why.into(),
            retry: false,
            busy: false,
        }
    }

    fn later(why: impl Into<String>) -> Failed {
        Failed {
            retry: true,
            ..Failed::no(why)
        }
    }
}

async fn post(http: &reqwest::Client, dsn: &Dsn, body: Vec<u8>) -> Result<(), Failed> {
    let r = http
        .post(&dsn.url)
        .header(
            "X-Sentry-Auth",
            dsn.auth(concat!("luch/", env!("CARGO_PKG_VERSION"))),
        )
        .header("Content-Type", "application/x-sentry-envelope")
        .timeout(WAIT)
        .body(body)
        .send()
        .await
        .map_err(|e| Failed::later(format!("cannot reach the developers' server: {e}")))?;
    let status = r.status().as_u16();
    let retry = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let body = r.text().await.unwrap_or_default();
    answer(status, &body, retry.as_deref()).map_err(|why| Failed {
        retry: status == 429 || status >= 500,
        ..Failed::no(why)
    })
}

/// The pause before a retry, in seconds: a real sleep, or the tests' record of it.
pub type Pause = Arc<dyn Fn(u64) -> BoxFuture<'static, ()> + Send + Sync>;

pub fn sleep() -> Pause {
    Arc::new(|s| Box::pin(tokio::time::sleep(Duration::from_secs(s))))
}

/// The file's SHA-256 in hex, read again (only for a 409, to tell a lost answer from another file).
fn sha256(path: &Path) -> String {
    let Ok(mut f) = std::fs::File::open(path) else {
        return String::new();
    };
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf = vec![0u8; 1 << 16];
    loop {
        match std::io::Read::read(&mut f, &mut buf) {
            Ok(0) => break,
            Ok(n) => ctx.update(&buf[..n]),
            Err(_) => return String::new(),
        }
    }
    ctx.finish()
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// An upload that makes no progress (no more of the file taken, no answer) for this long is a network error.
const STALL: Duration = if cfg!(test) {
    Duration::from_millis(300)
} else {
    Duration::from_secs(60)
};

/// One PUT of a file to luch-files, streamed from the disk with its Content-Length (no more than that is read). Err:
/// the file cannot be read.
async fn put(http: &reqwest::Client, url: &str, path: &Path, bytes: u64) -> Result<Reply, String> {
    use tokio::io::AsyncReadExt;
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("cannot read it: {e}"))?;
    let start = std::time::Instant::now();
    let ms = move |t: std::time::Instant| t.duration_since(start).as_millis() as u64;
    // When the stream last gave a piece of the file: the request's progress.
    let last = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let seen = last.clone();
    let stream = futures_util::stream::unfold(file.take(bytes), move |mut f| {
        let seen = seen.clone();
        async move {
            let mut buf = vec![0u8; 1 << 16];
            let r = f.read(&mut buf).await;
            seen.store(
                ms(std::time::Instant::now()),
                std::sync::atomic::Ordering::Relaxed,
            );
            match r {
                Ok(0) => None,
                Ok(n) => {
                    buf.truncate(n);
                    Some((Ok::<_, std::io::Error>(buf), f))
                }
                Err(e) => Some((Err(e), f)),
            }
        }
    });
    let request = async {
        let r = http
            .put(url)
            .header("Content-Length", bytes)
            .header("Content-Type", "application/octet-stream")
            .body(reqwest::Body::wrap_stream(stream))
            .send()
            .await
            .ok()?;
        let status = r.status().as_u16();
        let retry = r
            .headers()
            .get("retry-after")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        let body = r.text().await.ok()?;
        Some((status, retry, body))
    };
    let stalled = async {
        loop {
            tokio::time::sleep(STALL / 4).await;
            let idle = ms(std::time::Instant::now())
                .saturating_sub(last.load(std::sync::atomic::Ordering::Relaxed));
            if Duration::from_millis(idle) >= STALL {
                return;
            }
        }
    };
    let (status, retry, body) = tokio::select! {
        r = request => match r {
            Some(r) => r,
            None => return Ok(Reply::Network),
        },
        _ = stalled => return Ok(Reply::Network),
    };
    Ok(read_answer(status, retry, &body, path).await)
}

/// An answer of luch-files as `next` takes it: a 409's sha256 compared with the file's own.
async fn read_answer(status: u16, retry: Option<String>, body: &str, path: &Path) -> Reply {
    let sha = if status == 409 {
        let p = path.to_path_buf();
        tokio::task::spawn_blocking(move || sha256(&p))
            .await
            .unwrap_or_default()
    } else {
        String::new()
    };
    files::reply(status, body, retry.as_deref(), &sha)
}

/// luch-files' pre-check of a PUT of `bytes` to `url` (PROTOCOL.md 6b): 204 when it would be taken now, else the
/// refusal the PUT would get, 405 from a service without it.
async fn check(http: &reqwest::Client, url: &str, path: &Path, bytes: u64) -> Reply {
    let r = match http
        .request(reqwest::Method::OPTIONS, format!("{url}?size={bytes}"))
        .timeout(WAIT)
        .send()
        .await
    {
        Ok(r) => r,
        Err(_) => return Reply::Network,
    };
    let status = r.status().as_u16();
    let retry = r
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .map(String::from);
    let Ok(body) = r.text().await else {
        return Reply::Network;
    };
    read_answer(status, retry, &body, path).await
}

/// One file sent, with its retries: Ok, or why not and whether the files after it are left out too. A file over
/// CHECK_OVER is asked about first, again before each retry except after the PUT's 429 or 503; `no_check` is set once
/// the service shows it does not know the question, and then no upload of this report asks.
async fn upload(
    http: &reqwest::Client,
    url: &str,
    path: &Path,
    bytes: u64,
    pause: &Pause,
    no_check: &mut bool,
) -> Result<(), (String, bool, bool)> {
    let mut retries = 0;
    let mut ask = bytes > files::CHECK_OVER;
    loop {
        let mut r = None;
        if ask && !*no_check {
            match check(http, url, path, bytes).await {
                Reply::Answer { status, .. } if files::check_lets_put(status) => {
                    *no_check = files::check_unknown(status);
                }
                a => r = Some(a),
            }
        }
        let r = match r {
            Some(r) => r,
            None => {
                let r = put(http, url, path, bytes)
                    .await
                    .map_err(|why| (why, false, false))?;
                ask = bytes > files::CHECK_OVER && files::ask_again_after(&r);
                r
            }
        };
        match files::next(&r, retries) {
            Next::Done => return Ok(()),
            Next::Retry(s) => {
                pause(s).await;
                retries += 1;
            }
            Next::Failed { stop_rest } => return Err((files::why(&r), stop_rest, later(&r))),
        }
    }
}

/// Whether a file that did not go may go later, to the same event: the server not reached, busy, or not knowing the
/// event yet; not one it refused.
fn later(r: &Reply) -> bool {
    match r {
        Reply::Network => true,
        Reply::Answer { status, error, .. } => {
            matches!(*status, 429 | 502 | 503 | 504)
                || (*status == 400 && error == "incomplete")
                || (*status == 403 && error == "event_unknown")
        }
    }
}

/// Sends the report at `path` (one this luchd made): the event, then the files that do not fit in it. JSON:
/// `number` (`LUCH-` and the report id's start), `report`, `event_id`, `files` (each `name`, `title`, `bytes`,
/// `way`: inline, upload or left_out, `sent`, and `error` when it did not go) and `not_sent` (the titles of those).
/// The tests' way in; SendReport goes through `send_or_keep`.
#[cfg(test)]
pub async fn send(http: &reqwest::Client, dsn: &Dsn, path: &Path) -> Result<Value, String> {
    send_with(http, dsn, path, &sleep()).await
}

/// The reports being sent now: a second SendReport of one waits for nothing and is refused (another event would be
/// made of it).
static SENDING: Mutex<Option<std::collections::HashSet<PathBuf>>> = Mutex::new(None);

/// One report's send, while it lasts.
pub struct Sending(PathBuf);

impl Sending {
    pub fn begin(path: &Path) -> Result<Sending, String> {
        let mut all = SENDING.lock().unwrap_or_else(|e| e.into_inner());
        if !all
            .get_or_insert_with(Default::default)
            .insert(path.to_path_buf())
        {
            return Err(format!(
                "{} is being sent already: wait for that send's answer",
                path.display()
            ));
        }
        Ok(Sending(path.to_path_buf()))
    }
}

impl Drop for Sending {
    fn drop(&mut self) {
        if let Some(all) = SENDING.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            all.remove(&self.0);
        }
    }
}

/// A file as it is now, if it is the one attached: its size, else why it is not sent.
fn still(a: &Attached) -> Result<u64, String> {
    let md = std::fs::symlink_metadata(&a.path).map_err(|e| format!("cannot read it: {e}"))?;
    if !md.file_type().is_file() {
        return Err("cannot read it: not a file any more".into());
    }
    if md.len() != a.bytes || md.modified().ok() != a.mtime {
        return Err("it changed after the report was made: make the report again".into());
    }
    Ok(a.bytes)
}

/// At most `bytes` of a file, and exactly that many, or why not.
fn read_exactly(path: &Path, bytes: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = std::fs::File::open(path).map_err(|e| format!("cannot read it: {e}"))?;
    let mut b = Vec::with_capacity(bytes as usize);
    f.take(bytes)
        .read_to_end(&mut b)
        .map_err(|e| format!("cannot read it: {e}"))?;
    if b.len() as u64 != bytes {
        return Err("it changed after the report was made: make the report again".into());
    }
    Ok(b)
}

#[cfg(test)]
pub async fn send_with(
    http: &reqwest::Client,
    dsn: &Dsn,
    path: &Path,
    pause: &Pause,
) -> Result<Value, String> {
    let id = uuid::Uuid::new_v4().simple().to_string();
    send_once(http, dsn, path, pause, &id, false)
        .await
        .map_err(|f| f.why)
}

/// One send of the report at `path` as event `id`: the same id each time it is tried again, so that a retry is the
/// same event (GlitchTip takes an id it has once) and its files go to it (luch-files says 409 to one it has). JSON as
/// [`send`], and `later` (true) when a file did not go but may go on a retry. `posted`: the event is in already, from
/// an earlier try; only its files that do not fit in it go now.
async fn send_once(
    http: &reqwest::Client,
    dsn: &Dsn,
    path: &Path,
    pause: &Pause,
    id: &str,
    posted: bool,
) -> Result<Value, Failed> {
    let m = made(path).ok_or_else(|| {
        Failed::no(format!(
            "{} is not a report luchd made since it started: make a new one",
            path.display()
        ))
    })?;
    let _sending = Sending::begin(path).map_err(|why| Failed {
        busy: true,
        ..Failed::no(why)
    })?;
    // The person's files first, as they were attached, then the zip: (title, path, size or why it is not sent).
    let all: Vec<(String, PathBuf, Result<u64, String>)> = m
        .attached
        .iter()
        .map(|a| (a.name.clone(), a.path.clone(), still(a)))
        .chain([(
            m.file.clone(),
            path.to_path_buf(),
            std::fs::metadata(path)
                .map(|md| md.len())
                .map_err(|e| format!("cannot read it: {e}")),
        )])
        .collect();
    let sizes: Vec<(&str, Option<u64>)> = all
        .iter()
        .map(|(t, _, s)| (t.as_str(), s.as_ref().ok().copied()))
        .collect();
    let plan = files::plan_files(&sizes);
    let base =
        files::files_base(&dsn.url).ok_or_else(|| Failed::no("the report address has no host"))?;
    let mut out: Vec<Value> = Vec::new();
    let (mut inline, mut uploads, mut b64) = (Vec::new(), Vec::new(), 0);
    for ((title, p, size), planned) in all.iter().zip(&plan) {
        let mut row = json!({"name": planned.name, "title": title, "way": planned.way.as_str(), "sent": false});
        match size {
            Err(e) => row["error"] = json!(e),
            Ok(bytes) => {
                row["bytes"] = json!(bytes);
                let mime = files::mime_of(&planned.name).to_string();
                match planned.way {
                    Way::Inline => match read_exactly(p, *bytes) {
                        Ok(b) => {
                            b64 += b.len().div_ceil(3) * 4;
                            row["sent"] = json!(true);
                            inline.push(files::Inline {
                                name: planned.name.clone(),
                                mime,
                                title: title.clone(),
                                bytes: b,
                            });
                        }
                        Err(e) => row["error"] = json!(e),
                    },
                    Way::Upload => uploads.push(files::Upload {
                        name: planned.name.clone(),
                        mime,
                        bytes: *bytes,
                        title: title.clone(),
                        url: files::upload_url(&base, id, &planned.name),
                    }),
                    Way::LeftOut => {
                        row["error"] = json!(
                            "too big: at most 200 MiB a file, 12 files and 400 MiB in one report"
                        )
                    }
                }
            }
        }
        out.push(row);
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let header = json!({"event_id": id, "sent_at": utc(now)});
    let mut ev = event(&m, id, now, b64);
    files::describe(&mut ev, &m.report, &inline, &uploads);
    let ev = ev.to_string();
    if !posted {
        post(
            http,
            dsn,
            envelope(&header, &[(json!({"type": "event"}), ev.as_bytes())]),
        )
        .await?;
    }
    // The event is in: the report is sent, whatever the uploads do.
    let mut stop: Option<String> = None;
    let mut no_check = false;
    let mut again = false;
    for u in &uploads {
        let i = plan
            .iter()
            .position(|p| p.name == u.name)
            .expect("an upload is planned");
        let row = &mut out[i];
        if let Some(why) = &stop {
            row["error"] = json!(why);
            continue;
        }
        match upload(http, &u.url, &all[i].1, u.bytes, pause, &mut no_check).await {
            Ok(()) => row["sent"] = json!(true),
            Err((why, stop_rest, may)) => {
                again |= may;
                eprintln!(
                    "[luchd] report {}: {} did not go: {why}",
                    number(&m.report),
                    u.name
                );
                if stop_rest {
                    stop = Some(format!("not sent after {}: {why}", u.name));
                }
                row["error"] = json!(why);
            }
        }
    }
    let not_sent: Vec<Value> = out
        .iter()
        .filter(|r| r["sent"] != true)
        .map(|r| r["title"].clone())
        .collect();
    let mut v = json!({"number": number(&m.report), "report": m.report, "event_id": id, "files": out,
                       "not_sent": not_sent});
    if again {
        v["later"] = json!(true);
    }
    Ok(v)
}

// ---------- the outbox: reports made to be sent, kept until they are in ----------

/// Where a report made to be sent is written (ReportWith's `send`), never Downloads: `$XDG_CACHE_HOME/luch/reports`.
/// Each waits there with what SendReport needs (`<zip>.json`, its note) until it is in: luchd sends it by itself if
/// the person's SendReport does not come or does not get it through.
pub fn outbox() -> Option<PathBuf> {
    std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|d| d.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".cache")))
        .map(|d| d.join("luch").join("reports"))
}

/// A waiting report is given up after this long (its files may be gone by then).
const KEEP_TRYING: u64 = 7 * 86400;
/// The first pause before trying again, doubled after each miss up to the last.
const RETRY_FIRST: u64 = 60;
const RETRY_MAX: u64 = 3600;

fn waiting(zip: &Path) -> PathBuf {
    zip.with_extension("zip.json")
}

fn unix(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// A waiting report's note: since when it waits, and its event's id, the same on every try.
#[derive(Clone, Debug, PartialEq)]
struct Note {
    since: u64,
    event: String,
    /// The event is in: a try owes only the files that did not go (no event POSTed twice).
    posted: bool,
}

/// The outbox's reports luchd looks after, by path, and those it has a task trying for (one each).
static NOTES: Mutex<Option<HashMap<PathBuf, Note>>> = Mutex::new(None);
static TRYING: Mutex<Option<std::collections::HashSet<PathBuf>>> = Mutex::new(None);

fn note_of(zip: &Path) -> Option<Note> {
    NOTES.lock().unwrap().as_ref()?.get(zip).cloned()
}

impl Made {
    fn to_json(&self, note: &Note) -> Value {
        json!({
            "v": 1, "since": note.since, "event_id": note.event, "event_in": note.posted, "file": self.file,
            "what": self.what,
            "texts": self.texts, "app": self.app, "os": self.os, "kernel": self.kernel, "machine": self.machine,
            "models": self.models, "codec": self.codec, "report": self.report,
            "attached": self.attached.iter().map(|a| json!({
                "path": a.path.to_string_lossy(), "name": a.name, "bytes": a.bytes,
                "mtime": a.mtime.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_nanos() as u64),
            })).collect::<Vec<_>>(),
        })
    }

    fn from_json(v: &Value) -> Option<(Made, Note)> {
        let s = |k: &str| v[k].as_str().map(String::from);
        let strings = |k: &str| -> Option<Vec<String>> {
            v[k].as_array()?
                .iter()
                .map(|x| x.as_str().map(String::from))
                .collect()
        };
        let texts = v["texts"]
            .as_array()?
            .iter()
            .map(|t| Some((t[0].as_str()?.to_string(), t[1].as_str()?.to_string())))
            .collect::<Option<Vec<_>>>()?;
        let attached = v["attached"]
            .as_array()?
            .iter()
            .map(|a| {
                Some(Attached {
                    path: PathBuf::from(a["path"].as_str()?),
                    name: a["name"].as_str()?.to_string(),
                    bytes: a["bytes"].as_u64()?,
                    mtime: a["mtime"]
                        .as_u64()
                        .map(|n| UNIX_EPOCH + Duration::from_nanos(n)),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        let note = Note {
            since: v["since"].as_u64()?,
            event: s("event_id").filter(|e| luch_proto::report_files::is_report_id(e))?,
            posted: v["event_in"] == true,
        };
        Some((
            Made {
                file: s("file")?,
                what: s("what")?,
                texts,
                app: s("app")?,
                os: s("os")?,
                kernel: s("kernel")?,
                machine: s("machine")?,
                models: strings("models")?,
                codec: s("codec")?,
                report: s("report")?,
                attached,
            },
            note,
        ))
    }
}

/// The report at `zip` waits, with `note`: on disk (written aside and renamed, never half a note) and here.
fn hold(zip: &Path, m: &Made, note: Note) {
    let tmp = zip.with_extension("zip.json.part");
    let written = std::fs::write(&tmp, m.to_json(&note).to_string())
        .and_then(|_| std::fs::rename(&tmp, waiting(zip)));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        eprintln!(
            "[luchd] report {}: cannot keep its note ({e}): it waits only while luchd runs",
            number(&m.report)
        );
    }
    NOTES
        .lock()
        .unwrap()
        .get_or_insert_with(HashMap::new)
        .insert(zip.to_path_buf(), note);
}

/// The report at `zip` waits no more (refused): its note goes, the report stays for the person's Send again until
/// luchd's next start.
fn let_go(zip: &Path) {
    let _ = std::fs::remove_file(waiting(zip));
    if let Some(n) = NOTES.lock().unwrap().as_mut() {
        n.remove(zip);
    }
}

/// The report at `zip` is done with (in, or given up): it and its note go.
fn forget(zip: &Path) {
    let_go(zip);
    let _ = std::fs::remove_file(zip);
    if let Some(all) = MADE.lock().unwrap().as_mut() {
        all.remove(zip);
    }
}

/// A task tries the report at `zip` again until it is done with, unless one does already.
fn try_later(http: &reqwest::Client, dsn: &Dsn, zip: &Path, pause: &Pause) {
    if TRYING
        .lock()
        .unwrap()
        .get_or_insert_with(Default::default)
        .insert(zip.to_path_buf())
    {
        tokio::spawn(keep_trying(
            http.clone(),
            dsn.clone(),
            zip.to_path_buf(),
            pause.clone(),
        ));
    }
}

/// ReportWith made the report at `zip` to be sent: from now on it waits in the outbox, and goes by itself if the
/// person's SendReport does not come (the window closed first) or does not get it through.
pub fn watch(http: &reqwest::Client, zip: &Path) {
    if let Some(dsn) = dsn() {
        watch_in(http, &dsn, zip, sleep(), outbox().as_deref());
    }
}

fn watch_in(http: &reqwest::Client, dsn: &Dsn, zip: &Path, pause: Pause, outbox: Option<&Path>) {
    let Some(m) = made(zip).filter(|_| outbox.is_some_and(|o| zip.parent() == Some(o))) else {
        return;
    };
    let note = Note {
        since: unix(SystemTime::now()),
        event: new_report_id(),
        posted: false,
    };
    hold(zip, &m, note);
    try_later(http, dsn, zip, &pause);
}

/// SendReport: sends the report at `path`. One from the outbox that cannot go now (no connection, the server busy
/// or down) waits there and goes by itself later: then JSON `queued` (true), `why`, `report` and `number`; one that
/// is in leaves it, unless a file of it may still go to its event (`later`). A report in Downloads (made for the
/// person to hand over) is never kept.
pub async fn send_or_keep(http: &reqwest::Client, dsn: &Dsn, path: &Path) -> Result<Value, String> {
    send_or_keep_in(http, dsn, path, sleep(), outbox().as_deref()).await
}

async fn send_or_keep_in(
    http: &reqwest::Client,
    dsn: &Dsn,
    path: &Path,
    pause: Pause,
    outbox: Option<&Path>,
) -> Result<Value, String> {
    let ours = outbox.is_some_and(|o| path.parent() == Some(o));
    let note = note_of(path).unwrap_or_else(|| Note {
        since: unix(SystemTime::now()),
        event: new_report_id(),
        posted: false,
    });
    // `posted`: the event went in on this try.
    let wait = |why: &str, posted: bool| {
        let Some(m) = made(path) else { return };
        let mut n = note_of(path).unwrap_or_else(|| note.clone());
        n.posted |= posted;
        if note_of(path).as_ref() != Some(&n) {
            hold(path, &m, n);
        }
        eprintln!(
            "[luchd] report {} not all in now ({why}): it goes by itself",
            number(&m.report)
        );
        try_later(http, dsn, path, &pause);
    };
    match send_once(http, dsn, path, &pause, &note.event, note.posted).await {
        Ok(v) if ours && v["later"] == true => {
            wait("a file did not go", true);
            Ok(v)
        }
        Ok(v) => {
            if ours {
                forget(path);
            }
            Ok(v)
        }
        // luchd's own try of it is under way: the report waits and goes, as far as the person is concerned.
        Err(f) if f.busy && ours && note_of(path).is_some() => {
            let report = made(path).map(|m| m.report).unwrap_or_default();
            Ok(json!({"queued": true, "why": f.why, "number": number(&report), "report": report}))
        }
        Err(f) if f.busy => Err(f.why),
        Err(f) if f.retry && ours => {
            wait(&f.why, false);
            let report = made(path).map(|m| m.report).unwrap_or_default();
            Ok(json!({"queued": true, "why": f.why, "number": number(&report), "report": report}))
        }
        Err(f) => {
            if ours {
                let_go(path);
            }
            Err(f.why)
        }
    }
}

/// Tries a waiting report again, after longer and longer pauses, until it is in, refused, done with by a SendReport,
/// or a week old. A send of it under way (the person's SendReport) is waited for, not taken for a refusal.
async fn keep_trying(http: reqwest::Client, dsn: Dsn, zip: PathBuf, pause: Pause) {
    let mut wait = RETRY_FIRST;
    loop {
        if note_of(&zip).is_none() {
            // Done with: the task goes, unless the report waits again meanwhile (decided under TRYING's lock, which
            // try_later takes, so that a report waiting again always has its task).
            let mut t = TRYING.lock().unwrap();
            if note_of(&zip).is_none() {
                if let Some(t) = t.as_mut() {
                    t.remove(&zip);
                }
                return;
            }
        }
        pause(wait).await;
        let Some(note) = note_of(&zip) else { continue };
        let young = unix(SystemTime::now()).saturating_sub(note.since) < KEEP_TRYING;
        match send_once(&http, &dsn, &zip, &pause, &note.event, note.posted).await {
            Ok(v) if v["later"] != true || !young => {
                eprintln!(
                    "[luchd] report {} delivered",
                    v["number"].as_str().unwrap_or("?")
                );
                forget(&zip);
            }
            Ok(_) => {
                if !note.posted {
                    if let Some(m) = made(&zip) {
                        hold(
                            &zip,
                            &m,
                            Note {
                                posted: true,
                                ..note
                            },
                        );
                    }
                }
                wait = (wait * 2).min(RETRY_MAX);
            }
            Err(f) if f.busy => {}
            Err(f) if f.retry && young => wait = (wait * 2).min(RETRY_MAX),
            Err(f) => {
                eprintln!("[luchd] report {} given up: {}", zip.display(), f.why);
                forget(&zip);
            }
        }
    }
}

/// At luchd's start: the reports still waiting in the outbox go on trying; what a send left there that waits for
/// nothing (no note) goes. A note that cannot be read is kept, with its report, until it is a week old.
/// A luchd that sends nothing (LUCH_REPORT_DSN empty) leaves them for one that does.
pub fn resume(http: &reqwest::Client) {
    if let Some(dsn) = dsn() {
        resume_in(http, &dsn, outbox().as_deref(), sleep());
    }
}

fn resume_in(http: &reqwest::Client, dsn: &Dsn, outbox: Option<&Path>, pause: Pause) {
    let Some(rd) = outbox.and_then(|o| std::fs::read_dir(o).ok()) else {
        return;
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let names: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    for p in &names {
        let name = p.to_string_lossy();
        if name.ends_with(".zip.json.part") {
            // A note luchd stopped writing.
            let _ = std::fs::remove_file(p);
        } else if name.ends_with(".zip.json") {
            let zip = p.with_extension("");
            if !zip.is_file() {
                let _ = std::fs::remove_file(p);
                continue;
            }
            let read = std::fs::read_to_string(p).ok();
            let Some((mut m, note)) =
                read.and_then(|t| Made::from_json(&serde_json::from_str(&t).ok()?))
            else {
                let old = std::fs::metadata(p)
                    .and_then(|md| md.modified())
                    .map(|t| unix(SystemTime::now()).saturating_sub(unix(t)) > KEEP_TRYING)
                    .unwrap_or(false);
                eprintln!(
                    "[luchd] {}: cannot read the note{}",
                    p.display(),
                    if old { ", a week old: removed" } else { "" }
                );
                if old {
                    forget(&zip);
                }
                continue;
            };
            // The files attached are taken again as ReportWith takes them: what moved under a hidden or secret folder
            // since, or is a link now, does not go.
            m.attached
                .retain(|a| match check_file(&a.path, home.as_deref()) {
                    Ok(c) => c.path == a.path,
                    Err(why) => {
                        eprintln!("[luchd] report {}: {why}", number(&m.report));
                        false
                    }
                });
            keep(&zip, m);
            NOTES
                .lock()
                .unwrap()
                .get_or_insert_with(HashMap::new)
                .insert(zip.clone(), note);
            try_later(http, dsn, &zip, &pause);
        } else if name.ends_with(".zip") && !waiting(p).exists() && made(p).is_none() {
            let _ = std::fs::remove_file(p);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// One request a fake server got: its first line, headers (names lowercased) and body.
    pub struct Got {
        pub line: String,
        pub headers: HashMap<String, String>,
        pub body: Vec<u8>,
    }

    /// What the fake server does with one request.
    pub enum Answer {
        /// Status, body and headers.
        Reply(u16, &'static str, Vec<(&'static str, String)>),
        /// Closes the connection without an answer.
        Drop,
        /// Takes the whole request and answers nothing for a while.
        Silent,
    }

    /// A loopback HTTP server answering each request with the next of `answers` (status, body); what it got comes
    /// back on the channel.
    pub async fn fake_server(
        answers: Vec<(u16, &'static str)>,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<Got>) {
        fake_server_with(
            answers
                .into_iter()
                .map(|(s, b)| Answer::Reply(s, b, Vec::new()))
                .collect(),
        )
        .await
    }

    pub async fn fake_server_with(
        answers: Vec<Answer>,
    ) -> (u16, tokio::sync::mpsc::UnboundedReceiver<Got>) {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        tokio::spawn(async move {
            for answer in answers {
                let (mut c, _) = l.accept().await.unwrap();
                let mut buf = Vec::new();
                let end = loop {
                    let mut chunk = [0u8; 8192];
                    let n = c.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "the request ended early");
                    buf.extend(&chunk[..n]);
                    if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i;
                    }
                };
                let head = String::from_utf8_lossy(&buf[..end]).to_string();
                let mut lines = head.split("\r\n");
                let line = lines.next().unwrap().to_string();
                let headers: HashMap<String, String> = lines
                    .filter_map(|l| l.split_once(':'))
                    .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
                    .collect();
                let (status, reply, extra) = match answer {
                    Answer::Drop => {
                        tx.send(Got {
                            line,
                            headers,
                            body: Vec::new(),
                        })
                        .unwrap();
                        drop(c);
                        continue;
                    }
                    Answer::Reply(s, r, h) => (s, r, h),
                    Answer::Silent => (0, "", Vec::new()),
                };
                // An OPTIONS has no body.
                let len: usize = headers
                    .get("content-length")
                    .map_or(0, |l| l.parse().unwrap());
                let mut body = buf[end + 4..].to_vec();
                while body.len() < len {
                    let mut chunk = [0u8; 65536];
                    let n = c.read(&mut chunk).await.unwrap();
                    assert!(n > 0, "the body ended early");
                    body.extend(&chunk[..n]);
                }
                tx.send(Got {
                    line,
                    headers,
                    body,
                })
                .unwrap();
                if status == 0 {
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        drop(c);
                    });
                    continue;
                }
                let extra: String = extra.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let out = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra}\
                     Connection: close\r\n\r\n{reply}",
                    reply.len()
                );
                c.write_all(out.as_bytes()).await.unwrap();
            }
        });
        (port, rx)
    }

    /// An envelope's lines: (header, [(item header, payload)]), the payloads taken by their `length`.
    pub fn unframe(b: &[u8]) -> (Value, Vec<(Value, Vec<u8>)>) {
        let nl = b.iter().position(|&c| c == b'\n').unwrap();
        let header = serde_json::from_slice(&b[..nl]).unwrap();
        let mut rest = &b[nl + 1..];
        let mut out = Vec::new();
        while !rest.is_empty() {
            let nl = rest.iter().position(|&c| c == b'\n').unwrap();
            let h: Value = serde_json::from_slice(&rest[..nl]).unwrap();
            let len = h["length"].as_u64().unwrap() as usize;
            let payload = rest[nl + 1..nl + 1 + len].to_vec();
            assert_eq!(rest[nl + 1 + len], b'\n', "a payload ends with a newline");
            rest = &rest[nl + 2 + len..];
            out.push((h, payload));
        }
        (header, out)
    }

    #[test]
    fn the_number_is_the_report_ids_start() {
        assert_eq!(number("7f3c0a1b2c3d4e5f6a7b8c9d0e1f2a3b"), "LUCH-7F3C0A1B");
        assert!(luch_proto::report_files::is_report_id(&new_report_id()));
    }

    fn sample() -> Made {
        Made {
            file: "Luch-report-2026-01-02-0304.zip".into(),
            what: "HEVC stutters on Receiver 1\nsecond line".into(),
            texts: vec![
                ("about.txt".into(), "Luch problem report\n".into()),
                ("computer/luchd.log".into(), "x".repeat(100_000)),
            ],
            app: "luchd/0.4.0".into(),
            os: "Example OS 1".into(),
            kernel: "6.8".into(),
            machine: "Acme Laptop".into(),
            models: vec!["Acme Box".into()],
            codec: "HEVC".into(),
            report: REPORT.into(),
            attached: Vec::new(),
        }
    }

    const REPORT: &str = "7f3c0a1b2c3d4e5f6a7b8c9d0e1f2a3b";

    #[test]
    fn the_event_is_titled_by_what_happened_and_holds_the_tails() {
        let e = event(
            &sample(),
            "0123456789abcdef0123456789abcdef",
            1_767_323_045,
            0,
        );
        assert_eq!(e["message"], "Problem report: HEVC stutters on Receiver 1");
        assert_eq!(e["level"], "info");
        assert_eq!(e["platform"], "other");
        assert_eq!(e["release"], "luch-linux@0.4.0");
        assert_eq!(e["environment"], luch_proto::crash::environment());
        assert_eq!(
            e["tags"],
            json!({"app": "luchd/0.4.0", "os": "Example OS 1", "receivers": "Acme Box", "codec": "HEVC"})
        );
        assert_eq!(e["contexts"]["device"]["model"], "Acme Laptop");
        assert_eq!(
            e["extra"]["what happened"],
            "HEVC stutters on Receiver 1\nsecond line"
        );
        assert_eq!(e["extra"]["about.txt"], "Luch problem report\n");
        assert_eq!(
            e["extra"]["computer/luchd.log"].as_str().unwrap().len(),
            EACH
        );
    }

    #[test]
    fn many_logs_keep_the_event_under_its_limit() {
        let mut m = sample();
        m.texts = (0..30)
            .map(|i| (format!("receivers/{i}.log"), "é".repeat(50_000)))
            .collect();
        m.what = String::new();
        let e = event(&m, "0123456789abcdef0123456789abcdef", 0, 0);
        assert!(e.to_string().len() < 800 * 1024);
        assert_eq!(e["message"], "Problem report");
        assert!(e["extra"]["receivers/0.log"].as_str().unwrap().len() <= EACH);
        assert_eq!(
            e["extra"]["receivers/29.log"], "",
            "nothing left for the last ones"
        );
    }

    #[test]
    fn a_refusal_says_why() {
        assert_eq!(answer(200, r#"{"id":"x"}"#, None), Ok(()));
        assert_eq!(
            answer(429, "", Some("120")),
            Err("the developers' server takes no more reports now, try again in 2 min".into())
        );
        assert_eq!(
            answer(429, "", None),
            Err("the developers' server takes no more reports now, try again later".into())
        );
        assert_eq!(
            answer(403, r#"{"detail":"bad key"}"#, None),
            Err("the developers' server did not take this build's key (HTTP 403)".into())
        );
        assert_eq!(
            answer(400, r#"{"detail":"invalid envelope"}"#, None),
            Err("the developers' server answered HTTP 400: invalid envelope".into())
        );
        assert_eq!(
            answer(502, "", None),
            Err("the developers' server answered HTTP 502".into())
        );
        assert_eq!(
            answer(500, "{}", None),
            Err("the developers' server answered HTTP 500".into())
        );
    }

    /// A report kept as luchd keeps one, in a folder of its own, with these files attached (name, bytes).
    fn made_with(attached: &[(&str, Vec<u8>)]) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("luch-send-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Luch-report-2026-01-02-0304.zip");
        std::fs::write(&path, b"PK\x03\x04 zip bytes").unwrap();
        let mut m = sample();
        for (name, bytes) in attached {
            let p = dir.join(name);
            std::fs::write(&p, bytes).unwrap();
            let c = check_file(&p, None).unwrap();
            m.attached.push(Attached {
                path: c.path,
                name: name.to_string(),
                bytes: c.bytes,
                mtime: c.mtime,
            });
        }
        keep(&path, m);
        (dir, path)
    }

    /// The pauses a send took, without taking them.
    fn pauses() -> (Pause, Arc<Mutex<Vec<u64>>>) {
        let took = Arc::new(Mutex::new(Vec::new()));
        let t = took.clone();
        (
            Arc::new(move |s| {
                t.lock().unwrap().push(s);
                Box::pin(async {})
            }),
            took,
        )
    }

    fn the_event(got: &Got) -> Value {
        let (_, items) = unframe(&got.body);
        assert_eq!(items.len(), 1, "one item: the event, no attachment");
        assert_eq!(items[0].0["type"], "event");
        serde_json::from_slice(&items[0].1).unwrap()
    }

    #[tokio::test]
    async fn a_report_goes_as_one_event_with_its_small_files_in_it() {
        let (dir, path) = made_with(&[("voice.m4a", b"voice!".to_vec())]);
        let (port, mut got) = fake_server(vec![(200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://pubkey@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();

        let ev = got.recv().await.unwrap();
        assert_eq!(ev.line, "POST /api/3/envelope/ HTTP/1.1");
        assert_eq!(
            ev.headers["x-sentry-auth"],
            format!(
                "Sentry sentry_version=7, sentry_key=pubkey, sentry_client=luch/{}",
                env!("CARGO_PKG_VERSION")
            )
        );
        assert_eq!(ev.headers["content-type"], "application/x-sentry-envelope");
        let (header, _) = unframe(&ev.body);
        let id = header["event_id"].as_str().unwrap().to_string();
        assert_eq!(id.len(), 32);
        assert_ne!(id, REPORT, "each send is an event of its own");
        assert!(header["sent_at"].as_str().unwrap().ends_with('Z'));
        let e = the_event(&ev);
        assert_eq!(e["event_id"], id.as_str());
        assert_eq!(e["message"], "Problem report: HEVC stutters on Receiver 1");
        assert_eq!(e["tags"]["report"], REPORT);
        assert!(e["tags"].get("uploads").is_none());
        assert_eq!(e["extra"]["file:voice.m4a"], "dm9pY2Uh");
        assert_eq!(
            e["extra"]["file:Luch-report-2026-01-02-0304.zip"],
            luch_proto::report_files::base64(b"PK\x03\x04 zip bytes")
        );
        let listed: Vec<&str> = e["extra"]["attachments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["name"].as_str().unwrap())
            .collect();
        assert_eq!(listed, ["voice.m4a", "Luch-report-2026-01-02-0304.zip"]);
        assert_eq!(e["extra"]["attachments"][0]["mime"], "audio/mp4");
        assert_eq!(
            e["extra"]["attachments"][1]["key"],
            "file:Luch-report-2026-01-02-0304.zip"
        );
        assert_eq!(r["number"], "LUCH-7F3C0A1B");
        assert_eq!(r["report"], REPORT);
        assert_eq!(r["event_id"], id.as_str());
        assert_eq!(r["not_sent"], json!([]));
        assert_eq!(
            r["files"][0],
            json!({"name": "voice.m4a", "title": "voice.m4a", "way": "inline", "sent": true, "bytes": 6})
        );
        assert!(took.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_big_file_goes_to_luch_files_after_the_event() {
        let video: Vec<u8> = (0..400_000u32).map(|i| (i % 251) as u8).collect();
        let (dir, path) = made_with(&[("Мой экран.mp4", video.clone())]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (201, r#"{"name":"--------.mp4","size":400000}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        let ev = got.recv().await.unwrap();
        let (header, _) = unframe(&ev.body);
        let id = header["event_id"].as_str().unwrap().to_string();
        let e = the_event(&ev);
        let url = format!("http://127.0.0.1:{port}/luch-files/{id}/---------.mp4");
        assert_eq!(e["tags"]["uploads"], "1");
        assert_eq!(
            e["extra"]["uploads"],
            json!([{"name": "---------.mp4", "mime": "video/mp4", "bytes": 400_000, "title": "Мой экран.mp4",
                    "url": url}])
        );
        assert!(e["extra"]["file:---------.mp4"].is_null());
        let put = got.recv().await.unwrap();
        assert_eq!(
            put.line,
            format!("PUT /luch-files/{id}/---------.mp4 HTTP/1.1")
        );
        assert_eq!(put.headers["content-length"], "400000");
        assert!(put.body == video, "the file as it is");
        assert_eq!(r["files"][0]["way"], "upload");
        assert_eq!(r["files"][0]["sent"], true);
        assert_eq!(r["files"][1]["way"], "inline", "the zip is small");
        assert_eq!(r["not_sent"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_upload_is_tried_again_after_its_pauses() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000])]);
        let after = |s: &str| vec![("Retry-After", s.to_string())];
        let (port, mut got) = fake_server_with(vec![
            Answer::Reply(200, "{}", vec![]),
            Answer::Reply(503, r#"{"error":"busy"}"#, after("3")),
            Answer::Drop,
            Answer::Reply(400, r#"{"error":"incomplete"}"#, vec![]),
            Answer::Reply(429, r#"{"error":"rate_limited"}"#, after("600")),
            Answer::Reply(201, "{}", vec![]),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(*took.lock().unwrap(), [3, 4, 8, 60]);
        assert_eq!(r["files"][0]["sent"], true);
        for _ in 0..6 {
            got.recv().await.unwrap();
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_event_still_in_glitchtips_queue_is_waited_for() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000])]);
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (403, r#"{"error":"event_unknown"}"#),
            (403, r#"{"error":"event_unknown"}"#),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(*took.lock().unwrap(), [5, 10]);
        assert_eq!(r["not_sent"], json!([]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_already_there_is_done_another_of_its_name_is_not() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000]), ("b.mp4", vec![8; 300_000])]);
        let sha = sha256(&dir.join("a.mp4"));
        assert_eq!(sha.len(), 64);
        let same: &'static str =
            Box::leak(format!(r#"{{"error":"exists","sha256":"{sha}"}}"#).into_boxed_str());
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (409, same),
            (409, r#"{"error":"exists","sha256":"00"}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert!(took.lock().unwrap().is_empty());
        assert_eq!(r["files"][0]["sent"], true);
        assert_eq!(r["files"][1]["sent"], false);
        assert_eq!(r["not_sent"], json!(["b.mp4"]));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_refused_file_fails_alone_and_the_report_is_still_sent() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000]), ("b.bin", vec![8; 300_000])]);
        let (port, _got) = fake_server(vec![
            (200, "{}"),
            (413, r#"{"error":"file_too_large"}"#),
            (415, r#"{"error":"type_not_allowed"}"#),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert!(took.lock().unwrap().is_empty());
        assert_eq!(r["number"], "LUCH-7F3C0A1B");
        assert_eq!(r["not_sent"], json!(["a.mp4", "b.bin"]));
        assert_eq!(
            r["files"][1]["error"],
            "the server refused it: type_not_allowed (HTTP 415)"
        );
        assert_eq!(r["files"][2]["sent"], true, "the zip, in the event");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_full_event_leaves_the_files_after_it_out() {
        let (dir, path) = made_with(&[
            ("a.mp4", vec![7; 300_000]),
            ("b.mp4", vec![8; 300_000]),
            ("c.mp4", vec![9; 300_000]),
        ]);
        let (port, mut got) =
            fake_server(vec![(200, "{}"), (413, r#"{"error":"too_many_files"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["not_sent"], json!(["a.mp4", "b.mp4", "c.mp4"]));
        assert!(r["files"][1]["error"]
            .as_str()
            .unwrap()
            .starts_with("not sent after a.mp4"));
        got.recv().await.unwrap();
        got.recv().await.unwrap();
        assert!(got.try_recv().is_err(), "b and c were not tried");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A report kept as luchd keeps one made to be sent: in `outbox`.
    fn in_outbox(outbox: &Path) -> PathBuf {
        std::fs::create_dir_all(outbox).unwrap();
        let path = outbox.join("Luch-report-2026-01-02-0304.zip");
        std::fs::write(&path, b"PK\x03\x04 zip bytes").unwrap();
        keep(&path, sample());
        path
    }

    fn new_outbox() -> PathBuf {
        std::env::temp_dir().join(format!("luch-outbox-{}", uuid::Uuid::new_v4()))
    }

    async fn gone(p: &Path) {
        for _ in 0..300 {
            if !p.exists() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{} is still there", p.display());
    }

    /// Pauses of a few milliseconds: luchd's own tries come at once, yet give the test its turn.
    fn short() -> Pause {
        Arc::new(|_| Box::pin(tokio::time::sleep(Duration::from_millis(5))))
    }

    #[tokio::test]
    async fn a_report_that_cannot_go_now_waits_and_goes_by_itself_as_the_same_event() {
        let outbox = new_outbox();
        let path = in_outbox(&outbox);
        let (port, mut got) = fake_server(vec![(503, "{}"), (200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_or_keep_in(&reqwest::Client::new(), &dsn, &path, pause, Some(&outbox))
            .await
            .unwrap();
        assert_eq!(r["queued"], true);
        assert_eq!(r["number"], number(REPORT));
        assert!(r["why"].as_str().unwrap().contains("HTTP 503"), "{r}");
        let first = the_event(&got.recv().await.unwrap());
        let again = the_event(&got.recv().await.expect("tried again by itself"));
        assert_eq!(
            first["event_id"], again["event_id"],
            "the same event, not a second one"
        );
        gone(&path).await;
        assert!(!waiting(&path).exists());
        assert_eq!(took.lock().unwrap()[0], RETRY_FIRST);
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn a_report_made_to_be_sent_goes_by_itself_when_no_send_report_comes() {
        let outbox = new_outbox();
        let path = in_outbox(&outbox);
        let (port, mut got) = fake_server(vec![(200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        watch_in(&reqwest::Client::new(), &dsn, &path, short(), Some(&outbox));
        assert!(waiting(&path).exists(), "it waits on disk from the start");
        let note: Value =
            serde_json::from_str(&std::fs::read_to_string(waiting(&path)).unwrap()).unwrap();
        let e = the_event(&got.recv().await.expect("sent by itself"));
        assert_eq!(e["event_id"], note["event_id"]);
        gone(&path).await;
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn a_send_under_way_is_waited_for_and_one_task_tries_each_report() {
        let outbox = new_outbox();
        let path = in_outbox(&outbox);
        let (port, mut got) =
            fake_server(vec![(200, r#"{"id":"x"}"#), (200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let busy = Sending::begin(&path).unwrap();
        let http = reqwest::Client::new();
        watch_in(&http, &dsn, &path, short(), Some(&outbox));
        let since = note_of(&path).unwrap().since;
        try_later(&http, &dsn, &path, &short());
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            path.exists() && waiting(&path).exists(),
            "a send under way is not a refusal"
        );
        assert_eq!(note_of(&path).unwrap().since, since);
        // The person's SendReport meanwhile: the report waits and goes, not an error.
        let r = send_or_keep_in(&http, &dsn, &path, short(), Some(&outbox))
            .await
            .unwrap();
        assert_eq!(r["queued"], true);
        drop(busy);
        got.recv().await.expect("sent once the other send is over");
        gone(&path).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(got.try_recv().is_err(), "one task, one event");
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn an_event_that_is_in_is_not_posted_again() {
        let (dir, path) = made_with(&[]);
        let (port, mut got) = fake_server(vec![(500, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let r = send_once(&reqwest::Client::new(), &dsn, &path, &sleep(), REPORT, true)
            .await
            .unwrap();
        assert_eq!(r["event_id"], REPORT);
        assert!(
            got.try_recv().is_err(),
            "nothing POSTed: the zip went in the event already"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_that_may_still_go_keeps_the_report_waiting_for_its_event() {
        let outbox = new_outbox();
        std::fs::create_dir_all(&outbox).unwrap();
        let path = outbox.join("Luch-report-2026-01-02-0304.zip");
        std::fs::write(&path, b"PK\x03\x04 zip bytes").unwrap();
        let big = outbox.join("screen.mp4");
        std::fs::write(&big, vec![7u8; 300 * 1024]).unwrap();
        let c = check_file(&big, None).unwrap();
        let mut m = sample();
        m.attached.push(Attached {
            path: c.path,
            name: "screen.mp4".into(),
            bytes: c.bytes,
            mtime: c.mtime,
        });
        keep(&path, m);
        // The event goes in; the upload's connection drops, and then nobody answers.
        let (port, _got) = fake_server_with(vec![
            Answer::Reply(200, r#"{"id":"x"}"#, Vec::new()),
            Answer::Drop,
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        // luchd's own later try never comes in this test.
        let pause: Pause = Arc::new(|s| {
            if s >= RETRY_FIRST {
                Box::pin(std::future::pending())
            } else {
                Box::pin(async {})
            }
        });
        let r = send_or_keep_in(&reqwest::Client::new(), &dsn, &path, pause, Some(&outbox))
            .await
            .unwrap();
        assert_eq!(r["number"], number(REPORT), "the report is in");
        assert_eq!(r["later"], true);
        assert!(path.exists(), "the zip stays for the file to go");
        let note = note_of(&path).unwrap();
        assert_eq!(note.event, r["event_id"].as_str().unwrap());
        assert!(note.posted, "the event is in: not POSTed again");
        let on_disk: Value =
            serde_json::from_str(&std::fs::read_to_string(waiting(&path)).unwrap()).unwrap();
        assert_eq!(on_disk["event_in"], true);
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn a_report_sent_leaves_the_outbox_a_refused_one_waits_no_more_and_one_in_downloads_is_never_kept(
    ) {
        let outbox = new_outbox();
        let path = in_outbox(&outbox);
        let (port, _got) = fake_server(vec![(200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let r = send_or_keep_in(&reqwest::Client::new(), &dsn, &path, sleep(), Some(&outbox))
            .await
            .unwrap();
        assert_eq!(r["number"], number(REPORT));
        assert!(r.get("queued").is_none());
        assert!(!path.exists(), "in: nothing left in the cache");

        let path = in_outbox(&outbox);
        watch_in(
            &reqwest::Client::new(),
            &dsn,
            &path,
            Arc::new(|_| Box::pin(std::future::pending())),
            Some(&outbox),
        );
        let (port, _got) = fake_server(vec![(400, r#"{"detail":"bad"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let e = send_or_keep_in(&reqwest::Client::new(), &dsn, &path, sleep(), Some(&outbox))
            .await
            .unwrap_err();
        assert!(e.contains("HTTP 400"), "{e}");
        assert!(
            !waiting(&path).exists() && note_of(&path).is_none(),
            "refused: not tried again"
        );
        assert!(
            path.exists() && made(&path).is_some(),
            "kept for Send again"
        );

        // A file in Downloads with nobody to take it: an error, as before, not kept.
        let (dir, path) = made_with(&[]);
        let dsn = Dsn::parse("http://k@127.0.0.1:9/3").unwrap();
        let e = send_or_keep_in(&reqwest::Client::new(), &dsn, &path, sleep(), Some(&outbox))
            .await
            .unwrap_err();
        assert!(e.starts_with("cannot reach the developers' server"), "{e}");
        assert!(!waiting(&path).exists());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn a_waiting_report_survives_luchd_restarting() {
        let outbox = new_outbox();
        let path = in_outbox(&outbox);
        let mut m = sample();
        let file = outbox.join("voice.m4a");
        std::fs::write(&file, b"voice!").unwrap();
        let c = check_file(&file, None).unwrap();
        m.attached.push(Attached {
            path: c.path,
            name: "voice.m4a".into(),
            bytes: c.bytes,
            mtime: c.mtime,
        });
        let note = Note {
            since: unix(SystemTime::now()),
            event: new_report_id(),
            posted: false,
        };
        let (back, n) =
            Made::from_json(&serde_json::from_str(&m.to_json(&note).to_string()).unwrap()).unwrap();
        assert_eq!(n, note);
        assert_eq!(back.attached, m.attached);
        assert_eq!(
            (back.texts, back.report, back.models),
            (m.texts.clone(), m.report.clone(), m.models.clone())
        );
        std::fs::write(waiting(&path), m.to_json(&note).to_string()).unwrap();
        // A new luchd knows nothing of it.
        MADE.lock().unwrap().as_mut().unwrap().remove(&path);
        let stale = outbox.join("Luch-report-2026-01-01-0000.zip");
        std::fs::write(&stale, b"PK").unwrap();
        let unread = outbox.join("Luch-report-2026-01-01-0001.zip");
        std::fs::write(&unread, b"PK").unwrap();
        std::fs::write(waiting(&unread), b"{not a note").unwrap();

        let (port, mut got) = fake_server(vec![(200, r#"{"id":"x"}"#)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        resume_in(&reqwest::Client::new(), &dsn, Some(&outbox), pause);
        assert!(!stale.exists(), "a send's leftover goes");
        assert!(
            unread.exists() && waiting(&unread).exists(),
            "a note it cannot read is kept, not its report lost"
        );
        let g = got.recv().await.expect("sent after the restart");
        let e = the_event(&g);
        assert_eq!(
            e["event_id"],
            note.event.as_str(),
            "as the event it was before"
        );
        assert!(String::from_utf8_lossy(&g.body).contains(REPORT));
        gone(&path).await;
        let _ = std::fs::remove_dir_all(outbox);
    }

    #[tokio::test]
    async fn a_refused_event_is_not_sent() {
        let (dir, path) = made_with(&[]);
        let (port, _got) = fake_server(vec![(429, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let refused = send(&reqwest::Client::new(), &dsn, &path)
            .await
            .unwrap_err();
        assert!(
            refused.starts_with("the developers' server takes no more reports"),
            "{refused}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_files_in_the_event_leave_less_room_for_the_logs() {
        let mut m = sample();
        m.texts = vec![("computer/luchd.log".into(), "x".repeat(EACH))];
        let e = event(&m, "0123456789abcdef0123456789abcdef", 0, TOTAL - 1000);
        let left = TOTAL - (TOTAL - 1000) - m.what.trim().len();
        assert_eq!(
            e["extra"]["computer/luchd.log"].as_str().unwrap().len(),
            left
        );
    }

    /// Over CHECK_OVER: asked about first.
    const BIG: usize = 1_100_000;

    fn lines(got: &mut tokio::sync::mpsc::UnboundedReceiver<Got>) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(g) = got.try_recv() {
            out.push(g.line);
        }
        out
    }

    #[tokio::test]
    async fn a_big_file_is_asked_about_first_and_waits_for_the_event() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG])]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (403, r#"{"error":"event_unknown"}"#),
            (204, ""),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(*took.lock().unwrap(), [5]);
        assert_eq!(r["files"][0]["sent"], true);
        let id = r["event_id"].as_str().unwrap();
        assert_eq!(
            lines(&mut got)[1..],
            [
                format!("OPTIONS /luch-files/{id}/a.mp4?size={BIG} HTTP/1.1"),
                format!("OPTIONS /luch-files/{id}/a.mp4?size={BIG} HTTP/1.1"),
                format!("PUT /luch-files/{id}/a.mp4 HTTP/1.1"),
            ]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_big_file_already_there_is_not_sent_again() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG])]);
        let sha = sha256(&dir.join("a.mp4"));
        let same: &'static str =
            Box::leak(format!(r#"{{"error":"exists","sha256":"{sha}"}}"#).into_boxed_str());
        let (port, mut got) = fake_server(vec![(200, "{}"), (409, same)]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["files"][0]["sent"], true);
        let l = lines(&mut got);
        assert_eq!(l.len(), 2, "{l:?}");
        assert!(l[1].starts_with("OPTIONS "));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_older_luch_files_without_the_check_takes_the_put() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG]), ("b.mp4", vec![8; 300_000])]);
        let (port, mut got) =
            fake_server(vec![(200, "{}"), (405, ""), (201, "{}"), (201, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert!(took.lock().unwrap().is_empty());
        assert_eq!(r["not_sent"], json!([]));
        let l = lines(&mut got);
        assert!(
            l[1].starts_with("OPTIONS ") && l[2].starts_with("PUT "),
            "{l:?}"
        );
        assert!(
            l[3].starts_with("PUT "),
            "a file of 1 MiB or less is not asked about: {l:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn any_2xx_to_the_question_goes_on_to_the_put() {
        // A proxy answering OPTIONS itself (200) is not luch-files saying the file is there.
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG])]);
        let (port, mut got) = fake_server(vec![(200, "{}"), (200, ""), (201, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, _) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["files"][0]["sent"], true);
        let l = lines(&mut got);
        assert!(
            l.len() == 3 && l[1].starts_with("OPTIONS ") && l[2].starts_with("PUT "),
            "{l:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_service_without_the_question_is_not_asked_again_in_that_report() {
        // 501 to the first big file: neither its retry nor the next big file asks.
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG]), ("b.mp4", vec![8; BIG])]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (501, ""),
            (503, r#"{"error":"busy"}"#),
            (400, r#"{"error":"incomplete"}"#),
            (201, "{}"),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["not_sent"], json!([]), "{r}");
        assert_eq!(*took.lock().unwrap(), [2, 4]);
        let l = lines(&mut got);
        let verbs: Vec<&str> = l[1..]
            .iter()
            .map(|l| l.split(' ').next().unwrap())
            .collect();
        assert_eq!(verbs, ["OPTIONS", "PUT", "PUT", "PUT", "PUT"], "{l:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_put_told_to_wait_is_sent_again_without_a_new_question() {
        // 429 and 503 to the PUT: straight to the PUT; a cut-short PUT (400 incomplete): asked again.
        let (dir, path) = made_with(&[("a.mp4", vec![7; BIG])]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (204, ""),
            (429, r#"{"error":"rate"}"#),
            (503, r#"{"error":"busy"}"#),
            (400, r#"{"error":"incomplete"}"#),
            (204, ""),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["files"][0]["sent"], true, "{r}");
        assert_eq!(*took.lock().unwrap(), [2, 4, 8]);
        let l = lines(&mut got);
        let verbs: Vec<&str> = l[1..]
            .iter()
            .map(|l| l.split(' ').next().unwrap())
            .collect();
        assert_eq!(
            verbs,
            ["OPTIONS", "PUT", "PUT", "PUT", "OPTIONS", "PUT"],
            "{l:?}"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_small_file_is_never_asked_about_even_after_a_retry() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 400_000])]);
        let (port, mut got) = fake_server(vec![
            (200, "{}"),
            (403, r#"{"error":"event_unknown"}"#),
            (400, r#"{"error":"incomplete"}"#),
            (201, "{}"),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["files"][0]["sent"], true, "{r}");
        assert_eq!(*took.lock().unwrap(), [5, 4]);
        let l = lines(&mut got);
        assert!(l[1..].iter().all(|l| l.starts_with("PUT ")), "{l:?}");
        assert_eq!(l.len(), 4);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_report_being_sent_is_not_sent_again_meanwhile() {
        let (dir, path) = made_with(&[]);
        let dsn = Dsn::parse("http://k@127.0.0.1:9/3").unwrap();
        let held = Sending::begin(&path).unwrap();
        let e = send(&reqwest::Client::new(), &dsn, &path)
            .await
            .unwrap_err();
        assert!(e.contains("is being sent already"), "{e}");
        drop(held);
        assert!(
            Sending::begin(&path).is_ok(),
            "free again once that send ends"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_changed_or_gone_since_the_report_was_made_is_not_sent() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 400_000]), ("b.txt", b"note".to_vec())]);
        std::fs::write(dir.join("a.mp4"), vec![7; 400_001]).unwrap();
        std::fs::remove_file(dir.join("b.txt")).unwrap();
        let (port, mut got) = fake_server(vec![(200, "{}")]).await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(r["not_sent"], json!(["a.mp4", "b.txt"]));
        assert_eq!(r["files"][0]["way"], "left_out");
        assert!(
            r["files"][0]["error"].as_str().unwrap().contains("changed"),
            "{r}"
        );
        assert!(
            r["files"][1]["error"]
                .as_str()
                .unwrap()
                .starts_with("cannot read it"),
            "{r}"
        );
        assert_eq!(r["files"][2]["sent"], true, "the zip");
        got.recv().await.unwrap();
        assert!(got.try_recv().is_err(), "no upload tried");
        assert!(took.lock().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_opened_fails_at_once_without_retries() {
        let (pause, took) = pauses();
        let e = upload(
            &reqwest::Client::new(),
            "http://127.0.0.1:9/luch-files/e/a.mp4",
            Path::new("/nonexistent/a.mp4"),
            10,
            &pause,
            &mut false,
        )
        .await
        .unwrap_err();
        assert!(e.0.starts_with("cannot read it"), "{}", e.0);
        assert!(!e.1);
        assert!(took.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_upload_that_stalls_is_tried_again() {
        let (dir, path) = made_with(&[("a.mp4", vec![7; 300_000])]);
        let (port, _got) = fake_server_with(vec![
            Answer::Reply(200, "{}", vec![]),
            Answer::Silent,
            Answer::Reply(201, "{}", vec![]),
        ])
        .await;
        let dsn = Dsn::parse(&format!("http://k@127.0.0.1:{port}/3")).unwrap();
        let (pause, took) = pauses();
        let r = send_with(&reqwest::Client::new(), &dsn, &path, &pause)
            .await
            .unwrap();
        assert_eq!(
            *took.lock().unwrap(),
            [2],
            "no answer within the stall time is a network error"
        );
        assert_eq!(r["files"][0]["sent"], true);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn only_plain_files_outside_hidden_and_secret_folders_may_be_attached() {
        let base = std::env::temp_dir()
            .canonicalize()
            .unwrap()
            .join(format!("luch-attach-{}", uuid::Uuid::new_v4()));
        let home = base.join("home");
        for d in [
            "home/.ssh",
            "home/.config/luch",
            "home/.local/share/keyrings",
            "home/Videos",
            "home/.hidden",
        ] {
            std::fs::create_dir_all(base.join(d)).unwrap();
        }
        let write = |p: &str, b: &[u8]| {
            std::fs::write(base.join(p), b).unwrap();
            base.join(p)
        };
        let ok = write("home/Videos/a.mp4", b"video");
        let c = check_file(&ok, Some(&home)).unwrap();
        assert_eq!((c.path.clone(), c.bytes), (ok.clone(), 5));
        assert!(c.mtime.is_some());
        let refused = |p: &Path| check_file(p, Some(&home)).unwrap_err();
        assert!(refused(&write("home/Videos/empty.mp4", b"")).contains("empty"));
        assert!(refused(&write("home/.ssh/id_ed25519", b"key")).contains("not attached"));
        assert!(refused(&write("home/.config/luch/x.txt", b"x")).contains("not attached"));
        assert!(refused(&write("home/.local/share/keyrings/k", b"x")).contains("not attached"));
        assert!(refused(&write("home/.hidden/a.png", b"x")).contains("not attached"));
        assert!(refused(&write("home/Videos/.a.png", b"x")).contains("not attached"));
        assert!(refused(&base.join("home/Videos")).contains("not a file"));
        assert!(refused(Path::new("Videos/a.mp4")).contains("not a file"));
        assert!(refused(&base.join("home/Videos/none.mp4")).contains("not a file"));
        // A link, or a folder that is a link into a hidden one.
        std::os::unix::fs::symlink(
            base.join("home/.ssh/id_ed25519"),
            base.join("home/Videos/key.mp4"),
        )
        .unwrap();
        assert!(refused(&base.join("home/Videos/key.mp4")).contains("not a file"));
        std::os::unix::fs::symlink(base.join("home/.ssh"), base.join("home/Videos/keys")).unwrap();
        assert!(refused(&base.join("home/Videos/keys/id_ed25519")).contains("not attached"));
        let _ = std::fs::remove_dir_all(base);
    }

    #[tokio::test]
    async fn only_a_report_luchd_made_is_sent() {
        let dsn = Dsn::parse("http://k@127.0.0.1:9/3").unwrap();
        let e = send(&reqwest::Client::new(), &dsn, Path::new("/etc/passwd"))
            .await
            .unwrap_err();
        assert!(e.contains("not a report luchd made"), "{e}");
    }
}
