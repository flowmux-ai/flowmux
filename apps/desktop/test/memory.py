#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Sample the Unix process tree for the same hidden workloads as memory.ps1."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def tree(root, roles):
    lines = subprocess.check_output(
        ["ps", "-axo", "pid=,ppid=,rss=,%cpu=,comm="], text=True
    ).splitlines()
    rows = {}
    for line in lines:
        pid, parent, rss, cpu, name = line.split(None, 4)
        rows[int(pid)] = dict(parent=int(parent), rss_kib=int(rss), cpu=float(cpu),
                              role=roles.get(pid, Path(name).name.lstrip("-")))
    ids = {root, *map(int, roles)}
    while more := {i for i, row in rows.items() if row["parent"] in ids} - ids:
        ids.update(more)
    return {i: rows[i] for i in ids if i in rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mixed", action="store_true")
    parser.add_argument("--endurance", action="store_true")
    parser.add_argument("--disable-gpu", action="store_true")
    args = parser.parse_args()
    os.chdir(Path(__file__).resolve().parents[1])
    # A cold Electron install can print a download notice before the executable.
    executable = subprocess.check_output(
        ["node", "-p", "require('electron')"], text=True
    ).splitlines()[-1]
    profile = Path(tempfile.mkdtemp(prefix="fm-bench-", dir="/tmp")).resolve()
    print("Measurement folder", profile, flush=True)
    env = dict(os.environ, HOME=str(profile), FLOWMUX_DESKTOP_PROFILE=str(profile),
               FLOWMUX_DESKTOP_CWD=str(profile), FLOWMUX_DESKTOP_SHELL="/bin/bash",
               TMPDIR="/tmp", LC_ALL="en_US.UTF-8" if os.uname().sysname == "Darwin" else "C.UTF-8")
    env.pop("ELECTRON_RUN_AS_NODE", None)
    cmd = [executable, "."]
    if args.disable_gpu:
        cmd.extend(["--disable-gpu", "--disable-webgl"])
    if args.mixed:
        env["FLOWMUX_DESKTOP_CWD"] = subprocess.check_output(
            ["node", "test/review-fixture.cjs", str(profile)], env=env, text=True
        ).strip()
        env.update(FLOWMUX_MIXED_BENCH="1", FLOWMUX_TEST_FEATURES="1")
        cmd.append("--integration-test")
        last = "browser"
    else:
        env.update(FLOWMUX_BENCH_SOAK="1", FLOWMUX_BENCH_LAYOUT="windows")
        cmd.append("--memory-test")
        last = "settled"
    if args.endurance:
        if args.mixed:
            parser.error("endurance requires the terminal workload")
        env["FLOWMUX_BENCH_ENDURANCE"] = "1"
    seen = set()
    start = time.monotonic()
    child = subprocess.Popen(cmd, env=env)
    try:
        with (profile / "raw.jsonl").open("w") as log:
            while child.poll() is None:
                if time.monotonic() - start > (2700 if args.endurance else 420):
                    raise TimeoutError("Benchmark did not exit")
                for stage in profile.glob("*.stage"):
                    ack = stage.with_suffix(".ok")
                    if ack.exists():
                        continue
                    meta = json.loads(stage.read_text())
                    assert meta["pid"] == child.pid
                    samples = []
                    for _ in range(5):
                        rows = tree(child.pid, meta["roles"])
                        seen.update(rows)
                        host = json.loads((profile / "desktop-host.json").read_text())["pid"]
                        assert rows[host]["parent"] == child.pid
                        for pid in meta["shells"]:
                            assert rows[pid]["parent"] == host and rows[pid]["role"] == "bash", rows
                        samples.append(sum(row["rss_kib"] for row in rows.values()) / 1024)
                        print(json.dumps(dict(stage=stage.stem, processes=rows,
                                              seconds=time.monotonic() - start)), file=log, flush=True)
                        time.sleep(0.25)
                    print(stage.stem, round(statistics.median(samples), 1), "MiB RSS", flush=True)
                    ack.touch()
                time.sleep(0.1)
        assert child.returncode == 0 and (profile / (last + ".ok")).exists()
        time.sleep(3)
        remaining = seen.intersection(map(int, subprocess.check_output(["ps", "-axo", "pid="]).split()))
        assert not remaining, remaining
        print("All sampled processes exited")
    finally:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(timeout=10)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()


if __name__ == "__main__":
    main()
