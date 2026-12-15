// The ways to a TV: the words are the shared ones, every way and badge has its icon, and a row shows the way luchd
// uses (or the one picked by hand) with what it can do.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';
import * as Ways from '../luch@toxblh.github.io/ways.js';

const here = new URL('../luch@toxblh.github.io/', import.meta.url);
const assets = new URL('../../assets/transports/', import.meta.url);
const shared = JSON.parse(readFileSync(new URL('ways.json', assets), 'utf8'));
const ext = readFileSync(new URL('extension.js', here), 'utf8');
const tv = readFileSync(new URL('../../luchd/src/tv/mod.rs', import.meta.url), 'utf8');

const castAndDlna = {
    id: 'cast:1c4f', name: 'Living room TV', kind: 'cast', can: ['media', 'photo', 'volume', 'subs', 'rate'],
    control_ms: 150,
    transports: [
        {kind: 'cast', id: 'cast:1c4f', can: ['media', 'photo', 'volume', 'subs', 'rate'], control_ms: 150},
        {kind: 'dlna', id: 'dlna:5f1c', can: ['media', 'photo', 'volume', 'subs'], control_ms: 600},
    ],
};

test('the words are the shared ones, as is', () => {
    const {about, ...rest} = shared;
    assert.ok(about);
    assert.deepEqual(Ways.WAYS, rest);
});

test('every way, badge and other icon has its drawing, the same as the shared one', () => {
    const icons = new URL('icons/', here);
    const others = JSON.parse(readFileSync(new URL('icons.json', assets), 'utf8'));
    const names = [...Object.keys(shared.ways).map(w => Ways.iconName(w)),
        ...Object.keys(shared.badges).map(b => Ways.iconName(b, true)),
        ...Object.keys(others.tray).map(t => `tray-${t}-symbolic.svg`),
        ...Object.keys(others.kinds).map(k => `kind-${k}-symbolic.svg`),
        ...Object.keys(others.states).map(s => `state-${s}-symbolic.svg`)];
    assert.deepEqual(readdirSync(icons).sort(), names.sort());
    for (const n of names) {
        const svg = readFileSync(new URL(n, icons), 'utf8');
        assert.equal(svg, readFileSync(new URL(`symbolic/${n}`, assets), 'utf8'), n);
        assert.doesNotMatch(svg, /stroke/, `${n}: GNOME recolours fills only`);
    }
});

test('every kind luchd has is a way with words in every language', () => {
    const kinds = [...tv.matchAll(/Kind::\w+ => "(\w+)"/g)].map(m => m[1]);
    assert.ok(kinds.includes('luch') && kinds.includes('dlna'), kinds.join());
    for (const k of kinds)
        assert.equal(Ways.wayOf(k), k);
    for (const [way, w] of Object.entries(shared.ways)) {
        for (const lang of ['en', 'ru', 'uk']) {
            assert.ok(w.name[lang] && w.line[lang], `${way} ${lang}`);
            if (w.line_no_mirror)
                assert.ok(w.line_no_mirror[lang], `${way} ${lang}`);
        }
    }
});

// A badge, a word or a reason added without one of the languages would show in English.
test('every text of the words is in every language, with the same {way}', () => {
    const entries = [];
    const walk = (v, at) => {
        if (v && typeof v === 'object' && 'en' in v)
            entries.push([at, v]);
        else if (v && typeof v === 'object' && !Array.isArray(v))
            Object.entries(v).forEach(([k, x]) => walk(x, `${at}.${k}`));
    };
    walk(shared, 'ways.json');
    assert.ok(entries.length > 30, `${entries.length}`);
    for (const [at, v] of entries) {
        assert.deepEqual(Object.keys(v), ['en', 'ru', 'uk'], at);
        for (const lang of ['ru', 'uk'])
            assert.equal(v[lang].includes('{way}'), v.en.includes('{way}'), `${at} ${lang}`);
    }
});

test('the language of the words follows the person\'s languages', () => {
    assert.equal(Ways.langOf(['uk_UA.UTF-8', 'uk_UA', 'uk.UTF-8', 'uk', 'C']), 'uk');
    assert.equal(Ways.langOf(['ru_RU.UTF-8', 'ru', 'C']), 'ru');
    assert.equal(Ways.langOf(['en_GB.UTF-8', 'en', 'ru', 'C']), 'ru');
    assert.equal(Ways.langOf(['uk', 'ru', 'C']), 'uk');
    assert.equal(Ways.langOf(['de_DE.UTF-8', 'de', 'C']), 'en');
    assert.equal(Ways.words('uk').via('dlna'), 'через DLNA');
    assert.equal(Ways.words('uk').greyed('media', 'mice'), 'Miracast через мережу не відтворює файли');
});

test('the way is told by the kind, the id where the kind says too little', () => {
    assert.equal(Ways.wayOf('luch', '3f0c2a8e-9d1b-4c7e-8a55-0b6f2d9e1c47'), 'luch');
    assert.equal(Ways.wayOf('luch', 'web-7d0b'), 'browser');
    assert.equal(Ways.wayOf('cast', 'cast:1c4f'), 'cast');
    assert.equal(Ways.wayOf('miracast', 'miracast:02:11:22'), 'miracast');
    assert.equal(Ways.wayOf('miracast', 'mice:pc'), 'mice');
    assert.equal(Ways.wayOf('miracast', 'miracast:pc', 'mice'), 'mice');
    assert.equal(Ways.wayOf('airplay', 'airplay:a28c'), 'airplay');
    assert.equal(Ways.wayOf(undefined, 'dlna:5f1c'), 'dlna');
    assert.equal(Ways.wayOf(undefined, '3f0c2a8e'), 'luch');
    assert.equal(Ways.wayOf('roku', 'roku:1'), null);
});

