//! luchd's log: every line goes to stderr (the journal, when luchd runs as the systemd unit) and the last ones are
//! also kept here, for the automatic reports (luch_proto::crash) to carry: a failure is then seen with what led to it,
//! wherever luchd's stderr went. `eprintln!` in luchd is this (main.rs).

use std::collections::VecDeque;
use std::sync::Mutex;

/// The lines kept: the ones a report carries.
pub const LINES: usize = 200;
/// A line kept at most this long (bytes, on a character boundary): one endless line cannot take the whole log.
const LINE_BYTES: usize = 400;

static LAST: Mutex<VecDeque<String>> = Mutex::new(VecDeque::new());

/// Says `s` on stderr and keeps it, with the time of day (UTC).
pub fn line(s: String) {
    std::eprintln!("{s}");
    keep(&s);
}

fn keep(s: &str) {
    let mut cut = s.len().min(LINE_BYTES);
    while !s.is_char_boundary(cut) {
        cut -= 1;
    }
    let stamped = format!("{} {}", clock(), &s[..cut]);
    let Ok(mut last) = LAST.lock() else { return };
    if last.len() == LINES {
        last.pop_front();
    }
    last.push_back(stamped);
}

/// `HH:MM:SS` of now, UTC.
fn clock() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
        % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

/// The lines kept, oldest first. Never waits (a panic may come while a line is being kept): empty then.
pub fn last() -> Vec<String> {
    LAST.try_lock()
        .map(|l| l.iter().cloned().collect())
        .unwrap_or_default()
}

/// What luchd tells its reports of this computer, once at its start: the desktop and its session, the GPUs and
/// their kernel drivers, a VA driver asked for, a Flatpak sandbox; GStreamer's and PipeWire's versions as soon as
/// GStreamer is up (in its own thread: loading its registry may take a while).
pub fn describe_setup() {
    let env = |k: &str| std::env::var(k).unwrap_or_default();
    luch_proto::crash::set_tag(
        "desktop",
        &desktop_words(&env("XDG_CURRENT_DESKTOP"), &env("XDG_SESSION_TYPE")),
    );
    luch_proto::crash::set_tag("gpu", &gpu_words(&cards()));
    luch_proto::crash::set_tag("va_driver", &env("LIBVA_DRIVER_NAME"));
    luch_proto::crash::set_tag(
        "flatpak",
        if std::path::Path::new("/.flatpak-info").exists() {
            "yes"
        } else {
            "no"
        },
    );
    std::thread::spawn(|| {
        if gstreamer::init().is_err() {
            return;
        }
        luch_proto::crash::set_extra("gstreamer", &gstreamer::version_string());
        // The PipeWire plugin carries PipeWire's version.
        if let Some(pw) = gstreamer::Registry::get().find_plugin("pipewire") {
            luch_proto::crash::set_extra("pipewire", &pw.version());
        }
    });
}

/// The GPU behind a render node (`/dev/dri/renderD128`), as gpu_words names it: "AMD amdgpu"; "unknown" when
/// /sys does not say.
pub fn node_gpu(node: &str) -> String {
    let Some(name) = std::path::Path::new(node).file_name() else {
        return "unknown".into();
    };
    let dev = std::path::Path::new("/sys/class/drm")
        .join(name)
        .join("device");
    match std::fs::read_to_string(dev.join("vendor")) {
        Ok(vendor) => {
            let driver = std::fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            gpu_words(&[(vendor, driver)])
        }
        Err(_) => "unknown".into(),
    }
}

/// The desktop and its session, as `XDG_CURRENT_DESKTOP` and `XDG_SESSION_TYPE` say them: "KDE (wayland)".
fn desktop_words(desktop: &str, session: &str) -> String {
    let desktop = if desktop.trim().is_empty() {
        "unknown"
    } else {
        desktop.trim()
    };
    match session.trim() {
        "" => desktop.to_string(),
        s => format!("{desktop} ({s})"),
    }
}

/// The GPUs (their PCI vendor id, their kernel driver), named: "AMD amdgpu, NVIDIA nvidia".
fn gpu_words(cards: &[(String, String)]) -> String {
    let mut all: Vec<String> = cards
        .iter()
        .map(|(vendor, driver)| {
            let name = match vendor.trim().trim_start_matches("0x") {
                "1002" => "AMD",
                "10de" => "NVIDIA",
                "8086" => "Intel",
                "1af4" => "virtio",
                "15ad" => "VMware",
                "1234" => "QEMU",
                v => return format!("{v} {driver}").trim().to_string(),
            };
            format!("{name} {driver}").trim().to_string()
        })
        .collect();
    all.sort();
    all.dedup();
    if all.is_empty() {
        "none".into()
    } else {
        all.join(", ")
    }
}

/// /sys/class/drm's cards: their PCI vendor id and kernel driver.
pub(crate) fn cards() -> Vec<(String, String)> {
    let Ok(dir) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    dir.flatten()
        .filter(|e| {
            let n = e.file_name();
            let n = n.to_string_lossy();
            n.starts_with("card") && !n.contains('-')
        })
        .filter_map(|e| {
            let dev = e.path().join("device");
            let vendor = std::fs::read_to_string(dev.join("vendor")).ok()?;
            let driver = std::fs::read_link(dev.join("driver"))
                .ok()
                .and_then(|d| d.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_default();
            Some((vendor, driver))
        })
        .collect()
}

/// The last lines of the user's journal for PipeWire and its Pulse server, for a report of a failed sound capture:
/// the reason is there, not in the client's error. Empty when there is no journal (no systemd, no access).
pub fn sound_journal() -> String {
    let out = std::process::Command::new("timeout")
        .args([
            "2",
            "journalctl",
            "--user",
            "-u",
            "pipewire-pulse",
            "-u",
            "pipewire",
            "-u",
            "wireplumber",
            "-n",
            "40",
            "--no-pager",
            "-o",
            "short-monotonic",
        ])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// "I don't even know who this is": the setup is in words a developer reads at once.
    #[test]
    fn the_setup_is_named() {
        assert_eq!(desktop_words("KDE", "wayland"), "KDE (wayland)");
        assert_eq!(desktop_words("", ""), "unknown");
        assert_eq!(desktop_words("ubuntu:GNOME", "x11"), "ubuntu:GNOME (x11)");
        let cards = [
            ("0x10de\n".to_string(), "nvidia".to_string()),
            ("0x8086\n".to_string(), "i915".to_string()),
            ("0x10de\n".to_string(), "nvidia".to_string()),
            ("0xabcd\n".to_string(), "".to_string()),
        ];
        assert_eq!(gpu_words(&cards), "Intel i915, NVIDIA nvidia, abcd");
        assert_eq!(gpu_words(&[]), "none");
    }

    #[test]
    fn the_last_lines_are_kept_each_cut_to_its_length() {
        for i in 0..LINES + 50 {
            eprintln!("[luchd] test line {i} {}", "é".repeat(300));
        }
        let kept = last();
        assert_eq!(kept.len(), LINES);
        // Other tests log too, in parallel: ours are there, the newest last, the first ones gone.
        let ours: Vec<&String> = kept.iter().filter(|l| l.contains("test line")).collect();
        assert!(ours
            .last()
            .unwrap()
            .contains(&format!("test line {} ", LINES + 49)));
        assert!(!kept.iter().any(|l| l.contains("test line 0 ")));
        assert!(kept.iter().all(|l| l.len() <= LINE_BYTES + 9));
    }
}
