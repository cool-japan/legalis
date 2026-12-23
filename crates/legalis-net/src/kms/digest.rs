//! Local digests for classical signatures (the services sign digests).

use crate::error::NetError;

/// The local digest for a classical algorithm (SHA-256 / 384 / 512 by
/// algorithm, computed by `legalis-crypto`).
pub(crate) fn classical_digest(
    algorithm: legalis_crypto::classical::ClassicalAlgorithm,
    data: &[u8],
) -> Result<Vec<u8>, NetError> {
    let digest = algorithm.digest_message(data);
    if digest.len() != algorithm.digest_len() {
        return Err(NetError::Crypto {
            reason: format!("digest: {algorithm} produced a digest of the wrong length"),
        });
    }
    Ok(digest)
}
