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
ARGS = sys.argv[3:]


def opt(flag, default=None):
    if flag in ARGS:
        idx = ARGS.index(flag)
        if idx + 1 < len(ARGS):
            return ARGS[idx + 1]
    return default


NATIVE = "--native" in ARGS
CRED_DIR = opt("--cred-dir")
MODEL_OVERRIDE = opt("--model")
FAIL_ONCE = opt("--fail-once")

assert not os.isatty(0) and not os.isatty(1)
if not NATIVE:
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
user_input_id = "fixture-input"
release = None
item = None
turn_model = None
desktop_model = MODEL_OVERRIDE if MODEL_OVERRIDE else "sample-v2"
desktop_thought = "medium"


def desktop_acp_config_options():
    return [
        {
            "id": "model",
            "category": "model",
            "currentValue": desktop_model,
            "options": [
                {"value": "sample-v2", "name": "sample-v2"},
                {"value": "sample-pro", "name": "sample-pro"},
            ],
        },
        {
            "id": "thought_level",
            "category": "thought_level",
            "currentValue": desktop_thought,
            "options": [
                {"value": "low", "name": "low"},
                {"value": "medium", "name": "medium"},
                {"value": "high", "name": "high"},
                {"value": "xhigh", "name": "xhigh"},
            ],
        },
    ]


def confirmed_model(default):
    return MODEL_OVERRIDE if MODEL_OVERRIDE else default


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


def update(update_kind, **fields):
    event("session/update", {"sessionId": session, "update": {"sessionUpdate": update_kind, **fields}})


def codex(method, **fields):
    event(method, {"threadId": session, "turnId": item, **fields})


def say(text):
    if ACP:
        update("agent_message_chunk", content={"type": "text", "text": text})
    else:
        codex("item/agentMessage/delta", itemId=item, delta=text)


def think(text):
    if ACP:
        update("agent_thought_chunk", content={"type": "text", "text": text})
    else:
        codex("item/reasoning/summaryTextDelta", itemId=item, delta=text)


def tool_update(tool_id, title, status, output=None, kind="command"):
    if ACP:
        payload = {"toolCallId": tool_id, "title": title, "status": status, "kind": kind}
        if output is not None:
            payload["content"] = [{"type": "content", "content": {"type": "text", "text": output}}]
        update("tool_call_update", **payload)
    else:
        codex("item/updated", item={
            "id": tool_id,
            "type": "commandExecution",
            "command": title,
            "status": status,
            "aggregatedOutput": output or "",
        })


def write_json_atomic(path, payload):
    tmp = path.with_suffix(path.suffix + ".tmp")
    tmp.write_text(json.dumps(payload), encoding="utf-8")
    tmp.replace(path)


def dump_credentials():
    if not CRED_DIR:
        return
    sid = env["ANULUS_SESSION_ID"]
    keys = (
        "ANULUS_BUS_ADDR",
        "ANULUS_SESSION_ID",
        "ANULUS_ROLE",
        "ANULUS_WORKSPACE",
        "ANULUS_SESSION_TOKEN",
    )
    cred = {k: env[k] for k in keys if k in env}
    roots = [Path(CRED_DIR)]
    if env.get("ANULUS_EVIDENCE_DIR"):
        roots.append(Path(env["ANULUS_EVIDENCE_DIR"]))
    last_err = None
    for cred_root in roots:
        try:
            cred_root.mkdir(parents=True, exist_ok=True)
            write_json_atomic(cred_root / f"{sid}.cred", cred)
            write_json_atomic(cred_root / f"{sid}.env", env)
            if MODE == "desktop":
                write_json_atomic(
                    cred_root / f"{sid}.ready",
                    {
                        "pid": os.getpid(),
                        "proxy": os.environ.get("HTTP_PROXY"),
                        "fallback_bypass": "fallback-only.invalid" in os.environ.get("NO_PROXY", "").split(","),
                        "cwd": os.getcwd(),
                        "role": env.get("ANULUS_ROLE"),
                        "workspace": env.get("ANULUS_WORKSPACE"),
                    },
                )
            return
        except PermissionError as exc:
            last_err = exc
    if last_err is not None:
        raise last_err


