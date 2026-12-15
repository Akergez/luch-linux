// Luch — GNOME Shell quick setting for screen mirroring through luchd (D-Bus dev.luch.Luch1).
// SPDX-License-Identifier: GPL-3.0-or-later
import Gio from 'gi://Gio';
import GLib from 'gi://GLib';
import Clutter from 'gi://Clutter';
import GObject from 'gi://GObject';
import Pango from 'gi://Pango';
import St from 'gi://St';
import {vbox} from './box.js';

import * as Main from 'resource:///org/gnome/shell/ui/main.js';
import {CheckBox} from 'resource:///org/gnome/shell/ui/checkBox.js';
import * as ModalDialog from 'resource:///org/gnome/shell/ui/modalDialog.js';
import * as MessageTray from 'resource:///org/gnome/shell/ui/messageTray.js';
import * as PopupMenu from 'resource:///org/gnome/shell/ui/popupMenu.js';
import {Extension} from 'resource:///org/gnome/shell/extensions/extension.js';
import {QuickMenuToggle, SystemIndicator} from 'resource:///org/gnome/shell/ui/quickSettings.js';
import VirtualCursor from './cursor.js';
import QuietAsker from './quiet.js';
import Reporter from './report.js';
import {plainProblem} from './plain.js';
import {codeRule, cleanCode, codeProblem, askedFor, cleanPassword, asksForPairing, pairingId, codeWait}
    from './code.js';
import * as Group from './group.js';
import {chooseGroup} from './groupDialog.js';
import * as Receive from './receive.js';
import * as Update from './update.js';
import * as Ways from './ways.js';
import * as WaysMenu from './waysMenu.js';
import * as Rows from './rows.js';
import * as Miracast from './miracast.js';
import * as Icons from './icons.js';

const IFACE = `<node>
  <interface name="dev.luch.Luch1">
    <method name="Receivers"><arg type="a(sssssqbb)" direction="out"/></method>
    <method name="Refresh"/>
    <method name="RefreshLevels"/>
    <method name="Devices"><arg type="s" direction="out"/></method>
    <method name="Mirror"><arg name="id" type="s" direction="in"/><arg name="source" type="s" direction="in"/></method>
    <method name="StopMirror"><arg name="id" type="s" direction="in"/></method>
    <method name="Disconnect"><arg name="id" type="s" direction="in"/></method>
    <method name="Stats"><arg name="id" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="Known"><arg type="s" direction="out"/></method>
    <method name="Wake"><arg name="id" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="Sleep"><arg name="id" type="s" direction="in"/></method>
    <method name="Cast"><arg name="id" type="s" direction="in"/><arg name="items" type="as" direction="in"/><arg name="options" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="StopCast"><arg name="id" type="s" direction="in"/></method>
    <method name="ShowControl"><arg name="id" type="s" direction="in"/><arg name="what" type="s" direction="in"/><arg name="by" type="d" direction="in"/></method>
    <method name="MoveShow"><arg name="from" type="s" direction="in"/><arg name="to" type="s" direction="in"/></method>
    <method name="Find"><arg name="mode" type="s" direction="in"/></method>
    <method name="Picker"><arg name="open" type="b" direction="in"/></method>
    <method name="WifiDirect"><arg type="s" direction="out"/></method>
    <method name="Present"><arg name="id" type="s" direction="in"/><arg name="file" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="AnswerQuiet"><arg name="hide" type="b" direction="in"/></method>
    <method name="Pair"><arg name="id" type="s" direction="in"/><arg name="code" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="CancelPair"><arg name="id" type="s" direction="in"/><arg type="b" direction="out"/></method>
    <method name="Pairing"><arg name="id" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="Direct"><arg name="key" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="DirectOff"><arg type="s" direction="out"/></method>
    <method name="DirectStatus"><arg type="s" direction="out"/></method>
    <method name="DirectOffers"><arg type="s" direction="out"/></method>
    <method name="Report"><arg name="text" type="s" direction="in"/><arg name="keep_names" type="b" direction="in"/><arg type="s" direction="out"/></method>
    <method name="ReportWith"><arg name="text" type="s" direction="in"/><arg name="keep_names" type="b" direction="in"/><arg name="options" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="SendReport"><arg name="path" type="s" direction="in"/><arg type="s" direction="out"/></method>
    <method name="MirrorGroup"><arg name="ids" type="as" direction="in"/><arg name="roles" type="as" direction="in"/><arg name="source" type="s" direction="in"/><arg name="mode" type="s" direction="in"/></method>
    <method name="AddToGroup"><arg name="member" type="s" direction="in"/><arg name="id" type="s" direction="in"/><arg name="role" type="s" direction="in"/></method>
    <method name="RemoveFromGroup"><arg name="id" type="s" direction="in"/></method>
    <property name="WebUrl" type="s" access="read"/>
    <property name="Quiet" type="s" access="readwrite"/>
    <property name="DefaultAudioFormat" type="s" access="readwrite"/>
    <property name="DefaultMirrorMode" type="s" access="readwrite"/>
    <property name="WatchDevice" type="b" access="readwrite"/>
    <property name="LocalInStep" type="b" access="readwrite"/>
    <property name="Update" type="s" access="read"/>
    <property name="UpdateCheck" type="b" access="readwrite"/>
    <method name="CheckUpdate"><arg type="s" direction="out"/></method>
    <method name="InstallUpdate"><arg type="s" direction="out"/></method>
    <signal name="ReceiversChanged"/>
    <signal name="LevelsChanged"><arg name="id" type="s"/><arg name="levels" type="s"/></signal>
    <signal name="FindProgress"><arg name="status" type="s"/></signal>
    <signal name="PairChanged"><arg name="id" type="s"/><arg name="state" type="s"/></signal>
    <signal name="DirectChanged"><arg name="status" type="s"/></signal>
    <signal name="MirrorProgress"><arg name="id" type="s"/><arg name="state" type="s"/></signal>
    <signal name="QuietAsk"/>
    <signal name="OpenReport"><arg name="report" type="s"/><arg name="name" type="s"/></signal>
  </interface>
</node>`;
const LuchProxy = Gio.DBusProxy.makeProxyWrapper(IFACE);

let ICON = null; // Luch's tray mark at rest (icons/tray-idle-symbolic.svg), set in enable()
let ICONS_DIR = null; // the extension's icons/, set in enable()
const GICONS = new Map();

/** The Gio.Icon of one of Luch's icon ids (icons.js), from icons/. */
function gicon(id) {
    if (!GICONS.has(id))
        GICONS.set(id, Gio.icon_new_for_string(`${ICONS_DIR}/${Icons.fileOf(id)}`));
    return GICONS.get(id);
}

