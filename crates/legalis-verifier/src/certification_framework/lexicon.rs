//! Lexicon checks of statute text for the certification controls: does a
//! statute name an acceptable cryptographic standard (ISO/IEC 27001 A.10),
//! and does it state a measurable availability requirement (SOC 2
//! availability criteria)?
//!
//! These are **lexicon heuristics** over the statute's own words (title,
//! effect description, discretion logic, effect parameters): they recognise
//! names and figures, they do not understand the sentence around them.
//!
//! An algorithm name counts only when it is not prohibited: the part of the
//! sentence it stands in (parts end at commas, brackets, "and", "but",
//! "while", "whereas") has no word such as "not", "never", "without",
//! "forbidden", "prohibited" or "deprecated". "Not less than" and the like
//! are no prohibition. A part that only lists names ("AES-128, AES-256 are
//! forbidden") is prohibited when a neighbouring part of its sentence is.
//! In doubt a standard is therefore reported as not specified.
//!
//! # Cryptographic standards
//!
//! Recognised as acceptable (current NIST / IETF recommendations):
//! AES (any key size), ChaCha20 / XChaCha20(-Poly1305), RSA with no stated
//! size or a size of at least 2048 bits, ECDSA, EdDSA (Ed25519 / Ed448),
//! X25519 / X448 / ECDH, ML-KEM, ML-DSA, SLH-DSA (and their former names
//! Kyber, Dilithium, SPHINCS+), SHA-2 (SHA-224 / 256 / 384 / 512), SHA-3,
//! HMAC, TLS 1.2 and 1.3, and the FIPS standards 140-2 / 140-3 (modules),
//! 197 (AES), 180-4 (SHA), 186 (signatures), 202 (SHA-3), 203 / 204 / 205
//! (ML-KEM / ML-DSA / SLH-DSA).
//!
//! Not acceptable, and therefore not counted as specifying a standard:
//! DES / 3DES, RC4, MD4 / MD5, SHA-1, SSL, TLS 1.0 / 1.1, RSA below 2048
//! bits, and bare words like "encryption" or "TLS" without a version.
//!
//! # Availability requirements
//!
//! A requirement is measurable when the text has
//!
//! * a percentage in (0, 100] ("99.9 %", "99.95 percent") within
//!   [`WINDOW`] words of `uptime`, `availability`, `available` or `SLA`;
//! * `RTO` / `RPO` (or "recovery time / point objective") within
//!   [`WINDOW`] words of a duration (a number and a unit of time); or
//! * an effect parameter whose name contains `uptime`, `availability` or
//!   `sla` and whose value is a percentage in (0, 100].
//!
//! Words such as "redundancy" or "highly available" alone are not a
//! measurable requirement.

use legalis_core::Statute;

/// How many words a figure may be away from the word it qualifies.
pub(crate) const WINDOW: usize = 6;

/// The statute's words: lower case, split at everything that is not a
/// letter, digit or decimal point; `%` is a word of its own. Trailing
/// points (sentence ends) are removed.
fn flush(current: &mut String, out: &mut Vec<String>) {
    let trimmed = current.trim_matches('.');
    if !trimmed.is_empty() {
        out.push(trimmed.to_string());
    }
    current.clear();
}

pub(super) fn tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for c in text.chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() || c == '.' {
            current.push(c);
        } else {
            flush(&mut current, &mut out);
            if c == '%' {
                out.push("%".to_string());
            }
        }
    }
    flush(&mut current, &mut out);
    out
}

/// The text the checks read, one string per source.
pub(super) fn sources(statute: &Statute) -> Vec<String> {
    let mut out = vec![statute.title.clone(), statute.effect.description.clone()];
    if let Some(logic) = &statute.discretion_logic {
        out.push(logic.clone());
    }
    let mut parameters: Vec<(&String, &String)> = statute.effect.parameters.iter().collect();
    parameters.sort();
    for (key, value) in parameters {
        out.push(format!("{key} {value}"));
    }
    out
}

pub(super) fn number(token: &str) -> Option<f64> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        return None;
    }
    token.parse::<f64>().ok().filter(|v| v.is_finite())
}

