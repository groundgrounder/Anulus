#!/usr/bin/env python3
"""Exercise and capture the native structured chat widgets against mock_protocol_engine.py."""
import argparse
from collections import Counter
import csv
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import socket
import struct
import subprocess
import tempfile
import threading
import time
import tomllib
import zlib
from urllib.parse import unquote

REPO = Path(__file__).resolve().parents[3]
BASE_MOCK = REPO / "crates/anulus-cli/tests/fixtures/mock_protocol_engine.py"
DEADLINE = 14
SETTINGS_X = 34
STATS_X = 74
STATS_HEADER_Y = 24
STATS_FILTER_FROM_RIGHT = 218
STATS_REFRESH_FROM_RIGHT = 180
STATS_EXPORT_FROM_RIGHT = 142
LEFT_HEADER_Y = 27
LEFT_COLLAPSE_X = 247
RIGHT_COLLAPSE_X = 958
LEFT_EXPAND_X = 30
RIGHT_EXPAND_X = 1162
FILE_LIST_X = 994
FILE_EDIT_X = 1067
FILE_SAVE_X = 1099
FILE_REVEAL_X = 1132
FILE_EXTERNAL_X = 1165


def wait(check, description):
    expires = time.monotonic() + DEADLINE
    while time.monotonic() < expires:
        result = check()
        if result:
            return result
        time.sleep(0.07)
    raise AssertionError(description)


def command(*args):
    return subprocess.check_output(args, text=True).strip()


def check_x11():
    assert "WAYLAND_DISPLAY" not in os.environ
    assert os.environ.get("ANULUS_GTK_ISOLATED_TEST") == "1"
    assert os.environ.get("GDK_BACKEND") == "x11"
    assert re.fullmatch(r":[0-9]+", os.environ.get("DISPLAY", ""))
    assert os.environ.get("XAUTHORITY")
    assert Path(os.environ["XDG_RUNTIME_DIR"]).is_dir()


def event(task, event_name, job, clock, role="L3", days_ago=1, hour=9, minute=0, host="workstation-a", **fields):
    target_day = (datetime.now(timezone.utc) - timedelta(days=days_ago)).strftime("%Y-%m-%d")
    return {
        "ts": f"{target_day}T{hour:02}:{minute:02}:{clock % 60:02}Z",
        "event_id": f"demo-{clock}",
        "host": host,
        "task_id": task,
        "job_id": job,
        "event": event_name,
        "role": role,
        **fields,
    }


PREVIEW_DOC = (
    "---\n"
    "title: 预览引擎概览\n"
    "owner: Anulus\n"
    "---\n"
    "\n"
    "# 预览引擎概览\n"
    "\n"
    "- [x] 22 类原生 Mermaid 矢量渲染\n"
    "- [x] 中栏原生结构化对话与行内审批\n"
    "\n"
    "> [!TIP] 渲染说明\n"
    "> 纯内存矢量绘制，支持深浅色切换与相对路径跳转。\n"
    "\n"
    "```rust\n"
    "fn render(dark: bool) -> &'static str {\n"
    '    if dark { "dark" } else { "light" }\n'
    "}\n"
    "```\n"
    "\n"
    "| 组件 | 对齐 | 状态 |\n"
    "| :--- | :---: | ---: |\n"
    "| 表格 | 居中 | 100% |\n"
    "| 图表 | 矢量 | 就绪 |\n"
    "\n"
    "```mermaid\n"
    "flowchart LR\n"
    "    A[源码] --> B[解析] --> C[渲染]\n"
    "```\n"
    "\n"
    "```mermaid\n"
    "sequenceDiagram\n"
    "    participant U as 用户\n"
    "    participant E as 引擎\n"
    "    U->>E: 请求预览\n"
    "    E-->>U: 返回场景\n"
    "```\n"
)

STANDALONE_MMD = (
    "stateDiagram-v2\n"
    "    [*] --> 阅读预览\n"
    "    阅读预览 --> 源码编辑 : 切换\n"
    "    源码编辑 --> 阅读预览 : 实时渲染\n"
    "    源码编辑 --> [*] : 保存\n"
)


def install_mock(root):
    mock = root / "mock_protocol_engine.py"
    source = BASE_MOCK.read_text(encoding="utf-8")
    # Support probe_engine_catalog (zero MCP servers) for both ACP and Codex mocks.
    source = source.replace(
        '            mount = params["mcpServers"][0]\n'
        '            env = {entry["name"]: entry["value"] for entry in mount["env"]}\n'
        '            session = params.get("sessionId", "engine-" + (opt("--fixture-session-id") or env["ANULUS_SESSION_ID"]))\n'
        '            dump_credentials()',
        '            servers = params.get("mcpServers") or []\n'
        '            if servers:\n'
        '                mount = servers[0]\n'
        '                env = {entry["name"]: entry["value"] for entry in mount["env"]}\n'
        '                session = params.get("sessionId", "engine-" + (opt("--fixture-session-id") or env["ANULUS_SESSION_ID"]))\n'
        '                dump_credentials()\n'
        '            else:\n'
        '                session = params.get("sessionId", "engine-probe")',
    )
    source = source.replace(
        '            mount = params["config"]["mcp_servers"]["anulus"]\n'
        '            assert mount["required"] and mount["default_tools_approval_mode"] == "approve"\n'
        '            assert params["config"]["projects"][os.getcwd()]["trust_level"] == "trusted"\n'
        '            env = mount["env"]\n'
        '            session = params.get("threadId", "engine-" + env["ANULUS_SESSION_ID"])',
        '            mcp_servers = params.get("config", {}).get("mcp_servers") or {}\n'
        '            if "anulus" in mcp_servers:\n'
        '                mount = mcp_servers["anulus"]\n'
        '                assert mount["required"] and mount["default_tools_approval_mode"] == "approve"\n'
        '                assert params["config"]["projects"][os.getcwd()]["trust_level"] == "trusted"\n'
        '                env = mount["env"]\n'
        '                session = params.get("threadId", "engine-" + env["ANULUS_SESSION_ID"])\n'
        '            else:\n'
        '                session = params.get("threadId", "engine-probe")',
    )
    source = source.replace(
        '            dump_credentials()\n'
        '            reply(frame, {"thread": {"id": session}, "model": confirmed_model("confirmed-codex")})',
        '            if env:\n'
        '                dump_credentials()\n'
        '            reply(frame, {"thread": {"id": session}, "model": confirmed_model("confirmed-codex")})',
    )
    # Support probe_protocol_engine (HomeMode::Native) and return server info on initialize.
    source = source.replace(
        'if not NATIVE:\n'
        '    assert Path(os.environ["HOME"]).parent.name.startswith("anulus-engine-")\n'
        '    assert os.environ["TMPDIR"].startswith(str(Path(os.environ["HOME"]).parent))',
        f'if not NATIVE and Path(os.environ["HOME"]).resolve() != Path({str((root / "home").resolve())!r}):\n'
        '    assert Path(os.environ["HOME"]).parent.name.startswith("anulus-engine-")\n'
        '    assert os.environ["TMPDIR"].startswith(str(Path(os.environ["HOME"]).parent))',
    )
    source = source.replace(
        '        reply(frame, {"protocolVersion": 1, "agentCapabilities": {\n'
        '            "loadSession": True, "sessionCapabilities": {"close": {}},\n'
        '        }} if ACP else {})',
        '        reply(frame, {"protocolVersion": 1, "agentInfo": {"name": "acp-mock", "title": "ACP Mock", "version": "1.0.0"}, "agentCapabilities": {\n'
        '            "loadSession": True, "mcpCapabilities": {"stdio": True}, "sessionCapabilities": {"close": {}},\n'
        '        }} if ACP else {"serverInfo": {"name": "codex-mock", "title": "Codex Mock", "version": "1.0.0"}})',
    )
    source = source.replace(
        '    if text == "DEMO_INPUT":\n'
        '        ask_user_input()\n'
        '        return',
        '    if text == "DEMO_INPUT":\n'
        '        ask_user_input()\n'
        '        return\n'
        '    if text == "DEMO_ASK_ACP":\n'
        '        event("elicitation/create", {\n'
        '            "sessionId": session, "mode": "form", "message": "配置部署参数",\n'
        '            "requestedSchema": {"type": "object", "required": ["mode", "features", "confirm", "token"], "properties": {\n'
        '                "mode": {"type": "string", "title": "部署策略", "description": "选择本次发布方式",\n'
        '                         "oneOf": [{"const": "canary", "title": "灰度发布", "description": "先切 10% 流量验证"},\n'
        '                                   {"const": "full", "title": "全量发布", "description": "直接替换全部节点"}]},\n'
        '                "features": {"type": "array", "title": "启用组件", "minItems": 1, "maxItems": 2,\n'
        '                             "items": {"oneOf": [{"const": "trace", "title": "链路追踪", "description": "采样调用耗时"},\n'
        '                                                 {"const": "audit", "title": "操作日志", "description": "记录关键动作"}]}},\n'
        '                "confirm": {"type": "boolean", "title": "保留回滚窗口"},\n'
        '                "token": {"type": "string", "title": "访问凭据", "format": "password", "default": "never-prefill-secret"},\n'
        '            }},\n'
        '        }, "demo-ask-" + str(serial))\n'
        '        return\n'
        '    if text == "DEMO_ASK_CODEX":\n'
        '        event("item/tool/requestUserInput", {\n'
        '            "threadId": session, "turnId": item, "itemId": "ask-codex", "isBlocking": True,\n'
        '            "questions": [\n'
        '                {"id": "target", "header": "目标环境", "question": "选择执行环境",\n'
        '                 "options": [{"label": "预发环境", "description": "隔离验证节点"},\n'
        '                             {"label": "演示环境", "description": "只读展示数据"}],\n'
        '                 "isOther": True, "isSecret": False},\n'
        '                {"id": "secret", "header": "凭据", "question": "输入临时口令",\n'
        '                 "options": None, "isOther": False, "isSecret": True},\n'
        '            ],\n'
        '        }, "demo-ask-" + str(serial))\n'
        '        return',
    )
    source = source.replace(
        '    elif frame.get("id") == user_input_id + str(serial):',
        '    elif str(frame.get("id", "")).startswith("demo-ask-"):\n'
        '        result = frame.get("result", {})\n'
        '        if ACP:\n'
        '            action = result.get("action", "decline")\n'
        '            log_desktop_turn({"kind": "demo_ask", "protocol": "acp", "result": result})\n'
        '            say("已收到配置" if action == "accept" else "已跳过配置")\n'
        '        else:\n'
        '            answers = result.get("answers", {})\n'
        '            log_desktop_turn({"kind": "demo_ask", "protocol": "codex", "result": result})\n'
        '            say("已收到环境" if answers else "已跳过环境")\n'
        '        finish()\n'
        '    elif frame.get("id") == user_input_id + str(serial):',
    )
    mock.write_text(source, encoding="utf-8")
    return mock


def install_mock_discovered_cli(root, mock, reports):
    bin_dir = root / "mock-bin"
    bin_dir.mkdir(exist_ok=True)
    omp = bin_dir / "omp"
    marker = root / "omp-launched"
    omp.write_text(
        "#!/bin/sh\n"
        f"printf '%s' \"$*\" > {json.dumps(str(marker))}\n"
        f"exec python3 -u {json.dumps(str(mock))} acp desktop --cred-dir {json.dumps(str(reports))} --model omp-hot-v1\n",
        encoding="utf-8",
    )
    omp.chmod(0o755)
    return bin_dir


SYNTHETIC_STATS_SECRET = "sk-anulus-test-secret-04"


def png_fixture():
    row = b"\0" + b"\x58\x9c\xd8" * 16
    image = b"\x89PNG\r\n\x1a\n"
    for chunk_type, payload in (
        (b"IHDR", struct.pack(">IIBBBBB", 16, 16, 8, 2, 0, 0, 0)),
        (b"IDAT", zlib.compress(row * 16)),
        (b"IEND", b""),
    ):
        chunk = chunk_type + payload
        image += struct.pack(">I", len(payload)) + chunk + struct.pack(">I", zlib.crc32(chunk) & 0xFFFFFFFF)
    return image


