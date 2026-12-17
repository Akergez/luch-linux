//! Puts the events on this computer: through the RemoteDesktop portal where it has the device, through XTest on an
//! X11 desktop whose picture luchd records itself (x11.rs), through uinput where neither has it (a gamepad, a stylus
//! with pressure, a compositor without the portal), and a touch turned into the pointer where none has a touch
//! screen.

use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

use ashpd::desktop::remote_desktop::{Axis, DeviceType, KeyState, NotifyPointerAxisOptions};

use super::map::Geometry;
use super::portal::Remote;
use super::state::{Event, Pen, BTN_LEFT};
use super::uinput::{self, Device, Ev, EV_KEY, EV_REL};

/// The touch slot a stylus takes where it can only be a touch.
const PEN_SLOT: u32 = 15;

/// KDE: the output that is shown, which the uinput touch screen is given.
struct Screen {
    name: String,
    turns: u8,
    asked: bool,
    /// Whether KWin took it: until then, and where it will not, points are fractions of the whole desktop.
    given: Arc<AtomicBool>,
}

pub struct Injector {
    portal: Option<Arc<Remote>>,
    uinput: bool,
    geo: Geometry,
    /// KDE: the output that is shown, which the uinput touch screen is given.
    touch_output: Option<Screen>,
    kbd_mouse: Option<Device>,
    abs_pointer: Option<Device>,
    touch: Option<Device>,
    pen: Option<Device>,
    pads: BTreeMap<u8, Device>,
    /// uinput touch slots down now, with their tracking ids.
    slots: BTreeMap<u32, i32>,
    next_tracking: i32,
    last_pen: Option<Pen>,
    /// Without a touch screen device the first contact drives the pointer: its slot.
    pointer_finger: Option<u32>,
    /// Whether the stylus is down as a touch (no pen device).
    pen_as_touch: bool,
    /// The portal stopped answering (a call took over `PORTAL_CALL`): uinput only from then on, so that one stuck
    /// call never holds every later event (and the watchdog) back.
    portal_stuck: bool,
    /// `PORTAL_CALL`, or a test's own.
    portal_call: std::time::Duration,
    /// The X server's XTest, for the X11 path's picture (and the fast mode's on X11): pointer, buttons, wheel and
    /// keys, ahead of uinput.
    xtest: Option<crate::x11::XTest>,
}

/// How long one RemoteDesktop portal call may take before the portal counts as stuck. (In tests a minute: a busy
/// machine's fake portal is slow, not stuck; the stuck portal's test sets its own, `with_portal_call`.)
const PORTAL_CALL: std::time::Duration = if cfg!(test) {
    std::time::Duration::from_secs(60)
} else {
    std::time::Duration::from_millis(500)
};

impl Injector {
    pub fn new(portal: Option<Arc<Remote>>, uinput: bool, geo: Geometry) -> Self {
        Injector {
            portal,
            uinput,
            geo,
            touch_output: None,
            kbd_mouse: None,
            abs_pointer: None,
            touch: None,
            pen: None,
            pads: BTreeMap::new(),
            slots: BTreeMap::new(),
            next_tracking: 0,
            last_pen: None,
            pointer_finger: None,
            pen_as_touch: false,
            portal_stuck: false,
            portal_call: PORTAL_CALL,
            xtest: None,
        }
    }

    /// The injector with its own limit for one portal call.
    #[cfg(test)]
    pub fn with_portal_call(mut self, limit: std::time::Duration) -> Self {
        self.portal_call = limit;
        self
    }

    /// XTest for the pointer, buttons, wheel and keys (no portal device for them: the X11 path).
    pub fn set_xtest(&mut self, xtest: Option<crate::x11::XTest>) {
        self.xtest = xtest;
    }

    /// Waits until XTest did what it was given (the tests look right after).
    #[cfg(test)]
    pub fn xtest_sync(&self) {
        if let Some(x) = &self.xtest {
            x.sync();
        }
    }

    /// The portal has no pointer here and XTest moves it.
    fn by_xtest(&self) -> bool {
        self.xtest.is_some() && !self.has(DeviceType::POINTER)
    }

    fn has(&self, d: DeviceType) -> bool {
        !self.portal_stuck && self.portal.as_ref().is_some_and(|p| p.devices.contains(d))
    }

