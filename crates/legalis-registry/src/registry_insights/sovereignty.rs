//! Data residency of statutes and access decisions.
//!
//! The residency of a statute is the region in its metadata under
//! [`RESIDENCY_METADATA_KEY`] (a region code: `EU`, `US`, `UK`, `APAC`,
//! `JP`, `CN`, or any other code as a custom region), otherwise the region
//! of its jurisdiction ([`region_for_jurisdiction`]). A statute whose
//! residency cannot be determined is never accessible.
//!
//! Access from region `Q` to a statute resident in `R` is allowed when
//! `Q == R`, or when residency is not strict, `Q` is a region the
//! deployment serves (its primary or an allowed region) and `R` permits
//! transfers to `Q` ([`GeographicRegion::allows_transfer_to`]: EU data only
//! to the EU and the UK, under an adequacy decision).

use crate::{DataSovereigntyConfig, GeographicRegion, StatuteRegistry};

/// Metadata key holding a statute's data-residency region code.
pub const RESIDENCY_METADATA_KEY: &str = "data_residency";

/// The 27 EU member states (ISO 3166-1 alpha-2; Greece also as `EL`).
const EU_MEMBERS: &[&str] = &[
    "AT", "BE", "BG", "HR", "CY", "CZ", "DK", "EE", "FI", "FR", "DE", "GR", "EL", "HU", "IE", "IT",
    "LV", "LT", "LU", "MT", "NL", "PL", "PT", "RO", "SK", "SI", "ES", "SE",
];
/// Asia-Pacific jurisdictions mapped to `APAC` (Japan and China have their
/// own regions).
const APAC: &[&str] = &[
    "AU", "NZ", "SG", "KR", "IN", "HK", "TW", "ID", "MY", "TH", "PH", "VN",
];

/// The region of a jurisdiction code: the part before the first `-` or `_`
/// (so `US-CA` is `US`), case-insensitively; `EU` and the member states are
/// the EU, `UK` and `GB` the UK, `US` the US, `JP` Japan, `CN` China, the
/// Asia-Pacific codes above APAC. `None` for anything else.
pub fn region_for_jurisdiction(jurisdiction: &str) -> Option<GeographicRegion> {
    let code = jurisdiction
        .split(['-', '_'])
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_uppercase();
    match code.as_str() {
        "EU" => Some(GeographicRegion::EU),
        "UK" | "GB" => Some(GeographicRegion::UK),
        "US" => Some(GeographicRegion::US),
        "JP" => Some(GeographicRegion::Japan),
        "CN" => Some(GeographicRegion::China),
        "APAC" => Some(GeographicRegion::APAC),
        c if EU_MEMBERS.contains(&c) => Some(GeographicRegion::EU),
        c if APAC.contains(&c) => Some(GeographicRegion::APAC),
        _ => None,
    }
}

fn region_for_code(code: &str) -> Option<GeographicRegion> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        region_for_jurisdiction(trimmed)
            .unwrap_or_else(|| GeographicRegion::Custom(trimmed.to_string())),
    )
}

/// The outcome of [`StatuteRegistry::sovereignty_decision`].
///
/// Data residency of statutes and access decisions.
///
/// The residency of a statute is the region in its metadata under
/// [`RESIDENCY_METADATA_KEY`] (a region code: `EU`, `US`, `UK`, `APAC`,
/// `JP`, `CN`, or any other code as a custom region), otherwise the region
/// of its jurisdiction ([`region_for_jurisdiction`]). A statute whose
/// residency cannot be determined is never accessible.
///
/// Access from region `Q` to a statute resident in `R` is allowed when
/// `Q == R`, or when residency is not strict, `Q` is a region the
/// deployment serves (its primary or an allowed region) and `R` permits
/// transfers to `Q` ([`GeographicRegion::allows_transfer_to`]: EU data only
/// to the EU and the UK, under an adequacy decision).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SovereigntyDecision {
    /// Whether the access is allowed.
    pub allowed: bool,
    /// The statute's residency, when it could be determined.
    pub residency: Option<GeographicRegion>,
    /// Why.
    pub reason: String,
}

impl SovereigntyDecision {
    fn deny(residency: Option<GeographicRegion>, reason: String) -> Self {
        Self {
            allowed: false,
            residency,
            reason,
        }
    }
}

impl StatuteRegistry {
    /// The data-residency region of a registered statute (see the
    /// [`SovereigntyDecision`]).
    pub fn statute_residency(&self, statute_id: &str) -> Option<GeographicRegion> {
        let entry = self.statutes.get(statute_id)?;
        match entry.metadata.get(RESIDENCY_METADATA_KEY) {
            Some(code) => region_for_code(code),
            None => region_for_jurisdiction(&entry.jurisdiction),
        }
    }

    /// Decides whether `requesting_region` may access `statute_id` under
    /// `config` (see the [`SovereigntyDecision`]).
    pub fn sovereignty_decision(
        &self,
        statute_id: &str,
        requesting_region: &GeographicRegion,
        config: &DataSovereigntyConfig,
    ) -> SovereigntyDecision {
        if !self.statutes.contains_key(statute_id) {
            return SovereigntyDecision::deny(
                None,
                format!("statute '{statute_id}' is not registered"),
            );
        }
        let Some(residency) = self.statute_residency(statute_id) else {
            return SovereigntyDecision::deny(
                None,
                format!("the residency of '{statute_id}' is unknown"),
            );
        };
        if &residency == requesting_region {
            return SovereigntyDecision {
                allowed: true,
                residency: Some(residency),
                reason: "access from the region of residence".to_string(),
            };
        }
        if config.strict_residency {
            return SovereigntyDecision::deny(
                Some(residency),
                "strict residency: access only from the region of residence".to_string(),
            );
        }
        let served = requesting_region == &config.primary_region
            || config.allowed_regions.contains(requesting_region);
        if !served {
            return SovereigntyDecision::deny(
                Some(residency),
                format!(
                    "region {} is not served by this deployment",
                    requesting_region.code()
                ),
            );
        }
        if !residency.allows_transfer_to(requesting_region) {
            return SovereigntyDecision::deny(
                Some(residency.clone()),
                format!(
                    "data resident in {} may not be transferred to {}",
                    residency.code(),
                    requesting_region.code()
                ),
            );
        }
        SovereigntyDecision {
            allowed: true,
            residency: Some(residency),
            reason: "transfer permitted".to_string(),
        }
    }

    /// Whether the deployment described by `config` may hold the statute
    /// (its residency is known and allowed by the configuration).
    pub(crate) fn residency_permitted(
        &self,
        statute_id: &str,
        config: &DataSovereigntyConfig,
    ) -> bool {
        self.statute_residency(statute_id)
            .is_some_and(|r| config.is_region_allowed(&r))
    }
}
