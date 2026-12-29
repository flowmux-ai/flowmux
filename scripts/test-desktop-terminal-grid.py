#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Compare GTK and desktop PTY dimensions and save both X11 windows at each size."""
import json
import os
from pathlib import Path
import runpy
import time
from types import SimpleNamespace

from PIL import Image
from Xlib import X, display
from Xlib.error import BadDrawable, BadWindow

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT / "target/debug"
fixture = runpy.run_path(str(ROOT / "scripts/test-ssh-workspace-gui.py"))
wait_for = fixture["wait_for"]
SHELL = r"""#!/bin/bash
printf '\033[?25l\033[32m❯\033[m printf "Flowmux / 한글 터미널"\nFlowmux / 한글 터미널\n\n'
printf '\033[32m❯\033[m ls\n\033[34mapps/   crates/   docs/   scripts/\033[m   Cargo.toml   README.md\n\n'
printf '\033[32m❯\033[m echo "가나다라마바사 0123456789"\n가나다라마바사 0123456789\n\n'
for i in {0..15}; do printf '\033[48;5;%dm   \033[0m' "$i"; done
printf '\n\n\033[32m❯\033[m '
while true; do stty size >> "$HOME/grid"; read -r -t 0.2 line && break; done
"""


def measure(h, connection, label, app):
    def window():
        for w in connection.screen().root.query_tree().children:
            try:
                pid = w.get_full_property(connection.intern_atom("_NET_WM_PID"), X.AnyPropertyType)
                if (pid and int(pid.value[0]) == app.pid and w.get_geometry().width > 500
                        and w.get_attributes().map_state == X.IsViewable):
                    return w
            except (BadDrawable, BadWindow):
                continue  # Closed since query_tree(), such as the previous app's window.

    win = wait_for(window, "mapped terminal window")
    win.set_input_focus(X.RevertToParent, X.CurrentTime)
    result = []
    grid = h.root / "grid"
    for width, height in [(1280, 820), (760, 550)]:
        win.configure(width=width, height=height)
        connection.sync()
        time.sleep(.5)
        start = grid.stat().st_size if grid.exists() else 0

        def settled():
            if grid.exists():
                rows = grid.read_bytes()[start:].splitlines()
                if len(rows) >= 4 and len(set(rows[-4:])) == 1:
                    return tuple(map(int, rows[-1].split()))

        size = wait_for(settled, "stable PTY size", timeout=8)
        assert len(size) == 2 and min(size) > 0
        result.append(size)
        geometry = win.get_geometry()
        assert (geometry.width, geometry.height) == (width, height)
        print(label, width, height, *size, flush=True)
        image = win.get_image(0, 0, width, height, X.ZPixmap, 0xffffffff)
        Image.frombytes("RGB", (width, height), image.data, "raw", "BGRX").save(
            h.root / f"pair-{label}-{width}.png")
    assert result[0][1] > result[1][1]
    return result


def compare(electron, points):
    h = fixture["Harness"](SimpleNamespace(gui=str(BIN / "flowmux"),
                                           cli=str(BIN / "flowmuxctl"), protected_pid=[]))
    try:
        shell = h.root / "shell"
        shell.write_text(SHELL)
        shell.chmod(0o700)
        h.env.update(HOME=str(h.root), SHELL="/bin/bash", LANG="C.UTF-8", LC_ALL="C.UTF-8")
        config = h.root / "config/flowmux"
        config.mkdir(exist_ok=True)
        # Compare the same point size even when the apps ship different defaults.
        options = json.dumps({"default_shell": str(shell), "cursor_blink": False, "font_size": points})
        (config / "options.json").write_text(options)
        # GTK's update banner widens the side panel when a newer release is available.
        h.state_path.with_name("ignored-update-version").write_text("9999.0.0")
        h.start_display()
        connection = display.Display(h.env["DISPLAY"])
        gtk, sock = h.window("gtk")
        if not h.tree(sock):
            h.rpc(sock, "workspace_create", root=str(h.root), name=h.root.name,
                  background=False, team=False)
        expected = measure(h, connection, "gtk", gtk)
        h.close_window(gtk)
        profile = h.root / "desktop"
        profile.mkdir(mode=0o700)
        (profile / "options.json").write_text(options)
        h.env.update(FLOWMUX_DESKTOP_PROFILE=str(profile), FLOWMUX_DESKTOP_CWD=str(h.root),
                     FLOWMUX_DESKTOP_HOST=str(BIN / "flowmux-desktop-host"),
                     FLOWMUX_DESKTOP_SHELL=str(shell), FLOWMUX_TEST_IME="1", TMPDIR=str(h.root))
        with (h.root / "desktop.log").open("w") as log:
            app = h.spawn([str(electron), ".", "--integration-test"], cwd=ROOT / "apps/desktop",
                          stdout=log, stderr=log)
        actual = measure(h, connection, "desktop", app)
        (profile / "ime.done").touch()
        assert app.wait(timeout=10) == 0
        connection.close()
        assert actual == expected, (actual, expected)
        h.pass_check(f"Desktop and GTK match at {points} pt and both window sizes")
    finally:
        h.cleanup()


if __name__ == "__main__":
    electron = Path(os.environ["AUDIT_DESKTOP"]).resolve(strict=True)
    for points in (11, 12):
        compare(electron, points)
