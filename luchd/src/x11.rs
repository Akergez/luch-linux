//! Showing an X11 desktop without the ScreenCast portal (LUCH-44): Cinnamon, MATE, Xfce, i3 and older desktops on
//! Xorg have an xdg-desktop-portal without org.freedesktop.portal.ScreenCast, or one that refuses. There the
//! picture comes from the X server itself (GStreamer's ximagesrc: one monitor's area by XRandR, or one window by its
//! XID, which it follows as it moves and is resized) and the receiver's input goes in by XTest. The person picks
//! the monitor or window in luch-gui or luchctl (`Screens`, then `Mirror(id, "window:0x…")`); a window asked for
//! without one is picked by a click on it, as `xwininfo` does.

use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use x11rb::connection::Connection;
use x11rb::protocol::randr::ConnectionExt as _;
use x11rb::protocol::xproto::{
    self, AtomEnum, ConnectionExt as _, EventMask, GrabMode, GrabStatus,
};
use x11rb::protocol::xtest::ConnectionExt as _;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

/// What the person picked for the X11 path, carried in a source's name: `monitor:HDMI-1`, `window:0x3a00007`.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Monitor(String),
    Window(u32),
}

impl Pick {
    /// The pick in `source` (`monitor:NAME`, `window:XID` in hex with 0x or decimal), None for a plain source. A
    /// pick on any other source, or a window that is no number, is refused.
    pub fn parse(source: &str) -> Result<Option<Pick>, String> {
        let Some((base, what)) = source.split_once(':') else {
            return Ok(None);
        };
        match base {
            "monitor" if !what.is_empty() => Ok(Some(Pick::Monitor(what.to_string()))),
            "window" => {
                let id = match what.strip_prefix("0x").or_else(|| what.strip_prefix("0X")) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => what.parse().ok(),
                };
                id.filter(|&i| i != 0)
                    .map(|i| Some(Pick::Window(i)))
                    .ok_or_else(|| format!("window:{what} is no window id (window:0x3a00007)"))
            }
            _ => Err(format!(
                "{source}: only monitor:NAME and window:XID name what to show"
            )),
        }
    }
}

/// A source's name without its pick: `window:0x3a00007` is `window`.
pub fn base(source: &str) -> &str {
    source.split_once(':').map_or(source, |(b, _)| b)
}

/// How a show of the screen or a window takes its picture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Route {
    /// The ScreenCast portal (with its dialog), as on Wayland.
    Portal,
    /// The X server, through ximagesrc.
    X11,
    /// The portal, and the X server when the portal refuses (KDE's portal on X11 has the interface but shares no
    /// X11 screen) or fails; never when the person cancelled its dialog.
    PortalThenX11,
}

/// The route of a show: `force` is LUCH_CAPTURE (`x11`, `portal`), `x11` whether the session is X11 with a DISPLAY,
/// `picked` whether the show names its monitor or window (only the X11 path's lists give those), `screencast`
/// whether the desktop's portal has org.freedesktop.portal.ScreenCast at all.
pub fn route(force: Option<&str>, x11: bool, picked: bool, screencast: bool) -> Route {
    match force {
        Some("portal") => return Route::Portal,
        Some("x11") if x11 => return Route::X11,
        _ => {}
    }
    if !x11 {
        Route::Portal
    } else if picked || !screencast {
        Route::X11
    } else {
        Route::PortalThenX11
    }
}

/// Whether luchd runs in an X11 session with a display to open (mirror::x11_session, and DISPLAY set). A user unit
/// of a Wayland session may have XWayland's DISPLAY and neither WAYLAND_DISPLAY nor XDG_SESSION_TYPE: a compositor's
/// socket in XDG_RUNTIME_DIR that answers then says Wayland (one left by a compositor that is gone does not), unless
/// XDG_SESSION_TYPE says x11. `LUCH_CAPTURE=x11` with a DISPLAY says X11 whatever the rest.
pub fn session() -> bool {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    if forced().as_deref() == Some("x11") && !var("DISPLAY").is_empty() {
        return true;
    }
    let wayland_socket = std::fs::read_dir(var("XDG_RUNTIME_DIR"))
        .map(|d| {
            d.flatten().any(|e| {
                let n = e.file_name();
                let n = n.to_string_lossy();
                n.starts_with("wayland-")
                    && !n.ends_with(".lock")
                    && std::os::unix::net::UnixStream::connect(e.path()).is_ok()
            })
        })
        .unwrap_or(false);
    x11_here(
        &var("XDG_SESSION_TYPE"),
        &var("WAYLAND_DISPLAY"),
        &var("DISPLAY"),
        wayland_socket,
    )
}

/// `session` from its parts.
pub fn x11_here(
    session_type: &str,
    wayland_display: &str,
    display: &str,
    wayland_socket: bool,
) -> bool {
    !display.is_empty()
        && crate::mirror::x11_session(session_type, wayland_display, display)
        && (session_type == "x11" || !wayland_socket)
}

/// LUCH_CAPTURE, when set.
pub fn forced() -> Option<String> {
    std::env::var("LUCH_CAPTURE").ok().filter(|v| !v.is_empty())
}

/// Whether the desktop's xdg-desktop-portal has the ScreenCast interface (its `version` answers). Cinnamon's, MATE's
/// and Xfce's (xdg-desktop-portal-xapp, -gtk) have none. Not knowing in 5 s counts as none. An answer is kept for a
/// minute (`Sources`, `Screens` and every show ask); not knowing (a portal still starting at login) is not kept.
pub async fn portal_screencast() -> bool {
    static KEPT: std::sync::Mutex<Option<(Instant, bool)>> = std::sync::Mutex::new(None);
    if let Some((at, has)) = *KEPT.lock().unwrap() {
        if at.elapsed() < Duration::from_secs(60) {
            return has;
        }
    }
    match ask_portal_screencast().await {
        Some(has) => {
            *KEPT.lock().unwrap() = Some((Instant::now(), has));
            has
        }
        None => false,
    }
}

