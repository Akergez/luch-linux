//! Native Wayland window host for `luch-recv` (`waylandsink` + `VideoOverlay`).
//!
//! Owns the `wl_surface` / `xdg_toplevel` so it can:
//! 1. Request `zwp_keyboard_shortcuts_inhibit_manager_v1` — `niri` then forwards `Super+...`,
//!    `Alt+Tab` and workspace shortcuts straight to the server (and `Mod+Escape` toggles it).
//! 2. Forward raw Linux evdev keycodes (`wl_keyboard`) and pointer events (`wl_pointer`)
//!    directly to `crate::input::Nav` regardless of keyboard layout.

use std::ffi::c_void;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::Sender,
    Arc, Mutex,
};
use std::thread::JoinHandle;

use gstreamer as gst;
use gstreamer::glib::translate::{FromGlibPtrNone, ToGlibPtr, ToGlibPtrMut};
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use gstreamer_video::prelude::*;
use wayland_client::protocol::{
    wl_buffer, wl_compositor, wl_keyboard, wl_output, wl_pointer, wl_registry, wl_seat, wl_shm,
    wl_shm_pool, wl_surface,
};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::keyboard_shortcuts_inhibit::zv1::client::{
    zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1,
};
use wayland_protocols::wp::pointer_constraints::zv1::client::{
    zwp_locked_pointer_v1, zwp_pointer_constraints_v1,
};
use wayland_protocols::wp::relative_pointer::zv1::client::{
    zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1,
};
use wayland_protocols::xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base};

use crate::input::Nav;

pub struct WaylandHost {
    display_ptr: usize,
    surface_ptr: usize,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct Shared {
    size: Mutex<(i32, i32)>,
    nav: Mutex<Option<Sender<Nav>>>,
    overlay: Mutex<Option<gst_video::VideoOverlay>>,
    closed: AtomicBool,
}

struct State {
    compositor: Option<wl_compositor::WlCompositor>,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    seat: Option<wl_seat::WlSeat>,
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    inhibit_mgr: Option<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1>,
    inhibitor: Option<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1>,
    pointer_constraints: Option<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1>,
    rel_pointer_mgr: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    locked_pointer: Option<zwp_locked_pointer_v1::ZwpLockedPointerV1>,
    _rel_pointer: Option<zwp_relative_pointer_v1::ZwpRelativePointerV1>,
    pointer_locked: bool,
    surface: Option<wl_surface::WlSurface>,
    _xdg_surface: Option<xdg_surface::XdgSurface>,
    toplevel: Option<xdg_toplevel::XdgToplevel>,
    target_output: Option<wl_output::WlOutput>,
    is_fullscreen: bool,
    reapplied_fullscreen: bool,
    pointer: Option<wl_pointer::WlPointer>,
    _keyboard: Option<wl_keyboard::WlKeyboard>,
    backing_pool: Option<wl_shm_pool::WlShmPool>,
    backing_buf: Option<wl_buffer::WlBuffer>,
    backing_size: (i32, i32),
    pointer_xy: (f64, f64),
    pending_size: (i32, i32),
    held_ctrl: bool,
    held_alt: bool,
    shared: Arc<Shared>,
}

impl WaylandHost {
    pub fn open(
        title: &str,
        app_id: &str,
        initial_size: (i32, i32),
        target_output: Option<&str>,
    ) -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("wayland connect: {e}"))?;
        let mut queue = conn.new_event_queue::<State>();
        let qh = queue.handle();

        let shared = Arc::new(Shared {
            size: Mutex::new(initial_size),
            nav: Mutex::new(None),
            overlay: Mutex::new(None),
            closed: AtomicBool::new(false),
        });

