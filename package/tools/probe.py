#!/usr/bin/env python3
"""Minimal UTF-8 stdio MCP probe for winpilot-mcp.exe."""

import argparse
import json
import os
import subprocess
import sys
import time


def main() -> int:
    if hasattr(sys.stdout, "reconfigure"):
        sys.stdout.reconfigure(encoding="utf-8", errors="replace")
    if hasattr(sys.stderr, "reconfigure"):
        sys.stderr.reconfigure(encoding="utf-8", errors="replace")

    default_exe = os.path.join(
        os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
        "winpilot-mcp.exe",
    )
    if not os.path.isfile(default_exe):
        default_exe = os.path.expanduser("~/.winpilot/bin/winpilot-mcp.exe")

    parser = argparse.ArgumentParser(description="Probe winpilot-mcp.exe over stdio JSON-RPC")
    parser.add_argument("--exe", default=default_exe, help="Path to winpilot-mcp.exe")
    parser.add_argument("--inspect", default=None, help="Optional window title or 0x handle to inspect")
    parser.add_argument("--max-depth", type=int, default=4)
    parser.add_argument("--budget", type=int, default=1500)
    args = parser.parse_args()

    proc = subprocess.Popen(
        [args.exe],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
        errors="replace",
        bufsize=1,
    )

    def send(msg: dict) -> None:
        assert proc.stdin is not None
        proc.stdin.write(json.dumps(msg, ensure_ascii=False) + "\n")
        proc.stdin.flush()

    def recv() -> dict:
        assert proc.stdout is not None
        line = proc.stdout.readline()
        if not line:
            err = proc.stderr.read() if proc.stderr else ""
            raise RuntimeError(f"MCP server closed stdout unexpectedly. stderr={err!r}")
        return json.loads(line)

    try:
        t0 = time.perf_counter()
        send(
            {
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": {"name": "probe.py", "version": "1.0"},
                },
            }
        )
        init_resp = recv()
        init_ms = (time.perf_counter() - t0) * 1000.0
        send({"jsonrpc": "2.0", "method": "notifications/initialized", "params": {}})

        send({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})
        tools_resp = recv()
        tools = tools_resp["result"]["tools"]
        print(
            f"initialize OK ({init_ms:.1f}ms), server={init_resp['result']['serverInfo']}, "
            f"tools={len(tools)} {[t['name'] for t in tools]}"
        )

        send({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {"name": "gui_list_windows", "arguments": {}}})
        list_resp = recv()
        print("gui_list_windows:", list_resp["result"]["content"][0]["text"])

        if args.inspect:
            send(
                {
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "gui_inspect_window",
                        "arguments": {
                            "window_title": args.inspect,
                            "max_depth": args.max_depth,
                            "budget": args.budget,
                        },
                    },
                }
            )
            insp_resp = recv()
            print("gui_inspect_window:\n" + insp_resp["result"]["content"][0]["text"])
    finally:
        if proc.stdin:
            proc.stdin.close()
        proc.wait(timeout=3)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
