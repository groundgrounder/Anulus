#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Inspect tracked paths and the staged and working copies of their contents."""

import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PRIVATE_STORAGE = rb"sync[LD]"
LOCAL_HOME = rb"/(?:ho[m]e|Use[r]s)/[A-Za-z0-9_-][A-Za-z0-9._-]*"
ATTRIBUTION = rb"Co-Authored[-]By"
PRIVATE_PROJECT = rb"(?:Hor[t]us|Yggdra[s]ill|Mark[N]ote|Tavern[P]i|Z[F]ly)"
RULES = {
    "private storage name": re.compile(PRIVATE_STORAGE, re.IGNORECASE),
    "local home path": re.compile(LOCAL_HOME),
    "commit attribution trailer": re.compile(ATTRIBUTION, re.IGNORECASE),
    "private project name": re.compile(PRIVATE_PROJECT, re.IGNORECASE),
}
PRIVATE_PATH = re.compile(
    rb"(?:^|/)(?:(?:prompts|reports|handoffs|evidence|codex|archive)/"
    rb"|(?:plan\.yaml|design-spec\.md)(?=$|/))",
    re.IGNORECASE,
)


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT)


def violations(label, data):
    for number, line in enumerate(data.splitlines(), 1):
        for reason, rule in RULES.items():
            if rule.search(line):
                yield f"{label}:{number}: {reason}"


def inspect(entry):
    metadata, raw_name = entry.split(b"\t", 1)
    mode, object_id, stage = metadata.split()
    name = os.fsdecode(raw_name)
    label = repr(name)
    if PRIVATE_PATH.search(raw_name):
        yield f"{label}: forbidden governance path"
    yield from violations(f"{label} (path)", raw_name)
    if stage != b"0" or mode == b"160000":
        yield f"{label}: expected a resolved tracked file"
        return

    staged = git("cat-file", "blob", object_id.decode("ascii"))
    yield from violations(f"{label} (index)", staged)
    path = ROOT / name
    try:
        working = os.fsencode(os.readlink(path)) if path.is_symlink() else path.read_bytes()
    except OSError as error:
        yield f"{label}: cannot read working copy ({error.strerror})"
        return
    if working != staged:
        yield from violations(f"{label} (working copy)", working)


def main():
    entries = [entry for entry in git("ls-files", "--stage", "-z").split(b"\0") if entry]
    findings = [finding for entry in entries for finding in inspect(entry)]
    for finding in findings:
        print(finding)
    if findings:
        print(f"FAIL: {len(findings)} findings in {len(entries)} tracked entries")
        return 1
    print(f"PASS: checked {len(entries)} tracked entries and their contents")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
