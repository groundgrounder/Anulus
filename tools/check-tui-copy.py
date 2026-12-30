#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Terminal UI bilingual copy lint gate for Anulus.

Validates crates/anulus-tui/src/i18n.rs and production Rust sources under
crates/anulus-tui/src/** against tools/copy-glossary.json across all five
ui-copy-guidelines gates, plus built-in positive and negative self-tests.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
GLOSSARY_PATH = ROOT / "tools/copy-glossary.json"
I18N_PATH = ROOT / "crates/anulus-tui/src/i18n.rs"
TUI_SRC_DIR = ROOT / "crates/anulus-tui/src"

CJK_RANGE_RE = re.compile(r"[\u3400-\u9fff]")
CJK_LATIN_MISSING_SPACE_RE = re.compile(
    r"([\u3400-\u9fff][A-Za-z0-9]|[A-Za-z0-9][\u3400-\u9fff])"
)
CJK_LATIN_DOUBLE_SPACE_RE = re.compile(
    r"([\u3400-\u9fff]  [A-Za-z0-9]|[A-Za-z0-9]  [\u3400-\u9fff])"
)
ELLIPSIS_BAD_RE = re.compile(r"……|\.{3,}")
PLACEHOLDER_RE = re.compile(r"\{[A-Za-z0-9_]*\}")
SHORTCUT_HINT_RE = re.compile(
    r"(?:\(|（)\s*(?:Ctrl|Shift|Alt|Cmd|Option|Command|Esc|F\d+)\b|[⌘⌃⌥]"
)
ASCII_TERM_RE = re.compile(r"^[A-Za-z0-9_.+-]+(?: [A-Za-z0-9_.+-]+)*$")
DISALLOWED_EN_UNIT_RE = re.compile(r"\b(?:KiB|MiB|GiB|TiB)\b")
DISALLOWED_ZH_UNITS = ("KiB", "MiB", "GiB", "TiB", "磅", "ＫＢ", "ＭＢ")
EN_SINGLE_POINT_RE = re.compile(r"(?:\band\b|&| / )", re.IGNORECASE)
EN_FORBIDDEN_DIRECTIONS_RE = re.compile(
    r"\b(?:top-right|top-left|bottom-right|bottom-left|upper-right|upper-left|"
    r"lower-right|lower-left|left pane|right pane|left sidebar|right sidebar|"
    r"on the left|on the right|above panel|below panel)\b",
    re.IGNORECASE,
)
RULE5_INTERNAL_TERMS = (
    "TOML",
    "config.toml",
    "ANULUS_",
    "MCP",
    "Git worktree",
    "worktree",
    "L1",
    "L2",
    "L3",
    "ACP",
    "Codex",
    "diff",
    "hunk",
    "argv",
    "buffer",
    "IDE",
    "GTK",
    "GTK4",
    "Adwaita",
    "libadwaita",
)

SHORTCUT_KEY_SUFFIXES = ("Menu", "Btn", "Tooltip", "Label", "Action")
KEY_REF_RE = re.compile(r"(?:(?:\bi18n::)|(?<![A-Za-z0-9_:]))Key::([A-Z][A-Za-z0-9_]*)\b")
UI_CALL_NAMES = ("put_text", "RenderedLine::plain", "StreamRow::plain", "StyledSegment", "set_toast")
FORMAT_SPEC_RE = re.compile(r"\{\{|\}\}|\{[^{}]*\}")


def matches_single_point_suffix(key: str, suffixes: list[str]) -> bool:
    return any(key.endswith(s) for s in suffixes)


def term_matches(term: str, text: str) -> bool:
    if not term or not text:
        return False
    if ASCII_TERM_RE.match(term):
        escaped = re.escape(term)
        if term.endswith("_"):
            return bool(re.search(rf"(?<![A-Za-z0-9_/-]){escaped}", text))
        return bool(re.search(rf"(?<![A-Za-z0-9_/-]){escaped}(?![A-Za-z0-9_/-])", text))
    return term in text


def extract_placeholders(text: str) -> list[str]:
    cleaned = text.replace("{{", "").replace("}}", "")
    return sorted(PLACEHOLDER_RE.findall(cleaned))


def unescape_rust_string(raw: str) -> str:
    out: list[str] = []
    i = 0
    n = len(raw)
    while i < n:
        ch = raw[i]
        if ch == "\\" and i + 1 < n:
            nxt = raw[i + 1]
            if nxt == "n":
                out.append("\n")
                i += 2
            elif nxt == "r":
                out.append("\r")
                i += 2
            elif nxt == "t":
                out.append("\t")
                i += 2
            elif nxt == '"':
                out.append('"')
                i += 2
            elif nxt == "\\":
                out.append("\\")
                i += 2
            elif nxt == "u" and i + 2 < n and raw[i + 2] == "{":
                close = raw.find("}", i + 3)
                if close != -1:
                    out.append(chr(int(raw[i + 3 : close], 16)))
                    i = close + 1
                else:
                    out.append(ch)
                    i += 1
            else:
                out.append(nxt)
                i += 2
        else:
            out.append(ch)
            i += 1
    return "".join(out)


def skip_rust_string(text: str, pos: int) -> int:
    n = len(text)
    if text[pos] == '"':
        i = pos + 1
        while i < n:
            if text[i] == "\\":
                i += 2
            elif text[i] == '"':
                return i + 1
            else:
                i += 1
        return n
    j = pos + (2 if text[pos] == "b" else 1)
    hashes = 0
    while j < n and text[j] == "#":
        hashes += 1
        j += 1
    if j < n and text[j] == '"':
        end_delim = '"' + "#" * hashes
        close = text.find(end_delim, j + 1)
        return n if close == -1 else close + len(end_delim)
    return pos + 1


def strip_rust_comments(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        if text[i] == "r" or (text[i] == "b" and i + 1 < n and text[i + 1] == "r"):
            j = i + (2 if text[i] == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"' and (i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")):
                end_delim = '"' + "#" * hashes
                close = text.find(end_delim, j + 1)
                if close == -1:
                    out.append(text[i:])
                    break
                out.append(text[i : close + len(end_delim)])
                i = close + len(end_delim)
                continue
        if text[i] == '"':
            end = skip_rust_string(text, i)
            out.append(text[i:end])
            i = end
            continue
        if text[i] == "'" and i + 2 < n:
            if text[i + 1] == "\\" and i + 3 < n:
                k = i + 2
                if text[k] == "u" and k + 1 < n and text[k + 1] == "{":
                    end_q = text.find("'", k + 2)
                    if end_q != -1 and end_q - i <= 14:
                        out.append(text[i : end_q + 1])
                        i = end_q + 1
                        continue
                elif text[i + 3] == "'":
                    out.append(text[i : i + 4])
                    i += 4
                    continue
            elif text[i + 1] != "\n" and text[i + 2] == "'":
                out.append(text[i : i + 3])
                i += 3
                continue
        if text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            continue
        if text.startswith("/*", i):
            depth = 1
            i += 2
            while i < n and depth > 0:
                if text.startswith("/*", i):
                    depth += 1
                    i += 2
                elif text.startswith("*/", i):
                    depth -= 1
                    i += 2
                else:
                    if text[i] == "\n":
                        out.append("\n")
                    i += 1
            continue
        out.append(text[i])
        i += 1
    return "".join(out)


