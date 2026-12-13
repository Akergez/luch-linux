//! Automatic crash and error reports: what went wrong in a Luch program reaches the developers' GlitchTip (a
//! Sentry-compatible server) by itself, as one small event. A panic on any thread is written to a spool directory
//! before the process goes and sent from there (right away when the process lives on, else on the next start); a
//! failure the program survives but that ends a session or a feature (`error`) goes the same way.
//!
//! What an event holds: the program and its version, the kind (panic or error), the part that failed, the message,
//! the function names and source lines of the stack, the thread's name, the OS, its version and the CPU
//! architecture; an anonymous id of this computer's Luch (random, made once: its reports group together), what the
//! program says of its setup (`tag`, `extra`: the desktop, the GPU, the path a show took) and its own last log lines
//! (`set_log`, at most `LOG_BYTES`). Never the user's or the computer's name, home directories, IP or MAC addresses,
//! e-mail addresses or the names of the devices it talked to (`Scrub`, `private`), in any of it. One event per kind
//! of failure an hour and 30 a day per computer at most.
//!
//! Only in a build given a DSN (`LUCH_REPORT_DSN`, the same as "Send to the developers"); the person turns it off
//! with `set_enabled(false)` (~/.config/luch/auto-reports: `off`). Reporting never blocks and never fails the program.

use std::collections::hash_map::RandomState;
use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Map, Value};

/// Luch's own report project (luch-parity spec/report_send.json): where a build given no DSN sends, as environment
/// `dev`, so that local and development builds report too and their events are told apart. A Sentry DSN is a
/// write-only key that every build carries anyway.
pub const FALLBACK_DSN: &str = "https://7aa3cb49763641b895d881468fe74084@glitch.toxblh.ru/1";

/// The DSN and environment of a build given `given` (`LUCH_REPORT_DSN` when it was built): a release's CI passes
/// its secret (`production`); none or an empty one (a fork's CI, a local build) falls back to Luch's own (`dev`).
const fn built(given: Option<&'static str>) -> (&'static str, &'static str) {
    match given {
        Some(d) if !d.is_empty() => (d, "production"),
        _ => (FALLBACK_DSN, "dev"),
    }
}

/// The DSN this build sends to. `LUCH_REPORT_DSN` at run time overrides it (empty: off, as tests run).
const BUILT: (&str, &str) = built(option_env!("LUCH_REPORT_DSN"));
const BUILT_DSN: &str = BUILT.0;

/// `production` for a build given its DSN when built, `dev` for one that fell back to Luch's own: every event says.
pub fn environment() -> &'static str {
    BUILT.1
}
/// In the config directory: `off` turns automatic reports off.
pub const SWITCH: &str = "auto-reports";
/// In the config directory: reports not sent yet, and when each kind was last sent (`sent/`).
const SPOOL: &str = "crashes";
/// The same failure at most once in this long, and this many failures a day.
const PER_SIGNATURE: u64 = 3600;
const PER_DAY: usize = 30;
/// Reports waiting at most (the oldest go first), and for this long at most.
const PENDING: usize = 20;
const MAX_AGE: u64 = 7 * 86_400;
/// A report another process took for sending and did not finish is sent again after this long.
const STALE_CLAIM: u64 = 120;
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_FRAMES: usize = 40;
const MAX_TEXT: usize = 2000;

// ---------- the DSN ----------

/// Where a DSN says events go.
#[derive(Debug, PartialEq, Clone)]
pub struct Dsn {
    pub key: String,
    /// `<scheme>://<host>/<path>/api/<project>/envelope/`.
    pub url: String,
}

impl Dsn {
    /// `https://<public_key>@<host>[:port][/path]/<project_id>`.
    pub fn parse(dsn: &str) -> Result<Dsn, String> {
        let bad = || format!("not a DSN: {dsn}");
        let (scheme, rest) = dsn.trim().split_once("://").ok_or_else(bad)?;
        if scheme != "https" && scheme != "http" {
            return Err(bad());
        }
        let (key, rest) = rest.split_once('@').ok_or_else(bad)?;
        // A secret after the key (key:secret) is the old form; the key alone authenticates.
        let key = key.split(':').next().unwrap_or("");
        let (host, path) = rest.split_once('/').ok_or_else(bad)?;
        let path = path.trim_end_matches('/');
        let (prefix, project) = match path.rsplit_once('/') {
            Some((p, id)) => (format!("/{p}"), id),
            None => (String::new(), path),
        };
        if key.is_empty()
            || host.is_empty()
            || project.is_empty()
            || !project.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(bad());
        }
        Ok(Dsn {
            key: key.to_string(),
            url: format!("{scheme}://{host}{prefix}/api/{project}/envelope/"),
        })
    }

    /// The `X-Sentry-Auth` header's value for a client `prog/version`.
    pub fn auth(&self, client: &str) -> String {
        format!(
            "Sentry sentry_version=7, sentry_key={}, sentry_client={client}",
            self.key
        )
    }
}

/// The DSN to send to: `LUCH_REPORT_DSN` when set, else the build's; None when sending is off.
pub fn dsn() -> Option<Dsn> {
    let d = std::env::var("LUCH_REPORT_DSN").unwrap_or_else(|_| BUILT_DSN.to_string());
    if d.trim().is_empty() {
        return None;
    }
    Dsn::parse(&d)
        .map_err(|e| eprintln!("[luch] report: {e}"))
        .ok()
}

/// A Sentry envelope: the header line, then each item's header (with its payload's `length`) and payload.
pub fn envelope(header: &Value, items: &[(Value, &[u8])]) -> Vec<u8> {
    let mut out = header.to_string().into_bytes();
    out.push(b'\n');
    for (h, payload) in items {
        let mut h = h.clone();
        h["length"] = json!(payload.len());
        out.extend(h.to_string().as_bytes());
        out.push(b'\n');
        out.extend(*payload);
        out.push(b'\n');
    }
    out
}

/// `2026-01-02T03:04:05Z` for a unix time.
pub fn utc(secs: u64) -> String {
    let (days, s) = ((secs / 86400) as i64, secs % 86400);
    // Days to a civil date (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s / 60 % 60,
        s % 60
    )
}

// ---------- the switch ----------

/// ~/.config/luch (Windows: %APPDATA%\Luch), not created here.
pub fn config_dir() -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("APPDATA").map(|d| PathBuf::from(d).join("Luch"));
    }
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| Path::new(&h).join(".config")))
        .map(|d| d.join("luch"))
}

/// Whether automatic reports are on in the config directory `dir` (on unless turned off).
fn enabled_in(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(SWITCH)).map_or(true, |s| s.trim() != "off")
}

/// Whether automatic reports are on (they are unless the person turned them off). They go anywhere only with a
/// DSN: `available`.
pub fn enabled() -> bool {
    config_dir().is_none_or(|d| enabled_in(&d))
}

/// Whether this build (or `LUCH_REPORT_DSN`) has somewhere to send reports to.
pub fn available() -> bool {
    dsn().is_some()
}

/// Turns automatic reports on or off for every Luch program of this user; off also drops the reports waiting.
pub fn set_enabled(on: bool) -> io::Result<()> {
    let dir = config_dir().ok_or_else(|| io::Error::other("no config directory"))?;
    set_enabled_in(&dir, on)
}

fn set_enabled_in(dir: &Path, on: bool) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::write(dir.join(SWITCH), if on { "on\n" } else { "off\n" })?;
    if !on {
        for f in pending(&dir.join(SPOOL)) {
            let _ = std::fs::remove_file(f);
        }
    }
    Ok(())
}

// ---------- scrubbing ----------

