//! This computer's keyboard, mouse and touch screen driving the shown computer (PROTOCOL.md 4i), as the Android
//! receiver does. They come from the picture's window as GStreamer navigation events (the video sink's own: no
//! device access needed), in the picture's coordinates once videoscale has taken its scaling and the sink its bars
//! out. Nothing goes before the sender's person grants it; then the state goes as datagrams from the video socket,
//! sealed under the session's key when the grant asks for it.
//!
//! Ctrl+Alt+Esc in the window lets go (everything released, nothing sent) and takes control back. A sink does not
//! say when its window loses focus: keys held while nothing at all comes from the window for `QUIET` are let go, so
//! a key released in another window is not held on the shown computer.

use crate::desktop::Prompt;
use crate::session::{line, Out};
#[cfg(feature = "gst")]
use gstreamer as gst;
#[cfg(feature = "gst")]
use gstreamer_video as gst_video;
use luch_proto::{
    crypt::Seal,
    input::{encode, Contact, Keys, Packet, Pointer, Record, Tool},
};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    net::{SocketAddr, UdpSocket},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

/// What a receiver offers in its welcome: what its window can capture.
pub const CAPTURES: [&str; 3] = ["keyboard", "mouse", "touch"];
pub const TOUCH_POINTS: u32 = 10;
/// Resent this often while anything is held or moving; three more times after everything is let go.
const RESEND: Duration = Duration::from_millis(50);
const AFTER_RELEASE: u8 = 3;
/// Each key event is repeated in every datagram for this long, at most `MAX_EVENTS` of them.
const REPEAT_EVENTS: Duration = Duration::from_millis(300);
const MAX_EVENTS: usize = 32;
/// Keys held while the window has said nothing this long are let go (see the module's note on focus).
const QUIET: Duration = Duration::from_millis(1500);

/// One thing the window saw, in fractions of the picture (0..1 from its left/top edge).
#[derive(Clone, Debug, PartialEq)]
pub enum Nav {
    Move(f64, f64),
    /// Relative pointer motion in logical pixels (from Wayland zwp_relative_pointer_v1).
    RelMove(f64, f64),
    /// `bit`: the pointer record's (0 left, 1 right, 2 middle, 3 back, 4 forward).
    Button {
        bit: u8,
        down: bool,
        at: (f64, f64),
    },
    /// Mouse button without absolute position (when pointer is locked in relative mode).
    RelButton {
        bit: u8,
        down: bool,
    },
    /// Notches, positive up / right (GStreamer's sign).
    Scroll {
        dx: f64,
        dy: f64,
    },
    /// An X keysym name, as the sinks give keys.
    Key {
        name: String,
        down: bool,
    },
    /// A raw Linux evdev keycode (from Wayland wl_keyboard, layout-independent).
    EvdevKey {
        code: u16,
        down: bool,
    },
    /// `at` None: lifted.
    Touch {
        id: u32,
        at: Option<(f64, f64)>,
        pressure: f64,
    },
    /// Explicit pause/resume from the native Wayland host so pointer-lock, shortcuts-inhibit,
    /// and input forwarding can never desynchronize.
    SetPaused(bool),
}

/// A navigation event as `Nav`, its coordinates divided by the picture's `size`; None for others (commands).
#[cfg(feature = "gst")]
pub fn nav(event: &gst::EventRef, size: (u32, u32)) -> Option<Nav> {
    use gst_video::NavigationEvent as N;
    let f = |x: f64, y: f64| {
        (
            (x / size.0.max(1) as f64).clamp(0.0, 1.0),
            (y / size.1.max(1) as f64).clamp(0.0, 1.0),
        )
    };
    let bit = |b: i32| match b {
        1 => Some(0),
        3 => Some(1),
        2 => Some(2),
        8 => Some(3),
        9 => Some(4),
        _ => None,
    };
    if let Some(t) = touch(event, &f) {
        return Some(t);
    }
    Some(match N::parse(event).ok()? {
        N::MouseMove { x, y, .. } => {
            let (x, y) = f(x, y);
            Nav::Move(x, y)
        }
        N::MouseButtonPress { button, x, y, .. } => Nav::Button {
            bit: bit(button)?,
            down: true,
            at: f(x, y),
        },
        N::MouseButtonRelease { button, x, y, .. } => Nav::Button {
            bit: bit(button)?,
            down: false,
            at: f(x, y),
        },
        N::MouseScroll {
            delta_x, delta_y, ..
        } => Nav::Scroll {
            dx: delta_x,
            dy: delta_y,
        },
        N::KeyPress { key, .. } => Nav::Key {
            name: key,
            down: true,
        },
        N::KeyRelease { key, .. } => Nav::Key {
            name: key,
            down: false,
        },
        _ => return None,
    })
}

