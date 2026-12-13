use serde::{Deserialize, Serialize};

/// Lightweight host-side approval indicator setting.
/// Routine permissions belong to each CLI's native flags; the host never sends
/// approval keystrokes to a PTY.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct ApprovalConfig {
    pub indicator: bool,
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self { indicator: true }
    }
}
