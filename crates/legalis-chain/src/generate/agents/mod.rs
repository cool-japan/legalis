//! Contracts that act by themselves within limits: enforcement agents, a
//! treasury that keeps its shares, reputation that opens doors and fades.

mod condition;
mod enforcement;
mod reputation;
#[cfg(test)]
pub(crate) mod tests;
mod treasury;
