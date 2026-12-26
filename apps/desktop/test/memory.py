#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Sample the desktop process tree during terminal, mixed or scaling workloads."""
import argparse
import ctypes
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


if os.uname().sysname == "Darwin":
    rusage = ctypes.CDLL(None).proc_pid_rusage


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
    result = {i: rows[i] for i in ids if i in rows}
    if os.uname().sysname == "Darwin":
        # sys/resource.h: 16-byte UUID and 18 counters in rusage_info_v2.
        info = (ctypes.c_uint64 * 20)()
        for pid, row in result.items():
            if not rusage(pid, 2, ctypes.byref(info)):
                row["footprint_kib"] = info[9] // 1024
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--mixed", action="store_true")
    mode.add_argument("--endurance", action="store_true")
    mode.add_argument("--scale", action="store_true")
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
    if args.scale:
        env["FLOWMUX_BENCH_LAYOUT"] = "scale"
    if args.endurance:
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
                    footprints = []
                    for _ in range(5):
                        rows = tree(child.pid, meta["roles"])
                        seen.update(rows)
                        host = json.loads((profile / "desktop-host.json").read_text())["pid"]
                        assert rows[host]["parent"] == child.pid
                        for pid in meta["shells"]:
                            assert rows[pid]["parent"] == host and rows[pid]["role"] == "bash", rows
                        samples.append(sum(row["rss_kib"] for row in rows.values()) / 1024)
                        if all("footprint_kib" in row for row in rows.values()):
                            footprints.append(sum(row["footprint_kib"] for row in rows.values()) / 1024)
                        print(json.dumps(dict(stage=stage.stem, processes=rows,
                                              seconds=time.monotonic() - start)), file=log, flush=True)
                        time.sleep(0.25)
                    footprint = (f", {statistics.median(footprints):.1f} MiB footprint"
                                 if len(footprints) == len(samples) else "")
                    print(stage.stem, round(statistics.median(samples), 1), "MiB RSS" + footprint, flush=True)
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
