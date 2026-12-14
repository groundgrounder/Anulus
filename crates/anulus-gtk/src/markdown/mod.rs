pub mod code_card;
pub mod diagram;
pub mod parser;
pub mod table;
pub mod theme;

use self::{
    code_card::CodeBlockCard,
    diagram::DiagramCard,
    parser::{InlineStyleKind, LinkSpan, ParsedBlock, ParsedDocument, RichTextBlock},
    table::TableBlock,
    theme::MarkdownPalette,
};
use crate::{i18n::text, terminal};
use anulus_diagram::{DiagramEngine, DiagramError, Scene, Theme};
use gtk4::{gio, glib, pango, prelude::*};
use std::{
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
    pub diagram_results: Vec<Result<Scene, DiagramError>>,
}

pub fn shared_diagram_engine() -> Option<Arc<DiagramEngine>> {
    static ENGINE: OnceLock<Option<Arc<DiagramEngine>>> = OnceLock::new();
    ENGINE
        .get_or_init(|| DiagramEngine::new().ok().map(Arc::new))
        .clone()
}

/// Parse Markdown/Mermaid and pre-render Mermaid scenes completely in memory without disk I/O.
pub fn prepare_markdown(
    source: &str,
    mmd: bool,
    options: RenderOptions,
    engine: Option<&Arc<DiagramEngine>>,
) -> PreparedMarkdown {
    let document = parser::parse_document(source, mmd);
    let theme = if options.dark {
        Theme::Dark
    } else {
        Theme::Light
    };
    let width = diagram_target_width(options.style, options.content_width);
    let mut diagram_results = Vec::new();
    for block in &document.blocks {
        if let ParsedBlock::Diagram(data) = block {
            let result = match engine {
                Some(engine) => engine.render_block(&data.source, true, 1, width, theme, &[]),
                None => Err(DiagramError::Engine {
                    kind: "font".into(),
                }),
            };
            diagram_results.push(result);
        }
    }
    PreparedMarkdown {
        document,
        options,
        diagram_results,
    }
}

pub struct MarkdownSurface {
    pub widget: gtk4::Box,
    style: RenderStyle,
    rich_views: Vec<gtk4::TextView>,
    code_cards: Vec<CodeBlockCard>,
    tables: Vec<TableBlock>,
    diagrams: Vec<Rc<DiagramCard>>,
}

impl MarkdownSurface {
    pub fn apply_theme(&self, dark: bool) {
        let palette = MarkdownPalette::for_theme(dark);
        for view in &self.rich_views {
            apply_rich_palette(&view.buffer(), &palette);
        }
        for card in &self.code_cards {
            card.apply_theme(dark);
        }
        for table in &self.tables {
            table.apply_theme(dark);
        }
        for diagram in &self.diagrams {
            diagram.apply_theme(dark);
        }
    }

    pub fn relayout_to_width(&self, width: f64) {
        let target = diagram_target_width(self.style, width);
        for diagram in &self.diagrams {
            diagram.relayout_to_width(target);
        }
    }