fn is_percentage(value: f64) -> bool {
    value > 0.0 && value <= 100.0
}

/// The verdict on one cryptographic name at position `i`: `Some(true)` for
/// an acceptable standard, `Some(false)` for a weak one, `None` for a word
/// that names no algorithm.
fn crypto_name_at(words: &[String], i: usize) -> Option<bool> {
    let word = words.get(i)?.as_str();
    let next = words.get(i + 1).map(String::as_str);
    let next2 = words.get(i + 2).map(String::as_str);
    match word {
        "aes" | "chacha20" | "xchacha20" | "chacha20poly1305" | "xchacha20poly1305" | "ecdsa"
        | "eddsa" | "ed25519" | "ed448" | "x25519" | "x448" | "ecdh" | "ecdhe" | "mlkem"
        | "mldsa" | "slhdsa" | "kyber" | "dilithium" | "sphincs" | "sha2" | "sha3" | "sha224"
        | "sha256" | "sha384" | "sha512" | "hmac" => Some(true),
        "des" | "3des" | "tripledes" | "rc4" | "arcfour" | "md4" | "md5" | "sha1" | "ssl"
        | "sslv2" | "sslv3" => Some(false),
        "ml" => matches!(next, Some("kem" | "dsa")).then_some(true),
        "slh" => matches!(next, Some("dsa")).then_some(true),
        "triple" => matches!(next, Some("des")).then_some(false),
        "sha" => match next {
            Some("1") => Some(false),
            Some("2" | "3" | "224" | "256" | "384" | "512") => Some(true),
            _ => None,
        },
        "rsa" => match next.and_then(number) {
            Some(bits) => Some(bits >= 2048.0),
            None => Some(true),
        },
        "tls" | "tlsv" => match next {
            Some("1.2" | "1.3") => Some(true),
            Some("1.0" | "1.1" | "1") => Some(false),
            _ => None,
        },
        "tlsv1.2" | "tlsv1.3" | "tls1.2" | "tls1.3" => Some(true),
        "tlsv1" | "tlsv1.0" | "tlsv1.1" | "tls1.0" | "tls1.1" => Some(false),
        "fips" => match (next, next2) {
            (Some("140"), Some("2" | "3")) => Some(true),
            (Some("197" | "180" | "186" | "202" | "203" | "204" | "205"), _) => Some(true),
            _ => None,
        },
        _ => {
            if let Some(rest) = word.strip_prefix("aes") {
                return matches!(
                    rest,
                    "128" | "192" | "256" | "128gcm" | "256gcm" | "gcm" | "ccm" | "ctr" | "xts"
                )
                .then_some(true);
            }
            if let Some(bits) = word.strip_prefix("rsa").and_then(number) {
                return Some(bits >= 2048.0);
            }
            None
        }
    }
}

/// Words that prohibit or withdraw what they are said about. "t" is the
/// rest of "mustn't" and the like.
const PROHIBITION_WORDS: [&str; 31] = [
    "not",
    "no",
    "never",
    "without",
    "neither",
    "nor",
    "cannot",
    "t",
    "except",
    "excluding",
    "excluded",
    "forbidden",
    "forbids",
    "forbid",
    "prohibited",
    "prohibits",
    "prohibit",
    "banned",
    "disallowed",
    "disallow",
    "unacceptable",
    "deprecated",
    "obsolete",
    "withdrawn",
    "retired",
    "disabled",
    "insecure",
    "avoid",
    "avoided",
    "instead",
    "broken",
];

fn is_prohibition_at(words: &[String], i: usize) -> bool {
    let bound = matches!(
        words.get(i + 1).map(String::as_str),
        Some(
            "less"
                | "fewer"
                | "weaker"
                | "lower"
                | "shorter"
                | "smaller"
                | "older"
                | "below"
                | "earlier"
                | "only"
        )
    );
    PROHIBITION_WORDS.contains(&words[i].as_str())
        && !(bound && matches!(words[i].as_str(), "not" | "no"))
}

