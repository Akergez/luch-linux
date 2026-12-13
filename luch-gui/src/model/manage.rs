//! Looking after the TVs: turning them off and on, forgetting a pairing, whether one may control this computer.

use super::{After, Model};
use crate::{
    direct::{Status, Step},
    known::{Info, Known},
    messages::Command,
    report::{Report, Written},
    search::Search,
};

impl Model {
    /// Known receivers that are off, which can be woken or could be after a step, on the network this computer is
    /// on (one seen only at the office is no use at home).
    pub fn off(&self) -> Vec<&Known> {
        self.known
            .iter()
            .filter(|k| !k.online && k.here && (!k.wake.is_empty() || k.hint.is_some()))
            .filter(|k| self.receivers.iter().all(|r| r.id != k.id))
            .collect()
    }

    pub fn set_quiet(&mut self, mode: &str) -> Vec<Command> {
        self.quiet = Some(mode.into());
        vec![Command::SetQuiet(mode.into())]
    }

    pub fn write_report(&mut self, what: &str) -> Vec<Command> {
        self.report = Some(Report::Writing);
        let join = self.report_join.as_ref().map(|(r, _)| r.as_str());
        vec![Command::Report(
            self.report_gen,
            what.into(),
            crate::report::options(&self.report_files, join),
        )]
    }

    /// A TV's report to join (PROTOCOL.md 6d): a new form for it, unless one is being written and not sent yet.
    pub(super) fn open_report(&mut self, report: String, name: String) {
        if self.report_form && !matches!(self.report, Some(Report::Sent(..) | Report::Queued)) {
            eprintln!("luch: {name} is reporting a problem ({report}), but a report is being written here");
            return;
        }
        self.report_gen += 1;
        self.report_join = Some((report, name));
        self.report_files.clear();
        self.report = None;
        self.report_open = true;
    }

    /// Whether the form is to open now (once per OpenReport).
    pub fn take_report_open(&mut self) -> bool {
        let open = std::mem::take(&mut self.report_open);
        self.report_form |= open;
        open
    }

    /// The person opened the form.
    pub fn report_opened(&mut self) {
        self.report_gen += 1;
        self.report = None;
        self.report_join = None;
        self.report_files.clear();
        self.report_form = true;
    }

    /// Files picked for the form; dropped when it closed meanwhile.
    pub(super) fn attach(&mut self, files: Vec<String>) {
        if !self.report_form {
            return;
        }
        for f in files {
            if !self.report_files.contains(&f) {
                self.report_files.push(f);
            }
        }
    }

    /// The form closed: what it was for goes with it.
    pub fn report_closed(&mut self) {
        self.report_join = None;
        self.report_files.clear();
        self.report_form = false;
    }

    pub fn send_report(&mut self) -> Vec<Command> {
        let Some(Report::Written(written)) = self.report.clone() else {
            return Vec::new();
        };
        let path = written.path.clone();
        self.report = Some(Report::Sending(written));
        vec![Command::SendReport(self.report_gen, path)]
    }

    /// The report is made: sent at once (the person pressed Send), or, in a build that sends nothing, the file shown.
    pub(super) fn reported(&mut self, form: u64, answer: Result<Written, String>) -> Vec<Command> {
        // An earlier form's report, the person pressed Send for it: it is still sent, without touching this form.
        if form != self.report_gen {
            return match answer {
                Ok(w) if w.can_send => vec![Command::SendReport(form, w.path)],
                _ => Vec::new(),
            };
        }
        self.report = Some(match answer {
            Ok(written) => Report::Written(written),
            Err(why) => Report::Failed(why),
        });
        match &self.report {
            Some(Report::Written(w)) if w.can_send => self.send_report(),
            _ => Vec::new(),
        }
    }

    /// The settings opened: the integrations asked again, the last one's note gone.
    pub fn load_desktop(&mut self) -> Vec<Command> {
        self.integrated = None;
        vec![Command::LoadDesktop]
    }

    pub fn install_integration(&mut self, id: &str) -> Vec<Command> {
        self.integrating = Some((id.into(), false));
        self.integrated = None;
        self.changed_early = None;
        vec![Command::InstallIntegration(id.into())]
    }

    pub fn remove_integration(&mut self, id: &str) -> Vec<Command> {
        self.integrating = Some((id.into(), false));
        self.integrated = None;
        self.changed_early = None;
        vec![Command::RemoveIntegration(id.into())]
    }

