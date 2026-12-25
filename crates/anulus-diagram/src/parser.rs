use crate::graph::{Diagram, EdgeLine, Marker, Shape};
use crate::syntax::{
    TREE_STATEMENTS, connector_start, is_id_char, scan_shape_body, skip_space, split_style_items,
    starts_word, unquote,
};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DiagramError {
    Unsupported { diagram_type: String },
    UnsupportedConstruct { range: Range<usize>, kind: String },
    NotATree { multi_parent: Vec<String> },
    Syntax { range: Range<usize>, kind: String },
    MissingBlock { requested: usize },
    Engine { kind: String },
}

impl fmt::Display for DiagramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsupported { diagram_type } => write!(f, "Unsupported: {diagram_type}"),
            Self::UnsupportedConstruct { range, kind } => {
                write!(f, "Unsupported ({}..{}): {kind}", range.start, range.end)
            }
            Self::NotATree { multi_parent } => write!(f, "NotATree: multi_parent={multi_parent:?}"),
            Self::Syntax { range, kind } => {
                write!(f, "Syntax ({}..{}): {kind}", range.start, range.end)
            }
            Self::MissingBlock { requested } => write!(f, "MissingBlock: requested={requested}"),
            Self::Engine { kind } => write!(f, "Engine: {kind}"),
        }
    }
}

impl std::error::Error for DiagramError {}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassStyle {
    pub stroke: Option<String>,
    pub fill: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    pub id: String,
    pub label: String,
    /// 入边标签，在节点标题前以弱化文字显示。
    pub prefix: Option<String>,
    /// 完整节点定义的 UTF-8 字节范围；只有引用时使用首次引用。
    pub source_range: Range<usize>,
    pub class: Option<String>,
    pub children: Vec<usize>,
}

#[derive(Clone, Debug)]
pub struct Tree {
    pub title: Option<String>,
    pub nodes: Vec<Node>,
    pub root: usize,
    pub class_defs: HashMap<String, ClassStyle>,
    pub inline_styles: HashMap<String, ClassStyle>,
}

impl Tree {
    pub fn root_style(&self) -> Option<&ClassStyle> {
        let root = &self.nodes[self.root];
        self.inline_styles.get(&root.id).or_else(|| {
            root.class
                .as_ref()
                .and_then(|class| self.class_defs.get(class))
        })
    }
}

#[derive(Clone, Debug)]
pub struct MermaidBlock<'a> {
    pub fence_range: Range<usize>,
    /// 图表正文；引用块和列表容器中的围栏会去掉每行的容器前缀。
    pub source: Cow<'a, str>,
    /// 正文在原文中的绝对范围；容器内的正文不是连续切片，节点范围见 [`MermaidBlock::parse`]。
    pub source_range: Range<usize>,
    /// 围栏位于引用块、列表等容器内，`source` 已去掉容器前缀。
    pub container: bool,
    closed: bool,
    projection: Projection,
}

/// 把去掉容器前缀后的正文偏移映射回原文的绝对 UTF-8 偏移。
#[derive(Clone, Debug, Default)]
struct Projection {
    /// (正文起点, 原文起点, 原文中可一一对应的字节数)
    segments: Vec<(usize, usize, usize)>,
    length: usize,
    end: usize,
}

impl Projection {
    fn map(&self, offset: usize) -> usize {
        if offset >= self.length {
            return self.end;
        }
        let index = self
            .segments
            .partition_point(|(start, _, _)| *start <= offset)
            .saturating_sub(1);
        let (start, raw, length) = self.segments[index];
        raw + (offset - start).min(length)
    }

    fn map_range(&self, range: Range<usize>) -> Range<usize> {
        let start = self.map(range.start);
        if range.is_empty() {
            return start..start;
        }
        // 半开范围的末端属于前一段；下一段可能越过容器前缀或被归一化的 CR。
        let index = self
            .segments
            .partition_point(|(at, _, _)| *at < range.end)
            .saturating_sub(1);
        let (at, raw, length) = self.segments[index];
        start..raw + (range.end - at).min(length)
    }
}

impl MermaidBlock<'_> {
    /// 解析图表，返回的节点范围指向整篇原文。
    pub fn parse(&self) -> Result<Tree, DiagramError> {
        let map = |range| self.projection.map_range(range);
        match parse_relative(&self.source) {
            Ok(mut tree) => {
                tree.map_ranges(map);
                Ok(tree)
            }
            Err(error) => Err(error.map_ranges(map)),
        }
    }

    /// 解析一般 Mermaid 图，返回的节点、边范围指向整篇原文。
    pub fn parse_diagram(&self) -> Result<Diagram, DiagramError> {
        if !self.closed {
            return Err(syntax(self.fence_range.clone(), "fence_unclosed"));
        }
        let map = |range| self.projection.map_range(range);
        match parse_diagram_relative(&self.source) {
            Ok(mut diagram) => {
                diagram.map_ranges(map);
                Ok(diagram)
            }
            Err(error) => Err(error.map_ranges(map)),
        }
    }
}

