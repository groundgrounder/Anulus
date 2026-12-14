//! Mermaid `gitGraph` 响应式分支合并图布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    bounding_rect, circle_outline, count_overlaps, fit_text, max_text_width, primitives_overflow_x,
    push_centered_multiline, push_centered_runs, push_runs, wrap_multiline,
};
use crate::git_graph::{GitCommit, GitCommitKind, GitCommitType, GitDirection, GitGraphDiagram};
use crate::text::{Style, translate};
use crate::theme::{Accent, BadgeStyle, DiagramTheme};
use crate::{
    Color, EdgeLine, FontMetrics, HitRegion, LayoutError, LayoutOptions, Marker, Metrics, Point,
    Primitive, Rect, Scene, Shape,
};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const BRANCH_SIZE: f64 = 12.6;
const BRANCH_LINE_H: f64 = 16.5;
const COMMIT_ID_SIZE: f64 = 11.4;
const COMMIT_ID_LINE_H: f64 = 14.5;
const TAG_SIZE: f64 = 10.6;
const VERTICAL_BREAKPOINT: f64 = 560.0;
const MIN_HORIZ_COL_STEP: f64 = 56.0;
const COMMIT_R: f64 = 6.8;
const TRACK_WIDTH: f64 = 2.4;

pub fn layout_git_graph(
    diagram: &GitGraphDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.commits.is_empty() {
        return Err(LayoutError("Git graph has no commits".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;

    let mut y = SIDE;
    if let Some(title) = &diagram.title {
        let layout = wrap_multiline(
            title,
            Style {
                size: TITLE_SIZE,
                weight: 600,
                color: theme.text,
            },
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = layout.height;
        push_centered_multiline(&mut primitives, layout.primitives, SIDE, y, inner_w);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 18.0;
    }

    // 决定水平泳道还是纵向泳道
    let max_branch_w = diagram
        .branches
        .iter()
        .map(|b| fonts.measure(&b.name, BRANCH_SIZE, 600).width + 26.0)
        .fold(64.0_f64, f64::max)
        .min((inner_w * 0.24).max(78.0));
    let n_commits = diagram.commits.len();
    let avail_track_w = (inner_w - max_branch_w - 42.0).max(40.0);
    let horiz_step = if n_commits > 1 {
        avail_track_w / (n_commits - 1) as f64
    } else {
        avail_track_w
    };

    let use_vertical = matches!(
        diagram.direction,
        GitDirection::TopToBottom | GitDirection::BottomToTop
    ) || width < VERTICAL_BREAKPOINT
        || (n_commits > 1 && horiz_step < MIN_HORIZ_COL_STEP);

    let (body_bottom, columns) = if use_vertical {
        render_vertical(
            diagram,
            y,
            width,
            inner_w,
            theme,
            fonts,
            &mut primitives,
            &mut hit_regions,
            &mut min_font_px,
        )
    } else {
        render_horizontal(
            diagram,
            y,
            width,
            inner_w,
            max_branch_w,
            theme,
            fonts,
            &mut primitives,
            &mut hit_regions,
            &mut min_font_px,
        )
    };

    let height = body_bottom + SIDE;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                COMMIT_ID_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "gitgraph".into(),
        },
    })
}

fn commit_display_label(diagram: &GitGraphDiagram, commit: &GitCommit) -> Option<String> {
    if commit.explicit_id {
        return Some(commit.id.clone());
    }
    if let Some(src_idx) = commit.cherry_pick_from {
        return Some(diagram.commits[src_idx].id.clone());
    }
    None
}

fn branch_accent(lane: usize) -> Accent {
    Accent::ALL[lane % Accent::ALL.len()]
}

fn branch_stroke_color(theme: DiagramTheme, lane: usize) -> Color {
    theme.chart_series_color(lane)
}

#[allow(clippy::too_many_arguments)]
fn render_horizontal(
    diagram: &GitGraphDiagram,
    top_y: f64,
    width: f64,
    inner_w: f64,
    label_col_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
) -> (f64, usize) {
    let n_lanes = diagram.branch_order.len();
    let mut lane_of_branch = vec![0usize; diagram.branches.len()];
    for (lane, &branch_idx) in diagram.branch_order.iter().enumerate() {
        lane_of_branch[branch_idx] = lane;
    }

    let n_commits = diagram.commits.len();
    let track_left = SIDE + label_col_w + 22.0;
    // 为最右侧提交的标签与徽章预留舒适右边距
    let last_extra_right = diagram
        .commits
        .last()
        .map(|c| {
            let id_w = commit_display_label(diagram, c)
                .map_or(0.0, |s| fonts.measure(&s, COMMIT_ID_SIZE, 500).width / 2.0);
            let tag_w = c.tag.as_deref().map_or(0.0, |t| {
                (fonts.measure(t, TAG_SIZE, 600).width + 14.0) / 2.0
            });
            id_w.max(tag_w).min(48.0)
        })
        .unwrap_or(18.0)
        .max(18.0);
    let track_right = (width - SIDE - last_extra_right).max(track_left + 20.0);
    let track_span = (track_right - track_left).max(0.0);

    let commit_x: Vec<f64> = if n_commits == 1 {
        vec![track_left + (track_span * 0.25).min(60.0)]
    } else {
        let step = track_span / (n_commits - 1) as f64;
        (0..n_commits)
            .map(|i| track_left + i as f64 * step)
            .collect()
    };
    let step = if n_commits > 1 {
        track_span / (n_commits - 1) as f64
    } else {
        80.0
    };

    // 预排每条泳道的提交 ID 与 tag，计算精确的上下净空高度与零碰撞位置
    let mut lane_above = vec![20.0_f64; n_lanes];
    let mut lane_below = vec![22.0_f64; n_lanes];

    struct PlannedId {
        commit_idx: usize,
        row: usize,
        x: f64,
        w: f64,
        h: f64,
        prims: Vec<Primitive>,
    }
    struct PlannedTag {
        commit_idx: usize,
        row: usize,
        rect: Rect,
        text: String,
    }

    let mut lane_ids: Vec<Vec<PlannedId>> = (0..n_lanes).map(|_| Vec::new()).collect();
    let mut lane_tags: Vec<Vec<PlannedTag>> = (0..n_lanes).map(|_| Vec::new()).collect();
    let max_id_w = (step * 1.45).clamp(58.0, 118.0);
    let min_x_bound = track_left - 12.0;
    let max_x_bound = width - SIDE;

    for (c_idx, commit) in diagram.commits.iter().enumerate() {
        let lane = lane_of_branch[commit.branch];
        let cx = commit_x[c_idx];

        if let Some(label) = commit_display_label(diagram, commit) {
            let wrapped = wrap_multiline(
                &label,
                Style {
                    size: COMMIT_ID_SIZE,
                    weight: 500,
                    color: theme.text_secondary,
                },
                max_id_w,
                COMMIT_ID_LINE_H,
                fonts,
            );
            let w = max_text_width(&wrapped.primitives).max(12.0);
            let h = wrapped.height.max(COMMIT_ID_LINE_H);
            let ideal_x = (cx - w / 2.0)
                .max(min_x_bound)
                .min((max_x_bound - w).max(min_x_bound));

            // 贪心分配到不与同行已有标签碰撞的最小子行（0, 1, 2...）
            let mut row = 0usize;
            loop {
                let collides = lane_ids[lane]
                    .iter()
                    .any(|p| p.row == row && ideal_x < p.x + p.w + 8.0 && p.x < ideal_x + w + 8.0);
                if !collides || row >= 3 {
                    break;
                }
                row += 1;
            }
            lane_ids[lane].push(PlannedId {
                commit_idx: c_idx,
                row,
                x: ideal_x,
                w,
                h,
                prims: wrapped.primitives,
            });
            *min_font_px = min_font_px.min(COMMIT_ID_SIZE);
        }

        if let Some(tag) = &commit.tag {
            let tw = fonts.measure(tag, TAG_SIZE, 600).width;
            let pill_w = (tw + 14.0).min((max_x_bound - min_x_bound).max(24.0));
            let pill_h = 19.0;
            let ideal_x = (cx - pill_w / 2.0)
                .max(min_x_bound)
                .min((max_x_bound - pill_w).max(min_x_bound));
            let mut row = 0usize;
            loop {
                let collides = lane_tags[lane].iter().any(|t| {
                    t.row == row
                        && ideal_x < t.rect.x + t.rect.width + 6.0
                        && t.rect.x < ideal_x + pill_w + 6.0
                });
                if !collides || row >= 3 {
                    break;
                }
                row += 1;
            }
            lane_tags[lane].push(PlannedTag {
                commit_idx: c_idx,
                row,
                rect: Rect {
                    x: ideal_x,
                    y: 0.0,
                    width: pill_w,
                    height: pill_h,
                },
                text: tag.clone(),
            });
            *min_font_px = min_font_px.min(TAG_SIZE);
        }
    }

    // 预排左侧分支胶囊，计算每条泳道的真实高度需求
    struct PlannedBranchPill {
        branch_idx: usize,
        pill_w: f64,
        pill_h: f64,
        text_prims: Vec<Primitive>,
        text_h: f64,
    }
    let mut branch_pills = Vec::with_capacity(n_lanes);
    for (lane, &branch_idx) in diagram.branch_order.iter().enumerate() {
        let branch = &diagram.branches[branch_idx];
        let accent = branch_accent(lane);
        let badge = theme.badge(accent);
        let text_max_w = (label_col_w - 22.0).max(36.0);
        let wrapped = wrap_multiline(
            &branch.name,
            Style {
                size: BRANCH_SIZE,
                weight: 600,
                color: badge.text,
            },
            text_max_w,
            BRANCH_LINE_H,
            fonts,
        );
        let tw = max_text_width(&wrapped.primitives).max(16.0);
        let th = wrapped.height.max(BRANCH_LINE_H);
        let pill_w = (tw + 24.0).min(label_col_w);
        let pill_h = (th + 10.0).max(26.0);
        *min_font_px = min_font_px.min(BRANCH_SIZE);
        branch_pills.push(PlannedBranchPill {
            branch_idx,
            pill_w,
            pill_h,
            text_prims: wrapped.primitives,
            text_h: th,
        });
    }

    // 计算每条泳道上下净空与 Y 坐标
    let mut lane_row_y_offsets: Vec<Vec<f64>> = vec![Vec::new(); n_lanes];
    for lane in 0..n_lanes {
        let pill_half = branch_pills[lane].pill_h / 2.0 + 4.0;
        let max_tag_rows = lane_tags[lane].iter().map(|t| t.row + 1).max().unwrap_or(0);
        let tag_above = if max_tag_rows > 0 {
            13.0 + max_tag_rows as f64 * 23.0
        } else {
            14.0
        };
        lane_above[lane] = pill_half.max(tag_above);

        let max_id_rows = lane_ids[lane].iter().map(|p| p.row + 1).max().unwrap_or(0);
        let mut row_offsets = Vec::with_capacity(max_id_rows);
        let mut dy = 13.0;
        for r in 0..max_id_rows {
            row_offsets.push(dy);
            let max_h = lane_ids[lane]
                .iter()
                .filter(|p| p.row == r)
                .map(|p| p.h)
                .fold(COMMIT_ID_LINE_H, f64::max);
            dy += max_h + 4.0;
        }
        lane_row_y_offsets[lane] = row_offsets;
        lane_below[lane] = pill_half.max(if max_id_rows > 0 { dy + 4.0 } else { 14.0 });
    }

    let mut lane_y = vec![0.0_f64; n_lanes];
    let mut cursor_y = top_y;
    for lane in 0..n_lanes {
        if lane > 0 {
            cursor_y += 10.0;
        }
        lane_y[lane] = cursor_y + lane_above[lane];
        cursor_y = lane_y[lane] + lane_below[lane];
    }

    // 1. 绘制背景泳道导引线
    for lane in 0..n_lanes {
        let ly = lane_y[lane];
        primitives.push(Primitive::Line {
            from: Point {
                x: SIDE + branch_pills[lane].pill_w + 8.0,
                y: ly,
            },
            to: Point {
                x: width - SIDE,
                y: ly,
            },
            width: 1.0,
            color: theme
                .divider
                .with_alpha(if theme.dark { 0.55 } else { 0.72 }),
        });
    }

    // 2. 绘制提交连线（同泳道主轨、分叉曲线、合并曲线、cherry-pick 虚线）
    let mut edge_id = 0usize;
    for (c_idx, commit) in diagram.commits.iter().enumerate() {
        let lane = lane_of_branch[commit.branch];
        let to = Point {
            x: commit_x[c_idx],
            y: lane_y[lane],
        };
        let color = branch_stroke_color(theme, lane);

        for (p_pos, &parent_idx) in commit.parents.iter().enumerate() {
            let parent_lane = lane_of_branch[diagram.commits[parent_idx].branch];
            let from = Point {
                x: commit_x[parent_idx],
                y: lane_y[parent_lane],
            };
            let is_merge_incoming =
                commit.kind == GitCommitKind::Merge && commit.merged_from.is_some() && p_pos > 0;
            let edge_color = if is_merge_incoming {
                branch_stroke_color(theme, parent_lane)
            } else {
                color
            };
            let points = if parent_lane == lane {
                vec![from, to]
            } else {
                let mid_x = if is_merge_incoming {
                    (to.x - step * 0.42).max(from.x + 12.0)
                } else {
                    (from.x + step * 0.42).min(to.x - 12.0)
                };
                vec![
                    from,
                    Point {
                        x: mid_x,
                        y: from.y,
                    },
                    Point { x: mid_x, y: to.y },
                    to,
                ]
            };
            primitives.push(Primitive::GraphPath {
                edge_id,
                corner_radius: 12.0,
                points,
                source_range: commit.source_range.clone(),
                label_range: None,
                line: EdgeLine::Solid,
                start: Marker::None,
                end: Marker::None,
                color: edge_color,
                width: if is_merge_incoming {
                    TRACK_WIDTH - 0.3
                } else {
                    TRACK_WIDTH
                },
            });
            edge_id += 1;
        }

        if let Some(cp_idx) = commit.cherry_pick_from {
            let src_lane = lane_of_branch[diagram.commits[cp_idx].branch];
            let from = Point {
                x: commit_x[cp_idx],
                y: lane_y[src_lane],
            };
            let cp_color = branch_stroke_color(theme, src_lane);
            let points = if src_lane == lane {
                let arch_y = (from.y - 16.0).max(top_y + 4.0);
                vec![
                    Point {
                        x: from.x,
                        y: from.y - COMMIT_R,
                    },
                    Point {
                        x: from.x + 8.0,
                        y: arch_y,
                    },
                    Point {
                        x: to.x - 8.0,
                        y: arch_y,
                    },
                    Point {
                        x: to.x,
                        y: to.y - COMMIT_R - 2.0,
                    },
                ]
            } else {
                // 每列仅有唯一提交，先沿源提交列垂直升/降至目标轨道旁的走廊，彻底避开中间提交节点
                let going_up = to.y < from.y;
                let start_y = from.y
                    + if going_up {
                        -(COMMIT_R + 2.5)
                    } else {
                        COMMIT_R + 2.5
                    };
                let corridor_y = to.y
                    + if going_up {
                        COMMIT_R + 5.5
                    } else {
                        -(COMMIT_R + 5.5)
                    };
                vec![
                    Point {
                        x: from.x,
                        y: start_y,
                    },
                    Point {
                        x: from.x,
                        y: corridor_y,
                    },
                    Point {
                        x: to.x - COMMIT_R - 3.0,
                        y: corridor_y,
                    },
                ]
            };
            primitives.push(Primitive::GraphPath {
                edge_id,
                corner_radius: 10.0,
                points,
                source_range: commit.source_range.clone(),
                label_range: None,
                line: EdgeLine::Dotted,
                start: Marker::None,
                end: Marker::Arrow,
                color: cp_color,
                width: 1.55,
            });
            edge_id += 1;
        }
    }

    // 3. 绘制左侧分支胶囊标签与 HitRegion
    for (lane, pill) in branch_pills.into_iter().enumerate() {
        let branch = &diagram.branches[pill.branch_idx];
        let accent = branch_accent(lane);
        let badge = theme.badge(accent);
        let ly = lane_y[lane];
        let rect = Rect {
            x: SIDE,
            y: ly - pill.pill_h / 2.0,
            width: pill.pill_w,
            height: pill.pill_h,
        };
        DiagramTheme::push_badge(primitives, rect, pill.pill_h / 2.0, badge);
        // 左侧分支色小圆点
        let dot_cx = rect.x + 10.0;
        let dot_outline = circle_outline(dot_cx, ly, 3.3, 18);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&dot_outline),
            shape: Shape::Circle,
            outline: dot_outline,
            details: Vec::new(),
            fill: branch_stroke_color(theme, lane),
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
        let mut text_prims = pill.text_prims;
        translate(&mut text_prims, rect.x + 17.5, ly - pill.text_h / 2.0);
        primitives.extend(text_prims);

        hit_regions.push(HitRegion {
            node_id: format!("branch-{}", branch.name),
            label: branch.name.clone(),
            prefix: None,
            source_range: branch.source_range.clone(),
            rect,
            can_collapse: false,
            collapsed: false,
            link_target: None,
            link_heading: None,
        });
    }

    // 4. 绘制提交节点与 HitRegion
    for (c_idx, commit) in diagram.commits.iter().enumerate() {
        let lane = lane_of_branch[commit.branch];
        let cx = commit_x[c_idx];
        let cy = lane_y[lane];
        let color = branch_stroke_color(theme, lane);
        push_commit_node(primitives, cx, cy, commit, color, theme);

        let hit_r = 10.0;
        hit_regions.push(HitRegion {
            node_id: format!("commit-{}", commit.id),
            label: commit_display_label(diagram, commit).unwrap_or_else(|| commit.id.clone()),
            prefix: None,
            source_range: commit.source_range.clone(),
            rect: Rect {
                x: cx - hit_r,
                y: cy - hit_r,
                width: hit_r * 2.0,
                height: hit_r * 2.0,
            },
            can_collapse: false,
            collapsed: false,
            link_target: None,
            link_heading: None,
        });
    }

    // 5. 绘制 Tag 微徽章与防碰撞提交 ID 标签
    for lane in 0..n_lanes {
        let ly = lane_y[lane];
        let accent = branch_accent(lane);
        let tag_style = theme.badge(accent);

        for mut tag in std::mem::take(&mut lane_tags[lane]) {
            let tag_y = ly - 13.0 - (tag.row as f64 + 1.0) * 23.0 + 4.0;
            tag.rect.y = tag_y;
            let cx = commit_x[tag.commit_idx];
            // 如果 tag 上抬到了较高行，加一根柔和细引线连向提交圆点
            if tag.row > 0 || (cx - (tag.rect.x + tag.rect.width / 2.0)).abs() > 8.0 {
                primitives.push(Primitive::Line {
                    from: Point {
                        x: cx,
                        y: ly - COMMIT_R - 3.0,
                    },
                    to: Point {
                        x: (tag.rect.x + tag.rect.width / 2.0)
                            .clamp(tag.rect.x + 6.0, tag.rect.x + tag.rect.width - 6.0),
                        y: tag.rect.y + tag.rect.height,
                    },
                    width: 0.9,
                    color: tag_style.border,
                });
            }
            DiagramTheme::push_badge(primitives, tag.rect, 6.0, tag_style);
            push_centered_runs(
                primitives,
                fit_text(&tag.text, TAG_SIZE, 600, tag.rect.width - 8.0, fonts),
                tag.rect.x + tag.rect.width / 2.0,
                tag.rect.y + tag.rect.height * 0.72,
                Style {
                    size: TAG_SIZE,
                    weight: 600,
                    color: tag_style.text,
                },
            );
        }

        for item in std::mem::take(&mut lane_ids[lane]) {
            let dy = lane_row_y_offsets[lane][item.row];
            let label_y = ly + dy;
            let cx = commit_x[item.commit_idx];
            if item.row > 0 {
                primitives.push(Primitive::Line {
                    from: Point {
                        x: cx,
                        y: ly + COMMIT_R + 3.0,
                    },
                    to: Point {
                        x: cx.clamp(item.x + 4.0, item.x + item.w - 4.0),
                        y: label_y - 2.0,
                    },
                    width: 0.85,
                    color: theme.divider,
                });
            }
            push_centered_multiline(primitives, item.prims, item.x, label_y, item.w);
        }
    }

    let _ = inner_w;
    (cursor_y, n_commits.min(8))
}