    /// An install or removal answered; the system's packages, asked for Phosh's tile, answer later (or already did:
    /// luchd's signal may come before its answer).
    pub(super) fn integrated(&mut self, id: String, answer: Result<String, String>) {
        let early = self.changed_early.take().filter(|(i, _)| *i == id);
        if answer.as_deref() == Ok("package") {
            if let Some((_, error)) = early {
                self.integrating = None;
                self.integrated = Some((id, finished(error)));
                return;
            }
            self.integrating = Some((id.clone(), true));
        } else {
            self.integrating = None;
        }
        self.integrated = Some((id, answer));
    }

    pub(super) fn integration_changed(&mut self, id: String, error: String) {
        match &self.integrating {
            Some((i, true)) if *i == id => {}
            // Before the answer: kept for it.
            Some((i, false)) if *i == id => {
                self.changed_early = Some((id, error));
                return;
            }
            _ => return,
        }
        self.integrating = None;
        self.integrated = Some((id, finished(error)));
    }

    /// The integrations as luchd tells them now: a wait for the system's packages is over once the item is installed
    /// (a signal missed while luchd restarted).
    pub(super) fn desktop_loaded(&mut self, desktop: crate::desktop::Desktop) {
        if let Some((id, true)) = &self.integrating {
            if desktop
                .items
                .iter()
                .any(|i| i.id == *id && i.installed != crate::desktop::Installed::No)
            {
                self.integrating = None;
            }
        }
        self.desktop = Some(desktop);
    }

    /// The tray icon on or off by the person's hand.
    pub fn set_tray_icon(&mut self, on: bool) -> Vec<Command> {
        if let Some(d) = self.desktop.as_mut() {
            d.tray.choice = if on { "on" } else { "off" }.into();
            d.tray.shown = on;
        }
        vec![Command::SetTrayIcon(if on { "on" } else { "off" }.into())]
    }

    /// Back to the desktop's default.
    pub fn reset_tray_icon(&mut self) -> Vec<Command> {
        if let Some(d) = self.desktop.as_mut() {
            d.tray.choice = "auto".into();
        }
        vec![Command::SetTrayIcon("auto".into())]
    }

    pub fn set_receiving(&mut self, on: bool) -> Vec<Command> {
        self.receiving = Some(on);
        vec![Command::SetReceiving(on)]
    }

    /// Gone from the list at once; luchd's list says the rest.
    pub fn answer_browser(&mut self, id: &str, allow: bool) -> Vec<Command> {
        self.browsers.retain(|b| b.id != id);
        vec![Command::ApproveBrowser(id.into(), allow), Command::LoadWeb]
    }

    pub fn load_direct(&mut self) -> Vec<Command> {
        self.direct_offers = None;
        vec![Command::LoadDirect]
    }

    pub fn connect_direct(&mut self, key: &str) -> Vec<Command> {
        vec![Command::Direct(key.into())]
    }

    pub(super) fn direct_changed(&mut self, status: Option<Status>) {
        // The TV wants a code: the same question as before a first show, with nothing to do after it.
        if let Some(s) = status.as_ref().filter(|s| s.step == Step::Pairing) {
            if self.pairing.is_none() {
                self.ask_pairing(
                    s.key.clone(),
                    crate::pairing::Step::Code,
                    After::Nothing,
                    "",
                );
            }
        }
        self.direct = status;
    }

    pub fn find(&mut self) -> Vec<Command> {
        self.search = Some(Search {
            running: true,
            rungs: Vec::new(),
        });
        vec![Command::Find]
    }

    /// "Search Miracast screens": that search alone, its course shown as any search's.
    pub fn find_miracast(&mut self) -> Vec<Command> {
        self.search = Some(Search {
            running: true,
            rungs: Vec::new(),
        });
        vec![Command::FindMiracast]
    }

    pub fn add_receiver(&mut self, address: &str) -> Vec<Command> {
        self.adding = Some(Ok(()));
        vec![Command::AddReceiver(address.into())]
    }

    pub fn sleep(&self, id: &str) -> Vec<Command> {
        vec![Command::Sleep(id.into())]
    }

    pub fn wake(&mut self, id: &str) -> Vec<Command> {
        self.waking.insert(id.into());
        vec![Command::Wake(id.into())]
    }

