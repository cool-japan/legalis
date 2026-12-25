//! Cryptographic agility: a catalogue of post-quantum algorithms and a suite
//! selector for registry records.
//!
//! "Cryptographic agility" is the ability to change the primitives protecting an
//! artifact without redesigning the artifact. For long-lived statutes this lets
//! the registry answer: "is this algorithm still safe?", "what should I migrate
//! to?" and "which algorithms are known but not available here?".
//!
//! ML-DSA-65 (FIPS 204), SLH-DSA-SHA2-128s (FIPS 205) and ML-KEM-768
//! (FIPS 203) are implemented in [`super::pq_schemes`] through legalis-crypto
//! (Pure Rust); the crate's own stateful hash-based scheme is in
//! [`super::hash_sig`]. Nothing in the default catalogue is
//! [`AlgorithmStatus::Planned`].

use super::hashing::QuantumHashAlgorithm;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The category an algorithm belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlgorithmKind {
    /// Hash / content-digest function.
    Digest,
    /// Digital signature scheme.
    Signature,
    /// Key-encapsulation mechanism.
    Kem,
}

/// Life-cycle status of an algorithm for long-term preservation purposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AlgorithmStatus {
    /// Preferred for new records.
    Recommended,
    /// Safe to verify and acceptable for new records, but not preferred.
    Acceptable,
    /// Must be migrated away from; do not use for new records.
    Deprecated,
    /// Known and reserved, but not yet implemented in this crate.
    Planned,
    /// Implemented but experimental; not for production use.
    Experimental,
}

/// A catalogue entry describing one cryptographic algorithm.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlgorithmDescriptor {
    /// Stable registry identifier.
    pub id: String,
    /// Algorithm category.
    pub kind: AlgorithmKind,
    /// Human-readable name.
    pub display_name: String,
    /// Pre-image / forgery security against a classical adversary, in bits.
    pub classical_security_bits: u32,
    /// Security against a quantum adversary (Grover/Shor accounted), in bits.
    pub quantum_security_bits: u32,
    /// Whether the algorithm retains usable strength against a quantum adversary.
    pub quantum_resistant: bool,
    /// Life-cycle status.
    pub status: AlgorithmStatus,
    /// Free-form note (rationale, standard reference, deferral reason).
    pub note: String,
}

impl AlgorithmDescriptor {
    /// Returns `true` if this algorithm should be migrated away from (deprecated
    /// or not quantum-resistant).
    #[must_use]
    pub fn needs_migration(&self) -> bool {
        matches!(self.status, AlgorithmStatus::Deprecated) || !self.quantum_resistant
    }
}

/// A pluggable, post-quantum-aware signature scheme identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SignatureScheme {
    /// Hash-based Merkle signature with Lamport one-time leaves over SHA-256.
    /// Implemented in [`super::hash_sig`].
    HashMerkleLamportSha256,
    /// ML-DSA-65 (CRYSTALS-Dilithium), FIPS 204. Implemented in
    /// [`super::pq_schemes`].
    MlDsa65,
    /// SLH-DSA-SHA2-128s (SPHINCS+), FIPS 205. Implemented in
    /// [`super::pq_schemes`].
    SlhDsaSha2128s,
}

impl SignatureScheme {
    /// The stable registry identifier.
    #[must_use]
    pub fn canonical_id(&self) -> &'static str {
        match self {
            SignatureScheme::HashMerkleLamportSha256 => "hash-merkle-lamport-sha256",
            SignatureScheme::MlDsa65 => "ml-dsa-65",
            SignatureScheme::SlhDsaSha2128s => "slh-dsa-sha2-128s",
        }
    }

    /// Whether this crate implements signing and verification for the
    /// scheme. True for every scheme since 0.1.7.
    #[must_use]
    pub fn is_implemented(&self) -> bool {
        match self {
            SignatureScheme::HashMerkleLamportSha256
            | SignatureScheme::MlDsa65
            | SignatureScheme::SlhDsaSha2128s => true,
        }
    }

    /// All listed schemes are post-quantum.
    #[must_use]
    pub fn is_quantum_resistant(&self) -> bool {
        true
    }

    /// Parses a scheme from its canonical identifier.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Self> {
        match id {
            "hash-merkle-lamport-sha256" => Some(SignatureScheme::HashMerkleLamportSha256),
            "ml-dsa-65" => Some(SignatureScheme::MlDsa65),
            "slh-dsa-sha2-128s" => Some(SignatureScheme::SlhDsaSha2128s),
            _ => None,
        }
    }
}