    #[cfg(test)]
    pub fn rich_views(&self) -> &[gtk4::TextView] {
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
    let mut diagram_iter = prepared.diagram_results.into_iter();

    for block in prepared.document.blocks {
        match block {
            ParsedBlock::RichText(rich) => {
                if rich.is_empty() {
                    continue;
                }
                let view = build_rich_view(&rich, style, dark, base_dir.clone(), &callbacks);
                root.append(&view);
                rich_views.push(view);
            }
            ParsedBlock::Callout(callout) => {
                let card = gtk4::Box::new(gtk4::Orientation::Vertical, 6);
                card.add_css_class("markdown-callout");
                card.add_css_class(callout.kind.css_class());

                let head = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
                head.add_css_class("markdown-callout-head");
                let icon = gtk4::Image::from_icon_name(callout.kind.icon_name());
                icon.add_css_class("markdown-callout-icon");
                let title_text = callout
                    .custom_title
                    .as_deref()
                    .unwrap_or_else(|| text(callout.kind.title_key()));
                let title = gtk4::Label::new(Some(title_text));
                title.add_css_class("markdown-callout-title");
                title.set_xalign(0.0);
                title.set_hexpand(true);
                title.set_wrap(true);
                head.append(&icon);
                head.append(&title);
                card.append(&head);

                if !callout.body.is_empty() {
                    let body_view = build_rich_view(
                        &callout.body,
                        RenderStyle::Compact,
                        dark,
                        base_dir.clone(),
                        &callbacks,
                    );
                    body_view.add_css_class("markdown-callout-body");
                    card.append(&body_view);
                    rich_views.push(body_view);
                }
                root.append(&card);
            }
            ParsedBlock::Code(code) => {
                let card = CodeBlockCard::new(&code, dark);
                root.append(&card.widget);
                code_cards.push(card);
            }
            ParsedBlock::Table(data) => {
                let table = TableBlock::new(&data, dark, base_dir.clone(), &callbacks);
                root.append(&table.widget);
                tables.push(table);
            }
            ParsedBlock::Diagram(data) => {
                let initial = diagram_iter.next().unwrap_or_else(|| {
                    Err(DiagramError::Engine {
                        kind: "missing".into(),
                    })
                });
                let card = DiagramCard::new(data, initial, dark, diagram_width, engine.clone());
                root.append(&card.widget);
                diagrams.push(card);
            }
            ParsedBlock::Rule => {
                let rule = gtk4::Separator::new(gtk4::Orientation::Horizontal);
                rule.add_css_class("markdown-rule");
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
    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 4);
    card.add_css_class("markdown-frontmatter");
    let grid = gtk4::Grid::new();
    grid.set_column_spacing(12);
    grid.set_row_spacing(4);
    for (row, (key, value)) in entries.iter().enumerate() {
        let key_label = gtk4::Label::new(Some(key));
        key_label.add_css_class("markdown-frontmatter-key");
        key_label.set_xalign(0.0);
        key_label.set_valign(gtk4::Align::Start);

        let value_label = gtk4::Label::new(Some(value));
        value_label.add_css_class("markdown-frontmatter-value");
        value_label.set_xalign(0.0);
        value_label.set_hexpand(true);
        value_label.set_wrap(true);
        value_label.set_selectable(true);

        grid.attach(&key_label, 0, row as i32, 1, 1);
        grid.attach(&value_label, 1, row as i32, 1, 1);
    }
    card.append(&grid);
    card
}

fn build_rich_view(
    block: &RichTextBlock,
    style: RenderStyle,
    dark: bool,
    base_dir: Option<PathBuf>,
    callbacks: &MarkdownCallbacks,
) -> gtk4::TextView {
    let view = gtk4::TextView::new();
    view.set_editable(false);
    view.set_cursor_visible(false);
    view.set_wrap_mode(gtk4::WrapMode::WordChar);
    view.set_hexpand(true);
    view.add_css_class("markdown-rich-view");

    match style {
        RenderStyle::Document => {
            view.set_left_margin(0);
            view.set_right_margin(0);
            view.set_top_margin(0);
            view.set_bottom_margin(0);
            view.set_pixels_above_lines(2);
            view.set_pixels_below_lines(2);
            view.set_pixels_inside_wrap(3);
        }
        RenderStyle::Compact => {
            view.set_left_margin(0);
            view.set_right_margin(0);
            view.set_top_margin(0);
            view.set_bottom_margin(0);
            view.set_pixels_above_lines(1);
            view.set_pixels_below_lines(1);
            view.set_pixels_inside_wrap(2);
        }
    }

    let buffer = view.buffer();
    install_rich_tags(&buffer, style);
    let palette = MarkdownPalette::for_theme(dark);
    apply_rich_palette(&buffer, &palette);
    buffer.set_text(&block.text);

    for para in &block.paragraphs {
        let start = buffer.iter_at_offset(para.start as i32);
        let end = buffer.iter_at_offset(para.end as i32);
        if para.indent_level > 0 {
            let indent_px = i32::from(para.indent_level) * 16;
            let tag = gtk4::TextTag::builder().left_margin(indent_px).build();
            buffer.tag_table().add(&tag);
            buffer.apply_tag(&tag, &start, &end);
        }
        if let Some(level) = para.heading_level {
            let tag_name = heading_tag_name(level);
            buffer.apply_tag_by_name(tag_name, &start, &end);
        } else if para.is_quote {
            buffer.apply_tag_by_name("quote-para", &start, &end);
        } else if para.is_list_item {
            buffer.apply_tag_by_name("list-para", &start, &end);
        } else {
            buffer.apply_tag_by_name("body-para", &start, &end);
        }
    }

    for span in &block.spans {
        let start = buffer.iter_at_offset(span.start as i32);
        let end = buffer.iter_at_offset(span.end as i32);
        let tag_name = match span.kind {
            InlineStyleKind::Heading(level) => heading_tag_name(level),
            InlineStyleKind::Bold => "bold",
            InlineStyleKind::Italic => "italic",
            InlineStyleKind::Strikethrough => "strike",
            InlineStyleKind::InlineCode => "inline-code",
            InlineStyleKind::Link => "link",
            InlineStyleKind::Quote => "quote",
            InlineStyleKind::Muted => "muted",
            InlineStyleKind::TaskChecked => "task-checked",
            InlineStyleKind::TaskUnchecked => "task-unchecked",
        };
        buffer.apply_tag_by_name(tag_name, &start, &end);
    }

    if !block.links.is_empty() {
        let links = Rc::new(block.links.clone());
        let motion = gtk4::EventControllerMotion::new();
        motion.connect_motion(glib::clone!(
            #[weak]
            view,
            #[strong]
            links,
            move |_, x, y| {
                let over_link = link_at_coords(&view, &links, x, y).is_some();
                if over_link {
                    view.set_cursor_from_name(Some("pointer"));
                } else {
                    view.set_cursor(None);
                }
            }
        ));
        view.add_controller(motion);

        let click = gtk4::GestureClick::new();
        let callbacks = callbacks.clone();
        click.connect_released(glib::clone!(
            #[weak]
            view,
            #[strong]
            links,
            move |_, _n, x, y| {
                if view.buffer().has_selection() {
                    return;
                }
                if let Some(dest) = link_at_coords(&view, &links, x, y) {
                    dispatch_link(dest, base_dir.as_deref(), &callbacks);
                }
            }
        ));
        view.add_controller(click);
    }

    view
}

fn link_at_coords<'a>(
    view: &gtk4::TextView,
    links: &'a [LinkSpan],
    x: f64,
    y: f64,
) -> Option<&'a str> {
    let (bx, by) = view.window_to_buffer_coords(gtk4::TextWindowType::Widget, x as i32, y as i32);
    let iter = view.iter_at_location(bx, by)?;
    let offset = iter.offset().max(0) as usize;
    links
        .iter()
        .find(|link| offset >= link.start && offset < link.end)
        .map(|link| link.destination.as_str())
}

fn install_rich_tags(buffer: &gtk4::TextBuffer, style: RenderStyle) {
    let table = buffer.tag_table();
    let scales = match style {
        RenderStyle::Document => [1.45, 1.26, 1.14, 1.06, 1.0, 0.94],
        RenderStyle::Compact => [1.24, 1.15, 1.08, 1.03, 1.0, 0.94],
    };
    let heading_space = match style {
        RenderStyle::Document => [(8, 6), (8, 5), (6, 4), (5, 3), (4, 2), (4, 2)],
        RenderStyle::Compact => [(5, 4), (5, 3), (4, 3), (3, 2), (3, 2), (2, 2)],
    };
    for (idx, (scale, (above, below))) in scales.into_iter().zip(heading_space).enumerate() {
        let level = (idx + 1) as u8;
        let tag = gtk4::TextTag::builder()
            .name(heading_tag_name(level))
            .scale(scale)
            .weight(700)
            .pixels_above_lines(above)
            .pixels_below_lines(below)
            .build();
        table.add(&tag);
    }

    let (body_below, list_below) = match style {
        RenderStyle::Document => (6, 3),
        RenderStyle::Compact => (4, 2),
    };
    table.add(
        &gtk4::TextTag::builder()
            .name("body-para")
            .pixels_below_lines(body_below)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("list-para")
            .pixels_below_lines(list_below)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("quote-para")
            .pixels_above_lines(3)
            .pixels_below_lines(5)
            .build(),
    );
    table.add(&gtk4::TextTag::builder().name("bold").weight(700).build());
    table.add(
        &gtk4::TextTag::builder()
            .name("italic")
            .style(pango::Style::Italic)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("strike")
            .strikethrough(true)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("inline-code")
            .family("monospace")
            .scale(0.92)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("link")
            .underline(pango::Underline::Single)
            .build(),
    );
    table.add(
        &gtk4::TextTag::builder()
            .name("quote")
            .style(pango::Style::Italic)
            .build(),
    );
    table.add(&gtk4::TextTag::builder().name("muted").build());
    table.add(
        &gtk4::TextTag::builder()
            .name("task-checked")
            .weight(700)
            .build(),
    );
    table.add(&gtk4::TextTag::builder().name("task-unchecked").build());
}

fn apply_rich_palette(buffer: &gtk4::TextBuffer, palette: &MarkdownPalette) {
    let table = buffer.tag_table();
    for level in 1..=6 {
        if let Some(tag) = table.lookup(heading_tag_name(level)) {
            tag.set_foreground(Some(palette.heading_fg));
        }
    }
    if let Some(tag) = table.lookup("link") {
        tag.set_foreground(Some(palette.link_fg));
    }
    if let Some(tag) = table.lookup("inline-code") {
        tag.set_foreground(Some(palette.inline_code_fg));
        tag.set_background(Some(palette.inline_code_bg));
    }
    if let Some(tag) = table.lookup("quote") {
        tag.set_foreground(Some(palette.quote_fg));
    }
    if let Some(tag) = table.lookup("muted") {
        tag.set_foreground(Some(palette.muted_fg));
    }
    if let Some(tag) = table.lookup("task-checked") {
        tag.set_foreground(Some(palette.task_checked_fg));
    }
    if let Some(tag) = table.lookup("task-unchecked") {
        tag.set_foreground(Some(palette.muted_fg));
    }
}

fn heading_tag_name(level: u8) -> &'static str {
    match level {
        1 => "h1",
        2 => "h2",
        3 => "h3",
        4 => "h4",
        5 => "h5",
        _ => "h6",
    }
}

pub fn resolve_link_target(destination: &str, base_dir: Option<&Path>) -> Option<LinkTarget> {
    let trimmed = destination.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return Some(LinkTarget::ExternalUri(trimmed.to_owned()));
    }

    let base = base_dir.unwrap_or_else(|| Path::new("."));
    if let Some(location) = terminal::location(trimmed, base, base) {
        return Some(LinkTarget::LocalPath {
            path: location.path,
            line: location.line,
            col: location.col,
        });
    }

    let (raw_path, fragment) = trimmed
        .split_once('#')
        .map_or((trimmed, None), |(p, f)| (p, Some(f)));
    if raw_path.is_empty() {
        return None;
    }
    let line = fragment
        .and_then(|frag| frag.strip_prefix('L').or_else(|| frag.strip_prefix('l')))
        .and_then(|digits| digits.parse::<usize>().ok());
    let candidate = Path::new(raw_path);
    let path = if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        base.join(candidate)
    };
    Some(LinkTarget::LocalPath {
        path,
        line,
        col: None,
    })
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
