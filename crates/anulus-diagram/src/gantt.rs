//! Mermaid `gantt` 图的抽象语法树、纯标准库日期/时间计算与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Range;

const MINUTES_PER_HOUR: i64 = 60;
const MINUTES_PER_DAY: i64 = 24 * 60;
const MAX_DURATION_MINUTES: i64 = 365_000 * MINUTES_PER_DAY;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GanttStatus {
    pub done: bool,
    pub active: bool,
    pub crit: bool,
    pub milestone: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GanttSection {
    pub title: Option<String>,
    pub source_range: Option<Range<usize>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GanttTask {
    pub id: Option<String>,
    pub label: String,
    pub section_index: usize,
    pub status: GanttStatus,
    /// 自 1970-01-01 00:00 起的整数分钟数。
    pub start_minute: i64,
    /// 自 1970-01-01 00:00 起的整数分钟数（里程碑可等于 `start_minute`）。
    pub end_minute: i64,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GanttDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub date_format: String,
    pub axis_format: Option<String>,
    pub tick_interval: Option<String>,
    pub is_time_only: bool,
    pub sections: Vec<GanttSection>,
    pub tasks: Vec<GanttTask>,
    pub min_minute: i64,
    pub max_minute: i64,
    pub source_range: Range<usize>,
}

impl GanttDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for section in &mut self.sections {
            section.source_range = section.source_range.take().map(map);
        }
        for task in &mut self.tasks {
            task.source_range = map(task.source_range.clone());
        }
    }
}

pub(crate) fn is_gantt_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("gantt")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WeekendStart {
    Friday,
    #[default]
    Saturday,
}

#[derive(Default)]
struct Excludes {
    weekdays: HashSet<u8>,
    dates: BTreeSet<i64>,
}

impl Excludes {
    fn is_empty(&self) -> bool {
        self.weekdays.is_empty() && self.dates.is_empty()
    }

    fn add_working_days(&self, start_minute: i64, days: i64) -> Option<i64> {
        if self.is_empty() || days <= 0 {
            return start_minute.checked_add(days.checked_mul(MINUTES_PER_DAY)?);
        }
        let start_day = start_minute.div_euclid(MINUTES_PER_DAY);
        let time_of_day = start_minute.rem_euclid(MINUTES_PER_DAY);
        let mut end_day = self.advance_weekdays(start_day, days)?;
        for &excluded in self.dates.range(start_day..) {
            if excluded >= end_day {
                break;
            }
            if !self.weekdays.contains(&weekday_from_days(excluded)) {
                end_day = self.advance_weekdays(end_day, 1)?;
            }
        }
        end_day
            .checked_mul(MINUTES_PER_DAY)?
            .checked_add(time_of_day)
    }

    fn advance_weekdays(&self, start: i64, count: i64) -> Option<i64> {
        let days_per_week = 7 - self.weekdays.len() as i64;
        let weeks = (count - 1).checked_div(days_per_week)?;
        let mut remaining = (count - 1) % days_per_week + 1;
        let mut day = start.checked_add(weeks.checked_mul(7)?)?;
        while remaining > 0 {
            if !self.weekdays.contains(&weekday_from_days(day)) {
                remaining -= 1;
            }
            day = day.checked_add(1)?;
        }
        Some(day)
    }
}

#[derive(Clone, Debug)]
enum StartSpec {
    Absolute(i64),
    After(Vec<String>),
    ChainPrevious,
}

#[derive(Clone, Debug)]
enum EndSpec {
    Absolute(i64),
    DurationMinutes(i64),
    DurationDays(i64),
    Zero,
}

struct RawTask {
    id: Option<String>,
    label: String,
    section_index: usize,
    status: GanttStatus,
    start: StartSpec,
    end: EndSpec,
    source_range: Range<usize>,
}