#[allow(clippy::too_many_arguments)]
fn render_vertical(
    diagram: &GitGraphDiagram,
    top_y: f64,
    width: f64,
    inner_w: f64,
    theme: DiagramTheme,
    fonts: &mut dyn FontMetrics,
    primitives: &mut Vec<Primitive>,
    hit_regions: &mut Vec<HitRegion>,
    min_font_px: &mut f64,
) -> (f64, usize) {
    let n_lanes = diagram.branch_order.len();
    let mut lane_of_branch = vec![0usize; diagram.branches.len()];
    for (lane, &branch_idx) in diagram.branch_order.iter().enumerate() {
        lane_of_branch[branch_idx] = lane;
    }

    // 左侧纵向泳道区 + 右侧提交标签/徽章列
    let lane_zone_w = if n_lanes <= 1 {
        44.0
    } else {
        ((n_lanes as f64 - 1.0) * 34.0 + 36.0).min((inner_w * 0.44).max(110.0))
    };
    let lane_left = SIDE + 16.0_f64.min(inner_w * 0.14);
    let right = width - SIDE;
    let min_info_w = 110.0_f64.min(inner_w * 0.45);
    let info_gap = 32.0_f64.min(inner_w * 0.30);
    let max_lane_span = (right - min_info_w - lane_left - info_gap).max(0.0);
    let lane_step = if n_lanes > 1 {
        let gaps = (n_lanes - 1) as f64;
        ((lane_zone_w - 32.0) / gaps)
            .max(24.0)
            .min(max_lane_span / gaps)
    } else {
        0.0
    };
    let lane_x: Vec<f64> = (0..n_lanes)
        .map(|l| lane_left + l as f64 * lane_step)
        .collect();
    let lanes_right = lane_x.last().copied().unwrap_or(lane_left);
    let info_left = (lanes_right + info_gap).min(right - min_info_w);
    let info_w = right - info_left;

    // 顶部横向排列的分支图例胶囊（自动换行，零碰撞）
    let mut pill_rects: Vec<(usize, Rect, BadgeStyle, String)> = Vec::with_capacity(n_lanes);
    let mut px = SIDE;
    let mut py = top_y;
    let pill_h = 24.0;
    let pill_gap_x = 8.0;
    let pill_gap_y = 8.0;
    for (lane, &branch_idx) in diagram.branch_order.iter().enumerate() {
        let branch = &diagram.branches[branch_idx];
        let accent = branch_accent(lane);
        let badge = theme.badge(accent);
        let tw = fonts.measure(&branch.name, BRANCH_SIZE, 600).width;
        let pw = (tw + 24.0).min(inner_w);
        if px > SIDE && px + pw > width - SIDE + 0.1 {
            px = SIDE;
            py += pill_h + pill_gap_y;
        }
        let rect = Rect {
            x: px,
            y: py,
            width: pw,
            height: pill_h,
        };
        pill_rects.push((branch_idx, rect, badge, branch.name.clone()));
        px += pw + pill_gap_x;
        *min_font_px = min_font_px.min(BRANCH_SIZE);
    }

    for (lane, (branch_idx, rect, badge, name)) in pill_rects.into_iter().enumerate() {
        let branch = &diagram.branches[branch_idx];
        DiagramTheme::push_badge(primitives, rect, rect.height / 2.0, badge);
        let dot_outline = circle_outline(rect.x + 10.0, rect.y + rect.height / 2.0, 3.3, 18);
        primitives.push(Primitive::GraphShape {
            rect: bounding_rect(&dot_outline),
            shape: Shape::Circle,
            outline: dot_outline,
            details: Vec::new(),
            fill: branch_stroke_color(theme, lane),
            stroke: Color::TRANSPARENT,
            stroke_width: 0.0,
        });
        let m = fit_text(&name, BRANCH_SIZE, 600, rect.width - 22.0, fonts);
        push_runs(
            primitives,
            m.runs,
            rect.x + 17.5,
            rect.y + rect.height * 0.69,
            BRANCH_SIZE,
            600,
            badge.text,
        );
        hit_regions.push(HitRegion {
            node_id: format!("branch-{}", branch.name),
            label: branch.name.clone(),
            prefix: None,
            source_range: branch.source_range.clone(),
            rect,
            can_collapse: false,
            collapsed: false,
            link_target: None,
            link_heading: None,
        });
    }

    let header_bottom = py + pill_h + 14.0;
    // 分隔细线
    primitives.push(Primitive::Line {
        from: Point {
            x: SIDE,
            y: header_bottom - 6.0,
        },
        to: Point {
            x: width - SIDE,
            y: header_bottom - 6.0,
        },
        width: 1.0,
        color: theme.divider,
    });

    // 决定提交行顺序（BT 反向）
    let mut order: Vec<usize> = (0..diagram.commits.len()).collect();
    if diagram.direction == GitDirection::BottomToTop {
        order.reverse();
    }

    // 预排每行的文字与 tag，确定每行高度
    struct VerticalRowInfo {
        commit_idx: usize,
        row_h: f64,
        id_prims: Option<(Vec<Primitive>, f64, f64)>, // (prims, w, h)
        tag_info: Option<(String, f64)>,              // (text, pill_w)
        same_line_tag: bool,
    }

    let mut rows = Vec::with_capacity(order.len());
    for &c_idx in &order {
        let commit = &diagram.commits[c_idx];
        let tag_info = commit.tag.as_ref().map(|t| {
            *min_font_px = min_font_px.min(TAG_SIZE);
            let tw = fonts.measure(t, TAG_SIZE, 600).width;
            (t.clone(), (tw + 14.0).min(info_w))
        });

        let id_label = commit_display_label(diagram, commit);
        let (id_prims, same_line_tag, content_h) = match (id_label, &tag_info) {
            (Some(label), Some((_, tag_w))) => {
                *min_font_px = min_font_px.min(COMMIT_ID_SIZE);
                let single_w = fonts.measure(&label, COMMIT_ID_SIZE, 500).width;
                if single_w + 10.0 + *tag_w <= info_w {
                    let wrapped = wrap_multiline(
                        &label,
                        Style {
                            size: COMMIT_ID_SIZE,
                            weight: 500,
                            color: theme.text,
                        },
                        (info_w - *tag_w - 10.0).max(40.0),
                        COMMIT_ID_LINE_H,
                        fonts,
                    );
                    let w = max_text_width(&wrapped.primitives);
                    let h = wrapped.height.max(19.0);
                    (Some((wrapped.primitives, w, wrapped.height)), true, h)
                } else {
                    let wrapped = wrap_multiline(
                        &label,
                        Style {
                            size: COMMIT_ID_SIZE,
                            weight: 500,
                            color: theme.text,
                        },
                        info_w,
                        COMMIT_ID_LINE_H,
                        fonts,
                    );
                    let w = max_text_width(&wrapped.primitives);
                    let h = wrapped.height + 5.0 + 19.0;
                    (Some((wrapped.primitives, w, wrapped.height)), false, h)
                }
            }
            (Some(label), None) => {
                *min_font_px = min_font_px.min(COMMIT_ID_SIZE);
                let wrapped = wrap_multiline(
                    &label,
                    Style {
                        size: COMMIT_ID_SIZE,
                        weight: 500,
                        color: theme.text,
                    },
                    info_w,
                    COMMIT_ID_LINE_H,
                    fonts,
                );
                let w = max_text_width(&wrapped.primitives);
                let h = wrapped.height.max(COMMIT_ID_LINE_H);
                (Some((wrapped.primitives, w, wrapped.height)), false, h)
            }
            (None, Some(_)) => (None, true, 20.0),
            (None, None) => (None, false, 18.0),
        };

        rows.push(VerticalRowInfo {
            commit_idx: c_idx,
            row_h: (content_h + 14.0).max(36.0),
            id_prims,
            tag_info,
            same_line_tag,
        });
    }

    let mut commit_y = vec![0.0_f64; diagram.commits.len()];
    let mut cursor_y = header_bottom + 8.0;
    for row in &rows {
        commit_y[row.commit_idx] = cursor_y + row.row_h / 2.0;
        cursor_y += row.row_h;
    }
    let tracks_bottom = cursor_y - 6.0;

    // 1. 纵向泳道导引线
    for &lx in &lane_x {
        primitives.push(Primitive::Line {
            from: Point {
                x: lx,
                y: header_bottom + 4.0,
            },
            to: Point {
                x: lx,
                y: tracks_bottom,
            },
            width: 1.0,
            color: theme
                .divider
                .with_alpha(if theme.dark { 0.50 } else { 0.68 }),
        });
    }

    // 2. 连线（纵向主轨、分叉、合并、cherry-pick）
    let mut edge_id = 0usize;
    for (c_idx, commit) in diagram.commits.iter().enumerate() {
        let lane = lane_of_branch[commit.branch];
        let to = Point {
            x: lane_x[lane],
            y: commit_y[c_idx],
        };
        let color = branch_stroke_color(theme, lane);

        for (p_pos, &parent_idx) in commit.parents.iter().enumerate() {
            let parent_lane = lane_of_branch[diagram.commits[parent_idx].branch];
            let from = Point {
                x: lane_x[parent_lane],
                y: commit_y[parent_idx],
            };
            let is_merge_incoming =
                commit.kind == GitCommitKind::Merge && commit.merged_from.is_some() && p_pos > 0;
            let edge_color = if is_merge_incoming {
                branch_stroke_color(theme, parent_lane)
            } else {
                color
            };
            let points = if parent_lane == lane {
                vec![from, to]
            } else {
                let ratio = if is_merge_incoming { 0.58 } else { 0.42 };
                let mid_y = from.y + (to.y - from.y) * ratio;
                vec![
                    from,
                    Point {
                        x: from.x,
                        y: mid_y,
                    },
                    Point { x: to.x, y: mid_y },
                    to,
                ]
            };
            primitives.push(Primitive::GraphPath {
                edge_id,
                corner_radius: 10.0,
                points,
                source_range: commit.source_range.clone(),
                label_range: None,
                line: EdgeLine::Solid,
                start: Marker::None,
                end: Marker::None,
                color: edge_color,
                width: if is_merge_incoming {
                    TRACK_WIDTH - 0.3
                } else {
                    TRACK_WIDTH
                },
            });
            edge_id += 1;
        }

        if let Some(cp_idx) = commit.cherry_pick_from {
            let src_lane = lane_of_branch[diagram.commits[cp_idx].branch];
            let from = Point {
                x: lane_x[src_lane],
                y: commit_y[cp_idx],
            };
            let cp_color = branch_stroke_color(theme, src_lane);
            let points = if src_lane == lane {
                let arch_x = (from.x - 14.0).max(SIDE + 2.0);
                let dy = if to.y >= from.y { 6.0 } else { -6.0 };
                vec![
                    Point {
                        x: from.x - COMMIT_R,
                        y: from.y,
                    },
                    Point {
                        x: arch_x,
                        y: from.y + dy,
                    },
                    Point {
                        x: arch_x,
                        y: to.y - dy,
                    },
                    Point {
                        x: to.x - COMMIT_R - 2.0,
                        y: to.y,
                    },
                ]
            } else {
                // 每行仅有唯一提交，先沿源行水平移至目标泳道旁的走廊再纵向推进，彻底避开中间提交节点
                let going_left = to.x < from.x;
                let start_x = from.x
                    + if going_left {
                        -(COMMIT_R + 2.5)
                    } else {
                        COMMIT_R + 2.5
                    };
                let corridor_x = to.x
                    + if going_left {
                        COMMIT_R + 5.0
                    } else {
                        -(COMMIT_R + 5.0)
                    };
                let end_y = to.y
                    + if to.y > from.y {
                        -(COMMIT_R + 3.0)
                    } else {
                        COMMIT_R + 3.0
                    };
                vec![
                    Point {
                        x: start_x,
                        y: from.y,
                    },
                    Point {
                        x: corridor_x,
                        y: from.y,
                    },
                    Point {
                        x: corridor_x,
                        y: end_y,
                    },
                ]
            };
            primitives.push(Primitive::GraphPath {
                edge_id,
                corner_radius: 8.0,
                points,
                source_range: commit.source_range.clone(),
                label_range: None,
                line: EdgeLine::Dotted,
                start: Marker::None,
                end: Marker::Arrow,
                color: cp_color,
                width: 1.5,
            });
            edge_id += 1;
        }
    }

    // 3. 绘制提交节点、右侧注释与 HitRegion
    for row in rows {
        let commit = &diagram.commits[row.commit_idx];
        let lane = lane_of_branch[commit.branch];
        let cx = lane_x[lane];
        let cy = commit_y[row.commit_idx];
        let color = branch_stroke_color(theme, lane);
        let accent = branch_accent(lane);
        let tag_style = theme.badge(accent);

        // 从提交节点到右侧文字列的细腻水平引导线
        if row.id_prims.is_some() || row.tag_info.is_some() {
            primitives.push(Primitive::Line {
                from: Point {
                    x: cx + COMMIT_R + 4.0,
                    y: cy,
                },
                to: Point {
                    x: info_left - 6.0,
                    y: cy,
                },
                width: 0.9,
                color: theme.divider,
            });
        }

        push_commit_node(primitives, cx, cy, commit, color, theme);

        let hit_r = 9.5;
        hit_regions.push(HitRegion {
            node_id: format!("commit-{}", commit.id),
            label: commit_display_label(diagram, commit).unwrap_or_else(|| commit.id.clone()),
            prefix: None,
            source_range: commit.source_range.clone(),
            rect: Rect {
                x: cx - hit_r,
                y: cy - hit_r,
                width: hit_r * 2.0,
                height: hit_r * 2.0,
            },
            can_collapse: false,
            collapsed: false,
            link_target: None,
            link_heading: None,
        });

        match (row.id_prims, row.tag_info) {
            (Some((mut prims, id_w, id_h)), Some((tag_text, tag_w))) if row.same_line_tag => {
                translate(&mut prims, info_left, cy - id_h / 2.0);
                primitives.extend(prims);
                let tag_rect = Rect {
                    x: info_left + id_w + 8.0,
                    y: cy - 9.5,
                    width: tag_w,
                    height: 19.0,
                };
                DiagramTheme::push_badge(primitives, tag_rect, 6.0, tag_style);
                push_centered_runs(
                    primitives,
                    fit_text(&tag_text, TAG_SIZE, 600, tag_rect.width - 8.0, fonts),
                    tag_rect.x + tag_rect.width / 2.0,
                    tag_rect.y + tag_rect.height * 0.72,
                    Style {
                        size: TAG_SIZE,
                        weight: 600,
                        color: tag_style.text,
                    },
                );
            }
            (Some((mut prims, _, id_h)), Some((tag_text, tag_w))) => {
                let total_h = id_h + 5.0 + 19.0;
                let top = cy - total_h / 2.0;
                translate(&mut prims, info_left, top);
                primitives.extend(prims);
                let tag_rect = Rect {
                    x: info_left,
                    y: top + id_h + 5.0,
                    width: tag_w,
                    height: 19.0,
                };
                DiagramTheme::push_badge(primitives, tag_rect, 6.0, tag_style);
                push_centered_runs(
                    primitives,
                    fit_text(&tag_text, TAG_SIZE, 600, tag_rect.width - 8.0, fonts),
                    tag_rect.x + tag_rect.width / 2.0,
                    tag_rect.y + tag_rect.height * 0.72,
                    Style {
                        size: TAG_SIZE,
                        weight: 600,
                        color: tag_style.text,
                    },
                );
            }
            (Some((mut prims, _, id_h)), None) => {
                translate(&mut prims, info_left, cy - id_h / 2.0);
                primitives.extend(prims);
            }
            (None, Some((tag_text, tag_w))) => {
                let tag_rect = Rect {
                    x: info_left,
                    y: cy - 9.5,
                    width: tag_w,
                    height: 19.0,
                };
                DiagramTheme::push_badge(primitives, tag_rect, 6.0, tag_style);
                push_centered_runs(
                    primitives,
                    fit_text(&tag_text, TAG_SIZE, 600, tag_rect.width - 8.0, fonts),
                    tag_rect.x + tag_rect.width / 2.0,
                    tag_rect.y + tag_rect.height * 0.72,
                    Style {
                        size: TAG_SIZE,
                        weight: 600,
                        color: tag_style.text,
                    },
                );
            }
            (None, None) => {}
        }
    }

    (cursor_y + 4.0, 1)
}

