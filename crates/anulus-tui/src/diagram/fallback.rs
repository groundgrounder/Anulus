//! Frameless ASCII/Unicode structured fallback renderer for Mermaid diagrams.
//!
//! Strictly avoids all 4-sided box-drawing characters (`│┌┐└┘├┤┬┴┼`).

use anulus_diagram::{Diagram, EdgeLine, SequenceRow, Tree, parse_diagram_at};

const MAX_FALLBACK_LINES: usize = 40;

/// Produce structured frameless lines from Mermaid source, or `None` on parse error.
pub fn render_ascii_diagram(source: &str) -> Option<Vec<String>> {
    let diagram = parse_diagram_at(source, 0).ok()?;
    let mut lines = Vec::new();
    match diagram {
        Diagram::Graph(graph) => {
            if let Some(title) = &graph.title {
                lines.push(format!("▍ {title}"));
            }
            if !graph.edges.is_empty() {
                for edge in &graph.edges {
                    let from = graph
                        .nodes
                        .get(edge.from)
                        .map(|n| clean_label(&n.label, &n.id))
                        .unwrap_or_else(|| "?".into());
                    let to = graph
                        .nodes
                        .get(edge.to)
                        .map(|n| clean_label(&n.label, &n.id))
                        .unwrap_or_else(|| "?".into());
                    let arrow = match edge.connector.line {
                        EdgeLine::Dotted => "-->",
                        EdgeLine::Solid | EdgeLine::Thick => "──>",
                    };
                    if let Some(lbl) = edge.label.as_deref().filter(|s| !s.trim().is_empty()) {
                        lines.push(format!("▍ {from} {arrow} [{lbl}] {arrow} {to}"));
                    } else {
                        lines.push(format!("▍ {from} {arrow} {to}"));
                    }
                    if lines.len() >= MAX_FALLBACK_LINES {
                        break;
                    }
                }
            } else {
                for node in &graph.nodes {
                    lines.push(format!("▸ {}", clean_label(&node.label, &node.id)));
                    if lines.len() >= MAX_FALLBACK_LINES {
                        break;
                    }
                }
            }
        }
        Diagram::Sequence(seq) => {
            if let Some(title) = &seq.title {
                lines.push(format!("▍ {}", title.text));
            }
            if !seq.participants.is_empty() {
                let names: Vec<String> = seq
                    .participants
                    .iter()
                    .map(|p| clean_label(&p.display, &p.id))
                    .collect();
                lines.push(format!("▸ {}", names.join(" · ")));
            }
            for row in &seq.rows {
                match row {
                    SequenceRow::Message(msg) => {
                        let from = seq
                            .participants
                            .get(msg.from)
                            .map(|p| clean_label(&p.display, &p.id))
                            .unwrap_or_else(|| "?".into());
                        let to = seq
                            .participants
                            .get(msg.to)
                            .map(|p| clean_label(&p.display, &p.id))
                            .unwrap_or_else(|| "?".into());
                        let arrow = match msg.line {
                            EdgeLine::Dotted => "-->",
                            _ => "──>",
                        };
                        let label = msg.text.text.trim();
                        if label.is_empty() {
                            lines.push(format!("▍ {from} {arrow} {to}"));
                        } else {
                            lines.push(format!("▍ {from} {arrow} {to}: {label}"));
                        }
                    }
                    SequenceRow::Note(note) => {
                        lines.push(format!("  · {}", note.text.text.trim()));
                    }
                    SequenceRow::FragmentStart { kind, label, .. } => {
                        let text = label.text.trim();
                        if text.is_empty() {
                            lines.push(format!("▸ {}", kind.word()));
                        } else {
                            lines.push(format!("▸ {} {}", kind.word(), text));
                        }
                    }
                    SequenceRow::FragmentDivider { label, .. } => {
                        lines.push(format!("  ─ {}", label.text.trim()));
                    }
                    SequenceRow::FragmentEnd { .. }
                    | SequenceRow::Activate { .. }
                    | SequenceRow::Deactivate { .. } => {}
                }
                if lines.len() >= MAX_FALLBACK_LINES {
                    break;
                }
            }
        }
        Diagram::Tree(tree) => {
            if let Some(title) = &tree.title {
                lines.push(format!("▍ {title}"));
            }
            render_tree_node(&tree, tree.root, 0, &mut lines);
        }
        Diagram::State(st) => {
            if let Some(title) = &st.title {
                lines.push(format!("▍ {title}"));
            }
            for tr in st.root.transitions.iter().take(MAX_FALLBACK_LINES) {
                let from = st
                    .root
                    .nodes
                    .get(tr.from)
                    .map(|n| clean_label(&n.label, &n.id))
                    .unwrap_or_else(|| "?".into());
                let to = st
                    .root
                    .nodes
                    .get(tr.to)
                    .map(|n| clean_label(&n.label, &n.id))
                    .unwrap_or_else(|| "?".into());
                if let Some(lbl) = tr.label.as_deref().filter(|s| !s.trim().is_empty()) {
                    lines.push(format!("▍ {from} ──> {to}: {lbl}"));
                } else {
                    lines.push(format!("▍ {from} ──> {to}"));
                }
            }
        }
        Diagram::Pie(pie) => {
            if let Some(title) = &pie.title {
                lines.push(format!("▍ {title}"));
            }
            for slice in pie.slices.iter().take(MAX_FALLBACK_LINES) {
                lines.push(format!("▸ {}: {}", slice.label, slice.value));
            }
        }
        Diagram::Timeline(tl) => {
            if let Some(title) = &tl.title {
                lines.push(format!("▍ {title}"));
            }
            for section in &tl.sections {
                if let Some(name) = &section.title {
                    lines.push(format!("▸ {name}"));
                }
                for period in &section.periods {
                    lines.push(format!("  · {}", period.label));
                    for ev in &period.events {
                        lines.push(format!("    ──> {}", ev.text));
                    }
                    if lines.len() >= MAX_FALLBACK_LINES {
                        break;
                    }
                }
            }
        }
        Diagram::Gantt(gantt) => {
            if let Some(title) = &gantt.title {
                lines.push(format!("▍ {title}"));
            }
            for task in gantt.tasks.iter().take(MAX_FALLBACK_LINES) {
                lines.push(format!("  ──> {}", task.label));
            }
        }
        other => {
            let label = diagram_kind_name(&other);
            lines.push(format!("▍ {label}"));
            for raw in source
                .lines()
                .skip(1)
                .take(MAX_FALLBACK_LINES.saturating_sub(2))
            {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    lines.push(format!("  ▸ {trimmed}"));
                }
            }
        }
    }
    if lines.is_empty() {
        return None;
    }
    Some(lines)
}

