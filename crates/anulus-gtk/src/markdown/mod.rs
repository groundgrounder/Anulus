pub mod code_card;
pub mod diagram;
pub mod parser;
pub mod table;
pub mod theme;

use self::{
    code_card::CodeBlockCard,
    diagram::DiagramCard,
    parser::{
        InlineSpan, InlineStyleKind, LinkSpan, ParagraphMeta, ParsedBlock, ParsedDocument,
        RichTextBlock,
    },
    table::TableBlock,
    theme::MarkdownPalette,
};
use crate::{
    i18n::text,
    location,
    palette::ThemeMode,
    syntax::{self, Token},
    ui,
};
use anulus_diagram::{DiagramEngine, DiagramError, Scene, Theme};
use gtk4::{gio, glib, pango, prelude::*};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, OnceLock},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderStyle {
    /// Right-pane document preview with comfortable reading margins.
    Document,
    /// Compact bubble layout with zero outer margins (`left_margin == 0`, `right_margin == 0`).
    Compact,
}

#[derive(Clone, Debug)]
pub struct RenderOptions {
    pub style: RenderStyle,
    pub dark: bool,
    pub content_width: f64,
    pub base_dir: Option<PathBuf>,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            style: RenderStyle::Document,
            dark: false,
            content_width: 480.0,
            base_dir: None,
        }
    }
}

pub type OpenPathCallback = Rc<dyn Fn(PathBuf, Option<usize>, Option<usize>)>;
pub type OpenUriCallback = Rc<dyn Fn(String)>;