def strip_cfg_test_items(code: str) -> str:
    out: list[str] = []
    i = 0
    n = len(code)
    cfg_re = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
    while i < n:
        if code[i] == '"':
            end = skip_rust_string(code, i)
            out.append(code[i:end])
            i = end
            continue
        m = cfg_re.match(code, i)
        if not m:
            out.append(code[i])
            i += 1
            continue
        k = m.end()
        while k < n:
            while k < n and code[k].isspace():
                k += 1
            if code.startswith("#[", k):
                depth = 0
                while k < n:
                    if code[k] == '"':
                        k = skip_rust_string(code, k)
                        continue
                    if code[k] == "[":
                        depth += 1
                    elif code[k] == "]":
                        depth -= 1
                        if depth == 0:
                            k += 1
                            break
                    k += 1
                continue
            break
        brace_depth = 0
        saw_brace = False
        while k < n:
            ch = code[k]
            if ch == '"':
                k = skip_rust_string(code, k)
                continue
            if ch == "{":
                brace_depth += 1
                saw_brace = True
            elif ch == "}":
                if brace_depth == 0:
                    break
                brace_depth -= 1
                if brace_depth == 0 and saw_brace:
                    k += 1
                    break
            elif brace_depth == 0 and ch in ";,":
                k += 1
                break
            k += 1
        out.append("\n" * code[i:k].count("\n"))
        i = k
    return "".join(out)