fn render_tree_node(tree: &Tree, idx: usize, depth: usize, lines: &mut Vec<String>) {
    if lines.len() >= MAX_FALLBACK_LINES || depth > 12 {
        return;
    }
    let Some(node) = tree.nodes.get(idx) else {
        return;
    };
    let indent = "  ".repeat(depth);
    let label = clean_label(&node.label, &node.id);
    if let Some(prefix) = node.prefix.as_deref().filter(|s| !s.is_empty()) {
        lines.push(format!("{indent}▸ {prefix} {label}"));
    } else {
        lines.push(format!("{indent}▸ {label}"));
    }
    for &child in &node.children {
        render_tree_node(tree, child, depth + 1, lines);
    }
}

fn clean_label(label: &str, fallback: &str) -> String {
    let cleaned = label
        .replace("<br/>", " ")
        .replace("<br>", " ")
        .replace('\n', " ");
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

const fn diagram_kind_name(diagram: &Diagram) -> &'static str {
    match diagram {
        Diagram::Tree(_) => "tree",
        Diagram::Graph(_) => "flowchart",
        Diagram::Sequence(_) => "sequence",
        Diagram::State(_) => "state",
        Diagram::Class(_) => "class",
        Diagram::Er(_) => "er",
        Diagram::Pie(_) => "pie",
        Diagram::Timeline(_) => "timeline",
        Diagram::Quadrant(_) => "quadrant",
        Diagram::Gantt(_) => "gantt",
        Diagram::GitGraph(_) => "gitGraph",
        Diagram::XyChart(_) => "xyChart",
        Diagram::Journey(_) => "journey",
        Diagram::Kanban(_) => "kanban",
        Diagram::Radar(_) => "radar",
        Diagram::Sankey(_) => "sankey",
        Diagram::Treemap(_) => "treemap",
        Diagram::Packet(_) => "packet",
        Diagram::Block(_) => "block",
        Diagram::Requirement(_) => "requirement",
        Diagram::Architecture(_) => "architecture",
        Diagram::C4(_) => "c4",
    }
}