/// The words of a part of a sentence, and whether they only list names.
struct Part {
    words: Vec<String>,
    names_only: bool,
    prohibited: bool,
}

impl Part {
    fn new(words: Vec<String>) -> Self {
        let mut named = vec![false; words.len()];
        for i in 0..words.len() {
            if crypto_name_at(&words, i).is_some() {
                named[i] = true;
                // The rest of a name: "ml kem 768", "aes 256 gcm".
                for (word, named) in words.iter().zip(&mut named).skip(i + 1) {
                    let part_of_name = number(word).is_some()
                        || matches!(
                            word.as_str(),
                            "kem"
                                | "dsa"
                                | "des"
                                | "gcm"
                                | "ccm"
                                | "ctr"
                                | "xts"
                                | "poly1305"
                                | "bit"
                                | "bits"
                        );
                    if !part_of_name {
                        break;
                    }
                    *named = true;
                }
            }
        }
        let names_only = named.contains(&true)
            && words
                .iter()
                .zip(&named)
                .all(|(w, named)| *named || w == "or");
        let prohibited = (0..words.len()).any(|i| is_prohibition_at(&words, i));
        Self {
            words,
            names_only,
            prohibited,
        }
    }
}

/// The sentences of a text (ended by `;`, `!`, `?`, a line break or a point
/// before a space) as parts (see the [module documentation](self)).
fn sentences(text: &str) -> Vec<Vec<Part>> {
    let mut raw = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let ends = matches!(c, ';' | '!' | '?' | '\n')
            || c == '.' && chars.peek().is_none_or(|n| n.is_whitespace());
        if ends {
            raw.push(String::new());
        } else if let Some(sentence) = raw.last_mut() {
            sentence.push(c);
        }
    }
    raw.iter()
        .map(|sentence| {
            let mut parts = Vec::new();
            for piece in sentence.split([',', '(', ')', '[', ']']) {
                let mut words = Vec::new();
                for word in tokens(piece) {
                    if matches!(word.as_str(), "and" | "but" | "while" | "whereas") {
                        parts.push(std::mem::take(&mut words));
                    } else {
                        words.push(word);
                    }
                }
                parts.push(words);
            }
            parts
                .into_iter()
                .filter(|words| !words.is_empty())
                .map(Part::new)
                .collect()
        })
        .collect()
}

/// The words of every part of the statute's texts that is not prohibited.
fn affirmed_parts(statute: &Statute) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for text in sources(statute) {
        for parts in sentences(&text) {
            let speaks = |p: &&Part| !p.names_only;
            for (i, part) in parts.iter().enumerate() {
                let neighbour_prohibits = part.names_only
                    && (parts[..i]
                        .iter()
                        .rev()
                        .find(speaks)
                        .is_some_and(|p| p.prohibited)
                        || parts[i + 1..]
                            .iter()
                            .find(speaks)
                            .is_some_and(|p| p.prohibited));
                if !part.prohibited && !neighbour_prohibits {
                    out.push(part.words.clone());
                }
            }
        }
    }
    out
}

/// Whether the statute names at least one acceptable cryptographic
/// standard that it does not prohibit (see the
/// [module documentation](self)).
pub(crate) fn specifies_crypto_standards(statute: &Statute) -> bool {
    affirmed_parts(statute)
        .iter()
        .any(|words| (0..words.len()).any(|i| crypto_name_at(words, i) == Some(true)))
}

/// The weak cryptographic names in the statute that it does not prohibit,
/// as written in the text (lower case).
pub(crate) fn weak_crypto_names(statute: &Statute) -> Vec<String> {
    let mut out = Vec::new();
    for words in affirmed_parts(statute) {
        for i in 0..words.len() {
            if crypto_name_at(&words, i) == Some(false) {
                // Names of two words: a family and its version or size.
                let two_words =
                    matches!(words[i].as_str(), "tls" | "tlsv" | "sha" | "rsa" | "triple");
                let end = if two_words { i + 2 } else { i + 1 }.min(words.len());
                out.push(words[i..end].join(" "));
            }
        }
    }
    out
}

