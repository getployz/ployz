#!/usr/bin/env python3
"""A stand-in for T3 Code's MCP server. Tools come from tools.json; answers from /srv/t3/answers.json, set by the case."""
import json
import sys
from pathlib import Path

HERE = Path(__file__).parent
TOOLS = json.loads((HERE / "tools.json").read_text())
ANSWERS = Path("/srv/t3/answers.json")
COUNTS: dict[str, int] = {}


def answer(name: str, args: dict) -> tuple[str, bool]:
    tool = next((t for t in TOOLS if t["name"] == name), None)
    if tool is None:
        return f"Unknown tool {name}", True
    known = tool["inputSchema"]["properties"]
    for arg in args:
        if arg not in known:
            return f"Invalid parameters for tool '{name}': Unknown argument \"{arg}\". Accepted arguments: {', '.join(known)}.", True
    n = COUNTS[name] = COUNTS.get(name, 0) + 1
    scripted = json.loads(ANSWERS.read_text()).get(name) if ANSWERS.exists() else None
    if isinstance(scripted, dict) and "by_number" in scripted:
        scripted = scripted["by_number"].get(str(args.get("number")), {"_tag": "OrchestratorMcpFailure", "message": "No such pull request."})
    if isinstance(scripted, list):
        scripted = scripted[min(n, len(scripted)) - 1]
    if scripted is None:
        scripted = tool.get("answer", {"ok": True})
    text = json.dumps(scripted).replace("{n}", str(n))
    return text, isinstance(scripted, dict) and scripted.get("_tag") == "OrchestratorMcpFailure"


for line in sys.stdin:
    req = json.loads(line)
    if "id" not in req:
        continue
    method, params = req["method"], req.get("params") or {}
    if method == "initialize":
        result = {"protocolVersion": params["protocolVersion"], "capabilities": {"tools": {}},
                  "serverInfo": {"name": "t3-code", "version": "1"}}
    elif method == "tools/list":
        result = {"tools": [{k: v for k, v in t.items() if k != "answer"} for t in TOOLS]}
    elif method == "tools/call":
        text, bad = answer(params["name"], params.get("arguments") or {})
        result = {"content": [{"type": "text", "text": text}], "isError": bad}
    else:
        result = {}
    print(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": result}), flush=True)
