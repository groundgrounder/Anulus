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
UI_CONTROL_LITERAL_START_RE = re.compile(
    r'(?:\b(?:Text|Button|Label|Section|Menu|CommandMenu|TextField|Picker|LabeledContent|Toggle|DisclosureGroup)\(\s*(?:verbatim:\s*)?'
    r'|\.(?:help|accessibilityLabel)\(\s*'
    r'|\.addButton\(\s*withTitle:\s*'
    r'|\.(?:messageText|informativeText)\s*=\s*)"'
)
DISALLOWED_EN_UNIT_RE = re.compile(r"\b(?:KiB|MiB|GiB|TiB)\b")
DISALLOWED_ZH_UNITS = ("KiB", "MiB", "GiB", "TiB", "磅", "ＫＢ", "ＭＢ")


def matches_single_point_suffix(key: str, suffixes: list[str]) -> bool:
    if any(key.endswith(s) for s in suffixes):
        return True
    lowered = key.lower()
    lower_tokens = {s.lower() for s in suffixes}
    if "btn" in lower_tokens:
        lower_tokens.add("button")
    return any(
        lowered.endswith(f".{tok}") or lowered.endswith(f"_{tok}")
        for tok in lower_tokens
    )


def extract_swift_string_literal(src: str, quote_pos: int) -> tuple[str, str, int] | None:
    """Parse a Swift single-line string literal starting at `quote_pos`.

    Returns `(raw_contents, static_text_without_interpolations, end_index_after_quote)`,
    or `None` if the literal is multiline or unterminated on the line.
    """
    n = len(src)
    if quote_pos >= n or src[quote_pos] != '"':
        return None
    if src.startswith('"""', quote_pos):
        return None

    i = quote_pos + 1
    static_parts: list[str] = []
    while i < n:
        ch = src[i]
        if ch == "\n":
            return None
        if ch == '"':
            return src[quote_pos + 1 : i], "".join(static_parts), i + 1
        if ch == "\\" and i + 1 < n:
            nxt = src[i + 1]
            if nxt == "(":
                # Skip balanced Swift string interpolation `\( ... )`.
                i += 2
                depth = 1
                while i < n and depth > 0:
                    c = src[i]
                    if c == "\n":
                        return None
                    if c == '"':
                        nested = extract_swift_string_literal(src, i)
                        if nested is None:
                            return None
                        i = nested[2]
                        continue
                    if c == "(":
                        depth += 1
                    elif c == ")":
                        depth -= 1
                    i += 1
                static_parts.append(" ")
                continue
            # Regular escape sequence (`\n`, `\t`, `\"`, `\\`, `\u{...}`).
            if nxt in ("n", "r", "t", "0"):
                static_parts.append(" ")
                i += 2
                continue
            if nxt == "u" and i + 2 < n and src[i + 2] == "{":
                close = src.find("}", i + 3)
                if close != -1:
                    static_parts.append(" ")
                    i = close + 1
                    continue
            static_parts.append(nxt)
            i += 2
            continue
        static_parts.append(ch)
        i += 1
    return None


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
    named_label = matches_single_point_suffix(key, suffixes) or key.startswith(
        ("menu.", "sidebar.tier.", "action.", "status.", "role.")
    )
    short_label = len(zh) <= 16 and not any(ch in zh for ch in ("。", "？", "！", "，", "；", "\n"))
    if named_label or short_label:
        for pat in glossary.get("single_point_label_patterns", []):
            if pat in prose_zh:
                violations.append(
                    ("single_point_labels", f"compound pattern '{pat}' in label '{zh}'")
                )

    # 3. Punctuation, spacing, units, placeholders (zh-Hans and en)
    prose_en = strip_code_and_placeholders(en)
    if "“" in zh or "”" in zh:
        violations.append(("punctuation_units_placeholders", f"curly Chinese quotes in '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_zh):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_en):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in en '{en}'"))
    for bad_unit in DISALLOWED_ZH_UNITS:
        if bad_unit in prose_zh:
            violations.append(("punctuation_units_placeholders", f"disallowed unit '{bad_unit}' in '{zh}'"))
    en_unit_match = DISALLOWED_EN_UNIT_RE.search(prose_en)
    if en_unit_match:
        violations.append(
            ("punctuation_units_placeholders", f"disallowed unit '{en_unit_match.group(0)}' in en '{en}'")
        )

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
    if key.startswith("menu.") or key.endswith("Menu") or key.lower().endswith(".menu"):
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