        let mut state = State {
            compositor: None,
            shm: None,
            wm_base: None,
            seat: None,
            outputs: Vec::new(),
            inhibit_mgr: None,
            inhibitor: None,
            pointer_constraints: None,
            rel_pointer_mgr: None,
            locked_pointer: None,
            _rel_pointer: None,
            pointer_locked: false,
            surface: None,
            _xdg_surface: None,
            toplevel: None,
            target_output: None,
            is_fullscreen: false,
            reapplied_fullscreen: false,
            pointer: None,
            _keyboard: None,
            backing_pool: None,
            backing_buf: None,
            backing_size: (0, 0),
            pointer_xy: (0.0, 0.0),
            pending_size: initial_size,
            held_ctrl: false,
            held_alt: false,
            shared: shared.clone(),
        };

        let display = conn.display();
        display.get_registry(&qh, ());
        queue
            .roundtrip(&mut state)
            .map_err(|e| format!("wayland roundtrip 1: {e}"))?;
        // Second roundtrip so wl_output::Event::Name arrives for every bound output.
        queue
            .roundtrip(&mut state)
            .map_err(|e| format!("wayland roundtrip outputs: {e}"))?;

        let compositor = state
            .compositor
            .as_ref()
            .ok_or("wayland: no wl_compositor")?;
        let wm_base = state.wm_base.as_ref().ok_or("wayland: no xdg_wm_base")?;

        let surface = compositor.create_surface(&qh, ());
        let xdg_surface = wm_base.get_xdg_surface(&surface, &qh, ());
        let toplevel = xdg_surface.get_toplevel(&qh, ());
        toplevel.set_title(title.to_string());
        toplevel.set_app_id(app_id.to_string());
        let matched_output = target_output.and_then(|want| {
            state
                .outputs
                .iter()
                .find(|(_, name)| name.as_deref() == Some(want))
                .map(|(o, _)| o.clone())
        });
        let known_outputs: Vec<&str> = state
            .outputs
            .iter()
            .filter_map(|(_, n)| n.as_deref())
            .collect();
        eprintln!(
            "[luch-recv] outputs={known_outputs:?} target={target_output:?} matched={}",
            matched_output.is_some()
        );
        toplevel.set_fullscreen(matched_output.as_ref());
        surface.commit();
        state.target_output = matched_output;

        if let Some(seat) = state.seat.as_ref() {
            let pointer = seat.get_pointer(&qh, ());
            state._keyboard = Some(seat.get_keyboard(&qh, ()));
            if let Some(mgr) = state.inhibit_mgr.as_ref() {
                state.inhibitor = Some(mgr.inhibit_shortcuts(&surface, seat, &qh, ()));
                eprintln!("[luch-recv] requested Wayland keyboard-shortcuts-inhibit");
            }
            if let Some(rel_mgr) = state.rel_pointer_mgr.as_ref() {
                state._rel_pointer = Some(rel_mgr.get_relative_pointer(&pointer, &qh, ()));
            }
            if let Some(pc) = state.pointer_constraints.as_ref() {
                state.locked_pointer = Some(pc.lock_pointer(
                    &surface,
                    &pointer,
                    None,
                    zwp_pointer_constraints_v1::Lifetime::Persistent,
                    &qh,
                    (),
                ));
                eprintln!("[luch-recv] requested Wayland pointer-lock + relative-pointer");
            }
            state.pointer = Some(pointer);
        }

        let display_ptr = conn.backend().display_ptr() as usize;
        let surface_ptr = surface.id().as_ptr() as usize;

        state.surface = Some(surface);
        state._xdg_surface = Some(xdg_surface);
        state.toplevel = Some(toplevel);

