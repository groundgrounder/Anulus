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
ALPHA_OR_CJK_RE = re.compile(r"[A-Za-z\u3400-\u9fff]")

EN_FORBIDDEN_INTERNAL_TERMS = ("diff", "hunk", "argv", "buffer", "IDE", "worktree")
EN_FORBIDDEN_INTERNAL_RE = re.compile(
    r"(?<![A-Za-z0-9_/-])(?:diff|hunk|argv|buffer|IDE|worktree)(?![A-Za-z0-9_/-])",
    re.IGNORECASE,
)

L10N_CALL_START_RE = re.compile(r"\bL10n\.(?:string|format)\(\s*")
UI_SINK_PREFIX_PATTERN = (
    r"(?:\b(?:Text|Button|Label|Section|Menu|CommandMenu|TextField|Picker|LabeledContent|Toggle|DisclosureGroup)\(\s*(?:verbatim:\s*)?"
    r"|\bNSMenuItem\(\s*title:\s*"
    r"|\bNSMenu\(\s*title:\s*"
    r"|\bNSButton\(\s*title:\s*"
    r"|\bNSTextField\(\s*labelWithString:\s*"
    r"|\.(?:help|accessibilityLabel|setAccessibilityLabel)\(\s*"
    r"|\.addButton\(\s*withTitle:\s*"
    r"|\.(?:messageText|informativeText|label|paletteLabel|toolTip|title|prompt)\s*=\s*)"
)
UI_CONTROL_LITERAL_START_RE = re.compile(UI_SINK_PREFIX_PATTERN + r'(?="""|")')
UI_CONTROL_IDENT_START_RE = re.compile(
    UI_SINK_PREFIX_PATTERN + r"([A-Za-z_][A-Za-z0-9_]*)(?=\s*[,)\n;]|$)"
)
LOCAL_VAR_DECL_RE = re.compile(
    r"(?m)^[ \t]*(?:let|var)[ \t]+([A-Za-z_][A-Za-z0-9_]*)(?:[ \t]*:[ \t]*[^=\n{]+)?[ \t]*=[ \t]*(.+)$"
)
LOCAL_VAR_ASSIGN_RE = re.compile(
    r"(?m)^[ \t]*([A-Za-z_][A-Za-z0-9_]*)[ \t]*=[ \t]*([^=\n].*)$"
)
FUNC_START_RE = re.compile(
    r"\b(?:func|init|deinit)\b|\b(?:var|let)\s+[A-Za-z_][A-Za-z0-9_]*\s*:\s*[^=\n]+\{"
)
TRIPLE_LITERAL_RE = re.compile(r'"""(.*?)"""', re.DOTALL)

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
    """Parse a Swift single-line or triple-quoted multiline string literal starting at `quote_pos`.

    Returns `(raw_contents, static_text_without_interpolations, end_index_after_quote)`,
    or `None` if unterminated.
    """
    n = len(src)
    if quote_pos >= n or src[quote_pos] != '"':
        return None

    is_multiline = src.startswith('"""', quote_pos)
    delim = '"""' if is_multiline else '"'
    i = quote_pos + len(delim)
    static_parts: list[str] = []

    while i < n:
        if is_multiline and src.startswith('"""', i):
            return src[quote_pos + 3 : i], "".join(static_parts), i + 3
        ch = src[i]
        if not is_multiline:
            if ch == "\n":
                return None
            if ch == '"':
                return src[quote_pos + 1 : i], "".join(static_parts), i + 1
        if ch == "\\" and i + 1 < n:
            nxt = src[i + 1]
            if nxt == "(":
                i += 2
                depth = 1
                while i < n and depth > 0:
                    c = src[i]
                    if not is_multiline and c == "\n":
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


def find_balanced_close_paren(src: str, open_paren_pos: int) -> int | None:
    n = len(src)
    depth = 0
    i = open_paren_pos
    while i < n:
        ch = src[i]
        if ch == '"':
            parsed = extract_swift_string_literal(src, i)
            if parsed is None:
                return None
            i = parsed[2]
            continue
        if ch == "(":
            depth += 1
        elif ch == ")":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return None


