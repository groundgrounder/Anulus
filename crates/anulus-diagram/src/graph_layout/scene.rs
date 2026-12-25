//! 场景几何、标签排布与可见性统计。

use super::*;

pub(super) fn scene_content_bounds(scene: &Scene) -> Option<Rect> {
    let mut bounds = None::<Rect>;
    let mut include = |rect: Rect| {
        bounds = Some(match bounds {
            None => rect,
            Some(current) => {
                let x = current.x.min(rect.x);
                let y = current.y.min(rect.y);
                let right = (current.x + current.width).max(rect.x + rect.width);
                let bottom = (current.y + current.height).max(rect.y + rect.height);
                Rect {
                    x,
                    y,
                    width: right - x,
                    height: bottom - y,
                }
            }
        });
    };
    for hit in &scene.hit_regions {
        include(hit.rect);
    }
    for primitive in &scene.primitives {
        match primitive {
            Primitive::RoundedRect { .. } => {}
            Primitive::GraphShape { rect, .. } | Primitive::LabelBackground { rect, .. } => {
                include(*rect)
            }
            Primitive::GraphPath { points, .. } => {
                for point in points {
                    include(Rect {
                        x: point.x,
                        y: point.y,
                        width: 0.0,
                        height: 0.0,
                    });
                }
            }
            Primitive::Text(span) => include(Rect {
                x: span.baseline.x,
                y: span.baseline.y - span.font_size,
                width: span.width,
                height: span.font_size,
            }),
            Primitive::Line { from, to, .. } => include(Rect {
                x: from.x.min(to.x),
                y: from.y.min(to.y),
                width: (from.x - to.x).abs(),
                height: (from.y - to.y).abs(),
            }),
        }
    }
    bounds
}

pub(super) fn container_title_lines(
    title: &str,
    width: f64,
    fonts: &mut dyn FontMetrics,
) -> Vec<(String, crate::Measurement)> {
    wrap_label(title, width, EDGE_LABEL_SIZE, 600, fonts)
        .into_iter()
        .filter_map(|line| {
            let line = line.trim_end();
            (!line.is_empty())
                .then(|| (line.to_string(), fonts.measure(line, EDGE_LABEL_SIZE, 600)))
        })
        .collect()
}

pub(super) fn container_title_height(lines: &[(String, crate::Measurement)]) -> f64 {
    (lines.len().max(1) as f64 * 18.0 + 6.0).max(CONTAINER_TITLE_GAP)
}

pub(crate) const MAX_DASHARRAY_LEN: usize = 16;
const MIN_DASH_PERIOD: f64 = 2.0;
const MAX_DASH_SEGMENTS: usize = 2048;
const DASH_EPS: f64 = 0.001;

/// 规范化虚线样式：限制数组长度与最小有效周期，过滤退化全零或无间隔样式。
pub(crate) fn normalize_dasharray(pattern: &[f64]) -> Option<Vec<f64>> {
    if pattern.is_empty() || pattern.len() > MAX_DASHARRAY_LEN {
        return None;
    }
    if pattern
        .iter()
        .any(|value| !value.is_finite() || *value < 0.0)
    {
        return None;
    }
    let mut normalized = pattern.to_vec();
    if normalized.len() % 2 == 1 {
        normalized.extend_from_within(..);
    }
    let period: f64 = normalized.iter().sum();
    if !period.is_finite() || period < MIN_DASH_PERIOD {
        return None;
    }
    let has_dash = normalized.iter().step_by(2).any(|&value| value > DASH_EPS);
    let has_gap = normalized
        .iter()
        .skip(1)
        .step_by(2)
        .any(|&value| value > DASH_EPS);
    if !has_dash || !has_gap {
        return None;
    }
    Some(normalized)
}