/// Takes out of a text what could tell who or where: the user's and the computer's names, home directories,
/// e-mail, IP and MAC addresses.
#[derive(Default, Clone)]
pub struct Scrub {
    home: Option<String>,
    /// (word, stand-in), longest first.
    names: Vec<(String, &'static str)>,
}

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `hay` with every whole-word `needle` (ASCII case aside) replaced.
fn replace_word(hay: &str, needle: &str, with: &str) -> String {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    let mut out = String::with_capacity(hay.len());
    let (mut i, mut last) = (0, 0);
    while i + n.len() <= h.len() {
        // Bytes outside ASCII only match themselves, so a match ends on a character boundary too.
        if hay.is_char_boundary(i)
            && h[i..i + n.len()].eq_ignore_ascii_case(n)
            && !hay[..i].chars().next_back().is_some_and(word_char)
            && !hay[i + n.len()..].chars().next().is_some_and(word_char)
        {
            out.push_str(&hay[last..i]);
            out.push_str(with);
            i += n.len();
            last = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&hay[last..]);
    out
}

/// `s` with each longest run of `in_run` characters that is not part of a word put through `f` (None: kept).
fn runs(s: &str, in_run: impl Fn(char) -> bool, f: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev: Option<char> = None;
    let mut chars = s.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if !in_run(c) {
            out.push(c);
            prev = Some(c);
            continue;
        }
        let mut end = i + c.len_utf8();
        while let Some(&(j, d)) = chars.peek() {
            if !in_run(d) {
                break;
            }
            end = j + d.len_utf8();
            chars.next();
        }
        let run = &s[i..end];
        let alone = !prev.is_some_and(word_char) && !s[end..].chars().next().is_some_and(word_char);
        match alone.then(|| f(run)).flatten() {
            Some(r) => out.push_str(&r),
            None => out.push_str(run),
        }
        prev = run.chars().next_back();
    }
    out
}

fn mac(run: &str) -> Option<String> {
    let core = run.trim_end_matches([':', '-']);
    let b = core.as_bytes();
    let sep = *b.get(2)?;
    let shaped = b.len() == 17
        && (sep == b':' || sep == b'-')
        && (0..17).all(|i| {
            if i % 3 == 2 {
                b[i] == sep
            } else {
                b[i].is_ascii_hexdigit()
            }
        });
    shaped.then(|| format!("<mac>{}", &run[core.len()..]))
}

/// Not anyone's: loopback and "any".
fn harmless(ip: IpAddr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

fn ipv4(run: &str) -> Option<String> {
    let core = run.trim_end_matches('.');
    let ip: Ipv4Addr = core.parse().ok()?;
    (!harmless(ip.into())).then(|| format!("<ip>{}", &run[core.len()..]))
}

fn ipv6(run: &str) -> Option<String> {
    // A digit too: words of hex letters around "::" are Rust paths (a::b), not addresses.
    if (!run.contains("::") && run.matches(':').count() < 7)
        || !run.bytes().any(|b| b.is_ascii_digit())
    {
        return None;
    }
    // An address followed by a colon or a full stop: the address without them.
    let (core, ip) = [run, run.trim_end_matches(['.', ':'])]
        .into_iter()
        .find_map(|c| Some((c, c.parse::<Ipv6Addr>().ok()?)))?;
    (!harmless(ip.into())).then(|| format!("<ip>{}", &run[core.len()..]))
}

fn email(run: &str) -> Option<String> {
    let (user, domain) = run.split_once('@')?;
    (!user.is_empty() && domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.'))
        .then(|| "<email>".to_string())
}

/// `/home/<name>`, `/Users/<name>`, `C:\Users\<name>` (any case and slash): the name replaced.
fn homes(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut last = 0;
    let mut i = 0;
    while i < s.len() {
        let at = ["/home/", "/users/", "\\users\\"]
            .iter()
            .find(|p| lower[i..].starts_with(*p));
        match at {
            Some(p) => {
                let name_at = i + p.len();
                // Windows names may have spaces; a path with slashes ends at one.
                let ends: &[char] = if p.starts_with('\\') {
                    &['\\', '/', '\'', '"', ':', ')', '\n']
                } else {
                    &['/', '\\', ' ', '\'', '"', ':', ')', '\n']
                };
                let end = s[name_at..].find(ends).map_or(s.len(), |e| name_at + e);
                if end > name_at && &s[name_at..end] != "<user>" {
                    out.push_str(&s[last..name_at]);
                    out.push_str("<user>");
                    last = end;
                }
                i = end.max(name_at);
            }
            None => i += s[i..].chars().next().map_or(1, char::len_utf8),
        }
    }
    out.push_str(&s[last..]);
    out
}

impl Scrub {
    /// For this computer: its user's home, the user's name and the computer's name.
    pub fn here() -> Scrub {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        let home = env(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let mut users = vec![env("USER"), env("LOGNAME"), env("USERNAME")];
        users.push(home.as_deref().and_then(|h| {
            Path::new(h)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
        }));
        let hosts = [
            env("HOSTNAME"),
            env("COMPUTERNAME"),
            std::fs::read_to_string("/proc/sys/kernel/hostname")
                .ok()
                .map(|s| s.trim().to_string()),
            std::fs::read_to_string("/etc/hostname")
                .ok()
                .map(|s| s.trim().to_string()),
        ];
        Scrub::new(
            home.as_deref(),
            &users.into_iter().flatten().collect::<Vec<_>>(),
            &hosts.into_iter().flatten().collect::<Vec<_>>(),
        )
    }

    pub fn new(home: Option<&str>, users: &[String], hosts: &[String]) -> Scrub {
        let mut s = Scrub {
            home: home
                .map(|h| h.trim_end_matches(['/', '\\']).to_string())
                .filter(|h| h.len() > 1),
            names: Vec::new(),
        };
        s.add(users, "<user>");
        s.add(hosts, "<host>");
        s
    }

    /// Also takes out `words` (the names of devices), as `with`.
    pub fn add(&mut self, words: &[String], with: &'static str) {
        for n in words {
            let n = n.trim();
            // Short or common words would take ordinary words with them.
            let common = [
                "root",
                "user",
                "admin",
                "localhost",
                "linux",
                "windows",
                "luch",
            ];
            if n.chars().count() >= 3
                && !common.contains(&n.to_lowercase().as_str())
                && !self.names.iter().any(|(m, _)| m.eq_ignore_ascii_case(n))
            {
                self.names.push((n.to_string(), with));
            }
        }
        self.names.sort_by_key(|(n, _)| std::cmp::Reverse(n.len()));
    }

    pub fn text(&self, s: &str) -> String {
        let mut out = match &self.home {
            Some(h) => s.replace(h.as_str(), "~"),
            None => s.to_string(),
        };
        out = homes(&out);
        for (w, with) in &self.names {
            out = replace_word(&out, w, with);
        }
        let out = runs(
            &out,
            |c| c.is_alphanumeric() || "._%+-@".contains(c),
            |r| r.contains('@').then(|| email(r)).flatten(),
        );
        let out = runs(&out, |c| c.is_ascii_hexdigit() || c == ':' || c == '-', mac);
        let out = runs(&out, |c| c.is_ascii_digit() || c == '.', ipv4);
        runs(
            &out,
            |c| c.is_ascii_hexdigit() || c == ':' || c == '.',
            ipv6,
        )
    }
}

// ---------- what a report is ----------

/// One function of a stack, innermost first as a backtrace prints it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub function: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

/// The frames of a `std::backtrace::Backtrace` as text, without the panic machinery above the code that panicked and
/// the thread's start below it.
pub fn frames(backtrace: &str) -> Vec<Frame> {
    let mut all: Vec<Frame> = Vec::new();
    for line in backtrace.lines() {
        let t = line.trim_start();
        if let Some(at) = t.strip_prefix("at ") {
            if let Some(f) = all.last_mut() {
                let mut parts = at.rsplitn(3, ':');
                let (col, line, file) = (parts.next(), parts.next(), parts.next());
                match (file, line.and_then(|l| l.parse().ok()), col) {
                    (Some(file), Some(n), _) => {
                        f.file = Some(file.to_string());
                        f.line = Some(n);
                    }
                    _ => f.file = Some(at.to_string()),
                }
            }
        } else if let Some((n, name)) = t.split_once(": ") {
            if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) {
                all.push(Frame {
                    function: unhash(name.trim()).to_string(),
                    file: None,
                    line: None,
                });
            }
        }
    }
    // A frame of a stripped binary says nothing.
    all.retain(|f| f.function != "<unknown>" || f.file.is_some());
    // Above the code that panicked: taking the backtrace, the hook, the panic itself. Everything up to the first
    // other frame (lower down, std::panicking::try is the thread's or the task's own catch_unwind).
    let machinery = |f: &Frame| {
        let n = f.function.trim_start_matches('<');
        [
            "std::panicking::",
            "core::panicking::",
            "rust_begin_unwind",
            "__rustc::rust_begin_unwind",
            "std::rt::begin_panic",
            "std::sys::backtrace::__rust_end_short_backtrace",
            "std::backtrace::",
            "std::backtrace_rs::",
            "core::result::unwrap_failed",
            "core::option::unwrap_failed",
            "core::option::expect_failed",
            "luch_proto::crash::",
            "luch_win::crash::",
        ]
        .iter()
        .any(|p| n.starts_with(p))
            // The boxed hook being called: `<Box<dyn Fn(&PanicHookInfo)> as Fn<…>>::call`.
            || (n.starts_with("alloc::boxed::Box<") && n.contains("PanicHookInfo"))
    };
    // The panic itself: the last of its frames above the thread's start is where the panicking code begins. Found
    // first, as release builds on Windows can name a frame of the hook after something else (folded code:
    // `core::ptr::drop_glue<…>`), which the walk below would take for the code that panicked.
    let panic = |f: &Frame| {
        let n = f.function.trim_start_matches('<');
        [
            "core::panicking::",
            "rust_begin_unwind",
            "__rustc::rust_begin_unwind",
            "std::rt::begin_panic",
            "std::panicking::begin_panic",
            "std::panicking::panic_handler",
            "std::panicking::rust_panic_with_hook",
            "std::panicking::panic_with_hook",
            "std::panicking::panic_fmt",
            "std::sys::backtrace::__rust_end_short_backtrace",
            "core::result::unwrap_failed",
            "core::option::unwrap_failed",
            "core::option::expect_failed",
        ]
        .iter()
        .any(|p| n.starts_with(p))
    };
    let base = all
        .iter()
        .position(|f| f.function.contains("__rust_begin_short_backtrace"))
        .unwrap_or(all.len());
    let after_panic = all[..base].iter().rposition(panic).map_or(0, |i| i + 1);
    let start = after_panic
        + all[after_panic..]
            .iter()
            .position(|f| !machinery(f))
            .unwrap_or(all.len() - after_panic);
    let mut out: Vec<Frame> = all.drain(start..).collect();
    if let Some(end) = out
        .iter()
        .position(|f| f.function.contains("__rust_begin_short_backtrace"))
    {
        out.truncate(end);
    }
    out.truncate(MAX_FRAMES);
    out
}

/// A symbol without its hash (`luchd::main::h0123456789abcdef`).
fn unhash(name: &str) -> &str {
    match name.rsplit_once("::h") {
        Some((head, h)) if h.len() == 16 && h.bytes().all(|b| b.is_ascii_hexdigit()) => head,
        _ => name,
    }
}

/// Ours, not the standard library's or a dependency's.
fn in_app(function: &str) -> bool {
    function.trim_start_matches('<').starts_with("luch")
}

/// A source path as short as it can be: from the crate on for a dependency, the library for the standard one.
fn short_path(file: &str) -> String {
    let f = file.replace('\\', "/");
    if let Some(i) = f.find("/registry/src/") {
        let rest = &f[i + "/registry/src/".len()..];
        return rest.split_once('/').map_or(rest, |(_, r)| r).to_string();
    }
    if let Some(i) = f.find("/library/") {
        if f.starts_with("/rustc/") || f.contains("/rustlib/") {
            return f[i + 1..].to_string();
        }
    }
    file.to_string()
}

/// A text cut to `MAX_TEXT` bytes on a character boundary.
fn cut(s: &str) -> String {
    if s.len() <= MAX_TEXT {
        return s.to_string();
    }
    let mut i = MAX_TEXT;
    while !s.is_char_boundary(i) {
        i -= 1;
    }
    format!("{}…", &s[..i])
}

/// `message` with GStreamer's elements by their factory's name where GStreamer names one: GStreamer names each
/// element it makes after its factory with a number counted on through the process (vapostproc7, pipeline0,
/// queue2-3), so the same failure would read differently on each try (GlitchTip 149-193). Only the names GStreamer's
/// own words put in place lose the number: both ends of "could not link A to B", the A of "A can't handle caps", and
/// the name after a debug path's `GstType:`. Every other word stays as written.
pub fn element_names(message: &str) -> String {
    let name_char = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    // The byte ranges of the names in place.
    let mut names: Vec<(usize, usize)> = Vec::new();
    let word_after = |at: usize| {
        at + message[at..]
            .find(|c| !name_char(c))
            .unwrap_or(message.len() - at)
    };
    let word_before = |end: usize| message[..end].rfind(|c| !name_char(c)).map_or(0, |i| i + 1);
    for (i, _) in message.match_indices("could not link ") {
        let a = i + "could not link ".len();
        let a_end = word_after(a);
        names.push((a, a_end));
        if let Some(b) = message[a_end..].strip_prefix(" to ").map(|_| a_end + 4) {
            names.push((b, word_after(b)));
        }
    }
    for (i, _) in message.match_indices(" can't handle caps") {
        names.push((word_before(i), i));
    }
    for (i, _) in message.match_indices("Gst") {
        let ty = i + message[i..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(message.len() - i);
        if message[ty..].starts_with(':') && word_before(i) == i {
            names.push((ty + 1, word_after(ty + 1)));
        }
    }
    names.sort();
    names.dedup();
    let mut out = String::with_capacity(message.len());
    let mut last = 0;
    for (a, b) in names {
        if a < last || a >= b {
            continue;
        }
        let name = &message[a..b];
        let stem = name.trim_end_matches(|c: char| c.is_ascii_digit());
        // A factory whose name ends in a digit (queue2) gets a dash before the number: queue2-3.
        let stem = if stem.len() < name.len() {
            stem.strip_suffix('-').unwrap_or(stem)
        } else {
            name
        };
        out.push_str(&message[last..a]);
        out.push_str(if stem.is_empty() { name } else { stem });
        last = b;
    }
    out.push_str(&message[last..]);
    out
}

/// A report's message as it is sent: private words scrubbed first (whole, numbers and all), then GStreamer's elements
/// by their factory's name (`element_names`), cut to its length.
fn reported_message(sc: &Scrub, message: &str) -> String {
    cut(&element_names(&sc.text(message.trim())))
}

/// The words of a message that change from one time to the next (numbers, hex) as `#`.
fn shape(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let mut word = String::new();
    let flush = |w: &mut String, out: &mut String| {
        let varies = w.bytes().any(|b| b.is_ascii_digit())
            && w.bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b'x' || b == b'X');
        out.push_str(if varies { "#" } else { w.as_str() });
        w.clear();
    };
    for c in message.chars() {
        if c.is_alphanumeric() {
            word.push(c);
        } else {
            flush(&mut word, &mut out);
            out.push(c);
        }
    }
    flush(&mut word, &mut out);
    out
}

/// What tells two failures apart: the kind, the part, the message without its numbers, the first three functions
/// of ours (any three when none is ours) or, with no stack, where it panicked.
pub fn signature(
    kind: &str,
    component: &str,
    message: &str,
    frames: &[Frame],
    location: Option<&str>,
) -> String {
    let ours: Vec<&str> = frames
        .iter()
        .filter(|f| in_app(&f.function))
        .map(|f| f.function.as_str())
        .take(3)
        .collect();
    let top: Vec<&str> = if ours.is_empty() {
        frames.iter().map(|f| f.function.as_str()).take(3).collect()
    } else {
        ours
    };
    let place = if top.is_empty() {
        location
            .map(|l| l.rsplit_once(':').map_or(l, |(f, _)| f))
            .unwrap_or("")
            .to_string()
    } else {
        top.join(" < ")
    };
    format!("{kind}|{component}|{}|{place}", shape(message.trim()))
}

/// What this computer runs, as an event says it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct System {
    /// "Fedora Linux", "Windows".
    pub os: String,
    /// "41", "11 24H2 (26100)".
    pub version: String,
    pub kernel: String,
    pub arch: String,
}

impl System {
    pub fn here() -> System {
        let mut s = System {
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            ..System::default()
        };
        if let Ok(release) = std::fs::read_to_string("/etc/os-release") {
            let get = |k: &str| {
                release.lines().find_map(|l| {
                    l.strip_prefix(k)
                        .and_then(|v| v.strip_prefix('='))
                        .map(|v| v.trim().trim_matches('"').to_string())
                })
            };
            if let Some(name) = get("NAME") {
                s.os = name;
            }
            s.version = get("VERSION_ID").unwrap_or_default();
        }
        s.kernel = std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|k| k.trim().to_string())
            .unwrap_or_default();
        s
    }
}

/// A report as the spool keeps it: everything the event needs, already scrubbed.
pub struct Record {
    pub kind: &'static str,
    pub component: String,
    pub message: String,
    pub location: Option<String>,
    pub frames: Vec<Frame>,
    pub thread: String,
    /// What the program said of itself, scrubbed; its log cut to its last `LOG_BYTES`.
    pub context: Context,
}

/// The JSON a spool file holds.
fn spool_json(app: &App, r: &Record, time: u64) -> Value {
    let mut v = json!({
        "v": 1,
        "kind": r.kind,
        "prog": app.prog,
        "version": app.version,
        "component": r.component,
        "message": r.message,
        "location": r.location,
        "thread": r.thread,
        "frames": r.frames.iter().map(|f| json!({"function": f.function, "file": f.file, "line": f.line}))
            .collect::<Vec<_>>(),
        "time": time,
        "signature": signature(r.kind, &r.component, &r.message, &r.frames, r.location.as_deref()),
        "os": app.system.os,
        "os_version": app.system.version,
        "kernel": app.system.kernel,
        "arch": app.system.arch,
        "install": app.install,
    });
    let pairs = |p: &[(String, String)]| {
        Value::Object(
            p.iter()
                .map(|(k, x)| (k.clone(), json!(x)))
                .collect::<Map<String, Value>>(),
        )
    };
    if !r.context.tags.is_empty() {
        v["tags"] = pairs(&r.context.tags);
    }
    if !r.context.extra.is_empty() {
        v["extra"] = pairs(&r.context.extra);
    }
    if !r.context.log.is_empty() {
        v["log"] = json!(r.context.log);
    }
    v
}

/// The log in an event at most (its tail, whole lines).
const LOG_BYTES: usize = 32 * 1024;

/// The last of `lines` that fit in `LOG_BYTES` together (a line and its newline each).
fn log_tail(lines: Vec<String>) -> Vec<String> {
    let mut size = 0;
    let keep = lines
        .iter()
        .rev()
        .take_while(|l| {
            size += l.len() + 1;
            size <= LOG_BYTES
        })
        .count();
    lines[lines.len() - keep..].to_vec()
}

/// What the program told of itself for its reports (`tag`, `extra`) and where its log lines come from (`set_log`).
static TAGS: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static EXTRA: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());
static LOG: OnceLock<fn() -> Vec<String>> = OnceLock::new();