/// A touch of the window, read from the event's structure as GStreamer 1.22 writes it ("touch-down", "touch-motion",
/// "touch-up"): the release is built on Ubuntu 22.04's GStreamer 1.20 (ci.yml's build), whose bindings have no
/// touch events, and runs on newer ones, whose sinks send them. Under 1.20 no sink sends any.
#[cfg(feature = "gst")]
fn touch(event: &gst::EventRef, f: &dyn Fn(f64, f64) -> (f64, f64)) -> Option<Nav> {
    let s = event.structure()?;
    if s.name() != "application/x-gst-navigation" {
        return None;
    }
    let kind = s.get::<&str>("event").ok()?;
    let id = s.get::<u32>("identifier").ok()?;
    let at = |s: &gst::StructureRef| {
        Some(f(
            s.get::<f64>("pointer_x").ok()?,
            s.get::<f64>("pointer_y").ok()?,
        ))
    };
    match kind {
        "touch-down" | "touch-motion" => Some(Nav::Touch {
            id,
            at: Some(at(s)?),
            pressure: s.get::<f64>("pressure").unwrap_or(0.0),
        }),
        "touch-up" => Some(Nav::Touch {
            id,
            at: None,
            pressure: 0.0,
        }),
        _ => None,
    }
}

/// The Linux evdev code of the key an X keysym name stands for, on a US layout (a shifted symbol is its key's).
pub fn evdev_key(name: &str) -> Option<u16> {
    if let [c] = name.as_bytes() {
        let c = c.to_ascii_lowercase();
        const LETTERS: &[u8; 26] = b"abcdefghijklmnopqrstuvwxyz";
        const CODES: [u16; 26] = [
            30, 48, 46, 32, 18, 33, 34, 35, 23, 36, 37, 38, 50, 49, 24, 25, 16, 19, 31, 20, 22, 47,
            17, 45, 21, 44,
        ];
        if let Some(i) = LETTERS.iter().position(|l| *l == c) {
            return Some(CODES[i]);
        }
        if c.is_ascii_digit() {
            return Some(if c == b'0' { 11 } else { (c - b'0') as u16 + 1 });
        }
    }
    if let Some(n) = name.strip_prefix('F').and_then(|n| n.parse::<u16>().ok()) {
        return match n {
            1..=10 => Some(58 + n),
            11 => Some(87),
            12 => Some(88),
            13..=24 => Some(170 + n), // KEY_F13 is 183
            _ => None,
        };
    }
    Some(match name {
        "Escape" => 1,
        "exclam" => 2,
        "at" => 3,
        "numbersign" => 4,
        "dollar" => 5,
        "percent" => 6,
        "asciicircum" => 7,
        "ampersand" => 8,
        "asterisk" => 9,
        "parenleft" => 10,
        "parenright" => 11,
        "minus" | "underscore" => 12,
        "equal" | "plus" => 13,
        "BackSpace" => 14,
        "Tab" | "ISO_Left_Tab" => 15,
        "bracketleft" | "braceleft" => 26,
        "bracketright" | "braceright" => 27,
        "Return" => 28,
        "Control_L" => 29,
        "semicolon" | "colon" => 39,
        "apostrophe" | "quotedbl" => 40,
        "grave" | "asciitilde" => 41,
        "Shift_L" => 42,
        "backslash" | "bar" => 43,
        "comma" | "less" => 51,
        "period" | "greater" => 52,
        "slash" | "question" => 53,
        "Shift_R" => 54,
        "KP_Multiply" => 55,
        "Alt_L" | "Meta_L" => 56,
        "space" => 57,
        "Caps_Lock" => 58,
        "Num_Lock" => 69,
        "Scroll_Lock" => 70,
        "KP_7" | "KP_Home" => 71,
        "KP_8" | "KP_Up" => 72,
        "KP_9" | "KP_Prior" | "KP_Page_Up" => 73,
        "KP_Subtract" => 74,
        "KP_4" | "KP_Left" => 75,
        "KP_5" | "KP_Begin" => 76,
        "KP_6" | "KP_Right" => 77,
        "KP_Add" => 78,
        "KP_1" | "KP_End" => 79,
        "KP_2" | "KP_Down" => 80,
        "KP_3" | "KP_Next" | "KP_Page_Down" => 81,
        "KP_0" | "KP_Insert" => 82,
        "KP_Decimal" | "KP_Delete" => 83,
        "less_greater" => 86,
        "KP_Enter" => 96,
        "Control_R" => 97,
        "KP_Divide" => 98,
        "Print" | "Sys_Req" => 99,
        "Alt_R" | "ISO_Level3_Shift" | "Meta_R" => 100,
        "Home" => 102,
        "Up" => 103,
        "Prior" | "Page_Up" => 104,
        "Left" => 105,
        "Right" => 106,
        "End" => 107,
        "Down" => 108,
        "Next" | "Page_Down" => 109,
        "Insert" => 110,
        "Delete" => 111,
        "Pause" | "Break" => 119,
        "Super_L" => 125,
        "Super_R" => 126,
        "Menu" => 127,
        _ => return None,
    })
}