/// Some(whether it has ScreenCast) when the portal answered; None when it could not be asked in 5 s.
async fn ask_portal_screencast() -> Option<bool> {
    let ask = async {
        let conn = zbus::Connection::session().await.ok()?;
        let p = zbus::Proxy::new(
            &conn,
            "org.freedesktop.portal.Desktop",
            "/org/freedesktop/portal/desktop",
            "org.freedesktop.portal.ScreenCast",
        )
        .await
        .ok()?;
        // No such interface is an answer (a portal without ScreenCast); no portal at all is too.
        match p.get_property::<u32>("version").await {
            Ok(v) => Some(v > 0),
            Err(zbus::Error::FDO(e))
                if matches!(
                    *e,
                    zbus::fdo::Error::UnknownInterface(_)
                        | zbus::fdo::Error::InvalidArgs(_)
                        | zbus::fdo::Error::ServiceUnknown(_)
                        | zbus::fdo::Error::UnknownObject(_)
                ) =>
            {
                Some(false)
            }
            Err(_) => None,
        }
    };
    tokio::time::timeout(Duration::from_secs(5), ask)
        .await
        .ok()
        .flatten()
}

/// The route of a show this luchd would take now (`picked`: it names its monitor or window).
pub async fn route_here(picked: bool) -> Route {
    let x11 = session();
    // The portal is asked only where its answer matters.
    let screencast = if x11 && !picked {
        portal_screencast().await
    } else {
        true
    };
    route(forced().as_deref(), x11, picked, screencast)
}

/// A monitor of the X server (XRandR 1.5's monitors; the whole screen as "screen" without them).
#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub name: String,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub primary: bool,
}

/// A top-level window the person can show.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub id: u32,
    pub title: String,
    pub app: String,
    pub w: u32,
    pub h: u32,
}

/// The monitor to show: the one named, else the primary one, else the first. Monitors are listed left to right.
pub fn choose_monitor(list: &[Monitor], name: Option<&str>) -> Result<Monitor, String> {
    match name {
        Some(n) => list.iter().find(|m| m.name == n).cloned().ok_or_else(|| {
            let names: Vec<&str> = list.iter().map(|m| m.name.as_str()).collect();
            format!(
                "no monitor {n} on this X display (it has {})",
                names.join(", ")
            )
        }),
        None => list
            .iter()
            .find(|m| m.primary)
            .or(list.first())
            .cloned()
            .ok_or_else(|| "this X display has no monitor turned on".into()),
    }
}

/// What ximagesrc records: an area of the root window (a monitor), or one window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Grabbed {
    Area { x: i32, y: i32, w: u32, h: u32 },
    Window(u32),
}

/// One show's X11 capture: the display, what is recorded, its size when the show starts and its name for the log.
#[derive(Clone, Debug, PartialEq)]
pub struct Grab {
    pub display: String,
    pub what: Grabbed,
    pub size: (u32, u32),
    pub name: String,
}

/// The ximagesrc of `g`: without XDamage (its partial updates cost more than whole frames and tear), with the
/// pointer drawn in, at the show's rate. An area's end is its last pixel (ximagesrc's endx and endy are inclusive).
pub fn ximagesrc(g: &Grab, fps: u32) -> String {
    let what = match g.what {
        Grabbed::Window(id) => format!("xid={id}"),
        Grabbed::Area { x, y, w, h } => format!(
            "startx={} starty={} endx={} endy={}",
            x.max(0),
            y.max(0),
            (x.max(0) as u32 + w.max(1) - 1),
            (y.max(0) as u32 + h.max(1) - 1)
        ),
    };
    let display = g.display.replace('"', "");
    format!(
        "ximagesrc name=x11src display-name=\"{display}\" use-damage=false show-pointer=true {what} \
         ! video/x-raw,framerate={fps}/1 "
    )
}

/// The JSON of what can be shown here for `Screens` (docs/dbus.md): the route, and on the X11 path its monitors
/// and windows.
pub fn screens_json(route: Route, monitors: &[Monitor], windows: &[Window]) -> Value {
    let route = match route {
        Route::Portal => "portal",
        Route::X11 => "x11",
        Route::PortalThenX11 => "portal-then-x11",
    };
    json!({
        "route": route,
        "monitors": monitors.iter().map(|m| json!({
            "id": m.name, "name": m.name, "x": m.x, "y": m.y, "width": m.w, "height": m.h, "primary": m.primary,
            "source": format!("monitor:{}", m.name),
        })).collect::<Vec<_>>(),
        "windows": windows.iter().map(|w| json!({
            "id": format!("0x{:x}", w.id), "title": w.title, "app": w.app, "width": w.w, "height": w.h,
            "source": format!("window:0x{:x}", w.id),
        })).collect::<Vec<_>>(),
    })
}

/// A connection to the X server of DISPLAY.
pub struct Display {
    pub conn: RustConnection,
    pub root: u32,
    pub name: String,
    root_size: (u32, u32),
}

fn xerr<E: std::fmt::Display>(e: E) -> String {
    format!("X11: {e}")
}

impl Display {
    pub fn open() -> Result<Display, String> {
        let name = std::env::var("DISPLAY").unwrap_or_default();
        let (conn, screen) = x11rb::connect(Some(&name))
            .map_err(|e| format!("cannot open the X display {name}: {e}"))?;
        let s = &conn.setup().roots[screen];
        let (root, root_size) = (
            s.root,
            (s.width_in_pixels as u32, s.height_in_pixels as u32),
        );
        Ok(Display {
            conn,
            root,
            name,
            root_size,
        })
    }

    fn atom(&self, name: &str) -> Result<u32, String> {
        Ok(self
            .conn
            .intern_atom(false, name.as_bytes())
            .map_err(xerr)?
            .reply()
            .map_err(xerr)?
            .atom)
    }

    fn prop32(&self, win: u32, atom: u32) -> Vec<u32> {
        self.conn
            .get_property(false, win, atom, AtomEnum::ANY, 0, 4096)
            .ok()
            .and_then(|c| c.reply().ok())
            .and_then(|r| r.value32().map(|v| v.collect()))
            .unwrap_or_default()
    }