struct FenceBuilder {
    fence_start: usize,
    body_start: usize,
    body: String,
    segments: Vec<(usize, usize, usize)>,
    last_text_end: usize,
    container: bool,
}

fn line_start(text: &str, offset: usize) -> usize {
    text[..offset].rfind('\n').map_or(0, |index| index + 1)
}

fn line_end(text: &str, offset: usize) -> usize {
    text[offset..]
        .find('\n')
        .map_or(text.len(), |index| offset + index + 1)
}

/// 识别全部围栏；保留完整围栏范围，供原生文本布局直接映射。
/// 围栏可位于引用块、Obsidian callout 或列表项内，正文按 CommonMark 去掉容器前缀。
pub fn mermaid_blocks(markdown: &str) -> Vec<MermaidBlock<'_>> {
    let mut blocks = Vec::new();
    let mut depth = 0usize;
    let mut fence: Option<FenceBuilder> = None;
    for (event, range) in Parser::new_ext(markdown, Options::empty()).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(info))) => {
                if info.split_whitespace().next() == Some("mermaid") {
                    let body_start = line_end(markdown, range.start);
                    fence = Some(FenceBuilder {
                        fence_start: line_start(markdown, range.start),
                        body_start,
                        body: String::new(),
                        segments: Vec::new(),
                        last_text_end: body_start,
                        container: depth > 0,
                    });
                }
                depth += 1;
            }
            Event::End(TagEnd::CodeBlock) => {
                depth = depth.saturating_sub(1);
                if let Some(builder) = fence.take() {
                    // 关闭围栏之后还有内容；未闭合的围栏 End 就落在正文末尾。
                    let closed = range.end > builder.last_text_end;
                    let fence_end = if closed {
                        line_end(markdown, range.end)
                    } else {
                        markdown.len()
                    };
                    let source_range = builder.body_start..builder.last_text_end;
                    let length = builder.body.len();
                    let source = match markdown.get(source_range.clone()) {
                        Some(raw) if raw == builder.body => Cow::Borrowed(raw),
                        _ => Cow::Owned(builder.body),
                    };
                    blocks.push(MermaidBlock {
                        fence_range: builder.fence_start..fence_end,
                        source,
                        source_range,
                        container: builder.container,
                        closed,
                        projection: Projection {
                            segments: builder.segments,
                            length,
                            end: builder.last_text_end,
                        },
                    });
                }
            }
            Event::Text(text) if fence.is_some() => {
                let builder = fence.as_mut().unwrap();
                let raw = &markdown[range.clone()];
                if raw != text.as_ref() && raw.replace("\r\n", "\n") == text.as_ref() {
                    // CommonMark 将 CRLF 变为 LF，不能把归一化后的偏移直接加到原文。
                    let mut raw_at = range.start;
                    for (at, ch) in text.char_indices() {
                        builder
                            .segments
                            .push((builder.body.len() + at, raw_at, ch.len_utf8()));
                        raw_at += if ch == '\n' && markdown[raw_at..].starts_with("\r\n") {
                            2
                        } else {
                            ch.len_utf8()
                        };
                    }
                } else {
                    builder
                        .segments
                        .push((builder.body.len(), range.start, range.len()));
                }
                builder.body.push_str(&text);
                builder.last_text_end = range.end;
            }
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    blocks
}

pub fn mermaid_block(markdown: &str, requested: usize) -> Result<MermaidBlock<'_>, DiagramError> {
    mermaid_blocks(markdown)
        .into_iter()
        .nth(requested.wrapping_sub(1))
        .ok_or(DiagramError::MissingBlock { requested })
}

pub fn parse(source: &str) -> Result<Tree, DiagramError> {
    parse_relative(source)
}

/// 解析相对 `offset` 的图表源码；返回的节点与错误范围都加上 `offset`。
pub fn parse_at(source: &str, offset: usize) -> Result<Tree, DiagramError> {
    let shift = |range: Range<usize>| range.start + offset..range.end + offset;
    match parse_relative(source) {
        Ok(mut tree) => {
            tree.map_ranges(shift);
            Ok(tree)
        }
        Err(error) => Err(error.map_ranges(shift)),
    }
}

/// 解析一般 flowchart；普通树继续返回原 Tree 类型和原布局路径。
pub fn parse_diagram(source: &str) -> Result<Diagram, DiagramError> {
    parse_diagram_relative(source)
}

/// 解析相对 `offset` 的图表源码；所有节点、边与错误范围都加上 `offset`。
pub fn parse_diagram_at(source: &str, offset: usize) -> Result<Diagram, DiagramError> {
    let shift = |range: Range<usize>| range.start + offset..range.end + offset;
    match parse_diagram_relative(source) {
        Ok(mut diagram) => {
            diagram.map_ranges(shift);
            Ok(diagram)
        }
        Err(error) => Err(error.map_ranges(shift)),
    }
}

