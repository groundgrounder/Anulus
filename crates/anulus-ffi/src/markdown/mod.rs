mod parser;

use crate::{
    DiagramFailureInfo, ResolvedLinkTargetInfo, SceneData, SyntaxTokenInfo, location, syntax,
};
use anulus_diagram::{DiagramEngine, Theme};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum CalloutKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl CalloutKind {
    fn parse_tag(tag: &str) -> Option<Self> {
        match tag.trim().to_ascii_uppercase().as_str() {
            "NOTE" => Some(Self::Note),
            "TIP" => Some(Self::Tip),
            "IMPORTANT" => Some(Self::Important),
            "WARNING" => Some(Self::Warning),
            "CAUTION" => Some(Self::Caution),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, uniffi::Record)]
pub struct PreparedMarkdownInfo {
    pub frontmatter: Vec<FrontmatterEntryInfo>,
    pub blocks: Vec<MarkdownBlockInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct FrontmatterEntryInfo {
    pub key: String,
    pub value: String,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum MarkdownBlockInfo {
    RichText {
        block: RichTextBlockInfo,
    },
    Callout {
        kind: CalloutKind,
        custom_title: Option<String>,
        body: RichTextBlockInfo,
    },
    Code {
        language: Option<String>,
        code: String,
        closed: bool,
        syntax_tokens: Vec<SyntaxTokenInfo>,
    },
    Table {
        alignments: Vec<TableAlignmentInfo>,
        headers: Vec<RichTextBlockInfo>,
        rows: Vec<Vec<RichTextBlockInfo>>,
    },
    Diagram {
        ordinal: u64,
        source: String,
        standalone: bool,
        rendering: DiagramRenderingInfo,
    },
    Rule,
}

#[derive(Clone, Debug, PartialEq, uniffi::Enum)]
pub enum DiagramRenderingInfo {
    Scene { data: SceneData },
    Failure { error: DiagramFailureInfo },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum TableAlignmentInfo {
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct RichTextBlockInfo {
    pub text: String,
    pub spans: Vec<InlineSpanInfo>,
    pub links: Vec<LinkSpanInfo>,
    pub paragraphs: Vec<ParagraphInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum InlineStyleInfo {
    Heading { level: u8 },
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    Link,
    Quote,
    Muted,
    TaskChecked,
    TaskUnchecked,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct InlineSpanInfo {
    pub start: u64,
    pub end: u64,
    pub kind: InlineStyleInfo,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct LinkSpanInfo {
    pub start: u64,
    pub end: u64,
    pub destination: String,
    pub target: Option<ResolvedLinkTargetInfo>,
}

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Record)]
pub struct ParagraphInfo {
    pub start: u64,
    pub end: u64,
    pub indent_level: u8,
    pub heading_level: Option<u8>,
    pub is_quote: bool,
    pub is_list_item: bool,
}

#[derive(uniffi::Object)]
pub struct MarkdownEngineHandle {
    engine: Arc<DiagramEngine>,
}

#[uniffi::export]
impl MarkdownEngineHandle {
    #[uniffi::constructor]
    pub fn new() -> Result<Arc<Self>, DiagramFailureInfo> {
        Ok(Arc::new(Self {
            engine: Arc::new(DiagramEngine::new()?),
        }))
    }

    #[uniffi::constructor]
    pub fn with_font_paths(paths: Vec<String>) -> Result<Arc<Self>, DiagramFailureInfo> {
        let paths: Vec<_> = paths.into_iter().map(PathBuf::from).collect();
        Ok(Arc::new(Self {
            engine: Arc::new(DiagramEngine::with_font_paths(&paths)?),
        }))
    }

    pub fn prepare_markdown(
        &self,
        source: String,
        mmd: bool,
        dark: bool,
        content_width: f64,
        compact: bool,
        base_dir: Option<String>,
    ) -> PreparedMarkdownInfo {
        let document = parser::parse_document(&source, mmd);
        let width = (content_width - if compact { 8.0 } else { 46.0 }).max(200.0);
        let base = base_dir.as_deref().map(Path::new);
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let home = home.as_deref().or(base).unwrap_or_else(|| Path::new("."));
        let rich = |block: parser::RichTextBlock| rich_text(block, base, home);
        let cell = |cell: parser::TableCell| {
            rich(parser::RichTextBlock {
                text: cell.text,
                spans: cell.spans,
                links: cell.links,
                paragraphs: Vec::new(),
            })
        };
        let blocks = document
            .blocks
            .into_iter()
            .map(|block| match block {
                parser::ParsedBlock::RichText(block) => {
                    MarkdownBlockInfo::RichText { block: rich(block) }
                }
                parser::ParsedBlock::Callout(callout) => MarkdownBlockInfo::Callout {
                    kind: callout.kind,
                    custom_title: callout.custom_title,
                    body: rich(callout.body),
                },
                parser::ParsedBlock::Code(code) => MarkdownBlockInfo::Code {
                    syntax_tokens: syntax::highlight(code.language.as_deref(), &code.code),
                    language: code.language,
                    code: code.code,
                    closed: code.closed,
                },
                parser::ParsedBlock::Table(table) => MarkdownBlockInfo::Table {
                    alignments: table
                        .alignments
                        .into_iter()
                        .map(|alignment| match alignment {
                            parser::TableAlignment::Left => TableAlignmentInfo::Left,
                            parser::TableAlignment::Center => TableAlignmentInfo::Center,
                            parser::TableAlignment::Right => TableAlignmentInfo::Right,
                        })
                        .collect(),
                    headers: table.headers.into_iter().map(cell).collect(),
                    rows: table
                        .rows
                        .into_iter()
                        .map(|row| row.into_iter().map(cell).collect())
                        .collect(),
                },
                parser::ParsedBlock::Diagram(diagram) => {
                    let rendering = match self.render(&diagram.source, width, dark, &[]) {
                        Ok(data) => DiagramRenderingInfo::Scene { data },
                        Err(error) => DiagramRenderingInfo::Failure { error },
                    };
                    MarkdownBlockInfo::Diagram {
                        ordinal: diagram.ordinal as u64,
                        source: diagram.source,
                        standalone: diagram.standalone,
                        rendering,
                    }
                }
                parser::ParsedBlock::Rule => MarkdownBlockInfo::Rule,
            })
            .collect();
        PreparedMarkdownInfo {
            frontmatter: document
                .frontmatter
                .into_iter()
                .map(|(key, value)| FrontmatterEntryInfo { key, value })
                .collect(),
            blocks,
        }
    }

    pub fn render_mermaid_diagram(
        &self,
        source: String,
        width: f64,
        dark: bool,
        collapsed: Vec<String>,
    ) -> Result<SceneData, DiagramFailureInfo> {
        self.render(&source, width, dark, &collapsed)
    }
}

impl MarkdownEngineHandle {
    fn render(
        &self,
        source: &str,
        width: f64,
        dark: bool,
        collapsed: &[String],
    ) -> Result<SceneData, DiagramFailureInfo> {
        let theme = if dark { Theme::Dark } else { Theme::Light };
        self.engine
            .render_block(source, true, 1, width, theme, collapsed)
            .map(Into::into)
            .map_err(Into::into)
    }
}

fn rich_text(
    mut block: parser::RichTextBlock,
    base: Option<&Path>,
    home: &Path,
) -> RichTextBlockInfo {
    for path in location::find_paths(&block.text, base) {
        if !block
            .links
            .iter()
            .any(|link| path.start_char < link.end && path.end_char > link.start)
        {
            block.links.push(parser::LinkSpan {
                start: path.start_char,
                end: path.end_char,
                destination: path.raw,
            });
        }
    }
    block.links.sort_by_key(|link| link.start);
    RichTextBlockInfo {
        spans: block
            .spans
            .into_iter()
            .map(|span| InlineSpanInfo {
                start: span.start as u64,
                end: span.end as u64,
                kind: match span.kind {
                    parser::InlineStyleKind::Heading(level) => InlineStyleInfo::Heading { level },
                    parser::InlineStyleKind::Bold => InlineStyleInfo::Bold,
                    parser::InlineStyleKind::Italic => InlineStyleInfo::Italic,
                    parser::InlineStyleKind::Strikethrough => InlineStyleInfo::Strikethrough,
                    parser::InlineStyleKind::InlineCode => InlineStyleInfo::InlineCode,
                    parser::InlineStyleKind::Link => InlineStyleInfo::Link,
                    parser::InlineStyleKind::Quote => InlineStyleInfo::Quote,
                    parser::InlineStyleKind::Muted => InlineStyleInfo::Muted,
                    parser::InlineStyleKind::TaskChecked => InlineStyleInfo::TaskChecked,
                    parser::InlineStyleKind::TaskUnchecked => InlineStyleInfo::TaskUnchecked,
                },
            })
            .collect(),
        links: block
            .links
            .into_iter()
            .map(|link| LinkSpanInfo {
                start: link.start as u64,
                end: link.end as u64,
                target: location::resolve(&link.destination, base, home),
                destination: link.destination,
            })
            .collect(),
        paragraphs: block
            .paragraphs
            .into_iter()
            .map(|paragraph| ParagraphInfo {
                start: paragraph.start as u64,
                end: paragraph.end as u64,
                indent_level: paragraph.indent_level,
                heading_level: paragraph.heading_level,
                is_quote: paragraph.is_quote,
                is_list_item: paragraph.is_list_item,
            })
            .collect(),
        text: block.text,
    }
}
