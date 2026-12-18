//! Typed bindings for the desktop host and read-only rendering.

uniffi::setup_scaffolding!();

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum AnulusFfiError {
    #[error("{message}")]
    Invalid { message: String },
    #[error("{code}: {message}")]
    Guardrail {
        code: String,
        message: String,
        next_brief_version: Option<u64>,
    },
    #[error("{message}")]
    Operation { message: String },
    #[error("host is closed")]
    Closed,
}

impl AnulusFfiError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Invalid {
            message: message.into(),
        }
    }

    fn operation(message: impl Into<String>) -> Self {
        Self::Operation {
            message: message.into(),
        }
    }
}

mod events;
mod host;
mod location;
mod markdown;
mod models;
mod scene;
mod scrub;
mod settings;
mod stats;
mod syntax;
mod transcript;
mod utilities;

pub use events::*;
pub use host::*;
pub use location::{ResolvedLinkTargetInfo, resolve_link_target};
pub use markdown::*;
pub use models::*;
pub use scene::*;
pub use settings::*;
pub use stats::*;
pub use syntax::{SyntaxTokenInfo, SyntaxTokenKind, highlight_syntax};
pub use transcript::*;
pub use utilities::*;