    /// Listens for the remote's power key, while the TV is off.
    pub fn learn_wake(&mut self, id: &str) -> Vec<Command> {
        self.learning.insert(id.into());
        vec![Command::LearnWake(id.into())]
    }

    pub fn forget(&mut self, id: &str) -> Vec<Command> {
        self.infos.remove(id);
        vec![Command::Forget(id.into()), Command::LoadInfo(id.into())]
    }

    pub fn set_input_choice(&mut self, id: &str, choice: &str) -> Vec<Command> {
        self.input_choices.insert(id.into(), choice.into());
        vec![Command::SetInputChoice(id.into(), choice.into())]
    }

    pub(super) fn info_read(&mut self, id: String, info: Info, input_choice: String) {
        self.input_choices.insert(id.clone(), input_choice);
        self.infos.insert(id, info);
    }

    /// `Wake` answered: on failure it stops waiting at once; else until the receiver appears.
    pub(super) fn woke(&mut self, id: &str, answer: Result<(), String>) {
        if let Err(why) = answer {
            self.waking.remove(id);
            self.error = Some(why);
        }
    }

    pub(super) fn learnt(&mut self, id: &str, answer: Result<(), String>) -> Vec<Command> {
        self.learning.remove(id);
        match answer {
            Ok(()) => vec![Command::LoadKnown],
            Err(why) => {
                self.error = Some(why);
                Vec::new()
            }
        }
    }
}

/// How the system's packages ended: an error's words, or none.
fn finished(error: String) -> Result<String, String> {
    if error.is_empty() {
        Ok(String::new())
    } else {
        Err(error)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::{messages::Event, receivers::Receiver};

    fn known(id: &str, online: bool, wake: &[&str]) -> Known {
        Known {
            id: id.into(),
            online,
            here: true,
            wake: wake.iter().map(|w| w.to_string()).collect(),
            ..Known::default()
        }
    }

    #[test]
    fn only_those_off_and_not_listed_are_offered_to_wake() {
        let (mut m, t) = (Model::default(), Instant::now());
        let list = vec![
            known("off", false, &["wol"]),
            known("on", true, &["wol"]),
            known("listed", false, &["wol"]),
            known("cannot", false, &[]),
            Known {
                here: false,
                ..known("elsewhere", false, &["wol"])
            },
        ];
        m.apply(Event::Known(list), t);
        let listed = Receiver {
            id: "listed".into(),
            ..Receiver::default()
        };
        m.apply(Event::Receivers(vec![listed]), t);
        let off: Vec<&str> = m.off().iter().map(|k| k.id.as_str()).collect();
        assert_eq!(off, ["off"]);
    }

    #[test]
    fn a_direct_connection_that_wants_a_code_asks_for_it() {
        let (mut m, t) = (Model::default(), Instant::now());
        let status = Status::parse(r#"{"step":"pairing","name":"TV","key":"0b6f1c2a"}"#);
        m.apply(Event::Direct(status), t);
        assert_eq!(m.pairing.as_ref().map(|p| p.id.as_str()), Some("0b6f1c2a"));
        assert!(m
            .apply(Event::Paired("0b6f1c2a".into(), Ok(())), t)
            .is_empty());
        assert_eq!(m.pairing, None);
    }

    #[test]
    fn adding_keeps_only_a_failure() {
        let (mut m, t) = (Model::default(), Instant::now());
        m.add_receiver("192.0.2.5");
        m.apply(Event::Added(Ok("tv".into())), t);
        assert_eq!(m.adding, None);
        m.add_receiver("192.0.2.6");
        m.apply(Event::Added(Err("no answer".into())), t);
        assert_eq!(m.adding, Some(Err("no answer".into())));
    }

    #[test]
    fn waking_waits_until_it_appears_or_fails() {
        let (mut m, t) = (Model::default(), Instant::now());
        assert_eq!(m.wake("tv"), [Command::Wake("tv".into())]);
        m.apply(Event::Woke("tv".into(), Ok(())), t);
        assert!(m.waking.contains("tv"));
        let tv = Receiver {
            id: "tv".into(),
            ..Receiver::default()
        };
        m.apply(Event::Receivers(vec![tv]), t);
        assert!(!m.waking.contains("tv"));
        m.wake("tv");
        m.apply(Event::Woke("tv".into(), Err("no way".into())), t);
        assert!(m.waking.is_empty());
        assert_eq!(m.error.as_deref(), Some("no way"));
    }
}
