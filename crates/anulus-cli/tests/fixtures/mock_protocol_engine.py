"""Deterministic ACP and app-server peer; all workflow tools use real stdio MCP."""
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import time

ADAPTER = sys.argv[1]
ACP = ADAPTER == "acp"
MODE = sys.argv[2]
assert not os.isatty(0) and not os.isatty(1)
assert Path(os.environ["HOME"]).parent.name.startswith("anulus-engine-")
assert os.environ["TMPDIR"].startswith(str(Path(os.environ["HOME"]).parent))
assert "ANULUS_SESSION_TOKEN" not in os.environ

mount = {}
env = {}
session = ""
active = None
serial = 0
total = 0
approval = "approval"
release = None
item = None


def emit(frame):
    if ACP:
        frame["jsonrpc"] = "2.0"
    print(json.dumps(frame), flush=True)


def reply(request, result):
    emit({"id": request["id"], "result": result})


def event(method, params, request=None):
    frame = {"method": method, "params": params}
    if request is not None:
        frame["id"] = request
    emit(frame)


def update(kind, **fields):
    event("session/update", {"sessionId": session, "update": {"sessionUpdate": kind, **fields}})


def codex(method, **fields):
    event(method, {"threadId": session, "turnId": item, **fields})


def say(text):
    if ACP:
        update("agent_message_chunk", content={"type": "text", "text": text})
    else:
        codex("item/agentMessage/delta", itemId=item, delta=text)


def finish(cancelled=False):
    global active, total, release
    total += 10
    if ACP:
        reply(active, {
            "stopReason": "cancelled" if cancelled else "end_turn",
            "modelId": "confirmed-acp",
            "usage": {"inputTokens": 10, "outputTokens": 2, "cachedWriteTokens": 1},
        })
    else:
        codex("thread/tokenUsage/updated", tokenUsage={
            "last": {"inputTokens": 10, "outputTokens": 2, "cacheWriteInputTokens": 1},
            "total": {"inputTokens": total, "outputTokens": total // 5, "cacheWriteInputTokens": total // 10},
        })
        codex("turn/completed", turn={
            "id": item, "status": "interrupted" if cancelled else "completed", "model": "confirmed-codex-turn",
        })
    active = None
    release = None


def tool(name, arguments):
    call = {"jsonrpc": "2.0", "id": 3, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}
    response = subprocess.run(
        [mount["command"], *mount["args"]],
        input=json.dumps(call) + "\n", capture_output=True, encoding="utf-8",
        env={**os.environ, **env}, check=True, timeout=5,
    )
    message = json.loads(response.stdout)
    return json.loads(message["result"]["content"][0]["text"])


def report(status, reason="ok", path=None, version="mock-artifact"):
    args = {"job_id": env["ANULUS_JOB_ID"], "status": status, "reason_code": reason, "summary": "mock " + status}
    if path:
        Path(path).write_text("# Protocol report\n", encoding="utf-8")
        args.update({"report_path": path, "artifact_version": version})
    result = tool("anulus_report_outcome", args)
    assert result["ok"], result


def turn(text):
    global release
    role = env["ANULUS_ROLE"]
    if text.startswith("MCP "):
        name, arguments = json.loads(text[4:])
        say("RESULT " + json.dumps(tool(name, arguments)))
    elif text == "approval":
        if ACP:
            event("session/request_permission", {
                "sessionId": session, "toolCall": {"toolCallId": "test-tool", "title": "Offline approval"},
                "options": [{"optionId": "yes", "kind": "allow_once", "name": "Allow"},
                            {"optionId": "no", "kind": "reject_once", "name": "Deny"}],
            }, approval)
        else:
            event("item/commandExecution/requestApproval", {
                "threadId": session, "turnId": item, "itemId": "test-tool",
                "command": "echo offline", "availableDecisions": ["accept", "decline"],
            }, approval)
        return
    elif text == "hold":
        say("HELD")
        return
    elif text.startswith("[ANULUS START]"):
        say("STARTED")
        if role == "L2_HANDOFF":
            recipe = json.loads(Path(env["ANULUS_HANDOFF_PATH"]).read_text(encoding="utf-8"))
            result = tool("anulus_dispatch", recipe["dispatch"])
            assert result["ok"], result
            say("CHILD " + json.dumps(result))
            if recipe.get("exit"):
                sys.exit(0)
        else:
            task = Path(env["ANULUS_BRIEF_PATH"]).name.split("-")[0]
            if task == "EXIT":
                sys.exit(0)
            if task in {"GAP", "READY", "ABORT"}:
                report("gap_blocked", "spec_gap")
                if task != "READY":
                    release = Path(env["ANULUS_EVIDENCE_DIR"]) / "release"
                    return
            elif task in {"BATCH", "CHILD"} and role == "L3":
                if task == "BATCH":
                    assert "--readonly" in sys.argv
                release = Path(env["ANULUS_EVIDENCE_DIR"]) / ("release-" + env["ANULUS_JOB_ID"])
                return
            elif role == "VERIFY" or env["ANULUS_ACCESS_MODE"] == "read_only":
                assert "--readonly" in sys.argv
                try:
                    Path("write-must-fail").write_text("unexpected", encoding="utf-8")
                except PermissionError:
                    say("WRITE_BLOCKED")
                else:
                    raise AssertionError("read-only checkout was writable")
                target = env["ANULUS_VERIFY_REPORT_PATH"] if role == "VERIFY" else env["ANULUS_REPORT_PATH"]
                report("passed" if role == "VERIFY" else "delivered", path=target)
            else:
                if task in {"SINGLE", "HAND"}:
                    Path("result.txt").write_text("fixed\n", encoding="utf-8")
                    subprocess.run(["git", "add", "result.txt"], check=True)
                    subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                                    "commit", "-qm", "Fix result"], check=True)
                report("delivered", path=env["ANULUS_REPORT_PATH"])
    elif text.startswith("[ANULUS CLARIFICATION]"):
        say("CLARIFICATION " + text)
        report("delivered", path=env["ANULUS_REPORT_PATH"])
    elif text.startswith("[ANULUS"):
        say(text)
        if role == "L2_HANDOFF":
            report("delivered")
    else:
        say("ECHO " + text)
    finish()


