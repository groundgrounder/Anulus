#!/usr/bin/env python3
"""Exercise and capture the native structured chat widgets against mock_protocol_engine.py."""
import argparse
from collections import Counter
import csv
import json
import os
from pathlib import Path
import re
import signal
import subprocess
import tempfile
import time
import tomllib

REPO = Path(__file__).resolve().parents[3]
BASE_MOCK = REPO / "crates/anulus-cli/tests/fixtures/mock_protocol_engine.py"
DEADLINE = 14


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


def event(task, event_name, job, clock, role="L3", **fields):
    return {
        "ts": f"2026-01-01T00:00:{clock:02}Z",
        "event_id": f"demo-{clock}",
        "host": "fixture",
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
    mock.write_text(BASE_MOCK.read_text(encoding="utf-8"), encoding="utf-8")
    return mock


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
        (root / "area/prompts" / f"{task}-v1.md").write_text("# Offline fixture\n", encoding="utf-8")
    stats = [
        event("SAMPLE", "delivered", "delivery", 1, engine="acp-mock", model="sample-v2",
              model_family="sample", profile="general", duration_sec=24,
              usage={"input_tokens": 84210, "output_tokens": 22249, "cost_usd": 0.004}),
        event("SAMPLE", "verify_rework", "verify", 2, role="VERIFY", parent_job_id="delivery",
              engine="codex-mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="tech_bug", duration_sec=13),
        event("DOC", "delivered", "doc", 3, engine="acp-mock", model="sample-v1",
              model_family="sample", profile="general", duration_sec=48),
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

[engines.codex-mock]
program = "python3"
protocol = "codex"
protocol_args = ["-u", {json.dumps(str(mock))}, "codex", "desktop", "--cred-dir", {json.dumps(str(reports))}, "--model", "review-v1"]
default_family = "review"

[profiles]
general = [{{engine = "acp-mock"}}]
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
    (root / "target/prompts/FIX-01-v1.md").write_text("# 跨区修复任务书\n", encoding="utf-8")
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
    (root / "area/02-flow.mmd").write_text(STANDALONE_MMD, encoding="utf-8")
    (root / "area/src.rs").write_text("pub fn demo() {}\n", encoding="utf-8")
    config = root / "config.toml"
    config.write_text(
        f"""
confirm_before_dispatch = false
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


class Desktop:
    def __init__(self, root, scheme, output, fallback=False, handoff=False, preview=False):
        self.root = root
        self.output = output
        if preview:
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
        env["TMPDIR"] = str(root / "runtime")
        (root / "home").mkdir()
        (root / "runtime").mkdir()
        env["ANULUS_CLI"] = str(self.cli)
        env["ANULUS_SKILLS"] = str(REPO / "workflow/skills")
        self.proc = subprocess.Popen(
            [target / "anulus-gtk", "--config", self.config, "--color-scheme", scheme],
            stdout=self.log,
            stderr=subprocess.STDOUT,
            env=env,
            cwd=root,
        )
        self.wid = wait(self.window, "desktop window did not map")
        self.pause()

    def window(self):
        result = subprocess.run(
            ["xdotool", "search", "--pid", str(self.proc.pid), "--onlyvisible", "--name", "^Anulus$"],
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

    @staticmethod
    def pause():
        time.sleep(0.35)

    def click(self, x, y):
        command("xdotool", "mousemove", "--window", self.wid, str(x), str(y), "click", "1")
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
        # Click bottom composer text input (centered around y=762 in middle pane 272..936).
        self.click(560, 762)
        self.type(message, submit=True)

    def capture(self, filename):
        self.pause()
        command("xdotool", "mousemove", "1520", "900")
        path = self.output / filename
        command("magick", "import", "-window", self.wid, str(path))
        geometry = command("magick", "identify", "-format", "%wx%h %[fx:standard_deviation]", str(path))
        size, variance = geometry.split()
        assert size == "1280x800" and float(variance) > 0.02, geometry
        print(f"{filename} {geometry}", flush=True)
        return path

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
        assert "Gtk-WARNING" not in details and "Gtk-CRITICAL" not in details, details


def install_default_editor(root):
    desktop_files = Path(os.environ["XDG_DATA_HOME"]) / "applications"
    desktop_files.mkdir(exist_ok=True)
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
    desktop.click(1020, 155)
    desktop.click(1130, 26)
    target = desktop.root / "fallback-argv"
    wait(
        lambda: target.exists() and target.read_text() == str(desktop.root / "root/src.rs"),
        "desktop default file launcher did not invoke the isolated MIME handler",
    )
    desktop.click(1162, 26)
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


def open_named_l2(desktop, add_x, add_y, label, expected_workspace):
    before = {info["ANULUS_SESSION_ID"] for info in desktop.creds("L2_INTERACTIVE")}
    desktop.click(add_x, add_y)
    desktop.click(640, 326)
    desktop.type(label)
    desktop.click(835, 228)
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
    # Click 01-preview.md in file tree (first file entry below reports/ dir).
    click(920, 112)
    time.sleep(0.9)
    preview_shot = desktop.capture(f"preview-{scheme}.png")
    assert_compact_preview_bands(preview_shot, scheme)

    # Toggle Preview -> Source, prepend heading, verify unsaved dirty preview toggle.
    click(1066, 26)
    click(980, 140)
    key("ctrl+Home")
    desktop.type("# LIVE_EDIT_HEADING", submit=True)
    assert md_path.read_text(encoding="utf-8") == original_md

    click(1066, 26)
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
    click(814, 26)
    click(920, 148)
    time.sleep(0.8)
    desktop.capture(f"preview-mmd-{scheme}.png")
    click(814, 26)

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

    click(1252, 26)
    click(705, 452)
    wait(lambda: desktop.proc.poll() is not None, "preview window did not confirm exit")
    assert desktop.proc.returncode == 0
    desktop.assert_clean_shutdown(parent)
    print(f"{scheme}: markdown default preview, dirty toggle, standalone .mmd and chat path link jump", flush=True)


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
    click(104, 112)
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
    click(49, 112)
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
    click(49, 112)
    l3_cred = wait(lambda: next(desktop.creds("L3"), None), "handoff child L3 did not start")
    l3_ready = wait(lambda: desktop.ready(l3_cred), "handoff child L3 did not become ready")
    assert "target-repo-handoff-" in l3_ready["cwd"], l3_ready

    # 4. Click outbound handoff shortcut under origin -> switches to L2_HANDOFF (target cwd).
    desktop.pause()
    click(110, 280)
    desktop.pause()
    click(1020, 140)
    click(1130, 26)
    ext = desktop.root / "external-argv"
    wait(
        lambda: ext.exists() and ext.read_text() == str(desktop.root / "target/src.rs"),
        "clicking handoff shortcut did not switch to L2_HANDOFF in target",
    )
    ext.unlink()
    desktop.capture(f"chat-handoff-{scheme}.png")

    # 5. Click top '返回上级' -> jumps back to origin L2_INTERACTIVE.
    click(832, 26)
    desktop.pause()
    click(1020, 140)
    click(1130, 26)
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


def launch_override(desktop, role, force, engine, expected, label=None):
    before = {info["ANULUS_SESSION_ID"] for info in desktop.creds(role)}
    desktop.click(250, 108)
    if label:
        desktop.click(640, 326)
        desktop.type(label)
    if engine:
        desktop.click(740, 434)
        desktop.key(*(["Down"] * engine), "Return")
    desktop.click(740, 542)
    desktop.key(*(["Down"] * force), "Return")
    desktop.click(835, 228)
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


def run(desktop, scheme):
    click, key = desktop.click, desktop.key
    if scheme == "light":
        desktop.capture("welcome-light.png")

    # 1. Create named L2 session.
    click(250, 252)
    click(640, 326)
    desktop.type("custom-l2")
    if scheme == "light":
        desktop.capture("new-session.png")
    click(835, 228)
    parent = wait(lambda: next(desktop.creds("L2_INTERACTIVE"), None), "session did not open")
    process = wait(lambda: desktop.ready(parent), "session did not become ready")
    assert process["proxy"] is None
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "ready",
        "parent session did not reach Ready",
    )
    row = desktop.session_row(parent)
    assert row and row["label"] == "custom-l2", row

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
    click(1130, 26)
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
    click(1096, 26)   # Save
    wait(
        lambda: "read_note" in source.read_text(encoding="utf-8") and "// local" in source.read_text(encoding="utf-8"),
        "keeping and saving conflict edit did not preserve refreshed baseline",
    )
    source.write_text(original, encoding="utf-8")
    time.sleep(0.8)
    click(956, 26)  # Back to file tree
    print(f"{scheme}: chat rich markdown, external editor, non-destructive conflict", flush=True)

    # 4. Sidebar collapse/restore and resize handles.
    sidebar_bg = desktop.pixel(50, 500)
    view_bg = desktop.pixel(640, 650)
    assert sidebar_bg != view_bg, (sidebar_bg, view_bg)
    assert desktop.pixel(942, 40) == sidebar_bg
    click(30, 26)
    assert desktop.pixel(50, 650) == view_bg, "left sidebar did not collapse"
    click(1162, 26)
    assert desktop.pixel(942, 40) == view_bg, "right sidebar did not collapse"
    if scheme == "light":
        desktop.capture("collapsed-sidebars-light.png")
    click(30, 26)
    assert desktop.pixel(50, 650) == sidebar_bg, "left sidebar did not restore"
    click(1162, 26)
    assert desktop.pixel(942, 40) == sidebar_bg, "right sidebar did not restore"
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

    # Click Deny (×) button on inline hairline ApprovalRow (just above composer, left of '始终允许').
    # Inside middle pane (272..936), right padding=20 -> x=916; '始终允许' ~74px (842..916); × at ~824; ✓ at ~792.
    # ApprovalRow sits at the bottom of the scroll area right above composer (y~698..716).
    for y in (704, 694, 712, 682):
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
    for y in (704, 694, 712, 682):
        click(792, y)
        if any(item.get("approval") == "yes" for item in desktop.turns(parent)):
            break
    wait(
        lambda: any(item.get("approval") == "yes" for item in desktop.turns(parent)),
        "clicking inline AllowOnce did not resolve approval with allow_once",
    )
    print(f"{scheme}: inline hairline approval Deny + AllowOnce and collapse", flush=True)

    # 6. Stop active turn via composer Stop button (cancel_turn) and send follow-up turn.
    desktop.send_chat("DEMO_HOLD")
    wait(
        lambda: (row := desktop.session_row(parent)) and row["protocol"]["state"] == "running",
        "DEMO_HOLD did not enter Running state",
    )
    click(897, 762)  # Bottom composer circular Stop button.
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

    # 7. L2 -> L3 dispatch confirmation, parallel batch 1/2, automatic receipt, gap_blocked, L2 <-> L3 jump.
    first = desktop.dispatch(parent, "a")
    second = desktop.dispatch(parent, "b")
    desktop.pause()
    click(49, 112)
    click(49, 112)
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
    click(65, 326)  # Expand batch 1/2 in sidebar.
    click(110, 360)  # Select child b (live gap_blocked child in batch).
    desktop.pause()
    click(1020, 74)  # Open src.rs inside checkout/b.
    click(1130, 26)
    wait(
        lambda: target.exists() and target.read_text().startswith(str(desktop.root / "checkout")),
        "child shortcut did not switch the source workspace",
    )
    click(750, 26)  # ReturnBtn -> back to parent L2.
    desktop.pause()
    print(f"{scheme}: parallel batch 1/2, automatic structured receipt, gap_blocked and L2 <-> L3 jump", flush=True)

    # 8. Settings save (without PTY approval indicator), Stats drill-down + 3-format export, proxy overrides.
    if scheme == "light":
        click(45, 775)
        desktop.capture("settings.png")
        click(894, 248)  # confirm_before_dispatch toggle
        click(894, 362)  # strict_direct toggle (moved up after removing PTY approval switch)
        click(915, 144)  # Save
        wait(
            lambda: not tomllib.loads(desktop.config.read_text())["confirm_before_dispatch"],
            "settings not saved",
        )
        settings = tomllib.loads(desktop.config.read_text())
        assert "approval" not in settings, settings
        assert settings["proxy"]["strict_direct"] is False
        print("light: dispatch confirmation and direct mode saved atomically (zero PTY settings)", flush=True)

        click(118, 775)
        desktop.capture("stats.png")
        click(985, 454)
        for x, suffix in [(786, "json"), (850, "csv"), (930, "md")]:
            click(x, 114)
            destination = desktop.root / f"report.{suffix}"
            key("ctrl+a")
            desktop.type(destination.name)
            key("Return")
            wait(
                lambda: destination.exists() and destination.stat().st_size > 0,
                f"{suffix} was not exported",
            )
        data = json.loads((desktop.root / "report.json").read_text())
        assert data["l3_attributed_quality"][0]["tech_bug"] == 1
        assert len(list(csv.reader((desktop.root / "report.csv").open()))) > 4
        assert "sample-v2" in (desktop.root / "report.md").read_text()
        print("light: statistics family drill-down and JSON, CSV, Markdown exports", flush=True)
        key("Escape")

        launch_override(desktop, "L1", force=1, engine=0, expected="http://127.0.0.1:9", label="proxy-on")
        launch_override(desktop, "L1", force=2, engine=1, expected=None, label="proxy-off")
        print("light: follow rules, force proxy on, force proxy off", flush=True)

        hot = desktop.rpc(
            parent, "dispatch", role="L3", task_id="REVIEW", brief_version="v1",
            tier="strict", execution_cwd=str(desktop.root / "checkout/a"), auto_verify=False,
        )
        assert hot["ok"] and hot["status"] == "running", hot
        print("light: existing host applied dispatch confirmation change without restart", flush=True)

    # 9. Active-session close protection and clean teardown.
    click(1252, 26)
    click(573, 452)  # Cancel exit
    assert desktop.proc.poll() is None
    click(1162, 26)  # Collapse right sidebar
    click(1251, 26)  # Click migrated close
    click(705, 452)  # Confirm exit
    wait(lambda: desktop.proc.poll() is not None, "application did not confirm exit via migrated close button")
    assert desktop.proc.returncode == 0
    desktop.assert_clean_shutdown(parent)
    print(f"{scheme}: active window exit confirmed, 0 leftover processes or sockets", flush=True)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--default-editor-only", action="store_true")
    parser.add_argument("--handoff-only", action="store_true")
    parser.add_argument("--preview-only", action="store_true")
    args = parser.parse_args()
    check_x11()
    args.output.mkdir(parents=True, exist_ok=True)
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
                desktop = Desktop(Path(root), scheme, args.output)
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
    with tempfile.TemporaryDirectory() as root:
        desktop = Desktop(Path(root), "light", args.output, fallback=True)
        try:
            default_editor(desktop)
        finally:
            desktop.close()


if __name__ == "__main__":
    main()
