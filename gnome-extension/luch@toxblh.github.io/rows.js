// A TV's row in the menu, decided without GNOME: what a click on it does, and the ways of showing it offers under its
// arrow (the one a click uses marked). Kept apart so the choices are tested by node (tests/rows.test.mjs).
// SPDX-License-Identifier: GPL-3.0-or-later

/**
 * The ways of showing a TV offers, in the order of its menu. `tv`: what extension.js knows of the row, with what this
 * computer has: `monitors` (how many; another one only with two or more) and `screencast` (screencastTypes(): one
 * window and a second screen only where the desktop's screen sharing has them; null or missing hides nothing).
 */
export function sources(tv) {
    const here = s => (s !== 'monitor' || !(tv.monitors < 2)) &&
        (s !== 'window' || tv.screencast?.window !== false) && (s !== 'virtual' || tv.screencast?.virtual !== false);
    return offered(tv).filter(here);
}

function offered(tv) {
    // A speaker (AirPlay, a Cast speaker or group, a DLNA renderer of sound alone) takes this computer's sound only.
    if (tv.screen === false)
        return ['audio'];
    if (tv.airplay)
        return ['fast', 'monitor', 'window', 'audio'];
    // A TV that shows no screen may still play this computer's sound (DLNA, as a live stream).
    if (!tv.canMirror)
        return tv.canAudio ? ['audio'] : [];
    const all = ['fast', 'monitor', 'window', 'virtual'];
    return tv.miracast ? all : [...all, 'audio'];
}

/**
 * Whether a row's options show its ways of showing as a line of buttons: not while it shows or may join a group,
 * and one way alone only when a click opens the options for it (else the click takes it).
 */
export function showsModes(tv) {
    if (tv.mirroring || tv.groupCandidate)
        return false;
    return sources(tv).length > 1 || click(tv, undefined).do === 'open';
}

/** What the desktop's screen sharing can share (the portal's AvailableSourceTypes bits), null when not known. */
export function screencastTypes(bits) {
    if (!Number.isInteger(bits))
        return null;
    return {monitor: (bits & 1) !== 0, window: (bits & 2) !== 0, virtual: (bits & 4) !== 0};
}

/**
 * What a row offers to send (`device`: Devices' entry): a file to a TV that plays them (not a Miracast sink, not a
 * speaker of this computer's sound alone), a presentation to a Luch receiver or a TV whose way says "doc"; never a
 * presentation to a speaker.
 */
export function actions(id, device) {
    const can = device?.can;
    const out = [];
    if (!/^miracast:/.test(id) && (!Array.isArray(can) || ['media', 'photo', 'doc'].some(c => can.includes(c))))
        out.push('file');
    if (device?.screen !== false && (!isTv(id) || (Array.isArray(can) && can.includes('doc'))))
        out.push('present');
    return out;
}

/** The TV's own actions: take a file off its screen while one is there; turn a Luch receiver off, disconnect it. */
export function tools(id, connected) {
    const out = connected ? ['stopCast'] : [];
    if (!isTv(id))
        out.push('turnOff');
    if (!isTv(id) && connected)
        out.push('disconnect');
    return out;
}

/** The row's second line, under the TV's name: what it does now, its volume and battery, what it shows. */
export function subtitle(doing, device) {
    const text = v => (typeof v === 'string' ? v : '');
    return [doing, text(device?.levels?.text), text(device?.show?.text)].filter(Boolean).join(' \u00b7 ');
}

/** The way a click shows the screen: the one last picked for this TV while it still offers it, else its first. */
export function preferred(tv, picked) {
    const offered = sources(tv);
    return offered.includes(picked) ? picked : offered[0] ?? null;
}

/**
 * What a click on the row does: stop what it shows (or leave the group), join the group being shown, show the screen
 * the preferred way, or, with nothing to show the screen with (a TV for files only), open the row's options.
 */
export function click(tv, picked) {
    if (tv.mirroring)
        return tv.inGroup ? {do: 'leave'} : {do: 'stop'};
    if (tv.groupCandidate)
        return {do: 'join'};
    // A TV that shows no screen opens its options: its sound alone is there, never a click away by surprise.
    if (!tv.canMirror && tv.screen !== false && !tv.airplay)
        return {do: 'open'};
    const source = preferred(tv, picked);
    return source ? {do: 'mirror', source} : {do: 'open'};
}

/** The choices kept between sessions, from the file's text: id -> source; anything unreadable is no choice. */
export function parsePicked(text) {
    try {
        const o = JSON.parse(text);
        return new Map(Object.entries(o ?? {}).filter(([, v]) => typeof v === 'string'));
    } catch {
        return new Map();
    }
}