def parse_i18n_resources(text: str) -> list[tuple[str, str, str]]:
    """Parse `Key => ("en", "zh")` entries from crates/anulus-tui/src/i18n.rs."""
    m = re.search(r"resources!\s*\{", text)
    if not m:
        raise ValueError("resources! macro block not found in i18n.rs")
    start = m.end()
    depth = 1
    i = start
    n = len(text)
    while i < n and depth > 0:
        if text[i] == '"':
            i = skip_rust_string(text, i)
            continue
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
        i += 1
    body = strip_rust_comments(text[start : i - 1])
    entry_re = re.compile(
        r'([A-Z][A-Za-z0-9_]*)\s*=>\s*\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)',
        re.DOTALL,
    )
    return [
        (em.group(1), unescape_rust_string(em.group(2)), unescape_rust_string(em.group(3)))
        for em in entry_re.finditer(body)
    ]


def check_entry_rules(glossary: dict[str, Any], key: str, en: str, zh: str) -> list[tuple[str, str]]:
    violations: list[tuple[str, str]] = []
    if not en.strip():
        violations.append(("coverage_and_hygiene", "empty en translation"))
    if not zh.strip():
        violations.append(("coverage_and_hygiene", "empty zh translation"))
    if CJK_RANGE_RE.search(en):
        violations.append(("glossary_and_forbidden", f"CJK characters in en translation '{en}'"))

    is_diagnostic = any(key.startswith(p) for p in glossary.get("diagnostic_scope_prefixes", []))
    allow_glossary = key in glossary.get("key_allowlists", {})
    prose_en = PLACEHOLDER_RE.sub(" ", en)
    prose_zh = PLACEHOLDER_RE.sub(" ", zh)

    # Gate 1: Glossary, forbidden terms, deprecated synonyms, and Rule 5 internal terms.
    if not allow_glossary:
        for term in glossary.get("forbidden", []):
            if term_matches(term, prose_zh):
                violations.append(("glossary_and_forbidden", f"forbidden term '{term}' in zh '{zh}'"))
            if term.isascii() and term_matches(term, prose_en):
                violations.append(("glossary_and_forbidden", f"forbidden term '{term}' in en '{en}'"))
        for canonical, synonyms in glossary.get("preferred", {}).items():
            for syn in synonyms:
                if term_matches(syn, prose_zh):
                    violations.append(
                        ("glossary_and_forbidden", f"deprecated synonym '{syn}' (use '{canonical}') in zh '{zh}'")
                    )
        if not is_diagnostic:
            for diag_term in glossary.get("diagnostic_terms", []):
                if term_matches(diag_term, prose_zh):
                    violations.append(("glossary_and_forbidden", f"diagnostic term '{diag_term}' in zh outside diagnostic scope"))
                if term_matches(diag_term, prose_en):
                    violations.append(("glossary_and_forbidden", f"diagnostic term '{diag_term}' in en outside diagnostic scope"))
        for term in RULE5_INTERNAL_TERMS:
            if term_matches(term, prose_zh):
                violations.append(("glossary_and_forbidden", f"internal term '{term}' in zh '{zh}'"))
            if term_matches(term, prose_en):
                violations.append(("glossary_and_forbidden", f"internal term '{term}' in en '{en}'"))

    # Gate 2: Single-point labels.
    suffixes = glossary.get("single_point_key_suffixes", [])
    named_label = matches_single_point_suffix(key, suffixes)
    short_label_zh = len(zh) <= 16 and not any(ch in zh for ch in ("。", "？", "！", "，", "；", "\n"))
    sp_allow = key in glossary.get("single_point_allowlist", {})
    if (named_label or short_label_zh) and not sp_allow:
        for pat in glossary.get("single_point_label_patterns", []):
            if pat in prose_zh:
                violations.append(("single_point_labels", f"compound pattern '{pat}' in zh label '{zh}'"))
    if named_label and not sp_allow:
        m = EN_SINGLE_POINT_RE.search(prose_en)
        if m:
            violations.append(("single_point_labels", f"compound pattern '{m.group(0)}' in en label '{en}'"))

    # Gate 3: Punctuation, CJK-Latin spacing, units, placeholders, period symmetry.
    if "“" in zh or "”" in zh:
        violations.append(("punctuation_units_placeholders", f"curly Chinese quotes in zh '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_zh):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in zh '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_en):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in en '{en}'"))
    for bad_unit in DISALLOWED_ZH_UNITS:
        if bad_unit in prose_zh:
            violations.append(("punctuation_units_placeholders", f"disallowed unit '{bad_unit}' in zh '{zh}'"))
    if DISALLOWED_EN_UNIT_RE.search(prose_en):
        violations.append(("punctuation_units_placeholders", f"disallowed unit in en '{en}'"))

    short_phrase_zh = len(zh) <= 16 and not any(ch in zh.rstrip("。") for ch in ("。", "？", "！", "，", "；"))
    if (named_label or short_phrase_zh) and zh.endswith("。"):
        violations.append(("punctuation_units_placeholders", f"trailing period on short zh label '{zh}'"))
    if named_label and en.endswith("."):
        violations.append(("punctuation_units_placeholders", f"trailing period on en label '{en}'"))
    zh_period = zh.endswith("。")
    en_period = en.endswith(".") and not en.endswith("…")
    if zh_period != en_period:
        violations.append(
            ("punctuation_units_placeholders", f"en/zh trailing period mismatch: en='{en}' vs zh='{zh}'")
        )

    spacing_target = PLACEHOLDER_RE.sub("0", zh)
    if CJK_LATIN_MISSING_SPACE_RE.search(spacing_target):
        violations.append(("punctuation_units_placeholders", f"missing CJK/Latin space in zh '{zh}'"))
    if CJK_LATIN_DOUBLE_SPACE_RE.search(spacing_target):
        violations.append(("punctuation_units_placeholders", f"double CJK/Latin space in zh '{zh}'"))
    if extract_placeholders(en) != extract_placeholders(zh):
        violations.append(
            (
                "punctuation_units_placeholders",
                f"placeholder mismatch en={extract_placeholders(en)} vs zh={extract_placeholders(zh)}",
            )
        )

    # Gate 4: Spatial directions and handwritten shortcuts in label keys.
    for direction in glossary.get("forbidden_directions", []):
        if direction in prose_zh:
            violations.append(("layout_and_shortcuts", f"forbidden spatial direction '{direction}' in zh '{zh}'"))
    if EN_FORBIDDEN_DIRECTIONS_RE.search(prose_en):
        violations.append(("layout_and_shortcuts", f"forbidden spatial direction in en '{en}'"))
    if key.endswith(SHORTCUT_KEY_SUFFIXES) and (
        SHORTCUT_HINT_RE.search(zh) or SHORTCUT_HINT_RE.search(en)
    ):
        violations.append(("layout_and_shortcuts", f"handwritten shortcut in '{key}': '{en}' / '{zh}'"))

    return violations


