//! Mermaid `gantt` 甘特图布局引擎（共享 `DiagramTheme` 极简技术文档风格）。

use crate::chart_layout::{
    bounding_rect, count_overlaps, fit_text, primitives_overflow_x, push_centered_multiline,
    push_runs,
};
use crate::gantt::{GanttDiagram, GanttTask, format_tick};
use crate::text::{Style, plain_wrap, translate};
use crate::theme::{Accent, CARD_RADIUS, DiagramTheme, push_bordered_pill};
use crate::{
    FontMetrics, HitRegion, LayoutError, LayoutOptions, Metrics, Point, Primitive, Rect, Scene,
    Shape,
};
use std::time::Instant;

const SIDE: f64 = 24.0;
const TITLE_SIZE: f64 = 16.5;
const TITLE_LINE_H: f64 = 22.0;
const AXIS_TICK_SIZE: f64 = 11.8;
const SECTION_SIZE: f64 = 12.8;
const SECTION_H: f64 = 28.0;
const TASK_NAME_SIZE: f64 = 13.0;
const TASK_NAME_LINE_H: f64 = 17.5;
const BAR_LABEL_SIZE: f64 = 11.6;
const BAR_HEIGHT: f64 = 20.0;
const AXIS_HEADER_H: f64 = 32.0;
const MINUTES_PER_DAY: i64 = 24 * 60;