pub(crate) fn parse(source: &str) -> Result<GanttDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut date_format = String::from("YYYY-MM-DD");
    let mut axis_format: Option<String> = None;
    let mut tick_interval: Option<String> = None;
    let mut inclusive_end_dates = false;
    let mut weekend_start = WeekendStart::Saturday;
    let mut exclude_weekends = false;
    let mut excludes = Excludes::default();
    let mut sections: Vec<GanttSection> = Vec::new();
    let mut raw_tasks: Vec<RawTask> = Vec::new();
    let mut in_acc_descr = false;

    for raw in lines(source) {
        let line = statement(raw, &mut directive);
        if line.text.is_empty() {
            continue;
        }
        if in_acc_descr {
            if line.text.contains('}') {
                in_acc_descr = false;
            }
            continue;
        }

        if header_range.is_none() {
            let Some(rest) = strip_keyword(line.text, "gantt") else {
                return Err(line.error("expected_gantt_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_gantt_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let t = rest.trim();
            if !t.is_empty() {
                title = Some(t.to_owned());
                let offset = subslice_offset(source, t);
                title_range = Some(offset..offset + t.len());
            }
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "dateFormat") {
            let fmt = rest.trim();
            if fmt.is_empty() {
                return Err(line.error("empty_date_format"));
            }
            date_format = fmt.to_owned();
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "axisFormat") {
            let fmt = rest.trim();
            if !fmt.is_empty() {
                axis_format = Some(fmt.to_owned());
            }
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "tickInterval") {
            let interval = rest.trim();
            if !interval.is_empty() {
                tick_interval = Some(interval.to_owned());
            }
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "excludes") {
            parse_excludes(
                rest.trim(),
                &date_format,
                &mut excludes,
                &mut exclude_weekends,
            );
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "weekend") {
            match rest.trim().to_ascii_lowercase().as_str() {
                "friday" => weekend_start = WeekendStart::Friday,
                "saturday" => weekend_start = WeekendStart::Saturday,
                _ => return Err(line.error("invalid_gantt_weekend")),
            }
            continue;
        }
        if strip_keyword(line.text, "todayMarker").is_some()
            || strip_keyword(line.text, "weekday").is_some()
            || strip_keyword(line.text, "click").is_some()
            || line.text == "topAxis"
            || is_acc_directive(line.text, &mut in_acc_descr)
        {
            continue;
        }
        if line.text == "inclusiveEndDates" {
            inclusive_end_dates = true;
            continue;
        }
        if let Some(rest) = strip_keyword(line.text, "section") {
            let name = rest.trim();
            sections.push(GanttSection {
                title: (!name.is_empty()).then(|| name.to_owned()),
                source_range: Some(line.range()),
            });
            continue;
        }

        if sections.is_empty() {
            sections.push(GanttSection {
                title: None,
                source_range: None,
            });
        }
        let section_index = sections.len() - 1;
        let task = parse_task_line(line, section_index, &date_format)?;
        raw_tasks.push(task);
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_gantt_header"));
    };
    if raw_tasks.is_empty() {
        return Err(syntax(header_range, "empty_gantt"));
    }

    if exclude_weekends {
        match weekend_start {
            WeekendStart::Friday => {
                excludes.weekdays.insert(5);
                excludes.weekdays.insert(6);
            }
            WeekendStart::Saturday => {
                excludes.weekdays.insert(6);
                excludes.weekdays.insert(0);
            }
        }
    }

    let tasks = resolve_tasks(raw_tasks, &excludes, inclusive_end_dates)?;
    let min_minute = tasks.iter().map(|t| t.start_minute).min().unwrap_or(0);
    let max_minute = tasks
        .iter()
        .map(|t| t.end_minute.max(t.start_minute))
        .max()
        .unwrap_or(min_minute);

    let end = tasks
        .last()
        .map_or(header_range.end, |t| t.source_range.end);
    let is_time_only = date_format.trim() == "HH:mm";

    Ok(GanttDiagram {
        title,
        title_range,
        date_format,
        axis_format,
        tick_interval,
        is_time_only,
        sections,
        tasks,
        min_minute,
        max_minute,
        source_range: header_range.start..end,
    })
}

fn parse_task_line(
    line: Line<'_>,
    section_index: usize,
    date_format: &str,
) -> Result<RawTask, DiagramError> {
    let Some(colon) = find_task_colon(line.text) else {
        return Err(line.error("invalid_gantt_task"));
    };
    let label = line.text[..colon].trim();
    if label.is_empty() {
        return Err(line.error("empty_gantt_task_label"));
    }
    let meta = line.text[colon + 1..].trim();
    if meta.is_empty() {
        return Err(line.error("empty_gantt_task_meta"));
    }

    let tokens: Vec<&str> = meta
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .collect();

    let mut status = GanttStatus::default();
    let mut rest = Vec::new();
    let mut accepting_status = true;
    for token in tokens {
        if accepting_status {
            match token.to_ascii_lowercase().as_str() {
                "done" => {
                    status.done = true;
                    continue;
                }
                "active" => {
                    status.active = true;
                    continue;
                }
                "crit" => {
                    status.crit = true;
                    continue;
                }
                "milestone" => {
                    status.milestone = true;
                    continue;
                }
                "vert" => {
                    status.milestone = true;
                    continue;
                }
                _ => accepting_status = false,
            }
        }
        rest.push(token);
    }

    let (id, start, end) = match rest.as_slice() {
        [] => {
            if status.milestone {
                (None, StartSpec::ChainPrevious, EndSpec::Zero)
            } else {
                return Err(line.error("missing_gantt_task_timing"));
            }
        }
        [only] => {
            if status.milestone {
                if let Some(after) = parse_after(only) {
                    (None, StartSpec::After(after), EndSpec::Zero)
                } else if let Some(ts) = parse_timestamp(only, date_format) {
                    (None, StartSpec::Absolute(ts), EndSpec::Zero)
                } else if let Some(dur) = parse_duration(only) {
                    (None, StartSpec::ChainPrevious, dur)
                } else {
                    return Err(line.error("invalid_gantt_milestone"));
                }
            } else if let Some(dur) = parse_duration(only) {
                (None, StartSpec::ChainPrevious, dur)
            } else if let Some(ts) = parse_timestamp(only, date_format) {
                (None, StartSpec::ChainPrevious, EndSpec::Absolute(ts))
            } else {
                return Err(line.error("invalid_gantt_duration"));
            }
        }
        [first, second] => {
            if let Some(start_spec) = parse_start_spec(first, date_format) {
                let end_spec = parse_end_spec(second, date_format, status.milestone)
                    .ok_or_else(|| line.error("invalid_gantt_end"))?;
                (None, start_spec, end_spec)
            } else {
                // `first` 为任务 id，`second` 为时长、结束日期或（里程碑的）起止定义
                let id = validate_task_id(first, line)?;
                if status.milestone {
                    if let Some(start_spec) = parse_start_spec(second, date_format) {
                        (Some(id), start_spec, EndSpec::Zero)
                    } else if let Some(dur) = parse_duration(second) {
                        (Some(id), StartSpec::ChainPrevious, dur)
                    } else {
                        return Err(line.error("invalid_gantt_milestone"));
                    }
                } else {
                    let end_spec = parse_end_spec(second, date_format, false)
                        .ok_or_else(|| line.error("invalid_gantt_end"))?;
                    (Some(id), StartSpec::ChainPrevious, end_spec)
                }
            }
        }
        [first, second, third] => {
            let id = validate_task_id(first, line)?;
            let start_spec = parse_start_spec(second, date_format)
                .ok_or_else(|| line.error("invalid_gantt_start"))?;
            let end_spec = parse_end_spec(third, date_format, status.milestone)
                .ok_or_else(|| line.error("invalid_gantt_end"))?;
            (Some(id), start_spec, end_spec)
        }
        _ => return Err(line.error("too_many_gantt_fields")),
    };

    Ok(RawTask {
        id,
        label: label.to_owned(),
        section_index,
        status,
        start,
        end,
        source_range: line.range(),
    })
}

fn validate_task_id(token: &str, line: Line<'_>) -> Result<String, DiagramError> {
    if token.is_empty() || token.contains(char::is_whitespace) {
        return Err(line.error("invalid_gantt_task_id"));
    }
    Ok(token.to_owned())
}

fn parse_start_spec(token: &str, date_format: &str) -> Option<StartSpec> {
    if let Some(ids) = parse_after(token) {
        return Some(StartSpec::After(ids));
    }
    parse_timestamp(token, date_format).map(StartSpec::Absolute)
}

fn parse_end_spec(token: &str, date_format: &str, milestone: bool) -> Option<EndSpec> {
    if let Some(dur) = parse_duration(token) {
        return Some(dur);
    }
    if let Some(ts) = parse_timestamp(token, date_format) {
        return Some(EndSpec::Absolute(ts));
    }
    if milestone && token == "0" {
        return Some(EndSpec::Zero);
    }
    None
}

fn parse_after(token: &str) -> Option<Vec<String>> {
    let lower = token.to_ascii_lowercase();
    if !lower.starts_with("after") {
        return None;
    }
    let tail = &token[5..];
    if !tail.starts_with(char::is_whitespace) {
        return None;
    }
    let ids: Vec<String> = tail.split_whitespace().map(str::to_owned).collect();
    (!ids.is_empty()).then_some(ids)
}

fn parse_duration(token: &str) -> Option<EndSpec> {
    let token = token.trim();
    if token.len() < 2 {
        return None;
    }
    let unit = token.as_bytes()[token.len() - 1].to_ascii_lowercase();
    let minutes_per_unit = match unit {
        b'd' => MINUTES_PER_DAY,
        b'w' => 7 * MINUTES_PER_DAY,
        b'h' => MINUTES_PER_HOUR,
        b'm' => 1,
        _ => return None,
    };
    let num_str = &token[..token.len() - 1];
    if num_str.starts_with(['-', '+']) {
        return None;
    }
    let value: f64 = num_str.parse().ok()?;
    let minutes = value * minutes_per_unit as f64;
    if !minutes.is_finite() || !(0.0..=MAX_DURATION_MINUTES as f64).contains(&minutes) {
        return None;
    }
    if matches!(unit, b'd' | b'w') && (value - value.round()).abs() < 1e-9 {
        let days = (value.round() as i64).checked_mul(minutes_per_unit / MINUTES_PER_DAY)?;
        Some(EndSpec::DurationDays(days))
    } else {
        Some(EndSpec::DurationMinutes(minutes.round() as i64))
    }
}

fn resolve_tasks(
    raw_tasks: Vec<RawTask>,
    excludes: &Excludes,
    inclusive_end_dates: bool,
) -> Result<Vec<GanttTask>, DiagramError> {
    let n = raw_tasks.len();
    let mut id_to_index: HashMap<String, usize> = HashMap::new();
    for (idx, task) in raw_tasks.iter().enumerate() {
        if let Some(id) = &task.id {
            id_to_index.insert(id.clone(), idx);
        }
    }

    // 校验依赖 ID 存在性并构建依赖列表。
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); n];
    for (idx, task) in raw_tasks.iter().enumerate() {
        match &task.start {
            StartSpec::Absolute(_) => {}
            StartSpec::After(ids) => {
                for dep_id in ids {
                    let Some(&dep_idx) = id_to_index.get(dep_id) else {
                        return Err(syntax(
                            task.source_range.clone(),
                            "unknown_gantt_dependency",
                        ));
                    };
                    deps[idx].push(dep_idx);
                }
            }
            StartSpec::ChainPrevious => {
                if idx == 0 {
                    return Err(syntax(task.source_range.clone(), "missing_gantt_start"));
                }
                deps[idx].push(idx - 1);
            }
        }
    }

    let mut dependents = vec![Vec::new(); n];
    let mut pending = vec![0; n];
    let mut ready = VecDeque::new();
    for (idx, dependencies) in deps.iter().enumerate() {
        pending[idx] = dependencies.len();
        if dependencies.is_empty() {
            ready.push_back(idx);
        }
        for &dep in dependencies {
            dependents[dep].push(idx);
        }
    }

    let mut resolved: Vec<Option<(i64, i64)>> = vec![None; n];
    while let Some(idx) = ready.pop_front() {
        let task = &raw_tasks[idx];
        let start = match task.start {
            StartSpec::Absolute(ts) => ts,
            StartSpec::After(_) | StartSpec::ChainPrevious => deps[idx]
                .iter()
                .map(|&dep| resolved[dep].expect("dependency resolved before task").1)
                .max()
                .expect("relative start has a dependency"),
        };
        let end = match task.end {
            EndSpec::Zero => Some(start),
            EndSpec::Absolute(ts) if inclusive_end_dates && ts.rem_euclid(MINUTES_PER_DAY) == 0 => {
                ts.checked_add(MINUTES_PER_DAY)
            }
            EndSpec::Absolute(ts) => Some(ts),
            EndSpec::DurationDays(days) => excludes.add_working_days(start, days),
            EndSpec::DurationMinutes(mins) => start.checked_add(mins),
        }
        .ok_or_else(|| syntax(task.source_range.clone(), "invalid_gantt_end_date"))?;
        if end < start {
            return Err(syntax(task.source_range.clone(), "gantt_end_before_start"));
        }
        resolved[idx] = Some((start, end));
        for &dependent in &dependents[idx] {
            pending[dependent] -= 1;
            if pending[dependent] == 0 {
                ready.push_back(dependent);
            }
        }
    }
    if let Some(idx) = resolved.iter().position(Option::is_none) {
        return Err(syntax(
            raw_tasks[idx].source_range.clone(),
            "cyclic_gantt_dependency",
        ));
    }

    Ok(raw_tasks
        .into_iter()
        .zip(resolved)
        .map(|(task, pair)| {
            let (start_minute, end_minute) = pair.unwrap();
            GanttTask {
                id: task.id,
                label: task.label,
                section_index: task.section_index,
                status: task.status,
                start_minute,
                end_minute,
                source_range: task.source_range,
            }
        })
        .collect())
}

