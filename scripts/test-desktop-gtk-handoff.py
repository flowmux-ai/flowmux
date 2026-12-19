#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Exercise the Unix CLI handoff between two real, isolated Linux GUIs."""

import argparse
import importlib.util
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import uuid

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location(
    "agent_fixture", ROOT / "scripts/test-agent-host-gui.py")
agents = importlib.util.module_from_spec(spec)
spec.loader.exec_module(agents)
wait = agents.fixture.wait_for


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, default=ROOT / "target/debug")
    parser.add_argument("--desktop", type=Path, default=ROOT / "apps/desktop")
    parser.add_argument("--ui", action="store_true", help="Move using the desktop Agents list")
    parser.add_argument("--hosted-shell", action="store_true",
                        help="Use a real GTK hosted terminal and the desktop Agent sessions panel")
    args = parser.parse_args()
    args.hosted_terminals = args.hosted_shell
    if args.hosted_shell:
        args.ui = True
    args.gui = str((args.bin / "flowmux").resolve(strict=True))
    args.cli = str((args.bin / "flowmuxctl").resolve(strict=True))
    args.protected_pid = []
    daemon = str((args.bin / "flowmux-daemon").resolve(strict=True))
    app = args.desktop.resolve(strict=True)
    electron = str((app / "node_modules/electron/dist/electron").resolve(strict=True))
    desktop_host = str((app / "bin/flowmux-desktop-host").resolve(strict=True))
    h = agents.fixture.Harness(args)
    control = None
    desktop = None
    profile = h.root / "desktop"
    try:
        profile.mkdir(mode=0o700)
        h.env.update(HOME=str(h.root), SHELL="/bin/sh", TMPDIR=str(h.root),
                     FLOWMUX_DESKTOP_PROFILE=str(profile), FLOWMUX_DESKTOP_CWD=str(h.root),
                     FLOWMUX_DESKTOP_SHELL="/bin/sh", FLOWMUX_DESKTOP_HOST=desktop_host)
        options = h.root / "config/flowmux/options.json"
        options.parent.mkdir(parents=True, exist_ok=True)
        options.write_text(json.dumps({"default_shell": "/bin/sh"}))
        h.start_display()
        sock = h.root / "run" / agents.agent_host_protocol.SOCKET_NAME
        with (h.root / "agent.log").open("w") as log:
            h.spawn([daemon, "--agent-host", "--socket", str(sock)], stdout=log, stderr=log, cwd=h.root)
        wait(sock.exists, "Agent Host")
        gtk, gui = h.window("gtk")
        if not h.tree(gui):
            h.rpc(gui, "workspace_create", root=str(h.root), name="Handoff", background=False, team=False)
        pane = wait(lambda: h.tree(gui)[0]["panes"], "GTK panes")[0]["id"]
        control = agents.HostClient(sock, "relay")
        if args.hosted_shell:
            def started_terminal():
                terminals = control.call("list").get("terminals", [])
                return next((t for t in terminals if t["state"] != "starting"), None)

            agent = wait(started_terminal, "GTK hosted shell")
            assert agent["state"] == "running", agent
            assert agent["shell"] and not agent.get("presence")
            h.env["FLOWMUX_TEST_GTK_SHELL"] = agent["instance"]
        else:
            agent = control.call("launch", launch={
                "request_id": agents.launch_request_id(), "provider": "fixture", "label": "Handoff",
                "argv": ["/bin/sh", "-i"], "cwd": str(h.root),
                "env": [[key, h.env[key]] for key in ("HOME", "PATH", "SHELL", "XDG_RUNTIME_DIR")]
                       + [["TERM", "xterm-256color"]],
                "size": {"rows": 24, "cols": 80},
            })["agent"]
        instance, pid = agent["instance"], agent["pid"]

        def current():
            rows = control.call("list")["terminals" if args.hosted_shell else "agents"]
            row = next(r for r in rows if r["instance"] == instance)
            assert row["state"] == "running", row
            assert (row["instance"], row["epoch"], row["pid"]) == (instance, agent["epoch"], pid)
            return row

        def ready(previous=None):
            row = current()
            link = row.get("attachment")
            if link and link["ready"] and link["key"] != previous:
                return link["key"]

        def invoke(endpoint, *argv):
            command = [args.cli, "--socket", str(endpoint), "--json", *argv]
            result = subprocess.run(command, env=h.env, cwd=h.root, text=True, capture_output=True, timeout=15)
            if result.returncode:
                raise RuntimeError(result.stderr)
            return json.loads(result.stdout) if result.stdout.strip() else None

        def open_gtk():
            result = wait(lambda: current() and invoke(gui, "agent", "open", instance, "--pane", pane),
                          "GTK Agent Host registry")
            tab = result["surface_created"]["id"]
            h.wait_active(gui, pane, tab)
            return tab

        if not args.hosted_shell:
            open_gtk()
        first = wait(ready, "first GTK view")
        token = uuid.uuid4().hex[:8]
        h.send(gui, pane, f"proof={token}; echo GTK-$proof-$$")
        wait(lambda: f"GTK-{token}-{pid}" in h.screen(gui, pane), "initial GTK shell")
        if args.hosted_shell:
            # Keep the destination pane alive after its first shell moves.
            h.rpc(gui, "surface_create", workspace=h.tree(gui)[0]["id"], cwd=str(h.root))
            wait(lambda: len(control.call("list")["terminals"]) == 2, "second terminal")
        command = [electron, "."]
        if args.ui:
            h.env.update(FLOWMUX_TEST_GTK="1", FLOWMUX_CAPTURE="1")
            command.append("--integration-test")
        with (h.root / "desktop.log").open("w") as log:
            desktop = h.spawn(command, cwd=app, stdout=log, stderr=log)

        if args.ui:
            for n in ((1,) if args.hosted_shell else (1, 2, 3, 4)):
                if n == 3:
                    wait((profile / "dialog-open").exists, "destination dialog open")
                    h.rpc(gui, "surface_close", pane=pane, surface=returned_tab)
                    wait(lambda: not current().get("attachment"), "GTK detached the session")
                def receipt():
                    assert desktop.poll() is None, "Desktop exited, see desktop.log"
                    return (h.root / f"receipt-{n}").read_text().strip()

                token += "-d"
                assert wait(receipt, "input through Desktop relay") == f"{token}-{pid}"
                second = wait(lambda: ready(first), "Desktop attachment")
                returned_tab = open_gtk()
                first = wait(lambda: ready(second), "returned GTK view")
                h.send(gui, pane, "echo RETURN-$proof-$$")
                wait(lambda: f"RETURN-{token}-{pid}" in h.screen(gui, pane), "returned shell state")
                (profile / f"returned-{n}").touch()
                h.pass_check(f"Agents UI round trip {n} kept shell {pid} and changed variable")
            assert desktop.wait(timeout=20) == 0, "Desktop UI assertions failed, see desktop.log"
            assert (profile / "verified").is_file()
            if args.hosted_shell:
                h.pass_check("An ordinary GTK shell moved through Agent sessions and returned to its pane")
                if (not Path("/sys/fs/cgroup/cgroup.controllers").exists()
                        and Path("/sys/fs/cgroup/unified/cgroup.controllers").is_file()):
                    # Never silently start an unrestricted provider when the user
                    # asked for a memory limit on a hybrid hierarchy.
                    marker = h.root / "unexpected-start"
                    for limit in ("pane_memory_high", "pane_memory_max"):
                        options.write_text(json.dumps({"default_shell": "/bin/sh", limit: "64M"}))
                        failed = control.call("launch", launch={
                            "request_id": agents.launch_request_id(), "provider": "sh",
                            "label": "Memory limit", "shell": True, "cwd": str(h.root),
                            "argv": ["/bin/sh", "-c", "touch unexpected-start"],
                            "env": [["PATH", "/usr/bin:/bin"]], "size": {"rows": 24, "cols": 80},
                        })["agent"]
                        assert failed["state"] == "failed", failed
                        assert "memory limits" in failed["error"], failed
                        assert not marker.exists()
                    h.pass_check("Hybrid memory high/max settings prevent provider execution")
            else:
                h.pass_check("Cancel, pane, focus, workspace, stale source, background, drag and original tab passed")
            return

        def endpoint():
            assert desktop.poll() is None, "Desktop exited, see desktop.log"
            # A socket can exist before the first Electron handshake.
            if not (profile / "layout.json").is_file():
                return None
            record = json.loads((profile / "desktop-host.json").read_text())
            path = h.root / ("flowmux-" + str(uuid.UUID(record["id"]))) / "origin"
            return path if path.is_socket() else None

        origin = wait(endpoint, "desktop CLI socket")

        def terminal():
            spaces = invoke(origin, "tree")["tree"]["workspaces"]
            return spaces and spaces[0]["panes"]

        target = wait(terminal, "desktop pane")[0]["id"]

        def send(line):
            invoke(origin, "send-keys", target, line)
            invoke(origin, "send-key", "Enter", "--pane", target)

        def seen(marker):
            return marker in invoke(origin, "read-screen", target)["screen_contents"]["text"]

        send("owner=$$; echo ORIGINAL-$owner")
        def original_pid():
            text = invoke(origin, "read-screen", target)["screen_contents"]["text"]
            return re.search(r"ORIGINAL-(\d+)", text)

        owner = wait(original_pid, "original shell").group(1)
        command = f"{shlex.quote(args.cli)} agent handoff {instance} --host-socket {shlex.quote(str(sock))}"
        send(command)
        wait(lambda: seen("Already displayed"), "explicit move required")
        assert ready() == first
        h.send(gui, pane, "echo KEPT-$proof-$$")
        wait(lambda: f"KEPT-{token}-{pid}" in h.screen(gui, pane), "GTK still accepts input")
        h.pass_check("An attach without --move leaves the GTK view in control")
        send(command + " --move")
        second = wait(lambda: ready(first), "desktop relay")
        send("proof=$proof-d; echo DESKTOP-$proof-$$")
        wait(lambda: seen(f"DESKTOP-{token}-d-{pid}"), "desktop shell state")
        h.pass_check(f"GTK to Desktop kept the shell variable and PID {pid}")
        returned_tab = open_gtk()
        third = wait(lambda: ready(second), "returned GTK view")
        h.send(gui, pane, "echo RETURN-$proof-$$")
        wait(lambda: f"RETURN-{token}-d-{pid}" in h.screen(gui, pane), "returned shell state")
        send("test \"$owner\" = \"$$\" && echo BACK-$owner")
        wait(lambda: seen("BACK-" + owner), "original desktop shell")
        assert gtk.poll() is None and desktop.poll() is None
        h.pass_check("GTK received the changed variable and same PID, Desktop regained its original shell")

        # Opening by ID alone cannot displace an attached view.
        try:
            invoke(origin, "agent", "open", instance, "--pane", target)
        except RuntimeError as error:
            assert "Already displayed" in str(error), error
        else:
            raise AssertionError("agent open replaced a live GTK attachment")
        assert ready() == third
        h.rpc(gui, "surface_close", pane=pane, surface=returned_tab)
        wait(lambda: not current().get("attachment"), "background agent")
        opened = invoke(origin, "agent", "open", instance, "--pane", target)["surface_created"]
        assert opened["pane"] == target
        wait(lambda: ready(third), "desktop CLI attachment")
        send("echo REOPENED-$proof-$$")
        wait(lambda: seen(f"REOPENED-{token}-d-{pid}"), "CLI attachment retained shell state")
        h.pass_check("agent open rejected a live owner and attached the background shell")
    finally:
        if control:
            control.close()
        h.cleanup()
        # When Electron is stopped by cleanup, its PTY host can
        # still be serving this private profile. Use authenticated shutdown.
        if desktop and (profile / "desktop-host.json").exists():
            subprocess.run(["node", "-e", """
                const dir = process.env.FLOWMUX_DESKTOP_PROFILE
                const daemon = require('./daemon.cjs').profileHost(dir)
                if (daemon.resume) daemon.connect(dir, () => {}, () => {}, process.env).close()
            """], cwd=app, env=h.env, check=True, timeout=15)
            marker = profile / "desktop-host.json"
            if marker.is_file():
                pid = json.loads(marker.read_text())["pid"]
                wait(lambda: not agents.fixture.alive(pid), "Desktop PTY host shutdown", timeout=10)


if __name__ == "__main__":
    main()
