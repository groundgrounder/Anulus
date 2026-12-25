#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Check the workflow contract and run the packagers' no-build checks."""

import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
WORKFLOWS = ROOT / ".github/workflows"
EVENTS = {
    "ci.yml": {"pull_request", "push", "workflow_dispatch"},
    "linux-packages.yml": {"pull_request", "push", "workflow_dispatch", "workflow_call"},
    "release.yml": {"push", "workflow_dispatch"},
}
PUBLISH_IF = "github.event_name == 'push' && startsWith(github.ref, 'refs/tags/v')"
PACKAGE_VERSION = "1.2.3"
SHELLS = {
    "build-linux.sh": "bash",
    "package-linux.sh": "bash",
    "build-macos-app.sh": "zsh",
    "package-cli.sh": "zsh",
    "package-dmg.sh": "zsh",
}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def run(*args, expected=0):
    result = subprocess.run(
        args, cwd=ROOT, text=True, capture_output=True, check=False
    )
    require(
        result.returncode == expected,
        f"{' '.join(args)} returned {result.returncode}, expected {expected}\n"
        f"{result.stdout}{result.stderr}",
    )
    return result.stdout


def read_workflows():
    # Psych ships with Ruby on macOS and is available from Debian's ruby package.
    # Inspect mapping keys before decoding because YAML loaders can drop duplicates.
    decoder = """
def check(node)
  if node.is_a?(Psych::Nodes::Mapping)
    keys = node.children.each_slice(2).map do |key, _|
      abort "expected a scalar mapping key at line #{key.start_line + 1}" unless key.is_a?(Psych::Nodes::Scalar)
      key.value
    end
    abort "duplicate mapping keys at line #{node.start_line + 1}" unless keys.uniq == keys
  end
  (node.children || []).each { |child| check(child) }
end
documents = ARGV.to_h do |file|
  text = File.read(file)
  stream = Psych.parse_stream(text, filename: file)
  abort "expected one YAML document in #{file}" unless stream.children.size == 1
  check(stream)
  [File.basename(file), Psych.safe_load(text, filename: file)]
end
puts JSON.generate(documents)
"""
    files = [str(WORKFLOWS / name) for name in EVENTS]
    return json.loads(run("ruby", "-rpsych", "-rjson", "-e", decoder, *files))


def check_use(item, where):
    reference = item["uses"]
    require(isinstance(reference, str) and reference, f"{where}: invalid uses value")
    if reference.startswith("./"):
        require(
            reference == "./.github/workflows/linux-packages.yml" and "steps" not in item,
            f"{where}: unexpected local use {reference}",
        )
        return 0
    require(
        re.fullmatch(r"[\w.-]+/[\w.-]+(?:/[\w./-]+)?@[0-9a-f]{40}", reference),
        f"{where}: external use needs a full lowercase SHA: {reference}",
    )
    if reference.startswith("actions/checkout@"):
        require(
            item.get("with", {}).get("persist-credentials") is False,
            f"{where}: checkout must disable persisted credentials",
        )
    return 1


def check_workflow(name, doc):
    require(isinstance(doc, dict) and isinstance(doc.get("name"), str), f"{name}: invalid workflow")
    require(set(doc["on"]) == EVENTS[name], f"{name}: unexpected triggers")
    require(doc["permissions"] == {"contents": "read"}, f"{name}: expected read-only contents")
    concurrency = doc["concurrency"]
    group = concurrency.get("group", "")
    require("github.workflow" in group and "github.ref" in group, f"{name}: concurrency group")
    require(
        concurrency.get("cancel-in-progress") is (name != "release.yml"),
        f"{name}: unexpected cancellation policy",
    )
    push = doc["on"]["push"]
    if name == "release.yml":
        require(push == {"tags": ["v*"]}, f"{name}: expected version tags")
    else:
        require(push["branches"] == ["main"], f"{name}: expected main branch pushes")
    if name == "linux-packages.yml":
        require(
            set(doc["on"]["workflow_call"]["inputs"]) == {"package", "version"}
            and push["paths"] == doc["on"]["pull_request"]["paths"],
            f"{name}: reusable workflow inputs and path filters must agree",
        )
    jobs = doc["jobs"]
    require(isinstance(jobs, dict) and jobs, f"{name}: missing jobs")
    external = 0
    for job_id, job in jobs.items():
        where = f"{name}/{job_id}"
        require(isinstance(job, dict), f"{where}: job must be a mapping")
        if name == "release.yml" and job_id == "publish-release":
            require(job.get("permissions") == {"contents": "write"}, f"{where}: contents permission")
            require(job.get("if") == PUBLISH_IF, f"{where}: missing tag push guard")
        else:
            require(job.get("permissions", {"contents": "read"}) in ({}, {"contents": "read"}),
                    f"{where}: unexpected permissions")
        if "uses" in job:
            require("steps" not in job and "runs-on" not in job, f"{where}: invalid reusable call")
            external += check_use(job, where)
            continue
        require("runs-on" in job and isinstance(job.get("steps"), list) and job["steps"],
                f"{where}: expected a runner and steps")
        for step in job["steps"]:
            require(isinstance(step, dict) and ("run" in step) != ("uses" in step),
                    f"{where}: every step needs one run or uses")
            if "uses" in step:
                external += check_use(step, where)
            else:
                require(isinstance(step["run"], str), f"{where}: run must be a shell script")
                subprocess.run(["bash", "-n"], input=step["run"], text=True, check=True)
    return external