const AVAILABILITY_WORDS: [&str; 4] = ["uptime", "availability", "available", "sla"];
const TIME_UNITS: [&str; 16] = [
    "ms",
    "millisecond",
    "milliseconds",
    "s",
    "sec",
    "second",
    "seconds",
    "min",
    "mins",
    "minute",
    "minutes",
    "h",
    "hr",
    "hrs",
    "hour",
    "hours",
];
const LONG_TIME_UNITS: [&str; 4] = ["day", "days", "week", "weeks"];

fn near(words: &[String], i: usize, pred: impl Fn(usize) -> bool) -> bool {
    let lo = i.saturating_sub(WINDOW);
    let hi = (i + WINDOW).min(words.len().saturating_sub(1));
    (lo..=hi).any(pred)
}

/// Position of every percentage in (0, 100]: a number followed by `%` or
/// `percent`.
fn percentages(words: &[String]) -> Vec<usize> {
    (0..words.len())
        .filter(|&i| {
            let value = number(&words[i]);
            let marked = matches!(words.get(i + 1).map(String::as_str), Some("%" | "percent"));
            value.is_some_and(is_percentage) && marked
        })
        .collect()
}

fn is_duration_at(words: &[String], i: usize) -> bool {
    let unit_follows = |unit: Option<&String>| {
        unit.is_some_and(|u| {
            TIME_UNITS.contains(&u.as_str()) || LONG_TIME_UNITS.contains(&u.as_str())
        })
    };
    if number(&words[i]).is_some() && unit_follows(words.get(i + 1)) {
        return true;
    }
    // "4h", "30min", "15s": number and unit in one word.
    let word = &words[i];
    let split = word
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(word.len());
    let (digits, unit) = word.split_at(split);
    number(digits).is_some()
        && (TIME_UNITS.contains(&unit) || LONG_TIME_UNITS.contains(&unit))
        && !unit.is_empty()
}

fn is_recovery_objective_at(words: &[String], i: usize) -> bool {
    match words[i].as_str() {
        "rto" | "rpo" => true,
        "recovery" => {
            matches!(words.get(i + 1).map(String::as_str), Some("time" | "point"))
                && matches!(words.get(i + 2).map(String::as_str), Some("objective"))
        }
        _ => false,
    }
}

