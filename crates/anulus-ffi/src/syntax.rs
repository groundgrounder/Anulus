use anulus_core::document::syntax as core_syntax;

#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum SyntaxTokenKind {
    Keyword,
    String,
    Comment,
    Number,
    Heading,
}

impl From<core_syntax::SyntaxTokenKind> for SyntaxTokenKind {
    fn from(kind: core_syntax::SyntaxTokenKind) -> Self {
        match kind {
            core_syntax::SyntaxTokenKind::Keyword => Self::Keyword,
            core_syntax::SyntaxTokenKind::String => Self::String,
            core_syntax::SyntaxTokenKind::Comment => Self::Comment,
            core_syntax::SyntaxTokenKind::Number => Self::Number,
            core_syntax::SyntaxTokenKind::Heading => Self::Heading,
        }
    }
}

/// Offsets count Unicode scalar values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Record)]
pub struct SyntaxTokenInfo {
    pub kind: SyntaxTokenKind,
    pub start: u64,
    pub end: u64,
}

#[uniffi::export]
pub fn highlight_syntax(language: Option<String>, source: String) -> Vec<SyntaxTokenInfo> {
    highlight(language.as_deref(), &source)
}

pub(crate) fn highlight(language: Option<&str>, source: &str) -> Vec<SyntaxTokenInfo> {
    core_syntax::spans_for_language(language, source)
        .into_iter()
        .map(|(kind, start, end)| SyntaxTokenInfo {
            kind: kind.into(),
            start: start as u64,
            end: end as u64,
        })
        .collect()
}