fn set(all: &Mutex<Vec<(String, String)>>, key: &str, value: &str) {
    if let Ok(mut all) = all.lock() {
        all.retain(|(k, _)| k != key);
        if !value.is_empty() {
            all.push((key.to_string(), value.to_string()));
        }
    }
}

/// A tag every report from now on carries (`key` → `value`, short); an empty value takes it away.
pub fn set_tag(key: &str, value: &str) {
    set(&TAGS, key, value);
}

/// A text every report from now on carries in its extra data; an empty value takes it away.
pub fn set_extra(key: &str, value: &str) {
    set(&EXTRA, key, value);
}

/// Where the program's own last log lines come from (oldest first); it must not wait for a lock (a report is made
/// inside a panic too).
pub fn set_log(lines: fn() -> Vec<String>) {
    let _ = LOG.set(lines);
}

impl Context {
    /// As the program told it, now. Never waits.
    fn current() -> Context {
        let get =
            |m: &Mutex<Vec<(String, String)>>| m.try_lock().map(|v| v.clone()).unwrap_or_default();
        Context {
            tags: get(&TAGS),
            extra: get(&EXTRA),
            log: LOG.get().map(|f| f()).unwrap_or_default(),
        }
    }
}

/// The anonymous id of this computer's Luch programs in `dir`: made once (random), kept in `install-id`.
fn install_id_in(dir: &Path) -> String {
    let file = dir.join("install-id");
    if let Ok(id) = std::fs::read_to_string(&file) {
        let id = id.trim();
        if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return id.to_string();
        }
    }
    let id = random_id();
    let _ = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(&file, format!("{id}\n")));
    id
}