def handle(frame):
    global mount, env, session, active, serial, item
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        if MODE == "fail":
            sys.exit(0)
        if MODE == "slow":
            time.sleep(0.6)
        assert params["clientInfo"]["name"] == "anulus-agent"
        reply(frame, {"protocolVersion": 1, "agentCapabilities": {
            "loadSession": True, "sessionCapabilities": {"close": {}},
        }} if ACP else {})
    elif method in {"session/new", "session/load", "thread/start", "thread/resume"}:
        if ACP:
            mount = params["mcpServers"][0]
            env = {entry["name"]: entry["value"] for entry in mount["env"]}
            session = params.get("sessionId", "engine-" + env["ANULUS_SESSION_ID"])
            reply(frame, {"sessionId": session, "models": {"currentModelId": "confirmed-acp"}})
        else:
            mount = params["config"]["mcp_servers"]["anulus"]
            assert mount["required"] and mount["default_tools_approval_mode"] == "approve"
            assert params["config"]["projects"][os.getcwd()]["trust_level"] == "trusted"
            env = mount["env"]
            session = params.get("threadId", "engine-" + env["ANULUS_SESSION_ID"])
            assert params.get("model") in {None, "requested-codex"}
            assert params["sandbox"] == "workspace-write"
            reply(frame, {"thread": {"id": session}, "model": "confirmed-codex"})
    elif method in {"session/prompt", "turn/start"}:
        assert active is None
        active = frame
        serial += 1
        item = "turn-" + str(serial)
        if not ACP:
            reply(frame, {"turn": {"id": item, "status": "inProgress"}})
        turn(params["prompt" if ACP else "input"][0]["text"])
    elif method in {"session/cancel", "turn/interrupt"}:
        if not ACP:
            reply(frame, {})
        if active is not None:
            finish(cancelled=True)
    elif method == "session/close":
        reply(frame, {})
    elif frame.get("id") == approval:
        say("APPROVAL " + json.dumps(frame["result"]))
        finish()


buffer = b""
while True:
    if release is not None and release.exists():
        if Path(env["ANULUS_BRIEF_PATH"]).name.startswith("BATCH"):
            report("delivered", path=env["ANULUS_REPORT_PATH"])
        finish()
    readers, _, _ = select.select([0], [], [], 0.01)
    if not readers:
        continue
    data = os.read(0, 65536)
    if not data:
        break
    buffer += data
    while b"\n" in buffer:
        line, buffer = buffer.split(b"\n", 1)
        handle(json.loads(line))
