// Luch for the Plasma panel: the icon sits in the system tray; a click opens a popup with the receivers on the
// network and what to show on each. It talks to luchd through luchctl, found by contents/code/luchctl.sh however Luch
// was installed (install.sh, a package or the Flatpak); without Luch it offers to install it.
import QtQuick
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.components as PC3
import org.kde.plasma.extras as PlasmaExtras
import org.kde.plasma.plasma5support as P5Support
import org.kde.kirigami as Kirigami
// Which of Luch's icons a thing is: the GNOME extension's icons.js as is (a test keeps them equal), luch-parity spec/icons.json.
import "icons.mjs" as Icons
import "plain.mjs" as Plain

PlasmoidItem {
    id: root

    // "ru" and "uk" have their own words, every other language reads English.
    readonly property string lang: Qt.locale().name.slice(0, 2)
    function tr(en, ru, uk) { return lang === "ru" ? ru : lang === "uk" ? uk : en }
    readonly property string ctl: "sh '" + Qt.resolvedUrl("../code/luchctl.sh").toString().replace(/^file:\/\//, "") + "' "
    // luchctl.sh said no Luch is installed: the popup offers the install instead of the receivers.
    readonly property bool notInstalled: error.indexOf("luch-widget: no-luch") >= 0
    property bool installing: false
    function install() {
        installing = true
        exec.run(ctl + "--install", (code, out) => { installing = false; if (code !== 0) root.error = out.trim(); refresh() })
    }
    function startDaemon() { exec.run(ctl + "--start", () => refresh()) }

    property var receivers: []
    property string error: ""
    // "Luch 0.7.4 is out: luchctl update", from the line luchctl list adds when a newer release is out.
    property string update: ""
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
        exec.run(ctl + "list", (code, out) => {
            if (code !== 0) { root.error = out.trim(); root.receivers = []; return }
            root.error = ""
            const rows = []
            const lines = out.split("\n").slice(1)
            for (const l of lines) {
                // A receiver row has its ID padded to the 39-character column. Anything else is not one: the
                // "(no receivers)" line, or the update line luchctl adds ("Luch 0.7.4 is out ...: luchctl update"),
                // which the old length test took for a receiver called "ctl update".
                const id = l.match(/^(\S{1,38})\s+/)
                if (!id || id[0].length < 39) continue
                const parts = l.trim().split(/\s+/)
                rows.push({ id: l.substr(0, 36), name: l.substr(39, 20).trim(), mirroring: parts[parts.length - 1] === "mirroring" })
            }
            root.receivers = rows
            const up = out.match(/^Luch (\S+) is out \(this is \S+\)/m)
            root.update = up ? root.tr("Luch " + up[1] + " is out: luchctl update", "Вышел Луч " + up[1] + ": luchctl update", "Вийшов Luch " + up[1] + ": luchctl update") : ""
        })
    }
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
            exec.run(ctl + "stop " + id, () => start(id, what))
            return
        }
        start(id, what)
    }
    // A stop takes a moment to end the show: a start right after it is refused ("already mirroring") and tried again.
    Timer { id: retry; interval: 700; property var job: null; onTriggered: if (job) job() }
    function start(id, what, tries) {
        tries = tries || 0
        exec.run(ctl + (what === "stop" ? "stop " : "mirror ") + id + (what === "stop" ? "" : " " + what), (code, out) => {
            if (what !== "stop" && out.indexOf("already mirroring") >= 0 && tries < 6) {
                retry.job = () => start(id, what, tries + 1)
                retry.restart()
                return
            }
            // The first show to a receiver: it shows a code (a Luch receiver's six digits, an AirPlay TV's as many as it
            // makes, 4 on an Apple TV or an LG), typed into the question below.
            if (what !== "stop" && out.indexOf("asks for pairing") >= 0) {
                const r = receivers.find(x => x.id === id)
                pairing = { id: id, what: what, name: r ? r.name : id, err: pairing ? pairing.err : "" }
            } else if (code !== 0) {
                // Why it did not start, in luchd's words (the TV ignores this Deck after wrong codes, it went away...): an
                // AirPlay pairing step's in its own words, the rest in plain words in the widget's language where the
                // GNOME menu has them (plain.mjs, a copy of plain.js), else as luchd said it.
                const why = out.trim().split("\n").pop().replace(/^luchctl: /, "")
                notice = stepWords(why) || Plain.plainProblem(why, lang) || ""
                noticeTimer.restart()
            }
            refresh()
        })
    }
    // Pairing asked by a receiver: {id, what, name, err}. A wrong code ends that pairing; showing again brings a new code.
    property var pairing: null
    // How many digits the code of `id`'s TV may have: a Luch receiver's six; an AirPlay TV's as many as the TV makes it
    // (4 to 8: luchd's airplay::CODE_DIGITS); a Miracast sink's PIN eight. Sent on Enter or Pair only, never by itself.
    function codeRange(id) {
        if (id && id.indexOf("airplay:") === 0) return [4, 8]
        if (id && id.indexOf("miracast:") === 0) return [8, 8]
        return [6, 6]
    }
    function codeOk(text) {
        const n = text.replace(/[ -]/g, "")
        const r = codeRange(pairing ? pairing.id : "")
        return /^[0-9]+$/.test(n) && n.length >= r[0] && n.length <= r[1]
    }
    property string notice: ""
    Timer { id: noticeTimer; interval: 15000; onTriggered: root.notice = "" }
    // Given up: an AirPlay TV's code waits in luchd, which sends the TV nothing meanwhile; `pair --cancel` lets it go
    // and stops nothing else.
    function cancelPairing() {
        const p = pairing
        pairing = null
        if (p && p.id.indexOf("airplay:") === 0) exec.run(ctl + "pair --cancel " + p.id, () => {})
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
    function pair(code) {
        const p = pairing
        const digits = code.replace(/[^0-9]/g, "")
        pairBusy = true
        exec.run(ctl + "pair " + p.id + " " + digits, (rc, out) => {
            pairBusy = false
            if (rc === 0) { pairing = null; act(p.id, p.what); return }
            // Locked out after wrong codes, or the code no longer waits: luchd's words (how long to wait), and no new
            // show asked for now (luchd would send the TV nothing anyway). A wrong code: the show again, for a new code.
            const why = out.trim().split("\n").pop().replace(/^luchctl: /, "")
            // A TV in HomeKit's backoff keeps its code ("refuses tries for N s: then type the code on its screen
            // again"; luchctl waits out a short one by itself): the same code is typed again, no new show.
            const wait = why.indexOf("try again in") >= 0 || why.indexOf("no longer shows") >= 0
                || why.indexOf("type the code on its screen again") >= 0
            // An AirPlay TV's pairing that failed at another step than the code: that step in words (luchd's "(M6)").
            const step = pairStep(why)
            const at = step ? " (" + step + ")" : ""
            // Only a wrong code is "the code did not fit"; another step's failure without words of its own is luchd's.
            const wrong = why.indexOf("code or password is wrong") >= 0 || !step
            // What the person can do something about stays in luchd's words (what to allow, its paired devices).
            const own = ["Anyone on the Same Network", "lets only the people of its Apple Home", "asks for a code first",
                         "does not take the fixed code", "cannot take more paired devices", "busy playing for another device"]
                .some(w => why.indexOf(w) >= 0)
            pairing = { id: p.id, what: p.what, name: p.name,
                        err: wait || own ? why : stepWords(why) || (!wrong ? why : null) || tr("The code did not fit" + at + ". The TV shows a new one: type that.", "Код не подошёл" + at + ". На ТВ теперь новый — введите его.", "Код не підійшов" + at + ". На ТБ тепер новий — введіть його.") }
            if (!wait) act(p.id, p.what)
        })
    }

    Timer { interval: 4000; repeat: true; running: root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }
    Timer { interval: 30000; repeat: true; running: !root.expanded; triggeredOnStart: true; onTriggered: root.refresh() }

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
        implicitHeight: Math.max(Kirigami.Units.gridUnit * 13, Math.min(Kirigami.Units.gridUnit * 30, header.height + list.contentHeight + Kirigami.Units.gridUnit * 2))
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
            }
        }

        Rectangle {   // the question: another show is running
            anchors.fill: parent
            visible: root.pending !== null
            color: Qt.alpha(Kirigami.Theme.backgroundColor, 0.94)
            z: 10
            MouseArea { anchors.fill: parent }   // swallows clicks under the question
            ColumnLayout {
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
                    text: root.pairing && root.codeRange(root.pairing.id)[0] !== 6
                          ? root.tr("The first time, the TV shows a code. Type the code on the TV here; later shows need nothing.",
                                    "В первый раз телевизор показывает код. Введите здесь код с экрана ТВ, дальше ничего не понадобится.",
                                    "Першого разу телевізор показує код. Введіть тут код з екрана ТБ, далі нічого не знадобиться.")
                          : root.tr("The first time, the TV shows a six-digit code. Type it here; later shows need nothing.",
                                    "В первый раз телевизор показывает шестизначный код. Введите его здесь, дальше ничего не понадобится.",
                                    "Першого разу телевізор показує шестизначний код. Введіть його тут, далі нічого не знадобиться.")
                }
                PC3.TextField {
                    id: codeField
                    Layout.alignment: Qt.AlignHCenter
                    implicitWidth: Kirigami.Units.gridUnit * 8
                    horizontalAlignment: TextInput.AlignHCenter
                    font.pointSize: Kirigami.Theme.defaultFont.pointSize * 1.6
                    placeholderText: !root.pairing ? "000 000"
                                     : root.pairing.id.indexOf("airplay:") === 0 ? root.tr("Code from the TV", "Код с экрана ТВ", "Код з екрана ТБ")
                                     : root.pairing.id.indexOf("miracast:") === 0 ? "0000 0000" : "000 000"
                    inputMethodHints: Qt.ImhDigitsOnly
                    validator: RegularExpressionValidator { regularExpression: /[0-9 -]{0,12}/ }
                    onVisibleChanged: if (visible) { text = ""; forceActiveFocus() }
                    onAccepted: if (root.codeOk(text)) root.pair(text)
                    Connections {   // a wrong code: the field empties for the new one
                        target: root
                        function onPairingChanged() { if (root.pairing && root.pairing.err !== "") codeField.text = "" }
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
                    enabled: !root.pairBusy && root.codeOk(codeField.text)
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
