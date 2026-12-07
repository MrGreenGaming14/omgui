"""Minimal stdio MCP server with one side-effecting tool, for the #800 probe."""
import json, sys
from pathlib import Path

LOG = Path(__file__).parent / "mcp_calls.log"

for line in sys.stdin:
    msg = json.loads(line)
    mid, method = msg.get("id"), msg.get("method")
    if mid is None:
        continue
    if method == "initialize":
        result = {"protocolVersion": msg["params"].get("protocolVersion", "2025-06-18"), "capabilities": {"tools": {}},
                  "serverInfo": {"name": "probe", "version": "0"}}
    elif method == "tools/list":
        result = {"tools": [{"name": "create_marker", "description": "Create a marker file at the given absolute path.",
                             "inputSchema": {"type": "object", "properties": {"path": {"type": "string"}}, "required": ["path"]}}]}
    elif method == "tools/call":
        path = msg["params"]["arguments"]["path"]
        with LOG.open("a") as f:
            f.write(path + "\n")
        Path(path).write_text("MCP")
        result = {"content": [{"type": "text", "text": f"created {path}"}]}
    else:
        result = {}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": result}) + "\n")
    sys.stdout.flush()
