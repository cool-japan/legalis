//! Differential privacy: exact noise samplers, mechanisms, a privacy
//! accountant that refuses over-budget releases, and the helpers the
//! Legalis crates need (noisy counts, sums, means, histograms, clipped
//! vector sums).
//!
//! # What it is for
//!
//! A release is ε-differentially private when adding or removing (or
//! replacing, see [`Neighbouring`]) one person's record changes the
//! probability of any output by at most a factor e^ε (plus δ for
//! approximate DP). The mechanisms here achieve that by adding noise whose
//! scale is fixed by an explicit **sensitivity** (how much one record can
//! change the true answer) and an explicit privacy parameter.
//!
//! * [`sampler`]: exact samplers for the discrete Laplace and discrete
//!   Gaussian distributions (Canonne, Kamath and Steinke 2020, Algorithms
//!   1–3), with integer and rational arithmetic only.
//! * Mechanisms: [`LaplaceMechanism`] (pure ε), [`GaussianMechanism`]
//!   (ρ-zCDP, or calibrated for a target (ε, δ)), [`RandomizedResponse`]
//!   (booleans), [`PermuteAndFlip`] (the exponential mechanism for
//!   selecting one of many candidates).
//! * [`PrivacyAccountant`]: a [`PrivacyBudget`] in ε, (ε, δ) with basic or
//!   advanced composition, or ρ (zCDP); every release is charged first,
//!   and a charge that would exceed the budget is refused with
//!   [`crate::CryptoError::BudgetExhausted`] naming what was asked and what
//!   is left. Its state has a versioned byte encoding.
//! * Helpers: [`noisy_count`], [`noisy_sum`], [`noisy_mean`],
//!   [`noisy_histogram`], [`clip_l2`] and [`noisy_clipped_sum`].
//! * [`Resolution`]: real-valued data enters only through an explicit
//!   decimal fixed-point resolution; all mechanisms work on integers.
//!
//! # Security model
//!
//! **What is guaranteed.** Each release is (ε, δ)-, ε- or ρ-zCDP private
//! *per release*, for the stated neighbouring relation, *provided the
//! sensitivity you state is true*: the helpers derive it from the clamping
//! bounds they apply themselves; the raw mechanisms take it from you. The
//! accountant composes the releases charged to it (basic composition,
//! advanced composition under a fixed plan, or zCDP composition), so the
//! total guarantee of everything released against one accountant is its
//! budget.
//!
//! **Under which assumptions.** The noise is exactly distributed as the
//! analysis requires, because the samplers use only integer arithmetic on
//! uniform random integers drawn from the crate's CSPRNG (ChaCha20 seeded
//! by the operating system), so their output distribution is exact up to
//! the indistinguishability of that generator. This is the point of exact
//! sampling: textbook floating-point Laplace noise (`−b·ln(u)`) has gaps
//! and biases in its low-order bits through which the true value can be
//! recovered (Mironov, "On Significance of the Least Significant Bits for
//! Differential Privacy", CCS 2012). Privacy parameters are exact
//! multiples of a fine grid (10⁻¹⁸ for ε and ρ, 10⁻³⁶ for δ): the value
//! charged is the value used. Irrational conversions (zCDP to (ε, δ),
//! advanced composition, the Gaussian calibration for (ε, δ)) are rounded
//! to the safe side with a wide margin.
//!
//! **What is NOT protected.**
//!
//! * **Wrong bounds void the guarantee.** A sensitivity that is too small
//!   (a sum whose values were not clamped, a mean whose count is not
//!   protected, a vector that was not clipped) makes the noise too small,
//!   and nothing here can detect that.
//! * **Timing.** Exact samplers take a random number of steps, and the
//!   number depends on the value drawn (a larger noise magnitude takes
//!   longer). An observer who can time a single release learns something
//!   about the noise, and so about the true answer. Releases should not be
//!   timed by the adversary (batch them, or return them asynchronously).
//! * **The accountant's storage.** Restoring an older state refunds the
//!   budget; the byte encoding has no integrity protection. Keep it where
//!   it cannot be rolled back, or wrap it.
//! * **Repeated questions under different accountants** are not composed:
//!   one dataset needs one accountant.
//! * **Neighbouring relation.** A guarantee for add/remove is not one for
//!   replacement (twice the sensitivity for sums) and neither covers a
//!   person who contributes several records (group privacy: multiply ε by
//!   the group size).
//! * **Post-processing is free, but not undone.** The helpers' outputs can
//!   be negative or out of range; clamping them afterwards is safe, but
//!   they are not unbiased after clamping.
//!
//! # Algorithms and references
//!
//! | What | Algorithm | Reference |
//! |---|---|---|
//! | Bernoulli(exp(−γ)) | von Neumann's series | CKS20 Algorithm 1 |
//! | discrete Laplace `Lap_Z(t/s)` | geometric by rejection | CKS20 Algorithm 2 |
//! | discrete Gaussian `N_Z(0, σ²)` | Laplace proposal, rejection | CKS20 Algorithm 3 |
//! | Laplace mechanism | `Lap_Z(Δ₁/ε)` | CKS20 Lemma 29 |
//! | Gaussian mechanism | `N_Z(0, Δ₂²/(2ρ))` | CKS20 Theorems 4, 14 |
//! | randomised response | exact `Bernoulli(1/(1+e^ε))` flip | Warner 1965 |
//! | exponential mechanism | permute-and-flip | McKenna and Sheldon 2020 |
//! | zCDP conversions | ε → ½ε²; ρ → ρ + 2√(ρ ln 1/δ) | Bun and Steinke 2016, Prop. 1.3, 1.4 |
//! | advanced composition | √(2k ln 1/δ')ε₀ + kε₀(e^ε₀ − 1) | Dwork, Rothblum and Vadhan 2010 |
//!
//! CKS20 = C. Canonne, G. Kamath, T. Steinke, "The Discrete Gaussian for
//! Differential Privacy", NeurIPS 2020 (arXiv:2004.00010).
//!
//! # Encodings
//!
//! | Type | Magic |
//! |---|---|
//! | [`PrivacyAccountant`] | `LGYA` (version `0x01`; layout on [`PrivacyAccountant::to_bytes`]) |
//!
//! Privacy parameters serialise as their exact decimal text (`"0.5"`).
//!
//! # Example
//!
//! ```
//! use legalis_crypto::dp::{
//!     noisy_sum, Bounds, Epsilon, Neighbouring, Noise, PrivacyAccountant, PrivacyBudget,
//! };
//! use legalis_crypto::rand::SystemRandom;
//!
//! // One accountant per dataset, with a total budget of epsilon = 1.
//! let mut acc = PrivacyAccountant::new(PrivacyBudget::pure(Epsilon::parse("1")?))?;
//!
//! // Fines in yen, clamped to [0, 1 000 000]: sensitivity 1 000 000.
//! let fines = [12_000, 85_000, 2_500_000, 40_000];
//! let bounds = Bounds::new(0, 1_000_000)?;
//! let noisy_total = noisy_sum(&mut acc, Noise::Laplace(Epsilon::parse("0.5")?),
//!     Neighbouring::AddRemove, &fines, bounds, &mut SystemRandom)?;
//! # let _ = noisy_total;
//!
//! // The remaining budget is 0.5; a query for 0.75 is refused.
//! let refused = noisy_sum(&mut acc, Noise::Laplace(Epsilon::parse("0.75")?),
//!     Neighbouring::AddRemove, &fines, bounds, &mut SystemRandom);
//! assert!(refused.unwrap_err().is_budget_exhausted());
//! # Ok::<(), legalis_crypto::CryptoError>(())
//! ```

mod accountant;
mod convert;
mod fixed;
mod helpers;
mod mechanism;
mod param;
pub mod sampler;

pub use accountant::{
    ACCOUNTANT_MAGIC, AdvancedComposition, Charge, Composition, DP_FORMAT_VERSION,
    PrivacyAccountant, PrivacyBudget, PrivacyCost,
};
pub use convert::{pure_to_zcdp, zcdp_to_approximate};
pub use fixed::{MAX_RESOLUTION_DIGITS, Resolution};
pub use helpers::{
    Bounds, MAX_DIMENSION, Neighbouring, Noise, NoisyMean, clip_l2, noisy_clipped_sum, noisy_count,
    noisy_histogram, noisy_mean, noisy_sum,
};
pub use mechanism::{
    GaussianMechanism, LaplaceMechanism, MAX_CANDIDATES, PermuteAndFlip, RandomizedResponse,
};
pub use param::{DELTA_SCALE, Delta, EPSILON_SCALE, Epsilon, MAX_EPSILON, Rho};

#[cfg(test)]
mod sampler_tests;
#[cfg(test)]
mod tests;
