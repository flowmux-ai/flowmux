#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""Count usage records on this machine; prints JSON. Reads only, aggregates only.

- wait_for_user: seconds from an agent's turn end to the user's next typed input.
  It includes reading and typing; it is not a before/after measurement.
- team_jobs: Team workspace delegations, request to result.
- flowmux_log_days: days on which the GUI wrote a log file.
"""
import collections
import datetime
import glob
import json
import os
import statistics
import sys

HOME = os.path.expanduser("~")
AUTOMATIC = ("<", "This session is being continued", "Caveat:", "[Request interrupted")
CAP = 600  # answers later than 10 minutes mean the user was away


def seconds(stamp):
    try:
        return datetime.datetime.fromisoformat(stamp.replace("Z", "+00:00")).timestamp()
    except (AttributeError, ValueError):
        return None


def typed(text):
    text = text.strip()
    return bool(text) and not text.startswith(AUTOMATIC) and "FLOWMUX_TEAM_JOB" not in text


def summary(values):
    present = sorted(v for v in values if v <= CAP)
    pick = lambda share: round(present[int(len(present) * share)])
    return {"samples": len(values), "within_10_min": len(present),
            "share_over_10_min_pct": round((len(values) - len(present)) / len(values) * 100, 1),
            "p25_s": pick(.25), "median_s": pick(.5), "p75_s": pick(.75),
            "median_all_s": round(statistics.median(values))}


def claude_waits():
    waits = []
    for path in glob.glob(f"{HOME}/.claude/projects/*/*.jsonl"):
        ended = None
        for line in open(path, errors="ignore"):
            try:
                row = json.loads(line)
            except ValueError:
                continue
            if row.get("isSidechain"):
                continue
            content = (row.get("message") or {}).get("content")
            if row.get("type") == "assistant":
                ended = seconds(row.get("timestamp")) or ended
            elif row.get("type") == "user" and not row.get("isMeta"):
                parts = content if isinstance(content, list) else [{"type": "text", "text": content or ""}]
                if any(isinstance(p, dict) and p.get("type") == "tool_result" for p in parts):
                    continue
                text = " ".join(p.get("text", "") for p in parts if isinstance(p, dict))
                now = seconds(row.get("timestamp"))
                if typed(text) and ended and now and now > ended:
                    waits.append(now - ended)
                ended = None
    return waits


def codex_waits():
    waits = []
    for path in glob.glob(f"{HOME}/.codex/sessions/**/*.jsonl", recursive=True):
        ended = None
        for line in open(path, errors="ignore"):
            if '"task_complete"' not in line and '"user_message"' not in line:
                continue
            try:
                row = json.loads(line)
            except ValueError:
                continue
            payload, now = row.get("payload") or {}, seconds(row.get("timestamp"))
            if payload.get("type") == "task_complete":
                ended = now
            elif payload.get("type") == "user_message":
                if typed(str(payload.get("message", ""))) and ended and now and now > ended:
                    waits.append(now - ended)
                ended = None
    return waits


def team_jobs(until):
    rows = []
    for path in glob.glob(f"{HOME}/.local/state/flowmux/team-jobs/*/job.json"):
        job = json.load(open(path))
        folder = os.path.dirname(path)
        if job["created_at"] > until:
            continue
        try:
            state = json.load(open(f"{folder}/status.json")).get("state")
        except (OSError, ValueError):
            state = None
        # created_at is rewritten by follow-ups, so time the request file against the result file.
        task, result = f"{folder}/task.txt", f"{folder}/result.md"
        minutes = ((os.path.getmtime(result) - os.path.getmtime(task)) / 60
                   if os.path.exists(result) and os.path.exists(task) else None)
        rows.append((job.get("agent"), "review" in str(job.get("role", "")).lower(), state, minutes))
    done = sorted(m for _, _, state, m in rows if state == "completed" and m is not None and m > 0)
    return {"jobs": len(rows), "by_worker": dict(collections.Counter(r[0] for r in rows)),
            "review_roles": sum(r[1] for r in rows),
            "completed": sum(r[2] == "completed" for r in rows),
            "request_to_result_minutes": {"n": len(done), "p25": round(done[len(done) // 4], 1),
                                          "median": round(statistics.median(done), 1),
                                          "p75": round(done[len(done) * 3 // 4], 1)}}


def log_days():
    days = sorted({name.rsplit(".", 1)[-1] for name in os.listdir(f"{HOME}/.local/state/flowmux/logs")
                   if name.startswith("flowmux.log.")})
    return {"days": len(days), "first": days[0], "last": days[-1]}


def main():
    until = datetime.datetime(2026, 11, 13, tzinfo=datetime.timezone(datetime.timedelta(hours=9))).timestamp()
    json.dump({"collected": datetime.date.today().isoformat(),
               "wait_for_user": {"rule": "turn end to next typed user input; automatic turns excluded; "
                                         "percentiles over answers within 10 minutes",
                                 "claude_code": summary(claude_waits()), "codex": summary(codex_waits())},
               "team_jobs_until_2026-11-12": team_jobs(until),
               "flowmux_log_days": log_days()}, sys.stdout, ensure_ascii=False, indent=2)
    print()


if __name__ == "__main__":
    main()
