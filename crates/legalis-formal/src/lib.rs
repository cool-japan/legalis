//! Legalis-Formal: formal verification back ends for Legalis-RS.
//!
//! This crate will host the SMT back end (OxiZ) and Lean kernel checking
//! (OxiLean) for statutes defined with `legalis-core`.
//!
//! Status: work in progress for 0.1.7. The crate is currently an empty stub.

#![forbid(unsafe_code)]

// Keeps the declared dependency on legalis-core in use until the back ends land.
use legalis_core as _;
