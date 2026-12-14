// GNOME Shell 50 has no `vertical` on St.BoxLayout: a box made with it throws, and the dialog it is in never opens
// ("Луч: не получилось / No property vertical on StBoxLayout"). Every vertical box goes through box.js's vbox().
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync, readdirSync} from 'node:fs';

const dir = new URL('../luch@toxblh.github.io/', import.meta.url);

test('no box is made vertical by the property GNOME 50 removed', () => {
    for (const f of readdirSync(dir).filter(n => n.endsWith('.js') && n !== 'box.js')) {
        const src = readFileSync(new URL(f, dir), 'utf8');
        assert.doesNotMatch(src, /\bvertical\s*[:=]/, `${f} sets vertical`);
    }
});

test('vbox sets orientation where the shell has it, vertical only where it does not', () => {
    const src = readFileSync(new URL('box.js', dir), 'utf8');
    assert.match(src, /'orientation' in box/);
    assert.match(src, /Clutter\.Orientation\.VERTICAL/);
});