def prepare(root):
    for folder in ("root/runs", "area/prompts", "area/reports", "checkout/a", "checkout/b"):
        (root / folder).mkdir(parents=True)
    mock = install_mock(root)
    reports = root / "area/reports"
    snippet = (
        "// 示例项目的入口\n"
        "use std::path::Path;\n\n"
        "pub fn load_note(path: &Path) -> String {\n"
        '    let name = path.display();\n'
        '    let title = format!("Note: {name}");\n'
        "    title\n"
        "}\n\n"
        "#[test]\n"
        "fn keeps_the_file_name() {\n"
        '    assert!(load_note(Path::new("note.md")).contains("note.md"));\n'
        "}\n"
    )
    for directory in ("root", "area", "checkout/a", "checkout/b"):
        (root / directory / "src.rs").write_text(snippet, encoding="utf-8")
    (root / "root/notes.md").write_text("# 离线样例\n", encoding="utf-8")
    (root / "area/01-preview.md").write_text(PREVIEW_DOC, encoding="utf-8")
    (root / "area/plan.yaml").write_text(
        "tasks:\n  - id: DEMO\n    title: 并行检查\n"
        "  - id: REVIEW\n    title: 文稿确认\n",
        encoding="utf-8",
    )
    for task in ("DEMO", "REVIEW"):
        (root / "area/prompts" / f"{task}-v1.md").write_text(
            "# Offline fixture\n\nScope: fixture checkout.\nA1: run the mock protocol.\n",
            encoding="utf-8",
        )
    stats = [
        # Day -6 (morning, workstation-a, sample-v2 delivered + verify_passed)
        event("BUILD", "delivered", "j-build", 1, days_ago=6, hour=9, minute=10, host="workstation-a",
              brief_version="v1", engine="acp-mock", model="sample-v2", model_family="sample",
              profile="code", duration_sec=34,
              usage={"input_tokens": 52000, "cache_read_tokens": 38000, "cache_write_tokens": 6000,
                     "output_tokens": 14000, "reasoning_tokens": 3600, "cost_usd": 0.14},
              summary="Implemented initial stats analytics module"),
        event("BUILD", "verify_passed", "j-build-v", 2, role="VERIFY", parent_job_id="j-build",
              days_ago=6, hour=9, minute=35, host="workstation-a", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="ok", duration_sec=16,
              usage={"input_tokens": 12000, "cache_read_tokens": 4000, "output_tokens": 2200,
                     "cost_usd": 0.03}),
        # Day -5 (afternoon, laptop-b, sample-v1 delivered + verify_passed)
        event("CHART", "delivered", "j-chart", 3, days_ago=5, hour=14, minute=20, host="laptop-b",
              brief_version="v1", engine="acp-mock", model="sample-v1", model_family="sample",
              profile="code", duration_sec=62,
              usage={"input_tokens": 64000, "cache_read_tokens": 28000, "cache_write_tokens": 8000,
                     "output_tokens": 19000, "reasoning_tokens": 4500, "cost_usd": 0.18, "cost_estimated": True},
              summary="Built native Cairo donut and scatter plot canvases"),
        event("CHART", "verify_passed", "j-chart-v", 4, role="VERIFY", parent_job_id="j-chart",
              days_ago=5, hour=14, minute=45, host="laptop-b", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="ok", duration_sec=19,
              usage={"input_tokens": 11000, "output_tokens": 1900, "cost_usd": 0.025}),
        # Day -4 (night 21:00, workstation-a, fast-v1 delivered + verify_passed)
        event("LINT", "delivered", "j-lint", 5, days_ago=4, hour=21, minute=15, host="workstation-a",
              brief_version="v1", engine="acp-mock", model="fast-v1", model_family="fast",
              profile="fast", duration_sec=18,
              usage={"input_tokens": 24000, "cache_read_tokens": 18000, "cache_write_tokens": 2500,
                     "output_tokens": 6500, "reasoning_tokens": 1200, "cost_usd": 0.04},
              summary="Verified bilingual glossary and single-point labels"),
        event("LINT", "verify_passed", "j-lint-v", 6, role="VERIFY", parent_job_id="j-lint",
              days_ago=4, hour=21, minute=30, host="workstation-a", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="ok", duration_sec=11,
              usage={"input_tokens": 8000, "output_tokens": 1400, "cost_usd": 0.015}),
        # Day -3 (late night 01:00, laptop-b, gap_blocked + handoff_delivered)
        event("SYNC", "gap_blocked", "j-sync", 7, days_ago=3, hour=1, minute=10, host="laptop-b",
              brief_version="v1", engine="acp-mock", model="sample-v1", model_family="sample",
              profile="general", reason_code="spec_gap", duration_sec=12,
              usage={"input_tokens": 14000, "output_tokens": 2600, "cost_usd": 0.02},
              summary="Paused waiting for target timezone clarification"),
        event("HAND", "handoff_delivered", "j-hand", 8, role="L2_HANDOFF", days_ago=3, hour=15, minute=40,
              host="workstation-a", brief_version="v1", engine="codex-mock", model="review-v1",
              model_family="review", profile="general", reason_code="ok", duration_sec=28,
              usage={"input_tokens": 18000, "cache_read_tokens": 9000, "output_tokens": 4100,
                     "cost_usd": 0.05},
              summary="Cross-workspace handoff completed cleanly"),
        # Day -2 (evening 20:00, workstation-a, sample-v1 spec rework + failed env issue)
        event("DOC", "delivered", "doc", 9, days_ago=2, hour=20, minute=5, host="workstation-a",
              brief_version="v1", engine="acp-mock", model="sample-v1", model_family="sample",
              profile="general", duration_sec=48,
              usage={"input_tokens": 36000, "cache_read_tokens": 16000, "cache_write_tokens": 3500,
                     "output_tokens": 9800, "reasoning_tokens": 2100, "cost_usd": 0.09},
              summary="Drafted bilingual usage documentation"),
        event("DOC", "verify_rework", "doc-v", 10, role="VERIFY", parent_job_id="doc",
              days_ago=2, hour=20, minute=25, host="workstation-a", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="spec_gap", duration_sec=14,
              usage={"input_tokens": 9500, "output_tokens": 1800, "cost_usd": 0.02}),
        event("PROBE", "failed", "j-probe", 11, days_ago=2, hour=22, minute=5, host="laptop-b",
              brief_version="v1", engine=f"probe-{SYNTHETIC_STATS_SECRET}", model="fast-v1", model_family="fast",
              profile="fast", reason_code="env_issue", duration_sec=8,
              usage={"input_tokens": 4200, "output_tokens": 600, "cost_usd": 0.006},
              summary="Transient network timeout during probe"),
        # Day -1 (multiple runs -> peak day, including SAMPLE tech_bug rework and REVIEW needs_human)
        event("SAMPLE", "delivered", "delivery", 12, days_ago=1, hour=10, minute=15, host="workstation-a",
              brief_version="v1", engine="acp-mock", model="sample-v2", model_family="sample",
              profile="general", duration_sec=24,
              usage={"input_tokens": 84210, "cache_read_tokens": 42105, "cache_write_tokens": 9200,
                     "output_tokens": 22249, "reasoning_tokens": 5200, "cost_usd": 0.21},
              summary="Delivered sample-v2 patch for verification"),
        event("SAMPLE", "verify_rework", "verify", 13, role="VERIFY", parent_job_id="delivery",
              days_ago=1, hour=10, minute=35, host="workstation-a", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="tech_bug", duration_sec=13,
              usage={"input_tokens": 10500, "output_tokens": 2100, "cost_usd": 0.022}),
        event("AUDIT", "delivered", "j-audit", 14, days_ago=1, hour=16, minute=10, host="laptop-b",
              brief_version="v1", engine="acp-mock", model="sample-v2", model_family="sample",
              profile="code", duration_sec=28,
              usage={"input_tokens": 44000, "cache_read_tokens": 31000, "cache_write_tokens": 4500,
                     "output_tokens": 11200, "reasoning_tokens": 2800, "cost_usd": 0.11},
              summary=f"Completed DST boundary audit across timezones (token={SYNTHETIC_STATS_SECRET})"),
        event("REVIEW", "needs_human", "review-v", 15, role="VERIFY", parent_job_id="j-audit",
              days_ago=1, hour=16, minute=30, host="laptop-b", brief_version="v1",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="human_gate", duration_sec=9,
              usage={"input_tokens": 7500, "output_tokens": 1300, "cost_usd": 0.014},
              summary="Automated checks passed; ready for desktop inspection"),
        event("sess-l1-001122334455", "interactive_turn", None, 16, role="L1",
              days_ago=1, hour=11, minute=5, host="workstation-a",
              engine="acp-mock", model="sample-v2", model_family="sample", profile="general",
              duration_sec=18,
              usage={"input_tokens": 18000, "cache_read_tokens": 12000, "output_tokens": 3500,
                     "reasoning_tokens": 900, "cost_usd": 0.045}),
        event("sess-l2-aabbccddeeff", "interactive_turn", None, 17, role="L2_INTERACTIVE",
              days_ago=1, hour=17, minute=20, host="laptop-b",
              engine="acp-mock", model="sample-v1", model_family="sample", profile="general",
              duration_sec=24,
              usage={"input_tokens": 26000, "cache_read_tokens": 16000, "output_tokens": 5200,
                     "reasoning_tokens": 1400, "cost_usd": 0.068}),
    ]
    (root / "root/runs/fixture.jsonl").write_text(
        "".join(json.dumps(row) + "\n" for row in stats), encoding="utf-8"
    )
    editor = root / "mock-editor.sh"
    editor.write_text('printf "%s" "$2" > "$1"\n', encoding="utf-8")
    config = root / "config.toml"
    config.write_text(
        f"""
confirm_before_dispatch = true
external_editor = ["sh", {json.dumps(str(editor))}, {json.dumps(str(root / 'external-argv'))}]
[level1]
id = "daily"
path = "root"
[[level2]]
id = "studio"
path = "area"
[[level3]]
id = "studio/sample"
path = "checkout"
level2 = "studio"

[engines.acp-mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {json.dumps(str(mock))}, "acp", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "sample-v2"]
default_family = "sample"
[engines.acp-mock.protocol_env]
SYNTHETIC_API_KEY = {json.dumps(SYNTHETIC_STATS_SECRET)}

[engines.codex-mock]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {json.dumps(str(mock))}, "codex", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "review-v1"]
default_family = "review"

[engines.flaky-mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {json.dumps(str(mock))}, "acp", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "sample-v2", "--fail-once", {json.dumps(str(root / "flaky.once"))}]
default_family = "sample"

[profiles]
general = [{{engine = "acp-mock"}}]
code = [{{engine = "acp-mock"}}]
verify_cross = [{{engine = "codex-mock"}}]

[proxy]
strict_direct = true
default_profile = "loopback"
[proxy.profiles.loopback.env]
HTTP_PROXY = "http://127.0.0.1:9"
[[proxy.rules]]
engines = ["codex-mock"]
profile = "loopback"
""",
        encoding="utf-8",
    )
    return config


def prepare_handoff(root):
    for folder in (
        "root/runs",
        "origin/handoffs",
        "origin/reports",
        "target/prompts",
        "target/reports",
    ):
        (root / folder).mkdir(parents=True)
    repo = root / "target-repo"
    repo.mkdir()
    for git_args in (
        ("init", "-b", "main"),
        ("config", "user.name", "Anulus Test"),
        ("config", "user.email", "test@example.invalid"),
    ):
        subprocess.run(["git", "-C", str(repo), *git_args], check=True, capture_output=True)
    snippet = (
        "// 跨区受理示例\n"
        "pub fn status_text() -> &'static str {\n"
        '    "ok"\n'
        "}\n"
    )
    (repo / "src.rs").write_text(snippet, encoding="utf-8")
    subprocess.run(["git", "-C", str(repo), "add", "src.rs"], check=True, capture_output=True)
    subprocess.run(
        ["git", "-C", str(repo), "commit", "-m", "initial commit"],
        check=True,
        capture_output=True,
    )
    (root / "root/src.rs").write_text(snippet, encoding="utf-8")
    (root / "origin/src.rs").write_text(snippet, encoding="utf-8")
    (root / "target/src.rs").write_text(snippet, encoding="utf-8")
    (root / "origin/handoffs/2026-12-14-to-target-repro.md").write_text(
        "# 现象报告\n\n跨区复现步骤与观察。\n", encoding="utf-8"
    )
    (root / "target/prompts/FIX-01-v1.md").write_text(
        "# 跨区修复任务书\n\n范围：测试仓库。\nA1：验证修复。\n",
        encoding="utf-8",
    )
    mock = install_mock(root)
    reports = root / "target/reports"
    editor = root / "mock-editor.sh"
    editor.write_text('printf "%s" "$2" > "$1"\n', encoding="utf-8")
    config = root / "config.toml"
    config.write_text(
        f"""
confirm_before_dispatch = true
external_editor = ["sh", {json.dumps(str(editor))}, {json.dumps(str(root / 'external-argv'))}]
[level1]
id = "daily"
path = "root"
[[level2]]
id = "origin"
path = "origin"
[[level2]]
id = "target"
path = "target"
[[level3]]
id = "target/repo"
path = "target-repo"
level2 = "target"

[engines.acp-mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {json.dumps(str(mock))}, "acp", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "sample-v2"]
default_family = "sample"

[profiles]
general = [{{engine = "acp-mock"}}]
handoff = [{{engine = "acp-mock"}}]
""",
        encoding="utf-8",
    )
    return config


def prepare_preview(root):
    for folder in ("root/runs", "area/reports"):
        (root / folder).mkdir(parents=True)
    mock = install_mock(root)
    reports = root / "area/reports"
    (root / "root/notes.md").write_text("# 工作台\n", encoding="utf-8")
    (root / "area/01-preview.md").write_text(PREVIEW_DOC, encoding="utf-8")
    (root / "area/90-light.png").write_bytes(png_fixture())
    (root / "area/91-broken.png").write_bytes(b"invalid image")
    (root / "area/92-binary.bin").write_bytes(b"\0\xffbinary fixture")
    (root / "area/93-large.txt").write_bytes(b"x" * (2 * 1024 * 1024 + 1))
    (root / "area/02-flow.mmd").write_text(STANDALONE_MMD, encoding="utf-8")
    (root / "area/src.rs").write_text("pub fn demo() {}\n", encoding="utf-8")
    editor = root / "mock-editor.sh"
    editor.write_text('printf "%s" "$2" > "$1"\n', encoding="utf-8")
    install_default_editor(root)
    config = root / "config.toml"
    config.write_text(
        f"""
confirm_before_dispatch = false
external_editor = ["sh", {json.dumps(str(editor))}, {json.dumps(str(root / 'external-argv'))}]
[level1]
id = "daily"
path = "root"
[[level2]]
id = "studio"
path = "area"

[engines.acp-mock]
program = "python3"
protocol = "acp"
protocol_args = ["-u", {json.dumps(str(mock))}, "acp", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "sample-v2"]
default_family = "sample"

[profiles]
general = [{{engine = "acp-mock"}}]
""",
        encoding="utf-8",
    )
    return config


class MockFileManager1:
    """Lightweight pure-Python org.freedesktop.FileManager1 mock on the isolated session D-Bus."""

    def __init__(self):
        self.calls = []
        self._lock = threading.Lock()
        self._serial = 0
        self._closed = False
        self._sock = self._connect_session_bus()
        self._authenticate()
        self._hello_and_claim()
        self._thread = threading.Thread(target=self._serve, daemon=True)
        self._thread.start()

    @staticmethod
    def _connect_session_bus():
        addr = os.environ.get("DBUS_SESSION_BUS_ADDRESS", "")
        if not addr.startswith("unix:"):
            raise RuntimeError(f"unsupported DBUS_SESSION_BUS_ADDRESS: {addr!r}")
        params = {}
        for part in addr.split(";", 1)[0][5:].split(","):
            if "=" in part:
                k, v = part.split("=", 1)
                params[k] = unquote(v)
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        if "path" in params:
            sock.connect(params["path"])
        elif "abstract" in params:
            sock.connect("\0" + params["abstract"])
        else:
            raise RuntimeError(f"missing unix path/abstract in {addr!r}")
        return sock

    def _next_serial(self):
        self._serial += 1
        return self._serial

    def _authenticate(self):
        uid_hex = str(os.getuid()).encode("ascii").hex().encode("ascii")
        self._sock.sendall(b"\0AUTH EXTERNAL " + uid_hex + b"\r\n")
        buf = b""
        while b"\r\n" not in buf:
            chunk = self._sock.recv(1024)
            if not chunk:
                raise RuntimeError("D-Bus closed during SASL auth")
            buf += chunk
        line = buf.split(b"\r\n", 1)[0]
        if not line.startswith(b"OK "):
            raise RuntimeError(f"D-Bus SASL auth rejected: {line!r}")
        self._sock.sendall(b"BEGIN\r\n")

    @staticmethod
    def _pad(buf, align):
        rem = len(buf) % align
        if rem:
            buf.extend(b"\0" * (align - rem))

    @classmethod
    def _pack_string(cls, buf, value):
        cls._pad(buf, 4)
        encoded = value.encode("utf-8")
        buf.extend(struct.pack("<I", len(encoded)))
        buf.extend(encoded)
        buf.append(0)

    @classmethod
    def _pack_sig(cls, buf, sig):
        encoded = sig.encode("ascii")
        buf.append(len(encoded))
        buf.extend(encoded)
        buf.append(0)

    @classmethod
    def _pack_field(cls, buf, code, sig, value):
        cls._pad(buf, 8)
        buf.append(code)
        cls._pack_sig(buf, sig)
        if sig in ("s", "o"):
            cls._pack_string(buf, value)
        elif sig == "g":
            cls._pack_sig(buf, value)
        elif sig == "u":
            cls._pad(buf, 4)
            buf.extend(struct.pack("<I", value))
        else:
            raise ValueError(sig)

    def _build_message(self, msg_type, fields, body=b"", serial=None):
        if serial is None:
            serial = self._next_serial()
        fbuf = bytearray()
        for code, sig, val in fields:
            self._pack_field(fbuf, code, sig, val)
        header = bytearray(struct.pack("<BBBBIII", ord("l"), msg_type, 0, 1, len(body), serial, len(fbuf)))
        header.extend(fbuf)
        self._pad(header, 8)
        header.extend(body)
        return serial, bytes(header)

    def _recv_exact(self, n):
        out = bytearray()
        while len(out) < n:
            chunk = self._sock.recv(n - len(out))
            if not chunk:
                return None
            out.extend(chunk)
        return bytes(out)

    @staticmethod
    def _align(pos, align):
        rem = pos % align
        return pos + (align - rem) if rem else pos

    def _recv_message(self):
        fixed = self._recv_exact(16)
        if fixed is None:
            return None
        endian = "<" if fixed[0] == ord("l") else ">"
        msg_type, _flags, _ver = fixed[1], fixed[2], fixed[3]
        body_len, serial, fields_len = struct.unpack(endian + "III", fixed[4:16])
        padded_fields = self._align(fields_len, 8)
        rest = self._recv_exact(padded_fields + body_len)
        if rest is None:
            return None
        fbytes = rest[:fields_len]
        body = rest[padded_fields:]
        headers = {}
        pos = 0
        while pos < fields_len:
            pos = self._align(pos, 8)
            code = fbytes[pos]
            pos += 1
            sig_len = fbytes[pos]
            pos += 1
            sig = fbytes[pos : pos + sig_len].decode("ascii")
            pos += sig_len + 1
            if sig in ("s", "o"):
                pos = self._align(pos, 4)
                slen = struct.unpack(endian + "I", fbytes[pos : pos + 4])[0]
                pos += 4
                val = fbytes[pos : pos + slen].decode("utf-8")
                pos += slen + 1
            elif sig == "g":
                glen = fbytes[pos]
                pos += 1
                val = fbytes[pos : pos + glen].decode("ascii")
                pos += glen + 1
            elif sig == "u":
                pos = self._align(pos, 4)
                val = struct.unpack(endian + "I", fbytes[pos : pos + 4])[0]
                pos += 4
            else:
                break
            headers[code] = val
        return {
            "endian": endian,
            "type": msg_type,
            "serial": serial,
            "headers": headers,
            "body": body,
        }

    def _hello_and_claim(self):
        hello_serial, msg = self._build_message(
            1,
            [
                (1, "o", "/org/freedesktop/DBus"),
                (2, "s", "org.freedesktop.DBus"),
                (3, "s", "Hello"),
                (6, "s", "org.freedesktop.DBus"),
            ],
        )
        self._sock.sendall(msg)
        while True:
            reply = self._recv_message()
            assert reply is not None, "D-Bus disconnected waiting for Hello reply"
            if reply["type"] == 2 and reply["headers"].get(5) == hello_serial:
                break

        body = bytearray()
        self._pack_string(body, "org.freedesktop.FileManager1")
        self._pad(body, 4)
        body.extend(struct.pack("<I", 4))  # DBUS_NAME_FLAG_DO_NOT_QUEUE
        req_serial, msg = self._build_message(
            1,
            [
                (1, "o", "/org/freedesktop/DBus"),
                (2, "s", "org.freedesktop.DBus"),
                (3, "s", "RequestName"),
                (6, "s", "org.freedesktop.DBus"),
                (8, "g", "su"),
            ],
            bytes(body),
        )
        self._sock.sendall(msg)
        while True:
            reply = self._recv_message()
            assert reply is not None, "D-Bus disconnected waiting for RequestName reply"
            if reply["type"] == 2 and reply["headers"].get(5) == req_serial:
                code = struct.unpack(reply["endian"] + "I", reply["body"][:4])[0]
                assert code == 1, f"failed to claim org.freedesktop.FileManager1: code={code}"
                break

    @classmethod
    def _parse_show_items_body(cls, endian, body):
        arr_len = struct.unpack(endian + "I", body[0:4])[0]
        pos = 4
        end = 4 + arr_len
        uris = []
        while pos < end:
            pos = cls._align(pos, 4)
            slen = struct.unpack(endian + "I", body[pos : pos + 4])[0]
            pos += 4
            uris.append(body[pos : pos + slen].decode("utf-8"))
            pos += slen + 1
        startup_id = ""
        pos = cls._align(pos, 4)
        if pos + 4 <= len(body):
            slen = struct.unpack(endian + "I", body[pos : pos + 4])[0]
            pos += 4
            startup_id = body[pos : pos + slen].decode("utf-8")
        return uris, startup_id

    def _serve(self):
        while not self._closed:
            try:
                msg = self._recv_message()
            except OSError:
                break
            if msg is None:
                break
            if msg["type"] != 1:
                continue
            headers = msg["headers"]
            member = headers.get(3)
            sender = headers.get(7)
            reply_fields = [(5, "u", msg["serial"])]
            if sender:
                reply_fields.append((6, "s", sender))
            if member in ("ShowItems", "ShowFolders"):
                uris, startup_id = self._parse_show_items_body(msg["endian"], msg["body"])
                with self._lock:
                    self.calls.append({"method": member, "uris": uris, "startup_id": startup_id})
                _, reply = self._build_message(2, reply_fields)
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break
            elif member == "Ping":
                _, reply = self._build_message(2, reply_fields)
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break
            elif member == "Introspect":
                xml = (
                    '<node><interface name="org.freedesktop.FileManager1">'
                    '<method name="ShowItems"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>'
                    '<method name="ShowFolders"><arg type="as" direction="in"/><arg type="s" direction="in"/></method>'
                    '</interface></node>'
                )
                body = bytearray()
                self._pack_string(body, xml)
                reply_fields.append((8, "g", "s"))
                _, reply = self._build_message(2, reply_fields, bytes(body))
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break

    def snapshot(self):
        with self._lock:
            return list(self.calls)

    def clear(self):
        with self._lock:
            self.calls.clear()

    def close(self):
        self._closed = True
        try:
            self._sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        try:
            self._sock.close()
        except OSError:
            pass
        self._thread.join(timeout=2)