/// 跳过单行 `%%` 注释与跨行 `%%{...}%%` 指令后的图头词。
///
/// 返回值是第一条有效语句的首个空白分隔词，例如 `flowchart`、
/// `sequenceDiagram` 或 `stateDiagram-v2`；全篇只有注释或指令时为 `None`。
pub fn infer_diagram_header(source: &str) -> Option<&str> {
    let mut rest = match crate::frontmatter::strip_frontmatter(source) {
        Ok(fm) => fm.body,
        Err(_) => return None,
    };
    loop {
        rest = rest.trim_start_matches(|ch: char| ch.is_whitespace() || ch == ';');
        if rest.is_empty() {
            return None;
        }
        if let Some(directive) = rest.strip_prefix("%%{") {
            let end = directive.find("}%%")?;
            rest = &directive[end + 3..];
            continue;
        }
        if let Some(comment) = rest.strip_prefix("%%") {
            let end = comment.find('\n')?;
            rest = &comment[end + 1..];
            continue;
        }
        let end = rest
            .find(|ch: char| ch.is_whitespace() || ch == ';')
            .unwrap_or(rest.len());
        return Some(&rest[..end]);
    }
}

fn parse_diagram_relative(source: &str) -> Result<Diagram, DiagramError> {
    let fm = crate::frontmatter::strip_frontmatter(source)?;
    let offset = fm.body_offset;
    let shift = |range: Range<usize>| range.start + offset..range.end + offset;
    let parsed = parse_diagram_body(fm.body);
    let mut diagram = match parsed {
        Ok(mut diagram) => {
            if offset > 0 {
                diagram.map_ranges(shift);
            }
            diagram
        }
        Err(error) => {
            return Err(if offset > 0 {
                error.map_ranges(shift)
            } else {
                error
            });
        }
    };
    if let Some(title) = fm.title {
        apply_frontmatter_title(&mut diagram, title, fm.title_range);
    }
    Ok(diagram)
}

