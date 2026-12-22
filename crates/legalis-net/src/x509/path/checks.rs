//! The basic path validation algorithm of RFC 5280 section 6.1 over one
//! candidate path, plus the purpose and algorithm checks.

use std::collections::BTreeSet;
use std::time::SystemTime;

use crate::x509::certificate::Certificate;
use crate::x509::error::{PathCheck, PathError, X509Error};
use crate::x509::extensions::{KeyPurpose, KeyUsageBit};
use crate::x509::oids;
use crate::x509::policy::{Purpose, ValidationPolicy};
use crate::x509::public_key::PublicKeyAlgorithm;

use super::name_constraints::{ConstraintState, Violation};
use super::policy_tree::{PolicyError, PolicyTree};

/// The policies a valid path is valid for: `None` when policy processing
/// ended with no policy (allowed when no explicit policy is required).
pub(crate) type ValidPolicies = Option<BTreeSet<Vec<u8>>>;

fn fail(
    check: PathCheck,
    index: usize,
    cert: &Certificate,
    detail: impl Into<String>,
) -> PathError {
    PathError::new(check, index, cert.subject().to_string(), detail)
}

fn algorithm_failure(index: usize, cert: &Certificate, error: X509Error) -> PathError {
    let check = match &error {
        X509Error::SignatureInvalid | X509Error::KeyMismatch { .. } => PathCheck::Signature,
        X509Error::Malformed { .. } => PathCheck::Malformed,
        _ => PathCheck::Algorithm,
    };
    fail(check, index, cert, error.to_string())
}

/// Check the key of `cert` against the algorithm policy's size limits.
fn check_key_size(
    index: usize,
    cert: &Certificate,
    policy: &ValidationPolicy,
) -> Result<(), PathError> {
    if let PublicKeyAlgorithm::Rsa { bits } | PublicKeyAlgorithm::RsaPss { bits } =
        cert.public_key().algorithm()
        && *bits < policy.algorithms().min_rsa_bits()
    {
        return Err(fail(
            PathCheck::KeySize,
            index,
            cert,
            format!(
                "RSA key of {bits} bits, below the minimum of {}",
                policy.algorithms().min_rsa_bits()
            ),
        ));
    }
    Ok(())
}

/// The extended-key-usage check for the end entity (and, when the
/// purpose says so, the CAs).
fn check_eku(
    index: usize,
    cert: &Certificate,
    purpose: &Purpose,
    is_end_entity: bool,
) -> Result<(), PathError> {
    let Some(wanted) = purpose.extended_key_usage() else {
        return Ok(());
    };
    let eku_critical = cert
        .extensions()
        .iter()
        .find(|e| e.oid_bytes() == oids::EXT_EXTENDED_KEY_USAGE)
        .is_some_and(|e| e.is_critical());
    match cert.extended_key_usage() {
        None if is_end_entity && !purpose.allows_absent_eku() => Err(fail(
            PathCheck::ExtendedKeyUsage,
            index,
            cert,
            format!("no extended key usage; {wanted} is required"),
        )),
        None => Ok(()),
        Some(list) => {
            let has_wanted = list.contains(wanted);
            let has_any = list.contains(&KeyPurpose::Any);
            if is_end_entity && purpose.exclusive_critical_eku() {
                if !has_wanted {
                    return Err(fail(
                        PathCheck::ExtendedKeyUsage,
                        index,
                        cert,
                        format!("{wanted} is not among the key purposes"),
                    ));
                }
                if list.len() != 1 {
                    return Err(fail(
                        PathCheck::ExtendedKeyUsage,
                        index,
                        cert,
                        format!("the extended key usage has purposes besides {wanted}"),
                    ));
                }
                if !eku_critical {
                    return Err(fail(
                        PathCheck::ExtendedKeyUsage,
                        index,
                        cert,
                        "the extended key usage extension is not critical",
                    ));
                }
                return Ok(());
            }
            let any_ok = has_any && (!is_end_entity || purpose.allows_any_eku());
            if has_wanted || any_ok {
                Ok(())
            } else {
                Err(fail(
                    PathCheck::ExtendedKeyUsage,
                    index,
                    cert,
                    format!("{wanted} is not among the key purposes"),
                ))
            }
        }
    }
}

