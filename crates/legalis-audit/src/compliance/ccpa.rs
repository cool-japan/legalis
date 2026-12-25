//! What the CCPA reports are based on: the business's own policy and its
//! register of opt-outs from sale.

use super::policies::flag;
use crate::{AuditError, AuditRecord, AuditResult};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Metadata key that puts one record under a legal hold when `"true"`.
pub const LEGAL_HOLD_METADATA_KEY: &str = "legal_hold";

/// What a business states about the personal information in its audit
/// records. Nothing has a default: a report that needs what is missing is
/// refused as "not configured".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct CcpaPolicy {
    business_purpose: Option<String>,
    retention_days: Option<u32>,
    exemptions_decided: bool,
    held_subjects: BTreeSet<Uuid>,
    required_retention: Option<(u32, String)>,
    exempt_statutes: BTreeMap<String, String>,
}

impl CcpaPolicy {
    /// The business purpose for which the information is collected.
    #[must_use]
    pub fn with_business_purpose(mut self, purpose: impl Into<String>) -> Self {
        self.business_purpose = Some(purpose.into()).filter(|p| !p.trim().is_empty());
        self
    }

    /// How long the records are kept, as told to the consumer.
    #[must_use]
    pub fn with_retention_days(mut self, days: u32) -> Self {
        self.retention_days = Some(days);
        self
    }

    /// Subjects under a legal hold: none of their records may be deleted. A
    /// single record is held by its metadata [`LEGAL_HOLD_METADATA_KEY`].
    #[must_use]
    pub fn with_legal_holds(mut self, subjects: impl IntoIterator<Item = Uuid>) -> Self {
        self.held_subjects = subjects.into_iter().collect();
        self.exemptions_decided = true;
        self
    }

    /// Records younger than `days` must be kept, for `reason` (for example
    /// the law that demands it).
    #[must_use]
    pub fn with_required_retention(mut self, days: u32, reason: impl Into<String>) -> Self {
        self.required_retention = Some((days, reason.into()));
        self.exemptions_decided = true;
        self
    }

    /// Decisions under `statute_id` are exempt from deletion for `reason`.
    #[must_use]
    pub fn with_exempt_statute(
        mut self,
        statute_id: impl Into<String>,
        reason: impl Into<String>,
    ) -> Self {
        self.exempt_statutes
            .insert(statute_id.into(), reason.into());
        self.exemptions_decided = true;
        self
    }

    /// States that no exemption applies apart from legal holds in the
    /// records' metadata.
    #[must_use]
    pub fn without_exemptions(mut self) -> Self {
        self.held_subjects.clear();
        self.required_retention = None;
        self.exempt_statutes.clear();
        self.exemptions_decided = true;
        self
    }

    /// The business purpose, if stated.
    #[must_use]
    pub fn business_purpose(&self) -> Option<&str> {
        self.business_purpose.as_deref()
    }

    /// The retention period, if stated.
    #[must_use]
    pub fn retention_days(&self) -> Option<u32> {
        self.retention_days
    }

    pub(super) fn decides_exemptions(&self) -> bool {
        self.exemptions_decided
    }

    /// Why `record` is exempt from deletion at time `at`; empty when it is
    /// not.
    #[must_use]
    pub fn exemptions(&self, record: &AuditRecord, at: DateTime<Utc>) -> Vec<String> {
        let mut reasons = BTreeSet::new();
        if self.held_subjects.contains(&record.subject_id)
            || flag(record, LEGAL_HOLD_METADATA_KEY) == Some(true)
        {
            reasons.insert("Legal hold".to_string());
        }
        if let Some((days, reason)) = &self.required_retention {
            let until =
                crate::timespan::after(record.timestamp, crate::timespan::days(i64::from(*days)));
            if at < until {
                reasons.insert(reason.clone());
            }
        }
        if let Some(reason) = self.exempt_statutes.get(&record.statute_id) {
            reasons.insert(reason.clone());
        }
        reasons.into_iter().collect()
    }
}

/// One opt-out from the sale of personal information.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct CcpaOptOut {
    /// Who opted out.
    pub subject_id: Uuid,
    /// Since when.
    pub since: DateTime<Utc>,
}

const REGISTER_FORMAT: &str = "legalis-audit-ccpa-opt-outs";
const REGISTER_VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct RegisterFile {
    format: String,
    version: u32,
    opt_outs: Vec<CcpaOptOut>,
}

/// The consumers who opted out of the sale of their information.
///
/// [`CcpaOptOutRegister::open`] keeps it in a file: a change has succeeded
/// when the new file is written and synced. Changes from several registers over one file
/// are combined (a lock file beside it, read again under the lock); a
/// register sees the others' changes after its own next change or
/// [`CcpaOptOutRegister::refresh`]. The file is not authenticated.
#[derive(Debug, Clone, Default)]
pub struct CcpaOptOutRegister {
    path: Option<PathBuf>,
    opt_outs: BTreeMap<Uuid, DateTime<Utc>>,
}

