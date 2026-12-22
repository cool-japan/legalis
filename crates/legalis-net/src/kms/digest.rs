//! Local digests for classical signatures (the services sign digests).

use crate::error::NetError;

/// The local digest for a classical algorithm.
pub(crate) fn classical_digest(
    algorithm: legalis_crypto::classical::ClassicalAlgorithm,
    data: &[u8],
) -> Result<Vec<u8>, NetError> {
    use oxicrypto_core::Hash as _;
    let mut out = vec![0_u8; algorithm.digest_len()];
    let result = match out.len() {
        32 => oxicrypto_hash::Sha256.hash(data, &mut out),
        48 => oxicrypto_hash::Sha384.hash(data, &mut out),
        _ => oxicrypto_hash::Sha512.hash(data, &mut out),
    };
    result.map_err(|e| NetError::Crypto {
        reason: format!("digest: {e}"),
    })?;
    Ok(out)
}