fn apply_frontmatter_title(
    diagram: &mut Diagram,
    title: String,
    title_range: Option<Range<usize>>,
) {
    match diagram {
        Diagram::Tree(d) => {
            if d.title.is_none() {
                d.title = Some(title);
            }
        }
        Diagram::Graph(d) => {
            if d.title.is_none() {
                d.title = Some(title);
            }
        }
        Diagram::Sequence(d) => {
            if d.title.is_none() {
                d.title = Some(crate::SequenceText {
                    text: title,
                    range: title_range.unwrap_or(0..0),
                });
            }
        }
        Diagram::State(d) => {
            if d.title.is_none() {
                d.title = Some(title);
            }
        }
        Diagram::Class(d) => {
            if d.title.is_none() {
                d.title = Some(title);
            }
        }
        Diagram::Er(d) => {
            if d.title.is_none() {
                d.title = Some(title);
            }
        }
        Diagram::Pie(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Timeline(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Quadrant(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Gantt(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::GitGraph(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::XyChart(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Journey(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Kanban(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Radar(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Sankey(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Treemap(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Packet(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Block(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Requirement(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::Architecture(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
        Diagram::C4(d) => {
            if d.title.is_none() {
                d.title = Some(title);
                d.title_range = title_range;
            }
        }
    }
}

fn parse_diagram_body(source: &str) -> Result<Diagram, DiagramError> {
    let first = crate::syntax::first_statement(source, TREE_STATEMENTS)
        .map(|(_, statement)| statement)
        .unwrap_or("");
    if crate::class_parser::is_class_diagram(source) {
        return crate::class_parser::parse(source).map(Diagram::Class);
    }
    if crate::er_parser::is_er_diagram(source) {
        return crate::er_parser::parse(source).map(Diagram::Er);
    }
    if crate::state_parser::is_state_diagram(source) {
        return crate::state_parser::parse(source).map(Diagram::State);
    }
    if crate::pie::is_pie_diagram(source) {
        return crate::pie::parse(source).map(Diagram::Pie);
    }
    if crate::timeline::is_timeline_diagram(source) {
        return crate::timeline::parse(source).map(Diagram::Timeline);
    }
    if crate::quadrant::is_quadrant_diagram(source) {
        return crate::quadrant::parse(source).map(Diagram::Quadrant);
    }
    if crate::gantt::is_gantt_diagram(source) {
        return crate::gantt::parse(source).map(Diagram::Gantt);
    }
    if crate::git_graph::is_git_graph_diagram(source) {
        return crate::git_graph::parse(source).map(Diagram::GitGraph);
    }
    if crate::xy_chart::is_xy_chart_diagram(source) {
        return crate::xy_chart::parse(source).map(Diagram::XyChart);
    }
    if crate::journey::is_journey_diagram(source) {
        return crate::journey::parse(source).map(Diagram::Journey);
    }
    if crate::kanban::is_kanban_diagram(source) {
        return crate::kanban::parse(source).map(Diagram::Kanban);
    }
    if crate::radar::is_radar_diagram(source) {
        return crate::radar::parse(source).map(Diagram::Radar);
    }
    if crate::sankey::is_sankey_diagram(source) {
        return crate::sankey::parse(source).map(Diagram::Sankey);
    }
    if crate::treemap::is_treemap_diagram(source) {
        return crate::treemap::parse(source).map(Diagram::Treemap);
    }
    if crate::packet::is_packet_diagram(source) {
        return crate::packet::parse(source).map(Diagram::Packet);
    }
    if crate::block::is_block_diagram(source) {
        return crate::block::parse(source).map(Diagram::Block);
    }
    if crate::requirement::is_requirement_diagram(source) {
        return crate::requirement::parse(source).map(Diagram::Requirement);
    }
    if crate::architecture::is_architecture_diagram(source) {
        return crate::architecture::parse(source).map(Diagram::Architecture);
    }
    if crate::c4::is_c4_diagram(source) {
        return crate::c4::parse(source).map(Diagram::C4);
    }
    if first.split_whitespace().next() == Some("sequenceDiagram") {
        return crate::sequence::parse_sequence(source).map(Diagram::Sequence);
    }
    if first.split_whitespace().next() == Some("mindmap") {
        return parse_tree_body(source).map(Diagram::Tree);
    }
    // 先用宽松探测确定是否只是普通树，避免树解析、探测、严格解析各扫一遍。
    // 探测成功但不像普通树时，严格解析是唯一的错误来源；探测失败则回到
    // 旧树入口，保持旧入口能接受而一般图解析器拒绝的语法。
    match crate::graph_parser::tree_probe(source) {
        Ok(graph) => {
            if ordinary_tree(&graph) {
                match parse_tree_body(source) {
                    Ok(tree) => Ok(Diagram::Tree(tree)),
                    Err(_) => crate::graph_parser::parse(source).map(Diagram::Graph),
                }
            } else {
                crate::graph_parser::parse(source).map(Diagram::Graph)
            }
        }
        Err(err) if crate::graph_parser::is_limit_error(&err) => Err(err),
        Err(_) => match parse_tree_body(source) {
            Ok(tree) => Ok(Diagram::Tree(tree)),
            Err(_) => crate::graph_parser::parse(source).map(Diagram::Graph),
        },
    }
}

fn ordinary_tree(graph: &crate::Graph) -> bool {
    graph.direction == crate::Direction::TopToBottom
        && graph.containers.is_empty()
        && !graph.uses_v11_syntax
        && graph
            .nodes
            .iter()
            .all(|node| node.shape == Shape::Rectangle)
        && graph.edges.iter().all(|edge| {
            edge.label.is_none()
                && edge.connector.line == EdgeLine::Solid
                && edge.connector.start == Marker::None
                && edge.connector.end == Marker::Arrow
        })
        && graph
            .edges
            .iter()
            .map(|edge| (edge.from, edge.to))
            .collect::<HashSet<_>>()
            .len()
            == graph.edges.len()
}

impl Diagram {
    fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        match self {
            Self::Tree(tree) => tree.map_ranges(map),
            Self::Graph(graph) => graph.map_ranges(map),
            Self::Sequence(sequence) => sequence.map_ranges(map),
            Self::State(state) => state.map_ranges(map),
            Self::Class(class) => class.map_ranges(map),
            Self::Er(er) => er.map_ranges(map),
            Self::Pie(pie) => pie.map_ranges(map),
            Self::Timeline(timeline) => timeline.map_ranges(map),
            Self::Quadrant(quadrant) => quadrant.map_ranges(map),
            Self::Gantt(gantt) => gantt.map_ranges(map),
            Self::GitGraph(git_graph) => git_graph.map_ranges(map),
            Self::XyChart(xy_chart) => xy_chart.map_ranges(map),
            Self::Journey(journey) => journey.map_ranges(map),
            Self::Kanban(kanban) => kanban.map_ranges(map),
            Self::Radar(radar) => radar.map_ranges(map),
            Self::Sankey(sankey) => sankey.map_ranges(map),
            Self::Treemap(treemap) => treemap.map_ranges(map),
            Self::Packet(packet) => packet.map_ranges(map),
            Self::Block(block) => block.map_ranges(map),
            Self::Requirement(requirement) => requirement.map_ranges(map),
            Self::Architecture(architecture) => architecture.map_ranges(map),
            Self::C4(c4) => c4.map_ranges(map),
        }
    }
}

fn parse_relative(source: &str) -> Result<Tree, DiagramError> {
    let fm = crate::frontmatter::strip_frontmatter(source)?;
    let offset = fm.body_offset;
    let shift = |range: Range<usize>| range.start + offset..range.end + offset;
    let mut tree = match parse_tree_body(fm.body) {
        Ok(mut tree) => {
            if offset > 0 {
                tree.map_ranges(shift);
            }
            tree
        }
        Err(error) => {
            return Err(if offset > 0 {
                error.map_ranges(shift)
            } else {
                error
            });
        }
    };
    if tree.title.is_none() {
        tree.title = fm.title;
    }
    Ok(tree)
}

fn parse_tree_body(source: &str) -> Result<Tree, DiagramError> {
    let statements = statements(source);
    let Some((header_at, header)) = statements.first().copied() else {
        return Err(syntax(0..0, "missing_type"));
    };
    let kind = header.split_whitespace().next().unwrap_or("");
    if !matches!(kind, "flowchart" | "graph" | "mindmap") {
        return Err(DiagramError::Unsupported {
            diagram_type: kind.into(),
        });
    }
    let mut builder = Builder::default();
    if kind == "mindmap" {
        parse_mindmap(
            &source[header_at + header.len()..],
            header_at + header.len(),
            &mut builder,
        )?;
    } else {
        let direction = header.strip_prefix(kind).unwrap().trim();
        if !matches!(direction, "TB" | "TD" | "BT" | "LR" | "RL") {
            return Err(syntax(
                header_at..header_at + header.len(),
                "invalid_direction",
            ));
        }
        for (at, statement) in statements.into_iter().skip(1) {
            parse_flow_statement(statement, at, &mut builder)?;
        }
    }
    builder.finish()
}

impl Tree {
    fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize>) {
        for node in &mut self.nodes {
            node.source_range = map(node.source_range.clone());
        }
    }
}

impl DiagramError {
    fn map_ranges(self, map: impl Fn(Range<usize>) -> Range<usize>) -> Self {
        match self {
            Self::Syntax { range, kind } => Self::Syntax {
                range: map(range),
                kind,
            },
            Self::UnsupportedConstruct { range, kind } => Self::UnsupportedConstruct {
                range: map(range),
                kind,
            },
            other => other,
        }
    }
}

pub(crate) fn unsupported(range: Range<usize>, kind: &str) -> DiagramError {
    DiagramError::UnsupportedConstruct {
        range,
        kind: kind.into(),
    }
}

pub(crate) fn syntax(range: Range<usize>, kind: &str) -> DiagramError {
    DiagramError::Syntax {
        range,
        kind: kind.into(),
    }
}

// 只在形状、引号以外切分语句，保留原始字节位置。注释中的分号不影响解析。
pub(crate) fn statements(source: &str) -> Vec<(usize, &str)> {
    crate::syntax::statements(source, TREE_STATEMENTS)
}

#[derive(Default)]
struct Builder {
    nodes: Vec<Node>,
    ids: HashMap<String, usize>,
    edges: Vec<(usize, usize, Option<String>)>,
    classes: HashMap<String, ClassStyle>,
    inline_styles: HashMap<String, ClassStyle>,
}

impl Builder {
    fn node(
        &mut self,
        id: &str,
        label: Option<String>,
        class: Option<String>,
        range: Range<usize>,
    ) -> usize {
        let index = *self.ids.entry(id.into()).or_insert_with(|| {
            self.nodes.push(Node {
                id: id.into(),
                label: id.into(),
                prefix: None,
                source_range: range.clone(),
                class: None,
                children: Vec::new(),
            });
            self.nodes.len() - 1
        });
        let node = &mut self.nodes[index];
        if let Some(label) = label {
            node.label = label;
            node.source_range = range;
        }
        if class.is_some() {
            node.class = class;
        }
        index
    }

    fn finish(mut self) -> Result<Tree, DiagramError> {
        let mut parents = vec![HashSet::new(); self.nodes.len()];
        for (from, to, prefix) in self.edges {
            if parents[to].insert(from) {
                self.nodes[from].children.push(to);
                if prefix.is_some() {
                    self.nodes[to].prefix = prefix;
                }
            } else if self.nodes[to].prefix.is_none() {
                self.nodes[to].prefix = prefix;
            }
        }
        let multi_parent = parents
            .iter()
            .enumerate()
            .filter(|(_, p)| p.len() > 1)
            .map(|(i, _)| self.nodes[i].id.clone())
            .collect::<Vec<_>>();
        let roots = parents
            .iter()
            .enumerate()
            .filter(|(_, p)| p.is_empty())
            .map(|(i, _)| i)
            .collect::<Vec<_>>();
        if roots.len() != 1 || !multi_parent.is_empty() {
            return Err(DiagramError::NotATree { multi_parent });
        }
        let root = roots[0];
        let mut seen = HashSet::new();
        let mut todo = vec![root];
        while let Some(i) = todo.pop() {
            if !seen.insert(i) {
                break;
            }
            todo.extend(&self.nodes[i].children);
        }
        if seen.len() != self.nodes.len() {
            return Err(DiagramError::NotATree { multi_parent });
        }
        Ok(Tree {
            title: None,
            nodes: self.nodes,
            root,
            class_defs: self.classes,
            inline_styles: self.inline_styles,
        })
    }
}

fn parse_flow_statement(text: &str, at: usize, builder: &mut Builder) -> Result<(), DiagramError> {
    if text.starts_with("subgraph")
        && text["subgraph".len()..]
            .chars()
            .next()
            .is_none_or(char::is_whitespace)
    {
        return Err(DiagramError::Unsupported {
            diagram_type: "subgraph".into(),
        });
    }
    if ["linkStyle", "click", "accTitle", "accDescr"]
        .iter()
        .any(|directive| starts_word(text, directive))
    {
        return Ok(());
    }
    if let Some(rest) = text
        .strip_prefix("classDef")
        .filter(|s| s.starts_with(char::is_whitespace))
        .map(str::trim_start)
    {
        let Some((name, properties)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "classdef_missing_properties"));
        };
        let style = parse_style_properties(properties);
        for name in name.split(',') {
            builder.classes.insert(name.into(), style.clone());
        }
        return Ok(());
    }
    if let Some(rest) = text
        .strip_prefix("style")
        .filter(|s| s.starts_with(char::is_whitespace))
        .map(str::trim_start)
    {
        let Some((id, properties)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "style_missing_properties"));
        };
        if id.is_empty() || properties.trim().is_empty() {
            return Err(syntax(at..at + text.len(), "style_missing_target"));
        }
        builder
            .inline_styles
            .insert(id.into(), parse_style_properties(properties));
        return Ok(());
    }
    if let Some(rest) = text
        .strip_prefix("class")
        .filter(|s| s.starts_with(char::is_whitespace))
        .map(str::trim_start)
    {
        let Some((ids, class)) = rest.split_once(char::is_whitespace) else {
            return Err(syntax(at..at + text.len(), "class_missing_name"));
        };
        for id in ids.split(',') {
            builder.node(id, None, Some(class.trim().into()), at..at + text.len());
        }
        return Ok(());
    }
    const MAX_TREE_EDGES: usize = 100_000;
    let mut cursor = 0;
    let mut previous = vec![parse_ref(text, &mut cursor, at, builder)?];
    loop {
        skip_space(text, &mut cursor);
        if !text[cursor..].starts_with('&') {
            break;
        }
        if previous.len() >= crate::graph_parser::MAX_GRAPH_EDGES {
            return Err(unsupported(at..at + text.len(), "graph_edge_limit"));
        }
        cursor += 1;
        previous.push(parse_ref(text, &mut cursor, at, builder)?);
    }
    loop {
        skip_space(text, &mut cursor);
        if cursor == text.len() {
            return Ok(());
        }
        let prefix = parse_connector(text, &mut cursor, at)?;
        let mut targets = Vec::new();
        loop {
            let next = parse_ref(text, &mut cursor, at, builder)?;
            let next_targets_len = targets.len() + 1;
            let expanding_group = previous.len() > 1
                || !targets.is_empty()
                || text[cursor..].trim_start().starts_with('&');
            let batch = previous.len().saturating_mul(next_targets_len);
            if (expanding_group && batch > crate::graph_parser::MAX_GRAPH_EDGES)
                || builder.edges.len().saturating_add(previous.len()) > MAX_TREE_EDGES
            {
                return Err(unsupported(at..at + text.len(), "graph_edge_limit"));
            }
            for &from in &previous {
                builder.edges.push((from, next, prefix.clone()));
            }
            targets.push(next);
            skip_space(text, &mut cursor);
            if text[cursor..].starts_with('&') {
                cursor += 1;
                continue;
            }
            break;
        }
        previous = targets;
    }
}

fn parse_style_properties(properties: &str) -> ClassStyle {
    let mut style = ClassStyle::default();
    for property in split_style_items(properties) {
        if let Some((key, value)) = property.split_once(':') {
            match key.trim() {
                "stroke" => style.stroke = Some(value.trim().into()),
                "fill" => style.fill = Some(value.trim().into()),
                _ => {}
            }
        }
    }
    style
}

fn parse_connector(
    text: &str,
    cursor: &mut usize,
    at: usize,
) -> Result<Option<String>, DiagramError> {
    let start = *cursor;
    if text[start..].starts_with('<') {
        return Err(syntax(
            at + start..at + text.len(),
            "unsupported_reverse_edge",
        ));
    }

    if text[start..].starts_with("--")
        && text[start + 2..]
            .chars()
            .next()
            .is_some_and(char::is_whitespace)
    {
        let label_start = start + 2;
        let Some(relative_arrow) = text[label_start..].find("-->") else {
            return Err(syntax(
                at + start..at + text.len(),
                "edge_label_missing_arrow",
            ));
        };
        let label_end = label_start + relative_arrow;
        let label = text[label_start..label_end].trim();
        if label.is_empty() {
            return Err(syntax(at + start..at + label_end + 3, "edge_label_empty"));
        }
        *cursor = label_end + 3;
        return Ok(Some(label.into()));
    }

    if text[start..].starts_with("-.") {
        let dots = text[start + 1..].bytes().take_while(|b| *b == b'.').count();
        let end = start + 1 + dots;
        if !text[end..].starts_with('-') {
            return Err(syntax(
                at + start..at + text.len(),
                "dotted_edge_missing_end",
            ));
        }
        *cursor = end + 1;
        if text[*cursor..].starts_with('>') {
            *cursor += 1;
        }
    } else if text[start..].starts_with('-') {
        let count = text[start..].bytes().take_while(|b| *b == b'-').count();
        let after = start + count;
        if count >= 2 && text[after..].starts_with('>') {
            *cursor = after + 1;
        } else if count >= 3 {
            *cursor = after;
        } else {
            return Err(syntax(at + start..at + text.len(), "unrecognized_edge"));
        }
    } else if text[start..].starts_with('=') {
        let count = text[start..].bytes().take_while(|b| *b == b'=').count();
        let after = start + count;
        if text[after..].starts_with('>') {
            *cursor = after + 1;
        } else if count >= 3 {
            *cursor = after;
        } else {
            return Err(syntax(at + start..at + text.len(), "unrecognized_edge"));
        }
    } else {
        return Err(syntax(at + start..at + text.len(), "tree_edges_only"));
    }

    skip_space(text, cursor);
    if text[*cursor..].starts_with('|') {
        let label_start = *cursor + 1;
        let Some(end) = text[label_start..].find('|') else {
            return Err(syntax(at + *cursor..at + text.len(), "edge_label_unclosed"));
        };
        let label_end = label_start + end;
        let label = text[label_start..label_end].trim().to_string();
        *cursor = label_end + 1;
        return Ok((!label.is_empty()).then_some(label));
    }
    Ok(None)
}

fn parse_ref(
    text: &str,
    cursor: &mut usize,
    at: usize,
    builder: &mut Builder,
) -> Result<usize, DiagramError> {
    skip_space(text, cursor);
    let start = *cursor;
    while let Some(ch) = text[*cursor..].chars().next() {
        if connector_start(&text[*cursor..]) || !is_id_char(ch) {
            break;
        }
        *cursor += ch.len_utf8();
    }
    if start == *cursor {
        return Err(syntax(at + start..at + text.len(), "missing_node_id"));
    }
    let id = &text[start..*cursor];
    skip_space(text, cursor);
    let label = parse_shape(text, cursor, at)?;
    let class = parse_class(text, cursor);
    Ok(builder.node(id, label, class, at + start..at + *cursor))
}

const SHAPES: &[(&str, &str)] = &[
    ("))", "(("),
    (")", "("),
    ("((", "))"),
    ("([", "])"),
    ("[[", "]]"),
    ("[(", ")]"),
    ("{{", "}}"),
    ("[", "]"),
    ("(", ")"),
    ("{", "}"),
    (">", "]"),
];

fn parse_shape(text: &str, cursor: &mut usize, at: usize) -> Result<Option<String>, DiagramError> {
    let Some(&(open, close)) = SHAPES
        .iter()
        .find(|(open, _)| text[*cursor..].starts_with(open))
    else {
        return Ok(None);
    };
    let start = *cursor;
    let body = start + open.len();
    let Some(end) = scan_shape_body(text, body, close) else {
        return Err(syntax(
            at + start..at + text.len(),
            "node_shape_or_quote_unclosed",
        ));
    };
    *cursor = end + close.len();
    Ok(Some(unquote(&text[body..end])))
}

fn parse_class(text: &str, cursor: &mut usize) -> Option<String> {
    skip_space(text, cursor);
    if !text[*cursor..].starts_with(":::") {
        return None;
    }
    *cursor += 3;
    let start = *cursor;
    while let Some(ch) = text[*cursor..].chars().next() {
        if !is_id_char(ch) {
            break;
        }
        *cursor += ch.len_utf8();
    }
    Some(text[start..*cursor].into())
}

fn mindmap_explicit_ids(source: &str) -> HashSet<String> {
    let mut ids = HashSet::new();
    for line in source.split_inclusive('\n') {
        let raw = line.trim_end_matches(['\r', '\n']);
        let text = without_comment(raw.trim());
        if text.is_empty() || text.starts_with(":::") || text.starts_with("::icon(") {
            continue;
        }
        let mut cursor = 0;
        while let Some(ch) = text[cursor..].chars().next() {
            if !is_id_char(ch) {
                break;
            }
            cursor += ch.len_utf8();
        }
        if cursor > 0
            && SHAPES
                .iter()
                .any(|(open, _)| text[cursor..].starts_with(open))
        {
            ids.insert(text[..cursor].into());
        }
    }
    ids
}

fn parse_mindmap(source: &str, at: usize, builder: &mut Builder) -> Result<(), DiagramError> {
    let explicit = mindmap_explicit_ids(source);
    let mut offset = 0;
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for line in source.split_inclusive('\n') {
        let raw = line.trim_end_matches(['\r', '\n']);
        let text = without_comment(raw.trim());
        let start = at + offset + raw.len() - raw.trim_start().len();
        offset += line.len();
        if text.is_empty() {
            continue;
        }
        if text.starts_with(":::") || text.starts_with("::icon(") {
            if let Some(class) = mindmap_annotations(text, &mut 0, start)? {
                let Some((_, node)) = stack.last() else {
                    return Err(syntax(start..start + text.len(), "class_without_node"));
                };
                builder.nodes[*node].class = Some(class);
            }
            continue;
        }
        let indent: usize = raw[..raw.len() - raw.trim_start().len()]
            .chars()
            .map(|c| if c == '\t' { 4 } else { 1 })
            .sum();
        let mut cursor = 0;
        while let Some(ch) = text[cursor..].chars().next() {
            if !is_id_char(ch) {
                break;
            }
            cursor += ch.len_utf8();
        }
        let prefix = &text[..cursor];
        let shape = if prefix.is_empty() && bare_wikilink(text) {
            // 裸 `[[笔记]]` 是节点文字而不是 Mermaid 形状，标记符留给布局层清理。
            None
        } else {
            parse_shape(text, &mut cursor, start)?
        };
        let explicit_id = shape.is_some() && !prefix.is_empty();
        let (id, label) = if let Some(label) = shape {
            let id = if explicit_id {
                prefix.into()
            } else {
                auto_mindmap_id(&explicit, builder)
            };
            (id, label)
        } else {
            cursor = annotation_start(text);
            (
                auto_mindmap_id(&explicit, builder),
                unquote(&text[..cursor]),
            )
        };
        let class = mindmap_annotations(text, &mut cursor, start)?;
        if explicit_id && builder.ids.contains_key(&id) {
            return Err(syntax(start..start + text.len(), "duplicate_mindmap_id"));
        }
        let node = builder.node(&id, Some(label), class, start..start + text.len());
        while stack.last().is_some_and(|(level, _)| *level >= indent) {
            stack.pop();
        }
        if let Some((_, parent)) = stack.last() {
            builder.edges.push((*parent, node, None));
        }
        stack.push((indent, node));
    }
    Ok(())
}

fn auto_mindmap_id(explicit: &HashSet<String>, builder: &Builder) -> String {
    // 先沿用按当前节点数生成的历史 ID，只有与显式 ID 冲突时才递增，
    // 这样普通笔记的折叠状态键保持不变。
    let mut candidate = builder.nodes.len();
    loop {
        let id = format!("mindmap-{candidate}");
        candidate += 1;
        if !explicit.contains(&id) && !builder.ids.contains_key(&id) {
            return id;
        }
    }
}

// 注释和附加标记只在引号外识别，不能吞掉标签里的字面文字。
fn without_comment(text: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for (i, ch) in text.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
        } else if depth == 0 && text[i..].starts_with("%%") {
            return text[..i].trim_end();
        } else if matches!(ch, '[' | '(' | '{') {
            depth += 1;
        } else if matches!(ch, ']' | ')' | '}') {
            depth = depth.saturating_sub(1);
        }
    }
    text
}

fn annotation_start(text: &str) -> usize {
    let mut quoted = false;
    let mut escaped = false;
    for (i, ch) in text.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
        } else if ch == '"' {
            quoted = true;
        } else if text[i..].starts_with(":::") || text[i..].starts_with("::icon(") {
            return i;
        }
    }
    text.len()
}

/// 整行只有一条裸双链时按节点文字处理，保留 `[[` `]]` 供布局清理。
fn bare_wikilink(text: &str) -> bool {
    let value = text[..annotation_start(text)].trim_end();
    value.starts_with("[[") && value.ends_with("]]") && crate::wikilink::extract(value).is_some()
}

fn mindmap_annotations(
    text: &str,
    cursor: &mut usize,
    at: usize,
) -> Result<Option<String>, DiagramError> {
    let mut class = None;
    loop {
        skip_space(text, cursor);
        if *cursor == text.len() {
            return Ok(class);
        }
        if text[*cursor..].starts_with(":::") {
            class = parse_class(text, cursor);
            if class.as_ref().is_some_and(String::is_empty) {
                return Err(syntax(at + *cursor..at + text.len(), "missing_class_name"));
            }
        } else if text[*cursor..].starts_with("::icon(") {
            let Some(end) = text[*cursor..].find(')') else {
                return Err(syntax(at + *cursor..at + text.len(), "icon_unclosed"));
            };
            *cursor += end + 1;
        } else {
            return Err(syntax(
                at + *cursor..at + text.len(),
                "unrecognized_mindmap_suffix",
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::infer_diagram_header;

    #[test]
    fn header_inference_skips_single_line_comments_and_blank_statements() {
        assert_eq!(
            infer_diagram_header("flowchart TB\nA --> B"),
            Some("flowchart")
        );
        assert_eq!(
            infer_diagram_header("%% note; still comment\n\n;;sequenceDiagram\nA->>B: x"),
            Some("sequenceDiagram")
        );
        assert_eq!(infer_diagram_header("  %% a\n\n;;graph LR"), Some("graph"));
        assert_eq!(infer_diagram_header("%% only a comment"), None);
        assert_eq!(infer_diagram_header(" \n\t;"), None);
    }

    #[test]
    fn header_inference_skips_single_and_multi_line_directives() {
        assert_eq!(
            infer_diagram_header("%%{init: {'theme': 'dark'}}%%\nmindmap\n  Root"),
            Some("mindmap")
        );
        assert_eq!(
            infer_diagram_header(
                "%%{init:\n  'theme': 'dark',\n  'flowchart': {'curve': 'basis'}\n}%%\nflowchart LR\nA --> B"
            ),
            Some("flowchart")
        );
        assert_eq!(
            infer_diagram_header(
                "%% comment\n%%{init: {'theme': 'base'}}%%\nstateDiagram-v2\n[*] --> A"
            ),
            Some("stateDiagram-v2")
        );
        assert_eq!(infer_diagram_header("%%{init: {'theme': 'dark'}"), None);
    }
}