class MockStatusNotifierWatcher(MockFileManager1):
    """Lightweight pure-Python org.kde.StatusNotifierWatcher mock on the isolated session D-Bus."""

    def __init__(self, host_registered=True):
        self.items = []
        self.host_registered = host_registered
        super().__init__()

    def _hello_and_claim(self):
        hello_serial, msg = self._build_message(
            1,
            [
                (1, "o", "/org/freedesktop/DBus"),
                (2, "s", "org.freedesktop.DBus"),
                (3, "s", "Hello"),
                (6, "s", "org.freedesktop.DBus"),
            ],
        )
        self._sock.sendall(msg)
        while True:
            reply = self._recv_message()
            assert reply is not None, "D-Bus disconnected waiting for Hello reply"
            if reply["type"] == 2 and reply["headers"].get(5) == hello_serial:
                break

        body = bytearray()
        self._pack_string(body, "org.kde.StatusNotifierWatcher")
        self._pad(body, 4)
        body.extend(struct.pack("<I", 4))
        req_serial, msg = self._build_message(
            1,
            [
                (1, "o", "/org/freedesktop/DBus"),
                (2, "s", "org.freedesktop.DBus"),
                (3, "s", "RequestName"),
                (6, "s", "org.freedesktop.DBus"),
                (8, "g", "su"),
            ],
            bytes(body),
        )
        self._sock.sendall(msg)
        while True:
            reply = self._recv_message()
            assert reply is not None, "D-Bus disconnected waiting for RequestName reply"
            if reply["type"] == 2 and reply["headers"].get(5) == req_serial:
                code = struct.unpack(reply["endian"] + "I", reply["body"][:4])[0]
                assert code == 1, f"failed to claim org.kde.StatusNotifierWatcher: code={code}"
                break

    @classmethod
    def _parse_strings(cls, endian, body, count):
        pos = 0
        out = []
        for _ in range(count):
            pos = cls._align(pos, 4)
            slen = struct.unpack(endian + "I", body[pos : pos + 4])[0]
            pos += 4
            out.append(body[pos : pos + slen].decode("utf-8"))
            pos += slen + 1
        return out

    def _serve(self):
        while not self._closed:
            try:
                msg = self._recv_message()
            except OSError:
                break
            if msg is None:
                break
            if msg["type"] != 1:
                continue
            headers = msg["headers"]
            member = headers.get(3)
            sender = headers.get(7)
            reply_fields = [(5, "u", msg["serial"])]
            if sender:
                reply_fields.append((6, "s", sender))
            if member == "RegisterStatusNotifierItem":
                (service,) = self._parse_strings(msg["endian"], msg["body"], 1)
                with self._lock:
                    self.items.append(service)
                _, reply = self._build_message(2, reply_fields)
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break
            elif member == "Get":
                _iface, prop = self._parse_strings(msg["endian"], msg["body"], 2)
                body = bytearray()
                if prop == "IsStatusNotifierHostRegistered":
                    self._pack_sig(body, "b")
                    self._pad(body, 4)
                    body.extend(struct.pack("<I", 1 if self.host_registered else 0))
                    reply_fields.append((8, "g", "v"))
                    _, reply = self._build_message(2, reply_fields, bytes(body))
                else:
                    self._pack_string(body, f"unknown property {prop}")
                    reply_fields.append((4, "s", "org.freedesktop.DBus.Error.UnknownProperty"))
                    reply_fields.append((8, "g", "s"))
                    _, reply = self._build_message(3, reply_fields, bytes(body))
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break
            elif member == "Ping":
                _, reply = self._build_message(2, reply_fields)
                try:
                    self._sock.sendall(reply)
                except OSError:
                    break

    def registered_items(self):
        with self._lock:
            return list(self.items)


class Desktop:
    def __init__(
        self,
        root,
        scheme,
        output,
        fallback=False,
        handoff=False,
        preview=False,
        reuse_root=False,
        lang="zh",
        mock_file_manager=False,
        allow_hide_on_close=False,
    ):
        self.root = root
        self.output = output
        self.file_manager = MockFileManager1() if mock_file_manager else None
        if reuse_root:
            self.reports = root / "area/reports"
            self.config = root / "config.toml"
        elif preview:
            self.reports = root / "area/reports"
            self.config = prepare_preview(root)
        elif handoff:
            self.reports = root / "target/reports"
            self.config = prepare_handoff(root)
        else:
            self.reports = root / "area/reports"
            self.config = prepare(root)
            if fallback:
                self.config.write_text(
                    re.sub(r"^external_editor = .*\n", "", self.config.read_text(), flags=re.M),
                    encoding="utf-8",
                )
                install_default_editor(root)

        target = Path(os.environ.get("CARGO_TARGET_DIR", REPO / "target")) / "debug"
        self.cli = target / "anulus"
        self.log = tempfile.TemporaryFile()
        env = {key: value for key, value in os.environ.items() if not key.lower().endswith("_proxy")}
        env["HOME"] = str(root / "home")
        runtime_dir = root / "runtime"
        runtime_dir.mkdir(exist_ok=True)
        if len(str(runtime_dir)) <= 68:
            env["TMPDIR"] = str(runtime_dir)
        else:
            # Keep Unix socket paths (`$TMPDIR/anulus-bus-.../bus.sock`) under Linux SUN_LEN (108).
            candidate = Path(os.environ.get("TMPDIR", "/tmp"))
            if candidate.name.startswith("nix-shell.") and os.access(candidate.parent, os.W_OK):
                candidate = candidate.parent
            env["TMPDIR"] = str(candidate)
        env["ANULUS_DATA_DIR"] = str(root / "data")
        env["XDG_DATA_HOME"] = str(root / "xdg-data")
        (root / "home").mkdir(exist_ok=True)
        (root / "data").mkdir(exist_ok=True)
        (root / "xdg-data").mkdir(exist_ok=True)
        env["ANULUS_CLI"] = str(self.cli)
        env["ANULUS_SKILLS"] = str(REPO / "workflow/skills")
        if allow_hide_on_close:
            env["ANULUS_GTK_TEST_ALLOW_HIDE_ON_CLOSE"] = "1"
        mock_script = root / "mock_protocol_engine.py"
        if mock_script.exists():
            mock_bin = install_mock_discovered_cli(root, mock_script, self.reports)
            host_home = os.environ.get("HOME", "")
            path_parts = [
                part
                for part in env.get("PATH", "").split(os.pathsep)
                if part and (not host_home or not part.startswith(host_home))
            ]
            # Filter out any preinstalled official CLIs from system PATH so discovery is deterministic.
            filtered_parts = [
                part
                for part in path_parts
                if not any((Path(part) / name).is_file() for name in ("agy", "omp", "codex"))
            ]
            env["PATH"] = os.pathsep.join([str(mock_bin), *filtered_parts])
        cmd = [target / "anulus-gtk", "--config", self.config, "--color-scheme", scheme]
        if lang:
            cmd.extend(["--lang", lang])
        self.proc = subprocess.Popen(
            cmd,
            stdout=self.log,
            stderr=subprocess.STDOUT,
            env=env,
            cwd=root,
        )
        self.wid = wait(self.window, "desktop window did not map")
        self.pause()

    def window(self):
        result = subprocess.run(
            ["xdotool", "search", "--all", "--pid", str(self.proc.pid), "--onlyvisible", "--name", "^Anulus$"],
            check=False,
            capture_output=True,
            text=True,
        )
        if result.returncode == 0:
            return result.stdout.split()[0]
        if self.proc.poll() is not None:
            self.log.seek(0)
            raise RuntimeError(self.log.read().decode())
        return None

    def settings_windows(self):
        result = subprocess.run(
            [
                "xdotool", "search", "--all", "--pid", str(self.proc.pid),
                "--onlyvisible", "--name", "^(设置|Settings)$",
            ],
            check=False,
            capture_output=True,
            text=True,
        )
        if result.returncode == 0:
            return [w for w in result.stdout.split() if w != self.wid]
        if self.proc.poll() is not None:
            self.log.seek(0)
            raise RuntimeError(self.log.read().decode())
        return []

    def wait_settings_window(self):
        wid = wait(
            lambda: (wins := self.settings_windows()) and wins[0],
            "independent settings window did not map",
        )
        subprocess.run(["xdotool", "windowfocus", "--sync", wid], check=False, capture_output=True)
        self.pause()
        return wid

    def wait_settings_closed(self):
        wait(
            lambda: not self.settings_windows(),
            "independent settings window did not close",
        )
        subprocess.run(["xdotool", "windowfocus", "--sync", self.wid], check=False, capture_output=True)
        self.pause()

    def stats_windows(self):
        result = subprocess.run(
            [
                "xdotool", "search", "--all", "--pid", str(self.proc.pid),
                "--onlyvisible", "--name", "^(统计|Statistics)$",
            ],
            check=False,
            capture_output=True,
            text=True,
        )
        if result.returncode == 0:
            return [w for w in result.stdout.split() if w != self.wid]
        if self.proc.poll() is not None:
            self.log.seek(0)
            raise RuntimeError(self.log.read().decode())
        return []

    def wait_stats_window(self):
        wid = wait(
            lambda: (wins := self.stats_windows()) and wins[0],
            "independent statistics window did not map",
        )
        subprocess.run(["xdotool", "windowfocus", "--sync", wid], check=False, capture_output=True)
        self.pause()
        return wid

    def wait_stats_closed(self):
        wait(
            lambda: not self.stats_windows(),
            "independent statistics window did not close",
        )
        subprocess.run(["xdotool", "windowfocus", "--sync", self.wid], check=False, capture_output=True)
        self.pause()

    @staticmethod
    def pause():
        time.sleep(0.35)

    def click_in(self, wid, x, y):
        command("xdotool", "mousemove", "--window", wid, str(x), str(y), "click", "1")
        self.pause()

    def scroll_in(self, wid, x, y, clicks=6):
        command(
            "xdotool", "mousemove", "--window", wid, str(x), str(y),
            "click", "--repeat", str(clicks), "--delay", "30", "5",
        )
        self.pause()

    def click(self, x, y):
        self.click_in(self.wid, x, y)

    def right_click(self, x, y):
        command("xdotool", "mousemove", "--window", self.wid, str(x), str(y), "click", "3")
        self.pause()

    def drag(self, x, y, to):
        command(
            "xdotool", "mousemove", "--window", self.wid, str(x), str(y),
            "mousedown", "1", "sleep", "0.15", "mousemove", "--window", self.wid,
            str(to), str(y), "sleep", "0.15", "mouseup", "1",
        )
        self.pause()

    def key(self, *keys):
        command("xdotool", "key", "--clearmodifiers", *keys)
        self.pause()

    def type(self, value, submit=False):
        command("xdotool", "type", "--clearmodifiers", value)
        if submit:
            self.key("Return")

    def send_chat(self, message):
        # Click bottom composer text input (top row inside upgraded 2-row card in middle pane 272..936).
        self.click(560, 728)
        self.type(message, submit=True)

    def capture_window(self, wid, filename, expected_size=None, include_popups=False):
        self.pause()
        command("xdotool", "mousemove", "1520", "900")
        path = self.output / filename
        if include_popups:
            geom = command("xdotool", "getwindowgeometry", "--shell", wid)
            vals = dict(line.split("=", 1) for line in geom.splitlines() if "=" in line)
            crop = f"{vals['WIDTH']}x{vals['HEIGHT']}+{vals['X']}+{vals['Y']}"
            command("magick", "import", "-window", "root", "-crop", crop, "+repage", str(path))
        else:
            command("magick", "import", "-window", wid, str(path))
        geometry = command("magick", "identify", "-format", "%wx%h %[fx:standard_deviation]", str(path))
        size, variance = geometry.split()
        if expected_size is not None:
            assert size == expected_size, (filename, size, expected_size)
        assert float(variance) > 0.02, (filename, geometry)
        print(f"{filename} {geometry}", flush=True)
        return path

    def capture(self, filename, include_popups=False):
        return self.capture_window(self.wid, filename, expected_size="1280x800", include_popups=include_popups)

    def capture_settings(self, swid, filename, include_popups=False):
        return self.capture_window(swid, filename, expected_size="880x640", include_popups=include_popups)

    def click_stats_header(self, stwid, distance_from_right):
        width, _ = self.window_geometry(stwid)
        self.click_in(stwid, width - distance_from_right, STATS_HEADER_Y)

    def capture_stats(self, stwid, filename, include_popups=False):
        return self.capture_window(stwid, filename, expected_size="1040x720", include_popups=include_popups)

    def capture_wide_overview(self, stwid, filename):
        command("xdotool", "windowmove", stwid, "0", "0")
        command("xdotool", "windowsize", "--sync", stwid, "1600", "1000")
        shot = self.capture_window(stwid, filename, expected_size="1600x1000")
        for title, x in (("Token composition", 864), ("Role share", 1571)):
            # Read each card along its inner right margin, clear of the chart and legend.
            column = command(
                "magick", str(shot), "-crop", f"1x1000+{x}+0",
                "+repage", "-depth", "8", "txt:",
            ).splitlines()[1:]
            colors = [line.split("#", 1)[1].split()[0] for line in column]
            y = 250
            color = colors[y]
            top = next(i + 1 for i in range(y - 1, -1, -1) if colors[i] != color)
            bottom = next(i for i in range(y + 1, len(colors)) if colors[i] != color)
            height = bottom - top
            assert 148 <= height <= 320, (filename, title, top, bottom)
            print(f"{filename} {title}: {height}px", flush=True)
        command("xdotool", "windowsize", "--sync", stwid, "1040", "720")
        self.pause()

    def window_geometry(self, wid):
        geom = command("xdotool", "getwindowgeometry", "--shell", wid)
        vals = dict(line.split("=", 1) for line in geom.splitlines() if "=" in line)
        return int(vals["WIDTH"]), int(vals["HEIGHT"])

    def region_signature(self, wid, x, y, width, height):
        command("xdotool", "mousemove", "1520", "900")
        time.sleep(0.1)
        with tempfile.NamedTemporaryFile(suffix=".png") as shot:
            command("magick", "import", "-window", wid, shot.name)
            out = command(
                "magick", shot.name, "-crop", f"{width}x{height}+{x}+{y}", "+repage",
                "-format", "%# %[fx:standard_deviation]", "info:",
            ).strip()
            sig, var = out.split()
            return sig, float(var)

    def pixel(self, x, y):
        with tempfile.NamedTemporaryFile(suffix=".png") as shot:
            command("magick", "import", "-window", self.wid, shot.name)
            return command(
                "magick", shot.name, "-crop", f"1x1+{x}+{y}", "+repage",
                "-format", "%[pixel:p{0,0}]", "info:",
            )

    def creds(self, role=None, session=None):
        for path in sorted(self.reports.glob("*.cred")):
            try:
                info = json.loads(path.read_text(encoding="utf-8"))
            except ValueError:
                continue
            if role and info["ANULUS_ROLE"] != role or session and info["ANULUS_SESSION_ID"] != session:
                continue
            yield info

    def ready(self, info):
        path = self.reports / (info["ANULUS_SESSION_ID"] + ".ready")
        try:
            return json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return None

    def turns(self, info):
        path = self.reports / (info["ANULUS_SESSION_ID"] + ".turns.jsonl")
        if not path.exists():
            return []
        rows = []
        for line in path.read_text(encoding="utf-8").splitlines():
            try:
                rows.append(json.loads(line))
            except ValueError:
                pass
        return rows

    def rpc(self, identity, tool, **args):
        assert Path(identity["ANULUS_BUS_ADDR"].removeprefix("unix://")).is_socket()
        request = {
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {"name": f"anulus_{tool}", "arguments": args},
        }
        result = subprocess.run(
            [self.cli, "mcp"],
            env=identity,
            input=json.dumps(request) + "\n",
            capture_output=True,
            check=True,
            text=True,
            timeout=6,
        )
        return json.loads(json.loads(result.stdout)["result"]["content"][0]["text"])

    def session_row(self, identity, session_id=None):
        target_id = session_id or identity["ANULUS_SESSION_ID"]
        for row in self.rpc(identity, "status")["sessions"]:
            if row["session_id"] == target_id:
                return row
        return None

    def dispatch(self, parent, name):
        result = self.rpc(
            parent, "dispatch", role="L3", task_id="DEMO", brief_version="v1",
            tier="strict", execution_cwd=str(self.root / "checkout" / name), auto_verify=False,
            notify_mode="each", batch_id="sample-batch", report_path=f"reports/DEMO-{name}.md",
        )
        assert result["ok"] and result["status"] == "awaiting_approval", result
        return result

    def assert_clean_shutdown(self, identity):
        socket = Path(identity["ANULUS_BUS_ADDR"].removeprefix("unix://"))
        assert not socket.exists() and not socket.parent.exists()
        for state in self.reports.glob("*.ready"):
            pid = json.loads(state.read_text(encoding="utf-8"))["pid"]
            assert not Path(f"/proc/{pid}").exists(), pid

    def close(self):
        if self.file_manager is not None:
            self.file_manager.close()
            self.file_manager = None
        if self.proc.poll() is None:
            self.proc.terminate()
            self.proc.wait(timeout=8)
            for state in self.reports.glob("*.ready"):
                pid = json.loads(state.read_text(encoding="utf-8"))["pid"]
                cmdline = Path(f"/proc/{pid}/cmdline")
                try:
                    if os.fsencode(self.root / "mock_protocol_engine.py") in cmdline.read_bytes().split(b"\0"):
                        os.kill(pid, signal.SIGKILL)
                except (FileNotFoundError, ProcessLookupError):
                    pass
        self.log.seek(0)
        details = self.log.read().decode()
        if details:
            print(details, end="")
        self.log.close()
        forbidden_logs = (
            "Gtk-WARNING",
            "Gtk-CRITICAL",
            "Adwaita-WARNING",
            "Adwaita-CRITICAL",
            "GLib-CRITICAL",
            "GLib-GObject-CRITICAL",
            "Gdk-CRITICAL",
            "Pango-CRITICAL",
        )
        assert not any(marker in details for marker in forbidden_logs), details


