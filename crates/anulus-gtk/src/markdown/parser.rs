use super::theme::CalloutKind;
use anulus_core::document::markdown_parser as core;

pub use core::{
    CodeBlockData, DiagramBlockData, InlineSpan, InlineStyleKind, LinkSpan, ParagraphMeta,
    RichTextBlock, TableAlignment, TableCell, TableData,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedDocument {
    pub frontmatter: Vec<(String, String)>,
    pub blocks: Vec<ParsedBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedBlock {
    RichText(RichTextBlock),
    Callout(CalloutBlock),
    Code(CodeBlockData),
    Table(TableData),
    Diagram(DiagramBlockData),
    Rule,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CalloutBlock {
    pub kind: CalloutKind,
    pub custom_title: Option<String>,
    pub body: RichTextBlock,
}

fn convert_callout_kind(kind: core::CalloutKind) -> CalloutKind {
    let tag = match kind {
        core::CalloutKind::Note => "NOTE",
        core::CalloutKind::Tip => "TIP",
        core::CalloutKind::Important => "IMPORTANT",
        core::CalloutKind::Warning => "WARNING",
        core::CalloutKind::Caution => "CAUTION",
    };
    CalloutKind::parse_tag(tag).expect("core callout tag matches theme callout kind")
}

pub fn parse_document(source: &str, mmd: bool) -> ParsedDocument {
    let doc = core::parse_document(source, mmd);
    ParsedDocument {
        frontmatter: doc.frontmatter,
        blocks: doc
            .blocks
            .into_iter()
            .map(|block| match block {
                core::ParsedBlock::RichText(rich) => ParsedBlock::RichText(rich),
                core::ParsedBlock::Callout(callout) => ParsedBlock::Callout(CalloutBlock {
                    kind: convert_callout_kind(callout.kind),
                    custom_title: callout.custom_title,
                    body: callout.body,
                }),
                core::ParsedBlock::Code(code) => ParsedBlock::Code(code),
                core::ParsedBlock::Table(table) => ParsedBlock::Table(table),
                core::ParsedBlock::Diagram(diagram) => ParsedBlock::Diagram(diagram),
                core::ParsedBlock::Rule => ParsedBlock::Rule,
            })
            .collect(),
    }
}
