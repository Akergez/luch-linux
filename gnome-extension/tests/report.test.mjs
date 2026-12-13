// Report a problem: the form, then Send: luchd's ReportWith (made to be sent) and SendReport at once, the thanks with
// the number once it is in, or that it goes by itself; only a luchd that sends nothing leaves the file and its ways.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import Reporter from '../luch@toxblh.github.io/report.js';

const T = {reportShow: 'Show the file', reportCopy: 'Copy description', reportIssue: 'Open an issue',
    reportSend: 'Send', reportSending: 'Sending…', reportThanks: 'Thanks!', reportThanksNumber: n => `Number ${n}`,
    reportThanksLater: 'Later by itself.', reportFilesNotSent: names => `Not ${names.join(', ')}`,
    reportCannotSend: 'Cannot send.', reportBody: file => `${file} in Downloads`,
    reportNotSent: e => `Not sent: ${e.message}`};
const REPORT = {path: '/home/someone/.cache/luch/reports/Luch-report-2026-01-02-0304.zip', description: 'What happened: x',
    issue: 'https://example.org/issues/new?title=x', notes: [], can_send: true};
const KEPT = {...REPORT, path: '/home/someone/Downloads/Luch-report-2026-01-02-0304.zip', can_send: false};
const IN = Promise.resolve([JSON.stringify({number: 'LUCH-7F3C0A1B', event_id: '7f3c0a1b', files: [], not_sent: []})]);

function fixture(answer, reply = Promise.resolve([JSON.stringify(REPORT)]), sendReply = IN, picked = []) {
    const calls = [], shown = [], busy = [], failures = [], desk = [], sent = [], said = [], forms = [];
    const answers = Array.isArray(answer) ? [...answer] : [answer];
    const proxy = {
        ReportWithAsync: (text, keep, options) => { calls.push([text, keep, JSON.parse(options)]); return reply; },
        SendReportAsync: path => { sent.push(path); return sendReply; },
    };
    const ui = {
        form: (join, before) => { forms.push([join, before]); return Promise.resolve(answers.shift() ?? null); },
        pick: () => Promise.resolve(picked.length ? picked.shift() : []),
        busy: on => busy.push(on),
        done: (text, actions) => {
            shown.push({text, labels: actions.map(a => a[0]), actions});
            return {say: (text, list) => said.push({text, labels: list.map(a => a[0]), list})};
        },
        failed: e => failures.push(String(e)),
    };
    const os = {showFile: p => desk.push(['show', p]), copy: t => desk.push(['copy', t]), open: u => desk.push(['open', u])};
    return {reporter: new Reporter(proxy, ui, os, T), calls, shown, busy, failures, desk, sent, said, forms};
}

test('Send makes the report to be sent and sends it at once, then thanks with its number and only Close', async () => {
    const f = fixture({text: '  HEVC stutters \n', hide: true});
    await f.reporter.run();
    assert.deepEqual(f.calls, [['HEVC stutters', false, {files: [], send: true}]], 'hidden names: keep_names false');
    assert.deepEqual(f.sent, [REPORT.path]);
    assert.deepEqual(f.shown.map(s => [s.text, s.labels]), [['Sending…', []]], 'no file, no number before it is in');
    assert.deepEqual(f.said.map(s => [s.text, s.labels]), [['Sending…', []], ['Thanks!\nNumber LUCH-7F3C0A1B', []]]);
    assert.deepEqual(f.desk, []);
    assert.deepEqual(f.busy, [true, false]);
});

test('a report luchd keeps for later thanks without a number', async () => {
    const f = fixture({text: 'x', hide: true}, undefined,
        Promise.resolve([JSON.stringify({queued: true, why: 'cannot reach', number: 'LUCH-7F3C0A1B'})]));
    await f.reporter.run();
    assert.deepEqual(f.said.at(-1), {text: 'Thanks!\nLater by itself.', labels: [], list: []});
});

