//! XML Signature (enveloped signatures over one element), as SAML uses it.

pub(crate) mod algorithms;
#[cfg(test)]
mod p521_tests;
pub(crate) mod sign;
pub(crate) mod verify;
