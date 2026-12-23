//! Validation, random sampling and the policy-gradient policy of the
//! reinforcement-learning agent.
//!
//! - **Q-learning** (Watkins & Dayan 1992, "Q-learning", *Machine
//!   Learning* 8): `Q(s,a) += alpha * (r + gamma * max_a' Q(s',a') - Q(s,a))`,
//!   with no bootstrap term on a terminal transition.
//! - **Epsilon-greedy action selection** (Sutton & Barto, *Reinforcement
//!   Learning: An Introduction*, 2nd ed., section 2.2): with probability
//!   epsilon a uniformly random action, otherwise an action with the highest
//!   Q-value, ties broken uniformly at random.
//! - **Experience replay** (Lin 1992; Mnih et al. 2015): a batch is a
//!   uniform random sample without replacement (partial Fisher–Yates
//!   shuffle).
//! - **REINFORCE with a tabular softmax policy** (Williams 1992; Sutton &
//!   Barto section 13.3): preferences `theta(s, .)`, policy
//!   `pi(a|s) = exp(theta(s,a)) / sum_b exp(theta(s,b))`, and the update
//!   `theta(s,b) += alpha * advantage * (1[b = a] - pi(b|s))` for every
//!   action `b`, the gradient of `ln pi(a|s)`.
//!
//! States are keyed by their components rounded to two decimals, as the
//! Q-table always was.
//!
//! Randomness comes from [`SimRng`]: pass one to the `*_with` methods for
//! reproducible runs, or seed the agent / buffer
//! ([`ReinforcementLearningAgent::with_seed`],
//! [`ExperienceReplayBuffer::with_seed`]). Without a seed the generator is
//! seeded from system entropy when first needed.

use super::{Experience, ExperienceReplayBuffer, ReinforcementLearningAgent};
use crate::sim_rng::SimRng;
use std::sync::{Mutex, MutexGuard};

/// Why a reinforcement-learning operation was refused.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum RlError {
    /// The agent has no actions.
    #[error("the agent has no actions")]
    NoActions,
    /// The action index is out of range.
    #[error("action {action} is out of range (the agent has {num_actions} actions)")]
    ActionOutOfRange {
        /// The action given.
        action: usize,
        /// The number of actions.
        num_actions: usize,
    },
    /// A state has a different number of components than the agent's
    /// states.
    #[error("state has {found} components, expected {expected}")]
    StateDimension {
        /// The dimension the agent learned first.
        expected: usize,
        /// The dimension given.
        found: usize,
    },
    /// A reward, advantage or state component is NaN or infinite.
    #[error("{0} is not finite")]
    NonFinite(&'static str),
    /// No random generator could be seeded from system entropy.
    #[error("system entropy is unavailable: {0}")]
    EntropyUnavailable(String),
}

/// A generator slot that is seeded from system entropy on first use.
pub(crate) type RngSlot = Mutex<Option<SimRng>>;

pub(crate) fn seeded_slot(seed: u64) -> RngSlot {
    Mutex::new(Some(SimRng::seed_from_u64(seed)))
}

pub(crate) fn entropy_slot() -> RngSlot {
    Mutex::new(SimRng::from_system_entropy().ok())
}

pub(crate) fn clone_slot(slot: &RngSlot) -> RngSlot {
    Mutex::new(lock(slot).clone())
}

fn lock(slot: &RngSlot) -> MutexGuard<'_, Option<SimRng>> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Runs `f` with the slot's generator, seeding it from system entropy if
/// it has none.
fn with_slot<T>(slot: &RngSlot, f: impl FnOnce(&mut SimRng) -> T) -> Result<T, RlError> {
    let mut guard = lock(slot);
    if guard.is_none() {
        *guard = Some(
            SimRng::from_system_entropy()
                .map_err(|e| RlError::EntropyUnavailable(e.to_string()))?,
        );
    }
    match guard.as_mut() {
        Some(rng) => Ok(f(rng)),
        None => Err(RlError::EntropyUnavailable("no generator".to_string())),
    }
}

/// Uniform random sample of `k` distinct indices of `0..len`, in random
/// order (partial Fisher–Yates; Knuth, TAOCP vol. 2, algorithm 3.4.2P).
pub(crate) fn sample_indices(len: usize, k: usize, rng: &mut SimRng) -> Vec<usize> {
    let k = k.min(len);
    let mut idx: Vec<usize> = (0..len).collect();
    for i in 0..k {
        let j = i + rng.gen_index(len - i).unwrap_or(0);
        idx.swap(i, j);
    }
    idx.truncate(k);
    idx
}

impl ExperienceReplayBuffer {
    /// A buffer whose sampling is reproducible from `seed`.
    pub fn with_seed(capacity: usize, seed: u64) -> Self {
        let mut buffer = Self::new(capacity);
        buffer.rng = seeded_slot(seed);
        buffer
    }

