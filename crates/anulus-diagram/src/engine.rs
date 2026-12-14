//! Thread-safe pure Rust Mermaid layout engine facade covering all 22 diagram types.

use crate::{
    Diagram, DiagramError, FontMetrics, LayoutOptions, MermaidBlock, Scene, SystemFonts, Theme,
    layout, layout_architecture, layout_block, layout_c4, layout_class, layout_er, layout_gantt,
    layout_git_graph, layout_graph, layout_journey, layout_kanban, layout_packet, layout_pie,
    layout_quadrant, layout_radar, layout_requirement, layout_sankey, layout_sequence,
    layout_state, layout_timeline, layout_treemap, layout_xy_chart, mermaid_blocks,
    parse_diagram_at,
};
use std::path::PathBuf;
use std::sync::Mutex;

struct EngineState {
    fonts: SystemFonts,
    source: String,
    mmd: bool,
    diagrams: Vec<Result<Diagram, DiagramError>>,
}

/// Long-lived, thread-safe Mermaid layout engine with pre-warmed font metrics and parse caching.
pub struct DiagramEngine {
    state: Mutex<EngineState>,
}

impl DiagramEngine {
    /// Initialize the engine with system fonts and pre-warm common Latin/CJK metrics.
    pub fn new() -> Result<Self, DiagramError> {
        let fonts = SystemFonts::new().map_err(|_| DiagramError::Engine {
            kind: "font".into(),
        })?;
        Ok(Self::from_fonts(fonts))
    }

    /// Initialize the engine from explicit font file paths.
    pub fn with_font_paths(paths: &[PathBuf]) -> Result<Self, DiagramError> {
        let fonts = SystemFonts::from_paths(paths).map_err(|_| DiagramError::Engine {
            kind: "font".into(),
        })?;
        Ok(Self::from_fonts(fonts))
    }

    fn from_fonts(mut fonts: SystemFonts) -> Self {
        for weight in [400, 500, 600, 650] {
            fonts.measure("Anulus 预览图表 +0123456789", 15.0, weight);
        }
        Self {
            state: Mutex::new(EngineState {
                fonts,
                source: String::new(),
                mmd: false,
                diagrams: Vec::new(),
            }),
        }
    }

    /// Extract fenced Mermaid blocks from a Markdown document.
    pub fn mermaid_blocks(markdown: &str) -> Vec<MermaidBlock<'_>> {
        mermaid_blocks(markdown)
    }

    /// Render a standalone `.mmd` source (`mmd == true`, `block_ordinal == 1`) or the 1-based
    /// `block_ordinal` Mermaid code fence inside a Markdown document into a platform-agnostic
    /// [`Scene`].
    pub fn render_block(
        &self,
        source: &str,
        mmd: bool,
        block_ordinal: usize,
        width: f64,
        theme: Theme,
        collapsed: &[String],
    ) -> Result<Scene, DiagramError> {
        let mut state = self.state.lock().map_err(|_| DiagramError::Engine {
            kind: "poisoned".into(),
        })?;
        if state.source != source || state.mmd != mmd || state.diagrams.is_empty() {
            state.diagrams = if mmd {
                vec![parse_diagram_at(source, 0)]
            } else {
                mermaid_blocks(source)
                    .into_iter()
                    .map(|block| block.parse_diagram())
                    .collect()
            };
            state.source.clear();
            state.source.push_str(source);
            state.mmd = mmd;
        }

        let diagram = block_ordinal
            .checked_sub(1)
            .and_then(|index| state.diagrams.get(index))
            .ok_or(DiagramError::MissingBlock {
                requested: block_ordinal,
            })?
            .as_ref()
            .map_err(Clone::clone)?
            .clone();

        let options = LayoutOptions {
            width: width.max(120.0),
            theme,
            collapsed: collapsed.iter().cloned().collect(),
            previous: None,
            viewport: None,
        };

        let fonts = &mut state.fonts;
        match &diagram {
            Diagram::Tree(tree) => layout(tree, &options, fonts),
            Diagram::Graph(graph) => layout_graph(graph, &options, fonts).map(|res| res.scene),
            Diagram::Sequence(sequence) => layout_sequence(sequence, &options, fonts),
            Diagram::State(diagram) => layout_state(diagram, &options, fonts),
            Diagram::Class(diagram) => layout_class(diagram, &options, fonts),
            Diagram::Er(diagram) => layout_er(diagram, &options, fonts),
            Diagram::Pie(diagram) => layout_pie(diagram, &options, fonts),
            Diagram::Timeline(diagram) => layout_timeline(diagram, &options, fonts),
            Diagram::Quadrant(diagram) => layout_quadrant(diagram, &options, fonts),
            Diagram::Gantt(diagram) => layout_gantt(diagram, &options, fonts),
            Diagram::GitGraph(diagram) => layout_git_graph(diagram, &options, fonts),
            Diagram::XyChart(diagram) => layout_xy_chart(diagram, &options, fonts),
            Diagram::Journey(diagram) => layout_journey(diagram, &options, fonts),
            Diagram::Kanban(diagram) => layout_kanban(diagram, &options, fonts),
            Diagram::Radar(diagram) => layout_radar(diagram, &options, fonts),
            Diagram::Sankey(diagram) => layout_sankey(diagram, &options, fonts),
            Diagram::Treemap(diagram) => layout_treemap(diagram, &options, fonts),
            Diagram::Packet(diagram) => layout_packet(diagram, &options, fonts),
            Diagram::Block(diagram) => layout_block(diagram, &options, fonts),
            Diagram::Requirement(diagram) => layout_requirement(diagram, &options, fonts),
            Diagram::Architecture(diagram) => layout_architecture(diagram, &options, fonts),
            Diagram::C4(diagram) => layout_c4(diagram, &options, fonts),
        }
        .map_err(|error| DiagramError::Engine { kind: error.0 })
    }

    /// Render the requested block directly into a standalone vector SVG string.
    pub fn render_svg(
        &self,
        source: &str,
        mmd: bool,
        block_ordinal: usize,
        width: f64,
        theme: Theme,
        collapsed: &[String],
    ) -> Result<String, DiagramError> {
        self.render_block(source, mmd, block_ordinal, width, theme, collapsed)
            .map(|scene| scene.to_svg())
    }
}
