//! Frameless Markdown, syntax-highlighted code, horizontal-rule table, and patch renderer.

use super::layout::{display_width, truncate_width, wrap_text};
use crate::{
    i18n::{Key, TuiLanguage, callout_title, text},
    theme::Theme,
};
use anulus_core::document::{
    markdown_parser::{
        CodeBlockData, InlineSpan, InlineStyleKind, ParsedBlock, RichTextBlock, TableData,
        parse_document,
    },
    syntax::{SyntaxLineState, SyntaxTokenKind, spans_for_line},
};
use ratatui_core::style::{Modifier, Style};

#[derive(Clone, Debug)]
pub struct StyledSegment {
    pub text: String,
    pub style: Style,
}

#[derive(Clone, Debug)]
pub struct RenderedLine {
    pub segments: Vec<StyledSegment>,
    pub fill_bg: Option<ratatui_core::style::Color>,
}

impl RenderedLine {
    pub fn empty() -> Self {
        Self {
            segments: Vec::new(),
            fill_bg: None,
        }
    }

    pub fn plain(s: impl Into<String>, style: Style) -> Self {
        Self {
            segments: vec![StyledSegment {
                text: s.into(),
                style,
            }],
            fill_bg: None,
        }
    }

    pub fn with_bg(mut self, bg: ratatui_core::style::Color) -> Self {
        self.fill_bg = Some(bg);
        self
    }
}

/// Render Markdown source into styled terminal lines without any 4-sided box borders.
pub fn render_markdown(
    source: &str,
    width: usize,
    theme: &Theme,
    lang: TuiLanguage,
) -> Vec<RenderedLine> {
    let width = width.max(12);
    let doc = parse_document(source, false);
    let mut out = Vec::new();
    for (idx, block) in doc.blocks.iter().enumerate() {
        if idx > 0 {
            out.push(RenderedLine::empty());
        }
        match block {
            ParsedBlock::RichText(rich) => render_rich_block(rich, width, theme, None, &mut out),
            ParsedBlock::Callout(callout) => {
                let heading = callout
                    .custom_title
                    .as_deref()
                    .unwrap_or_else(|| callout_title(lang, callout.kind));
                out.push(RenderedLine {
                    segments: vec![
                        StyledSegment {
                            text: "▍ ".into(),
                            style: Style::default().fg(theme.accent).bg(theme.base),
                        },
                        StyledSegment {
                            text: heading.to_owned(),
                            style: Style::default()
                                .fg(theme.accent)
                                .bg(theme.base)
                                .add_modifier(Modifier::BOLD),
                        },
                    ],
                    fill_bg: None,
                });
                render_rich_block(
                    &callout.body,
                    width.saturating_sub(2),
                    theme,
                    Some("▍ "),
                    &mut out,
                );
            }
            ParsedBlock::Code(code) => render_code_block(code, width, theme, lang, &mut out),
            ParsedBlock::Table(table) => render_table(table, width, theme, &mut out),
            ParsedBlock::Diagram(diagram) => {
                let header = CodeBlockData {
                    language: Some("mermaid".into()),
                    code: diagram.source.clone(),
                    closed: true,
                };
                render_code_block(&header, width, theme, lang, &mut out);
            }
            ParsedBlock::Rule => {
                out.push(RenderedLine::plain(
                    "─".repeat(width.min(64)),
                    Style::default().fg(theme.rule_strong).bg(theme.base),
                ));
            }
        }
    }
    out
}

fn render_rich_block(
    rich: &RichTextBlock,
    width: usize,
    theme: &Theme,
    prefix: Option<&str>,
    out: &mut Vec<RenderedLine>,
) {
    let chars: Vec<char> = rich.text.chars().collect();
    let mut styles = vec![Style::default().fg(theme.fg).bg(theme.base); chars.len()];
    for span in &rich.spans {
        apply_inline_span(&mut styles, span, theme);
    }

    let mut line_start = 0usize;
    let mut pos = 0usize;
    while pos <= chars.len() {
        if pos == chars.len() || chars[pos] == '\n' {
            let line_chars = &chars[line_start..pos];
            let line_styles = &styles[line_start..pos];
            wrap_styled_chars(line_chars, line_styles, width, prefix, theme, out);
            line_start = pos + 1;
        }
        pos += 1;
    }
}