const KEY_LEFTCTRL: u16 = 29;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_LEFTALT: u16 = 56;
const KEY_RIGHTALT: u16 = 100;
const KEY_ESC: u16 = 1;

/// The sender's grant (PROTOCOL.md 4i `input`).
struct Grant {
    token: u64,
    seal: Option<Seal>,
    accept: BTreeSet<String>,
}

/// What the session's control and its input thread share.
#[derive(Default)]
pub struct Shared {
    grant: Mutex<Option<Grant>>,
    /// The sender's person said no: nothing more is asked in this session.
    refused: AtomicBool,
    /// Where the video comes from: input goes back there, on the video socket.
    dest: Mutex<Option<SocketAddr>>,
}

impl Shared {
    /// The video's source, seen by the video thread: where the datagrams go.
    pub fn video_from(&self, from: SocketAddr) {
        let mut d = self.dest.lock().unwrap();
        if d.is_none() {
            *d = Some(from);
        }
    }

    /// The sender's `input` message. `key`: the session's media key, for a grant that asks for sealed input.
    pub fn answer(&self, v: &Value, key: Option<&[u8]>) {
        match v["grant"].as_str() {
            Some("once" | "always") => {
                let token = v["token"]
                    .as_str()
                    .and_then(|t| u64::from_str_radix(t, 16).ok());
                let Some(token) = token else { return };
                let sealed = v["sealed"] == true;
                *self.grant.lock().unwrap() = Some(Grant {
                    token,
                    seal: if sealed {
                        key.and_then(Seal::new)
                    } else {
                        None
                    },
                    accept: v["accept"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|a| a.as_str().map(String::from))
                        .collect(),
                });
            }
            Some("no") => {
                self.refused.store(true, Ordering::Relaxed);
                *self.grant.lock().unwrap() = None;
            }
            Some("off") => *self.grant.lock().unwrap() = None,
            _ => {}
        }
    }

    fn granted(&self) -> bool {
        self.grant.lock().unwrap().is_some()
    }
}

/// The state of what the window controls, as the records carry it.
#[derive(Default)]
struct State {
    seq: u32,
    pointer: Option<Pointer>,
    /// Fractional wheel notches not yet sent.
    wheel_rest: (f64, f64),
    /// Fractional relative pointer motion (in 1/16 logical pixels) not yet sent.
    rel_rest: (f64, f64),
    keys_used: bool,
    next_event: u16,
    events: VecDeque<(u16, u16, bool, Instant)>,
    held: BTreeSet<u16>,
    /// The window's touch ids: the record's id (0..15, kept while down), position and pressure.
    touches: Option<BTreeMap<u32, (u8, u16, u16, u16)>>,
    /// Ctrl+Alt+Esc let go: nothing is sent until it is pressed again.
    paused: bool,
}