test('files the server did not take are told with the number', async () => {
    const f = fixture({text: 'x', hide: true}, undefined,
        Promise.resolve([JSON.stringify({number: 'LUCH-7F3C0A1B', not_sent: ['phone.mp4', 'b.png']})]));
    await f.reporter.run();
    assert.equal(f.said.at(-1).text, 'Thanks!\nNumber LUCH-7F3C0A1B\nNot phone.mp4, b.png');
});

test('a luchd that sends nothing says so, and the file in Downloads is the only way, at a press each', async () => {
    const f = fixture({text: 'x', hide: true}, Promise.resolve([JSON.stringify(KEPT)]));
    await f.reporter.run();
    assert.deepEqual(f.sent, []);
    assert.deepEqual(f.shown.map(s => [s.text, s.labels]),
        [['Cannot send.\nLuch-report-2026-01-02-0304.zip in Downloads', ['Show the file', 'Copy description', 'Open an issue']]]);
    for (const [, press] of f.shown[0].actions)
        press();
    assert.deepEqual(f.desk, [['show', KEPT.path], ['copy', KEPT.description], ['open', KEPT.issue]]);
});

test('names kept when the box is cleared; a cancelled form asks luchd nothing', async () => {
    const kept = fixture({text: 'x', hide: false});
    await kept.reporter.run();
    assert.deepEqual(kept.calls, [['x', true, {files: [], send: true}]]);
    const cancelled = fixture(null);
    await cancelled.reporter.run();
    assert.deepEqual(cancelled.calls, []);
    assert.equal(cancelled.shown.length, 0);
});

test('files are picked with the form closed, then it comes back as it was with them', async () => {
    const f = fixture([{text: 'x', hide: true, files: [], pick: true}, {text: 'x', hide: true, files: ['/a.mp4'], pick: true},
        {text: 'x y', hide: false, files: ['/a.mp4', '/b.png']}], undefined, IN, [['/a.mp4'], ['/a.mp4', '/b.png']]);
    await f.reporter.run();
    assert.deepEqual(f.forms.map(([, before]) => before?.files), [undefined, ['/a.mp4'], ['/a.mp4', '/b.png']]);
    assert.deepEqual(f.calls, [['x y', true, {files: ['/a.mp4', '/b.png'], send: true}]]);
});

test('a file chooser ended by the extension going ends the report', async () => {
    const f = fixture([{text: 'x', hide: true, files: [], pick: true}], undefined, IN, [null]);
    await f.reporter.run();
    assert.equal(f.forms.length, 1);
    assert.deepEqual(f.calls, []);
});

test('joining a TV’s report carries its id, and the form says which TV', async () => {
    const join = {report: '0123456789abcdef0123456789abcdef', name: 'Living room TV'};
    const f = fixture({text: 'no picture', hide: true, files: ['/v.mp4']});
    await f.reporter.run(join);
    assert.deepEqual(f.forms[0], [join, null]);
    assert.deepEqual(f.calls, [['no picture', false, {files: ['/v.mp4'], send: true, report: join.report}]]);
});

test('a send that cannot go at all says why, with Send again', async () => {
    const f = fixture({text: 'x', hide: true}, undefined, Promise.reject(new Error('the server refused it')));
    await f.reporter.run();
    assert.deepEqual(f.said.map(s => [s.text, s.labels]), [['Sending…', []], ['Not sent: the server refused it', ['Send']]]);
    assert.equal(f.reporter.sending, false);
});

test('a refusal to make it is told, and the next press starts again', async () => {
    const f = fixture({text: '', hide: true}, Promise.reject(new Error('cannot write the report: disk full')));
    await f.reporter.run();
    assert.deepEqual(f.failures, ['Error: cannot write the report: disk full']);
    assert.equal(f.reporter.running, false);
    assert.deepEqual(f.busy, [true, false]);
});

test('a second press while collecting does not start another', async () => {
    let finish;
    const f = fixture({text: 'x', hide: true}, new Promise(r => { finish = r; }));
    const first = f.reporter.run();
    await f.reporter.run();
    finish([JSON.stringify(REPORT)]);
    await first;
    assert.equal(f.calls.length, 1);
});