def strip_swift_debug_blocks(text: str) -> str:
    """Strip `#if DEBUG ... #endif` branches while keeping `#else` / `#if !DEBUG`
    production branches and preserving exact line numbers."""
    # Stack entries track [kind, active_for_release]:
    # - kind: "debug" (#if DEBUG), "not_debug" (#if !DEBUG), or "other"
    # - active_for_release: whether lines in the current branch compile in Release
    stack: list[list[Any]] = []
    out_lines: list[str] = []
    in_multiline_string = False

    def release_active() -> bool:
        return all(entry[1] for entry in stack)

    for raw_line in text.splitlines(keepends=True):
        nl = "\n" if raw_line.endswith("\n") else ""
        stripped = raw_line.strip()

        if not in_multiline_string and stripped.startswith("#"):
            m_if = re.match(r"^#if\s+(.+)$", stripped)
            m_elseif = re.match(r"^#elseif\s+(.+)$", stripped)
            m_else = re.match(r"^#else\b", stripped)
            m_endif = re.match(r"^#endif\b", stripped)

            if m_if:
                cond = re.sub(r"\s+", "", m_if.group(1))
                if cond == "DEBUG":
                    stack.append(["debug", False])
                elif cond == "!DEBUG":
                    stack.append(["not_debug", True])
                else:
                    stack.append(["other", True])
                out_lines.append(nl)
                continue
            if m_elseif and stack:
                cond = re.sub(r"\s+", "", m_elseif.group(1))
                top = stack[-1]
                if cond == "DEBUG":
                    top[0] = "debug"
                    top[1] = False
                elif cond == "!DEBUG":
                    top[0] = "not_debug"
                    top[1] = True
                else:
                    top[1] = top[0] != "not_debug"
                out_lines.append(nl)
                continue
            if m_else and stack:
                top = stack[-1]
                if top[0] == "debug":
                    top[1] = True
                elif top[0] == "not_debug":
                    top[1] = False
                else:
                    top[1] = True
                out_lines.append(nl)
                continue
            if m_endif and stack:
                stack.pop()
                out_lines.append(nl)
                continue

        # Update multiline string state when line is active (or conservatively toggle on """ count)
        triple_quotes = raw_line.count('"""')
        if triple_quotes % 2 == 1:
            in_multiline_string = not in_multiline_string

        if release_active():
            out_lines.append(raw_line)
        else:
            out_lines.append(nl)

    return "".join(out_lines)


def scan_swift_source_text(rel: str, text: str) -> tuple[set[str], list[str]]:
    used_keys: set[str] = set()
    hardcoded_violations: list[str] = []

    stripped = strip_swift_debug_blocks(strip_swift_comments(text))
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

    # Reject hardcoded UI literals in visible controls, including multiline calls and interpolations.
    for ui_match in UI_CONTROL_LITERAL_START_RE.finditer(stripped):
        quote_pos = ui_match.end() - 1
        parsed = extract_swift_string_literal(stripped, quote_pos)
        if parsed is None:
            continue
        raw_literal, static_text, _ = parsed
        # Ignore punctuation-only symbols / interpolation-only formatting such as "·" or "\(a) · \(b)".
        if re.search(r"[A-Za-z\u3400-\u9fff]", static_text):
            line_no = stripped.count("\n", 0, quote_pos) + 1
            hardcoded_violations.append(
                f"{rel}:{line_no}: hardcoded UI literal '{raw_literal}'"
            )

    return used_keys, hardcoded_violations


def scan_swift_sources(sources_dir: Path) -> tuple[set[str], list[str]]:
    used_keys: set[str] = set()
    hardcoded_violations: list[str] = []

    for swift_file in sorted(sources_dir.rglob("*.swift")):
        rel = str(swift_file.relative_to(ROOT))
        file_keys, file_violations = scan_swift_source_text(
            rel, swift_file.read_text(encoding="utf-8")
        )
        used_keys.update(file_keys)
        hardcoded_violations.extend(file_violations)

    return used_keys, hardcoded_violations