def install_default_editor(root):
    desktop_files = root / "xdg-data" / "applications"
    desktop_files.mkdir(parents=True, exist_ok=True)
    desktop = desktop_files / "anulus-test-editor.desktop"
    desktop.write_text(
        "[Desktop Entry]\nType=Application\nName=Offline editor\n"
        f'Exec=sh "{root / "mock-editor.sh"}" "{root / "fallback-argv"}" %f\n'
        "NoDisplay=true\nMimeType=text/plain;text/x-rust;application/octet-stream;\n",
        encoding="utf-8",
    )
    associations = "".join(f"{mime}={desktop.name};\n" for mime in (
        "text/plain", "text/x-rust", "application/octet-stream",
    ))
    (Path(os.environ["XDG_CONFIG_HOME"]) / "mimeapps.list").write_text(
        f"[Default Applications]\n{associations}[Added Associations]\n{associations}",
        encoding="utf-8",
    )


def default_editor(desktop):
    desktop.click(1020, 173)
    desktop.click(FILE_EXTERNAL_X, 26)
    target = desktop.root / "fallback-argv"
    wait(
        lambda: target.exists() and target.read_text() == str(desktop.root / "root/src.rs"),
        "desktop default file launcher did not invoke the isolated MIME handler",
    )
    desktop.click(RIGHT_COLLAPSE_X, 26)
    desktop.click(1251, 26)
    wait(
        lambda: desktop.proc.poll() is not None,
        "application with no active sessions did not exit via migrated close button",
    )
    assert desktop.proc.returncode == 0
    print("default editor: local MIME handler received exact source path and migrated close exited", flush=True)


def assert_compact_preview_bands(path, scheme):
    bands = [
        ("top", "440x95+810+65", 0.015),
        ("prose", "440x130+810+160", 0.025),
        ("callout", "440x130+810+290", 0.025),
        ("code-table", "440x150+810+420", 0.025),
        ("diagrams", "440x180+810+570", 0.015),
    ]
    readings = {}
    for name, crop, threshold in bands:
        std = float(
            command(
                "magick", str(path), "-crop", crop, "+repage",
                "-format", "%[fx:standard_deviation]", "info:",
            )
        )
        readings[name] = round(std, 4)
        assert std > threshold, (
            f"{scheme} {path.name}: vertical band '{name}' ({crop}) appears blank/inflated "
            f"(std={std:.4f} <= {threshold}); all bands={readings}"
        )


def assert_chat_code_card_unclipped(path, scheme):
    """Verify the middle-pane RUST CodeBlockCard has full body height and zero bottom clipping."""
    bg_raw = subprocess.check_output(
        ["magick", str(path), "-crop", "1x1+300+70", "+repage", "-depth", "8", "rgb:-"]
    )
    bg = (bg_raw[0], bg_raw[1], bg_raw[2])

    x0, y0, w, h = 290, 340, 620, 170
    raw = subprocess.check_output(
        ["magick", str(path), "-crop", f"{w}x{h}+{x0}+{y0}", "+repage", "-depth", "8", "rgb:-"]
    )

    def l1(a, b):
        return abs(a[0] - b[0]) + abs(a[1] - b[1]) + abs(a[2] - b[2])

    rows = []
    for ry in range(h):
        start = ry * w * 3
        rows.append([
            (raw[start + i], raw[start + i + 1], raw[start + i + 2])
            for i in range(0, w * 3, 3)
        ])

    row_modes = []
    for row in rows:
        mode_col, mode_cnt = Counter(row[20:580]).most_common(1)[0]
        row_modes.append((mode_col, mode_cnt, l1(mode_col, bg)))

    def is_border(ry):
        _, cnt, dist = row_modes[ry]
        return cnt >= 520 and dist >= 55

    def is_bg(ry):
        _, cnt, dist = row_modes[ry]
        return cnt >= 520 and dist <= 8

    def is_card_fill(ry):
        _, cnt, dist = row_modes[ry]
        return cnt >= 420 and 12 <= dist <= 45

    top_y = next(
        (ry for ry in range(1, h - 60) if is_border(ry) and is_bg(ry - 1) and is_card_fill(ry + 1)),
        None,
    )
    assert top_y is not None, f"{scheme} {path.name}: could not locate CodeBlockCard top border"

    divider_y = next(
        (
            ry
            for ry in range(top_y + 24, min(top_y + 56, h - 10))
            if is_border(ry) and is_card_fill(ry - 1) and is_card_fill(ry + 1)
        ),
        None,
    )
    assert divider_y is not None, (
        f"{scheme} {path.name}: could not locate CodeBlockCard header divider below y={y0 + top_y}"
    )

    bottom_y = next(
        (
            ry
            for ry in range(divider_y + 10, h - 1)
            if is_border(ry) and is_card_fill(ry - 1) and is_bg(ry + 1)
        ),
        None,
    )
    assert bottom_y is not None, (
        f"{scheme} {path.name}: could not locate CodeBlockCard bottom border below y={y0 + divider_y}"
    )

    card_height = bottom_y - top_y + 1
    body_height = bottom_y - divider_y - 1
    assert card_height >= 72 and body_height >= 32, (
        f"{scheme} {path.name}: CodeBlockCard collapsed "
        f"(total={card_height}px, body={body_height}px, top={y0 + top_y}, divider={y0 + divider_y}, bottom={y0 + bottom_y})"
    )

    card_fill = row_modes[divider_y + 1][0]
    ink_rows = [
        ry
        for ry in range(divider_y + 1, bottom_y)
        if sum(1 for px in rows[ry][14:320] if l1(px, card_fill) > 35) >= 8
    ]
    assert len(ink_rows) >= 10, (
        f"{scheme} {path.name}: CodeBlockCard text height too short ({len(ink_rows)} rows, body={body_height}px)"
    )
    top_pad = ink_rows[0] - (divider_y + 1)
    bottom_pad = (bottom_y - 1) - ink_rows[-1]
    assert top_pad >= 5 and bottom_pad >= 5, (
        f"{scheme} {path.name}: CodeBlockCard text clipped against border "
        f"(top_pad={top_pad}px, bottom_pad={bottom_pad}px, body={body_height}px, "
        f"ink_rows={[y0 + r for r in ink_rows]})"
    )
    print(
        f"{scheme} {path.name}: CodeBlockCard unclipped (total={card_height}px, body={body_height}px, "
        f"text_rows={len(ink_rows)}, pad={top_pad}/{bottom_pad}px)",
        flush=True,
    )


def open_named_l2(desktop, add_x, add_y, label, expected_workspace, engine_index=None, perm_steps=0):
    before = {info["ANULUS_SESSION_ID"] for info in desktop.creds("L2_INTERACTIVE")}
    desktop.click(add_x, add_y)
    desktop.click(640, 325)
    desktop.type(label)
    if engine_index is not None:
        desktop.click(740, 379)
        desktop.key(*(["Up"] * 6), *(["Down"] * engine_index), "Return")
    if perm_steps:
        desktop.click(740, 541)
        desktop.key(*(["Down"] * perm_steps), "Return")
    desktop.click(835, 227)
    info = wait(
        lambda: next(
            (row for row in desktop.creds("L2_INTERACTIVE")
             if row["ANULUS_SESSION_ID"] not in before and row["ANULUS_WORKSPACE"] == expected_workspace),
            None,
        ),
        f"{expected_workspace} session did not open",
    )
    wait(lambda: desktop.ready(info), f"{expected_workspace} session did not become ready")
    wait(
        lambda: (row := desktop.session_row(info)) and row["protocol"]["state"] == "ready",
        f"{expected_workspace} session did not reach Ready",
    )
    return info


def run_preview(desktop, scheme):
    click, key = desktop.click, desktop.key
    parent = open_named_l2(desktop, 250, 192, "preview-l2", "studio")
    md_path = desktop.root / "area/01-preview.md"
    original_md = md_path.read_text(encoding="utf-8")

    # Widen right pane to ~486px for comfortable document reading & diagram visibility.
    desktop.drag(934, 420, 794)
    # Click 01-preview.md in file tree (first file entry below root path hint + reports/ dir).
    click(920, 138)
    time.sleep(0.9)
    preview_shot = desktop.capture(f"preview-{scheme}.png")
    assert_compact_preview_bands(preview_shot, scheme)

    # Toggle Preview -> Source, prepend heading, verify unsaved dirty preview toggle.
    click(FILE_EDIT_X, 26)
    click(980, 140)
    key("ctrl+Home")
    desktop.type("# LIVE_EDIT_HEADING", submit=True)
    assert md_path.read_text(encoding="utf-8") == original_md

    click(FILE_EDIT_X, 26)
    time.sleep(0.7)
    edited_shot = desktop.capture(f"preview-dirty-{scheme}.png")
    assert preview_shot.read_bytes() != edited_shot.read_bytes()
    assert_compact_preview_bands(edited_shot, scheme)

    key("ctrl+s")
    wait(
        lambda: "LIVE_EDIT_HEADING" in md_path.read_text(encoding="utf-8"),
        "Ctrl+S from preview mode did not persist the dirty markdown buffer",
    )

    # Return to file tree and preview standalone .mmd.
    click(FILE_LIST_X - 140, 26)
    click(920, 174)
    time.sleep(0.8)
    desktop.capture(f"preview-mmd-{scheme}.png")
    click(FILE_LIST_X - 140, 26)

    tree, _ = desktop.region_signature(desktop.wid, 805, 45, 455, 520)
    for row, state in ((210, "image"), (246, "broken"), (282, "binary"), (318, "large")):
        click(920, row)
        shot = desktop.capture(f"file-{state}-{scheme}.png")
        if state == "image":
            pixel = subprocess.check_output([
                "magick", str(shot), "-crop", "1x1+1035+390", "+repage", "-depth", "8", "rgb:-",
            ])
            assert pixel == b"\x58\x9c\xd8", f"PNG preview pixel differed: {pixel!r}"
        if state == "binary":
            click(1035, 485)
            target = desktop.root / "fallback-argv"
            expected = desktop.root / "area/92-binary.bin"
            wait(
                lambda: target.exists() and target.read_text() == str(expected),
                "binary card did not launch the isolated MIME handler",
            )
            assert not (desktop.root / "external-argv").exists()
        click(FILE_LIST_X - 140, 26)
        restored, _ = desktop.region_signature(desktop.wid, 805, 45, 455, 520)
        assert restored == tree, f"file tree did not return after opening {state}"
    print(f"{scheme}: image rendering, binary MIME launch and return to file tree passed", flush=True)

    # Restore clean fixture and verify clicking a path link inside the chat assistant reply jumps to source line 9!
    md_path.write_text(original_md, encoding="utf-8")
    desktop.drag(794, 420, 934)
    desktop.send_chat("DEMO_PATH")
    wait(
        lambda: any(row.get("kind") == "path" for row in desktop.turns(parent)),
        "DEMO_PATH turn did not complete",
    )
    time.sleep(0.7)
    # Click `01-preview.md:9` link inside the first assistant turn paragraph (y~142).
    for link_x in (458, 442, 476):
        click(link_x, 142)
        desktop.type("LINE_JUMP ", submit=False)
        key("ctrl+s")
        if "LINE_JUMP " in md_path.read_text(encoding="utf-8").splitlines()[8]:
            break
    wait(
        lambda: "LINE_JUMP " in md_path.read_text(encoding="utf-8").splitlines()[8],
        "clicking 01-preview.md:9 in chat reply did not jump to source line 9 and save",
    )

    # Idle session closes smoothly without a confirmation dialog.
    click(1252, 26)
    wait(lambda: desktop.proc.poll() is not None, "idle preview window did not exit cleanly without dialog")
    assert desktop.proc.returncode == 0
    desktop.assert_clean_shutdown(parent)
    print(f"{scheme}: markdown default preview, dirty toggle, standalone .mmd, chat path jump and idle exit", flush=True)


