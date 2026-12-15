#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Observe real Orca events and Linux AT-SPI nodes in a private desktop."""
import ast
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

DESKTOP = Path(__file__).resolve().parents[1]
MARKER = "Flowmux reader 한글 123"


def run():
    with tempfile.TemporaryDirectory(prefix="flowmux-reader-") as folder:
        root = Path(folder)
        shell = root / "shell"
        shell.write_text(f"#!/bin/sh\nprintf '{MARKER}\\n'\nread -r line\n")
        shell.chmod(0o700)
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("FLOWMUX_", "AT_SPI_", "DBUS_"))
               and k not in ("WAYLAND_DISPLAY", "NO_AT_BRIDGE")}
        env.update(
            HOME=folder, XDG_RUNTIME_DIR=folder, XDG_SESSION_TYPE="x11",
            XDG_CURRENT_DESKTOP="", XDG_SESSION_DESKTOP="", GDK_BACKEND="x11",
            XDG_CONFIG_HOME=str(root / "config"), XDG_STATE_HOME=str(root / "state"),
            XDG_CACHE_HOME=str(root / "cache"), XDG_DATA_HOME=str(root / "data"),
            LC_ALL="C.UTF-8", GTK_A11Y="atspi", GNOME_ACCESSIBILITY="1",
            PULSE_SERVER="unix:" + str(root / "no-audio"),
            FLOWMUX_TEST_IME="1", FLOWMUX_TEST_READER="1",
            FLOWMUX_DESKTOP_PROFILE=str(root / "profile"), FLOWMUX_DESKTOP_CWD=folder,
            FLOWMUX_DESKTOP_SHELL=str(shell),
            FLOWMUX_DESKTOP_HOST=str(DESKTOP.parents[1] / "target/debug/flowmux-desktop-host"),
        )
        subprocess.run(["xvfb-run", "-a", "dbus-run-session", "--", sys.executable, "-c",
                        "import runpy; runpy.run_path('test/screen-reader.py')['observe']()"],
                       env=env, cwd=DESKTOP, check=True, timeout=60)


def observe():
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi, GLib

    def bus(method, *args):
        return subprocess.check_output(
            ["gdbus", "call", "--session", "--dest", "org.a11y.Bus", "--object-path",
             "/org/a11y/bus", "--method", method, *args], text=True)

    def tree(node, depth=0):
        if depth > 24:
            return
        try:
            yield node.get_role_name(), node.get_name()
            for i in range(min(160, node.get_child_count())):
                yield from tree(node.get_child_at_index(i), depth + 1)
        except GLib.Error:
            # A transient node disappeared during traversal.
            return

    root = Path(os.environ["HOME"])
    subprocess.run(["gsettings", "set", "org.gnome.desktop.a11y.applications",
                    "screen-reader-enabled", "true"], check=True)
    os.environ["AT_SPI_BUS_ADDRESS"] = ast.literal_eval(bus("org.a11y.Bus.GetAddress"))[0]
    for key in ("IsEnabled", "ScreenReaderEnabled"):
        bus("org.freedesktop.DBus.Properties.Set", "org.a11y.Status", key, "<true>")
    Atspi.init()
    desktop = Atspi.get_desktop(0)
    log = root / "orca.log"
    electron = subprocess.check_output(["node", "-p", "require('electron')"], text=True).strip()
    reader = subprocess.Popen(["orca", "--disable=speech", "--disable=braille",
                               "--debug-file=" + str(log)])
    try:
        for _ in range(50):
            if log.exists() and "Event manager initialized" in log.read_text(errors="replace"):
                break
            time.sleep(.1)
        app = subprocess.Popen([electron, ".", "--integration-test"])
        try:
            for _ in range(50):
                time.sleep(.3)
                if reader.poll() is not None or app.poll() is not None:
                    raise RuntimeError("Orca or the desktop exited early")
                nodes = set(tree(desktop))
                if (("entry", "Terminal input") in nodes and
                        any(name == "Add chat" for _, name in nodes) and
                        any(name == MARKER for _, name in nodes) and
                        log.exists() and MARKER in log.read_text(errors="replace")):
                    print("Orca observed Korean output. AT-SPI exposed terminal input and Add chat.")
                    break
            else:
                raise RuntimeError("Missing terminal text, controls or Orca event")
        finally:
            (root / "profile/ime.done").touch()
            if app.wait(timeout=12):
                raise RuntimeError("Desktop accessibility check failed")
    finally:
        reader.terminate()
        reader.wait(timeout=5)
        Atspi.exit()


if __name__ == "__main__":
    run()
