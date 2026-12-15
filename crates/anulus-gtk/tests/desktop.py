#!/usr/bin/env python3
"""Exercise and capture the installed widgets against a local, deterministic CLI."""
import argparse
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
BASE_MOCK = REPO / "crates/anulus-cli/tests/fixtures/mock_engine.py"
DEADLINE = 12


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
        "ts": f"2026-01-01T00:00:{clock:02}Z", "event_id": f"demo-{clock}",
        "host": "fixture", "task_id": task, "job_id": job,
        "event": event_name, "role": role, **fields,
    }


def prepare(root):
    for folder in ("root/runs", "area/prompts", "area/reports", "checkout/a", "checkout/b"):
        (root / folder).mkdir(parents=True)
    mock = root / "mock_engine.py"
    source = BASE_MOCK.read_text()
    source = source.replace(
        'print("MOCK READY", flush=True)',
        r'''with (directory / (os.environ["ANULUS_SESSION_ID"] + ".ready")).open("w") as state:
    json.dump({"proxy": os.environ.get("HTTP_PROXY"), "pid": os.getpid()}, state)
sys.stdout.write("\x1b[?1049h\x1b[2J\x1b[H\x1b[1;36m离线会话已连接\x1b[0m\r\n\r\n")
sys.stdout.write("项目文件  src.rs:4\r\n")
sys.stdout.write("\x1b]8;;" + Path(os.environ["ANULUS_EXECUTION_CWD"], "src.rs").as_uri() + "#L7\x1b\\打开示例文件\x1b]8;;\x1b\\\r\n")
sys.stdout.write("\r\n正在等待输入\r\n")
sys.stdout.flush()''',
    ).replace(
        '    if message == "ECHO TOKEN":',
        r'''    if message == "APPROVAL":
        sys.stdout.write("\r\nAllow tool: shell\r\nCommand: echo review\r\n❯ Approve\r\n  Deny\r\n")
        sys.stdout.flush()
    elif message == "CLEAR":
        sys.stdout.write("\x1b[2J\x1b[H项目文件  src.rs:4\r\n")
        sys.stdout.flush()
    elif message == "MARK":
        (directory / "terminal-input").write_text("MARK")
    elif message == "SIZE":
        (directory / "geometry").write_text(str(os.get_terminal_size(0).columns))
    elif message == "正在等待输入":
        (directory / "clipboard").write_text(message)
    elif message.startswith("[ANULUS OUTCOME]"):
        (directory / "receipt").write_text(message)
    elif message == "ECHO TOKEN":''',
    )
    start = source.index('print(json.dumps({"type": "anulus_observability"')
    end = source.index('if os.environ["ANULUS_ACCESS_MODE"]', start)
    source = source[:start] + """
print(json.dumps({"type": "message_end", "message": {"role": "assistant",
                  "model": sys.argv[2], "usage": {"input": 12, "output": 4}}}), flush=True)
""" + source[start:end] + source[end:]
    mock.write_text(source)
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
        (root / directory / "src.rs").write_text(snippet)
    (root / "root" / "notes.md").write_text("# 离线样例\n")
    (root / "area" / "plan.yaml").write_text(
        "tasks:\n  - id: DEMO\n    title: 并行检查\n"
        "  - id: REVIEW\n    title: 文稿确认\n",
    )
    for task in ("DEMO", "REVIEW"):
        (root / "area/prompts" / f"{task}-v1.md").write_text("# Offline fixture\n")
    stats = [
        event("SAMPLE", "delivered", "delivery", 1, engine="mock", model="sample-v2",
              model_family="sample", profile="general", duration_sec=24,
              usage={"input_tokens": 84210, "output_tokens": 22249, "cost_usd": 0.004}),
        event("SAMPLE", "verify_rework", "verify", 2, role="VERIFY", parent_job_id="delivery",
              engine="mock", model="review-v1", model_family="review", profile="verify_cross",
              reason_code="tech_bug", duration_sec=13),
        event("DOC", "delivered", "doc", 3, engine="mock", model="sample-v1",
              model_family="sample", profile="general", duration_sec=48),
    ]
    (root / "root/runs/fixture.jsonl").write_text("".join(json.dumps(row) + "\n" for row in stats))
    editor = root / "mock-editor.sh"
    editor.write_text('printf "%s" "$2" > "$1"\n')
    config = root / "config.toml"
    config.write_text(f"""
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

[engines.omp]
program = "python3"
tui_args = ["-u", {json.dumps(str(mock))}, {json.dumps(str(root / 'area/reports'))}, "sample-v2"]
default_family = "sample"
[engines.offline]
program = "python3"
tui_args = ["-u", {json.dumps(str(mock))}, {json.dumps(str(root / 'area/reports'))}, "review-v1"]
default_family = "review"

[profiles]
general = [{{engine = "omp"}}]
verify_cross = [{{engine = "offline"}}]

[proxy]
strict_direct = true
default_profile = "loopback"
[proxy.profiles.loopback.env]
HTTP_PROXY = "http://127.0.0.1:9"
[[proxy.rules]]
engines = ["offline"]
profile = "loopback"
""")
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
    (repo / "src.rs").write_text(snippet)
    subprocess.run(["git", "-C", str(repo), "add", "src.rs"], check=True, capture_output=True)
    subprocess.run(
        ["git", "-C", str(repo), "commit", "-m", "initial commit"],
        check=True,
        capture_output=True,
    )
    (root / "root/src.rs").write_text(snippet)
    (root / "origin/src.rs").write_text(snippet)
    (root / "target/src.rs").write_text(snippet)
    (root / "origin/handoffs/2026-12-14-to-target-repro.md").write_text(
        "# 现象报告\n\n跨区复现步骤与观察。\n"
    )
    (root / "target/prompts/FIX-01-v1.md").write_text("# 跨区修复任务书\n")
    mock = root / "mock_engine.py"
    source = BASE_MOCK.read_text()
    source = source.replace(
        'print("MOCK READY", flush=True)',
        r'''with (directory / (os.environ["ANULUS_SESSION_ID"] + ".ready")).open("w") as state:
    json.dump({"role": os.environ["ANULUS_ROLE"], "workspace": os.environ["ANULUS_WORKSPACE"],
               "cwd": os.environ["ANULUS_EXECUTION_CWD"], "pid": os.getpid()}, state)
sys.stdout.write("\x1b[?1049h\x1b[2J\x1b[H\x1b[1;36m跨区离线会话已连接\x1b[0m\r\n\r\n")
sys.stdout.write(f"角色  {os.environ['ANULUS_ROLE']}  工作区  {os.environ['ANULUS_WORKSPACE']}\r\n")
sys.stdout.write("文件  src.rs:2\r\n")
sys.stdout.write("\r\n正在等待指令\r\n")
sys.stdout.flush()''',
    ).replace(
        '    if message == "ECHO TOKEN":',
        r'''    if message == "FG-PING":
        (directory / "fg-alive").write_text(os.environ["ANULUS_SESSION_ID"])
    elif message == "ECHO TOKEN":''',
    )
    mock.write_text(source)
    editor = root / "mock-editor.sh"
    editor.write_text('printf "%s" "$2" > "$1"\n')
    config = root / "config.toml"
    config.write_text(f"""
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

[engines.omp]
program = "python3"
tui_args = ["-u", {json.dumps(str(mock))}, {json.dumps(str(root / 'target/reports'))}, "sample-v2"]
default_family = "sample"

[profiles]
general = [{{engine = "omp"}}]
handoff = [{{engine = "omp"}}]
""")
    return config


