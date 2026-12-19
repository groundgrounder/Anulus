//! 树形与 22 类 Mermaid 图表的解析、字体度量、响应式排版和平台无关场景。
#![forbid(unsafe_code)]

mod architecture;
mod architecture_layout;
mod block;
mod block_layout;
mod c4;
mod c4_layout;
mod chart_layout;
mod class;
mod class_layout;
mod class_parser;
mod color;
mod engine;
mod er;
mod er_layout;
mod er_parser;
mod font;
mod frontmatter;
mod gantt;
mod gantt_layout;
mod geometry;
mod git_graph;
mod git_graph_layout;
mod graph;
mod graph_layout;
mod graph_parser;
mod graph_router;
mod graph_state;
mod journey;
mod journey_layout;
mod kanban;
mod kanban_layout;
mod layout;
mod packet;
mod packet_layout;
mod parser;
mod pie;
mod pie_layout;
mod quadrant;
mod quadrant_layout;
mod radar;
mod radar_layout;
mod requirement;
mod requirement_layout;
mod sankey;
mod sankey_layout;
mod scene;
mod sequence;
mod sequence_layout;
mod shape;
mod state;
mod state_layout;
mod state_parser;
mod svg;
mod syntax;
mod text;
pub mod theme;
mod timeline;
mod timeline_layout;
mod treemap;
mod treemap_layout;
mod uml;
mod uml_parser;
mod wikilink;
mod xy_chart;
mod xy_chart_layout;

pub use architecture::{
    ArchitectureArrow, ArchitectureDiagram, ArchitectureEdge, ArchitectureGroup, ArchitectureIcon,
    ArchitectureJunction, ArchitecturePort, ArchitectureService,
};
pub use architecture_layout::layout_architecture;
pub use block::{BlockDiagram, BlockEdge, BlockGroup, BlockItem, BlockNode};
pub use block_layout::layout_block;
pub use c4::{
    C4Boundary, C4BoundaryKind, C4Diagram, C4DiagramKind, C4Element, C4ElementKind, C4RelDirection,
    C4Relation,
};
pub use c4_layout::layout_c4;
pub use class::{
    ClassDiagram, ClassMarker, ClassMember, ClassMemberKind, ClassNamespace, ClassNode, ClassNote,
    ClassRelation, ClassVisibility,
};
pub use class_layout::layout_class;
pub use color::Color;
pub use engine::DiagramEngine;
pub use er::{ErAttribute, ErCardinality, ErDiagram, ErEntity, ErKey, ErRelation};
pub use er_layout::layout_er;
pub use font::{
    DeterministicMetrics, FontInfo, FontMetrics, MeasuredRun, Measurement, SystemFonts,
};
pub use gantt::{GanttDiagram, GanttSection, GanttStatus, GanttTask};
pub use gantt_layout::layout_gantt;
pub use git_graph::{
    GitBranch, GitCommit, GitCommitKind, GitCommitType, GitDirection, GitGraphDiagram,
};
pub use git_graph_layout::layout_git_graph;
pub use graph::{
    Connector, Diagram, Direction, Edge, EdgeLine, Graph, GraphContainer, GraphNode, GraphNodeKind,
    Marker, Shape, Style,
};
pub use graph_layout::{GraphMetrics, GraphScene, layout_graph};
pub use graph_state::{EdgeAnchor, GraphAnchor, GraphViewport, PreviousGraph, ViewportAnchor};
pub use journey::{JourneyDiagram, JourneySection, JourneyTask};
pub use journey_layout::layout_journey;
pub use kanban::{KanbanCard, KanbanColumn, KanbanDiagram, KanbanPriority};
pub use kanban_layout::layout_kanban;
pub use layout::{LayoutError, LayoutOptions, layout, partition};
pub use packet::{PacketDiagram, PacketField};
pub use packet_layout::layout_packet;
pub use parser::{
    ClassStyle, DiagramError, MermaidBlock, Node, Tree, infer_diagram_header, mermaid_block,
    mermaid_blocks, parse, parse_at, parse_diagram, parse_diagram_at,
};
pub use pie::{PieDiagram, PieSlice};
pub use pie_layout::layout_pie;
pub use quadrant::{QuadrantDiagram, QuadrantPoint};
pub use quadrant_layout::layout_quadrant;
pub use radar::{RadarAxis, RadarCurve, RadarDiagram, RadarGraticule};
pub use radar_layout::layout_radar;
pub use requirement::{
    RequirementDiagram, RequirementElement, RequirementItem, RequirementKind, RequirementRelKind,
    RequirementRelation, RequirementRisk, RequirementVerifyMethod,
};
pub use requirement_layout::layout_requirement;
pub use sankey::{SankeyDiagram, SankeyLink, SankeyNode};
pub use sankey_layout::layout_sankey;
pub use scene::{HitRegion, Metrics, Point, Primitive, Rect, Scene, TextSpan, Theme};
pub use sequence::{
    FragmentKind, NoteSide, SequenceDiagram, SequenceMessage, SequenceNote, SequenceParticipant,
    SequenceRow, SequenceText,
};
pub use sequence_layout::layout_sequence;
pub use shape::outline as shape_outline;
pub use state::{
    StateDiagram, StateKind, StateNode, StateNote, StateNoteSide, StateRegion, StateTransition,
};
pub use state_layout::layout_state;
pub use state_parser::is_state_diagram;
pub use theme::{Accent, BadgeStyle, CardStyle, DiagramTheme};
pub use timeline::{TimelineDiagram, TimelineEvent, TimelinePeriod, TimelineSection};
pub use timeline_layout::layout_timeline;
pub use treemap::{TreemapDiagram, TreemapNode, TreemapNodeKind};
pub use treemap_layout::layout_treemap;
pub use xy_chart::{
    XyChartDiagram, XyOrientation, XyPoint, XySeries, XySeriesKind, XyXAxis, XyXAxisKind, XyYAxis,
};
pub use xy_chart_layout::layout_xy_chart;