/// A catalogue of cryptographic algorithms with their security properties.
#[derive(Debug, Clone, Default)]
pub struct PqAlgorithmRegistry {
    entries: BTreeMap<String, AlgorithmDescriptor>,
}

impl PqAlgorithmRegistry {
    /// Creates an empty registry.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a registry pre-populated with the algorithms this crate knows
    /// about (implemented and planned).
    #[must_use]
    pub fn with_defaults() -> Self {
        let mut registry = Self::new();
        let digests = [
            (
                QuantumHashAlgorithm::Sha256,
                "SHA-256",
                256,
                128,
                AlgorithmStatus::Acceptable,
                "256-bit; ~128-bit post-quantum pre-image security (Grover).",
            ),
            (
                QuantumHashAlgorithm::Sha512,
                "SHA-512",
                512,
                256,
                AlgorithmStatus::Recommended,
                "512-bit; ~256-bit post-quantum pre-image security.",
            ),
            (
                QuantumHashAlgorithm::Sha512Trunc256,
                "SHA-512/256",
                256,
                128,
                AlgorithmStatus::Acceptable,
                "Truncated SHA-512 (FIPS 180-4); ~128-bit post-quantum pre-image security.",
            ),
            (
                QuantumHashAlgorithm::IteratedSha512 { rounds: 1 },
                "Iterated SHA-512",
                512,
                256,
                AlgorithmStatus::Recommended,
                "Iterated SHA-512 adds a tunable work factor; 512-bit output.",
            ),
            (
                QuantumHashAlgorithm::ConcatSha512Sha256,
                "SHA-512 || SHA-256",
                512,
                256,
                AlgorithmStatus::Recommended,
                "Concatenation combiner; collision-resistant if either component is.",
            ),
        ];
        for (algorithm, name, classical, quantum, status, note) in digests {
            registry.register(AlgorithmDescriptor {
                id: algorithm.family_id().to_string(),
                kind: AlgorithmKind::Digest,
                display_name: name.to_string(),
                classical_security_bits: classical,
                quantum_security_bits: quantum,
                quantum_resistant: quantum >= 128,
                status,
                note: note.to_string(),
            });
        }

        // A genuinely broken legacy digest, registered so the agility layer can
        // detect and migrate away from it (metadata only; never computed here).
        registry.register(AlgorithmDescriptor {
            id: "sha-1".to_string(),
            kind: AlgorithmKind::Digest,
            display_name: "SHA-1".to_string(),
            classical_security_bits: 80,
            quantum_security_bits: 0,
            quantum_resistant: false,
            status: AlgorithmStatus::Deprecated,
            note: "Collision-broken (SHAttered, 2017); never use for new fixity.".to_string(),
        });

        registry.register(AlgorithmDescriptor {
            id: SignatureScheme::HashMerkleLamportSha256
                .canonical_id()
                .to_string(),
            kind: AlgorithmKind::Signature,
            display_name: "Hash-based Merkle (Lamport/SHA-256)".to_string(),
            classical_security_bits: 256,
            quantum_security_bits: 128,
            quantum_resistant: true,
            status: AlgorithmStatus::Acceptable,
            note: "This crate's own stateful scheme, not standardized; one signature per \
                   Merkle leaf, and the leaf state must be kept durably."
                .to_string(),
        });
        registry.register(AlgorithmDescriptor {
            id: SignatureScheme::MlDsa65.canonical_id().to_string(),
            kind: AlgorithmKind::Signature,
            display_name: "ML-DSA-65 (CRYSTALS-Dilithium)".to_string(),
            classical_security_bits: 192,
            quantum_security_bits: 192,
            quantum_resistant: true,
            status: AlgorithmStatus::Recommended,
            note: "FIPS 204 lattice signature, NIST category 3; stateless.".to_string(),
        });
        registry.register(AlgorithmDescriptor {
            id: SignatureScheme::SlhDsaSha2128s.canonical_id().to_string(),
            kind: AlgorithmKind::Signature,
            display_name: "SLH-DSA-SHA2-128s (SPHINCS+)".to_string(),
            classical_security_bits: 128,
            quantum_security_bits: 128,
            quantum_resistant: true,
            status: AlgorithmStatus::Recommended,
            note: "FIPS 205 stateless hash-based signature, NIST category 1; rests on \
                   SHA-256 only, slow to sign."
                .to_string(),
        });
        registry.register(AlgorithmDescriptor {
            id: "ed25519".to_string(),
            kind: AlgorithmKind::Signature,
            display_name: "Ed25519".to_string(),
            classical_security_bits: 128,
            quantum_security_bits: 0,
            quantum_resistant: false,
            status: AlgorithmStatus::Deprecated,
            note: "Elliptic-curve signature; broken by Shor. Migrate to a PQ scheme.".to_string(),
        });
        registry.register(AlgorithmDescriptor {
            id: "ml-kem-768".to_string(),
            kind: AlgorithmKind::Kem,
            display_name: "ML-KEM-768 (CRYSTALS-Kyber)".to_string(),
            classical_security_bits: 192,
            quantum_security_bits: 192,
            quantum_resistant: true,
            status: AlgorithmStatus::Recommended,
            note: "FIPS 203 key-encapsulation mechanism, NIST category 3.".to_string(),
        });
        registry
    }

