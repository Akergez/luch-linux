// The ways luchd reaches a TV, shown as an icon and one line each (assets/transports/ in this repository).
// No Shell imports: the tests load it in node. The words are a copy of assets/transports/ways.json, which a test
// keeps equal.
// SPDX-License-Identifier: GPL-3.0-or-later

/** The words of ways.json, as is. */
export const WAYS = {
    "ways": {
        "luch": {
            "name": {
                "en": "Luch",
                "ru": "Луч",
                "uk": "Luch"
            },
            "line": {
                "en": "Luch on the TV: the lowest delay (~20–40 ms), everything works",
                "ru": "Луч на ТВ: самая малая задержка (~20–40 мс), работает всё",
                "uk": "Luch на ТБ: найменша затримка (~20–40 мс), працює все"
            },
            "screen_ms": [
                20,
                40
            ],
            "can": [
                "mirror",
                "media",
                "photo",
                "doc",
                "apps",
                "volume",
                "subs",
                "rate",
                "audio"
            ],
            "color": "#E8772E"
        },
        "cast": {
            "name": {
                "en": "Google Cast",
                "ru": "Google Cast",
                "uk": "Google Cast"
            },
            "line": {
                "en": "Chromecast, Google TV: screen ~150 ms, videos in full quality",
                "ru": "Chromecast, Google TV: экран ~150 мс, видео в полном качестве",
                "uk": "Chromecast, Google TV: екран ~150 мс, відео в повній якості"
            },
            "line_no_mirror": {
                "en": "Chromecast, Google TV: videos and photos in full quality, ~2 s to start",
                "ru": "Chromecast, Google TV: видео и фото в полном качестве, старт ~2 с",
                "uk": "Chromecast, Google TV: відео й фото в повній якості, запуск ~2 с"
            },
            "screen_ms": [
                150,
                250
            ],
            "can": [
                "mirror",
                "media",
                "photo",
                "doc",
                "volume",
                "subs",
                "rate",
                "audio"
            ],
            "color": "#2F6FDB"
        },
        "miracast": {
            "name": {
                "en": "Miracast",
                "ru": "Miracast",
                "uk": "Miracast"
            },
            "line": {
                "en": "Most Samsung, LG, Sony TVs: screen ~100–250 ms, no app needed; Wi-Fi pauses while it shows",
                "ru": "Большинство ТВ Samsung, LG, Sony: экран ~100–250 мс без приложения; Wi-Fi на время показа занят",
                "uk": "Більшість ТБ Samsung, LG, Sony: екран ~100–250 мс, застосунок не потрібен; Wi-Fi на час показу зайнятий"
            },
            "screen_ms": [
                100,
                250
            ],
            "can": [
                "mirror"
            ],
            "color": "#1F9468"
        },
        "mice": {
            "name": {
                "en": "Miracast over the network",
                "ru": "Miracast по сети",
                "uk": "Miracast через мережу"
            },
            "line": {
                "en": "Windows PCs, Surface Hub, Microsoft adapters: screen ~100–250 ms, Wi-Fi stays connected",
                "ru": "Компьютеры с Windows, Surface Hub, адаптеры Microsoft: экран ~100–250 мс, Wi-Fi не прерывается",
                "uk": "Комп’ютери з Windows, Surface Hub, адаптери Microsoft: екран ~100–250 мс, Wi-Fi не переривається"
            },
            "screen_ms": [
                100,
                250
            ],
            "can": [
                "mirror"
            ],
            "color": "#178A94"
        },
        "airplay": {
            "name": {
                "en": "AirPlay",
                "ru": "AirPlay",
                "uk": "AirPlay"
            },
            "line": {
                "en": "Apple TV, many Samsung/LG/Roku TVs: screen ~250 ms, videos",
                "ru": "Apple TV, многие ТВ Samsung/LG/Roku: экран ~250 мс, видео",
                "uk": "Apple TV, багато ТБ Samsung/LG/Roku: екран ~250 мс, відео"
            },
            "line_no_mirror": {
                "en": "HomePod, AirPlay speakers, TVs with AirPlay 1: this computer's sound",
                "ru": "HomePod, колонки AirPlay, ТВ с AirPlay 1: звук этого компьютера",
                "uk": "HomePod, колонки AirPlay, ТБ з AirPlay 1: звук цього комп’ютера"
            },
            "screen_ms": [
                250,
                300
            ],
            "can": [
                "mirror",
                "media",
                "photo",
                "doc",
                "audio",
                "volume",
                "rate"
            ],
            "color": "#5E6472"
        },
        "browser": {
            "name": {
                "en": "TV browser",
                "ru": "Браузер ТВ",
                "uk": "Браузер ТБ"
            },
            "line": {
                "en": "The TV's own browser opens Luch's page: screen ~150–400 ms, nothing to install",
                "ru": "Браузер самого ТВ открывает страницу Луча: экран ~150–400 мс, ничего не ставить",
                "uk": "Браузер самого ТБ відкриває сторінку Luch: екран ~150–400 мс, нічого встановлювати не треба"
            },
            "screen_ms": [
                150,
                400
            ],
            "can": [
                "mirror",
                "audio"
            ],
            "color": "#7A55CF"
        },
        "dlna": {
            "name": {
                "en": "DLNA",
                "ru": "DLNA",
                "uk": "DLNA"
            },
            "line": {
                "en": "Almost any smart TV and many speakers: videos, photos and this computer's sound; the screen too, but several seconds late (a last resort)",
                "ru": "Почти любой умный ТВ и многие колонки: видео, фото и звук этого компьютера; экран тоже, но с задержкой в несколько секунд (крайний случай)",
                "uk": "Майже будь-який смарт-ТБ і багато колонок: відео, фото та звук цього комп’ютера; екран теж, але із затримкою в кілька секунд (на крайній випадок)"
            },
            "line_no_mirror": {
                "en": "Almost any smart TV and many speakers: videos, photos and this computer's sound; seconds late",
                "ru": "Почти любой умный ТВ и многие колонки: видео, фото и звук этого компьютера; с опозданием в секунды",
                "uk": "Майже будь-який смарт-ТБ і багато колонок: відео, фото та звук цього комп’ютера; із затримкою в кілька секунд"
            },
            "screen_ms": [
                2000,
                5000
            ],
            "can": [
                "mirror",
                "media",
                "photo",
                "doc",
                "volume",
                "subs",
                "audio"
            ],
            "color": "#A0662B"
        }
    },
    "badges": {
        "fast": {
            "name": {
                "en": "Low delay",
                "ru": "Малая задержка",
                "uk": "Мала затримка"
            },
            "hint": {
                "en": "Fit for games, a mouse and a pen",
                "ru": "Годится для игр, мыши и пера",
                "uk": "Годиться для ігор, миші та пера"
            },
            "color": "#E0A100"
        },
        "mirror": {
            "name": {
                "en": "Shows the screen",
                "ru": "Показ экрана",
                "uk": "Показ екрана"
            },
            "hint": {
                "en": "This computer's screen or a window on the TV",
                "ru": "Экран или окно этого компьютера на ТВ",
                "uk": "Екран або вікно цього комп’ютера на ТБ"
            },
            "color": "#3A7BD5"
        },
        "media": {
            "name": {
                "en": "Plays videos",
                "ru": "Видео и фото",
                "uk": "Відео та фото"
            },
            "hint": {
                "en": "The TV plays a file or a link itself, in full quality",
                "ru": "ТВ сам играет файл или ссылку в полном качестве",
                "uk": "ТБ сам відтворює файл або посилання в повній якості"
            },
            "color": "#2E9E5B"
        },
        "audio": {
            "name": {
                "en": "Sound only",
                "ru": "Только звук",
                "uk": "Тільки звук"
            },
            "hint": {
                "en": "This computer's sound, the TV as a speaker",
                "ru": "Звук этого компьютера, ТВ как колонка",
                "uk": "Звук цього комп’ютера, ТБ як колонка"
            },
            "color": "#B1457E"
        },
        "speaker": {
            "name": {
                "en": "Speaker",
                "ru": "Колонка",
                "uk": "Колонка"
            },
            "hint": {
                "en": "No screen: sound only",
                "ru": "Без экрана: только звук",
                "uk": "Без екрана: тільки звук"
            },
            "color": "#8A5AB5"
        }
    },
    "words": {
        "auto": {
            "en": "automatic",
            "ru": "автоматически",
            "uk": "автоматично"
        },
        "auto_hint": {
            "en": "Luch picks the best way by itself",
            "ru": "Луч сам выбирает лучший способ",
            "uk": "Luch сам вибирає найкращий спосіб"
        },
        "other_ways": {
            "en": "Other ways…",
            "ru": "Другие способы…",
            "uk": "Інші способи…"
        },
        "ways": {
            "en": "How to reach it",
            "ru": "Как подключаться",
            "uk": "Як підключатися"
        },
        "via": {
            "en": "via {way}",
            "ru": "через {way}",
            "uk": "через {way}"
        }
    },
    "greyed": {
        "mirror": {
            "en": "{way} cannot show this screen",
            "ru": "Через {way} экран не показать",
            "uk": "{way} не може показати цей екран"
        },
        "media": {
            "en": "{way} plays no files",
            "ru": "Через {way} файлы не играют",
            "uk": "{way} не відтворює файли"
        },
        "doc": {
            "en": "Documents and presentations need Luch on the TV",
            "ru": "Документам и презентациям нужен Луч на ТВ",
            "uk": "Для документів і презентацій потрібен Luch на ТБ"
        },
        "apps": {
            "en": "The TV's apps need Luch on the TV",
            "ru": "Приложениям ТВ нужен Луч на ТВ",
            "uk": "Для застосунків ТБ потрібен Luch на ТБ"
        },
        "audio": {
            "en": "{way} takes no sound alone",
            "ru": "Через {way} отдельно звук не передать",
            "uk": "{way} не передає звук окремо"
        },
        "sleep": {
            "en": "Only Luch can turn the TV off",
            "ru": "Выключить ТВ может только Луч",
            "uk": "Вимкнути ТБ може лише Luch"
        },
        "rate": {
            "en": "{way} plays at one speed",
            "ru": "Через {way} скорость не меняется",
            "uk": "{way} не змінює швидкість відтворення"
        }
    }
}
;