def prepare_preview(root):
    for folder in ("root/runs", "area/reports"):
        (root / folder).mkdir(parents=True)
    mock = root / "mock_engine.py"
    source = BASE_MOCK.read_text()
    source = source.replace(
        'print("MOCK READY", flush=True)',
        r'''with (directory / (os.environ["ANULUS_SESSION_ID"] + ".ready")).open("w") as state:
    json.dump({"proxy": os.environ.get("HTTP_PROXY"), "pid": os.getpid()}, state)
sys.stdout.write("\x1b[?1049h\x1b[2J\x1b[H\x1b[1;36m离线预览会话已连接\x1b[0m\r\n\r\n")
sys.stdout.write("文档行号  01-preview.md:9\r\n")
sys.stdout.write("\r\n等待指令\r\n")
sys.stdout.flush()''',
    )
    mock.write_text(source)
    preview_doc = (
        "---\n"
        "title: 预览引擎概览\n"
        "owner: Anulus\n"
        "---\n"
        "\n"
        "# 预览引擎概览\n"
        "\n"
        "- [x] 22 类原生 Mermaid 矢量渲染\n"
        "- [ ] 下一棒接入中栏对话气泡\n"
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
    standalone_mmd = (
        "stateDiagram-v2\n"
        "    [*] --> 阅读预览\n"
        "    阅读预览 --> 源码编辑 : 切换\n"
        "    源码编辑 --> 阅读预览 : 实时渲染\n"
        "    源码编辑 --> [*] : 保存\n"
    )
    (root / "root/notes.md").write_text("# 工作台\n")
    (root / "area/01-preview.md").write_text(preview_doc)
    (root / "area/02-flow.mmd").write_text(standalone_mmd)
    config = root / "config.toml"
    config.write_text(f"""
confirm_before_dispatch = false
[level1]
id = "daily"
path = "root"
[[level2]]
id = "studio"
path = "area"

[engines.omp]
program = "python3"
tui_args = ["-u", {json.dumps(str(mock))}, {json.dumps(str(root / 'area/reports'))}, "sample-v2"]
default_family = "sample"

[profiles]
general = [{{engine = "omp"}}]
""")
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
                self.config.write_text(re.sub(r"^external_editor = .*\n", "", self.config.read_text(), flags=re.M))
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
            stdout=self.log, stderr=subprocess.STDOUT, env=env, cwd=root,
        )
        self.wid = wait(self.window, "desktop window did not map")
        self.pause()

    def window(self):
        result = subprocess.run(
            ["xdotool", "search", "--pid", str(self.proc.pid), "--onlyvisible", "--name", "^Anulus$"],
            check=False, capture_output=True, text=True,
        )
        if result.returncode == 0:
            return result.stdout.split()[0]
        if self.proc.poll() is not None:
            self.log.seek(0)
            raise RuntimeError(self.log.read().decode())
        return None

    @staticmethod
    def pause():
        time.sleep(0.38)

    def click(self, x, y):
        command("xdotool", "mousemove", "--window", self.wid, str(x), str(y), "click", "1")
        self.pause()

    def drag(self, x, y, to):
        command("xdotool", "mousemove", "--window", self.wid, str(x), str(y),
                "mousedown", "1", "sleep", "0.15", "mousemove", "--window", self.wid,
                str(to), str(y), "sleep", "0.15", "mouseup", "1")
        self.pause()

    def key(self, *keys):
        command("xdotool", "key", "--clearmodifiers", *keys)
        self.pause()

    def type(self, value, submit=False):
        command("xdotool", "type", "--clearmodifiers", value)
        if submit:
            self.key("Return")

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
            return command("magick", shot.name, "-crop", f"1x1+{x}+{y}", "+repage", "-format", "%[pixel:p{0,0}]", "info:")

    def creds(self, role=None, session=None):
        for path in sorted(self.reports.glob("*.cred")):
            try:
                info = json.loads(path.read_text())
            except ValueError:
                continue
            if role and info["ANULUS_ROLE"] != role or session and info["ANULUS_SESSION_ID"] != session:
                continue
            yield info

    def ready(self, info):
        path = self.reports / (info["ANULUS_SESSION_ID"] + ".ready")
        try:
            return json.loads(path.read_text())
        except (OSError, ValueError):
            return None

    def rpc(self, identity, tool, **args):
        assert Path(identity["ANULUS_BUS_ADDR"].removeprefix("unix://")).is_socket()
        request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
                   "params": {"name": f"anulus_{tool}", "arguments": args}}
        result = subprocess.run(
            [self.cli, "mcp"], env=identity, input=json.dumps(request) + "\n",
            capture_output=True, check=True, text=True, timeout=6,
        )
        return json.loads(json.loads(result.stdout)["result"]["content"][0]["text"])

    def dispatch(self, parent, name):
        result = self.rpc(
            parent, "dispatch", role="L3", task_id="DEMO", brief_version="v1",
            tier="strict", execution_cwd=str(self.root / "checkout" / name), auto_verify=False,
            notify_mode="each", batch_id="sample-batch", report_path=f"reports/DEMO-{name}.md",
        )
        assert result["ok"] and result["status"] == "awaiting_approval", result
        return result

    def close(self):
        if self.proc.poll() is None:
            self.proc.terminate()
            self.proc.wait(timeout=8)
            for state in self.reports.glob("*.ready"):
                pid = json.loads(state.read_text())["pid"]
                cmdline = Path(f"/proc/{pid}/cmdline")
                try:
                    if os.fsencode(self.root / "mock_engine.py") in cmdline.read_bytes().split(b"\0"):
                        os.kill(pid, signal.SIGKILL)
                except (FileNotFoundError, ProcessLookupError):
                    pass
        self.log.seek(0)
        details = self.log.read().decode()
        if details:
            print(details, end="")
        self.log.close()


