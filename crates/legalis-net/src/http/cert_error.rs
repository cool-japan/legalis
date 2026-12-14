//! Classification of TLS failures found in an error chain.

use std::error::Error;

/// Find the first [`rustls::Error`] in the source chain of `err`.
///
/// reqwest reports TLS failures wrapped in `std::io::Error`s, whose
/// `source()` skips the wrapped error, so this walk also looks inside
/// `io::Error::get_ref()`.
pub fn rustls_error_in_chain<'a>(err: &'a (dyn Error + 'static)) -> Option<&'a rustls::Error> {
    let mut current = Some(err);
    let mut depth = 0_usize;
    while let Some(e) = current {
        depth += 1;
        if depth > 64 {
            return None;
        }
        if let Some(tls) = e.downcast_ref::<rustls::Error>() {
            return Some(tls);
        }
        if let Some(inner) = e
            .downcast_ref::<std::io::Error>()
            .and_then(std::io::Error::get_ref)
        {
            let inner: &(dyn Error + 'static) = inner;
            current = Some(inner);
            continue;
        }
        current = e.source();
    }
    None
}

/// Whether `err` (typically a [`reqwest::Error`]) was caused by the server
/// certificate failing verification: unknown issuer, expired, wrong name,
/// revoked, or no certificate presented.
///
/// A malformed or unusable certificate revocation list
/// ([`rustls::Error::InvalidCertRevocationList`]) is a client configuration
/// problem, not a verdict on the server certificate, and is not counted.
pub fn is_certificate_error(err: &(dyn Error + 'static)) -> bool {
    matches!(
        rustls_error_in_chain(err),
        Some(rustls::Error::InvalidCertificate(_) | rustls::Error::NoCertificatesPresented)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug)]
    struct Outer(std::io::Error);

    impl std::fmt::Display for Outer {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("outer")
        }
    }

    impl Error for Outer {
        fn source(&self) -> Option<&(dyn Error + 'static)> {
            Some(&self.0)
        }
    }

    #[test]
    fn finds_rustls_error_behind_io_error() {
        let tls = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let err = Outer(std::io::Error::other(tls));
        assert!(is_certificate_error(&err));
    }

    #[test]
    fn other_errors_are_not_certificate_errors() {
        let err = Outer(std::io::Error::other(rustls::Error::DecryptError));
        assert!(!is_certificate_error(&err));
        let plain = std::io::Error::new(std::io::ErrorKind::TimedOut, "slow");
        assert!(!is_certificate_error(&plain));
        assert!(rustls_error_in_chain(&plain).is_none());
    }

    #[test]
    fn invalid_crl_is_not_a_server_certificate_error() {
        // A malformed or unusable revocation list is a client-side
        // configuration problem, not a verdict on the server certificate.
        let crl =
            rustls::Error::InvalidCertRevocationList(rustls::CertRevocationListError::BadSignature);
        assert!(!is_certificate_error(&Outer(std::io::Error::other(crl))));
        let revoked = rustls::Error::InvalidCertificate(rustls::CertificateError::Revoked);
        assert!(is_certificate_error(&Outer(std::io::Error::other(revoked))));
    }
}