def run_handoff(desktop, scheme):
    click = desktop.click
    origin = open_named_l2(desktop, 250, 192, "origin-l2", "origin")
    target_fg = open_named_l2(desktop, 250, 278, "target-fg", "target")

    # 1. Pending handoff confirmation: reject first, then approve second.
    declined = desktop.rpc(
        origin, "handoff", target_workspace="target",
        handoff_path="handoffs/2026-12-14-to-target-repro.md",
        kind="bug_report", summary="first attempt",
    )
    assert declined["ok"] and declined["status"] == "awaiting_approval", declined
    desktop.pause()
    click(104, 130)
    wait(
        lambda: any(
            row["job_id"] == declined["job_id"] and row["status"] == "complete"
            for row in desktop.rpc(origin, "status")["jobs"]
        ),
        "declined handoff did not complete",
    )
    assert not list(desktop.creds("L2_HANDOFF"))

    pending = desktop.rpc(
        origin, "handoff", target_workspace="target",
        handoff_path="handoffs/2026-12-14-to-target-repro.md",
        kind="bug_report", summary="cross-workspace repro",
    )
    assert pending["ok"] and pending["status"] == "awaiting_approval", pending
    desktop.pause()
    click(49, 130)
    handoff = wait(lambda: next(desktop.creds("L2_HANDOFF"), None), "L2_HANDOFF did not start")
    wait(lambda: desktop.ready(handoff), "L2_HANDOFF did not become ready")

    # 2. Target foreground L2_INTERACTIVE stays selected and accepts composer input uninterrupted.
    desktop.send_chat("FG-PING")
    wait(
        lambda: (desktop.reports / "fg-alive").exists()
        and (desktop.reports / "fg-alive").read_text() == target_fg["ANULUS_SESSION_ID"],
        "target foreground L2_INTERACTIVE was interrupted by L2_HANDOFF",
    )

    # 3. L2_HANDOFF dispatches a write L3 into target/repo -> auto sibling worktree.
    l3 = desktop.rpc(
        handoff, "dispatch", role="L3", task_id="FIX-01", brief_version="v1",
        tier="standard", execution_cwd=str(desktop.root / "target-repo"),
        access_mode="write", auto_verify=False,
    )
    assert l3["ok"] and l3["status"] == "awaiting_approval", l3
    desktop.pause()
    click(49, 130)
    l3_cred = wait(lambda: next(desktop.creds("L3"), None), "handoff child L3 did not start")
    l3_ready = wait(lambda: desktop.ready(l3_cred), "handoff child L3 did not become ready")
    assert "target-repo-handoff-" in l3_ready["cwd"], l3_ready

    # 4. Flat sidebar places L2_HANDOFF directly under target (below target-fg) -> click to switch.
    desktop.pause()
    click(110, 352)
    desktop.pause()
    click(1020, 173)
    click(FILE_EXTERNAL_X, 26)
    ext = desktop.root / "external-argv"
    wait(
        lambda: ext.exists() and ext.read_text() == str(desktop.root / "target/src.rs"),
        "clicking handoff shortcut did not switch to L2_HANDOFF in target",
    )
    ext.unlink()
    desktop.capture(f"chat-handoff-{scheme}.png")

    # 5. Click top '返回上级' -> jumps back to origin L2_INTERACTIVE.
    click(884, 26)
    desktop.pause()
    click(1020, 173)
    click(FILE_EXTERNAL_X, 26)
    wait(
        lambda: ext.exists() and ext.read_text() == str(desktop.root / "origin/src.rs"),
        "ReturnBtn from L2_HANDOFF did not jump back to origin L2_INTERACTIVE",
    )

    click(1252, 26)
    click(705, 452)
    wait(lambda: desktop.proc.poll() is not None, "handoff window did not confirm exit")
    assert desktop.proc.returncode == 0
    desktop.assert_clean_shutdown(origin)
    print(f"{scheme}: structured handoff confirmation, target fg preserved, shortcut jump and return", flush=True)


def launch_override(desktop, role, force, engine_index, expected, label=None):
    before = {info["ANULUS_SESSION_ID"] for info in desktop.creds(role)}
    desktop.click(250, 108)
    if label:
        desktop.click(640, 325)
        desktop.type(label)
    desktop.click(740, 379)
    desktop.key(*(["Up"] * 6), *(["Down"] * engine_index), "Return")
    desktop.click(740, 487)
    desktop.key(*(["Down"] * force), "Return")
    desktop.click(835, 227)
    child = wait(
        lambda: next((info for info in desktop.creds(role)
                      if info["ANULUS_SESSION_ID"] not in before), None),
        "override session did not open",
    )
    result = wait(lambda: desktop.ready(child), "override session did not become ready")
    assert result["proxy"] == expected, result
    if label:
        row = desktop.session_row(child)
        assert row and row["label"] == label, row


def run_chat_v2(root, scheme, output):
    """End-to-end verification of ANL-CHAT-02B controls, queue/withdraw, Esc, history restart, retry, and close guard."""
    desktop = Desktop(root, scheme, output)
    try:
        click, key = desktop.click, desktop.key

        # 1. Create L2 session with Permission = AutoApprove (option index 2 in New Session dialog).
        session = open_named_l2(desktop, 250, 192, "controls-l2", "studio", perm_steps=2)
        row = desktop.session_row(session)
        assert row and row["protocol"]["permission_mode"] == "auto_approve", row
        assert row["protocol"]["access_mode"] == "write", row
        assert row["protocol"]["permission_locked"] is False, row

        # 2. Switch Model (sample-v2 -> sample-pro), Thought (medium -> high), and Permission (Auto -> Ask) from composer bar.
        click(344, 762)
        key("Down", "Return")
        wait(
            lambda: (r := desktop.session_row(session))
            and r["protocol"]["controls"]["current_model_id"] == "sample-pro",
            "composer model dropdown did not switch to sample-pro",
        )

        click(432, 762)
        key("Down", "Down", "Return")
        wait(
            lambda: (r := desktop.session_row(session))
            and r["protocol"]["controls"]["current_thought_level_id"] == "high",
            "composer thought dropdown did not switch to high",
        )

        click(835, 762)
        key("Return")
        wait(
            lambda: (r := desktop.session_row(session))
            and r["protocol"]["permission_mode"] == "interactive",
            "composer permission popover did not switch back to interactive",
        )

        # Send rich turn and capture upgraded light/dark controls screenshots + CodeBlockCard unclipped gate.
        desktop.send_chat("DEMO_RICH")
        wait(
            lambda: any(item.get("kind") == "rich" for item in desktop.turns(session)),
            "DEMO_RICH turn did not complete in controls suite",
        )
        time.sleep(2.2)
        controls_shot = desktop.capture(f"chat-controls-{scheme}.png")
        assert_chat_code_card_unclipped(controls_shot, scheme)

        # 3. Narrow stage width (<= 420px) merges Model + Thought and collapses Permission label to shield icon.
        if scheme == "light":
            desktop.drag(274, 420, 450)
            desktop.drag(934, 420, 830)
            time.sleep(0.35)
            desktop.capture("chat-narrow-controls-light.png")
            desktop.drag(830, 420, 934)
            desktop.drag(450, 420, 274)
            time.sleep(0.25)

        # 4. Busy-state queuing -> withdraw into empty composer -> withdraw preserving non-empty composer -> Esc cancel -> submit refilled text.
        desktop.send_chat("DEMO_HOLD")
        wait(
            lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "running",
            "DEMO_HOLD did not enter running state",
        )
        desktop.send_chat("QUEUED_ONE")
        desktop.send_chat("QUEUED_TWO")
        wait(
            lambda: (r := desktop.session_row(session)) and len(r["protocol"]["queued_user_turns"]) == 2,
            "queued_user_turns did not reach 2",
        )
        if scheme == "light":
            desktop.capture("chat-queue-withdraw-light.png")

        # Click first withdraw button -> refills empty composer with QUEUED_ONE.
        click(882, 640)
        wait(
            lambda: (r := desktop.session_row(session)) and len(r["protocol"]["queued_user_turns"]) == 1,
            "first queued turn was not withdrawn",
        )
        # Click remaining withdraw button -> composer already holds QUEUED_ONE, must not overwrite!
        click(882, 672)
        wait(
            lambda: (r := desktop.session_row(session)) and len(r["protocol"]["queued_user_turns"]) == 0,
            "second queued turn was not withdrawn",
        )

        # Cancel active DEMO_HOLD via precision Esc (focus is in composer input_view, non-IME).
        click(560, 724)
        key("Escape")
        wait(
            lambda: any(item.get("kind") == "cancel" for item in desktop.turns(session)),
            "Esc key did not cancel active DEMO_HOLD turn",
        )
        wait(
            lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "ready",
            "session did not return to Ready after Esc cancel",
        )

        # Press Return to submit the refilled QUEUED_ONE text still sitting in composer!
        click(560, 724)
        key("Return")
        wait(
            lambda: any(item.get("text") == "QUEUED_ONE" for item in desktop.turns(session)),
            "refilled QUEUED_ONE text was not preserved/submitted cleanly",
        )

        # 5. Close guard: running turn triggers AdwAlertDialog (Cancel keeps alive); idle exits with 0 dialogs.
        desktop.send_chat("DEMO_HOLD")
        wait(
            lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "running",
            "second DEMO_HOLD did not start",
        )
        click(1252, 26)
        click(573, 452)  # Cancel exit
        assert desktop.proc.poll() is None, "window exited despite clicking Cancel"
        row_alive = desktop.session_row(session)
        assert row_alive and row_alive["protocol"]["state"] == "running", row_alive

        click(560, 724)
        key("Escape")
        wait(
            lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "ready",
            "session did not return to Ready before idle exit",
        )
        # Idle close -> zero confirmation dialog, flushes transcript.json cleanly!
        click(1252, 26)
        wait(lambda: desktop.proc.poll() is not None, "idle window did not exit without dialog")
        assert desktop.proc.returncode == 0
        desktop.assert_clean_shutdown(session)
    finally:
        desktop.close()

    # Verify transcript.json and per-engine ui-prefs.json persisted across shutdown.
    saved_sid = session["ANULUS_SESSION_ID"]
    old_bus = session["ANULUS_BUS_ADDR"]
    transcript_path = root / "data/sessions" / saved_sid / "transcript.json"
    assert transcript_path.is_file(), f"transcript.json missing at {transcript_path}"
    assert "QUEUED_ONE" in transcript_path.read_text(encoding="utf-8")
    prefs_path = root / "xdg-data/anulus/ui-prefs.json"
    assert prefs_path.is_file(), f"ui-prefs.json missing at {prefs_path}"
    prefs_data = json.loads(prefs_path.read_text(encoding="utf-8"))
    assert prefs_data.get("last_manual_engine") == "acp-mock", prefs_data
    assert prefs_data.get("engines", {}).get("acp-mock", {}).get("model_id") == "sample-pro", prefs_data
    assert prefs_data.get("engines", {}).get("acp-mock", {}).get("thought_level_id") == "high", prefs_data

    # 6. Restart app with same ANULUS_DATA_DIR -> open left-sidebar History Popover -> resume same session_id in-place!
    restarted = Desktop(root, scheme, output, reuse_root=True)
    try:
        click, key = restarted.click, restarted.key
        # Click history icon button beside `studio` workspace row.
        click(218, 192)
        time.sleep(0.45)
        if scheme == "light":
            restarted.capture("chat-history-popover-light.png", include_popups=True)
        # Click first history entry inside bottom Popover (below y=208, centered around x=218, y=262).
        click(218, 262)
        resumed = wait(
            lambda: next(
                (row for row in restarted.creds(session=saved_sid)
                 if row["ANULUS_BUS_ADDR"] != old_bus),
                None,
            ),
            "clicking history entry did not resume the same session_id in-place",
        )
        wait(lambda: restarted.ready(resumed), "resumed history session did not become ready")
        wait(
            lambda: (r := restarted.session_row(resumed, session_id=saved_sid))
            and r["protocol"]["state"] == "ready"
            and r["protocol"]["controls"]["current_model_id"] == "sample-pro"
            and r["protocol"]["controls"]["current_thought_level_id"] == "high",
            "resumed history session did not reach Ready and restore per-engine model/thought preferences",
        )
        restarted.send_chat("AFTER_RESTART")
        wait(
            lambda: any(item.get("text") == "AFTER_RESTART" for item in restarted.turns(resumed)),
            "turn after history resume did not complete under original session_id",
        )

        # 7. Connection failure humanized error banner + Retry recovery (light mode).
        if scheme == "light":
            # Open new session on `studio` choosing `flaky-mock` (index 2: acp-mock=0, codex-mock=1, flaky-mock=2).
            before_ids = {info["ANULUS_SESSION_ID"] for info in restarted.creds("L2_INTERACTIVE")}
            click(250, 192)
            click(640, 325)
            restarted.type("retry-l2")
            click(740, 379)
            key("Up", "Up", "Up", "Up", "Down", "Down", "Return")
            click(835, 227)
            wait(lambda: (root / "flaky.once").exists(), "flaky-mock did not execute its fail-once attempt")
            time.sleep(0.8)
            restarted.capture("chat-error-retry-light.png")
            # Click '重试连接' button inside error banner (right side of top error banner, x~848, y~78).
            for ry in (78, 72, 84):
                for rx in (848, 862, 834):
                    click(rx, ry)
                    if any(info["ANULUS_SESSION_ID"] not in before_ids for info in restarted.creds("L2_INTERACTIVE")):
                        break
                if any(info["ANULUS_SESSION_ID"] not in before_ids for info in restarted.creds("L2_INTERACTIVE")):
                    break
            recovered = wait(
                lambda: next(
                    (row for row in restarted.creds("L2_INTERACTIVE")
                     if row["ANULUS_SESSION_ID"] not in before_ids),
                    None,
                ),
                "clicking Retry Connect did not launch a recovered session",
            )
            wait(lambda: restarted.ready(recovered), "recovered session did not become ready")
            wait(
                lambda: (r := restarted.session_row(recovered)) and r["protocol"]["state"] == "ready",
                "recovered session did not reach Ready",
            )

        # Idle clean exit without confirmation dialog.
        click(1252, 26)
        wait(lambda: restarted.proc.poll() is not None, "restarted idle window did not exit cleanly")
        assert restarted.proc.returncode == 0
        restarted.assert_clean_shutdown(resumed)
        print(
            f"{scheme}: chat v2 controls, narrow merge, queue/withdraw refill, Esc cancel, "
            "history restart resume, retry recovery and idle close passed",
            flush=True,
        )
    finally:
        restarted.close()


