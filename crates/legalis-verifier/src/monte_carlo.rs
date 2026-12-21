//! Monte Carlo model checking with an injectable random source.
//!
//! [`monte_carlo_verification`](crate::monte_carlo_verification) samples
//! with the thread RNG; [`monte_carlo_verification_with_rng`] takes the
//! generator, so a seeded run is reproducible.

use crate::{MarkovChain, MarkovTransition, StatisticalCheckResult};
use rand::{Rng, RngExt};

/// Monte Carlo simulation for statute verification, sampling from `rng`.
///
/// Runs `num_simulations` walks of at most `max_steps` transitions from the
/// initial state and estimates the probability of reaching an accepting
/// state (hypothesis threshold 0.5).
pub fn monte_carlo_verification_with_rng<R: Rng + ?Sized>(
    chain: &MarkovChain,
    num_simulations: usize,
    max_steps: usize,
    rng: &mut R,
) -> StatisticalCheckResult {
    let mut successes = 0;
    for _ in 0..num_simulations {
        let mut current_state = chain.initial_state.clone();
        let mut reached_accepting = false;
        for _ in 0..max_steps {
            if let Some(state) = chain.states.iter().find(|s| s.id == current_state)
                && state.accepting
            {
                reached_accepting = true;
                break;
            }
            let outgoing: Vec<&MarkovTransition> = chain
                .transitions
                .iter()
                .filter(|t| t.from == current_state)
                .collect();
            if outgoing.is_empty() {
                break;
            }
            let r: f64 = rng.random();
            let mut cumulative = 0.0;
            for transition in outgoing {
                cumulative += transition.probability;
                if r <= cumulative {
                    current_state = transition.to.clone();
                    break;
                }
            }
        }
        if reached_accepting {
            successes += 1;
        }
    }
    StatisticalCheckResult::from_samples(
        "Reachability of accepting states",
        num_simulations,
        successes,
        0.5,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MarkovChain, MarkovState, MarkovTransition};
    use rand::SeedableRng;
    use rand::rngs::StdRng;

    fn coin_chain(p_accept: f64) -> MarkovChain {
        MarkovChain::new("coin", "s1")
            .add_state(MarkovState::new("s1", "Start"))
            .add_state(MarkovState::new("s2", "Accept").accepting())
            .add_state(MarkovState::new("s3", "Reject"))
            .add_transition(MarkovTransition::new("s1", "s2", p_accept))
            .add_transition(MarkovTransition::new("s1", "s3", 1.0 - p_accept))
    }

    #[test]
    fn same_seed_same_estimate() {
        let chain = coin_chain(0.5);
        let a = monte_carlo_verification_with_rng(&chain, 500, 10, &mut StdRng::seed_from_u64(1));
        let b = monte_carlo_verification_with_rng(&chain, 500, 10, &mut StdRng::seed_from_u64(1));
        assert_eq!(a.num_successes, b.num_successes);
    }

    #[test]
    fn seeded_estimates_track_the_transition_probability() {
        let n = 4_000;
        for (seed, p) in [(5_u64, 0.5_f64), (6, 0.2), (7, 0.9)] {
            let result = monte_carlo_verification_with_rng(
                &coin_chain(p),
                n,
                10,
                &mut StdRng::seed_from_u64(seed),
            );
            assert_eq!(result.num_samples, n);
            // Six standard errors of a binomial proportion.
            let tolerance = 6.0 * (p * (1.0 - p) / n as f64).sqrt();
            assert!(
                (result.estimated_probability - p).abs() < tolerance,
                "p={p}: estimate {}",
                result.estimated_probability
            );
        }
    }

    #[test]
    fn certain_transition_always_accepts() {
        let chain = coin_chain(1.0);
        let result =
            monte_carlo_verification_with_rng(&chain, 200, 10, &mut StdRng::seed_from_u64(9));
        assert_eq!(result.num_successes, 200);
    }
}