fn parse_excludes(
    text: &str,
    date_format: &str,
    excludes: &mut Excludes,
    exclude_weekends: &mut bool,
) {
    for raw_item in text.split([',', ' ']) {
        let item = raw_item.trim();
        if item.is_empty() {
            continue;
        }
        match item.to_ascii_lowercase().as_str() {
            "weekends" => {
                *exclude_weekends = true;
            }
            "sunday" => {
                excludes.weekdays.insert(0);
            }
            "monday" => {
                excludes.weekdays.insert(1);
            }
            "tuesday" => {
                excludes.weekdays.insert(2);
            }
            "wednesday" => {
                excludes.weekdays.insert(3);
            }
            "thursday" => {
                excludes.weekdays.insert(4);
            }
            "friday" => {
                excludes.weekdays.insert(5);
            }
            "saturday" => {
                excludes.weekdays.insert(6);
            }
            _ => {
                if let Some(ts) = parse_timestamp(item, date_format) {
                    excludes.dates.insert(ts.div_euclid(MINUTES_PER_DAY));
                }
            }
        }
    }
}

fn find_task_colon(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    for (idx, ch) in text.char_indices() {
        if ch == ':' {
            let is_clock = idx > 0
                && idx + 1 < bytes.len()
                && bytes[idx - 1].is_ascii_digit()
                && bytes[idx + 1].is_ascii_digit();
            if !is_clock {
                return Some(idx);
            }
        }
    }
    None
}