pub fn layout_gantt(
    diagram: &GanttDiagram,
    options: &LayoutOptions,
    fonts: &mut dyn FontMetrics,
) -> Result<Scene, LayoutError> {
    let started = Instant::now();
    if !options.width.is_finite() || options.width < 120.0 {
        return Err(LayoutError(
            "Width must be a finite value of at least 120px".into(),
        ));
    }
    if diagram.tasks.is_empty() {
        return Err(LayoutError("Gantt diagram has no tasks".into()));
    }

    let theme = DiagramTheme::new(options.theme);
    let width = options.width;
    let inner_w = (width - 2.0 * SIDE).max(72.0);
    let mut primitives = Vec::new();
    let mut hit_regions = Vec::new();
    let mut min_font_px = f64::INFINITY;

    let mut y = SIDE;
    if let Some(title) = &diagram.title {
        let layout = plain_wrap(
            &[(
                title.as_str(),
                Style {
                    size: TITLE_SIZE,
                    weight: 600,
                    color: theme.text,
                },
            )],
            inner_w,
            TITLE_LINE_H,
            fonts,
        );
        let h = layout.height;
        push_centered_multiline(&mut primitives, layout.primitives, SIDE, y, inner_w);
        min_font_px = min_font_px.min(TITLE_SIZE);
        y += h + 16.0;
    }

    // 1. 左列任务名自动测宽并按上限折行
    let max_label_col = (inner_w * 0.34).clamp(112.0, 210.0).min(inner_w * 0.57);
    let min_label_col = 104.0_f64.min(max_label_col);
    let natural_max = diagram
        .tasks
        .iter()
        .map(|t| fonts.measure(&t.label, TASK_NAME_SIZE, 500).width + 24.0)
        .fold(min_label_col, f64::max);
    let label_col_w = natural_max.clamp(min_label_col, max_label_col);
    let label_text_avail = label_col_w - 22.0;

    let chart_x = SIDE + label_col_w;
    let chart_w = inner_w - label_col_w;
    let chart_pad_l = 12.0_f64.min(chart_w * 0.23);
    let chart_pad_r = 14.0_f64.min(chart_w * 0.23);
    let plot_x = chart_x + chart_pad_l;
    let plot_w = chart_w - chart_pad_l - chart_pad_r;

    // 2. 时间轴区间与刻度
    let invalid_dates = || LayoutError("Gantt time range is out of bounds".into());
    let raw_span = diagram
        .max_minute
        .checked_sub(diagram.min_minute)
        .filter(|&span| span >= 0)
        .ok_or_else(invalid_dates)?;
    let pad_unit = if raw_span == 0 {
        if diagram.is_time_only {
            60
        } else {
            MINUTES_PER_DAY
        }
    } else {
        0
    };
    let domain_start = diagram.min_minute;
    let domain_end = diagram
        .max_minute
        .checked_add(pad_unit)
        .ok_or_else(invalid_dates)?;
    let domain_span = domain_end
        .checked_sub(domain_start)
        .ok_or_else(invalid_dates)?;

    let time_to_x = |minute: i64| -> f64 {
        let ratio =
            (minute.clamp(domain_start, domain_end) - domain_start) as f64 / domain_span as f64;
        plot_x + ratio.clamp(0.0, 1.0) * plot_w
    };

    let ticks = compute_ticks(
        domain_start,
        domain_end,
        diagram.tick_interval.as_deref(),
        diagram.is_time_only,
        plot_w,
    );

    // 3. 预排版每一行（section 标题带 + task 行）以获知整张表格高度
    enum RowEntry<'a> {
        Section {
            sec_idx: usize,
            title_prims: Vec<Primitive>,
            y: f64,
            height: f64,
        },
        Task {
            task_idx: usize,
            task: &'a GanttTask,
            y: f64,
            height: f64,
            label_prims: Vec<Primitive>,
            label_h: f64,
        },
    }

    let table_top = y;
    let mut row_y = table_top + AXIS_HEADER_H;
    let mut rows: Vec<RowEntry<'_>> = Vec::new();
    let mut emitted_sections = vec![false; diagram.sections.len()];

    for (task_idx, task) in diagram.tasks.iter().enumerate() {
        let sec_idx = task.section_index;
        if sec_idx < diagram.sections.len() && !emitted_sections[sec_idx] {
            emitted_sections[sec_idx] = true;
            if let Some(sec_title) = &diagram.sections[sec_idx].title {
                let accent = Accent::ALL[sec_idx % Accent::ALL.len()];
                let accent_ink = theme.accent_ink(accent);
                let sec_avail = inner_w - 30.0;
                let measured = fonts.measure(sec_title, SECTION_SIZE, 600);
                let mut title_prims = Vec::new();
                let height = if measured.width <= sec_avail {
                    push_runs(
                        &mut title_prims,
                        measured.runs,
                        0.0,
                        (SECTION_H + measured.ascent - measured.descent) / 2.0,
                        SECTION_SIZE,
                        600,
                        accent_ink,
                    );
                    SECTION_H
                } else {
                    let mut wrapped = plain_wrap(
                        &[(
                            sec_title,
                            Style {
                                size: SECTION_SIZE,
                                weight: 600,
                                color: accent_ink,
                            },
                        )],
                        sec_avail,
                        SECTION_H - 6.0,
                        fonts,
                    );
                    translate(&mut wrapped.primitives, 0.0, 3.0);
                    title_prims = wrapped.primitives;
                    wrapped.height + 6.0
                };
                rows.push(RowEntry::Section {
                    sec_idx,
                    title_prims,
                    y: row_y,
                    height,
                });
                row_y += height;
            }
        }

        let name_color = if task.status.done {
            theme.text_muted
        } else {
            theme.text
        };
        let wrapped = plain_wrap(
            &[(
                task.label.as_str(),
                Style {
                    size: TASK_NAME_SIZE,
                    weight: 500,
                    color: name_color,
                },
            )],
            label_text_avail,
            TASK_NAME_LINE_H,
            fonts,
        );
        let row_h = (wrapped.height + 14.0).max(34.0);
        rows.push(RowEntry::Task {
            task_idx,
            task,
            y: row_y,
            height: row_h,
            label_prims: wrapped.primitives,
            label_h: wrapped.height,
        });
        row_y += row_h;
    }

    let table_bottom = row_y + 4.0;
    let table_rect = Rect {
        x: SIDE,
        y: table_top,
        width: inner_w,
        height: table_bottom - table_top,
    };

    // 4. 外表卡片容器 + 顶栏刻度带
    primitives.push(Primitive::RoundedRect {
        rect: table_rect,
        radius: CARD_RADIUS,
        color: theme.card_stroke,
    });
    let inner_table = Rect {
        x: table_rect.x + 1.0,
        y: table_rect.y + 1.0,
        width: (table_rect.width - 2.0).max(4.0),
        height: (table_rect.height - 2.0).max(4.0),
    };
    primitives.push(Primitive::RoundedRect {
        rect: inner_table,
        radius: (CARD_RADIUS - 1.0).max(0.0),
        color: theme.card_fill,
    });

    DiagramTheme::push_card_header_band(
        &mut primitives,
        table_rect,
        AXIS_HEADER_H,
        theme.card_header_fill,
        theme.divider,
    );

    // 左列 / 右时间区垂直分界线
    primitives.push(Primitive::Line {
        from: Point {
            x: chart_x,
            y: table_top + 1.0,
        },
        to: Point {
            x: chart_x,
            y: table_bottom - 1.0,
        },
        width: 1.0,
        color: theme.divider,
    });

    // 5. 柔和垂直网格线 + 顶栏刻度文字（每个刻度标签与网格线严格一一对应，零孤立竖线、零撞字）
    let chart_right = SIDE + inner_w - 6.0;
    let compact_axis = chart_right - chart_x < 60.0;
    let label_left = if compact_axis {
        SIDE + 6.0
    } else {
        chart_x + 6.0
    };
    let mut last_tick_right = label_left - 2.0;
    for (idx, tick_min) in ticks.iter().enumerate() {
        let tx = time_to_x(*tick_min);
        let label = format_tick(
            *tick_min,
            diagram.axis_format.as_deref(),
            diagram.is_time_only,
            domain_span,
        );
        let m = if compact_axis {
            fit_text(&label, AXIS_TICK_SIZE, 500, chart_right - label_left, fonts)
        } else {
            fonts.measure(&label, AXIS_TICK_SIZE, 500)
        };
        if m.width > chart_right - label_left {
            continue;
        }
        let ideal_x = if idx == 0 {
            if compact_axis {
                tx - m.width / 2.0
            } else {
                tx.max(label_left)
            }
        } else if idx + 1 == ticks.len() {
            (tx - m.width / 2.0).min(chart_right - m.width)
        } else {
            tx - m.width / 2.0
        };
        let x_pos = ideal_x.clamp(label_left, (chart_right - m.width).max(label_left));
        if x_pos >= last_tick_right + 10.0 || idx == 0 {
            if tx >= chart_x + 18.0 && tx <= SIDE + inner_w - 16.0 {
                primitives.push(Primitive::Line {
                    from: Point {
                        x: tx,
                        y: table_top + AXIS_HEADER_H,
                    },
                    to: Point {
                        x: tx,
                        y: table_bottom - 1.0,
                    },
                    width: 0.85,
                    color: theme
                        .divider
                        .with_alpha(if theme.dark { 0.48 } else { 0.62 }),
                });
            }
            let baseline_y = table_top + (AXIS_HEADER_H + m.ascent - m.descent) / 2.0;
            push_runs(
                &mut primitives,
                m.runs,
                x_pos,
                baseline_y,
                AXIS_TICK_SIZE,
                500,
                theme.text_muted,
            );
            last_tick_right = x_pos + m.width;
            min_font_px = min_font_px.min(AXIS_TICK_SIZE);
        }
    }

    // 6. 逐行绘制 Section 标题条与 Task 行
    for row in rows {
        match row {
            RowEntry::Section {
                sec_idx,
                mut title_prims,
                y: ry,
                height: rh,
            } => {
                let accent = Accent::ALL[sec_idx % Accent::ALL.len()];
                let accent_ink = theme.accent_ink(accent);
                primitives.push(Primitive::RoundedRect {
                    rect: Rect {
                        x: inner_table.x,
                        y: ry,
                        width: inner_table.width,
                        height: rh,
                    },
                    radius: 0.0,
                    color: theme.container_header_fill,
                });
                primitives.push(Primitive::RoundedRect {
                    rect: Rect {
                        x: inner_table.x + 8.0,
                        y: ry + 6.0,
                        width: 3.0,
                        height: (rh - 12.0).max(0.0),
                    },
                    radius: 1.5_f64.min((rh - 12.0).max(0.0) / 2.0),
                    color: accent_ink,
                });
                translate(&mut title_prims, inner_table.x + 17.0, ry);
                primitives.extend(title_prims);
                primitives.push(Primitive::Line {
                    from: Point {
                        x: inner_table.x,
                        y: ry + rh,
                    },
                    to: Point {
                        x: inner_table.x + inner_table.width,
                        y: ry + rh,
                    },
                    width: 0.8,
                    color: theme.divider.with_alpha(0.75),
                });
                min_font_px = min_font_px.min(SECTION_SIZE);
            }
            RowEntry::Task {
                task_idx,
                task,
                y: ry,
                height: rh,
                mut label_prims,
                label_h,
            } => {
                // 柔和行分隔细线
                primitives.push(Primitive::Line {
                    from: Point {
                        x: inner_table.x,
                        y: ry + rh,
                    },
                    to: Point {
                        x: inner_table.x + inner_table.width,
                        y: ry + rh,
                    },
                    width: 0.65,
                    color: theme.divider.with_alpha(0.45),
                });

                // 左侧任务名
                let text_top = ry + (rh - label_h) / 2.0;
                translate(&mut label_prims, SIDE + 12.0, text_top);
                primitives.extend(label_prims);
                min_font_px = min_font_px.min(TASK_NAME_SIZE);

                // 右侧任务条或里程碑菱形
                let accent = Accent::ALL[task.section_index % Accent::ALL.len()];
                let (bar_fill, bar_stroke, bar_text) = theme.gantt_bar_colors(
                    accent,
                    task.status.active,
                    task.status.done,
                    task.status.crit,
                );
                let center_y = ry + rh / 2.0;
                let x0 = time_to_x(task.start_minute);
                let x1 = time_to_x(task.end_minute);

                let tag_text = format_task_tag(task, diagram.is_time_only);
                let tag_m = fonts.measure(&tag_text, BAR_LABEL_SIZE, 500);

                if task.status.milestone {
                    let cx = (x0 + x1) * 0.5;
                    let half = 7.5;
                    let diamond_outline = vec![
                        Point {
                            x: cx,
                            y: center_y - half,
                        },
                        Point {
                            x: cx + half,
                            y: center_y,
                        },
                        Point {
                            x: cx,
                            y: center_y + half,
                        },
                        Point {
                            x: cx - half,
                            y: center_y,
                        },
                    ];
                    let m_fill = if task.status.crit {
                        bar_fill
                    } else {
                        theme.chart_series_color(2) // Indigo 强调里程碑
                    };
                    let m_stroke = if task.status.crit {
                        bar_stroke
                    } else {
                        theme.card_fill
                    };
                    primitives.push(Primitive::GraphShape {
                        rect: bounding_rect(&diamond_outline),
                        shape: Shape::Diamond,
                        outline: diamond_outline,
                        details: Vec::new(),
                        fill: m_fill,
                        stroke: m_stroke,
                        stroke_width: 1.6,
                    });

                    // 里程碑日期/标记外置在右侧（近右边界时智能翻转至左侧）
                    let right_x = cx + half + 7.0;
                    let left_x = cx - half - 7.0 - tag_m.width;
                    let label_x = if right_x + tag_m.width <= chart_right {
                        Some(right_x)
                    } else if left_x >= chart_x + 6.0 {
                        Some(left_x)
                    } else {
                        None
                    };
                    if let Some(lx) = label_x {
                        let by = center_y + (tag_m.ascent - tag_m.descent) / 2.0;
                        push_runs(
                            &mut primitives,
                            tag_m.runs,
                            lx,
                            by,
                            BAR_LABEL_SIZE,
                            500,
                            theme.text_secondary,
                        );
                        min_font_px = min_font_px.min(BAR_LABEL_SIZE);
                    }
                } else {
                    let raw_w = (x1 - x0).max(8.0);
                    let bar_x = x0.min(plot_x + plot_w - raw_w).max(plot_x);
                    let bar_w = raw_w.min(plot_x + plot_w - bar_x).max(6.0);
                    let bar_rect = Rect {
                        x: bar_x,
                        y: center_y - BAR_HEIGHT / 2.0,
                        width: bar_w,
                        height: BAR_HEIGHT,
                    };
                    let radius = (BAR_HEIGHT / 2.0).min(bar_w / 2.0);
                    push_bordered_pill(
                        &mut primitives,
                        bar_rect,
                        radius,
                        bar_fill,
                        bar_stroke,
                        1.0,
                    );

                    // 条宽充足时内嵌高对比度标签；短任务条智能外置右侧（若触右界则翻至左侧）
                    let by = center_y + (tag_m.ascent - tag_m.descent) / 2.0;
                    if bar_w >= tag_m.width + 16.0 {
                        let lx = bar_x + (bar_w - tag_m.width) / 2.0;
                        push_runs(
                            &mut primitives,
                            tag_m.runs,
                            lx,
                            by,
                            BAR_LABEL_SIZE,
                            500,
                            bar_text,
                        );
                        min_font_px = min_font_px.min(BAR_LABEL_SIZE);
                    } else {
                        let right_x = bar_x + bar_w + 7.0;
                        let left_x = bar_x - 7.0 - tag_m.width;
                        let placed_x = if right_x + tag_m.width <= chart_right {
                            Some(right_x)
                        } else if left_x >= chart_x + 6.0 {
                            Some(left_x)
                        } else {
                            None
                        };
                        if let Some(lx) = placed_x {
                            push_runs(
                                &mut primitives,
                                tag_m.runs,
                                lx,
                                by,
                                BAR_LABEL_SIZE,
                                500,
                                theme.text_secondary,
                            );
                            min_font_px = min_font_px.min(BAR_LABEL_SIZE);
                        }
                    }
                }

                let node_id = task
                    .id
                    .clone()
                    .unwrap_or_else(|| format!("task-{task_idx}"));
                hit_regions.push(HitRegion {
                    label: task.label.clone(),
                    prefix: None,
                    node_id,
                    rect: Rect {
                        x: inner_table.x + 1.0,
                        y: ry + 1.0,
                        width: (inner_table.width - 2.0).max(1.0),
                        height: (rh - 2.0).max(1.0),
                    },
                    can_collapse: false,
                    collapsed: false,
                    source_range: task.source_range.clone(),
                    link_target: None,
                    link_heading: None,
                });
            }
        }
    }

    let height = table_bottom + SIDE;
    theme.prepend_canvas(&mut primitives, width, height);

    let horizontal_overflow = primitives_overflow_x(&primitives, width);
    let node_overlaps = count_overlaps(&hit_regions);

    Ok(Scene {
        width,
        height,
        primitives,
        hit_regions,
        metrics: Metrics {
            columns: 2,
            diagram_height: height,
            min_font_px: if min_font_px.is_finite() {
                min_font_px
            } else {
                TASK_NAME_SIZE
            },
            horizontal_overflow,
            node_overlaps,
            fonts: fonts.used_fonts(),
            layout_ms: started.elapsed().as_secs_f64() * 1000.0,
            root_hue: None,
            branch_hues: Vec::new(),
            diagram_kind: "gantt".into(),
        },
    })
}