pub(super) fn push_dashed_outline(
    primitives: &mut Vec<Primitive>,
    shape: Shape,
    rect: Rect,
    color: Color,
    width: f64,
    pattern: &[f64],
) {
    let Some(mut pattern) = normalize_dasharray(pattern) else {
        return;
    };
    let points = crate::shape::outline(shape, rect);
    if points.len() < 2 {
        return;
    }
    let total_perimeter: f64 = points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
        .map(|(a, b)| (b.x - a.x).hypot(b.y - a.y))
        .filter(|len| len.is_finite() && *len >= DASH_EPS)
        .sum();
    if !total_perimeter.is_finite() || total_perimeter < DASH_EPS {
        return;
    }
    let period: f64 = pattern.iter().sum();
    let visible_per_period = pattern
        .iter()
        .step_by(2)
        .filter(|&&value| value > DASH_EPS)
        .count()
        .max(1);
    let estimated_segments = (total_perimeter / period) * visible_per_period as f64;
    if estimated_segments > (MAX_DASH_SEGMENTS as f64) * 0.9 {
        let scale = (estimated_segments / ((MAX_DASH_SEGMENTS as f64) * 0.85)).max(1.0);
        for value in &mut pattern {
            *value *= scale;
        }
    }

    let advance_non_zero =
        |pattern: &[f64], index: &mut usize, visible: &mut bool| -> Option<f64> {
            for _ in 0..pattern.len() {
                let value = pattern[*index];
                if value > DASH_EPS {
                    return Some(value);
                }
                *index = (*index + 1) % pattern.len();
                *visible = !*visible;
            }
            None
        };

    let mut pattern_index = 0usize;
    let mut visible = true;
    let Some(mut remaining) = advance_non_zero(&pattern, &mut pattern_index, &mut visible) else {
        return;
    };
    let mut emitted = 0usize;
    let mut iterations = 0usize;
    let max_iterations = MAX_DASH_SEGMENTS * 8;

    for (a, b) in points
        .iter()
        .zip(points.iter().cycle().skip(1))
        .take(points.len())
    {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        let length = dx.hypot(dy);
        if !length.is_finite() || length < DASH_EPS {
            continue;
        }
        let mut offset = 0.0;
        while offset < length - DASH_EPS {
            if emitted >= MAX_DASH_SEGMENTS || iterations >= max_iterations {
                return;
            }
            iterations += 1;
            let step = remaining.min(length - offset);
            if visible && step > DASH_EPS {
                let start = offset / length;
                let end = (offset + step) / length;
                primitives.push(Primitive::Line {
                    from: Point {
                        x: a.x + dx * start,
                        y: a.y + dy * start,
                    },
                    to: Point {
                        x: a.x + dx * end,
                        y: a.y + dy * end,
                    },
                    width,
                    color,
                });
                emitted += 1;
            }
            offset += step;
            remaining -= step;
            if remaining <= DASH_EPS {
                pattern_index = (pattern_index + 1) % pattern.len();
                visible = !visible;
                let Some(next) = advance_non_zero(&pattern, &mut pattern_index, &mut visible)
                else {
                    return;
                };
                remaining = next;
            }
        }
    }
}

pub(super) fn translated_primitive(primitive: &Primitive, dx: f64, dy: f64) -> Primitive {
    match primitive {
        Primitive::RoundedRect {
            rect,
            radius,
            color,
        } => Primitive::RoundedRect {
            rect: translated_rect(*rect, dx, dy),
            radius: *radius,
            color: *color,
        },
        Primitive::Line {
            from,
            to,
            width,
            color,
        } => Primitive::Line {
            from: Point {
                x: from.x + dx,
                y: from.y + dy,
            },
            to: Point {
                x: to.x + dx,
                y: to.y + dy,
            },
            width: *width,
            color: *color,
        },
        Primitive::GraphPath {
            edge_id,
            corner_radius,
            points,
            source_range,
            label_range,
            line,
            start,
            end,
            color,
            width,
        } => Primitive::GraphPath {
            edge_id: *edge_id,
            corner_radius: *corner_radius,
            points: points
                .iter()
                .map(|point| Point {
                    x: point.x + dx,
                    y: point.y + dy,
                })
                .collect(),
            source_range: source_range.clone(),
            label_range: label_range.clone(),
            line: *line,
            start: *start,
            end: *end,
            color: *color,
            width: *width,
        },
        Primitive::GraphShape {
            rect,
            shape,
            outline,
            details,
            fill,
            stroke,
            stroke_width,
        } => Primitive::GraphShape {
            rect: translated_rect(*rect, dx, dy),
            shape: *shape,
            outline: outline
                .iter()
                .map(|point| Point {
                    x: point.x + dx,
                    y: point.y + dy,
                })
                .collect(),
            details: details
                .iter()
                .map(|detail| {
                    detail
                        .iter()
                        .map(|point| Point {
                            x: point.x + dx,
                            y: point.y + dy,
                        })
                        .collect()
                })
                .collect(),
            fill: *fill,
            stroke: *stroke,
            stroke_width: *stroke_width,
        },
        Primitive::LabelBackground {
            edge_id,
            rect,
            color,
        } => Primitive::LabelBackground {
            edge_id: *edge_id,
            rect: translated_rect(*rect, dx, dy),
            color: *color,
        },
        Primitive::Text(span) => Primitive::Text(TextSpan {
            text: span.text.clone(),
            baseline: Point {
                x: span.baseline.x + dx,
                y: span.baseline.y + dy,
            },
            width: span.width,
            font_size: span.font_size,
            font_weight: span.font_weight,
            font_family: span.font_family.clone(),
            color: span.color,
        }),
    }
}