/// 解析常见 Mermaid `dateFormat` 时间戳（`YYYY-MM-DD`、`YYYY/MM/DD`、`YYYY-MM-DD HH:mm`、`HH:mm` 等）。
pub(crate) fn parse_timestamp(token: &str, date_format: &str) -> Option<i64> {
    let token = token.trim();
    let fmt = date_format.trim();

    if fmt == "HH:mm" {
        return parse_hh_mm(token);
    }

    if fmt == "YYYY-MM-DD HH:mm" || fmt == "YYYY/MM/DD HH:mm" || fmt == "YYYY-MM-DDTHH:mm" {
        if let Some((date_part, time_part)) = token.split_once([' ', 'T']) {
            let day = parse_date_part(date_part, fmt)?;
            let mins = parse_hh_mm(time_part.trim())?;
            return day.checked_mul(MINUTES_PER_DAY)?.checked_add(mins);
        }
        // 也允许仅提供日期部分（视为当日 00:00）。
        let day = parse_date_part(token, fmt)?;
        return day.checked_mul(MINUTES_PER_DAY);
    }

    if let Some((date_part, time_part)) = token.split_once([' ', 'T']) {
        let day = parse_date_part(date_part, fmt)?;
        let mins = parse_hh_mm(time_part.trim())?;
        return day.checked_mul(MINUTES_PER_DAY)?.checked_add(mins);
    }

    let day = parse_date_part(token, fmt)?;
    day.checked_mul(MINUTES_PER_DAY)
}