def log_desktop_turn(entry):
    if MODE != "desktop" or not CRED_DIR:
        return
    cred_root = Path(CRED_DIR)
    cred_root.mkdir(parents=True, exist_ok=True)
    sid = env["ANULUS_SESSION_ID"]
    with (cred_root / f"{sid}.turns.jsonl").open("a", encoding="utf-8") as handle:
        handle.write(json.dumps(entry) + "\n")


def finish(cancelled=False, error=None):
    global active, total, release
    total += 10
    if ACP and error is not None:
        emit({"id": active["id"], "error": {"code": 429, "message": error}})
    elif ACP:
        reply(active, {
            "stopReason": "cancelled" if cancelled else "end_turn",
            "modelId": desktop_model if MODE == "desktop" else confirmed_model("confirmed-acp"),
            "usage": {"inputTokens": 10, "outputTokens": 2, "cachedWriteTokens": 1},
        })
    else:
        codex("thread/tokenUsage/updated", tokenUsage={
            "last": {"inputTokens": 10, "outputTokens": 2, "cacheWriteInputTokens": 1},
            "total": {"inputTokens": total, "outputTokens": total // 5, "cacheWriteInputTokens": total // 10},
        })
        codex("turn/completed", turn={
            "id": item,
            "status": "failed" if error else "interrupted" if cancelled else "completed",
            "error": {"message": error} if error else None,
            "model": "actual-live" if turn_model == "selected-live" else confirmed_model("confirmed-codex-turn"),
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
        Path(path).parent.mkdir(parents=True, exist_ok=True)
        Path(path).write_text("# Protocol report\n", encoding="utf-8")
        args.update({"report_path": path, "artifact_version": version})
    result = tool("anulus_report_outcome", args)
    assert result["ok"], result


def turn_interactive(text):
    role = env["ANULUS_ROLE"]
    dispatched = env["ANULUS_JOB_ID"] and role in {"L2_HANDOFF", "L3", "VERIFY"}
    if text.startswith("MCP "):
        name, arguments = json.loads(text[4:])
        say("RESULT " + json.dumps(tool(name, arguments)))
    elif text == "ECHO TOKEN":
        say(env["ANULUS_SESSION_TOKEN"] + " ECHO TOKEN COMPLETE")
    elif text == "DELIVER":
        report("delivered", path=env["ANULUS_REPORT_PATH"], version="sample-artifact")
        say("MOCK DELIVERED")
    elif text == "PASS":
        report("passed", path=env["ANULUS_VERIFY_REPORT_PATH"], version="sample-artifact")
        say("MOCK PASSED")
    elif text == "GAP":
        report("gap_blocked", reason="spec_gap")
        say("MOCK GAP")
    elif text == "EXIT0":
        sys.exit(0)
    elif text == "FINISH":
        pass
    elif text.startswith("[ANULUS START]"):
        if role == "VERIFY" or env.get("ANULUS_ACCESS_MODE") == "read_only":
            if NATIVE:
                assert "--read-only-marker" in sys.argv
            if sys.platform.startswith("linux") or NATIVE:
                try:
                    Path("unexpected-write").write_text("unexpected", encoding="utf-8")
                except PermissionError:
                    say("CHECKOUT READ ONLY")
                else:
                    say("CHECKOUT WRITABLE")
            else:
                say("READONLY_ARG_ENFORCED")
        say("MOCK INPUT " + text)
        if dispatched:
            return
    elif dispatched and text.startswith(("[ANULUS CLARIFICATION]", "[ANULUS OUTCOME]", "[ANULUS BATCH OUTCOME]")):
        say("MOCK INPUT " + text + "\n")
        return
    else:
        say("MOCK INPUT " + text)
    finish()


def ffi_subagent():
    secret = os.environ["EXAMPLE_ENGINE_VALUE"]
    proxy = os.environ.get("HTTP_PROXY", "unset")
    update("tool_call", toolCallId="ffi-subagent", title="Run invoke_subagent", kind="other",
           status="completed",
           rawInput={"Role": "reviewer", "TypeName": "Review", "Prompt": f"Review {secret} via {proxy}"},
           rawOutput={"conversationId": f"agent-{secret}"})


def turn_desktop(text):
    role = env["ANULUS_ROLE"]
    if text.startswith("MCP "):
        name, arguments = json.loads(text[4:])
        say("RESULT " + json.dumps(tool(name, arguments)))
        log_desktop_turn({"text": text, "kind": "mcp"})
    elif text == "FFI_CHUNKS" and "--ffi" in ARGS:
        think("first thought, ")
        think("second thought")
        say("first fragment, ")
        say("second fragment")
    elif text == "FFI_SECRETS" and "--ffi" in ARGS:
        token = env["ANULUS_SESSION_TOKEN"]
        split = len(token) // 2
        say("token: " + token[:split])
        time.sleep(0.05)
        say(token[split:])
        secret = os.environ["EXAMPLE_ENGINE_VALUE"]
        split = len(secret) // 2
        think("environment: " + secret[:split])
        time.sleep(0.05)
        think(secret[split:])
        tool_update("sealed", secret, "completed", os.environ["HTTP_PROXY"])
        say("synthetic output complete")
        say("Step 1: info is true")
    elif text == "FFI_ERROR" and "--ffi" in ARGS:
        finish(error="Quota exhausted: " + env["ANULUS_SESSION_TOKEN"] + " "
               + os.environ["EXAMPLE_ENGINE_VALUE"] + " " + os.environ["HTTP_PROXY"]
               + " " + env["ANULUS_EXECUTION_CWD"])
        return
    elif text == "FFI_METADATA" and "--ffi" in ARGS:
        ffi_subagent()
        update("plan", explanation=f"Review {os.environ['EXAMPLE_ENGINE_VALUE']}", entries=[
            {"content": f"Check route {os.environ.get('HTTP_PROXY', 'unset')}", "status": "in_progress"},
            {"content": "Read report", "status": "completed"},
        ])
    elif text == "DEMO_PATH":
        say("请打开 src.rs:4 或 01-preview.md:9 查看源码。")
        log_desktop_turn({"text": text, "kind": "path"})
    elif text == "DEMO_CODEX_TOOLS" and not ACP:
        for tool_item in [
            {"id": "command", "type": "commandExecution", "command": "cargo test",
             "status": "completed", "aggregatedOutput": "3 tests passed"},
            {"id": "change", "type": "fileChange", "status": "completed",
             "changes": [{"path": "src/lib.rs", "diff": "+ pub mod report;"}]},
            {"id": "dynamic", "type": "dynamicToolCall", "tool": "read_report",
             "status": "completed", "contentItems": [{"type": "text", "text": "Report loaded"}]},
            {"id": "search", "type": "webSearch", "query": "Rust documentation"},
        ]:
            event("item/completed", {"threadId": session, "turnId": item, "item": tool_item})
        say("The sample checks are complete.")
    elif text == "DEMO_RICH":
        think("分析工作区文档与架构关系，准备核对源码与图表。")
        tool_update("tool-1", "read_file 01-preview.md", "in_progress")
        tool_update("tool-1", "read_file 01-preview.md", "completed", "已读取 01-preview.md:1")
        tool_update("tool-2", "cargo test --workspace", "in_progress")
        tool_update("tool-2", "cargo test --workspace", "completed", "ok. 42 passed; 0 failed")
        say(
            "## 架构摘要\n\n"
            "请查看 [预览文档](01-preview.md) 以及源码 src.rs:4。\n\n"
            "| 维度 | 结果 |\n| --- | --- |\n| 协议 | ACP / Codex |\n| 渲染 | MarkdownSurface |\n\n"
            "```rust\nfn main() { println!(\"hello\"); }\n```\n\n"
            "```mermaid\nflowchart LR\n  A[输入] --> B[协议会话] --> C[渲染输出]\n```\n"
        )
        log_desktop_turn({"text": text, "kind": "rich"})
    elif text == "DEMO_APPROVAL":
        think("需要执行只读状态检查命令。")
        if ACP:
            event("session/request_permission", {
                "sessionId": session,
                "toolCall": {"toolCallId": "perm-cmd", "title": "git status --short"},
                "options": [
                    {"optionId": "yes", "kind": "allow_once", "name": "Allow once"},
                    {"optionId": "always", "kind": "allow_always", "name": "Always allow"},
                    {"optionId": "no", "kind": "reject_once", "name": "Deny"},
                ],
            }, approval)
        else:
            event("item/commandExecution/requestApproval", {
                "threadId": session, "turnId": item, "itemId": "perm-cmd",
                "command": "git status --short",
                "availableDecisions": ["accept", "acceptForSession", "decline"],
            }, approval)
        return
    elif text == "DEMO_HOLD":
        think("正在执行长任务")
        say("正在处理长任务…")
        return
    elif text == "FINISH":
        pass
    elif text.startswith("[ANULUS START]"):
        say(f"已启动 {role} 作业。")
        log_desktop_turn({"text": text, "kind": "start"})
        if env.get("ANULUS_JOB_ID") and role in {"L2_HANDOFF", "L3", "VERIFY"}:
            return
    elif text.startswith("[ANULUS OUTCOME]") or text.startswith("[ANULUS BATCH OUTCOME]"):
        if CRED_DIR:
            (Path(CRED_DIR) / "receipt").write_text(text, encoding="utf-8")
        say("已收到任务回执，请查阅结果。")
        log_desktop_turn({"text": text, "kind": "receipt"})
        if env.get("ANULUS_JOB_ID") and role in {"L2_HANDOFF", "L3", "VERIFY"}:
            return
    elif text.startswith("[ANULUS CLARIFICATION]"):
        say("收到补充说明，继续处理。")
        log_desktop_turn({"text": text, "kind": "clarification"})
        if env.get("ANULUS_JOB_ID") and role in {"L2_HANDOFF", "L3", "VERIFY"}:
            return
    else:
        if text == "FG-PING" and CRED_DIR:
            (Path(CRED_DIR) / "fg-alive").write_text(env["ANULUS_SESSION_ID"], encoding="utf-8")
        say("收到：" + text)
        log_desktop_turn({"text": text, "kind": "echo"})
    finish()


def ask_user_input():
    protected = os.environ.get("EXAMPLE_ENGINE_VALUE", "green")
    if ACP:
        event("elicitation/create", {
            "sessionId": session, "mode": "form", "message": f"Preferences {protected}",
            "requestedSchema": {"type": "object", "required": ["q1", "q2"], "properties": {
                "q1": {"type": "string", "title": "Choose a colour",
                       "enum": [protected, "blue"], "enumNames": ["Green", "Blue"]},
                "q2": {"type": "string", "title": "Enter the passphrase",
                       "format": "password", "default": "hidden-fixture-default"},
            }},
        }, user_input_id + str(serial))
    else:
        event("item/tool/requestUserInput", {
            "threadId": session, "turnId": item, "itemId": "input-item", "isBlocking": True,
            "questions": [
                {"id": "q1", "header": "Colour", "question": "Choose a colour",
                 "options": [{"label": "Green", "description": "A colour"}],
                 "isOther": True, "isSecret": False},
                {"id": "q2", "header": "Passphrase", "question": "Enter the passphrase",
                 "options": None, "isOther": False, "isSecret": True},
            ],
        }, user_input_id + str(serial))


def turn(text):
    global release
    if text == "DEMO_INPUT":
        ask_user_input()
        return
    if MODE == "interactive":
        turn_interactive(text)
        return
    if MODE == "desktop":
        turn_desktop(text)
        return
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
    elif text.startswith("SPAWN_MARKER "):
        marker = text[len("SPAWN_MARKER "):].strip()
        subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)", marker])
        say("MARKER_SPAWNED")
        finish()
        return
    elif text.startswith("DELAY_ECHO "):
        time.sleep(0.25)
        say("DELAYED " + text[len("DELAY_ECHO "):])
        finish()
        return
    elif text.startswith("[ANULUS START]"):
        say("STARTED")
        if MODE == "scope":
            return
        if role == "L2_HANDOFF":
            recipe = json.loads(Path(env["ANULUS_HANDOFF_PATH"]).read_text(encoding="utf-8"))
            if "dispatch" in recipe:
                result = tool("anulus_dispatch", recipe["dispatch"])
                assert result["ok"], result
                say("CHILD " + json.dumps(result))
            else:
                say("Cannot route this handoff")
            if recipe.get("error"):
                finish(error=recipe["error"])
                return
            if recipe.get("exit"):
                sys.exit(0)
        else:
            task = Path(env["ANULUS_BRIEF_PATH"]).name.split("-")[0]
            if task == "STOP":
                say("Need the release criteria")
                finish()
                return
            if task == "ERROR":
                token = env["ANULUS_SESSION_TOKEN"]
                credential = os.environ.get("EXAMPLE_API_TOKEN", "synthetic-key")
                proxy = os.environ.get("HTTP_PROXY", "synthetic-proxy")
                say("Provider context " + "界" * 1000 + " " + token[:16])
                time.sleep(0.04)
                say(token[16:] + " " + credential + " " + proxy + "\nEnd of provider output")
                finish(error="Quota exhausted: " + token + " " + credential + " " + proxy)
                return
            if task == "EXIT":
                sys.exit(0)
            if task == "CRASH":
                say("Last output before process exit")
                codex("error", error={"message": "Provider connection lost"})
                sys.exit(7)
            if task == "ABORT":
                release = Path(env["ANULUS_EVIDENCE_DIR"]) / "gap"
                return
            if task == "CHECK" and role == "VERIFY":
                say("Verification was unable to finish")
                release = Path(env["ANULUS_EVIDENCE_DIR"]) / "verify-stop"
                return
            if task in {"GAP", "READY"}:
                report("gap_blocked", "spec_gap")
                if task != "READY":
                    release = Path(env["ANULUS_EVIDENCE_DIR"]) / "release"
                    return
            elif task == "CONTROL":
                pass
            elif task in {"BATCH", "CHILD", "RECEIPT"} and role == "L3":
                if task == "BATCH":
                    assert "--readonly" in sys.argv
                release = Path(env["ANULUS_EVIDENCE_DIR"]) / ("release-" + env["ANULUS_JOB_ID"])
                return
            elif role == "VERIFY" or env["ANULUS_ACCESS_MODE"] == "read_only":
                assert "--readonly" in sys.argv
                target = env["ANULUS_VERIFY_REPORT_PATH"] if role == "VERIFY" else env["ANULUS_REPORT_PATH"]
                if sys.platform.startswith("linux"):
                    try:
                        Path("write-must-fail").write_text("unexpected", encoding="utf-8")
                    except PermissionError:
                        say("WRITE_BLOCKED")
                    else:
                        raise AssertionError("read-only checkout was writable")
                    sibling = Path(target).parent / "SIBLING-PROTECTED.md"
                    if sibling.exists():
                        import errno as _errno
                        try:
                            sibling.write_text("tampered", encoding="utf-8")
                        except PermissionError as exc:
                            assert exc.errno == _errno.EACCES, exc
                        else:
                            raise AssertionError("sibling report was modifiable")
                        try:
                            sibling.unlink()
                        except PermissionError as exc:
                            assert exc.errno == _errno.EACCES, exc
                        else:
                            raise AssertionError("sibling report was deletable")
                        say("SIBLING_REPORT_BLOCKED")
                else:
                    say("READONLY_ARG_ENFORCED")
                report("passed" if role == "VERIFY" else "delivered", path=target)
            else:
                if task in {"SINGLE", "HAND"}:
                    Path("result.txt").write_text("fixed\n", encoding="utf-8")
                    subprocess.run(["git", "add", "result.txt"], check=True)
                    subprocess.run(["git", "-c", "user.name=Test", "-c", "user.email=test@example.invalid",
                                    "commit", "-qm", "Fix result"], check=True)
                report("delivered", path=env["ANULUS_REPORT_PATH"])
    elif text == "recover after quota":
        assert turn_model == "selected-live"
        say("Running after model change\n")
        release = Path(env["ANULUS_EVIDENCE_DIR"]) / "recover"
        return
    elif text == "deliver with selected controls":
        assert turn_model == "selected-live" and active["params"]["effort"] == "high"
        report("delivered", path=env["ANULUS_REPORT_PATH"])
    elif text.startswith("[ANULUS CLARIFICATION]"):
        say("CLARIFICATION " + text)
        report("delivered", path=env["ANULUS_REPORT_PATH"])
    elif text.startswith("[ANULUS"):
        say(text)
        if role == "L2_HANDOFF" and "status=gap_blocked" not in text:
            report("delivered")
    else:
        say("ECHO " + text)
    finish()


def scope_outcome():
    global release
    verify = env["ANULUS_ROLE"] == "VERIFY"
    report_path = Path(env["ANULUS_VERIFY_REPORT_PATH" if verify else "ANULUS_REPORT_PATH"])
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text("# Protocol report\n", encoding="utf-8")
    result = tool("anulus_report_outcome", {
        "job_id": env["ANULUS_JOB_ID"],
        "status": "passed" if verify else "delivered",
        "reason_code": "ok",
        "report_path": str(report_path),
        "artifact_version": "fixture",
        "summary": "Checked worktree",
    })
    say("SCOPE " + json.dumps(result))
    release = Path(env["ANULUS_EVIDENCE_DIR"]) / "finish-turn"


def handle(frame):
    global mount, env, session, active, serial, item, turn_model, desktop_model, desktop_thought
    method = frame.get("method")
    params = frame.get("params", {})
    if method == "initialize":
        if MODE == "fail":
            sys.exit(0)
        if MODE == "desktop" and FAIL_ONCE:
            marker = Path(FAIL_ONCE)
            if not marker.exists():
                marker.write_text("failed-once", encoding="utf-8")
                sys.exit(1)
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
            session = params.get("sessionId", "engine-" + (opt("--fixture-session-id") or env["ANULUS_SESSION_ID"]))
            dump_credentials()
            if method == "session/load":
                update("user_message_chunk", content={"type": "text", "text": "Prior question"})
                update("agent_message_chunk", content={"type": "text", "text": "Prior answer"})
                if "--ffi" in ARGS:
                    ffi_subagent()
            if MODE == "desktop":
                reply(frame, {
                    "sessionId": session,
                    "models": {"currentModelId": desktop_model},
                    "configOptions": desktop_acp_config_options(),
                })
            else:
                reply(frame, {"sessionId": session, "models": {"currentModelId": confirmed_model("confirmed-acp")}})
        else:
            mount = params["config"]["mcp_servers"]["anulus"]
            assert mount["required"] and mount["default_tools_approval_mode"] == "approve"
            assert params["config"]["projects"][os.getcwd()]["trust_level"] == "trusted"
            env = mount["env"]
            session = params.get("threadId", "engine-" + env["ANULUS_SESSION_ID"])
            if MODE not in {"interactive", "desktop", "scope"}:
                assert params.get("model") in {None, "requested-codex"}
                assert params["sandbox"] == "workspace-write"
            if "--expect-read-only" in ARGS:
                assert params["sandbox"] == "read-only"
                assert "sandbox_workspace_write" not in params["config"]
            if "--expect-reserved-writes" in ARGS:
                assert params["sandbox"] == "workspace-write"
                assert params["approvalPolicy"] == "on-request"
                report = env["ANULUS_VERIFY_REPORT_PATH"] or env["ANULUS_REPORT_PATH"]
                assert params["config"]["sandbox_workspace_write"]["writable_roots"] == [
                    str(Path(report).parent), env["ANULUS_EVIDENCE_DIR"]
                ]
            expected_approval = opt("--expect-approval")
            if expected_approval is not None:
                assert params["approvalPolicy"] == expected_approval
            if MODE == "slow":
                time.sleep(0.3)
            dump_credentials()
            reply(frame, {"thread": {"id": session}, "model": confirmed_model("confirmed-codex")})
    elif method == "session/set_config_option" and ACP and MODE == "desktop":
        if control_marker := opt("--hold-control"):
            Path(control_marker).write_text("received", encoding="utf-8")
            return
        if params.get("configId") == "model":
            desktop_model = params["value"]
        elif params.get("configId") == "thought_level":
            desktop_thought = params["value"]
        reply(frame, {"configOptions": desktop_acp_config_options()})
    elif method == "model/list" and MODE == "desktop":
        reply(frame, {"data": [
            {"model": "review-v1", "displayName": "review-v1",
             "supportedReasoningEfforts": [{"reasoningEffort": "medium"}, {"reasoningEffort": "high"}],
             "defaultReasoningEffort": "medium"},
            {"model": "review-pro", "displayName": "review-pro",
             "supportedReasoningEfforts": [{"reasoningEffort": "medium"}, {"reasoningEffort": "high"}, {"reasoningEffort": "xhigh"}],
             "defaultReasoningEffort": "high"},
        ]})
    elif method == "model/list" and MODE == "slow":
        reply(frame, {"data": [
            {"model": "confirmed-codex", "displayName": "Default example",
             "supportedReasoningEfforts": [{"reasoningEffort": "medium"}], "defaultReasoningEffort": "medium"},
            {"model": "selected-live", "displayName": "Selected example",
             "supportedReasoningEfforts": [{"reasoningEffort": "medium"}, {"reasoningEffort": "high"}],
             "defaultReasoningEffort": "medium"},
        ]})
    elif method in {"session/prompt", "turn/start"}:
        assert active is None
        active = frame
        turn_model = params.get("model")
        serial += 1
        item = "turn-" + str(serial)
        if not ACP:
            reply(frame, {"turn": {"id": item, "status": "inProgress"}})
        blocks = params["prompt" if ACP else "input"]
        if len(blocks) > 1:
            assert env["ANULUS_ROLE"] in {"L1", "L2_INTERACTIVE"} and not env["ANULUS_JOB_ID"]
        if blocks[0]["text"] == "inspect host context":
            say("HOST CONTEXT " + json.dumps([block["text"] for block in blocks[1:]]))
            finish()
        else:
            turn(blocks[0]["text"])
    elif method in {"session/cancel", "turn/interrupt"}:
        if not ACP:
            reply(frame, {})
        if active is not None:
            log_desktop_turn({"cancelled": True, "kind": "cancel"})
            finish(cancelled=True)
    elif method == "session/close":
        reply(frame, {})
    elif frame.get("id") == user_input_id + str(serial):
        result = frame["result"]
        if ACP:
            if result["action"] != "accept":
                say("INPUT " + result["action"])
                if result["action"] != "cancel":
                    finish()
                return
            colour = result["content"]["q1"]
            secret = result["content"]["q2"]
            assert colour in {os.environ.get("EXAMPLE_ENGINE_VALUE", "green"), "blue"}
        else:
            if not result["answers"]:
                say("INPUT declined")
                finish()
                return
            colour = result["answers"]["q1"]["answers"][0]
            secret = result["answers"]["q2"]["answers"][0]
        say(f"INPUT received {colour}. Echo: " + secret[:3])
        say(secret[3:] + ".")
        if ACP:
            tool_update("input-tool", "Checked input", "completed", f"Secret echo: {secret}")
        else:
            codex("item/completed", item={
                "id": "input-tool", "type": "commandExecution", "command": "Check input",
                "status": "completed", "aggregatedOutput": f"Secret echo: {secret}",
            })
        finish()
    elif frame.get("id") == approval:
        if MODE == "desktop":
            result = frame.get("result", {})
            outcome = result.get("outcome", {}).get("optionId") or result.get("decision") or "unknown"
            say(f"审批结果：{outcome}")
            log_desktop_turn({"approval": outcome, "kind": "approval"})
        else:
            say("APPROVAL " + json.dumps(frame["result"]))
        finish()


buffer = b""
cmd_seq = 0
while True:
    if MODE == "scope" and active is not None and release is None and env["ANULUS_JOB_ID"]:
        request = Path(env["ANULUS_EVIDENCE_DIR"]) / "request-outcome"
        if request.exists():
            request.unlink()
            scope_outcome()
    if release is not None and release.exists():
        task = Path(env["ANULUS_BRIEF_PATH"]).name.split("-")[0]
        if MODE == "scope":
            release.unlink()
            finish()
        elif task == "ABORT":
            report("gap_blocked", "spec_gap")
            release = None
        elif task == "CHECK":
            finish(error="Verifier unavailable" if "--verify-error" in ARGS else None)
        else:
            if task in {"BATCH", "CHILD", "ERROR", "RECEIPT"}:
                report("delivered", path=env["ANULUS_REPORT_PATH"])
            finish()
    if MODE in {"interactive", "desktop"} and CRED_DIR and active is not None and env["ANULUS_JOB_ID"]:
        text = None
        numbered = Path(CRED_DIR) / f'{env["ANULUS_SESSION_ID"]}.command.{cmd_seq}'
        if numbered.exists():
            text = numbered.read_text(encoding="utf-8")
            cmd_seq += 1
        else:
            control = Path(CRED_DIR) / f'{env["ANULUS_SESSION_ID"]}.command'
            if control.exists():
                text = control.read_text(encoding="utf-8")
                control.unlink()
        if text is not None:
            if MODE == "interactive":
                turn_interactive(text)
            else:
                turn_desktop(text)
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