/// An extra's text in an event at most (its tail).
const EXTRA_BYTES: usize = 8 * 1024;

/// The tail of `s`, at most `max` bytes, from a character boundary.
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

/// The Sentry event for a spooled report.
pub fn event(r: &Value, event_id: &str) -> Value {
    let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
    let (kind, component) = (s("kind"), s("component"));
    // A panic, or (luch-win) a fatal exception; an error the program lived through.
    let fatal = kind != "error";
    let mut frames: Vec<Value> = r["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let function = f["function"].as_str().unwrap_or("?");
            let mut o = json!({"function": function, "in_app": in_app(function)});
            if let Some(file) = f["file"].as_str() {
                o["filename"] = json!(file);
            }
            if let Some(n) = f["line"].as_u64() {
                o["lineno"] = json!(n);
            }
            o
        })
        .collect();
    if frames.is_empty() {
        if let Some((file, line)) = r["location"].as_str().and_then(|l| l.rsplit_once(':')) {
            frames.push(
                json!({"filename": file, "lineno": line.parse::<u64>().ok(), "in_app": true}),
            );
        }
    }
    // Sentry lists the outermost call first.
    frames.reverse();
    let mut exception = json!({
        "type": if fatal { kind.clone() } else { component.clone() },
        "value": s("message"),
        "mechanism": {"type": kind, "handled": !fatal},
    });
    if !frames.is_empty() {
        exception["stacktrace"] = json!({ "frames": frames });
    }
    let mut tags = Map::new();
    // The program's own first: the fixed ones below win.
    if let Some(t) = r["tags"].as_object() {
        for (k, v) in t {
            if let Some(v) = v.as_str().filter(|v| !v.is_empty()) {
                tags.insert(tag(k), json!(tag(v)));
            }
        }
    }
    for (k, v) in [
        ("prog", s("prog")),
        ("install", s("install")),
        ("os", s("os")),
        ("os_version", s("os_version")),
        ("arch", s("arch")),
        ("kind", kind.clone()),
        ("component", component.clone()),
        ("thread", s("thread")),
    ] {
        if !v.is_empty() {
            tags.insert(k.into(), json!(tag(&v)));
        }
    }
    let mut ev = json!({
        "event_id": event_id,
        "timestamp": r["time"].as_u64().unwrap_or(0),
        "level": if fatal { "fatal" } else { "error" },
        "platform": "native",
        "logger": "luch.crash",
        "release": format!("{}@{}", s("prog"), s("version")),
        "environment": environment(),
        "exception": {"values": [exception]},
        "fingerprint": [s("signature")],
        "tags": tags,
        "contexts": {
            "os": {"name": s("os"), "version": s("os_version"), "kernel_version": s("kernel")},
            "device": {"arch": s("arch")},
        },
    });
    let mut extra = Map::new();
    if let Some(l) = r["location"].as_str() {
        extra.insert("location".into(), json!(l));
    }
    if let Some(x) = r["extra"].as_object() {
        for (k, v) in x {
            if let Some(v) = v.as_str() {
                extra.insert(k.clone(), json!(tail(v, EXTRA_BYTES)));
            }
        }
    }
    if let Some(lines) = r["log"].as_array().filter(|l| !l.is_empty()) {
        let text: Vec<&str> = lines.iter().filter_map(Value::as_str).collect();
        extra.insert("log".into(), json!(text.join("\n")));
    }
    if !extra.is_empty() {
        ev["extra"] = Value::Object(extra);
    }
    // Sentry counts the computers a failure hit by the user's id: this anonymous one.
    if !s("install").is_empty() {
        ev["user"] = json!({ "id": s("install") });
    }
    ev
}

/// 32 hex digits, random enough for an event id.
fn random_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut a = RandomState::new().build_hasher();
    a.write_u128(nanos);
    a.write_u32(std::process::id());
    let x = a.finish();
    let mut b = RandomState::new().build_hasher();
    b.write_u64(x);
    b.write_u128(nanos);
    format!("{x:016x}{:016x}", b.finish())
}