test('an OpenReport while a report is being made is logged, not run', async () => {
    let finish;
    const f = fixture({text: 'x', hide: true}, new Promise(r => { finish = r; }));
    const first = f.reporter.run();
    const logged = [];
    const warn = console.warn;
    console.warn = m => logged.push(m);
    try {
        await f.reporter.run({report: '0123456789abcdef0123456789abcdef', name: 'TV'});
    } finally {
        console.warn = warn;
    }
    finish([JSON.stringify(REPORT)]);
    await first;
    assert.equal(f.calls.length, 1);
    assert.match(logged[0], /TV.*0123456789abcdef0123456789abcdef/);
});

/** luch-parity spec/report_send.json (copied as report_send_cases.json): the menu's words in each language it has. */
test('the report’s words are the spec’s in every language', () => {
    const spec = JSON.parse(readFileSync(new URL('./report_send_cases.json', import.meta.url), 'utf8')).strings;
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    for (const lang of ['ru', 'uk', 'en']) {
        for (const [key, id] of [['reportSend', 'send'], ['reportThanks', 'thanks'], ['reportThanksLater', 'thanks_later'],
            ['reportCannotSend', 'cannot_send'], ['close', 'close']]) {
            const want = spec[id][lang];
            assert.ok(ext.includes(`${key}: '${want}',`) || ext.includes(`${key}: "${want}",`), `${lang} ${key}: ${want}`);
        }
        const number = spec.thanks_number[lang].replace('{number}', '${n}');
        assert.ok(ext.includes(`reportThanksNumber: n => \`${number}\`,`), `${lang} reportThanksNumber`);
    }
});

test('SendReport is called with a long timeout: uploads take longer than D-Bus’s default 25 s', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    assert.match(ext, /proxy\.call\('SendReport', new GLib\.Variant\('\(s\)', \[path\]\), Gio\.DBusCallFlags\.NONE, SEND_TIMEOUT_MS/);
    assert.match(ext, /const SEND_TIMEOUT_MS = 3 \* 3600 \* 1000;/);
});

test('a report dialog the person closed while sending tells the outcome in a notification; the extension going closes it quietly', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    assert.match(ext, /if \(dialog\.luchClosed\) \{\n\s+if \(!dialog\.luchGone\)\n\s+Main\.notify\(T\.reportTitle, text\);/);
    assert.match(ext, /stopPicking\(\);\n\s+closeReport\(true\);/);
    // Closed before the fade-out ends: the Close button and closeReport mark it at once.
    assert.match(ext, /action: \(\) => \{\n\s+dialog\.luchClosed = true;\n\s+dialog\.close\(\);/);
    assert.match(ext, /reportDialog\.luchClosed = true;\n\s+reportDialog\.luchGone = gone;/);
});

test('a file chooser still open goes with the extension', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    assert.match(ext, /stopPicking\(\);/);
    assert.match(ext, /const \[handle\] = c\.call_finish\(res\)\.deep_unpack\(\);/);
});

test('Report is what luchd serves, with the arguments the extension passes', () => {
    const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
    const luchd = readFileSync(new URL('../../luchd/src/main.rs', import.meta.url), 'utf8');
    assert.match(ext, /<method name="ReportWith"><arg name="text" type="s" direction="in"\/><arg name="keep_names" type="b" direction="in"\/><arg name="options" type="s" direction="in"\/><arg type="s" direction="out"\/><\/method>/);
    assert.match(luchd, /async fn report_with\(\s*&self,\s*text: String,\s*keep_names: bool,\s*options: String,\s*\) -> fdo::Result<String>/);
    assert.match(ext, /<signal name="OpenReport"><arg name="report" type="s"\/><arg name="name" type="s"\/><\/signal>/);
    assert.match(luchd, /async fn open_report\(e: &SignalEmitter<'_>, report: &str, name: &str\)/);
    assert.match(ext, /<method name="SendReport"><arg name="path" type="s" direction="in"\/><arg type="s" direction="out"\/><\/method>/);
    assert.match(luchd, /async fn send_report\(&self, path: String\) -> fdo::Result<String>/);
});