def install_default_editor(root):
    desktop_files = Path(os.environ["XDG_DATA_HOME"]) / "applications"
    desktop_files.mkdir(exist_ok=True)
    desktop = desktop_files / "anulus-test-editor.desktop"
    desktop.write_text(
        "[Desktop Entry]\nType=Application\nName=Offline editor\n"
        f'Exec=sh "{root / "mock-editor.sh"}" "{root / "fallback-argv"}" %f\n'
        "NoDisplay=true\nMimeType=text/plain;text/x-rust;application/octet-stream;\n",
    )
    associations = "".join(f"{mime}={desktop.name};\n" for mime in (
        "text/plain", "text/x-rust", "application/octet-stream",
    ))
    (Path(os.environ["XDG_CONFIG_HOME"]) / "mimeapps.list").write_text(
        f"[Default Applications]\n{associations}[Added Associations]\n{associations}",
    )


def default_editor(desktop):
    desktop.click(1020, 155)
    desktop.click(1130, 26)
    target = desktop.root / "fallback-argv"
    wait(lambda: target.exists() and target.read_text() == str(desktop.root / "root/src.rs"),
         "desktop default file launcher did not invoke the isolated MIME handler")
    # Collapse right sidebar and verify migrated close button exits cleanly.
    desktop.click(1162, 26)
    desktop.click(1251, 26)
    wait(lambda: desktop.proc.poll() is not None, "application with no active sessions did not exit via migrated close button")
    assert desktop.proc.returncode == 0
    print("default editor: local MIME handler received exact source path and migrated close exited", flush=True)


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


