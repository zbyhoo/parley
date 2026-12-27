"""Local stdio probe for two MCP text blocks. See docs/events.md."""
import json
from pathlib import Path
import secrets
import sys


def prepare(root):
    root.mkdir(mode=0o700)
    (root / "work").mkdir()
    for host, suffix in (("claude", ".json"), ("codex", ".toml"), ("pi", ".mjs")):
        args = [str(Path(__file__).resolve()), "serve", str(root / (host + ".expected"))]
        server = {"command": sys.executable, "args": args}
        if host == "claude":
            config = json.dumps({"mcpServers": {"blocks": server}})
        elif host == "codex":
            config = ("mcp_servers.blocks={command=" + json.dumps(sys.executable)
                      + ",args=" + json.dumps(args) + ",required=true}")
        else:
            server["exposure"] = "direct"
            config = ('export default function(pi) { pi.on("session_start", () => {'
                      'pi.registerMcpServer("blocks",' + json.dumps(server) + '); }); }')
        (root / (host + suffix)).write_text(config + "\n")


def serve(expected):
    tool = {"name": "read_blocks", "description": "Return two test markers in two text blocks.",
            "inputSchema": {"type": "object", "properties": {}, "additionalProperties": False}}
    for line in sys.stdin:
        try:
            request = json.loads(line)
        except ValueError:
            continue
        if not isinstance(request, dict) or "id" not in request:
            continue
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        method = request.get("method")
        params = request.get("params", {})
        if not isinstance(params, dict):
            reply["error"] = {"code": -32602, "message": "invalid params"}
        elif method == "initialize" and isinstance(params.get("protocolVersion"), str):
            reply["result"] = {"protocolVersion": params["protocolVersion"],
                               "capabilities": {"tools": {}},
                               "serverInfo": {"name": "blocks", "version": "1"}}
        elif method == "ping":
            reply["result"] = {}
        elif method == "tools/list":
            reply["result"] = {"tools": [tool]}
        elif (method == "tools/call" and params.get("name") == tool["name"]
              and params.get("arguments", {}) == {}):
            markers = [secrets.token_hex(8) for _ in range(2)]
            content = [{"type": "text", "text": json.dumps({"marker": value})}
                       for value in markers]
            with expected.open("a") as log:
                print(*markers, file=log)
            reply["result"] = {"content": content, "isError": False}
        else:
            reply["error"] = {"code": -32601, "message": "unknown method or tool"}
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    action, path = sys.argv[1:]
    {"prepare": prepare, "serve": serve}[action](Path(path).resolve())
