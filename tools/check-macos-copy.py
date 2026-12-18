#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""macOS UI copy lint gate for Anulus.

Validates apps/macos/Localizable.xcstrings and apps/macos/Sources/** against
tools/copy-glossary.json across all five gate categories, plus built-in
positive and negative regression cases.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
GLOSSARY_PATH = ROOT / "tools/copy-glossary.json"
CATALOG_PATH = ROOT / "apps/macos/Localizable.xcstrings"
SWIFT_SOURCES_DIR = ROOT / "apps/macos/Sources"

CJK_RANGE_RE = re.compile(r"[\u3400-\u9fff]")
CJK_LATIN_MISSING_SPACE_RE = re.compile(
    r"([\u3400-\u9fff][A-Za-z0-9]|[A-Za-z0-9][\u3400-\u9fff])"
)
CJK_LATIN_DOUBLE_SPACE_RE = re.compile(
    r"([\u3400-\u9fff]  [A-Za-z0-9]|[A-Za-z0-9]  [\u3400-\u9fff])"
)
ELLIPSIS_BAD_RE = re.compile(r"……|\.{3,}")
PLACEHOLDER_RE = re.compile(
    r"%(?:(\d+)\$)?(ll|l|h|hh|z|t|j)?([@dDuUxXoOfeEgGcCsSpFaA])"
)
SHORTCUT_HINT_RE = re.compile(
    r"(?:\(|（)\s*(?:Ctrl|Shift|Alt|Cmd|Option|Command|Esc|F\d+)\b|[⌘⌃⌥]"
)
ASCII_TERM_RE = re.compile(r"^[A-Za-z0-9_.+-]+(?: [A-Za-z0-9_.+-]+)*$")
CODE_FENCE_RE = re.compile(r"```.*?```", re.DOTALL)
INLINE_CODE_RE = re.compile(r"`[^`\n]+`")
FILE_TOKEN_RE = re.compile(r"\b[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}(?::\d+)?\b")

L10N_CALL_RE = re.compile(r'L10n\.(?:string|format)\(\s*"([^"]+)"')
HARDCODED_UI_RE = re.compile(
    r'\b(?:Text|Button|Label|Section|Menu|CommandMenu|TextField|Picker|LabeledContent)\(\s*"([^"\\]+)"'
    r'|\.(?:help|accessibilityLabel)\(\s*"([^"\\]+)"'
    r'|\.(?:messageText|informativeText)\s*=\s*"([^"\\]+)"'
)


def extract_placeholders(text: str) -> list[tuple[int, str]]:
    cleaned = text.replace("%%", "")
    tokens = PLACEHOLDER_RE.findall(cleaned)
    indexed: list[tuple[int, str]] = []
    next_idx = 1
    for pos, length, conv in tokens:
        idx = int(pos) if pos else next_idx
        next_idx = idx + 1
        indexed.append((idx, length + conv))
    return sorted(indexed)


def term_matches(term: str, text: str) -> bool:
    if not term or not text:
        return False
    if ASCII_TERM_RE.match(term):
        escaped = re.escape(term)
        return bool(re.search(rf"(?<![A-Za-z0-9_/-]){escaped}(?![A-Za-z0-9_/-])", text))
    return term in text


def strip_code_and_placeholders(text: str) -> str:
    stripped = CODE_FENCE_RE.sub(" ", text)
    stripped = INLINE_CODE_RE.sub(" ", stripped)
    stripped = PLACEHOLDER_RE.sub(" ", stripped)
    stripped = FILE_TOKEN_RE.sub(" ", stripped)
    return stripped


def check_entry_rules(
    glossary: dict[str, Any],
    key: str,
    en: str,
    zh: str,
) -> list[tuple[str, str]]:
    """Return list of (category, reason) violations for a single l10n entry."""
    violations: list[tuple[str, str]] = []
    is_diagnostic = any(
        key.startswith(prefix) or key.startswith(prefix.lower())
        for prefix in glossary.get("diagnostic_scope_prefixes", [])
    )

    # 1. Glossary & forbidden terms
    prose_zh = strip_code_and_placeholders(zh)
    for term in glossary.get("forbidden", []):
        if term_matches(term, prose_zh):
            violations.append(("glossary_and_forbidden", f"forbidden term '{term}' in '{zh}'"))
    for canonical, synonyms in glossary.get("preferred", {}).items():
        for syn in synonyms:
            if term_matches(syn, prose_zh):
                violations.append(
                    ("glossary_and_forbidden", f"deprecated synonym '{syn}' (use '{canonical}') in '{zh}'")
                )
    if not is_diagnostic:
        for diag_term in glossary.get("diagnostic_terms", []):
            if term_matches(diag_term, prose_zh):
                violations.append(
                    ("glossary_and_forbidden", f"diagnostic term '{diag_term}' outside diagnostic scope")
                )

    # 2. Single-point labels
    suffixes = glossary.get("single_point_key_suffixes", [])
    named_label = any(key.endswith(s) for s in suffixes) or key.startswith(
        ("menu.", "sidebar.tier.", "action.", "status.", "role.")
    )
    short_label = len(zh) <= 16 and not any(ch in zh for ch in ("。", "？", "！", "，", "；", "\n"))
    if named_label or short_label:
        for pat in glossary.get("single_point_label_patterns", []):
            if pat in prose_zh:
                violations.append(
                    ("single_point_labels", f"compound pattern '{pat}' in label '{zh}'")
                )

    # 3. Punctuation, spacing, units, placeholders
    if "“" in zh or "”" in zh:
        violations.append(("punctuation_units_placeholders", f"curly Chinese quotes in '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_zh):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in '{zh}'"))
    for bad_unit in ("KiB", "MiB", "磅", "ＫＢ", "ＭＢ"):
        if bad_unit in prose_zh:
            violations.append(("punctuation_units_placeholders", f"disallowed unit '{bad_unit}' in '{zh}'"))

    short_phrase = len(zh) <= 16 and not any(ch in zh.rstrip("。") for ch in ("。", "？", "！"))
    if (named_label or short_phrase) and zh.endswith("。"):
        violations.append(("punctuation_units_placeholders", f"trailing period on short label/empty state '{zh}'"))

    # Check CJK-ASCII spacing on non-code prose (skipping placeholders like %lld where space is expected around it)
    spacing_target = CODE_FENCE_RE.sub("", zh)
    spacing_target = INLINE_CODE_RE.sub("", spacing_target)
    spacing_target = PLACEHOLDER_RE.sub("0", spacing_target)
    if CJK_LATIN_MISSING_SPACE_RE.search(spacing_target):
        violations.append(("punctuation_units_placeholders", f"missing CJK/Latin space in '{zh}'"))
    if CJK_LATIN_DOUBLE_SPACE_RE.search(spacing_target):
        violations.append(("punctuation_units_placeholders", f"double CJK/Latin space in '{zh}'"))

    if extract_placeholders(en) != extract_placeholders(zh):
        violations.append(
            (
                "punctuation_units_placeholders",
                f"placeholder mismatch en={extract_placeholders(en)} vs zh-Hans={extract_placeholders(zh)}",
            )
        )

    # 4. Layout directions & menu shortcuts
    for direction in glossary.get("forbidden_directions", []):
        if direction in prose_zh:
            violations.append(("layout_and_shortcuts", f"forbidden layout direction '{direction}' in '{zh}'"))
    if key.startswith("menu.") or key.endswith("Menu"):
        if SHORTCUT_HINT_RE.search(en) or SHORTCUT_HINT_RE.search(zh):
            violations.append(("layout_and_shortcuts", f"handwritten shortcut in menu item '{key}'"))

    return violations


def strip_swift_comments(text: str) -> str:
    """Remove // and /* */ comments while preserving string literals and line numbers."""
    out: list[str] = []
    i = 0
    n = len(text)
    in_string = False
    in_multiline = False
    while i < n:
        if in_multiline:
            if text.startswith('"""', i):
                out.append('"""')
                i += 3
                in_multiline = False
            else:
                out.append(text[i])
                i += 1
            continue
        if in_string:
            ch = text[i]
            out.append(ch)
            if ch == "\\" and i + 1 < n:
                out.append(text[i + 1])
                i += 2
                continue
            if ch == '"':
                in_string = False
            i += 1
            continue
        if text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            continue
        if text.startswith("/*", i):
            i += 2
            while i + 1 < n and not text.startswith("*/", i):
                if text[i] == "\n":
                    out.append("\n")
                i += 1
            i += 2
            continue
        if text.startswith('"""', i):
            out.append('"""')
            i += 3
            in_multiline = True
            continue
        if text[i] == '"':
            out.append('"')
            in_string = True
            i += 1
            continue
        out.append(text[i])
        i += 1
    return "".join(out)


