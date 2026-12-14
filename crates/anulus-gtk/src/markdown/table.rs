use super::{
    MarkdownCallbacks, dispatch_link, install_vertical_scroll_passthrough,
    parser::{InlineStyleKind, TableAlignment, TableCell, TableData},
    theme::MarkdownPalette,
};
use gtk4::{glib, prelude::*};
use std::path::PathBuf;

pub struct TableBlock {
    pub widget: gtk4::ScrolledWindow,
    cells: Vec<(gtk4::Label, TableCell, bool)>,
}

impl TableBlock {
    pub fn new(
        data: &TableData,
        dark: bool,
        base_dir: Option<PathBuf>,
        callbacks: &MarkdownCallbacks,
    ) -> Self {
        let grid = gtk4::Grid::new();
        grid.add_css_class("markdown-table-grid");
        grid.set_column_spacing(0);
        grid.set_row_spacing(0);
        grid.set_hexpand(true);

        let palette = MarkdownPalette::for_theme(dark);
        let mut cells = Vec::new();
        let has_rows = !data.rows.is_empty();

        let header_count = data.headers.len();
        for (col, cell) in data.headers.iter().enumerate() {
            let align = data
                .alignments
                .get(col)
                .copied()
                .unwrap_or(TableAlignment::Left);
            let label = build_cell_label(cell, align, true, &palette, base_dir.clone(), callbacks);
            let wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
            wrap.add_css_class("markdown-table-cell");
            wrap.add_css_class("markdown-table-header");
            if col + 1 == header_count {
                wrap.add_css_class("markdown-table-last-col");
            }
            if !has_rows {
                wrap.add_css_class("markdown-table-last-row");
            }
            wrap.set_hexpand(true);
            wrap.append(&label);
            grid.attach(&wrap, col as i32, 0, 1, 1);
            cells.push((label, cell.clone(), true));
        }

        let row_count = data.rows.len();
        for (row_idx, row) in data.rows.iter().enumerate() {
            let is_even = row_idx % 2 == 1;
            let is_last = row_idx + 1 == row_count;
            let col_count = data.headers.len().max(row.len());
            for col in 0..col_count {
                let cell = row.get(col).cloned().unwrap_or_default();
                let align = data
                    .alignments
                    .get(col)
                    .copied()
                    .unwrap_or(TableAlignment::Left);
                let label =
                    build_cell_label(&cell, align, false, &palette, base_dir.clone(), callbacks);
                let wrap = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
                wrap.add_css_class("markdown-table-cell");
                if col + 1 == col_count {
                    wrap.add_css_class("markdown-table-last-col");
                }
                if is_even {
                    wrap.add_css_class("markdown-table-row-even");
                }
                if is_last {
                    wrap.add_css_class("markdown-table-last-row");
                }
                wrap.set_hexpand(true);
                wrap.append(&label);
                grid.attach(&wrap, col as i32, (row_idx + 1) as i32, 1, 1);
                cells.push((label, cell, false));
            }
        }

        let scroller = gtk4::ScrolledWindow::builder()
            .child(&grid)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        scroller.add_css_class("markdown-table-wrap");
        install_vertical_scroll_passthrough(&scroller);

        Self {
            widget: scroller,
            cells,
        }
    }

    pub fn apply_theme(&self, dark: bool) {
        let palette = MarkdownPalette::for_theme(dark);
        for (label, cell, is_header) in &self.cells {
            label.set_markup(&cell_to_pango_markup(cell, *is_header, &palette));
        }
    }
}

fn build_cell_label(
    cell: &TableCell,
    align: TableAlignment,
    is_header: bool,
    palette: &MarkdownPalette,
    base_dir: Option<PathBuf>,
    callbacks: &MarkdownCallbacks,
) -> gtk4::Label {
    let label = gtk4::Label::new(None);
    label.set_use_markup(true);
    label.set_markup(&cell_to_pango_markup(cell, is_header, palette));
    label.set_selectable(true);
    label.set_wrap(false);
    label.set_hexpand(true);
    let (xalign, justify) = match align {
        TableAlignment::Left => (0.0, gtk4::Justification::Left),
        TableAlignment::Center => (0.5, gtk4::Justification::Center),
        TableAlignment::Right => (1.0, gtk4::Justification::Right),
    };
    label.set_xalign(xalign);
    label.set_justify(justify);

    let callbacks = callbacks.clone();
    label.connect_activate_link(move |_, uri| {
        dispatch_link(uri, base_dir.as_deref(), &callbacks);
        glib::Propagation::Stop
    });
    label
}

fn cell_to_pango_markup(cell: &TableCell, is_header: bool, palette: &MarkdownPalette) -> String {
    let chars: Vec<char> = cell.text.chars().collect();
    if chars.is_empty() {
        return String::new();
    }

    let mut boundaries = vec![0usize, chars.len()];
    for span in &cell.spans {
        boundaries.push(span.start.min(chars.len()));
        boundaries.push(span.end.min(chars.len()));
    }
    for link in &cell.links {
        boundaries.push(link.start.min(chars.len()));
        boundaries.push(link.end.min(chars.len()));
    }
    boundaries.sort_unstable();
    boundaries.dedup();

    let mut out = String::new();
    for pair in boundaries.windows(2) {
        let (start, end) = (pair[0], pair[1]);
        if start >= end {
            continue;
        }
        let segment: String = chars[start..end].iter().collect();
        let mut rendered = glib::markup_escape_text(&segment).to_string();

        let mut bold = is_header;
        let mut italic = false;
        let mut strike = false;
        let mut code = false;
        for span in &cell.spans {
            if span.start <= start && span.end >= end {
                match span.kind {
                    InlineStyleKind::Bold => bold = true,
                    InlineStyleKind::Italic => italic = true,
                    InlineStyleKind::Strikethrough => strike = true,
                    InlineStyleKind::InlineCode => code = true,
                    _ => {}
                }
            }
        }
        let link = cell
            .links
            .iter()
            .find(|link| link.start <= start && link.end >= end);

        if code {
            rendered = format!(
                "<span font_family=\"monospace\" foreground=\"{}\" background=\"{}\">{}</span>",
                palette.inline_code_fg, palette.inline_code_bg, rendered
            );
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
        if let Some(link) = link {
            let escaped_href = glib::markup_escape_text(&link.destination);
            rendered = format!(
                "<a href=\"{escaped_href}\"><span foreground=\"{}\">{rendered}</span></a>",
                palette.link_fg
            );
        }
        out.push_str(&rendered);
    }
    out
}