// ponytail: three tables instead of gettext; switch to gettext when the translations leave the code.
const LANG = Ways.langOf(GLib.get_language_names()); // 'en', 'ru' or 'uk'
const G = Group.words(LANG); // the words of showing on several TVs (group.js)
const U = Update.words(LANG); // the words of updating (update.js)
const W = Ways.words(LANG); // the words of the ways to a TV (ways.js)
const T = LANG === 'ru' ? {
    title: 'Луч',
    header: 'Показ экрана на ТВ',
    noDaemon: 'Служба Луча не запущена',
    startDaemon: 'Запустить службу Луча',
    searching: 'Ищу приёмники…',
    firstRun: 'Откройте Луч на телевизоре: телевизор появится здесь',
    fast: 'Показать экран',
    screenSlow: 'Экран (DLNA): задержка несколько секунд',
    monitor: 'Показать другой монитор…',
    window: 'Показать одно окно…',
    extend: 'Как второй экран',
    stop: 'Остановить показ',
    stopOn: name => `Остановить показ на ${name}`,
    mirroringNow: 'идёт показ',
    disconnect: 'Отключиться',
    receivers: n => n === 0 ? 'Приёмников нет' : `Приёмников: ${n}`,
    more: 'Ещё',
    web: 'Веб-приёмник: откройте этот адрес в браузере ТВ',
    webOpen: 'Открыть в браузере этого компьютера',
    turnOn: 'Включить…',
    waking: name => `Включаю ${name}…`,
    audio: 'Только звук (как колонка)',
    audioLate: n => `Играть звук этого компьютера (отстаёт примерно на ${n} с)`,
    speakers: 'Колонки',
    sendFile: 'Показать файл…',
    moveTo: 'Перенести на',
    moveReasons: {"does not play videos": "не играет видео", "cannot show this screen": "не может показать этот экран", "cannot play this sound": "не может играть этот звук"},
    stopCast: 'Убрать файл с экрана ТВ',
    turnOff: 'Выключить ТВ',
    chooseFiles: 'Что показать на ТВ',
    present: 'Показать презентацию…',
    choosePresentation: 'Презентация для показа (PDF, ODP, PPTX)',
    quiet: 'Не беспокоить при показе:',
    quietModes: {ask: 'Спросить при первом показе', on: 'Всегда', off: 'Никогда'},
    soundFormat: 'Формат звука:',
    soundFormats: {auto: 'Авто (как просит приёмник)', opus: 'Opus (сжатый)', pcm: 'PCM (без сжатия)'},
    mirrorMode: 'Повтор экрана на ТВ без Луча:',
    mirrorModes: {latency: 'Минимальная задержка', balance: 'Баланс', quality: 'Качество'},
    quietTitle: 'Скрыть уведомления на время показа?',
    quietBody: 'Их увидят все, кто смотрит на экран. Ответ запомнится до выхода из сеанса.',
    quietHide: 'Скрыть',
    quietKeep: 'Оставить',
    watchDevice: 'Следить за нагревом ТВ',
    receive: 'Принимать на этом компьютере',
    receiveFailed: 'Приём на этом компьютере не переключился',
    failed: name => `${name}: не получилось`,
    allowOnTv: name => `${name}: нажмите на ТВ «Разрешить»`,
    codeTitle: name => `Код с экрана ${name}`,
    codeHint: 'Введите цифры, которые сейчас показывает ТВ. Это нужно только в первый раз.',
    codeDigits: n => `Цифр: ${n}`,
    codeFromTv: 'Код с экрана ТВ',
    codeWait: n => `ТВ примет код через ${n} с`,
    codeRange: (a, b) => `Нужно от ${a} до ${b} цифр`,
    codeOnlyDigits: 'Только цифры',
    passwordTitle: name => `Пароль AirPlay для ${name}`,
    passwordHint: 'Введите пароль AirPlay, который задал владелец устройства. Это нужно только в первый раз.',
    password: 'Пароль',
    passwordWrong: 'Пароль не подошёл.',
    passwordSaved: name => `Пароль для ${name} сохранён`,
    pair: 'Подключить',
    cancel: 'Отмена',
    paired: name => `${name}: подключено, код больше не понадобится`,
    findHarder: 'Искать настойчивее (Bluetooth, звук, QR-код)',
    miracastSearch: 'Искать Miracast-экраны',
    miracastSearching: 'Ищу Miracast-экраны…',
    miracastHint: 'Откройте на ТВ «Screen Mirroring» (Miracast, «Дублирование экрана»)',
    maybeScreens: 'Возможно, экраны (Miracast не ответил)',
    rungs: {mdns: 'сеть (mDNS)', scan: 'все адреса сети', ble: 'Bluetooth',
        sound: 'звук ТВ через микрофон — на ТВ выберите «Сказать адрес звуком»', qr: 'QR-код ТВ через камеру',
        direct: 'ТВ, к которым можно подключиться напрямую', miracast: 'Miracast-ТВ по Wi-Fi Direct'},
    trying: what => `Ищу: ${what}…`,
    direct: 'Подключиться напрямую (Wi-Fi Direct)…',
    directTo: name => `Подключиться к ${name} напрямую (Wi-Fi Direct)…`,
    directTitle: name => name ? `Подключиться к ${name} напрямую?` : 'Подключиться напрямую к ТВ рядом?',
    directBody: net => (net ? `Этот компьютер отключится от «${net}» на время показа и потом вернётся.`
        : 'Wi-Fi этого компьютера подключится к сети ТВ на время показа.') +
        ' ТВ спросит разрешения на своём экране.',
    directGo: 'Подключиться',
    directOff: net => net ? `Отключиться от сети ТВ (вернуться в «${net}»)` : 'Отключиться от сети ТВ',
    directOn: name => `${name}: подключено напрямую`,
    directSteps: {looking: 'ищу ТВ рядом по Bluetooth', opening: 'открываю канал Bluetooth',
        pairing: 'сопряжение', asking: 'разрешите подключение на ТВ', joining: 'подключаюсь к сети ТВ',
        connecting: 'подключаюсь к ТВ'},
    directing: (name, step) => `Напрямую${name ? ` к ${name}` : ''}: ${step}…`,
    mirrorSteps: {switching: 'MICE не ответил, пробую Wi-Fi Direct…', preparing: 'Wi-Fi Direct на компьютере готовится…', looking: 'Ищу ТВ…', asking: 'Спрашиваю ТВ…', allow: 'Ждём «Разрешить» на ТВ',
        connecting: 'Подключаюсь…', retrying: 'Не вышло, пробую ещё раз…', restoring: 'Связь потеряна, восстанавливаю…'},
    report: 'Сообщить о проблеме…',
    reporting: 'Собираю отчёт…',
    reportWhat: 'Что случилось?',
    reportHint: 'Например: с HEVC картинка дёргается',
    reportHide: 'Скрыть адреса и имена',
    reportTitle: 'Сообщить о проблеме',
    reportBody: file => `${file} в папке «Загрузки». Ничего не отправлено: перетащите файл в чат или приложите к issue.`,
    reportShow: 'Показать файл',
    reportCopy: 'Скопировать описание',
    reportIssue: 'Открыть issue',
    reportSend: 'Отправить',
    reportSending: 'Отправляю отчёт разработчикам…',
    reportThanks: 'Спасибо за отзыв!',
    reportThanksNumber: n => `Номер отчёта: ${n}`,
    reportThanksLater: 'Он отправится сам, как только сервер станет доступен.',
    reportFilesNotSent: names => `Не ушли: ${names.join(', ')}. Пришлите их, если попросим.`,
    reportCannotSend: 'Эта сборка не умеет отправлять отчёты. Сохраните файл и пришлите его нам сами.',
    reportJoin: name => `ТВ «${name}» сообщает о проблеме: опишите её здесь`,
    reportAttach: 'Приложить файлы…',
    reportAttached: names => `Приложены: ${names.join(', ')}`,
    reportPick: 'Файлы к отчёту',
    reportNotSent: e => `Не отправлено: ${reason(e)}.`,
    close: 'Закрыть',
} : LANG === 'uk' ? {
    title: 'Luch',
    header: 'Показ екрана на ТБ',
    noDaemon: 'Служба Luch не запущена',
    startDaemon: 'Запустити службу Luch',
    searching: 'Шукаю приймачі…',
    firstRun: 'Відкрийте Luch на телевізорі: він з’явиться тут',
    fast: 'Показати екран',
    screenSlow: 'Екран (DLNA): затримка кілька секунд',
    monitor: 'Показати інший монітор…',
    window: 'Показати одне вікно…',
    extend: 'Як другий екран',
    stop: 'Зупинити показ',
    stopOn: name => `Зупинити показ на ${name}`,
    mirroringNow: 'іде показ',
    disconnect: 'Відключитися',
    receivers: n => n === 0 ? 'Приймачів немає' : `Приймачів: ${n}`,
    more: 'Ще',
    web: 'Веб-приймач: відкрийте цю адресу в браузері ТБ',
    webOpen: 'Відкрити в браузері цього комп’ютера',
    turnOn: 'Увімкнути…',
    waking: name => `Вмикаю ${name}…`,
    audio: 'Тільки звук (як колонка)',
    audioLate: n => `Відтворювати звук цього комп’ютера (відстає приблизно на ${n} с)`,
    speakers: 'Колонки',
    sendFile: 'Показати файл…',
    moveTo: 'Перенести на',
    moveReasons: {"does not play videos": "не відтворює відео", "cannot show this screen": "не може показати цей екран", "cannot play this sound": "не може відтворити цей звук"},
    stopCast: 'Прибрати файл з екрана ТБ',
    turnOff: 'Вимкнути ТБ',
    chooseFiles: 'Що показати на ТБ',
    present: 'Показати презентацію…',
    choosePresentation: 'Презентація для показу (PDF, ODP, PPTX)',
    quiet: 'Не турбувати під час показу:',
    quietModes: {ask: 'Запитати під час першого показу', on: 'Завжди', off: 'Ніколи'},
    soundFormat: 'Формат звуку:',
    soundFormats: {auto: 'Авто (як просить приймач)', opus: 'Opus (стиснений)', pcm: 'PCM (без стиснення)'},
    mirrorMode: 'Повтор екрана на ТВ без Луча:',
    mirrorModes: {latency: 'Мінімальна затримка', balance: 'Баланс', quality: 'Якість'},
    quietTitle: 'Приховати сповіщення на час показу?',
    quietBody: 'Їх побачать усі, хто дивиться на екран. Відповідь запам’ятається до виходу з сеансу.',
    quietHide: 'Приховати',
    quietKeep: 'Залишити',
    watchDevice: 'Стежити за нагрівом ТБ',
    receive: 'Приймати на цьому комп’ютері',
    receiveFailed: 'Приймання на цьому комп’ютері не перемкнулося',
    failed: name => `${name}: не вийшло`,
    allowOnTv: name => `${name}: натисніть на ТБ «Дозволити»`,
    codeTitle: name => `Код з екрана ${name}`,
    codeHint: 'Введіть цифри, які зараз показує ТБ. Це потрібно лише першого разу.',
    codeDigits: n => `Цифр: ${n}`,
    codeFromTv: 'Код з екрана ТБ',
    codeWait: n => `ТБ прийме код за ${n} с`,
    codeRange: (a, b) => `Потрібно від ${a} до ${b} цифр`,
    codeOnlyDigits: 'Лише цифри',
    passwordTitle: name => `Пароль AirPlay для ${name}`,
    passwordHint: 'Введіть пароль AirPlay, який задав власник пристрою. Це потрібно лише першого разу.',
    password: 'Пароль',
    passwordWrong: 'Пароль не підійшов.',
    passwordSaved: name => `Пароль для ${name} збережено`,
    pair: 'Підключити',
    cancel: 'Скасувати',
    paired: name => `${name}: підключено, код більше не знадобиться`,
    findHarder: 'Шукати наполегливіше (Bluetooth, звук, QR-код)',
    miracastSearch: 'Шукати Miracast-екрани',
    miracastSearching: 'Шукаю Miracast-екрани…',
    miracastHint: 'Відкрийте на ТБ «Screen Mirroring» (Miracast, «Дублювання екрана»)',
    maybeScreens: 'Можливо, екрани (Miracast не відповів)',
    rungs: {mdns: 'мережа (mDNS)', scan: 'усі адреси мережі', ble: 'Bluetooth',
        sound: 'звук ТБ через мікрофон — на ТБ виберіть «Сказати адресу звуком»', qr: 'QR-код ТБ через камеру',
        direct: 'ТБ, до яких можна підключитися напряму', miracast: 'Miracast-ТБ через Wi-Fi Direct'},
    trying: what => `Шукаю: ${what}…`,
    direct: 'Підключитися напряму (Wi-Fi Direct)…',
    directTo: name => `Підключитися до ${name} напряму (Wi-Fi Direct)…`,
    directTitle: name => name ? `Підключитися до ${name} напряму?` : 'Підключитися напряму до ТБ поруч?',
    directBody: net => (net ? `Цей комп’ютер відключиться від «${net}» на час показу й потім повернеться.`
        : 'Wi-Fi цього комп’ютера підключиться до мережі ТБ на час показу.') +
        ' ТБ попросить дозволу на своєму екрані.',
    directGo: 'Підключитися',
    directOff: net => net ? `Відключитися від мережі ТБ (повернутися до «${net}»)` : 'Відключитися від мережі ТБ',
    directOn: name => `${name}: підключено напряму`,
    directSteps: {looking: 'шукаю ТБ поруч через Bluetooth', opening: 'відкриваю канал Bluetooth',
        pairing: 'сполучення', asking: 'дозвольте підключення на ТБ', joining: 'підключаюся до мережі ТБ',
        connecting: 'підключаюся до ТБ'},
    directing: (name, step) => `Напряму${name ? ` до ${name}` : ''}: ${step}…`,
    mirrorSteps: {switching: 'MICE не відповів, пробую Wi-Fi Direct…', preparing: 'Wi-Fi Direct на комп’ютері готується…', looking: 'Шукаю ТБ…', asking: 'Запитую ТБ…', allow: 'Чекаю на «Дозволити» на ТБ',
        connecting: 'Підключаюся…', retrying: 'Не вийшло, пробую ще раз…', restoring: 'Зв’язок втрачено, відновлюю…'},
    report: 'Повідомити про проблему…',
    reporting: 'Збираю звіт…',
    reportWhat: 'Що сталося?',
    reportHint: 'Наприклад: з HEVC картинка смикається',
    reportHide: 'Приховати адреси й назви',
    reportTitle: 'Повідомити про проблему',
    reportBody: file => `${file} у теці «Завантаження». Нічого не надіслано: перетягніть файл у чат або додайте до issue.`,
    reportShow: 'Показати файл',
    reportCopy: 'Скопіювати опис',
    reportIssue: 'Відкрити issue',
    reportSend: 'Надіслати',
    reportSending: 'Надсилаю звіт розробникам…',
    reportThanks: 'Дякуємо за відгук!',
    reportThanksNumber: n => `Номер звіту: ${n}`,
    reportThanksLater: 'Він надішлеться сам, щойно сервер стане доступним.',
    reportFilesNotSent: names => `Не надіслано: ${names.join(', ')}. Надішліть їх, якщо попросимо.`,
    reportCannotSend: 'Ця збірка не вміє надсилати звіти. Збережіть файл і надішліть його нам самі.',
    reportJoin: name => `ТБ «${name}» повідомляє про проблему: опишіть її тут`,
    reportAttach: 'Додати файли…',
    reportAttached: names => `Додано: ${names.join(', ')}`,
    reportPick: 'Файли до звіту',
    reportNotSent: e => `Не надіслано: ${reason(e)}.`,
    close: 'Закрити',
} : {
    title: 'Luch',
    header: 'Show this screen on a TV',
    noDaemon: 'Luch\u2019s service is not running',
    startDaemon: 'Start Luch\u2019s service',
    searching: 'Searching for receivers…',
    firstRun: 'Open Luch on the TV: it shows up here',
    fast: 'Mirror the screen',
    screenSlow: 'Screen (DLNA): several seconds late',
    monitor: 'Mirror another monitor…',
    window: 'Show one window…',
    extend: 'As a second screen',
    stop: 'Stop mirroring',
    stopOn: name => `Stop mirroring to ${name}`,
    mirroringNow: 'mirroring',
    disconnect: 'Disconnect',
    receivers: n => n === 0 ? 'No receivers' : `${n} receiver${n === 1 ? '' : 's'}`,
    more: 'More',
    web: 'Web receiver: open this address in the TV\u2019s browser',
    webOpen: 'Open in this computer\u2019s browser',
    turnOn: 'Turn on…',
    waking: name => `Turning on ${name}…`,
    audio: 'Sound only (as a speaker)',
    audioLate: n => `Play this computer\u2019s sound (about ${n} s behind)`,
    speakers: 'Speakers',
    sendFile: 'Show a file…',
    moveTo: 'Move to',
    moveReasons: {},
    stopCast: 'Stop showing the file',
    turnOff: 'Turn the TV off',
    chooseFiles: 'What to show on the TV',
    present: 'Present…',
    choosePresentation: 'A presentation to show (PDF, ODP, PPTX)',
    quiet: 'Do not disturb while presenting:',
    quietModes: {ask: 'Ask the first time', on: 'Always', off: 'Never'},
    soundFormat: 'Sound format:',
    soundFormats: {auto: 'Auto (as the receiver asks)', opus: 'Opus (compressed)', pcm: 'PCM (uncompressed)'},
    mirrorMode: 'Mirroring to TVs without Luch:',
    mirrorModes: {latency: 'Least delay', balance: 'Balance', quality: 'Quality'},
    quietTitle: 'Hide notifications while presenting?',
    quietBody: 'Everyone looking at the screen would see them. The answer holds until you log out.',
    quietHide: 'Hide them',
    quietKeep: 'Keep them',
    watchDevice: 'Watch the TV\u2019s heat',
    receive: 'Receive on this computer',
    receiveFailed: 'Receiving on this computer did not switch',
    failed: name => `${name}: that did not work`,
    allowOnTv: name => `${name}: press Allow on the TV`,
    codeTitle: name => `The code on ${name}`,
    codeHint: 'Type the digits the TV shows now. This is needed only the first time.',
    codeDigits: n => `${n} digits`,
    codeFromTv: 'Code from the TV',
    codeWait: n => `The TV takes the code in ${n} s`,
    codeRange: (a, b) => `${a} to ${b} digits`,
    codeOnlyDigits: 'Digits only',
    passwordTitle: name => `The AirPlay password of ${name}`,
    passwordHint: 'Type the AirPlay password its owner set. This is needed only the first time.',
    password: 'Password',
    passwordWrong: 'That password did not work.',
    passwordSaved: name => `The password for ${name} is saved`,
    pair: 'Connect',
    cancel: 'Cancel',
    paired: name => `${name}: connected, no code next time`,
    findHarder: 'Search harder (Bluetooth, sound, QR code)',
    miracastSearch: 'Search Miracast screens',
    miracastSearching: 'Searching for Miracast screens…',
    miracastHint: 'Open Screen Mirroring (Miracast) on the TV',
    maybeScreens: 'Maybe screens (no Miracast answer yet)',
    rungs: {mdns: 'the network (mDNS)', scan: 'every address of the network', ble: 'Bluetooth',
        sound: 'the TV\u2019s sound through the microphone: on the TV, choose \u201cSay the address by sound\u201d',
        qr: 'the TV\u2019s QR code through the camera', direct: 'TVs that connect directly',
        miracast: 'Miracast TVs over Wi-Fi Direct'},
    trying: what => `Looking: ${what}…`,
    direct: 'Connect directly (Wi-Fi Direct)…',
    directTo: name => `Connect directly to ${name} (Wi-Fi Direct)…`,
    directTitle: name => name ? `Connect directly to ${name}?` : 'Connect directly to a TV nearby?',
    directBody: net => (net ? `This computer leaves \u201c${net}\u201d while showing, and comes back after.`
        : 'This computer\u2019s Wi-Fi joins the TV\u2019s network while showing.') +
        ' The TV asks on its screen first.',
    directGo: 'Connect',
    directOff: net => net ? `Leave the TV\u2019s network (back to \u201c${net}\u201d)` : 'Leave the TV\u2019s network',
    directOn: name => `${name}: connected directly`,
    directSteps: {looking: 'looking for TVs nearby over Bluetooth', opening: 'opening the Bluetooth channel',
        pairing: 'pairing', asking: 'allow the connection on the TV', joining: 'joining the TV\u2019s network',
        connecting: 'connecting to the TV'},
    directing: (name, step) => `Directly${name ? ` to ${name}` : ''}: ${step}…`,
    mirrorSteps: {switching: 'MICE didn\u2019t answer, trying Wi-Fi Direct\u2026', preparing: 'Wi-Fi Direct on this computer is getting ready\u2026', looking: 'Looking for the TV\u2026', asking: 'Asking the TV\u2026', allow: 'Waiting for Allow on the TV',
        connecting: 'Connecting\u2026', retrying: 'Trying again\u2026', restoring: 'The connection was lost: restoring\u2026'},
    report: 'Report a problem…',
    reporting: 'Collecting the report…',
    reportWhat: 'What happened?',
    reportHint: 'e.g. the picture stutters with HEVC',
    reportHide: 'Hide addresses and names',
    reportTitle: 'Report a problem',
    reportBody: file => `${file} is in Downloads. Nothing was sent: drag it into a chat or attach it to an issue.`,
    reportShow: 'Show the file',
    reportCopy: 'Copy description',
    reportIssue: 'Open an issue',
    reportSend: 'Send',
    reportSending: 'Sending the report to the developers…',
    reportThanks: 'Thanks for the feedback!',
    reportThanksNumber: n => `Report number: ${n}`,
    reportThanksLater: 'It will be sent by itself as soon as the server can be reached.',
    reportFilesNotSent: names => `These did not go: ${names.join(', ')}. Send them if we ask.`,
    reportCannotSend: "This build can't send reports. Save the file and send it to us yourself.",
    reportJoin: name => `The TV ${name} is reporting a problem: describe it here`,
    reportAttach: 'Attach files…',
    reportAttached: names => `Attached: ${names.join(', ')}`,
    reportPick: 'Files for the report',
    reportNotSent: e => `Not sent: ${reason(e)}.`,
    close: 'Close',
};

