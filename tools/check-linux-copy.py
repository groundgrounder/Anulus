#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Linux GTK4 UI copy lint gate for Anulus.

Validates crates/anulus-gtk/src/i18n.rs, production Rust sources under
crates/anulus-gtk/src/**, and data/io.github.groundgrounder.Anulus.desktop
against tools/copy-glossary.json across all five ui-copy-guidelines gates,
plus built-in positive and negative regression self-tests.
"""

from __future__ import annotations

import json
import re
import sys
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parents[1]
GLOSSARY_PATH = ROOT / "tools/copy-glossary.json"
I18N_PATH = ROOT / "crates/anulus-gtk/src/i18n.rs"
GTK_SRC_DIR = ROOT / "crates/anulus-gtk/src"
DESKTOP_PATH = ROOT / "data/io.github.groundgrounder.Anulus.desktop"

CJK_RANGE_RE = re.compile(r"[\u3400-\u9fff]")
CJK_LATIN_MISSING_SPACE_RE = re.compile(
    r"([\u3400-\u9fff][A-Za-z0-9]|[A-Za-z0-9][\u3400-\u9fff])"
)
CJK_LATIN_DOUBLE_SPACE_RE = re.compile(
    r"([\u3400-\u9fff]  [A-Za-z0-9]|[A-Za-z0-9]  [\u3400-\u9fff])"
)
ELLIPSIS_BAD_RE = re.compile(r"……|\.{3,}")
PLACEHOLDER_RE = re.compile(
    r"%(?:(\d+)\$)?(ll|l|h|hh|z|t|j)?([@dDuUxXoOfeEgGcCsSpFaA])|\{[A-Za-z0-9_]*\}"
)
SHORTCUT_HINT_RE = re.compile(
    r"(?:\(|（)\s*(?:Ctrl|Shift|Alt|Cmd|Option|Command|Esc|F\d+)\b|[⌘⌃⌥]"
)
MENU_ACCEL_RE = re.compile(r"\b(?:Ctrl|Alt|Cmd|Shift)\+")
ASCII_TERM_RE = re.compile(r"^[A-Za-z0-9_.+-]+(?: [A-Za-z0-9_.+-]+)*$")
CODE_FENCE_RE = re.compile(r"```.*?```", re.DOTALL)
INLINE_CODE_RE = re.compile(r"`[^`\n]+`")
FILE_TOKEN_RE = re.compile(r"\b[A-Za-z0-9_.-]+\.[A-Za-z0-9]{1,8}(?::\d+)?\b")
DISALLOWED_EN_UNIT_RE = re.compile(r"\b(?:KiB|MiB|GiB|TiB)\b")
DISALLOWED_ZH_UNITS = ("KiB", "MiB", "GiB", "TiB", "磅", "ＫＢ", "ＭＢ")

# Rule 5 internal implementation / protocol terms that must not leak into regular UI copy
# unless explicitly allowlisted in LINUX_KEY_ALLOWLISTS with an auditable reason.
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

# Auditable allowlist for Linux keys that intentionally name a config file, protocol,
# CLI option, or architecture tier in expert/settings/stats scopes.
LINUX_KEY_ALLOWLISTS: dict[str, tuple[tuple[str, ...], str]] = {
    "CliUsage": (
        ("GTK",),
        "CLI --help usage line prints the executable binary name anulus-gtk",
    ),
    "ProxyError": (
        ("TOML",),
        "Proxy rules editor explicitly validates user-authored TOML syntax",
    ),
    "ProxyRulesHint": (
        ("TOML",),
        "Proxy rules editor explains the TOML configuration format to the user",
    ),
    "SettingsExternalChangeMessage": (
        ("config.toml",),
        "External disk-change banner names config.toml so users can identify the edited file",
    ),
    "ProtocolAcpLabel": (
        ("ACP",),
        "Protocol selector displays the standard ACP engine protocol name",
    ),
    "ProtocolCodexLabel": (
        ("Codex",),
        "Protocol selector displays the Codex engine protocol name",
    ),
    "SettingsCodexOptionsWillClearHint": (
        ("ACP", "Codex"),
        "Protocol-switch warning explains clearing Codex-specific fields when switching to ACP",
    ),
    "SettingsCodexOptionsClearedHint": (
        ("ACP", "Codex"),
        "Protocol-switch notice explains clearing Codex-specific fields on save",
    ),
    "SettingsEngineEnvError": (
        ("ANULUS_",),
        "Validation error names the reserved ANULUS_ environment variable prefix",
    ),
    "SettingsConnectionCapMcp": (
        ("MCP",),
        "Connection test capability badge reports server MCP support",
    ),
    "StatsRoleL1": (
        ("L1",),
        "Compact chart legend label for Level 1 governance tier",
    ),
    "StatsRoleL2": (
        ("L2",),
        "Compact chart legend label for Level 2 governance tier",
    ),
    "StatsRoleL3": (
        ("L3",),
        "Compact chart legend label for Level 3 execution tier",
    ),
    "StatsL3QualityTitle": (
        ("L3",),
        "Statistics quality section scopes execution attribution to L3 runs",
    ),
    "StatsVerifyReworkTooltip": (
        ("L3",),
        "Tooltip contrasts round rework rate with L3 delivery attribution",
    ),
}

# Auditable English single-point exceptions for compound dialog confirmation actions.
LINUX_SINGLE_POINT_ALLOWLIST: dict[str, str] = {
    "CloseSaveQuitBtn": "Standard quit-confirmation dialog action performing save then quit",
    "CloseDiscardQuitBtn": "Standard quit-confirmation dialog action discarding unsaved edits then quitting",
}

EN_SINGLE_POINT_RE = re.compile(r"(?:\band\b|&| / )", re.IGNORECASE)
EN_FORBIDDEN_DIRECTIONS_RE = re.compile(
    r"\b(?:top-right|top-left|bottom-right|bottom-left|upper-right|upper-left|"
    r"lower-right|lower-left|left pane|right pane|left sidebar|right sidebar|"
    r"on the left|on the right|above panel|below panel)\b",
    re.IGNORECASE,
)

SHORTCUT_KEY_SUFFIXES = ("Menu", "Btn", "Tooltip", "Label", "Action")

# Rust UI constructors and setters whose string arguments must come from i18n::text(Key::...).
UI_CALL_NAMES = (
    "Label::new",
    "Label::with_label",
    "Button::with_label",
    "ToggleButton::with_label",
    "CheckButton::with_label",
    "AlertDialog::new",
    "Banner::new",
    "Toast::new",
    "Expander::new",
    "StringList::new",
    "WindowTitle::new",
    "PreferencesGroup::new",
    "ActionRow::new",
    "EntryRow::new",
    "SwitchRow::new",
    "ComboRow::new",
    "StatusPage::new",
    "wrapping_label",
    "wrapping_label_styled",
    "centered_wrapping_label",
    "ellipsized_label",
    "ui::label",
    "MenuAction::new",
    "adw_banner",
    "empty_state",
)

UI_METHOD_NAMES = (
    "set_text",
    "set_label",
    "label",
    "title",
    "set_title",
    "subtitle",
    "set_subtitle",
    "set_tooltip_text",
    "tooltip_text",
    "set_placeholder_text",
    "placeholder_text",
    "set_heading",
    "heading",
    "set_description",
    "description",
    "set_body",
    "body",
    "add_response",
    "initial_name",
    "set_button_label",
    "button_label",
)

KEY_REF_RE = re.compile(r"(?:(?:\bi18n::)|(?<![A-Za-z0-9_:]))Key::([A-Z][A-Za-z0-9_]*)\b")
FILENAME_TEMPLATE_RE = re.compile(r"^[a-z0-9_.-]+\.(?:\{\}|[a-z0-9]+)$")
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


def strip_code_and_placeholders(text: str) -> str:
    stripped = CODE_FENCE_RE.sub(" ", text)
    stripped = INLINE_CODE_RE.sub(" ", stripped)
    stripped = PLACEHOLDER_RE.sub(" ", stripped)
    return stripped


def extract_placeholders(text: str) -> list[str]:
    cleaned = text.replace("%%", "").replace("{{", "").replace("}}", "")
    found: list[str] = []
    for m in PLACEHOLDER_RE.finditer(cleaned):
        found.append(m.group(0))
    return sorted(found)


def unescape_rust_string(raw: str) -> str:
    """Decode Rust string escape sequences."""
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
                    code = int(raw[i + 3 : close], 16)
                    out.append(chr(code))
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


def parse_i18n_resources(text: str) -> list[tuple[str, str, str]]:
    """Parse `Key => ("zh", "en")` entries from crates/anulus-gtk/src/i18n.rs."""
    m = re.search(r"resources!\s*\{", text)
    if not m:
        raise ValueError("resources! macro block not found in i18n.rs")
    start = m.end()
    depth = 1
    i = start
    n = len(text)
    while i < n and depth > 0:
        if text[i] == '"':
            i += 1
            while i < n:
                if text[i] == "\\":
                    i += 2
                elif text[i] == '"':
                    i += 1
                    break
                else:
                    i += 1
            continue
        if text[i] == "{":
            depth += 1
        elif text[i] == "}":
            depth -= 1
        i += 1
    body = text[start : i - 1]
    body = strip_rust_comments(body)

    entry_re = re.compile(
        r'([A-Z][A-Za-z0-9_]*)\s*=>\s*\(\s*"((?:[^"\\]|\\.)*)"\s*,\s*"((?:[^"\\]|\\.)*)"\s*\)',
        re.DOTALL,
    )
    entries: list[tuple[str, str, str]] = []
    for em in entry_re.finditer(body):
        key = em.group(1)
        zh = unescape_rust_string(em.group(2))
        en = unescape_rust_string(em.group(3))
        entries.append((key, zh, en))
    return entries


def check_entry_rules(
    glossary: dict[str, Any],
    key: str,
    zh: str,
    en: str,
) -> list[tuple[str, str]]:
    """Check one bilingual (zh, en) key against Gates 1-4."""
    violations: list[tuple[str, str]] = []
    if not zh.strip():
        violations.append(("coverage_and_hygiene", "empty zh translation"))
    if not en.strip():
        violations.append(("coverage_and_hygiene", "empty en translation"))
    if CJK_RANGE_RE.search(en):
        violations.append(("glossary_and_forbidden", f"CJK characters in en translation '{en}'"))

    is_diagnostic = any(
        key.startswith(prefix) for prefix in glossary.get("diagnostic_scope_prefixes", [])
    )
    glossary_allow = key in glossary.get("key_allowlists", {})
    allowed_rule5_terms = set(LINUX_KEY_ALLOWLISTS.get(key, ((), ""))[0])

    prose_zh = strip_code_and_placeholders(zh)
    prose_en = strip_code_and_placeholders(en)
    prose_zh_no_files = FILE_TOKEN_RE.sub(" ", prose_zh)
    prose_en_no_files = FILE_TOKEN_RE.sub(" ", prose_en)

    # Gate 1: Glossary, forbidden terms, platform exceptions, and Rule 5 internal terms
    if not glossary_allow:
        for term in glossary.get("forbidden", []):
            if term in allowed_rule5_terms:
                continue
            if term_matches(term, prose_zh_no_files):
                violations.append(("glossary_and_forbidden", f"forbidden term '{term}' in zh '{zh}'"))
            if term.isascii() and term_matches(term, prose_en_no_files):
                violations.append(("glossary_and_forbidden", f"forbidden term '{term}' in en '{en}'"))
        for canonical, synonyms in glossary.get("preferred", {}).items():
            for syn in synonyms:
                if term_matches(syn, prose_zh_no_files):
                    violations.append(
                        (
                            "glossary_and_forbidden",
                            f"deprecated synonym '{syn}' (use '{canonical}') in zh '{zh}'",
                        )
                    )
        if not is_diagnostic:
            for diag_term in glossary.get("diagnostic_terms", []):
                if diag_term in allowed_rule5_terms:
                    continue
                if term_matches(diag_term, prose_zh_no_files):
                    violations.append(
                        ("glossary_and_forbidden", f"diagnostic term '{diag_term}' in zh outside diagnostic scope")
                    )
                if term_matches(diag_term, prose_en_no_files):
                    violations.append(
                        ("glossary_and_forbidden", f"diagnostic term '{diag_term}' in en outside diagnostic scope")
                    )

        # Reject macOS-only platform exceptions in Linux copy
        suffixes = glossary.get("single_point_key_suffixes", [])
        named_label = matches_single_point_suffix(key, suffixes)
        for mac_term in glossary.get("platform_exceptions", {}).get("macos", []):
            if mac_term == "好":
                if named_label and zh.strip() == "好":
                    violations.append(
                        ("glossary_and_forbidden", "macOS-only platform exception '好' used on Linux")
                    )
            elif mac_term in prose_zh:
                violations.append(
                    ("glossary_and_forbidden", f"macOS-only platform exception '{mac_term}' in zh '{zh}'")
                )

        # Rule 5 internal / protocol implementation terms (both zh and en)
        for term in RULE5_INTERNAL_TERMS:
            if term in allowed_rule5_terms:
                continue
            if is_diagnostic and term in glossary.get("diagnostic_terms", []):
                continue
            target_zh = prose_zh if "." in term else prose_zh_no_files
            target_en = prose_en if "." in term else prose_en_no_files
            if term_matches(term, target_zh):
                violations.append(
                    ("glossary_and_forbidden", f"Rule 5 internal/protocol term '{term}' in zh '{zh}'")
                )
            if term_matches(term, target_en):
                violations.append(
                    ("glossary_and_forbidden", f"Rule 5 internal/protocol term '{term}' in en '{en}'")
                )

    # Gate 2: Single-point labels (zh and en)
    suffixes = glossary.get("single_point_key_suffixes", [])
    named_label = matches_single_point_suffix(key, suffixes)
    short_label_zh = len(zh) <= 16 and not any(ch in zh for ch in ("。", "？", "！", "，", "；", "\n"))
    sp_allow = (
        key in glossary.get("single_point_allowlist", {})
        or key in LINUX_SINGLE_POINT_ALLOWLIST
    )
    if (named_label or short_label_zh) and not sp_allow:
        for pat in glossary.get("single_point_label_patterns", []):
            if pat in prose_zh:
                violations.append(
                    ("single_point_labels", f"compound pattern '{pat}' in zh label '{zh}'")
                )
    if named_label and not sp_allow:
        m = EN_SINGLE_POINT_RE.search(prose_en)
        if m:
            violations.append(
                ("single_point_labels", f"compound pattern '{m.group(0)}' in en label '{en}'")
            )

    # Gate 3: Punctuation, CJK-ASCII spacing, units, placeholders, zh/en period symmetry
    if "“" in zh or "”" in zh:
        violations.append(("punctuation_units_placeholders", f"curly Chinese quotes in zh '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_zh):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in zh '{zh}'"))
    if ELLIPSIS_BAD_RE.search(prose_en):
        violations.append(("punctuation_units_placeholders", f"invalid ellipsis in en '{en}'"))
    for bad_unit in DISALLOWED_ZH_UNITS:
        if bad_unit in prose_zh:
            violations.append(("punctuation_units_placeholders", f"disallowed unit '{bad_unit}' in zh '{zh}'"))
    en_unit = DISALLOWED_EN_UNIT_RE.search(prose_en)
    if en_unit:
        violations.append(
            ("punctuation_units_placeholders", f"disallowed unit '{en_unit.group(0)}' in en '{en}'")
        )

    short_phrase_zh = len(zh) <= 16 and not any(
        ch in zh.rstrip("。") for ch in ("。", "？", "！", "，", "；")
    )
    if (named_label or short_phrase_zh) and zh.endswith("。"):
        violations.append(
            ("punctuation_units_placeholders", f"trailing period on short zh label/empty state '{zh}'")
        )
    if named_label and en.endswith("."):
        violations.append(
            ("punctuation_units_placeholders", f"trailing period on en label '{en}'")
        )
    # zh/en trailing-period symmetry
    zh_period = zh.endswith("。")
    en_period = en.endswith(".") and not en.endswith("…")
    if zh_period != en_period:
        violations.append(
            (
                "punctuation_units_placeholders",
                f"zh/en trailing period mismatch: zh='{zh}' vs en='{en}'",
            )
        )

    spacing_target = CODE_FENCE_RE.sub("", zh)
    spacing_target = INLINE_CODE_RE.sub("", spacing_target)
    spacing_target = PLACEHOLDER_RE.sub("0", spacing_target)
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

    # Gate 4: Spatial direction words (zh + en) and handwritten shortcuts
    for direction in glossary.get("forbidden_directions", []):
        if direction in prose_zh:
            violations.append(
                ("layout_and_shortcuts", f"forbidden spatial direction '{direction}' in zh '{zh}'")
            )
    en_dir = EN_FORBIDDEN_DIRECTIONS_RE.search(prose_en)
    if en_dir:
        violations.append(
            ("layout_and_shortcuts", f"forbidden spatial direction '{en_dir.group(0)}' in en '{en}'")
        )
    if key.endswith(SHORTCUT_KEY_SUFFIXES):
        if SHORTCUT_HINT_RE.search(zh) or SHORTCUT_HINT_RE.search(en):
            violations.append(
                ("layout_and_shortcuts", f"handwritten parenthesized shortcut in '{key}': '{zh}' / '{en}'")
            )
        if key.endswith("Menu") and (MENU_ACCEL_RE.search(zh) or MENU_ACCEL_RE.search(en)):
            violations.append(
                ("layout_and_shortcuts", f"handwritten accelerator in menu key '{key}'")
            )

    return violations


def strip_rust_comments(text: str) -> str:
    """Remove // and nested /* ... */ comments while preserving string literals and newlines."""
    out: list[str] = []
    i = 0
    n = len(text)
    while i < n:
        # Raw string literal r#*"..."#* or br#*"..."#*
        if text[i] == "r" or (text[i] == "b" and i + 1 < n and text[i + 1] == "r"):
            j = i + (2 if text[i] == "b" else 1)
            hashes = 0
            while j < n and text[j] == "#":
                hashes += 1
                j += 1
            if j < n and text[j] == '"':
                # Only treat as raw string if not preceded by identifier char
                if i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_"):
                    end_delim = '"' + "#" * hashes
                    close = text.find(end_delim, j + 1)
                    if close == -1:
                        out.append(text[i:])
                        break
                    out.append(text[i : close + len(end_delim)])
                    i = close + len(end_delim)
                    continue
        # Normal or byte string literal
        if text[i] == '"':
            out.append('"')
            i += 1
            while i < n:
                ch = text[i]
                out.append(ch)
                if ch == "\\" and i + 1 < n:
                    out.append(text[i + 1])
                    i += 2
                    continue
                if ch == '"':
                    i += 1
                    break
                i += 1
            continue
        # Char literal like '"' or '\''
        if text[i] == "'" and i + 2 < n:
            if text[i + 1] == "\\" and i + 3 < n:
                # Escaped char literal like '\'' or '\n' or '\u{...}'
                k = i + 2
                if text[k] == "u" and k + 1 < n and text[k + 1] == "{":
                    end_q = text.find("'", k + 2)
                    if end_q != -1 and end_q - i <= 14:
                        out.append(text[i : end_q + 1])
                        i = end_q + 1
                        continue
                elif i + 3 < n and text[i + 3] == "'":
                    out.append(text[i : i + 4])
                    i += 4
                    continue
            elif text[i + 1] != "\n" and text[i + 2] == "'":
                out.append(text[i : i + 3])
                i += 3
                continue
        # Line comment
        if text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
            continue
        # Block comment (Rust supports nesting)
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


def skip_rust_string(text: str, pos: int) -> int:
    """Given `pos` at opening `"` or raw-string `r`, return index just after closing delimiter."""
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


def strip_cfg_test_items(code: str) -> str:
    """Replace `#[cfg(test)]` annotated items/statements with equivalent newlines."""
    out: list[str] = []
    i = 0
    n = len(code)
    cfg_re = re.compile(r"#\[\s*cfg\s*\(\s*test\s*\)\s*\]")
    while i < n:
        # Don't match inside string literals
        if code[i] == '"':
            end = skip_rust_string(code, i)
            out.append(code[i:end])
            i = end
            continue
        if (code[i] == "r" or (code[i] == "b" and i + 1 < n and code[i + 1] == "r")) and (
            i == 0 or not (code[i - 1].isalnum() or code[i - 1] == "_")
        ):
            j = i + (2 if code[i] == "b" else 1)
            while j < n and code[j] == "#":
                j += 1
            if j < n and code[j] == '"':
                end = skip_rust_string(code, i)
                out.append(code[i:end])
                i = end
                continue
        m = cfg_re.match(code, i)
        if not m:
            out.append(code[i])
            i += 1
            continue
        # Skip chained attributes #[...] following #[cfg(test)], then skip the annotated item/field/stmt.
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
        # Now skip until the terminating `;`, `,` (for struct fields at depth 0), or matching `}`
        brace_depth = 0
        paren_depth = 0
        bracket_depth = 0
        saw_brace = False
        while k < n:
            ch = code[k]
            if ch == '"':
                k = skip_rust_string(code, k)
                continue
            if (ch == "r" or (ch == "b" and k + 1 < n and code[k + 1] == "r")) and (
                k == 0 or not (code[k - 1].isalnum() or code[k - 1] == "_")
            ):
                j = k + (2 if ch == "b" else 1)
                while j < n and code[j] == "#":
                    j += 1
                if j < n and code[j] == '"':
                    k = skip_rust_string(code, k)
                    continue
            if ch == "{":
                brace_depth += 1
                saw_brace = True
            elif ch == "}":
                if brace_depth == 0:
                    # Struct field without trailing comma right before enclosing `}`
                    break
                brace_depth -= 1
                if brace_depth == 0 and paren_depth == 0 and bracket_depth == 0 and saw_brace:
                    k += 1
                    # Optional trailing semicolon or comma (e.g. `#[cfg(test)] { ... };` or field)
                    while k < n and code[k] in " \t":
                        k += 1
                    if k < n and code[k] in ";,":
                        k += 1
                    break
            elif ch == "(":
                paren_depth += 1
            elif ch == ")":
                paren_depth = max(0, paren_depth - 1)
            elif ch == "[":
                bracket_depth += 1
            elif ch == "]":
                bracket_depth = max(0, bracket_depth - 1)
            elif brace_depth == 0 and paren_depth == 0 and bracket_depth == 0 and ch in ";,":
                k += 1
                break
            k += 1
        out.append("\n" * code[i:k].count("\n"))
        i = k
    return "".join(out)


def extract_balanced_parens(text: str, open_pos: int) -> tuple[str, int] | None:
    """Return `(inside_text, end_index_after_close_paren)` for `(` at `open_pos`."""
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
        if (ch == "r" or (ch == "b" and i + 1 < n and text[i + 1] == "r")) and (
            i == 0 or not (text[i - 1].isalnum() or text[i - 1] == "_")
        ):
            j = i + (2 if ch == "b" else 1)
            while j < n and text[j] == "#":
                j += 1
            if j < n and text[j] == '"':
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


def split_top_level_args(arg_str: str) -> list[str]:
    args: list[str] = []
    cur: list[str] = []
    i = 0
    n = len(arg_str)
    depth = 0
    while i < n:
        ch = arg_str[i]
        if ch == '"':
            end = skip_rust_string(arg_str, i)
            cur.append(arg_str[i:end])
            i = end
            continue
        if (ch == "r" or (ch == "b" and i + 1 < n and arg_str[i + 1] == "r")) and (
            i == 0 or not (arg_str[i - 1].isalnum() or arg_str[i - 1] == "_")
        ):
            j = i + (2 if ch == "b" else 1)
            while j < n and arg_str[j] == "#":
                j += 1
            if j < n and arg_str[j] == '"':
                end = skip_rust_string(arg_str, i)
                cur.append(arg_str[i:end])
                i = end
                continue
        if ch in "([{":
            depth += 1
            cur.append(ch)
        elif ch in ")]}":
            depth = max(0, depth - 1)
            cur.append(ch)
        elif ch == "," and depth == 0:
            part = "".join(cur).strip()
            if part:
                args.append(part)
            cur = []
        else:
            cur.append(ch)
        i += 1
    tail = "".join(cur).strip()
    if tail:
        args.append(tail)
    return args


def extract_string_literal_value(expr: str) -> str | None:
    expr = expr.strip()
    if expr.startswith("&"):
        expr = expr[1:].strip()
    if expr.startswith('"') and expr.endswith('"') and skip_rust_string(expr, 0) == len(expr):
        return unescape_rust_string(expr[1:-1])
    if expr.startswith("r"):
        j = 1
        hashes = 0
        while j < len(expr) and expr[j] == "#":
            hashes += 1
            j += 1
        if j < len(expr) and expr[j] == '"' and skip_rust_string(expr, 0) == len(expr):
            return expr[j + 1 : len(expr) - 1 - hashes]
    return None


def inspect_ui_arg_expr(expr: str) -> list[str]:
    """Return hardcoded alphabetic UI string literals inside a Rust UI argument expression."""
    expr = expr.strip()
    if not expr:
        return []
    # Allow explicit i18n::text(...) or text(...) calls
    if re.match(r"^(?:&)?(?:(?:crate::)?i18n::)?text\s*\(", expr):
        return []
    # Unwrap Some(...) / &...
    if expr.startswith("&"):
        return inspect_ui_arg_expr(expr[1:])
    if expr.startswith("Some(") and expr.endswith(")"):
        return inspect_ui_arg_expr(expr[5:-1])
    # Direct string literal
    lit = extract_string_literal_value(expr)
    if lit is not None:
        if re.search(r"[A-Za-z\u3400-\u9fff]", lit):
            return [lit]
        return []
    # format!(...) macro: inspect first format string static text AND recursive args
    fmt_m = re.match(r"^format!\s*\(", expr)
    if fmt_m:
        parsed = extract_balanced_parens(expr, fmt_m.end() - 1)
        if parsed is not None:
            fmt_args = split_top_level_args(parsed[0])
            if fmt_args:
                hits: list[str] = []
                fmt_lit = extract_string_literal_value(fmt_args[0])
                if fmt_lit is not None:
                    static_text = FORMAT_SPEC_RE.sub(" ", fmt_lit)
                    if re.search(r"[A-Za-z\u3400-\u9fff]", static_text):
                        hits.append(fmt_lit)
                for extra in fmt_args[1:]:
                    hits.extend(inspect_ui_arg_expr(extra))
                return hits
    # Array literal &[...] (e.g. StringList::new(&["Hardcoded"]))
    if expr.startswith("[") and expr.endswith("]"):
        hits = []
        for elem in split_top_level_args(expr[1:-1]):
            hits.extend(inspect_ui_arg_expr(elem))
        return hits
    return []


UI_CALL_PATTERN = re.compile(
    r"(?:\b(?:" + "|".join(re.escape(c) for c in UI_CALL_NAMES) + r")\s*\("
    r"|\.(?:" + "|".join(re.escape(m) for m in UI_METHOD_NAMES) + r")\s*\()"
)


def iter_rust_string_literals(code: str) -> list[tuple[int, str]]:
    """Yield `(offset, decoded_value)` for all string literals in comment-stripped Rust code."""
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


def scan_rust_source_text(rel: str, text: str, is_i18n_file: bool = False) -> tuple[set[str], list[str]]:
    """Scan one Rust source file for referenced Key::* variants and hardcoded UI copy."""
    stripped = strip_cfg_test_items(strip_rust_comments(text))
    used_keys: set[str] = set()
    violations: list[str] = []

    if is_i18n_file:
        # i18n.rs may reference Key::* inside helper functions like role(), but exclude resources!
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
        for km in KEY_REF_RE.finditer(non_macro):
            used_keys.add(km.group(1))
        return used_keys, violations

    for km in KEY_REF_RE.finditer(stripped):
        used_keys.add(km.group(1))

    # 1. Reject any non-comment CJK string literals in production Rust files.
    for offset, lit in iter_rust_string_literals(stripped):
        if CJK_RANGE_RE.search(lit):
            line_no = stripped.count("\n", 0, offset) + 1
            violations.append(f"{rel}:{line_no}: hardcoded CJK string literal '{lit}'")

    # 2. Reject hardcoded English UI literals in constructors, setters, and format! arguments.
    for cm in UI_CALL_PATTERN.finditer(stripped):
        call_token = cm.group(0).rstrip("( \t\n")
        open_pos = cm.end() - 1
        parsed = extract_balanced_parens(stripped, open_pos)
        if parsed is None:
            continue
        arg_str, _ = parsed
        args = split_top_level_args(arg_str)
        # Skip non-display identifier/class/icon arguments for specific signatures
        if call_token.endswith(".add_response"):
            check_args = args[1:]
        elif call_token.endswith("empty_state"):
            check_args = args[1:]  # arg 0 is icon_name
        elif call_token.endswith("adw_banner"):
            check_args = args[:1]  # arg 1 is Option<Key>, arg 2 is Option<css_class>
        elif call_token.endswith(
            (
                "wrapping_label_styled",
                "centered_wrapping_label",
                "ellipsized_label",
                "ui::label",
            )
        ):
            check_args = args[:1]  # arg 1 is css classes slice
        elif call_token.endswith("MenuAction::new"):
            check_args = args[1:2]  # arg 0 is action id, arg 1 is user-visible label
        elif call_token.endswith("AlertDialog::new"):
            check_args = args
        else:
            check_args = args
        for arg in check_args:
            for bad in inspect_ui_arg_expr(arg):
                if call_token.endswith(".initial_name") and FILENAME_TEMPLATE_RE.fullmatch(bad):
                    continue
                line_no = stripped.count("\n", 0, open_pos) + 1
                violations.append(
                    f"{rel}:{line_no}: hardcoded UI literal '{bad}' in {call_token}(...)"
                )

    return used_keys, violations


def scan_rust_sources(src_dir: Path) -> tuple[set[str], list[str], int]:
    used_keys: set[str] = set()
    violations: list[str] = []
    file_count = 0

    for rs_file in sorted(src_dir.rglob("*.rs")):
        if rs_file.name == "tests.rs":
            continue
        file_count += 1
        rel = str(rs_file.relative_to(ROOT))
        keys, file_viols = scan_rust_source_text(
            rel,
            rs_file.read_text(encoding="utf-8"),
            is_i18n_file=(rs_file.resolve() == I18N_PATH.resolve()),
        )
        used_keys.update(keys)
        violations.extend(file_viols)

    return used_keys, violations, file_count


def check_desktop_entry(glossary: dict[str, Any], text: str, path_label: str) -> list[str]:
    violations: list[str] = []
    fields: dict[str, str] = {}
    for line in text.splitlines():
        s = line.strip()
        if not s or s.startswith("#") or s.startswith("["):
            continue
        if "=" in s:
            k, v = s.split("=", 1)
            fields[k.strip()] = v.strip()

    for req in ("Name", "Comment"):
        if not fields.get(req):
            violations.append(f"{path_label}: missing required desktop field '{req}'")

    for k, val in fields.items():
        base = k.split("[", 1)[0]
        if base not in ("Name", "GenericName", "Comment"):
            continue
        is_zh = "[zh" in k
        if ELLIPSIS_BAD_RE.search(val):
            violations.append(f"{path_label}: invalid ellipsis in {k}='{val}'")
        for term in glossary.get("forbidden", []):
            if (is_zh or term.isascii()) and term_matches(term, val):
                violations.append(f"{path_label}: forbidden term '{term}' in {k}='{val}'")
        for term in RULE5_INTERNAL_TERMS:
            if term_matches(term, val):
                violations.append(f"{path_label}: Rule 5 internal term '{term}' in {k}='{val}'")
        if is_zh:
            for d in glossary.get("forbidden_directions", []):
                if d in val:
                    violations.append(f"{path_label}: forbidden direction '{d}' in {k}='{val}'")
        else:
            if EN_FORBIDDEN_DIRECTIONS_RE.search(val):
                violations.append(f"{path_label}: forbidden direction in {k}='{val}'")
            if DISALLOWED_EN_UNIT_RE.search(val):
                violations.append(f"{path_label}: disallowed unit in {k}='{val}'")
    return violations


def run_self_tests(glossary: dict[str, Any]) -> tuple[list[str], int]:
    failures: list[str] = []
    total = 0

    negative_entries = [
        ("glossary_and_forbidden", "SampleBtn", "一键保存", "Save"),
        ("glossary_and_forbidden", "SampleLabel", "工作空间", "Workspace"),
        ("glossary_and_forbidden", "SampleInfo", "GTK4", "GTK4"),
        ("glossary_and_forbidden", "SampleMenu", "移到废纸篓", "Move to Trash"),
        ("glossary_and_forbidden", "ConfirmBtn", "好", "OK"),
        ("glossary_and_forbidden", "SampleErr", "目标目录有改动。", "The target Git worktree has changes."),
        ("glossary_and_forbidden", "SampleHint", "编辑 TOML 文件。", "Edit the TOML file."),
        ("glossary_and_forbidden", "SampleLabel", "连接 MCP 服务", "Connect MCP"),
        ("single_point_labels", "SampleTitle", "设置与统计", "Settings"),
        ("single_point_labels", "SampleLabel", "模型 / 思考", "Model"),
        ("single_point_labels", "SampleTitle", "设置", "Settings and Statistics"),
        ("single_point_labels", "SampleSection", "模型", "Models & Thinking"),
        ("punctuation_units_placeholders", "SampleMsg", "读取2 KiB...", "Read 2 KB"),
        ("punctuation_units_placeholders", "SampleMsg", "正在加载…", "Loading..."),
        ("punctuation_units_placeholders", "SampleMsg", "仅支持 2 MB 文件", "Maximum 2 MiB file"),
        ("punctuation_units_placeholders", "SampleMsg", "“文件”", "File"),
        ("punctuation_units_placeholders", "SampleLabel", "保存。", "Save"),
        ("punctuation_units_placeholders", "FileEmpty", "此文件夹为空。", "This folder is empty."),
        ("punctuation_units_placeholders", "SampleMsg", "模型  GPT", "Model GPT"),
        ("punctuation_units_placeholders", "SampleMsg", "文件过大，无法预览", "File is too large."),
        ("punctuation_units_placeholders", "SampleMsg", "输入无效，请重试。", "Invalid input"),
        ("punctuation_units_placeholders", "SampleFmt", "第 {0} 行", "Line %lld"),
        ("layout_and_shortcuts", "SampleMsg", "请从右上角选择文件。", "Select a file."),
        ("layout_and_shortcuts", "SampleMsg", "选择文件。", "Choose a file from the top-right corner."),
        ("layout_and_shortcuts", "SaveMenu", "保存（Ctrl+S）", "Save (Ctrl+S)"),
        ("layout_and_shortcuts", "StopTooltip", "停止 (Esc)", "Stop (Esc)"),
    ]
    for expected_cat, key, zh, en in negative_entries:
        total += 1
        hits = check_entry_rules(glossary, key, zh, en)
        if not any(cat == expected_cat for cat, _ in hits):
            failures.append(f"negative entry failed to trigger {expected_cat}: {key}='{zh}'/'{en}'")

    positive_entries = [
        ("DiagVersion", "GTK4", "GTK4"),
        ("SampleProgress", "正在加载…（上限 2 MB）", "Loading… (2 MB max)"),
        ("SampleErr", "所选内容无效，请重试。", "Invalid selection. Please try again."),
        ("FileLargeMessage", "文件过大，无法预览", "This file exceeds the preview size limit"),
        ("ProxyRulesHint", "使用 TOML 编辑代理配置。每条规则可匹配工具。", "Edit proxy rules in TOML. Rules match tools."),
        ("CloseSaveQuitBtn", "保存并退出", "Save and Quit"),
    ]
    for key, zh, en in positive_entries:
        total += 1
        hits = check_entry_rules(glossary, key, zh, en)
        if hits:
            failures.append(f"positive entry unexpectedly failed ({key}): {hits}")

    negative_rust_cases = [
        ('fn f() { label.set_text("Hello"); }', "hardcoded English in set_text"),
        ('fn f() { let _ = "散落中文"; }', "hardcoded CJK literal"),
        ('fn f() { let _ = gtk4::Label::new(Some("Hardcoded")); }', "Label::new literal"),
        ('fn f() { let _ = adw::Banner::new("Notice"); }', "Banner::new literal"),
        ('fn f() { let _ = adw::StatusPage::builder().title("Empty").build(); }', "StatusPage title literal"),
        ('fn f() { entry.set_placeholder_text(Some("Search here")); }', "set_placeholder_text literal"),
        ('fn f() { dialog.set_heading(Some("Confirm")); }', "set_heading literal"),
        ('fn f() { label.set_text(&format!("Pending: {count}")); }', "format! hardcoded English prefix"),
        ('fn f() { let _ = ui::empty_state("icon-symbolic", "No items", None); }', "ui::empty_state literal"),
        ('fn f() { let _ = adw::PreferencesGroup::builder().title("General").build(); }', "PreferencesGroup title literal"),
        ('fn f() { let _ = ui::MenuAction::new("delete", "Delete", true, || {}); }', "MenuAction::new literal"),
    ]
    for snippet, desc in negative_rust_cases:
        total += 1
        _, viols = scan_rust_source_text("SelfTest.rs", snippet)
        if not viols:
            failures.append(f"negative Rust case failed to trigger ({desc}): {snippet}")

    positive_rust_cases = [
        ('fn f() { label.set_text(text(Key::SaveBtn)); }', "localized text(Key::...)"),
        ('fn f() { label.set_text(&format!("{} · {n}", text(Key::StatsTitle))); }', "format! with localized text and separator"),
        ('fn f() { label.set_text(""); }', "empty string"),
        ('// 注释里的中文和 English\nfn f() { let _ = ui::empty_state("folder-symbolic", text(Key::FileEmpty), None); }', "comment CJK + localized empty_state"),
        ('fn f(k: gdk::Key) -> bool { k == gdk::Key::Escape }', "gdk::Key ignored for i18n Key check"),
        ('#[cfg(test)]\nmod tests {\n    fn demo() { let _ = "测试中文"; label.set_text("Test only"); }\n}\n', "cfg(test) module ignored"),
    ]
    for snippet, desc in positive_rust_cases:
        total += 1
        _, viols = scan_rust_source_text("SelfTest.rs", snippet)
        if viols:
            failures.append(f"positive Rust case unexpectedly failed ({desc}): {viols}")

    # Desktop entry negative & positive tests
    total += 1
    bad_desktop = "[Desktop Entry]\nName=Anulus\nComment=Inspect Git worktree diff in top-right\n"
    if not check_desktop_entry(glossary, bad_desktop, "test.desktop"):
        failures.append("negative desktop entry failed to trigger")

    total += 1
    good_desktop = "[Desktop Entry]\nName=Anulus\nComment=Layered multi-agent governance workspace\n"
    if check_desktop_entry(glossary, good_desktop, "test.desktop"):
        failures.append("positive desktop entry unexpectedly failed")

    return failures, total


def main() -> int:
    glossary = json.loads(GLOSSARY_PATH.read_text(encoding="utf-8"))
    entries = parse_i18n_resources(I18N_PATH.read_text(encoding="utf-8"))

    errors: list[str] = []
    if not entries:
        errors.append("[coverage_and_hygiene] no resources parsed from i18n.rs")

    seen_keys: set[str] = set()
    for key, zh, en in entries:
        if key in seen_keys:
            errors.append(f"[coverage_and_hygiene] duplicate key in i18n.rs: {key}")
        seen_keys.add(key)
        for cat, msg in check_entry_rules(glossary, key, zh, en):
            errors.append(f"[{cat}] {key}: {msg}")

    # Validate allowlists stay auditable and refer to real keys
    for section in ("single_point_allowlist", "key_allowlists"):
        for key, reason in glossary.get(section, {}).items():
            if not isinstance(reason, str) or not reason.strip():
                errors.append(f"[glossary_and_forbidden] {section}.{key} missing audit reason")
            if key not in seen_keys:
                errors.append(f"[coverage_and_hygiene] {section}.{key} does not exist in i18n.rs")
    for key, (terms, reason) in LINUX_KEY_ALLOWLISTS.items():
        if not terms or not reason.strip():
            errors.append(f"[glossary_and_forbidden] LINUX_KEY_ALLOWLISTS.{key} missing terms or reason")
        if key not in seen_keys:
            errors.append(f"[coverage_and_hygiene] LINUX_KEY_ALLOWLISTS.{key} does not exist in i18n.rs")
    for key, reason in LINUX_SINGLE_POINT_ALLOWLIST.items():
        if not reason.strip():
            errors.append(f"[single_point_labels] LINUX_SINGLE_POINT_ALLOWLIST.{key} missing reason")
        if key not in seen_keys:
            errors.append(f"[coverage_and_hygiene] LINUX_SINGLE_POINT_ALLOWLIST.{key} does not exist in i18n.rs")

    used_keys, hardcoded, file_count = scan_rust_sources(GTK_SRC_DIR)
    dead_keys = sorted(seen_keys - used_keys)
    missing_keys = sorted(used_keys - seen_keys)
    for key in dead_keys:
        errors.append(f"[coverage_and_hygiene] dead key in i18n.rs: {key}")
    for key in missing_keys:
        errors.append(f"[coverage_and_hygiene] unknown Key reference in Rust source: {key}")
    for item in hardcoded:
        errors.append(f"[coverage_and_hygiene] {item}")

    desktop_viols = check_desktop_entry(
        glossary,
        DESKTOP_PATH.read_text(encoding="utf-8"),
        str(DESKTOP_PATH.relative_to(ROOT)),
    )
    for item in desktop_viols:
        errors.append(f"[coverage_and_hygiene] {item}")

    self_test_errors, total_self_tests = run_self_tests(glossary)
    for item in self_test_errors:
        errors.append(f"[self_test] {item}")

    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        print(f"FAIL: {len(errors)} Linux UI copy gate violations", file=sys.stderr)
        return 1

    print(
        f"PASS: Linux copy gate verified {len(seen_keys)} bilingual keys across {file_count} Rust files + .desktop, "
        f"0 dead keys, 0 hardcoded UI literals, {total_self_tests}/{total_self_tests} negative/positive self-tests"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