fn check_end_entity_key_usage(
    index: usize,
    cert: &Certificate,
    purpose: &Purpose,
) -> Result<(), PathError> {
    let acceptable = purpose.acceptable_key_usage();
    match cert.key_usage() {
        None if purpose.requires_key_usage_extension() => Err(fail(
            PathCheck::KeyUsage,
            index,
            cert,
            "no key usage extension",
        )),
        None => Ok(()),
        Some(ku) => {
            if acceptable.is_empty() || acceptable.iter().any(|&bit| ku.contains(bit)) {
                Ok(())
            } else {
                Err(fail(
                    PathCheck::KeyUsage,
                    index,
                    cert,
                    format!("the key usage asserts none of {acceptable:?}"),
                ))
            }
        }
    }
}

fn policy_failure(index: usize, cert: &Certificate, error: PolicyError) -> PathError {
    let detail = match error {
        PolicyError::AnyPolicyMapped => "anyPolicy appears in a policy mapping",
        PolicyError::TooLarge => "the policy tree grew beyond its limit",
    };
    fail(PathCheck::Policy, index, cert, detail)
}

fn policy_oids(cert: &Certificate) -> Option<Vec<Vec<u8>>> {
    cert.typed().certificate_policies.as_ref().map(|list| {
        list.iter()
            .map(|p| p.oid_bytes().to_vec())
            .collect::<Vec<_>>()
    })
}

