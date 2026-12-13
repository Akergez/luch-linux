// The code typed in the pairing dialog: how many digits it may have, what the field hints, what goes to luchd.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {codeRule, cleanCode, codeProblem, askedFor, cleanPassword, asksForPairing, pairingId, codeWait}
    from '../luch@toxblh.github.io/code.js';

const T = {
    codeDigits: n => `${n} digits`, codeFromTv: 'Code from the TV',
    codeRange: (a, b) => `${a} to ${b} digits`, codeOnlyDigits: 'Digits only',
};
const airplay = {step: 'code', way: 'airplay', min_digits: 4, max_digits: 8};

test('an AirPlay TV\'s code is as long as the TV makes it: 4 and 6 go, 3 and 9 do not (GlitchTip 196)', () => {
    const rule = codeRule(airplay, T);
    assert.equal(cleanCode('1234', rule), '1234');
    assert.equal(cleanCode(' 12 34 ', rule), '1234');
    assert.equal(cleanCode('123-456', rule), '123456');
    assert.equal(cleanCode('1234 5678', rule), '12345678');
    for (const bad of ['', '123', '123456789', '12a4'])
        assert.equal(cleanCode(bad, rule), null, bad);
});

test('the hint says 4 digits where luchd knows the TV shows 4, else the code from the TV', () => {
    assert.equal(codeRule({...airplay, hint_digits: 4}, T).hint, '4 digits');
    assert.equal(codeRule(airplay, T).hint, 'Code from the TV');
});

test('a Luch receiver\'s code stays six digits, a Miracast sink\'s PIN eight', () => {
    const luch = codeRule({step: 'code', digits: 6}, T);
    assert.equal(cleanCode('123 456', luch), '123456');
    assert.equal(cleanCode('1234', luch), null);
    assert.equal(luch.hint, '123 456');
    const older = codeRule({step: 'code'}, T); // an older luchd
    assert.equal(cleanCode('123456', older), '123456');
    const pin = codeRule({step: 'code', digits: 8}, T);
    assert.equal(cleanCode('1234 5678', pin), '12345678');
    assert.equal(cleanCode('123456', pin), null);
    assert.equal(pin.hint, '1234 5678');
});

test('a code that cannot be the TV\'s says why under the field, one that can says nothing', () => {
    const rule = codeRule(airplay, T);
    for (const bad of ['', '123', '123456789'])
        assert.equal(codeProblem(bad, rule, T), '4 to 8 digits', bad);
    assert.equal(codeProblem('12a4', rule, T), 'Digits only');
    assert.equal(codeProblem('12 34', rule, T), null);
    const luch = codeRule({step: 'code', digits: 6}, T);
    assert.equal(codeProblem('1234', luch, T), '6 digits');
    assert.equal(codeProblem('123 456', luch, T), null);
});

test('an AirPlay device asking for its password gets a hidden field; its password goes as typed', () => {
    assert.equal(askedFor({step: 'password', way: 'airplay'}), 'password');
    assert.equal(askedFor({step: 'code', digits: 6}), 'code');
    for (const step of ['none', 'allow', 'paired', 'failed'])
        assert.equal(askedFor({step}), null, step);
    assert.equal(cleanPassword('open sesame 7\n'), 'open sesame 7', 'spaces are its own');
    assert.equal(cleanPassword(' pw '), ' pw ');
    assert.equal(cleanPassword(''), null);
    assert.equal(cleanPassword('\r\n'), null);
});

test('luchd\'s refusals that ask for something here: a code, or an AirPlay password, with whose it is', () => {
    const code = 'Living room TV asks for pairing: type the code it shows (`luchctl pair airplay:a28cc9004060`)';
    const password = 'Den asks for its AirPlay password: `luchctl pair airplay:a0b1c2d3e4f5 <password>`';
    const again = 'Den asks for its AirPlay password again, the one typed did not work: ' +
        '`luchctl pair airplay:a0b1c2d3e4f5 <password>`';
    for (const text of [code, password, again])
        assert.ok(asksForPairing(text), text);
    assert.ok(!asksForPairing('Den: it is busy playing for another device'));
    assert.equal(pairingId(code), 'airplay:a28cc9004060');
    assert.equal(pairingId(password), 'airplay:a0b1c2d3e4f5');
    assert.equal(pairingId(again), 'airplay:a0b1c2d3e4f5');
    assert.equal(pairingId('Kitchen asks for pairing: enter the code it shows (`luchctl pair 0b6f-tv`)'), '0b6f-tv');
});

test('an LG in HomeKit\'s backoff takes its code after luchd\'s wait_s: the dialog counts it down', () => {
    assert.equal(codeWait({...airplay, wait_s: 30}), 30);
    assert.equal(codeWait({...airplay, wait_s: 0}), 0);
    assert.equal(codeWait(airplay), 0);
    assert.equal(codeWait({step: 'code', digits: 6}), 0);
    assert.equal(codeWait(null), 0);
});

test('the KDE widget pairs with the same code', () => {
    const plasmoid = new URL('../../packaging/plasmoid/contents/ui/', import.meta.url);
    assert.equal(readFileSync(new URL('code.mjs', plasmoid), 'utf8'),
        readFileSync(new URL('../luch@toxblh.github.io/code.js', import.meta.url), 'utf8'));
    const qml = readFileSync(new URL('main.qml', plasmoid), 'utf8');
    assert.match(qml, /import "code.mjs" as Code/);
    // It talks to luchd itself, not through luchctl's printed words.
    assert.match(qml, /DBus\.SessionBus\.asyncCall/);
    assert.doesNotMatch(qml, /ctl \+ "(list|mirror|pair|stop|show)/);
});
