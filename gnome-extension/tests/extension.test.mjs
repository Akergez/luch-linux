// The extension's D-Bus interface must name methods luchd really has, and luchd's refusals must read well.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {asksForPairing, pairingId} from '../luch@toxblh.github.io/code.js';

const ext = readFileSync(new URL('../luch@toxblh.github.io/extension.js', import.meta.url), 'utf8');
const luchd = readFileSync(new URL('../../luchd/src/main.rs', import.meta.url), 'utf8');

test('every method the menu calls is one luchd serves', () => {
    const methods = [...ext.matchAll(/<method name="(\w+)"/g)].map(m => m[1]);
    assert.ok(methods.includes('Sleep') && methods.includes('Cast') && methods.includes('StopCast'));
    for (const m of methods) {
        const snake = m.replace(/[A-Z]/g, (c, i) => (i ? '_' : '') + c.toLowerCase());
        assert.match(luchd, new RegExp(`async fn ${snake}\\(`), m);
    }
});

test('a D-Bus error is shown without its prefix', () => {
    const body = ext.match(/function reason\(e\) \{([\s\S]*?)\n\}/)[1];
    const reason = new Function('e', body);
    assert.equal(reason(new Error('GDBus.Error:org.freedesktop.DBus.Error.Failed: sleep is off on the receiver')),
        'sleep is off on the receiver');
});

test('a refusal that asks for pairing is told from any other', () => {
    const asks = asksForPairing;
    assert.match(ext, /asksForPairing\(reason\(e\)\)/);
    assert.ok(asks('Living room TV asks for pairing: enter the code it shows (`luchctl pair tv`)'));
    assert.ok(!asks('Living room TV refused the connection'));
});