impl CcpaOptOutRegister {
    /// A register that ends with the process.
    #[must_use]
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// The register in the file at `path`, created by the first change.
    ///
    /// # Errors
    ///
    /// I/O errors; [`AuditError::InvalidRecord`] or
    /// [`AuditError::SerializationError`] when the file is no register.
    pub fn open(path: impl AsRef<Path>) -> AuditResult<Self> {
        let mut register = Self {
            path: Some(path.as_ref().to_path_buf()),
            opt_outs: BTreeMap::new(),
        };
        register.refresh()?;
        Ok(register)
    }

    /// Reads the file again (nothing to do for a register in memory).
    ///
    /// # Errors
    ///
    /// As [`CcpaOptOutRegister::open`]; the register is unchanged then.
    pub fn refresh(&mut self) -> AuditResult<()> {
        if let Some(path) = &self.path {
            self.opt_outs = load(path)?;
        }
        Ok(())
    }

    /// Records that `subject_id` opts out as of `at`. An opt-out that is
    /// recorded already keeps its date.
    ///
    /// # Errors
    ///
    /// I/O errors and those of [`CcpaOptOutRegister::open`]; the opt-out is
    /// not recorded then.
    pub fn opt_out(&mut self, subject_id: Uuid, at: DateTime<Utc>) -> AuditResult<CcpaOptOut> {
        self.change(|all| CcpaOptOut {
            subject_id,
            since: *all.entry(subject_id).or_insert(at),
        })
    }

    /// Removes the opt-out of `subject_id` (who opts in again); returns
    /// whether there was one.
    ///
    /// # Errors
    ///
    /// As [`CcpaOptOutRegister::opt_out`].
    pub fn withdraw(&mut self, subject_id: Uuid) -> AuditResult<bool> {
        self.change(|all| all.remove(&subject_id).is_some())
    }

    /// Whether the information of `subject_id` must not be sold at `at`.
    #[must_use]
    pub fn is_opted_out(&self, subject_id: Uuid, at: DateTime<Utc>) -> bool {
        self.opt_outs
            .get(&subject_id)
            .is_some_and(|since| *since <= at)
    }

    /// Every opt-out, by subject.
    pub fn opt_outs(&self) -> impl Iterator<Item = CcpaOptOut> + '_ {
        self.opt_outs.iter().map(|(subject_id, since)| CcpaOptOut {
            subject_id: *subject_id,
            since: *since,
        })
    }

    fn change<T>(
        &mut self,
        change: impl FnOnce(&mut BTreeMap<Uuid, DateTime<Utc>>) -> T,
    ) -> AuditResult<T> {
        let Some(path) = &self.path else {
            return Ok(change(&mut self.opt_outs));
        };
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(beside(path, "lock"))?;
        lock.lock()?;
        let before = load(path)?;
        let mut opt_outs = before.clone();
        let value = change(&mut opt_outs);
        if opt_outs != before {
            save(path, &opt_outs)?;
        }
        self.opt_outs = opt_outs;
        Ok(value)
    }
}

fn beside(path: &Path, extension: &str) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".");
    name.push(extension);
    PathBuf::from(name)
}

fn load(path: &Path) -> AuditResult<BTreeMap<Uuid, DateTime<Utc>>> {
    let data = match std::fs::read(path) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.into()),
    };
    let file: RegisterFile = serde_json::from_slice(&data)?;
    if file.format != REGISTER_FORMAT || file.version != REGISTER_VERSION {
        return Err(AuditError::InvalidRecord(format!(
            "'{}' version {} is not a CCPA opt-out register of version {REGISTER_VERSION}",
            file.format, file.version
        )));
    }
    let count = file.opt_outs.len();
    let opt_outs: BTreeMap<_, _> = file
        .opt_outs
        .into_iter()
        .map(|o| (o.subject_id, o.since))
        .collect();
    if opt_outs.len() != count {
        return Err(AuditError::InvalidRecord(
            "the CCPA opt-out register names a subject twice".into(),
        ));
    }
    Ok(opt_outs)
}

fn save(path: &Path, opt_outs: &BTreeMap<Uuid, DateTime<Utc>>) -> AuditResult<()> {
    let data = serde_json::to_vec_pretty(&RegisterFile {
        format: REGISTER_FORMAT.to_string(),
        version: REGISTER_VERSION,
        opt_outs: opt_outs
            .iter()
            .map(|(subject_id, since)| CcpaOptOut {
                subject_id: *subject_id,
                since: *since,
            })
            .collect(),
    })?;
    let temporary = beside(path, "tmp");
    let written = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&data)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    })();
    if let Err(e) = written {
        // The register is unchanged; the remains only take space.
        let _ = std::fs::remove_file(&temporary);
        return Err(e.into());
    }
    // The new register is in place: only its survival of a power loss is open.
    if let Err(e) = crate::storage::jsonl::repair::sync_parent(path) {
        tracing::warn!("the directory of {} was not synced: {e}", path.display());
    }
    Ok(())
}