def run_script(script, *args, expected=0):
    return run(SHELLS[script], f"tools/{script}", *args, expected=expected)


def dry_run(script, *args):
    return run_script(script, *args).splitlines()


def check_packagers(publish):
    for script, shell in SHELLS.items():
        require(os.access(ROOT / f"tools/{script}", os.X_OK), f"tools/{script} must be executable")
        run(shell, "-n", f"tools/{script}")
        run_script(script, "--help")
    run("bash", "-n", "tools/test-linux.sh")

    linux, dmg, cli = "package-linux.sh", "package-dmg.sh", "package-cli.sh"
    for script in (linux, dmg, cli):
        dry_run(script, "--validate-only")
        for args in (
            ("--unknown",), ("--version",), ("--version", "--validate-only"),
            ("--version", "../1.2.3"),
        ):
            run_script(script, "--validate-only", *args, expected=2)

    for script, args in (
        (linux, ("--smoke-installed", "--all")),
        (dmg, ("--notary-profile", "smoke")),
        (dmg, ("--app", "Anulus.zip")),
        (dmg, ("--output", "Anulus.zip")),
        (cli, ("--binary", "anulus")),
        (cli, ("--output", "Anulus.zip")),
    ):
        run_script(script, "--validate-only", *args, expected=2)

    version = ("--version", PACKAGE_VERSION)
    linux_names = dry_run(linux, "--validate-only", "--nix", "--all", *version)
    require(
        linux_names == [
            f"anulus-linux-{PACKAGE_VERSION}-x86_64-linux.tar.gz",
            f"anulus-cli-{PACKAGE_VERSION}-x86_64-linux.tar.gz",
            f"anulus-linux_{PACKAGE_VERSION}_amd64.deb",
            f"anulus-linux-{PACKAGE_VERSION}-1.x86_64.rpm",
        ],
        "unexpected Linux package names",
    )
    for options, names in (
        (("--tarball",), linux_names[:2]),
        (("--deb",), linux_names[2:3]),
        (("--rpm",), linux_names[3:]),
        (("--tarball", "--deb"), linux_names[:3]),
    ):
        require(dry_run(linux, "--validate-only", *options, *version) == names,
                f"unexpected Linux outputs for {options}")

    macos_names = [
        dry_run(dmg, "--validate-only", *version)[0].rsplit(" ", 1)[1],
        dry_run(cli, "--validate-only", *version)[0].rsplit(" ", 1)[1],
    ]
    require(
        macos_names == [f"Anulus-{PACKAGE_VERSION}-arm64.dmg", f"anulus-cli-{PACKAGE_VERSION}-arm64.tar.gz"],
        "unexpected macOS package names",
    )

    scripts = [step["run"] for step in publish["steps"] if "run" in step]
    require(len(scripts) == 1, "expected one release publishing script")
    script = scripts[0]
    manifest = re.search(r"(?m)^expected=\(\n((?:[ \t]+\"[^\n\"]+\"\n){6})\)$", script)
    require(manifest, "expected a release manifest with exactly six filenames")
    names = re.findall(r'"([^"]+)"', manifest[1])
    names = [name.replace("${VERSION}", PACKAGE_VERSION).replace("$VERSION", PACKAGE_VERSION) for name in names]
    require(sorted(names) == sorted(linux_names + macos_names), "release and packager filenames differ")
    require(
        "--verify-tag --draft" in script and "length == 1 and .[0].draft" in script,
        "release must create or update only drafts",
    )


def main():
    workflows = read_workflows()
    external = sum(check_workflow(name, doc) for name, doc in workflows.items())
    ci = workflows["ci.yml"]["jobs"]
    release = workflows["release.yml"]["jobs"]
    linux = workflows["linux-packages.yml"]["jobs"]
    require(
        ci["macos-26-compat"]["steps"] == release["macos-26-smoke"]["steps"],
        "macOS 26 compatibility steps differ between CI and release",
    )
    require(
        [linux[job]["container"] for job in
         ("linux-deb-and-tarball", "linux-rpm", "linux-rpm-fedora45")]
        == [
            {"image": "debian:trixie", "options": "--init"},
            {"image": "fedora:43", "options": "--init"},
            {"image": "registry.fedoraproject.org/fedora:45", "options": "--init"},
        ],
        "unexpected Linux packaging environments",
    )
    require(
        ci["linux-rust-and-gtk"]["container"] == {"image": "debian:trixie", "options": "--init"},
        "unexpected Linux CI container",
    )
    check_packagers(release["publish-release"])
    print(f"PASS: 3 workflows, {external} pinned external actions, 6 shell scripts and 6 release filenames")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, TypeError, ValueError, OSError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"FAIL: {error}") from None
