// A vertical St.BoxLayout on every GNOME Shell the extension runs on: 48 gave the box `orientation` and 50 dropped
// `vertical` ("No property vertical on StBoxLayout", which stopped every dialog that had one), while 46 and 47 have
// only `vertical`.
import Clutter from 'gi://Clutter';
import St from 'gi://St';

export function vbox(params = {}) {
    const box = new St.BoxLayout(params);
    if ('orientation' in box)
        box.orientation = Clutter.Orientation.VERTICAL;
    else
        box.vertical = true;
    return box;
}