/// 绘制提交节点：严格区分 NORMAL、HIGHLIGHT、REVERSE 与 Merge 节点，
/// 所有 `GraphShape.rect` 精确包络 `outline` 顶点，零使用 `Shape::Container`。
fn push_commit_node(
    primitives: &mut Vec<Primitive>,
    cx: f64,
    cy: f64,
    commit: &GitCommit,
    color: Color,
    theme: DiagramTheme,
) {
    match commit.commit_type {
        GitCommitType::Normal => {
            // 外环画布底色保护圈
            let halo = circle_outline(cx, cy, COMMIT_R + 2.4, 24);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&halo),
                shape: Shape::Circle,
                outline: halo,
                details: Vec::new(),
                fill: theme.canvas_bg,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            // 主实心圆
            let body = circle_outline(cx, cy, COMMIT_R, 24);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&body),
                shape: Shape::Circle,
                outline: body,
                details: Vec::new(),
                fill: color,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            // 合并提交内嵌柔和同心环，视觉上清晰区别普通提交
            if commit.kind == GitCommitKind::Merge {
                let inner = circle_outline(cx, cy, COMMIT_R * 0.44, 18);
                primitives.push(Primitive::GraphShape {
                    rect: bounding_rect(&inner),
                    shape: Shape::Circle,
                    outline: inner,
                    details: Vec::new(),
                    fill: theme.canvas_bg,
                    stroke: Color::TRANSPARENT,
                    stroke_width: 0.0,
                });
            }
        }
        GitCommitType::Highlight => {
            // 高亮提交：外层柔和光晕双环 + 内部饱满高亮圆角方块
            let outer = circle_outline(cx, cy, COMMIT_R + 3.6, 24);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&outer),
                shape: Shape::Circle,
                outline: outer,
                details: Vec::new(),
                fill: theme.canvas_bg,
                stroke: color,
                stroke_width: 2.0,
            });
            let side = (COMMIT_R * 1.32).round();
            primitives.push(Primitive::RoundedRect {
                rect: Rect {
                    x: cx - side / 2.0,
                    y: cy - side / 2.0,
                    width: side,
                    height: side,
                },
                radius: 2.4,
                color,
            });
        }
        GitCommitType::Reverse => {
            // 回滚提交：画布色实底 + 粗分支色描边圆 + 居中 × 交叉线
            let halo = circle_outline(cx, cy, COMMIT_R + 2.4, 24);
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&halo),
                shape: Shape::Circle,
                outline: halo,
                details: Vec::new(),
                fill: theme.canvas_bg,
                stroke: Color::TRANSPARENT,
                stroke_width: 0.0,
            });
            let r = COMMIT_R + 0.6;
            let body = circle_outline(cx, cy, r, 24);
            let arm = r * 0.46;
            let cross = vec![
                vec![
                    Point {
                        x: cx - arm,
                        y: cy - arm,
                    },
                    Point {
                        x: cx + arm,
                        y: cy + arm,
                    },
                ],
                vec![
                    Point {
                        x: cx + arm,
                        y: cy - arm,
                    },
                    Point {
                        x: cx - arm,
                        y: cy + arm,
                    },
                ],
            ];
            primitives.push(Primitive::GraphShape {
                rect: bounding_rect(&body),
                shape: Shape::Circle,
                outline: body,
                details: cross,
                fill: theme.card_fill,
                stroke: color,
                stroke_width: 2.0,
            });
        }
    }
}