    /// What the grant's `accept` lists (PROTOCOL.md 4i).
    pub fn accepts(&self) -> Vec<&'static str> {
        let x = self.xtest.is_some();
        let pointer = self.has(DeviceType::POINTER) || self.uinput || x;
        let mut v = vec![];
        // A touch becomes the pointer where there is no touch screen; only an absolute pointer can follow it.
        if self.has(DeviceType::TOUCHSCREEN) || self.has(DeviceType::POINTER) || self.uinput || x {
            v.push("touch");
        }
        if pointer {
            v.push("pointer");
        }
        if self.has(DeviceType::KEYBOARD) || self.uinput || x {
            v.push("keyboard");
        }
        if self.uinput {
            v.extend(["gamepad", "pen"]);
        }
        v
    }

    pub fn geometry(&self) -> &Geometry {
        &self.geo
    }

    /// Has KWin give the uinput touch screen the output `name`: its points are then fractions of that screen.
    pub fn on_output(&mut self, name: String, turns: u8) {
        self.touch_output = Some(Screen {
            name,
            turns,
            asked: false,
            given: Arc::default(),
        });
    }

    /// At the grant: the touch screen is made, and KWin told its output, before the first finger, which would
    /// otherwise land on another one. Once; KWin remembers it for the next time.
    pub fn prepare(&mut self) {
        let waiting = self.touch_output.as_ref().is_some_and(|s| !s.asked);
        if !waiting || !self.uinput || self.has(DeviceType::POINTER) {
            return;
        }
        let made = Self::device(&mut self.touch, uinput::touchscreen).is_some();
        let Some(screen) = &mut self.touch_output else {
            return;
        };
        screen.asked = true;
        if !made {
            return;
        }
        let (name, given) = (screen.name.clone(), screen.given.clone());
        tokio::spawn(async move {
            let giving = async {
                let conn = zbus::Connection::session().await?;
                super::kwin::give(&conn, uinput::touchscreen().name, &name).await
            };
            match giving.await {
                Ok(()) => given.store(true, Ordering::Relaxed),
                Err(e) => {
                    eprintln!("[luchd] input: the touch screen has no screen of its own: {e}")
                }
            }
        });
    }

    /// The RemoteDesktop session opened once the person allowed control (the fast mode, which needs no portal
    /// for its picture): its devices from now on, and where its stream lies.
    pub fn attach(&mut self, portal: Arc<Remote>, geo: Geometry) {
        self.portal = Some(portal);
        self.geo = geo;
    }

    fn device(slot: &mut Option<Device>, spec: fn() -> uinput::Spec) -> Option<&Device> {
        if slot.is_none() {
            match Device::create(&spec()) {
                Ok(d) => *slot = Some(d),
                Err(e) => {
                    eprintln!("[luchd] input: uinput {}: {e}", spec().name);
                    return None;
                }
            }
        }
        slot.as_ref()
    }

    fn emit(slot: &mut Option<Device>, spec: fn() -> uinput::Spec, ev: &[Ev]) {
        if let Some(d) = Self::device(slot, spec) {
            if let Err(e) = d.emit(ev) {
                eprintln!("[luchd] input: uinput write: {e}");
            }
        }
    }

    /// Puts one event on this computer, within `PORTAL_CALL`: a portal that does not answer is left for uinput.
    /// LUCH_INPUT_DEBUG=1 logs each event with how it went and how long it took.
    pub async fn inject(&mut self, ev: Event) {
        let (t0, what) = (
            std::time::Instant::now(),
            debug().then(|| format!("{ev:?}")),
        );
        let r = tokio::time::timeout(self.portal_call, self.route(ev)).await;
        let took = t0.elapsed().as_secs_f64() * 1000.0;
        let result = match r {
            Ok(Ok(())) => "ok".to_string(),
            Ok(Err(e)) => {
                eprintln!("[luchd] input: {e}");
                format!("error: {e}")
            }
            Err(_) => {
                eprintln!(
                    "[luchd] input: the RemoteDesktop portal did not answer in {} ms: uinput only from now on",
                    self.portal_call.as_millis()
                );
                self.portal_stuck = true;
                "portal stuck".to_string()
            }
        };
        if let Some(what) = what {
            eprintln!("[luchd] input: injected {what}: {result} in {took:.1} ms");
        }
    }

    async fn route(&mut self, ev: Event) -> ashpd::Result<()> {
        match ev {
            Event::TouchDown { slot, x, y } => self.touch(slot, Some((x, y)), true).await?,
            Event::TouchMotion { slot, x, y } => self.touch(slot, Some((x, y)), false).await?,
            Event::TouchUp { slot } => self.touch(slot, None, false).await?,
            Event::Pen(p) => self.pen(Some(p)).await?,
            Event::PenOut => self.pen(None).await?,
            Event::PointerAbs { x, y } => self.pointer_to(x, y).await?,
            Event::PointerRel { dx, dy } => {
                if let Some(p) = self
                    .portal
                    .clone()
                    .filter(|_| self.has(DeviceType::POINTER))
                {
                    p.rd.notify_pointer_motion(&p.session, dx, dy, Default::default())
                        .await?;
                } else if let Some(x) = self.xtest.as_ref() {
                    x.move_by(dx, dy);
                } else if self.uinput {
                    Self::emit(
                        &mut self.kbd_mouse,
                        uinput::keyboard_mouse,
                        &[
                            (EV_REL, uinput::REL_X, dx.round() as i32),
                            (EV_REL, uinput::REL_Y, dy.round() as i32),
                        ],
                    );
                }
            }
            Event::Button { code, down } => self.button(code, down).await?,
            Event::Scroll { dx, dy, finish } => {
                if let Some(p) = self
                    .portal
                    .clone()
                    .filter(|_| self.has(DeviceType::POINTER))
                {
                    p.rd.notify_pointer_axis(
                        &p.session,
                        dx,
                        dy,
                        NotifyPointerAxisOptions::default().set_finish(finish),
                    )
                    .await?;
                } else if let Some(x) = self.xtest.as_ref() {
                    x.scroll(dx, dy);
                } else if self.uinput {
                    // 120 per notch of PX_PER_NOTCH pixels; the wheel's own axis counts up for "up".
                    let hi = |px: f64| (px / super::state::PX_PER_NOTCH * 120.0).round() as i32;
                    Self::emit(
                        &mut self.kbd_mouse,
                        uinput::keyboard_mouse,
                        &[
                            (EV_REL, uinput::REL_WHEEL_HI_RES, -hi(dy)),
                            (EV_REL, uinput::REL_HWHEEL_HI_RES, hi(dx)),
                        ],
                    );
                }
            }
            Event::Notches {
                vertical,
                horizontal,
            } => {
                if let Some(p) = self
                    .portal
                    .clone()
                    .filter(|_| self.has(DeviceType::POINTER))
                {
                    for (axis, steps) in
                        [(Axis::Vertical, vertical), (Axis::Horizontal, horizontal)]
                    {
                        if steps != 0 {
                            p.rd.notify_pointer_axis_discrete(
                                &p.session,
                                axis,
                                steps,
                                Default::default(),
                            )
                            .await?;
                        }
                    }
                } else if let Some(x) = self.xtest.as_ref() {
                    // Up and right are positive here; the portal's and uinput's vertical axis counts down.
                    x.notches(-vertical, horizontal);
                } else if self.uinput {
                    Self::emit(
                        &mut self.kbd_mouse,
                        uinput::keyboard_mouse,
                        &[
                            (EV_REL, uinput::REL_WHEEL, -vertical),
                            (EV_REL, uinput::REL_WHEEL_HI_RES, -vertical * 120),
                            (EV_REL, uinput::REL_HWHEEL, horizontal),
                            (EV_REL, uinput::REL_HWHEEL_HI_RES, horizontal * 120),
                        ],
                    );
                }
            }
            Event::Key { code, down } => {
                if let Some(p) = self
                    .portal
                    .clone()
                    .filter(|_| self.has(DeviceType::KEYBOARD))
                {
                    p.rd.notify_keyboard_keycode(
                        &p.session,
                        code as i32,
                        state(down),
                        Default::default(),
                    )
                    .await?;
                } else if let Some(x) = self
                    .xtest
                    .as_ref()
                    // A key X has no keycode for goes to uinput where it may.
                    .filter(|_| crate::x11::x_keycode(code).is_some() || !self.uinput)
                {
                    x.key(code, down);
                } else if self.uinput {
                    Self::emit(
                        &mut self.kbd_mouse,
                        uinput::keyboard_mouse,
                        &[(EV_KEY, code, down as i32)],
                    );
                }
            }
            Event::Pad(pad) if self.uinput => {
                let mut slot = self.pads.remove(&pad.index);
                Self::emit(&mut slot, uinput::gamepad, &uinput::pad_events(&pad));
                if let Some(d) = slot {
                    self.pads.insert(pad.index, d);
                }
            }
            Event::PadGone(i) => {
                self.pads.remove(&i); // dropping the device unplugs it
            }
            Event::Pad(_) => {}
        }
        Ok(())
    }

    async fn pointer_to(&mut self, x: f64, y: f64) -> ashpd::Result<()> {
        if let Some(p) = self
            .portal
            .clone()
            .filter(|_| self.has(DeviceType::POINTER))
        {
            let (sx, sy) = self.geo.stream_point(x, y);
            p.rd.notify_pointer_motion_absolute(&p.session, p.node, sx, sy, Default::default())
                .await?;
        } else if let Some(xt) = self.xtest.as_ref() {
            // XTest works out the bars itself, from what is shown now (a window may have been resized).
            xt.pointer(x, y);
        } else if self.uinput {
            let (fx, fy) = self.geo.layout_fraction(x, y);
            Self::emit(
                &mut self.abs_pointer,
                uinput::abs_pointer,
                &uinput::abs_pointer_events(fx, fy),
            );
        }
        Ok(())
    }

    async fn button(&mut self, code: u16, down: bool) -> ashpd::Result<()> {
        if let Some(p) = self
            .portal
            .clone()
            .filter(|_| self.has(DeviceType::POINTER))
        {
            p.rd.notify_pointer_button(&p.session, code as i32, state(down), Default::default())
                .await?;
        } else if let Some(x) = self.xtest.as_ref() {
            x.button(code, down);
        } else if self.uinput {
            Self::emit(
                &mut self.kbd_mouse,
                uinput::keyboard_mouse,
                &[(EV_KEY, code, down as i32)],
            );
        }
        Ok(())
    }

    async fn touch(&mut self, slot: u32, at: Option<(f64, f64)>, down: bool) -> ashpd::Result<()> {
        if let Some(p) = self
            .portal
            .clone()
            .filter(|_| self.has(DeviceType::TOUCHSCREEN))
        {
            match at {
                Some((x, y)) => {
                    let (sx, sy) = self.geo.stream_point(x, y);
                    if down {
                        p.rd.notify_touch_down(
                            &p.session,
                            p.node,
                            slot,
                            sx,
                            sy,
                            Default::default(),
                        )
                        .await?;
                    } else {
                        p.rd.notify_touch_motion(
                            &p.session,
                            p.node,
                            slot,
                            sx,
                            sy,
                            Default::default(),
                        )
                        .await?;
                    }
                }
                None => {
                    p.rd.notify_touch_up(&p.session, slot, Default::default())
                        .await?
                }
            }
        } else if self.uinput && !self.has(DeviceType::POINTER) && !self.by_xtest() {
            let first = self.slots.is_empty();
            let tracking = match (at, down) {
                (Some(_), true) => {
                    self.next_tracking = (self.next_tracking + 1) & 0xffff;
                    self.slots.insert(slot, self.next_tracking);
                    self.next_tracking
                }
                (None, _) => {
                    self.slots.remove(&slot);
                    -1
                }
                _ => -1,
            };
            self.prepare();
            let fraction = at.map(|(x, y)| match &self.touch_output {
                Some(s) if s.given.load(Ordering::Relaxed) => {
                    super::kwin::panel_point(s.turns, self.geo.area_fraction(x, y))
                }
                _ => self.geo.layout_fraction(x, y),
            });
            let ev = uinput::touch_events(
                slot % uinput::SLOTS as u32,
                tracking,
                fraction,
                down && first,
                at.is_none() && self.slots.is_empty(),
            );
            Self::emit(&mut self.touch, uinput::touchscreen, &ev);
        } else {
            // No touch screen device: the first finger is the pointer, the others are ignored.
            if self.pointer_finger.is_none() && down {
                self.pointer_finger = Some(slot);
            }
            if self.pointer_finger != Some(slot) {
                return Ok(());
            }
            match at {
                Some((x, y)) => {
                    self.pointer_to(x, y).await?;
                    if down {
                        self.button(BTN_LEFT, true).await?;
                    }
                }
                None => {
                    self.pointer_finger = None;
                    self.button(BTN_LEFT, false).await?;
                }
            }
        }
        Ok(())
    }

    async fn pen(&mut self, p: Option<Pen>) -> ashpd::Result<()> {
        if self.uinput {
            for frame in pen_step(&mut self.last_pen, p, &self.geo) {
                Self::emit(&mut self.pen, uinput::pen, &frame);
            }
            return Ok(());
        }
        // No pen device: touching is a touch, hovering moves the pointer.
        match p {
            Some(p) if p.touching => {
                let down = !self.pen_as_touch;
                self.pen_as_touch = true;
                self.touch(PEN_SLOT, Some((p.x, p.y)), down).await?;
            }
            other => {
                if std::mem::take(&mut self.pen_as_touch) {
                    self.touch(PEN_SLOT, None, false).await?;
                }
                if let Some(p) = other {
                    self.pointer_to(p.x, p.y).await?;
                }
            }
        }
        Ok(())
    }
}

/// The uinput pen's reports for the stylus now (`p`, None: gone), after `last`: what one Event::Pen or PenOut writes,
/// each report ended by its own SYN.
pub fn pen_step(last: &mut Option<Pen>, p: Option<Pen>, geo: &Geometry) -> Vec<Vec<Ev>> {
    let at = p.map(|p| geo.layout_fraction(p.x, p.y));
    let ev = uinput::pen_events(last.as_ref(), p.as_ref().zip(at));
    *last = p;
    ev
}

/// LUCH_INPUT_DEBUG=1: every datagram and every injected event in the log.
pub fn debug() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("LUCH_INPUT_DEBUG").is_some_and(|v| v != "0"))
}

fn state(down: bool) -> KeyState {
    if down {
        KeyState::Pressed
    } else {
        KeyState::Released
    }
}
