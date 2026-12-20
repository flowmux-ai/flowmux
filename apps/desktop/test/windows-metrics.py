#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Summarize timed memory.ps1 measurement folders. Use one revision per invocation."""
import argparse
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median


def read(path):
    with path.open(encoding="utf-8-sig", newline="") as stream:
        return list(csv.DictReader(line for line in stream if not line.startswith("#TYPE")))


def summarize(folder):
    memory = defaultdict(lambda: defaultdict(list))
    for row in read(folder / "raw.csv"):
        memory[row["stage"]][row["sample"]].append(row)
    activity = defaultdict(list)
    for row in read(folder / "activity.csv"):
        activity[row["stage"]].append(row)
    if memory.keys() != activity.keys() or "settled" not in activity:
        raise ValueError(f"Incomplete timed measurement in {folder}")
    for stage, rows in activity.items():
        samples = memory[stage]
        if [r["sample"] for r in rows] != ["1", "2", "3"] or set(samples) != {"1", "2", "3"}:
            raise ValueError(f"Expected three samples for {folder} {stage}")

        def mib(field="WorkingSetPrivate", electron=False, role=None):
            return median(
                sum(int(r[field]) for r in group
                    if (not electron or r["role"]) and (role is None or r["role"] == role))
                for group in samples.values()
            ) / 2**20

        first, last = rows[0], rows[-1]
        elapsed = int(last["elapsedMs"]) - int(first["elapsedMs"])
        gpu = first["gpuPid"] and all(r["gpuPid"] == first["gpuPid"] for r in rows)

        def rate(field):
            if all(r[field] for r in rows):
                delta = float(last[field]) - float(first[field])
                if delta >= 0 and elapsed > 0:
                    return delta * 1000 / elapsed
            return None

        dedicated = None
        if gpu and all(r["dedicated"] for r in rows):
            dedicated = median(int(r["dedicated"]) for r in rows) / 2**20
        yield stage, (mib(), mib(electron=True), mib("PrivateBytes"), dedicated,
                      rate("cpuMs"), rate("gpu3DMs") if gpu else None, mib(role="Tab"), mib(role=""))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    runs = [dict(summarize(folder)) for folder in parser.parse_args().folders]
    if any(run.keys() != runs[0].keys() for run in runs):
        parser.error("Compare runs with matching stages")
    print("stage,treeWSMiB,electronWSMiB,treePrivateMiB,dedicatedMiB,cpuMsPerSec,gpu3DMsPerSec,"
          "rendererWSMiB,nonElectronWSMiB")

    def report(name, rows):
        values = ("" if None in col else f"{median(col):.2f}" for col in zip(*rows))
        print(name, *values, sep=",")

    for stage in runs[0]:
        report(stage, [run[stage] for run in runs])
    minutes = [v for k, v in runs[0].items() if k.startswith("minute")]
    if len(runs) == 1 and len(minutes) >= 10:
        report("first5", minutes[:5])
        report("last5", minutes[-5:])


if __name__ == "__main__":
    main()