def run(desktop, scheme):
    click, key = desktop.click, desktop.key
    if scheme == "light":
        desktop.capture("welcome-light.png")

    # 1. Create named L2 session.
    click(250, 192)
    click(640, 325)
    desktop.type("custom-l2")
    if scheme == "light":
        desktop.capture("new-session.png")
    click(835, 227)
    parent = wait(lambda: next(desktop.creds("L2_INTERACTIVE"), None), "session did not open")
    process = wait(lambda: desktop.ready(parent), "session did not become ready")
    assert process["proxy"] is None
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "ready",
        "parent session did not reach Ready",
    )
    row = desktop.session_row(parent)
    assert row and row["label"] == "custom-l2", row
    desktop.capture(f"workspace-sidebar-alignment-{scheme}.png")

    # 2. Send rich structured Markdown/code/table/Mermaid + TraceGroup turn via bottom composer.
    desktop.send_chat("DEMO_RICH")
    wait(
        lambda: any(item.get("kind") == "rich" for item in desktop.turns(parent)),
        "DEMO_RICH turn did not complete",
    )
    time.sleep(0.9)
    main_shot = desktop.capture(f"chat-main-{scheme}.png")
    assert_chat_code_card_unclipped(main_shot, scheme)

    # 3. Click workspace path `src.rs:4` directly inside the assistant Markdown reply -> right pane jumps to line 4.
    source = desktop.root / "area/src.rs"
    original = source.read_text(encoding="utf-8")
    click(468, 225)
    desktop.type("// chat ", submit=False)
    key("ctrl+s")
    wait(
        lambda: source.read_text(encoding="utf-8").splitlines()[3].startswith("// chat pub fn"),
        "clicking src.rs:4 in chat reply did not jump right-pane editor to line 4 and save",
    )
    source.write_text(original, encoding="utf-8")
    time.sleep(0.9)
    # File-mode reveal in file manager button (right-pane header, left of external editor button).
    if desktop.file_manager is not None:
        desktop.file_manager.clear()
        expected_file_uri = source.resolve().as_uri()
        click(FILE_REVEAL_X, 26)
        file_reveal = wait(
            lambda: next((c for c in desktop.file_manager.snapshot() if expected_file_uri in c["uris"]), None),
            f"right-pane File Manager reveal (file mode) did not send {expected_file_uri}",
        )
        assert file_reveal["method"] == "ShowItems", file_reveal
    click(FILE_EXTERNAL_X, 26)
    target = desktop.root / "external-argv"
    wait(lambda: target.exists() and target.read_text() == str(source), "external editor argv differed")

    source.write_text(original.replace("load_note", "read_note"), encoding="utf-8")
    time.sleep(1.0)
    click(1020, 220)
    desktop.type("// local ", submit=False)
    external = original.replace("load_note", "open_note")
    source.write_text(external, encoding="utf-8")
    time.sleep(1.0)
    key("ctrl+s")
    assert source.read_text(encoding="utf-8") == external
    if scheme == "light":
        conflict_shot = desktop.capture("file-conflict.png")
        assert_chat_code_card_unclipped(conflict_shot, scheme)
    click(1078, 125)  # Keep current
    click(FILE_SAVE_X, 26)   # Save
    wait(
        lambda: "read_note" in source.read_text(encoding="utf-8") and "// local" in source.read_text(encoding="utf-8"),
        "keeping and saving conflict edit did not preserve refreshed baseline",
    )
    source.write_text(original, encoding="utf-8")
    time.sleep(0.8)
    click(FILE_LIST_X, 26)  # Back to file tree
    # In directory mode the file manager button borders the window controls.
    if desktop.file_manager is not None:
        desktop.file_manager.clear()
        expected_dir_uri = (desktop.root / "area").resolve().as_uri()
        click(FILE_EXTERNAL_X, 26)
        dir_reveal = wait(
            lambda: next((c for c in desktop.file_manager.snapshot() if expected_dir_uri in c["uris"]), None),
            f"right-pane File Manager reveal (directory mode) did not send {expected_dir_uri}",
        )
        assert dir_reveal["method"] == "ShowItems", dir_reveal
        print(
            f"{scheme}: right-pane File Manager reveal verified for file ({source.name}) and workspace dir (area)",
            flush=True,
        )
    # Right-click the folder and a file using the full row, then capture the expanded tree.
    desktop.right_click(1180, 102)
    desktop.capture(f"folder-context-menu-{scheme}.png", include_popups=True)
    key("Escape")
    click(1180, 102)
    desktop.capture(f"tree-expanded-{scheme}.png")
    click(1180, 102)
    # Right-click 01-preview.md in right-pane directory tree -> capture native context menu.
    desktop.right_click(1020, 173)
    time.sleep(0.35)
    desktop.capture(f"tree-context-menu-{scheme}.png", include_popups=True)
    key("Escape")
    time.sleep(0.2)
    print(f"{scheme}: chat rich markdown, external editor, non-destructive conflict and file-tree context menu", flush=True)

    # 4. Sidebar collapse/restore and resize handles.
    sidebar_bg = desktop.pixel(50, 500)
    view_bg = desktop.pixel(640, 650)
    assert sidebar_bg != view_bg, (sidebar_bg, view_bg)
    assert desktop.pixel(1000, 650) == sidebar_bg
    click(LEFT_COLLAPSE_X, 26)
    assert desktop.pixel(50, 650) == view_bg, "left sidebar did not collapse"
    click(RIGHT_COLLAPSE_X, 26)
    assert desktop.pixel(1000, 650) == view_bg, "right sidebar did not collapse"
    if scheme == "light":
        desktop.capture("collapsed-sidebars-light.png")
    click(LEFT_EXPAND_X, 26)
    assert desktop.pixel(50, 650) == sidebar_bg, "left sidebar did not restore"
    click(RIGHT_EXPAND_X, 26)
    assert desktop.pixel(1000, 650) == sidebar_bg, "right sidebar did not restore"
    desktop.drag(274, 610, 306)
    desktop.drag(934, 610, 908)
    desktop.drag(306, 610, 274)
    desktop.drag(908, 610, 934)

    # 5. Inline minimal hairline ApprovalRow: Deny first, then AllowOnce, and verify collapse.
    desktop.send_chat("DEMO_APPROVAL")
    wait(
        lambda: (row := desktop.session_row(parent)) and len(row["protocol"]["pending_approvals"]) == 1,
        "first inline approval request did not appear",
    )
    time.sleep(0.45)
    desktop.capture(f"chat-approval-{scheme}.png")

    # Click Deny (×) button on inline hairline ApprovalRow (above upgraded 2-row composer).
    for y in (664, 674, 654, 684):
        click(824, y)
        if any(item.get("approval") == "no" for item in desktop.turns(parent)):
            break
    wait(
        lambda: any(item.get("approval") == "no" for item in desktop.turns(parent)),
        "clicking inline Deny did not resolve approval with reject_once",
    )
    wait(
        lambda: (row := desktop.session_row(parent)) and not row["protocol"]["pending_approvals"],
        "pending_approvals did not clear after Deny",
    )

    # Trigger second approval and click AllowOnce (✓).
    desktop.send_chat("DEMO_APPROVAL")
    wait(
        lambda: (row := desktop.session_row(parent)) and len(row["protocol"]["pending_approvals"]) == 1,
        "second inline approval request did not appear",
    )
    time.sleep(0.45)
    for y in (664, 674, 654, 684):
        click(792, y)
        if any(item.get("approval") == "yes" for item in desktop.turns(parent)):
            break
    wait(
        lambda: any(item.get("approval") == "yes" for item in desktop.turns(parent)),
        "clicking inline AllowOnce did not resolve approval with allow_once",
    )
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "ready",
        "session did not return to Ready after AllowOnce",
    )
    print(f"{scheme}: inline hairline approval Deny + AllowOnce and collapse", flush=True)

    # 6. Stop active turn via composer Stop button (cancel_turn) and send follow-up turn.
    desktop.send_chat("DEMO_HOLD")
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "running",
        "DEMO_HOLD did not enter Running state",
    )
    click(890, 762)  # Bottom composer circular Stop button.
    wait(
        lambda: any(item.get("kind") == "cancel" for item in desktop.turns(parent)),
        "composer Stop button did not cancel the active turn",
    )
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "ready",
        "session did not return to Ready after cancelling turn",
    )
    desktop.send_chat("FOLLOWUP")
    wait(
        lambda: any(item.get("text") == "FOLLOWUP" for item in desktop.turns(parent)),
        "follow-up turn after cancel did not complete",
    )
    print(f"{scheme}: composer Stop cancels active turn and keeps session alive", flush=True)

    # 7. L2 -> L3 dispatch confirmation, parallel batch 1/2 under L3 workspace, automatic receipt, gap_blocked, L2 <-> L3 jump.
    first = desktop.dispatch(parent, "a")
    second = desktop.dispatch(parent, "b")
    desktop.pause()
    click(49, 130)
    click(49, 130)
    a = wait(lambda: next(desktop.creds(session=first["session_id"]), None), "first dispatch not approved")
    b = wait(lambda: next(desktop.creds(session=second["session_id"]), None), "second dispatch not approved")
    wait(lambda: desktop.ready(a) and desktop.ready(b), "dispatched sessions did not start")

    report = desktop.root / "area/reports/DEMO-a.md"
    report.write_text("# Offline result\n", encoding="utf-8")
    result = desktop.rpc(
        a, "report_outcome", job_id=first["job_id"], status="delivered", reason_code="ok",
        report_path=str(report), artifact_version="fixture-1", summary="one member completed",
    )
    assert result["ok"], result
    (desktop.reports / f'{a["ANULUS_SESSION_ID"]}.command').write_text("FINISH", encoding="utf-8")
    wait(lambda: desktop.rpc(parent, "status")["batches"][0]["complete"] == 1, "batch never reached 1/2")
    wait(
        lambda: (desktop.reports / "receipt").exists(),
        "structured receipt was not delivered automatically to parent L2",
    )

    # Put member b into gap_blocked -> waiting_reply notice in child session & jump back via ReturnBtn.
    gap = desktop.rpc(
        b, "report_outcome", job_id=second["job_id"], status="gap_blocked",
        reason_code="spec_gap", summary="need clarification",
    )
    assert gap["ok"], gap
    desktop.pause()
    click(65, 362)  # Expand parallel batch 1/2 under L3 workspace `studio/sample`.
    click(110, 430)  # Select child b (live gap_blocked child in batch).
    desktop.pause()
    click(1020, 97)  # Open src.rs inside checkout/b (below root path hint bar).
    click(FILE_EXTERNAL_X, 26)
    wait(
        lambda: target.exists() and target.read_text().startswith(str(desktop.root / "checkout")),
        "child shortcut did not switch the source workspace",
    )
    click(884, 26)  # ReturnBtn -> back to parent L2.
    desktop.pause()
    print(f"{scheme}: parallel batch 1/2, automatic structured receipt, gap_blocked and L2 <-> L3 jump", flush=True)

    # 8. Independent non-modal 4-Tab Settings window (General / Workspaces / Tools+Probe / Routing+Description+QuickPick),
    #    New Time-Window Stats Dashboard + 3-format export, and proxy overrides.
    if scheme == "light":
        click(SETTINGS_X, LEFT_HEADER_Y)
        swid = desktop.wait_settings_window()
        # Repeated Settings click reuses the existing window rather than opening a duplicate.
        click(SETTINGS_X, LEFT_HEADER_Y)
        assert len(desktop.settings_windows()) == 1, desktop.settings_windows()
        desktop.capture_settings(swid, "settings.png")
        desktop.click_in(swid, 780, 118)  # confirm_before_dispatch toggle
        desktop.click_in(swid, 780, 238)  # strict_direct toggle

        # Workspaces tab
        desktop.click_in(swid, 88, 110)
        desktop.capture_settings(swid, "settings-workspaces-light.png")

        # Tools tab: capture, scroll to collapsed Available Models card, probe `codex-mock`, quick-add `omp`
        desktop.click_in(swid, 88, 148)
        time.sleep(0.35)
        desktop.capture_settings(swid, "settings-engines-light.png")
        desktop.click_in(swid, 420, 198)  # Select `codex-mock` (2nd configured tool)
        desktop.scroll_in(swid, 520, 420, clicks=12)
        desktop.capture_settings(swid, "settings-engines-catalog-collapsed-light.png")
        desktop.click_in(swid, 745, 535)  # Click '探测可用模型' on Available Models card
        time.sleep(1.0)
        desktop.scroll_in(swid, 520, 420, clicks=6)
        desktop.capture_settings(swid, "settings-engines-detail-light.png")
        # Scroll back up and quick-add discovered `Oh My Pi` (`omp`)
        command("xdotool", "mousemove", "--window", swid, "520", "300", "click", "--repeat", "16", "--delay", "25", "4")
        time.sleep(0.3)
        desktop.click_in(swid, 776, 372)  # Quick-add `Oh My Pi` (`omp`) from discovered local CLIs
        time.sleep(0.35)

        # Routing tab: select `general` for custom description, then `verify_cross` for model + thought quick-pick
        desktop.click_in(swid, 88, 186)
        time.sleep(0.3)
        desktop.click_in(swid, 280, 130)  # Select `general`
        time.sleep(0.25)
        desktop.click_in(swid, 660, 130)  # Purpose description input
        desktop.type("Daily dev route")
        time.sleep(0.25)
        desktop.capture_settings(swid, "settings-routing-light.png")

        desktop.click_in(swid, 280, 185)  # Select optional `code` route
        time.sleep(0.2)
        desktop.capture_settings(swid, "settings-routing-optional-selected.png")
        desktop.click_in(swid, 740, 82)  # Delete optional route
        time.sleep(0.2)

        desktop.click_in(swid, 280, 300)  # Select `verify_cross` (Verification section)
        time.sleep(0.25)
        desktop.click_in(swid, 618, 242)  # Open Model quick-pick popover
        time.sleep(0.3)
        desktop.capture_settings(swid, "settings-routing-quickpick-light.png", include_popups=True)
        desktop.click_in(swid, 580, 385)  # Pick `review-pro`
        time.sleep(0.25)
        desktop.click_in(swid, 726, 242)  # Open Thought level quick-pick popover
        time.sleep(0.3)
        desktop.click_in(swid, 680, 422)  # Pick `xhigh` (model-specific to `review-pro`)
        time.sleep(0.25)

        desktop.click_in(swid, 830, 614)  # Save (auto-closes independent settings window)
        desktop.wait_settings_closed()
        wait(
            lambda: (
                not tomllib.loads(desktop.config.read_text())["confirm_before_dispatch"]
                and "omp" in tomllib.loads(desktop.config.read_text())["engines"]
            ),
            "joint settings and new engine were not saved atomically",
        )
        settings = tomllib.loads(desktop.config.read_text())
        assert "approval" not in settings, settings
        assert settings["proxy"]["strict_direct"] is False
        assert settings["engines"]["omp"]["program"] == "omp"
        assert settings["engines"]["omp"]["protocol"] == "acp"
        assert settings["engines"]["acp-mock"]["default_family"] == "sample"
        assert settings.get("profile_descriptions", {}).get("general") == "Daily dev route", settings
        assert "code" not in settings["profiles"], settings["profiles"]
        assert "general" in settings["profiles"] and "verify" not in settings["profiles"], settings["profiles"]
        assert "verify_cross" in settings["profiles"], settings["profiles"]
        verify_cand = settings["profiles"]["verify_cross"][0]
        assert verify_cand.get("model") == "review-pro", settings["profiles"]["verify_cross"]
        assert verify_cand.get("thought_level") == "xhigh", settings["profiles"]["verify_cross"]
        print(
            "light: independent 4-tab settings, model probe, discovered CLI add, routing description, "
            "quick-pick persistence (verify_cross -> review-pro / xhigh), and joint atomic save passed",
            flush=True,
        )

        # Verify hot-refreshed New Session dialog immediately offers newly added `omp` (index 3) without restart!
        before_omp = {info["ANULUS_SESSION_ID"] for info in desktop.creds("L1")}
        click(250, 108)
        click(640, 325)
        desktop.type("hot-omp")
        click(740, 379)
        key("Up", "Up", "Up", "Up", "Down", "Down", "Down", "Return")
        click(835, 227)
        omp_sess = wait(
            lambda: next(
                (row for row in desktop.creds("L1") if row["ANULUS_SESSION_ID"] not in before_omp),
                None,
            ),
            "hot-refreshed omp engine did not launch from New Session dialog",
        )
        wait(lambda: desktop.ready(omp_sess), "hot-refreshed omp session did not become ready")
        omp_row = wait(
            lambda: (r := desktop.session_row(omp_sess)) and r["protocol"]["state"] == "ready" and r,
            "hot-refreshed omp session did not reach Ready",
        )
        assert omp_row["label"] == "hot-omp", omp_row
        assert omp_row["protocol"]["controls"]["current_model_id"] == "omp-hot-v1", omp_row
        launched_args = (desktop.root / "omp-launched").read_text(encoding="utf-8").strip()
        assert launched_args.startswith("--mode=acp"), repr(launched_args)
        print("light: hot-refreshed New Session launched newly added omp engine without restart", flush=True)

        # Independent Five-Module Statistics Window: capture all 5 modules in light,
        # exercise family drill-down, runs status filters & search/expand, 3-format export + redaction,
        # popover Escape priority, SearchEntry-focused Escape close, and shortcuts.
        click(STATS_X, LEFT_HEADER_Y)
        stwid = desktop.wait_stats_window()
        assert len(desktop.stats_windows()) == 1, desktop.stats_windows()
        verify_stats_light(desktop, stwid)
        key("ctrl+alt+3")
        desktop.wait_stats_window()
        assert len(desktop.stats_windows()) == 1, desktop.stats_windows()
        key("ctrl+w")
        desktop.wait_stats_closed()
        print("light: independent 5-module statistics dashboard, charts, runs filters/search, redaction, Escape, shortcuts, and 3-format exports passed", flush=True)

        launch_override(desktop, "L1", force=1, engine_index=0, expected="http://127.0.0.1:9", label="proxy-on")
        launch_override(desktop, "L1", force=2, engine_index=1, expected=None, label="proxy-off")
        print("light: follow rules, force proxy on, force proxy off", flush=True)

        hot = desktop.rpc(
            parent, "dispatch", role="L3", task_id="REVIEW", brief_version="v1",
            tier="strict", execution_cwd=str(desktop.root / "checkout/a"), auto_verify=False,
        )
        assert hot["ok"] and hot["status"] == "running", hot
        print("light: existing host applied dispatch confirmation change without restart", flush=True)
    else:
        click(SETTINGS_X, LEFT_HEADER_Y)
        swid = desktop.wait_settings_window()
        desktop.capture_settings(swid, "settings-dark.png")
        desktop.click_in(swid, 88, 110)
        desktop.capture_settings(swid, "settings-workspaces-dark.png")
        desktop.click_in(swid, 88, 148)
        time.sleep(0.35)
        desktop.capture_settings(swid, "settings-engines-dark.png")
        desktop.click_in(swid, 420, 198)  # Select `codex-mock`
        desktop.scroll_in(swid, 520, 420, clicks=12)
        desktop.capture_settings(swid, "settings-engines-catalog-collapsed-dark.png")
        desktop.click_in(swid, 745, 535)  # Probe available models
        time.sleep(1.0)
        desktop.scroll_in(swid, 520, 420, clicks=6)
        desktop.capture_settings(swid, "settings-engines-detail-dark.png")
        desktop.click_in(swid, 88, 186)
        time.sleep(0.3)
        desktop.click_in(swid, 280, 130)
        time.sleep(0.25)
        desktop.capture_settings(swid, "settings-routing-dark.png")
        desktop.click_in(swid, 756, 614)  # Cancel
        desktop.wait_settings_closed()
        click(STATS_X, LEFT_HEADER_Y)
        stwid = desktop.wait_stats_window()
        time.sleep(0.5)
        desktop.capture_stats(stwid, "stats-overview-dark.png")
        desktop.capture_wide_overview(stwid, "stats-overview-wide-dark.png")
        key("ctrl+alt+3")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-quality-dark.png")
        key("Escape")
        desktop.wait_stats_closed()
        print("dark: independent 4-tab settings and 5-module stats dashboard captured cleanly", flush=True)

    # 9. Active-session close protection and clean teardown.
    click(1252, 26)
    click(573, 452)  # Cancel exit
    assert desktop.proc.poll() is None
    click(RIGHT_COLLAPSE_X, 26)  # Collapse right sidebar
    click(1251, 26)  # Click migrated close
    click(705, 452)  # Confirm exit
    wait(lambda: desktop.proc.poll() is not None, "application did not confirm exit via migrated close button")
    assert desktop.proc.returncode == 0
    desktop.assert_clean_shutdown(parent)
    print(f"{scheme}: active window exit confirmed, 0 leftover processes or sockets", flush=True)