def scan_swift_sources(sources_dir: Path) -> tuple[set[str], list[str]]:
    used_keys: set[str] = set()
    hardcoded_violations: list[str] = []

    for swift_file in sorted(sources_dir.rglob("*.swift")):
        rel = swift_file.relative_to(ROOT)
        stripped = strip_swift_comments(swift_file.read_text(encoding="utf-8"))
        for match in L10N_CALL_RE.finditer(stripped):
            used_keys.add(match.group(1))

        for line_no, line in enumerate(stripped.splitlines(), 1):
            # Reject any Chinese characters inside non-comment Swift source literals.
            for str_match in re.finditer(r'"((?:[^"\\]|\\.)*)"', line):
                literal = str_match.group(1)
                if CJK_RANGE_RE.search(literal):
                    hardcoded_violations.append(
                        f"{rel}:{line_no}: hardcoded Chinese string literal '{literal}'"
                    )
            for ui_match in HARDCODED_UI_RE.finditer(line):
                literal = next(g for g in ui_match.groups() if g is not None)
                # Ignore punctuation-only symbols such as "·" or single delimiters.
                if re.search(r"[A-Za-z\u3400-\u9fff]", literal):
                    hardcoded_violations.append(
                        f"{rel}:{line_no}: hardcoded UI literal '{literal}'"
                    )

    return used_keys, hardcoded_violations