def assert_compact_preview_bands(path, scheme):
    # Verify widened right preview pane (x=810..1250) has no tall vertical blank-void bloat.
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


def run_preview(desktop, scheme):
    click, key = desktop.click, desktop.key
    # Open L2 studio session (in prepare_preview, daily is L1 and studio is L2 at y=192).
    parent = open_named_l2(desktop, 250, 192, "preview-l2", "studio")
    md_path = desktop.root / "area/01-preview.md"
    original_md = md_path.read_text()

    # Widen right pane to ~486px for comfortable document reading & diagram visibility.
    desktop.drag(934, 420, 794)
    # Click 01-preview.md in file tree (first file entry below HeaderBar + list padding, after reports/ dir).
    click(920, 112)
    time.sleep(0.9)
    preview_shot = desktop.capture(f"preview-{scheme}.png")
    assert_compact_preview_bands(preview_shot, scheme)

    # Scroll down to also verify bottom Mermaid diagram renders cleanly.
    command("xdotool", "mousemove", "--window", desktop.wid, "1040", "450", "click", "5", "click", "5", "click", "5")
    desktop.pause()
    desktop.capture(f"preview-scroll-{scheme}.png")
    command("xdotool", "mousemove", "--window", desktop.wid, "1040", "450", "click", "4", "click", "4", "click", "4")
    desktop.pause()

    # Toggle Preview -> Source via mode_toggle button (immediately left of Save at x=1096).
    click(1066, 26)
    click(980, 140)
    key("ctrl+Home")
    desktop.type("# LIVE_EDIT_HEADING", submit=True)
    assert md_path.read_text() == original_md, "unsaved edit unexpectedly wrote to disk"

    # Toggle Source -> Preview: live in-memory buffer renders & dirty indicator persists.
    click(1066, 26)
    time.sleep(0.7)
    edited_shot = desktop.capture(f"preview-dirty-{scheme}.png")
    assert preview_shot.read_bytes() != edited_shot.read_bytes(), "preview did not update from dirty in-memory buffer"
    assert_compact_preview_bands(edited_shot, scheme)

    # Save directly from Preview mode via Ctrl+S, proving dirty state was preserved across toggle.
    key("ctrl+s")
    wait(
        lambda: "LIVE_EDIT_HEADING" in md_path.read_text(),
        "Ctrl+S from preview mode did not persist the dirty markdown buffer",
    )

    # Return to file tree (back button at start of widened right pane HeaderBar); must not prompt discard.
    click(814, 26)
    desktop.pause()

    # Open standalone 02-flow.mmd -> defaults to vector Mermaid preview.
    click(920, 148)
    time.sleep(0.8)
    desktop.capture(f"preview-mmd-{scheme}.png")
    click(814, 26)
    desktop.pause()

    # Restore clean fixture before testing .md:L line link straight to Source mode.
    md_path.write_text(original_md)
    click(395, 116)
    desktop.type("LINE_JUMP ", submit=False)
    key("ctrl+s")
    wait(
        lambda: "LINE_JUMP " in md_path.read_text().splitlines()[8],
        "clicking 01-preview.md:9 did not jump straight to source line 9 and save",
    )

    # Clean exit with active session confirmation.
    click(1252, 26)
    click(705, 452)
    wait(lambda: desktop.proc.poll() is not None, "preview window did not confirm exit")
    assert desktop.proc.returncode == 0
    socket = Path(parent["ANULUS_BUS_ADDR"].removeprefix("unix://"))
    assert not socket.exists() and not socket.parent.exists()
    for state in desktop.reports.glob("*.ready"):
        pid = json.loads(state.read_text())["pid"]
        assert not Path(f"/proc/{pid}").exists(), pid
    print(f"{scheme}: markdown default preview, dirty toggle round-trip, standalone .mmd preview and .md:L source jump", flush=True)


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
    return info