fn format_task_tag(task: &GanttTask, is_time_only: bool) -> String {
    if task.status.milestone {
        return format_tick(task.start_minute, None, is_time_only, 10 * MINUTES_PER_DAY);
    }
    let mins = (task.end_minute - task.start_minute).max(0);
    if mins == 0 {
        return "0d".into();
    }
    if mins % (7 * MINUTES_PER_DAY) == 0 && mins >= 14 * MINUTES_PER_DAY {
        format!("{}w", mins / (7 * MINUTES_PER_DAY))
    } else if mins % MINUTES_PER_DAY == 0 {
        format!("{}d", mins / MINUTES_PER_DAY)
    } else if mins % 60 == 0 {
        format!("{}h", mins / 60)
    } else {
        format!("{mins}m")
    }
}

fn compute_ticks(
    start: i64,
    end: i64,
    tick_interval: Option<&str>,
    is_time_only: bool,
    plot_w: f64,
) -> Vec<i64> {
    let span = (end - start).max(1);
    let max_ticks = ((plot_w / 72.0).floor() as usize).clamp(3, 8);

    let step = tick_interval
        .and_then(parse_tick_interval_minutes)
        .filter(|&s| s > 0 && (span / s) <= 24 && (span / s) >= 1)
        .unwrap_or_else(|| {
            let candidates: &[i64] = if is_time_only {
                &[15, 30, 60, 120, 180, 240, 360, 720]
            } else {
                &[
                    60,
                    360,
                    720,
                    MINUTES_PER_DAY,
                    2 * MINUTES_PER_DAY,
                    3 * MINUTES_PER_DAY,
                    5 * MINUTES_PER_DAY,
                    7 * MINUTES_PER_DAY,
                    14 * MINUTES_PER_DAY,
                    30 * MINUTES_PER_DAY,
                    60 * MINUTES_PER_DAY,
                    90 * MINUTES_PER_DAY,
                    180 * MINUTES_PER_DAY,
                    365 * MINUTES_PER_DAY,
                ]
            };
            let min_step =
                (span as f64 / (max_ticks.saturating_sub(1).max(1)) as f64).ceil() as i64;
            candidates
                .iter()
                .copied()
                .find(|&c| c >= min_step)
                .unwrap_or(min_step.max(1))
        });

    let mut ticks = vec![start];
    let mut next = start.checked_add(step - start.rem_euclid(step));
    while let Some(cur) = next.filter(|&cur| cur < end && ticks.len() < 32) {
        if (cur - *ticks.last().unwrap())
            .checked_mul(4)
            .is_none_or(|gap| gap >= step)
        {
            ticks.push(cur);
        }
        next = cur.checked_add(step);
    }
    if ticks.last().copied() != Some(end) {
        ticks.push(end);
    }
    ticks
}

fn parse_tick_interval_minutes(spec: &str) -> Option<i64> {
    let s = spec.trim().to_ascii_lowercase();
    let idx = s.find(|c: char| !c.is_ascii_digit())?;
    let count: i64 = s[..idx].parse().ok()?;
    if count <= 0 {
        return None;
    }
    let unit = s[idx..].trim();
    match unit {
        "m" | "min" | "minute" | "minutes" => Some(count),
        "h" | "hour" | "hours" => count.checked_mul(60),
        "d" | "day" | "days" => count.checked_mul(MINUTES_PER_DAY),
        "w" | "week" | "weeks" => count.checked_mul(7 * MINUTES_PER_DAY),
        "month" | "months" => count.checked_mul(30 * MINUTES_PER_DAY),
        _ => None,
    }
}
