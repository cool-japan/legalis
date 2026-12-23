//! Ballots and vote counting for [`LegalAgentSociety`].
//!
//! Every registered agent casts at most one ballot per issue: a ranking of
//! options, best first (a single choice is a ranking of one). A later
//! ballot replaces the agent's earlier one. A count needs a quorum: by
//! default more than half of the registered agents must have voted
//! ([`LegalAgentSociety::set_quorum`] changes it).
//!
//! Rules:
//!
//! - [`VotingRule::Plurality`]: an option scores one point per ballot that
//!   ranks it first.
//! - [`VotingRule::Borda`]: Borda count (de Borda 1781, "Mémoire sur les
//!   élections au scrutin"): with `m` options on the ballots, the option a
//!   ballot ranks `k`-th (from 0) scores `m - 1 - k` points; options a
//!   ballot leaves out score 0 from it (the "truncated" Borda count for
//!   partial rankings).
//!
//! The option with the highest score wins. Several options with the
//! highest score are a [`VoteOutcome::Tie`]: no option is chosen for them.

use super::LegalAgentSociety;
use std::collections::{BTreeMap, BTreeSet};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// How ballots are counted (see the [module documentation](self)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum VotingRule {
    /// One point for each first preference.
    Plurality,
    /// Borda count over the rankings.
    Borda,
}

/// Result of a count.
#[derive(Debug, Clone, PartialEq)]
pub enum VoteOutcome {
    /// One option has the highest score.
    Winner {
        /// The winning option.
        option: String,
        /// Every option's score, ordered by option.
        scores: BTreeMap<String, u64>,
    },
    /// Several options share the highest score.
    Tie {
        /// The tied options, ordered.
        options: Vec<String>,
        /// Every option's score, ordered by option.
        scores: BTreeMap<String, u64>,
    },
}

impl VoteOutcome {
    /// The winning option, if one option has the highest score.
    pub fn winner(&self) -> Option<&str> {
        match self {
            Self::Winner { option, .. } => Some(option),
            Self::Tie { .. } => None,
        }
    }
}

/// Why a ballot or a count was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VotingError {
    /// The voter is not a registered agent.
    #[error("agent {0} is not registered in the society")]
    UnknownAgent(String),
    /// The ballot ranks no option.
    #[error("the ballot ranks no option")]
    EmptyBallot,
    /// The ballot ranks an option twice.
    #[error("the ballot ranks option {0} twice")]
    DuplicateOption(String),
    /// Nobody voted on the issue.
    #[error("no ballots on issue {0}")]
    NoBallots(String),
    /// Too few registered agents voted.
    #[error("{cast} ballots cast, {required} required")]
    NoQuorum {
        /// Ballots of registered agents.
        cast: usize,
        /// The quorum.
        required: usize,
    },
}

impl LegalAgentSociety {
    fn is_registered(&self, agent_id: &str) -> bool {
        self.agents.iter().any(|a| a == agent_id)
    }

    fn registered_count(&self) -> usize {
        self.agents.iter().collect::<BTreeSet<_>>().len()
    }

    /// Casts `agent_id`'s single-choice ballot on `issue`, replacing an
    /// earlier ballot of the agent.
    ///
    /// # Errors
    ///
    /// [`VotingError::UnknownAgent`] for an unregistered voter.
    pub fn cast_ballot(
        &mut self,
        agent_id: &str,
        issue: &str,
        option: impl Into<String>,
    ) -> Result<(), VotingError> {
        self.cast_ranked_ballot(agent_id, issue, vec![option.into()])
    }

    /// Casts `agent_id`'s ranked ballot on `issue` (best first), replacing
    /// an earlier ballot of the agent.
    ///
    /// # Errors
    ///
    /// [`VotingError::UnknownAgent`], [`VotingError::EmptyBallot`] or
    /// [`VotingError::DuplicateOption`].
    pub fn cast_ranked_ballot(
        &mut self,
        agent_id: &str,
        issue: &str,
        ranking: Vec<String>,
    ) -> Result<(), VotingError> {
        if !self.is_registered(agent_id) {
            return Err(VotingError::UnknownAgent(agent_id.to_string()));
        }
        if ranking.is_empty() {
            return Err(VotingError::EmptyBallot);
        }
        let mut seen = BTreeSet::new();
        for option in &ranking {
            if !seen.insert(option.as_str()) {
                return Err(VotingError::DuplicateOption(option.clone()));
            }
        }
        self.ballots
            .entry(issue.to_string())
            .or_default()
            .insert(agent_id.to_string(), ranking);
        Ok(())
    }

    /// Sets the quorum: the number of registered agents that must have
    /// voted on an issue before it is counted. `None` restores the default,
    /// more than half of the registered agents.
    pub fn set_quorum(&mut self, quorum: Option<usize>) {
        self.quorum = quorum;
    }

    /// The quorum in force.
    pub fn quorum(&self) -> usize {
        self.quorum
            .unwrap_or_else(|| self.registered_count() / 2 + 1)
    }

    /// Counts the ballots on `issue` under `rule`. Ballots of agents that
    /// are no longer registered are not counted.
    ///
    /// # Errors
    ///
    /// [`VotingError::NoBallots`] or [`VotingError::NoQuorum`].
    pub fn tally(&self, issue: &str, rule: VotingRule) -> Result<VoteOutcome, VotingError> {
        let ballots: Vec<&Vec<String>> = self
            .ballots
            .get(issue)
            .map(|by_agent| {
                by_agent
                    .iter()
                    .filter(|(agent, _)| self.is_registered(agent))
                    .map(|(_, ranking)| ranking)
                    .collect()
            })
            .unwrap_or_default();
        if ballots.is_empty() {
            return Err(VotingError::NoBallots(issue.to_string()));
        }
        let required = self.quorum();
        if ballots.len() < required {
            return Err(VotingError::NoQuorum {
                cast: ballots.len(),
                required,
            });
        }
        let options: BTreeSet<&String> = ballots.iter().flat_map(|b| b.iter()).collect();
        let m = options.len() as u64;
        let mut scores: BTreeMap<String, u64> = options.iter().map(|o| ((*o).clone(), 0)).collect();
        for ballot in &ballots {
            match rule {
                VotingRule::Plurality => {
                    if let Some(first) = ballot.first()
                        && let Some(score) = scores.get_mut(first)
                    {
                        *score += 1;
                    }
                }
                VotingRule::Borda => {
                    for (k, option) in ballot.iter().enumerate() {
                        if let Some(score) = scores.get_mut(option) {
                            *score += m - 1 - k as u64;
                        }
                    }
                }
            }
        }
        let best = scores.values().copied().max().unwrap_or(0);
        let top: Vec<String> = scores
            .iter()
            .filter(|(_, s)| **s == best)
            .map(|(o, _)| o.clone())
            .collect();
        Ok(match <[String; 1]>::try_from(top) {
            Ok([option]) => VoteOutcome::Winner { option, scores },
            Err(options) => VoteOutcome::Tie { options, scores },
        })
    }

    /// Resolves `issue` by plurality vote among the registered agents'
    /// ballots ([`Self::cast_ballot`]).
    ///
    /// `None` when nobody voted, the quorum is not met or the vote is tied;
    /// [`Self::tally`] says which and gives the scores.
    pub fn resolve_conflict(&self, issue: &str) -> Option<String> {
        self.tally(issue, VotingRule::Plurality)
            .ok()
            .and_then(|outcome| outcome.winner().map(str::to_string))
    }
}
