//! The dialog for reporting a problem.

use eframe::egui::{self, Context, RichText, Ui};

use super::{widgets, Draw};
use crate::{
    messages::{Command, Pick},
    report::Report,
    theme::bold,
};

impl Draw<'_> {
    pub(super) fn report_card(&mut self, ui: &mut Ui) {
        if widgets::wide(ui, &self.texts.t("report")).clicked() {
            self.view.report = Some(String::new());
            self.model.report_opened();
        }
    }

    pub(super) fn report_dialog(&mut self, ctx: &Context) {
        if self.model.take_report_open() {
            self.view.report = Some(String::new());
        }
        if self.view.report.is_none() {
            return;
        }
        let mut done = false;
        let closed = self.dialog(ctx, |d, ui| {
            let title = ui
                .label(
                    RichText::new(match &d.model.report_join {
                        Some((_, tv)) => d.texts.tf("report-join", &[("tv", tv)]),
                        None => d.texts.t("report-title"),
                    })
                    .family(bold())
                    .size(17.0),
                )
                .id;
            match d.model.report.clone() {
                None => d.describe(ui, title),
                Some(Report::Writing) => {
                    ui.label(d.texts.t("report-writing"));
                    ui.spinner();
                }
                // Only in a build that sends nothing (with one that sends, Send goes on at once).
                Some(Report::Written(written)) if !written.can_send => {
                    ui.label(d.texts.t("report-cannot-send"));
                    ui.label(d.texts.tf("report-written", &[("path", &written.path)]));
                    if widgets::wide(ui, &d.texts.t("report-folder")).clicked() {
                        let folder = std::path::Path::new(&written.path).parent();
                        if let Some(folder) = folder.and_then(|f| f.to_str()) {
                            d.out.push(Command::Open(folder.into()));
                        }
                    }
                }
                Some(Report::Written(_) | Report::Sending(_)) => {
                    ui.label(d.texts.t("report-sending"));
                    ui.spinner();
                }
                Some(Report::Sent(number, not_sent)) => {
                    d.thanks(ui);
                    ui.label(d.texts.tf("report-thanks-number", &[("number", &number)]));
                    if !not_sent.is_empty() {
                        let files = not_sent.join(", ");
                        ui.label(d.texts.tf("report-not-sent", &[("files", &files)]));
                    }
                }
                Some(Report::Queued) => {
                    d.thanks(ui);
                    ui.label(d.texts.t("report-thanks-later"));
                }
                Some(Report::Failed(why)) => {
                    let why = d.texts.tf("failed-details", &[("reason", &why)]);
                    ui.label(RichText::new(why).color(d.p.danger));
                }
            }
            done = widgets::wide(ui, &d.texts.t("close")).clicked();
        });
        if done || closed {
            self.view.report = None;
            self.model.report_closed();
        }
    }

    fn thanks(&self, ui: &mut Ui) {
        ui.label(
            RichText::new(self.texts.t("report-thanks"))
                .family(bold())
                .size(15.0),
        );
    }

    fn describe(&mut self, ui: &mut Ui, title: egui::Id) {
        ui.label(self.texts.t("report-text"));
        if let Some(what) = &mut self.view.report {
            ui.add(
                egui::TextEdit::multiline(what)
                    .desired_rows(4)
                    .desired_width(f32::INFINITY),
            )
            .labelled_by(title);
        }
        if !self.model.report_files.is_empty() {
            let names: Vec<&str> = self
                .model
                .report_files
                .iter()
                .map(|f| f.rsplit('/').next().unwrap_or(f))
                .collect();
            let names = names.join(", ");
            ui.label(self.texts.tf("report-attached", &[("files", &names)]));
        }
        if widgets::wide(ui, &self.texts.t("report-attach")).clicked() {
            let title = self.texts.t("report-attach");
            self.out
                .push(Command::PickFiles(String::new(), Pick::Report, title));
        }
        // The one way: everything is collected and sent (a build that sends nothing leaves the file instead).
        if widgets::primary(ui, &self.p, &self.texts.t("report-send")).clicked() {
            let what = self.view.report.clone().unwrap_or_default();
            self.out.extend(self.model.write_report(&what));
        }
    }
}
