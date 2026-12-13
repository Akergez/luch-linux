//! The background search for Miracast screens (docs/wifi-direct.md, "Searching in the background"): bursts by
//! luch-proto's schedule (`luch_proto::scout`) while a picker is open (`Picker(true)` from the GNOME menu or
//! luch-gui's window, or a client's `Find` climbing), never while this computer shows something or holds a direct
//! connection, never with `MiracastSearch` off. One search at a time on the radio: an asked-for search
//! (`Find("miracast")`) waits for a burst running and counts as one.
//!
//! The radio, the "busy" question and what to do with the sinks heard are given at start, so tests drive the
//! schedule with a fake radio on a paused clock.

use std::{
    collections::HashSet,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};

use futures_util::future::BoxFuture;
use luch_proto::scout::{self, Next, Off};
use serde_json::{json, Value};
use tokio::{
    sync::{watch, Notify},
    time::Instant,
};

use super::{sightings, Discovery, Sink};

/// One search on the radio: `within`, `how`, ended sooner when `stop` turns true; each sink as it is heard to
/// `heard`. Resolves to the sinks heard.
pub trait Radio: Send + Sync + 'static {
    fn burst(
        &self,
        within: Duration,
        how: Discovery,
        stop: watch::Receiver<bool>,
        heard: Arc<dyn Fn(&Sink) + Send + Sync>,
    ) -> BoxFuture<'static, Result<Vec<Sink>, String>>;
    /// What searches ("NetworkManager", "wpa_supplicant"), for `WifiDirect`.
    fn how(&self) -> String {
        String::new()
    }
}

pub type Busy = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;
pub type Found = Arc<dyn Fn(Vec<Sink>) + Send + Sync>;
pub type Enabled = Arc<dyn Fn() -> bool + Send + Sync>;

/// While a burst runs: how often whether this computer started showing something is asked.
const CHECK_BUSY: Duration = Duration::from_secs(1);

struct Inner {
    sc: scout::Scout,
    /// Who holds a picker open: callers on the bus by their unique name, "find" for a climb.
    holders: HashSet<String>,
    /// Ends the burst running.
    stop: Option<watch::Sender<bool>>,
    state: &'static str,
    next: Option<Instant>,
}

pub struct Scout {
    inner: Mutex<Inner>,
    wake: Notify,
    /// One search on the radio at a time.
    radio_lock: tokio::sync::Mutex<()>,
    t0: Instant,
    radio: Arc<dyn Radio>,
    enabled: Enabled,
    busy: Busy,
    found: Found,
    /// The background search's failure for a device not ready was logged (`worth_logging`).
    unready_told: Mutex<bool>,
}

static SCOUT: OnceLock<Arc<Scout>> = OnceLock::new();

/// `MiracastSearch`: on unless the person switched it off.
static ON: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn on() -> bool {
    ON.load(std::sync::atomic::Ordering::Relaxed)
}

/// Saved in ~/.config/luch/miracast-search; a burst running stops within a second when it goes off.
pub fn set_on(on: bool) {
    ON.store(on, std::sync::atomic::Ordering::Relaxed);
    if let Ok(d) = crate::config_dir() {
        let _ = std::fs::write(d.join("miracast-search"), if on { "1" } else { "0" });
    }
    if let Some(s) = get() {
        s.wake.notify_one();
    }
}