/** A D-Bus error's own message, without the "GDBus.Error:...: " prefix. */
function reason(e) {
    return String(e?.message ?? e).replace(/^GDBus\.Error:[^ ]+ /, '');
}

// The known receivers to offer to turn on, as [id, name]: off, with a way to wake them, and on the network this
// computer is on now (`here`; an older luchd does not say, and then every one is).
function asleepHere(json) {
    return JSON.parse(json)
        .filter(r => !r.online && r.here !== false && r.wake?.length > 0)
        .map(r => [r.id, r.name]);
}

/** What the discovery ladder is trying now (FindProgress JSON), for the menu; null when it is not running. */
function findLine(json, t) {
    let p;
    try {
        p = JSON.parse(json);
    } catch (e) {
        return null;
    }
    if (!p?.running)
        return null;
    const now = (p.rungs ?? []).filter(r => r.state === 'running').map(r => t.rungs[r.rung] ?? r.rung);
    return now.length > 0 ? t.trying(now.join(', ')) : null;
}

/** What a direct connection is doing (DirectChanged JSON), for the menu; null when it is not under way. */
function directLine(json, t) {
    let s;
    try {
        s = JSON.parse(json);
    } catch (e) {
        return null;
    }
    const step = t.directSteps[s?.step];
    return step ? t.directing(s.name ?? '', step) : null;
}

/** Where a show over Wi-Fi Direct stands (MirrorProgress JSON), in words; null once it shows or failed. */
function progressLine(json, t) {
    let s;
    try {
        s = JSON.parse(json);
    } catch (e) {
        return null;
    }
    return t.mirrorSteps[s?.step] ?? null;
}

/** A refusal in plain words with what to do (plain.js); nothing when the person cancelled it themselves. */
function tell(title, e) {
    const text = plainProblem(reason(e), LANG);
    if (text !== null)
        Main.notify(title, text);
}

// The code from the TV, typed in a small dialog: its digits, or null when cancelled. As many digits as the pairing
// state says (code.js: a Luch receiver's 6, a Miracast PIN's 8, an AirPlay TV's 4 to 8), sent on Connect or Enter
// only, never by itself at some length. `opened` gets the way to close it from outside (the pairing ended elsewhere:
// luchctl, another front-end, the TV, or luchd letting the question go), which answers null. An AirPlay device's
// password (state.step "password") is typed in a hidden field and goes as typed; `state.wrong` says the last one did
// not work.
function askCode(name, state, opened = () => {}) {
    const password = askedFor(state) === 'password';
    const rule = codeRule(state, T);
    const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
    const box = vbox({style: 'spacing: 12px; min-width: 320px;'});
    box.add_child(new St.Label({text: password ? T.passwordTitle(name) : T.codeTitle(name),
        style: 'font-weight: bold; font-size: 1.2em;'}));
    const hint = new St.Label({text: password ? T.passwordHint : T.codeHint});
    hint.clutter_text.line_wrap = true;
    box.add_child(hint);
    const entry = new St.Entry({can_focus: true, hint_text: password ? T.password : rule.hint,
        style: 'font-size: 1.6em;'});
    if (password)
        entry.clutter_text.set_password_char('\u25cf');
    box.add_child(entry);
    // Why what was typed cannot be sent, under the field until it is put right; a password refused is said at once.
    const problem = new St.Label({text: password && state.wrong ? T.passwordWrong : '',
        visible: Boolean(password && state.wrong), style: 'color: #e01b24;'});
    box.add_child(problem);
    // A TV in HomeKit's backoff (an LG after codes shown before) takes its code only after luchd's `wait_s`:
    // counted down here, and nothing is sent until then.
    let wait = password ? 0 : codeWait(state);
    const waiting = new St.Label({text: wait ? T.codeWait(wait) : '', visible: wait > 0});
    box.add_child(waiting);
    dialog.contentLayout.add_child(box);
    entry.clutter_text.connect('text-changed', () => problem.hide());
    return new Promise(resolve => {
        let answered = false;
        let tick = 0;
        if (wait) {
            tick = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
                wait -= 1;
                waiting.text = T.codeWait(wait);
                waiting.visible = wait > 0;
                if (wait > 0)
                    return GLib.SOURCE_CONTINUE;
                tick = 0;
                return GLib.SOURCE_REMOVE;
            });
        }
        const done = value => {
            if (answered)
                return;
            answered = true;
            if (tick)
                GLib.source_remove(tick);
            dialog.close();
            resolve(value);
        };
        // A code that cannot be the TV's (too short, too long, not digits) stays in the field to be put right.
        const send = () => {
            if (wait > 0)
                return;
            const code = password ? cleanPassword(entry.get_text()) : cleanCode(entry.get_text(), rule);
            if (code !== null) {
                done(code);
                return;
            }
            if (password)
                return;
            problem.text = codeProblem(entry.get_text(), rule, T);
            problem.show();
        };
        entry.clutter_text.connect('activate', send);
        dialog.connect('closed', () => done(null));
        dialog.setButtons([
            {label: T.cancel, action: () => done(null), key: Clutter.KEY_Escape},
            {label: T.pair, action: send, default: true},
        ]);
        dialog.open();
        global.stage.set_key_focus(entry);
        opened(() => done(null));
    });
}

/** A question with Cancel and `yes`; true when the person chose `yes`. */
function confirm(title, body, yes) {
    const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
    const box = vbox({style: 'spacing: 12px; max-width: 420px;'});
    box.add_child(new St.Label({text: title, style: 'font-weight: bold; font-size: 1.2em;'}));
    const text = new St.Label({text: body});
    text.clutter_text.line_wrap = true;
    box.add_child(text);
    dialog.contentLayout.add_child(box);
    return new Promise(resolve => {
        let answered = false;
        const done = value => {
            if (answered)
                return;
            answered = true;
            dialog.close();
            resolve(value);
        };
        dialog.connect('closed', () => done(false));
        dialog.setButtons([
            {label: T.cancel, action: () => done(false), key: Clutter.KEY_Escape},
            {label: yes, action: () => done(true), default: true},
        ]);
        dialog.open();
    });
}