#[derive(Clone, Default)]
pub struct MarkdownCallbacks {
    pub on_open_path: Option<OpenPathCallback>,
    pub on_open_uri: Option<OpenUriCallback>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkTarget {
    ExternalUri(String),
    LocalPath {
        path: PathBuf,
        line: Option<usize>,
        col: Option<usize>,
    },
}

/// Pure in-memory, `Send` output produced off the GTK main thread.
pub struct PreparedMarkdown {
    pub document: ParsedDocument,
    pub options: RenderOptions,
    pub code_spans: Vec<Vec<(Token, usize, usize)>>,
    pub diagram_results: Vec<Result<Scene, DiagramError>>,
    pub diagram_fallback_spans: Vec<Vec<(Token, usize, usize)>>,
    pub diagram_wikilinks: Vec<BTreeMap<String, String>>,
}

static DIAGRAM_ENGINE: OnceLock<Option<Arc<DiagramEngine>>> = OnceLock::new();

pub fn shared_diagram_engine() -> Option<Arc<DiagramEngine>> {
    DIAGRAM_ENGINE
        .get_or_init(|| DiagramEngine::new().ok().map(Arc::new))
        .clone()
}

#[cfg(test)]
pub fn is_shared_diagram_engine_initialized() -> bool {
    DIAGRAM_ENGINE.get().is_some()
}

fn precompute_rich_block_links(
    rich: &mut RichTextBlock,
    base_dir: Option<&Path>,
    remaining_probes: &mut usize,
) {
    if rich.is_empty() {
        return;
    }
    let chars: Vec<char> = rich.text.chars().collect();
    let fallback;
    let metas: &[ParagraphMeta] = if rich.paragraphs.is_empty() {
        fallback = [ParagraphMeta {
            start: 0,
            end: chars.len(),
            indent_level: 0,
            heading_level: None,
            is_quote: false,
            is_list_item: false,
        }];
        &fallback
    } else {
        &rich.paragraphs
    };
    let mut detected_all = Vec::new();
    for meta in metas {
        let p_start = meta.start.min(chars.len());
        let p_end = meta.end.min(chars.len());
        if p_start >= p_end {
            continue;
        }
        let para_text: String = chars[p_start..p_end].iter().collect();
        let candidates = location::find_path_candidates(&para_text);
        if candidates.is_empty() {
            continue;
        }
        let needed_probes = candidates.iter().filter(|c| c.probe_path.is_some()).count();
        let budget = (*remaining_probes).min(needed_probes);
        let detected = location::verify_path_candidates(candidates, base_dir, budget);
        *remaining_probes = remaining_probes.saturating_sub(budget);
        detected_all.extend(detected.into_iter().map(|mut path| {
            path.start_char += p_start;
            path.end_char += p_start;
            path
        }));
    }
    if !detected_all.is_empty() {
        location::merge_detected_paths(
            &mut rich.links,
            detected_all,
            location::encode_plain_path_for_markdown,
        );
    }
}

/// Parse Markdown/Mermaid and precompute syntax spans, path probes, and Mermaid scenes off the
/// GTK main thread so main-thread mounting performs zero synchronous lexing or filesystem `stat`.
pub fn prepare_markdown(
    source: &str,
    mmd: bool,
    options: RenderOptions,
    engine: Option<&Arc<DiagramEngine>>,
) -> PreparedMarkdown {
    let document = parser::parse_document(source, mmd);
    prepare_document(document, options, engine, true)
}

#[cfg(test)]
pub fn prepare_markdown_auto(
    source: &str,
    mmd: bool,
    options: RenderOptions,
) -> (PreparedMarkdown, Option<Arc<DiagramEngine>>) {
    prepare_markdown_auto_with_probe(source, mmd, options, true)
}

/// Parse Markdown/Mermaid and initialize the shared diagram engine lazily only when the parsed
/// document actually contains a diagram block, allowing callers (such as remote sessions and
/// remote previews) to suppress local filesystem `stat` probing while retaining `base_dir`
/// link resolution.
pub fn prepare_markdown_auto_with_probe(
    source: &str,
    mmd: bool,
    options: RenderOptions,
    probe_local_fs: bool,
) -> (PreparedMarkdown, Option<Arc<DiagramEngine>>) {
    let document = parser::parse_document(source, mmd);
    let needs_diagram_engine = document
        .blocks
        .iter()
        .any(|block| matches!(block, ParsedBlock::Diagram(_)));
    let engine = needs_diagram_engine.then(shared_diagram_engine).flatten();
    let prepared = prepare_document(document, options, engine.as_ref(), probe_local_fs);
    (prepared, engine)
}

fn prepare_document(
    mut document: ParsedDocument,
    options: RenderOptions,
    engine: Option<&Arc<DiagramEngine>>,
    probe_local_fs: bool,
) -> PreparedMarkdown {
    let theme = if options.dark {
        Theme::Dark
    } else {
        Theme::Light
    };
    let width = diagram_target_width(options.style, options.content_width);
    let mut code_spans = Vec::new();
    let mut diagram_results = Vec::new();
    let mut diagram_fallback_spans = Vec::new();
    let mut diagram_wikilinks = Vec::new();
    let mut remaining_stat_probes = if probe_local_fs {
        location::DEFAULT_MAX_STAT_PROBES
    } else {
        0
    };

    for block in &mut document.blocks {
        match block {
            ParsedBlock::RichText(rich) => {
                precompute_rich_block_links(
                    rich,
                    options.base_dir.as_deref(),
                    &mut remaining_stat_probes,
                );
            }
            ParsedBlock::Callout(callout) => {
                precompute_rich_block_links(
                    &mut callout.body,
                    options.base_dir.as_deref(),
                    &mut remaining_stat_probes,
                );
            }
            ParsedBlock::Code(code) => {
                let mut spans = syntax::spans_for_language(code.language.as_deref(), &code.code);
                spans.sort_by_key(|&(_, start, end)| (start, end));
                code_spans.push(spans);
            }
            ParsedBlock::Diagram(data) => {
                let result = match engine {
                    Some(engine) => engine.render_block(&data.source, true, 1, width, theme, &[]),
                    None => Err(DiagramError::Engine {
                        kind: "font".into(),
                    }),
                };
                match &result {
                    Ok(scene) => {
                        let wikilinks = if probe_local_fs {
                            diagram::resolve_scene_wikilinks(scene, options.base_dir.as_deref())
                        } else {
                            BTreeMap::new()
                        };
                        diagram_wikilinks.push(wikilinks);
                        diagram_fallback_spans.push(Vec::new());
                    }
                    Err(_) => {
                        diagram_wikilinks.push(BTreeMap::new());
                        let mut spans = syntax::spans_for_language(Some("mermaid"), &data.source);
                        spans.sort_by_key(|&(_, start, end)| (start, end));
                        diagram_fallback_spans.push(spans);
                    }
                }
                diagram_results.push(result);
            }
            ParsedBlock::Table(_) | ParsedBlock::Rule => {}
        }
    }
    PreparedMarkdown {
        document,
        options,
        code_spans,
        diagram_results,
        diagram_fallback_spans,
        diagram_wikilinks,
    }
}

pub struct MarkdownSurface {
    pub widget: gtk4::Box,
    style: RenderStyle,
    rich_views: Vec<RichTextView>,
    code_cards: Vec<CodeBlockCard>,
    tables: Vec<TableBlock>,
    diagrams: Vec<Rc<DiagramCard>>,
}

impl MarkdownSurface {
    pub fn apply_theme(&self, dark: bool) {
        self.apply_theme_mode(ThemeMode::new(dark, ThemeMode::current().high_contrast));
    }

