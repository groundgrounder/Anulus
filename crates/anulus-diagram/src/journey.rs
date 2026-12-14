//! Mermaid `journey`（用户旅程图）抽象语法树与解析器。

use crate::DiagramError;
use crate::parser::syntax;
use crate::uml_parser::{Line, is_acc_directive, lines, statement, strip_keyword, subslice_offset};
use std::ops::Range;

#[derive(Clone, Debug, PartialEq)]
pub struct JourneyTask {
    pub name: String,
    pub score: f64,
    pub actors: Vec<String>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JourneySection {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub tasks: Vec<JourneyTask>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct JourneyDiagram {
    pub title: Option<String>,
    pub title_range: Option<Range<usize>>,
    pub sections: Vec<JourneySection>,
    /// 按首次出现顺序去重后的全部参与者名称。
    pub actors: Vec<String>,
    pub source_range: Range<usize>,
}

impl JourneyDiagram {
    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        self.source_range = map(self.source_range.clone());
        self.title_range = self.title_range.take().map(map);
        for section in &mut self.sections {
            section.source_range = map(section.source_range.clone());
            section.title_range = section.title_range.take().map(map);
            for task in &mut section.tasks {
                task.source_range = map(task.source_range.clone());
            }
        }
    }
}

pub(crate) fn is_journey_diagram(source: &str) -> bool {
    crate::infer_diagram_header(source) == Some("journey")
}

pub(crate) fn parse(source: &str) -> Result<JourneyDiagram, DiagramError> {
    let mut directive = false;
    let mut header_range: Option<Range<usize>> = None;
    let mut title: Option<String> = None;
    let mut title_range: Option<Range<usize>> = None;
    let mut sections: Vec<JourneySection> = Vec::new();
    let mut actors: Vec<String> = Vec::new();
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
            let Some(rest) = strip_keyword(line.text, "journey") else {
                return Err(line.error("expected_journey_header"));
            };
            if !rest.trim().is_empty() {
                return Err(line.error("invalid_journey_header"));
            }
            header_range = Some(line.range());
            continue;
        }

        if is_acc_directive(line.text, &mut in_acc_descr) {
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "title") {
            let raw_t = rest.trim();
            if raw_t.is_empty() {
                return Err(line.error("empty_journey_title"));
            }
            title = Some(raw_t.to_owned());
            let offset = subslice_offset(source, raw_t);
            title_range = Some(offset..offset + raw_t.len());
            continue;
        }

        if let Some(rest) = strip_keyword(line.text, "section") {
            let raw_s = rest.trim();
            if raw_s.is_empty() {
                return Err(line.error("empty_journey_section"));
            }
            let offset = subslice_offset(source, raw_s);
            sections.push(JourneySection {
                title: Some(raw_s.to_owned()),
                title_range: Some(offset..offset + raw_s.len()),
                tasks: Vec::new(),
                source_range: line.range(),
            });
            continue;
        }

        let task = parse_task(line)?;
        for actor in &task.actors {
            if !actors.contains(actor) {
                actors.push(actor.clone());
            }
        }
        if sections.is_empty() {
            sections.push(JourneySection {
                title: None,
                title_range: None,
                tasks: Vec::new(),
                source_range: task.source_range.clone(),
            });
        }
        let sec = sections.last_mut().unwrap();
        sec.source_range.end = sec.source_range.end.max(task.source_range.end);
        sec.tasks.push(task);
    }

    let Some(header_range) = header_range else {
        return Err(syntax(0..0, "missing_journey_header"));
    };

    sections.retain(|s| !s.tasks.is_empty());
    let total_tasks: usize = sections.iter().map(|s| s.tasks.len()).sum();
    if total_tasks == 0 {
        return Err(syntax(header_range, "empty_journey"));
    }

    let end = sections
        .last()
        .map_or(header_range.end, |s| s.source_range.end);

    Ok(JourneyDiagram {
        title,
        title_range,
        sections,
        actors,
        source_range: header_range.start..end,
    })
}

fn parse_task(line: Line<'_>) -> Result<JourneyTask, DiagramError> {
    let parts: Vec<&str> = line.text.split(':').collect();
    if parts.len() < 2 {
        return Err(line.error("missing_journey_score"));
    }

    let (name, score_str, actors_str) = if parts.len() == 2 {
        (parts[0].trim().to_owned(), parts[1].trim(), "")
    } else {
        // 优先匹配 `<任务名>: <评分>: <参与者列表>`；若倒数第二段非数值，尝试 `<含冒号任务名>: <评分>`
        let cand_score = parts[parts.len() - 2].trim();
        if cand_score
            .parse::<f64>()
            .is_ok_and(|v| (0.0..=5.0).contains(&v))
        {
            let name = parts[..parts.len() - 2].join(":").trim().to_owned();
            (name, cand_score, parts[parts.len() - 1].trim())
        } else {
            let last_score = parts[parts.len() - 1].trim();
            if last_score.parse::<f64>().is_ok() {
                let name = parts[..parts.len() - 1].join(":").trim().to_owned();
                (name, last_score, "")
            } else {
                return Err(line.error("invalid_journey_score"));
            }
        }
    };

    if name.is_empty() {
        return Err(line.error("empty_journey_task_name"));
    }
    if score_str.is_empty() {
        return Err(line.error("missing_journey_score"));
    }
    let score: f64 = score_str
        .parse()
        .map_err(|_| line.error("invalid_journey_score"))?;
    if !score.is_finite() || !(0.0..=5.0).contains(&score) {
        return Err(line.error("journey_score_out_of_range"));
    }

    let mut task_actors = Vec::new();
    if !actors_str.is_empty() {
        for raw_actor in actors_str.split([',', '，']) {
            let a = raw_actor.trim();
            if !a.is_empty() && !task_actors.iter().any(|existing| existing == a) {
                task_actors.push(a.to_owned());
            }
        }
    }

    Ok(JourneyTask {
        name,
        score,
        actors: task_actors,
        source_range: line.range(),
    })
}