    /// A uniform random sample of `min(batch_size, len)` distinct
    /// experiences, in random order, drawn with `rng`.
    pub fn sample_with(&self, batch_size: usize, rng: &mut SimRng) -> Vec<&Experience> {
        sample_indices(self.buffer.len(), batch_size, rng)
            .into_iter()
            .filter_map(|i| self.buffer.get(i))
            .collect()
    }

    /// [`Self::sample_with`] with the buffer's own generator.
    ///
    /// # Errors
    ///
    /// [`RlError::EntropyUnavailable`] when the buffer was not seeded and
    /// system entropy cannot seed it.
    pub fn try_sample(&self, batch_size: usize) -> Result<Vec<&Experience>, RlError> {
        let indices = with_slot(&self.rng, |rng| {
            sample_indices(self.buffer.len(), batch_size, rng)
        })?;
        Ok(indices
            .into_iter()
            .filter_map(|i| self.buffer.get(i))
            .collect())
    }
}

fn softmax(preferences: &[f64]) -> Vec<f64> {
    let max = preferences
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let exps: Vec<f64> = preferences.iter().map(|p| (p - max).exp()).collect();
    let total: f64 = exps.iter().sum();
    exps.into_iter().map(|e| e / total).collect()
}

impl ReinforcementLearningAgent {
    /// An agent whose exploration and replay sampling are reproducible from
    /// `seed`.
    pub fn with_seed(id: String, num_actions: usize, buffer_capacity: usize, seed: u64) -> Self {
        let mut agent = Self::new(id, num_actions, buffer_capacity);
        agent.rng = seeded_slot(seed);
        agent.replay_buffer.rng = seeded_slot(seed ^ 0x5eed_5eed_5eed_5eed);
        agent
    }

    /// The number of actions.
    pub fn num_actions(&self) -> usize {
        self.num_actions
    }

    /// The Q-values learned for `state`, if any.
    pub fn q_values(&self, state: &[f64]) -> Option<&[f64]> {
        self.q_table.get(&Self::state_key(state)).map(Vec::as_slice)
    }

    fn check_state(&self, state: &[f64]) -> Result<(), RlError> {
        if state.iter().any(|x| !x.is_finite()) {
            return Err(RlError::NonFinite("state component"));
        }
        if let Some(expected) = self.state_dim
            && state.len() != expected
        {
            return Err(RlError::StateDimension {
                expected,
                found: state.len(),
            });
        }
        Ok(())
    }

    fn check_action(&self, action: usize) -> Result<(), RlError> {
        if self.num_actions == 0 {
            return Err(RlError::NoActions);
        }
        if action >= self.num_actions {
            return Err(RlError::ActionOutOfRange {
                action,
                num_actions: self.num_actions,
            });
        }
        Ok(())
    }

    pub(super) fn validate(&self, experience: &Experience) -> Result<(), RlError> {
        self.check_action(experience.action)?;
        if !experience.reward.is_finite() {
            return Err(RlError::NonFinite("reward"));
        }
        self.check_state(&experience.state)?;
        self.check_state(&experience.next_state)?;
        if experience.state.len() != experience.next_state.len() {
            return Err(RlError::StateDimension {
                expected: experience.state.len(),
                found: experience.next_state.len(),
            });
        }
        Ok(())
    }

    /// Applies the Q-learning update of `experience` and stores it in the
    /// replay buffer.
    ///
    /// # Errors
    ///
    /// [`RlError::NoActions`], [`RlError::ActionOutOfRange`],
    /// [`RlError::NonFinite`] or [`RlError::StateDimension`] (the first
    /// experience fixes the state dimension); nothing is learned or stored
    /// then.
    pub fn try_learn_from_experience(&mut self, experience: Experience) -> Result<(), RlError> {
        self.validate(&experience)?;
        self.state_dim = Some(experience.state.len());
        self.apply_q_update(&experience);
        self.replay_buffer.add(experience);
        Ok(())
    }

    /// The Q-learning update of a validated experience.
    pub(super) fn apply_q_update(&mut self, experience: &Experience) {
        let n = self.num_actions;
        let next_key = Self::state_key(&experience.next_state);
        let max_next_q = self
            .q_table
            .get(&next_key)
            .map(|q| q.iter().copied().fold(f64::NEG_INFINITY, f64::max))
            .unwrap_or(0.0);
        let target = experience.reward
            + if experience.done {
                0.0
            } else {
                self.discount_factor * max_next_q
            };
        let lr = self.learning_rate;
        let q_values = self
            .q_table
            .entry(Self::state_key(&experience.state))
            .or_insert_with(|| vec![0.0; n]);
        if let Some(q) = q_values.get_mut(experience.action) {
            *q += lr * (target - *q);
        }
    }

