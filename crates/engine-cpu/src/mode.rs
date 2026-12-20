//! The thread-affinity setting: which cores the engine's task pools may use.

use serde::{Deserialize, Serialize};
use std::{fmt, num::NonZeroUsize, str::FromStr};

/// How the engine's task-pool worker threads are placed on CPU cores.
///
/// Serialized in JSON as a lowercase string (`"auto"`, `"all"`, `"performance"`,
/// `"efficiency"`, `"physical"`) or as `{"count": n}` with `n >= 1`. The text form
/// ([`FromStr`], [`Display`](fmt::Display)) spells the count mode `count(n)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum AffinityMode {
    /// Chosen from the detected architecture at start-up (see `docs/threading.md`).
    #[default]
    Auto,
    /// Every allowed logical core, no pinning: bevy's default pools.
    All,
    /// `n` compute threads, each pinned to a distinct logical core picked at
    /// random from the allowed set (clamped to its size; the seed is logged).
    Count(NonZeroUsize),
    /// Compute threads restricted, as a set, to the performance cores.
    Performance,
    /// Compute threads restricted, as a set, to the efficiency cores.
    Efficiency,
    /// One compute thread per physical core, pinned to one logical sibling.
    Physical,
}

impl fmt::Display for AffinityMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auto => f.write_str("auto"),
            Self::All => f.write_str("all"),
            Self::Count(n) => write!(f, "count({n})"),
            Self::Performance => f.write_str("performance"),
            Self::Efficiency => f.write_str("efficiency"),
            Self::Physical => f.write_str("physical"),
        }
    }
}

/// A text value that is not a thread-affinity mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseModeError(String);

impl fmt::Display for ParseModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid thread affinity {:?}: expected auto, all, performance, efficiency, physical or count(n) with n >= 1",
            self.0
        )
    }
}

impl std::error::Error for ParseModeError {}

impl FromStr for AffinityMode {
    type Err = ParseModeError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || ParseModeError(text.to_owned());
        Ok(match text.trim() {
            "auto" => Self::Auto,
            "all" => Self::All,
            "performance" => Self::Performance,
            "efficiency" => Self::Efficiency,
            "physical" => Self::Physical,
            other => {
                let inner = other
                    .strip_prefix("count(")
                    .and_then(|rest| rest.strip_suffix(')'))
                    .ok_or_else(invalid)?;
                Self::Count(inner.trim().parse().map_err(|_| invalid())?)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips_and_rejects_zero() {
        for mode in [
            "auto",
            "all",
            "performance",
            "efficiency",
            "physical",
            "count(6)",
        ] {
            assert_eq!(mode.parse::<AffinityMode>().unwrap().to_string(), mode);
        }
        assert!("count(0)".parse::<AffinityMode>().is_err());
        assert!("count()".parse::<AffinityMode>().is_err());
        assert!("fast".parse::<AffinityMode>().is_err());
    }
}
