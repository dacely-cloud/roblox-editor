#!/usr/bin/env python3
"""Exercise the assigned Linux VM's offline editor pipe without graphics."""

import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import tempfile


def verify(channel, home):
    channel.settimeout(20)
    with channel.makefile("rwb") as stream:
        if stream.readline(128) != b"NEXA_EDITOR_READY\n":
            raise RuntimeError("Editor did not start")
        sequence = 0

        def rpc(method, **params):
            nonlocal sequence
            sequence += 1
            packet = dict(jsonrpc="2.0", id=sequence, method=method, params=params)
            stream.write(json.dumps(packet).encode() + b"\n")
            stream.flush()
            response = json.loads(stream.readline(16 << 20))
            assert response["id"] == sequence
            return response["result"]

        def call(method, error=False, **arguments):
            reply = rpc("tools/call", name=method, arguments=arguments)
            assert reply["isError"] == error, (method, str(reply)[:256])
            return reply["content"][0]["text"]

        assert rpc("initialize")["serverInfo"]["name"] == "roblox-editor"
        tools = {item["name"] for item in rpc("tools/list")["tools"]}
        assert {"session_info", "play", "save_place", "bee_edit"} <= tools
        for name in ("ui_action", "join_team_create", "open_roblox_place", "load_plugin", "upload_asset"):
            assert name not in tools
            assert "online editor" in call(name, error=True)
        info = json.loads(call("session_info"))
        assert info["other_windows"] == [] and info["mcp"]["url"] is None
        assert info["team_create"] is None and info["roblox_place"] is None
        assert not (home / "sessions").exists()
        assert "without a renderer" in call("screenshot", error=True)
        call("create_instance", **{"parent": "Workspace", "class": "Part", "name": "Tile"})
        call("set_properties", path="Workspace.Tile", properties={"Anchored": True})
        call("get_properties", path="Workspace.Absent", error=True)
        assert "Tile" in call("get_properties", path="Workspace.Tile", properties=["Name"])
        call("save_place", file=str(home / "Tile.rbxlx"))
        assert "Tile" in (home / "Tile.rbxlx").read_text()
        assert json.loads(call("session_info"))["pid"] == info["pid"]
        print(f"Verified {len(tools)} offline tools, local edits, error recovery and save")


def run(binary):
    with tempfile.TemporaryDirectory() as temporary:
        home = Path(temporary)
        env = dict(HOME=temporary, PATH="/usr/bin:/bin", XDG_RUNTIME_DIR=temporary,
                   ROBLOX_EDITOR_MCP_SESSIONS=str(home / "sessions"), ROBLOX_EDITOR_NEXA_OFFLINE="1",
                   ROBLOX_EDITOR_NEXA_EDITOR="1", ROBLOX_EDITOR_NO_AUDIO="1")
        host, child = socket.socketpair()
        with host, child, subprocess.Popen(
            [binary, "--no-ui", "--no-render", "--no-plugins"], cwd=home,
            env=env, stdin=child, stdout=subprocess.DEVNULL,
        ) as editor:
            child.close()
            try:
                verify(host, home)
                host.shutdown(socket.SHUT_WR)
                assert editor.wait(timeout=5) == 0
            finally:
                if editor.poll() is None:
                    editor.kill()


if __name__ == "__main__":
    run(os.path.abspath(sys.argv[1]))
