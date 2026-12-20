# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise Electron's Linux notification and click path on a private bus."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time

import dbus
import dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib


SERVICE = "org.freedesktop.Notifications"
MESSAGE = "Flowmux notification test"


class Notifications(dbus.service.Object):
    received = False

    @dbus.service.method(SERVICE, in_signature="", out_signature="as")
    def GetCapabilities(self):
        return ["actions", "body"]

    @dbus.service.method(SERVICE, in_signature="", out_signature="ssss")
    def GetServerInformation(self):
        return ("Flowmux fixture", "Flowmux", "1", "1.2")

    @dbus.service.method(SERVICE, in_signature="susssasa{sv}i", out_signature="u")
    def Notify(self, app, replaces, icon, title, body, actions, hints, timeout):
        if MESSAGE in body and "default" in actions:
            self.received = True
        return 1

    @dbus.service.method(SERVICE, in_signature="u", out_signature="")
    def CloseNotification(self, key):
        pass

    @dbus.service.signal(SERVICE, signature="us")
    def ActionInvoked(self, key, action):
        pass


def check(home):
    DBusGMainLoop(set_as_default=True)
    name = dbus.service.BusName(SERVICE, bus=dbus.SessionBus(), do_not_queue=True)
    notifications = Notifications(name, "/org/freedesktop/Notifications")
    context = GLib.MainContext.default()
    cli = os.environ["FLOWMUX_TEST_CLI"]
    electron = subprocess.check_output(["node", "-p", "require('electron')"], text=True).strip()
    env = {k: v for k, v in os.environ.items() if k in {
        "PATH", "SHELL", "LANG", "DISPLAY", "XAUTHORITY", "DBUS_SESSION_BUS_ADDRESS",
        "LD_LIBRARY_PATH", "NODE_PATH",
    }}
    env.update(HOME=str(home), TMPDIR="/tmp", XDG_RUNTIME_DIR=str(home),
               FLOWMUX_DESKTOP_PROFILE=str(home), FLOWMUX_DESKTOP_CWD=str(home),
               FLOWMUX_DESKTOP_SHELL="/bin/bash", FLOWMUX_DESKTOP_HOST=os.environ["FLOWMUX_DESKTOP_HOST"])
    for key in ("CONFIG", "DATA", "STATE", "CACHE"):
        env["XDG_" + key + "_HOME"] = str(home / key.lower())
    (home / "welcome-seen").touch()
    app = subprocess.Popen([electron, ".", "--disable-gpu"], env=env, start_new_session=True)

    def wait(predicate, label):
        until = time.monotonic() + 35
        while time.monotonic() < until:
            assert app.poll() is None, "Desktop exited"
            while context.pending():
                context.iteration(False)
            if predicate():
                return
            time.sleep(0.05)
        raise TimeoutError(label)

    def run(*args):
        return subprocess.check_output([cli, *args], env=env, cwd=home, timeout=5, text=True).strip()

    def tree_ready():
        try:
            return bool(json.loads(run("--json", "tree"))["tree"]["workspaces"])
        except subprocess.CalledProcessError:
            return False

    try:
        marker = home / "desktop-host.json"
        wait(marker.exists, "host startup")
        env["FLOWMUX_SOCKET_PATH"] = "/tmp/flowmux-" + json.loads(marker.read_text())["id"] + "/origin"
        wait(tree_ready, "workspace startup")
        first = json.loads(run("--json", "tree"))["tree"]["workspaces"][0]
        pane = first["panes"][0]["id"]
        run("workspace", "new", "--root", str(home))
        spaces = json.loads(run("--json", "tree"))["tree"]["workspaces"]
        second = next(w for w in spaces if w["id"] != first["id"])
        wait(lambda: run("workspace", "current") == second["id"], "second workspace")
        run("notify", "--level", "attention", "--pane", pane, MESSAGE)
        wait(lambda: notifications.received, "OS notification with default click action")
        assert MESSAGE in run("--json", "notifications", "list", "--unread")
        notifications.ActionInvoked(1, "default")
        wait(lambda: run("workspace", "current") == first["id"], "return to source")
        wait(lambda: MESSAGE not in run("--json", "notifications", "list", "--unread"), "mark read")
        for target in (second, first):
            run("send-keys", target["panes"][0]["id"], "exit\r")
        result = app.wait(timeout=12)
        assert result == 0, result
        print("Native notification delivered, clicked, focused its workspace and marked read")
    finally:
        if app.poll() is None:
            app.terminate()
            try:
                app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(app.pid, signal.SIGKILL)
                app.wait()


if __name__ == "__main__":
    if len(sys.argv) == 1:
        # Never install the mock notification service on the user's bus.
        subprocess.run(["dbus-run-session", "--", "xvfb-run", "-a", sys.executable,
                        __file__, "--isolated"], check=True)
    else:
        with tempfile.TemporaryDirectory(prefix="fm-notify-", dir="/tmp") as tmp:
            check(Path(tmp))