def split_top_level_ternary(expr: str) -> tuple[str, str] | None:
    """If `expr` is a top-level ternary `cond ? thenExpr : elseExpr`, return `(thenExpr, elseExpr)`."""
    n = len(expr)
    paren = 0
    bracket = 0
    brace = 0
    question_pos: int | None = None
    ternary_depth = 0
    i = 0
    while i < n:
        ch = expr[i]
        if ch == '"':
            parsed = extract_swift_string_literal(expr, i)
            if parsed is None:
                return None
            i = parsed[2]
            continue
        if ch == "(":
            paren += 1
        elif ch == ")":
            paren = max(0, paren - 1)
        elif ch == "[":
            bracket += 1
        elif ch == "]":
            bracket = max(0, bracket - 1)
        elif ch == "{":
            brace += 1
        elif ch == "}":
            brace = max(0, brace - 1)
        elif paren == 0 and bracket == 0 and brace == 0:
            if ch == "?":
                # Ignore optional chaining (`foo?.bar`) and nil-coalescing (`a ?? b`).
                prev_ch = expr[i - 1] if i > 0 else " "
                next_ch = expr[i + 1] if i + 1 < n else " "
                if next_ch == "?" or prev_ch == "?":
                    i += 1
                    continue
                if prev_ch.isspace() and next_ch.isspace():
                    if question_pos is None:
                        question_pos = i
                    else:
                        ternary_depth += 1
            elif ch == ":" and question_pos is not None:
                if ternary_depth == 0:
                    return expr[question_pos + 1 : i].strip(), expr[i + 1 :].strip()
                ternary_depth -= 1
        i += 1
    return None


def extract_key_literals_from_expr(expr: str) -> set[str]:
    text = expr.strip()
    while text.startswith("(") and text.endswith(")"):
        close = find_balanced_close_paren(text, 0)
        if close == len(text) - 1:
            text = text[1:-1].strip()
        else:
            break

    ternary = split_top_level_ternary(text)
    if ternary is not None:
        return extract_key_literals_from_expr(ternary[0]) | extract_key_literals_from_expr(ternary[1])

    parsed = extract_swift_string_literal(text, 0)
    if parsed is not None and parsed[2] == len(text) and not text.startswith('"""'):
        return {parsed[0]}
    return set()


