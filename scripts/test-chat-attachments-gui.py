#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Accept and cancel the chat attachment chooser in an isolated Linux desktop."""
import argparse
from contextlib import closing
import importlib.util
import os
from pathlib import Path
import shutil
import sys

from Xlib import X, XK, display
from Xlib.ext import xtest

from agent_host_protocol import SOCKET_NAME

sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("fixture", Path(__file__).with_name("test-ssh-workspace-gui.py"))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def exercise(h):
    home = h.root / "home"
    home.mkdir()
    agent = h.root / "gemini"
    shutil.copyfile(Path(__file__).parent / "fixtures/chat-echo-agent.py", agent)
    agent.chmod(0o700)
    h.env.update(GTK_A11Y="atspi", GDK_DEBUG="no-portals", LC_ALL="C.UTF-8", HOME=str(home),
                 PATH=str(h.root) + os.pathsep + h.env["PATH"])
    h.start_display()
    import gi
    gi.require_version("Atspi", "2.0")
    from gi.repository import Atspi

    process, socket = h.window("chat-attachments")
    ws = h.rpc(socket, "workspace_create", name="Attachments", root=str(h.root))["workspace_created"]["id"]
    h.rpc(socket, "workspace_focus", workspace=ws)
    pane = h.workspace(socket, ws)["panes"][0]["id"]
    with (h.root / "host.log").open("w") as log:
        host_socket = h.root / "run" / SOCKET_NAME
        h.spawn([str(Path(h.args.cli).with_name("flowmux-daemon")), "--agent-host", "--socket", str(host_socket)],
                stdout=log, stderr=log)
    fixture.wait_for(host_socket.exists, "isolated Agent Host")

    def chat(op, **fields):
        return h.rpc(socket, "chat", request={"op": op, **fields})["chat"]["value"]

    project = h.root / "project"
    project.mkdir()
    alias = h.root / "project-link"
    alias.symlink_to(project, target_is_directory=True)
    surface = chat("new", pane=pane, agent="Gemini", cwd=str(alias))["surface"]
    target = {"surface": surface}
    fixture.wait_for(lambda: chat("status", target=target)["state"] == "ready", "chat ready")

    def walk(node):
        node.clear_cache()
        yield node
        for index in range(node.get_child_count()):
            child = node.get_child_at_index(index)
            if child:
                yield from walk(child)

    def visible(predicate):
        return next((node for node in walk(Atspi.get_desktop(0)) if node.get_process_id() == process.pid
                     and node.get_state_set().contains(Atspi.StateType.SHOWING) and predicate(node)), None)

    def named(name):
        return fixture.wait_for(lambda: visible(lambda node: node.get_name() == name), name)

    def press(name):
        assert named(name).get_action_iface().do_action(0), name

    composer = named("Chat message")
    assert composer.get_editable_text_iface().set_text_contents("Draft ")
    press("Attach files")
    press("Cancel")
    fixture.wait_for(lambda: not visible(lambda node: node.get_name() == "Attach Files"
                                       and node.get_role() == Atspi.Role.DIALOG), "chooser dismissed")
    assert Atspi.Text.get_text(composer, 0, -1) == "Draft "

    document = project / "attachment.txt"
    document.write_text("Attachment fixture")
    press("Attach files")
    chooser = named("Attach Files")
    with closing(display.Display(h.env["DISPLAY"])) as connection:
        def chooser_window():
            return next((window for window in connection.screen().root.query_tree().children
                         if window.get_attributes().map_state == X.IsViewable
                         and window.get_wm_name() == "Attach Files"), None)

        window = fixture.wait_for(chooser_window, "attachment chooser window")
        window.set_input_focus(X.RevertToParent, X.CurrentTime)
        connection.sync()

        def keys(*names):
            codes = [connection.keysym_to_keycode(XK.string_to_keysym(name)) for name in names]
            for code in codes:
                xtest.fake_input(connection, X.KeyPress, code)
            for code in reversed(codes):
                xtest.fake_input(connection, X.KeyRelease, code)
            connection.sync()

        # X focus can arrive before GTK has focused the chooser's file list.
        def focused(role):
            return next((node for node in walk(chooser) if node.get_role() == role
                         and node.get_state_set().contains(Atspi.StateType.FOCUSED)), None)

        fixture.wait_for(lambda: focused(Atspi.Role.LIST), "attachment file list focus")
        keys("Control_L", "l")
        entry = fixture.wait_for(lambda: focused(Atspi.Role.TEXT), "file name entry")
        assert entry.get_editable_text_iface().set_text_contents(str(document))
        keys("Return")

    fixture.wait_for(lambda: Atspi.Text.get_text(composer, 0, -1) == "Draft @attachment.txt ",
                     "selected attachment inserted beside the draft")
    chat("end", target=target)
    fixture.wait_for(lambda: chat("status", target=target)["state"] == "offline", "chat ended")
    h.close_window(process)
    print("CHAT_ATTACHMENT_CHOOSER_OK", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gui", required=True)
    parser.add_argument("--cli", required=True)
    parser.add_argument("--protected-pid", action="append", type=int, default=[])
    args = parser.parse_args()
    args.gui = str(Path(args.gui).resolve(strict=True))
    args.cli = str(Path(args.cli).resolve(strict=True))
    harness = fixture.Harness(args)
    try:
        exercise(harness)
    finally:
        harness.cleanup()
