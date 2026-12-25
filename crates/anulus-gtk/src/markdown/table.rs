use super::{
    MarkdownCallbacks, dispatch_link, install_vertical_scroll_passthrough,
    parser::{InlineStyleKind, TableAlignment, TableCell, TableData},
    theme::MarkdownPalette,
};
use gtk4::{glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    path::PathBuf,
    rc::Rc,
};

pub const TABLE_INITIAL_ROWS: usize = 40;
pub const TABLE_ROW_BATCH: usize = 40;
const TABLE_AUTOLOAD_MARGIN_PX: f64 = 400.0;

type ScrollSignalSlot = Option<(glib::WeakRef<gtk4::Adjustment>, glib::SignalHandlerId)>;

struct TableInner {
    scroller: gtk4::ScrolledWindow,
    grid: gtk4::Grid,
    data: TableData,
    base_dir: Option<PathBuf>,
    callbacks: MarkdownCallbacks,
    palette: RefCell<MarkdownPalette>,
    cells: RefCell<Vec<(gtk4::Label, TableCell, bool)>>,
    last_row_wraps: RefCell<Vec<gtk4::Box>>,
    rendered_rows: Cell<usize>,
    loading_batch: Cell<bool>,
    scroll_signal: RefCell<ScrollSignalSlot>,
}

impl TableInner {
    fn append_next_batch(&self) -> usize {
        if self.loading_batch.replace(true) {
            return 0;
        }
        let total_rows = self.data.rows.len();
        let start_row = self.rendered_rows.get();
        if start_row >= total_rows {
            self.loading_batch.set(false);
            self.disconnect_scroll_listener();
            return 0;
        }
        let end_row = (start_row + TABLE_ROW_BATCH).min(total_rows);
        let is_final_batch = end_row >= total_rows;

        for wrap in self.last_row_wraps.borrow_mut().drain(..) {
            wrap.remove_css_class("markdown-table-last-row");
        }

        let palette = self.palette.borrow().clone();
        let mut new_cells = Vec::new();
        let mut new_last_row_wraps = Vec::new();

        for row_idx in start_row..end_row {
            let row = &self.data.rows[row_idx];
            let is_even = row_idx % 2 == 1;
            let is_last = is_final_batch && row_idx + 1 == total_rows;
            let col_count = self.data.headers.len().max(row.len());
            for col in 0..col_count {
                let cell = row.get(col).cloned().unwrap_or_default();
                let align = self
                    .data
                    .alignments
                    .get(col)
                    .copied()
                    .unwrap_or(TableAlignment::Left);
                let label = build_cell_label(
                    &cell,
                    align,
                    false,
                    &palette,
                    self.base_dir.clone(),
                    &self.callbacks,
                );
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
                } else if row_idx + 1 == end_row {
                    new_last_row_wraps.push(wrap.clone());
                }
                wrap.set_hexpand(true);
                wrap.append(&label);
                self.grid
                    .attach(&wrap, col as i32, (row_idx + 1) as i32, 1, 1);
                new_cells.push((label, cell, false));
            }
        }

        self.cells.borrow_mut().extend(new_cells);
        *self.last_row_wraps.borrow_mut() = new_last_row_wraps;
        self.rendered_rows.set(end_row);
        if is_final_batch {
            self.disconnect_scroll_listener();
        }
        self.loading_batch.set(false);
        end_row - start_row
    }

    fn disconnect_scroll_listener(&self) {
        if let Some((weak_adj, handler_id)) = self.scroll_signal.borrow_mut().take()
            && let Some(adj) = weak_adj.upgrade()
        {
            adj.disconnect(handler_id);
        }
    }

    fn attach_scroll_listener(self: &Rc<Self>) {
        if self.rendered_rows.get() >= self.data.rows.len() {
            return;
        }
        self.disconnect_scroll_listener();
        let Some(parent_scroll) = find_ancestor_scrolled_window(&self.scroller) else {
            return;
        };
        let vadj = parent_scroll.vadjustment();
        let handler_id = vadj.connect_value_changed(glib::clone!(
            #[weak(rename_to = inner)]
            self,
            #[weak]
            parent_scroll,
            move |adj| {
                if inner.rendered_rows.get() >= inner.data.rows.len() {
                    inner.disconnect_scroll_listener();
                    return;
                }
                let page = adj.page_size();
                if page <= 0.0 {
                    return;
                }
                let visible_bottom = adj.value() + page + TABLE_AUTOLOAD_MARGIN_PX;
                let near_bottom = if let Some(child) = parent_scroll.child()
                    && let Some(bounds) = inner.scroller.compute_bounds(&child)
                {
                    f64::from(bounds.y() + bounds.height()) <= visible_bottom
                } else {
                    (adj.upper() - visible_bottom) <= 0.0
                };
                if near_bottom {
                    inner.append_next_batch();
                }
            }
        ));
        *self.scroll_signal.borrow_mut() = Some((vadj.downgrade(), handler_id));
    }
}

