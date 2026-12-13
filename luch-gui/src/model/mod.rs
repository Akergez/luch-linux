//! Everything the window knows, changed only by what the person does and by what luchd says. Plain data and plain
//! functions: no D-Bus and no drawing, so all of it is tested directly.

mod cast;
mod group;
mod manage;
mod pairing;
mod settings;
mod show;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    time::Instant,
};

use crate::{
    direct::{Offers, Status},
    known::{Info, Known},
    media::Volume,
    messages::{Command, Event, GroupRequest, Pick, ReceiverSettings, Request, SenderSettings},
    receivers::Receiver,
    report::Report,
    search::Search,
    update::Update,
    web::Browser,
};
pub use cast::Casting;
pub use group::{Choice, GroupError, Refusal, Role};
pub use pairing::{After, Pairing, EXPIRED};
pub use show::Show;

#[derive(Default)]
pub struct Model {
    /// Whether luchd runs; `None` until the worker knows.
    pub service: Option<bool>,
    /// It was asked to start, and neither it nor an error has come yet.
    pub starting_service: bool,
    /// The window was opened before it was known whether luchd runs: the first news that it does not starts it.
    start_when_down: bool,
    /// `Sources()`: what can be shown from this computer.
    pub sources: Vec<String>,
    /// On an X11 desktop that luchd records itself: its monitors and windows to pick from (no dialog there).
    pub screens: crate::screens::Screens,
    pub receiver_settings: HashMap<String, ReceiverSettings>,
    pub sender: Option<SenderSettings>,
    pub update: Update,
    /// The last call that failed outside a show.
    pub error: Option<String>,
    /// TVs whose show is being moved to another (MoveShow), until luchd says how it ended.
    pub moving: std::collections::HashSet<String>,
    /// What the desktop asks for; `None` without a settings portal.
    pub dark_desktop: Option<bool>,
    sizes: HashMap<String, (u32, u32)>,
    /// As luchd last listed them.
    pub receivers: Vec<Receiver>,
    /// The code luchd waits for, if any.
    pub pairing: Option<Pairing>,
    /// How many digits a TV's code likely has, as luchd said (an Apple TV's or an LG's 4): the field's hint.
    pub code_hints: HashMap<String, usize>,
    /// When a TV that refuses tries for now (HomeKit's backoff, `wait_s`) takes its code: the field counts down.
    code_waits: HashMap<String, Instant>,
    shows: HashMap<String, Show>,
    casts: HashMap<String, Casting>,
    pub volumes: HashMap<String, Volume>,
    /// `None` where `Quiet` does nothing.
    pub quiet: Option<String>,
    pub report: Option<Report>,
    /// The TV's report the form joins (its id, the TV's name), from OpenReport.
    pub report_join: Option<(String, String)>,
    /// The files attached to the report being written.
    pub report_files: Vec<String>,
    /// OpenReport came: the form is to open.
    report_open: bool,
    /// The report form is open.
    report_form: bool,
    /// Each form opened is a new generation: what comes for an earlier one does not land on it.
    report_gen: u64,
    pub receiving: Option<bool>,
    /// Luch in the desktops and the tray icon; `None` from an older luchd.
    pub desktop: Option<crate::desktop::Desktop>,
    /// The integration being installed or removed, and whether the system's packages are asked for it.
    pub integrating: Option<(String, bool)>,
    /// How the last install or removal ended: what to do next (`next`), or why it failed.
    pub integrated: Option<(String, Result<String, String>)>,
    /// `IntegrationsChanged` for the one being installed, come before luchd's answer to the install.
    pub changed_early: Option<(String, String)>,
    pub web_url: Option<String>,
    pub browsers: Vec<Browser>,
    pub direct: Option<Status>,
    pub direct_offers: Option<Offers>,
    /// The last search the person asked for.
    pub search: Option<Search>,
    /// `AddReceiver` is under way; its failure, in luchd's words.
    pub adding: Option<Result<(), String>>,
    pub known: Vec<Known>,
    pub infos: HashMap<String, Info>,
    /// "ask" or "always": whether a receiver may control this computer.
    pub input_choices: HashMap<String, String>,
    /// Receivers a wake was sent to, and not yet listed.
    pub waking: HashSet<String>,
    /// Receivers whose remote is being listened for.
    pub learning: HashSet<String>,
    /// When each failed show failed.
    failed_at: HashMap<String, Instant>,
    /// What the worker was last told to watch.
    watching: Vec<String>,
    /// The last show asked for on each receiver, to try it again.
    requests: HashMap<String, Request>,
    /// The group last asked for, by each of its receivers: to try it again, and to know a show is a group's.
    group_requests: HashMap<String, GroupRequest>,
    /// Why the last group call was refused, until read.
    pub group_error: Option<GroupError>,
    /// Receivers on their way into a group: the member that names the group, and the role.
    joining: BTreeMap<String, (String, String)>,
    /// Members the person took out of their group, until luchd lets them go.
    removing: HashSet<String>,
    /// The names of members that left their group by themselves while the others play on, until read.
    pub left: Vec<String>,
}