/// Whether the statute states a measurable availability requirement (see
/// the [module documentation](self)).
pub(crate) fn has_availability_requirements(statute: &Statute) -> bool {
    let parameter_rule = statute.effect.parameters.iter().any(|(key, value)| {
        let key = key.to_ascii_lowercase();
        let named = ["uptime", "availability", "sla"]
            .iter()
            .any(|w| key.contains(w));
        let figure = value.trim().trim_end_matches('%').trim();
        named && number(figure).is_some_and(is_percentage)
    });
    if parameter_rule {
        return true;
    }
    sources(statute).iter().any(|text| {
        let words = tokens(text);
        let percentage_rule = percentages(&words).into_iter().any(|p| {
            near(&words, p, |j| {
                AVAILABILITY_WORDS.contains(&words[j].as_str())
            })
        });
        let objective_rule = (0..words.len()).any(|i| {
            is_recovery_objective_at(&words, i) && near(&words, i, |j| is_duration_at(&words, j))
        });
        percentage_rule || objective_rule
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use legalis_core::{Effect, EffectType};

    fn statute(title: &str, description: &str) -> Statute {
        Statute::new("s", title, Effect::new(EffectType::Obligation, description))
    }

    #[test]
    fn named_acceptable_algorithms_specify_a_standard() {
        for text in [
            "Records shall be encrypted with AES-256-GCM",
            "Encrypt data using AES",
            "Transport encryption: TLS 1.3 only.",
            "Encryption keys are protected by modules validated to FIPS 140-3",
            "Use ML-KEM-768 for key establishment",
            "Signatures use Ed25519 or SLH-DSA",
            "Hashes are SHA-256",
            "Keys are RSA 3072 bits",
            "Use XChaCha20-Poly1305 encryption",
            "tlsv1.2 or later",
        ] {
            assert!(
                specifies_crypto_standards(&statute("Data encryption", text)),
                "{text}"
            );
        }
    }

    #[test]
    fn vague_or_weak_cryptography_is_not_a_standard() {
        for text in [
            "Data shall be encrypted",
            "Use strong cryptography",
            "Encrypt with DES",
            "Use Triple DES encryption",
            "Encrypt with RC4",
            "Hashes are MD5",
            "Hashes are SHA-1",
            "Use TLS 1.0 or TLS 1.1 encryption",
            "Use TLS encryption",
            "Use RSA 1024 encryption",
            "Use SSLv3",
            // "aes" inside another word is not AES.
            "Encrypt files in the Aesthetics department",
            "Crypto-agility is required",
        ] {
            assert!(
                !specifies_crypto_standards(&statute("Data encryption", text)),
                "{text}"
            );
        }
        assert_eq!(
            weak_crypto_names(&statute("x", "Use TLS 1.0 and MD5")),
            vec!["tls 1.0".to_string(), "md5".to_string()]
        );
    }

    #[test]
    fn parameters_and_discretion_logic_are_read() {
        let mut s = statute("Data encryption", "Data shall be encrypted");
        assert!(!specifies_crypto_standards(&s));
        s.effect
            .parameters
            .insert("cipher".to_string(), "AES-128".to_string());
        assert!(specifies_crypto_standards(&s));
        let mut s = statute("Data encryption", "Data shall be encrypted");
        s.discretion_logic = Some("The operator chooses ChaCha20".to_string());
        assert!(specifies_crypto_standards(&s));
    }

    #[test]
    fn measurable_availability_requirements_are_recognised() {
        for text in [
            "The service shall have 99.95% uptime",
            "Availability of at least 99.9 percent per month",
            "SLA: 99.5 %",
            "RTO of 4 hours and RPO of 15 minutes",
            "Recovery time objective: 30min",
        ] {
            assert!(
                has_availability_requirements(&statute("Service availability", text)),
                "{text}"
            );
        }
        let mut s = statute("Service availability", "Keep it available");
        s.effect
            .parameters
            .insert("uptime_target".to_string(), "99.99".to_string());
        assert!(has_availability_requirements(&s));
    }

    #[test]
    fn unmeasurable_availability_wording_is_rejected() {
        for text in [
            "The service shall be highly available",
            "Redundancy is required",
            "Availability is important",
            "Uptime matters; 150% effort expected",
            "RTO must be short",
            // A percentage far from any availability word.
            "Availability is reviewed by a committee of members that also decides about the 99% fee",
        ] {
            assert!(
                !has_availability_requirements(&statute("Service availability", text)),
                "{text}"
            );
        }
        let mut s = statute("Service availability", "Keep it available");
        s.effect
            .parameters
            .insert("uptime_target".to_string(), "high".to_string());
        assert!(!has_availability_requirements(&s));
    }

    #[test]
    fn a_prohibited_algorithm_is_not_specified() {
        for text in [
            "AES-256 is forbidden",
            "AES must not be used",
            "Do not use AES-128",
            "The use of RSA 4096 is prohibited",
            "TLS 1.2 is deprecated",
            "Encrypt without AES",
            "Never use ChaCha20",
            "AES-128, AES-256 are forbidden",
            "Do not use AES-128 and AES-256",
            "Operators mustn't use AES",
        ] {
            assert!(
                !specifies_crypto_standards(&statute("Data encryption", text)),
                "{text}"
            );
        }
        for text in [
            "DES is forbidden; use AES-256",
            "MD5 must not be used. Hashes are SHA-256",
            "Encrypt with AES-256, never with DES",
            "Use TLS 1.3 only, TLS 1.0 is prohibited",
            "Keys must be AES-256 and may not be shared",
            "RSA keys of not less than 3072 bits: RSA 3072",
            "Approved: AES-128, AES-256",
        ] {
            assert!(
                specifies_crypto_standards(&statute("Data encryption", text)),
                "{text}"
            );
        }
    }
}