fn frac(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

impl State {
    /// Takes one thing the window saw. Returns the device kind it is, for the first request of that kind.
    fn take(&mut self, n: &Nav, now: Instant) -> &'static str {
        match n {
            Nav::Move(x, y) => {
                let p = self.pointer.get_or_insert_with(Pointer::default);
                p.abs = Some((frac(*x), frac(*y)));
                "mouse"
            }
            Nav::RelMove(dx, dy) => {
                let p = self.pointer.get_or_insert_with(Pointer::default);
                p.abs = None;
                self.rel_rest.0 += dx * 16.0;
                self.rel_rest.1 += dy * 16.0;
                let (ix, iy) = (self.rel_rest.0.trunc(), self.rel_rest.1.trunc());
                self.rel_rest = (self.rel_rest.0 - ix, self.rel_rest.1 - iy);
                p.rel = (
                    p.rel.0.wrapping_add(ix as i32),
                    p.rel.1.wrapping_add(iy as i32),
                );
                "mouse"
            }
            Nav::Button { bit, down, at } => {
                let p = self.pointer.get_or_insert_with(Pointer::default);
                p.abs = Some((frac(at.0), frac(at.1)));
                if *down {
                    p.buttons |= 1 << bit;
                } else {
                    p.buttons &= !(1 << bit);
                }
                "mouse"
            }
            Nav::RelButton { bit, down } => {
                let p = self.pointer.get_or_insert_with(Pointer::default);
                p.abs = None;
                if *down {
                    p.buttons |= 1 << bit;
                } else {
                    p.buttons &= !(1 << bit);
                }
                "mouse"
            }
            Nav::Scroll { dx, dy } => {
                let p = self.pointer.get_or_insert_with(Pointer::default);
                // GStreamer's up is positive; the record's down is.
                self.wheel_rest.0 += -dy * 120.0;
                self.wheel_rest.1 += dx * 120.0;
                let (y, x) = (self.wheel_rest.0.trunc(), self.wheel_rest.1.trunc());
                self.wheel_rest = (self.wheel_rest.0 - y, self.wheel_rest.1 - x);
                p.wheel = (
                    p.wheel.0.wrapping_add(y as i32),
                    p.wheel.1.wrapping_add(x as i32),
                );
                "mouse"
            }
            Nav::Key { name, down } => {
                self.keys_used = true;
                let Some(code) = evdev_key(name) else {
                    return "keyboard";
                };
                // A key held down repeats in the sink: the sender repeats it itself.
                if *down == self.held.contains(&code) {
                    return "keyboard";
                }
                if *down {
                    self.held.insert(code);
                } else {
                    self.held.remove(&code);
                }
                self.events.push_back((self.next_event, code, *down, now));
                self.next_event = self.next_event.wrapping_add(1);
                "keyboard"
            }
            Nav::EvdevKey { code, down } => {
                self.keys_used = true;
                let code = *code;
                if *down == self.held.contains(&code) {
                    return "keyboard";
                }
                if *down {
                    self.held.insert(code);
                } else {
                    self.held.remove(&code);
                }
                self.events.push_back((self.next_event, code, *down, now));
                self.next_event = self.next_event.wrapping_add(1);
                "keyboard"
            }
            Nav::Touch { id, at, pressure } => {
                let t = self.touches.get_or_insert_with(BTreeMap::new);
                match at {
                    Some((x, y)) => {
                        let slot = match t.get(id) {
                            Some(c) => Some(c.0),
                            None => (0..TOUCH_POINTS as u8).find(|s| t.values().all(|c| c.0 != *s)),
                        };
                        if let Some(slot) = slot {
                            t.insert(*id, (slot, frac(*x), frac(*y), frac(*pressure)));
                        }
                    }
                    None => {
                        t.remove(id);
                    }
                }
                "touch"
            }
            Nav::SetPaused(_) => "keyboard",
        }
    }

    /// Whether anything is down or moving: then the state is sent again every `RESEND`.
    fn busy(&self) -> bool {
        self.pointer.is_some_and(|p| p.buttons != 0)
            || !self.held.is_empty()
            || self.touches.as_ref().is_some_and(|t| !t.is_empty())
    }

    /// Everything up (the person let go, the window went quiet, the session ended).
    fn release(&mut self, now: Instant) {
        if let Some(p) = self.pointer.as_mut() {
            p.buttons = 0;
        }
        for code in std::mem::take(&mut self.held) {
            self.events.push_back((self.next_event, code, false, now));
            self.next_event = self.next_event.wrapping_add(1);
        }
        if let Some(t) = self.touches.as_mut() {
            t.clear();
        }
    }

    /// The datagram's records, for what the sender accepts: every device used in the session.
    fn records(&mut self, accept: &BTreeSet<String>, now: Instant) -> Vec<Record> {
        while self
            .events
            .front()
            .is_some_and(|e| now.duration_since(e.3) > REPEAT_EVENTS)
            || self.events.len() > MAX_EVENTS
        {
            self.events.pop_front();
        }
        let mut v = Vec::new();
        if let (Some(t), true) = (&self.touches, accept.contains("touch")) {
            v.push(Record::Touch(
                t.values()
                    .map(|&(id, x, y, pressure)| Contact {
                        id,
                        tool: Tool::Finger,
                        button: false,
                        hover: false,
                        x,
                        y,
                        pressure,
                    })
                    .collect(),
            ));
        }
        if let (Some(p), true) = (self.pointer, accept.contains("pointer")) {
            v.push(Record::Pointer(p));
        }
        if self.keys_used && accept.contains("keyboard") {
            v.push(Record::Keys(Keys {
                first: self.events.front().map_or(self.next_event, |e| e.0),
                events: self.events.iter().map(|e| (e.1, e.2)).collect(),
                held: self.held.iter().copied().collect(),
            }));
        }
        v
    }
}