/**
 * The report's short form: what happened, the files attached, and whether to hide addresses and names (on by default).
 * `join`: {report, name} of a TV's report it joins (the title says so); `before`: the form as it was before files
 * were picked. Resolves {text, hide, files, pick}: `pick` when Attach files was pressed (the form closes meanwhile,
 * as a file chooser cannot be used under a shell dialog), null when cancelled.
 */
function reportForm(join, before) {
    const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
    const box = vbox({style: 'spacing: 12px; min-width: 420px;'});
    const title = new St.Label({text: join ? T.reportJoin(join.name) : T.reportWhat,
        style: 'font-weight: bold; font-size: 1.2em;'});
    title.clutter_text.line_wrap = true;
    box.add_child(title);
    const entry = new St.Entry({can_focus: true, hint_text: T.reportHint, style: 'min-height: 5em;',
        text: before?.text ?? ''});
    entry.clutter_text.single_line_mode = false;
    entry.clutter_text.activatable = false;
    entry.clutter_text.line_wrap = true;
    box.add_child(entry);
    const files = before?.files ?? [];
    if (files.length) {
        const list = new St.Label({text: T.reportAttached(files.map(f => GLib.path_get_basename(f)))});
        list.clutter_text.line_wrap = true;
        box.add_child(list);
    }
    const hide = new CheckBox(T.reportHide);
    hide.checked = before?.hide ?? true;
    box.add_child(hide);
    dialog.contentLayout.add_child(box);
    return new Promise(resolve => {
        let answered = false;
        const done = value => {
            if (answered)
                return;
            answered = true;
            dialog.close();
            resolve(value);
        };
        const now = pick => ({text: entry.get_text(), hide: hide.checked, files, pick});
        dialog.connect('closed', () => done(null));
        dialog.setButtons([
            {label: T.cancel, action: () => done(null), key: Clutter.KEY_Escape},
            {label: T.reportAttach, action: () => done(now(true))},
            // The one way: everything is collected and sent (Reporter), the person's press being the consent.
            {label: T.reportSend, action: () => done(now(false)), default: true},
        ]);
        dialog.open();
        global.stage.set_key_focus(entry);
    });
}

/** The file chooser open now: its subscription and how it ends, so that disable() takes it away. */
let picking = null;

/** Ends the file chooser's wait: nothing picked, or (`gone`, the extension going) null, which ends the report too. */
function stopPicking(gone = true) {
    if (!picking)
        return;
    const {sub, resolve} = picking;
    picking = null;
    Gio.DBus.session.signal_unsubscribe(sub);
    resolve(gone ? null : []);
}

/** Files to attach, from the desktop's file chooser (xdg-desktop-portal FileChooser); none when cancelled. */
function pickFiles() {
    stopPicking(false);
    return new Promise(resolve => {
        const bus = Gio.DBus.session;
        const token = `luch${GLib.random_int()}`;
        const sender = bus.get_unique_name().replace(/^:/, '').replace(/\./g, '_');
        const listen = handle => bus.signal_subscribe('org.freedesktop.portal.Desktop',
            'org.freedesktop.portal.Request', 'Response', handle, null, Gio.DBusSignalFlags.NONE,
            (_c, _s, _p, _i, _n, params) => {
                if (!picking)
                    return;
                bus.signal_unsubscribe(picking.sub);
                picking = null;
                const [code, results] = params.deep_unpack();
                const uris = code === 0 && results.uris ? results.uris.deep_unpack() : [];
                resolve(uris.map(u => Gio.File.new_for_uri(u).get_path()).filter(p => p));
            });
        // Subscribed before asking, on the handle the portal will use (its documented way), so no answer is missed.
        picking = {sub: listen(`/org/freedesktop/portal/desktop/request/${sender}/${token}`), resolve};
        const options = {
            multiple: new GLib.Variant('b', true),
            handle_token: new GLib.Variant('s', token),
        };
        bus.call('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
            'org.freedesktop.portal.FileChooser', 'OpenFile', new GLib.Variant('(ssa{sv})', ['', T.reportPick, options]),
            null, Gio.DBusCallFlags.NONE, -1, null, (c, res) => {
                try {
                    const [handle] = c.call_finish(res).deep_unpack();
                    // An older portal answers on a handle of its own making.
                    if (picking && !handle.endsWith(`/${sender}/${token}`)) {
                        bus.signal_unsubscribe(picking.sub);
                        picking.sub = listen(handle);
                    }
                } catch (e) {
                    console.warn(`luch: file chooser: ${e.message}`);
                    stopPicking(false);
                }
            });
    });
}

/** SendReport waits for the uploads (PROTOCOL.md 6b), far past D-Bus's default of 25 s. */
const SEND_TIMEOUT_MS = 3 * 3600 * 1000;

/** The report's dialog open now, so that disable() closes it. */
let reportDialog = null;

/** Closes the report's dialog, if one is open; `gone`: the extension goes, and tells nothing of it after. */
function closeReport(gone = false) {
    if (reportDialog) {
        // ModalDialog says 'closed' only after its fade-out: what comes meanwhile is a notification already.
        reportDialog.luchClosed = true;
        reportDialog.luchGone = gone;
    }
    reportDialog?.close();
    reportDialog = null;
}

/**
 * After Send: `line` (sending, then the thanks; in a build that sends nothing, the file and its ways), with Close;
 * the other buttons leave the dialog open. Returns {say(text, actions)}: the line and the buttons replaced; once the
 * person closed it (or the extension went), what comes is a notification instead, so that the outcome is not lost.
 */
function reportDone(line, actions) {
    closeReport();
    const dialog = new ModalDialog.ModalDialog({destroyOnClose: true});
    dialog.luchClosed = false;
    reportDialog = dialog;
    dialog.connect('closed', () => {
        dialog.luchClosed = true;
        if (reportDialog === dialog)
            reportDialog = null;
    });
    const box = vbox({style: 'spacing: 12px; max-width: 480px;'});
    box.add_child(new St.Label({text: T.reportTitle, style: 'font-weight: bold; font-size: 1.2em;'}));
    const status = new St.Label({text: line});
    status.clutter_text.line_wrap = true;
    box.add_child(status);
    dialog.contentLayout.add_child(box);
    const buttons = list => dialog.setButtons([
        ...list.map(([label, fn]) => ({label, action: fn})),
        {label: T.close, action: () => {
            dialog.luchClosed = true;
            dialog.close();
        }, key: Clutter.KEY_Escape, default: true},
    ]);
    buttons(actions);
    dialog.open();
    return {
        say(text, list) {
            if (dialog.luchClosed) {
                if (!dialog.luchGone)
                    Main.notify(T.reportTitle, text);
                return;
            }
            status.text = text;
            buttons(list);
        },
    };
}

/** The file selected in the file manager (FileManager1, as Files and most others serve it), else its folder. */
function showFile(path) {
    const file = Gio.File.new_for_path(path);
    Gio.DBus.session.call('org.freedesktop.FileManager1', '/org/freedesktop/FileManager1',
        'org.freedesktop.FileManager1', 'ShowItems', new GLib.Variant('(ass)', [[file.get_uri()], '']),
        null, Gio.DBusCallFlags.NONE, -1, null, (bus, res) => {
            try {
                bus.call_finish(res);
            } catch (e) {
                Gio.AppInfo.launch_default_for_uri(file.get_parent().get_uri(), null);
            }
        });
}

/** The words of each way of showing a TV, as its row's options say them. */
const SOURCE_WORDS = {fast: T.fast, monitor: T.monitor, window: T.window, virtual: T.extend, audio: T.audio};

/** The icons of the ways of showing, of what can be sent and of the TV's own actions (Adwaita's). */
const BUTTON_ICONS = {
    fast: 'video-display-symbolic', monitor: 'video-single-display-symbolic', window: 'focus-windows-symbolic',
    virtual: 'video-joined-displays-symbolic', audio: 'audio-speakers-symbolic', file: 'document-send-symbolic',
    present: 'x-office-presentation-symbolic', stopCast: 'media-playback-stop-symbolic',
    turnOff: 'system-shutdown-symbolic', disconnect: 'network-offline-symbolic',
};

/** What the desktop's screen sharing can share (Rows.screencastTypes), from the portal; null while not known. */
function screencastTypes(done) {
    Gio.DBus.session.call('org.freedesktop.portal.Desktop', '/org/freedesktop/portal/desktop',
        'org.freedesktop.DBus.Properties', 'Get',
        new GLib.Variant('(ss)', ['org.freedesktop.portal.ScreenCast', 'AvailableSourceTypes']),
        new GLib.VariantType('(v)'), Gio.DBusCallFlags.NONE, 5000, null, (bus, res) => {
            try {
                const [v] = bus.call_finish(res).deep_unpack();
                done(Rows.screencastTypes(v.deep_unpack()));
            } catch {
                done(null); // no portal: nothing hidden
            }
        });
}

/** Where the way last picked for each TV is kept between sessions. */
function pickedFile() {
    return Gio.File.new_for_path(GLib.build_filenamev([GLib.get_user_config_dir(), 'luch', 'gnome-menu.json']));
}

function loadPicked() {
    try {
        const [, bytes] = pickedFile().load_contents(null);
        return Rows.parsePicked(new TextDecoder().decode(bytes));
    } catch {
        return new Map();
    }
}

function savePicked(map) {
    try {
        const f = pickedFile();
        f.get_parent().make_directory_with_parents(null);
    } catch {
        // there already
    }
    try {
        pickedFile().replace_contents(new TextEncoder().encode(Rows.serializePicked(map)), null, false,
            Gio.FileCreateFlags.REPLACE_DESTINATION, null);
    } catch (e) {
        logError(e, 'Luch: keeping the way picked');
    }
}

/**
 * One TV in the menu: its icon, its whole name (wrapped, never cut) and under it, small, what it does now; a click
 * does what rows.js says (show the screen the way last picked, or stop it); the one button at the end, or the right
 * arrow key, opens `options` under it. A screen reader hears the whole line (`said`: the name, model and state).
 */
const TvRow = GObject.registerClass(
class TvRow extends PopupMenu.PopupBaseMenuItem {
    _init(name, subtitle, said) {
        super._init();
        this.icon = new St.Icon({style_class: 'popup-menu-icon'});
        this.add_child(this.icon);
        const lines = vbox({x_expand: true, y_align: Clutter.ActorAlign.CENTER});
        this.label = new St.Label({text: name, style_class: 'luch-row-name'});
        this.label.clutter_text.line_wrap = true;
        this.label.clutter_text.line_wrap_mode = Pango.WrapMode.WORD_CHAR;
        this.label.clutter_text.ellipsize = Pango.EllipsizeMode.NONE;
        lines.add_child(this.label);
        if (subtitle) {
            const sub = new St.Label({text: subtitle, style_class: 'luch-row-subtitle', opacity: 190});
            sub.clutter_text.ellipsize = Pango.EllipsizeMode.END;
            lines.add_child(sub);
        }
        this.add_child(lines);
        this.accessible_name = said;
        this._arrow = new St.Icon({icon_name: 'pan-end-symbolic', icon_size: 16});
        const expander = new St.Button({
            child: this._arrow, can_focus: false, y_align: Clutter.ActorAlign.CENTER,
            style_class: 'icon-button luch-button luch-expander', accessible_name: T.more,
        });
        expander.connect('clicked', () => this.toggle());
        this.add_child(expander);
        this._expander = expander;
        this.options = new PopupMenu.PopupMenuSection();
        this.options.actor.add_style_class_name('luch-options');
        this.options.actor.hide();
        this.onToggled = null;
    }

    set expandable(can) {
        this._expander.visible = can;
    }

    toggle() {
        if (!this._expander.visible)
            return;
        const open = !this.options.actor.visible;
        this.options.actor.visible = open;
        this._arrow.icon_name = open ? 'pan-down-symbolic' : 'pan-end-symbolic';
        this.onToggled?.(open);
    }

    vfunc_key_press_event(event) {
        const key = event.get_key_symbol();
        if (this._expander.visible && (key === Clutter.KEY_Right) !== this.options.actor.visible && (key === Clutter.KEY_Right || key === Clutter.KEY_Left)) {
            this.toggle();
            return Clutter.EVENT_STOP;
        }
        return super.vfunc_key_press_event(event);
    }
});