    pub fn apply_theme_mode(&self, mode: ThemeMode) {
        let palette = MarkdownPalette::for_mode(mode);
        for view in &self.rich_views {
            view.apply_palette(&palette);
        }
        for card in &self.code_cards {
            card.apply_theme_mode(mode);
        }
        for table in &self.tables {
            table.apply_palette(&palette);
        }
        for diagram in &self.diagrams {
            diagram.apply_theme_mode(mode);
        }
    }

    pub fn has_diagrams(&self) -> bool {
        !self.diagrams.is_empty()
    }

    pub fn relayout_to_width(&self, width: f64) {
        if self.diagrams.is_empty() {
            return;
        }
        let target = diagram_target_width(self.style, width);
        for diagram in &self.diagrams {
            diagram.relayout_to_width(target);
        }
    }

    #[cfg(test)]
    pub fn rich_views(&self) -> &[RichTextView] {
        &self.rich_views
    }

    #[cfg(test)]
    pub fn code_cards(&self) -> &[CodeBlockCard] {
        &self.code_cards
    }

    #[cfg(test)]
    pub fn tables(&self) -> &[TableBlock] {
        &self.tables
    }

    #[cfg(test)]
    pub fn diagrams(&self) -> &[Rc<DiagramCard>] {
        &self.diagrams
    }
}

pub fn mount_prepared(
    prepared: PreparedMarkdown,
    engine: Option<Arc<DiagramEngine>>,
    callbacks: MarkdownCallbacks,
) -> MarkdownSurface {
    let style = prepared.options.style;
    let dark = prepared.options.dark;
    let base_dir = prepared.options.base_dir.clone();
    let diagram_width = diagram_target_width(style, prepared.options.content_width);
    let spacing = match style {
        RenderStyle::Document => 12,
        RenderStyle::Compact => 8,
    };

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, spacing);
    root.set_hexpand(true);
    root.set_vexpand(false);
    root.set_valign(gtk4::Align::Start);
    match style {
        RenderStyle::Document => root.add_css_class("markdown-document"),
        RenderStyle::Compact => {
            root.add_css_class("markdown-compact");
            root.set_margin_start(0);
            root.set_margin_end(0);
            root.set_margin_top(0);
            root.set_margin_bottom(0);
        }
    }

    if !prepared.document.frontmatter.is_empty() {
        root.append(&build_frontmatter_card(&prepared.document.frontmatter));
    }

    let mut rich_views = Vec::new();
    let mut code_cards = Vec::new();
    let mut tables = Vec::new();
    let mut diagrams = Vec::new();
    let mut code_spans_iter = prepared.code_spans.into_iter();
    let mut diagram_iter = prepared.diagram_results.into_iter();
    let mut diagram_fallback_iter = prepared.diagram_fallback_spans.into_iter();
    let mut diagram_wikilinks_iter = prepared.diagram_wikilinks.into_iter();