def run_settings_only(desktop, scheme):
    click, key = desktop.click, desktop.key
    click(SETTINGS_X, LEFT_HEADER_Y)
    swid = desktop.wait_settings_window()
    if scheme == "light":
        desktop.capture_settings(swid, "settings.png")
        desktop.click_in(swid, 780, 118)
        desktop.click_in(swid, 780, 238)
    else:
        desktop.capture_settings(swid, "settings-dark.png")
    desktop.click_in(swid, 88, 110)
    desktop.capture_settings(swid, f"settings-workspaces-{scheme}.png")
    desktop.click_in(swid, 88, 148)
    time.sleep(0.35)
    desktop.capture_settings(swid, f"settings-engines-{scheme}.png")
    desktop.click_in(swid, 420, 198)  # Select `codex-mock`
    desktop.scroll_in(swid, 520, 420, clicks=12)
    desktop.capture_settings(swid, f"settings-engines-catalog-collapsed-{scheme}.png")
    desktop.click_in(swid, 745, 535)  # Probe available models
    time.sleep(1.0)
    desktop.scroll_in(swid, 520, 420, clicks=6)
    desktop.capture_settings(swid, f"settings-engines-detail-{scheme}.png")
    desktop.click_in(swid, 758, 350)  # Click Test Connection
    time.sleep(0.8)
    desktop.capture_settings(swid, f"settings-engines-conn-{scheme}.png")
    if scheme == "light":
        command("xdotool", "mousemove", "--window", swid, "520", "300", "click", "--repeat", "16", "--delay", "25", "4")
        time.sleep(0.3)
        desktop.click_in(swid, 776, 372)
        time.sleep(0.35)
        desktop.click_in(swid, 88, 186)
        time.sleep(0.3)
        desktop.click_in(swid, 280, 130)
        time.sleep(0.25)
        desktop.click_in(swid, 660, 130)
        desktop.type("Daily dev route")
        time.sleep(0.25)
        desktop.capture_settings(swid, "settings-routing-light.png")
        desktop.click_in(swid, 280, 185)
        time.sleep(0.2)
        desktop.capture_settings(swid, "settings-routing-optional-selected.png")
        desktop.click_in(swid, 740, 82)
        time.sleep(0.2)
        desktop.click_in(swid, 280, 300)  # Select `verify_cross`
        time.sleep(0.25)
        desktop.click_in(swid, 618, 242)  # Open Model quick-pick popover
        time.sleep(0.3)
        desktop.capture_settings(swid, "settings-routing-quickpick-light.png", include_popups=True)
        desktop.click_in(swid, 580, 385)  # Pick `review-pro`
        time.sleep(0.25)
        desktop.click_in(swid, 726, 242)  # Open Thought level quick-pick popover
        time.sleep(0.3)
        desktop.click_in(swid, 680, 422)  # Pick `xhigh`
        time.sleep(0.25)
        desktop.click_in(swid, 830, 614)
        desktop.wait_settings_closed()
        wait(
            lambda: (
                not tomllib.loads(desktop.config.read_text())["confirm_before_dispatch"]
                and "omp" in tomllib.loads(desktop.config.read_text())["engines"]
            ),
            "joint settings and new engine were not saved atomically",
        )
        settings = tomllib.loads(desktop.config.read_text())
        assert settings["proxy"]["strict_direct"] is False
        assert settings["engines"]["omp"]["program"] == "omp"
        assert settings["engines"]["acp-mock"]["default_family"] == "sample"
        assert settings.get("profile_descriptions", {}).get("general") == "Daily dev route", settings
        assert "code" not in settings["profiles"], settings["profiles"]
        assert "general" in settings["profiles"] and "verify" not in settings["profiles"], settings["profiles"]
        verify_cand = settings["profiles"]["verify_cross"][0]
        assert verify_cand.get("model") == "review-pro", settings["profiles"]["verify_cross"]
        assert verify_cand.get("thought_level") == "xhigh", settings["profiles"]["verify_cross"]
        before_omp = {info["ANULUS_SESSION_ID"] for info in desktop.creds("L1")}
        click(250, 108)
        click(640, 325)
        desktop.type("hot-omp")
        click(740, 379)
        key("Up", "Up", "Up", "Up", "Down", "Down", "Down", "Return")
        click(835, 227)
        omp_sess = wait(
            lambda: next(
                (row for row in desktop.creds("L1") if row["ANULUS_SESSION_ID"] not in before_omp),
                None,
            ),
            "hot-refreshed omp engine did not launch from New Session dialog",
        )
        wait(lambda: desktop.ready(omp_sess), "hot-refreshed omp session did not become ready")
        omp_row = wait(
            lambda: (r := desktop.session_row(omp_sess)) and r["protocol"]["state"] == "ready" and r,
            "hot-refreshed omp session did not reach Ready",
        )
        assert omp_row["label"] == "hot-omp", omp_row
        assert omp_row["protocol"]["controls"]["current_model_id"] == "omp-hot-v1", omp_row
        launched_args = (desktop.root / "omp-launched").read_text(encoding="utf-8").strip()
        assert launched_args.startswith("--mode=acp"), repr(launched_args)
    else:
        desktop.click_in(swid, 88, 186)
        time.sleep(0.3)
        desktop.click_in(swid, 280, 130)
        time.sleep(0.25)
        desktop.capture_settings(swid, "settings-routing-dark.png")
        desktop.click_in(swid, 756, 614)
        desktop.wait_settings_closed()
    click(STATS_X, LEFT_HEADER_Y)
    stwid = desktop.wait_stats_window()
    time.sleep(0.5)
    desktop.capture_stats(stwid, f"stats-overview-{scheme}.png")
    desktop.capture_wide_overview(stwid, f"stats-overview-wide-{scheme}.png")
    if scheme == "light":
        key("ctrl+alt+2")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-usage-light.png")
        key("ctrl+alt+3")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-quality-light.png")
        key("ctrl+alt+4")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-rhythm-light.png")
        key("ctrl+alt+5")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-runs-light.png")
    else:
        key("ctrl+alt+3")
        time.sleep(0.35)
        desktop.capture_stats(stwid, "stats-quality-dark.png")
    key("Escape")
    desktop.wait_stats_closed()
    click(1252, 26)
    wait(lambda: desktop.proc.poll() is not None, "settings-only window did not exit cleanly")
    assert desktop.proc.returncode == 0
    print(f"{scheme}: independent 4-tab settings and stats verification passed", flush=True)


def capture_stats_filter(desktop, stwid, scheme):
    desktop.click_stats_header(stwid, STATS_REFRESH_FROM_RIGHT)
    desktop.click_stats_header(stwid, STATS_FILTER_FROM_RIGHT)
    desktop.capture_stats(stwid, f"stats-filter-{scheme}.png", include_popups=True)
    desktop.key("Escape")
    assert desktop.stats_windows() == [stwid], "Escape on Filter popover closed the stats window"


def verify_stats_light(desktop, stwid):
    key = desktop.key
    time.sleep(0.5)
    desktop.capture_stats(stwid, "stats-overview-light.png")
    desktop.capture_wide_overview(stwid, "stats-overview-wide-light.png")
    capture_stats_filter(desktop, stwid, "light")

    # Switch to Usage via Ctrl+Alt+2, capture, toggle family expansion, export JSON/CSV/MD
    key("ctrl+alt+2")
    time.sleep(0.35)
    desktop.capture_stats(stwid, "stats-usage-light.png")
    desktop.click_in(stwid, 192, 550)  # Toggle model family row
    time.sleep(0.25)

    # Export JSON / CSV / Markdown via Export popover keyboard navigation (avoids fragile item-Y coords)
    for item_idx, suffix in [(0, "json"), (1, "csv"), (2, "md")]:
        desktop.click_stats_header(stwid, STATS_EXPORT_FROM_RIGHT)
        time.sleep(0.25)
        for _ in range(item_idx):
            key("Down")
        key("Return")
        time.sleep(0.45)
        destination = desktop.root / f"report.{suffix}"
        if destination.exists():
            destination.unlink()
        key("ctrl+a")
        desktop.type(destination.name)
        key("Return")
        wait(
            lambda: destination.exists() and destination.stat().st_size > 0,
            f"{suffix} was not exported",
        )
        subprocess.run(["xdotool", "windowfocus", "--sync", stwid], check=False, capture_output=True)
        time.sleep(0.25)

    # Strict format structure & synthetic credential redaction assertions across all 3 formats
    raw_json = (desktop.root / "report.json").read_text(encoding="utf-8")
    assert SYNTHETIC_STATS_SECRET not in raw_json, "synthetic secret leaked in report.json"
    assert "[redacted]" in raw_json, "expected [redacted] marker in report.json"
    data = json.loads(raw_json)
    assert isinstance(data, dict), type(data)
    assert {"overall", "runs", "l3_attributed_quality"} <= set(data), sorted(data)
    assert any(q["tech_bug"] == 1 for q in data["l3_attributed_quality"]), data["l3_attributed_quality"]
    audit_runs = [r for r in data["runs"] if r.get("task_id") == "AUDIT"]
    assert audit_runs and "[redacted]" in (audit_runs[0].get("summary") or ""), audit_runs

    raw_csv = (desktop.root / "report.csv").read_text(encoding="utf-8")
    assert not raw_csv.lstrip().startswith("{"), raw_csv[:80]
    assert SYNTHETIC_STATS_SECRET not in raw_csv, "synthetic secret leaked in report.csv"
    assert "[redacted]" in raw_csv, "expected [redacted] marker in report.csv"
    csv_rows = list(csv.reader(raw_csv.splitlines()))
    assert len(csv_rows) > 4, len(csv_rows)
    assert csv_rows[0][:4] == ["view", "group", "family", "is_trial"], csv_rows[0]
    assert all(len(r) == len(csv_rows[0]) for r in csv_rows[1:]), "inconsistent CSV column counts"
    assert any(r[0] == "overall" for r in csv_rows[1:]), "CSV missing overall row"
    assert any(r[0] == "run" for r in csv_rows[1:]), "CSV missing run rows"

    raw_md = (desktop.root / "report.md").read_text(encoding="utf-8")
    first_md_line = next((line.strip() for line in raw_md.splitlines() if line.strip()), "")
    assert first_md_line.startswith("#") and not first_md_line.startswith("{"), first_md_line
    assert "\n## " in raw_md and "| --- |" in raw_md, raw_md[:240]
    assert "sample-v2" in raw_md, "report.md missing sample-v2"
    assert SYNTHETIC_STATS_SECRET not in raw_md, "synthetic secret leaked in report.md"
    assert r"\[redacted\]" in raw_md or "[redacted]" in raw_md, "expected redacted marker in report.md"
    print(
        "light: verified JSON/CSV/Markdown structure & [redacted] scrubbing "
        f"(json={len(raw_json)}B csv={len(csv_rows)} rows md={len(raw_md)}B)",
        flush=True,
    )

    # Switch to Quality (Ctrl+Alt+3), Rhythm (Ctrl+Alt+4), Runs (Ctrl+Alt+5)
    key("ctrl+alt+3")
    time.sleep(0.35)
    desktop.capture_stats(stwid, "stats-quality-light.png")

    key("ctrl+alt+4")
    time.sleep(0.35)
    desktop.capture_stats(stwid, "stats-rhythm-light.png")

    key("ctrl+alt+5")
    time.sleep(0.35)
    desktop.capture_stats(stwid, "stats-runs-light.png")

    # Click through all 6 Runs status filter buttons (全部 / 交互 / 通过 / 返工 / 阻塞 / 失败) and verify view changes
    status_clicks = [
        ("all", 197),
        ("interactive", 236),
        ("passed", 275),
        ("rework", 314),
        ("blocked", 353),
        ("failed", 392),
    ]
    filter_sigs = {}
    filter_vars = {}
    for label, x in status_clicks:
        desktop.click_in(stwid, x, 78)
        time.sleep(0.25)
        sig, var = desktop.region_signature(stwid, 175, 120, 800, 490)
        filter_sigs[label] = sig
        filter_vars[label] = var
    assert len(set(filter_sigs.values())) == 6, f"status filter clicks did not produce 6 distinct views: {filter_sigs}"
    assert (
        filter_vars["all"] > filter_vars["passed"] > filter_vars["rework"] > filter_vars["blocked"]
    ), f"unexpected row-density trend across filters: {filter_vars}"
    # Return to 全部 (All) and verify full table is restored
    desktop.click_in(stwid, 197, 78)
    time.sleep(0.25)
    restored_all_sig, restored_all_var = desktop.region_signature(stwid, 175, 120, 800, 490)
    assert restored_all_sig != filter_sigs["failed"], "clicking 全部 did not leave 失败 view"
    assert abs(restored_all_var - filter_vars["all"]) < 0.003, (restored_all_var, filter_vars["all"])
    print(f"light: verified Runs status filter switching (全部/交互/通过/返工/阻塞/失败): {filter_vars}", flush=True)

    # Search AUDIT and expand row to verify scrubbed summary display in UI screenshot
    desktop.click_in(stwid, 640, 78)  # Focus Runs search entry
    desktop.type("AUDIT")
    time.sleep(0.25)
    desktop.click_in(stwid, 460, 160)  # Expand filtered AUDIT row
    time.sleep(0.25)
    desktop.capture_stats(stwid, "stats-runs-search-light.png")

    # Verify Escape dismisses an open Export popover first without closing the stats window
    desktop.click_stats_header(stwid, STATS_EXPORT_FROM_RIGHT)
    time.sleep(0.25)
    key("Escape")
    time.sleep(0.25)
    assert len(desktop.stats_windows()) == 1, "Escape on open Export popover must not close stats window"

    # Re-focus Runs SearchEntry (with "AUDIT" still populated) and verify Escape closes stats window directly
    desktop.click_in(stwid, 640, 78)
    time.sleep(0.2)
    key("Escape")
    desktop.wait_stats_closed()
    print("light: verified Export popover Escape priority and SearchEntry-focused Escape window close", flush=True)


