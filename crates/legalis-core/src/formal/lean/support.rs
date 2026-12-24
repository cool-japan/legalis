//! The support text that makes an emitted file a Lean 4 file.
//!
//! The Core profile uses two names beyond Lean's own library: the lemmas of
//! [`super::CORE_LEMMAS`]. Inside `legalis-formal` they are built as kernel
//! terms and checked by the OxiLean kernel; for Lean 4 they are defined
//! here, in ordinary Lean, with the same statements (`b` is an explicit
//! argument in both, so a proof calls them the same way under either
//! checker). A profile file may not `import`, so for Lean 4 the support
//! text is put in front of the emitted file ([`lean4_file`]).
//!
//! ```
//! use legalis_core::formal::lean::{lean4_file, LEAN4_SUPPORT};
//!
//! let file = lean4_file("theorem t : True := True.intro\n");
//! assert!(file.starts_with(LEAN4_SUPPORT));
//! ```

/// The Lean 4 definitions of the lemmas of [`super::CORE_LEMMAS`]. Not in
/// the profile itself (it uses `Bool.noConfusion`); it is never given to
/// the OxiLean check, which builds the lemmas as kernel terms instead.
pub const LEAN4_SUPPORT: &str = "\
/- Legalis.Core for Lean 4: the two lemmas the Lean Core profile uses beyond
   Lean's own library. legalis-formal builds the same statements as kernel
   terms for OxiLean. -/
namespace Legalis.Core

theorem ne_true_of_eq_false (b : Bool) (h : b = false) : ¬ (b = true) :=
  fun ht => Bool.noConfusion (Eq.trans (Eq.symm h) ht)

theorem ne_false_of_eq_true (b : Bool) (h : b = true) : ¬ (b = false) :=
  fun hf => Bool.noConfusion (Eq.trans (Eq.symm h) hf)

end Legalis.Core

";

/// `profile_text` with [`LEAN4_SUPPORT`] in front: a file Lean 4 compiles on
/// its own.
#[must_use]
pub fn lean4_file(profile_text: &str) -> String {
    let mut out = String::with_capacity(LEAN4_SUPPORT.len() + profile_text.len());
    out.push_str(LEAN4_SUPPORT);
    out.push_str(profile_text);
    out
}