fn apply_inline_span(styles: &mut [Style], span: &InlineSpan, theme: &Theme) {
    let end = span.end.min(styles.len());
    for style in &mut styles[span.start.min(end)..end] {
        *style = match span.kind {
            InlineStyleKind::Heading(_) => style.fg(theme.heading).add_modifier(Modifier::BOLD),
            InlineStyleKind::Bold => style.add_modifier(Modifier::BOLD),
            InlineStyleKind::Italic => style.add_modifier(Modifier::ITALIC),
            InlineStyleKind::Strikethrough => style.add_modifier(Modifier::CROSSED_OUT),
            InlineStyleKind::InlineCode => style.fg(theme.link).bg(theme.chip_bg),
            InlineStyleKind::Link => style.fg(theme.link).add_modifier(Modifier::UNDERLINED),
            InlineStyleKind::Quote => style.fg(theme.muted).add_modifier(Modifier::ITALIC),
            InlineStyleKind::Muted => style.fg(theme.muted),
            InlineStyleKind::TaskChecked => style.fg(theme.ok),
            InlineStyleKind::TaskUnchecked => style.fg(theme.muted),
        };
    }
}

fn wrap_styled_chars(
    chars: &[char],
    styles: &[Style],
    width: usize,
    prefix: Option<&str>,
    theme: &Theme,
    out: &mut Vec<RenderedLine>,
) {
    let prefix_w = prefix.map_or(0, display_width);
    let inner_w = width.saturating_sub(prefix_w).max(1);
    if chars.is_empty() {
        if let Some(p) = prefix {
            out.push(RenderedLine::plain(
                p,
                Style::default().fg(theme.accent).bg(theme.base),
            ));
        } else {
            out.push(RenderedLine::empty());
        }
        return;
    }

    let mut segs: Vec<StyledSegment> = Vec::new();
    let mut used = 0usize;
    let push_prefix = |segs: &mut Vec<StyledSegment>| {
        if let Some(p) = prefix {
            segs.push(StyledSegment {
                text: p.to_owned(),
                style: Style::default().fg(theme.accent).bg(theme.base),
            });
        }
    };
    push_prefix(&mut segs);

    for (&ch, &st) in chars.iter().zip(styles.iter()) {
        let cw = display_width(&ch.to_string());
        if used + cw > inner_w && used > 0 {
            out.push(RenderedLine {
                segments: std::mem::take(&mut segs),
                fill_bg: None,
            });
            push_prefix(&mut segs);
            used = 0;
        }
        if let Some(last) = segs.last_mut()
            && last.style == st
        {
            last.text.push(ch);
        } else {
            segs.push(StyledSegment {
                text: ch.to_string(),
                style: st,
            });
        }
        used += cw;
    }
    if !segs.is_empty() {
        out.push(RenderedLine {
            segments: segs,
            fill_bg: None,
        });
    }
}

fn is_patch_block(code: &CodeBlockData) -> bool {
    if code.language.as_deref().is_some_and(|lang| {
        matches!(
            lang.to_ascii_lowercase().as_str(),
            "patch" | "diff" | "udiff"
        )
    }) {
        return true;
    }
    let mut saw_add = false;
    let mut saw_del = false;
    for line in code.code.lines().take(32) {
        if line.starts_with("@@ ") {
            return true;
        }
        if line.starts_with('+') && !line.starts_with("+++") {
            saw_add = true;
        } else if line.starts_with('-') && !line.starts_with("---") {
            saw_del = true;
        }
    }
    saw_add && saw_del
}