def extract_l10n_keys(stripped: str) -> set[str]:
    keys: set[str] = set()
    for match in L10N_CALL_START_RE.finditer(stripped):
        open_paren = stripped.find("(", match.start())
        if open_paren == -1:
            continue
        # Scan the first argument up to the top-level comma or closing paren.
        n = len(stripped)
        paren = 0
        bracket = 0
        brace = 0
        i = open_paren + 1
        while i < n:
            ch = stripped[i]
            if ch == '"':
                parsed = extract_swift_string_literal(stripped, i)
                if parsed is None:
                    break
                i = parsed[2]
                continue
            if ch == "(":
                paren += 1
            elif ch == ")":
                if paren == 0 and bracket == 0 and brace == 0:
                    break
                paren = max(0, paren - 1)
            elif ch == "[":
                bracket += 1
            elif ch == "]":
                bracket = max(0, bracket - 1)
            elif ch == "{":
                brace += 1
            elif ch == "}":
                brace = max(0, brace - 1)
            elif ch == "," and paren == 0 and bracket == 0 and brace == 0:
                break
            i += 1
        first_arg = stripped[open_paren + 1 : i].strip()
        keys.update(extract_key_literals_from_expr(first_arg))
    return keys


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
    key_allowlists = glossary.get("key_allowlists", {})
    single_point_allowlist = glossary.get("single_point_allowlist", {})

    # 1. Glossary, forbidden terms (zh + en internal terms), and platform exceptions
    prose_zh = strip_code_and_placeholders(zh)
    prose_en = strip_code_and_placeholders(en)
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
        if key not in key_allowlists:
            en_forbidden = EN_FORBIDDEN_INTERNAL_RE.search(prose_en)
            if en_forbidden:
                violations.append(
                    (
                        "glossary_and_forbidden",
                        f"forbidden internal term '{en_forbidden.group(0)}' in en '{en}'",
                    )
                )

    for exc_term in glossary.get("platform_exceptions", {}).get("linux", []):
        if exc_term == "确认":
            if prose_zh.strip() == "确认":
                violations.append(
                    ("glossary_and_forbidden", f"linux platform exception standalone button term '{exc_term}' in '{zh}'")
                )
        elif exc_term in prose_zh:
            violations.append(
                ("glossary_and_forbidden", f"linux platform exception term '{exc_term}' in '{zh}'")
            )

    # 2. Single-point labels (zh + en compound slash)
    suffixes = glossary.get("single_point_key_suffixes", [])
    named_label = matches_single_point_suffix(key, suffixes) or key.startswith(
        ("menu.", "sidebar.tier.", "action.", "status.", "role.")
    )
    short_label = len(zh) <= 16 and not any(ch in zh for ch in ("。", "？", "！", "，", "；", "\n"))
    if key not in single_point_allowlist:
        if named_label or short_label:
            for pat in glossary.get("single_point_label_patterns", []):
                if pat in prose_zh:
                    violations.append(
                        ("single_point_labels", f"compound pattern '{pat}' in label '{zh}'")
                    )
        if named_label and " / " in prose_en:
            violations.append(
                ("single_point_labels", f"compound pattern ' / ' in en label '{en}'")
            )

    # 3. Punctuation, spacing, units, placeholders, and zh/en period symmetry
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

    en_trimmed = en.rstrip()
    zh_trimmed = zh.rstrip()
    en_ends_period = en_trimmed.endswith(".") and not en_trimmed.endswith("...")
    zh_ends_period = zh_trimmed.endswith("。")
    en_is_sentence = en_ends_period and bool(re.search(r"\s", prose_en.strip()))
    zh_is_sentence = zh_ends_period and len(prose_zh.strip()) >= 4

    short_phrase = len(zh) <= 16 and not any(ch in zh.rstrip("。") for ch in ("。", "？", "！"))
    if (named_label or (short_phrase and not en_is_sentence)) and zh.endswith("。"):
        violations.append(("punctuation_units_placeholders", f"trailing period on short label/empty state '{zh}'"))

    if en_is_sentence and not zh_ends_period:
        violations.append(
            ("punctuation_units_placeholders", f"trailing period mismatch en='{en}' vs zh-Hans='{zh}'")
        )
    elif zh_is_sentence and not en_ends_period:
        violations.append(
            ("punctuation_units_placeholders", f"trailing period mismatch en='{en}' vs zh-Hans='{zh}'")
        )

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

        if raw_line.count('"""') % 2 == 1:
            in_multiline_string = not in_multiline_string

        out_lines.append(raw_line if release_active() else nl)

    return "".join(out_lines)


def _find_matching_brace(src: str, open_pos: int) -> int | None:
    n = len(src)
    depth = 0
    i = open_pos
    while i < n:
        ch = src[i]
        if ch == '"':
            parsed = extract_swift_string_literal(src, i)
            if parsed is None:
                return None
            i = parsed[2]
            continue
        if ch == "{":
            depth += 1
        elif ch == "}":
            depth -= 1
            if depth == 0:
                return i
        i += 1
    return None