test('badges say what the way can, and only Luch is fast', () => {
    assert.deepEqual(Ways.badgesOf('luch', shared.ways.luch.can), ['fast', 'mirror', 'media']);
    // luchd's web receiver shows the screen and plays its sound, no files.
    assert.deepEqual(Ways.badgesOf('browser', shared.ways.browser.can), ['mirror']);
    assert.deepEqual(Ways.badgesOf('cast', ['media', 'photo', 'rate']), ['media']);
    assert.deepEqual(Ways.badgesOf('cast', ['mirror', 'media']), ['mirror', 'media']);
    assert.deepEqual(Ways.badgesOf('miracast', ['mirror']), ['mirror']);
    assert.deepEqual(Ways.badgesOf('airplay', ['audio', 'volume']), ['audio']);
    assert.deepEqual(Ways.badgesOf('airplay', ['audio', 'volume'], false), ['audio', 'speaker']);
});

test('a row shows the way luchd picked, every way with its line, the automatic one first', () => {
    const v = Ways.rowView('cast:1c4f', castAndDlna, undefined, 'en');
    assert.equal(v.way, 'cast');
    assert.equal(v.id, 'cast:1c4f');
    assert.equal(v.forced, false);
    assert.deepEqual(v.badges, ['media']);
    assert.deepEqual(v.ways.map(x => [x.way, x.auto, x.chosen]), [['cast', true, true], ['dlna', false, false]]);
    // Cast without Cast Streaming cannot show the screen: its line says what it does instead.
    assert.equal(v.ways[0].line, shared.ways.cast.line_no_mirror.en);
    // DLNA as an older luchd gives it, without the screen: its line says what it does instead.
    assert.equal(v.ways[1].line, shared.ways.dlna.line_no_mirror.en);
    assert.equal(Ways.castOptions(v), '');
    assert.deepEqual(Ways.missing(v, Ways.words('en')), ['Google Cast cannot show this screen']);
});

test('a way picked by hand is the one used, and Cast is told so', () => {
    const v = Ways.rowView('cast:1c4f', castAndDlna, 'dlna', 'ru');
    assert.equal(v.way, 'dlna');
    assert.equal(v.id, 'dlna:5f1c');
    assert.equal(v.forced, true);
    assert.deepEqual(v.ways.map(x => x.chosen), [false, true]);
    assert.equal(v.name, 'DLNA');
    assert.match(v.line, /^Почти любой умный ТВ/);
    assert.equal(Ways.castOptions(v), '{"transport":"dlna"}');
    // A way the TV no longer has: back to the automatic one.
    assert.equal(Ways.rowView('cast:1c4f', castAndDlna, 'airplay', 'en').way, 'cast');
});

test('without Devices (an older luchd) the id tells the way', () => {
    const luch = Ways.rowView('3f0c2a8e-9d1b', undefined, undefined, 'en');
    assert.equal(luch.way, 'luch');
    assert.deepEqual(luch.badges, ['fast', 'mirror', 'media']);
    assert.deepEqual(Ways.missing(luch, Ways.words('en')), []);
    const dlna = Ways.rowView('dlna:5f1c', undefined, undefined, 'ru');
    assert.equal(dlna.way, 'dlna');
    assert.equal(dlna.ways.length, 1);
    // DLNA shows the screen too, seconds late: its line says so (the menu offers it only when luchd does).
    assert.deepEqual(Ways.missing(dlna, Ways.words('ru')), []);
    assert.match(dlna.line, /с задержкой в несколько секунд/);
    const roku = Ways.rowView('roku:1', {id: 'roku:1', kind: 'roku', can: ['media']}, undefined, 'en');
    assert.equal(roku.way, null);
    assert.equal(roku.name, 'roku');
    assert.deepEqual(Ways.missing(roku, Ways.words('en')), []);
});

test('the menu asks luchd for Devices, mirrors and casts over the way in use', () => {
    assert.match(ext, /<method name="Devices"><arg type="s" direction="out"\/><\/method>/);
    // Each way's own can: what an AirPlay device announces, else its kind's.
    assert.match(tv, /"can": w\.can, "control_ms": w\.kind\.control_ms\(\)/);
    assert.match(ext, /return this\._proxy\.MirrorAsync\(this\._view\(id\)\.id, source\);/);
    assert.match(ext, /CastAsync\(id, files, Ways\.castOptions\(view\)\)/);
    // Every row ends with its ways, Luch receivers and TVs without Luch alike.
    const loop = ext.slice(ext.indexOf('const view = this._view(id);'), ext.indexOf('// Receivers that are off'));
    assert.match(loop, /WaysMenu\.addWays\(row\.options, view, W, \(kind, keyboard\) => this\._pickWay\(id, kind, keyboard\)\);/);
    assert.doesNotMatch(loop, /continue;/, 'no row leaves before its ways');
});

test('the Shell side uses only what ways.js has, and loads icons that exist', () => {
    const menu = readFileSync(new URL('waysMenu.js', here), 'utf8');
    for (const src of [menu, ext]) {
        for (const [, name] of src.matchAll(/\bWays\.(\w+)/g))
            assert.ok(name in Ways, name);
    }
    for (const [, name] of ext.matchAll(/\bWaysMenu\.(\w+)/g))
        assert.match(menu, new RegExp(`export function ${name}\\(`), name);
    assert.match(menu, /`\$\{path\}\/icons`/);
    assert.match(ext, /WaysMenu\.init\(this\.path\);/);
});
