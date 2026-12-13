//! Talks to luchd on its own thread: takes commands, reports events, so the window never waits for D-Bus.

use std::{
    sync::{
        mpsc::{self, Sender},
        Arc,
    },
    time::Duration,
};

use futures_util::{Stream, StreamExt};
use tokio::{
    sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender},
    task::JoinHandle,
};
use zbus::Connection;

use crate::{
    bus::{LuchProxy, NAME},
    chooser,
    direct::{Offers, Status},
    known::{Info, Known},
    media::{Playback, Volume},
    messages::{Command, Event, Pick, ReceiverSettings, SenderSettings},
    pairing::Step,
    receivers::{self, Receiver},
    report::{self, Written},
    search::Search,
    sizes,
    stats::Stats,
    update::Update,
    web,
};

/// How often a starting or running show is read, as `luchctl mirror` does.
const POLL: Duration = Duration::from_millis(250);

/// Where events go; `wake` asks the window to draw again.
#[derive(Clone)]
pub struct Events {
    pub to: Sender<Event>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
}

impl Events {
    fn send(&self, event: Event) {
        // A closed window has dropped its end: nobody is left to tell.
        if self.to.send(event).is_ok() {
            (self.wake)();
        }
    }
}

/// The window's end of the worker.
pub struct Worker {
    commands: UnboundedSender<Command>,
    events: mpsc::Receiver<Event>,
}

impl Worker {
    /// Starts the thread on the session bus. `wake` runs after each event.
    pub fn start(wake: impl Fn() + Send + Sync + 'static) -> Worker {
        let (commands, command_rx) = unbounded_channel();
        let (to, events) = mpsc::channel();
        let sink = Events {
            to,
            wake: Arc::new(wake),
        };
        std::thread::spawn(move || {
            let done = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|e| e.to_string())
                .and_then(|runtime| {
                    runtime
                        .block_on(async {
                            session(Connection::session().await?, command_rx, sink.clone()).await
                        })
                        .map_err(words)
                });
            // Only without a session bus: there is no luchd to reach then.
            if let Err(why) = done {
                sink.send(Event::Service(false));
                sink.send(Event::Error(why));
            }
        });
        Worker { commands, events }
    }

    pub fn send(&self, commands: impl IntoIterator<Item = Command>) {
        for command in commands {
            // The thread is only gone after the error it has already reported.
            let _ = self.commands.send(command);
        }
    }

    /// What has happened since the last call, without waiting.
    pub fn events(&self) -> impl Iterator<Item = Event> + '_ {
        self.events.try_iter()
    }
}

/// luchd's proxy without a cache of its properties: a cache filled while luchd was away would keep its failure, and
/// one filled before a restart would show the old version after an update.
pub async fn proxy(conn: &Connection) -> zbus::Result<LuchProxy<'static>> {
    LuchProxy::builder(conn)
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

/// Serves the window over a bus connection, following luchd as it comes and goes.
pub async fn session(
    conn: Connection,
    commands: UnboundedReceiver<Command>,
    events: Events,
) -> zbus::Result<()> {
    let bus = zbus::fdo::DBusProxy::new(&conn).await?;
    // Listen before asking, so a luchd that starts in between is not missed.
    let changes = bus
        .receive_name_owner_changed_with_args(&[(0, NAME)])
        .await?;
    let now = bus.name_has_owner(NAME.try_into()?).await?;
    let presence =
        futures_util::stream::iter([now]).chain(changes.filter_map(|change| async move {
            change.args().ok().map(|a| a.new_owner().is_some())
        }));
    let theme = events.clone();
    tokio::spawn(crate::portal::follow(conn.clone(), move |dark| {
        theme.send(Event::DarkDesktop(dark));
    }));
    serve(proxy(&conn).await?, commands, presence, events).await
}

/// luchd's own words where it gives them.
fn words(e: zbus::Error) -> String {
    match e {
        zbus::Error::MethodError(_, Some(words), _) => words,
        e => e.to_string(),
    }
}

/// How long after a TV's levels changed the list waits for the other TVs' before it is read again.
const LEVELS_SETTLE: Duration = Duration::from_millis(150);

