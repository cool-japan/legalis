//! Contracts whose content others decide about after the deployment: a
//! parameter that adapts itself, answers of a model, the votes of a DAO, and
//! statuses that authorities attest.
//!
//! Each `.sol` and `.vy` file beside this module is the text of one output or
//! of a part of it, with `__NAME__` in place of the name.

mod adaptive;
mod dao;
mod oracle_ai;
mod status;
#[cfg(test)]
mod tests;
