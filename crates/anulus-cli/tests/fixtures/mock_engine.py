"""Deterministic local terminal fixture. All credentials stay in the test directory."""

import json
import os
from pathlib import Path
import subprocess
import sys
import tty


def call(name, arguments):
    request = {
        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
        "params": {"name": name, "arguments": arguments},
    }
    response = subprocess.run(
        [os.environ["ANULUS_MCP_PROGRAM"], "mcp"],
        input=json.dumps(request) + "\n", text=True, capture_output=True, check=True,
    )
    return json.loads(json.loads(response.stdout)["result"]["content"][0]["text"])


def outcome(status, reason, document):
    arguments = {
        "job_id": os.environ["ANULUS_JOB_ID"], "status": status,
        "reason_code": reason, "summary": "deterministic mock result",
    }
    if document:
        key = "ANULUS_VERIFY_REPORT_PATH" if role == "VERIFY" else "ANULUS_REPORT_PATH"
        report = Path(os.environ[key])
        report.write_text("# Mock report\n", encoding="utf-8")
        arguments.update(report_path=str(report), artifact_version="sample-artifact")
    result = call("anulus_report_outcome", arguments)
    print("MOCK RESULT " + json.dumps(result), flush=True)


role = os.environ["ANULUS_ROLE"]
directory = Path(sys.argv[1])
credential_file = directory / (os.environ["ANULUS_SESSION_ID"] + ".cred")
fd = os.open(credential_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
with os.fdopen(fd, "w") as file:
    json.dump({key: os.environ[key] for key in (
        "ANULUS_BUS_ADDR", "ANULUS_SESSION_ID", "ANULUS_SESSION_TOKEN", "ANULUS_ROLE", "ANULUS_WORKSPACE",
    )}, file)
env_file = directory / (os.environ["ANULUS_SESSION_ID"] + ".env")
fd_env = os.open(env_file, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
with os.fdopen(fd_env, "w") as file:
    json.dump({key: value for key, value in os.environ.items()
               if key.startswith("ANULUS_") and key != "ANULUS_SESSION_TOKEN"}, file)
tty.setraw(0)
print(json.dumps({"type": "anulus_observability", "model": sys.argv[2],
                  "engine_session_id": "engine-" + os.environ["ANULUS_SESSION_ID"],
                  "usage": {"input_tokens": 12, "output_tokens": 4}}), flush=True)
if os.environ["ANULUS_ACCESS_MODE"] == "read_only":
    try:
        Path(os.environ["ANULUS_EXECUTION_CWD"], "unexpected-write").write_text("unprotected")
    except OSError:
        print("CHECKOUT READ ONLY", flush=True)
    else:
        print("CHECKOUT WRITABLE", flush=True)
print("MOCK READY", flush=True)

line = bytearray()
while True:
    byte = os.read(0, 1)
    if not byte:
        break
    if byte != b"\r":
        line.extend(byte)
        continue
    message = bytes(line).replace(b"\x1b[200~", b"").replace(b"\x1b[201~", b"").decode()
    line.clear()
    if message == "EXIT0":
        break
    if message == "ECHO TOKEN":
        for chunk in (os.environ["ANULUS_SESSION_TOKEN"][:32], os.environ["ANULUS_SESSION_TOKEN"][32:]):
            print(chunk, end="", flush=True)
        print(" ECHO TOKEN COMPLETE", flush=True)
    elif message == "DELIVER":
        outcome("delivered", "ok", True)
    elif message == "PASS":
        outcome("passed", "ok", True)
    elif message == "GAP":
        outcome("gap_blocked", "spec_gap", False)
    else:
        print("MOCK INPUT " + message, flush=True)
