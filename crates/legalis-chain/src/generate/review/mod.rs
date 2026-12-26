//! Documents for those who review a contract: a drawing, an audit, a threat
//! model, a playbook and a list for auditors. They state what the source
//! shows, and mark as a question what it cannot show.

mod audit;
mod facts;
mod playbook;
mod preparation;
mod threats;
mod visualization;

#[cfg(test)]
pub(crate) mod tests;