pub(super) fn translated_rect(rect: Rect, dx: f64, dy: f64) -> Rect {
    Rect {
        x: rect.x + dx,
        y: rect.y + dy,
        ..rect
    }
}

fn forbidden_start(ch: char) -> bool {
    "，。！？、：；）》」』】〕〉’”％…,.!?;:%)]}".contains(ch)
}

fn forbidden_end(ch: char) -> bool {
    "（《「『【〔〈‘“([{".contains(ch)
}

fn is_identifier_delim(ch: char) -> bool {
    matches!(ch, '/' | '.' | '_' | '-' | ':')
}

fn ascii_alnum_count(text: &str) -> usize {
    text.chars().filter(|c| c.is_ascii_alphanumeric()).count()
}

/// 将单个词块拆分为遵守 CJK 行首尾禁则的最小字素单元。
fn kinsoku_grapheme_units(text: &str) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut units: Vec<String> = Vec::new();
    let mut opening = false;
    for g in text.graphemes(true) {
        let Some(ch) = g.chars().next() else {
            continue;
        };
        if (opening || forbidden_start(ch)) && !units.is_empty() {
            units.last_mut().unwrap().push_str(g);
        } else {
            units.push(g.to_string());
        }
        opening = forbidden_end(ch);
    }
    units
}

/// 按自然分隔符（`/`、`.`、`_`、`-`、`:`）后断词，保留分隔符在当前片段末尾。
fn split_after_delims(token: &str) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let graphemes: Vec<&str> = token.graphemes(true).collect();
    let mut chunks = Vec::new();
    let mut current = String::new();
    for (idx, &g) in graphemes.iter().enumerate() {
        current.push_str(g);
        let ch = g.chars().next().unwrap_or(' ');
        let next_ch = graphemes.get(idx + 1).and_then(|s| s.chars().next());
        let delim_end = is_identifier_delim(ch)
            && !next_ch.is_some_and(|n| is_identifier_delim(n) || forbidden_start(n));
        if delim_end && idx + 1 < graphemes.len() {
            chunks.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        chunks.push(current);
    }
    chunks
}

/// 按 CamelCase / PascalCase 词边界（`a|B`、`2|A`、`AB|c`）切分长英文标识符。
fn split_camel_case(chunk: &str) -> Vec<String> {
    use unicode_segmentation::UnicodeSegmentation;
    let graphemes: Vec<&str> = chunk.graphemes(true).collect();
    if graphemes.len() <= 1 {
        return vec![chunk.to_string()];
    }
    let single_char = |s: &str| {
        let mut chars = s.chars();
        let first = chars.next()?;
        chars.next().is_none().then_some(first)
    };
    let mut parts = Vec::new();
    let mut current = String::new();
    for i in 0..graphemes.len() {
        if i > 0 && !current.is_empty() {
            let prev = single_char(graphemes[i - 1]);
            let curr = single_char(graphemes[i]);
            let next = graphemes.get(i + 1).and_then(|g| single_char(g));
            let boundary = match (prev, curr) {
                (Some(p), Some(c))
                    if (p.is_ascii_lowercase() || p.is_ascii_digit()) && c.is_ascii_uppercase() =>
                {
                    true
                }
                (Some(p), Some(c))
                    if p.is_ascii_uppercase()
                        && c.is_ascii_uppercase()
                        && next.is_some_and(|n| n.is_ascii_lowercase()) =>
                {
                    true
                }
                _ => false,
            };
            if boundary {
                parts.push(std::mem::take(&mut current));
            }
        }
        current.push_str(graphemes[i]);
    }
    if !current.is_empty() {
        parts.push(current);
    }
    parts
}