    for block in prepared.document.blocks {
        match block {
            ParsedBlock::RichText(rich) => {
                if rich.is_empty() {
                    continue;
                }
                let view = RichTextView::new(&rich, style, dark, base_dir.clone(), &callbacks);
                root.append(&view.widget);
                rich_views.push(view);
            }
            ParsedBlock::Callout(callout) => {
                let card = ui::vbox(6, &["markdown-callout"]);
                card.add_css_class(callout.kind.css_class());
                card.set_vexpand(false);

                let head = ui::hbox(6, &["markdown-callout-head"]);
                let icon = gtk4::Image::from_icon_name(callout.kind.icon_name());
                icon.add_css_class("markdown-callout-icon");
                let title_text = callout
                    .custom_title
                    .as_deref()
                    .unwrap_or_else(|| text(callout.kind.title_key()));
                let title =
                    ui::wrapping_label_styled(Some(title_text), &["markdown-callout-title"]);
                head.append(&icon);
                head.append(&title);
                card.append(&head);

                if !callout.body.is_empty() {
                    let body_view = RichTextView::new(
                        &callout.body,
                        RenderStyle::Compact,
                        dark,
                        base_dir.clone(),
                        &callbacks,
                    );
                    body_view.widget.add_css_class("markdown-callout-body");
                    card.append(&body_view.widget);
                    rich_views.push(body_view);
                }
                root.append(&card);
            }
            ParsedBlock::Code(code) => {
                let spans = code_spans_iter.next().unwrap_or_default();
                let card = CodeBlockCard::new(&code, spans, dark);
                card.widget.set_vexpand(false);
                root.append(&card.widget);
                code_cards.push(card);
            }
            ParsedBlock::Table(data) => {
                let table = TableBlock::new(&data, dark, base_dir.clone(), &callbacks);
                table.widget.set_vexpand(false);
                root.append(&table.widget);
                tables.push(table);
            }
            ParsedBlock::Diagram(data) => {
                let initial = diagram_iter.next().unwrap_or_else(|| {
                    Err(DiagramError::Engine {
                        kind: "missing".into(),
                    })
                });
                let fallback_spans = diagram_fallback_iter.next().unwrap_or_default();
                let wikilinks = diagram_wikilinks_iter.next().unwrap_or_default();
                let card = DiagramCard::new(
                    data,
                    initial,
                    fallback_spans,
                    wikilinks,
                    dark,
                    diagram_width,
                    engine.clone(),
                    base_dir.clone(),
                    callbacks.clone(),
                );
                card.widget.set_vexpand(false);
                root.append(&card.widget);
                diagrams.push(card);
            }
            ParsedBlock::Rule => {
                let rule = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                rule.add_css_class("markdown-rule");
                rule.set_vexpand(false);
                root.append(&rule);
            }
        }
    }

    MarkdownSurface {
        widget: root,
        style,
        rich_views,
        code_cards,
        tables,
        diagrams,
    }
}

fn diagram_target_width(style: RenderStyle, content_width: f64) -> f64 {
    let horizontal_pad = match style {
        RenderStyle::Document => 46.0,
        RenderStyle::Compact => 8.0,
    };
    (content_width - horizontal_pad).max(200.0)
}

fn build_frontmatter_card(entries: &[(String, String)]) -> gtk4::Box {
    let card = ui::vbox(4, &["markdown-frontmatter"]);
    card.set_vexpand(false);
    let grid = gtk4::Grid::new();
    grid.set_column_spacing(12);
    grid.set_row_spacing(4);
    for (row, (key, value)) in entries.iter().enumerate() {
        let key_label = gtk4::Label::new(Some(key));
        key_label.add_css_class("markdown-frontmatter-key");
        key_label.set_xalign(0.0);
        key_label.set_valign(gtk4::Align::Start);

        let value_label = ui::wrapping_label_styled(Some(value), &["markdown-frontmatter-value"]);
        crate::selection::enable_exclusive_selection(&value_label);

        grid.attach(&key_label, 0, row as i32, 1, 1);
        grid.attach(&value_label, 1, row as i32, 1, 1);
    }
    card.append(&grid);
    card
}

/// Synchronous GTK4 height-for-width read-only rich text block built from styled `gtk4::Label`s.
/// Unlike `gtk4::TextView` inside `GtkBox`/`GtkViewport`, `gtk4::Label` reports exact vertical
/// height for any allocated width synchronously on the first measure pass with zero async
/// line-validation inflation.
pub struct RichTextView {
    pub widget: gtk4::Box,
    style: RenderStyle,
    paragraphs: Vec<RichParagraph>,
}

