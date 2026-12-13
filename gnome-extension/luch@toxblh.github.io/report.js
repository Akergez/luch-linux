// "Report a problem…": a short form (what happened, files to attach), and Send: luchd's ReportWith makes the report
// (the logs of this computer and of the receivers, made to be sent) and SendReport sends it with the attached files at
// once; then the thanks, with the report's number once it is in, or that it goes by itself when luchd has to keep it
// for later. Pressing Report and then Send is the person's consent. Only a luchd that sends nothing (no report
// address) leaves the file in Downloads instead, with its ways out: show it, copy a description, open an issue. The
// same form joins a TV's report (OpenReport, PROTOCOL.md 6d): its id goes with the report, and the number is the TV's.
// The dialogs and the desktop calls come from extension.js, so this runs in tests.
// SPDX-License-Identifier: GPL-3.0-or-later

export default class Reporter {
    /**
     * @param proxy  the dev.luch.Luch1 proxy (ReportWithAsync, SendReportAsync)
     * @param ui     {form(join, before): Promise<{text, hide, files, pick} | null> (`pick`: the person asked to attach
     *               files, the form is closed meanwhile), pick(): Promise<[path] | null> (null: the extension went), busy(on), done(text, [[label,
     *               callback], ...]) → view {say(text, [[label, callback], ...])} (a dialog with Close), failed(error)}
     * @param desk   {showFile(path), copy(text), open(url)}
     * @param text   {reportShow, reportCopy, reportIssue, reportSend, reportSending, reportThanks,
     *               reportThanksNumber(number), reportThanksLater, reportFilesNotSent(names), reportCannotSend,
     *               reportBody(file), reportNotSent(error)}
     */
    constructor(proxy, ui, desk, text) {
        Object.assign(this, {proxy, ui, desk, text});
        this.running = false;
        this.sending = false;
    }

    /**
     * The whole of it, from the form; a second press while a report is collected does nothing. `join`: {report, name}
     * of a TV's report this one joins.
     */
    async run(join = null) {
        if (this.running) {
            if (join)
                console.warn(`luch: ${join.name} is reporting a problem (${join.report}), but a report is being made here`);
            return;
        }
        this.running = true;
        try {
            let answer = await this.ui.form(join, null);
            while (answer?.pick) {
                const more = await this.ui.pick();
                if (more === null)
                    return; // the extension went meanwhile
                const files = [...(answer.files ?? []), ...more.filter(f => !(answer.files ?? []).includes(f))];
                answer = await this.ui.form(join, {...answer, files, pick: false});
            }
            if (!answer)
                return;
            this.ui.busy(true);
            const options = {files: answer.files ?? [], send: true};
            if (join?.report)
                options.report = join.report;
            const [json] = await this.proxy.ReportWithAsync(answer.text.trim(), !answer.hide, JSON.stringify(options));
            const r = JSON.parse(json);
            if (!r.can_send) {
                this.ui.done([this.text.reportCannotSend, this.text.reportBody(r.path.split('/').pop()), ...(r.notes ?? [])].join('\n'),
                    this._ways(r));
                return;
            }
            await this.send(r, this.ui.done(this.text.reportSending, []));
        } catch (e) {
            this.ui.failed(e);
        } finally {
            this.running = false;
            this.ui.busy(false);
        }
    }

    /** The file's ways out, where it is the person's to hand over. */
    _ways(r) {
        return [
            [this.text.reportShow, () => this.desk.showFile(r.path)],
            [this.text.reportCopy, () => this.desk.copy(r.description)],
            [this.text.reportIssue, () => this.desk.open(r.issue)],
        ];
    }

    /**
     * Sends the report and says in `view` how it went: the thanks with its number, or that luchd keeps it and it goes
     * by itself; when it cannot go at all, why, with Send again.
     */
    async send(r, view) {
        if (this.sending)
            return;
        this.sending = true;
        view.say(this.text.reportSending, []);
        try {
            const [json] = await this.proxy.SendReportAsync(r.path);
            const s = JSON.parse(json);
            const lines = [this.text.reportThanks];
            if (s.queued) {
                lines.push(this.text.reportThanksLater);
            } else {
                lines.push(this.text.reportThanksNumber(s.number));
                if (s.not_sent?.length)
                    lines.push(this.text.reportFilesNotSent(s.not_sent));
            }
            view.say(lines.join('\n'), []);
        } catch (e) {
            view.say(this.text.reportNotSent(e), [[this.text.reportSend, () => this.send(r, view)]]);
        } finally {
            this.sending = false;
        }
    }
}