/// 对已拆分的词/分隔符子块做均衡动态规划折行：最少行数优先，禁止产生 1–2 字符
/// ASCII 孤儿尾行，优先在自然分隔符后断开并保持行宽均衡。
fn pack_units_balanced(
    units: &[String],
    limit: f64,
    size: f64,
    weight: u16,
    fonts: &mut dyn FontMetrics,
) -> Vec<String> {
    let n = units.len();
    if n == 0 {
        return Vec::new();
    }
    let mut dp = vec![f64::INFINITY; n + 1];
    let mut next_break = vec![n; n + 1];
    dp[n] = 0.0;
    const LINE_COST: f64 = 1_000_000.0;
    const ORPHAN_PENALTY: f64 = 400_000.0;
    const NON_DELIM_PENALTY: f64 = 40.0;
    let safe_limit = limit.max(1.0);
    for i in (0..n).rev() {
        let mut buf = String::new();
        for j in i + 1..=n {
            buf.push_str(&units[j - 1]);
            let w = fonts.measure(&buf, size, weight).width;
            if j > i + 1 && w > limit + 0.001 {
                break;
            }
            if !dp[j].is_finite() {
                continue;
            }
            let slack = ((limit - w).max(0.0) / safe_limit).powi(2) * 20.0;
            let orphan = if j == n && i > 0 && ascii_alnum_count(&buf) < 3 {
                ORPHAN_PENALTY
            } else {
                0.0
            };
            let break_penalty =
                if j < n && !units[j - 1].chars().last().is_some_and(is_identifier_delim) {
                    NON_DELIM_PENALTY
                } else {
                    0.0
                };
            let cost = LINE_COST + orphan + break_penalty + slack + dp[j];
            if cost < dp[i] {
                dp[i] = cost;
                next_break[i] = j;
            }
        }
    }
    let mut lines = Vec::new();
    let mut idx = 0;
    while idx < n {
        let end = next_break[idx].max(idx + 1).min(n);
        lines.push(units[idx..end].concat());
        idx = end;
    }
    lines
}

/// 迫不得已按字素切分超长无边界词时，均衡前一行字符到末行，杜绝 1–2 个 ASCII 字母/数字孤儿尾行。
fn wrap_emergency_units(
    text: &str,
    limit: f64,
    size: f64,
    weight: u16,
    fonts: &mut dyn FontMetrics,
) -> Vec<String> {
    let units = kinsoku_grapheme_units(text);
    let mut line_units: Vec<Vec<String>> = Vec::new();
    let mut current: Vec<String> = Vec::new();
    let mut current_text = String::new();
    for unit in units {
        let candidate = format!("{current_text}{unit}");
        if !current.is_empty() && fonts.measure(&candidate, size, weight).width > limit + 0.001 {
            line_units.push(std::mem::take(&mut current));
            current_text.clear();
        }
        current_text.push_str(&unit);
        current.push(unit);
    }
    if !current.is_empty() {
        line_units.push(current);
    }
    // 末行仅有 1–2 个 ASCII 字母/数字时，从倒数第二行末尾匀入字符，直至末行 ≥ 3 字符且两行均不超宽。
    if line_units.len() >= 2 {
        let last_idx = line_units.len() - 1;
        let prev_idx = last_idx - 1;
        loop {
            let last_str = line_units[last_idx].concat();
            if ascii_alnum_count(&last_str) >= 3 || line_units[prev_idx].len() <= 2 {
                break;
            }
            let moved = line_units[prev_idx].last().unwrap().clone();
            let candidate_last = format!("{moved}{last_str}");
            if fonts.measure(&candidate_last, size, weight).width > limit + 0.001 {
                break;
            }
            let moved = line_units[prev_idx].pop().unwrap();
            line_units[last_idx].insert(0, moved);
        }
    }
    line_units.into_iter().map(|u| u.concat()).collect()
}

