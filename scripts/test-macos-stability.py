#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Isolated macOS stress harness for flowmux over raw IPC. Never touches the user's session."""
import argparse, json, os, shutil, signal, socket, statistics, subprocess, sys, tempfile, threading, time
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

ROOT = None
SOCK = None
PROC = None
SAMPLES = []
LATENCIES = []
BASE_CHILDREN = None


class Fixture(BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):
        n = int(self.path.strip("/").split("?")[0] or 0) if self.path.strip("/").split("?")[0].isdigit() else 0
        body = ("<!doctype html><title>page {0}</title><h1>page {0}</h1><style>body{{height:3000px}}</style>".format(n)
                + "".join(f"<p id=p{i}><button>b{i}</button><input aria-label=f{i}></p>" for i in range(300))
                + "<canvas id=c width=800 height=600></canvas><script>const g=c.getContext('2d');let t=0;"
                "function f(){t++;g.fillStyle='hsl('+(t%360)+',80%,50%)';g.fillRect(0,0,800,600);requestAnimationFrame(f)};f();"
                "window.blob=new Array(2e5).fill('x').join('')</script>").encode()
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)


def rpc(verb, timeout=30, **fields):
    started = time.monotonic()
    req = {"id": 1, "kind": "request", "verb": verb, **fields}
    with socket.socket(socket.AF_UNIX) as s:
        s.settimeout(timeout)
        s.connect(str(SOCK))
        s.sendall((json.dumps(req) + "\n").encode())
        line = s.makefile("rb").readline()
    if not line:
        raise RuntimeError(f"GUI closed IPC during {verb}")
    resp = json.loads(line)
    if resp.get("kind") == "error" or "error" in resp:
        raise RuntimeError(f"{verb} failed: {resp}")
    LATENCIES.append(time.monotonic() - started)
    return resp.get("payload", resp)


def tree():
    return rpc("workspace_tree")["tree"]["workspaces"]


def sample(label):
    global BASE_CHILDREN
    pid = PROC.pid
    deadline = time.monotonic() + 10
    while True:
        children = subprocess.run(["pgrep", "-P", str(pid)], capture_output=True, text=True).stdout.split()
        if BASE_CHILDREN is None or len(children) <= BASE_CHILDREN:
            break
        alive()
        assert time.monotonic() < deadline, f"children did not settle after {label}: {children}"
        time.sleep(.05)
    if BASE_CHILDREN is None:
        BASE_CHILDREN = len(children)
    time.sleep(.25)
    ps = subprocess.run(["ps", "-o", "rss=,vsz=", "-p", str(pid)], capture_output=True, text=True).stdout.split()
    threads = subprocess.run(["ps", "-M", "-p", str(pid)], capture_output=True, text=True).stdout.count("\n") - 1
    descriptors = subprocess.run(["lsof", "-a", "-p", str(pid), "-Ff"],
                                 capture_output=True, text=True, check=True).stdout.splitlines()
    fds = sum(line.startswith("f") and line[1:].isdigit() for line in descriptors)
    row = {"t": round(time.time(), 1), "label": label, "rss_mib": round(int(ps[0]) / 1024, 1),
           "vsz_mib": round(int(ps[1]) / 1024), "threads": threads, "fds": fds, "children": len(children)}
    SAMPLES.append(row)
    print(json.dumps(row), flush=True)
    (ROOT / "samples.jsonl").open("a").write(json.dumps(row) + "\n")
    return row


def alive():
    rc = PROC.poll()
    if rc is not None:
        print(f"!!! GUI EXITED rc={rc}", flush=True)
        print((ROOT / "gui.log").read_text()[-4000:])
        sys.exit(2)


def ws_pane(ws_id):
    for ws in tree():
        if ws["id"] == ws_id:
            return ws["panes"]
    raise RuntimeError("workspace gone")


def wait_screen(pane, needle, timeout=60):
    end = time.monotonic() + timeout
    while time.monotonic() < end:
        text = rpc("pane_read_screen", pane=pane).get("screen") or rpc("pane_read_screen", pane=pane)
        if needle in json.dumps(text):
            return True
        time.sleep(0.2)
    return False