def run_handoff(desktop, scheme):
    click = desktop.click
    origin = open_named_l2(desktop, 250, 192, "origin-l2", "origin")
    # After origin-l2 opens under origin, target's '+' button shifts down to y=278.
    target_fg = open_named_l2(desktop, 250, 278, "target-fg", "target")

    # 1. Pending handoff confirmation: reject first, then approve second.
    declined = desktop.rpc(
        origin, "handoff", target_workspace="target",
        handoff_path="handoffs/2026-12-14-to-target-repro.md",
        kind="bug_report", summary="first attempt",
    )
    assert declined["ok"] and declined["status"] == "awaiting_approval", declined
    desktop.pause()
    click(104, 112)  # Deny button on the pending handoff card.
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
    click(49, 112)  # Allow button on the pending handoff card.
    handoff = wait(lambda: next(desktop.creds("L2_HANDOFF"), None), "L2_HANDOFF did not start")
    wait(lambda: desktop.ready(handoff), "L2_HANDOFF did not become ready")

    # 2. Target foreground L2_INTERACTIVE remains selected and uninterrupted.
    click(580, 330)
    desktop.type("FG-PING", submit=True)
    wait(
        lambda: (desktop.reports / "fg-alive").exists()
        and (desktop.reports / "fg-alive").read_text() == target_fg["ANULUS_SESSION_ID"],
        "target foreground L2_INTERACTIVE was interrupted by L2_HANDOFF",
    )

    # 3. L2_HANDOFF dispatches a write L3 into target/repo (auto sibling worktree).
    l3 = desktop.rpc(
        handoff, "dispatch", role="L3", task_id="FIX-01", brief_version="v1",
        tier="standard", execution_cwd=str(desktop.root / "target-repo"),
        access_mode="write", auto_verify=False,
    )
    assert l3["ok"] and l3["status"] == "awaiting_approval", l3
    desktop.pause()
    click(49, 112)  # Allow L3 dispatch.
    l3_cred = wait(lambda: next(desktop.creds("L3"), None), "handoff child L3 did not start")
    l3_ready = wait(lambda: desktop.ready(l3_cred), "handoff child L3 did not become ready")
    assert "target-repo-handoff-" in l3_ready["cwd"], l3_ready

    # 4. Click the outbound handoff shortcut row under origin -> switches to L2_HANDOFF (target cwd).
    desktop.pause()
    click(110, 280)
    desktop.pause()
    click(1020, 140)  # Open src.rs in right pane (follows L2_HANDOFF cwd = target).
    click(1130, 26)   # External open verifies right pane cwd is target.
    ext = desktop.root / "external-argv"
    wait(lambda: ext.exists() and ext.read_text() == str(desktop.root / "target/src.rs"),
         "clicking handoff shortcut did not switch to L2_HANDOFF in target")
    ext.unlink()
    desktop.capture(f"handoff-{scheme}.png")

    # 5. Click top '返回上级' button -> jumps directly back to origin L2_INTERACTIVE.
    click(832, 26)
    desktop.pause()
    click(1020, 140)
    click(1130, 26)
    wait(lambda: ext.exists() and ext.read_text() == str(desktop.root / "origin/src.rs"),
         "ReturnBtn from L2_HANDOFF did not jump back to origin L2_INTERACTIVE")

    # Clean exit with active sessions confirmation.
    click(1252, 26)
    click(705, 452)
    wait(lambda: desktop.proc.poll() is not None, "handoff window did not confirm exit")
    assert desktop.proc.returncode == 0
    socket = Path(origin["ANULUS_BUS_ADDR"].removeprefix("unix://"))
    assert not socket.exists() and not socket.parent.exists()
    for state in desktop.reports.glob("*.ready"):
        pid = json.loads(state.read_text())["pid"]
        assert not Path(f"/proc/{pid}").exists(), pid
    print(f"{scheme}: handoff confirmation, target fg preserved, shortcut jump and return to parent", flush=True)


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
    child = wait(lambda: next((info for info in desktop.creds(role)
                              if info["ANULUS_SESSION_ID"] not in before), None), "override session did not open")
    result = wait(lambda: desktop.ready(child), "override session did not become ready")
    assert result["proxy"] == expected, result
    if label:
        status = desktop.rpc(child, "status")
        matched = [row for row in status["sessions"] if row["session_id"] == child["ANULUS_SESSION_ID"]]
        assert matched and matched[0]["label"] == label, matched


