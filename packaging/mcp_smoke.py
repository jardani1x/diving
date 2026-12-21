"""An MCP session over stdio with an installed diving.exe: initialize, list
the tools, and call a read-only one on the real desktop. Exits non-zero on
any failure. Usage: python packaging/mcp_smoke.py <path to diving.exe> [mcp options]"""

import json
import subprocess
import sys
import threading

TIMEOUT = 30


def main(exe, extra):
    p = subprocess.Popen(
        [exe, "mcp", *extra],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=sys.stderr,
        text=True,
        encoding="utf-8",
    )
    timer = threading.Timer(TIMEOUT, p.kill)
    timer.start()
    try:
        def send(msg):
            p.stdin.write(json.dumps(msg) + "\n")
            p.stdin.flush()

        def answer(want_id):
            for line in p.stdout:
                msg = json.loads(line)
                if msg.get("id") == want_id:
                    if "error" in msg:
                        raise SystemExit(f"request {want_id} failed: {msg['error']}")
                    return msg["result"]
            raise SystemExit(f"diving mcp ended before answering request {want_id}")

        send({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "install-test", "version": "1"},
        }})
        init = answer(1)
        print("server:", init.get("serverInfo"))
        send({"jsonrpc": "2.0", "method": "notifications/initialized"})
        send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        names = [t["name"] for t in answer(2)["tools"]]
        print("tools:", ", ".join(names))
        for t in ("observe", "click", "type", "windows"):
            if t not in names:
                raise SystemExit(f"tool {t} is missing")
        send({"jsonrpc": "2.0", "id": 3, "method": "tools/call",
              "params": {"name": "windows", "arguments": {}}})
        result = answer(3)
        text = " ".join(c.get("text", "") for c in result.get("content", []))
        print("windows:", text[:300])
        if result.get("isError"):
            raise SystemExit("the windows tool failed: " + text)
    finally:
        timer.cancel()
        p.stdin.close()
        p.wait(timeout=10)
    print("MCP session ok")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2:])
