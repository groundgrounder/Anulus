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

const DEFAULT_RENDER_WIDTH: f64 = 960.0;
const MIN_RENDER_WIDTH: f64 = 120.0;
const MAX_RENDER_WIDTH: f64 = 16_384.0;
const MAX_MERMAID_SOURCE_BYTES: usize = 256 * 1024;
const MAX_DOCUMENT_MERMAID_BLOCKS: usize = 64;
const MAX_CACHED_DOCUMENT_BYTES: usize = 512 * 1024;

struct EngineState {
    fonts: SystemFonts,
    source: String,
    mmd: bool,
    truncated_blocks: bool,
    diagrams: Vec<Result<Diagram, DiagramError>>,
}

/// Long-lived, thread-safe Mermaid layout engine with pre-warmed font metrics and parse caching.
pub struct DiagramEngine {
    state: Mutex<EngineState>,
}

fn sanitize_width(width: f64) -> f64 {
    if width.is_finite() {
        width.clamp(MIN_RENDER_WIDTH, MAX_RENDER_WIDTH)
    } else {
        DEFAULT_RENDER_WIDTH
    }
}

fn parse_bounded_source(source: &str) -> Result<Diagram, DiagramError> {
    if source.len() > MAX_MERMAID_SOURCE_BYTES {
        return Err(DiagramError::Engine {
            kind: "source_too_large".into(),
        });
    }
    parse_diagram_at(source, 0)
}

fn parse_bounded_block(block: &MermaidBlock<'_>) -> Result<Diagram, DiagramError> {
    if block.source.len() > MAX_MERMAID_SOURCE_BYTES {
        return Err(DiagramError::Engine {
            kind: "source_too_large".into(),
        });
    }
    block.parse_diagram()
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
                truncated_blocks: false,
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

        let diagram = if mmd {
            if block_ordinal != 1 {
                return Err(DiagramError::MissingBlock {
                    requested: block_ordinal,
                });
            }
            if source.len() > MAX_MERMAID_SOURCE_BYTES {
                return Err(DiagramError::Engine {
                    kind: "source_too_large".into(),
                });
            }
            if state.source != source || !state.mmd || state.diagrams.is_empty() {
                state.diagrams = vec![parse_bounded_source(source)];
                state.source.clear();
                state.source.push_str(source);
                state.mmd = true;
                state.truncated_blocks = false;
            }
            state.diagrams[0].as_ref().map_err(Clone::clone)?.clone()
        } else if source.len() > MAX_CACHED_DOCUMENT_BYTES {
            // 超大外层 Markdown 不长期驻留整份原文副本，按需只解析本次请求的单个块。
            if !state.source.is_empty() || !state.diagrams.is_empty() {
                state.source = String::new();
                state.diagrams.clear();
                state.truncated_blocks = false;
            }
            let blocks = mermaid_blocks(source);
            if block_ordinal > MAX_DOCUMENT_MERMAID_BLOCKS {
                if blocks.len() > MAX_DOCUMENT_MERMAID_BLOCKS {
                    return Err(DiagramError::Engine {
                        kind: "too_many_blocks".into(),
                    });
                }
                return Err(DiagramError::MissingBlock {
                    requested: block_ordinal,
                });
            }
            let block = block_ordinal
                .checked_sub(1)
                .and_then(|index| blocks.get(index))
                .ok_or(DiagramError::MissingBlock {
                    requested: block_ordinal,
                })?;
            parse_bounded_block(block)?
        } else {
            if state.source != source || state.mmd || state.diagrams.is_empty() {
                let blocks = mermaid_blocks(source);
                state.truncated_blocks = blocks.len() > MAX_DOCUMENT_MERMAID_BLOCKS;
                state.diagrams = blocks
                    .into_iter()
                    .take(MAX_DOCUMENT_MERMAID_BLOCKS)
                    .map(|block| parse_bounded_block(&block))
                    .collect();
                state.source.clear();
                state.source.push_str(source);
                state.mmd = false;
            }
            if block_ordinal > MAX_DOCUMENT_MERMAID_BLOCKS && state.truncated_blocks {
                return Err(DiagramError::Engine {
                    kind: "too_many_blocks".into(),
                });
            }
            block_ordinal
                .checked_sub(1)
                .and_then(|index| state.diagrams.get(index))
                .ok_or(DiagramError::MissingBlock {
                    requested: block_ordinal,
                })?
                .as_ref()
                .map_err(Clone::clone)?
                .clone()
        };

        let options = LayoutOptions {
            width: sanitize_width(width),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_markdown_document_is_not_retained_in_engine_cache() {
        let engine = DiagramEngine::new().expect("initialize diagram engine");
        let mut large_md = String::with_capacity(MAX_CACHED_DOCUMENT_BYTES + 4096);
        large_md.push_str("# Large Doc\n\n");
        large_md.push_str(&"a".repeat(MAX_CACHED_DOCUMENT_BYTES + 1024));
        large_md.push_str("\n\n```mermaid\nflowchart LR\n  A[One] --> B[Two]\n```\n");

        let scene = engine
            .render_block(&large_md, false, 1, 640.0, Theme::Light, &[])
            .expect("large markdown block should render without retaining full document");
        assert!(scene.width > 0.0 && scene.height > 0.0);

        let state = engine.state.lock().unwrap();
        assert!(
            state.source.is_empty(),
            "oversized markdown document must not be cached in EngineState"
        );
        assert!(state.diagrams.is_empty());
    }
}