/// What was saved, at start.
pub fn load() {
    if let Ok(d) = crate::config_dir() {
        if let Ok(t) = std::fs::read_to_string(d.join("miracast-search")) {
            ON.store(t.trim() != "0", std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// luchd's own, once started (`start`).
pub fn get() -> Option<Arc<Scout>> {
    SCOUT.get().cloned()
}

/// Makes luchd's scout and runs it for as long as luchd runs.
pub fn start(radio: Arc<dyn Radio>, enabled: Enabled, busy: Busy, found: Found) -> Arc<Scout> {
    let s = Scout::new(radio, enabled, busy, found);
    let _ = SCOUT.set(s.clone());
    tokio::spawn(s.clone().run());
    s
}

impl Scout {
    pub fn new(radio: Arc<dyn Radio>, enabled: Enabled, busy: Busy, found: Found) -> Arc<Scout> {
        Arc::new(Scout {
            inner: Mutex::new(Inner {
                sc: scout::Scout::default(),
                holders: HashSet::new(),
                stop: None,
                state: Off::Closed.as_str(),
                next: None,
            }),
            wake: Notify::new(),
            radio_lock: tokio::sync::Mutex::new(()),
            t0: Instant::now(),
            radio,
            enabled,
            busy,
            found,
            unready_told: Mutex::new(false),
        })
    }

    fn now(&self) -> Duration {
        self.t0.elapsed()
    }

    /// A picker opened (`who`: its caller; once however often it says so). Opening again is something done in it.
    pub fn open(&self, who: &str) {
        let now = self.now();
        {
            let mut i = self.inner.lock().unwrap();
            i.holders.insert(who.to_string());
            i.sc.open(now);
        }
        // What was heard stays listed while someone chooses (not past the search: Off(Idle) lets it go).
        sightings::hold(true);
        self.wake.notify_one();
    }

    /// Ends the burst running now, if any (its radio is let go when it has stopped).
    fn cut(&self) {
        if let Some(s) = self.inner.lock().unwrap().stop.take() {
            let _ = s.send(true);
        }
    }

    /// The radio for a connection being made to a Miracast TV: the burst running ends at once, and none starts until
    /// the guard goes (by then the group is up, and this computer busy).
    pub async fn quiet(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.cut();
        self.radio_lock.lock().await
    }

    /// A picker closed, or its caller left the bus. The last one ends the burst running at once.
    pub fn close(&self, who: &str) {
        let last = {
            // Also from a drop while a climb unwinds (`holding`): never a second panic.
            let mut i = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if !i.holders.remove(who) || !i.holders.is_empty() {
                false
            } else {
                i.sc.close();
                if let Some(s) = i.stop.take() {
                    let _ = s.send(true);
                }
                true
            }
        };
        if last {
            sightings::hold(false);
            self.wake.notify_one();
        }
    }

    /// The person did something in a picker (`Mirror`, `Cast`, a search): it is not idle.
    pub fn touch(&self) {
        let now = self.now();
        let open = {
            let mut i = self.inner.lock().unwrap();
            i.sc.touch(now);
            i.sc.is_open()
        };
        if open {
            sightings::hold(true);
        }
        self.wake.notify_one();
    }

    /// While `fut` runs a picker is open for `who` (a client's `Find` climbing); closed however it ends, a cancel
    /// included (a stuck climb that a new Find replaces).
    pub async fn holding<F: std::future::Future>(&self, who: &str, fut: F) -> F::Output {
        struct Close<'a>(&'a Scout, &'a str);
        impl Drop for Close<'_> {
            fn drop(&mut self) {
                self.0.close(self.1);
            }
        }
        self.open(who);
        let _close = Close(self, who);
        fut.await
    }

    /// Where it stands, for `WifiDirect`.
    pub fn status(&self) -> Value {
        let i = self.inner.lock().unwrap();
        let mut v = json!({"on": (self.enabled)(), "pickers": i.holders.len(), "state": i.state,
                           "how": self.radio.how()});
        if let (Some(t), "waiting") = (i.next, i.state) {
            v["next_s"] = json!(t.saturating_duration_since(Instant::now()).as_secs());
        }
        v
    }

    /// A search the person asked for (`Find("miracast")`): a full one of `within` now, the burst running (if any)
    /// ended for it; it counts as one of the schedule's.
    pub async fn search_now(&self, within: Duration) -> Result<Vec<Sink>, String> {
        // The person's search waits for nobody: the burst running (if any) ends here.
        self.cut();
        let _radio = self.radio_lock.lock().await;
        let now = self.now();
        let (tx, rx) = watch::channel(false);
        {
            let mut i = self.inner.lock().unwrap();
            i.sc.touch(now);
            i.sc.started(now);
        }
        let found = self.found.clone();
        let heard: Arc<dyn Fn(&Sink) + Send + Sync> = Arc::new(move |s| found(vec![s.clone()]));
        let r = self.radio.burst(within, Discovery::Full, rx, heard).await;
        drop(tx);
        if let Ok(sinks) = &r {
            (self.found)(sinks.clone());
        }
        r
    }

    fn set(&self, state: &'static str, next: Option<Instant>) {
        let mut i = self.inner.lock().unwrap();
        (i.state, i.next) = (state, next);
    }

    /// The schedule, for as long as luchd runs.
    pub async fn run(self: Arc<Self>) {
        loop {
            let enabled = (self.enabled)();
            let busy = (self.busy)().await;
            let next = self
                .inner
                .lock()
                .unwrap()
                .sc
                .next(self.now(), enabled, busy);
            match next {
                Next::Search(..) => self.burst().await,
                Next::Wait(d) => {
                    self.set("waiting", Some(Instant::now() + d));
                    tokio::select! {
                        _ = tokio::time::sleep(d) => {}
                        _ = self.wake.notified() => {}
                    }
                }
                Next::Off(why) => {
                    self.set(why.as_str(), None);
                    if why == Off::Idle {
                        sightings::hold(false);
                    }
                    // Busy and off change without a word to us: asked again now and then.
                    tokio::select! {
                        _ = tokio::time::sleep(CHECK_BUSY), if matches!(why, Off::Busy | Off::Disabled) => {}
                        _ = self.wake.notified() => {}
                    }
                }
            }
        }
    }

    async fn burst(self: &Arc<Self>) {
        let _radio = self.radio_lock.lock().await;
        // Asked again with the radio ours: while waiting for it a search the person asked for may have run (then the
        // next is later and shorter), a connection been made, or the picker closed.
        let (enabled, busy) = ((self.enabled)(), (self.busy)().await);
        let (tx, rx) = watch::channel(false);
        let (within, how) = {
            let mut i = self.inner.lock().unwrap();
            let now = self.now();
            let Next::Search(within, how) = i.sc.next(now, enabled, busy) else {
                return;
            };
            i.sc.started(now);
            i.stop = Some(tx.clone());
            (i.state, i.next) = ("searching", None);
            (within, how)
        };
        // This computer starting to show something, or the setting going off, ends the burst too.
        let watch = {
            let (me, tx) = (self.clone(), tx.clone());
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(CHECK_BUSY).await;
                    if !(me.enabled)() || (me.busy)().await {
                        let _ = tx.send(true);
                        return;
                    }
                }
            })
        };
        let found = self.found.clone();
        let heard: Arc<dyn Fn(&Sink) + Send + Sync> = Arc::new(move |s| found(vec![s.clone()]));
        match self.radio.burst(within, how, rx, heard).await {
            Ok(sinks) => {
                worth_logging(&mut self.unready_told.lock().unwrap(), Ok(()));
                (self.found)(sinks)
            }
            Err(e) => {
                if worth_logging(&mut self.unready_told.lock().unwrap(), Err(&e)) {
                    if super::nm::unready(&e) {
                        eprintln!(
                            "[luchd] p2p: the background search waits for NetworkManager's Wi-Fi Direct device \
                             (said once until a search works): {e}"
                        );
                    } else {
                        eprintln!("[luchd] p2p: the background search failed: {e}");
                    }
                }
            }
        }
        watch.abort();
        self.inner.lock().unwrap().stop = None;
    }
}