/// Serves the window over one connection until it closes its commands. `presence` says each time luchd appears or
/// goes away.
pub async fn serve(
    luchd: LuchProxy<'static>,
    mut commands: UnboundedReceiver<Command>,
    presence: impl Stream<Item = bool> + Send,
    events: Events,
) -> zbus::Result<()> {
    // Listen before any command can run: a show must not fail unheard.
    let mut changed = luchd.receive_receivers_changed().await?;
    let mut levels = luchd.receive_levels_changed().await?;
    let mut failed = luchd.receive_mirror_failed().await?;
    let mut moves = luchd.receive_show_moved().await?;
    let mut pairing = luchd.receive_pair_changed().await?;
    let mut open_report = luchd.receive_open_report().await?;
    let mut media = luchd.receive_media_state_changed().await?;
    let mut search = luchd.receive_find_progress().await?;
    let mut direct = luchd.receive_direct_changed().await?;
    let mut browsers = luchd.receive_web_approval().await?;
    // An older luchd has no such signal: it never comes.
    let mut integrations = luchd.receive_integrations_changed().await.ok();
    // Also changes made elsewhere, with `luchctl` or the GNOME menu.
    let mut properties = zbus::fdo::PropertiesProxy::builder(luchd.inner().connection())
        .destination(luchd.inner().destination().to_owned())?
        .path(luchd.inner().path().to_owned())?
        .build()
        .await?
        .receive_properties_changed()
        .await?;
    let mut presence = std::pin::pin!(presence);
    let mut watched = Vec::new();
    let mut tick = tokio::time::interval(POLL);
    let mut polling: Option<JoinHandle<()>> = None;
    // When the list is read again after a burst of LevelsChanged.
    let mut levels_due: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            command = commands.recv() => match command {
                Some(Command::Watch(ids)) => watched = ids,
                Some(command) => {
                    tokio::spawn(run(luchd.clone(), command, events.clone()));
                }
                None => return Ok(()),
            },
            Some(up) = presence.next() => {
                events.send(Event::Service(up));
                if up {
                    tokio::spawn(load(luchd.clone(), events.clone()));
                } else {
                    watched.clear();
                }
            }
            Some(_) = changed.next() => {
                tokio::spawn(list(luchd.clone(), events.clone()));
                let (luchd, events) = (luchd.clone(), events.clone());
                tokio::spawn(async move { known(&luchd, &events).await });
            }
            // A TV's volume or battery: they come one by one after RefreshLevels, so the list is read again once,
            // a moment after the first of them, and not for each.
            Some(_) = levels.next() => {
                levels_due.get_or_insert_with(|| tokio::time::Instant::now() + LEVELS_SETTLE);
            }
            _ = tokio::time::sleep_until(levels_due.unwrap_or_else(tokio::time::Instant::now)), if levels_due.is_some() => {
                levels_due = None;
                tokio::spawn(list(luchd.clone(), events.clone()));
            }
            Some(signal) = moves.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::Moved(a.from().to_string()));
                }
            }
            Some(signal) = failed.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::MirrorFailed(a.id().to_string(), a.reason().to_string()));
                }
            }
            Some(signal) = async { integrations.as_mut()?.next().await }, if integrations.is_some() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::IntegrationChanged(a.id().to_string(), a.error().to_string()));
                }
                let (luchd, events) = (luchd.clone(), events.clone());
                tokio::spawn(async move { desktop(&luchd, &events).await });
            }
            Some(_) = browsers.next() => {
                let (luchd, events) = (luchd.clone(), events.clone());
                tokio::spawn(async move { web(&luchd, &events).await });
            }
            Some(signal) = direct.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::Direct(Status::parse(a.status())));
                }
            }
            Some(signal) = search.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::Search(Search::parse(a.status())));
                }
            }
            Some(signal) = media.next() => {
                if let Ok(a) = signal.args() {
                    let playback = Playback::parse(a.state());
                    events.send(Event::Media(a.id().to_string(), playback));
                }
            }
            Some(signal) = open_report.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::OpenReport(a.report().to_string(), a.name().to_string()));
                }
            }
            Some(signal) = pairing.next() => {
                if let Ok(a) = signal.args() {
                    events.send(Event::CodeHint(a.id().to_string(), crate::pairing::hint(a.state())));
                    events.send(Event::CodeWait(a.id().to_string(), crate::pairing::wait(a.state())));
                    events.send(Event::PairingChanged(a.id().to_string(), Step::parse(a.state())));
                }
            }
            _ = tick.tick(), if !watched.is_empty() => {
                // One round at a time: a slow luchd must not pile them up. Checked here and not in the branch's
                // condition, which is only looked at again when another branch fires.
                if polling.as_ref().is_none_or(JoinHandle::is_finished) {
                    polling = Some(tokio::spawn(poll(luchd.clone(), watched.clone(), events.clone())));
                }
            }
            Some(_) = properties.next() => {
                tokio::spawn(settings(luchd.clone(), events.clone()));
            }
        }
    }
}

/// The X11 path's monitors and windows; nothing from a luchd without `Screens()`.
async fn screens(luchd: &LuchProxy<'static>, events: &Events) {
    if let Ok(json) = luchd.screens().await {
        events.send(Event::Screens(crate::screens::Screens::parse(&json)));
    }
}