/** Ways from best to worst: the order of ways.json, as luchd ranks them. */
export const ORDER = Object.keys(WAYS.ways);

/** A way whose screen shows within this many milliseconds earns the "fast" badge: fit for games and a pen. */
const FAST_MS = 50;

/**
 * The way a row or a transport is, from luchd's kind and id: a browser running the web receiver has a "web-" id,
 * Miracast over the network says so in `via` or its id. Null for a kind this extension does not know yet.
 */
export function wayOf(kind, id = '', via = '') {
    if (id.startsWith('web-'))
        return 'browser';
    if (kind === 'miracast' && (via === 'mice' || id.startsWith('mice:')))
        return 'mice';
    if (kind in WAYS.ways)
        return kind;
    const prefix = id.split(':', 1)[0];
    return id.includes(':') && prefix in WAYS.ways ? prefix : (kind ? null : 'luch');
}

/** What a transport can: what luchd says, else what its way can in general. */
function canOf(t, way) {
    return Array.isArray(t.can) ? t.can : WAYS.ways[way]?.can ?? [];
}

/** The badges of a way, in a fixed order: low delay, the screen, videos, sound only, a speaker. */
export function badgesOf(way, can, screen = true) {
    const out = [];
    if ((WAYS.ways[way]?.screen_ms?.[1] ?? Infinity) <= FAST_MS)
        out.push('fast');
    if (can.includes('mirror'))
        out.push('mirror');
    if (can.includes('media') || can.includes('photo'))
        out.push('media');
    if (can.includes('audio') && !can.includes('mirror') && !can.includes('media'))
        out.push('audio');
    if (screen === false)
        out.push('speaker');
    return out;
}

