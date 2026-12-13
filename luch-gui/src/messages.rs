//! What the window and the thread that talks to luchd say to each other. The window never waits for D-Bus: it sends
//! commands and gets events.

use crate::{
    direct::{Offers, Status},
    known::{Info, Known},
    media::{Playback, Volume},
    pairing::Step,
    receivers::Receiver,
    report::Written,
    search::Search,
    stats::Stats,
    update::Update,
    web::Browser,
};

/// One show as the person asked for it.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub id: String,
    /// A word of `Sources()`.
    pub source: String,
    /// `None` leaves the size to luchd.
    pub size: Option<(u32, u32)>,
}

/// Several receivers in step, as `MirrorGroup` takes them: the first one shows the picture.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupRequest {
    pub ids: Vec<String>,
    /// `video`, `audio` or `both`, one for each receiver.
    pub roles: Vec<String>,
    /// A word of `Sources()`, or `audio` for sound only.
    pub source: String,
    /// `interactive` or `watch`.
    pub mode: String,
}

/// What the file dialog is for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Pick {
    /// Files to send.
    Files,
    /// A PDF or a presentation to present.
    Presentation,
    /// Files to attach to the report being written.
    Report,
}

/// What luchd remembers for one receiver, and the sizes worth offering it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReceiverSettings {
    /// `auto`, `on`, `off` or `sync`.
    pub audio: String,
    /// `auto`, `avc`, `hevc` or `av1`.
    pub codec: String,
    pub sizes: Vec<(u32, u32)>,
    /// Whether it can play in step with others; `None` until it has been connected once.
    pub in_step: Option<bool>,
}