/// Everything the window shows when luchd has just appeared.
async fn load(luchd: LuchProxy<'static>, events: Events) {
    // Also starts luchd's search for receivers, and asks the TVs for their volume and battery (an older luchd cannot).
    let _ = luchd.refresh().await;
    let _ = luchd.refresh_levels().await;
    // The window is a picker: while it is open luchd searches for Miracast screens in short bursts; it counts the
    // window closed when this connection leaves the bus (an older luchd has no Picker).
    let _ = luchd.picker(true).await;
    match luchd.sources().await {
        Ok(sources) => events.send(Event::Sources(sources)),
        Err(e) => events.send(Event::Error(words(e))),
    }
    screens(&luchd, &events).await;
    list(luchd.clone(), events.clone()).await;
    known(&luchd, &events).await;
    web(&luchd, &events).await;
    // A direct connection may be under way from before the window opened.
    if let Ok(json) = luchd.direct_status().await {
        events.send(Event::Direct(Status::parse(&json)));
    }
    settings(luchd, events).await;
}

/// Whether the desktop is GNOME or built on it (`XDG_CURRENT_DESKTOP` is a colon-separated list).
fn gnome(desktop: Option<&str>) -> bool {
    desktop.is_some_and(|d| d.split(':').any(|name| name.eq_ignore_ascii_case("gnome")))
}

/// This computer as a receiver, as `luchctl receive` and the GNOME menu switch it: luch-recv's user service.
const RECEIVER: &str = "luch-recv.service";