def scenario_terminal(ws, cycles, lines):
    for i in range(cycles):
        alive()
        s = rpc("surface_create", workspace=ws, cwd=None)
        pane, surface = s["surface_created"]["pane"], s["surface_created"]["id"]
        time.sleep(0.3)
        marker = f"DO{i}NE"
        cmd = (f"yes 'line of output with some text and escape \\033[31mred\\033[0m' | head -n {lines}; "
               f"for k in $(seq 1 200); do printf '\\033]0;title %s\\007' $k; done; printf 'DO%sNE\\n' {i}\n")
        rpc("pane_send_keys", pane=pane, keys=cmd)
        assert wait_screen(pane, marker), "terminal output did not drain"
        rpc("surface_close", pane=pane, surface=surface)
        sample(f"terminal{i}")


def scenario_split(ws, cycles, depth):
    for i in range(cycles):
        alive()
        base = ws_pane(ws)[0]["id"]
        created = []
        pane = base
        for d in range(depth):
            r = rpc("pane_split", pane=pane, direction="horizontal" if d % 2 else "vertical")
            pane = r["pane_split_done"]["new_pane"]
            created.append(pane)
            rpc("pane_resize", pane=pane, ratio=0.3 + 0.1 * (d % 5))
        time.sleep(0.5)
        for p in reversed(created):
            rpc("pane_close", pane=p)
        sample(f"split{i}")


def scenario_browser(ws, cycles, port, navs):
    for i in range(cycles):
        alive()
        pane = ws_pane(ws)[0]["id"]
        r = rpc("browser_open", url=f"http://127.0.0.1:{port}/0", target_pane=pane, direction="horizontal")
        bpane = r["browser_pane_opened"]["pane"]
        for n in range(navs):
            rpc("browser_navigate", pane=bpane, url=f"http://127.0.0.1:{port}/{n + 1}")
            ready = rpc("browser_wait", pane=bpane, condition={"Text": f"page {n + 1}"},
                        timeout_ms=10000, poll_ms=100)
            assert ready["browser_bool_result"]["value"], ready
            assert rpc("browser_title", pane=bpane)["browser_result"]["value"] == f"page {n + 1}"
            assert "b299" in rpc("browser_snapshot", pane=bpane)["browser_result"]["value"]
        rpc("pane_close", pane=bpane)
        sample(f"browser{i}")


def scenario_agents(ws, cycles):
    panes = ws_pane(ws)
    pane = panes[0]["id"]
    surface = panes[0]["tabs"][0]["id"]
    statuses = ["working", "idle", "blocked", "done"]
    seq = 0
    for i in range(cycles):
        alive()
        for k in range(200):
            seq += 1
            rpc("agent_activity_update", pane=pane, surface=surface, agent=["claude", "codex"][k % 2],
                status=statuses[k % 4], source="flowmux:hook", seq=seq, custom_status=f"step {seq} " + "x" * (k % 50),
                session_id=f"sess-{seq % 7}", session_name=f"name-{seq}", pid=os.getpid())
            if k % 20 == 0:
                rpc("agent_session_update", agent="claude", surface=surface, session_id=f"sess-{seq}")
        sample(f"agents{i}")
    rpc("agent_activity_update", pane=pane, surface=surface, agent="claude", status=None, source="flowmux:hook", seq=seq + 1)


