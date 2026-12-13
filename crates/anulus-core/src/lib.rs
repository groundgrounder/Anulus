//! Shared identity types for the Anulus host and its adapters.

use std::{fmt, str::FromStr};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
