// Luch for the Plasma panel: the icon sits in the system tray; a click opens a popup with the receivers on the
// network and what to show on each. It talks to luchd over D-Bus (dev.luch.Luch1, docs/dbus.md), as the GNOME extension
// does; contents/code/luchctl.sh is only for when there is no luchd: whether Luch is installed, starting its service,
// or installing it. The D-Bus calls need Plasma 6.2; luchd's signals are heard from Plasma 6.4 (Signals.qml), and on
// 6.2 and 6.3 the widget asks luchd on a timer instead.
import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.components as PC3
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasma5support as P5Support
import org.kde.plasma.workspace.dbus as DBus
import org.kde.kirigami as Kirigami
// Which of Luch's icons a thing is: the GNOME extension's icons.js as is (a test keeps them equal), luch-parity spec/icons.json.
import "icons.mjs" as Icons
import "plain.mjs" as Plain
// The pairing code's rules (how many digits, what goes to luchd): the GNOME extension's code.js as is (a test keeps them equal).
import "code.mjs" as Code

PlasmoidItem {
    id: root

    // "ru" and "uk" have their own words, every other language reads English.
    readonly property string lang: Qt.locale().name.slice(0, 2)
    function tr(en, ru, uk) { return lang === "ru" ? ru : lang === "uk" ? uk : en }
    readonly property string ctl: "sh '" + Qt.resolvedUrl("../code/luchctl.sh").toString().replace(/^file:\/\//, "") + "' "

    // luchd on the session bus.
    readonly property string service: "dev.luch.Luch1"
    readonly property string objectPath: "/dev/luch/Luch1"
    DBus.DBusServiceWatcher {
        id: luchd
        busType: DBus.BusType.Session
        watchedService: root.service
        onRegisteredChanged: root.refresh()
    }
    readonly property bool running: luchd.registered
    // Calls `member` of dev.luch.Luch1 (or of `iface`) with string arguments (every one the widget sends is; a plain
    // JS string is not sent under an explicit signature, hence DBus.string; the signature is the arguments' tuple, "(ss)");
    // `done` gets the reply: `isError`, `error.message` (luchd's words,
    // meant to be shown), `value`.
    function call(member, args, signature, done, iface) {
        const message = { service: service, path: objectPath, iface: iface || service, member: member,
                          arguments: (args || []).map(a => new DBus.string(a)), signature: signature ? "(" + signature + ")" : "" }
        // The reply object as Plasma 6.2 has it (asyncCall's resolve/reject came later), kept until it is answered.
        const reply = DBus.SessionBus.asyncCall(message)
        if (reply.isFinished) { if (done) done(reply); return }
        inflight.push(reply)
        reply.finished.connect(() => {
            inflight.splice(inflight.indexOf(reply), 1)
            if (done) done(reply)
        })
    }
    property var inflight: []
    function why(reply) { return reply.error ? String(reply.error.message) : "" }

    // luchd's signals, where Plasma has SignalWatcher (6.4); else `signalsLive` is false and the timers below ask.
    Loader {
        id: signals
        source: "Signals.qml"
        onLoaded: item.widget = root
    }
    readonly property bool signalsLive: signals.status === Loader.Ready

    // No luchd: luchctl.sh says whether Luch is installed at all (exit 127), to offer the install or the start.
    property bool notInstalled: false
    property bool installing: false
    function install() {
        installing = true
        exec.run(ctl + "--install", (code, out) => { installing = false; if (code !== 0) root.error = out.trim(); refresh() })
    }
    function startDaemon() { exec.run(ctl + "--start", () => refresh()) }

    property var receivers: []
    property string error: ""
    readonly property var mirroringNow: receivers.filter(r => r.mirroring)

    toolTipMainText: tr("Luch", "Луч", "Luch")
    toolTipSubText: mirroringNow.length > 0
        ? tr("Showing on ", "Идёт показ: ", "Іде показ: ") + mirroringNow[0].name
        : tr("Show the screen on a TV or phone", "Показать экран на ТВ или телефоне", "Показати екран на ТБ чи телефоні")

    P5Support.DataSource {
        id: exec
        engine: "executable"
        connectedSources: []
        property var handlers: ({})
        onNewData: (source, data) => {
            const cb = handlers[source]
            delete handlers[source]
            disconnectSource(source)
            if (cb) cb(data["exit code"], (data["stdout"] || "") + (data["stderr"] || ""))
        }
        function run(cmd, cb) { handlers[cmd] = cb; connectSource(cmd) }
    }

    function refresh() {
        if (!running) {
            // luchd went away: nothing it asked for waits any more.
            receivers = []
            updateState = ({})
            pairing = null
            pending = null
            exec.run(ctl + "--check", code => {
                if (running) return
                notInstalled = code === 127
                error = notInstalled ? "" : tr("Luch's service is not running on this computer.",
                                               "Служба Луча на этом компьютере не запущена.",
                                               "Служба Luch на цьому комп’ютері не запущена.")
            })
            return
        }
        notInstalled = false
        // Receivers() → a(sssssqbb): id, name, model, address, interface, port, connected, mirroring.
        call("Receivers", [], "", reply => {
            if (reply.isError) { error = why(reply); receivers = []; return }
            error = ""
            receivers = (reply.value || []).map(r => ({ id: String(r[0]), name: String(r[1]), mirroring: r[7] === true }))
        })
        readUpdate()
    }

    // luchd's Update property (JSON): `available`, `latest`, `can_install`, `state`, `percent`...
    property var updateState: ({})
    function readUpdate() {
        call("Get", [service, "Update"], "ss", reply => {
            if (reply.isError) { updateState = ({}); return }
            try { updateState = JSON.parse(String(reply.value)) } catch (e) { updateState = ({}) }
        }, "org.freedesktop.DBus.Properties")
    }
    readonly property bool updating: ["checking", "downloading", "installing", "waiting", "restarting"].indexOf(updateState.state) >= 0
    readonly property string update: updating
        ? tr("Updating Luch…", "Луч обновляется…", "Luch оновлюється…") + (updateState.percent > 0 ? " " + Math.round(updateState.percent) + "%" : "")
        : updateState.available === true
        ? tr("Luch " + updateState.latest + " is out", "Вышел Луч " + updateState.latest, "Вийшов Luch " + updateState.latest)
          + (updateState.can_install === true ? "" : ": luchctl update")
        : ""
    function installUpdate() { call("InstallUpdate", [], "", reply => { if (reply.isError) { notice = why(reply); noticeTimer.restart() } readUpdate() }) }

    // A show is already running somewhere else: ask before starting another (stop it, or show to both).
    property var pending: null
    function begin(id, what) {
        const others = receivers.filter(r => r.mirroring && r.id !== id)
        if (what === "stop" || others.length === 0) { act(id, what); return }
        pending = { id: id, what: what, others: others }
    }
    function confirmPending(stopOthers) {
        const p = pending
        pending = null
        if (!p) return
        if (stopOthers) p.others.forEach(o => act(o.id, "stop"))
        act(p.id, p.what)
    }
    function act(id, what) {
        // Another mode on a receiver that is showing already (a window, then the whole screen or a second one): luchd
        // shows one thing per receiver, so the running show stops first.
        if (what !== "stop" && receivers.some(r => r.id === id && r.mirroring)) {
            call("StopMirror", [id], "s", () => start(id, what))
            return
        }
        start(id, what)
    }
    // A stop takes a moment to end the show: a start right after it is refused ("already mirroring") and tried again.
    Timer { id: retry; interval: 700; property var job: null; onTriggered: if (job) job() }
    function start(id, what, tries) {
        tries = tries || 0
        if (what === "stop") {
            // Mirroring, or else whatever was cast.
            call("StopMirror", [id], "s", reply => {
                if (reply.isError) call("StopCast", [id], "s", () => refresh())
                else refresh()
            })
            return
        }
        // Mirror returns once the session is set up; a failure after that comes as MirrorFailed.
        call("Mirror", [id, what], "ss", reply => {
            if (!reply.isError) { refresh(); return }
            tell(id, what, why(reply), tries)
            refresh()
        })
    }
    // Why a show did not start, from Mirror's refusal or MirrorFailed.
    function tell(id, what, why, tries) {
        if (why.indexOf("already mirroring") >= 0 && tries < 6) {
            retry.job = () => start(id, what, tries + 1)
            retry.restart()
            return
        }
        // The first show to a receiver: it shows a code (a Luch receiver's six digits, an AirPlay TV's as many as it
        // makes, 4 on an Apple TV or an LG), or an AirPlay device asks its password; typed into the question below.
        // The code may be a Miracast sink's under the TV's row: its own id is in the refusal.
        if (Code.asksForPairing(why)) {
            askPairing(Code.pairingId(why) || id, id, what)
            return
        }
        // Why it did not start, in luchd's words (the TV ignores this computer after wrong codes, it went away...): an
        // AirPlay pairing step's in its own words, the rest in plain words in the widget's language where the
        // GNOME menu has them (plain.mjs, a copy of plain.js), else as luchd said it.
        notice = stepWords(why) || Plain.plainProblem(why, lang) || ""
        noticeTimer.restart()
    }
    function mirrorFailed(id, reason) {
        tell(id, "fast", reason, 6)
        refresh()
    }

    // Pairing asked by a receiver: {id (whose code it is), show (the receiver to show to), what, name, err, state
    // (luchd's Pairing JSON)}. A wrong code ends that pairing; showing again brings a new code.
    property var pairing: null
    function askPairing(id, show, what) {
        call("Pairing", [id], "s", reply => {
            const state = parseState(reply)
            const r = receivers.find(x => x.id === show)
            pairing = { id: id, show: show, what: what, name: state.name || (r ? r.name : id),
                        err: pairing && pairing.id === id ? pairing.err : "", state: state }
        })
    }
    function parseState(reply) {
        if (reply.isError) return ({ step: "none" })
        try { return JSON.parse(String(reply.value)) } catch (e) { return ({ step: "none" }) }
    }
    // PairChanged, or the timer below while the question is open: the TV allowed the connection (a code now), the
    // backoff counts down, or luchd let the code go.
    function pairChanged(id, json) {
        if (!pairing || pairing.id !== id) return
        let state
        try { state = JSON.parse(json) } catch (e) { return }
        if (state.step === "none" && !pairBusy && Code.askedFor(pairing.state) !== null) {
            // luchd let an AirPlay TV's code go (asked for too long): what is typed would reach nothing.
            pairing = null
            return
        }
        if (state.step === "paired" || state.step === "failed") return
        pairing = Object.assign({}, pairing, { state: state })
    }
    Timer {
        interval: 1000; repeat: true; running: root.pairing !== null && !root.pairBusy
        onTriggered: { const id = root.pairing.id; root.call("Pairing", [id], "s", reply => { if (!reply.isError) root.pairChanged(id, String(reply.value)) }) }
    }
    readonly property var codeWords: ({
        codeDigits: n => tr(n + " digits", "Цифр: " + n, "Цифр: " + n),
        codeFromTv: tr("Code from the TV", "Код с экрана ТВ", "Код з екрана ТБ")
    })
    // What the question takes: "code", "password" (an AirPlay device's), or null while the TV still asks its person.
    readonly property var asked: pairing ? Code.askedFor(pairing.state) : null
    readonly property var codeRule: Code.codeRule(pairing ? pairing.state : null, codeWords)
    readonly property int codeWait: pairing ? Code.codeWait(pairing.state) : 0
    function codeOk(text) {
        if (asked === "password") return Code.cleanPassword(text) !== null
        return asked === "code" && Code.cleanCode(text, codeRule) !== null
    }
    property string notice: ""
    Timer { id: noticeTimer; interval: 15000; onTriggered: root.notice = "" }
    // Given up: an AirPlay TV's code waits in luchd, which sends the TV nothing meanwhile; CancelPair lets it go and
    // stops nothing else.
    function cancelPairing() {
        const p = pairing
        pairing = null
        if (p && p.id.indexOf("airplay:") === 0 && Code.askedFor(p.state) === "code") call("CancelPair", [p.id], "s")
    }
    // The step of HomeKit's pair-setup or pair-verify an AirPlay TV's pairing failed at, as luchd's words name it
    // ("(M6)", "(pin-start)"), or "".
    function pairStep(why) {
        // The last one named: luchd puts it after its words, a TV's own name comes first.
        const all = why.match(/\((pin-start|M[246]|V[24])\)/g)
        return all ? all[all.length - 1].slice(1, -1) : ""
    }
    // That failure in words, the step in them; "" for a wrong code, the lockout or any other failure.
    function stepWords(why) {
        const s = pairStep(why)
        const w = s === "pin-start" && why.indexOf("did not show a code") >= 0 ? ["The TV did not show a code (%1). Try again.", "ТВ не показал код (%1). Попробуйте снова.", "ТБ не показав код (%1). Спробуйте знову."]
            : !s ? null
            : why.indexOf("busy pairing with another device") >= 0 ? ["The TV is connecting another device now (%1). Wait a moment and try again.", "ТВ сейчас подключает другое устройство (%1). Подождите немного и попробуйте снова.", "ТБ зараз підключає інший пристрій (%1). Зачекайте трохи й спробуйте знову."]
            : why.indexOf("does not pair now") >= 0 ? ["The TV does not take new connections now (%1). Try again later.", "ТВ сейчас не принимает новые подключения (%1). Попробуйте позже.", "ТБ зараз не приймає нових підключень (%1). Спробуйте пізніше."]
            : why.indexOf("did not start the pairing") >= 0 ? ["The TV did not start connecting (%1). Try again.", "ТВ не начал подключение (%1). Попробуйте снова.", "ТБ не почав підключення (%1). Спробуйте знову."]
            : why.indexOf("could not prove it knows the code") >= 0 ? ["The TV did not confirm the code (%1). Try again: it will show a new code.", "ТВ не подтвердил код (%1). Попробуйте снова: он покажет новый код.", "ТБ не підтвердив код (%1). Спробуйте знову: він покаже новий код."]
            : why.indexOf("did not confirm itself at the last step") >= 0 ? ["The TV did not confirm itself at the last step (%1). Try again: it will show a new code.", "ТВ не подтвердил себя на последнем шаге (%1). Попробуйте снова: он покажет новый код.", "ТБ не підтвердив себе на останньому кроці (%1). Спробуйте знову: він покаже новий код."]
            : why.indexOf("no longer knows this") >= 0 && s[0] === "V" ? ["The TV no longer recognises this computer (%1). Connect again: it will show a new code.", "ТВ больше не узнаёт этот компьютер (%1). Подключитесь снова: он покажет новый код.", "ТБ більше не впізнає цей комп’ютер (%1). Підключіться знову: він покаже новий код."]
            : null
        return w ? tr(w[0], w[1], w[2]).replace("%1", s) : ""
    }
    property bool pairBusy: false
    function pair(text) {
        const p = pairing
        const password = asked === "password"
        const code = password ? Code.cleanPassword(text) : Code.cleanCode(text, codeRule)
        if (code === null) return
        pairBusy = true
        call("Pair", [p.id, code], "ss", reply => {
            pairBusy = false
            if (!reply.isError) { pairing = null; act(p.show, p.what); return }
            // Locked out after wrong codes, or the code no longer waits: luchd's words (how long to wait), and no new
            // show asked for now (luchd would send the TV nothing anyway). A wrong code: the show again, for a new code.
            const why = root.why(reply)
            // A TV in HomeKit's backoff keeps its code ("refuses tries for N s: then type the code on its screen
            // again"): the same code is typed again, no new show.
            const wait = why.indexOf("try again in") >= 0 || why.indexOf("no longer shows") >= 0
                || why.indexOf("type the code on its screen again") >= 0
            // An AirPlay TV's pairing that failed at another step than the code: that step in words (luchd's "(M6)").
            const step = pairStep(why)
            const at = step ? " (" + step + ")" : ""
            // Only a wrong code is "the code did not fit"; another step's failure without words of its own is luchd's.
            const wrong = why.indexOf("code or password is wrong") >= 0 || why.indexOf("wrong code") >= 0 || !step
            // What the person can do something about stays in luchd's words (what to allow, its paired devices).
            const own = password || ["Anyone on the Same Network", "lets only the people of its Apple Home", "asks for a code first",
                         "does not take the fixed code", "cannot take more paired devices", "busy playing for another device"]
                .some(w => why.indexOf(w) >= 0)
            pairing = Object.assign({}, p, {
                err: wait || own ? why : stepWords(why) || (!wrong ? why : null) || tr("The code did not fit" + at + ". The TV shows a new one: type that.", "Код не подошёл" + at + ". На ТВ теперь новый — введите его.", "Код не підійшов" + at + ". На ТБ тепер новий — введіть його.") })
            if (!wait && !password) act(p.show, p.what)
        })
    }

    // With luchd's signals the list follows ReceiversChanged, and is asked again only now and then; without them it is
    // asked often while the popup is open, seldom while it is closed.
    Timer { interval: root.signalsLive ? 15000 : 4000; repeat: true; running: root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }
    Timer { interval: root.signalsLive ? 120000 : 30000; repeat: true; running: !root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }

    compactRepresentation: MouseArea {
        onClicked: root.expanded = !root.expanded
        hoverEnabled: true
        Kirigami.Icon {
            anchors.centerIn: parent
            width: Kirigami.Units.iconSizes.smallMedium     // the size of the other panel icons
            height: width
            // Luch's tray mark, as every platform has it, with the sign of what is going on.
            source: root.iconUrl(Icons.tray({showing: root.mirroringNow.length > 0, busy: root.pending !== null || root.pairBusy,
                                             attention: root.pairing !== null}))
            isMask: true
            color: Kirigami.Theme.textColor
            active: parent.containsMouse
        }
    }

    function iconUrl(id) {
        return Qt.resolvedUrl("icons/" + Icons.fileOf(id))
    }

    // A receiver's icon: showing now, else its kind by its name.
    function rowIcon(r) {
        return iconUrl(r.mirroring ? Icons.rowIcon({showing: true}) : Icons.kind({name: r.name}, "receiver"))
    }

    fullRepresentation: PlasmaExtras.Representation {
        implicitWidth: Kirigami.Units.gridUnit * 24
        // As tall as the list, or as what covers it (a question, the empty list's message), whichever is taller.
        implicitHeight: Math.max(Kirigami.Units.gridUnit * 13, Math.min(Kirigami.Units.gridUnit * 30, Math.max(
            header.height + list.contentHeight,
            root.pending !== null ? askBox.implicitHeight : 0,
            root.pairing !== null ? pairBox.implicitHeight : 0,
            list.count === 0 ? header.height + emptyBox.implicitHeight : 0) + Kirigami.Units.gridUnit * 2))
        collapseMarginsHint: true

        header: PlasmaExtras.PlasmoidHeading {
            id: header
            contentItem: RowLayout {
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: Qt.resolvedUrl("luch.svg"); implicitWidth: Kirigami.Units.iconSizes.medium; implicitHeight: implicitWidth }
                ColumnLayout {
                    spacing: 0
                    Kirigami.Heading { level: 3; text: root.tr("Luch", "Луч", "Luch"); Layout.fillWidth: true }
                    PC3.Label {
                        text: root.notice !== "" ? root.notice
                            : root.mirroringNow.length > 0 ? root.tr("Showing on ", "Идёт показ: ", "Іде показ: ") + root.mirroringNow[0].name
                            : root.update !== "" ? root.update
                                                 : root.tr("Where to show the screen", "Куда показывать экран", "Куди показувати екран")
                        color: root.notice !== "" ? Kirigami.Theme.negativeTextColor : Kirigami.Theme.textColor
                        opacity: root.notice !== "" ? 1 : 0.7
                        Layout.fillWidth: true
                        wrapMode: root.notice !== "" ? Text.Wrap : Text.NoWrap
                        elide: Text.ElideRight
                    }
                }
                // A new release luchd can put in by itself (install.sh's copy, the Flatpak): one click.
                PC3.ToolButton {
                    visible: root.notice === "" && root.mirroringNow.length === 0 && !root.updating
                             && root.updateState.available === true && root.updateState.can_install === true
                    icon.name: "update-none"
                    text: root.tr("Update", "Обновить", "Оновити")
                    onClicked: root.installUpdate()
                }
            }
        }

        Rectangle {   // the question: another show is running
            anchors.fill: parent
            visible: root.pending !== null
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.94)
            z: 10
            MouseArea { anchors.fill: parent }   // swallows clicks under the question
            ColumnLayout {
                id: askBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 3
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: "dialog-warning"; Layout.alignment: Qt.AlignHCenter; implicitWidth: Kirigami.Units.iconSizes.huge; implicitHeight: implicitWidth }
                Kirigami.Heading { level: 3; text: root.tr("A show is already running", "Показ уже идёт", "Показ уже йде"); Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap }
                PC3.Label {
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: root.pending ? root.tr("Showing to ", "Сейчас идёт показ на: ", "Зараз показ іде на: ") + root.pending.others.map(o => o.name).join(", ")
                                           + root.tr(". Stop it first, or show to both?", ". Остановить его перед новым или показывать на оба?", ". Зупинити його перед новим чи показувати на обох?") : ""
                }
                PC3.Button { Layout.fillWidth: true; highlighted: true; text: root.tr("Stop it and start", "Остановить и начать", "Зупинити й почати"); icon.name: "media-playback-stop"; onClicked: root.confirmPending(true) }
                PC3.Button { Layout.fillWidth: true; text: root.tr("Show to both", "Показывать на оба", "Показувати на обох"); onClicked: root.confirmPending(false) }
                PC3.Button { Layout.fillWidth: true; flat: true; text: root.tr("Cancel", "Отмена", "Скасувати"); onClicked: root.pending = null }
            }
        }

        Rectangle {   // the question: the receiver shows a pairing code
            anchors.fill: parent
            visible: root.pairing !== null
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.96)
            z: 11
            MouseArea { anchors.fill: parent }
            ColumnLayout {
                id: pairBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 3
                spacing: Kirigami.Units.largeSpacing
                Kirigami.Icon { source: "dialog-password"; Layout.alignment: Qt.AlignHCenter; implicitWidth: Kirigami.Units.iconSizes.huge; implicitHeight: implicitWidth }
                Kirigami.Heading {
                    level: 3; Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: root.pairing ? root.tr("Pair with ", "Сопряжение с ", "Сполучення з ") + root.pairing.name : ""
                }
                PC3.Label {
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    text: !root.pairing ? ""
                          : root.asked === null
                          ? root.tr("The TV asks first: press Allow on its screen. Its code shows up after that.",
                                    "Телевизор сначала спрашивает: нажмите на его экране «Разрешить». Потом он покажет код.",
                                    "Телевізор спершу питає: натисніть на його екрані «Дозволити». Потім він покаже код.")
                          : root.asked === "password"
                          ? root.tr("This device asks for its AirPlay password. Type it here; later shows need nothing.",
                                    "Устройство просит свой пароль AirPlay. Введите его здесь, дальше ничего не понадобится.",
                                    "Пристрій просить свій пароль AirPlay. Введіть його тут, далі нічого не знадобиться.")
                          : root.codeWait > 0
                          ? root.tr("The TV takes the code in " + root.codeWait + " s. Type it meanwhile.",
                                    "Телевизор примет код через " + root.codeWait + " с. Введите его пока.",
                                    "Телевізор прийме код через " + root.codeWait + " с. Введіть його поки.")
                          : root.codeRule.min !== 6 || root.codeRule.max !== 6
                          ? root.tr("The first time, the TV shows a code. Type the code on the TV here; later shows need nothing.",
                                    "В первый раз телевизор показывает код. Введите здесь код с экрана ТВ, дальше ничего не понадобится.",
                                    "Першого разу телевізор показує код. Введіть тут код з екрана ТБ, далі нічого не знадобиться.")
                          : root.tr("The first time, the TV shows a six-digit code. Type it here; later shows need nothing.",
                                    "В первый раз телевизор показывает шестизначный код. Введите его здесь, дальше ничего не понадобится.",
                                    "Першого разу телевізор показує шестизначний код. Введіть його тут, далі нічого не знадобиться.")
                }
                PC3.TextField {
                    id: codeField
                    visible: root.asked !== null
                    Layout.alignment: Qt.AlignHCenter
                    implicitWidth: Kirigami.Units.gridUnit * (root.asked === "password" ? 12 : 8)
                    horizontalAlignment: TextInput.AlignHCenter
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * (root.asked === "password" ? 1.2 : 1.6)
                    placeholderText: root.asked === "password" ? root.tr("Password", "Пароль", "Пароль") : root.codeRule.hint
                    echoMode: root.asked === "password" ? TextInput.Password : TextInput.Normal
                    inputMethodHints: root.asked === "password" ? Qt.ImhSensitiveData : Qt.ImhDigitsOnly
                    validator: root.asked === "password" ? null : digitsOnly
                    RegularExpressionValidator { id: digitsOnly; regularExpression: /[0-9 -]{0,12}/ }
                    onVisibleChanged: if (visible) { text = ""; forceActiveFocus() }
                    onAccepted: if (root.codeOk(text) && root.codeWait === 0) root.pair(text)
                    // A wrong code: the field empties for the new one (only when the words change: the state is asked
                    // every second while the question is open).
                    property string shownErr: ""
                    Connections {
                        target: root
                        function onPairingChanged() {
                            const err = root.pairing ? root.pairing.err : ""
                            if (err !== codeField.shownErr && err !== "") codeField.text = ""
                            codeField.shownErr = err
                        }
                    }
                }
                PC3.Label {
                    visible: root.pairing !== null && root.pairing.err !== ""
                    Layout.fillWidth: true; horizontalAlignment: Text.AlignHCenter; wrapMode: Text.Wrap
                    color: Kirigami.Theme.negativeTextColor
                    text: root.pairing ? root.pairing.err : ""
                }
                PC3.Button {
                    Layout.fillWidth: true; highlighted: true; icon.name: "network-connect"
                    visible: root.asked !== null
                    enabled: !root.pairBusy && root.codeWait === 0 && root.codeOk(codeField.text)
                    text: root.pairBusy ? root.tr("Pairing…", "Подключаем…", "Підключаю…") : root.tr("Pair", "Подключить", "Підключити")
                    onClicked: root.pair(codeField.text)
                }
                PC3.Button { Layout.fillWidth: true; flat: true; text: root.tr("Cancel", "Отмена", "Скасувати"); onClicked: root.cancelPairing() }
            }
        }

        contentItem: ListView {
            id: list
            model: root.receivers
            spacing: Kirigami.Units.largeSpacing
            topMargin: Kirigami.Units.largeSpacing
            bottomMargin: Kirigami.Units.largeSpacing
            leftMargin: Kirigami.Units.largeSpacing
            rightMargin: Kirigami.Units.largeSpacing
            clip: true
            delegate: Rectangle {
                width: list.width - list.leftMargin - list.rightMargin
                implicitHeight: card.implicitHeight + Kirigami.Units.largeSpacing * 2
                height: implicitHeight
                radius: Kirigami.Units.largeSpacing
                color: Qt.alpha(Kirigami.Theme.textColor, 0.06)
                border.width: modelData.mirroring ? 2 : 1
                border.color: modelData.mirroring ? "#ffb547" : Qt.alpha(Kirigami.Theme.textColor, 0.12)

                ColumnLayout {
                    id: card
                    anchors { left: parent.left; right: parent.right; top: parent.top; margins: Kirigami.Units.largeSpacing }
                    spacing: Kirigami.Units.largeSpacing

                    RowLayout {
                        spacing: Kirigami.Units.largeSpacing
                        Kirigami.Icon { source: root.rowIcon(modelData); isMask: true; color: Kirigami.Theme.textColor; implicitWidth: Kirigami.Units.iconSizes.large; implicitHeight: implicitWidth }
                        ColumnLayout {
                            spacing: 0
                            Layout.fillWidth: true
                            Kirigami.Heading { level: 4; text: modelData.name; Layout.fillWidth: true; elide: Text.ElideRight }
                            PC3.Label {
                                text: modelData.mirroring ? root.tr("showing now", "идёт показ", "іде показ") : root.tr("ready", "готов", "готовий")
                                color: modelData.mirroring ? "#ffb547" : Kirigami.Theme.positiveTextColor
                                font.bold: modelData.mirroring
                            }
                        }
                        PC3.Button {
                            visible: !modelData.mirroring
                            highlighted: true
                            text: root.tr("Show screen", "Показать экран", "Показати екран")
                            icon.name: "media-playback-start"
                            onClicked: root.begin(modelData.id, "fast")
                        }
                        PC3.Button {
                            visible: modelData.mirroring
                            text: root.tr("Stop", "Остановить", "Зупинити")
                            icon.name: "media-playback-stop"
                            onClicked: root.act(modelData.id, "stop")
                        }
                    }

                    Flow {
                        Layout.fillWidth: true
                        spacing: Kirigami.Units.smallSpacing
                        PC3.Button { flat: true; text: root.tr("Pick a screen", "Выбрать экран", "Вибрати екран"); icon.name: "monitor"; onClicked: root.begin(modelData.id, "monitor") }
                        PC3.Button { flat: true; text: root.tr("One window", "Одно окно", "Одне вікно"); icon.name: "window"; onClicked: root.begin(modelData.id, "window") }
                        PC3.Button { flat: true; text: root.tr("Second screen", "Второй экран", "Другий екран"); icon.name: "video-display-add"; onClicked: root.begin(modelData.id, "virtual") }
                    }
                }
            }

            PlasmaExtras.PlaceholderMessage {
                id: emptyBox
                anchors.centerIn: parent
                width: parent.width - Kirigami.Units.gridUnit * 2
                visible: list.count === 0
                iconName: root.notInstalled ? "download" : root.error !== "" ? "dialog-error" : "network-wireless"
                text: root.notInstalled ? root.tr("Luch is not installed", "Луч не установлен", "Luch не встановлено")
                    : root.error !== "" ? root.tr("Luch is not running", "Луч не запущен", "Luch не запущено")
                                        : root.tr("No receivers found", "Приёмники не найдены", "Приймачів не знайдено")
                explanation: root.notInstalled
                    ? root.tr("The widget needs Luch on this computer. The install opens in a terminal and asks for the password once.",
                              "Виджету нужен Луч на этом компьютере. Установка откроется в терминале и один раз спросит пароль.",
                              "Віджету потрібен Luch на цьому комп’ютері. Встановлення відкриється в терміналі й один раз запитає пароль.")
                    : root.error !== "" ? root.error
                    : root.tr("Open the Luch app on the TV, projector or phone in the same network.",
                              "Откройте приложение Луч на ТВ, проекторе или телефоне в той же сети.",
                              "Відкрийте застосунок Luch на ТБ, проєкторі чи телефоні в тій самій мережі.")
                helpfulAction: root.notInstalled
                    ? installAction
                    : root.error !== "" ? startAction : null
                Kirigami.Action {
                    id: installAction
                    icon.name: "download"
                    enabled: !root.installing
                    text: root.installing ? root.tr("Installing…", "Устанавливаем…", "Встановлюю…") : root.tr("Install Luch", "Установить Луч", "Встановити Luch")
                    onTriggered: root.install()
                }
                Kirigami.Action {
                    id: startAction
                    icon.name: "media-playback-start"
                    text: root.tr("Start Luch", "Запустить Луч", "Запустити Luch")
                    onTriggered: root.startDaemon()
                }
            }
        }
    }
}
