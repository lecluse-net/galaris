"""Synthetic MCP stdio endpoint used only by the Services test suite."""

import json
import os
import subprocess
import sys
import time
from pathlib import Path


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def main():
    assert os.environ["MCP_FIXTURE_VALUE"] == "synthetic configured"
    assert "MCP_FIXTURE_AMBIENT_SECRET" not in os.environ
    trace = Path(sys.argv[1])
    outcome = sys.argv[2]
    with trace.open("a", encoding="utf-8") as log:
        log.write("start\n")
    tool = {
        "name": "lookup",
        "description": "Retrieve a synthetic label.",
        "inputSchema": {"type": "object", "properties": {"code": {"type": "string"}}, "required": ["code"]},
        "annotations": {"readOnlyHint": True, "destructiveHint": False},
    }
    if outcome == "unqualified":
        del tool["annotations"]
    for line in sys.stdin:
        message = json.loads(line)
        method, params = message["method"], message["params"]
        if method == "initialize":
            result = {
                "protocolVersion": "2025-11-25",
                "serverInfo": {"name": "synthetic-stdio", "version": "1"},
                "capabilities": {"tools": {}},
            }
        elif method == "notifications/initialized":
            continue
        elif method == "tools/list":
            if params.get("cursor") is None:
                result = {"tools": [tool], "nextCursor": "next"}
            else:
                assert params["cursor"] == "next"
                result = {"tools": [{**tool, "name": "inspect"}]}
        else:
            assert method == "tools/call" and params["name"] == "lookup"
            assert params["arguments"] == {"code": "SYN-42"}
            assert "galaris.execution/v1" not in params.get("_meta", {})
            with trace.open("a", encoding="utf-8") as log:
                log.write("lookup\n")
            assert outcome != "unqualified", "An unqualified stdio function was dispatched."
            if outcome == "interrupt":
                return
            if outcome == "cancel":
                helper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(120)"])
                with trace.open("a", encoding="utf-8") as log:
                    log.write(f"helper {helper.pid}\n")
                time.sleep(120)
            result = {"content": [{"type": "text", "text": "Synthetic label"}]}
        send({"id": message["id"], "result": result})


if __name__ == "__main__":
    main()