/// Reads what the window sees until `stop`, asks for control the first time a kind is used (when the sender wants
/// input), and once granted sends the state on `sock` to where the video comes from.
#[allow(clippy::too_many_arguments)]
pub fn run(
    navs: Receiver<Nav>,
    shared: Arc<Shared>,
    sock: UdpSocket,
    out: Out,
    wanted: bool,
    sender: String,
    prompt: Arc<dyn Prompt>,
    stop: &AtomicBool,
) {
    let mut st = State::default();
    let mut asked: BTreeSet<&'static str> = BTreeSet::new();
    let (mut last_send, mut last_nav) = (Instant::now(), Instant::now());
    let mut after_release = 0u8;
    let (mut told, mut told_no) = (false, false);
    let (mut mod_ctrl, mut mod_alt) = (false, false);
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        let mut changed = false;
        match navs.recv_timeout(RESEND) {
            Ok(Nav::SetPaused(p)) => {
                last_nav = now;
                if st.paused != p {
                    st.paused = p;
                    st.release(now);
                    mod_ctrl = false;
                    mod_alt = false;
                    changed = true;
                    if shared.granted() {
                        prompt.tell(
                            "input",
                            &if st.paused {
                                format!("You let go of {sender}")
                            } else {
                                format!("You control {sender} again")
                            },
                            "Ctrl+Alt+Esc toggles capture · Ctrl+Alt+F toggles fullscreen",
                        );
                    }
                }
            }
            Ok(n) => {
                last_nav = now;
                // Track Ctrl/Alt even while paused so Ctrl+Alt+Esc can always unpause.
                let key_ev = match &n {
                    Nav::Key { name, down } => evdev_key(name).map(|c| (c, *down)),
                    Nav::EvdevKey { code, down } => Some((*code, *down)),
                    _ => None,
                };
                if let Some((c, d)) = key_ev {
                    if c == KEY_LEFTCTRL || c == KEY_RIGHTCTRL {
                        mod_ctrl = d;
                    } else if c == KEY_LEFTALT || c == KEY_RIGHTALT {
                        mod_alt = d;
                    }
                }
                // Ctrl+Alt+Esc: let go, or take control back. Not passed on.
                let is_esc_down = matches!(key_ev, Some((KEY_ESC, true)));
                let mut toggled = false;
                if is_esc_down && mod_ctrl && mod_alt {
                    st.paused = !st.paused;
                    st.release(now);
                    changed = true;
                    toggled = true;
                    if shared.granted() {
                        prompt.tell(
                            "input",
                            &if st.paused {
                                format!("You let go of {sender}")
                            } else {
                                format!("You control {sender} again")
                            },
                            "Ctrl+Alt+Esc in the window switches",
                        );
                    }
                }
                if !st.paused && !toggled {
                    let kind = st.take(&n, now);
                    changed = true;
                    if wanted
                        && !shared.granted()
                        && !shared.refused.load(Ordering::Relaxed)
                        && asked.insert(kind)
                    {
                        let _ = out.send(line(json!({"t": "input_request", "devices": [kind]})));
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // The window gave nothing for a while with keys held: its focus may be elsewhere now.
        if !st.held.is_empty() && now.duration_since(last_nav) >= QUIET {
            st.release(now);
            changed = true;
        }
        let grant = shared.grant.lock().unwrap();
        let Some(g) = grant.as_ref() else {
            // The person here is told where the control went, as the Android receiver says it: keys and clicks that
            // do nothing must not look like a broken window.
            if shared.refused.load(Ordering::Relaxed) {
                // Only an answer to this window's own request: a no the sender sends unasked (an "always" whose
                // permission did not open) is no news to a person who has not tried.
                if !told_no && !asked.is_empty() {
                    told_no = true;
                    prompt.tell(
                        "input",
                        &format!("{sender} did not allow control"),
                        "Its person said no, or it cannot be controlled from here",
                    );
                }
            } else if told {
                prompt.tell("input", &format!("{sender} took control back"), "");
            }
            told = false;
            continue;
        };
        if !told {
            told = true;
            prompt.tell(
                "input",
                &format!("You control {sender} from this window"),
                "Ctrl+Alt+Esc in the window lets go, and takes control back",
            );
        }
        let busy = st.busy();
        let due = busy || after_release > 0 || !st.events.is_empty();
        if !(changed || due && now.duration_since(last_send) >= RESEND) || st.paused && !changed {
            continue;
        }
        let Some(dest) = *shared.dest.lock().unwrap() else {
            continue;
        };
        let records = st.records(&g.accept, now);
        st.seq = st.seq.wrapping_add(1);
        let packet = Packet {
            seq: st.seq,
            time_us: now_us(),
            token: g.token,
            records,
        };
        let _ = sock.send_to(&encode(&packet, g.seal.as_ref()), dest);
        last_send = now;
        after_release = if busy {
            AFTER_RELEASE
        } else {
            after_release.saturating_sub(1)
        };
    }
    // The session ends: everything is let go on the sender.
    if let (Some(g), Some(dest)) = (
        shared.grant.lock().unwrap().as_ref(),
        *shared.dest.lock().unwrap(),
    ) {
        let now = Instant::now();
        st.release(now);
        st.seq = st.seq.wrapping_add(1);
        let packet = Packet {
            seq: st.seq,
            time_us: now_us(),
            token: g.token,
            records: st.records(&g.accept, now),
        };
        let _ = sock.send_to(&encode(&packet, g.seal.as_ref()), dest);
    }
}

fn now_us() -> u32 {
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: valid out-pointer for clock_gettime.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut t) };
    (t.tv_sec as u64 * 1_000_000 + t.tv_nsec as u64 / 1000) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use luch_proto::input::parse;

    fn accept_all() -> BTreeSet<String> {
        ["touch", "pointer", "keyboard"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    #[test]
    fn keys_are_evdev_codes_on_a_us_layout() {
        assert_eq!(evdev_key("a"), Some(30));
        assert_eq!(evdev_key("A"), Some(30), "shifted: the same key");
        assert_eq!(evdev_key("q"), Some(16));
        assert_eq!(evdev_key("m"), Some(50));
        assert_eq!(evdev_key("1"), Some(2));
        assert_eq!(evdev_key("0"), Some(11));
        assert_eq!(evdev_key("exclam"), Some(2));
        assert_eq!(evdev_key("Return"), Some(28));
        assert_eq!(evdev_key("F1"), Some(59));
        assert_eq!(evdev_key("F12"), Some(88));
        assert_eq!(evdev_key("Super_L"), Some(125));
        assert_eq!(evdev_key("question"), Some(53));
        assert_eq!(evdev_key("XF86Nothing"), None);
    }

    #[cfg(feature = "gst")]
    #[test]
    fn navigation_events_become_fractions_of_the_picture() {
        gst::init().unwrap();
        use gst_video::NavigationEvent as N;
        let size = (1920, 1080);
        let e = N::new_mouse_move(960.0, 270.0).build();
        assert_eq!(nav(&e, size), Some(Nav::Move(0.5, 0.25)));
        let e = N::new_mouse_button_press(3, 1920.0, 2000.0).build();
        assert_eq!(
            nav(&e, size),
            Some(Nav::Button {
                bit: 1,
                down: true,
                at: (1.0, 1.0)
            }),
            "right button, clamped to the picture"
        );
        let e = N::new_key_press("Shift_L").build();
        assert_eq!(
            nav(&e, size),
            Some(Nav::Key {
                name: "Shift_L".into(),
                down: true
            })
        );
        // As GStreamer 1.22's gst_navigation_event_new_touch_down/_up write them (the bindings built on 1.20 have
        // neither).
        let touch = |kind: &str, x: f64, y: f64| {
            let mut b = gst::Structure::builder("application/x-gst-navigation")
                .field("event", kind)
                .field("identifier", 7u32);
            if kind != "touch-up" {
                b = b
                    .field("pointer_x", x)
                    .field("pointer_y", y)
                    .field("pressure", 0.5f64);
            }
            gst::event::Navigation::new(b.build())
        };
        assert_eq!(
            nav(&touch("touch-down", 0.0, 1080.0), size),
            Some(Nav::Touch {
                id: 7,
                at: Some((0.0, 1.0)),
                pressure: 0.5
            })
        );
        assert_eq!(
            nav(&touch("touch-motion", 960.0, 540.0), size),
            Some(Nav::Touch {
                id: 7,
                at: Some((0.5, 0.5)),
                pressure: 0.5
            })
        );
        assert_eq!(
            nav(&touch("touch-up", 0.0, 0.0), size),
            Some(Nav::Touch {
                id: 7,
                at: None,
                pressure: 0.0
            })
        );
    }

    /// The datagrams as luchd reads them (luch_proto::input::parse is luchd's parser): clicks, wheel, keys with
    /// their numbers and held list, touches; sealed when the grant asks.
    #[test]
    fn the_state_goes_as_luchd_reads_it() {
        let now = Instant::now();
        let mut st = State::default();
        st.take(&Nav::Move(0.5, 0.5), now);
        st.take(
            &Nav::Button {
                bit: 0,
                down: true,
                at: (0.25, 0.75),
            },
            now,
        );
        st.take(&Nav::Scroll { dx: 0.0, dy: -1.5 }, now);
        st.take(
            &Nav::Key {
                name: "Control_L".into(),
                down: true,
            },
            now,
        );
        st.take(
            &Nav::Key {
                name: "c".into(),
                down: true,
            },
            now,
        );
        st.take(
            &Nav::Key {
                name: "c".into(),
                down: true,
            },
            now,
        ); // a repeat: no new event
        st.take(
            &Nav::Key {
                name: "c".into(),
                down: false,
            },
            now,
        );
        st.take(
            &Nav::Touch {
                id: 42,
                at: Some((1.0, 0.0)),
                pressure: 1.0,
            },
            now,
        );
        assert!(st.busy());
        let p = Packet {
            seq: 9,
            time_us: 1,
            token: 0xfeed,
            records: st.records(&accept_all(), now),
        };
        let key = [5u8; 16];
        let seal = Seal::new(&key).unwrap();
        for sealed in [None, Some(&seal)] {
            let (back, was_sealed) = parse(&encode(&p, sealed), sealed).unwrap();
            assert_eq!(was_sealed, sealed.is_some());
            assert_eq!(back, p);
        }
        let mut recs = p.records.iter();
        assert_eq!(
            recs.next(),
            Some(&Record::Touch(vec![Contact {
                id: 0,
                tool: Tool::Finger,
                button: false,
                hover: false,
                x: 65535,
                y: 0,
                pressure: 65535
            }]))
        );
        assert_eq!(
            recs.next(),
            Some(&Record::Pointer(Pointer {
                buttons: 1,
                abs: Some((16384, 49151)),
                smooth: false,
                rel: (0, 0),
                wheel: (180, 0),
            })),
            "a notch and a half down"
        );
        assert_eq!(
            recs.next(),
            Some(&Record::Keys(Keys {
                first: 0,
                events: vec![(29, true), (46, true), (46, false)],
                held: vec![29],
            }))
        );
        // What the sender does not accept is not sent.
        let only_keys: BTreeSet<String> = ["keyboard".to_string()].into();
        assert!(matches!(st.records(&only_keys, now)[..], [Record::Keys(_)]));
        // Let go: everything up, the release numbered after the rest; old events age out.
        st.release(now);
        assert!(!st.busy());
        let later = now + Duration::from_millis(400);
        st.take(
            &Nav::Key {
                name: "x".into(),
                down: true,
            },
            later,
        );
        let Some(Record::Keys(k)) = st
            .records(&accept_all(), later)
            .into_iter()
            .find(|r| matches!(r, Record::Keys(_)))
        else {
            panic!()
        };
        assert_eq!((k.first, k.events, k.held), (4, vec![(45, true)], vec![45]));
    }

    /// What the person here was told.
    #[derive(Default)]
    struct Told(Mutex<Vec<String>>);

    impl Prompt for Told {
        fn code(&self, _: &str, _: &str) -> crate::desktop::Asked {
            unimplemented!()
        }
        fn ask(&self, _: &str, _: &str) -> Option<crate::desktop::Asked> {
            None
        }
        fn tell(&self, _: &str, summary: &str, _: &str) {
            self.0.lock().unwrap().push(summary.to_string());
        }
    }

    /// The next line the window sent to the sender, within 5 s.
    fn next_line(lines: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> String {
        for _ in 0..500 {
            if let Ok(l) = lines.try_recv() {
                return l;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("nothing sent to the sender")
    }

    fn wait_for(told: &Told, n: usize) -> Vec<String> {
        for _ in 0..100 {
            if told.0.lock().unwrap().len() >= n {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        told.0.lock().unwrap().clone()
    }

    /// The whole way on this side, as a Linux sender sees it: the window's first key asks, nothing goes before the
    /// grant, then the keys and the mouse go as datagrams luchd reads to where the video comes from; the person is
    /// told they control it, and when the sender takes it back. The thread outlives the grant (it died there in
    /// 0.6.2, LUCH-4K, and nothing went at all).
    #[test]
    fn the_window_asks_then_drives_the_sender() {
        let (navs_tx, navs) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared::default());
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
        sender
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (out, mut lines) = tokio::sync::mpsc::unbounded_channel();
        let told = Arc::new(Told::default());
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (shared, prompt, stop) = (shared.clone(), told.clone(), stop.clone());
            std::thread::spawn(move || {
                run(
                    navs,
                    shared,
                    sock,
                    out,
                    true,
                    "Laptop".into(),
                    prompt,
                    &stop,
                )
            })
        };
        shared.video_from(sender.local_addr().unwrap());
        navs_tx.send(Nav::Move(0.1, 0.1)).unwrap();
        let first = next_line(&mut lines);
        let v: Value = serde_json::from_str(first.trim()).unwrap();
        assert_eq!(v, json!({"t": "input_request", "devices": ["mouse"]}));
        sender
            .set_read_timeout(Some(Duration::from_millis(200)))
            .unwrap();
        let mut buf = [0u8; 2048];
        assert!(sender.recv(&mut buf).is_err(), "nothing before the grant");
        shared.answer(
            &json!({"t": "input", "grant": "once", "token": "00000000000000aa",
                    "accept": ["pointer", "keyboard"]}),
            None,
        );
        assert_eq!(wait_for(&told, 1), ["You control Laptop from this window"]);
        navs_tx.send(Nav::Move(0.5, 0.25)).unwrap();
        for down in [true, false] {
            navs_tx
                .send(Nav::Key {
                    name: "a".into(),
                    down,
                })
                .unwrap();
        }
        sender
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let (mut pointer, mut keys) = (None, None);
        while pointer.is_none() || keys.is_none() {
            let n = sender.recv(&mut buf).expect("a datagram after the grant");
            let (p, sealed) = parse(&buf[..n], None).unwrap();
            assert!(!sealed);
            assert_eq!(p.token, 0xaa);
            for r in p.records {
                match r {
                    Record::Pointer(ptr) if ptr.abs == Some((32768, 16384)) => pointer = Some(ptr),
                    Record::Keys(k) if k.events == [(30, true), (30, false)] => keys = Some(k),
                    _ => {}
                }
            }
        }
        assert!(
            !t.is_finished(),
            "the input thread lives on after the grant"
        );
        shared.answer(&json!({"t": "input", "grant": "off"}), None);
        assert_eq!(wait_for(&told, 2)[1], "Laptop took control back");
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
    }

    /// The sender says no: the person here is told once, and the window asks no more.
    #[test]
    fn a_no_is_told_once() {
        let (navs_tx, navs) = std::sync::mpsc::channel();
        let shared = Arc::new(Shared::default());
        let (out, mut lines) = tokio::sync::mpsc::unbounded_channel();
        let told = Arc::new(Told::default());
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (shared, prompt, stop) = (shared.clone(), told.clone(), stop.clone());
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            std::thread::spawn(move || {
                run(
                    navs,
                    shared,
                    sock,
                    out,
                    true,
                    "Laptop".into(),
                    prompt,
                    &stop,
                )
            })
        };
        navs_tx.send(Nav::Move(0.1, 0.1)).unwrap();
        let mut asked = vec![next_line(&mut lines)];
        shared.answer(&json!({"t": "input", "grant": "no"}), None);
        assert_eq!(wait_for(&told, 1), ["Laptop did not allow control"]);
        navs_tx
            .send(Nav::Key {
                name: "a".into(),
                down: true,
            })
            .unwrap();
        std::thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        assert_eq!(told.0.lock().unwrap().len(), 1, "told once");
        while let Ok(l) = lines.try_recv() {
            asked.push(l);
        }
        assert_eq!(
            asked.len(),
            1,
            "the mouse asked; the keyboard after the no did not: {asked:?}"
        );
    }

    /// A no the sender sends unasked (an "always" whose permission did not open) tells a person who has not tried
    /// nothing.
    #[test]
    fn an_unasked_no_is_not_told() {
        let (_navs_tx, navs) = std::sync::mpsc::channel::<Nav>();
        let shared = Arc::new(Shared::default());
        let (out, _lines) = tokio::sync::mpsc::unbounded_channel();
        let told = Arc::new(Told::default());
        let stop = Arc::new(AtomicBool::new(false));
        let t = {
            let (shared, prompt, stop) = (shared.clone(), told.clone(), stop.clone());
            let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
            std::thread::spawn(move || {
                run(
                    navs,
                    shared,
                    sock,
                    out,
                    true,
                    "Laptop".into(),
                    prompt,
                    &stop,
                )
            })
        };
        shared.answer(&json!({"t": "input", "grant": "no"}), None);
        std::thread::sleep(Duration::from_millis(200));
        stop.store(true, Ordering::Relaxed);
        t.join().unwrap();
        assert!(told.0.lock().unwrap().is_empty());
    }

    #[test]
    fn a_grant_is_taken_with_its_token_and_seal() {
        let s = Shared::default();
        s.answer(
            &json!({"t": "input", "grant": "once", "token": "0123456789abcdef",
                    "accept": ["pointer", "keyboard"], "sealed": true}),
            Some(&[1u8; 16]),
        );
        {
            let g = s.grant.lock().unwrap();
            let g = g.as_ref().unwrap();
            assert_eq!(g.token, 0x0123_4567_89ab_cdef);
            assert!(g.seal.is_some());
            assert!(g.accept.contains("keyboard") && !g.accept.contains("touch"));
        }
        s.answer(&json!({"t": "input", "grant": "off"}), None);
        assert!(!s.granted());
        s.answer(&json!({"t": "input", "grant": "no"}), None);
        assert!(s.refused.load(Ordering::Relaxed));
    }
}
