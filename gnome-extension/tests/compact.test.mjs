// The compact menu: a row's ways of showing as one row of buttons (only those this computer and that TV have), its
// files and the TV's own actions as buttons, and the way to the TV as one line when there is more than one.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {sources, preferred, actions, tools, screencastTypes, subtitle} from '../luch@toxblh.github.io/rows.js';
import * as Ways from '../luch@toxblh.github.io/ways.js';

const here = new URL('../luch@toxblh.github.io/', import.meta.url);
const ext = readFileSync(new URL('extension.js', here), 'utf8');
const menu = readFileSync(new URL('waysMenu.js', here), 'utf8');
const luch = {canMirror: true};

test('another monitor is offered only with more than one monitor', () => {
    assert.deepEqual(sources({...luch, monitors: 1}), ['fast', 'window', 'virtual', 'audio']);
    assert.deepEqual(sources({...luch, monitors: 2}), ['fast', 'monitor', 'window', 'virtual', 'audio']);
    assert.deepEqual(sources({airplay: true, monitors: 1}), ['fast', 'window', 'audio']);
    // A monitor picked earlier, now unplugged: a click shows the screen.
    assert.equal(preferred({...luch, monitors: 1}, 'monitor'), 'fast');
});

test('one window and a second screen only where the desktop\'s screen sharing has them', () => {
    assert.deepEqual(screencastTypes(7), {monitor: true, window: true, virtual: true});
    assert.deepEqual(screencastTypes(3), {monitor: true, window: true, virtual: false});
    assert.equal(screencastTypes(undefined), null);
    assert.deepEqual(sources({...luch, screencast: screencastTypes(3)}), ['fast', 'monitor', 'window', 'audio']);
    assert.deepEqual(sources({...luch, screencast: screencastTypes(1)}), ['fast', 'monitor', 'audio']);
    // Not known yet (no portal answer): nothing hidden.
    assert.deepEqual(sources({...luch, screencast: null}), ['fast', 'monitor', 'window', 'virtual', 'audio']);
});

test('files and a presentation only where the TV plays them; none of them on a speaker', () => {
    assert.deepEqual(actions('3f0c2a8e', undefined), ['file', 'present']);
    assert.deepEqual(actions('cast:1', {can: ['media', 'photo', 'doc']}), ['file', 'present']);
    assert.deepEqual(actions('cast:1', {can: ['media', 'photo']}), ['file']);
    assert.deepEqual(actions('miracast:1', {can: ['mirror']}), []);
    assert.deepEqual(actions('cast:g', {can: ['audio'], screen: false}), []);
    // A speaker plays sound files, never a presentation.
    assert.deepEqual(actions('dlna:s', {can: ['media', 'doc'], screen: false}), ['file']);
});

test('the TV\'s own actions: taking a file off it, and for a Luch receiver turning it off and disconnecting', () => {
    assert.deepEqual(tools('3f0c2a8e', false), ['turnOff']);
    assert.deepEqual(tools('3f0c2a8e', true), ['stopCast', 'turnOff', 'disconnect']);
    assert.deepEqual(tools('cast:1', true), ['stopCast']);
    assert.deepEqual(tools('cast:1', false), []);
});

test('the row\'s second line is what it does now, its levels and its show; the name stands alone', () => {
    assert.equal(subtitle('', undefined), '');
    assert.equal(subtitle('mirroring', {levels: {text: '🔊 35%'}, show: {text: '▶ Film'}}), 'mirroring · 🔊 35% · ▶ Film');
    assert.equal(subtitle('', {levels: {text: '🔋 80%'}}), '🔋 80%');
});

test('the way to the TV is one line only when there is a choice, each way\'s words in its hint', () => {
    const w = Ways.words('ru');
    const one = Ways.rowView('dlna:5f1c', undefined, undefined, 'ru');
    assert.equal(Ways.choice(one, w), null);
    const both = Ways.rowView('cast:1c4f', {id: 'cast:1c4f', kind: 'cast', transports: [
        {kind: 'cast', id: 'cast:1c4f'}, {kind: 'dlna', id: 'dlna:5f1c', can: ['media', 'photo']}]}, 'dlna', 'ru');
    const c = Ways.choice(both, w);
    assert.equal(c.label, 'Как подключаться: DLNA');
    assert.deepEqual(c.items.map(i => [i.way, i.pick, i.chosen]), [['cast', null, false], ['dlna', 'dlna', true]]);
    assert.equal(c.items[0].name, 'Google Cast · автоматически');
    assert.match(c.items[0].hint, /^Google Cast · автоматически\nChromecast, Google TV: экран ~150 мс/);
    // What the way in use cannot do is said in its hint, not as lines of its own.
    assert.match(c.items[1].hint, /Через DLNA экран не показать/);
});

test('the Shell side draws the compact rows: buttons with names for screen readers, nothing it does not offer', () => {
    // A row is the name, its line and one button; no badges, no hint of the click's way in the line.
    assert.doesNotMatch(ext, /WaysMenu\.addBadges\(/);
    assert.doesNotMatch(ext, /row\.hint = /);
    // The ways of showing, the files and the TV's actions are rows of buttons, each with its name.
    assert.match(ext, /WaysMenu\.addButtons\(row\.options, /);
    assert.match(menu, /accessible_name: b\.name/);
    assert.match(menu, /toggle_mode: true/);
    // The ways of showing get what this computer has: its monitors and its desktop's screen sharing.
    assert.match(ext, /monitors: Main\.layoutManager\.monitors\.length, screencast: this\._screencast,/);
    assert.match(ext, /AvailableSourceTypes/);
    // The way in use decides whether the screen is offered at all.
    assert.match(ext, /canMirror: canMirror\(id, device\) && view\.can\.includes\('mirror'\), airplay: view\.kind === 'airplay'/);
    assert.match(ext, /for \(const a of Rows\.actions\(id, device\)\)/);
    assert.match(ext, /for \(const a of Rows\.tools\(id, connected\)\)/);
    // The extension's own look is in its stylesheet, for a light and a dark Shell alike.
    const css = readFileSync(new URL('stylesheet.css', here), 'utf8');
    assert.match(css, /\.luch-button:checked/);
});

test('one way of showing alone is no line of buttons, unless a click opens the options for it', async () => {
    const {showsModes} = await import('../luch@toxblh.github.io/rows.js');
    assert.equal(showsModes({canMirror: true, screen: false}), false, 'a speaker: a click plays it');
    assert.equal(showsModes({canMirror: false, canAudio: true}), true, 'a DLNA TV: its sound only under the arrow');
    assert.equal(showsModes(luch), true);
    assert.equal(showsModes({...luch, mirroring: true}), false, 'nothing to pick while it shows');
    assert.equal(showsModes({...luch, groupCandidate: true}), false);
});

test('the way in use, not the row\'s id, says AirPlay or Miracast; late sound is said on a row without buttons', () => {
    assert.match(ext, /airplay: view\.kind === 'airplay', miracast: view\.kind === 'miracast',/);
    // A speaker whose sound plays seconds late says so under its name.
    assert.match(ext, /const late = !Rows\.showsModes\(tv\) && what\.do === 'mirror' && what\.source === 'audio'/);
    // Focus goes back to the way picked only when it was picked from the keyboard.
    assert.match(ext, /_pickWay\(id, kind, keyboard\) \{\n\s+this\._refocus = keyboard \? id : null;/);
});
