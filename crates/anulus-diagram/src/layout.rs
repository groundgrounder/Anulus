use crate::text::{RowStyle, Style, row, translate};
use crate::theme::{self, ACCENT_HUES, DiagramTheme};
use crate::{Color, FontMetrics, HitRegion, Metrics, Point, Primitive, Rect, Scene, Theme, Tree};
use std::collections::HashSet;
use std::fmt;
use std::time::Instant;

const COLUMN_GAP: f64 = 32.0;
const PANEL_GAP: f64 = 24.0;
const SIDE: f64 = 24.0;
const BRANCH_BAR_OFFSET: f64 = 10.0;

#[derive(Clone, Debug)]
pub struct LayoutOptions {
    /// 正文栏宽度，含图容器的左右各 24px 内边距。
    pub width: f64,
    pub theme: Theme,
    pub collapsed: HashSet<String>,
    pub previous: Option<crate::PreviousGraph>,
    pub viewport: Option<crate::GraphViewport>,
}

impl Default for LayoutOptions {
    fn default() -> Self {
        Self {
            width: 700.0,
            theme: Theme::Light,
            collapsed: HashSet::new(),
            previous: None,
            viewport: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayoutError(pub String);
impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for LayoutError {}

/// 连续分组的动态规划；各高度已含末尾 24px，和 v2 样稿的目标函数相同。
pub fn partition(heights: &[f64], k: usize) -> Vec<std::ops::Range<usize>> {
    if heights.is_empty() {
        return Vec::new();
    }
    let k = k.clamp(1, heights.len());
    let n = heights.len();
    let mut prefix = vec![0.0; n + 1];
    for (i, h) in heights.iter().enumerate() {
        prefix[i + 1] = prefix[i] + h;
    }
    let mut best = vec![vec![f64::INFINITY; n + 1]; k + 1];
    let mut cut = vec![vec![0; n + 1]; k + 1];
    best[0][0] = 0.0;
    for c in 1..=k {
        for i in c..=n {
            for j in c - 1..i {
                let cost = best[c - 1][j].max(prefix[i] - prefix[j]);
                // 并列时取靠后的切点：前面的栏多放，空位落在右下角，和普通分栏排版一致；
                // 容差吸收前缀和相减的浮点误差，让等高分支稳定判为并列
                if cost <= best[c][i] + 1e-6 {
                    best[c][i] = best[c][i].min(cost);
                    cut[c][i] = j;
                }
            }
        }
    }
    let mut result = Vec::new();
    let mut i = n;
    for c in (1..=k).rev() {
        result.push(cut[c][i]..i);
        i = cut[c][i];
    }
    result.reverse();
    result
}

struct Panel {
    primitives: Vec<Primitive>,
    hits: Vec<HitRegion>,
    height: f64,
}

struct PanelLayout<'a> {
    tree: &'a Tree,
    options: &'a LayoutOptions,
    theme: &'a DiagramTheme,
    fonts: &'a mut dyn FontMetrics,
    width: f64,
    hue: f64,
    panel: Panel,
}

struct Frame {
    index: usize,
    depth: usize,
    bottom: f64,
    top: f64,
    next_child: usize,
    guide: bool,
}

impl PanelLayout<'_> {
    /// 单层排版：递归会让极深单链耗尽线程栈，这里改为显式栈。
    fn enter(&mut self, index: usize, depth: usize, y: f64) -> Frame {
        let node = &self.tree.nodes[index];
        let head = depth == 0;
        // 极深树仍保留可读文字宽度，正常深度完全按样稿的 17.5px 缩进。
        let x = (depth as f64 * 17.5).min((self.width - 48.0).max(0.0));
        let text_x = if head { x + BRANCH_BAR_OFFSET } else { x };
        let has_children = !node.children.is_empty();
        let collapsed = has_children && self.options.collapsed.contains(&node.id);
        let link = crate::wikilink::extract(&node.label);
        let display = link
            .as_ref()
            .map_or(node.label.as_str(), |link| link.display.as_str());
        let accent_title = self.theme.title_for_hue(self.hue);
        let color = if head {
            accent_title
        } else if has_children {
            self.theme.text
        } else {
            self.theme.text_secondary
        };
        let mut text = row(
            display,
            node.prefix.as_deref(),
            collapsed.then_some(node.children.len()),
            RowStyle {
                main: Style {
                    size: if head { 16.5 } else { 15.0 },
                    weight: if head {
                        600
                    } else if has_children {
                        500
                    } else {
                        400
                    },
                    color,
                },
                muted: self.theme.text_muted,
                badge_color: accent_title,
                line_height: if head { 24.0 } else { 23.0 },
                root: false,
            },
            (self.width - text_x).max(36.0),
            self.fonts,
        );
        let height = text.height + 6.0;
        if head {
            // 一级分支头左侧轻盈强调胶囊，与下方引导竖线同轴对齐。
            self.panel.primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: x + 1.25,
                    y: y + 4.5,
                    width: 3.0,
                    height: 15.0,
                },
                radius: 1.5,
                color: accent_title,
            });
        }
        translate(
            &mut text.primitives,
            text_x,
            y + if head { 0.0 } else { 3.0 },
        );
        self.panel.primitives.extend(text.primitives);
        self.panel.hits.push(HitRegion {
            node_id: node.id.clone(),
            label: display.to_owned(),
            prefix: node.prefix.clone(),
            rect: Rect {
                x,
                y,
                width: self.width - x,
                height,
            },
            can_collapse: has_children,
            collapsed,
            source_range: node.source_range.clone(),
            link_target: link.as_ref().map(|link| link.target.clone()),
            link_heading: link.as_ref().and_then(|link| link.heading.clone()),
        });
        let bottom = y + height;
        Frame {
            index,
            depth,
            bottom,
            top: bottom,
            next_child: 0,
            guide: has_children && !collapsed,
        }
    }

    fn node(&mut self, index: usize, depth: usize, y: f64) -> f64 {
        let mut stack = vec![self.enter(index, depth, y)];
        loop {
            let next = {
                let frame = stack.last_mut().unwrap();
                let children = &self.tree.nodes[frame.index].children;
                if frame.guide && frame.next_child < children.len() {
                    let child = children[frame.next_child];
                    frame.next_child += 1;
                    Some((child, frame.depth + 1, frame.bottom))
                } else {
                    None
                }
            };
            if let Some((child, child_depth, child_y)) = next {
                stack.push(self.enter(child, child_depth, child_y));
                continue;
            }
            let mut frame = stack.pop().unwrap();
            if frame.guide {
                let guide_x = ((frame.depth as f64 * 17.5) + 2.75).min(self.width - 44.0);
                self.panel.primitives.push(Primitive::Line {
                    from: Point {
                        x: guide_x,
                        y: frame.top,
                    },
                    to: Point {
                        x: guide_x,
                        y: frame.bottom,
                    },
                    width: if frame.depth == 0 { 1.75 } else { 1.5 },
                    color: self.theme.guide_for_hue(self.hue),
                });
                frame.bottom += 2.0;
            }
            match stack.last_mut() {
                Some(parent) => parent.bottom = frame.bottom,
                None => return frame.bottom,
            }
        }
    }
}