/** A TV without the Luch app (luchd's "cast:", "dlna:", "airplay:" and "miracast:" ids): it cannot sleep, and shows
 * a presentation only as pictures where Devices says "doc". */
function isTv(id) {
    return /^(cast|dlna|airplay|miracast):/.test(id);
}

/** Whether a row can show this screen: a Luch receiver, a TV with Google Cast (Cast Streaming), a Miracast sink or
 * an AirPlay TV; DLNA cannot. */
function canMirror(id, device) {
    return !/^dlna:/.test(id) || (device?.can?.includes('mirror') ?? false);
}

/** Files picked in a dialog (zenity, or kdialog), or [] when cancelled or there is no dialog to show. */
function chooseFiles(title, multiple = true) {
    return new Promise(resolve => {
        let argv = null;
        if (GLib.find_program_in_path('zenity'))
            argv = ['zenity', '--file-selection', ...(multiple ? ['--multiple'] : []), '--separator=\n', `--title=${title}`];
        else if (GLib.find_program_in_path('kdialog'))
            argv = ['kdialog', '--getopenfilename', GLib.get_home_dir(), ...(multiple ? ['--multiple'] : []), '--separate-output', '--title', title];
        if (!argv) {
            resolve([]);
            return;
        }
        try {
            const proc = Gio.Subprocess.new(argv, Gio.SubprocessFlags.STDOUT_PIPE);
            proc.communicate_utf8_async(null, null, (p, res) => {
                try {
                    const [, out] = p.communicate_utf8_finish(res);
                    resolve((out ?? '').split('\n').map(l => l.trim()).filter(Boolean));
                } catch (e) {
                    resolve([]);
                }
            });
        } catch (e) {
            logError(e, 'Luch: file dialog');
            resolve([]);
        }
    });
}

/** Starts luchd's user service (install.sh sets it up); it shows in the menu by itself once it is on the bus. */
function startService() {
    try {
        Gio.Subprocess.new(['systemctl', '--user', 'start', 'luchd.service'], Gio.SubprocessFlags.STDERR_PIPE)
            .communicate_utf8_async(null, null, (p, res) => {
                try {
                    const [, , err] = p.communicate_utf8_finish(res);
                    if (!p.get_successful())
                        Main.notify(T.noDaemon, err?.trim() ?? '');
                } catch (e) {
                    Main.notify(T.noDaemon, reason(e));
                }
            });
    } catch (e) {
        Main.notify(T.noDaemon, reason(e));
    }
}

/** Runs `argv`; its output, or throws with its error output. */
function run(argv) {
    return new Promise((resolve, reject) => {
        try {
            const p = Gio.Subprocess.new(argv, Gio.SubprocessFlags.STDOUT_PIPE | Gio.SubprocessFlags.STDERR_PIPE);
            p.communicate_utf8_async(null, null, (proc, res) => {
                try {
                    const [, out, err] = proc.communicate_utf8_finish(res);
                    if (proc.get_successful())
                        resolve(out ?? '');
                    else
                        reject(new Error(err?.trim() || argv.join(' ')));
                } catch (e) {
                    reject(e);
                }
            });
        } catch (e) {
            reject(e);
        }
    });
}

/** A notification with buttons, for QuietAsk. */
function askQuestion(title, body, actions) {
    const source = MessageTray.getSystemSource();
    const n = new MessageTray.Notification({source, title, body, gicon: ICON,
        urgency: MessageTray.Urgency.HIGH, isTransient: true});
    for (const [label, fn] of actions)
        n.addAction(label, fn);
    source.addNotification(n);
}