def run_negative_regression_tests(glossary: dict[str, Any]) -> tuple[list[str], int]:
    failures: list[str] = []
    total_cases = 0

    negative_cases = [
        ("glossary_and_forbidden", "sample.btn", "Save", "一键保存"),
        ("glossary_and_forbidden", "sample.label", "Workspace", "工作空间"),
        ("glossary_and_forbidden", "sample.info", "Info", "GTK4"),
        ("single_point_labels", "sample.title", "Settings", "设置与统计"),
        ("single_point_labels", "sample.label", "A / B", "模型 / 思考"),
        ("single_point_labels", "settings.panel.title", "Workspace Configuration", "配置当前工作区的全局运行规则与独立策略"),
        ("single_point_labels", "form.submit.button", "Apply Changes", "保存全部自定义参数和本机扫描结果"),
        ("single_point_labels", "nav.section.label", "Overview", "查看工作区全部会话及任务汇总信息"),
        ("punctuation_units_placeholders", "sample.msg", "Read 2 KB", "读取2 KiB..."),
        ("punctuation_units_placeholders", "sample.msg", "Loading...", "正在加载…"),
        ("punctuation_units_placeholders", "sample.msg", "Maximum 2 MiB file", "仅支持 2 MB 文件"),
        ("punctuation_units_placeholders", "sample.msg", "File", "“文件”"),
        ("punctuation_units_placeholders", "sample.label", "Save", "保存。"),
        ("punctuation_units_placeholders", "sample.empty", "Empty", "此文件夹为空。"),
        ("punctuation_units_placeholders", "sample.msg", "Model GPT", "模型  GPT"),
        ("punctuation_units_placeholders", "sample.fmt", "Line %lld", "第 %@ 行"),
        ("layout_and_shortcuts", "sample.msg", "Open", "请从右上角选择文件。"),
        ("layout_and_shortcuts", "menu.save", "Save (Cmd+S)", "保存（Cmd+S）"),
    ]
    for expected_cat, key, en, zh in negative_cases:
        total_cases += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if not any(cat == expected_cat for cat, _ in hits):
            failures.append(f"negative case failed to trigger {expected_cat}: {key}='{en}'/'{zh}'")

    # Positive entry cases: diagnostic escape-hatch & clean en ellipsis/units
    positive_entry_cases = [
        ("DiagVersion", "GTK4", "GTK4"),
        ("sample.progress", "Loading… (2 MB max)", "正在加载…（上限 2 MB）"),
    ]
    for key, en, zh in positive_entry_cases:
        total_cases += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if hits:
            failures.append(f"positive entry case unexpectedly failed ({key}): {hits}")

    # Negative Swift source scanning cases (including interpolated UI literals)
    negative_swift_cases = [
        ('Text("Count: \\(count)")', "interpolated English prefix in Text"),
        ('Button("Delete \\(item.name)") { }', "interpolated English prefix in Button"),
        ('Text("共 \\(count) 项")', "interpolated Chinese text in Text"),
        ('Toggle("Enable \\(feature)", isOn: $flag)', "interpolated English in Toggle"),
        ('Label("Open \\(doc.title)", systemImage: "doc")', "interpolated English in Label"),
        ('view.help("Show \\(count) items")', "interpolated English in .help"),
        ('alert.informativeText = "Failed: \\(reason)"', "interpolated English in informativeText"),
        ('Text(\n    "Pending: \\(count)"\n)', "multiline interpolated English in Text"),
    ]
    for snippet, desc in negative_swift_cases:
        total_cases += 1
        _, violations = scan_swift_source_text("SelfTest.swift", snippet)
        if not violations:
            failures.append(f"negative Swift case failed to trigger ({desc}): {snippet}")

    # Positive Swift source scanning cases (localized or punctuation-only interpolations)
    positive_swift_cases = [
        ('Text("\\(L10n.string("stats.title")) · \\(count)")', "localized interpolation with separator"),
        ('Text("\\(row.completed)/\\(row.total)")', "numeric ratio interpolation"),
        ('Button("\\(L10n.format("stats.export", format))") { }', "localized format call"),
        ('Text("·")', "punctuation-only symbol"),
    ]
    for snippet, desc in positive_swift_cases:
        total_cases += 1
        _, violations = scan_swift_source_text("SelfTest.swift", snippet)
        if violations:
            failures.append(f"positive Swift case unexpectedly failed ({desc}): {violations}")

    # #if DEBUG stripping cases: debug-only L10n references must NOT count as production usage,
    # #else / #if !DEBUG production branches MUST count, and line numbers must stay aligned.
    debug_block_snippet = (
        '#if DEBUG\n'
        'let a = L10n.string("debug.only.key")\n'
        '#if os(macOS)\n'
        'let b = L10n.string("debug.nested.key")\n'
        '#endif\n'
        '#else\n'
        'let c = L10n.string("release.else.key")\n'
        '#endif\n'
        '#if !DEBUG\n'
        'let d = L10n.string("release.notdebug.key")\n'
        '#else\n'
        'let e = L10n.string("debug.else.key")\n'
        '#endif\n'
        'let f = Text("Hardcoded release leak")\n'
    )
    total_cases += 1
    dbg_keys, dbg_violations = scan_swift_source_text("DebugStripSelfTest.swift", debug_block_snippet)
    expected_keys = {"release.else.key", "release.notdebug.key"}
    if dbg_keys != expected_keys:
        failures.append(
            f"#if DEBUG stripping key mismatch: got {sorted(dbg_keys)}, expected {sorted(expected_keys)}"
        )
    if not any("DebugStripSelfTest.swift:14:" in v for v in dbg_violations):
        failures.append(
            f"#if DEBUG stripping failed to preserve line 14 alignment: {dbg_violations}"
        )

    return failures, total_cases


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

    reg_errors, total_self_tests = run_negative_regression_tests(glossary)
    for reg_err in reg_errors:
        errors.append(f"[self_test] {reg_err}")

    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        print(f"FAIL: {len(errors)} macOS UI copy gate violations", file=sys.stderr)
        return 1

    print(
        f"PASS: macOS copy gate verified {len(catalog_keys)} bilingual keys, "
        f"0 dead keys, 0 hardcoded UI literals, {total_self_tests}/{total_self_tests} negative/positive self-tests"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