def iter_rust_string_literals(code: str) -> list[tuple[int, str]]:
    results: list[tuple[int, str]] = []
    i = 0
    n = len(code)
    while i < n:
        ch = code[i]
        if ch == '"':
            end = skip_rust_string(code, i)
            results.append((i, unescape_rust_string(code[i + 1 : end - 1])))
            i = end
            continue
        if (ch == "r" or (ch == "b" and i + 1 < n and code[i + 1] == "r")) and (
            i == 0 or not (code[i - 1].isalnum() or code[i - 1] == "_")
        ):
            j = i + (2 if ch == "b" else 1)
            hashes = 0
            while j < n and code[j] == "#":
                hashes += 1
                j += 1
            if j < n and code[j] == '"':
                end = skip_rust_string(code, i)
                results.append((i, code[j + 1 : end - 1 - hashes]))
                i = end
                continue
        i += 1
    return results


def extract_balanced_parens(text: str, open_pos: int) -> tuple[str, int] | None:
    if open_pos >= len(text) or text[open_pos] != "(":
        return None
    i = open_pos + 1
    n = len(text)
    depth = 1
    while i < n and depth > 0:
        ch = text[i]
        if ch == '"':
            i = skip_rust_string(text, i)
            continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
        i += 1
    if depth != 0:
        return None
    return text[open_pos + 1 : i - 1], i