struct RichParagraph {
    label: gtk4::Label,
    text: String,
    spans: Vec<InlineSpan>,
    links: Vec<LinkSpan>,
    heading_level: Option<u8>,
    is_quote: bool,
}

impl RichTextView {
    fn new(
        block: &RichTextBlock,
        style: RenderStyle,
        dark: bool,
        base_dir: Option<PathBuf>,
        callbacks: &MarkdownCallbacks,
    ) -> Self {
        let widget = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        widget.set_hexpand(true);
        widget.set_vexpand(false);
        widget.set_valign(gtk4::Align::Start);
        widget.set_margin_start(0);
        widget.set_margin_end(0);
        widget.set_margin_top(0);
        widget.set_margin_bottom(0);
        widget.add_css_class("markdown-rich-block");
        if style == RenderStyle::Compact {
            widget.add_css_class("markdown-rich-compact");
        }

        let chars: Vec<char> = block.text.chars().collect();
        let fallback;
        let metas: &[ParagraphMeta] = if block.paragraphs.is_empty() {
            fallback = [ParagraphMeta {
                start: 0,
                end: chars.len(),
                indent_level: 0,
                heading_level: None,
                is_quote: false,
                is_list_item: false,
            }];
            &fallback
        } else {
            &block.paragraphs
        };

        let palette = MarkdownPalette::for_theme(dark);
        let mut paragraphs = Vec::with_capacity(metas.len());
        let mut active_quote: Option<(u8, gtk4::Box)> = None;

        let visible_metas: Vec<&ParagraphMeta> = metas
            .iter()
            .filter(|meta| meta.start.min(chars.len()) < meta.end.min(chars.len()))
            .collect();
        let total = visible_metas.len();

        for (idx, meta) in visible_metas.into_iter().enumerate() {
            let p_start = meta.start.min(chars.len());
            let p_end = meta.end.min(chars.len());
            let para_text: String = chars[p_start..p_end].iter().collect();
            let para_spans: Vec<InlineSpan> = block
                .spans
                .iter()
                .filter(|span| span.end > p_start && span.start < p_end)
                .map(|span| InlineSpan {
                    start: span.start.saturating_sub(p_start),
                    end: span.end.min(p_end) - p_start,
                    kind: span.kind,
                })
                .collect();
            let para_links: Vec<LinkSpan> = block
                .links
                .iter()
                .filter(|link| link.end > p_start && link.start < p_end)
                .map(|link| LinkSpan {
                    start: link.start.saturating_sub(p_start),
                    end: link.end.min(p_end) - p_start,
                    destination: link.destination.clone(),
                })
                .collect();

            let is_first = idx == 0;
            let is_last = idx + 1 == total;
            let (mut top_margin, mut bottom_margin) = paragraph_vertical_margins(meta, style);
            if is_first {
                top_margin = 0;
            }
            if is_last {
                bottom_margin = 0;
            }

            let (task_marker, para_text, para_spans, para_links) =
                match extract_task_prefix(&para_text, &para_spans, &para_links) {
                    Some((marker, stripped, shifted_spans, shifted_links)) => {
                        (Some(marker), stripped, shifted_spans, shifted_links)
                    }
                    None => (None, para_text, para_spans, para_links),
                };

            let markup = paragraph_to_pango_markup(
                &para_text,
                &para_spans,
                &para_links,
                meta.heading_level,
                meta.is_quote,
                style,
                &palette,
            );
            let label = gtk4::Label::new(None);
            label.set_use_markup(true);
            label.set_markup(&markup);
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.set_width_chars(1);
            label.set_xalign(0.0);
            label.set_yalign(0.0);
            label.set_hexpand(true);
            label.set_vexpand(false);
            crate::selection::enable_exclusive_selection(&label);
            label.add_css_class("markdown-rich-label");
            if meta.heading_level.is_some() {
                label.add_css_class("markdown-rich-heading");
            }

            if !para_links.is_empty() {
                let callbacks = callbacks.clone();
                let base_dir = base_dir.clone();
                label.connect_activate_link(move |_, uri| {
                    dispatch_link(uri, base_dir.as_deref(), &callbacks);
                    glib::Propagation::Stop
                });
            }

            let row_widget: gtk4::Widget = if let Some(checked) = task_marker {
                let task_row = ui::hbox(6, &["markdown-task-row"]);
                task_row.set_hexpand(true);
                task_row.set_vexpand(false);
                let icon_name = if checked {
                    "checkbox-checked-symbolic"
                } else {
                    "checkbox-symbolic"
                };
                let icon = gtk4::Image::from_icon_name(icon_name);
                icon.set_pixel_size(14);
                icon.set_valign(gtk4::Align::Start);
                icon.add_css_class("markdown-task-icon");
                icon.add_css_class(if checked { "checked" } else { "unchecked" });
                task_row.append(&icon);
                task_row.append(&label);
                task_row.upcast()
            } else {
                label.clone().upcast()
            };

            if meta.is_quote {
                let quote_indent = meta.indent_level.saturating_sub(1);
                let reuse = active_quote
                    .as_ref()
                    .is_some_and(|(level, _)| *level == quote_indent);
                if !reuse {
                    let quote_box = ui::vbox(0, &["markdown-quote"]);
                    quote_box.set_hexpand(true);
                    quote_box.set_vexpand(false);
                    quote_box.set_margin_start(i32::from(quote_indent) * 16);
                    quote_box.set_margin_end(0);
                    quote_box.set_margin_top(if is_first { 0 } else { 4 });
                    quote_box.set_margin_bottom(if is_last { 0 } else { 4 });
                    widget.append(&quote_box);
                    active_quote = Some((quote_indent, quote_box));
                }
                if let Some((_, quote_box)) = active_quote.as_ref() {
                    if is_last {
                        quote_box.set_margin_bottom(0);
                    }
                    row_widget.set_margin_start(0);
                    row_widget.set_margin_end(0);
                    row_widget.set_margin_top(if quote_box.first_child().is_none() {
                        0
                    } else {
                        top_margin
                    });
                    row_widget.set_margin_bottom(if is_last { 0 } else { 4 });
                    quote_box.append(&row_widget);
                }
            } else {
                active_quote = None;
                row_widget.set_margin_start(i32::from(meta.indent_level) * 16);
                row_widget.set_margin_end(0);
                row_widget.set_margin_top(top_margin);
                row_widget.set_margin_bottom(bottom_margin);
                widget.append(&row_widget);
            }

            paragraphs.push(RichParagraph {
                label,
                text: para_text,
                spans: para_spans,
                links: para_links,
                heading_level: meta.heading_level,
                is_quote: meta.is_quote,
            });
        }

        Self {
            widget,
            style,
            paragraphs,
        }
    }