    /// Registers (or replaces) a descriptor.
    pub fn register(&mut self, descriptor: AlgorithmDescriptor) {
        self.entries.insert(descriptor.id.clone(), descriptor);
    }

    /// Looks up a descriptor by identifier.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&AlgorithmDescriptor> {
        self.entries.get(id)
    }

    /// Whether an identifier is registered.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.entries.contains_key(id)
    }

    /// Number of registered algorithms.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the registry is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// All descriptors of a given kind, in identifier order.
    #[must_use]
    pub fn list(&self, kind: AlgorithmKind) -> Vec<&AlgorithmDescriptor> {
        self.entries
            .values()
            .filter(|descriptor| descriptor.kind == kind)
            .collect()
    }

    /// All algorithms still awaiting implementation.
    #[must_use]
    pub fn planned(&self) -> Vec<&AlgorithmDescriptor> {
        self.entries
            .values()
            .filter(|descriptor| descriptor.status == AlgorithmStatus::Planned)
            .collect()
    }

    /// Whether the identified algorithm is registered and quantum-resistant.
    #[must_use]
    pub fn is_quantum_resistant(&self, id: &str) -> bool {
        self.get(id).map(|d| d.quantum_resistant).unwrap_or(false)
    }

    /// The recommended algorithm of a kind: the quantum-resistant,
    /// [`AlgorithmStatus::Recommended`] descriptor with the highest quantum
    /// security level.
    #[must_use]
    pub fn recommended(&self, kind: AlgorithmKind) -> Option<&AlgorithmDescriptor> {
        self.entries
            .values()
            .filter(|d| {
                d.kind == kind
                    && d.quantum_resistant
                    && matches!(d.status, AlgorithmStatus::Recommended)
            })
            .max_by_key(|d| d.quantum_security_bits)
    }

    /// Suggests a migration target for `id`: if it is unknown, deprecated, or not
    /// quantum-resistant, returns the recommended algorithm of its kind. Returns
    /// `None` when no migration is needed.
    #[must_use]
    pub fn migration_target(&self, id: &str) -> Option<String> {
        match self.get(id) {
            Some(descriptor) if !descriptor.needs_migration() => None,
            Some(descriptor) => self.recommended(descriptor.kind).map(|d| d.id.clone()),
            None => self
                .recommended(AlgorithmKind::Digest)
                .or_else(|| self.recommended(AlgorithmKind::Signature))
                .map(|d| d.id.clone()),
        }
    }
}

