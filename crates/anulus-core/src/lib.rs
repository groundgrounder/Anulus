//! Runtime, configuration, routing, ledger, statistics, and guards for the Anulus host.

#![forbid(unsafe_code)]

pub mod bus;
pub mod config;
pub mod daemon;
pub mod document;
pub mod engine_catalog;
pub mod engines;
pub mod guardrails;
pub mod ledger;
pub mod orchestrator;
mod paths;
pub mod routing;
pub mod session_history;
pub mod stats;

pub use anulus_agent as agent;
pub use config::{
    Config, DiscoveredProtocolAgent, ExecutionWorkspaceConfigEntry, HomeMode, HostDaemonConfig,
    HostNetworkConfig, HostUiClosePolicy, PeerConfig, PeerTransport, ProtocolAgentPreset,
    ProtocolKind, ProtocolPermissionMode, RuntimeSettings, TuiConfig, TuiGraphicsProtocol,
    TuiKeymapMode, TuiLanguage, WorkspaceConfigEntry, WorkspacesConfig, build_agent_search_paths,
    discover_protocol_agents, protocol_agent_presets, resolve_default_config_path,
    resolve_default_data_dir,
};
pub use daemon::{PeerSummary, SessionEventSubscription};
pub use engine_catalog::{EngineCatalogEntry, EngineCatalogStore};
pub use engines::EngineAdapter;
pub use guardrails::{BriefVersion, ErrorCode, GuardrailError, WorkspaceLockTable};
pub use ledger::{AccessMode, Event, EventKind, Plan, ReasonCode, Usage};
pub use orchestrator::{
    AnulusHost, BatchOverview, FederationOverview, HostOverview, HostOverviewUpdate,
    HostSessionEvent, PeerConnectionStatus, PendingDispatch, ProtocolSessionOverview,
    QueuedUserTurn, SessionExit, SessionOverview, TaskOverview, TurnOrigin, UndeliveredReceipt,
    WorkspaceOverview, format_peer_session_id, format_role_workspace_key, parse_peer_session_id,
};
pub use paths::normalize_lexical_absolute;
pub use routing::{
    ProfileDescriptions, RECOMMENDED_PROFILES, REQUIRED_PROFILES, StackCandidate,
    default_profile_description,
};
pub use session_history::{
    HistorySessionStatus, SessionHistoryEntry, SessionOpeningMeta, SessionOrigin,
    trim_transcript_json,
};
pub use stats::{StatsFilter, StatsReport};

use serde::{Deserialize, Serialize};
use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Role {
    L1,
    L2Interactive,
    L2Handoff,
    L3,
    Verify,
}

impl Role {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::L1 => "L1",
            Self::L2Interactive => "L2_INTERACTIVE",
            Self::L2Handoff => "L2_HANDOFF",
            Self::L3 => "L3",
            Self::Verify => "VERIFY",
        }
    }
}

impl fmt::Display for Role {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InvalidRole;

impl fmt::Display for InvalidRole {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("unknown Anulus role")
    }
}

impl std::error::Error for InvalidRole {}

impl FromStr for Role {
    type Err = InvalidRole;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "L1" => Ok(Self::L1),
            "L2_INTERACTIVE" => Ok(Self::L2Interactive),
            "L2_HANDOFF" => Ok(Self::L2Handoff),
            "L3" => Ok(Self::L3),
            "VERIFY" => Ok(Self::Verify),
            _ => Err(InvalidRole),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_roles_round_trip() {
        for (role, wire_name) in [
            (Role::L1, "L1"),
            (Role::L2Interactive, "L2_INTERACTIVE"),
            (Role::L2Handoff, "L2_HANDOFF"),
            (Role::L3, "L3"),
            (Role::Verify, "VERIFY"),
        ] {
            assert_eq!(role.to_string(), wire_name);
            assert_eq!(wire_name.parse(), Ok(role));
        }
        assert_eq!("l3".parse::<Role>(), Err(InvalidRole));
    }
}