fn parse_date_part(token: &str, date_format: &str) -> Option<i64> {
    let sep = if date_format.contains('/') {
        '/'
    } else if date_format.contains('.') {
        '.'
    } else {
        '-'
    };
    let parts: Vec<&str> = token.split(sep).collect();
    if parts.len() != 3 {
        return None;
    }
    let (year, month, day) = if date_format.starts_with("DD") {
        (
            parts[2].parse::<i64>().ok()?,
            parts[1].parse::<u32>().ok()?,
            parts[0].parse::<u32>().ok()?,
        )
    } else if date_format.starts_with("MM") {
        (
            parts[2].parse::<i64>().ok()?,
            parts[0].parse::<u32>().ok()?,
            parts[1].parse::<u32>().ok()?,
        )
    } else {
        // 默认 YYYY-MM-DD / YYYY/MM/DD
        if parts[0].len() != 4 {
            return None;
        }
        (
            parts[0].parse::<i64>().ok()?,
            parts[1].parse::<u32>().ok()?,
            parts[2].parse::<u32>().ok()?,
        )
    };
    if !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || day == 0
        || day > days_in_month(year, month)
    {
        return None;
    }
    Some(days_from_civil(year, month, day))
}

fn parse_hh_mm(token: &str) -> Option<i64> {
    let (h_str, m_str) = token.split_once(':')?;
    let h: i64 = h_str.parse().ok()?;
    let m: i64 = m_str.parse().ok()?;
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    Some(h * MINUTES_PER_HOUR + m)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Howard Hinnant 的公历转天数算法（相对 Unix 纪元 1970-01-01）。
pub(crate) fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Howard Hinnant 的天数转公历算法（相对 Unix 纪元 1970-01-01）。
pub(crate) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (y + i64::from(m <= 2), m as u32, d as u32)
}