def scenario_journey(chat, wait_for, chats, terminal, original, project):
    (_, _, queued), (right, _, stopped) = chats
    assert chat("send", queued, text="first")["result"] == "sent"
    assert chat("send", queued, text="second")["result"] == "queued"
    assert chat("send", stopped, text="cancel")["result"] == "sent"
    wait_for("working", lambda: chat("status", stopped)["state"] == "working")
    assert chat("stop", stopped)["result"] == "stopping"
    rpc("workspace_focus", workspace=project)

    def write_page(n):
        rpc("pane_send_keys", pane=terminal, keys=(
            f"printf '<title>v{n}</title><h1>revision {n}</h1>' > preview.html; printf 'written-%s-ok\\n' {n}\n"))
        assert wait_screen(terminal, f"written-{n}-ok")

    class Preview(BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write((ROOT / "preview.html").read_bytes())

    def serve(port):
        server = ThreadingHTTPServer(("127.0.0.1", port), Preview)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        return server

    def shows(n, timeout=10000):
        return rpc("browser_wait", pane=browser, condition={"Text": f"revision {n}"},
                   timeout_ms=timeout, poll_ms=100)["browser_bool_result"]["value"]

    write_page(1)
    server = serve(0)
    port = server.server_port
    url = f"http://127.0.0.1:{port}/"
    try:
        browser = rpc("browser_open", url=url, target_pane=terminal, direction="vertical")["browser_pane_opened"]["pane"]
        assert shows(1)
        wait_for("queue drained", lambda: chat("status", queued)["state"] == "ready"
                 and len(chat("read", queued, turns=3)["turns"]) == 2)
        turns = chat("read", queued, turns=3)["turns"]
        assert [(t["answer"], t["status"]) for t in turns] == [("reply-first", "Completed"), ("reply-second", "Completed")]
        wait_for("stop", lambda: chat("status", stopped)["state"] == "ready")
        assert chat("read", stopped, turns=1)["turns"][-1]["status"] == "Stopped"
        assert chat("send", stopped, text="resume 한글")["result"] == "sent"
        # Only suspend this harness's GUI. Its Agent Host continues to run.
        PROC.send_signal(signal.SIGSTOP)
        try:
            time.sleep(2)
        finally:
            PROC.send_signal(signal.SIGCONT)
        wait_for("GUI resumed", lambda: chat("status", stopped)["state"] == "ready")
        turn = chat("read", stopped, turns=1)["turns"][-1]
        assert (turn["answer"], turn["status"]) == ("reply-resume 한글", "Completed"), turn
        print("CHAT_BACKGROUND_STOP_RESUME_OK")

        server.shutdown()
        server.server_close()
        write_page(2)
        rpc("browser_navigate", pane=browser, url=url + "?offline")
        assert not shows(2, 1500)
        assert "pong" in rpc("ping")
        server = serve(port)
        rpc("browser_navigate", pane=browser, url=url + "?retry")
        assert shows(2) and rpc("browser_title", pane=browser)["browser_result"]["value"] == "v2"
        try:
            chat("send", target={"surface": queued, "pane": right}, text="wrong-target")
        except RuntimeError as error:
            assert "not in pane" in str(error), error
        else:
            raise AssertionError("cross-pane send accepted")
        assert chat("read", queued, turns=3)["turns"] == turns
        rpc("workspace_focus", workspace=original)
        assert shows(2)
        rpc("pane_close", pane=browser)
        print("LOCAL_PREVIEW_RECOVERY_AND_CROSS_PANE_REJECTION_OK")
    finally:
        server.shutdown()
        server.server_close()


def scenario_chat(pane, other, providers, args, port, original, project):
    journey = args.only == "journey"
    cycles = 1 if journey else args.cycles
    mixed_minutes = args.mixed_minutes

    def chat(op, surface=None, **fields):
        if surface:
            fields["target"] = {"surface": surface}
        return rpc("chat", request={"op": op, **fields})["chat"]["value"]

    def wait_for(label, predicate):
        deadline = time.monotonic() + 90
        while not predicate():
            alive()
            assert time.monotonic() < deadline, (label, chat("list"))
            time.sleep(.08)

    if project:
        terminal = ws_pane(project)[0]["id"]
        started = time.monotonic()
    for cycle in range(cycles):
        chats = [(p, agent, chat("new", pane=p, agent=agent, cwd=str(ROOT))["surface"])
                 for p, agent in [(pane, "Gemini"), (other, "OpenCode")]]
        for _, agent, surface in chats:
            wait_for(f"{agent} ready", lambda: chat("status", surface)["state"] == "ready")
        if journey:
            scenario_journey(chat, wait_for, chats, terminal, original, project)
        if mixed_minutes:
            rpc("workspace_focus", workspace=project)
            rpc("pane_send_keys", pane=terminal, keys=(
                f"yes output | head -n 100000; echo {cycle} > preview.txt; printf 'DONE-%s-END\\n' {cycle}\n"))
        if not journey:
            for _, agent, surface in chats:
                assert chat("send", surface, text=f"{agent}-{cycle}")["result"] == "sent"
        if mixed_minutes:
            browser = rpc("browser_open", url=f"http://127.0.0.1:{port}/{cycle}", target_pane=terminal,
                          direction="horizontal")["browser_pane_opened"]["pane"]
            ready = rpc("browser_wait", pane=browser, condition={"Text": f"page {cycle}"},
                        timeout_ms=15000, poll_ms=100)
            assert ready["browser_bool_result"]["value"], ready
            assert rpc("browser_title", pane=browser)["browser_result"]["value"] == f"page {cycle}"
            assert wait_screen(terminal, f"DONE-{cycle}-END")
            assert (ROOT / "preview.txt").read_text().strip() == str(cycle)
            rpc("pane_close", pane=browser)
            rpc("workspace_focus", workspace=original)
            deadline = started + mixed_minutes * 60 * (cycle + 1) / cycles
            while time.monotonic() < deadline:
                time.sleep(min(30, max(0, deadline - time.monotonic())))
                alive()
                assert "pong" in rpc("ping")
                assert len(chat("list")) == 2
        for p, agent, surface in chats:
            def answered():
                last = chat("status", surface).get("last_turn") or {}
                return last.get("answer") == f"reply-{agent}-{cycle}" and last.get("status") == "Completed"
            if not journey:
                wait_for(f"{agent} answer in its tab", answered)
            assert chat("end", surface)["result"] == "ending"
            wait_for(f"{agent} offline", lambda: chat("status", surface)["state"] == "offline")
            rpc("surface_close", pane=p, surface=surface)
        wait_for("both tabs removed", lambda: not chat("list"))
        responders = set((providers / "responders").read_text().split())
        assert len(responders) == 2 * (cycle + 1), responders
        live = subprocess.check_output(["ps", "-axo", "pid=,command="], text=True).splitlines()
        assert not any(line.strip().split(None, 1)[0] in responders and str(providers) in line
                       for line in live), "a closed chat's provider is still running"
        sample("journey" if journey else f"chat{cycle}")


def scenario_notify(ws, cycles):
    panes = ws_pane(ws)
    pane = panes[0]["id"]
    surface = panes[0]["tabs"][0]["id"]
    for i in range(cycles):
        alive()
        for k in range(100):
            rpc("notify", pane=pane, surface=surface, title=f"T{k}", body="body " * (k % 30), level=["info", "turn_completed"][k % 2])
        rpc("notifications_list", unread_only=False)
        rpc("notifications_clear")
        sample(f"notify{i}")


def scenario_ipc_flood(ws, cycles, threads, per):
    pane = ws_pane(ws)[0]["id"]
    def worker(n):
        for k in range(per):
            try:
                [lambda: rpc("ping"), lambda: rpc("workspace_tree"), lambda: rpc("pane_read_screen", pane=pane)][k % 3]()
            except Exception as e:
                return str(e)
        return None
    for i in range(cycles):
        alive()
        with ThreadPoolExecutor(threads) as ex:
            errs = [e for e in ex.map(worker, range(threads)) if e]
        sample(f"ipcflood{i} errs={len(errs)}")
        if errs:
            raise AssertionError(f"flood errors: {errs[:3]}")


def check_growth(rows):
    assert len(rows) >= 6, "need six settled samples"
    width = max(2, len(rows) // 3)
    changes = {key: statistics.median(row[key] for row in rows[-width:])
               - statistics.median(row[key] for row in rows[:width])
               for key in ("rss_mib", "threads", "fds", "children")}
    for key, limit in (("rss_mib", 64), ("threads", 4), ("fds", 4), ("children", 1)):
        assert changes[key] <= limit, f"settled {key} growth: {changes}"
    return changes


def self_check():
    row = dict(rss_mib=200, threads=20, fds=30, children=1)
    assert all(value == 0 for value in check_growth([row] * 6).values())
    for key, growth in (("rss_mib", 65), ("threads", 5), ("fds", 5), ("children", 2)):
        try:
            check_growth([row] * 3 + [dict(row, **{key: row[key] + growth})] * 3)
        except AssertionError:
            pass
        else:
            raise AssertionError(f"missed {key} growth")
    print("MACOS_STABILITY_SELF_CHECK_OK")


def main():
    global ROOT, SOCK, PROC
    ap = argparse.ArgumentParser()
    ap.add_argument("--gui", default="target/debug/flowmux")
    ap.add_argument("--cairo", action="store_true")
    ap.add_argument("--cycles", type=int, default=12)
    ap.add_argument("--mixed-minutes", type=int, default=0,
                    help="spread chat cycles across this many minutes with concurrent terminal and browser activity")
    ap.add_argument("--self-check", action="store_true")
    ap.add_argument("--only", default="", help="chat, journey or a comma-separated stress scenario list")
    ap.add_argument("--leaks", action="store_true")
    ap.add_argument("--hosted-terminals", action="store_true",
                    help="exercise chat alongside Agent Host terminals (with --only chat or journey)")
    a = ap.parse_args()
    if a.mixed_minutes < 0 or (a.mixed_minutes and a.only != "chat"):
        ap.error("--mixed-minutes requires --only chat and a positive duration")
    has_chat = a.only in ("chat", "journey")
    if a.hosted_terminals and not has_chat:
        ap.error("--hosted-terminals requires --only chat or --only journey")
    if not has_chat and a.only and not set(a.only.split(",")).issubset({"terminal", "split", "browser", "agents", "notify", "ipc"}):
        ap.error("unknown scenario")
    if a.self_check:
        self_check()
        return
    if sys.platform != "darwin" or a.cycles < 9:
        ap.error("requires macOS and at least 9 cycles (3 warm-up + 6 measured)")
    gui = Path(a.gui).resolve(strict=True)
    cli = gui.with_name("flowmuxctl")
    ROOT = Path(tempfile.mkdtemp(prefix="fm-stress-", dir="/tmp"))
    env = {k: v for k, v in os.environ.items() if not k.startswith("FLOWMUX_")}
    for key, child in [("FLOWMUX_RUNTIME_DIR", "run"), ("XDG_RUNTIME_DIR", "run"), ("XDG_CONFIG_HOME", "config"),
                       ("XDG_DATA_HOME", "data"), ("XDG_STATE_HOME", "state"), ("XDG_CACHE_HOME", "cache"), ("TMPDIR", "tmp")]:
        (ROOT / child).mkdir(mode=0o700, exist_ok=True)
        env[key] = str(ROOT / child)
    env["SHELL"] = "/bin/sh"
    # Not about the Agent Host: a Host kept for this window's terminals outlives it by seconds.
    env["FLOWMUX_LOCAL_TERMINALS"] = "1"
    if has_chat:
        if a.hosted_terminals:
            env.pop("FLOWMUX_LOCAL_TERMINALS")
        providers = ROOT / "providers"
        providers.mkdir()
        if a.mixed_minutes or a.only == "journey":
            (providers / "stream").touch()
        fixture = Path(__file__).parent / "fixtures/chat-echo-agent.py"
        for name in ("gemini", "opencode", "codex", "claude", "agy", "cline"):
            path = providers / name
            if name in ("gemini", "opencode"):
                shutil.copyfile(fixture, path)
            else:
                path.write_text("#!/bin/sh\nexit 1\n")
            path.chmod(0o700)
        env["PATH"] = os.pathsep.join(map(str, (providers, gui.parent, Path(sys.executable).parent,
                                                "/usr/bin", "/bin")))
        env["SHELL"] = "/usr/bin/false"
        config = ROOT / "config/flowmux"
        config.mkdir()
        (config / "options.json").write_text(json.dumps({"default_shell": "/bin/sh", "system_notifications_enabled": False}))
    env["HOME"] = str(ROOT / "home"); (ROOT / "home").mkdir(exist_ok=True)
    (ROOT / "state/flowmux").mkdir(parents=True, exist_ok=True)
    (ROOT / "state/flowmux/welcome-seen").touch()
    env["FLOWMUX_BUNDLED_CLI_PATH"] = str(cli)
    env["RUST_BACKTRACE"] = "1"
    env["GSK_RENDERER"] = "cairo" if a.cairo else "gl"
    server = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    log = (ROOT / "gui.log").open("w+")
    PROC = subprocess.Popen([str(gui)], cwd=ROOT, env=env, stdout=log, stderr=log)
    SOCK = ROOT / "run" / f"flowmux-{PROC.pid}.sock"
    print("root", ROOT, "pid", PROC.pid, flush=True)
    try:
        end = time.monotonic() + 60
        while not SOCK.exists():
            alive(); assert time.monotonic() < end; time.sleep(0.1)
        time.sleep(2)
        assert "pong" in rpc("ping")
        ws = rpc("workspace_create", name="stress", root=str(ROOT))["workspace_created"]["id"]
        rpc("workspace_focus", workspace=ws)
        project = None
        if a.mixed_minutes or a.only == "journey":
            project = rpc("workspace_create", name="preview", root=str(ROOT))["workspace_created"]["id"]
            rpc("workspace_focus", workspace=project)
            rpc("workspace_focus", workspace=ws)
        if has_chat:
            pane = ws_pane(ws)[0]["id"]
            other = rpc("pane_split", pane=pane, direction="vertical")["pane_split_done"]["new_pane"]
        time.sleep(1)
        sample("baseline")
        only = set(a.only.split(",")) if a.only else None
        def on(name):
            return only is None or name in only
        if has_chat:
            scenario_chat(pane, other, providers, a, server.server_port, ws, project)
        if on("terminal"): scenario_terminal(ws, a.cycles, 200000)
        if on("split"): scenario_split(ws, a.cycles, 6)
        if on("browser"): scenario_browser(ws, a.cycles, server.server_port, 6)
        if on("agents"): scenario_agents(ws, a.cycles)
        if on("notify"): scenario_notify(ws, a.cycles)
        if on("ipc"): scenario_ipc_flood(ws, a.cycles, 16, 100)
        time.sleep(3)
        sample("settled")
        alive()
        growth = {name: check_growth([row for row in SAMPLES if row["label"].startswith(name)][3:])
                  for name in ("terminal", "split", "browser", "agents", "notify", "ipcflood", "chat")
                  if any(row["label"].startswith(name) for row in SAMPLES)}
        summary = {"renderer": env["GSK_RENDERER"], "growth": growth,
                   "rpc_p95_ms": sorted(LATENCIES)[int(len(LATENCIES) * .95)] * 1000,
                   "rpc_max_ms": max(LATENCIES) * 1000}
        (ROOT / "summary.json").write_text(json.dumps(summary, indent=2) + "\n")
        print(json.dumps(summary), flush=True)
        if a.leaks:
            out = subprocess.run(["leaks", str(PROC.pid)], capture_output=True, text=True, timeout=600)
            (ROOT / "leaks.txt").write_text(out.stdout + out.stderr)
            assert out.returncode in (0, 1) and "leaks for" in out.stdout, out.stdout + out.stderr
            summary = [l for l in out.stdout.splitlines() if "leaks for" in l or "total leaked" in l]
            print("LEAKS:", summary, flush=True)
    finally:
        if SAMPLES:
            print("first/last:", SAMPLES[0], SAMPLES[-1], flush=True)
        if PROC.poll() is None:
            PROC.send_signal(signal.SIGTERM)
        try:
            rc = PROC.wait(20)
        except subprocess.TimeoutExpired:
            PROC.kill()
            PROC.wait()
            raise AssertionError("isolated GUI failed to stop")
        if has_chat:
            # launchd keeps jobs beyond the process lifetime. Only unload this test's job.
            for host_socket in (ROOT / "run").glob("flowmux-agent-host.*.sock.lock"):
                path = str(host_socket).removesuffix(".lock")
                label = "com.flowmux.agent-host-" + os.fsencode(path).hex()
                subprocess.run(["launchctl", "bootout", f"gui/{os.getuid()}/{label}"],
                               capture_output=True, timeout=15)
        server.shutdown()
        server.server_close()
        print("exit", rc, flush=True)
        txt = (ROOT / "gui.log").read_text()
        bad = [line for line in txt.splitlines()
               if "panick" in line or "CRITICAL" in line or "ERROR" in line]
        assert not bad, "\n".join(bad[:30])
    print("MACOS_STABILITY_OK", flush=True)


if __name__ == "__main__":
    main()