def run_english(desktop, scheme):
    click, key = desktop.click, desktop.key
    desktop.capture(f"english-main-{scheme}.png")

    click(SETTINGS_X, LEFT_HEADER_Y)
    swid = desktop.wait_settings_window()
    # Tools tab: probe `codex-mock` and capture English model catalog.
    desktop.click_in(swid, 88, 148)
    time.sleep(0.35)
    desktop.click_in(swid, 420, 198)  # Select `codex-mock`
    desktop.scroll_in(swid, 520, 420, clicks=12)
    desktop.click_in(swid, 745, 535)  # Probe Available Models
    time.sleep(1.0)
    desktop.scroll_in(swid, 520, 420, clicks=6)
    desktop.capture_settings(swid, f"english-settings-tools-{scheme}.png")

    desktop.click_in(swid, 88, 186)
    time.sleep(0.3)
    desktop.click_in(swid, 280, 195)
    time.sleep(0.25)
    desktop.capture_settings(swid, f"english-settings-{scheme}.png")
    # Close independent settings window via Ctrl+W
    key("ctrl+w")
    desktop.wait_settings_closed()

    click(STATS_X, LEFT_HEADER_Y)
    stwid = desktop.wait_stats_window()
    time.sleep(0.5)
    desktop.capture_stats(stwid, f"english-stats-overview-{scheme}.png")
    desktop.capture_wide_overview(stwid, f"english-stats-overview-wide-{scheme}.png")

    # Switch to English Usage, capture at 1040x720, then resize to 840x560 and verify zero rebound across all 5 modules
    key("ctrl+alt+2")
    time.sleep(0.35)
    desktop.capture_stats(stwid, f"english-stats-usage-{scheme}.png")
    command("xdotool", "windowsize", "--sync", stwid, "840", "560")
    time.sleep(0.35)
    for mod_idx, name in enumerate(("overview", "usage", "quality", "activity", "runs"), 1):
        key(f"ctrl+alt+{mod_idx}")
        time.sleep(0.25)
        w, h = desktop.window_geometry(stwid)
        assert (w, h) == (840, 560), f"English stats module {mod_idx} rebounded to {w}x{h} (expected 840x560)"
        desktop.capture_window(stwid, f"english-stats-narrow-{name}-{scheme}.png", expected_size="840x560")
    print(f"{scheme}: English stats 840x560 min-size check passed across all 5 modules with zero rebound", flush=True)

    # Restore 1040x720 before capturing English Quality
    command("xdotool", "windowsize", "--sync", stwid, "1040", "720")
    time.sleep(0.35)
    key("ctrl+alt+3")
    time.sleep(0.35)
    desktop.capture_stats(stwid, f"english-stats-quality-{scheme}.png")
    key("ctrl+w")
    desktop.wait_stats_closed()

    click(1252, 26)
    wait(lambda: desktop.proc.poll() is not None, "english-mode window did not exit cleanly")
    assert desktop.proc.returncode == 0
    print(f"{scheme}: English locale (--lang en) UI verification passed", flush=True)


def run_tray(root, output):
    watcher = MockStatusNotifierWatcher(host_registered=True)
    desktop = None
    try:
        desktop = Desktop(root, "light", output, allow_hide_on_close=True)
        prefix = f"org.kde.StatusNotifierItem-{desktop.proc.pid}-"
        bus_name = wait(
            lambda: next((item for item in watcher.registered_items() if item.startswith(prefix)), None),
            "anulus-gtk did not register StatusNotifierItem with mock watcher",
        )

        # Verify SNI properties and dbusmenu layout over the isolated session D-Bus.
        sni_id = command(
            "gdbus", "call", "--session", "--dest", bus_name,
            "--object-path", "/StatusNotifierItem",
            "--method", "org.freedesktop.DBus.Properties.Get",
            "org.kde.StatusNotifierItem", "Id",
        )
        assert "io.github.groundgrounder.Anulus" in sni_id, sni_id
        menu_layout = command(
            "gdbus", "call", "--session", "--dest", bus_name,
            "--object-path", "/StatusNotifierMenu",
            "--method", "com.canonical.dbusmenu.GetLayout",
            "--", "0", "-1", "[]",
        )
        for expected in ("空闲", "显示窗口", "运行统计", "退出"):
            assert expected in menu_layout, (expected, menu_layout)

        # Start a session so we also verify clean shutdown (0 leftover processes/sockets).
        desktop.click(250, 108)
        desktop.click(640, 325)
        desktop.type("tray-demo")
        desktop.click(835, 227)
        sess = wait(
            lambda: next(desktop.creds("L1"), None),
            "tray scenario session did not start",
        )
        wait(lambda: desktop.ready(sess), "tray scenario session did not become ready")

        # 1. Click window close button (X) -> hides main window instead of exiting.
        desktop.click(1252, 26)
        wait(
            lambda: desktop.window() is None,
            "main window did not hide to tray when close button was clicked",
        )
        assert desktop.proc.poll() is None, "process exited instead of staying in tray"
        assert Path(sess["ANULUS_BUS_ADDR"].removeprefix("unix://")).is_socket()

        # 2. SNI Activate restores the hidden main window.
        command(
            "gdbus", "call", "--session", "--dest", bus_name,
            "--object-path", "/StatusNotifierItem",
            "--method", "org.kde.StatusNotifierItem.Activate",
            "0", "0",
        )
        restored_wid = wait(desktop.window, "tray Activate did not restore main window")
        desktop.wid = restored_wid
        desktop.capture("tray-restored-light.png")

        # 3. Hide main window again, then open independent Statistics window via tray menu (id=4).
        desktop.click(1252, 26)
        wait(lambda: desktop.window() is None, "main window did not hide a second time")
        command(
            "gdbus", "call", "--session", "--dest", bus_name,
            "--object-path", "/StatusNotifierMenu",
            "--method", "com.canonical.dbusmenu.Event",
            "4", "clicked", "<''>", "0",
        )
        stwid = desktop.wait_stats_window()
        time.sleep(0.45)
        desktop.capture_stats(stwid, "tray-stats-while-hidden-light.png")
        assert desktop.window() is None, "main window should remain hidden when opening stats from tray"

        # Closing stats window keeps app alive in tray.
        desktop.key("Escape")
        wait(lambda: not desktop.stats_windows(), "stats window did not close")
        assert desktop.proc.poll() is None, "closing stats window exited tray-held app"

        # 4. Trigger Quit via tray menu (id=6) -> clean exit 0 with zero leftover processes/sockets.
        command(
            "gdbus", "call", "--session", "--dest", bus_name,
            "--object-path", "/StatusNotifierMenu",
            "--method", "com.canonical.dbusmenu.Event",
            "6", "clicked", "<''>", "0",
        )
        wait(lambda: desktop.proc.poll() is not None, "tray Quit did not exit anulus-gtk")
        assert desktop.proc.returncode == 0, desktop.proc.returncode
        desktop.assert_clean_shutdown(sess)
        print(f"tray: E2E hide/restore/stats/quit verified cleanly ({bus_name})", flush=True)
    finally:
        if desktop is not None:
            desktop.close()
        watcher.close()


def run_user_input(root, scheme, output):
    """Targeted visual & E2E verification for native GTK4 inline user-input cards."""
    desktop = Desktop(root, scheme, output)
    try:
        # 1. ACP rich multi-field form in AutoApprove mode (must still prompt + amber sidebar pill).
        session = open_named_l2(desktop, 250, 192, "ask-acp", "studio", perm_steps=2)
        row = desktop.session_row(session)
        assert row and row["protocol"]["permission_mode"] == "auto_approve", row
        desktop.send_chat("DEMO_ASK_ACP")
        wait(
            lambda: (r := desktop.session_row(session))
            and r["protocol"]["state"] == "awaiting_approval"
            and not r["protocol"]["pending_approvals"],
            "ACP user-input request did not enter awaiting_approval under AutoApprove",
        )
        time.sleep(0.55)
        desktop.capture(f"user-input-pending-{scheme}.png")

        if scheme == "light":
            # Measured centers on 1280x800 viewport for the 4-field ACP card.
            desktop.click(358, 122)  # Boolean Yes (保留回滚窗口)
            time.sleep(0.08)
            desktop.click(448, 224)  # MultiSelect option 0 (链路追踪)
            time.sleep(0.08)
            desktop.click(448, 428)  # SingleSelect option 0 (灰度发布)
            time.sleep(0.08)
            desktop.click(486, 596)  # PasswordEntry (访问凭据)
            time.sleep(0.08)
            desktop.type("desktop-secret-val")
            time.sleep(0.15)
            desktop.click(846, 644)  # Submit button (.suggested-action)
            wait(
                lambda: any(item.get("kind") == "demo_ask" for item in desktop.turns(session)),
                "clicking Submit did not resolve DEMO_ASK_ACP",
            )
            ask_item = next(item for item in desktop.turns(session) if item.get("kind") == "demo_ask")
            assert ask_item["result"]["action"] == "accept", ask_item
            assert ask_item["result"]["content"]["token"] == "desktop-secret-val", ask_item
            wait(
                lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "ready",
                "session did not return to ready after submitting user input",
            )
            time.sleep(0.4)
            desktop.capture("user-input-resolved-light.png")
        else:
            # First skip the pending ACP dark session so it closes cleanly with zero order dependency.
            desktop.click(356, 644)
            wait(
                lambda: (r := desktop.session_row(session)) and r["protocol"]["state"] == "ready",
                "ACP dark session did not return to ready after Skip",
            )
            # Dark mode: verify Codex requestUserInput with allow_other ("其他") and Skip/Decline closure.
            codex = open_named_l2(desktop, 250, 192, "ask-codex", "studio", engine_index=1, perm_steps=2)
            desktop.send_chat("DEMO_ASK_CODEX")
            wait(
                lambda: (r := desktop.session_row(codex))
                and r["protocol"]["state"] == "awaiting_approval"
                and not r["protocol"]["pending_approvals"],
                "Codex user-input request did not enter awaiting_approval",
            )
            time.sleep(0.55)
            # Click "其他" row (third option row inside Codex card) to expand custom Entry.
            desktop.click(448, 369)
            time.sleep(0.3)
            desktop.type("staging-eu")
            time.sleep(0.25)
            desktop.capture("user-input-other-dark.png")
            # Click Skip (shifts down by ~34px after "其他" entry expands) to verify Decline closure cleanly.
            desktop.click(356, 550)
            wait(
                lambda: any(item.get("kind") == "demo_ask" for item in desktop.turns(codex)),
                "clicking Skip did not resolve DEMO_ASK_CODEX",
            )
            ask_item = next(item for item in desktop.turns(codex) if item.get("kind") == "demo_ask")
            assert ask_item["result"]["answers"] == {}, ask_item
            wait(
                lambda: (r := desktop.session_row(codex)) and r["protocol"]["state"] == "ready",
                "Codex dark session did not return to ready after Skip",
            )

        desktop.click(1252, 26)
        wait(lambda: desktop.proc.poll() is not None, "user-input-only window did not exit")
        assert desktop.proc.returncode == 0
    finally:
        desktop.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--default-editor-only", action="store_true")
    parser.add_argument("--handoff-only", action="store_true")
    parser.add_argument("--preview-only", action="store_true")
    parser.add_argument("--chat-v2-only", action="store_true")
    parser.add_argument("--settings-only", action="store_true")
    parser.add_argument("--stats-only", action="store_true")
    parser.add_argument("--english-only", action="store_true")
    parser.add_argument("--tray-only", action="store_true")
    parser.add_argument("--user-input-only", action="store_true")
    args = parser.parse_args()
    check_x11()
    args.output.mkdir(parents=True, exist_ok=True)
    if args.user_input_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                run_user_input(Path(root), scheme, args.output)
        return
    if args.tray_only:
        with tempfile.TemporaryDirectory() as root:
            run_tray(Path(root), args.output)
        return
    if args.stats_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output)
                try:
                    desktop.click(STATS_X, LEFT_HEADER_Y)
                    stwid = desktop.wait_stats_window()
                    if scheme == "light":
                        verify_stats_light(desktop, stwid)
                    else:
                        time.sleep(0.5)
                        desktop.capture_stats(stwid, "stats-overview-dark.png")
                        desktop.capture_wide_overview(stwid, "stats-overview-wide-dark.png")
                        capture_stats_filter(desktop, stwid, "dark")
                        desktop.key("ctrl+alt+2")
                        time.sleep(0.35)
                        desktop.capture_stats(stwid, "stats-usage-dark.png")
                        desktop.key("ctrl+alt+3")
                        time.sleep(0.35)
                        desktop.capture_stats(stwid, "stats-quality-dark.png")
                        desktop.key("Escape")
                        desktop.wait_stats_closed()
                    desktop.click(1252, 26)
                    wait(lambda: desktop.proc.poll() is not None, "stats-only window did not exit")
                    assert desktop.proc.returncode == 0
                finally:
                    desktop.close()
        return
    if args.english_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, lang="en")
                try:
                    run_english(desktop, scheme)
                finally:
                    desktop.close()
        return
    if args.settings_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output)
                try:
                    run_settings_only(desktop, scheme)
                finally:
                    desktop.close()
        return
    if args.chat_v2_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                run_chat_v2(Path(root), scheme, args.output)
        return
    if args.preview_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, preview=True)
                try:
                    run_preview(desktop, scheme)
                finally:
                    desktop.close()
        return
    if args.handoff_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, handoff=True)
                try:
                    run_handoff(desktop, scheme)
                finally:
                    desktop.close()
        return
    if not args.default_editor_only:
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                run_chat_v2(Path(root), scheme, args.output)
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, mock_file_manager=True)
                try:
                    run(desktop, scheme)
                finally:
                    desktop.close()
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, handoff=True)
                try:
                    run_handoff(desktop, scheme)
                finally:
                    desktop.close()
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, preview=True)
                try:
                    run_preview(desktop, scheme)
                finally:
                    desktop.close()
        for scheme in ("light", "dark"):
            with tempfile.TemporaryDirectory() as root:
                desktop = Desktop(Path(root), scheme, args.output, lang="en")
                try:
                    run_english(desktop, scheme)
                finally:
                    desktop.close()
        with tempfile.TemporaryDirectory() as root:
            run_tray(Path(root), args.output)
    with tempfile.TemporaryDirectory() as root:
        desktop = Desktop(Path(root), "light", args.output, fallback=True)
        try:
            default_editor(desktop)
        finally:
            desktop.close()
    if not args.default_editor_only:
        screenshots = sorted(args.output.glob("*.png"))
        (args.output / "evidence.sha256").write_text(
            "".join(f"{hashlib.sha256(path.read_bytes()).hexdigest()}  {path.name}\n" for path in screenshots),
            encoding="ascii",
        )


if __name__ == "__main__":
    main()