test('the pairing signal is the one luchd sends', () => {
    assert.match(ext, /<signal name="PairChanged">/);
    assert.match(luchd, /async fn pair_changed\(e: &SignalEmitter<'_>, id: &str, state: &str\)/);
});

test('the menu says what the discovery ladder tries', () => {
    const body = ext.match(/function findLine\(json, t\) \{([\s\S]*?)\n\}/)[1];
    const findLine = new Function('json', 't', body);
    const t = {rungs: {ble: 'Bluetooth', scan: 'every address'}, trying: w => `Looking: ${w}…`};
    const status = {running: true, rungs: [{rung: 'mdns', state: 'done'}, {rung: 'scan', state: 'running'},
        {rung: 'ble', state: 'running'}]};
    assert.equal(findLine(JSON.stringify(status), t), 'Looking: every address, Bluetooth…');
    assert.equal(findLine(JSON.stringify({...status, running: false}), t), null);
    assert.equal(findLine('not json', t), null);
    assert.ok(/<signal name="FindProgress">/.test(ext));
    assert.match(luchd, /async fn find_progress\(/);
});

test('only the TVs that are off on this network are offered to turn on', () => {
    const asleepHere = new Function('json', ext.match(/function asleepHere\(json\) \{([\s\S]*?)\n\}/)[1]);
    const known = [
        {id: 'a', name: 'Living room', online: false, here: true, wake: ['wol']},
        {id: 'b', name: 'Office', online: false, here: false, wake: ['wol']},
        {id: 'c', name: 'Kitchen', online: true, here: true, wake: ['wol']},
        {id: 'd', name: 'Projector', online: false, here: true, wake: []},
        {id: 'e', name: 'Old luchd', online: false, wake: ['ble']},
    ];
    assert.deepEqual(asleepHere(JSON.stringify(known)), [['a', 'Living room'], ['e', 'Old luchd']]);
    assert.match(luchd, /r\["here"\] = json!/);
});

test('TVs without Luch are told by their id', () => {
    const isTv = new Function('id', ext.match(/function isTv\(id\) \{([\s\S]*?)\n\}/)[1]);
    assert.ok(isTv('cast:1c4f3a2b9d8e7f60a1b2c3d4e5f60718'));
    assert.ok(isTv('dlna:5f1c2e3d-0000-1000-8000-0123456789ab'));
    assert.ok(isTv('miracast:5f1c2e3d-0000-1000-8000-0123456789ab'));
    assert.ok(!isTv('3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47'));
    assert.ok(isTv('airplay:a28cc9004060'));
    // Which ways of showing each kind of TV offers is rows.js's (tests/rows.test.mjs): the row hands it the kind,
    // and whether Devices says the device has a screen (an AirPlay speaker has none).
    assert.match(ext, /canMirror: canMirror\(id, device\) && view\.can\.includes\('mirror'\), airplay: view\.kind === 'airplay', miracast: view\.kind === 'miracast',\n\s+screen: device\?\.screen,/);
    assert.match(ext, /const device = this\._devices\.get\(id\);/);
    assert.match(ext, /for \(const source of Rows\.sources\(tv\)\)/);
});

test('a TV with Cast offers mirroring, a DLNA one only when luchd says it mirrors there (its live video)', () => {
    const canMirror = new Function('id', 'device', ext.match(/function canMirror\(id, device\) \{([\s\S]*?)\n\}/)[1]);
    assert.ok(canMirror('cast:1c4f3a2b9d8e7f60a1b2c3d4e5f60718'));
    assert.ok(canMirror('3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47'));
    assert.ok(!canMirror('dlna:5f1c2e3d-0000-1000-8000-0123456789ab'), 'an older luchd, without Devices');
    assert.ok(!canMirror('dlna:5f1c2e3d-0000-1000-8000-0123456789ab', {can: ['media', 'audio']}));
    assert.ok(canMirror('dlna:5f1c2e3d-0000-1000-8000-0123456789ab', {can: ['mirror', 'media'], screen_ms: 3000}));
    // A screen seconds late says so where it is offered: the first way of showing and the row's line.
    assert.match(ext, /source === 'fast' && slow \? T\.screenSlow : SOURCE_WORDS\[source\]/);
    assert.match(ext, /screenSlow: 'Screen \(DLNA\): several seconds late',/);
    assert.match(ext, /screenSlow: 'Экран \(DLNA\): задержка несколько секунд',/);
    assert.match(ext, /screenSlow: 'Екран \(DLNA\): затримка кілька секунд',/);
    assert.match(ext, /const what = Rows\.click\(tv, this\._picked\.get\(id\)\);/);
    const tvs = readFileSync(new URL('../../luchd/src/tv/mod.rs', import.meta.url), 'utf8');
    assert.match(tvs, /Kind::Cast => &\[\s*"mirror"/);
});

test('a PIN asked for by a Miracast sink goes to its own id, and its dialog hints 8 digits', () => {
    assert.equal(pairingId('Living room TV asks for pairing: enter the code it shows (`luchctl pair miracast:5f1c`)'),
        'miracast:5f1c');
    assert.equal(pairingId('no such thing'), null);
    assert.match(ext, /askCode\(name, state,/);
    assert.match(ext, /hint_text: password \? T\.password : rule\.hint/);
});

test('one code dialog a receiver, closed when the pairing ends another way', () => {
    const onPair = ext.match(/async _onPair\(id, json\) \{([\s\S]*?)\n    \}\n/)[1];
    assert.match(onPair, /if \(this\._codeDialogs\.has\(id\)\)\s+return;/, 'a second ask for the same TV opens nothing');
    assert.match(onPair, /step === 'paired'[\s\S]*?this\._codeDialogs\.get\(id\)\?\.\(\)/, 'paired elsewhere closes it');
    // LUCH-6K: only the person's Cancel gives an AirPlay code up (CancelPair); a close because luchd moved on does not.
    assert.match(onPair, /const closedHere = this\._closedHere\.delete\(id\);\s+if \(!closedHere && id\.startsWith\('airplay:'\) && askedFor\(state\) === 'code'\)\s+this\._proxy\.CancelPairAsync/);
    for (const step of ['none', 'paired', 'failed'])
        assert.match(onPair, new RegExp(`step === '${step}'[\\s\\S]*?this\\._closedHere\\.add\\(id\\)`), step);
    assert.doesNotMatch(onPair, /StopMirrorAsync/, 'giving a code up stops no show');
    assert.match(onPair, /step === 'failed'[\s\S]*?this\._codeDialogs\.get\(id\)\?\.\(\)/, 'a failure closes it');
    assert.match(onPair, /step === 'none'[\s\S]*?close\?\.asks === 'code'[\s\S]*?close\(\);/,
        'luchd letting an AirPlay code go closes its dialog, not a password\'s');
    assert.match(onPair, /askedFor\(state\) !== null/, 'a password asked for gets the dialog too');
    // The password field hides what is typed, and says at once when the last password did not work.
    assert.match(ext, /if \(password\)\s+entry\.clutter_text\.set_password_char\(/);
    assert.match(ext, /password && state\.wrong \? T\.passwordWrong/);
    assert.match(ext, /opened\(\(\) => done\(null\)\)/);
});

test('a Miracast sink is offered mirroring and nothing it cannot do', () => {
    const mirrors = new Function('id', 'device', ext.match(/function canMirror\(id, device\) \{([\s\S]*?)\n\}/)[1]);
    assert.ok(mirrors('miracast:5f1c2e3d-0000-1000-8000-0123456789ab'));
    assert.ok(mirrors('3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47'));
    assert.ok(!mirrors('dlna:5f1c2e3d-0000-1000-8000-0123456789ab'));
    // No file sending and no sound-only mode to a sink that plays neither (sound only: rows.js).
    // ... nor to a speaker, whose `can` has none of media, photo or doc.
    // (rows.js's actions(), tests/compact.test.mjs)
    assert.match(ext, /for \(const a of Rows\.actions\(id, device\)\)/);
});

test('a show over Wi-Fi Direct says each step in its row, and the Allow on the TV is told', () => {
    const progressLine = new Function('json', 't', ext.match(/function progressLine\(json, t\) \{([\s\S]*?)\n\}/)[1]);
    const t = {mirrorSteps: {asking: 'Asking the TV\u2026', allow: 'Waiting for Allow on the TV'}};
    assert.equal(progressLine('{"step":"allow","say":"Waiting for Allow on the TV"}', t), 'Waiting for Allow on the TV');
    assert.equal(progressLine('{"step":"on"}', t), null);
    assert.equal(progressLine('not json', t), null);
    assert.match(ext, /<signal name="MirrorProgress"><arg name="id" type="s"\/><arg name="state" type="s"\/><\/signal>/);
    assert.match(ext, /if \(s\.step === 'allow'\)\n\s*Main\.notify\(T\.allowOnTv\(name\), ''\);/);
    assert.match(ext, /miracast: 'Miracast TVs over Wi-Fi Direct'/);
});

test('the menu follows a direct connection, and only while it is under way', () => {
    const directLine = new Function('json', 't', ext.match(/function directLine\(json, t\) \{([\s\S]*?)\n\}/)[1]);
    const t = {directSteps: {asking: 'allow the connection on the TV'},
        directing: (name, step) => `Directly to ${name}: ${step}…`};
    assert.equal(directLine(JSON.stringify({step: 'asking', name: 'Living room TV'}), t),
        'Directly to Living room TV: allow the connection on the TV…');
    for (const done of ['idle', 'on', 'back', 'failed'])
        assert.equal(directLine(JSON.stringify({step: done}), t), null, done);
    assert.equal(directLine('not json', t), null);
    assert.match(ext, /<signal name="DirectChanged">/);
    assert.match(luchd, /async fn direct_changed\(e: &SignalEmitter<'_>, status: &str\)/);
});

test('every property the menu reads or sets is one luchd serves', () => {
    const properties = [...ext.matchAll(/<property name="(\w+)" type="(\w)" access="(\w+)"/g)];
    assert.ok(properties.some(p => p[1] === 'WatchDevice' && p[2] === 'b' && p[3] === 'readwrite'));
    for (const [, name, , access] of properties) {
        const snake = name.replace(/[A-Z]/g, (c, i) => (i ? '_' : '') + c.toLowerCase());
        assert.match(luchd, new RegExp(`#\\[zbus\\(property\\)\\]\\s+async fn ${snake}\\(`), name);
        if (access === 'readwrite')
            assert.match(luchd, new RegExp(`#\\[zbus\\(property\\)\\]\\s+async fn set_${snake}\\(`), `set ${name}`);
    }
});

test('watching the TV has words in every language', () => {
    const words = [...ext.matchAll(/watchDevice: '([^']+)'/g)].map(m => m[1]);
    assert.equal(words.length, 3);
    assert.ok(words.some(w => w.startsWith('Watch the TV')));
    assert.ok(words.some(w => w.startsWith('Следить')));
    assert.ok(words.some(w => w.startsWith('Стежити')));
    // The battery next to a TV's name is shown whatever it says (PROTOCOL.md 4e): it is about the heat alone.
    for (const w of words) assert.doesNotMatch(w, /battery|батаре/i, w);
});

test('the mirror mode has its three choices, auto shown as the balance, and luchd takes each', () => {
    assert.equal([...ext.matchAll(/mirrorModes: \{latency: /g)].length, 3);
    assert.match(ext, /for \(const each of \['latency', 'balance', 'quality'\]\)/);
    assert.match(ext, /mirrorMode === 'auto' \? 'balance'/);
    assert.match(ext, /<property name="DefaultMirrorMode" type="s" access="readwrite"\/>/);
    const modes = readFileSync(new URL('../../luchd/src/modes.rs', import.meta.url), 'utf8');
    assert.match(modes, /CHOICES: \[&str; 4\] = \["auto", "latency", "balance", "quality"\]/);
});

test('the sound format has its three choices in every language, and luchd takes each', () => {
    for (const lang of [...ext.matchAll(/soundFormats: \{auto: '([^']+)', opus: '([^']+)', pcm: '([^']+)'\}/g)])
        assert.ok(lang[2].startsWith('Opus') && lang[3].startsWith('PCM'), lang[0]);
    assert.equal([...ext.matchAll(/soundFormats: \{/g)].length, 3);
    assert.match(ext, /for \(const each of \['auto', 'opus', 'pcm'\]\)/);
    const limits = readFileSync(new URL('../../luchd/src/limits.rs', import.meta.url), 'utf8');
    assert.match(limits, /AUDIO_FORMATS: \[&str; 3\] = \["auto", "opus", "pcm"\]/);
});