/// The settings of this computer that luchd keeps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SenderSettings {
    pub local_audio: bool,
    /// While a group plays, this computer's sound waits for the receivers; `None` where luchd has no such setting.
    pub local_in_step: Option<bool>,
    pub watch_device: bool,
    pub update_check: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    Mirror(Request),
    /// Stops a show; any member of a group stops the whole group.
    Stop(String),
    /// Gives up an AirPlay TV's code that waits in luchd (CancelPair): nothing else stops.
    CancelPair(String),
    MirrorGroup(GroupRequest),
    /// One more receiver, with its role, into the group `member` plays in.
    AddToGroup {
        member: String,
        id: String,
        role: String,
    },
    RemoveFromGroup(String),
    /// A receiver's correction in a group, in ms, positive = later; `local` is this computer.
    SetOffset(String, i32),
    SetLocalInStep(bool),
    /// The code the receiver shows.
    Pair {
        id: String,
        code: String,
    },
    /// Makes a receiver that is not paired show a code again.
    Connect(String),
    /// A receiver's own settings.
    Load(String),
    SetAudio(String, String),
    SetCodec(String, String),
    SetLocalAudio(bool),
    SetWatchDevice(bool),
    SetUpdateCheck(bool),
    CheckUpdate,
    InstallUpdate,
    StartService,
    /// Gives the `luch-kms` at this path its right again, through polkit's password dialog.
    /// Root's luch-kms, and the user's copy it is made from.
    AllowFastMode(String, String),
    /// Whose `Stats` to read over and over.
    Watch(Vec<String>),
    /// Ask which files to send to this receiver, in the desktop's dialog with this title.
    PickFiles(String, Pick, String),
    Present(String, String),
    /// "next" or "prev" page of the document on a receiver.
    DocPage(String, String),
    /// Open an address in the browser.
    Open(String),
    /// Send files or links to a receiver.
    Cast(String, Vec<String>),
    StopCast(String),
    /// This computer's own show on the first TV to the second (`MoveShow`); luchd says how it ended in a notification.
    MoveShow(String, String),
    /// A `media_cmd` without `t`, as `MediaCmd` takes it.
    MediaCommand(String, String),
    /// What a receiver plays now.
    LoadMedia(String),
    /// "ask", "on" or "off": hide notification banners while showing (GNOME only).
    SetQuiet(String),
    /// Luch in the desktops and the tray icon.
    LoadDesktop,
    InstallIntegration(String),
    RemoveIntegration(String),
    /// "auto", "on" or "off".
    SetTrayIcon(String),
    /// Write a report file saying what happened, with ReportWith's options (the files attached, a TV's report); the
    /// form it is for (Model's report generation), echoed in the answer.
    Report(u64, String, String),
    /// Send the report at this path to the developers, for that form.
    SendReport(u64, String),
    /// This computer as a receiver: luch-recv's user service.
    LoadReceiving,
    SetReceiving(bool),
    LoadWeb,
    ApproveBrowser(String, bool),
    ForgetBrowser(String),
    /// Who offers a direct connection.
    LoadDirect,
    /// Connect over this TV's own network.
    Direct(String),
    DirectOff,
    /// Search for receivers every way there is.
    Find,
    /// A search for Miracast screens alone (luchd also searches in bursts while the window is open).
    FindMiracast,
    /// List a receiver from its address or QR link.
    AddReceiver(String),
    LoadKnown,
    /// The monitors and windows of an X11 desktop that luchd records itself (`Screens()`).
    LoadScreens,
    /// A receiver's `Info` and whether it may control this computer.
    LoadInfo(String),
    SetInputChoice(String, String),
    /// Turn a TV off.
    Sleep(String),
    Wake(String),
    /// Listen for the remote's power key, for waking it later.
    LearnWake(String),
    /// Forget the pairing.
    Forget(String),
    /// Read a receiver's volume.
    LoadVolume(String),
    /// A word of `SetVolume`: "0".."100", "mute", "unmute".
    SetVolume(String, String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// Whether luchd is on the bus.
    Service(bool),
    Sources(Vec<String>),
    Screens(crate::screens::Screens),
    Receivers(Vec<Receiver>),
    /// `Mirror` has answered.
    Mirrored(String, Result<(), String>),
    /// `MirrorGroup` has answered, for these receivers.
    GroupMirrored(Vec<String>, Result<(), String>),
    /// `AddToGroup` has answered for this receiver.
    Joined(String, Result<(), String>),
    /// `RemoveFromGroup` has answered for this receiver.
    Removed(String, Result<(), String>),
    Stats(String, Stats),
    MirrorFailed(String, String),
    /// A move of the show on this TV is over (`ShowMoved`, or `MoveShow` refused at once): luchd said how.
    Moved(String),
    StopFailed(String, String),
    PairingChanged(String, Step),
    /// How many digits a TV's code likely has (`hint_digits` of its pairing state), for the field's hint alone.
    CodeHint(String, Option<usize>),
    /// How long the TV still refuses tries before it takes its code (`wait_s` of its pairing state), in seconds.
    CodeWait(String, Option<u64>),
    /// `Pair` has answered.
    Paired(String, Result<(), String>),
    /// `Connect` has answered.
    Connected(String, Result<(), String>),
    Receiver(String, ReceiverSettings),
    Sender(SenderSettings),
    Update(Update),
    /// A call failed that no state of its own shows.
    Error(String),
    /// Whether the desktop is dark.
    DarkDesktop(bool),
    /// The files chosen in the dialog; none when it was closed.
    Picked(String, Pick, Vec<String>),
    /// `Present` has answered with the presenter view's address.
    Presented(String, Result<String, String>),
    /// `DocPage` has answered with "page/pages".
    Page(String, String),
    /// `Cast` has answered with what the receiver does: `media`, `photo`, `doc` or `app`.
    Cast(String, Result<String, String>),
    /// What a receiver plays, `None` when nothing.
    Media(String, Option<Playback>),
    /// The `Quiet` setting, only where it works.
    Quiet(String),
    /// Luch in the desktops and the tray icon; an older luchd says nothing.
    Desktop(crate::desktop::Desktop),
    /// An install or removal has answered: what to do next (`next`), or why it failed.
    Integrated(String, Result<String, String>),
    /// An integration changed (`IntegrationsChanged`): PackageKit's install is over, with its error if any.
    IntegrationChanged(String, String),
    /// For the form of that generation (Command::Report).
    Reported(u64, Result<Written, String>),
    /// Sent (the report's number and the files that did not go) or queued (report::sent), for that form.
    ReportSent(u64, Result<crate::report::Report, String>),
    /// Open the report form joined to a TV's report (luchd's OpenReport): its id and the TV's name.
    OpenReport(String, String),
    /// Whether this computer receives; `None` where luch-recv is not installed.
    Receiving(Option<bool>),
    /// The web receiver's address (`None` without a network) and its browsers.
    Web(Option<String>, Vec<Browser>),
    DirectOffers(Offers),
    /// `None`: nothing direct under way.
    Direct(Option<Status>),
    Search(Search),
    /// `AddReceiver` has answered with the receiver's id.
    Added(Result<String, String>),
    Known(Vec<Known>),
    Info(String, Info, String),
    /// `Wake` has answered.
    Woke(String, Result<(), String>),
    /// `LearnWake` has answered.
    Learnt(String, Result<(), String>),
    /// A receiver's volume, `None` while it has not said.
    Volume(String, Option<Volume>),
}