fn render_code_block(
    code: &CodeBlockData,
    width: usize,
    theme: &Theme,
    lang: TuiLanguage,
    out: &mut Vec<RenderedLine>,
) {
    let patch = is_patch_block(code);
    let header_label = if patch {
        text(lang, Key::ViewChangesLabel)
    } else if let Some(l) = code.language.as_deref().filter(|s| !s.is_empty()) {
        l
    } else {
        text(lang, Key::CodePlainLabel)
    };
    out.push(
        RenderedLine::plain(
            format!(" {header_label}"),
            Style::default()
                .fg(theme.muted)
                .bg(theme.mantle)
                .add_modifier(Modifier::BOLD),
        )
        .with_bg(theme.mantle),
    );

    if patch {
        for raw_line in code.code.lines() {
            let (fg, bg) = if raw_line.starts_with('+') && !raw_line.starts_with("+++") {
                (theme.ok, theme.ok_wash)
            } else if raw_line.starts_with('-') && !raw_line.starts_with("---") {
                (theme.err, theme.err_wash)
            } else if raw_line.starts_with("@@ ") {
                (theme.accent, theme.mantle)
            } else {
                (theme.muted, theme.mantle)
            };
            for part in wrap_text(raw_line, width.saturating_sub(2)) {
                out.push(
                    RenderedLine::plain(format!(" {part}"), Style::default().fg(fg).bg(bg))
                        .with_bg(bg),
                );
            }
        }
        return;
    }

    let mut syn_state = SyntaxLineState::default();
    for raw_line in code.code.lines() {
        let spans = spans_for_line(code.language.as_deref(), raw_line, &mut syn_state);
        let chars: Vec<char> = raw_line.chars().collect();
        let mut styles = vec![Style::default().fg(theme.fg).bg(theme.mantle); chars.len()];
        for (kind, start, end) in spans {
            let color = match kind {
                SyntaxTokenKind::Keyword => theme.syn_kw,
                SyntaxTokenKind::String => theme.syn_str,
                SyntaxTokenKind::Comment => theme.syn_comment,
                SyntaxTokenKind::Number => theme.syn_num,
                SyntaxTokenKind::Heading => theme.heading,
            };
            for st in &mut styles[start.min(chars.len())..end.min(chars.len())] {
                *st = st.fg(color);
            }
        }
        if chars.is_empty() {
            out.push(RenderedLine::empty().with_bg(theme.mantle));
            continue;
        }
        let mut segs = vec![StyledSegment {
            text: " ".into(),
            style: Style::default().fg(theme.fg).bg(theme.mantle),
        }];
        let mut used = 1usize;
        let max_w = width.saturating_sub(1).max(1);
        for (&ch, &st) in chars.iter().zip(styles.iter()) {
            let cw = display_width(&ch.to_string());
            if used + cw > max_w {
                out.push(RenderedLine {
                    segments: std::mem::take(&mut segs),
                    fill_bg: Some(theme.mantle),
                });
                segs.push(StyledSegment {
                    text: " ".into(),
                    style: Style::default().fg(theme.fg).bg(theme.mantle),
                });
                used = 1;
            }
            if let Some(last) = segs.last_mut()
                && last.style == st
            {
                last.text.push(ch);
            } else {
                segs.push(StyledSegment {
                    text: ch.to_string(),
                    style: st,
                });
            }
            used += cw;
        }
        out.push(RenderedLine {
            segments: segs,
            fill_bg: Some(theme.mantle),
        });
    }
}

/// Booktabs-style table using horizontal rules only (zero vertical box lines).
fn render_table(table: &TableData, width: usize, theme: &Theme, out: &mut Vec<RenderedLine>) {
    let col_count = table
        .headers
        .len()
        .max(table.rows.iter().map(Vec::len).max().unwrap_or(0));
    if col_count == 0 {
        return;
    }
    let gap = 2usize;
    let total_gap = gap * col_count.saturating_sub(1);
    let col_w = width.saturating_sub(total_gap).max(col_count * 4) / col_count;

    let format_row = |cells: &[anulus_core::document::markdown_parser::TableCell],
                      style: Style|
     -> RenderedLine {
        let mut line = String::new();
        for idx in 0..col_count {
            if idx > 0 {
                line.push_str("  ");
            }
            let raw = cells.get(idx).map_or("", |c| c.text.as_str());
            let clipped = truncate_width(raw, col_w);
            let pad = col_w.saturating_sub(display_width(&clipped));
            line.push_str(&clipped);
            line.push_str(&" ".repeat(pad));
        }
        RenderedLine::plain(line, style)
    };

    if !table.headers.is_empty() {
        out.push(format_row(
            &table.headers,
            Style::default()
                .fg(theme.fg)
                .bg(theme.base)
                .add_modifier(Modifier::BOLD),
        ));
        let rule_w = (col_w * col_count + total_gap).min(width);
        out.push(RenderedLine::plain(
            "─".repeat(rule_w),
            Style::default().fg(theme.rule_strong).bg(theme.base),
        ));
    }
    for row in &table.rows {
        out.push(format_row(
            row,
            Style::default().fg(theme.fg_secondary).bg(theme.base),
        ));
    }
}