    /// Trains on a uniform random batch of `batch_size` stored experiences
    /// and returns how many were replayed.
    ///
    /// # Errors
    ///
    /// [`RlError::EntropyUnavailable`] when the agent was not seeded and
    /// system entropy cannot seed it.
    pub fn try_train_on_batch(&mut self, batch_size: usize) -> Result<usize, RlError> {
        let indices = with_slot(&self.rng, |rng| {
            sample_indices(self.replay_buffer.len(), batch_size, rng)
        })?;
        let batch: Vec<Experience> = indices
            .into_iter()
            .filter_map(|i| self.replay_buffer.buffer.get(i).cloned())
            .collect();
        for experience in &batch {
            self.apply_q_update(experience);
        }
        Ok(batch.len())
    }

    /// Epsilon-greedy action for `state`, drawn with `rng`.
    ///
    /// # Errors
    ///
    /// [`RlError::NoActions`], or [`RlError::NonFinite`] /
    /// [`RlError::StateDimension`] for an invalid state.
    pub fn try_choose_action_with(
        &self,
        state: &[f64],
        rng: &mut SimRng,
    ) -> Result<usize, RlError> {
        if self.num_actions == 0 {
            return Err(RlError::NoActions);
        }
        self.check_state(state)?;
        let explore = rng.gen_bool(self.epsilon.clamp(0.0, 1.0)).unwrap_or(false);
        if explore {
            return Ok(rng.gen_index(self.num_actions).unwrap_or(0));
        }
        let best: Vec<usize> = match self.q_table.get(&Self::state_key(state)) {
            Some(q) => {
                let max = q.iter().copied().fold(f64::NEG_INFINITY, f64::max);
                q.iter()
                    .enumerate()
                    .filter(|(_, v)| **v == max)
                    .map(|(i, _)| i)
                    .collect()
            }
            None => (0..self.num_actions).collect(),
        };
        Ok(rng.choose(&best).copied().unwrap_or(0))
    }

    /// [`Self::try_choose_action_with`] with the agent's own generator.
    ///
    /// # Errors
    ///
    /// As [`Self::try_choose_action_with`], and
    /// [`RlError::EntropyUnavailable`] when the agent was not seeded and
    /// system entropy cannot seed it.
    pub fn try_choose_action(&self, state: &[f64]) -> Result<usize, RlError> {
        with_slot(&self.rng, |rng| self.try_choose_action_with(state, rng))?
    }

    /// The softmax policy `pi(.|state)` of the policy-gradient learner
    /// (uniform for a state it has not learned).
    pub fn policy_probabilities(&self, state: &[f64]) -> Vec<f64> {
        match self.policy.get(&Self::state_key(state)) {
            Some(theta) => softmax(theta),
            None if self.num_actions > 0 => {
                vec![1.0 / self.num_actions as f64; self.num_actions]
            }
            None => Vec::new(),
        }
    }

    /// The REINFORCE update for taking `action` in `state` with return
    /// advantage `advantage` (see the [module documentation](self)).
    ///
    /// # Errors
    ///
    /// [`RlError::NoActions`], [`RlError::ActionOutOfRange`],
    /// [`RlError::NonFinite`] or [`RlError::StateDimension`]; nothing is
    /// changed then.
    pub fn try_update_policy(
        &mut self,
        state: &[f64],
        action: usize,
        advantage: f64,
    ) -> Result<(), RlError> {
        self.check_action(action)?;
        self.check_state(state)?;
        if !advantage.is_finite() {
            return Err(RlError::NonFinite("advantage"));
        }
        let n = self.num_actions;
        let lr = self.learning_rate;
        self.state_dim.get_or_insert(state.len());
        let theta = self
            .policy
            .entry(Self::state_key(state))
            .or_insert_with(|| vec![0.0; n]);
        let pi = softmax(theta);
        for (b, (t, p)) in theta.iter_mut().zip(pi).enumerate() {
            let indicator = if b == action { 1.0 } else { 0.0 };
            *t += lr * advantage * (indicator - p);
        }
        Ok(())
    }

    /// An action drawn from the softmax policy for `state` with `rng`.
    ///
    /// # Errors
    ///
    /// [`RlError::NoActions`], or an invalid state.
    pub fn sample_policy_action_with(
        &self,
        state: &[f64],
        rng: &mut SimRng,
    ) -> Result<usize, RlError> {
        if self.num_actions == 0 {
            return Err(RlError::NoActions);
        }
        self.check_state(state)?;
        let probabilities = self.policy_probabilities(state);
        let u = rng.gen_f64();
        let mut acc = 0.0;
        for (a, p) in probabilities.iter().enumerate() {
            acc += p;
            if u < acc {
                return Ok(a);
            }
        }
        Ok(self.num_actions - 1)
    }
}
