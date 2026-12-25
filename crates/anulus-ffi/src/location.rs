use anulus_core::document::location::{self as core_location, ResolvedLinkTarget};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum ResolvedLinkTargetInfo {
    ExternalUri {
        uri: String,
    },
    LocalPath {
        path: String,
        line: Option<u64>,
        col: Option<u64>,
    },
}

#[uniffi::export]
pub fn resolve_link_target(
    destination: String,
    base_dir: Option<String>,
    home_dir: String,
) -> Option<ResolvedLinkTargetInfo> {
    resolve(
        &destination,
        base_dir.as_deref().map(Path::new),
        Path::new(&home_dir),
    )
}

pub(crate) fn resolve(
    destination: &str,
    base_dir: Option<&Path>,
    home_dir: &Path,
) -> Option<ResolvedLinkTargetInfo> {
    core_location::resolve_markdown_link_target(destination, base_dir, home_dir).map(|target| {
        match target {
            ResolvedLinkTarget::ExternalUri(uri) => ResolvedLinkTargetInfo::ExternalUri { uri },
            ResolvedLinkTarget::LocalPath(loc) => ResolvedLinkTargetInfo::LocalPath {
                path: loc.path.to_string_lossy().into_owned(),
                line: loc.line.map(|n| n as u64),
                col: loc.col.map(|n| n as u64),
            },
        }
    })
}