/// FNV-1a: a short stable name for a signature's file.
fn hash(s: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------- the spool ----------

/// Reports waiting in a spool, oldest first.
fn pending(spool: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(spool)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    all.sort();
    all
}

/// Keeps a report in `spool` (written whole, then renamed: a sender never reads half of one) and keeps the spool
/// small. Its path.
fn keep(spool: &Path, report: &Value, time_ms: u128) -> io::Result<PathBuf> {
    std::fs::create_dir_all(spool)?;
    let name = format!("{time_ms:013}-{}", &random_id()[..8]);
    let tmp = spool.join(format!("{name}.tmp"));
    let path = spool.join(format!("{name}.json"));
    std::fs::write(&tmp, report.to_string())?;
    std::fs::rename(&tmp, &path)?;
    let all = pending(spool);
    for old in &all[..all.len().saturating_sub(PENDING)] {
        let _ = std::fs::remove_file(old);
    }
    Ok(path)
}

/// When each signature was last sent: `sent/<hash>` holds the unix time.
fn last_sent(spool: &Path, sig: &str) -> Option<u64> {
    std::fs::read_to_string(spool.join("sent").join(hash(sig)))
        .ok()?
        .trim()
        .parse()
        .ok()
}

/// Whether a report of `sig` may go at `now`: not sent within the hour, and fewer than 30 sent in a day. Forgets
/// sendings older than a day.
fn allowed(spool: &Path, sig: &str, now: u64) -> bool {
    if last_sent(spool, sig).is_some_and(|t| now.saturating_sub(t) < PER_SIGNATURE) {
        return false;
    }
    let mut today = 0;
    for e in std::fs::read_dir(spool.join("sent"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let t: Option<u64> = std::fs::read_to_string(e.path())
            .ok()
            .and_then(|s| s.trim().parse().ok());
        match t {
            Some(t) if now.saturating_sub(t) < 86_400 => today += 1,
            _ => {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    today < PER_DAY
}

fn mark_sent(spool: &Path, sig: &str, now: u64) {
    let dir = spool.join("sent");
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join(hash(sig)), now.to_string());
}

/// Sends an envelope: (url, `X-Sentry-Auth`, body) → the HTTP status.
type Post<'a> = &'a dyn Fn(&str, &str, &[u8]) -> Result<u16, String>;

/// What became of one report.
#[derive(Debug, PartialEq)]
enum Outcome {
    Sent,
    /// Dropped: unreadable, too old, too many of its kind, or refused for good by the server.
    Dropped,
    /// Kept for later: no network, the server busy or down. Nothing more is tried now.
    Later,
}

/// Sends what waits in `spool`, oldest first, through `post` (url, auth, body → HTTP status). Stops at the first
/// report that must wait.
fn flush_spool(spool: &Path, dsn: &Dsn, client: &str, now: u64, post: Post<'_>) -> Vec<Outcome> {
    let mut out = Vec::new();
    // Taken by a sender that went away mid-way: back in the queue.
    for e in std::fs::read_dir(spool).into_iter().flatten().flatten() {
        let p = e.path();
        let stale = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age.as_secs() >= STALE_CLAIM);
        if p.extension().is_some_and(|x| x == "sending" || x == "tmp") && stale {
            let _ = std::fs::rename(&p, p.with_extension("json"));
        }
    }
    for path in pending(spool) {
        // Taken: another process sending the same spool skips it.
        let claimed = path.with_extension("sending");
        if std::fs::rename(&path, &claimed).is_err() {
            continue;
        }
        let report: Option<Value> = std::fs::read_to_string(&claimed)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        let outcome = match report {
            None => Outcome::Dropped,
            Some(r) => {
                let sig = r["signature"].as_str().unwrap_or("").to_string();
                let time = r["time"].as_u64().unwrap_or(0);
                if now.saturating_sub(time) > MAX_AGE || !allowed(spool, &sig, now) {
                    Outcome::Dropped
                } else {
                    let id = random_id();
                    let ev = event(&r, &id).to_string();
                    let body = envelope(
                        &json!({"event_id": id, "sent_at": utc(now)}),
                        &[(json!({"type": "event"}), ev.as_bytes())],
                    );
                    match post(&dsn.url, &dsn.auth(client), &body) {
                        Ok(s) if (200..300).contains(&s) => {
                            mark_sent(spool, &sig, now);
                            Outcome::Sent
                        }
                        Ok(429) | Ok(500..) | Err(_) => Outcome::Later,
                        Ok(_) => Outcome::Dropped,
                    }
                }
            }
        };
        if outcome == Outcome::Later {
            let _ = std::fs::rename(&claimed, &path);
        } else {
            let _ = std::fs::remove_file(&claimed);
        }
        let stop = outcome == Outcome::Later;
        out.push(outcome);
        if stop {
            break;
        }
    }
    out
}

// ---------- sending ----------

/// `(tls, host, port, path)` of an http(s) URL.
fn split_url(url: &str) -> Option<(bool, String, u16, String)> {
    let (tls, rest) = match url.split_once("://")? {
        ("https", r) => (true, r),
        ("http", r) => (false, r),
        _ => return None,
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let default = if tls { 443 } else { 80 };
    let (host, port) = if let Some(v6) = authority.strip_prefix('[') {
        let (h, after) = v6.split_once(']')?;
        (h, after.strip_prefix(':').map(str::parse).transpose().ok()?)
    } else {
        match authority.rsplit_once(':') {
            Some((h, p)) => (h, Some(p.parse().ok()?)),
            None => (authority, None),
        }
    };
    (!host.is_empty()).then(|| {
        (
            tls,
            host.to_string(),
            port.unwrap_or(default),
            path.to_string(),
        )
    })
}

/// The request written, the status line read: the status.
fn exchange(s: &mut (impl Read + Write), head: &str, body: &[u8]) -> Result<u16, String> {
    s.write_all(head.as_bytes())
        .and_then(|_| s.write_all(body))
        .and_then(|_| s.flush())
        .map_err(|e| e.to_string())?;
    let mut got = Vec::new();
    let mut b = [0u8; 256];
    while !got.windows(2).any(|w| w == b"\r\n") && got.len() < 4096 {
        match s.read(&mut b) {
            Ok(0) => break,
            Ok(n) => got.extend(&b[..n]),
            Err(e) => return Err(e.to_string()),
        }
    }
    let line = String::from_utf8_lossy(&got);
    line.split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| format!("no HTTP answer: {}", line.lines().next().unwrap_or("")))
}

fn tls_config() -> Result<Arc<rustls::ClientConfig>, String> {
    static C: OnceLock<Result<Arc<rustls::ClientConfig>, String>> = OnceLock::new();
    C.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        rustls::ClientConfig::builder_with_provider(rustls::crypto::ring::default_provider().into())
            .with_safe_default_protocol_versions()
            .map(|b| Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
            .map_err(|e| e.to_string())
    })
    .clone()
}

/// POSTs an envelope over HTTP/1.1 (HTTPS with the Mozilla roots): the status.
pub fn post(url: &str, auth: &str, body: &[u8]) -> Result<u16, String> {
    let (tls, host, port, path) = split_url(url).ok_or("not a URL")?;
    let addrs = (host.as_str(), port)
        .to_socket_addrs()
        .map_err(|e| e.to_string())?;
    let mut last = "no address".to_string();
    let mut tcp = None;
    for a in addrs {
        match TcpStream::connect_timeout(&a, TIMEOUT) {
            Ok(s) => {
                tcp = Some(s);
                break;
            }
            Err(e) => last = e.to_string(),
        }
    }
    let tcp = tcp.ok_or(last)?;
    let _ = tcp.set_read_timeout(Some(TIMEOUT));
    let _ = tcp.set_write_timeout(Some(TIMEOUT));
    let host_header = match (host.contains(':'), port == if tls { 443 } else { 80 }) {
        (true, true) => format!("[{host}]"),
        (true, false) => format!("[{host}]:{port}"),
        (false, true) => host.clone(),
        (false, false) => format!("{host}:{port}"),
    };
    let head = format!(
        "POST {path} HTTP/1.1\r\nHost: {host_header}\r\nX-Sentry-Auth: {auth}\r\n\
         Content-Type: application/x-sentry-envelope\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    if tls {
        let name =
            rustls::pki_types::ServerName::try_from(host.clone()).map_err(|e| e.to_string())?;
        let conn = rustls::ClientConnection::new(tls_config()?, name).map_err(|e| e.to_string())?;
        exchange(&mut rustls::StreamOwned::new(conn, tcp), &head, body)
    } else {
        let mut tcp = tcp;
        exchange(&mut tcp, &head, body)
    }
}

// ---------- the program's side ----------

/// The program reports are made for.
pub struct App {
    pub prog: String,
    pub version: String,
    pub system: System,
    pub scrub: Scrub,
    /// The config directory: the switch and the spool.
    pub dir: PathBuf,
    pub dsn: Dsn,
    /// This computer's anonymous id (`install_id`).
    pub install: String,
}

/// What the program says of itself in its reports besides the failure (`tag`, `extra`, `set_log`): kept as it is
/// told, scrubbed when a report is made.
#[derive(Default, Clone, Debug)]
pub struct Context {
    /// Short words to group and filter by (the desktop, the GPU, the path a show took).
    pub tags: Vec<(String, String)>,
    /// Longer texts (versions, a journal's tail).
    pub extra: Vec<(String, String)>,
    /// The program's own last log lines, oldest first.
    pub log: Vec<String>,
}

static APP: OnceLock<App> = OnceLock::new();
static FLUSHING: AtomicBool = AtomicBool::new(false);
static AGAIN: AtomicBool = AtomicBool::new(false);
/// Signatures kept by this process lately: a failure repeating in a loop is written once.
static SEEN: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);
/// The names of the devices this process talked to (a TV's, a phone's): taken out of reports like the user's.
static PRIVATE: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A name to keep out of reports (a receiver's or a sender's, which people name after themselves or their home).
pub fn private(name: &str) {
    let name = name.trim();
    if name.chars().count() < 3 {
        return;
    }
    if let Ok(mut all) = PRIVATE.lock() {
        if !all.iter().any(|n| n == name) && all.len() < 200 {
            all.push(name.to_string());
        }
    }
}

thread_local! {
    static IN_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Starts automatic reports for program `prog` (its version `version`): a panic on any thread is kept and sent,
/// and what an earlier run kept is sent now, in the background. Without a DSN nothing is done at all.
pub fn install(prog: &str, version: &str) {
    let (Some(dsn), Some(dir)) = (dsn(), config_dir()) else {
        return;
    };
    let app = App {
        prog: prog.to_string(),
        version: version.to_string(),
        system: System::here(),
        scrub: Scrub::here(),
        install: install_id_in(&dir),
        dir,
        dsn,
    };
    if APP.set(app).is_err() {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !IN_HOOK.with(|h| h.replace(true)) {
            on_panic(info);
            IN_HOOK.with(|h| h.set(false));
        }
        previous(info);
    }));
    kick();
}

fn on_panic(info: &std::panic::PanicHookInfo<'_>) {
    let Some(app) = APP.get() else { return };
    let p = info.payload();
    let message = p
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "Box<dyn Any>".into());
    let location = info
        .location()
        .map(|l| format!("{}:{}", short_path(l.file()), l.line()));
    let trace = std::backtrace::Backtrace::force_capture().to_string();
    let thread = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    report(
        app,
        "panic",
        "panic",
        &message,
        location,
        frames(&trace),
        &thread,
    );
}

/// A failure the program lives through but the person notices (a session ended, the encoder did not start): kept
/// and sent like a panic, as an error of `component`. Nothing happens unless `install` was called.
pub fn error(component: &str, message: &str) {
    let Some(app) = APP.get() else { return };
    let thread = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    report(app, "error", component, message, None, Vec::new(), &thread);
}

/// `error` with texts of its own in its extra data (a journal's tail), besides the program's.
pub fn error_with(component: &str, message: &str, extra: &[(&str, String)]) {
    let Some(app) = APP.get() else { return };
    let thread = std::thread::current()
        .name()
        .unwrap_or("unnamed")
        .to_string();
    let mut context = Context::current();
    context
        .extra
        .extend(extra.iter().map(|(k, v)| (k.to_string(), v.clone())));
    report_with(
        app,
        "error",
        component,
        message,
        None,
        Vec::new(),
        &thread,
        &context,
    );
}

fn report(
    app: &App,
    kind: &'static str,
    component: &str,
    message: &str,
    location: Option<String>,
    frames: Vec<Frame>,
    thread: &str,
) {
    report_with(
        app,
        kind,
        component,
        message,
        location,
        frames,
        thread,
        &Context::current(),
    )
}

#[allow(clippy::too_many_arguments)]
fn report_with(
    app: &App,
    kind: &'static str,
    component: &str,
    message: &str,
    location: Option<String>,
    frames: Vec<Frame>,
    thread: &str,
    context: &Context,
) {
    if !enabled_in(&app.dir) {
        return;
    }
    let mut sc = app.scrub.clone();
    // try_lock: never wait inside a panic.
    if let Ok(names) = PRIVATE.try_lock() {
        sc.add(&names, "<name>");
    }
    let r = Record {
        kind,
        component: tag(component),
        message: reported_message(&sc, message),
        location: location.map(|l| sc.text(&l)),
        frames: frames
            .into_iter()
            .map(|f| Frame {
                function: sc.text(&f.function),
                file: f.file.map(|p| sc.text(&short_path(&p))),
                line: f.line,
            })
            .collect(),
        thread: sc.text(thread),
        context: Context {
            tags: context
                .tags
                .iter()
                .map(|(k, v)| (k.clone(), sc.text(v)))
                .collect(),
            extra: context
                .extra
                .iter()
                .map(|(k, v)| (k.clone(), sc.text(tail(v, EXTRA_BYTES))))
                .collect(),
            log: log_tail(context.log.iter().map(|l| sc.text(l)).collect()),
        },
    };
    let json = spool_json(app, &r, now());
    let sig = json["signature"].as_str().unwrap_or("").to_string();
    // try_lock: a panic while this very thread holds it must not wait for itself.
    if let Ok(mut seen) = SEEN.try_lock() {
        let seen = seen.get_or_insert_with(HashMap::new);
        if seen
            .get(&sig)
            .is_some_and(|t| t.elapsed().as_secs() < PER_SIGNATURE)
        {
            return;
        }
        seen.insert(sig.clone(), Instant::now());
    }
    let spool = app.dir.join(SPOOL);
    if last_sent(&spool, &sig).is_some_and(|t| now().saturating_sub(t) < PER_SIGNATURE) {
        return;
    }
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if keep(&spool, &json, ms).is_ok() {
        kick();
    }
}

