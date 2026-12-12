#!/usr/bin/env python3
# SPDX-License-Identifier: GPL-3.0-or-later
"""ACP subprocess for the isolated chat lifecycle test."""
import json
import os
from pathlib import Path
import sys
import time
import uuid


def reply(**frame):
    print(json.dumps({"jsonrpc": "2.0", **frame}), flush=True)


def main():
    if "--help" in sys.argv:
        print("opencode acp --acp")
        return
    if not any(arg in ("acp", "--acp") for arg in sys.argv[1:]):
        return
    session = str(uuid.uuid4())
    for line in sys.stdin:
        frame = json.loads(line)
        if "id" not in frame:
            continue
        method = frame.get("method")
        result = {}
        if method == "initialize":
            result = {"protocolVersion": 1, "agentCapabilities": {"loadSession": True}}
        elif method == "session/new":
            result = {"sessionId": session}
        elif method == "session/prompt":
            with (Path(__file__).parent / "responders").open("a") as stream:
                print(os.getpid(), file=stream)
            text = "".join(item.get("text", "") for item in frame["params"]["prompt"])
            chunks = ["reply-", text] if (Path(__file__).parent / "stream").exists() else ["reply-" + text]
            for chunk in chunks:
                reply(method="session/update", params={
                    "sessionId": session, "update": {"sessionUpdate": "agent_message_chunk",
                                                    "content": {"type": "text", "text": chunk}}})
                if chunk == "reply-":
                    time.sleep(.3)
            result = {"stopReason": "end_turn"}
        reply(id=frame["id"], result=result)


if __name__ == "__main__":
    main()