def _extract_tainted_string_literal(rhs: str) -> str | None:
    """Return a hardcoded literal containing letters/CJK if `rhs` directly produces one."""
    text = rhs.strip()
    if re.search(r"\bL10n\.(?:string|format)\(", text):
        return None
    if text.startswith(('"""', '"')):
        parsed = extract_swift_string_literal(text, 0)
        if parsed and ALPHA_OR_CJK_RE.search(parsed[1]):
            return parsed[0]
        return None
    ternary = split_top_level_ternary(text)
    if ternary is not None:
        return _extract_tainted_string_literal(ternary[0]) or _extract_tainted_string_literal(ternary[1])
    return None


def _scan_indirect_ui_literals(rel: str, stripped: str) -> list[str]:
    """Detect local variables assigned hardcoded literals and passed directly to UI sinks."""
    violations: list[str] = []
    # Analyze function / computed-property bodies independently (falling back to whole text for snippets).
    scopes: list[tuple[int, str]] = []
    for m in FUNC_START_RE.finditer(stripped):
        open_brace = stripped.find("{", m.start())
        if open_brace == -1:
            continue
        close_brace = _find_matching_brace(stripped, open_brace)
        if close_brace is None:
            continue
        scopes.append((open_brace + 1, stripped[open_brace + 1 : close_brace]))
    if not scopes:
        scopes.append((0, stripped))

    for base_offset, body in scopes:
        tainted: dict[str, str] = {}

        # Collect single-line declarations/assignments and immediately-invoked string closures.
        events: list[tuple[int, str, str, str]] = []
        for m in LOCAL_VAR_DECL_RE.finditer(body):
            events.append((m.start(), "decl", m.group(1), m.group(2)))
        for m in LOCAL_VAR_ASSIGN_RE.finditer(body):
            if m.group(1) not in ("let", "var", "return", "guard", "if", "case"):
                events.append((m.start(), "assign", m.group(1), m.group(2)))
        events.sort(key=lambda item: item[0])

        closure_decl_re = re.compile(
            r"\b(?:let|var)\s+([A-Za-z_][A-Za-z0-9_]*)(?:\s*:\s*[^=\n{]+)?\s*=\s*\{"
        )
        closure_literals: dict[str, tuple[int, str]] = {}
        for cm in closure_decl_re.finditer(body):
            open_brace = cm.end() - 1
            close_brace = _find_matching_brace(body, open_brace)
            if close_brace is None:
                continue
            inner = body[open_brace + 1 : close_brace]
            for rm in re.finditer(r'(?m)^[ \t]*return[ \t]+(.+)$', inner):
                lit = _extract_tainted_string_literal(rm.group(1))
                if lit is not None:
                    closure_literals[cm.group(1)] = (cm.start(), lit)
                    break

        sink_positions = [
            (sm.start(), sm.group(1))
            for sm in UI_CONTROL_IDENT_START_RE.finditer(body)
        ]

        assign_cursor = 0
        # Merge closure literal assignments into timeline.
        for var_name, (pos, lit) in closure_literals.items():
            events.append((pos, "closure", var_name, lit))
        events.sort(key=lambda item: item[0])

        for sink_pos, ident in sink_positions:
            while assign_cursor < len(events) and events[assign_cursor][0] < sink_pos:
                _, kind, var_name, payload = events[assign_cursor]
                assign_cursor += 1
                if kind == "closure":
                    tainted[var_name] = payload
                else:
                    lit = _extract_tainted_string_literal(payload)
                    if lit is not None:
                        tainted[var_name] = lit
                    elif kind == "decl" or not payload.strip().startswith("{"):
                        tainted.pop(var_name, None)
            if ident in tainted:
                abs_pos = base_offset + sink_pos
                line_no = stripped.count("\n", 0, abs_pos) + 1
                violations.append(
                    f"{rel}:{line_no}: indirect hardcoded UI literal via '{ident}' = '{tainted[ident]}'"
                )
    return violations