def run(desktop, scheme):
    # Coordinates refer to the 1280 × 800 private X11 client area with the pinned theme.
    click, key = desktop.click, desktop.key
    if scheme == "light":
        desktop.capture("welcome-light.png")
    click(250, 252)
    click(640, 326)
    desktop.type("custom-l2")
    if scheme == "light":
        desktop.capture("new-session.png")
    click(835, 228)
    parent = wait(lambda: next(desktop.creds("L2_INTERACTIVE"), None), "session did not open")
    process = wait(lambda: desktop.ready(parent), "session did not become ready")
    assert process["proxy"] is None
    status = desktop.rpc(parent, "status")
    matched = [row for row in status["sessions"] if row["session_id"] == parent["ANULUS_SESSION_ID"]]
    assert matched and matched[0]["label"] == "custom-l2", matched
    source = desktop.root / "area/src.rs"
    original = source.read_text()

    click(395, 116)
    desktop.type("// regex ", submit=False)
    key("ctrl+s")
    wait(lambda: source.read_text().splitlines()[3].startswith("// regex pub fn"), "regex did not move editor to line 4 or save")
    click(330, 138)
    desktop.type("// osc ", submit=False)
    key("ctrl+s")
    wait(lambda: source.read_text().splitlines()[6].startswith("    title") is False, "OSC did not save at line 7")
    assert source.read_text().splitlines()[6].startswith("// osc     title")
    click(1130, 26)
    target = desktop.root / "external-argv"
    wait(lambda: target.exists() and target.read_text() == str(source), "external editor argv differed")
    print(f"{scheme}: regex line 4, OSC 8 line 7, Ctrl+S, external editor argv", flush=True)

    source.write_text(original.replace("load_note", "read_note"))
    time.sleep(1.0)
    click(330, 138)
    desktop.type("// local ", submit=False)
    external = original.replace("load_note", "open_note")
    source.write_text(external)
    time.sleep(1.0)
    key("ctrl+s")
    assert source.read_text() == external
    if scheme == "light":
        desktop.capture("file-conflict.png")
    else:
        desktop.capture(f"test-conflict-{scheme}.png")
    click(1078, 125)
    click(1096, 26)
    wait(lambda: "read_note" in source.read_text() and "// local" in source.read_text(),
         "keeping and then saving the edit did not preserve the refreshed baseline")
    source.write_text(original)
    time.sleep(1.0)
    print(f"{scheme}: external refresh, non-destructive conflict, keep and save", flush=True)

    desktop.drag(293, 190, 382)
    key("ctrl+shift+c")
    key("ctrl+shift+v")
    key("Return")
    wait(lambda: (desktop.reports / "clipboard").exists(), "Ctrl+Shift+C/V did not return selected text")

    click(580, 330)
    desktop.type("MARK", submit=True)
    wait(lambda: (desktop.reports / "terminal-input").exists(), "VTE did not write input")
    geometry = desktop.reports / "geometry"
    desktop.type("SIZE", submit=True)
    cols = int(wait(lambda: geometry.exists() and geometry.read_text(), "PTY grid did not sync"))
    geometry.unlink()
    key("ctrl+equal")
    desktop.type("SIZE", submit=True)
    smaller = int(wait(lambda: geometry.exists() and geometry.read_text(), "zoom did not resize PTY"))
    assert smaller < cols, (cols, smaller)
    geometry.unlink()
    key("ctrl+minus")
    desktop.type("SIZE", submit=True)
    assert int(wait(lambda: geometry.exists() and geometry.read_text(), "smaller font did not resize PTY")) == cols
    geometry.unlink()
    key("ctrl+equal")
    key("ctrl+0")
    desktop.type("SIZE", submit=True)
    assert int(wait(lambda: geometry.exists() and geometry.read_text(), "reset did not resize PTY")) == cols

    # Verify collapsing and restoring left/right sidebars migrates expand toggles and window controls cleanly.
    sidebar_bg = desktop.pixel(50, 500)
    view_bg = desktop.pixel(640, 500)
    assert sidebar_bg != view_bg, (sidebar_bg, view_bg)
    assert desktop.pixel(942, 40) == sidebar_bg, "right headerbar not in sidebar color"
    click(30, 26)
    assert desktop.pixel(50, 500) == view_bg, "left sidebar did not collapse"
    click(1162, 26)
    assert desktop.pixel(942, 40) == view_bg, "right sidebar did not collapse"
    if scheme == "light":
        desktop.capture("collapsed-sidebars-light.png")
    click(30, 26)
    assert desktop.pixel(50, 500) == sidebar_bg, "left sidebar did not restore from middle expand toggle"
    click(1162, 26)
    assert desktop.pixel(942, 40) == sidebar_bg, "right sidebar did not restore from middle expand toggle"

    desktop.drag(274, 610, 306)
    desktop.drag(934, 610, 908)
    desktop.capture(f"test-resize-{scheme}.png")
    desktop.drag(306, 610, 274)
    desktop.drag(908, 610, 934)
    print(f"{scheme}: GTK input, zoom grid {cols} → {smaller} → {cols}, pane controls and collapse migration", flush=True)

    first = desktop.dispatch(parent, "a")
    second = desktop.dispatch(parent, "b")
    desktop.pause()
    click(49, 112)
    click(49, 112)
    a = wait(lambda: next(desktop.creds(session=first["session_id"]), None), "first dispatch not approved")
    b = wait(lambda: next(desktop.creds(session=second["session_id"]), None), "second dispatch not approved")
    wait(lambda: desktop.ready(a) and desktop.ready(b), "dispatched sessions did not start")
    desktop.capture(f"test-dispatch-{scheme}.png")

    # Finish one member from the real CLI while the selected parent awaits approval.
    click(590, 330)
    desktop.type("APPROVAL", submit=True)
    wait(lambda: any(row["pty"]["awaiting_approval"] for row in desktop.rpc(parent, "status")["sessions"]
                     if row["session_id"] == parent["ANULUS_SESSION_ID"]), "approval signal absent")
    report = desktop.root / "area/reports/DEMO-a.md"
    report.write_text("# Offline result\n")
    result = desktop.rpc(a, "report_outcome", job_id=first["job_id"], status="delivered", reason_code="ok",
                         report_path=str(report), artifact_version="fixture-1", summary="one member completed")
    assert result["ok"], result
    wait(lambda: desktop.rpc(parent, "status")["batches"][0]["complete"] == 1, "batch never reached 1/2")
    desktop.pause()
    click(65, 326)
    desktop.capture(f"test-batch-{scheme}.png")

    click(110, 360)
    click(1020, 74)
    click(1130, 26)
    wait(lambda: target.exists() and target.read_text().startswith(str(desktop.root / "checkout")),
         "child shortcut did not switch the source workspace")
    click(746, 26)
    click(395, 166)
    desktop.capture(f"main-{scheme}.png")
    print(f"{scheme}: L2 ⇄ L3 stack navigation", flush=True)
    if scheme == "light":
        click(45, 775)
        desktop.capture("settings.png")
        click(894, 248)
        click(894, 304)
        click(894, 418)
        click(915, 144)
        wait(lambda: not tomllib.loads(desktop.config.read_text())["confirm_before_dispatch"], "settings not saved")
        settings = tomllib.loads(desktop.config.read_text())
        assert settings["approval"]["indicator"] is False, settings["approval"]
        assert settings["proxy"]["strict_direct"] is False
        print("light: dispatch confirmation, approval indicator and direct mode saved atomically", flush=True)
        click(118, 775)
        desktop.capture("stats.png")
        click(985, 454)
        desktop.capture("test-family-light.png")
        for x, suffix in [(786, "json"), (850, "csv"), (930, "md")]:
            click(x, 114)
            destination = desktop.root / f"report.{suffix}"
            key("ctrl+a")
            desktop.type(str(destination))
            key("Return")
            wait(lambda: destination.exists() and destination.stat().st_size > 0, f"{suffix} was not exported")
        data = json.loads((desktop.root / "report.json").read_text())
        assert data["l3_attributed_quality"][0]["tech_bug"] == 1
        assert len(list(csv.reader((desktop.root / "report.csv").open()))) > 4
        assert "sample-v2" in (desktop.root / "report.md").read_text()
        print("light: statistics family drill-down and JSON, CSV, Markdown exports", flush=True)
        key("Escape")
        click(630, 460)
        desktop.type("CLEAR", submit=True)
        click(824, 26)
        wait(lambda: (desktop.reports / "receipt").exists(), "manual inbox delivery did not reach the parent PTY")
        print("light: deferred receipt delivered to the original session", flush=True)
        launch_override(desktop, "L1", force=1, engine=0, expected="http://127.0.0.1:9", label="proxy-on")
        launch_override(desktop, "L1", force=2, engine=1, expected=None, label="proxy-off")
        print("light: follow rules, force proxy on, force proxy off", flush=True)
        hot = desktop.rpc(parent, "dispatch", role="L3", task_id="REVIEW", brief_version="v1",
                          tier="strict", execution_cwd=str(desktop.root / "checkout/a"), auto_verify=False)
        assert hot["ok"] and hot["status"] == "running", hot
        print("light: existing host applied dispatch confirmation change without restart", flush=True)
    click(1252, 26)
    desktop.capture(f"test-close-{scheme}.png")
    click(573, 452)
    assert desktop.proc.poll() is None
    # Collapse right sidebar and confirm migrated close button also triggers active-session protection.
    click(1162, 26)
    click(1251, 26)
    click(705, 452)
    wait(lambda: desktop.proc.poll() is not None, "application did not confirm exit via migrated close button")
    assert desktop.proc.returncode == 0
    socket = Path(parent["ANULUS_BUS_ADDR"].removeprefix("unix://"))
    assert not socket.exists() and not socket.parent.exists()
    for state in desktop.reports.glob("*.ready"):
        pid = json.loads(state.read_text())["pid"]
        assert not Path(f"/proc/{pid}").exists(), pid
    print(f"{scheme}: parallel batch 1/2, approval, active window exit, no process or socket", flush=True)


if __name__ == "__main__":
    main()
