use crate::parser::Tree;
use serde::Serialize;
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    TopToBottom,
    BottomToTop,
    LeftToRight,
    RightToLeft,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Shape {
    #[default]
    Rectangle,
    Container,
    Rounded,
    Circle,
    DoubleCircle,
    Stadium,
    Subroutine,
    Cylinder,
    Diamond,
    Hexagon,
    Asymmetric,
    Parallelogram,
    ParallelogramReverse,
    Trapezoid,
    TrapezoidReverse,
    Document,
    Cloud,
    Delay,
    NotchedRectangle,
    ManualInput,
    Comment,
    Text,
}

impl Shape {
    /// 兼容场景图元形状名：
    /// 既有 13 类原样透传；v11 新增 9 类附带完整自定义矢量 `outline`/`details`，
    /// 并以 `Shape::Subroutine` 标识，确保场景与 SVG 输出稳定一致且绝不误用 `Shape::Container`。
    pub(crate) fn wire_shape(self) -> Self {
        match self {
            Self::Trapezoid
            | Self::TrapezoidReverse
            | Self::Document
            | Self::Cloud
            | Self::Delay
            | Self::NotchedRectangle
            | Self::ManualInput
            | Self::Comment
            | Self::Text => Self::Subroutine,
            other => other,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EdgeLine {
    #[default]
    Solid,
    Dotted,
    Thick,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Marker {
    #[default]
    None,
    Arrow,
    Circle,
    Cross,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Connector {
    pub line: EdgeLine,
    pub start: Marker,
    pub end: Marker,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Style {
    pub stroke: Option<String>,
    pub fill: Option<String>,
    pub color: Option<String>,
    pub stroke_width: Option<f64>,
    pub stroke_dasharray: Option<Vec<f64>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GraphNodeKind {
    #[default]
    Node,
    Container,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub id_range: Range<usize>,
    pub label_range: Range<usize>,
    pub source_range: Range<usize>,
    pub shape: Shape,
    pub class: Option<String>,
    pub kind: GraphNodeKind,
    pub owner: Option<usize>,
    pub preferred_size: Option<(f64, f64)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub id: usize,
    pub from: usize,
    pub to: usize,
    pub source_range: Range<usize>,
    pub connector_range: Range<usize>,
    pub label: Option<String>,
    pub label_range: Option<Range<usize>>,
    pub connector: Connector,
    pub visible: bool,
    pub container: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphContainer {
    pub node_index: usize,
    pub parent: Option<usize>,
    pub direction: Direction,
    pub members: Vec<usize>,
    pub id_range: Range<usize>,
    pub title_range: Range<usize>,
    pub source_range: Range<usize>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub title: Option<String>,
    pub direction: Direction,
    pub warnings: Vec<(Range<usize>, String)>,
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<Edge>,
    pub class_defs: HashMap<String, Style>,
    pub inline_styles: HashMap<String, Style>,
    pub forest: bool,
    pub containers: Vec<GraphContainer>,
    pub(crate) uses_v11_syntax: bool,
}

#[derive(Clone, Debug)]
pub enum Diagram {
    Tree(Tree),
    Graph(Graph),
    Sequence(crate::sequence::SequenceDiagram),
    State(crate::StateDiagram),
    Class(crate::ClassDiagram),
    Er(crate::ErDiagram),
    Pie(crate::PieDiagram),
    Timeline(crate::TimelineDiagram),
    Quadrant(crate::QuadrantDiagram),
    Gantt(crate::GanttDiagram),
    GitGraph(crate::GitGraphDiagram),
    XyChart(crate::XyChartDiagram),
    Journey(crate::JourneyDiagram),
    Kanban(crate::KanbanDiagram),
    Radar(crate::RadarDiagram),
    Sankey(crate::SankeyDiagram),
    Treemap(crate::TreemapDiagram),
    Packet(crate::PacketDiagram),
    Block(crate::BlockDiagram),
    Requirement(crate::RequirementDiagram),
    Architecture(crate::ArchitectureDiagram),
    C4(crate::C4Diagram),
}

impl Graph {
    pub fn container_at(&self, node_index: usize) -> Option<usize> {
        self.containers
            .iter()
            .position(|container| container.node_index == node_index)
    }

    /// 返回容器的嵌套深度（顶层容器为 0，每深入一层加 1）。
    pub fn container_depth(&self, container_index: usize) -> usize {
        let mut depth = 0usize;
        let mut current = self.containers.get(container_index).and_then(|c| c.parent);
        let limit = self.containers.len();
        while let Some(parent) = current {
            depth += 1;
            if depth > limit {
                break;
            }
            current = self.containers.get(parent).and_then(|c| c.parent);
        }
        depth
    }

    /// 返回从最外层到 `container_index` 本身的祖先容器索引链。
    pub fn container_ancestors(&self, container_index: usize) -> Vec<usize> {
        let mut chain = Vec::new();
        let mut current = Some(container_index);
        let limit = self.containers.len() + 1;
        while let Some(idx) = current {
            if chain.len() >= limit || chain.contains(&idx) {
                break;
            }
            chain.push(idx);
            current = self.containers.get(idx).and_then(|c| c.parent);
        }
        chain.reverse();
        chain
    }

    /// 返回节点所属容器链（从最外层到直接 `owner`）；顶层节点返回空切片。
    pub fn node_ancestors(&self, node_index: usize) -> Vec<usize> {
        self.nodes
            .get(node_index)
            .and_then(|node| node.owner)
            .map_or_else(Vec::new, |owner| self.container_ancestors(owner))
    }

    /// 计算两节点所属容器链的最低公共祖先（LCA）；无共同容器时为 `None`。
    pub fn lca_container(&self, a: usize, b: usize) -> Option<usize> {
        let chain_a = self.node_ancestors(a);
        let chain_b = self.node_ancestors(b);
        let mut lca = None;
        for (ca, cb) in chain_a.iter().zip(&chain_b) {
            if ca == cb {
                lca = Some(*ca);
            } else {
                break;
            }
        }
        lca
    }

    /// 将任意深层节点投影到 `scope` 层的直接子元素（普通节点自身或其所属直接子容器节点）。
    pub fn direct_child_in_scope(&self, node_index: usize, scope: Option<usize>) -> Option<usize> {
        let mut current = node_index;
        let limit = self.containers.len() + 2;
        for _ in 0..limit {
            let node = self.nodes.get(current)?;
            if node.owner == scope {
                return Some(current);
            }
            let owner = node.owner?;
            current = self.containers.get(owner)?.node_index;
        }
        None
    }

    pub fn ordinary_node_count(&self) -> usize {
        self.nodes
            .iter()
            .filter(|node| node.kind == GraphNodeKind::Node)
            .count()
    }

    pub fn visible_edge_count(&self) -> usize {
        self.edges.iter().filter(|edge| edge.visible).count()
    }

    pub fn invisible_edge_count(&self) -> usize {
        self.edges.iter().filter(|edge| !edge.visible).count()
    }

    pub(crate) fn map_ranges(&mut self, map: impl Fn(Range<usize>) -> Range<usize> + Copy) {
        for (range, _) in &mut self.warnings {
            *range = map(range.clone());
        }
        for node in &mut self.nodes {
            node.id_range = map(node.id_range.clone());
            node.label_range = map(node.label_range.clone());
            node.source_range = map(node.source_range.clone());
        }
        for edge in &mut self.edges {
            edge.source_range = map(edge.source_range.clone());
            edge.connector_range = map(edge.connector_range.clone());
            edge.label_range = edge.label_range.take().map(map);
        }
        for container in &mut self.containers {
            container.id_range = map(container.id_range.clone());
            container.title_range = map(container.title_range.clone());
            container.source_range = map(container.source_range.clone());
        }
    }
}
