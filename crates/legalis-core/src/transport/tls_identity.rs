//! Whether a client certificate is valid for a peer's TLS name (mode
//! [`super::PeerAuthentication::TlsClientCertificates`]).
//!
//! The rule, after the verifier of the server's rustls configuration has
//! validated the chain:
//!
//! * a certificate with at least one `dNSName` or `iPAddress` subject
//!   alternative name must have one that matches the name, with the
//!   matching rustls applies to server certificates (RFC 6125: exact DNS
//!   names ignoring ASCII case, a wildcard only as the whole leftmost
//!   label, IP addresses byte for byte). Its common name is not looked at;
//! * a certificate without such names (client certificates often carry
//!   only a subject common name) must have a common name equal to the
//!   name, ignoring ASCII case; a common name with `*` never matches.
//!
//! The certificate structure is parsed with legalis-net's X.509 parser.

use legalis_net::rustls::pki_types::{CertificateDer, ServerName};
use legalis_net::x509::{Certificate, GeneralName};

/// `Ok` when `end_entity` (DER) is valid for `name`.
pub(crate) fn certificate_valid_for(end_entity: &[u8], name: &str) -> Result<(), String> {
    let certificate =
        Certificate::from_der(end_entity).map_err(|e| format!("unreadable certificate: {e}"))?;
    let has_host_names = certificate
        .subject_alt_names()
        .iter()
        .any(|n| matches!(n, GeneralName::Dns(_) | GeneralName::IpAddress(_)));
    if has_host_names {
        let server_name = ServerName::try_from(name.to_string())
            .map_err(|e| format!("{name:?} is not a DNS name or IP address: {e}"))?;
        let der = CertificateDer::from(end_entity);
        let parsed = legalis_net::rustls::server::ParsedCertificate::try_from(&der)
            .map_err(|e| format!("unreadable certificate: {e}"))?;
        return legalis_net::rustls::client::verify_server_name(&parsed, &server_name)
            .map_err(|e| format!("the certificate is not valid for {name}: {e}"));
    }
    match certificate.subject().common_name() {
        Some(common) if !common.contains('*') && common.eq_ignore_ascii_case(name) => Ok(()),
        Some(common) => Err(format!(
            "the certificate names {common:?}, not {name:?} (and has no DNS or IP alternative names)"
        )),
        None => Err("the certificate has neither alternative names nor a common name".to_string()),
    }
}