    fn apply_palette(&self, palette: &MarkdownPalette) {
        for para in &self.paragraphs {
            let markup = paragraph_to_pango_markup(
                &para.text,
                &para.spans,
                &para.links,
                para.heading_level,
                para.is_quote,
                self.style,
                palette,
            );
            para.label.set_markup(&markup);
        }
    }

    #[cfg(test)]
    pub fn plain_text(&self) -> String {
        self.paragraphs
            .iter()
            .map(|para| para.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[cfg(test)]
    pub fn left_margin(&self) -> i32 {
        self.widget.margin_start()
    }

    #[cfg(test)]
    pub fn right_margin(&self) -> i32 {
        self.widget.margin_end()
    }

    #[cfg(test)]
    pub fn labels(&self) -> Vec<&gtk4::Label> {
        self.paragraphs.iter().map(|para| &para.label).collect()
    }
}

fn extract_task_prefix(
    text: &str,
    spans: &[InlineSpan],
    links: &[LinkSpan],
) -> Option<(bool, String, Vec<InlineSpan>, Vec<LinkSpan>)> {
    let checked = if text.starts_with("☑ ") {
        true
    } else if text.starts_with("☐ ") {
        false
    } else {
        return None;
    };
    let shift = 2usize; // glyph + space in chars
    let stripped: String = text.chars().skip(shift).collect();
    let shifted_spans = spans
        .iter()
        .filter(|span| span.end > shift)
        .map(|span| InlineSpan {
            start: span.start.saturating_sub(shift),
            end: span.end - shift,
            kind: span.kind,
        })
        .collect();
    let shifted_links = links
        .iter()
        .filter(|link| link.end > shift)
        .map(|link| LinkSpan {
            start: link.start.saturating_sub(shift),
            end: link.end - shift,
            destination: link.destination.clone(),
        })
        .collect();
    Some((checked, stripped, shifted_spans, shifted_links))
}

fn paragraph_vertical_margins(meta: &ParagraphMeta, style: RenderStyle) -> (i32, i32) {
    if let Some(level) = meta.heading_level {
        let table = match style {
            RenderStyle::Document => [(10, 6), (9, 5), (7, 4), (6, 3), (4, 2), (4, 2)],
            RenderStyle::Compact => [(6, 4), (5, 3), (4, 3), (3, 2), (3, 2), (2, 2)],
        };
        return table[usize::from(level.clamp(1, 6) - 1)];
    }
    if meta.is_quote {
        return match style {
            RenderStyle::Document => (3, 5),
            RenderStyle::Compact => (2, 3),
        };
    }
    if meta.is_list_item {
        return match style {
            RenderStyle::Document => (1, 4),
            RenderStyle::Compact => (2, 4),
        };
    }
    match style {
        RenderStyle::Document => (2, 7),
        RenderStyle::Compact => (2, 6),
    }
}

fn heading_scale_pct(style: RenderStyle, level: u8) -> u32 {
    let scales = match style {
        RenderStyle::Document => [145, 126, 114, 106, 100, 94],
        RenderStyle::Compact => [124, 115, 108, 103, 100, 94],
    };
    scales[usize::from(level.clamp(1, 6) - 1)]
}

fn paragraph_to_pango_markup(
    text: &str,
    spans: &[InlineSpan],
    links: &[LinkSpan],
    heading_level: Option<u8>,
    is_quote: bool,
    style: RenderStyle,
    palette: &MarkdownPalette,
) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }

    let mut boundaries = Vec::with_capacity(2 + (spans.len() + links.len()) * 2);
    boundaries.push(0usize);
    boundaries.push(chars.len());
    for span in spans {
        boundaries.push(span.start.min(chars.len()));
        boundaries.push(span.end.min(chars.len()));
    }
    for link in links {
        boundaries.push(link.start.min(chars.len()));
        boundaries.push(link.end.min(chars.len()));
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = String::new();
    let mut open_link: Option<&str> = None;

    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }

        let active_link = links
            .iter()
            .find(|link| link.start <= start && link.end >= end)
            .map(|link| link.destination.as_str());
        if active_link != open_link {
            if open_link.is_some() {
                out.push_str("</a>");
            }
            if let Some(dest) = active_link {
                let escaped_href = glib::markup_escape_text(dest);
                out.push_str(&format!("<a href=\"{escaped_href}\">"));
            }
            open_link = active_link;
        }

        let segment: String = chars[start..end].iter().collect();
        let mut rendered = glib::markup_escape_text(&segment).to_string();

        let mut heading = heading_level;
        let mut bold = false;
        let mut italic = false;
        let mut strike = false;
        let mut code = false;
        let mut quote = is_quote;
        let mut muted = false;
        let mut task_checked = false;
        let mut task_unchecked = false;
        let mut link_styled = active_link.is_some();

        for span in spans {
            if span.start <= start && span.end >= end {
                match span.kind {
                    InlineStyleKind::Heading(level) => heading = Some(level),
                    InlineStyleKind::Bold => bold = true,
                    InlineStyleKind::Italic => italic = true,
                    InlineStyleKind::Strikethrough => strike = true,
                    InlineStyleKind::InlineCode => code = true,
                    InlineStyleKind::Link => link_styled = true,
                    InlineStyleKind::Quote => quote = true,
                    InlineStyleKind::Muted => muted = true,
                    InlineStyleKind::TaskChecked => task_checked = true,
                    InlineStyleKind::TaskUnchecked => task_unchecked = true,
                }
            }
        }

        if heading.is_some() || task_checked {
            bold = true;
        }
        if quote {
            italic = true;
        }

