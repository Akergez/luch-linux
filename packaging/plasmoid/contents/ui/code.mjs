// The code typed in the pairing dialog, decided without GNOME: how many digits it may have, what the field hints and
// what goes to luchd. A Luch receiver's code is six digits, a Miracast sink's PIN eight; an AirPlay TV's is as long as
// the TV makes it (luchd's `min_digits`..`max_digits`, 4 to 8: an Apple TV or an LG shows 4, GlitchTip 196), hinted at
// with `hint_digits` where luchd knows it. Never sent by itself at some length: on Connect or Enter only (a TV locks
// out after wrong tries). Tested by node (tests/code.test.mjs).
// SPDX-License-Identifier: GPL-3.0-or-later

/** {min, max, hint} for a pairing state of luchd's (`Pairing`, `PairChanged`); `T` gives the words. */
export function codeRule(state, T) {
    if (Number.isInteger(state?.min_digits) && Number.isInteger(state?.max_digits)) {
        const hint = Number.isInteger(state.hint_digits) ? T.codeDigits(state.hint_digits) : T.codeFromTv;
        return {min: state.min_digits, max: state.max_digits, hint};
    }
    const n = Number.isInteger(state?.digits) ? state.digits : 6;
    return {min: n, max: n, hint: n === 8 ? '1234 5678' : '123 456'};
}

/**
 * How many seconds the TV still refuses tries before it takes the code on its screen (luchd's `wait_s`: an LG in
 * HomeKit's backoff), 0 when it takes it now. The dialog counts it down and sends nothing until then.
 */
export function codeWait(state) {
    return Number.isInteger(state?.wait_s) && state.wait_s > 0 ? state.wait_s : 0;
}

/** The digits of what was typed (spaces and dashes between them dropped), or null when it cannot be the code. */
export function cleanCode(text, rule) {
    const digits = String(text ?? '').replace(/[\s-]/g, '');
    return /^[0-9]+$/.test(digits) && digits.length >= rule.min && digits.length <= rule.max ? digits : null;
}

/** Why what was typed cannot be the code, in `T`'s words ("4 to 8 digits", "Digits only"), or null when it can. */
export function codeProblem(text, rule, T) {
    if (cleanCode(text, rule) !== null)
        return null;
    if (!/^[0-9]*$/.test(String(text ?? '').replace(/[\s-]/g, '')))
        return T.codeOnlyDigits;
    return rule.min === rule.max ? T.codeDigits(rule.min) : T.codeRange(rule.min, rule.max);
}

/** What a pairing state asks to be typed here: 'code' (the TV shows it), 'password' (an AirPlay device's), or null. */
export function askedFor(state) {
    return state?.step === 'code' || state?.step === 'password' ? state.step : null;
}

/** An AirPlay device's password as typed, its spaces too (only a line's end taken off), or null when empty. */
export function cleanPassword(text) {
    const password = String(text ?? '').replace(/[\r\n]+$/, '');
    return password === '' ? null : password;
}

/**
 * luchd's refusal while a receiver waits for something typed here: its code ("… asks for pairing …"), or an AirPlay
 * device's password ("… asks for its AirPlay password[ again, …]: `luchctl pair <id> <password>`").
 */
export function asksForPairing(text) {
    return /asks for pairing|asks for its AirPlay password/.test(text);
}

/** Whose it is: the id in the refusal's `luchctl pair <id>` (a Miracast sink's own id under a TV's row). */
export function pairingId(text) {
    return /`luchctl pair ([^`\s]+)/.exec(text)?.[1] ?? null;
}