/// Validate the path `certs` (end entity first, the certificate issued by
/// the trust anchor last) under `anchor` at `time`. Returns the valid
/// policies.
pub(crate) fn check_path(
    certs: &[Certificate],
    anchor: &Certificate,
    time: SystemTime,
    policy: &ValidationPolicy,
) -> Result<ValidPolicies, PathError> {
    let n = certs.len();
    let algorithms = policy.algorithms();
    let purpose = policy.purpose();

    // 6.1.2 initialization.
    let mut tree = Some(PolicyTree::new());
    let initial = |inhibit: bool| if inhibit { 0 } else { n + 1 };
    let mut explicit_policy = initial(policy.initial_explicit_policy());
    let mut inhibit_any_policy = initial(policy.initial_any_policy_inhibit());
    let mut policy_mapping = initial(policy.initial_policy_mapping_inhibit());
    let mut constraints = ConstraintState::default();
    let mut working_key = anchor.public_key().clone();
    let mut working_issuer = anchor.subject().clone();
    let mut max_path_length = n;
    let anchor_index = n;

    if let Err(e) = working_key.check_key_policy(algorithms) {
        let check = match e {
            X509Error::AlgorithmRefused { .. } => PathCheck::KeySize,
            _ => PathCheck::Algorithm,
        };
        return Err(fail(check, anchor_index, anchor, e.to_string()));
    }

    // Process certificates from the anchor down: position i (1-based,
    // RFC numbering) is certs[n - i]; its error index is n - i.
    for i in 1..=n {
        let index = n - i;
        let cert = &certs[index];
        let is_last = i == n;
        let self_issued = cert.is_self_issued();

        // 6.1.3 (a)(1): signature.
        cert.check_issued_by(&working_key, algorithms)
            .map_err(|e| algorithm_failure(index, cert, e))?;
        check_key_size(index, cert, policy)?;
        // (a)(2): validity.
        if !cert.is_valid_at(time) {
            return Err(fail(
                PathCheck::Validity,
                index,
                cert,
                "the certificate is not valid at the validation time",
            ));
        }
        // (a)(4): name chaining.
        if !cert.issuer().matches(&working_issuer) {
            return Err(fail(
                PathCheck::NameChaining,
                index,
                cert,
                format!(
                    "issuer {} does not match the issuing certificate's subject {}",
                    cert.issuer(),
                    working_issuer
                ),
            ));
        }
        // Unknown critical extensions.
        if let Some(oid) = cert.unhandled_critical_extensions().first() {
            return Err(fail(
                PathCheck::CriticalExtension,
                index,
                cert,
                format!("critical extension {oid} is not supported"),
            ));
        }
        // (b), (c): name constraints.
        if !self_issued || is_last {
            constraints
                .check(cert.subject(), cert.subject_alt_names())
                .map_err(|v| match v {
                    Violation::Violates(d) => fail(PathCheck::NameConstraints, index, cert, d),
                    Violation::Unsupported(d) => {
                        fail(PathCheck::UnsupportedNameConstraint, index, cert, d)
                    }
                })?;
        }
        // (d) - (f): certificate policies.
        match (policy_oids(cert), tree.as_mut()) {
            (Some(oids), Some(t)) => {
                let any_allowed = inhibit_any_policy > 0 || (!is_last && self_issued);
                t.process_certificate(i, &oids, any_allowed)
                    .map_err(|e| policy_failure(index, cert, e))?;
                if t.is_null() {
                    tree = None;
                }
            }
            (None, _) => tree = None,
            (Some(_), None) => {}
        }
        if explicit_policy == 0 && tree.is_none() {
            return Err(fail(
                PathCheck::Policy,
                index,
                cert,
                "no valid certificate policy and an explicit policy is required",
            ));
        }
        if is_last {
            break;
        }

        // 6.1.4 preparation for certificate i + 1.
        // (a), (b): policy mappings.
        if let Some(mappings) = &cert.typed().policy_mappings {
            if let Some(t) = tree.as_mut() {
                t.apply_mappings(i, mappings, policy_mapping > 0)
                    .map_err(|e| policy_failure(index, cert, e))?;
                if t.is_null() {
                    tree = None;
                }
            } else if mappings
                .iter()
                .any(|(a, b)| a.as_slice() == oids::ANY_POLICY || b.as_slice() == oids::ANY_POLICY)
            {
                return Err(policy_failure(index, cert, PolicyError::AnyPolicyMapped));
            }
        }
        // (c) - (f): working issuer and key.
        working_issuer = cert.subject().clone();
        working_key = cert.public_key().clone();
        // (g): name constraints.
        if let Some(nc) = cert.name_constraints() {
            constraints.add(nc);
        }
        // (h): counters.
        if !self_issued {
            explicit_policy = explicit_policy.saturating_sub(1);
            policy_mapping = policy_mapping.saturating_sub(1);
            inhibit_any_policy = inhibit_any_policy.saturating_sub(1);
        }
        // (i): policy constraints.
        if let Some((require, inhibit)) = cert.typed().policy_constraints {
            if let Some(r) = require {
                explicit_policy = explicit_policy.min(r as usize);
            }
            if let Some(q) = inhibit {
                policy_mapping = policy_mapping.min(q as usize);
            }
        }
        // (j): inhibitAnyPolicy.
        if let Some(skip) = cert.typed().inhibit_any_policy {
            inhibit_any_policy = inhibit_any_policy.min(skip as usize);
        }
        // (k): a CA.
        if cert.version() < 3 {
            return Err(fail(
                PathCheck::BasicConstraints,
                index,
                cert,
                "a version 1 or 2 certificate cannot be an intermediate CA",
            ));
        }
        match cert.basic_constraints() {
            Some(bc) if bc.is_ca() => {}
            _ => {
                return Err(fail(
                    PathCheck::BasicConstraints,
                    index,
                    cert,
                    "the issuing certificate is not a CA",
                ));
            }
        }
        // (l): path length.
        if !self_issued {
            if max_path_length == 0 {
                return Err(fail(
                    PathCheck::PathLength,
                    index,
                    cert,
                    "the path length constraint of a CA above is exceeded",
                ));
            }
            max_path_length -= 1;
        }
        // (m)
        if let Some(len) = cert.basic_constraints().and_then(|bc| bc.path_len()) {
            max_path_length = max_path_length.min(len as usize);
        }
        // (n): keyCertSign.
        if let Some(ku) = cert.key_usage()
            && !ku.contains(KeyUsageBit::KeyCertSign)
        {
            return Err(fail(
                PathCheck::KeyUsage,
                index,
                cert,
                "the CA's key usage does not include keyCertSign",
            ));
        }
        // EKU chaining.
        if purpose.applies_to_ca_eku() {
            check_eku(index, cert, purpose, false)?;
        }
    }

    // 6.1.5 wrap-up on the end entity.
    let end_entity = &certs[0];
    explicit_policy = explicit_policy.saturating_sub(1);
    if let Some((Some(0), _)) = end_entity.typed().policy_constraints {
        explicit_policy = 0;
    }
    let valid = match tree.as_mut() {
        Some(t) => t
            .intersect(n, policy.initial_policies())
            .map_err(|e| policy_failure(0, end_entity, e))?,
        None => None,
    };
    if explicit_policy == 0 && valid.is_none() {
        return Err(fail(
            PathCheck::Policy,
            0,
            end_entity,
            "the path is valid for no policy of the initial policy set",
        ));
    }
    check_end_entity(end_entity, purpose)?;
    Ok(valid)
}