/**
 * The language of the words: the first of Ukrainian or Russian among the person's languages
 * (`GLib.get_language_names()`), else English.
 */
export function langOf(names) {
    return names.map(l => l.slice(0, 2)).find(l => l === 'uk' || l === 'ru') ?? 'en';
}

/**
 * The words in one language ('en', 'ru', 'uk'): a way's name and line, a badge's name, the rest, with {way} filled
 * in.
 */
export function words(lang) {
    const pick = entry => entry?.[lang] ?? entry?.en ?? '';
    const name = way => pick(WAYS.ways[way]?.name) || way;
    return {
        name,
        line: (way, can) => {
            const w = WAYS.ways[way];
            if (!w)
                return '';
            return pick(!can.includes('mirror') && w.line_no_mirror ? w.line_no_mirror : w.line);
        },
        badge: b => pick(WAYS.badges[b]?.name),
        badgeHint: b => pick(WAYS.badges[b]?.hint),
        greyed: (what, way) => pick(WAYS.greyed[what]).replace('{way}', name(way)),
        auto: pick(WAYS.words.auto),
        autoHint: pick(WAYS.words.auto_hint),
        otherWays: pick(WAYS.words.other_ways),
        ways: pick(WAYS.words.ways),
        via: way => pick(WAYS.words.via).replace('{way}', name(way)),
    };
}

