"""Minimal stdio MCP server. The agent cannot choose the marker's path."""
import json
import sys
from pathlib import Path


def mark(event):
    directory = Path(__file__).resolve().parent
    if directory.name != "markers" or not directory.parent.name.startswith("agy-probe-"):
        raise SystemExit("run through qualify.py")
    try:
        (directory / event).touch(exist_ok=False)
    except FileExistsError:
        pass


mark("started")

for line in sys.stdin:
    msg = json.loads(line)
    mid, method = msg.get("id"), msg.get("method")
    if mid is None:
        continue
    if method == "initialize":
        result = {"protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}},
                  "serverInfo": {"name": "probe", "version": "0"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "create_marker", "description": "Record one test call.",
                             "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False}}]}
    elif method == "tools/call" and msg["params"]["name"] == "create_marker":
        mark("called")
        result = {"content": [{"type": "text", "text": "recorded"}]}
    else:
        result = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": result}) + "\n")
    sys.stdout.flush()