pub fn layout(
    tree: &Tree,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if tree.nodes.is_empty() || tree.root >= tree.nodes.len() {
        return Err(LayoutError("Tree has no valid root".into()));
    }
    let theme = DiagramTheme::new(options.theme);
    let inner = options.width - SIDE * 2.0;
    let root = &tree.nodes[tree.root];
    let root_hue = tree
        .root_style()
        .and_then(|s| {
            s.stroke
                .as_deref()
                .and_then(Color::parse_css)
                .or_else(|| s.fill.as_deref().and_then(Color::parse_css))
        })
        .map(Color::hue);
    let hues = ACCENT_HUES
        .iter()
        .copied()
        .filter(|h| {
            root_hue.is_none_or(|r| {
                let d = (h - r).abs();
                d.min(360.0 - d) > 20.0
            })
        })
        .collect::<Vec<_>>();
    let root_color = root_hue.map_or(theme.text, |h| theme.title_for_hue(h));
    let root_collapsed = options.collapsed.contains(&root.id) && !root.children.is_empty();
    let root_link = crate::wikilink::extract(&root.label);
    let root_display = root_link
        .as_ref()
        .map_or(root.label.as_str(), |link| link.display.as_str());
    let mut title = row(
        root_display,
        None,
        root_collapsed.then_some(root.children.len()),
        RowStyle {
            main: Style {
                size: 21.0,
                weight: 650,
                color: root_color,
            },
            muted: theme.text_muted,
            badge_color: root_color,
            line_height: 21.0 * 1.35,
            root: true,
        },
        inner,
        fonts,
    );
    translate(&mut title.primitives, SIDE, 22.0);
    let rule_width = if root_hue.is_some() { 2.0 } else { 1.0 };
    let rule_y = 22.0 + title.height + 14.0 + rule_width / 2.0;
    let header_tint = root_hue.map_or(theme.card_header_fill, |h| {
        Color::oklch(
            if theme.dark { 0.245 } else { 0.960 },
            if theme.dark { 0.024 } else { 0.018 },
            h,
        )
    });
    let rule_color = root_hue.map_or(theme.divider, |h| theme.rule_for_hue(h));
    let mut primitives = Vec::with_capacity(title.primitives.len() + 64);
    let band_rect = Rect {
        x: theme::CANVAS_BORDER_WIDTH,
        y: theme::CANVAS_BORDER_WIDTH,
        width: (options.width - theme::CANVAS_BORDER_WIDTH * 2.0).max(0.0),
        height: (rule_y - theme::CANVAS_BORDER_WIDTH).max(0.0),
    };
    primitives.push(Primitive::GraphShape {
        rect: band_rect,
        shape: crate::Shape::Subroutine,
        outline: theme::top_rounded_rect_outline(
            band_rect,
            theme::CANVAS_RADIUS - theme::CANVAS_BORDER_WIDTH,
        ),
        details: Vec::new(),
        fill: header_tint,
        stroke: Color::TRANSPARENT,
        stroke_width: 0.0,
    });
    primitives.push(Primitive::Line {
        from: Point {
            x: theme::CANVAS_BORDER_WIDTH,
            y: rule_y,
        },
        to: Point {
            x: options.width - theme::CANVAS_BORDER_WIDTH,
            y: rule_y,
        },
        width: rule_width,
        color: rule_color,
    });
    primitives.append(&mut title.primitives);
    let mut hits = vec![HitRegion {
        node_id: root.id.clone(),
        label: root_display.to_owned(),
        prefix: root.prefix.clone(),
        rect: Rect {
            x: SIDE,
            y: 22.0,
            width: inner,
            height: title.height,
        },
        can_collapse: !root.children.is_empty(),
        collapsed: root_collapsed,
        source_range: root.source_range.clone(),
        link_target: root_link.as_ref().map(|link| link.target.clone()),
        link_heading: root_link.as_ref().and_then(|link| link.heading.clone()),
    }];
    let start_y = rule_y + rule_width / 2.0 + 22.0;
    let branches = if root_collapsed {
        &[][..]
    } else {
        &root.children[..]
    };
    let title_minimum = branches
        .iter()
        .map(|&branch| {
            let node = &tree.nodes[branch];
            let title = crate::wikilink::display(&node.label)
                .replace("<br/>", " ")
                .replace("<br>", " ")
                .replace("<br />", " ");
            let prefix = node
                .prefix
                .as_ref()
                .map(|p| format!("{p}："))
                .unwrap_or_default();
            fonts.measure(&format!("{prefix}{title}"), 16.5, 600).width + BRANCH_BAR_OFFSET
        })
        .fold(160.0_f64, f64::max)
        .clamp(160.0, 300.0);
    // 短标题允许紧凑分栏；分区内的长行仍保留阅读宽度，避免大型深树因短标题突增栏数。
    let mut minimum = title_minimum;
    let mut pending: Vec<_> = branches.iter().map(|&node| (node, 0_usize)).collect();
    while let Some((index, depth)) = pending.pop() {
        let node = &tree.nodes[index];
        let width = fonts
            .measure(
                &crate::wikilink::display(&node.label),
                if depth == 0 { 16.5 } else { 15.0 },
                if depth == 0 { 600 } else { 400 },
            )
            .width;
        minimum = minimum.max((width + depth as f64 * 17.5).clamp(160.0, 300.0));
        pending.extend(node.children.iter().map(|&child| (child, depth + 1)));
    }
    let columns = (((inner + COLUMN_GAP) / (minimum + COLUMN_GAP)).floor() as usize)
        .max(1)
        .min(branches.len().max(1));
    let column_width = (inner - COLUMN_GAP * (columns - 1) as f64) / columns as f64;
    let mut panels = Vec::new();
    for (i, &branch) in branches.iter().enumerate() {
        let mut builder = PanelLayout {
            tree,
            options,
            theme: &theme,
            fonts,
            width: column_width,
            hue: hues[i % hues.len()],
            panel: Panel {
                primitives: Vec::new(),
                hits: Vec::new(),
                height: 0.0,
            },
        };
        builder.panel.height = builder.node(branch, 0, 0.0);
        panels.push(builder.panel);
    }
    let heights = panels
        .iter()
        .map(|p| p.height + PANEL_GAP)
        .collect::<Vec<_>>();
    let groups = partition(&heights, columns);
    let mut bottom = start_y;
    for (column, group) in groups.into_iter().enumerate() {
        let x = SIDE + column as f64 * (column_width + COLUMN_GAP);
        let mut y = start_y;
        for index in group {
            let panel = &mut panels[index];
            translate(&mut panel.primitives, x, y);
            primitives.append(&mut panel.primitives);
            for hit in &mut panel.hits {
                hit.rect.x += x;
                hit.rect.y += y;
            }
            hits.append(&mut panel.hits);
            bottom = bottom.max(y + panel.height);
            y += panel.height + PANEL_GAP;
        }
    }
    let height = bottom + 26.0;
    theme.prepend_canvas(&mut primitives, options.width, height);
    let min_font_px = primitives
        .iter()
        .filter_map(|p| {
            if let Primitive::Text(t) = p {
                Some(t.font_size)
            } else {
                None
            }
        })
        .fold(21.0, f64::min);
    let horizontal_overflow = primitives.iter().any(|p| match p {
        Primitive::Text(t) => {
            t.baseline.x < -0.001 || t.baseline.x + t.width > options.width + 0.001
        }
        Primitive::RoundedRect { rect, .. } => {
            rect.x < -0.001 || rect.x + rect.width > options.width + 0.001
        }
        Primitive::GraphShape { rect, .. } | Primitive::LabelBackground { rect, .. } => {
            rect.x < -0.001 || rect.x + rect.width > options.width + 0.001
        }
        Primitive::GraphPath { points, width, .. } => points.iter().any(|point| {
            point.x - width / 2.0 < -0.001 || point.x + width / 2.0 > options.width + 0.001
        }),
        Primitive::Line {
            from, to, width, ..
        } => {
            from.x.min(to.x) - width / 2.0 < -0.001
                || from.x.max(to.x) + width / 2.0 > options.width + 0.001
        }
    });
    // 命中区域按纵向起点扫描，只在仍可能相交的范围内比较，避免深链的 O(n²) 检查。
    let mut ordered = (0..hits.len()).collect::<Vec<_>>();
    ordered.sort_by(|&a, &b| hits[a].rect.y.total_cmp(&hits[b].rect.y));
    let mut active: Vec<usize> = Vec::new();
    let mut node_overlaps = 0;
    for index in ordered {
        let rect = hits[index].rect;
        active.retain(|&other| rect.y < hits[other].rect.y + hits[other].rect.height - 0.001);
        node_overlaps += active
            .iter()
            .filter(|&&other| {
                let other = hits[other].rect;
                rect.x < other.x + other.width - 0.001 && other.x < rect.x + rect.width - 0.001
            })
            .count();
        active.push(index);
    }
    let fonts_used = fonts.used_fonts().into_iter().filter(|f| primitives.iter().any(|p| matches!(p, Primitive::Text(t) if t.font_family == f.family && (t.font_weight == f.weight || f.family == "Deterministic")))).collect();
    let mut scene = Scene {
        width: options.width,
        height,
        primitives,
        hit_regions: hits,
        metrics: Metrics {
            columns,
            diagram_height: height,
            min_font_px,
            horizontal_overflow,
            node_overlaps,
            fonts: fonts_used,
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue,
            branch_hues: (0..branches.len()).map(|i| hues[i % hues.len()]).collect(),
            diagram_kind: "tree".into(),
        },
    };
    crate::chart_layout::apply_scene_title(&mut scene, None, tree.title.as_deref(), theme, fonts);
    Ok(scene)
}