/// The purpose checks on the end-entity certificate (also used when the
/// end entity is itself a trust anchor).
pub(crate) fn check_end_entity(cert: &Certificate, purpose: &Purpose) -> Result<(), PathError> {
    check_eku(0, cert, purpose, true)?;
    check_end_entity_key_usage(0, cert, purpose)
}

/// The cheap structural checks on `issuer` as the CA certificate at
/// `issuer_index` of a path (RFC 5280 section 6.1.4 (k) and (n)): a
/// version 3 certificate whose basic constraints mark it a CA and whose
/// key usage, when present, includes keyCertSign. Path building applies
/// them before following an edge; [`check_path`] repeats them.
pub(crate) fn check_issuer_is_ca(
    issuer: &Certificate,
    issuer_index: usize,
) -> Result<(), PathError> {
    if issuer.version() < 3 {
        return Err(fail(
            PathCheck::BasicConstraints,
            issuer_index,
            issuer,
            "a version 1 or 2 certificate cannot be an intermediate CA",
        ));
    }
    if !issuer.basic_constraints().is_some_and(|bc| bc.is_ca()) {
        return Err(fail(
            PathCheck::BasicConstraints,
            issuer_index,
            issuer,
            "the issuing certificate is not a CA",
        ));
    }
    if let Some(ku) = issuer.key_usage()
        && !ku.contains(KeyUsageBit::KeyCertSign)
    {
        return Err(fail(
            PathCheck::KeyUsage,
            issuer_index,
            issuer,
            "the CA's key usage does not include keyCertSign",
        ));
    }
    Ok(())
}

/// Whether `child` (at `child_index` of a path) carries a signature that
/// verifies under `issuer`'s key with an algorithm the policy accepts.
/// Path building follows only edges that pass; [`check_path`] repeats it.
pub(crate) fn check_signed_by(
    child: &Certificate,
    child_index: usize,
    issuer: &Certificate,
    policy: &ValidationPolicy,
) -> Result<(), PathError> {
    child
        .check_issued_by(issuer.public_key(), policy.algorithms())
        .map_err(|e| algorithm_failure(child_index, child, e))
}

/// The checks on an end entity that is itself a trust anchor.
pub(crate) fn check_trusted_end_entity(
    cert: &Certificate,
    time: SystemTime,
    policy: &ValidationPolicy,
) -> Result<(), PathError> {
    check_key_size(0, cert, policy)?;
    if !cert.is_valid_at(time) {
        return Err(fail(
            PathCheck::Validity,
            0,
            cert,
            "the certificate is not valid at the validation time",
        ));
    }
    if let Some(oid) = cert.unhandled_critical_extensions().first() {
        return Err(fail(
            PathCheck::CriticalExtension,
            0,
            cert,
            format!("critical extension {oid} is not supported"),
        ));
    }
    check_end_entity(cert, policy.purpose())
}
