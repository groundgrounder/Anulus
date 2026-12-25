#!/bin/zsh
# SPDX-License-Identifier: AGPL-3.0-only
set -euo pipefail

caller_pwd="$PWD"
repo_root="${0:A:h:h}"

app_arg=""
duration_sec=10

usage() {
  cat >&2 <<'EOF'
Usage: smoke-macos-app.sh [--app <path-to-Anulus.app>] [--duration <seconds>=10]
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --app)
      if [[ $# -lt 2 ]]; then
        usage
        exit 2
      fi
      app_arg="$2"
      shift 2
      ;;
    --app=*)
      app_arg="${1#--app=}"
      shift
      ;;
    --duration)
      if [[ $# -lt 2 ]]; then
        usage
        exit 2
      fi
      duration_sec="$2"
      shift 2
      ;;
    --duration=*)
      duration_sec="${1#--duration=}"
      shift
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage
      exit 2
      ;;
  esac
done

if ! [[ "$duration_sec" =~ ^[0-9]+$ ]] || (( duration_sec < 10 )); then
  echo "Smoke duration must be an integer >= 10 seconds (got: $duration_sec)" >&2
  exit 2
fi

cd "$repo_root"

base_tmp="${TMPDIR:-/tmp}"
base_tmp="${base_tmp%/}"
# macOS sockaddr_un.sun_path is limited to 104 bytes; keep the smoke scratch path short
# so the host's Unix bus socket inside the isolated TMPDIR always fits below SUN_LEN.
if (( ${#base_tmp} > 35 )); then
  base_tmp="/tmp"
fi
scratch="$(mktemp -d "${base_tmp}/anl-smk.XXXXXX")"
trap 'rm -rf -- "$scratch"' EXIT

if [[ -n "$app_arg" ]]; then
  case "$app_arg" in
    /*) app_path="$app_arg" ;;
    *) app_path="$caller_pwd/$app_arg" ;;
  esac
  app_path="${app_path:A}"
  if [[ ! -d "$app_path" || "$app_path" != *.app ]]; then
    echo "Expected an existing .app bundle: $app_path" >&2
    exit 2
  fi
else
  app_path="$scratch/Anulus.app"
  ./tools/build-macos-app.sh --release --output "$app_path"
fi

# 1. Static Release cleanliness and code-signature gates.
codesign --verify --deep --strict "$app_path"

main_bin="$app_path/Contents/MacOS/Anulus"
helper_bin="$app_path/Contents/Helpers/anulus"
res_dir="$app_path/Contents/Resources"

test -x "$main_bin"
test -x "$helper_bin"
"$helper_bin" --help >/dev/null

python3 -B - "$main_bin" "$res_dir" <<'PYTHON'
from pathlib import Path
import subprocess
import sys

binary = Path(sys.argv[1])
res_dir = Path(sys.argv[2])

otool_out = subprocess.check_output(["otool", "-L", str(binary)], text=True)
if "ScreenCaptureKit" in otool_out:
    raise SystemExit("FAIL: Release binary links ScreenCaptureKit")

strings_out = subprocess.check_output(["strings", str(binary)], text=True, errors="ignore")
for forbidden in ("--snapshot", "--inspect-scene", "SnapshotRunner"):
    if forbidden in strings_out:
        raise SystemExit(f"FAIL: Release binary contains forbidden debug marker: {forbidden}")

if (res_dir / "DebugShowcase.json").exists():
    raise SystemExit("FAIL: Release bundle contains DebugShowcase.json")

for lang in ("en.lproj", "zh-Hans.lproj"):
    loc_file = res_dir / lang / "Localizable.strings"
    if not loc_file.is_file():
        raise SystemExit(f"FAIL: Missing compiled localization file: {loc_file}")
    converted = subprocess.check_output(
        ["plutil", "-convert", "json", "-o", "-", str(loc_file)],
        text=True,
    )
    if "showcase." in converted:
        raise SystemExit(f"FAIL: Release localization contains showcase.* keys: {loc_file}")

print("PASS: static Release bundle hygiene verified (codesign, 0 ScreenCaptureKit, 0 debug markers, 0 showcase.*)")
PYTHON

# 2. Background cold-launch smoke tests (>= 10 s each, strictly isolated, zero focus theft).
real_crash_reports="$HOME/Library/Logs/DiagnosticReports"

python3 -B - "$main_bin" "$helper_bin" "$scratch" "$real_crash_reports" "$duration_sec" <<'PYTHON'
import os
from pathlib import Path
import re
import signal
import subprocess
import sys
import time

main_bin, helper_bin, scratch_raw, real_crash_reports, duration_raw = sys.argv[1:]
scratch = Path(scratch_raw)
duration = float(duration_raw)

BAD_LOG_PATTERNS = [
    ("NSException", re.compile(r"NSException|Uncaught exception|Terminating app due to uncaught exception")),
    ("layoutSubtreeIfNeeded", re.compile(r"layoutSubtreeIfNeeded|NSDisplayCycle|Layout still needs update")),
    ("ambiguous constraint", re.compile(r"ambiguous", re.IGNORECASE)),
]


def crash_reports(case_home: Path) -> set[Path]:
    dirs = [
        Path(real_crash_reports),
        case_home / "Library/Logs/DiagnosticReports",
        Path("/Library/Logs/DiagnosticReports"),
    ]
    found: set[Path] = set()
    for folder in dirs:
        if folder.is_dir():
            found.update(folder.glob("Anulus*.ips"))
    return found


def sample_cpu(pid: int) -> float | None:
    res = subprocess.run(
        ["ps", "-p", str(pid), "-o", "%cpu="],
        text=True,
        capture_output=True,
        check=False,
    )
    if res.returncode != 0:
        return None
    raw = res.stdout.strip()
    if not raw:
        return None
    try:
        return float(raw)
    except ValueError:
        return None


def run_scenario(name: str, with_valid_config: bool) -> None:
    case_dir = scratch / ("w" if with_valid_config else "f")
    case_home = case_dir / "h"
    case_tmp = case_dir / "t"
    case_data = case_dir / "d"
    case_xdg = case_home / ".config"
    for folder in (case_home, case_tmp, case_data, case_xdg):
        folder.mkdir(parents=True, exist_ok=True)

    argv = [main_bin]
    if with_valid_config:
        workspace = case_dir / "workspace"
        workspace.mkdir(parents=True, exist_ok=True)
        cfg = case_dir / "config.toml"
        cfg.write_text('[level1]\nid = "smoke"\npath = "workspace"\n', encoding="utf-8")
        subprocess.run([helper_bin, "check-config", str(cfg)], cwd=case_dir, check=True)
        argv.extend(["--config", str(cfg)])

    env = os.environ.copy()
    for key in (
        "ANULUS_CONFIG",
        "ANULUS_CLI",
        "ANULUS_SKILLS",
        "ANULUS_INSPECT_FOREGROUND",
        "ANULUS_INSPECT_BACKGROUND",
        "XCTestConfigurationFilePath",
    ):
        env.pop(key, None)
    env["HOME"] = str(case_home)
    env["TMPDIR"] = str(case_tmp)
    env["XDG_CONFIG_HOME"] = str(case_xdg)
    env["ANULUS_DATA_DIR"] = str(case_data)
    env["ANULUS_TEST_BACKGROUND"] = "1"

    before_ips = crash_reports(case_home)
    log_path = case_dir / "startup.log"

    cpu_samples: list[float] = []
    bus_socket_observed = False
    start = time.monotonic()
    sample_start = max(duration - 3.0, 7.0)
    next_sample_at = sample_start

    with log_path.open("wb") as log_stream, subprocess.Popen(
        argv,
        cwd=case_dir,
        env=env,
        stdout=log_stream,
        stderr=subprocess.STDOUT,
    ) as proc:
        try:
            while True:
                elapsed = time.monotonic() - start
                status = proc.poll()
                if status is not None:
                    raise SystemExit(
                        f"FAIL [{name}]: Anulus exited early after {elapsed:.2f}s with status {status}"
                    )
                if with_valid_config and not bus_socket_observed:
                    if any(case_tmp.glob("anulus-bus-*/bus.sock")):
                        bus_socket_observed = True
                if elapsed >= next_sample_at:
                    cpu = sample_cpu(proc.pid)
                    if cpu is not None:
                        cpu_samples.append(cpu)
                    next_sample_at += 1.0
                if elapsed >= duration:
                    break
                time.sleep(min(0.25, duration - elapsed))

            if len(cpu_samples) < 2:
                cpu = sample_cpu(proc.pid)
                if cpu is not None:
                    cpu_samples.append(cpu)

            uptime = time.monotonic() - start
            proc.terminate()
            try:
                exit_status = proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait(timeout=5)
                raise SystemExit(f"FAIL [{name}]: Anulus did not exit within 10s after SIGTERM")

            if exit_status not in (0, -signal.SIGTERM):
                raise SystemExit(
                    f"FAIL [{name}]: unexpected exit status {exit_status} after SIGTERM"
                )
        except BaseException:
            if proc.poll() is None:
                proc.kill()
                proc.wait(timeout=5)
            raise

    time.sleep(1.0)
    new_ips = sorted(crash_reports(case_home) - before_ips)
    log_text = log_path.read_text(encoding="utf-8", errors="replace")

    if new_ips:
        raise SystemExit(f"FAIL [{name}]: new Anulus crash reports: {new_ips}")

    for label, pattern in BAD_LOG_PATTERNS:
        match = pattern.search(log_text)
        if match:
            raise SystemExit(
                f"FAIL [{name}]: detected '{label}' in output:\n{log_text}"
            )

    if not cpu_samples:
        raise SystemExit(f"FAIL [{name}]: failed to collect steady-state CPU samples")
    mean_cpu = sum(cpu_samples) / len(cpu_samples)
    max_cpu = max(cpu_samples)
    if mean_cpu >= 5.0:
        raise SystemExit(
            f"FAIL [{name}]: steady-state idle CPU did not converge (< 5.0%): "
            f"mean={mean_cpu:.2f}%, samples={cpu_samples}"
        )

    if with_valid_config and not bus_socket_observed:
        raise SystemExit(
            f"FAIL [{name}]: host IPC bus socket never appeared under {case_tmp}/anulus-bus-*/bus.sock"
        )

    print(
        f"PASS [{name}]: uptime={uptime:.2f}s, exit={exit_status}, "
        f"idle_cpu_samples={cpu_samples} (mean={mean_cpu:.2f}%, max={max_cpu:.2f}%), "
        f"bus_socket={bus_socket_observed if with_valid_config else 'n/a'}, "
        f"log_bytes={len(log_text.encode('utf-8'))}, new_ips=0"
    )


run_scenario("first-launch-missing-config", with_valid_config=False)
run_scenario("valid-workspace", with_valid_config=True)
PYTHON