        queue
            .roundtrip(&mut state)
            .map_err(|e| format!("wayland roundtrip 2: {e}"))?;

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let thread = std::thread::Builder::new()
            .name("luch-recv-wayland".into())
            .spawn(move || {
                let fd = conn.as_fd().as_raw_fd();
                while !stop_bg.load(Ordering::Relaxed) && !state.shared.closed.load(Ordering::Relaxed)
                {
                    let _ = queue.dispatch_pending(&mut state);
                    let _ = conn.flush();
                    if let Some(guard) = queue.prepare_read() {
                        let mut pfd = libc::pollfd {
                            fd,
                            events: libc::POLLIN,
                            revents: 0,
                        };
                        let rc = unsafe { libc::poll(&mut pfd, 1, 25) };
                        if rc > 0 {
                            if guard.read().is_err() {
                                break;
                            }
                        } else {
                            drop(guard);
                        }
                    }
                }
            })
            .map_err(|e| format!("wayland thread: {e}"))?;

        Ok(WaylandHost {
            display_ptr,
            surface_ptr,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    pub fn display_ptr(&self) -> *mut c_void {
        self.display_ptr as *mut c_void
    }

    pub fn surface_ptr(&self) -> usize {
        self.surface_ptr
    }

    pub fn size(&self) -> (i32, i32) {
        *self.shared.size.lock().unwrap()
    }

    pub fn set_nav(&self, tx: Sender<Nav>) {
        *self.shared.nav.lock().unwrap() = Some(tx);
    }

    pub fn set_overlay(&self, overlay: gst_video::VideoOverlay) {
        let (w, h) = self.size();
        let _ = overlay.set_render_rectangle(0, 0, w.max(1), h.max(1));
        *self.shared.overlay.lock().unwrap() = Some(overlay);
    }

    pub fn is_closed(&self) -> bool {
        self.shared.closed.load(Ordering::Relaxed)
    }

    /// Attach GStreamer bus sync handler to pass our `wl_display` and `wl_surface` to `waylandsink`.
    pub fn attach_to_pipeline(self: &Arc<Self>, pipeline: &gst::Pipeline) {
        let Some(bus) = pipeline.bus() else {
            return;
        };
        let host = self.clone();
        bus.set_sync_handler(move |_, msg| {
            match msg.view() {
                gst::MessageView::NeedContext(nc) => {
                    if nc.context_type() == "GstWaylandDisplayHandleContextType" {
                        if let Some(el) = msg
                            .src()
                            .and_then(|s| s.downcast_ref::<gst::Element>().cloned())
                        {
                            let mut ctx = gst::Context::new("GstWaylandDisplayHandleContextType", true);
                            {
                                let s = ctx.get_mut().unwrap().structure_mut();
                                // GStreamer waylandsink expects a gpointer ("handle") carrying `wl_display*`.
                                unsafe {
                                    let ptr = host.display_ptr();
                                    let mut val =
                                        gst::glib::Value::from_type(gst::glib::Type::POINTER);
                                    gst::glib::gobject_ffi::g_value_set_pointer(
                                        val.to_glib_none_mut().0,
                                        ptr,
                                    );
                                    let sval =
                                        gst::glib::SendValue::from_glib_none(val.to_glib_none().0);
                                    s.set_value("handle", sval);
                                }
                            }
                            el.set_context(&ctx);
                        }
                    }
                }
                gst::MessageView::Element(_) => {
                    if gst_video::is_video_overlay_prepare_window_handle_message(msg) {
                        if let Some(overlay) = msg
                            .src()
                            .and_then(|s| s.clone().dynamic_cast::<gst_video::VideoOverlay>().ok())
                        {
                            unsafe {
                                overlay.set_window_handle(host.surface_ptr());
                            }
                            host.set_overlay(overlay);
                        }
                    }
                }
                _ => {}
            }
            gst::BusSyncReply::Pass
        });
    }
}

impl Drop for WaylandHost {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl State {
    fn norm(&self, x: f64, y: f64) -> (f64, f64) {
        let (w, h) = *self.shared.size.lock().unwrap();
        (
            (x / (w.max(1) as f64)).clamp(0.0, 1.0),
            (y / (h.max(1) as f64)).clamp(0.0, 1.0),
        )
    }

    fn send(&self, nav: Nav) {
        if let Some(tx) = self.shared.nav.lock().unwrap().as_ref() {
            let _ = tx.send(nav);
        }
    }

    /// Attach a black `wl_shm` buffer of size `w x h` to the parent `wl_surface` so the compositor maps
    /// the `xdg_toplevel` (waylandsink renders into a child subsurface, which alone won't map the toplevel).
    fn attach_backing(&mut self, w: i32, h: i32, qh: &QueueHandle<Self>) {
        if self.backing_size == (w, h) && self.backing_buf.is_some() {
            return;
        }
        let (Some(shm), Some(surface)) = (self.shm.as_ref(), self.surface.as_ref()) else {
            return;
        };
        let stride = w * 4;
        let bytes = (stride as usize).saturating_mul(h as usize);
        if bytes == 0 || bytes > 64 * 1024 * 1024 {
            return;
        }
        let raw_fd = unsafe {
            libc::memfd_create(
                c"luch-recv-bg".as_ptr(),
                libc::MFD_CLOEXEC,
            )
        };
        if raw_fd < 0 {
            return;
        }
        let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
        if unsafe { libc::ftruncate(fd.as_raw_fd(), bytes as libc::off_t) } != 0 {
            return;
        }
        if let Some(old_buf) = self.backing_buf.take() {
            old_buf.destroy();
        }
        if let Some(old_pool) = self.backing_pool.take() {
            old_pool.destroy();
        }
        let pool = shm.create_pool(fd.as_fd(), bytes as i32, qh, ());
        let buf = pool.create_buffer(0, w, h, stride, wl_shm::Format::Xrgb8888, qh, ());
        surface.attach(Some(&buf), 0, 0);
        surface.damage_buffer(0, 0, w, h);
        self.backing_pool = Some(pool);
        self.backing_buf = Some(buf);
        self.backing_size = (w, h);
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_shm::WlShm,
        _: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_shm_pool::WlShmPool, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_shm_pool::WlShmPool,
        _: wl_shm_pool::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(4), qh, ()));
                }
                "wl_shm" => {
                    state.shm = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "xdg_wm_base" => {
                    state.wm_base = Some(registry.bind(name, version.min(2), qh, ()));
                }
                "wl_seat" if state.seat.is_none() => {
                    state.seat = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "wl_output" => {
                    let out: wl_output::WlOutput = registry.bind(name, version.min(4), qh, ());
                    state.outputs.push((out, None));
                }
                "zwp_keyboard_shortcuts_inhibit_manager_v1" => {
                    state.inhibit_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwp_pointer_constraints_v1" => {
                    state.pointer_constraints = Some(registry.bind(name, version.min(1), qh, ()));
                }
                "zwp_relative_pointer_manager_v1" => {
                    state.rel_pointer_mgr = Some(registry.bind(name, version.min(1), qh, ()));
                }
                _ => {}
            }
        }
    }
}