pub struct TableBlock {
    pub widget: gtk4::ScrolledWindow,
    inner: Rc<TableInner>,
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

        let scroller = gtk4::ScrolledWindow::builder()
            .child(&grid)
            .hscrollbar_policy(gtk4::PolicyType::Automatic)
            .vscrollbar_policy(gtk4::PolicyType::Never)
            .propagate_natural_width(false)
            .propagate_natural_height(true)
            .hexpand(true)
            .build();
        scroller.add_css_class("markdown-table-wrap");
        install_vertical_scroll_passthrough(&scroller);

        let inner = Rc::new(TableInner {
            scroller: scroller.clone(),
            grid,
            data: data.clone(),
            base_dir,
            callbacks: callbacks.clone(),
            palette: RefCell::new(palette),
            cells: RefCell::new(cells),
            last_row_wraps: RefCell::new(Vec::new()),
            rendered_rows: Cell::new(0),
            loading_batch: Cell::new(false),
            scroll_signal: RefCell::new(None),
        });

        let initial_target = data.rows.len().min(TABLE_INITIAL_ROWS);
        if initial_target > 0 {
            inner.append_next_batch();
        }

        if data.rows.len() > TABLE_INITIAL_ROWS {
            scroller.connect_map(glib::clone!(
                #[weak]
                inner,
                move |_| {
                    inner.attach_scroll_listener();
                }
            ));
            scroller.connect_unmap(glib::clone!(
                #[weak]
                inner,
                move |_| {
                    inner.disconnect_scroll_listener();
                }
            ));
            scroller.connect_destroy(glib::clone!(
                #[weak]
                inner,
                move |_| {
                    inner.disconnect_scroll_listener();
                }
            ));
        }

        Self {
            widget: scroller,
            inner,
        }
    }

    pub fn apply_palette(&self, palette: &MarkdownPalette) {
        *self.inner.palette.borrow_mut() = palette.clone();
        let cells = self.inner.cells.borrow();
        for (label, cell, is_header) in cells.iter() {
            label.set_markup(&cell_to_pango_markup(cell, *is_header, palette));
        }
    }

    #[cfg(test)]
    pub fn rendered_row_count(&self) -> usize {
        self.inner.rendered_rows.get()
    }

    #[cfg(test)]
    pub fn total_row_count(&self) -> usize {
        self.inner.data.rows.len()
    }

    #[cfg(test)]
    pub fn materialized_cell_count(&self) -> usize {
        self.inner.cells.borrow().len()
    }

    #[cfg(test)]
    pub fn append_next_batch(&self) -> usize {
        self.inner.append_next_batch()
    }
}

fn find_ancestor_scrolled_window(widget: &impl IsA<gtk4::Widget>) -> Option<gtk4::ScrolledWindow> {
    let mut ancestor = widget.parent();
    while let Some(node) = ancestor {
        if let Some(scroll) = node.downcast_ref::<gtk4::ScrolledWindow>() {
            return Some(scroll.clone());
        }
        ancestor = node.parent();
    }
    None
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
    crate::selection::enable_exclusive_selection(&label);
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
            rendered = format!("<span {}>{rendered}</span>", palette.inline_code_attrs);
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