/// Sends the spool in a background thread (one at a time; asked again while sending, it goes once more).
fn kick() {
    AGAIN.store(true, Ordering::SeqCst);
    if FLUSHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("luch-reports".into())
        .spawn(|| loop {
            AGAIN.store(false, Ordering::SeqCst);
            if let Some(app) = APP.get() {
                let spool = app.dir.join(SPOOL);
                if enabled_in(&app.dir) {
                    let client = format!("{}/{}", app.prog, app.version);
                    flush_spool(&spool, &app.dsn, &client, now(), &post);
                } else {
                    for f in pending(&spool) {
                        let _ = std::fs::remove_file(f);
                    }
                }
            }
            FLUSHING.store(false, Ordering::SeqCst);
            if !AGAIN.load(Ordering::SeqCst) || FLUSHING.swap(true, Ordering::SeqCst) {
                break;
            }
        });
    if spawned.is_err() {
        FLUSHING.store(false, Ordering::SeqCst);
    }
}

/// Waits up to `max` for the reports being sent (a program about to exit on purpose).
pub fn wait(max: Duration) {
    let until = Instant::now() + max;
    while FLUSHING.load(Ordering::SeqCst) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("luch-crash-{name}-{}", random_id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn app(dir: &Path) -> App {
        App {
            prog: "luchd".into(),
            version: "0.4.0".into(),
            system: System {
                os: "Example Linux".into(),
                version: "41".into(),
                kernel: "6.8.0".into(),
                arch: "x86_64".into(),
            },
            scrub: Scrub::new(
                Some("/home/alice"),
                &["alice".into()],
                &["alices-laptop".into()],
            ),
            dir: dir.to_path_buf(),
            dsn: Dsn::parse("http://pubkey@127.0.0.1:9/3").unwrap(),
            install: "0123456789abcdef0123456789abcdef".into(),
        }
    }

    /// "I don't even know who this is": a report says which computer it came from (an anonymous id kept in the
    /// config directory, the same for every report from there), what it runs and what the program did last, with
    /// names, the home directory and addresses taken out, and bounded in size.
    #[test]
    fn a_report_carries_who_sent_it_its_setup_and_its_last_log_lines() {
        let d = temp("context");
        let id = install_id_in(&d);
        assert_eq!(id.len(), 32, "{id}");
        assert_eq!(install_id_in(&d), id, "kept, the same next time");
        let mut a = app(&d);
        a.install = id.clone();
        let mut log: Vec<String> = (0..500)
            .map(|i| format!("[luchd] line {i} {}", "x".repeat(400)))
            .collect();
        log.push("[luchd] Living room TV (192.168.1.20): mirroring from /home/alice/Videos on alices-laptop".into());
        let ctx = Context {
            tags: vec![
                ("desktop".into(), "KDE (wayland)".into()),
                ("path".into(), "portal".into()),
                ("encoder".into(), "x264enc".into()),
            ],
            extra: vec![(
                "journal".into(),
                "pipewire-pulse[1234]: alice's client went away".into(),
            )],
            log,
        };
        private("Living room TV");
        report_with(
            &a,
            "error",
            "session",
            "mirroring failed",
            None,
            vec![],
            "main",
            &ctx,
        );
        let kept = pending(&d.join(SPOOL));
        let r: Value = serde_json::from_str(&std::fs::read_to_string(&kept[0]).unwrap()).unwrap();
        let e = event(&r, "0123456789abcdef0123456789abcdef");
        let mut wrong: Vec<String> = Vec::new();
        let mut check = |ok: bool, what: &str| {
            if !ok {
                wrong.push(what.to_string());
            }
        };
        check(e["user"]["id"] == id.as_str(), "the install id as the user");
        check(
            e["tags"]["install"] == id.as_str(),
            "the install id as a tag",
        );
        check(e["tags"]["desktop"] == "KDE (wayland)", "a tag");
        check(e["tags"]["encoder"] == "x264enc", "the encoder");
        let log = e["extra"]["log"].as_str().unwrap_or("");
        check(
            log.contains("mirroring from ~/Videos on <host>"),
            "the log, scrubbed",
        );
        check(
            log.contains("<name> (<ip>)"),
            &format!("a TV's name and address out: {}", tail(log, 200)),
        );
        check(!log.contains("line 0 "), "only the last lines");
        check(log.len() <= LOG_BYTES, "the log bounded");
        check(
            e["extra"]["journal"]
                .as_str()
                .unwrap_or("")
                .contains("<user>'s client"),
            "an extra, scrubbed",
        );
        check(!e.to_string().contains("alice"), "no name anywhere");
        assert!(wrong.is_empty(), "{wrong:#?}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_dsn_names_the_key_and_the_envelope_endpoint() {
        assert_eq!(
            Dsn::parse("https://0123abcd@reports.example.org/7").unwrap(),
            Dsn {
                key: "0123abcd".into(),
                url: "https://reports.example.org/api/7/envelope/".into()
            }
        );
        assert_eq!(
            Dsn::parse("http://k:secret@127.0.0.1:8000/glitchtip/12/").unwrap(),
            Dsn {
                key: "k".into(),
                url: "http://127.0.0.1:8000/glitchtip/api/12/envelope/".into()
            }
        );
        for bad in [
            "",
            "reports.example.org/7",
            "https://reports.example.org/7",
            "https://k@reports.example.org",
            "https://k@reports.example.org/seven",
            "ftp://k@reports.example.org/7",
        ] {
            assert!(Dsn::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            Dsn::parse("https://k@r.example.org/1")
                .unwrap()
                .auth("luchd/0.4.0"),
            "Sentry sentry_version=7, sentry_key=k, sentry_client=luchd/0.4.0"
        );
    }

    /// luch-parity's spec/report_send.json (copied as report_send_cases.json): a build given no DSN sends to the
    /// project's own, as environment `dev`; one given a DSN when built is `production`.
    #[test]
    fn a_build_given_no_dsn_falls_back_to_the_projects_own_as_dev() {
        let spec: Value = serde_json::from_str(include_str!("report_send_cases.json")).unwrap();
        let d = &spec["dsn"];
        assert_eq!(FALLBACK_DSN, d["fallback"]);
        let parsed = Dsn::parse(FALLBACK_DSN).unwrap();
        assert_eq!(parsed.key, d["key"]);
        assert_eq!(
            parsed.url,
            format!(
                "https://{}/api/{}/envelope/",
                d["host"].as_str().unwrap(),
                d["project"].as_str().unwrap()
            )
        );
        assert_eq!(built(None), (FALLBACK_DSN, "dev"));
        assert_eq!(
            built(Some("")),
            (FALLBACK_DSN, "dev"),
            "CI without the secret"
        );
        assert_eq!(
            built(Some("https://k@r.example.org/1")),
            ("https://k@r.example.org/1", "production")
        );
        assert_eq!(d["environment"]["fallback"], "dev");
        assert_eq!(d["environment"]["given_at_build"], "production");
        assert!(Dsn::parse(BUILT_DSN).is_ok(), "this build's DSN parses");
        assert!(["dev", "production"].contains(&environment()));
    }

    #[test]
    fn a_crash_event_says_which_builds_it_came_from() {
        let e = event(
            &json!({"kind": "panic", "prog": "luchd", "version": "0.4.0"}),
            "0",
        );
        assert_eq!(e["environment"], environment());
    }

    /// The same bytes as the Mac's ReportSenderTests (the senders frame envelopes alike).
    #[test]
    fn an_envelope_frames_each_item_with_its_length() {
        let header =
            json!({"event_id": "0123456789abcdef0123456789abcdef", "sent_at": utc(1_767_323_045)});
        let b = envelope(
            &header,
            &[
                (json!({"type": "event"}), br#"{"a":1}"#),
                (
                    json!({"type": "attachment", "filename": "r.zip"}),
                    b"PK\x03\x04\n\n",
                ),
            ],
        );
        assert_eq!(
            b,
            b"{\"event_id\":\"0123456789abcdef0123456789abcdef\",\"sent_at\":\"2026-01-02T03:04:05Z\"}\n\
              {\"length\":7,\"type\":\"event\"}\n{\"a\":1}\n\
              {\"filename\":\"r.zip\",\"length\":6,\"type\":\"attachment\"}\nPK\x03\x04\n\n\n"
        );
    }

    #[test]
    fn utc_dates() {
        assert_eq!(utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc(951_868_799), "2000-02-29T23:59:59Z");
        assert_eq!(utc(1_767_323_045), "2026-01-02T03:04:05Z");
    }

    #[test]
    fn scrubbing_takes_out_names_paths_and_addresses() {
        let s = Scrub::new(
            Some("/srv/people/alice"),
            &["alice".into(), "al".into()],
            &["alices-laptop".into(), "localhost".into()],
        );
        assert_eq!(
            s.text("cannot open /srv/people/alice/Videos/a.mp4 on alices-laptop for ALICE"),
            "cannot open ~/Videos/a.mp4 on <host> for <user>"
        );
        assert_eq!(
            s.text("/home/bob/.config/luch and C:\\Users\\Bob Smith\\AppData and c:/users/eve/x"),
            "/home/<user>/.config/luch and C:\\Users\\<user>\\AppData and c:/users/<user>/x"
        );
        assert_eq!(
            s.text("connect to 192.168.1.5:47800 failed (fe80::1c2b:3aff:fe4d:5e6f%wlan0), via 127.0.0.1"),
            "connect to <ip>:47800 failed (<ip>%wlan0), via 127.0.0.1"
        );
        assert_eq!(
            s.text("[2a02:6b8::5]:443 and 10.0.0.1. then aa:bb:cc:dd:ee:ff"),
            "[<ip>]:443 and <ip>. then <mac>"
        );
        assert_eq!(s.text("mail bob.smith@example.org now"), "mail <email> now");
        let mut s2 = s.clone();
        s2.add(&["Living room TV".into(), "TV".into()], "<name>");
        assert_eq!(
            s2.text("Living room TV: control channel closed, TV off"),
            "<name>: control channel closed, TV off"
        );
        // Not addresses: Rust paths, source lines, versions of three parts, words with "al" in them.
        assert_eq!(
            s.text("luchd::mirror::run at src/mirror.rs:12:5, gstreamer 1.24.2, total"),
            "luchd::mirror::run at src/mirror.rs:12:5, gstreamer 1.24.2, total"
        );
    }

    const TRACE: &str = "   0: std::backtrace_rs::backtrace::libunwind::trace
             at /rustc/abc/library/std/src/../../backtrace/src/backtrace/libunwind.rs:116:5
   1: std::backtrace::Backtrace::create
             at /rustc/abc/library/std/src/backtrace.rs:331:13
   2: luch_proto::crash::on_panic::h0123456789abcdef
             at ./luch-proto/src/crash.rs:600:17
   3: <alloc::boxed::Box<dyn for<'a, 'b> core::ops::function::Fn<(&'a std::panic::PanicHookInfo<'b>,), Output = ()> + core::marker::Send + core::marker::Sync> as core::ops::function::Fn<(&std::panic::PanicHookInfo,)>>::call
             at /rustc/abc/library/alloc/src/boxed.rs:2409:9
   3: std::panicking::rust_panic_with_hook
             at /rustc/abc/library/std/src/panicking.rs:841:13
   4: core::panicking::panic_bounds_check
             at /rustc/abc/library/core/src/panicking.rs:280:5
   5: luchd::mirror::frame_of::h1111111111111111
             at /home/alice/git/luch-linux/luchd/src/mirror.rs:77:9
   6: luchd::mirror::run::{{closure}}
             at ./luchd/src/mirror.rs:120:20
   7: tokio::runtime::task::core::Core<T,S>::poll
             at /home/runner/.cargo/registry/src/index.crates.io-1949cf8c6b5b557f/tokio-1.47.1/src/runtime/task/core.rs:365:24
   8: luchd::main
   9: std::sys::backtrace::__rust_begin_short_backtrace
             at /rustc/abc/library/std/src/sys/backtrace.rs:152:18
  10: main
  11: __libc_start_main
";

    /// A release build on Windows (CI): the hook's own frame named after folded code, not after the hook.
    const WINDOWS_TRACE: &str = "   0: std::backtrace_rs::backtrace::win64::trace
             at /rustc/abc/library/std/src/../../backtrace/src/backtrace/win64.rs:85
   1: core::ptr::drop_glue::<luch_win::crash::Frame>
   2: std::panicking::panic_with_hook
             at /rustc/abc/library/std/src/panicking.rs:842
   3: std::panicking::panic_handler::closure$0
             at /rustc/abc/library/std/src/panicking.rs:707
   4: std::sys::backtrace::__rust_end_short_backtrace<std::panicking::panic_handler::closure_env$0,never$>
             at /rustc/abc/library/std/src/sys/backtrace.rs:174
   5: std::panicking::panic_handler
             at /rustc/abc/library/std/src/panicking.rs:698
   6: core::panicking::panic_fmt
             at /rustc/abc/library/core/src/panicking.rs:80
   7: luch_crash::deep::down
   8: luch_crash::main
   9: std::sys::backtrace::__rust_begin_short_backtrace
  10: main
";

    #[test]
    fn a_misnamed_frame_of_the_hook_is_cut_with_the_panic() {
        let f = frames(WINDOWS_TRACE);
        assert_eq!(
            f.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(),
            ["luch_crash::deep::down", "luch_crash::main"]
        );
    }

    #[test]
    fn a_backtrace_becomes_the_frames_below_the_panic() {
        let f = frames(TRACE);
        assert_eq!(
            f.iter().map(|f| f.function.as_str()).collect::<Vec<_>>(),
            [
                "luchd::mirror::frame_of",
                "luchd::mirror::run::{{closure}}",
                "tokio::runtime::task::core::Core<T,S>::poll",
                "luchd::main"
            ]
        );
        assert_eq!(
            f[0].file.as_deref(),
            Some("/home/alice/git/luch-linux/luchd/src/mirror.rs")
        );
        assert_eq!(f[0].line, Some(77));
        assert_eq!(f[3].file, None);
        assert_eq!(
            short_path(f[2].file.as_deref().unwrap()),
            "tokio-1.47.1/src/runtime/task/core.rs"
        );
        assert_eq!(
            short_path("/rustc/abc/library/core/src/panicking.rs"),
            "library/core/src/panicking.rs"
        );
    }

    #[test]
    fn the_signature_ignores_numbers_and_takes_our_first_three_frames() {
        let f = frames(TRACE);
        let a = signature(
            "panic",
            "panic",
            "index out of bounds: the len is 3 but the index is 5",
            &f,
            None,
        );
        assert_eq!(
            a,
            "panic|panic|index out of bounds: the len is # but the index is #|\
             luchd::mirror::frame_of < luchd::mirror::run::{{closure}} < luchd::main"
        );
        assert_eq!(
            a,
            signature(
                "panic",
                "panic",
                "index out of bounds: the len is 9 but the index is 12",
                &f,
                None
            )
        );
        assert_ne!(
            a,
            signature("error", "panic", "index out of bounds", &f, None)
        );
        assert_eq!(
            signature(
                "error",
                "video",
                "encoder h264 at 0x7f00ab failed",
                &[],
                None
            ),
            "error|video|encoder h264 at # failed|"
        );
        assert_eq!(
            signature("panic", "panic", "boom", &[], Some("luchd/src/main.rs:12")),
            "panic|panic|boom|luchd/src/main.rs"
        );
    }

    /// GlitchTip 149-193: each new try of a show built new GStreamer elements, numbered on (vapostproc7, 13, 19...),
    /// and each number made a new issue. Where GStreamer names an element (a link that failed, an element that cannot
    /// handle caps, a debug path's `GstType:name`) the name loses its number; every other word stays as written.
    #[test]
    fn gstreamer_elements_lose_their_numbers_so_one_failure_is_one_issue() {
        let a = "mirroring failed: pipeline: could not link vapostproc93 to v, vapostproc93 can't handle caps \
                 video/x-raw(memory:DMABuf), format=(string)DMA_DRM, drm-format=(string){ NV12:0x0 }, width=(int)1920";
        let b = a.replace("vapostproc93", "vapostproc7");
        assert_eq!(
            element_names(a),
            "mirroring failed: pipeline: could not link vapostproc to v, vapostproc can't handle caps \
             video/x-raw(memory:DMABuf), format=(string)DMA_DRM, drm-format=(string){ NV12:0x0 }, width=(int)1920"
        );
        assert_eq!(element_names(a), element_names(&b));
        assert_eq!(
            element_names(
                "pipeline: Internal data stream error. (Some(\"../gstbasetransform.c: /GstPipeline:pipeline0/\
                 GstVaPostProc:vapostproc12:\\nstreaming stopped\")) could not link queue2-3 to tee0"
            ),
            "pipeline: Internal data stream error. (Some(\"../gstbasetransform.c: /GstPipeline:pipeline/\
             GstVaPostProc:vapostproc:\\nstreaming stopped\")) could not link queue2 to tee"
        );
        // Not where GStreamer names an element: kept, numbers and all.
        for kept in [
            "h264_vaapi av1_vaapi aarch64 airplay2 /dev/video0 python3 docker0 display1 openh264 queue3",
            "/dev/dri/renderD128 enp34s0 card1 x86_64 GLIBC_2.39 (os error 232) linked to bedroom2",
        ] {
            assert_eq!(element_names(kept), kept);
        }
    }

    /// A private name with a number on its end is scrubbed whole first: never its stem left in a report.
    #[test]
    fn a_private_name_ending_in_a_number_is_scrubbed_before_the_elements_are_named() {
        let mut sc = Scrub::default();
        sc.add(&["anton2".to_string()], "<user>");
        assert_eq!(
            reported_message(&sc, "could not link anton2 to v, anton2 can't handle caps"),
            "could not link <user> to v, <user> can't handle caps"
        );
    }

    fn sample(dir: &Path) -> Value {
        let a = app(dir);
        let r = Record {
            kind: "panic",
            component: "panic".into(),
            message: "index out of bounds".into(),
            location: Some("luchd/src/mirror.rs:77".into()),
            frames: frames(TRACE),
            thread: "tokio-runtime-worker".into(),
            context: Context::default(),
        };
        spool_json(&a, &r, 1_767_323_045)
    }

    #[test]
    fn the_event_is_a_fatal_native_exception_with_its_stack() {
        let d = temp("event");
        let e = event(&sample(&d), "0123456789abcdef0123456789abcdef");
        assert_eq!(e["level"], "fatal");
        assert_eq!(e["platform"], "native");
        assert_eq!(e["release"], "luchd@0.4.0");
        assert_eq!(e["timestamp"], 1_767_323_045);
        let x = &e["exception"]["values"][0];
        assert_eq!(x["type"], "panic");
        assert_eq!(x["value"], "index out of bounds");
        assert_eq!(x["mechanism"], json!({"type": "panic", "handled": false}));
        let frames = x["stacktrace"]["frames"].as_array().unwrap();
        assert_eq!(frames.len(), 4);
        assert_eq!(frames[0]["function"], "luchd::main", "the outermost first");
        assert_eq!(frames[3]["function"], "luchd::mirror::frame_of");
        assert_eq!(frames[3]["lineno"], 77);
        assert_eq!(frames[1]["in_app"], false);
        assert_eq!(frames[3]["in_app"], true);
        assert_eq!(
            e["fingerprint"],
            json!([signature(
                "panic",
                "panic",
                "index out of bounds",
                &crate::crash::frames(TRACE),
                None
            )])
        );
        assert_eq!(
            e["tags"],
            json!({"prog": "luchd", "install": "0123456789abcdef0123456789abcdef", "os": "Example Linux",
                   "os_version": "41", "arch": "x86_64", "kind": "panic", "component": "panic",
                   "thread": "tokio-runtime-worker"})
        );
        assert_eq!(
            e["contexts"],
            json!({"os": {"name": "Example Linux", "version": "41", "kernel_version": "6.8.0"},
                   "device": {"arch": "x86_64"}})
        );
        assert_eq!(e["extra"], json!({"location": "luchd/src/mirror.rs:77"}));
        // No computer's name; the user only as the anonymous install id.
        assert!(e.get("server_name").is_none());
        assert_eq!(e["user"], json!({"id": "0123456789abcdef0123456789abcdef"}));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_error_without_a_stack_is_titled_by_its_part() {
        let d = temp("error");
        let a = app(&d);
        let r = Record {
            kind: "error",
            component: "session".into(),
            message: "pipeline: no encoder".into(),
            location: None,
            frames: vec![],
            thread: "main".into(),
            context: Context::default(),
        };
        let e = event(&spool_json(&a, &r, 5), "0123456789abcdef0123456789abcdef");
        assert_eq!(e["level"], "error");
        let x = &e["exception"]["values"][0];
        assert_eq!(x["type"], "session");
        assert_eq!(x["value"], "pipeline: no encoder");
        assert_eq!(x["mechanism"]["handled"], true);
        assert!(x.get("stacktrace").is_none());
        assert!(e.get("extra").is_none());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_report_is_scrubbed_kept_and_written_once() {
        let d = temp("report");
        let a = app(&d);
        let frames = vec![Frame {
            function: "luchd::x".into(),
            file: Some("/home/alice/git/luch/luchd/src/x.rs".into()),
            line: Some(3),
        }];
        report(
            &a,
            "panic",
            "panic",
            "no route to 10.1.2.3 for alice",
            None,
            frames.clone(),
            "main",
        );
        report(
            &a,
            "panic",
            "panic",
            "no route to 10.9.9.9 for alice",
            None,
            frames,
            "main",
        );
        let kept = pending(&d.join(SPOOL));
        assert_eq!(kept.len(), 1, "the same failure again is not kept again");
        let r: Value = serde_json::from_str(&std::fs::read_to_string(&kept[0]).unwrap()).unwrap();
        assert_eq!(r["message"], "no route to <ip> for <user>");
        assert_eq!(r["frames"][0]["file"], "~/git/luch/luchd/src/x.rs");
        assert_eq!(r["prog"], "luchd");
        assert!(!r.to_string().contains("alice"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn turned_off_nothing_is_kept_and_the_waiting_ones_go() {
        let d = temp("off");
        let a = app(&d);
        report(&a, "error", "video", "first", None, vec![], "main");
        assert_eq!(pending(&d.join(SPOOL)).len(), 1);
        assert!(enabled_in(&d));
        set_enabled_in(&d, false).unwrap();
        assert!(!enabled_in(&d));
        assert!(pending(&d.join(SPOOL)).is_empty());
        report(&a, "error", "video", "second", None, vec![], "main");
        assert!(pending(&d.join(SPOOL)).is_empty());
        set_enabled_in(&d, true).unwrap();
        assert!(enabled_in(&d));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_spool_keeps_the_newest_twenty() {
        let d = temp("spool");
        for i in 0..25u128 {
            keep(&d, &json!({"n": i}), 1_000 + i).unwrap();
        }
        let all = pending(&d);
        assert_eq!(all.len(), PENDING);
        let first: Value =
            serde_json::from_str(&std::fs::read_to_string(&all[0]).unwrap()).unwrap();
        assert_eq!(first["n"], 5);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn once_an_hour_per_signature_thirty_a_day() {
        let d = temp("rate");
        let t = 1_800_000_000;
        assert!(allowed(&d, "a", t));
        mark_sent(&d, "a", t);
        assert!(!allowed(&d, "a", t + 3599));
        assert!(allowed(&d, "a", t + 3600));
        for i in 1..PER_DAY {
            mark_sent(&d, &format!("s{i}"), t + i as u64);
        }
        assert!(!allowed(&d, "new", t + 100), "30 sent today");
        assert!(allowed(&d, "new", t + 86_400 + 100), "a day later");
        assert_eq!(
            std::fs::read_dir(d.join("sent")).unwrap().count(),
            0,
            "the old ones forgotten"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn flushing_sends_marks_and_keeps_what_must_wait() {
        let d = temp("flush");
        let spool = d.join(SPOOL);
        let now = 1_800_000_000;
        let mut a = sample(&d);
        a["time"] = json!(now - 10);
        let mut b = a.clone();
        b["signature"] = json!("other");
        let mut old = a.clone();
        old["time"] = json!(now - MAX_AGE - 1);
        keep(&spool, &old, 1).unwrap();
        keep(&spool, &a, 2).unwrap();
        keep(&spool, &b, 3).unwrap();
        let dsn = Dsn::parse("http://pubkey@127.0.0.1:9/3").unwrap();
        let got = Mutex::new(Vec::new());
        let answers = Mutex::new(vec![Err("refused".to_string()), Ok(200)]);
        let post = |url: &str, auth: &str, body: &[u8]| {
            got.lock()
                .unwrap()
                .push((url.to_string(), auth.to_string(), body.to_vec()));
            answers.lock().unwrap().pop().unwrap()
        };
        assert_eq!(
            flush_spool(&spool, &dsn, "luchd/0.4.0", now, &post),
            [Outcome::Dropped, Outcome::Sent, Outcome::Later]
        );
        let sent = got.lock().unwrap();
        assert_eq!(sent.len(), 2);
        assert_eq!(sent[0].0, "http://127.0.0.1:9/api/3/envelope/");
        assert_eq!(
            sent[0].1,
            "Sentry sentry_version=7, sentry_key=pubkey, sentry_client=luchd/0.4.0"
        );
        let body = String::from_utf8(sent[0].2.clone()).unwrap();
        let lines: Vec<&str> = body.lines().collect();
        let header: Value = serde_json::from_str(lines[0]).unwrap();
        let item: Value = serde_json::from_str(lines[1]).unwrap();
        let ev: Value = serde_json::from_str(lines[2]).unwrap();
        assert_eq!(item["type"], "event");
        assert_eq!(item["length"], lines[2].len());
        assert_eq!(header["event_id"], ev["event_id"]);
        assert_eq!(ev["event_id"].as_str().unwrap().len(), 32);
        assert_eq!(pending(&spool).len(), 1, "the one that must wait is kept");
        assert!(!allowed(&spool, a["signature"].as_str().unwrap(), now + 1));
        assert!(allowed(&spool, "other", now + 1), "not sent: not marked");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_refusal_for_good_drops_the_report() {
        let d = temp("refused");
        let spool = d.join(SPOOL);
        let mut a = sample(&d);
        a["time"] = json!(100);
        keep(&spool, &a, 1).unwrap();
        let dsn = Dsn::parse("http://k@127.0.0.1:9/3").unwrap();
        let post = |_: &str, _: &str, _: &[u8]| Ok(403);
        assert_eq!(
            flush_spool(&spool, &dsn, "x/1", 200, &post),
            [Outcome::Dropped]
        );
        assert!(pending(&spool).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn urls_split() {
        assert_eq!(
            split_url("https://reports.example.org/api/7/envelope/"),
            Some((
                true,
                "reports.example.org".into(),
                443,
                "/api/7/envelope/".into()
            ))
        );
        assert_eq!(
            split_url("http://127.0.0.1:8000/x"),
            Some((false, "127.0.0.1".into(), 8000, "/x".into()))
        );
        assert_eq!(
            split_url("http://[::1]:9/"),
            Some((false, "::1".into(), 9, "/".into()))
        );
        assert_eq!(split_url("ftp://x/"), None);
    }

    #[test]
    fn posting_over_plain_http_reads_the_status() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut c, _) = l.accept().unwrap();
            let mut got = Vec::new();
            let mut b = [0u8; 4096];
            while !String::from_utf8_lossy(&got).ends_with("body!") {
                let n = c.read(&mut b).unwrap();
                assert!(n > 0);
                got.extend(&b[..n]);
            }
            c.write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
            String::from_utf8(got).unwrap()
        });
        let status = post(
            &format!("http://127.0.0.1:{port}/api/3/envelope/"),
            "Sentry k",
            b"body!",
        );
        assert_eq!(status, Ok(202));
        let req = server.join().unwrap();
        assert!(
            req.starts_with("POST /api/3/envelope/ HTTP/1.1\r\n"),
            "{req}"
        );
        assert!(req.contains(&format!("\r\nHost: 127.0.0.1:{port}\r\n")));
        assert!(req.contains("\r\nX-Sentry-Auth: Sentry k\r\n"));
        assert!(req.contains("\r\nContent-Type: application/x-sentry-envelope\r\n"));
        assert!(req.contains("\r\nContent-Length: 5\r\n"));
    }
}