impl Dispatch<wl_compositor::WlCompositor, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_compositor::WlCompositor,
        _: wl_compositor::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_surface::WlSurface,
        _: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for State {
    fn event(
        _: &mut Self,
        wm_base: &xdg_wm_base::XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            wm_base.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for State {
    fn event(
        state: &mut Self,
        xdg_surface: &xdg_surface::XdgSurface,
        event: xdg_surface::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            xdg_surface.ack_configure(serial);
            let (w, h) = state.pending_size;
            if w > 0 && h > 0 {
                *state.shared.size.lock().unwrap() = (w, h);
                if let Some(overlay) = state.shared.overlay.lock().unwrap().as_ref() {
                    let _ = overlay.set_render_rectangle(0, 0, w, h);
                }
                state.attach_backing(w, h, qh);
            }
            if let Some(surface) = state.surface.as_ref() {
                surface.commit();
            }
            // Re-assert fullscreen on the target output once mapped: compositors like niri
            // reliably run move_to_output + set_fullscreen on mapped toplevels.
            if !state.reapplied_fullscreen && state.target_output.is_some() {
                state.reapplied_fullscreen = true;
                if let Some(toplevel) = state.toplevel.as_ref() {
                    toplevel.set_fullscreen(state.target_output.as_ref());
                }
            }
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for State {
    fn event(
        state: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        event: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                if width > 0 && height > 0 {
                    state.pending_size = (width, height);
                }
                state.is_fullscreen = states.chunks_exact(4).any(|c| {
                    u32::from_ne_bytes([c[0], c[1], c[2], c[3]])
                        == xdg_toplevel::State::Fullscreen as u32
                });
            }
            xdg_toplevel::Event::Close => {
                state.shared.closed.store(true, Ordering::Relaxed);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for State {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_output::WlOutput, ()> for State {
    fn event(
        state: &mut Self,
        output: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            if let Some((_, slot)) = state.outputs.iter_mut().find(|(o, _)| o == output) {
                *slot = Some(name);
            }
        }
    }
}

impl Dispatch<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1, ()>
    for State
{
    fn event(
        _: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1,
        _: zwp_keyboard_shortcuts_inhibit_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1,
        _: zwp_keyboard_shortcuts_inhibitor_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwp_pointer_constraints_v1::ZwpPointerConstraintsV1,
        _: zwp_pointer_constraints_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_locked_pointer_v1::ZwpLockedPointerV1,
        event: zwp_locked_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zwp_locked_pointer_v1::Event::Locked => {
                state.pointer_locked = true;
            }
            zwp_locked_pointer_v1::Event::Unlocked => {
                state.pointer_locked = false;
            }
            _ => {}
        }
    }
}

impl Dispatch<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1, ()> for State {
    fn event(
        _: &mut Self,
        _: &zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1,
        _: zwp_relative_pointer_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &zwp_relative_pointer_v1::ZwpRelativePointerV1,
        event: zwp_relative_pointer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = event {
            if state.pointer_locked || state.locked_pointer.is_some() {
                state.send(Nav::RelMove(dx, dy));
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for State {
    fn event(
        state: &mut Self,
        pointer: &wl_pointer::WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                if state.locked_pointer.is_some() {
                    // Hide local client cursor when locked so only the server cursor is visible.
                    pointer.set_cursor(serial, None, 0, 0);
                }
                state.pointer_xy = (surface_x, surface_y);
                if !state.pointer_locked && state.locked_pointer.is_none() {
                    let (x, y) = state.norm(surface_x, surface_y);
                    state.send(Nav::Move(x, y));
                }
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => {
                state.pointer_xy = (surface_x, surface_y);
                if !state.pointer_locked && state.locked_pointer.is_none() {
                    let (x, y) = state.norm(surface_x, surface_y);
                    state.send(Nav::Move(x, y));
                }
            }
            wl_pointer::Event::Button {
                button,
                state: btn_state,
                ..
            } => {
                let bit = match button {
                    0x110 => Some(0), // BTN_LEFT
                    0x111 => Some(1), // BTN_RIGHT
                    0x112 => Some(2), // BTN_MIDDLE
                    0x113 => Some(3), // BTN_SIDE
                    0x114 => Some(4), // BTN_EXTRA
                    _ => None,
                };
                if let (Some(bit), WEnum::Value(s)) = (bit, btn_state) {
                    let down = s == wl_pointer::ButtonState::Pressed;
                    if state.pointer_locked || state.locked_pointer.is_some() {
                        state.send(Nav::RelButton { bit, down });
                    } else {
                        let at = state.norm(state.pointer_xy.0, state.pointer_xy.1);
                        state.send(Nav::Button { bit, down, at });
                    }
                }
            }
            wl_pointer::Event::Axis { axis, value, .. } => {
                if let WEnum::Value(a) = axis {
                    // Wayland positive vertical axis is down; GStreamer/Nav positive dy is up.
                    let notches = value / 15.0;
                    match a {
                        wl_pointer::Axis::VerticalScroll => state.send(Nav::Scroll {
                            dx: 0.0,
                            dy: -notches,
                        }),
                        wl_pointer::Axis::HorizontalScroll => state.send(Nav::Scroll {
                            dx: notches,
                            dy: 0.0,
                        }),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for State {
    fn event(
        state: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        event: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_keyboard::Event::Leave { .. } => {
                state.held_ctrl = false;
                state.held_alt = false;
            }
            wl_keyboard::Event::Key {
                key,
                state: key_state,
                ..
            } => {
                if let WEnum::Value(s) = key_state {
                    let down = s == wl_keyboard::KeyState::Pressed;
                    let code = key as u16;
                    if code == 29 || code == 97 {
                        state.held_ctrl = down;
                    } else if code == 56 || code == 100 {
                        state.held_alt = down;
                    } else if code == 1 && down && state.held_ctrl && state.held_alt {
                        // Ctrl+Alt+Esc: toggle pointer lock + keyboard-shortcuts-inhibit + input pause
                        // in lockstep so the client compositor immediately regains/releases control.
                        if state.locked_pointer.is_some() || state.inhibitor.is_some() {
                            if let Some(lp) = state.locked_pointer.take() {
                                lp.destroy();
                            }
                            if let Some(inh) = state.inhibitor.take() {
                                inh.destroy();
                            }
                            state.pointer_locked = false;
                            state.send(Nav::SetPaused(true));
                        } else if let Some(surf) = state.surface.as_ref() {
                            if let (Some(pc), Some(ptr)) =
                                (state.pointer_constraints.as_ref(), state.pointer.as_ref())
                            {
                                state.locked_pointer = Some(pc.lock_pointer(
                                    surf,
                                    ptr,
                                    None,
                                    zwp_pointer_constraints_v1::Lifetime::Persistent,
                                    qh,
                                    (),
                                ));
                            }
                            if let (Some(mgr), Some(seat)) =
                                (state.inhibit_mgr.as_ref(), state.seat.as_ref())
                            {
                                state.inhibitor = Some(mgr.inhibit_shortcuts(surf, seat, qh, ()));
                            }
                            state.send(Nav::SetPaused(false));
                        }
                        return;
                    } else if code == 33 && down && state.held_ctrl && state.held_alt {
                        // Ctrl+Alt+F: toggle fullscreen (and restore target output + capture when entering).
                        if let Some(toplevel) = state.toplevel.as_ref() {
                            if state.is_fullscreen {
                                toplevel.unset_fullscreen();
                            } else {
                                toplevel.set_fullscreen(state.target_output.as_ref());
                                if state.locked_pointer.is_none() {
                                    if let (Some(surf), Some(pc), Some(ptr)) = (
                                        state.surface.as_ref(),
                                        state.pointer_constraints.as_ref(),
                                        state.pointer.as_ref(),
                                    ) {
                                        state.locked_pointer = Some(pc.lock_pointer(
                                            surf,
                                            ptr,
                                            None,
                                            zwp_pointer_constraints_v1::Lifetime::Persistent,
                                            qh,
                                            (),
                                        ));
                                    }
                                }
                                if state.inhibitor.is_none() {
                                    if let (Some(surf), Some(mgr), Some(seat)) = (
                                        state.surface.as_ref(),
                                        state.inhibit_mgr.as_ref(),
                                        state.seat.as_ref(),
                                    ) {
                                        state.inhibitor =
                                            Some(mgr.inhibit_shortcuts(surf, seat, qh, ()));
                                    }
                                }
                                state.send(Nav::SetPaused(false));
                            }
                        }
                        return;
                    }
                    state.send(Nav::EvdevKey { code, down });
                }
            }
            _ => {}
        }
    }
}