def is_allowed_literal(lit: str) -> bool:
    """Allow pure punctuation/glyphs, key hints, and single-token separators in UI code."""
    s = lit.strip()
    if not s:
        return True
    if not re.search(r"[A-Za-z\u3400-\u9fff]", s):
        return True
    if re.fullmatch(r"\[(?:y|a|n)\]|Alt\+[123]", s):
        return True
    return False


def scan_rust_source_text(rel: str, text: str, is_i18n_file: bool = False) -> tuple[set[str], list[str]]:
    stripped = strip_cfg_test_items(strip_rust_comments(text))
    used_keys: set[str] = set()
    violations: list[str] = []

    if is_i18n_file:
        m = re.search(r"resources!\s*\{", stripped)
        non_macro = stripped
        if m:
            start = m.start()
            depth = 0
            i = m.end() - 1
            while i < len(stripped):
                if stripped[i] == '"':
                    i = skip_rust_string(stripped, i)
                    continue
                if stripped[i] == "{":
                    depth += 1
                elif stripped[i] == "}":
                    depth -= 1
                    if depth == 0:
                        i += 1
                        break
                i += 1
            non_macro = stripped[:start] + ("\n" * stripped[start:i].count("\n")) + stripped[i:]
        used_keys.update(KEY_REF_RE.findall(non_macro))
        return used_keys, violations

    used_keys.update(KEY_REF_RE.findall(stripped))

    # Reject any non-comment CJK string literal outside i18n.rs.
    for offset, lit in iter_rust_string_literals(stripped):
        if CJK_RANGE_RE.search(lit):
            line_no = stripped.count("\n", 0, offset) + 1
            violations.append(f"{rel}:{line_no}: hardcoded CJK string literal '{lit}'")

    # Reject hardcoded alphabetic UI strings passed directly to rendering helpers.
    call_re = re.compile(r"\b(?:" + "|".join(re.escape(c) for c in UI_CALL_NAMES) + r")\s*\(")
    for cm in call_re.finditer(stripped):
        parsed = extract_balanced_parens(stripped, cm.end() - 1)
        if parsed is None:
            continue
        arg_str, _ = parsed
        for _, lit in iter_rust_string_literals(arg_str):
            if not is_allowed_literal(lit):
                static_lit = FORMAT_SPEC_RE.sub(" ", lit)
                if re.search(r"[A-Za-z\u3400-\u9fff]", static_lit):
                    line_no = stripped.count("\n", 0, cm.start()) + 1
                    violations.append(f"{rel}:{line_no}: hardcoded UI literal '{lit}' in {cm.group(0)}...")

    return used_keys, violations