const LuchToggle = GObject.registerClass(
class LuchToggle extends QuickMenuToggle {
    _init(onTrayChanged) {
        super._init({title: T.title, gicon: ICON, toggleMode: false});
        this._onTrayChanged = onTrayChanged; // the top bar's mark: an id of icons.js, tray-idle hides it
        this._rows = [];
        this._asleep = []; // known receivers that are off and can be woken: [id, name]
        this._afterPairing = new Map(); // id -> the action that found the receiver asking for pairing
        this._codeDialogs = new Map(); // ids with a code dialog open: its close
        this._closedHere = new Set(); // ids whose code dialog was closed because luchd moved on, not by the person
        this._typing = new Set(); // ids whose code was just typed: their failure is told by Pair itself
        this._waking = new Set();
        this._lastId = null;
        this._statsTimer = 0;
        this._finding = null; // what the discovery ladder is trying, from FindProgress
        this._direct = {offers: [], leaves: null}; // TVs that offer a direct connection (DirectOffers)
        this._directState = {step: 'idle'}; // where a direct connection stands (DirectChanged)
        this._progress = new Map(); // id -> where a show over Wi-Fi Direct stands (MirrorProgress JSON)
        this._group = null; // the group playing (Stats' group part), null when none
        this._delayItem = null; // its "how far behind" line, refreshed every second
        this._receiving = null; // luch-recv's service: true on, false off, null not installed (no switch)
        this._devices = new Map(); // id -> the row as Devices tells it: how luchd reaches that TV
        this._forced = new Map(); // id -> the kind of way picked by hand for that TV ("Other ways…")
        this._open = new Set(); // the rows whose options are open, kept as the menu is drawn anew
        this._picked = loadPicked(); // id -> the way of showing last picked for that TV: what a click on it does
        this._screencast = null; // what the desktop's screen sharing has (one window, a second screen); null: unknown
        this._refocus = null; // the row whose way was just picked: its way keeps the keyboard's focus
        this._monitorsId = Main.layoutManager.connect('monitors-changed', () => this._proxy && this._refresh());
        screencastTypes(types => {
            this._screencast = types;
            if (this._proxy)
                this._refresh();
        });

        this.menu.setHeader(ICON, T.title, T.header);
        this._section = new PopupMenu.PopupMenuSection();
        this.menu.addMenuItem(this._section);

        this.connect('clicked', () => this._onClicked());
        this._menuId = this.menu.connect('open-state-changed', (_menu, open) => {
            // While the menu is open luchd also searches for Miracast screens, in short bursts.
            this._picker(open);
            if (open)
                this._discover();
        });

        this._proxy = new LuchProxy(Gio.DBus.session, 'dev.luch.Luch1', '/dev/luch/Luch1', (proxy, error) => {
            if (error) {
                logError(error, 'Luch: D-Bus proxy');
                return;
            }
            this._signalId = proxy.connectSignal('ReceiversChanged', () => this._refresh());
            // The TVs' volume and battery come one by one, soon after the menu opens: drawn once for a burst.
            this._levelsId = proxy.connectSignal('LevelsChanged', () => this._levelsSoon());
            this._pairId = proxy.connectSignal('PairChanged', (_p, _s, [id, state]) => this._onPair(id, state));
            this._findId = proxy.connectSignal('FindProgress', (_p, _sender, [status]) => {
                this._finding = findLine(status, T);
                this._render(null);
            });
            this._directId = proxy.connectSignal('DirectChanged', (_p, _sender, [status]) => this._onDirect(status));
            this._progressId = proxy.connectSignal('MirrorProgress', (_p, _s, [id, state]) => this._onProgress(id, state));
            proxy.DirectStatusAsync().then(([status]) => {
                this._directState = JSON.parse(status);
            }).catch(() => {}); // an older luchd
            this._quiet = new QuietAsker(proxy, askQuestion, T);
            // ReportWith as the proxy calls it, SendReport with a timeout long enough for its uploads.
            const reports = {
                ReportWithAsync: (...a) => proxy.ReportWithAsync(...a),
                SendReportAsync: path => new Promise((resolve, reject) => {
                    proxy.call('SendReport', new GLib.Variant('(s)', [path]), Gio.DBusCallFlags.NONE, SEND_TIMEOUT_MS,
                        null, (p, res) => {
                            try {
                                resolve(p.call_finish(res).deep_unpack());
                            } catch (e) {
                                reject(e);
                            }
                        });
                }),
            };
            this._reporter = new Reporter(reports, {
                form: reportForm,
                pick: pickFiles,
                busy: on => {
                    this._reporting = on;
                    this._render(null);
                },
                done: reportDone,
                failed: e => tell(T.failed(T.title), e),
            }, {
                showFile,
                copy: text => St.Clipboard.get_default().set_text(St.ClipboardType.CLIPBOARD, text),
                open: url => Gio.AppInfo.launch_default_for_uri(url, null),
            }, T);
            this._quietId = proxy.connectSignal('QuietAsk', () => this._quiet.onAsk());
            // "Describe it" on luchd's notification of a TV's report (PROTOCOL.md 6d): the form, joined to it.
            this._openReportId = proxy.connectSignal('OpenReport', (_p, _s, [report, name]) =>
                this._reporter.run({report, name}));
            this._ownerId = proxy.connect('notify::g-name-owner', () => this._discover());
            this._propId = proxy.connect('g-properties-changed', () => this._refresh());
            this._discover();
        }, null, Gio.DBusProxyFlags.DO_NOT_AUTO_START);
    }

    // A receiver asking for pairing: "allow" waits for the TV, "code" asks for the code here, "password" for an
    // AirPlay device's password; "none" (luchd let an AirPlay question go: the TV no longer shows its code) closes it.
    async _onPair(id, json) {
        const state = JSON.parse(json);
        const name = state.name ?? id;
        if (state.step === 'allow') {
            Main.notify(T.allowOnTv(name), '');
        } else if (askedFor(state) !== null) {
            // One dialog a receiver: luchd may ask again for the same pairing (a mirror and a retry both waiting).
            if (this._codeDialogs.has(id))
                return;
            let code;
            try {
                code = await askCode(name, state, close => {
                    // What it asks for: a code luchd lets go with the TV closes it, a password's field stays.
                    close.asks = askedFor(state);
                    this._codeDialogs.set(id, close);
                    this._onTrayChanged(this._trayState(this._mirroring));
                });
            } finally {
                this._codeDialogs.delete(id);
                this._onTrayChanged(this._trayState(this._mirroring));
            }
            if (code === null) {
                // Given up by the person (not closed here because luchd moved on): an AirPlay TV's code waits in
                // luchd, which sends the TV nothing meanwhile (LUCH-6K); CancelPair lets it go and touches nothing
                // else. An older luchd has no CancelPair: its code goes by itself.
                const closedHere = this._closedHere.delete(id);
                if (!closedHere && id.startsWith('airplay:') && askedFor(state) === 'code')
                    this._proxy.CancelPairAsync?.(id)?.catch(() => {});
                return;
            }
            this._typing.add(id);
            try {
                await this._proxy.PairAsync(id, code);
                // An AirPlay 1 password is kept unchecked: the show after it checks it.
                Main.notify(askedFor(state) === 'password' ? T.passwordSaved(name) : T.paired(name), '');
                const again = this._afterPairing.get(id);
                this._afterPairing.delete(id);
                await again?.();
            } catch (e) {
                tell(T.failed(name), e);
            } finally {
                this._typing.delete(id);
            }
        } else if (state.step === 'none') {
            // luchd let an AirPlay TV's code go: what is typed would reach nothing. A password needs nothing
            // pending, so its field stays.
            const close = this._codeDialogs.get(id);
            if (close?.asks === 'code' && !this._typing.has(id)) {
                this._closedHere.add(id);
                close();
                this._afterPairing.delete(id);
            }
        } else if (state.step === 'paired') {
            // Paired by another way (the code typed in luchctl or another front-end): the open dialog is not needed.
            if (!this._typing.has(id)) {
                if (this._codeDialogs.has(id))
                    this._closedHere.add(id);
                this._codeDialogs.get(id)?.();
            }
        } else if (state.step === 'failed') {
            if (this._codeDialogs.has(id))
                this._closedHere.add(id);
            this._codeDialogs.get(id)?.();
            this._afterPairing.delete(id);
            if (!this._typing.has(id))
                tell(T.failed(name), state.reason ?? '');
        }
    }

    // A direct connection's steps: the menu follows them; its end is told.
    _onDirect(json) {
        const s = JSON.parse(json);
        this._directState = s;
        const name = s.name ?? T.title;
        if (s.step === 'on')
            Main.notify(T.directOn(name), '');
        else if (s.step === 'failed')
            tell(T.failed(name), s.reason ?? '');
        else if (s.step === 'back')
            Main.notify(T.title, s.note ?? '');
        this._render(null);
    }

    // A show over Wi-Fi Direct on its way: its row says the step; the TV's "Allow?" and a failure are told.
    _onProgress(id, json) {
        const s = JSON.parse(json);
        const name = this._rows.find(r => r[0] === id)?.[1] ?? T.title;
        if (progressLine(json, T))
            this._progress.set(id, json);
        else
            this._progress.delete(id);
        if (s.step === 'allow')
            Main.notify(T.allowOnTv(name), '');
        else if (s.step === 'failed')
            tell(T.failed(name), s.reason ?? '');
        this._render(null);
    }

    // Asked first: it takes this computer off its Wi-Fi while showing.
    async _connectDirectly(key, name) {
        let leaves = this._direct.leaves;
        try {
            leaves = JSON.parse((await this._proxy.DirectOffersAsync())[0]).leaves;
        } catch (e) {}
        if (!await confirm(T.directTitle(name), T.directBody(leaves), T.directGo))
            return;
        try {
            await this._proxy.DirectAsync(key);
        } catch (e) {
            tell(T.failed(name ?? T.title), e);
        }
    }

    get _mirroring() {
        return this._rows.filter(r => r[7]);
    }

    /** How luch-recv's service stands, asked each time the menu opens; the menu is drawn again when it changed. */
    async _checkReceive() {
        let now = null;
        try {
            now = Receive.receiveState(await run(Receive.stateArgv()));
        } catch (e) {} // no systemd user instance: no switch
        if (now !== this._receiving) {
            this._receiving = now;
            this._refresh();
        }
    }

    async _setReceive(on) {
        try {
            await run(Receive.toggleArgv(on));
        } catch (e) {
            Main.notify(T.receiveFailed, reason(e));
        }
        this._checkReceive();
    }

    /** Tells luchd the menu opened or closed (Picker): it searches for Miracast screens only meanwhile. */
    _picker(open) {
        if (open === this._pickerOpen || !this._proxy?.g_name_owner)
            return;
        this._pickerOpen = open;
        this._proxy.PickerAsync(open).catch(() => {}); // an older luchd
    }

    _discover() {
        this._checkReceive();
        if (this._proxy?.g_name_owner) {
            this._proxy.WifiDirectAsync().then(([json]) => {
                this._wifiDirect = JSON.parse(json);
                this._render(null);
            }).catch(() => {}); // an older luchd
            this._proxy.RefreshAsync().catch(e => logError(e, 'Luch: refresh discovery'));
            this._proxy.RefreshLevelsAsync().catch(() => {}); // an older luchd
        }
        this._refresh(); // Show the cache immediately; ReceiversChanged supplies new results.
    }

    async _refresh() {
        if (!this._proxy?.g_name_owner) {
            this._rows = [];
            this._render(T.noDaemon);
            return;
        }
        try {
            [this._rows] = await this._proxy.ReceiversAsync();
        } catch (e) {
            this._rows = [];
        }
        try {
            const [json] = await this._proxy.DevicesAsync();
            this._devices = new Map(JSON.parse(json).map(d => [d.id, d]));
        } catch (e) {
            this._devices = new Map(); // an older luchd: the ids tell the way
        }
        try {
            const [json] = await this._proxy.DirectOffersAsync();
            this._direct = JSON.parse(json);
        } catch (e) {
            this._direct = {offers: [], leaves: null}; // an older luchd
        }
        this._group = null;
        const playing = this._mirroring[0];
        if (playing) {
            try {
                this._group = Group.groupOf((await this._proxy.StatsAsync(playing[0]))[0]);
            } catch (e) {}
        }
        try {
            const [json] = await this._proxy.KnownAsync();
            this._asleep = asleepHere(json);
        } catch (e) {
            this._asleep = []; // an older luchd
        }
        this._render(null);
    }

    /** What is going on, as the top bar's mark says it (luch-parity spec/icons.json, `tray`). */
    _trayState(mirroring) {
        // luchd's Devices tells no show's playing or paused state: the mark knows no pause (spec/icons.json not_here).
        return Icons.tray({
            showing: mirroring.length > 0 || Boolean(this._group),
            // A show still coming up (its steps over Wi-Fi Direct).
            busy: mirroring.some(r => this._progress.has(r[0])),
            // A pairing code to type waits for the person.
            attention: this._codeDialogs.size > 0,
        });
    }

    _render(note) {
        const mirroring = this._mirroring;
        this.checked = mirroring.length > 0;
        this._onTrayChanged(this._trayState(mirroring));

        this._section.removeAll();
        this._delayItem = null;
        const group = this._group;
        const inGroup = id => group?.members.some(m => m.id === id) ?? false;
        // What is happening now comes first, with the way to stop it: no submenu to open for that. A group stops
        // as one.
        if (group) {
            const item = new PopupMenu.PopupImageMenuItem(G.stopAll, 'media-playback-stop-symbolic');
            const [one] = group.members;
            item.connect('activate', () => this._proxy.StopMirrorAsync(one.id).catch(e => tell(T.failed(one.name), e)));
            this._section.addMenuItem(item);
        }
        for (const [id, name] of mirroring.filter(r => !inGroup(r[0]))) {
            const item = new PopupMenu.PopupImageMenuItem(T.stopOn(name), 'media-playback-stop-symbolic');
            item.connect('activate', () => this._proxy.StopMirrorAsync(id).catch(e => tell(T.failed(name), e)));
            this._section.addMenuItem(item);
        }
        const empty = this._rows.length === 0 && this._asleep.length === 0;
        if (note || this._finding || empty) {
            const item = new PopupMenu.PopupMenuItem(note ?? this._finding ?? T.searching, {reactive: false});
            this._section.addMenuItem(item);
        }
        if (note === T.noDaemon)
            this._section.addAction(T.startDaemon, startService);
        // The first time nothing is found: where the TV comes from, before any way to look harder.
        if (!note && empty)
            this._section.addMenuItem(new PopupMenu.PopupMenuItem(T.firstRun, {reactive: false}));
        // Nothing on the list and nothing being tried: the rest of the ladder, which needs the person (the TV's
        // sound through the microphone, its QR code through the camera).
        if (!note && !this._finding && this._rows.length === 0 && this._proxy?.g_name_owner) {
            this._section.addAction(T.findHarder, () => this._proxy.FindAsync('all')
                .catch(e => logError(e, 'Luch: find')));
        }
        // The last way: straight over the TV's own Wi-Fi network, for a TV heard over Bluetooth that no network
        // reaches. Never without asking.
        const directing = directLine(JSON.stringify(this._directState), T);
        if (directing) {
            this._section.addMenuItem(new PopupMenu.PopupMenuItem(directing, {reactive: false}));
        } else if (this._directState.step === 'on') {
            this._section.addAction(T.directOff(this._directState.previous), () => this._proxy.DirectOffAsync()
                .catch(e => tell(T.failed(T.title), e)));
        } else if (this._proxy?.g_name_owner) {
            const listed = key => this._rows.some(r => r[0].replace(/-/g, '').startsWith(key));
            const offers = (this._direct.offers ?? []).filter(o => !listed(o.key));
            for (const o of offers)
                this._section.addAction(T.directTo(o.name), () => this._connectDirectly(o.key, o.name));
            if (offers.length === 0 && !note && !this._finding && this._rows.length === 0)
                this._section.addAction(T.direct, () => this._connectDirectly('', null));
        }
        // TVs, then the speakers under their own heading, then the search for Miracast screens (whatever the list
        // holds) with the rows that only may be screens under it.
        const {rows: sure, possible} = Miracast.possibleApart(this._rows, this._devices);
        const {tvs, speakers} = Rows.speakersLast(sure, id => this._devices.get(id)?.screen === false);
        const miracast = !note && Miracast.canSearch(this._wifiDirect);
        if (miracast && tvs.length + speakers.length === 0)
            this._addMiracastSearch();
        for (const r of [...tvs, ...speakers, ...possible]) {
            const [id, name, model, , , , connected, isMirroring] = r;
            if (r === speakers[0])
                this._section.addMenuItem(new PopupMenu.PopupSeparatorMenuItem(T.speakers));
            if (r === possible[0] && miracast && tvs.length + speakers.length > 0)
                this._addMiracastSearch();
            if (r === possible[0])
                this._section.addMenuItem(new PopupMenu.PopupSeparatorMenuItem(T.maybeScreens));
            // One line per TV: a click shows the screen the way last picked for it (or stops what is shown), the
            // arrow at its end opens the rest under it.
            const view = this._view(id);
            const step = isMirroring && this._progress.has(id) ? progressLine(this._progress.get(id), T) : null;
            const doing = isMirroring ? step ?? T.mirroringNow : '';
            const device = this._devices.get(id);
            // What this computer has decides too: another monitor only with two, one window and a second screen
            // only where the desktop shares them; the screen only over a way that shows it, AirPlay's and
            // Miracast's ways by the way in use.
            const tv = {
                canMirror: canMirror(id, device) && view.can.includes('mirror'), airplay: view.kind === 'airplay', miracast: view.kind === 'miracast',
                screen: device?.screen, canAudio: device?.can?.includes('audio') ?? false, mirroring: isMirroring, inGroup: inGroup(id),
                groupCandidate: !isMirroring && group && Group.candidates([[id]]).length > 0,
                monitors: Main.layoutManager.monitors.length, screencast: this._screencast,
            };
            const what = Rows.click(tv, this._picked.get(id));
            // Sound that plays seconds late says so (a Cast group, a DLNA speaker: luchd's `sound_ms`), and so does a
            // screen that shows seconds late (DLNA's live video, the last way to mirror: luchd's `screen_ms`).
            const slow = Rows.slowScreen(view, device);
            const words = source => source === 'audio'
                ? Rows.soundWords(T.audio, device?.sound_ms, T.audioLate)
                : source === 'fast' && slow ? T.screenSlow : SOURCE_WORDS[source];
            // A row without buttons for its ways says late sound under its name, as a click plays it; a slow screen
            // is said there whenever a click shows it.
            const late = !Rows.showsModes(tv) && what.do === 'mirror' && what.source === 'audio' &&
                words('audio') !== T.audio ? words('audio')
                : slow && what.do === 'mirror' && what.source !== 'audio' ? T.screenSlow : '';
            const line = [doing, late].filter(Boolean).join(' \u00b7 ');
            const row = new TvRow(name, Rows.subtitle(line, device), Rows.label(name, model, line, device));
            const start = Icons.rowIcon({
                way: view.way, showing: isMirroring, name, model, screen: device?.screen,
            });
            row.icon.gicon = start?.startsWith('way-') ? WaysMenu.icon(view.way) ?? ICON : gicon(start);
            const add = (label, fn) => row.options.addAction(label, this._guarded(id, name, fn));
            const show = source => this._guarded(id, name, () => this._mirror(id, source))();
            row.connect('activate', () => {
                if (what.do === 'leave')
                    this._guarded(id, name, () => this._proxy.RemoveFromGroupAsync(id))();
                else if (what.do === 'stop')
                    this._guarded(id, name, () => this._proxy.StopMirrorAsync(id))();
                else if (what.do === 'join')
                    this._guarded(id, name, () => this._proxy.AddToGroupAsync(group.members[0].id, id, ''))();
                else if (what.do === 'mirror')
                    show(what.source);
                else
                    row.toggle();
            });
            // Under the arrow: what the TV shows can be paused, turned or stopped from here, whoever shows it
            // (PROTOCOL.md 4o); the menu is drawn again when the TV says what changed.
            for (const c of Rows.controls(device))
                add(c.label, () => this._proxy.ShowControlAsync(id, c.do, c.by));
            // Then where this computer's own show there may move (PROTOCOL.md 4p): the TVs luchd offers, a greyed
            // one with its reason; luchd says how the move ended in a notification.
            const moves = Rows.moves(device, T.moveReasons);
            if (moves.length > 0) {
                row.options.addMenuItem(new PopupMenu.PopupSeparatorMenuItem(T.moveTo));
                for (const m of moves) {
                    const item = row.options.addAction(m.label, this._guarded(id, name, () => this._proxy.MoveShowAsync(id, m.id)));
                    item.setSensitive(m.enabled);
                }
            }
            // Under the arrow, one line of buttons: the ways of showing (the click's one marked, its name said;
            // picking one shows and keeps it).
            const modes = [];
            if (Rows.showsModes(tv)) {
                const preferred = Rows.preferred(tv, this._picked.get(id));
                for (const source of Rows.sources(tv)) {
                    modes.push({name: words(source), icon: BUTTON_ICONS[source], checked: source === preferred, run: () => {
                        this._picked.set(id, source);
                        savePicked(this._picked);
                        show(source);
                    }});
                }
            }
            WaysMenu.addButtons(row.options, modes, {caption: modes.find(m => m.checked)?.name ?? ''});
            // Then one line for the rest: files and a presentation where the TV plays them (rows.js), and the TV's own
            // actions.
            const sends = [];
            for (const a of Rows.actions(id, device)) {
                const run = a === 'file' ? async () => {
                    const files = await chooseFiles(T.chooseFiles);
                    if (files.length > 0)
                        await this._proxy.CastAsync(id, files, Ways.castOptions(view));
                } : async () => {
                    const [file] = await chooseFiles(T.choosePresentation, false);
                    if (!file)
                        return;
                    const [url] = await this._proxy.PresentAsync(id, file);
                    Gio.AppInfo.launch_default_for_uri(url, null);
                };
                sends.push({name: a === 'file' ? T.sendFile : T.present, icon: BUTTON_ICONS[a], run: this._guarded(id, name, run)});
            }
            const calls = {
                stopCast: () => this._proxy.StopCastAsync(id), turnOff: () => this._proxy.SleepAsync(id),
                disconnect: () => this._proxy.DisconnectAsync(id),
            };
            for (const a of Rows.tools(id, connected))
                sends.push({name: T[a], icon: BUTTON_ICONS[a], run: this._guarded(id, name, calls[a])});
            WaysMenu.addButtons(row.options, sends);
            // What the way in use cannot do, said only when nothing of showing is offered (no buttons to explain).
            if (modes.length === 0 && !isMirroring && !Ways.choice(view, W)) {
                for (const why of Ways.missing(view, W)) {
                    const item = new PopupMenu.PopupMenuItem(why, {reactive: false});
                    item.setSensitive(false);
                    row.options.addMenuItem(item);
                }
            }
            const ways = WaysMenu.addWays(row.options, view, W, (kind, keyboard) => this._pickWay(id, kind, keyboard));
            if (ways && this._refocus === id) {
                const chosen = ways[view.ways.findIndex(x => x.chosen)];
                let gone = false;
                chosen.connect('destroy', () => (gone = true));
                GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
                    if (!gone && chosen.mapped)
                        chosen.grab_key_focus();
                    return GLib.SOURCE_REMOVE;
                });
            }
            // Nothing under the arrow: no arrow.
            row.expandable = !row.options.isEmpty();
            if (this._open.has(id))
                row.toggle();
            row.onToggled = open => (open ? this._open.add(id) : this._open.delete(id));
            this._section.addMenuItem(row);
            this._section.addMenuItem(row.options);
        }

        this._refocus = null;
        if (miracast && possible.length === 0 && tvs.length + speakers.length > 0)
            this._addMiracastSearch();

        // Receivers that are off on this network, under one "Turn on…": open it, tap a TV, it turns on (Wake-on-LAN
        // or the remote's Bluetooth signal).
        if (this._asleep.length > 0) {
            const sub = new PopupMenu.PopupSubMenuMenuItem(T.turnOn, true);
            sub.icon.gicon = gicon(Icons.rowIcon({asleep: true}));
            for (const [id, name] of this._asleep) {
                const waking = this._waking.has(id);
                const item = new PopupMenu.PopupMenuItem(waking ? T.waking(name) : name);
                item.setSensitive(!waking);
                item.connect('activate', () => this._wake(id));
                sub.menu.addMenuItem(item);
            }
            this._section.addMenuItem(sub);
        }

        this._renderGroup(group);

        // The settings and the rarely used, out of the way: do not disturb, watching the TV, the web receiver's address.
        const mode = this._proxy?.Quiet;
        const format = this._proxy?.DefaultAudioFormat; // null from a luchd without it
        const mirrorMode = this._proxy?.DefaultMirrorMode; // null from a luchd without it
        const watch = this._proxy?.WatchDevice; // null from a luchd without it
        const url = this._proxy?.WebUrl ?? '';
        const receiving = this._receiving;
        const checkUpdates = this._proxy?.UpdateCheck; // null from a luchd without updates
        if (mode || format || mirrorMode || typeof watch === 'boolean' || url || receiving !== null ||
            typeof checkUpdates === 'boolean') {
            const more = new PopupMenu.PopupSubMenuMenuItem(T.more, true);
            more.icon.icon_name = 'view-more-symbolic';
            // This computer as a receiver too (luch-recv): another device's screen and sound shown here.
            if (receiving !== null) {
                const item = new PopupMenu.PopupSwitchMenuItem(T.receive, receiving);
                item.connect('toggled', (_item, on) => this._setReceive(on));
                more.menu.addMenuItem(item);
                if (mode || format || typeof watch === 'boolean' || url || typeof checkUpdates === 'boolean')
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
            }
            // Do not disturb while presenting or mirroring: the three choices in sight, the one in use marked.
            if (mode) {
                more.menu.addMenuItem(new PopupMenu.PopupMenuItem(T.quiet, {reactive: false}));
                for (const each of ['ask', 'on', 'off']) {
                    const item = more.menu.addAction(T.quietModes[each], () => {
                        this._proxy.Quiet = each;
                    });
                    item.setOrnament(each === mode ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
                }
            }
            // The sound as Opus or raw PCM for every receiver (`luchctl audio format <f> <r>` for one); from the next
            // show on. Auto: each receiver's own order.
            if (format) {
                if (mode)
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                more.menu.addMenuItem(new PopupMenu.PopupMenuItem(T.soundFormat, {reactive: false}));
                for (const each of ['auto', 'opus', 'pcm']) {
                    const item = more.menu.addAction(T.soundFormats[each], () => {
                        this._proxy.DefaultAudioFormat = each;
                    });
                    item.setOrnament(each === format ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
                }
            }
            // What mirroring to a Cast or Miracast TV leans to (`luchctl mode <m> <r>` for one TV); auto is the
            // balance, shown as it.
            if (mirrorMode) {
                if (mode || format)
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                more.menu.addMenuItem(new PopupMenu.PopupMenuItem(T.mirrorMode, {reactive: false}));
                const now = mirrorMode === 'auto' ? 'balance' : mirrorMode;
                for (const each of ['latency', 'balance', 'quality']) {
                    const item = more.menu.addAction(T.mirrorModes[each], () => {
                        this._proxy.DefaultMirrorMode = each;
                    });
                    item.setOrnament(each === now ? PopupMenu.Ornament.DOT : PopupMenu.Ornament.NONE);
                }
            }
            // Off by default: a hot TV then shows no badge over the picture (PROTOCOL.md 5); from the next start on.
            if (typeof watch === 'boolean') {
                if (mode || format)
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                const item = new PopupMenu.PopupSwitchMenuItem(T.watchDevice, watch);
                item.connect('toggled', (_item, on) => {
                    this._proxy.WatchDevice = on;
                });
                more.menu.addMenuItem(item);
            }
            // The daily look for a new version (luchd asks GitHub, nothing about this computer goes with it).
            if (typeof checkUpdates === 'boolean') {
                if ((mode || format) && typeof watch !== 'boolean') // next to the other switch, else after the choices
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                const item = new PopupMenu.PopupSwitchMenuItem(U.check, checkUpdates);
                item.connect('toggled', (_item, on) => {
                    this._proxy.UpdateCheck = on;
                });
                more.menu.addMenuItem(item);
            }
            // Built-in web receiver: the URL for the TV; opening it on the PC is a quick test.
            if (url) {
                if (mode || format || typeof watch === 'boolean' || typeof checkUpdates === 'boolean')
                    more.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
                more.menu.addMenuItem(new PopupMenu.PopupMenuItem(T.web, {reactive: false}));
                const item = new PopupMenu.PopupMenuItem(url, {reactive: false});
                item.label.add_style_class_name('monospace');
                more.menu.addMenuItem(item);
                more.menu.addAction(T.webOpen, () => {
                    try {
                        Gio.AppInfo.launch_default_for_uri(url, null);
                    } catch (e) {
                        logError(e, 'Luch');
                    }
                });
            }
            this._section.addMenuItem(more);
        }

        this._renderUpdate();

        // Everything a tester hands over, as one file; nothing is sent by itself.
        if (this._reporter) {
            const item = new PopupMenu.PopupImageMenuItem(this._reporting ? T.reporting : T.report,
                'dialog-warning-symbolic');
            item.setSensitive(!this._reporting);
            item.connect('activate', () => this._reporter.run());
            this._section.addMenuItem(item);
        }

        this.subtitle = Rows.tileLabel(this._rows, note, T.receivers);
        if (mirroring.length > 0)
            this._startStats();
        else
            this._stopStats();
    }

    // A new version: "Update to 0.5.1" (luchd installs it and restarts once nothing is shown), or what to do for a
    // system package; after an update that replaced luch-kms, the fast mode's permission asked for again.
    _renderUpdate() {
        const u = Update.parse(this._proxy?.Update);
        const it = Update.item(u, U);
        if (it) {
            const item = new PopupMenu.PopupImageMenuItem(it.label, 'software-update-available-symbolic');
            item.setSensitive(it.active);
            item.connect('activate', () => this._update(u, it.action));
            this._section.addMenuItem(item);
        }
        if (u?.setcap && u.setcap !== this._capGiven) {
            // Right after an update started here the dialog comes by itself, once; after one luchd made by itself
            // (nothing shown), a notification says so once with the button; the menu keeps the entry either way.
            if (this._updating) {
                this._updating = false;
                this._allowFast(u.setcap, u.setcap_from);
            } else {
                if (this._capAsked !== u.setcap) {
                    this._capAsked = u.setcap;
                    askQuestion(U.setcapTitle, U.setcapBody, [[U.setcapAllow, () => this._allowFast(u.setcap, u.setcap_from)]]);
                }
                this._section.addAction(U.setcap, () => this._allowFast(u.setcap, u.setcap_from));
            }
        }
    }

    async _update(u, action) {
        if (action === 'install') {
            this._updating = true;
            try {
                await this._proxy.InstallUpdateAsync();
            } catch (e) {
                this._updating = false;
                tell(U.failed, e);
            }
            return;
        }
        Main.notify(U.howTitle(u.latest), u.how ?? '');
        const argv = Update.softwareArgv(u.kind);
        if (argv && GLib.find_program_in_path(argv[0]))
            run(argv).catch(e => logError(e, 'Luch: software'));
    }

    async _allowFast(path, from) {
        const setcap = Update.SETCAP.find(p => GLib.file_test(p, GLib.FileTest.EXISTS));
        if (!setcap) {
            Main.notify(U.setcapFailed, '');
            return;
        }
        // An older luchd names no copy: the user's luch-kms that install.sh put in PATH or ~/.local/bin.
        const plain = p => p && GLib.file_test(p, GLib.FileTest.IS_REGULAR) && !GLib.file_test(p, GLib.FileTest.IS_SYMLINK);
        // The user's own first: a luch-kms earlier in PATH may be a package's, which root's step refuses.
        const copy = [GLib.build_filenamev([GLib.get_home_dir(), '.local', 'bin', 'luch-kms']), GLib.find_program_in_path('luch-kms')]
            .find(p => plain(p) && !Update.ROOT_KMS.includes(p)) ?? null;
        const argv = Update.setcapArgv(setcap, path, from,
            {exists: GLib.file_test(path, GLib.FileTest.EXISTS), fromThere: !!plain(from), copy});
        if (!argv) {
            Main.notify(U.setcapFailed, U.setcapNoCopy);
            return;
        }
        try {
            await run(argv);
            this._capGiven = path;
            this._refresh();
        } catch (e) {
            Main.notify(U.setcapFailed, reason(e));
        }
    }

    // Several TVs at once: while a group plays, who is in it with Remove, how far behind it is, and Add for the
    // others; else the one entry to start one.
    _renderGroup(group) {
        if (!group) {
            const can = Group.candidates(this._rows);
            if (Group.startable(can))
                this._section.addAction(G.entry, () => this._startGroup(can));
            return;
        }
        const sub = new PopupMenu.PopupSubMenuMenuItem(Group.title(group, G), true);
        sub.icon.gicon = gicon(Icons.rowIcon({group: true, showing: true}));
        this._delayItem = new PopupMenu.PopupMenuItem(Group.delayLine(group, G), {reactive: false});
        sub.menu.addMenuItem(this._delayItem);
        // This computer's own sound as late as the TVs' (luchd's LocalInStep); null from a luchd without it.
        const here = this._proxy?.LocalInStep;
        if (typeof here === 'boolean') {
            const item = new PopupMenu.PopupSwitchMenuItem(G.hereInStep, here);
            item.connect('toggled', (_item, on) => {
                this._proxy.LocalInStep = on;
            });
            sub.menu.addMenuItem(item);
        }
        const names = new Map(this._rows.map(r => [r[0], r[1]]));
        for (const [id, label] of Group.removals(group, G))
            sub.menu.addAction(label, this._guarded(id, names.get(id) ?? id, () => this._proxy.RemoveFromGroupAsync(id)));
        const others = Group.addable(this._rows, group);
        if (others.length > 0)
            sub.menu.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        for (const [id, name] of others) {
            sub.menu.addAction(G.add(name),
                this._guarded(id, name, () => this._proxy.AddToGroupAsync(group.members[0].id, id, '')));
        }
        this._section.addMenuItem(sub);
    }

    async _startGroup(receivers) {
        const p = await chooseGroup(receivers, G);
        if (!p)
            return;
        const [first] = receivers.filter(r => r[0] === p.ids[0]);
        this._guarded(p.ids[0], first?.[1] ?? T.title,
            () => this._proxy.MirrorGroupAsync(p.ids, p.roles, p.source, p.mode))();
    }

    async _wake(id) {
        this._waking.add(id);
        this._render(null);
        try {
            await this._proxy.WakeAsync(id);
        } catch (e) {
            logError(e, 'Luch: wake');
            tell(T.failed(this._asleep.find(r => r[0] === id)?.[1] ?? T.title), e);
        }
        // It shows up through ReceiversChanged once it is on the LAN; until then the item says it is waking.
        GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 60, () => {
            this._waking.delete(id);
            if (this._proxy)
                this._refresh();
            return GLib.SOURCE_REMOVE;
        });
    }

    _mirror(id, source) {
        this._lastId = id;
        return this._proxy.MirrorAsync(this._view(id).id, source);
    }

    /** How a row's TV is reached: the way luchd picks, or the one picked by hand. */
    _view(id) {
        return Ways.rowView(id, this._devices.get(id), this._forced.get(id), LANG);
    }

    /** A way picked by hand for a TV (null: let luchd pick again), kept for this session while that way is there. */
    _pickWay(id, kind, keyboard) {
        this._refocus = keyboard ? id : null;
        if (kind)
            this._forced.set(id, kind);
        else
            this._forced.delete(id);
        // Drawn again once the click is over: the button clicked goes with the old menu.
        GLib.idle_add(GLib.PRIORITY_DEFAULT, () => {
            if (this._proxy)
                this._render(null);
            return GLib.SOURCE_REMOVE;
        });
    }

    /**
     * `fn` for a menu item or the tile: a refusal from luchd (the TV off, the accessibility switch off...) is told
     * in plain words, not only logged; a TV that shows a code gets its dialog with PairChanged, and `fn` runs again
     * once paired.
     */
    _guarded(id, name, fn) {
        return () => fn().catch(e => {
            if (asksForPairing(reason(e))) {
                this._afterPairing.set(pairingId(reason(e)) ?? id, fn);
                return;
            }
            logError(e, 'Luch');
            tell(T.failed(name), e);
        });
    }

    _onClicked() {
        const mirroring = this._mirroring;
        if (mirroring.length > 0) {
            for (const [id, name] of mirroring)
                this._proxy.StopMirrorAsync(id).catch(e => tell(T.failed(name), e));
            return;
        }
        // One tap = the lowest-latency mode to the last (or only/first) receiver; a TV with Cast or AirPlay when there
        // is no other (never a speaker: it has no screen).
        const target = Rows.tileTarget(this._rows, this._devices, this._lastId);
        if (target)
            this._guarded(target[0], target[1], () => this._mirror(target[0], 'fast'))();
        else
            this.menu.open();
    }

    _startStats() {
        if (this._statsTimer)
            return;
        this._statsTimer = GLib.timeout_add_seconds(GLib.PRIORITY_DEFAULT, 1, () => {
            // Whoever plays now: in a group, the first one may have left it meanwhile.
            const id = this._mirroring[0]?.[0];
            if (!id || !this._proxy)
                return GLib.SOURCE_CONTINUE;
            this._proxy.StatsAsync(id).then(([json]) => {
                const s = JSON.parse(json);
                const name = this._mirroring[0]?.[1] ?? '';
                if (s.est_ms)
                    this.subtitle = `${name} · ≈${Math.round(s.est_ms)} ms`;
                // A group's members come and go: the menu follows; its delay line follows every second.
                const g = Group.groupOf(s);
                if (!Group.sameMembers(g, this._group)) {
                    this._group = g;
                    this._render(null);
                } else if (g) {
                    this._group = g;
                    this._delayItem?.label.set_text(Group.delayLine(g, G));
                }
            }).catch(() => {});
            return GLib.SOURCE_CONTINUE;
        });
    }

    _stopStats() {
        if (this._statsTimer)
            GLib.source_remove(this._statsTimer);
        this._statsTimer = 0;
    }

    // The menu drawn again a moment after the first of a burst of LevelsChanged.
    _levelsSoon() {
        if (this._levelsTimer)
            return;
        this._levelsTimer = GLib.timeout_add(GLib.PRIORITY_DEFAULT, 150, () => {
            this._levelsTimer = 0;
            this._refresh();
            return GLib.SOURCE_REMOVE;
        });
    }

    /** "Search Miracast screens" with what to do on the TV: a full search now (luchd searches in bursts anyway). */
    _addMiracastSearch() {
        const label = Miracast.searchLabel(Boolean(this._finding), T);
        this._section.addMenuItem(new PopupMenu.PopupSeparatorMenuItem());
        const item = this._section.addAction(label, () => this._proxy.FindAsync('miracast')
            .catch(e => logError(e, 'Luch: find')));
        item.setSensitive(label === T.miracastSearch);
        this._section.addMenuItem(new PopupMenu.PopupMenuItem(T.miracastHint, {reactive: false}));
    }

    destroy() {
        this._picker(false);
        // A code dialog still open must not reach the indicator, which goes with this.
        this._onTrayChanged = () => {};
        for (const close of this._codeDialogs.values())
            close();
        this._codeDialogs.clear();
        this._stopStats();
        if (this._levelsTimer)
            GLib.source_remove(this._levelsTimer);
        if (this._levelsId)
            this._proxy.disconnectSignal(this._levelsId);
        if (this._menuId)
            this.menu.disconnect(this._menuId);
        if (this._monitorsId)
            Main.layoutManager.disconnect(this._monitorsId);
        if (this._signalId)
            this._proxy.disconnectSignal(this._signalId);
        if (this._pairId)
            this._proxy.disconnectSignal(this._pairId);
        if (this._findId)
            this._proxy.disconnectSignal(this._findId);
        if (this._directId)
            this._proxy.disconnectSignal(this._directId);
        if (this._progressId)
            this._proxy.disconnectSignal(this._progressId);
        if (this._quietId)
            this._proxy.disconnectSignal(this._quietId);
        if (this._openReportId)
            this._proxy.disconnectSignal(this._openReportId);
        stopPicking();
        closeReport(true);
        if (this._propId)
            this._proxy.disconnect(this._propId);
        if (this._ownerId)
            this._proxy.disconnect(this._ownerId);
        this._proxy = null;
        super.destroy();
    }
});

const LuchIndicator = GObject.registerClass(
class LuchIndicator extends SystemIndicator {
    _init() {
        super._init();
        this._icon = this._addIndicator();
        this._icon.gicon = ICON;
        this._icon.visible = false;
        // The mark is in the top bar only while something goes on, with that state's sign.
        this.quickSettingsItems.push(new LuchToggle(id => {
            this._icon.gicon = gicon(id);
            this._icon.visible = id !== 'tray-idle';
        }));
    }

    destroy() {
        this.quickSettingsItems.forEach(item => item.destroy());
        super.destroy();
    }
});

export default class LuchExtension extends Extension {
    enable() {
        ICONS_DIR = `${this.path}/icons`;
        GICONS.clear();
        ICON = gicon('tray-idle');
        WaysMenu.init(this.path);
        this._indicator = new LuchIndicator();
        Main.panel.statusArea.quickSettings.addExternalIndicator(this._indicator);
        this._cursor = new VirtualCursor();
    }

    disable() {
        this._cursor?.destroy();
        this._cursor = null;
        this._indicator?.destroy();
        this._indicator = null;
        ICON = null;
        GICONS.clear();
        WaysMenu.init(null);
    }
}