/// A named bundle of a content-digest algorithm and an optional signature scheme
/// that protects a registry record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CryptoSuite {
    /// Suite name.
    pub name: String,
    /// Digest algorithm family identifier.
    pub digest: String,
    /// Signature scheme identifier, if the suite is signed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<String>,
}

impl CryptoSuite {
    /// The recommended post-quantum suite: a SHA-512‖SHA-256 combiner digest and
    /// the hash-based Merkle signature.
    #[must_use]
    pub fn quantum_safe_v1() -> Self {
        Self {
            name: "legalis-registry-pq-v1".to_string(),
            digest: QuantumHashAlgorithm::ConcatSha512Sha256
                .family_id()
                .to_string(),
            signature: Some(
                SignatureScheme::HashMerkleLamportSha256
                    .canonical_id()
                    .to_string(),
            ),
        }
    }

    /// A legacy classical suite (SHA-1 + Ed25519). Useful only to demonstrate
    /// migration; both the digest and signature scheme are obsolete.
    #[must_use]
    pub fn classical_v1() -> Self {
        Self {
            name: "legalis-registry-classical-v1".to_string(),
            digest: "sha-1".to_string(),
            signature: Some("ed25519".to_string()),
        }
    }

    /// Whether every algorithm named by the suite is registered and
    /// quantum-resistant.
    #[must_use]
    pub fn is_quantum_resistant(&self, registry: &PqAlgorithmRegistry) -> bool {
        if !registry.is_quantum_resistant(&self.digest) {
            return false;
        }
        match &self.signature {
            Some(scheme) => registry.is_quantum_resistant(scheme),
            None => true,
        }
    }

    /// Returns descriptions of any weak or unknown algorithms the suite names.
    #[must_use]
    pub fn weaknesses(&self, registry: &PqAlgorithmRegistry) -> Vec<String> {
        let mut issues = Vec::new();
        match registry.get(&self.digest) {
            None => issues.push(format!("unknown digest algorithm '{}'", self.digest)),
            Some(descriptor) if descriptor.needs_migration() => {
                issues.push(format!("digest '{}' should be migrated", self.digest));
            }
            Some(_) => {}
        }
        if let Some(scheme) = &self.signature {
            match registry.get(scheme) {
                None => issues.push(format!("unknown signature scheme '{scheme}'")),
                Some(descriptor) if descriptor.needs_migration() => {
                    issues.push(format!("signature '{scheme}' should be migrated"));
                }
                Some(_) => {}
            }
        }
        issues
    }

