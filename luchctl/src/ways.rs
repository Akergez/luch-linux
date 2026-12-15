//! The ways luchd reaches a TV, in words (assets/transports/ways.json, shared with every app): the WAY and CAN
//! columns of `list`, and `ways`, which says what each way to a TV is and why one would pick it.

use serde_json::Value;
use std::sync::LazyLock;

static WAYS: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../assets/transports/ways.json")).expect("ways.json")
});

/// A way whose screen shows within this many ms is "fast": fit for games and a pen.
const FAST_MS: u64 = 50;
/// A screen that shows this late (ms, luchd's `screen_ms`) or later is marked slow: DLNA's live video.
const SLOW_MS: u64 = 1000;

/// Whether luchd says a row's screen (or a way's) shows seconds late (`screen_ms`).
fn slow(v: &Value) -> bool {
    v["screen_ms"].as_u64().is_some_and(|ms| ms >= SLOW_MS)
}

/// The badges as `list` and `ways` print them: `mirror(slow)` where the screen shows seconds late.
fn printed(badges: &[&str], slow: bool) -> String {
    badges
        .iter()
        .map(|b| match *b {
            "mirror" if slow => "mirror(slow)",
            b => b,
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// The way a transport is, from luchd's kind and id: a browser running the web receiver has a "web-" id, Miracast
/// over the network says so in `via` or its id. None for a kind these words do not know yet.
pub fn way_of(kind: &str, id: &str, via: &str) -> Option<String> {
    if id.starts_with("web-") {
        return Some("browser".into());
    }
    if kind == "miracast" && (via == "mice" || id.starts_with("mice:")) {
        return Some("mice".into());
    }
    let known = |k: &str| WAYS["ways"].get(k).is_some();
    if known(kind) {
        return Some(kind.into());
    }
    match id.split_once(':') {
        Some((prefix, _)) if kind.is_empty() && known(prefix) => Some(prefix.into()),
        None if kind.is_empty() => Some("luch".into()),
        _ => None,
    }
}

fn strings(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// What a transport can: what luchd says, else what its way can in general.
fn can_of(t: &Value, way: Option<&str>) -> Vec<String> {
    if t["can"].is_array() {
        return strings(&t["can"]);
    }
    way.map(|w| strings(&WAYS["ways"][w]["can"]))
        .unwrap_or_default()
}

/// The badges of a way, in a fixed order: fast, mirror, media, audio (sound only), speaker (no screen).
pub fn badges(way: Option<&str>, can: &[String], screen: bool) -> Vec<&'static str> {
    let has = |c: &str| can.iter().any(|x| x == c);
    let mut out = Vec::new();
    let slowest = way.and_then(|w| WAYS["ways"][w]["screen_ms"][1].as_u64());
    if slowest.is_some_and(|ms| ms <= FAST_MS) {
        out.push("fast");
    }
    if has("mirror") {
        out.push("mirror");
    }
    if has("media") || has("photo") {
        out.push("media");
    }
    if has("audio") && !has("mirror") && !has("media") {
        out.push("audio");
    }
    if !screen {
        out.push("speaker");
    }
    out
}

/// One way to a TV, as `ways` shows it.
#[derive(Debug, PartialEq)]
pub struct Way {
    pub way: Option<String>,
    pub kind: String,
    pub id: String,
    pub can: Vec<String>,
    pub badges: Vec<&'static str>,
    /// Its screen shows seconds late (luchd's `screen_ms`: DLNA's live video).
    pub slow: bool,
}

impl Way {
    pub fn tag(&self) -> &str {
        self.way.as_deref().unwrap_or(&self.kind)
    }

    pub fn name(&self) -> String {
        self.way
            .as_deref()
            .and_then(|w| WAYS["ways"][w]["name"]["en"].as_str())
            .unwrap_or(&self.kind)
            .to_string()
    }

    /// What it is and why one would pick it; the line without the screen when this way cannot show it here.
    pub fn line(&self) -> String {
        let Some(w) = self.way.as_deref() else {
            return String::new();
        };
        let entry = &WAYS["ways"][w];
        let no_mirror =
            !self.can.iter().any(|c| c == "mirror") && entry["line_no_mirror"].is_object();
        entry[if no_mirror { "line_no_mirror" } else { "line" }]["en"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    /// What this way cannot do that a person may look for, each with why.
    pub fn missing(&self) -> Vec<String> {
        let Some(_) = self.way else {
            return Vec::new();
        };
        let has = |c: &str| self.can.iter().any(|x| x == c);
        let mut out = Vec::new();
        if !has("mirror") {
            out.push(greyed("mirror", &self.name()));
        }
        if !has("media") && !has("photo") {
            out.push(greyed("media", &self.name()));
        }
        out
    }
}

fn greyed(what: &str, way: &str) -> String {
    WAYS["greyed"][what]["en"]
        .as_str()
        .unwrap_or_default()
        .replace("{way}", way)
}

/// Every way to a row's TV, the one luchd uses first. `device` is the row from Devices, or null (an older luchd):
/// then the id tells.
pub fn of(id: &str, device: &Value) -> Vec<Way> {
    let screen = device["screen"].as_bool().unwrap_or(true);
    let transports = match device["transports"].as_array() {
        Some(t) if !t.is_empty() => t.clone(),
        _ => vec![serde_json::json!({
            "kind": device["kind"].as_str().unwrap_or(""),
            "id": device["id"].as_str().unwrap_or(id),
            "can": device["can"],
        })],
    };
    transports
        .iter()
        .map(|t| {
            let kind = t["kind"].as_str().unwrap_or("").to_string();
            let tid = t["id"].as_str().unwrap_or(id).to_string();
            let way = way_of(&kind, &tid, t["via"].as_str().unwrap_or(""));
            let can = can_of(t, way.as_deref());
            Way {
                badges: badges(way.as_deref(), &can, screen),
                slow: slow(t),
                kind: if kind.is_empty() {
                    way.clone().unwrap_or_default()
                } else {
                    kind
                },
                way,
                id: tid,
                can,
            }
        })
        .collect()
}

/// The row from Devices with this id, or null.
pub fn device<'a>(devices: &'a Value, id: &str) -> &'a Value {
    devices
        .as_array()
        .and_then(|a| a.iter().find(|d| d["id"] == id))
        .unwrap_or(&Value::Null)
}

/// The TV's volume and battery as `Devices` tells them for its row (`🔊 35% · 🔋 80%`), empty when not known.
pub fn levels(device: &Value) -> &str {
    device["levels"]["text"].as_str().unwrap_or("")
}

/// What the TV shows as `Devices` tells it for its row (`▶ showing Film from Phone`, PROTOCOL.md 4o), empty when
/// nothing is.
pub fn show(device: &Value) -> &str {
    device["show"]["text"].as_str().unwrap_or("")
}

/// The controls `Devices` offers for the TV's show, as `control` takes them (`pause`, `skip -10`).
pub fn buttons(device: &Value) -> Vec<String> {
    device["show"]["buttons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| {
            let what = b["do"].as_str()?;
            Some(match b["by"].as_f64() {
                Some(by) => format!("{what} {by}"),
                None => what.to_string(),
            })
        })
        .collect()
}

/// Every id of the row `id` is one of (its own and its ways'), for matching luchd's signals by row.
pub fn row_ids(devices: &Value, id: &str) -> Vec<String> {
    let row = devices.as_array().into_iter().flatten().find(|d| {
        d["id"] == id
            || d["transports"]
                .as_array()
                .is_some_and(|t| t.iter().any(|w| w["id"] == id))
    });
    let mut ids = vec![id.to_string()];
    if let Some(r) = row {
        ids.extend(r["id"].as_str().map(String::from));
        for w in r["transports"].as_array().into_iter().flatten() {
            ids.extend(w["id"].as_str().map(String::from));
        }
    }
    ids.dedup();
    ids
}

/// The rows where this computer's own show plays that may move (`Devices`' `move`, PROTOCOL.md 4p).
pub fn moving_from(devices: &Value) -> Vec<String> {
    devices
        .as_array()
        .into_iter()
        .flatten()
        .filter(|d| d["move"].as_array().is_some_and(|m| !m.is_empty()))
        .filter_map(|d| d["id"].as_str().map(String::from))
        .collect()
}

/// The entries under the row's "Move to", as luchd words them (`Bedroom TV — does not play videos`).
pub fn move_labels(device: &Value) -> Vec<String> {
    device["move"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| m["label"].as_str().map(String::from))
        .collect()
}

/// The TV `key` (its id, or its name in any case) among the row's "Move to": its id, or why it cannot be.
pub fn move_to(device: &Value, key: &str) -> Result<String, String> {
    let items = device["move"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return Err("nothing of this computer's plays there to move".into());
    }
    let name = |m: &Value| {
        let label = m["label"].as_str().unwrap_or("");
        match m["reason"].as_str() {
            Some(r) => label
                .strip_suffix(&format!(" — {r}"))
                .unwrap_or(label)
                .to_string(),
            None => label.to_string(),
        }
    };
    let hits: Vec<&Value> = items
        .iter()
        .filter(|m| m["id"] == key || name(m).eq_ignore_ascii_case(key))
        .collect();
    match hits.as_slice() {
        [one] if one["enabled"] == true => Ok(one["id"].as_str().unwrap_or("").to_string()),
        [one] => Err(one["label"].as_str().unwrap_or(key).to_string()),
        [] => Err(format!(
            "no '{key}' to move to; it can go to: {}",
            move_labels(device).join(", ")
        )),
        _ => Err(format!("'{key}' is ambiguous, use the id")),
    }
}

/// `list`'s last column: the levels, then what the TV shows.
pub fn with_show(device: &Value) -> String {
    [levels(device), show(device)]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · ")
}

/// `list`'s WAY column: every way, the one in use first ("cast/dlna"); and CAN: its badges ("media").
pub fn columns(id: &str, device: &Value) -> (String, String) {
    let ways = of(id, device);
    let tags: Vec<&str> = ways.iter().map(Way::tag).collect();
    // A screen seconds late (DLNA's live video, the way the row's screen takes) is marked where it is offered.
    let mut can = ways
        .first()
        .map(|w| printed(&w.badges, slow(device)))
        .unwrap_or_default();
    // Sound alone that plays seconds late (a Cast group, a DLNA speaker) says how late.
    // Only where sound alone is what the row is for (a speaker), not next to a TV's videos.
    let speaker = ways
        .first()
        .is_some_and(|w| w.badges.iter().any(|b| *b == "audio" || *b == "speaker"));
    if let Some(ms) = device["sound_ms"]
        .as_u64()
        .filter(|ms| *ms >= 1000 && speaker)
    {
        can = format!("{can},~{}s", (ms + 500) / 1000);
    }
    (
        tags.join("/"),
        if can.is_empty() { "-".into() } else { can },
    )
}

/// `ways`: each way to the TV on a line, the automatic one marked, then what the way in use cannot do.
pub fn explain(id: &str, device: &Value, name: &str) -> String {
    let ways = of(id, device);
    let mut out = format!("{name}: how luchd reaches it (`cast --way <kind>` picks another one)\n");
    for (i, w) in ways.iter().enumerate() {
        let auto = if i == 0 { " (automatic)" } else { "" };
        let badges = if w.badges.is_empty() {
            String::new()
        } else {
            format!(" [{}]", printed(&w.badges, w.slow))
        };
        out += &format!(
            "{} {:<9} {}{auto}{badges}\n    {}\n",
            if i == 0 { "*" } else { " " },
            w.kind,
            w.name(),
            w.line()
        );
    }
    if let Some(first) = ways.first() {
        for m in first.missing() {
            out += &format!("  - {m}\n");
        }
    }
    out
}

/// The id of a TV's way of a kind ("airplay", "cast", "dlna"...): `mirror --way` sends the picture that way rather
/// than the automatic one.
pub fn way_id(id: &str, device: &Value, kind: &str) -> Result<String, String> {
    let ways = of(id, device);
    ways.iter()
        .find(|w| w.kind == kind || w.way.as_deref() == Some(kind))
        .map(|w| w.id.clone())
        .ok_or_else(|| {
            let kinds: Vec<&str> = ways.iter().map(|w| w.kind.as_str()).collect();
            format!("no {kind} way to it; it has {}", kinds.join(", "))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// `move`: the TV by id or name among the row's entries; a greyed one says why; the rows it can come from.
    #[test]
    fn move_finds_the_tv_among_the_rows_entries() {
        let row = json!({"id": "cast:1", "move": [
            {"id": "luch-2", "label": "Bedroom TV", "enabled": true},
            {"id": "dlna:3", "label": "Kitchen TV — cannot show this screen", "enabled": false, "reason": "cannot show this screen"}]});
        assert_eq!(move_to(&row, "bedroom tv"), Ok("luch-2".into()));
        assert_eq!(move_to(&row, "luch-2"), Ok("luch-2".into()));
        assert_eq!(
            move_to(&row, "Kitchen TV"),
            Err("Kitchen TV — cannot show this screen".into())
        );
        let none = move_to(&row, "Garage").unwrap_err();
        assert!(none.contains("Bedroom TV, Kitchen TV"), "{none}");
        assert!(move_to(&json!({"id": "x"}), "Bedroom TV").is_err());
        let devices = json!([row, {"id": "luch-2"}, {"id": "y", "move": []}]);
        assert_eq!(moving_from(&devices), ["cast:1"]);
        let devices = json!([{"id": "cast:1", "transports": [{"id": "cast:1"}, {"id": "dlna:2"}]}]);
        let ids = row_ids(&devices, "dlna:2");
        assert!(ids.contains(&"cast:1".to_string()) && ids.contains(&"dlna:2".to_string()));
        assert_eq!(row_ids(&devices, "other"), ["other"]);
    }

    fn cast_and_dlna() -> Value {
        json!({"id": "cast:1c4f", "name": "Living room TV", "kind": "cast", "can": ["media", "photo", "rate"],
            "transports": [
                {"kind": "cast", "id": "cast:1c4f", "can": ["media", "photo", "volume", "subs", "rate"], "control_ms": 150},
                {"kind": "dlna", "id": "dlna:5f1c", "can": ["media", "photo", "volume", "subs"], "control_ms": 600}]})
    }

    /// `list` says the TV's show after its levels; `control` lists its buttons as it takes them (PROTOCOL.md 4o).
    #[test]
    fn the_show_follows_the_levels_and_its_buttons_read_as_commands() {
        let tv = json!({"levels": {"text": "🔊 35%"}, "show": {"text": "▶ showing Film from Phone",
            "buttons": [{"do": "pause", "label": "Pause"}, {"do": "skip", "by": -10, "label": "Back 10 s"}]}});
        assert_eq!(with_show(&tv), "🔊 35% · ▶ showing Film from Phone");
        assert_eq!(buttons(&tv), ["pause", "skip -10"]);
        assert_eq!(with_show(&json!({"levels": {"text": "🔊 35%"}})), "🔊 35%");
        assert_eq!(with_show(&json!({})), "");
    }

    #[test]
    fn mirror_way_picks_the_transport_of_that_kind() {
        let tv = cast_and_dlna();
        assert_eq!(way_id("cast:1c4f", &tv, "dlna").unwrap(), "dlna:5f1c");
        assert_eq!(way_id("cast:1c4f", &tv, "cast").unwrap(), "cast:1c4f");
        let e = way_id("cast:1c4f", &tv, "airplay").unwrap_err();
        assert!(e.contains("cast, dlna"), "{e}");
    }

    #[test]
    fn every_way_has_its_words_and_every_luchd_kind_a_way() {
        for (way, w) in WAYS["ways"].as_object().unwrap() {
            for lang in ["en", "ru", "uk"] {
                assert!(
                    w["name"][lang].is_string() && w["line"][lang].is_string(),
                    "{way} {lang}"
                );
            }
        }
        let tv = include_str!("../../luchd/src/tv/mod.rs");
        let kinds: Vec<&str> = tv
            .lines()
            .filter_map(|l| {
                l.trim()
                    .strip_prefix("Kind::")?
                    .split_once(" => \"")?
                    .1
                    .strip_suffix("\",")
            })
            .collect();
        assert!(
            kinds.contains(&"luch") && kinds.contains(&"dlna"),
            "{kinds:?}"
        );
        for k in kinds {
            assert_eq!(way_of(k, "", "").as_deref(), Some(k));
        }
    }

    #[test]
    fn the_way_comes_from_the_kind_then_the_id() {
        assert_eq!(way_of("luch", "web-7d0b", "").as_deref(), Some("browser"));
        assert_eq!(way_of("miracast", "mice:pc", "").as_deref(), Some("mice"));
        assert_eq!(
            way_of("miracast", "miracast:pc", "mice").as_deref(),
            Some("mice")
        );
        assert_eq!(
            way_of("miracast", "miracast:pc", "").as_deref(),
            Some("miracast")
        );
        assert_eq!(way_of("", "dlna:5f1c", "").as_deref(), Some("dlna"));
        assert_eq!(way_of("", "3f0c2a8e-9d1b", "").as_deref(), Some("luch"));
        assert_eq!(way_of("roku", "roku:1", ""), None);
    }

    #[test]
    fn badges_say_what_the_way_can_and_only_luch_is_fast() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            badges(Some("luch"), &s(&["mirror", "media", "audio"]), true),
            ["fast", "mirror", "media"]
        );
        assert_eq!(
            badges(Some("browser"), &s(&["mirror", "media"]), true),
            ["mirror", "media"]
        );
        assert_eq!(
            badges(Some("cast"), &s(&["media", "rate"]), true),
            ["media"]
        );
        assert_eq!(
            badges(Some("airplay"), &s(&["audio", "volume"]), false),
            ["audio", "speaker"]
        );
    }

    #[test]
    fn a_speaker_says_how_late_its_sound_plays() {
        let group = json!({"id": "cast:g", "kind": "cast", "can": ["audio", "volume"], "screen": false,
                           "sound_ms": 3000, "transports": [{"kind": "cast", "id": "cast:g", "can": ["audio", "volume"]}]});
        assert_eq!(
            columns("cast:g", &group),
            ("cast".to_string(), "audio,speaker,~3s".to_string())
        );
        let tv = json!({"id": "dlna:t", "kind": "dlna", "can": ["media", "photo", "audio"], "sound_ms": 3000,
                        "transports": [{"kind": "dlna", "id": "dlna:t", "can": ["media", "photo", "audio"]}]});
        assert_eq!(
            columns("dlna:t", &tv).1,
            "media",
            "a TV's videos are not late"
        );
    }

    /// A TV with DLNA alone shows the screen seconds late: `list` says `mirror(slow)`, and so does its way in `ways`;
    /// a TV whose screen goes another way (Miracast) is not slow, though its DLNA way still is.
    #[test]
    fn a_screen_seconds_late_is_marked_slow() {
        let dlna =
            |can: Value| json!({"kind": "dlna", "id": "dlna:t", "can": can, "screen_ms": 3000});
        let tv = json!({"id": "dlna:t", "kind": "dlna", "can": ["mirror", "media", "photo", "audio"],
            "mirror": "dlna", "screen_ms": 3000, "transports": [dlna(json!(["mirror", "media", "photo", "audio"]))]});
        assert_eq!(
            columns("dlna:t", &tv),
            ("dlna".to_string(), "mirror(slow),media".to_string())
        );
        let text = explain("dlna:t", &tv, "Kitchen TV");
        assert!(
            text.contains("* dlna      DLNA (automatic) [mirror(slow),media]\n    \
                 Almost any smart TV and many speakers: videos, photos and this computer's sound; the screen too, \
                 but several seconds late (a last resort)\n"),
            "{text}"
        );
        let both = json!({"id": "dlna:t", "kind": "dlna", "can": ["mirror", "media"], "mirror": "miracast",
            "transports": [dlna(json!(["mirror", "media"])),
                           {"kind": "miracast", "id": "miracast:t", "can": ["mirror"], "via": "mice"}]});
        assert_eq!(columns("dlna:t", &both).1, "mirror,media");
        assert!(explain("dlna:t", &both, "TV").contains("[mirror(slow),media]"));
    }

    #[test]
    fn the_levels_are_the_rows_text() {
        let devices = json!([{"id": "a", "levels": {"text": "🔊 35% · 🔋 80%", "volume": 35, "muted": false}},
                             {"id": "b"}]);
        assert_eq!(levels(device(&devices, "a")), "🔊 35% · 🔋 80%");
        assert_eq!(levels(device(&devices, "b")), "");
        assert_eq!(levels(device(&Value::Null, "a")), "");
    }

    #[test]
    fn list_shows_every_way_and_what_the_one_in_use_can() {
        assert_eq!(
            columns("cast:1c4f", &cast_and_dlna()),
            ("cast/dlna".into(), "media".into())
        );
        // An older luchd without Devices: the id tells.
        assert_eq!(
            columns("3f0c2a8e", &Value::Null),
            ("luch".into(), "fast,mirror,media".into())
        );
        assert_eq!(columns("web-7d0b", &Value::Null).0, "browser");
        let devices = json!([cast_and_dlna()]);
        assert_eq!(device(&devices, "cast:1c4f")["name"], "Living room TV");
        assert!(device(&devices, "dlna:5f1c").is_null());
    }

    #[test]
    fn ways_explains_each_way_and_what_is_missing() {
        let text = explain("cast:1c4f", &cast_and_dlna(), "Living room TV");
        assert_eq!(
            text,
            "Living room TV: how luchd reaches it (`cast --way <kind>` picks another one)\n\
             * cast      Google Cast (automatic) [media]\n    \
             Chromecast, Google TV: videos and photos in full quality, ~2 s to start\n\
             \x20 dlna      DLNA [media]\n    \
             Almost any smart TV and many speakers: videos, photos and this computer's sound; seconds late\n\
             \x20 - Google Cast cannot show this screen\n"
        );
        let luch = explain("3f0c2a8e", &Value::Null, "Living room TV");
        assert!(
            luch.contains("* luch      Luch (automatic) [fast,mirror,media]"),
            "{luch}"
        );
        assert!(!luch.contains("  - "), "{luch}");
    }

    /// A projector with a Luch receiver and an AirPlay 1 receiver app (sound plain, screen only by FairPlay), as
    /// luchd's Devices gives it: a screen, and AirPlay its second way, for sound only.
    #[test]
    fn a_tv_with_airplay_1_beside_luch_shows_both_and_airplay_for_sound() {
        let row = json!({"id": "3f0c2a8e", "name": "Projector", "kind": "luch",
            "can": ["mirror", "media", "photo", "audio", "volume", "rate", "subs", "doc", "apps"],
            "transports": [
                {"kind": "luch", "id": "3f0c2a8e", "can": ["mirror", "media", "photo", "audio", "volume"]},
                {"kind": "airplay", "id": "airplay:0200005e1022", "can": ["audio", "volume"]}]});
        assert_eq!(
            columns("3f0c2a8e", &row),
            ("luch/airplay".into(), "fast,mirror,media".into())
        );
        let text = explain("3f0c2a8e", &row, "Projector");
        assert!(
            text.contains(
                "  airplay   AirPlay [audio]\n    \
                 HomePod, AirPlay speakers, TVs with AirPlay 1: this computer's sound\n"
            ),
            "{text}"
        );
    }
}