def scan_swift_source_text(rel: str, text: str) -> tuple[set[str], list[str]]:
    used_keys: set[str] = set()
    hardcoded_violations: list[str] = []

    stripped = strip_swift_debug_blocks(strip_swift_comments(text))
    used_keys.update(extract_l10n_keys(stripped))

    # Reject any Chinese characters inside single-line or multiline non-comment Swift literals.
    for triple_match in TRIPLE_LITERAL_RE.finditer(stripped):
        body = triple_match.group(1)
        if CJK_RANGE_RE.search(body):
            line_no = stripped.count("\n", 0, triple_match.start()) + 1
            hardcoded_violations.append(
                f"{rel}:{line_no}: hardcoded multiline Chinese string literal"
            )

    for line_no, line in enumerate(stripped.splitlines(), 1):
        for str_match in re.finditer(r'"((?:[^"\\]|\\.)*)"', line):
            literal = str_match.group(1)
            if CJK_RANGE_RE.search(literal):
                hardcoded_violations.append(
                    f"{rel}:{line_no}: hardcoded Chinese string literal '{literal}'"
                )

    # Reject hardcoded UI literals in visible SwiftUI/AppKit controls, including multiline literals.
    for ui_match in UI_CONTROL_LITERAL_START_RE.finditer(stripped):
        quote_pos = ui_match.end()
        parsed = extract_swift_string_literal(stripped, quote_pos)
        if parsed is None:
            continue
        raw_literal, static_text, _ = parsed
        if ALPHA_OR_CJK_RE.search(static_text):
            line_no = stripped.count("\n", 0, quote_pos) + 1
            hardcoded_violations.append(
                f"{rel}:{line_no}: hardcoded UI literal '{raw_literal.strip()}'"
            )

    hardcoded_violations.extend(_scan_indirect_ui_literals(rel, stripped))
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
        ("glossary_and_forbidden", "sample.trash", "Move to Trash", "移到回收站"),
        ("glossary_and_forbidden", "sample.confirm", "Confirm", "确认"),
        ("glossary_and_forbidden", "error.sample", "The target worktree is dirty.", "目标目录有改动。"),
        ("glossary_and_forbidden", "error.sample", "Invalid buffer state.", "状态无效。"),
        ("glossary_and_forbidden", "error.sample", "No diff available.", "暂无结果。"),
        ("glossary_and_forbidden", "error.sample", "Open in IDE.", "在编辑器打开。"),
        ("glossary_and_forbidden", "error.sample", "Invalid argv passed.", "参数无效。"),
        ("glossary_and_forbidden", "error.sample", "Failed to apply hunk.", "应用失败。"),
        ("single_point_labels", "sample.title", "Settings", "设置与统计"),
        ("single_point_labels", "sample.label", "A / B", "模型 / 思考"),
        ("single_point_labels", "sample.title", "Model / Thought", "模型"),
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
        ("punctuation_units_placeholders", "sample.period", "Saved successfully.", "保存成功"),
        ("punctuation_units_placeholders", "sample.period", "Saved successfully", "保存成功。"),
        ("layout_and_shortcuts", "sample.msg", "Open", "请从右上角选择文件。"),
        ("layout_and_shortcuts", "menu.save", "Save (Cmd+S)", "保存（Cmd+S）"),
    ]
    for expected_cat, key, en, zh in negative_cases:
        total_cases += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if not any(cat == expected_cat for cat, _ in hits):
            failures.append(f"negative case failed to trigger {expected_cat}: {key}='{en}'/'{zh}'")

    positive_entry_cases = [
        ("DiagVersion", "GTK4", "GTK4"),
        ("DiagDetail", "Check buffer and worktree", "检查状态"),
        ("sample.progress", "Loading… (2 MB max)", "正在加载…（上限 2 MB）"),
        ("sample.pending", "Awaiting confirmation", "等待确认"),
        ("sample.abbr", "Est.", "估算"),
        ("sample.sent", "Configuration saved.", "配置已保存。"),
    ]
    for key, en, zh in positive_entry_cases:
        total_cases += 1
        hits = check_entry_rules(glossary, key, en, zh)
        if hits:
            failures.append(f"positive entry case unexpectedly failed ({key}): {hits}")

    negative_swift_cases = [
        ('Text("Count: \\(count)")', "interpolated English prefix in Text"),
        ('Button("Delete \\(item.name)") { }', "interpolated English prefix in Button"),
        ('Text("共 \\(count) 项")', "interpolated Chinese text in Text"),
        ('Toggle("Enable \\(feature)", isOn: $flag)', "interpolated English in Toggle"),
        ('Label("Open \\(doc.title)", systemImage: "doc")', "interpolated English in Label"),
        ('view.help("Show \\(count) items")', "interpolated English in .help"),
        ('alert.informativeText = "Failed: \\(reason)"', "interpolated English in informativeText"),
        ('Text(\n    "Pending: \\(count)"\n)', "multiline interpolated English in Text"),
        ('NSMenuItem(title: "Reload", action: nil, keyEquivalent: "")', "NSMenuItem hardcoded title"),
        ('NSMenu(title: "Workspace")', "NSMenu hardcoded title"),
        ('NSButton(title: "Retry", target: nil, action: nil)', "NSButton hardcoded title"),
        ('NSTextField(labelWithString: "Status")', "NSTextField hardcoded label"),
        ('item.label = "Inspector"', "NSToolbarItem .label assignment"),
        ('item.paletteLabel = "Toggle Sidebar"', "NSToolbarItem .paletteLabel assignment"),
        ('item.toolTip = "Open files"', "NSToolbarItem .toolTip assignment"),
        ('panel.title = "Choose Folder"', "NSOpenPanel .title assignment"),
        ('panel.prompt = "Select"', "NSOpenPanel .prompt assignment"),
        ('button.setAccessibilityLabel("Close panel")', "AppKit setAccessibilityLabel literal"),
        ('Text("""\nLine one\nLine two\n""")', "triple-quoted multiline UI literal"),
        ('func demo() {\n  let title = "mermaid · \\(kind)"\n  Text(title)\n}', "indirect variable hardcoded UI literal"),
        ('func demo() {\n  let label: String = {\n    return "mermaid"\n  }()\n  Label(label, systemImage: "doc")\n}', "indirect closure variable hardcoded UI literal"),
    ]
    for snippet, desc in negative_swift_cases:
        total_cases += 1
        _, violations = scan_swift_source_text("SelfTest.swift", snippet)
        if not violations:
            failures.append(f"negative Swift case failed to trigger ({desc}): {snippet}")

    positive_swift_cases = [
        ('Text("\\(L10n.string("stats.title")) · \\(count)")', "localized interpolation with separator"),
        ('Text("\\(row.completed)/\\(row.total)")', "numeric ratio interpolation"),
        ('Button("\\(L10n.format("stats.export", format))") { }', "localized format call"),
        ('Text("·")', "punctuation-only symbol"),
        ('func demo() {\n  let title = L10n.string("stats.title")\n  Text(title)\n}', "localized variable passed to Text"),
    ]
    for snippet, desc in positive_swift_cases:
        total_cases += 1
        _, violations = scan_swift_source_text("SelfTest.swift", snippet)
        if violations:
            failures.append(f"positive Swift case unexpectedly failed ({desc}): {violations}")

    # Ternary L10n key extraction must capture both branches without leaking condition literals.
    ternary_snippet = (
        'let a = L10n.string(cond ? "alpha.yes" : "alpha.no")\n'
        'let b = L10n.format(kind == "raw" ? "beta.raw" : "beta.formatted", count)\n'
    )
    total_cases += 1
    ternary_keys, ternary_violations = scan_swift_source_text("TernarySelfTest.swift", ternary_snippet)
    expected_ternary = {"alpha.yes", "alpha.no", "beta.raw", "beta.formatted"}
    if ternary_keys != expected_ternary or ternary_violations:
        failures.append(
            f"ternary L10n extraction mismatch: keys={sorted(ternary_keys)}, violations={ternary_violations}"
        )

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