    /// Produces an upgraded suite: any weak digest/signature is replaced by the
    /// registry's recommended algorithm of the same kind.
    #[must_use]
    pub fn upgraded(&self, registry: &PqAlgorithmRegistry) -> CryptoSuite {
        let mut next = self.clone();
        if registry.migration_target(&self.digest).is_some()
            && let Some(recommended) = registry.recommended(AlgorithmKind::Digest)
        {
            next.digest = recommended.id.clone();
        }
        if let Some(scheme) = self.signature.clone()
            && registry.migration_target(&scheme).is_some()
            && let Some(recommended) = registry.recommended(AlgorithmKind::Signature)
        {
            next.signature = Some(recommended.id.clone());
        }
        next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_registry_defaults_present() {
        let registry = PqAlgorithmRegistry::with_defaults();
        assert!(!registry.is_empty());
        assert!(registry.contains("sha-512"));
        assert!(registry.contains("concat-sha-512+sha-256"));
        assert!(registry.contains("hash-merkle-lamport-sha256"));
        assert!(registry.contains("ml-dsa-65"));
        assert!(registry.contains("ml-kem-768"));
        assert!(registry.is_quantum_resistant("sha-512"));
        assert!(!registry.is_quantum_resistant("ed25519"));
        assert!(!registry.is_quantum_resistant("does-not-exist"));
        let digest = registry.get("sha-512").expect("sha-512");
        assert_eq!(digest.kind, AlgorithmKind::Digest);
        assert_eq!(digest.quantum_security_bits, 256);
    }

    #[test]
    fn test_recommended_and_migration_target() {
        let registry = PqAlgorithmRegistry::with_defaults();
        let digest = registry.recommended(AlgorithmKind::Digest).expect("digest");
        assert!(digest.quantum_resistant);
        assert_eq!(digest.quantum_security_bits, 256);

        let signature = registry
            .recommended(AlgorithmKind::Signature)
            .expect("signature");
        assert_eq!(signature.id, "ml-dsa-65");
        let kem = registry.recommended(AlgorithmKind::Kem).expect("kem");
        assert_eq!(kem.id, "ml-kem-768");

        assert_eq!(
            registry.migration_target("ed25519").as_deref(),
            Some("ml-dsa-65")
        );
        assert!(registry.migration_target("sha-512").is_none());
        assert!(registry.migration_target("unknown-hash").is_some());
    }

    #[test]
    fn test_catalogue_status_matches_what_is_implemented() {
        let registry = PqAlgorithmRegistry::with_defaults();
        assert!(registry.planned().is_empty());

        for descriptor in registry.list(AlgorithmKind::Signature) {
            if let Some(scheme) = SignatureScheme::from_id(&descriptor.id) {
                assert!(scheme.is_implemented());
                assert!(scheme.is_quantum_resistant());
            }
        }
        assert_eq!(
            SignatureScheme::from_id("ml-dsa-65"),
            Some(SignatureScheme::MlDsa65)
        );
        assert_eq!(SignatureScheme::from_id("nope"), None);
    }

    #[test]
    fn test_suite_quantum_resistance_and_upgrade() {
        let registry = PqAlgorithmRegistry::with_defaults();
        let pq = CryptoSuite::quantum_safe_v1();
        assert!(pq.is_quantum_resistant(&registry));
        assert!(pq.weaknesses(&registry).is_empty());

        let classical = CryptoSuite::classical_v1();
        assert!(!classical.is_quantum_resistant(&registry));
        assert!(!classical.weaknesses(&registry).is_empty());

        let upgraded = classical.upgraded(&registry);
        assert!(upgraded.is_quantum_resistant(&registry));
        assert_eq!(upgraded.signature.as_deref(), Some("ml-dsa-65"));
        // An already-strong suite is left intact.
        let strong = pq.upgraded(&registry);
        assert_eq!(strong.digest, pq.digest);
        assert_eq!(strong.signature, pq.signature);
    }

    #[test]
    fn test_custom_registration_and_serde() {
        let mut registry = PqAlgorithmRegistry::new();
        assert!(registry.is_empty());
        registry.register(AlgorithmDescriptor {
            id: "custom-digest".to_string(),
            kind: AlgorithmKind::Digest,
            display_name: "Custom".to_string(),
            classical_security_bits: 512,
            quantum_security_bits: 256,
            quantum_resistant: true,
            status: AlgorithmStatus::Experimental,
            note: String::new(),
        });
        assert_eq!(registry.len(), 1);
        assert_eq!(registry.list(AlgorithmKind::Digest).len(), 1);
        assert_eq!(registry.list(AlgorithmKind::Signature).len(), 0);

        let suite = CryptoSuite::quantum_safe_v1();
        let json = serde_json::to_string(&suite).expect("ser");
        let back: CryptoSuite = serde_json::from_str(&json).expect("de");
        assert_eq!(suite, back);
    }
}