def run_negative_regression_tests(glossary: dict[str, Any]) -> list[str]:
    failures: list[str] = []
    negative_cases = [
        ("glossary_and_forbidden", "sample.btn", "Save", "一键保存"),
        ("glossary_and_forbidden", "sample.label", "Workspace", "工作空间"),
        ("glossary_and_forbidden", "sample.info", "Info", "GTK4"),
        ("single_point_labels", "sample.title", "Settings", "设置与统计"),
        ("single_point_labels", "sample.label", "A / B", "模型 / 思考"),
        ("punctuation_units_placeholders", "sample.msg", "Read 2 KB", "读取2 KiB..."),
        ("punctuation_units_placeholders", "sample.msg", "File", "“文件”"),
        ("punctuation_units_placeholders", "sample.label", "Save", "保存。"),
        ("punctuation_units_placeholders", "sample.empty", "Empty", "此文件夹为空。"),
        ("punctuation_units_placeholders", "sample.msg", "Model GPT", "模型  GPT"),
        ("punctuation_units_placeholders", "sample.fmt", "Line %lld", "第 %@ 行"),
        ("layout_and_shortcuts", "sample.msg", "Open", "请从右上角选择文件。"),
        ("layout_and_shortcuts", "menu.save", "Save (Cmd+S)", "保存（Cmd+S）"),
    ]
    for expected_cat, key, en, zh in negative_cases:
        hits = check_entry_rules(glossary, key, en, zh)
        if not any(cat == expected_cat for cat, _ in hits):
            failures.append(f"negative case failed to trigger {expected_cat}: {key}='{zh}'")

    # Positive diagnostic escape-hatch case
    if check_entry_rules(glossary, "DiagVersion", "GTK4", "GTK4"):
        failures.append("positive diagnostic case unexpectedly failed")
    return failures


def main() -> int:
    glossary = json.loads(GLOSSARY_PATH.read_text(encoding="utf-8"))
    catalog = json.loads(CATALOG_PATH.read_text(encoding="utf-8"))

    errors: list[str] = []
    if catalog.get("sourceLanguage") != "en":
        errors.append("Localizable.xcstrings sourceLanguage must be 'en'")

    strings: dict[str, Any] = catalog.get("strings", {})
    if not strings:
        errors.append("Localizable.xcstrings has no strings")

    for key, entry in sorted(strings.items()):
        locs = entry.get("localizations", {})
        en = locs.get("en", {}).get("stringUnit", {}).get("value")
        zh = locs.get("zh-Hans", {}).get("stringUnit", {}).get("value")
        if not isinstance(en, str) or not en.strip():
            errors.append(f"[coverage_and_hygiene] {key}: missing 'en' translation")
            continue
        if not isinstance(zh, str) or not zh.strip():
            errors.append(f"[coverage_and_hygiene] {key}: missing 'zh-Hans' translation")
            continue
        for cat, msg in check_entry_rules(glossary, key, en, zh):
            errors.append(f"[{cat}] {key}: {msg}")

    used_keys, hardcoded = scan_swift_sources(SWIFT_SOURCES_DIR)
    catalog_keys = set(strings.keys())

    missing_in_catalog = sorted(used_keys - catalog_keys)
    dead_in_catalog = sorted(catalog_keys - used_keys)

    for key in missing_in_catalog:
        errors.append(f"[coverage_and_hygiene] missing key in Localizable.xcstrings: {key}")
    for key in dead_in_catalog:
        errors.append(f"[coverage_and_hygiene] dead key in Localizable.xcstrings: {key}")
    for item in hardcoded:
        errors.append(f"[coverage_and_hygiene] {item}")

    for reg_err in run_negative_regression_tests(glossary):
        errors.append(f"[self_test] {reg_err}")

    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        print(f"FAIL: {len(errors)} macOS UI copy gate violations", file=sys.stderr)
        return 1

    print(
        f"PASS: macOS copy gate verified {len(catalog_keys)} bilingual keys, "
        f"0 dead keys, 0 hardcoded UI literals, 14/14 negative/positive self-tests"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