/// 0 = Sunday, 1 = Monday, ..., 6 = Saturday（1970-01-01 为周四 = 4）。
pub(crate) fn weekday_from_days(days: i64) -> u8 {
    (days + 4).rem_euclid(7) as u8
}

/// 按可选 `axisFormat`（或自动格式）格式化时间轴刻度文本。
pub(crate) fn format_tick(
    minute: i64,
    axis_format: Option<&str>,
    is_time_only: bool,
    span_minutes: i64,
) -> String {
    let day = minute.div_euclid(MINUTES_PER_DAY);
    let tod = minute.rem_euclid(MINUTES_PER_DAY);
    let hour = tod / MINUTES_PER_HOUR;
    let min = tod % MINUTES_PER_HOUR;
    let (year, month, dom) = civil_from_days(day);

    if let Some(fmt) = axis_format {
        let mut out = String::with_capacity(fmt.len() + 8);
        let mut chars = fmt.chars();
        while let Some(ch) = chars.next() {
            if ch == '%'
                && let Some(spec) = chars.next()
            {
                match spec {
                    'Y' => out.push_str(&format!("{year:04}")),
                    'y' => out.push_str(&format!("{:02}", year.rem_euclid(100))),
                    'm' => out.push_str(&format!("{month:02}")),
                    'd' => out.push_str(&format!("{dom:02}")),
                    'e' => out.push_str(&format!("{dom}")),
                    'H' => out.push_str(&format!("{hour:02}")),
                    'M' => out.push_str(&format!("{min:02}")),
                    'b' => out.push_str(short_month(month)),
                    '%' => out.push('%'),
                    other => {
                        out.push('%');
                        out.push(other);
                    }
                }
                continue;
            }
            out.push(ch);
        }
        return out;
    }

    if is_time_only {
        format!("{hour:02}:{min:02}")
    } else if span_minutes <= 2 * MINUTES_PER_DAY {
        format!("{month:02}-{dom:02} {hour:02}:{min:02}")
    } else if span_minutes >= 180 * MINUTES_PER_DAY {
        format!("{year:04}-{month:02}")
    } else {
        format!("{month:02}-{dom:02}")
    }
}

fn short_month(month: u32) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn civil_date_round_trip_matches_known_dates() {
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(weekday_from_days(0), 4); // Thursday
        assert_eq!(days_from_civil(2024, 2, 29), 19782);
        assert_eq!(civil_from_days(19782), (2024, 2, 29));
        for y in [1900, 1999, 2000, 2024, 2026, 2100] {
            for m in 1..=12 {
                let d = days_in_month(y, m);
                let z = days_from_civil(y, m, d);
                assert_eq!(civil_from_days(z), (y, m, d));
            }
        }
    }
}
