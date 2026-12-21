#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Simulate agent workflows in an isolated Flowmux GUI and write results.json.

Baseline for every comparison: a plain terminal emulator running one agent CLI,
with no multiplexer and no browser tool. Measured values come from this run;
manual-operation counts are a stated model, never timed.
Uses the shared Xvfb/D-Bus/XDG harness; never touches a user's window.
"""
import argparse
import functools
import hashlib
import http.server
import importlib.util
import json
import platform
import re
import statistics
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("fixture", REPO / "scripts/test-ssh-workspace-gui.py")
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)

DOC_PAGES = [  # (path under the offline Rust docs, search pattern, text the answer must contain)
    ("std/vec/struct.Vec.html", "fn with_capacity(", "with at least the specified capacity"),
    ("std/collections/struct.HashMap.html", "fn contains_key", "contains a value for the specified key"),
    ("std/fs/struct.File.html", "fn sync_all(", "sync all OS-internal"),
    ("std/process/struct.Command.html", "fn current_dir", "working directory for the child process"),
    ("book/ch04-01-what-is-ownership.html", "Ownership Rules", "Each value in Rust has an owner"),
]


def stats(values):
    ordered = sorted(values)
    return {"n": len(ordered), "p50": round(statistics.median(ordered), 2),
            "min": round(ordered[0], 2), "max": round(ordered[-1], 2),
            "p95": round(ordered[max(0, -(-len(ordered) * 95 // 100) - 1)], 2)}


def reduction(before, after):
    return round((before - after) / before * 100, 1)


class Sim:
    def __init__(self, harness):
        self.h = harness
        self.socket = None
        self.calls = 0
        self.bytes = 0

    def cli(self, *args, as_json=True, check=True):
        argv = [self.h.args.cli, "--socket", str(self.socket)] + (["--json"] if as_json else []) + list(map(str, args))
        start = time.perf_counter_ns()
        done = subprocess.run(argv, env=self.h.env, capture_output=True, timeout=60)
        elapsed = (time.perf_counter_ns() - start) / 1e6
        self.calls += 1
        self.bytes += len(done.stdout)
        if check:
            assert done.returncode == 0, (args, done.stdout[-600:], done.stderr[-600:])
        return (json.loads(done.stdout) if as_json and done.stdout.strip() else done.stdout.decode()), elapsed

    def panes(self, workspace):
        tree, _ = self.cli("tree")
        return [pane["id"] for pane in next(w for w in tree["tree"]["workspaces"] if w["id"] == workspace)["panes"]]

    def workspace(self, name, root, background=True):
        root.mkdir(exist_ok=True)
        flags = ["--background"] if background else []
        created, _ = self.cli("workspace", "new", *flags, "--name", name, "--root", root)
        return created["workspace_created"]["id"]

    def run_in(self, pane, command):
        self.cli("send-keys", pane, command)
        self.cli("send-key", "Enter", "--pane", pane)

    def screen(self, pane):
        return self.cli("read-screen", pane, as_json=False)[0]

    # 1. Another terminal's long-running output: run, read, fix, rerun.
    def cross_pane_loop(self, root, repeats):
        project = root / "proj"
        (project / "fixes").mkdir(parents=True)
        (project / "run.sh").write_text(
            "n=$(ls fixes | wc -l)\ni=1\n"
            "while [ $i -le 30 ]; do echo \"[server] request $i handled\"; i=$((i+1)); done\n"
            "if [ \"$n\" -lt 4 ]; then echo \"ERROR E$((100+n)): handler_$n failed at src/handler_$n.rs:$((10+n))\"; "
            "echo \"RESULT run=$1 status=FAIL\"; else echo \"RESULT run=$1 status=PASS\"; fi\n")
        workspace = self.workspace("loop", project, background=False)
        server = self.terminal = self.panes(workspace)[0]
        self.cli("split", server, "--right")
        sink = next(p for p in self.panes(workspace) if p != server)
        fixture.wait_for(lambda: "$" in self.screen(server), "server shell prompt")
        scenarios = []
        for repeat in range(repeats):
            for fix in (project / "fixes").iterdir():
                fix.unlink()
            self.run_in(server, "clear")
            calls, read_bytes, start, errors = self.calls, self.bytes, time.perf_counter(), []
            for run in range(1, 6):
                tag = f"{repeat}-{run}"
                self.run_in(server, f"sh run.sh {tag}")
                deadline = time.monotonic() + 10
                while True:
                    text = self.screen(server)
                    found = re.search(rf"RESULT run={tag} status=(\w+)", text)
                    if found:
                        break
                    assert time.monotonic() < deadline, text[-400:]
                    time.sleep(.02)
                if found.group(1) == "FAIL":
                    error = re.findall(r"ERROR (E\d+): (\w+) failed at (\S+)", text)[-1]
                    errors.append(error[0])
                    (project / "fixes" / error[1]).touch()  # the agent's code fix
            assert found.group(1) == "PASS" and len(errors) == 4, (found.group(1), errors)
            scenarios.append({"elapsed_ms": (time.perf_counter() - start) * 1e3,
                              "cli_calls": self.calls - calls, "bytes": self.bytes - read_bytes})
        self.run_in(sink, "cat > /dev/null")
        time.sleep(.3)
        latency = {}
        for name, call in [("read-screen", lambda: self.cli("read-screen", server, as_json=False)),
                           ("send-keys", lambda: self.cli("send-keys", sink, "x")),
                           ("tree", lambda: self.cli("tree"))]:
            latency[name] = stats([call()[1] for _ in range(105)][5:])
        self.cli("send-keys", sink, "\\n\\x04")
        manual = 5 * 5  # per run: switch, select+copy, switch back, paste, rerun in the server terminal
        return {"scenario": "5 fix-and-rerun rounds against a server log in another terminal",
                "repeats": repeats, "manual_operations_plain_terminal_model": manual,
                "manual_operations_flowmux": 0,
                "elapsed_ms": stats([s["elapsed_ms"] for s in scenarios]),
                "cli_calls_per_scenario": stats([s["cli_calls"] for s in scenarios]),
                "bytes_per_scenario": stats([s["bytes"] for s in scenarios]),
                "cli_latency_ms": latency, "final_status": "PASS in every repeat"}

    # 2. Which of eight terminals just finished?
    def locate_finished(self, root, trials):
        panes = []
        for index in range(4):
            workspace = self.workspace(f"work-{index}", root / f"work-{index}")
            self.cli("split", self.panes(workspace)[0], "--right")
            panes += self.panes(workspace)
        assert len(panes) == 8
        for pane in panes:
            self.run_in(pane, "seq 1 60")
        time.sleep(1)
        latencies, listing_bytes, sample = [], [], None
        for trial in range(trials):
            self.cli("notifications", "clear")
            target = panes[(trial * 3) % 8]
            start = time.perf_counter()
            self.cli("notify-complete", "--pane", target, "--agent", "Claude")
            while True:
                listing, _ = self.cli("notifications", "list")
                raw = json.dumps(listing)
                if target in raw:
                    break
                assert time.perf_counter() - start < 5, raw[:400]
            latencies.append((time.perf_counter() - start) * 1e3)
            listing_bytes.append(len(raw))
            sample = sample or raw[:700]
        calls, start = self.calls, time.perf_counter()
        for pane in panes:
            self.screen(pane)
        # Byte totals are omitted: these shells hold little text, unlike a real agent screen.
        scan = {"cli_calls": self.calls - calls, "elapsed_ms": round((time.perf_counter() - start) * 1e3, 1)}
        self.cli("notifications", "clear")
        return {"scenario": "one of 8 terminals in 4 background workspaces reports completion",
                "trials": trials, "hook_call_to_listed_ms": stats(latencies),
                "notification_listing": {"cli_calls": 1, "bytes": stats(listing_bytes)},
                "screen_scan_of_all_panes": scan,
                "terminals_checked_plain_terminal_model": {"expected": 4.5, "worst": 8},
                "terminals_checked_flowmux": 1, "listing_sample": sample}

    # 3. Reference lookup in the in-app browser versus downloading the raw page.
    def reference_lookup(self, docs, terminal):
        handler = functools.partial(http.server.SimpleHTTPRequestHandler, directory=str(docs))
        handler.log_message = lambda *_: None
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        rows, browser = [], None
        try:
            for path, needle, answer in DOC_PAGES:
                url = f"http://127.0.0.1:{server.server_port}/{path}"
                raw_html = len(urllib.request.urlopen(url).read())
                if browser is None:
                    opened, _ = self.cli("browser", "open", url, "--pane", terminal)
                    browser = opened["browser_pane_opened"]["pane"]
                else:
                    self.cli("browser", "navigate", browser, url)
                for condition in (["--url", path], ["--ready-state", "complete"]):
                    waited, _ = self.cli("browser", "wait", browser, *condition, "--timeout-ms", "30000")
                    assert waited["browser_bool_result"]["value"], (path, condition)
                text_bytes, _ = self.cli("browser", "eval", browser,
                                         "new TextEncoder().encode(document.body.innerText).length")
                calls, used, start = self.calls, self.bytes, time.perf_counter()
                grep = self.cli("browser", "grep", browser, needle, as_json=False)[0]
                read = self.cli("browser", "read", browser, "--offset", json.loads(grep)["matches"][0]["offset"],
                                "--max-chars", "1500", as_json=False)[0]
                assert answer in read, (path, read[:300])  # the lookup must return the answer itself
                lookup = {"cli_calls": self.calls - calls, "bytes": self.bytes - used,
                          "elapsed_ms": round((time.perf_counter() - start) * 1e3, 1)}
                dense = self.cli("browser", "snapshot", browser, "--dense", "--viewport",
                                 "--max-nodes", "40", "--max-chars", "12000", as_json=False)[0]
                rows.append({"page": path, "lookup": needle, "answer_found": answer, "raw_html_bytes": raw_html,
                             "rendered_text_bytes": int(text_bytes["browser_result"]["value"]),
                             "flowmux_lookup": lookup, "dense_viewport_snapshot_bytes": len(dense.encode()),
                             "reduction_vs_raw_html_pct": reduction(raw_html, lookup["bytes"])})
        finally:
            server.shutdown()
            server.server_close()
        self.browser = browser
        raw, used =sum(r["raw_html_bytes"] for r in rows), sum(r["flowmux_lookup"]["bytes"] for r in rows)
        text = sum(r["rendered_text_bytes"] for r in rows)
        return {"scenario": "find one API detail on each of 5 offline Rust documentation pages",
                "pages": rows, "total_raw_html_bytes": raw, "total_rendered_text_bytes": text,
                "total_flowmux_lookup_bytes": used,
                "reduction_vs_raw_html_pct": reduction(raw, used),
                "reduction_vs_rendered_text_pct": reduction(text, used)}

    # 4. Page actions: whole-page snapshots and one call per step versus targeted, batched calls.
    #    Page construction follows scripts/benchmark-browser-control.py.
    def browser_actions(self, samples):
        def op(name, *args):
            out, _ = self.cli("browser", name, self.browser, *args)
            return next(iter(out.values()))["value"] if isinstance(out, dict) else out

        def measure(prepare, action):
            rows = []
            for index in range(samples + 3):
                prepared = prepare()
                calls, used, start = self.calls, self.bytes, time.perf_counter()
                action(prepared, index)
                rows.append(((time.perf_counter() - start) * 1e3, self.calls - calls, self.bytes - used))
            rows = rows[3:]
            return {"elapsed_ms": stats([r[0] for r in rows]),
                    "cli_calls": statistics.median(r[1] for r in rows),
                    "bytes": round(statistics.median(r[2] for r in rows))}

        def refs():
            return {meta["name"]: ref for ref, meta in json.loads(op("snapshot", "--compact"))["refs"].items()}

        results = {"samples": samples, "warmup": 3}
        op("eval", "document.body.innerHTML=Array.from({length:500},(_,i)=>'<button>Target '+i+'</button>"
                   "<p>Row '+i+' benchmark text</p>').join('');'ready'")

        def observe(args, expected):
            def action(_, index):
                assert len(json.loads(op(*args))["refs"]) == expected
            return measure(lambda: None, action)
        results["find_one_of_500"] = {
            "whole_page_snapshot": observe(["snapshot"], 500),
            "targeted_find": observe(["find", "--role", "button", "--name", "Target 0", "--exact", "--compact"], 1)}

        op("eval", "document.body.innerHTML=Array.from({length:5},(_,i)=>'<label>Field '+i+"
                   "'<input id=f'+i+'></label>').join('');'ready'")

        def fill(batch):
            def action(fields, index):
                values = [f"value-{index}-{i}" for i in range(5)]
                if batch:
                    done = json.loads(op("form", json.dumps([{"target": ref, "action": {"fill": value}}
                                                             for ref, value in zip(fields, values)])))
                    assert [item["status"] for item in done["fields"]] == ["verified"] * 5, done
                else:
                    for ref, value in zip(fields, values):
                        op("fill", ref, value)
                calls, used = self.calls, self.bytes  # the check below is not part of the measured action
                assert json.loads(op("eval", "JSON.stringify(Array.from({length:5},(_,i)=>"
                                             "document.getElementById('f'+i).value))")) == values
                self.calls, self.bytes = calls, used
            def prepare():
                names = refs()
                return [names[f"Field {i}"] for i in range(5)]
            return measure(prepare, action)
        results["fill_5_fields"] = {"one_call_per_field": fill(False), "form_batch": fill(True)}

        def wait(polling):
            def action(_, index):
                if polling:
                    while "finished" not in op("snapshot", "--compact"):
                        time.sleep(.025)
                else:
                    assert op("wait", "--text", "finished", "--poll-ms", "25", "--timeout-ms", "5000")
            return measure(lambda: op("eval", "document.body.innerHTML='<p id=result>pending</p>';"
                                              "setTimeout(()=>result.textContent='finished',250);'scheduled'"), action)
        results["wait_for_250ms_change"] = {"snapshot_polling": wait(True), "typed_wait": wait(False)}
        for case in ("find_one_of_500", "fill_5_fields", "wait_for_250ms_change"):
            before, after = results[case].values()
            results[case]["reduction_pct"] = {key: reduction(before[key], after[key]) for key in ("cli_calls", "bytes")}
            results[case]["reduction_pct"]["elapsed_p50"] = reduction(before["elapsed_ms"]["p50"], after["elapsed_ms"]["p50"])
        return results

    def restored_directories(self):
        """Ask every restored terminal where it is; each must answer its workspace root."""
        tree, _ = self.cli("tree")
        verified = 0
        for workspace in tree["tree"]["workspaces"]:
            self.cli("workspace", "focus", workspace["id"])
            for pane in workspace["panes"]:
                if pane["tabs"][0]["kind"] != "terminal":
                    continue
                expected = f"CWD:{workspace['root']}:END"

                def answered():
                    self.run_in(pane["id"], "echo CWD:$PWD:END")
                    time.sleep(.5)
                    return expected in self.screen(pane["id"]).replace("\n", "")
                fixture.wait_for(answered, f"restored terminal in {workspace['root']}", timeout=20)
                verified += 1
        return verified

    # 5. Close the window and start again: is the layout back without typing anything?
    def restore(self, process, rounds):
        def shape():
            tree, _ = self.cli("tree")
            return sorted((w["id"], w["root"], len(w["panes"])) for w in tree["tree"]["workspaces"])
        expected = shape()
        terminals = sum(count for _, _, count in expected)
        self.h.close_window(process)
        times = []
        for index in range(rounds):
            with (self.h.root / f"restore-{index}.log").open("w") as log:
                start = time.perf_counter()
                process = self.h.spawn([self.h.args.gui], stdout=log, stderr=log, cwd=self.h.root)
            self.socket = self.h.root / f"run/flowmux-{process.pid}.sock"
            while True:
                assert process.poll() is None, "GUI exited during restore"
                assert time.perf_counter() - start < 60, "restore timeout"
                try:
                    if self.socket.exists() and shape() == expected:
                        break
                except (AssertionError, OSError, ValueError):
                    pass
                time.sleep(.01)
            times.append((time.perf_counter() - start) * 1e3)
            time.sleep(1)
            if index == rounds - 1:
                verified = self.restored_directories()
            self.h.close_window(process)
        return {"scenario": "relaunch after closing the window", "rounds": rounds,
                "workspaces": len(expected), "panes": terminals,
                "launch_to_restored_layout_ms": stats(times),
                "terminals_in_their_workspace_directory_after_restore": verified,
                "manual_commands_plain_terminal_model": terminals * 2,  # open a tab + cd, per terminal
                "manual_commands_flowmux": 0}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--gui", required=True)
    parser.add_argument("--cli", required=True)
    parser.add_argument("--docs", required=True, help="offline Rust documentation html directory")
    parser.add_argument("--output", required=True)
    parser.add_argument("--protected-pid", type=int, action="append", default=[])
    args = parser.parse_args()
    for name in ("gui", "cli", "docs"):
        setattr(args, name, str(Path(getattr(args, name)).resolve(strict=True)))
    harness = fixture.Harness(args)
    sim = Sim(harness)
    results = {"started_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
               "baseline": "plain terminal emulator + one agent CLI, no multiplexer, no browser tool",
               "binary": {name: {"path": getattr(args, name),
                                 "sha256": hashlib.sha256(Path(getattr(args, name)).read_bytes()).hexdigest()}
                          for name in ("gui", "cli")},
               "version": subprocess.run([args.cli, "--version"], capture_output=True, text=True).stdout.strip(),
               "repo_head": subprocess.run(["git", "-C", str(REPO), "rev-parse", "HEAD"],
                                           capture_output=True, text=True).stdout.strip(),
               "host": {"kernel": platform.release(), "machine": platform.machine(),
                        "display": "Xvfb 1600x1000, GSK_RENDERER=cairo"}}
    try:
        shell = harness.root / "clean-shell"
        shell.write_text("#!/bin/sh\nexec /bin/bash --noprofile --norc\n")
        shell.chmod(0o755)
        config = harness.root / "config/flowmux"
        config.mkdir()
        (config / "options.json").write_text(json.dumps({"default_shell": str(shell), "usage_bar_enabled": False}))
        harness.start_display()
        process, sim.socket = harness.window("simulation")
        results["cross_pane_loop"] = sim.cross_pane_loop(harness.root, repeats=10)
        results["locate_finished"] = sim.locate_finished(harness.root, trials=30)
        results["reference_lookup"] = sim.reference_lookup(Path(args.docs), sim.terminal)
        results["browser_actions"] = sim.browser_actions(samples=20)
        results["restore"] = sim.restore(process, rounds=5)
        harness.pass_check("all five scenarios completed")
    finally:
        Path(args.output).write_text(json.dumps(results, ensure_ascii=False, indent=2) + "\n")
        harness.cleanup()


if __name__ == "__main__":
    main()