/// Whether a burst's outcome goes to the log: every failure, except NetworkManager's Wi-Fi Direct device not ready
/// told again (a burst every 40 s while a picker is open, for as long as wpa_supplicant is away): once, until a
/// search works again. `told`: whether it was.
fn worth_logging(told: &mut bool, r: Result<(), &str>) -> bool {
    match r {
        Ok(()) => {
            *told = false;
            false
        }
        Err(e) if super::nm::unready(e) => !std::mem::replace(told, true),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A radio that writes down each burst (when, how long it was given, how) and how long each ran, and hears one
    /// TV in each.
    struct FakeRadio {
        t0: Instant,
        starts: Mutex<Vec<(u64, u64, Discovery)>>,
        ran: Mutex<Vec<u64>>,
    }

    impl Radio for Arc<FakeRadio> {
        fn burst(
            &self,
            within: Duration,
            how: Discovery,
            mut stop: watch::Receiver<bool>,
            heard: Arc<dyn Fn(&Sink) + Send + Sync>,
        ) -> BoxFuture<'static, Result<Vec<Sink>, String>> {
            let me = self.clone();
            Box::pin(async move {
                let t = Instant::now();
                me.starts.lock().unwrap().push((
                    t.duration_since(me.t0).as_secs(),
                    within.as_secs(),
                    how,
                ));
                let tv = crate::p2p::tests::sample("02:00:00:00:00:11", "Living room TV");
                heard(&tv);
                tokio::select! {
                    _ = tokio::time::sleep(within) => {}
                    _ = stop.wait_for(|s| *s) => {}
                }
                me.ran.lock().unwrap().push(t.elapsed().as_secs());
                Ok(vec![tv])
            })
        }
    }

    fn rig(busy: Arc<AtomicBool>) -> (Arc<Scout>, Arc<FakeRadio>, Arc<Mutex<usize>>) {
        let radio = Arc::new(FakeRadio {
            t0: Instant::now(),
            starts: Mutex::default(),
            ran: Mutex::default(),
        });
        let found = Arc::new(Mutex::new(0));
        let f = found.clone();
        let s = Scout::new(
            Arc::new(radio.clone()),
            Arc::new(|| true),
            Arc::new(move || {
                let b = busy.load(Ordering::SeqCst);
                Box::pin(async move { b })
            }),
            Arc::new(move |v| *f.lock().unwrap() += v.len()),
        );
        tokio::spawn(s.clone().run());
        (s, radio, found)
    }

    #[test]
    fn a_device_not_ready_is_logged_once_until_a_search_works_again() {
        let mut told = false;
        let not_ready = format!(
            "{}: the Wi-Fi Direct device is unavailable",
            crate::p2p::nm::NOT_READY
        );
        let raw = "org.freedesktop.NetworkManager.Device.NotActive: WPA Supplicant management interface is \
                   currently unavailable.";
        assert!(worth_logging(&mut told, Err(&not_ready)));
        // Every 40 s while the picker is open: not again.
        assert!(!worth_logging(&mut told, Err(&not_ready)));
        assert!(!worth_logging(&mut told, Err(raw)));
        // Any other failure is told each time, as before.
        assert!(worth_logging(&mut told, Err("no system bus: gone")));
        assert!(worth_logging(&mut told, Err("no system bus: gone")));
        assert!(!worth_logging(&mut told, Err(raw)));
        // A search that worked: the next time the device is not ready is told again.
        assert!(!worth_logging(&mut told, Ok(())));
        assert!(worth_logging(&mut told, Err(raw)));
    }

    #[tokio::test(start_paused = true)]
    async fn an_open_picker_gets_the_schedule_s_bursts_and_closing_it_stops_the_one_running() {
        let _seen = sightings::isolated().await;
        let (s, radio, found) = rig(Arc::default());
        tokio::time::sleep(Duration::from_secs(5)).await;
        assert!(
            radio.starts.lock().unwrap().is_empty(),
            "nothing without a picker"
        );
        assert_eq!(s.status()["state"], "closed");
        s.open(":1.42");
        s.open(":1.42");
        tokio::time::sleep(Duration::from_secs(90)).await;
        use Discovery::*;
        assert_eq!(
            *radio.starts.lock().unwrap(),
            vec![(5, 12, Full), (47, 8, Social), (89, 8, Social)]
        );
        assert_eq!(*radio.ran.lock().unwrap(), vec![12, 8]);
        assert!(
            *found.lock().unwrap() >= 4,
            "each TV as heard and at the end"
        );
        assert_eq!(s.status()["pickers"], 1);
        assert_eq!(s.status()["state"], "searching");
        // Open 2 minutes: the next one 75 s after the last, at 164. Closed 3 s into it: it ends then, and no more
        // come.
        tokio::time::sleep(Duration::from_secs(72)).await;
        s.close(":1.42");
        tokio::time::sleep(Duration::from_secs(300)).await;
        assert_eq!(radio.starts.lock().unwrap().last(), Some(&(164, 8, Social)));
        assert_eq!(radio.starts.lock().unwrap().len(), 4);
        assert_eq!(radio.ran.lock().unwrap().last(), Some(&3));
        assert_eq!(s.status()["state"], "closed");
    }

    #[tokio::test(start_paused = true)]
    async fn no_burst_while_showing_and_an_asked_for_search_cuts_the_running_one_short() {
        let _seen = sightings::isolated().await;
        let busy = Arc::new(AtomicBool::new(true));
        let (s, radio, _) = rig(busy.clone());
        s.open("find");
        tokio::time::sleep(Duration::from_secs(30)).await;
        assert!(radio.starts.lock().unwrap().is_empty());
        assert_eq!(s.status()["state"], "busy");
        busy.store(false, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(3)).await;
        // The first burst runs (12 s); a search asked for 2 s into it ends it there and runs in full at once.
        let got = s.search_now(Duration::from_secs(10)).await.unwrap();
        assert_eq!(got.len(), 1);
        let b = radio.starts.lock().unwrap().clone();
        assert_eq!(b.len(), 2, "{b:?}");
        assert_eq!((b[0].1, b[0].2), (12, Discovery::Full));
        assert_eq!((b[1].1, b[1].2), (10, Discovery::Full));
        assert!(
            b[1].0 <= b[0].0 + 4,
            "the person's search waits for nobody: {b:?}"
        );
        assert!(
            radio.ran.lock().unwrap()[0] <= 3,
            "the running one was cut short"
        );
        // It counts as the schedule's: the next is a short one 42 s after it, no full one again.
        tokio::time::sleep(Duration::from_secs(45)).await;
        let b = radio.starts.lock().unwrap().clone();
        assert_eq!(b.len(), 3, "{b:?}");
        assert_eq!((b[2].1, b[2].2), (8, Discovery::Social));
        assert!(b[2].0 >= b[1].0 + 42, "{b:?}");
        // Showing starts in the middle of a burst: it ends within a second or two, and none follows.
        while s.status()["state"] != "searching" {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
        let n = radio.starts.lock().unwrap().len();
        busy.store(true, Ordering::SeqCst);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(radio.starts.lock().unwrap().len(), n);
        assert!(*radio.ran.lock().unwrap().last().unwrap() <= 2);
        // A climb holding the picker gives it back when it ends.
        s.close("find");
        s.holding("find", tokio::time::sleep(Duration::from_secs(1)))
            .await;
        assert_eq!(s.status()["pickers"], 0);
        // And when it is cancelled (a stuck climb replaced by a new Find): not left open.
        let held = s.holding("find", tokio::time::sleep(Duration::from_secs(60)));
        let _ = tokio::time::timeout(Duration::from_secs(1), held).await;
        assert_eq!(s.status()["pickers"], 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_connection_being_made_ends_the_burst_and_keeps_the_radio_until_it_is_made() {
        let _seen = sightings::isolated().await;
        let (s, radio, _) = rig(Arc::default());
        s.open(":1.7");
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(s.status()["state"], "searching");
        let quiet = s.quiet().await;
        // Ended at once, not at the next busy check.
        assert_eq!(*radio.ran.lock().unwrap(), vec![2]);
        tokio::time::sleep(Duration::from_secs(120)).await;
        assert_eq!(
            radio.starts.lock().unwrap().len(),
            1,
            "no burst while the radio is held"
        );
        drop(quiet);
        tokio::time::sleep(Duration::from_secs(2)).await;
        assert_eq!(radio.starts.lock().unwrap().len(), 2);
    }
}