fn systemctl(args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new("systemctl")
        .arg("--user")
        .args(args)
        .output()
        .map_err(|e| format!("systemctl: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).into_owned());
    }
    Err(String::from_utf8_lossy(&out.stderr).trim().into())
}

/// `None` where the unit is not installed.
fn receiving() -> Option<bool> {
    let show = systemctl(&["show", "-p", "LoadState", "-p", "ActiveState", RECEIVER]).ok()?;
    receiver_state(&show)
}

/// What `systemctl show` says.
fn receiver_state(show: &str) -> Option<bool> {
    let get = |key: &str| {
        show.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
    };
    if get("LoadState")? == "not-found" {
        return None;
    }
    Some(matches!(
        get("ActiveState")?,
        "active" | "activating" | "reloading"
    ))
}

fn set_receiving(on: bool) -> Result<(), String> {
    let verb = if on { "enable" } else { "disable" };
    systemctl(&[verb, "--now", RECEIVER]).map(drop)
}

/// The web receiver's address and browsers. An older luchd has neither.
async fn web(luchd: &LuchProxy<'static>, events: &Events) {
    if let (Ok(url), Ok(clients)) = (luchd.web_url().await, luchd.web_clients().await) {
        let url = Some(url).filter(|u| !u.is_empty());
        events.send(Event::Web(url, web::parse(&clients)));
    }
}

/// Luch in the desktops and the tray icon. An older luchd has no `Integrations`.
async fn desktop(luchd: &LuchProxy<'static>, events: &Events) {
    if let Ok(json) = luchd.integrations().await {
        events.send(Event::Desktop(crate::desktop::Desktop::parse(&json)));
    }
}

/// The known receivers, which include those that are off. An older luchd has no `Known`.
async fn known(luchd: &LuchProxy<'static>, events: &Events) {
    if let Ok(json) = luchd.known().await {
        events.send(Event::Known(Known::parse(&json)));
    }
}

/// This computer's settings and what is known about releases.
async fn settings(luchd: LuchProxy<'static>, events: Events) {
    sender(&luchd, &events).await;
    // luchd turns off banners through GNOME's setting, so elsewhere `Quiet` changes nothing.
    if gnome(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref()) {
        if let Ok(quiet) = luchd.quiet().await {
            events.send(Event::Quiet(quiet));
        }
    }
    // An older luchd has no `Update`: the window then says nothing about versions.
    if let Ok(json) = luchd.update().await {
        events.send(Event::Update(Update::parse(&json)));
    }
}

async fn list(luchd: LuchProxy<'static>, events: Events) {
    match read_list(&luchd).await {
        Ok(receivers) => events.send(Event::Receivers(receivers)),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

async fn read_list(luchd: &LuchProxy<'static>) -> zbus::Result<Vec<Receiver>> {
    let rows = luchd.receivers().await?;
    // A luchd without `Devices` lists Luch receivers only.
    let devices = luchd.devices().await.unwrap_or_default();
    Ok(receivers::with_devices(
        rows.into_iter().map(Receiver::from).collect(),
        &devices,
    ))
}

async fn sender(luchd: &LuchProxy<'static>, events: &Events) {
    let settings = async {
        Ok::<_, zbus::Error>(SenderSettings {
            local_audio: luchd.local_audio().await?,
            // An older luchd has no groups.
            local_in_step: luchd.local_in_step().await.ok(),
            watch_device: luchd.watch_device().await?,
            update_check: luchd.update_check().await?,
        })
    };
    match settings.await {
        Ok(settings) => events.send(Event::Sender(settings)),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

/// A receiver's sound and codec, the sizes worth offering it and whether it plays in step.
async fn receiver(luchd: &LuchProxy<'static>, id: String, events: &Events) {
    let settings = async {
        let capabilities = luchd.capabilities(&id).await?;
        Ok::<_, zbus::Error>(ReceiverSettings {
            audio: luchd.get_audio(&id).await?,
            codec: luchd.get_codec(&id).await?,
            sizes: sizes::offered(&capabilities),
            in_step: receivers::plays_in_step(&capabilities),
        })
    };
    match settings.await {
        Ok(settings) => events.send(Event::Receiver(id, settings)),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

/// After writing one of luchd's settings: a refusal is told, and the window shows what luchd has.
async fn written(luchd: &LuchProxy<'static>, done: zbus::Result<()>, events: &Events) {
    if let Err(e) = done {
        events.send(Event::Error(words(e)));
        sender(luchd, events).await;
    }
}

async fn poll(luchd: LuchProxy<'static>, watched: Vec<String>, events: Events) {
    for id in watched {
        if let Ok(json) = luchd.stats(&id).await {
            events.send(Event::Stats(id, Stats::parse(&json)));
        }
    }
    // The signals say when the list changes; reading it here too is what `luchctl` does. A luchd that just went
    // away is `presence`'s news, not an error.
    if let Ok(receivers) = read_list(&luchd).await {
        events.send(Event::Receivers(receivers));
    }
}

/// Each command runs on its own task: `Mirror` can take long, and Stop must not wait for it.
async fn run(luchd: LuchProxy<'static>, command: Command, events: Events) {
    match command {
        Command::Mirror(request) => {
            let (id, source) = (request.id.as_str(), request.source.as_str());
            let answer = match request.size {
                Some((width, height)) => luchd.mirror_sized(id, source, width, height).await,
                None => luchd.mirror(id, source).await,
            };
            events.send(Event::Mirrored(id.into(), answer.map_err(words)));
        }
        Command::MirrorGroup(group) => {
            let answer = luchd
                .mirror_group(&group.ids, &group.roles, &group.source, &group.mode)
                .await;
            events.send(Event::GroupMirrored(group.ids, answer.map_err(words)));
        }
        Command::AddToGroup { member, id, role } => {
            let answer = luchd.add_to_group(&member, &id, &role).await;
            events.send(Event::Joined(id, answer.map_err(words)));
        }
        Command::RemoveFromGroup(id) => {
            let answer = luchd.remove_from_group(&id).await;
            events.send(Event::Removed(id, answer.map_err(words)));
        }
        Command::SetOffset(id, ms) => {
            told_if_refused(luchd.set_offset(&id, f64::from(ms)).await, &events)
        }
        Command::SetLocalInStep(on) => {
            let done = luchd.set_local_in_step(on).await;
            written(&luchd, done, &events).await;
        }
        Command::Stop(id) => {
            match luchd.stop_mirror(&id).await.map_err(words) {
                // Not started yet or already over: nothing to tell. The model stops a show that starts later.
                Err(why) if why.starts_with("not mirroring") => {}
                Err(why) => events.send(Event::StopFailed(id, why)),
                Ok(()) => {}
            }
            list(luchd, events).await;
        }
        Command::CancelPair(id) => {
            let _ = luchd.cancel_pair(&id).await;
        }
        Command::Pair { id, code } => {
            let answer = luchd.pair(&id, &code).await;
            events.send(Event::Paired(id, answer.map(drop).map_err(words)));
        }
        // Refused with "asks for pairing" while the receiver shows its new code, which the model expects.
        Command::Connect(id) => {
            let answer = luchd.connect(&id).await.map(drop).map_err(words);
            events.send(Event::Connected(id, answer));
        }
        Command::Load(id) => receiver(&luchd, id, &events).await,
        Command::SetAudio(id, mode) => {
            if let Err(e) = luchd.set_audio(&id, &mode).await {
                events.send(Event::Error(words(e)));
                receiver(&luchd, id, &events).await;
            }
        }
        Command::SetCodec(id, codec) => {
            if let Err(e) = luchd.set_codec(&id, &codec).await {
                events.send(Event::Error(words(e)));
                receiver(&luchd, id, &events).await;
            }
        }
        Command::SetLocalAudio(on) => {
            let done = luchd.set_local_audio(on).await;
            written(&luchd, done, &events).await;
        }
        Command::SetWatchDevice(on) => {
            let done = luchd.set_watch_device(on).await;
            written(&luchd, done, &events).await;
        }
        Command::SetUpdateCheck(on) => {
            let done = luchd.set_update_check(on).await;
            written(&luchd, done, &events).await;
        }
        Command::CheckUpdate => told(luchd.check_update().await, &events),
        Command::InstallUpdate => told(luchd.install_update().await, &events),
        // `systemctl` waits until luchd is up, which must not hold up the signals.
        Command::StartService => {
            let _ = tokio::task::spawn_blocking(move || start_service(&events)).await;
        }
        Command::AllowFastMode(path, from) => {
            match tokio::task::spawn_blocking(move || allow_fast_mode(&path, &from)).await {
                Ok(Ok(())) => settings(luchd, events).await,
                Ok(Err(why)) => events.send(Event::Error(why)),
                Err(e) => events.send(Event::Error(e.to_string())),
            }
        }
        // The loop keeps it.
        Command::Watch(_) => {}
        Command::LoadDesktop => desktop(&luchd, &events).await,
        Command::InstallIntegration(id) => {
            let answer = luchd.install_integration(&id).await;
            let answer = answer
                .map(|json| crate::desktop::next_of(&json))
                .map_err(words);
            // Done: IntegrationsChanged asks again; failed: nothing changed, but the list may be old.
            let failed = answer.is_err();
            events.send(Event::Integrated(id, answer));
            if failed {
                desktop(&luchd, &events).await;
            }
        }
        Command::RemoveIntegration(id) => {
            let answer = luchd.remove_integration(&id).await;
            let answer = answer
                .map(|json| crate::desktop::next_of(&json))
                .map_err(words);
            let failed = answer.is_err();
            events.send(Event::Integrated(id, answer));
            if failed {
                desktop(&luchd, &events).await;
            }
        }
        Command::SetTrayIcon(choice) => {
            if let Err(e) = luchd.set_tray_icon(&choice).await {
                events.send(Event::Error(words(e)));
            }
            desktop(&luchd, &events).await;
        }
        Command::SetQuiet(mode) => {
            let done = luchd.set_quiet(&mode).await;
            written(&luchd, done, &events).await;
        }
        // Names and addresses are replaced in it, as by default in the GNOME menu and `luchctl report`.
        Command::Report(form, what, options) => {
            let answer = luchd.report_with(&what, false, &options).await;
            let answer = answer.map(|json| Written::parse(&json)).map_err(words);
            events.send(Event::Reported(form, answer));
        }
        Command::SendReport(form, path) => {
            let answer = luchd.send_report(&path).await;
            let answer = answer.map(|json| report::sent(&json)).map_err(words);
            events.send(Event::ReportSent(form, answer));
        }
        Command::LoadReceiving => {
            if let Ok(on) = tokio::task::spawn_blocking(receiving).await {
                events.send(Event::Receiving(on));
            }
        }
        Command::SetReceiving(on) => {
            let done = tokio::task::spawn_blocking(move || set_receiving(on)).await;
            match done {
                Ok(Err(why)) => events.send(Event::Error(why)),
                Err(e) => events.send(Event::Error(e.to_string())),
                Ok(Ok(())) => {}
            }
            if let Ok(on) = tokio::task::spawn_blocking(receiving).await {
                events.send(Event::Receiving(on));
            }
        }
        Command::LoadWeb => web(&luchd, &events).await,
        Command::ApproveBrowser(id, allow) => {
            told_if_refused(luchd.approve_web(&id, allow).await, &events)
        }
        Command::ForgetBrowser(id) => {
            told_if_refused(luchd.forget_web(&id).await, &events);
            web(&luchd, &events).await;
        }
        Command::LoadDirect => match luchd.direct_offers().await {
            Ok(json) => events.send(Event::DirectOffers(Offers::parse(&json))),
            Err(e) => events.send(Event::Error(words(e))),
        },
        Command::Direct(key) => told_if_refused(luchd.direct(&key).await.map(drop), &events),
        Command::DirectOff => told_if_refused(luchd.direct_off().await.map(drop), &events),
        // "all": also the TV's sound and QR code, which need the person, who has just asked.
        Command::Find => told_if_refused(luchd.find("all").await, &events),
        Command::FindMiracast => told_if_refused(luchd.find("miracast").await, &events),
        Command::AddReceiver(link) => {
            let answer = luchd.add_receiver(&link).await.map_err(words);
            events.send(Event::Added(answer));
        }
        Command::LoadKnown => known(&luchd, &events).await,
        Command::LoadScreens => screens(&luchd, &events).await,
        Command::LoadInfo(id) => {
            let info = luchd.info(&id).await;
            let input = luchd.input_choice(&id).await;
            // An older luchd has neither: the card then shows nothing of them.
            if let (Ok(info), Ok(input)) = (info, input) {
                events.send(Event::Info(id, Info::parse(&info), input));
            }
        }
        Command::SetInputChoice(id, choice) => {
            told_if_refused(luchd.set_input_choice(&id, &choice).await, &events)
        }
        Command::Sleep(id) => told_if_refused(luchd.sleep(&id).await, &events),
        Command::Wake(id) => {
            let answer = luchd.wake(&id).await.map(drop).map_err(words);
            events.send(Event::Woke(id, answer));
        }
        Command::LearnWake(id) => {
            // Long enough to walk to the TV and press the remote's power key.
            let answer = luchd.learn_wake(&id, 30).await.map(drop).map_err(words);
            events.send(Event::Learnt(id, answer));
        }
        Command::Forget(id) => told_if_refused(luchd.forget(&id).await, &events),
        Command::PickFiles(id, what, title) => {
            let conn = luchd.inner().connection();
            let (many, filter) = match what {
                Pick::Files | Pick::Report => (true, None),
                Pick::Presentation => (
                    false,
                    Some(chooser::Filter {
                        name: "PDF, ODP, PPTX".into(),
                        mime: &[
                            "application/pdf",
                            "application/vnd.oasis.opendocument.presentation",
                            "application/vnd.openxmlformats-officedocument.presentationml.presentation",
                            "application/vnd.ms-powerpoint",
                        ],
                    }),
                ),
            };
            match chooser::pick(conn, &title, many, filter).await {
                Ok(files) => events.send(Event::Picked(id, what, files)),
                Err(e) => events.send(Event::Error(words(e))),
            }
        }
        Command::Present(id, file) => {
            let answer = luchd.present(&id, &file).await.map_err(words);
            events.send(Event::Presented(id, answer));
        }
        Command::DocPage(id, to) => match luchd.doc_page(&id, &to).await {
            Ok(page) => events.send(Event::Page(id, page)),
            Err(e) => events.send(Event::Error(words(e))),
        },
        Command::Open(address) => open(&address, &events),
        Command::Cast(id, files) => {
            let answer = luchd.cast(&id, &files, "").await.map_err(words);
            events.send(Event::Cast(id, answer));
        }
        Command::StopCast(id) => told_if_refused(luchd.stop_cast(&id).await, &events),
        Command::MoveShow(from, to) => {
            if let Err(e) = luchd.move_show(&from, &to).await {
                events.send(Event::Error(words(e)));
                events.send(Event::Moved(from));
            }
        }
        Command::MediaCommand(id, command) => {
            told_if_refused(luchd.media_cmd(&id, &command).await, &events)
        }
        Command::LoadVolume(id) => {
            if let Ok(json) = luchd.get_volume(&id).await {
                events.send(Event::Volume(id, Volume::parse(&json)));
            }
        }
        Command::SetVolume(id, what) => match luchd.set_volume(&id, &what).await {
            Ok(json) => events.send(Event::Volume(id, Volume::parse(&json))),
            Err(e) => events.send(Event::Error(words(e))),
        },
        Command::LoadMedia(id) => {
            if let Ok(json) = luchd.media_state(&id).await {
                events.send(Event::Media(id, Playback::parse(&json)));
            }
        }
    }
}

/// The desktop's browser, through xdg-open.
fn open(address: &str, events: &Events) {
    match std::process::Command::new("xdg-open").arg(address).spawn() {
        // Waited for, so that it does not stay behind as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => events.send(Event::Error(format!("xdg-open: {e}"))),
    }
}

fn told_if_refused(done: zbus::Result<()>, events: &Events) {
    if let Err(e) = done {
        events.send(Event::Error(words(e)));
    }
}

/// The answer of an update method is the new `Update`.
fn told(answer: zbus::Result<String>, events: &Events) {
    match answer {
        Ok(json) => events.send(Event::Update(Update::parse(&json))),
        Err(e) => events.send(Event::Error(words(e))),
    }
}

/// `pkexec` wants the full path of `setcap`, which a desktop's PATH often lacks (as the GNOME menu does it).
fn allow_fast_mode(kms: &str, from: &str) -> Result<(), String> {
    let setcap = ["/usr/sbin/setcap", "/sbin/setcap", "/usr/bin/setcap"]
        .into_iter()
        .find(|path| std::path::Path::new(path).exists())
        .ok_or("setcap is not installed")?;
    let done = std::process::Command::new("pkexec")
        .args(fast_mode_argv(setcap, kms, from))
        .output()
        .map_err(|e| format!("pkexec: {e}"))?;
    if done.status.success() {
        return Ok(());
    }
    Err(String::from_utf8_lossy(&done.stderr).trim().into())
}

/// luchd is a user service (contrib/luchd.service). Its coming up is `presence`'s news; receiving on this computer,
/// where it is switched on, comes back with it (luchd starts it). Only where there is no such unit (the user manager
/// says so, or there is no `systemctl` at all: install.sh's "run luchd yourself") is the luchd beside this window
/// started by itself; never in a Flatpak. Any other trouble (a user manager that does not answer) is told.
fn start_service(events: &Events) {
    let show = std::process::Command::new("systemctl")
        .args(["--user", "show", "-p", "LoadState", "luchd.service"])
        .output()
        .map(|o| {
            (
                o.status.success(),
                String::from_utf8_lossy(&o.stdout).into_owned(),
            )
        })
        .map_err(|e| e.kind());
    let missing = unit_missing(show);
    let flatpak = std::path::Path::new("/.flatpak-info").exists();
    let started = match missing && !flatpak {
        true => start_beside(),
        false => systemctl(&["start", "luchd"]).map(drop),
    };
    if let Err(why) = started {
        events.send(Event::Error(why));
    }
}

/// Whether there is no luchd unit: `systemctl show -p LoadState` (whether it ran, its output) answers that it is not
/// found, or there is no `systemctl` to run. A user manager that fails is not that: `start` then says what is wrong.
fn unit_missing(show: Result<(bool, String), std::io::ErrorKind>) -> bool {
    match show {
        Err(kind) => kind == std::io::ErrorKind::NotFound,
        Ok((ran, out)) => ran && out.trim() == "LoadState=not-found",
    }
}

/// Starts the luchd next to this program, in a process group of its own: it outlives the window.
fn start_beside() -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let luchd = me.with_file_name("luchd");
    std::process::Command::new(&luchd)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map(drop)
        .map_err(|e| format!("{}: {e}", luchd.display()))
}

/// What root runs to make its luch-kms from the user's copy: the same lines as install.sh's KMS_ROOT_SH (`$1` the
/// user's copy, `$2` root's, `$3` setcap). The capability goes only to a file root owns: on the user's own, any program
/// of the user's could rewrite it in place and keep it.
pub const KMS_ROOT_SH: &str = r#"set -e; umask 022; case $2 in /usr/local/libexec/luch/luch-kms|/var/lib/luch-kms/luch-kms) ;; *) echo "luch: not a place for luch-kms: $2" >&2; exit 2;; esac; case $3 in setcap|/usr/sbin/setcap|/sbin/setcap|/usr/bin/setcap|/bin/setcap) ;; *) echo "luch: not setcap: $3" >&2; exit 2;; esac; [ -f "$1" ] && [ ! -L "$1" ] || { echo "luch: not a plain file: $1" >&2; exit 2; }; exec 3<"$1"; u=$(stat -L -c %u /dev/fd/3); [ -f /dev/fd/3 ] && [ ! -L "$1" ] && [ "$(stat -L -c %d:%i /dev/fd/3)" = "$(stat -c %d:%i -- "$1")" ] && [ "$u" != 0 ] && [ "$u" = "${PKEXEC_UID:-${SUDO_UID:-$u}}" ] || { echo "luch: $1 is not a file of the user who asked" >&2; exit 2; }; install -d -o root -g root -m 0755 "${2%/*}"; rm -f "$2.new"; cat <&3 >"$2.new"; chown root:root "$2.new"; chmod 0755 "$2.new"; "$3" cap_sys_admin+ep "$2.new"; mv -f "$2.new" "$2""#;

/// Root's two places for its luch-kms: the only ones KMS_ROOT_SH writes to.
pub const ROOT_KMS: [&str; 2] = [
    "/usr/local/libexec/luch/luch-kms",
    "/var/lib/luch-kms/luch-kms",
];

/// The copy root's luch-kms at `kms` is made from: `from`, as luchd names it, while it is there. An older luchd
/// kept only `setcap` (an install.sh that could not ask for the password, so root's file was never made): then the
/// user's luch-kms in `dir` (beside this program, where install.sh put both). `Some("")`: setcap on root's own file as
/// it is, when there is no copy to make it from. `None`: nothing to do, and setcap is never run on a file that is not
/// there, nor on one outside root's two places.
pub fn fast_mode_from(kms: &str, from: &str, dir: Option<&std::path::Path>) -> Option<String> {
    let plain =
        |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_file());
    // Only root's places: setcap never goes to a file the user owns.
    if !ROOT_KMS.contains(&kms) {
        return None;
    }
    if !from.is_empty() && plain(std::path::Path::new(from)) {
        return Some(from.into());
    }
    // Whose it is, root's step checks on the file it opens.
    if let Some(mine) = dir.map(|d| d.join("luch-kms")).filter(|m| plain(m)) {
        return Some(mine.to_string_lossy().into_owned());
    }
    std::path::Path::new(kms).exists().then(String::new)
}

/// The command (after `sudo` or `pkexec`) that gives the fast mode its permission: root's copy made from `from`, or,
/// from an older luchd that names no copy, setcap on `kms` itself.
pub fn fast_mode_argv(setcap: &str, kms: &str, from: &str) -> Vec<String> {
    if from.is_empty() {
        return [setcap, "cap_sys_admin+ep", kms].map(String::from).to_vec();
    }
    ["/bin/sh", "-c", KMS_ROOT_SH, "sh", from, kms, setcap]
        .map(String::from)
        .to_vec()
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_without_a_unit_luchd_is_started_by_itself() {
        use super::unit_missing as missing;
        use std::io::ErrorKind;
        assert!(!missing(Ok((true, "LoadState=loaded\n".into()))));
        // Masked or broken: `start` says why.
        assert!(!missing(Ok((true, "LoadState=masked\n".into()))));
        assert!(missing(Ok((true, "LoadState=not-found\n".into()))));
        // No systemctl at all: luchd runs without systemd here.
        assert!(missing(Err(ErrorKind::NotFound)));
        // A user manager that does not answer, or systemctl that cannot run: told, not worked around.
        assert!(!missing(Ok((false, String::new()))));
        assert!(!missing(Err(ErrorKind::PermissionDenied)));
    }

    #[test]
    fn the_fast_mode_is_given_to_roots_copy_only() {
        let argv = super::fast_mode_argv(
            "/usr/sbin/setcap",
            "/usr/local/libexec/luch/luch-kms",
            "/home/a/.local/bin/luch-kms",
        );
        assert_eq!(argv[..3], ["/bin/sh", "-c", super::KMS_ROOT_SH]);
        assert_eq!(
            argv[3..],
            [
                "sh",
                "/home/a/.local/bin/luch-kms",
                "/usr/local/libexec/luch/luch-kms",
                "/usr/sbin/setcap"
            ]
        );
        let install =
            std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../install.sh")).unwrap();
        assert!(
            install.contains(&format!("KMS_ROOT_SH='{}'", super::KMS_ROOT_SH)),
            "the same lines as install.sh"
        );
    }

    /// An older luchd kept only `setcap` (install.sh could not ask for the password, so root's file was never made):
    /// the copy is the user's luch-kms beside this program; setcap alone only on a file that is there.
    #[test]
    fn without_a_copy_named_root_file_is_made_from_the_one_beside() {
        use super::fast_mode_from as from;
        let var = "/var/lib/luch-kms/luch-kms";
        if std::path::Path::new(var).exists() {
            eprintln!("{var} is there: this test needs a computer without it");
            return;
        }
        // Root's places are the ones root's step takes.
        let places = format!("case $2 in {}|{})", super::ROOT_KMS[0], super::ROOT_KMS[1]);
        assert!(super::KMS_ROOT_SH.contains(&places));
        let dir = std::env::temp_dir().join(format!("luch-kms-from-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Nothing beside, nothing named, root's file not there: nothing to run.
        assert_eq!(from(var, "", Some(&dir)), None);
        assert_eq!(from(var, "", None), None);
        // Named, but gone since: nothing either.
        assert_eq!(from(var, "/home/a/.local/bin/luch-kms", Some(&dir)), None);
        let named = dir.join("named");
        std::fs::write(&named, b"kms").unwrap();
        let named = named.to_string_lossy().into_owned();
        assert_eq!(from(var, &named, Some(&dir)), Some(named.clone()));
        let mine = dir.join("luch-kms");
        std::fs::write(&mine, b"kms").unwrap();
        let mine_s = mine.to_string_lossy().into_owned();
        assert_eq!(from(var, "", Some(&dir)), Some(mine_s.clone()));
        assert_eq!(
            from(var, "/home/a/.local/bin/luch-kms", Some(&dir)),
            Some(mine_s)
        );
        // Not one of root's places (an older Luch's own file, there or not): setcap never goes to it.
        assert_eq!(from(&mine.to_string_lossy(), "", Some(&dir)), None);
        assert_eq!(from(&mine.to_string_lossy(), &named, None), None);
        assert_eq!(from("/tmp/nowhere/luch-kms", "", Some(&dir)), None);
        // A link is not a plain file.
        let other = dir.join("other");
        std::fs::create_dir_all(&other).unwrap();
        std::os::unix::fs::symlink(&mine, other.join("luch-kms")).unwrap();
        assert_eq!(from(var, "", Some(&other)), None);
        let _ = std::fs::remove_dir_all(dir);
    }

    use super::*;

    #[test]
    fn gnome_by_the_desktops_names() {
        assert!(gnome(Some("ubuntu:GNOME")));
        assert!(!gnome(Some("KDE")) && !gnome(None));
    }

    #[test]
    fn the_receivers_service_state() {
        assert_eq!(
            receiver_state("LoadState=loaded\nActiveState=active\n"),
            Some(true)
        );
        assert_eq!(
            receiver_state("LoadState=loaded\nActiveState=inactive\n"),
            Some(false)
        );
        assert_eq!(
            receiver_state("LoadState=not-found\nActiveState=inactive\n"),
            None
        );
    }
}
