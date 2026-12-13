// luchd's signals for the widget (main.qml loads this with a Loader). SignalWatcher came with Plasma 6.4: on 6.2 and 6.3
// this file does not load, and the widget asks luchd on a timer instead (still over D-Bus, no process started).
// SPDX-License-Identifier: GPL-3.0-or-later
import QtQuick
import org.kde.plasma.workspace.dbus as DBus

QtObject {
    // main.qml's root: refresh(), readUpdate(), pairChanged(id, json), mirrorFailed(id, reason).
    property var widget: null

    property DBus.SignalWatcher luch: DBus.SignalWatcher {
        busType: DBus.BusType.Session
        service: "dev.luch.Luch1"
        path: "/dev/luch/Luch1"
        iface: "dev.luch.Luch1"
        // The handlers are found by name: "dbus" and the signal's.
        function dbusReceiversChanged() { if (widget) widget.refresh() }
        function dbusPairChanged(id, state) { if (widget) widget.pairChanged(String(id), String(state)) }
        function dbusMirrorFailed(id, reason) { if (widget) widget.mirrorFailed(String(id), String(reason)) }
    }

    // The Update property (a new release, an update going on) changes with PropertiesChanged.
    property DBus.SignalWatcher props: DBus.SignalWatcher {
        busType: DBus.BusType.Session
        service: "dev.luch.Luch1"
        path: "/dev/luch/Luch1"
        iface: "org.freedesktop.DBus.Properties"
        function dbusPropertiesChanged(iface, changed, invalidated) {
            if (widget && String(iface) === "dev.luch.Luch1") widget.readUpdate()
        }
    }
}