fn wrap_oversized_token(
    token: &str,
    limit: f64,
    size: f64,
    weight: u16,
    fonts: &mut dyn FontMetrics,
) -> Vec<String> {
    let delim_chunks = split_after_delims(token);
    if delim_chunks.len() > 1
        && delim_chunks
            .iter()
            .all(|chunk| fonts.measure(chunk, size, weight).width <= limit + 0.001)
    {
        return pack_units_balanced(&delim_chunks, limit, size, weight, fonts);
    }
    let mut sub_units = Vec::new();
    for chunk in delim_chunks {
        if fonts.measure(&chunk, size, weight).width <= limit + 0.001 {
            sub_units.push(chunk);
        } else {
            sub_units.extend(split_camel_case(&chunk));
        }
    }
    if sub_units.len() > 1
        && sub_units
            .iter()
            .all(|unit| fonts.measure(unit, size, weight).width <= limit + 0.001)
    {
        return pack_units_balanced(&sub_units, limit, size, weight, fonts);
    }
    // 含单个无任何分隔符/大小写边界且超过 limit 的超长词：对各段分别处理，超宽段走防孤儿字素切分。
    let mut lines = Vec::new();
    let mut current = String::new();
    for unit in sub_units {
        if fonts.measure(&unit, size, weight).width <= limit + 0.001 {
            let candidate = format!("{current}{unit}");
            if !current.is_empty() && fonts.measure(&candidate, size, weight).width > limit + 0.001
            {
                lines.push(std::mem::take(&mut current));
            }
            current.push_str(&unit);
        } else {
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
            }
            let mut parts = wrap_emergency_units(&unit, limit, size, weight, fonts);
            if let Some(last) = parts.pop() {
                lines.extend(parts);
                current = last;
            }
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    lines
}

/// 将单段文本拆为粗粒度词块：保留连续英文/代码标识符整体，按空白与 CJK 字素/禁则边界切分。
fn coarse_tokens(text: &str) -> Vec<(String, bool)> {
    use unicode_segmentation::UnicodeSegmentation;
    let mut result: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut current_ascii_ident = false;
    let mut spaced = false;
    let mut pending_open = false;

    for g in text.graphemes(true) {
        let Some(ch) = g.chars().next() else {
            continue;
        };
        if ch.is_whitespace() {
            if !current.is_empty() {
                result.push((std::mem::take(&mut current), spaced));
                current_ascii_ident = false;
                pending_open = false;
            }
            spaced = true;
            continue;
        }
        let is_ascii_word =
            ch.is_ascii_alphanumeric() || is_identifier_delim(ch) || matches!(ch, '$' | '@');
        if forbidden_start(ch) {
            if !current.is_empty() {
                current.push_str(g);
            } else if let Some((prev, _)) = result.last_mut() {
                prev.push_str(g);
            } else {
                current.push_str(g);
            }
            continue;
        }
        if pending_open {
            current.push_str(g);
            pending_open = forbidden_end(ch);
            current_ascii_ident = is_ascii_word;
            continue;
        }
        if forbidden_end(ch) {
            if !current.is_empty() {
                result.push((std::mem::take(&mut current), spaced));
                spaced = false;
            }
            current.push_str(g);
            pending_open = true;
            current_ascii_ident = false;
            continue;
        }
        if is_ascii_word {
            if !current.is_empty() && !current_ascii_ident {
                result.push((std::mem::take(&mut current), spaced));
                spaced = false;
            }
            current.push_str(g);
            current_ascii_ident = true;
        } else {
            if !current.is_empty() {
                result.push((std::mem::take(&mut current), spaced));
                spaced = false;
            }
            current.push_str(g);
            current_ascii_ident = false;
        }
    }
    if !current.is_empty() {
        result.push((current, spaced));
    }
    result
}

pub(super) fn wrap_label(
    text: &str,
    limit: f64,
    size: f64,
    weight: u16,
    fonts: &mut dyn FontMetrics,
) -> Vec<String> {
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let paragraph = paragraph.trim_end();
        if paragraph.is_empty() {
            continue;
        }
        if fonts.measure(paragraph, size, weight).width <= limit + 0.001 {
            lines.push(paragraph.to_string());
            continue;
        }
        let mut current = String::new();
        for (token, spaced) in coarse_tokens(paragraph) {
            let sep = if !current.is_empty() && spaced {
                " "
            } else {
                ""
            };
            let candidate = format!("{current}{sep}{token}");
            if fonts.measure(&candidate, size, weight).width <= limit + 0.001 {
                current = candidate;
                continue;
            }
            if !current.is_empty() {
                lines.push(std::mem::take(&mut current));
                if fonts.measure(&token, size, weight).width <= limit + 0.001 {
                    current = token;
                    continue;
                }
            }
            let mut wrapped = wrap_oversized_token(&token, limit, size, weight, fonts);
            if let Some(last) = wrapped.pop() {
                lines.extend(wrapped);
                current = last;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }
    lines
}

pub(super) fn count_node_overlaps(nodes: &[BoxedNode]) -> usize {
    let mut overlaps = 0;
    for i in 0..nodes.len() {
        for j in i + 1..nodes.len() {
            if nodes[i].rect.intersects(nodes[j].rect) {
                overlaps += 1;
            }
        }
    }
    overlaps
}

pub(super) fn count_edge_crossings(paths: &[Vec<Point>]) -> usize {
    crate::geometry::count_path_crossings(paths)
}