def run_self_tests(glossary: dict[str, Any]) -> tuple[list[str], int]:
    failures: list[str] = []
    total = 0

    negative_entries = [
        ("glossary_and_forbidden", "SampleBtn", "Save", "一键保存"),
        ("glossary_and_forbidden", "SampleLabel", "Workspace", "工作空间"),
        ("glossary_and_forbidden", "SampleErr", "Show diff", "查看变更"),
        ("glossary_and_forbidden", "SampleHint", "Edit TOML file.", "编辑配置。"),
        ("single_point_labels", "SampleTitle", "Settings and Stats", "设置"),
        ("single_point_labels", "SampleTab", "Model", "模型 / 思考"),
        ("punctuation_units_placeholders", "SampleMsg", "Read 2 KiB", "读取 2 KB"),
        ("punctuation_units_placeholders", "SampleMsg", "Loading...", "正在加载…"),
        ("punctuation_units_placeholders", "SampleMsg", "Quoted", "“引用”"),
        ("punctuation_units_placeholders", "SampleBtn", "Save", "保存。"),
        ("punctuation_units_placeholders", "SampleMsg", "Item {}", "项目"),
        ("punctuation_units_placeholders", "SampleMsg", "Model GPT", "模型GPT"),
        ("layout_and_shortcuts", "SampleMsg", "Check left pane.", "查看内容。"),
        ("layout_and_shortcuts", "SampleMsg", "Check.", "查看右侧。"),
        ("layout_and_shortcuts", "SaveBtn", "Save (Ctrl+S)", "保存"),
    ]
    for expected_cat, key, en, zh in negative_entries:
        total += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if not any(cat == expected_cat for cat, _ in hits):
            failures.append(f"negative entry failed to trigger {expected_cat}: {key}='{en}'/'{zh}'")

    positive_entries = [
        ("SampleTitle", "Workspaces", "工作区"),
        ("SampleMsg", "Loading… (2 MB max)", "正在加载…（上限 2 MB）"),
        ("SampleErr", "Invalid input. Try again.", "输入无效，请重试。"),
        ("ViewChangesLabel", "View Changes", "查看变更"),
    ]
    for key, en, zh in positive_entries:
        total += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if hits:
            failures.append(f"positive entry unexpectedly failed ({key}): {hits}")

    negative_rust = [
        ('fn f() { let _ = "散落中文"; }', "hardcoded CJK"),
        ('fn f() { put_text(buf, 0, 0, 10, "Hardcoded", st); }', "hardcoded put_text"),
        ('fn f() { RenderedLine::plain("Oops", st); }', "hardcoded RenderedLine::plain"),
        ('fn f() { state.set_toast("Saved ok", false); }', "hardcoded set_toast"),
    ]
    for snippet, desc in negative_rust:
        total += 1
        _, viols = scan_rust_source_text("SelfTest.rs", snippet)
        if not viols:
            failures.append(f"negative Rust case failed ({desc}): {snippet}")

    positive_rust = [
        ('fn f() { put_text(buf, 0, 0, 10, text(lang, Key::WorkspacesTab), st); }', "i18n text"),
        ('fn f() { put_text(buf, 0, 0, 10, " [y]", st); }', "hotkey glyph"),
        ('fn f() { put_text(buf, 0, 0, 10, " Alt+1", st); }', "pane key hint"),
        ('// 注释里的中文\nfn f() { put_text(buf, 0, 0, 10, "● ", st); }', "symbol and comment"),
        ('#[cfg(test)]\nmod t { fn f() { let _ = "测试"; put_text(buf, 0, 0, 1, "Test", st); } }', "cfg(test)"),
    ]
    for snippet, desc in positive_rust:
        total += 1
        _, viols = scan_rust_source_text("SelfTest.rs", snippet)
        if viols:
            failures.append(f"positive Rust case unexpectedly failed ({desc}): {viols}")

    return failures, total


def main() -> int:
    glossary = json.loads(GLOSSARY_PATH.read_text(encoding="utf-8"))
    entries = parse_i18n_resources(I18N_PATH.read_text(encoding="utf-8"))

    errors: list[str] = []
    if not entries:
        errors.append("[coverage_and_hygiene] no resources parsed from i18n.rs")

    seen_keys: set[str] = set()
    for key, en, zh in entries:
        if key in seen_keys:
            errors.append(f"[coverage_and_hygiene] duplicate key in i18n.rs: {key}")
        seen_keys.add(key)
        for cat, msg in check_entry_rules(glossary, key, en, zh):
            errors.append(f"[{cat}] {key}: {msg}")

    used_keys: set[str] = set()
    file_count = 0
    for rs_file in sorted(TUI_SRC_DIR.rglob("*.rs")):
        if rs_file.name == "tests.rs":
            continue
        file_count += 1
        rel = str(rs_file.relative_to(ROOT))
        keys, viols = scan_rust_source_text(
            rel,
            rs_file.read_text(encoding="utf-8"),
            is_i18n_file=(rs_file.resolve() == I18N_PATH.resolve()),
        )
        used_keys.update(keys)
        for item in viols:
            errors.append(f"[coverage_and_hygiene] {item}")

    for key in sorted(seen_keys - used_keys):
        errors.append(f"[coverage_and_hygiene] dead key in i18n.rs: {key}")
    for key in sorted(used_keys - seen_keys):
        errors.append(f"[coverage_and_hygiene] unknown Key reference in Rust source: {key}")

    self_errors, total_self = run_self_tests(glossary)
    for item in self_errors:
        errors.append(f"[self_test] {item}")

    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        print(f"FAIL: {len(errors)} TUI copy gate violations", file=sys.stderr)
        return 1

    print(
        f"PASS: TUI copy gate verified {len(seen_keys)} bilingual keys across {file_count} Rust files, "
        f"0 dead keys, 0 hardcoded UI literals, {total_self}/{total_self} negative/positive self-tests"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
