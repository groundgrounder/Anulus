use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

/// Hard upper bound on Markdown bytes accepted by `parse_document` to guard against OOM/CPU abuse.
pub const MAX_MARKDOWN_INPUT_BYTES: usize = 2 * 1024 * 1024;
/// Upper bound on frontmatter header bytes before giving up on a closing delimiter.
const MAX_FRONTMATTER_BYTES: usize = 64 * 1024;
const MAX_YAML_LIST_DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    pub fn parse_tag(tag: &str) -> Option<Self> {
        match tag.trim().to_ascii_uppercase().as_str() {
            "NOTE" => Some(Self::Note),
            "TIP" => Some(Self::Tip),
            "IMPORTANT" => Some(Self::Important),
            "WARNING" => Some(Self::Warning),
            "CAUTION" => Some(Self::Caution),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDocument {
    pub frontmatter: Vec<(String, String)>,
    pub blocks: Vec<ParsedBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedBlock {
    RichText(RichTextBlock),
    Callout(CalloutBlock),
    Code(CodeBlockData),
    Table(TableData),
    Diagram(DiagramBlockData),
    Rule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InlineStyleKind {
    Heading(u8),
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    Link,
    Quote,
    Muted,
    TaskChecked,
    TaskUnchecked,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InlineSpan {
    pub start: usize,
    pub end: usize,
    pub kind: InlineStyleKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub start: usize,
    pub end: usize,
    pub destination: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParagraphMeta {
    pub start: usize,
    pub end: usize,
    pub indent_level: u8,
    pub heading_level: Option<u8>,
    pub is_quote: bool,
    pub is_list_item: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RichTextBlock {
    pub text: String,
    pub spans: Vec<InlineSpan>,
    pub links: Vec<LinkSpan>,
    pub paragraphs: Vec<ParagraphMeta>,
}

impl RichTextBlock {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalloutBlock {
    pub kind: CalloutKind,
    pub custom_title: Option<String>,
    pub body: RichTextBlock,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeBlockData {
    pub language: Option<String>,
    pub code: String,
    pub closed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TableAlignment {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TableCell {
    pub text: String,
    pub spans: Vec<InlineSpan>,
    pub links: Vec<LinkSpan>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TableData {
    pub alignments: Vec<TableAlignment>,
    pub headers: Vec<TableCell>,
    pub rows: Vec<Vec<TableCell>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagramBlockData {
    pub ordinal: usize,
    pub source: String,
    pub standalone: bool,
}

pub fn parse_document(source: &str, mmd: bool) -> ParsedDocument {
    let bounded = if source.len() > MAX_MARKDOWN_INPUT_BYTES {
        &source[..source.floor_char_boundary(MAX_MARKDOWN_INPUT_BYTES)]
    } else {
        source
    };

    if mmd {
        return ParsedDocument {
            frontmatter: Vec::new(),
            blocks: vec![ParsedBlock::Diagram(DiagramBlockData {
                ordinal: 1,
                source: bounded.to_owned(),
                standalone: true,
            })],
        };
    }

    let (frontmatter, body) = parse_frontmatter(bounded);
    let tail_fence_unclosed = has_unclosed_tail_fence(body);

    // Strictly omit ENABLE_MATH so `$...$` and `$$...$$` remain literal text.
    let options = Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TABLES
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_FOOTNOTES;

    let events: Vec<Event<'_>> = Parser::new_ext(body, options).collect();
    let total_code_blocks = events
        .iter()
        .filter(|event| matches!(event, Event::Start(Tag::CodeBlock(_))))
        .count();

    let mut walker = BlockWalker::new(total_code_blocks, tail_fence_unclosed);
    walker.walk(&events);
    let blocks = walker.finish();

    ParsedDocument {
        frontmatter,
        blocks,
    }
}

pub fn parse_frontmatter(source: &str) -> (Vec<(String, String)>, &str) {
    let stripped = source.strip_prefix('\u{feff}').unwrap_or(source);
    let Some(after_open) = stripped
        .strip_prefix("---\n")
        .or_else(|| stripped.strip_prefix("---\r\n"))
    else {
        return (Vec::new(), source);
    };

    let mut offset = 0usize;
    let mut closing_end = None;
    let mut raw_lines = Vec::new();
    for segment in after_open.split_inclusive('\n') {
        let trimmed = segment.trim_end_matches(['\r', '\n']).trim();
        if trimmed == "---" || trimmed == "..." {
            closing_end = Some(offset + segment.len());
            break;
        }
        offset += segment.len();
        if offset > MAX_FRONTMATTER_BYTES {
            return (Vec::new(), source);
        }
        raw_lines.push(segment.trim_end_matches(['\r', '\n']));
    }

    let Some(body_start) = closing_end else {
        return (Vec::new(), source);
    };

    let mut entries: Vec<(String, String)> = Vec::new();
    let mut pending_list_key: Option<String> = None;
    let mut pending_list_items: Vec<String> = Vec::new();

    let flush_list =
        |key: &mut Option<String>, items: &mut Vec<String>, entries: &mut Vec<(String, String)>| {
            if let Some(k) = key.take() {
                entries.push((k, items.join(", ")));
                items.clear();
            }
        };

    for line in raw_lines {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ")
            && pending_list_key.is_some()
        {
            pending_list_items.push(unquote_yaml(item));
            continue;
        }
        flush_list(&mut pending_list_key, &mut pending_list_items, &mut entries);
        if let Some((key, value)) = line.split_once(':') {
            let key = key.trim();
            if key.is_empty() {
                continue;
            }
            let value = value.trim();
            if value.is_empty() {
                pending_list_key = Some(key.to_owned());
            } else {
                entries.push((key.to_owned(), unquote_yaml(value)));
            }
        }
    }
    flush_list(&mut pending_list_key, &mut pending_list_items, &mut entries);

    if entries.is_empty() {
        return (Vec::new(), source);
    }

    (entries, &after_open[body_start..])
}

fn unquote_yaml(value: &str) -> String {
    unquote_yaml_bounded(value, 0)
}

fn unquote_yaml_bounded(value: &str, depth: usize) -> String {
    let trimmed = value.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].to_owned()
    } else if depth < MAX_YAML_LIST_DEPTH && trimmed.starts_with('[') && trimmed.ends_with(']') {
        trimmed[1..trimmed.len() - 1]
            .split(',')
            .map(|part| unquote_yaml_bounded(part, depth + 1))
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    } else {
        trimmed.to_owned()
    }
}

pub fn has_unclosed_tail_fence(source: &str) -> bool {
    let mut open: Option<(char, usize)> = None;
    for line in source.lines() {
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent > 3 {
            continue;
        }
        let rest = &line[indent..];
        let first = rest.chars().next();
        if let Some((fence_char, fence_len)) = open {
            if first == Some(fence_char) {
                let run = rest.chars().take_while(|c| *c == fence_char).count();
                if run >= fence_len && rest[run..].trim().is_empty() {
                    open = None;
                }
            }
        } else if matches!(first, Some('`' | '~')) {
            let fence_char = first.unwrap();
            let run = rest.chars().take_while(|c| *c == fence_char).count();
            if run >= 3 {
                let info = &rest[run..];
                if fence_char == '`' && info.contains('`') {
                    continue;
                }
                open = Some((fence_char, run));
            }
        }
    }
    open.is_some()
}

#[derive(Default)]
struct RichBuilder {
    text: String,
    char_len: usize,
    spans: Vec<InlineSpan>,
    links: Vec<LinkSpan>,
    paragraphs: Vec<ParagraphMeta>,
    style_stack: Vec<(InlineStyleKind, usize)>,
    link_stack: Vec<(String, usize)>,
    para_start: Option<(usize, u8, Option<u8>, bool, bool)>,
}

impl RichBuilder {
    fn take_block(&mut self) -> Option<RichTextBlock> {
        self.end_paragraph();
        if self.text.trim().is_empty() {
            self.clear();
            return None;
        }
        let block = RichTextBlock {
            text: std::mem::take(&mut self.text),
            spans: std::mem::take(&mut self.spans),
            links: std::mem::take(&mut self.links),
            paragraphs: std::mem::take(&mut self.paragraphs),
        };
        self.clear();
        Some(block)
    }

    fn clear(&mut self) {
        self.text.clear();
        self.char_len = 0;
        self.spans.clear();
        self.links.clear();
        self.paragraphs.clear();
        self.style_stack.clear();
        self.link_stack.clear();
        self.para_start = None;
    }

    fn ensure_paragraph(
        &mut self,
        indent_level: u8,
        heading_level: Option<u8>,
        is_quote: bool,
        is_list_item: bool,
    ) {
        if self.para_start.is_some() {
            return;
        }
        if !self.text.is_empty() {
            self.push_raw("\n");
        }
        self.para_start = Some((
            self.char_len,
            indent_level,
            heading_level,
            is_quote,
            is_list_item,
        ));
    }

    fn end_paragraph(&mut self) {
        if let Some((start, indent_level, heading_level, is_quote, is_list_item)) =
            self.para_start.take()
            && self.char_len > start
        {
            self.paragraphs.push(ParagraphMeta {
                start,
                end: self.char_len,
                indent_level,
                heading_level,
                is_quote,
                is_list_item,
            });
            if is_quote {
                self.spans.push(InlineSpan {
                    start,
                    end: self.char_len,
                    kind: InlineStyleKind::Quote,
                });
            }
            if let Some(level) = heading_level {
                self.spans.push(InlineSpan {
                    start,
                    end: self.char_len,
                    kind: InlineStyleKind::Heading(level),
                });
            }
        }
    }

    fn push_raw(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        self.text.push_str(value);
        self.char_len += value.chars().count();
    }

    fn push_styled(&mut self, value: &str, kind: InlineStyleKind) {
        if value.is_empty() {
            return;
        }
        let start = self.char_len;
        self.push_raw(value);
        self.spans.push(InlineSpan {
            start,
            end: self.char_len,
            kind,
        });
    }

    fn start_style(&mut self, kind: InlineStyleKind) {
        self.style_stack.push((kind, self.char_len));
    }

    fn end_style(&mut self, kind: InlineStyleKind) {
        if let Some(pos) = self.style_stack.iter().rposition(|(k, _)| *k == kind) {
            let (_, start) = self.style_stack.remove(pos);
            if self.char_len > start {
                self.spans.push(InlineSpan {
                    start,
                    end: self.char_len,
                    kind,
                });
            }
        }
    }

    fn start_link(&mut self, destination: String) {
        self.link_stack.push((destination, self.char_len));
    }

    fn end_link(&mut self) {
        if let Some((destination, start)) = self.link_stack.pop()
            && self.char_len > start
        {
            self.spans.push(InlineSpan {
                start,
                end: self.char_len,
                kind: InlineStyleKind::Link,
            });
            self.links.push(LinkSpan {
                start,
                end: self.char_len,
                destination,
            });
        }
    }
}

#[derive(Clone, Copy)]
enum ListKind {
    Unordered,
    Ordered(u64),
}

struct TableBuilder {
    alignments: Vec<TableAlignment>,
    headers: Vec<TableCell>,
    rows: Vec<Vec<TableCell>>,
    current_row: Vec<TableCell>,
    in_head: bool,
    cell: RichBuilder,
}

impl TableBuilder {
    fn new(alignments: &[Alignment]) -> Self {
        let alignments = alignments
            .iter()
            .map(|align| match align {
                Alignment::Center => TableAlignment::Center,
                Alignment::Right => TableAlignment::Right,
                Alignment::Left | Alignment::None => TableAlignment::Left,
            })
            .collect();
        Self {
            alignments,
            headers: Vec::new(),
            rows: Vec::new(),
            current_row: Vec::new(),
            in_head: false,
            cell: RichBuilder::default(),
        }
    }

    fn finish_cell(&mut self) {
        let cell = TableCell {
            text: std::mem::take(&mut self.cell.text),
            spans: std::mem::take(&mut self.cell.spans),
            links: std::mem::take(&mut self.cell.links),
        };
        self.cell.clear();
        if self.in_head {
            self.headers.push(cell);
        } else {
            self.current_row.push(cell);
        }
    }

    fn finish_row(&mut self) {
        if !self.in_head && !self.current_row.is_empty() {
            self.rows.push(std::mem::take(&mut self.current_row));
        }
    }

    fn into_data(self) -> TableData {
        TableData {
            alignments: self.alignments,
            headers: self.headers,
            rows: self.rows,
        }
    }
}

struct BlockWalker {
    blocks: Vec<ParsedBlock>,
    rich: RichBuilder,
    list_stack: Vec<ListKind>,
    quote_depth: usize,
    heading_level: Option<u8>,
    list_item_needs_prefix: bool,
    table: Option<TableBuilder>,
    code_lang: Option<String>,
    code_buf: Option<String>,
    code_seen: usize,
    total_code_blocks: usize,
    tail_fence_unclosed: bool,
    diagram_ordinal: usize,
}

impl BlockWalker {
    fn new(total_code_blocks: usize, tail_fence_unclosed: bool) -> Self {
        Self {
            blocks: Vec::new(),
            rich: RichBuilder::default(),
            list_stack: Vec::new(),
            quote_depth: 0,
            heading_level: None,
            list_item_needs_prefix: false,
            table: None,
            code_lang: None,
            code_buf: None,
            code_seen: 0,
            total_code_blocks,
            tail_fence_unclosed,
            diagram_ordinal: 0,
        }
    }

    fn flush_rich(&mut self) {
        if let Some(block) = self.rich.take_block() {
            self.blocks.push(ParsedBlock::RichText(block));
        }
    }

    fn walk(&mut self, events: &[Event<'_>]) {
        let mut idx = 0;
        while idx < events.len() {
            if self.table.is_none()
                && self.code_buf.is_none()
                && self.quote_depth == 0
                && matches!(events[idx], Event::Start(Tag::BlockQuote(_)))
                && let Some((callout, next_idx)) = try_parse_callout(events, idx)
            {
                self.flush_rich();
                self.blocks.push(ParsedBlock::Callout(callout));
                idx = next_idx;
                continue;
            }
            self.handle_event(&events[idx]);
            idx += 1;
        }
    }

    fn handle_event(&mut self, event: &Event<'_>) {
        if let Some(code_buf) = self.code_buf.as_mut() {
            match event {
                Event::Text(text) | Event::Code(text) | Event::Html(text) => {
                    code_buf.push_str(text);
                }
                Event::SoftBreak | Event::HardBreak => code_buf.push('\n'),
                Event::End(TagEnd::CodeBlock) => {
                    let code = self.code_buf.take().unwrap_or_default();
                    let language = self.code_lang.take();
                    let is_last = self.code_seen == self.total_code_blocks;
                    let closed = !(self.tail_fence_unclosed && is_last);
                    let is_mermaid = language
                        .as_deref()
                        .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"));
                    let trimmed_code = code.strip_suffix('\n').unwrap_or(&code).to_owned();
                    if is_mermaid && closed {
                        self.diagram_ordinal += 1;
                        self.blocks.push(ParsedBlock::Diagram(DiagramBlockData {
                            ordinal: self.diagram_ordinal,
                            source: trimmed_code,
                            standalone: false,
                        }));
                    } else {
                        self.blocks.push(ParsedBlock::Code(CodeBlockData {
                            language,
                            code: trimmed_code,
                            closed,
                        }));
                    }
                }
                _ => {}
            }
            return;
        }

        if let Some(table) = self.table.as_mut() {
            match event {
                Event::Start(Tag::TableHead) => table.in_head = true,
                Event::End(TagEnd::TableHead) => table.in_head = false,
                Event::Start(Tag::TableRow) => table.current_row.clear(),
                Event::End(TagEnd::TableRow) => table.finish_row(),
                Event::Start(Tag::TableCell) => table.cell.clear(),
                Event::End(TagEnd::TableCell) => table.finish_cell(),
                Event::End(TagEnd::Table) => {
                    if let Some(table) = self.table.take() {
                        self.blocks.push(ParsedBlock::Table(table.into_data()));
                    }
                }
                other => push_inline_event(&mut table.cell, other),
            }
            return;
        }

        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                self.rich.end_paragraph();
                let lvl = heading_level_num(*level);
                self.heading_level = Some(lvl);
                self.rich.ensure_paragraph(
                    self.indent_level(),
                    Some(lvl),
                    self.quote_depth > 0,
                    false,
                );
            }
            Event::End(TagEnd::Heading(_)) => {
                self.rich.end_paragraph();
                self.heading_level = None;
            }
            Event::Start(Tag::Paragraph) => {
                let is_list = !self.list_stack.is_empty();
                self.rich.ensure_paragraph(
                    self.indent_level(),
                    self.heading_level,
                    self.quote_depth > 0,
                    is_list,
                );
                self.emit_pending_list_prefix(None);
            }
            Event::End(TagEnd::Paragraph) => {
                self.rich.end_paragraph();
            }
            Event::Start(Tag::BlockQuote(_)) => {
                self.rich.end_paragraph();
                self.quote_depth += 1;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                self.rich.end_paragraph();
                self.quote_depth = self.quote_depth.saturating_sub(1);
            }
            Event::Start(Tag::List(start)) => {
                self.rich.end_paragraph();
                let kind = match start {
                    Some(n) => ListKind::Ordered(*n),
                    None => ListKind::Unordered,
                };
                self.list_stack.push(kind);
            }
            Event::End(TagEnd::List(_)) => {
                self.rich.end_paragraph();
                self.list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                self.rich.end_paragraph();
                self.list_item_needs_prefix = true;
            }
            Event::End(TagEnd::Item) => {
                self.rich.end_paragraph();
                self.list_item_needs_prefix = false;
            }
            Event::TaskListMarker(checked) => {
                self.rich
                    .ensure_paragraph(self.indent_level(), None, self.quote_depth > 0, true);
                self.emit_pending_list_prefix(Some(*checked));
            }
            Event::Start(Tag::CodeBlock(kind)) => {
                self.flush_rich();
                self.code_seen += 1;
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split(|ch: char| ch.is_whitespace() || ch == ',')
                        .next()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                self.code_lang = lang;
                self.code_buf = Some(String::new());
            }
            Event::Start(Tag::Table(alignments)) => {
                self.flush_rich();
                self.table = Some(TableBuilder::new(alignments));
            }
            Event::Rule => {
                self.flush_rich();
                self.blocks.push(ParsedBlock::Rule);
            }
            Event::Start(Tag::FootnoteDefinition(label)) => {
                self.rich.end_paragraph();
                self.rich.ensure_paragraph(1, None, false, false);
                self.rich
                    .push_styled(&format!("[{label}] "), InlineStyleKind::Muted);
            }
            Event::End(TagEnd::FootnoteDefinition) => {
                self.rich.end_paragraph();
            }
            other => {
                let is_list = !self.list_stack.is_empty();
                if matches!(
                    other,
                    Event::Text(_)
                        | Event::Code(_)
                        | Event::Html(_)
                        | Event::InlineHtml(_)
                        | Event::FootnoteReference(_)
                ) {
                    self.rich.ensure_paragraph(
                        self.indent_level(),
                        self.heading_level,
                        self.quote_depth > 0,
                        is_list,
                    );
                    self.emit_pending_list_prefix(None);
                }
                push_inline_event(&mut self.rich, other);
            }
        }
    }

    fn indent_level(&self) -> u8 {
        (self.list_stack.len() + self.quote_depth).min(u8::MAX as usize) as u8
    }

    fn emit_pending_list_prefix(&mut self, task: Option<bool>) {
        if !self.list_item_needs_prefix {
            return;
        }
        self.list_item_needs_prefix = false;
        if let Some(checked) = task {
            if checked {
                self.rich.push_styled("☑ ", InlineStyleKind::TaskChecked);
            } else {
                self.rich.push_styled("☐ ", InlineStyleKind::TaskUnchecked);
            }
            return;
        }
        if let Some(kind) = self.list_stack.last_mut() {
            match kind {
                ListKind::Unordered => {
                    let bullet = match self.list_stack.len() % 3 {
                        1 => "• ",
                        2 => "◦ ",
                        _ => "▪ ",
                    };
                    self.rich.push_styled(bullet, InlineStyleKind::Muted);
                }
                ListKind::Ordered(next) => {
                    let prefix = format!("{next}. ");
                    *next += 1;
                    self.rich.push_styled(&prefix, InlineStyleKind::Muted);
                }
            }
        }
    }

    fn finish(mut self) -> Vec<ParsedBlock> {
        self.flush_rich();
        self.blocks
    }
}

fn try_parse_callout(events: &[Event<'_>], start: usize) -> Option<(CalloutBlock, usize)> {
    let mut depth = 0usize;
    let mut end = start;
    for (offset, event) in events[start..].iter().enumerate() {
        match event {
            Event::Start(Tag::BlockQuote(_)) => depth += 1,
            Event::End(TagEnd::BlockQuote(_)) => {
                depth -= 1;
                if depth == 0 {
                    end = start + offset;
                    break;
                }
            }
            _ => {}
        }
    }
    if end <= start {
        return None;
    }
    let inner = &events[start + 1..end];
    let first_text_idx = inner
        .iter()
        .position(|event| matches!(event, Event::Text(_)))?;
    // Ensure the callout marker is in the opening paragraph before any nested blocks.
    if inner[..first_text_idx]
        .iter()
        .any(|event| !matches!(event, Event::Start(Tag::Paragraph)))
    {
        return None;
    }
    // Collect contiguous Event::Text chunks on the opening line (pulldown-cmark splits punctuation).
    let mut header_text = String::new();
    let mut after_header_idx = first_text_idx;
    while after_header_idx < inner.len() {
        match &inner[after_header_idx] {
            Event::Text(chunk) => {
                header_text.push_str(chunk);
                after_header_idx += 1;
            }
            _ => break,
        }
    }

    // Match `[!TYPE]` optionally followed by a custom title on the first line.
    let trimmed = header_text.trim_start();
    let after_open = trimmed.strip_prefix("[!")?;
    let close_pos = after_open.find(']')?;
    let kind = CalloutKind::parse_tag(&after_open[..close_pos])?;
    let remainder = &after_open[close_pos + 1..];

    let (custom_title, first_body_slice, consumed_first_line) =
        if let Some((title_line, rest)) = remainder.split_once('\n') {
            let custom = title_line.trim();
            ((!custom.is_empty()).then(|| custom.to_owned()), rest, true)
        } else {
            let custom = remainder.trim();
            ((!custom.is_empty()).then(|| custom.to_owned()), "", false)
        };

    // Build remaining events inside the callout body.
    let mut body_builder = RichBuilder::default();
    if !first_body_slice.trim().is_empty() {
        body_builder.ensure_paragraph(0, None, false, false);
        body_builder.push_raw(first_body_slice);
    }
    let mut skip_break_after_marker = !consumed_first_line;
    let mut list_stack: Vec<ListKind> = Vec::new();
    let mut item_needs_prefix = false;

    for event in &inner[after_header_idx..] {
        if skip_break_after_marker {
            match event {
                Event::SoftBreak | Event::HardBreak | Event::End(TagEnd::Paragraph) => {
                    skip_break_after_marker = false;
                    continue;
                }
                _ => {
                    skip_break_after_marker = false;
                }
            }
        }
        let indent = list_stack.len().min(u8::MAX as usize) as u8;
        match event {
            Event::Start(Tag::Paragraph) => {
                body_builder.ensure_paragraph(indent, None, false, !list_stack.is_empty());
                if item_needs_prefix {
                    item_needs_prefix = false;
                    emit_list_prefix(&mut body_builder, &mut list_stack, None);
                }
            }
            Event::End(TagEnd::Paragraph) => body_builder.end_paragraph(),
            Event::Start(Tag::List(start)) => {
                body_builder.end_paragraph();
                list_stack.push(match start {
                    Some(n) => ListKind::Ordered(*n),
                    None => ListKind::Unordered,
                });
            }
            Event::End(TagEnd::List(_)) => {
                body_builder.end_paragraph();
                list_stack.pop();
            }
            Event::Start(Tag::Item) => {
                body_builder.end_paragraph();
                item_needs_prefix = true;
            }
            Event::End(TagEnd::Item) => {
                body_builder.end_paragraph();
                item_needs_prefix = false;
            }
            Event::TaskListMarker(checked) => {
                body_builder.ensure_paragraph(indent, None, false, true);
                if item_needs_prefix {
                    item_needs_prefix = false;
                    emit_list_prefix(&mut body_builder, &mut list_stack, Some(*checked));
                }
            }
            other => {
                if matches!(
                    other,
                    Event::Text(_) | Event::Code(_) | Event::FootnoteReference(_)
                ) {
                    body_builder.ensure_paragraph(indent, None, false, !list_stack.is_empty());
                    if item_needs_prefix {
                        item_needs_prefix = false;
                        emit_list_prefix(&mut body_builder, &mut list_stack, None);
                    }
                }
                push_inline_event(&mut body_builder, other);
            }
        }
    }

    let body = body_builder.take_block().unwrap_or_default();
    Some((
        CalloutBlock {
            kind,
            custom_title,
            body,
        },
        end + 1,
    ))
}

fn emit_list_prefix(builder: &mut RichBuilder, list_stack: &mut [ListKind], task: Option<bool>) {
    if let Some(checked) = task {
        if checked {
            builder.push_styled("☑ ", InlineStyleKind::TaskChecked);
        } else {
            builder.push_styled("☐ ", InlineStyleKind::TaskUnchecked);
        }
        return;
    }
    if let Some(kind) = list_stack.last_mut() {
        match kind {
            ListKind::Unordered => builder.push_styled("• ", InlineStyleKind::Muted),
            ListKind::Ordered(next) => {
                let prefix = format!("{next}. ");
                *next += 1;
                builder.push_styled(&prefix, InlineStyleKind::Muted);
            }
        }
    }
}

fn push_inline_event(builder: &mut RichBuilder, event: &Event<'_>) {
    match event {
        Event::Text(text) => builder.push_raw(text),
        Event::Code(code) => builder.push_styled(code, InlineStyleKind::InlineCode),
        Event::SoftBreak => builder.push_raw(" "),
        Event::HardBreak => builder.push_raw("\n"),
        Event::Start(Tag::Strong) => builder.start_style(InlineStyleKind::Bold),
        Event::End(TagEnd::Strong) => builder.end_style(InlineStyleKind::Bold),
        Event::Start(Tag::Emphasis) => builder.start_style(InlineStyleKind::Italic),
        Event::End(TagEnd::Emphasis) => builder.end_style(InlineStyleKind::Italic),
        Event::Start(Tag::Strikethrough) => builder.start_style(InlineStyleKind::Strikethrough),
        Event::End(TagEnd::Strikethrough) => builder.end_style(InlineStyleKind::Strikethrough),
        Event::Start(Tag::Link { dest_url, .. }) => builder.start_link(dest_url.to_string()),
        Event::End(TagEnd::Link) => builder.end_link(),
        Event::Start(Tag::Image { dest_url, .. }) => builder.start_link(dest_url.to_string()),
        Event::End(TagEnd::Image) => builder.end_link(),
        Event::FootnoteReference(name) => {
            builder.push_styled(&format!("[{name}]"), InlineStyleKind::Muted);
        }
        Event::Html(raw) | Event::InlineHtml(raw) => builder.push_raw(raw),
        _ => {}
    }
}

fn heading_level_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}