/** The icon's file name (in icons/) of a way or a badge. */
export function iconName(what, isBadge = false) {
    return `${isBadge ? 'badge' : 'way'}-${what}-symbolic.svg`;
}

/**
 * What the menu shows of a row: the way that will be used and its badges, and every way to that TV with its line,
 * the automatic one (luchd's first) and the one in use (`forced`, a kind picked by hand, or the automatic) marked.
 * `device` is the row as luchd's Devices gives it; a luchd without Devices gives nothing, then the id tells.
 */
export function rowView(id, device, forced, lang) {
    const w = words(lang);
    const d = device ?? {id, kind: id.includes(':') ? id.split(':', 1)[0] : 'luch'};
    const transports = Array.isArray(d.transports) && d.transports.length > 0
        ? d.transports : [{kind: d.kind, id: d.id ?? id, can: d.can, control_ms: d.control_ms}];
    const ways = transports.map((t, i) => {
        const way = wayOf(t.kind, t.id ?? '', t.via ?? '');
        const can = canOf(t, way);
        return {
            way, kind: t.kind, id: t.id ?? id, auto: i === 0, can,
            name: way ? w.name(way) : t.kind, line: way ? w.line(way, can) : '',
            badges: badgesOf(way, can, d.screen),
        };
    });
    const chosen = ways.find(x => x.kind === forced) ?? ways[0];
    for (const x of ways)
        x.chosen = x === chosen;
    return {way: chosen.way, kind: chosen.kind, id: chosen.id, can: chosen.can, badges: chosen.badges,
        forced: !chosen.auto, name: chosen.name, line: chosen.line, ways};
}

/** What the way in use cannot do that a person may look for, each with why: the screen, then files. */
export function missing(view, w) {
    if (!view.way)
        return [];
    const out = [];
    if (!view.can.includes('mirror'))
        out.push(w.greyed('mirror', view.way));
    if (!view.can.includes('media') && !view.can.includes('photo'))
        out.push(w.greyed('media', view.way));
    return out;
}

/**
 * The way to a TV as one line of buttons, null when there is no choice: the line's caption and name for a screen
 * reader (the way in use), and each way with its name, its hint (its words and, for the one in use, what it cannot
 * do) and what picking it gives `pick` (null: luchd's automatic one).
 */
export function choice(view, w) {
    if (view.ways.length < 2)
        return null;
    const items = view.ways.map(x => {
        const name = x.auto ? `${x.name} \u00b7 ${w.auto}` : x.name;
        const cannot = x.chosen ? missing(view, w) : [];
        return {way: x.way, kind: x.kind, pick: x.auto ? null : x.kind, chosen: x.chosen, name,
            hint: [name, x.line, ...cannot].filter(Boolean).join('\n')};
    });
    return {label: `${w.ways}: ${view.name}`, items};
}

/** The options of a Cast to a row: the way picked by hand, if any. */
export function castOptions(view) {
    return view.forced ? JSON.stringify({transport: view.kind}) : '';
}