export function serializePicked(map) {
    return JSON.stringify(Object.fromEntries(map));
}

/**
 * The row's line: the TV, its model and what it does now, then its volume and battery as luchd's Devices says them
 * (`levels`, PROTOCOL.md 4e) once they are known, then what the TV shows, whoever shows it (`show`, 4o).
 */
export function label(name, model, doing, device) {
    const line = [name, model, doing].filter(Boolean).join(' · ');
    const text = v => (typeof v === 'string' ? v : '');
    const after = [text(device?.levels?.text), text(device?.show?.text)].filter(Boolean).join(' · ');
    return after ? `${line} — ${after}` : line;
}

// Not seek: no button names a position.
const DOS = ['play', 'pause', 'toggle', 'skip', 'next', 'prev', 'stop'];

/**
 * The controls of what the TV shows (PROTOCOL.md 4o), in luchd's order with its labels: {label, do, by}, `by` 0
 * but for skip. Only what ShowControl takes; nothing without a show.
 */
export function controls(device) {
    const buttons = Array.isArray(device?.show?.buttons) ? device.show.buttons : [];
    return buttons
        .filter(b => DOS.includes(b?.do) && typeof b.label === 'string' && b.label)
        .map(b => ({label: b.label, do: b.do, by: Number.isFinite(b.by) ? b.by : 0}));
}

/**
 * Where this computer's own show on the TV may move (PROTOCOL.md 4p, luchd's Devices `move`): {id, label, enabled},
 * in luchd's order with its words (a greyed-out one says why in its label). Nothing when nothing of ours plays there.
 */
export function moves(device, reasons = {}) {
    const items = Array.isArray(device?.move) ? device.move : [];
    return items
        .filter(m => typeof m?.id === 'string' && m.id && typeof m.label === 'string' && m.label)
        .map(m => ({id: m.id, label: translated(m, reasons), enabled: m.enabled === true}));
}

/** A greyed entry's label with its reason in the menu's language (`reasons`: luchd's words -> the person's). */
function translated(m, reasons) {
    const said = typeof m.reason === 'string' ? reasons[m.reason] : undefined;
    const suffix = ` \u2014 ${m.reason}`;
    if (!said || !m.label.endsWith(suffix))
        return m.label;
    return `${m.label.slice(0, -suffix.length)} \u2014 ${said}`;
}

/**
 * The rows in the menu's order: TVs first, then speakers (`isSpeaker(id)`: a row without a screen), each as luchd
 * gave them.
 */
export function speakersLast(rows, isSpeaker) {
    const tvs = rows.filter(r => !isSpeaker(r[0]));
    const speakers = rows.filter(r => isSpeaker(r[0]));
    return {tvs, speakers};
}

/** "Sound only" for a row whose sound plays seconds late (luchd's `sound_ms`): how late, rounded to a second. */
export function soundWords(base, soundMs, late) {
    if (typeof soundMs !== 'number' || soundMs < 1000)
        return base;
    return late(Math.round(soundMs / 1000));
}

/**
 * Whether the screen shows seconds late on this row, so that it says so wherever it is offered: over DLNA, as a
 * live video (luchd's `screen_ms` on the row, the way its screen takes; or a DLNA way picked by hand, `view`).
 */
export function slowScreen(view, device) {
    if (view?.forced)
        return view.kind === 'dlna';
    return typeof device?.screen_ms === 'number' && device.screen_ms >= 1000;
}

/** A TV without Luch: luchd's ids say the way. */
export function isTv(id) {
    return /^(cast|dlna|airplay|miracast):/.test(id);
}

/**
 * The TV a tap on the tile shows (`rows`: Receivers' tuples, `devices`: id -> Devices' entry): the last one shown
 * while it is listed, else the first Luch receiver, else a TV with Cast or AirPlay that mirrors (never DLNA, never a
 * speaker: it has no screen). Phosh's tile chooses the same (phosh-plugin/tests/tile-cases.json).
 */
export function tileTarget(rows, devices, lastId) {
    return rows.find(r => r[0] === lastId) ?? rows.find(r => !isTv(r[0])) ??
        rows.find(r => !/^dlna:/.test(r[0]) && devices.get(r[0])?.screen !== false) ?? null;
}

/** The tile's line: the TV shown, else what is happening (`note`), else the only TV's name or how many there are. */
export function tileLabel(rows, note, receivers) {
    const shown = rows.find(r => r[7]);
    if (shown)
        return shown[1];
    return note ?? (rows.length === 1 ? rows[0][1] : receivers(rows.length));
}