    fn text(&self, win: u32, atom: u32) -> String {
        self.conn
            .get_property(false, win, atom, AtomEnum::ANY, 0, 1024)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| {
                String::from_utf8_lossy(&r.value)
                    .trim_end_matches('\0')
                    .to_string()
            })
            .unwrap_or_default()
    }

    /// A window's title: _NET_WM_NAME, else WM_NAME (xterm and older programs set only that).
    fn title(&self, win: u32, net_wm_name: u32) -> String {
        let title = self.text(win, net_wm_name);
        if title.is_empty() {
            self.text(win, AtomEnum::WM_NAME.into())
        } else {
            title
        }
    }

    /// The monitors, left to right, then top to bottom.
    pub fn monitors(&self) -> Vec<Monitor> {
        let listed = self
            .conn
            .randr_get_monitors(self.root, true)
            .ok()
            .and_then(|c| c.reply().ok())
            .map(|r| r.monitors)
            .unwrap_or_default();
        let mut v: Vec<Monitor> = listed
            .into_iter()
            .filter(|m| m.width > 0 && m.height > 0)
            .map(|m| Monitor {
                name: self
                    .conn
                    .get_atom_name(m.name)
                    .ok()
                    .and_then(|c| c.reply().ok())
                    .map(|r| String::from_utf8_lossy(&r.name).into_owned())
                    .unwrap_or_else(|| "screen".into()),
                x: m.x as i32,
                y: m.y as i32,
                w: m.width as u32,
                h: m.height as u32,
                primary: m.primary,
            })
            .collect();
        if v.is_empty() {
            v.push(Monitor {
                name: "screen".into(),
                x: 0,
                y: 0,
                w: self.root_size.0,
                h: self.root_size.1,
                primary: true,
            });
        }
        v.sort_by_key(|m| (m.x, m.y));
        v
    }

    /// The windows a window manager lists (_NET_CLIENT_LIST), without docks, desktops and minimized ones (a hidden
    /// window has no picture to record).
    pub fn windows(&self) -> Vec<Window> {
        let Ok(list) = self.atom("_NET_CLIENT_LIST") else {
            return Vec::new();
        };
        let (Ok(kind), Ok(dock), Ok(desk), Ok(state), Ok(hidden), Ok(name), Ok(utf8)) = (
            self.atom("_NET_WM_WINDOW_TYPE"),
            self.atom("_NET_WM_WINDOW_TYPE_DOCK"),
            self.atom("_NET_WM_WINDOW_TYPE_DESKTOP"),
            self.atom("_NET_WM_STATE"),
            self.atom("_NET_WM_STATE_HIDDEN"),
            self.atom("_NET_WM_NAME"),
            self.atom("UTF8_STRING"),
        ) else {
            return Vec::new();
        };
        let _ = utf8;
        let mut out = Vec::new();
        for id in self.prop32(self.root, list) {
            let types = self.prop32(id, kind);
            if types.contains(&dock)
                || types.contains(&desk)
                || self.prop32(id, state).contains(&hidden)
            {
                continue;
            }
            let Some(area) = self.window_area(id) else {
                continue;
            };
            let title = self.title(id, name);
            // WM_CLASS: instance\0class\0; the class names the program.
            let class = self.text(id, AtomEnum::WM_CLASS.into());
            let app = class
                .split('\0')
                .rfind(|s| !s.is_empty())
                .unwrap_or("")
                .to_string();
            out.push(Window {
                id,
                title,
                app,
                w: area.2,
                h: area.3,
            });
        }
        out
    }

    /// Where window `id` is on the root window now, and its size: None once it is gone or not shown.
    pub fn window_area(&self, id: u32) -> Option<(i32, i32, u32, u32)> {
        let attrs = self.conn.get_window_attributes(id).ok()?.reply().ok()?;
        if attrs.map_state != xproto::MapState::VIEWABLE {
            return None;
        }
        let g = self.conn.get_geometry(id).ok()?.reply().ok()?;
        let t = self
            .conn
            .translate_coordinates(id, self.root, 0, 0)
            .ok()?
            .reply()
            .ok()?;
        Some((
            t.dst_x as i32,
            t.dst_y as i32,
            g.width as u32,
            g.height as u32,
        ))
    }

    /// Whether window `id` still exists (shown or not).
    pub fn window_exists(&self, id: u32) -> bool {
        self.conn
            .get_window_attributes(id)
            .ok()
            .and_then(|c| c.reply().ok())
            .is_some()
    }

    /// The window the person clicks, picked as `xwininfo` does: the pointer is grabbed with a crosshair, a left click
    /// picks the top-level window under it, a right click or Escape-less wait past `wait` cancels, as does `stop`.
    pub fn click_window(&self, stop: &AtomicBool, wait: Duration) -> Result<u32, String> {
        let c = &self.conn;
        let font = c.generate_id().map_err(xerr)?;
        c.open_font(font, b"cursor").map_err(xerr)?;
        let cursor = c.generate_id().map_err(xerr)?;
        // XC_crosshair (34) and its mask.
        c.create_glyph_cursor(cursor, font, font, 34, 35, 0, 0, 0, 0xffff, 0xffff, 0xffff)
            .map_err(xerr)?;
        let until = Instant::now() + wait;
        // Another program may hold the pointer for a moment (a menu that is closing).
        let grabbed = loop {
            let r = c
                .grab_pointer(
                    false,
                    self.root,
                    EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE,
                    GrabMode::ASYNC,
                    GrabMode::ASYNC,
                    x11rb::NONE,
                    cursor,
                    x11rb::CURRENT_TIME,
                )
                .map_err(xerr)?
                .reply()
                .map_err(xerr)?;
            if r.status == GrabStatus::SUCCESS {
                break true;
            }
            if stop.load(Ordering::Relaxed) || Instant::now() > until {
                break false;
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let picked = if grabbed {
            self.await_click(stop, until)
        } else {
            Err(
                "the pointer is held by another program: pick the window in Luch's window instead"
                    .into(),
            )
        };
        let _ = c.ungrab_pointer(x11rb::CURRENT_TIME);
        let _ = c.free_cursor(cursor);
        let _ = c.close_font(font);
        let _ = c.flush();
        let child = picked?;
        self.client_of(child).ok_or_else(|| {
            "that was the desktop, not a window: show again and click a window".into()
        })
    }

    fn await_click(&self, stop: &AtomicBool, until: Instant) -> Result<u32, String> {
        loop {
            if stop.load(Ordering::Relaxed) {
                return Err(crate::mirror::PORTAL_STOPPED.into());
            }
            if Instant::now() > until {
                return Err(NOT_CLICKED.into());
            }
            match self.conn.poll_for_event().map_err(xerr)? {
                Some(Event::ButtonPress(e)) => {
                    // Its release too, as xwininfo waits for it: else it would go to the window clicked.
                    self.await_release(until);
                    return if e.detail == 1 {
                        Ok(e.child)
                    } else {
                        Err(crate::mirror::PORTAL_CANCELLED.into())
                    };
                }
                Some(_) => {}
                None => std::thread::sleep(Duration::from_millis(30)),
            }
        }
    }

    fn await_release(&self, until: Instant) {
        let until = until.min(Instant::now() + Duration::from_secs(2));
        while Instant::now() < until {
            match self.conn.poll_for_event() {
                Ok(Some(Event::ButtonRelease(_))) | Err(_) => return,
                Ok(Some(_)) => {}
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// The client window (the one with WM_STATE) of a frame the window manager put around it, as Xmu's
    /// XmuClientWindow finds it; None for the root.
    fn client_of(&self, frame: u32) -> Option<u32> {
        if frame == x11rb::NONE || frame == self.root {
            return None;
        }
        let wm_state = self.atom("WM_STATE").ok()?;
        let has = |w: u32| {
            self.conn
                .get_property(false, w, wm_state, AtomEnum::ANY, 0, 0)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|r| r.type_ != x11rb::NONE)
        };
        let mut queue = vec![frame];
        while !queue.is_empty() {
            let mut next = Vec::new();
            for w in queue {
                if has(w) {
                    return Some(w);
                }
                if let Some(t) = self.conn.query_tree(w).ok().and_then(|c| c.reply().ok()) {
                    next.extend(t.children);
                }
            }
            queue = next;
        }
        Some(frame)
    }

    /// The capture of `source` (MONITOR or WINDOW) with `pick`: the monitor named (else the primary one), the window
    /// named (else the one clicked). Blocking: run it off the runtime.
    pub fn grab(
        &self,
        window: bool,
        pick: Option<&Pick>,
        stop: &AtomicBool,
    ) -> Result<Grab, String> {
        match pick {
            Some(Pick::Monitor(name)) => self.monitor_grab(Some(name)),
            Some(Pick::Window(id)) => self.window_grab(*id),
            None if window => {
                let id = self.click_window(stop, crate::mirror::PORTAL_WAIT)?;
                self.window_grab(id)
            }
            None => self.monitor_grab(None),
        }
    }

    fn window_grab(&self, id: u32) -> Result<Grab, String> {
        let (.., w, h) = self.window_area(id).ok_or_else(|| {
            format!("the window 0x{id:x} is gone or not shown (minimized?): pick it again")
        })?;
        let title = self.title(id, self.atom("_NET_WM_NAME")?);
        Ok(Grab {
            display: self.name.clone(),
            what: Grabbed::Window(id),
            size: (w, h),
            name: format!("window 0x{id:x} {title:?}"),
        })
    }

    fn monitor_grab(&self, name: Option<&str>) -> Result<Grab, String> {
        let m = choose_monitor(&self.monitors(), name)?;
        Ok(Grab {
            display: self.name.clone(),
            what: Grabbed::Area {
                x: m.x,
                y: m.y,
                w: m.w,
                h: m.h,
            },
            size: (m.w, m.h),
            name: format!("monitor {} {}x{}+{}+{}", m.name, m.w, m.h, m.x, m.y),
        })
    }

    /// The biggest monitor (what luch-kms shows), for the fast mode's input on X11.
    pub fn biggest(&self) -> Option<Monitor> {
        self.monitors()
            .into_iter()
            .max_by_key(|m| m.w as u64 * m.h as u64)
    }
}

/// Xlib's default error handler ends the process. ximagesrc reads with Xlib and gets an error for every frame of a
/// window that was minimized or closed (BadMatch, BadDrawable): luchd would end with it. This one, installed once
/// before the first ximagesrc, lets the frame go (ximagesrc then repeats the last one) and luchd watches the window
/// itself (`watch`).
pub fn quiet_xlib_errors() {
    static DONE: std::sync::Once = std::sync::Once::new();
    DONE.call_once(|| unsafe {
        type Handler = unsafe extern "C" fn(*mut libc::c_void, *mut libc::c_void) -> libc::c_int;
        unsafe extern "C" fn ignore(_: *mut libc::c_void, _: *mut libc::c_void) -> libc::c_int {
            0
        }
        let lib = libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
        if lib.is_null() {
            return;
        }
        let set = libc::dlsym(lib, c"XSetErrorHandler".as_ptr());
        if !set.is_null() {
            let set: unsafe extern "C" fn(Option<Handler>) -> Option<Handler> =
                std::mem::transmute(set);
            set(Some(ignore));
        }
        // The library stays loaded: the handler lives in it.
    });
}

/// Nobody clicked a window in `PORTAL_WAIT`.
pub const NOT_CLICKED: &str = "no window was clicked to show (nobody answered in time)";

/// The words a show ends with when its window is closed.
pub const WINDOW_GONE: &str = "the shared window was closed";

/// Watches window `id` while `pipeline` lives: once the window is gone an error naming it is posted on the
/// pipeline's bus (from its X11 source), which ends the show; ximagesrc would go on repeating its last picture.
pub fn watch(id: u32, pipeline: &gstreamer::Pipeline) {
    use gstreamer::prelude::*;
    let weak = pipeline.downgrade();
    let _ = std::thread::Builder::new()
        .name("luch-x11-watch".into())
        .spawn(move || {
            let d = match Display::open() {
                Ok(d) => d,
                Err(e) => {
                    eprintln!("[luchd] the shown window is not watched: {e}");
                    return;
                }
            };
            let mut shown = true;
            loop {
                std::thread::sleep(Duration::from_millis(300));
                let Some(p) = weak.upgrade() else {
                    return;
                };
                if d.window_exists(id) {
                    // Minimized or on another workspace: its last picture stays until it is back.
                    let now = d.window_area(id).is_some();
                    if now != shown {
                        shown = now;
                        eprintln!(
                            "[luchd] the shown window 0x{id:x} {}",
                            if now {
                                "is back"
                            } else {
                                "is hidden: its last picture stays"
                            }
                        );
                    }
                    continue;
                }
                let src = p.by_name("x11src");
                let msg = gstreamer::message::Error::builder(
                    gstreamer::ResourceError::NotFound,
                    WINDOW_GONE,
                );
                let msg = match &src {
                    Some(s) => msg.src(s).build(),
                    None => msg.build(),
                };
                let _ = p.post_message(msg);
                return;
            }
        });
}

/// The receiver's input put on the X server by XTest: the pointer at absolute positions of the shown monitor or
/// window (a window is looked up as it moves and is resized), buttons, the wheel and keys (evdev codes; X keycodes are
/// 8 more). Its X connection lives on a thread of its own: an X server that is grabbed or slow never holds the
/// runtime, and events keep their order.
pub struct XTest {
    tx: std::sync::mpsc::Sender<Do>,
}

/// What the XTest thread does.
enum Do {
    /// The pointer to fractions of the picture.
    Pointer(f64, f64),
    MoveBy(f64, f64),
    Button(u16, bool),
    Notches(i32, i32),
    Scroll(f64, f64),
    Key(u16, bool),
    /// Answered once everything before it was done (the tests look right after).
    #[cfg_attr(not(test), allow(dead_code))]
    Sync(std::sync::mpsc::Sender<()>),
}

/// The XTest thread's side: its connection, what is shown, the picture's size and the wheel's rest.
struct Injecting {
    d: Display,
    what: Grabbed,
    picture: (u32, u32),
    wheel: (f64, f64),
}

impl XTest {
    /// XTest on DISPLAY for `what`, shown in a picture of `picture` pixels; None without the extension. Blocking for
    /// as long as the X server takes to answer: run it off the runtime.
    pub fn open(what: Grabbed, picture: (u32, u32)) -> Option<XTest> {
        let (tx, rx) = std::sync::mpsc::channel::<Do>();
        let (ok_tx, ok_rx) = std::sync::mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("luch-xtest".into())
            .spawn(move || {
                let opened = Display::open().ok().filter(|d| {
                    d.conn
                        .xtest_get_version(2, 2)
                        .ok()
                        .and_then(|c| c.reply().ok())
                        .is_some()
                });
                let _ = ok_tx.send(opened.is_some());
                let Some(d) = opened else {
                    return;
                };
                let mut i = Injecting {
                    d,
                    what,
                    picture,
                    wheel: (0.0, 0.0),
                };
                let mut next = None;
                while let Some(mut job) = next.take().or_else(|| rx.recv().ok()) {
                    // Pointer moves that piled up (an X server grabbed for a while) go as the last one alone.
                    while matches!(job, Do::Pointer(..)) {
                        match rx.try_recv() {
                            Ok(later @ Do::Pointer(..)) => job = later,
                            Ok(other) => {
                                next = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    if let Err(e) = i.run(job) {
                        eprintln!("[luchd] input: XTest: {e}");
                    }
                    // The errors of what was sent come back as events: said, not left to pile up.
                    while let Ok(Some(ev)) = i.d.conn.poll_for_event() {
                        if let Event::Error(e) = ev {
                            eprintln!("[luchd] input: XTest: {e:?}");
                        }
                    }
                }
            })
            .ok()?;
        ok_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap_or(false)
            .then_some(XTest { tx })
    }

    fn send(&self, job: Do) {
        let _ = self.tx.send(job);
    }

    /// The pointer to (`fx`, `fy`), fractions of the picture (its bars, if any, held to the edge of what is shown).
    pub fn pointer(&self, fx: f64, fy: f64) {
        self.send(Do::Pointer(fx, fy));
    }

    /// The pointer moved by (`dx`, `dy`) pixels.
    pub fn move_by(&self, dx: f64, dy: f64) {
        self.send(Do::MoveBy(dx, dy));
    }

    /// An evdev button (BTN_LEFT…) down or up; one X has no number for is left.
    pub fn button(&self, code: u16, down: bool) {
        self.send(Do::Button(code, down));
    }

    /// Whole notches of the wheel (up and right are positive).
    pub fn notches(&self, vertical: i32, horizontal: i32) {
        self.send(Do::Notches(vertical, horizontal));
    }

    /// A smooth scroll of (`dx`, `dy`) pixels (down and right positive): a notch per PX_PER_NOTCH.
    pub fn scroll(&self, dx: f64, dy: f64) {
        self.send(Do::Scroll(dx, dy));
    }

    /// An evdev key down or up (one with an X keycode: `x_keycode`).
    pub fn key(&self, code: u16, down: bool) {
        self.send(Do::Key(code, down));
    }

    /// Waits until everything sent before was done (at most 2 s).
    #[cfg(test)]
    pub fn sync(&self) {
        let (tx, rx) = std::sync::mpsc::channel();
        self.send(Do::Sync(tx));
        let _ = rx.recv_timeout(Duration::from_secs(2));
    }
}

impl Injecting {
    /// Where the shown area is on the root window now.
    fn area(&self) -> Option<(i32, i32, u32, u32)> {
        match self.what {
            Grabbed::Area { x, y, w, h } => Some((x, y, w, h)),
            Grabbed::Window(id) => self.d.window_area(id),
        }
    }

    fn fake(&self, kind: u8, detail: u8, x: i16, y: i16) -> Result<(), String> {
        self.d
            .conn
            .xtest_fake_input(kind, detail, x11rb::CURRENT_TIME, self.d.root, x, y, 0)
            .map_err(xerr)?;
        self.d.conn.flush().map_err(xerr)
    }

    fn click(&self, b: u8, times: u32) -> Result<(), String> {
        for _ in 0..times.min(20) {
            self.fake(xproto::BUTTON_PRESS_EVENT, b, 0, 0)?;
            self.fake(xproto::BUTTON_RELEASE_EVENT, b, 0, 0)?;
        }
        Ok(())
    }

    fn notches(&self, vertical: i32, horizontal: i32) -> Result<(), String> {
        let (v, h) = wheel_buttons(vertical, horizontal);
        for (b, n) in [v, h].into_iter().flatten() {
            self.click(b, n)?;
        }
        Ok(())
    }

    fn run(&mut self, job: Do) -> Result<(), String> {
        use xproto::{
            BUTTON_PRESS_EVENT, BUTTON_RELEASE_EVENT, KEY_PRESS_EVENT, KEY_RELEASE_EVENT,
            MOTION_NOTIFY_EVENT,
        };
        match job {
            Do::Pointer(fx, fy) => {
                if let Some(p) = self.area().map(|a| picture_point(a, self.picture, fx, fy)) {
                    self.fake(MOTION_NOTIFY_EVENT, 0, p.0 as i16, p.1 as i16)?;
                }
            }
            Do::MoveBy(dx, dy) => {
                self.fake(MOTION_NOTIFY_EVENT, 1, dx.round() as i16, dy.round() as i16)?
            }
            Do::Button(code, down) => {
                if let Some(b) = x_button(code) {
                    let kind = if down {
                        BUTTON_PRESS_EVENT
                    } else {
                        BUTTON_RELEASE_EVENT
                    };
                    self.fake(kind, b, 0, 0)?;
                }
            }
            Do::Notches(v, h) => self.notches(v, h)?,
            Do::Scroll(dx, dy) => {
                let (n, rest) =
                    scroll_notches(self.wheel, dx, dy, crate::input::state::PX_PER_NOTCH);
                self.wheel = rest;
                self.notches(-n.1, n.0)?;
            }
            Do::Key(code, down) => {
                if let Some(k) = x_keycode(code) {
                    let kind = if down {
                        KEY_PRESS_EVENT
                    } else {
                        KEY_RELEASE_EVENT
                    };
                    self.fake(kind, k, 0, 0)?;
                }
            }
            Do::Sync(done) => {
                // A round trip: the server has acted on everything before it.
                self.d
                    .conn
                    .get_input_focus()
                    .map_err(xerr)?
                    .reply()
                    .map_err(xerr)?;
                let _ = done.send(());
            }
        }
        Ok(())
    }
}

/// A point of the picture (`fx`, `fy`, fractions of a picture of `picture` pixels) on the root window, for an area
/// (x, y, w, h) shown in it at its own shape with bars around it, as the capture fits it now (a window resized
/// mid-show has other bars than at the start). A point on a bar is held to the area's edge.
pub fn picture_point(
    area: (i32, i32, u32, u32),
    picture: (u32, u32),
    fx: f64,
    fy: f64,
) -> (i32, i32) {
    let (_, _, w, h) = area;
    let (ax, ay) = crate::input::map::Geometry::alone(w as f64, h as f64)
        .fitted(picture, (w, h))
        .area_fraction(fx, fy);
    area_point(area, ax, ay)
}

/// A point of an area (x, y, w, h) at fractions (`fx`, `fy`), its last pixel at 1.
pub fn area_point((x, y, w, h): (i32, i32, u32, u32), fx: f64, fy: f64) -> (i32, i32) {
    let at =
        |o: i32, len: u32, f: f64| o + (f.clamp(0.0, 1.0) * (len.max(1) - 1) as f64).round() as i32;
    (at(x, w, fx), at(y, h, fy))
}

/// X's button for an evdev button code: left 1, middle 2, right 3, back 8, forward 9.
pub fn x_button(code: u16) -> Option<u8> {
    match code {
        0x110 => Some(1),
        0x112 => Some(2),
        0x111 => Some(3),
        0x113 | 0x116 => Some(8),
        0x114 | 0x115 => Some(9),
        _ => None,
    }
}

/// X's keycode for an evdev key code: 8 more (the evdev and libinput drivers', and Xvfb's keymap).
pub fn x_keycode(code: u16) -> Option<u8> {
    u8::try_from(code as u32 + 8).ok()
}

/// A wheel button and how many clicks of it.
pub type Clicks = Option<(u8, u32)>;

/// The wheel's buttons for notches up (`vertical` > 0) and right (`horizontal` > 0): 4 up, 5 down, 6 left, 7 right,
/// each with how many clicks.
pub fn wheel_buttons(vertical: i32, horizontal: i32) -> (Clicks, Clicks) {
    let v = match vertical {
        0 => None,
        n if n > 0 => Some((4, n as u32)),
        n => Some((5, n.unsigned_abs())),
    };
    let h = match horizontal {
        0 => None,
        n if n > 0 => Some((7, n as u32)),
        n => Some((6, n.unsigned_abs())),
    };
    (v, h)
}

/// Pixels of a smooth scroll as whole notches (`(horizontal, vertical)`, right and down positive), the rest kept
/// for the next one.
pub fn scroll_notches(rest: (f64, f64), dx: f64, dy: f64, per: f64) -> ((i32, i32), (f64, f64)) {
    let (sx, sy) = (rest.0 + dx, rest.1 + dy);
    let (nx, ny) = ((sx / per).trunc(), (sy / per).trunc());
    ((nx as i32, ny as i32), (sx - nx * per, sy - ny * per))
}

/// A pick made off the runtime: the X11 capture of a show, stopped by `cancel` (the show stopped while the person
/// was to click).
pub async fn grab_async(
    window: bool,
    pick: Option<Pick>,
    cancel: &tokio::sync::Notify,
) -> Result<Grab, String> {
    let stop = Arc::new(AtomicBool::new(false));
    let s = stop.clone();
    let job = tokio::task::spawn_blocking(move || {
        let d = Display::open()?;
        d.grab(window, pick.as_ref(), &s)
    });
    tokio::pin!(job);
    tokio::select! {
        r = &mut job => r.map_err(|e| format!("X11: {e}"))?,
        _ = cancel.notified() => {
            stop.store(true, Ordering::Relaxed);
            let _ = job.await;
            Err(crate::mirror::PORTAL_STOPPED.into())
        }
    }
}

/// What can be shown here, for `Screens`: blocking (the X server is asked).
pub fn screens(route: Route) -> Value {
    if route != Route::X11 {
        return screens_json(route, &[], &[]);
    }
    match Display::open() {
        Ok(d) => screens_json(route, &d.monitors(), &d.windows()),
        Err(e) => {
            let mut v = screens_json(route, &[], &[]);
            v["error"] = json!(e);
            v
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_names_its_monitor_or_window() {
        assert_eq!(Pick::parse("monitor"), Ok(None));
        assert_eq!(Pick::parse("window"), Ok(None));
        assert_eq!(
            Pick::parse("monitor:HDMI-1"),
            Ok(Some(Pick::Monitor("HDMI-1".into())))
        );
        assert_eq!(
            Pick::parse("window:0x3a00007"),
            Ok(Some(Pick::Window(0x3a00007)))
        );
        assert_eq!(
            Pick::parse("window:2097164"),
            Ok(Some(Pick::Window(2097164)))
        );
        assert!(Pick::parse("window:zz").is_err());
        assert!(Pick::parse("window:0").is_err());
        assert!(Pick::parse("monitor:").is_err());
        assert!(Pick::parse("virtual:HDMI-1").is_err());
        assert!(Pick::parse("fast:x").is_err());
        assert_eq!(base("window:0x1"), "window");
        assert_eq!(base("monitor"), "monitor");
    }

    #[test]
    fn x11_without_the_screencast_portal_is_captured_by_the_x_server() {
        // Cinnamon, MATE, Xfce on X11 (LUCH-44): no ScreenCast.
        assert_eq!(route(None, true, false, false), Route::X11);
        // GNOME or KDE on Xorg: their portal first, the X server when it refuses.
        assert_eq!(route(None, true, false, true), Route::PortalThenX11);
        // A pick from the X11 lists is the X server's.
        assert_eq!(route(None, true, true, true), Route::X11);
        // Wayland: the portal, whatever is asked.
        assert_eq!(route(None, false, true, false), Route::Portal);
        assert_eq!(
            route(Some("x11"), false, false, false),
            Route::Portal,
            "no X display"
        );
        assert_eq!(route(Some("x11"), true, false, true), Route::X11);
        assert_eq!(route(Some("portal"), true, true, false), Route::Portal);
    }

    #[test]
    fn xwayland_is_no_x11_session() {
        assert!(x11_here("x11", "", ":0", false));
        // Cinnamon's user unit: only DISPLAY.
        assert!(x11_here("", "", ":0", false));
        // A Wayland session's unit with XWayland's DISPLAY and nothing else: the compositor's socket says it.
        assert!(!x11_here("", "", ":0", true));
        assert!(x11_here("x11", "", ":0", true), "said outright");
        assert!(!x11_here("wayland", "", ":0", false));
        assert!(!x11_here("", "wayland-0", ":0", false));
        assert!(!x11_here("x11", "", "", false), "no display to open");
    }

    #[test]
    fn the_monitor_shown_is_the_named_one_else_the_primary() {
        let m = |name: &str, x: i32, primary: bool| Monitor {
            name: name.into(),
            x,
            y: 0,
            w: 1920,
            h: 1080,
            primary,
        };
        let list = [m("eDP-1", 0, false), m("HDMI-1", 1920, true)];
        assert_eq!(choose_monitor(&list, None).unwrap().name, "HDMI-1");
        assert_eq!(choose_monitor(&list, Some("eDP-1")).unwrap().name, "eDP-1");
        let e = choose_monitor(&list, Some("DP-3")).unwrap_err();
        assert!(e.contains("eDP-1, HDMI-1"), "{e}");
        let none = [m("eDP-1", 0, false), m("HDMI-1", 1920, false)];
        assert_eq!(choose_monitor(&none, None).unwrap().name, "eDP-1");
        assert!(choose_monitor(&[], None).is_err());
    }

    #[test]
    fn ximagesrc_records_a_monitors_area_or_one_window() {
        let g = Grab {
            display: ":0".into(),
            what: Grabbed::Area {
                x: 1920,
                y: 0,
                w: 1280,
                h: 1024,
            },
            size: (1280, 1024),
            name: String::new(),
        };
        assert_eq!(
            ximagesrc(&g, 60),
            "ximagesrc name=x11src display-name=\":0\" use-damage=false show-pointer=true startx=1920 starty=0 \
             endx=3199 endy=1023 ! video/x-raw,framerate=60/1 "
        );
        let w = Grab {
            what: Grabbed::Window(0x3a00007),
            ..g
        };
        assert!(
            ximagesrc(&w, 30).contains(" xid=60817415 "),
            "{}",
            ximagesrc(&w, 30)
        );
        assert!(!ximagesrc(&w, 30).contains("startx"));
    }

    #[test]
    fn xtest_puts_the_receivers_input_where_the_picture_shows_it() {
        let a = (1920, 100, 1280, 720);
        assert_eq!(area_point(a, 0.0, 0.0), (1920, 100));
        assert_eq!(area_point(a, 1.0, 1.0), (3199, 819));
        assert_eq!(area_point(a, 0.5, 0.5), (2560, 460));
        assert_eq!(area_point(a, 7.0, -1.0), (3199, 100), "held to the area");
        // A 1000x1000 window in a 1920x1080 picture: 1080 wide in the middle, bars of 420 on each side; resized to
        // 2000x500 it is 1920x480 with bars above and below.
        assert_eq!(
            picture_point((100, 50, 1000, 1000), (1920, 1080), 0.5, 0.5),
            (600, 550)
        );
        assert_eq!(
            picture_point((100, 50, 1000, 1000), (1920, 1080), 0.0, 0.0),
            (100, 50),
            "a bar"
        );
        assert_eq!(
            picture_point((100, 50, 1000, 1000), (1920, 1080), 1500.0 / 1920.0, 1.0),
            (1099, 1049)
        );
        assert_eq!(
            picture_point((0, 0, 2000, 500), (1920, 1080), 0.5, 0.5),
            (1000, 250)
        );
        assert_eq!(
            picture_point((0, 0, 2000, 500), (1920, 1080), 0.25, 300.0 / 1080.0),
            (500, 0)
        );
        assert_eq!(x_button(0x110), Some(1));
        assert_eq!(x_button(0x111), Some(3));
        assert_eq!(x_button(0x112), Some(2));
        assert_eq!(x_button(0x113), Some(8));
        assert_eq!(x_button(0x114), Some(9));
        assert_eq!(x_button(0x14a), None, "BTN_TOUCH is no mouse button");
        assert_eq!(x_keycode(30), Some(38), "KEY_A is X's keycode 38");
        assert_eq!(x_keycode(1), Some(9), "Escape");
        assert_eq!(x_keycode(300), None);
        assert_eq!(wheel_buttons(2, 0), (Some((4, 2)), None));
        assert_eq!(wheel_buttons(-1, -3), (Some((5, 1)), Some((6, 3))));
        assert_eq!(wheel_buttons(0, 1), (None, Some((7, 1))));
        // 15 px a notch: 40 px down is two notches, 10 px kept for the next scroll.
        let (n, rest) = scroll_notches((0.0, 0.0), 0.0, 40.0, 15.0);
        assert_eq!(n, (0, 2));
        let (n, _) = scroll_notches(rest, 0.0, 5.0, 15.0);
        assert_eq!(n, (0, 1));
        let (n, rest) = scroll_notches((0.0, 0.0), -20.0, 0.0, 15.0);
        assert_eq!((n, rest.0), ((-1, 0), -5.0));
    }

    #[test]
    fn screens_lists_what_luchctl_and_the_window_can_pick() {
        let v = screens_json(
            Route::X11,
            &[Monitor {
                name: "HDMI-1".into(),
                x: 0,
                y: 0,
                w: 1920,
                h: 1080,
                primary: true,
            }],
            &[Window {
                id: 0x3a00007,
                title: "Notes".into(),
                app: "Xed".into(),
                w: 800,
                h: 600,
            }],
        );
        assert_eq!(v["route"], "x11");
        assert_eq!(v["monitors"][0]["source"], "monitor:HDMI-1");
        assert_eq!(v["windows"][0]["source"], "window:0x3a00007");
        assert_eq!(v["windows"][0]["title"], "Notes");
        assert_eq!(screens_json(Route::Portal, &[], &[])["route"], "portal");
    }
}

/// The display of an X11 session luchd was started in without DISPLAY (LUCH-93: Slackware's KDE on X11, the
/// screencast portal failing and no X server to fall back to): the only X server's socket in /tmp/.X11-unix (`X0` →
/// ":0"). None when DISPLAY is set, the session is not X11, or there is no one server to pick.
pub fn display_to_guess(
    session_type: &str,
    wayland_display: &str,
    display: &str,
    sockets: &[String],
) -> Option<String> {
    if !display.is_empty() || session_type != "x11" || !wayland_display.is_empty() {
        return None;
    }
    let mut servers = sockets.iter().filter_map(|s| {
        s.strip_prefix('X')
            .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
    });
    match (servers.next(), servers.next()) {
        (Some(n), None) => Some(format!(":{n}")),
        _ => None,
    }
}

/// DISPLAY (and XAUTHORITY, ~/.Xauthority when it is there) from `display_to_guess`, before any thread starts.
pub fn guess_display() {
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    let sockets: Vec<String> = std::fs::read_dir("/tmp/.X11-unix")
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    let Some(d) = display_to_guess(
        &var("XDG_SESSION_TYPE"),
        &var("WAYLAND_DISPLAY"),
        &var("DISPLAY"),
        &sockets,
    ) else {
        return;
    };
    eprintln!("[luchd] an X11 session without DISPLAY: the X server at {d}");
    std::env::set_var("DISPLAY", &d);
    if var("XAUTHORITY").is_empty() {
        if let Some(a) = std::env::var_os("HOME")
            .map(|h| std::path::Path::new(&h).join(".Xauthority"))
            .filter(|a| a.is_file())
        {
            std::env::set_var("XAUTHORITY", a);
        }
    }
}

#[cfg(test)]
mod display_tests {
    use super::display_to_guess;

    #[test]
    fn an_x11_session_without_display_takes_its_only_x_server() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(
            display_to_guess("x11", "", "", &s(&["X0"])).as_deref(),
            Some(":0")
        );
        assert_eq!(
            display_to_guess("x11", "", "", &s(&["X1", "lock"])).as_deref(),
            Some(":1")
        );
        // Set already, not X11, Wayland's, two servers, none: left alone.
        assert_eq!(display_to_guess("x11", "", ":2", &s(&["X0"])), None);
        assert_eq!(display_to_guess("wayland", "", "", &s(&["X0"])), None);
        assert_eq!(display_to_guess("", "", "", &s(&["X0"])), None);
        assert_eq!(display_to_guess("x11", "wayland-0", "", &s(&["X0"])), None);
        assert_eq!(display_to_guess("x11", "", "", &s(&["X0", "X1"])), None);
        assert_eq!(display_to_guess("x11", "", "", &s(&["Xfoo"])), None);
        assert_eq!(display_to_guess("x11", "", "", &[]), None);
    }
}