        let scale_pct = match (heading, code) {
            (Some(level), true) => Some((heading_scale_pct(style, level) * 94) / 100),
            (Some(level), false) => {
                let pct = heading_scale_pct(style, level);
                (pct != 100).then_some(pct)
            }
            (None, true) => Some(94),
            (None, false) => None,
        };

        let fg = if link_styled {
            Some(palette.link_fg.as_str())
        } else if task_checked {
            Some(palette.task_checked_fg)
        } else if task_unchecked || muted {
            Some(palette.muted_fg)
        } else if quote {
            Some(palette.quote_fg)
        } else if heading.is_some() {
            Some(palette.heading_fg)
        } else {
            None
        };

        if code || scale_pct.is_some() || fg.is_some() {
            let mut attrs = String::new();
            if code {
                attrs.push(' ');
                attrs.push_str(palette.inline_code_attrs);
            }
            if let Some(pct) = scale_pct {
                attrs.push_str(&format!(" size=\"{pct}%\""));
            }
            if let Some(color) = fg {
                attrs.push_str(&format!(" foreground=\"{color}\""));
            }
            rendered = format!("<span{attrs}>{rendered}</span>");
        }

        if bold {
            rendered = format!("<b>{rendered}</b>");
        }
        if italic {
            rendered = format!("<i>{rendered}</i>");
        }
        if strike {
            rendered = format!("<s>{rendered}</s>");
        }
        out.push_str(&rendered);
    }

    if open_link.is_some() {
        out.push_str("</a>");
    }
    out
}

pub fn resolve_link_target(destination: &str, base_dir: Option<&Path>) -> Option<LinkTarget> {
    let base = base_dir.unwrap_or_else(|| Path::new("."));
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| base.to_path_buf());
    location::resolve_markdown_link_target(destination, base_dir, &home).map(
        |target| match target {
            location::ResolvedLinkTarget::ExternalUri(uri) => LinkTarget::ExternalUri(uri),
            location::ResolvedLinkTarget::LocalPath(loc) => LinkTarget::LocalPath {
                path: loc.path,
                line: loc.line,
                col: loc.col,
            },
        },
    )
}

pub fn dispatch_link(destination: &str, base_dir: Option<&Path>, callbacks: &MarkdownCallbacks) {
    let Some(target) = resolve_link_target(destination, base_dir) else {
        return;
    };
    match target {
        LinkTarget::ExternalUri(uri) => {
            if let Some(handler) = &callbacks.on_open_uri {
                handler(uri);
            } else {
                let launcher = gtk4::UriLauncher::new(&uri);
                launcher.launch(gtk4::Window::NONE, gio::Cancellable::NONE, |_| {});
            }
        }
        LinkTarget::LocalPath { path, line, col } => {
            if let Some(handler) = &callbacks.on_open_path {
                handler(path, line, col);
            }
        }
    }
}

/// Forward vertical mouse-wheel deltas from horizontal-only nested ScrolledWindows to their parent
/// vertical ScrolledWindow so wheel scrolling never traps inside code blocks, tables, or diagrams.
pub fn install_vertical_scroll_passthrough(scroller: &gtk4::ScrolledWindow) {
    let controller = gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
    controller.set_propagation_phase(gtk4::PropagationPhase::Capture);
    controller.connect_scroll(glib::clone!(
        #[weak]
        scroller,
        #[upgrade_or]
        glib::Propagation::Proceed,
        move |_, dx, dy| {
            if dy.abs() <= f64::EPSILON || dx.abs() > dy.abs() {
                return glib::Propagation::Proceed;
            }
            let mut ancestor = scroller.parent();
            while let Some(widget) = ancestor {
                if let Some(parent_scroll) = widget.downcast_ref::<gtk4::ScrolledWindow>() {
                    let vadj = parent_scroll.vadjustment();
                    let step = vadj.step_increment().max(36.0);
                    let next = (vadj.value() + dy * step).clamp(
                        vadj.lower(),
                        (vadj.upper() - vadj.page_size()).max(vadj.lower()),
                    );
                    vadj.set_value(next);
                    return glib::Propagation::Stop;
                }
                ancestor = widget.parent();
            }
            glib::Propagation::Proceed
        }
    ));
    scroller.add_controller(controller);
}