impl Model {
    /// Takes in what the worker reports; returns what it has to do next.
    pub fn apply(&mut self, event: Event, now: Instant) -> Vec<Command> {
        match event {
            Event::PairingChanged(id, step) => return self.pairing_changed(&id, step),
            Event::CodeHint(id, hint) => match hint {
                Some(n) => {
                    self.code_hints.insert(id, n);
                }
                None => {
                    self.code_hints.remove(&id);
                }
            },
            Event::CodeWait(id, wait) => match wait {
                Some(s) => {
                    self.code_waits
                        .insert(id, now + std::time::Duration::from_secs(s));
                }
                None => {
                    self.code_waits.remove(&id);
                }
            },
            Event::Paired(id, answer) => return self.code_answered(&id, answer),
            Event::Connected(id, answer) => return self.connect_answered(&id, answer),
            Event::Cast(id, answer) => {
                self.retry_answered(&[&id], &answer.as_ref().map(|_| ()).map_err(Clone::clone));
                return self.cast_answered(&id, answer);
            }
            Event::Presented(id, answer) => return self.presented(&id, answer),
            Event::Quiet(quiet) => self.quiet = Some(quiet),
            Event::Reported(form, answer) => return self.reported(form, answer),
            Event::ReportSent(form, answer) => {
                if form == self.report_gen {
                    self.report = Some(answer.unwrap_or_else(Report::Failed));
                }
            }
            Event::OpenReport(report, name) => self.open_report(report, name),
            Event::Picked(_, Pick::Report, files) => self.attach(files),
            Event::Receiving(on) => self.receiving = on,
            Event::Desktop(desktop) => self.desktop_loaded(desktop),
            Event::Integrated(id, answer) => self.integrated(id, answer),
            Event::IntegrationChanged(id, error) => self.integration_changed(id, error),
            Event::Web(url, browsers) => {
                (self.web_url, self.browsers) = (url, browsers);
            }
            Event::DirectOffers(offers) => self.direct_offers = Some(offers),
            Event::Direct(status) => self.direct_changed(status),
            Event::Search(search) => self.search = Some(search),
            Event::Added(answer) => {
                self.adding = answer.err().map(Err);
            }
            Event::Known(known) => self.known = known,
            Event::Info(id, info, input) => self.info_read(id, info, input),
            Event::Woke(id, answer) => self.woke(&id, answer),
            Event::Learnt(id, answer) => return self.learnt(&id, answer),
            Event::Page(id, page) => self.turned(&id, page),
            Event::Media(id, playback) => return self.media(&id, playback),
            Event::Volume(id, volume) => match volume {
                Some(volume) => {
                    self.volumes.insert(id, volume);
                }
                None => {
                    self.volumes.remove(&id);
                }
            },
            Event::Picked(id, Pick::Files, files) => return self.cast(&id, files),
            Event::Picked(id, Pick::Presentation, files) => {
                return files
                    .into_iter()
                    .next()
                    .map(|file| self.present(&id, file))
                    .unwrap_or_default()
            }
            Event::Mirrored(id, answer) => {
                let asks = matches!(&answer, Err(why) if self.asks_for_pairing(&id, why));
                if !asks {
                    self.retry_answered(&[&id], &answer);
                    return self.mirrored(&id, answer, now);
                }
            }
            Event::GroupMirrored(ids, answer) => {
                let all: Vec<&str> = ids.iter().map(String::as_str).collect();
                self.retry_answered(&all, &answer);
                return self.group_mirrored(&ids, answer, now);
            }
            Event::Joined(id, answer) => {
                self.retry_answered(&[&id], &answer);
                self.joined(&id, answer)
            }
            Event::Removed(id, answer) => self.removed(&id, answer),
            Event::Stats(id, stats) => self.stats(&id, stats, now),
            Event::Service(up) => return self.service_changed(up),
            Event::Sources(sources) => self.sources = sources,
            Event::Screens(screens) => self.screens = screens,
            Event::Receiver(id, settings) => {
                self.receiver_settings.insert(id, settings);
            }
            Event::Sender(settings) => self.sender = Some(settings),
            Event::Update(update) => self.update = update,
            Event::Error(why) => {
                self.starting_service = false;
                self.error = Some(why);
            }
            Event::DarkDesktop(dark) => self.dark_desktop = Some(dark),
            // A list read just before luchd went away can arrive after.
            Event::Receivers(receivers) if self.service != Some(false) => {
                return self.listed(receivers, now)
            }
            Event::Receivers(_) => {}
            Event::MirrorFailed(id, reason) => self.failed(&id, reason, now),
            Event::Moved(from) => {
                self.moving.remove(&from);
            }
            Event::StopFailed(id, why) => self.stop_failed(&id, why),
        }
        Vec::new()
    }
}
