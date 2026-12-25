//! Additional impl blocks for StatuteRegistry (split from types_4.rs).

use chrono::{DateTime, Utc};
// serde_json used via fully-qualified paths below
use std::collections::{HashMap, HashSet};

use super::functions::RegistryResult;
use super::types::{DuplicateCandidate, EnrichmentType, FieldProfile, RegistryError};
#[cfg(feature = "yaml")]
use super::types_3::BackupMetadata;
use super::types_3::{BulkConfig, DataProfile, RegistryDifference, StatuteDifferenceDetail};
use super::types_4::StatuteRegistry;
#[cfg(feature = "yaml")]
use super::types_5::RegistryBackup;
use super::types_5::{
    ComplianceDashboard, LineageEntry, PiiDetector, QualityAssessment, StatuteDiff,
};
use super::types_6::{AuditReportConfig, StatuteEntry, StatuteStatus};
use super::types_7::{
    BulkOperationResult, DataSovereigntyConfig, DuplicateDetectionResult, EnrichmentResult,
    EnrichmentSuggestion, GeographicRegion, HealthCheckResult, OperationMetrics, SimilarityScore,
};
#[cfg(feature = "csv-export")]
use super::types_8::StatuteSummary;
use super::types_8::{AuditReport, EnrichmentConfig, PiiScanResult, QualityScore};

impl StatuteRegistry {
    /// Computes the difference between two versions of a statute.
    ///
    /// # Errors
    ///
    /// Returns an error if either version is not found.
    pub fn diff(
        &self,
        statute_id: &str,
        old_version: u32,
        new_version: u32,
    ) -> RegistryResult<StatuteDiff> {
        let old = self.get_version(statute_id, old_version)?;
        let new = self.get_version(statute_id, new_version)?;
        Ok(StatuteDiff::compute(old, new))
    }
    /// Computes the difference between a version and the latest version.
    pub fn diff_with_latest(
        &self,
        statute_id: &str,
        old_version: u32,
    ) -> RegistryResult<StatuteDiff> {
        let latest_version = self
            .latest_version(statute_id)
            .ok_or_else(|| RegistryError::StatuteNotFound(statute_id.to_string()))?;
        self.diff(statute_id, old_version, latest_version)
    }
}
impl StatuteRegistry {
    /// Returns the current operation metrics.
    ///
    /// Successful calls count by kind: `register`, `update`, `delete`
    /// (also through `archive_statute`), `set_status`, `add_tag` /
    /// `remove_tag`, `add_metadata` / `remove_metadata`; reads are `get`
    /// (with a cache hit or miss) and `get_uncached`; searches are `search`,
    /// `full_text_search`, `fuzzy_search`, `query_by_tag` and
    /// `query_by_jurisdiction`; a webhook trigger is an event recorded while
    /// at least one webhook is subscribed. `validation_failures` counts
    /// counted operations refused for their input (a duplicate id, an
    /// invalid operation, an ETag mismatch); every failed counted operation
    /// is in [`StatuteRegistry::failed_operation_count`]. 0.1.6 always
    /// returned zeros.
    pub fn metrics(&self) -> OperationMetrics {
        self.metrics_snapshot()
    }
}
#[cfg(feature = "yaml")]
impl StatuteRegistry {
    /// Exports the registry to YAML format.
    ///
    /// # Errors
    ///
    /// Returns an error if YAML serialization fails.
    pub fn export_yaml(&self) -> Result<String, serde_yaml::Error> {
        let backup = RegistryBackup {
            statutes: self.statutes.values().cloned().collect(),
            versions: self.versions.clone(),
            events: self.event_store.all_events().into_iter().cloned().collect(),
            metadata: BackupMetadata {
                created_at: Utc::now(),
                format_version: "1.0".to_string(),
                statute_count: self.statutes.len(),
                event_count: self.event_store.count(),
                description: Some("YAML export".to_string()),
            },
        };
        serde_yaml::to_string(&backup)
    }
    /// Imports a registry from YAML format.
    ///
    /// # Errors
    ///
    /// Returns an error if YAML deserialization fails or the backup is invalid.
    pub fn import_yaml(&mut self, yaml: &str) -> Result<(), Box<dyn std::error::Error>> {
        let backup: RegistryBackup = serde_yaml::from_str(yaml)?;
        self.restore_from_backup(backup)?;
        Ok(())
    }
    /// Exports a single statute entry to YAML.
    pub fn export_statute_yaml(entry: &StatuteEntry) -> Result<String, serde_yaml::Error> {
        serde_yaml::to_string(entry)
    }
    /// Imports a single statute entry from YAML.
    pub fn import_statute_yaml(yaml: &str) -> Result<StatuteEntry, serde_yaml::Error> {
        serde_yaml::from_str(yaml)
    }
}
#[cfg(feature = "csv-export")]
impl StatuteRegistry {
    /// Exports statute summaries to CSV format.
    ///
    /// # Errors
    ///
    /// Returns an error if CSV serialization fails.
    pub fn export_summaries_csv(&self) -> Result<String, csv::Error> {
        let mut wtr = csv::Writer::from_writer(vec![]);
        wtr.write_record([
            "statute_id",
            "title",
            "version",
            "status",
            "jurisdiction",
            "tags",
            "created_at",
            "modified_at",
            "is_active",
        ])?;
        for entry in self.statutes.values() {
            let summary = StatuteSummary::from(entry);
            wtr.write_record([
                &summary.statute_id,
                &summary.title,
                &summary.version.to_string(),
                &format!("{:?}", summary.status),
                &summary.jurisdiction,
                &summary.tags.join(";"),
                &summary.created_at.to_rfc3339(),
                &summary.modified_at.to_rfc3339(),
                &summary.is_active.to_string(),
            ])?;
        }
        let data = wtr
            .into_inner()
            .map_err(|e| csv::Error::from(std::io::Error::other(e)))?;
        Ok(String::from_utf8(data).unwrap_or_default())
    }
    /// Exports filtered statute summaries to CSV format.
    ///
    /// # Errors
    ///
    /// Returns an error if CSV serialization fails.
    pub fn export_filtered_csv(
        &self,
        filter: impl Fn(&StatuteEntry) -> bool,
    ) -> Result<String, csv::Error> {
        let mut wtr = csv::Writer::from_writer(vec![]);
        wtr.write_record([
            "statute_id",
            "title",
            "version",
            "status",
            "jurisdiction",
            "tags",
            "created_at",
            "modified_at",
            "is_active",
        ])?;
        for entry in self.statutes.values().filter(|e| filter(e)) {
            let summary = StatuteSummary::from(entry);
            wtr.write_record([
                &summary.statute_id,
                &summary.title,
                &summary.version.to_string(),
                &format!("{:?}", summary.status),
                &summary.jurisdiction,
                &summary.tags.join(";"),
                &summary.created_at.to_rfc3339(),
                &summary.modified_at.to_rfc3339(),
                &summary.is_active.to_string(),
            ])?;
        }
        let data = wtr
            .into_inner()
            .map_err(|e| csv::Error::from(std::io::Error::other(e)))?;
        Ok(String::from_utf8(data).unwrap_or_default())
    }
}
#[cfg(feature = "compression")]
impl StatuteRegistry {
    /// Exports a compressed backup.
    ///
    /// # Errors
    ///
    /// Returns an error if serialization or compression fails.
    pub fn export_compressed_backup(
        &self,
        description: Option<String>,
    ) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        use oxiarc_deflate::gzip::gzip_compress;
        let json = self.export_backup(description)?;
        let compressed = gzip_compress(json.as_bytes(), 6)?;
        Ok(compressed)
    }
    /// Imports a compressed backup.
    ///
    /// # Errors
    ///
    /// Returns an error if decompression or deserialization fails, and for a
    /// backup of more than
    /// [`MAX_RESTORED_BACKUP_BYTES`](crate::autonomous::MAX_RESTORED_BACKUP_BYTES)
    /// decompressed (a small file can expand to more than the memory holds).
    pub fn import_compressed_backup(
        &mut self,
        compressed: &[u8],
    ) -> Result<(), Box<dyn std::error::Error>> {
        self.import_compressed_backup_within(
            compressed,
            crate::autonomous::MAX_RESTORED_BACKUP_BYTES,
        )
    }
    pub(crate) fn import_compressed_backup_within(
        &mut self,
        compressed: &[u8],
        max_bytes: usize,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bytes = crate::autonomous::gunzip(compressed, max_bytes)?;
        let json = String::from_utf8(bytes)?;
        self.import_backup(&json)?;
        Ok(())
    }
    /// Returns the compression ratio of a backup (original_size / compressed_size).
    pub fn compression_ratio(
        &self,
        description: Option<String>,
    ) -> Result<f64, Box<dyn std::error::Error>> {
        let original = self.export_backup(description)?;
        let compressed = self.export_compressed_backup(None)?;
        Ok(original.len() as f64 / compressed.len() as f64)
    }
}
impl StatuteRegistry {
    /// Performs a comprehensive health check on the registry.
    ///
    /// Unhealthy when an index entry disagrees with the statutes (in either
    /// direction) or a cached entry differs from the registry's; degraded
    /// when the registry is empty or very large, a statute's current
    /// version is missing from its history, or a part cannot be measured.
    /// `cache_hit_rate` comes from [`StatuteRegistry::metrics`];
    /// `memory_estimate_bytes` is the JSON-serialized size of the statutes,
    /// versions, events and archive (a measured proxy, not the heap size).
    pub fn health_check(&self) -> HealthCheckResult {
        self.health_check_impl()
    }
    /// Compares this registry with another registry.
    ///
    /// Two entries of a statute are identical when nothing in
    /// `differing_fields` applies: `content` (anything in the statute: title,
    /// effect, conditions, ...), `title`, `version`, `status`, `jurisdiction`,
    /// `tags`, `effective_date`, `expiry_date`, `amends`, `supersedes`,
    /// `references`, `metadata`. The bookkeeping of each registry (registry
    /// id, ETag, creation and modification time) is not compared. A statute
    /// that cannot be serialized is reported as different in `content`.
    pub fn compare_with(&self, other: &StatuteRegistry) -> RegistryDifference {
        let mut diff = RegistryDifference::new();
        let left_ids: HashSet<_> = self.statutes.keys().cloned().collect();
        let right_ids: HashSet<_> = other.statutes.keys().cloned().collect();
        diff.only_in_left = left_ids.difference(&right_ids).cloned().collect();
        diff.only_in_left.sort();
        diff.only_in_right = right_ids.difference(&left_ids).cloned().collect();
        diff.only_in_right.sort();
        for statute_id in left_ids.intersection(&right_ids) {
            let left_entry = &self.statutes[statute_id];
            let right_entry = &other.statutes[statute_id];
            let differing_fields = Self::find_differing_fields(left_entry, right_entry);
            if differing_fields.is_empty() {
                diff.identical_statutes.push(statute_id.clone());
            } else {
                diff.different_statutes.push(StatuteDifferenceDetail {
                    statute_id: statute_id.clone(),
                    differing_fields,
                    left_version: left_entry.version,
                    right_version: right_entry.version,
                });
            }
        }
        diff.identical_statutes.sort();
        diff.different_statutes
            .sort_by(|a, b| a.statute_id.cmp(&b.statute_id));
        diff
    }
    /// The fields in which two entries differ, in a fixed order.
    fn find_differing_fields(left: &StatuteEntry, right: &StatuteEntry) -> Vec<String> {
        let same_content = crate::incremental::same(&left.statute, &right.statute);
        [
            ("content", same_content),
            ("title", left.statute.title == right.statute.title),
            ("version", left.version == right.version),
            ("status", left.status == right.status),
            ("jurisdiction", left.jurisdiction == right.jurisdiction),
            ("tags", left.tags == right.tags),
            (
                "effective_date",
                left.effective_date == right.effective_date,
            ),
            ("expiry_date", left.expiry_date == right.expiry_date),
            ("amends", left.amends == right.amends),
            ("supersedes", left.supersedes == right.supersedes),
            ("references", left.references == right.references),
            ("metadata", left.metadata == right.metadata),
        ]
        .into_iter()
        .filter(|(_, same)| !same)
        .map(|(field, _)| field.to_string())
        .collect()
    }
    /// Performs bulk registration with configuration.
    pub fn bulk_register(
        &mut self,
        entries: Vec<StatuteEntry>,
        config: BulkConfig,
    ) -> BulkOperationResult {
        let start = std::time::Instant::now();
        let mut result = BulkOperationResult::new();
        for chunk in entries.chunks(config.batch_size.max(1)) {
            for entry in chunk {
                result.total_processed += 1;
                match self.register(entry.clone()) {
                    Ok(_) => result.successful += 1,
                    Err(e) => {
                        result.failed += 1;
                        result
                            .errors
                            .insert(entry.statute.id.clone(), e.to_string());
                        if !config.continue_on_error {
                            result.duration_ms = start.elapsed().as_millis() as u64;
                            return result;
                        }
                    }
                }
            }
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        result
    }
    /// Performs bulk deletion with configuration.
    pub fn bulk_delete_with_config(
        &mut self,
        statute_ids: Vec<String>,
        config: BulkConfig,
    ) -> BulkOperationResult {
        let start = std::time::Instant::now();
        let mut result = BulkOperationResult::new();
        for chunk in statute_ids.chunks(config.batch_size.max(1)) {
            for statute_id in chunk {
                result.total_processed += 1;
                match self.delete(statute_id) {
                    Ok(_) => result.successful += 1,
                    Err(e) => {
                        result.failed += 1;
                        result.errors.insert(statute_id.clone(), e.to_string());
                        if !config.continue_on_error {
                            result.duration_ms = start.elapsed().as_millis() as u64;
                            return result;
                        }
                    }
                }
            }
        }
        result.duration_ms = start.elapsed().as_millis() as u64;
        result
    }
    /// Streams statute IDs matching a predicate.
    pub fn stream_ids<F>(&self, predicate: F) -> Vec<String>
    where
        F: Fn(&StatuteEntry) -> bool,
    {
        self.statutes
            .iter()
            .filter(|(_, entry)| predicate(entry))
            .map(|(id, _)| id.clone())
            .collect()
    }
    /// Streams entries matching a predicate with batching (a `batch_size` of
    /// 0 is taken as 1).
    pub fn stream_entries<F>(&self, predicate: F, batch_size: usize) -> Vec<Vec<StatuteEntry>>
    where
        F: Fn(&StatuteEntry) -> bool,
    {
        let entries: Vec<StatuteEntry> = self
            .statutes
            .values()
            .filter(|entry| predicate(entry))
            .cloned()
            .collect();
        entries
            .chunks(batch_size.max(1))
            .map(|chunk| chunk.to_vec())
            .collect()
    }
}
impl StatuteRegistry {
    /// Calculates quality score for a statute entry.
    pub fn calculate_quality_score(&self, entry: &StatuteEntry) -> QualityScore {
        let mut completeness_score = 0.0;
        completeness_score += 30.0;
        if entry.expiry_date.is_some() {
            completeness_score += 10.0;
        }
        if !entry.tags.is_empty() {
            completeness_score += 15.0;
        }
        if !entry.metadata.is_empty() {
            completeness_score += 15.0;
        }
        if entry.amends.is_some() {
            completeness_score += 10.0;
        }
        if !entry.supersedes.is_empty() {
            completeness_score += 10.0;
        }
        if !entry.references.is_empty() {
            completeness_score += 10.0;
        }
        let mut consistency_score = 100.0;
        if let (Some(expiry), Some(effective)) = (entry.expiry_date, entry.effective_date)
            && expiry <= effective
        {
            consistency_score -= 30.0;
        }
        if entry.status == StatuteStatus::Repealed {
            if let Some(expiry) = entry.expiry_date {
                if expiry > Utc::now() {
                    consistency_score -= 20.0;
                }
            } else {
                consistency_score -= 20.0;
            }
        }
        let metadata_richness = if entry.metadata.is_empty() {
            0.0
        } else {
            ((entry.metadata.len() as f64).min(10.0) / 10.0) * 100.0
        };
        let doc_quality = {
            let title_len = entry.statute.title.len();
            let has_description = entry
                .metadata
                .contains_key("description")
                .then_some(())
                .is_some();
            let has_tags = !entry.tags.is_empty();
            let mut score = 0.0;
            if title_len > 10 {
                score += 40.0;
            } else if title_len > 5 {
                score += 20.0;
            }
            if has_description {
                score += 40.0;
            }
            if has_tags {
                score += 20.0;
            }
            score
        };
        QualityScore::new(
            completeness_score,
            consistency_score,
            metadata_richness,
            doc_quality,
        )
    }
    /// Performs quality assessment for a statute.
    pub fn assess_quality(&self, statute_id: &str) -> RegistryResult<QualityAssessment> {
        let entry = self
            .statutes
            .get(statute_id)
            .ok_or_else(|| RegistryError::StatuteNotFound(statute_id.to_string()))?;
        let score = self.calculate_quality_score(entry);
        let mut assessment = QualityAssessment::new(statute_id.to_string(), score);
        if entry.tags.is_empty() {
            assessment = assessment
                .with_issue("No tags assigned".to_string())
                .with_suggestion("Add relevant tags for better categorization".to_string());
        }
        if entry.metadata.is_empty() {
            assessment = assessment
                .with_issue("No metadata provided".to_string())
                .with_suggestion("Add metadata fields like description, author, etc.".to_string());
        }
        if let (Some(expiry), Some(effective)) = (entry.expiry_date, entry.effective_date)
            && expiry <= effective
        {
            assessment = assessment
                .with_issue("Expiry date is before or equal to effective date".to_string());
        }
        if entry.status == StatuteStatus::Repealed && entry.expiry_date.is_none() {
            assessment =
                assessment.with_issue("Status is Repealed but no expiry date is set".to_string());
        }
        if entry.statute.title.len() < 10 {
            assessment = assessment
                .with_issue("Title is too short".to_string())
                .with_suggestion("Use a more descriptive title".to_string());
        }
        Ok(assessment)
    }
    /// Assesses quality for all statutes in the registry.
    pub fn assess_all_quality(&self) -> Vec<QualityAssessment> {
        self.statutes
            .keys()
            .filter_map(|id| self.assess_quality(id).ok())
            .collect()
    }
    /// Calculates similarity between two statute entries: word-set cosine
    /// of the titles, of the bodies (averaged with the reference Jaccard
    /// index when there are references) and the tag Jaccard index (see
    /// `registry_insights` in the crate source for the definitions).
    pub fn calculate_similarity(
        &self,
        entry1: &StatuteEntry,
        entry2: &StatuteEntry,
    ) -> SimilarityScore {
        Self::similarity_impl(entry1, entry2)
    }
    /// Detects potential duplicate statutes.
    pub fn detect_duplicates(&self, threshold: f64) -> DuplicateDetectionResult {
        let statute_ids: Vec<_> = self.statutes.keys().cloned().collect();
        let mut result = DuplicateDetectionResult::new(threshold, statute_ids.len());
        for i in 0..statute_ids.len() {
            for j in (i + 1)..statute_ids.len() {
                let id1 = &statute_ids[i];
                let id2 = &statute_ids[j];
                if let (Some(entry1), Some(entry2)) =
                    (self.statutes.get(id1), self.statutes.get(id2))
                {
                    let similarity = self.calculate_similarity(entry1, entry2);
                    if similarity.overall >= threshold * 0.7 {
                        let reason = if similarity.overall >= threshold {
                            "High similarity detected".to_string()
                        } else {
                            "Moderate similarity detected".to_string()
                        };
                        result.add_candidate(DuplicateCandidate::new(
                            id1.clone(),
                            id2.clone(),
                            similarity,
                            reason,
                        ));
                    }
                }
            }
        }
        result
    }
    /// Profiles the data in the registry.
    pub fn profile_data(&mut self) -> DataProfile {
        let total = self.statutes.len();
        let mut profile = DataProfile::new(total);
        let mut total_quality = 0.0;
        let mut quality_counts: HashMap<char, usize> = HashMap::new();
        for entry in self.statutes.values() {
            let score = self.calculate_quality_score(entry);
            total_quality += score.overall;
            let grade = score.grade();
            *quality_counts.entry(grade).or_insert(0) += 1;
            *profile.status_distribution.entry(entry.status).or_insert(0) += 1;
            *profile
                .jurisdiction_distribution
                .entry(entry.jurisdiction.clone())
                .or_insert(0) += 1;
            for tag in &entry.tags {
                *profile.tag_patterns.entry(tag.clone()).or_insert(0) += 1;
            }
        }
        if total > 0 {
            profile.average_quality = total_quality / total as f64;
        }
        profile.quality_distribution = quality_counts;
        let mut title_profile = FieldProfile::new("title".to_string(), total);
        let mut jurisdiction_profile = FieldProfile::new("jurisdiction".to_string(), total);
        let mut tags_profile = FieldProfile::new("tags".to_string(), total);
        let mut title_counts: HashMap<String, usize> = HashMap::new();
        let mut jurisdiction_counts: HashMap<String, usize> = HashMap::new();
        for entry in self.statutes.values() {
            *title_counts.entry(entry.statute.title.clone()).or_insert(0) += 1;
            *jurisdiction_counts
                .entry(entry.jurisdiction.clone())
                .or_insert(0) += 1;
            if entry.tags.is_empty() {
                tags_profile.null_count += 1;
            }
        }
        title_profile.unique_count = title_counts.len();
        title_profile.calculate_completeness();
        let mut title_vec: Vec<_> = title_counts.into_iter().collect();
        title_vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        title_profile.most_common = title_vec.into_iter().take(10).collect();
        jurisdiction_profile.unique_count = jurisdiction_counts.len();
        jurisdiction_profile.calculate_completeness();
        let mut jurisdiction_vec: Vec<_> = jurisdiction_counts.into_iter().collect();
        jurisdiction_vec.sort_by_key(|b| std::cmp::Reverse(b.1));
        jurisdiction_profile.most_common = jurisdiction_vec.into_iter().take(10).collect();
        tags_profile.unique_count = profile.tag_patterns.len();
        tags_profile.calculate_completeness();
        profile.add_field_profile(title_profile);
        profile.add_field_profile(jurisdiction_profile);
        profile.add_field_profile(tags_profile);
        profile
    }
    /// Finds statutes with quality scores below a threshold.
    pub fn find_low_quality_statutes(&self, threshold: f64) -> Vec<(String, QualityScore)> {
        self.statutes
            .iter()
            .map(|(id, entry)| (id.clone(), self.calculate_quality_score(entry)))
            .filter(|(_, score)| score.overall < threshold)
            .collect()
    }
    /// Exports quality assessments to JSON.
    pub fn export_quality_assessments_json(&self) -> Result<String, serde_json::Error> {
        let assessments = self.assess_all_quality();
        serde_json::to_string_pretty(&assessments)
    }
    /// Exports duplicate detection results to JSON.
    pub fn export_duplicates_json(&self, threshold: f64) -> Result<String, serde_json::Error> {
        let duplicates = self.detect_duplicates(threshold);
        serde_json::to_string_pretty(&duplicates)
    }
}
impl StatuteRegistry {
    /// Analyzes a statute for enrichment opportunities.
    pub fn analyze_enrichment(
        &self,
        statute_id: &str,
        config: &EnrichmentConfig,
    ) -> RegistryResult<EnrichmentResult> {
        let entry = self
            .statutes
            .get(statute_id)
            .ok_or_else(|| RegistryError::StatuteNotFound(statute_id.to_string()))?;
        let mut result = EnrichmentResult::new(statute_id.to_string());
        if config.enable_auto_tagging {
            self.suggest_auto_tags(entry, &mut result);
        }
        if config.enable_metadata_inference {
            self.suggest_metadata(entry, &mut result);
        }
        if config.enable_jurisdiction_inference {
            self.suggest_jurisdiction_metadata(entry, &mut result);
        }
        Ok(result)
    }
    /// Suggests automatic tags based on content.
    fn suggest_auto_tags(&self, entry: &StatuteEntry, result: &mut EnrichmentResult) {
        let title_lower = entry.statute.title.to_lowercase();
        let tag_patterns = [
            ("civil", vec!["civil", "contract", "property", "tort"]),
            ("criminal", vec!["criminal", "penal", "offense", "crime"]),
            (
                "administrative",
                vec!["administrative", "regulation", "agency"],
            ),
            ("tax", vec!["tax", "revenue", "fiscal"]),
            ("employment", vec!["employment", "labor", "worker"]),
            ("corporate", vec!["corporate", "company", "business"]),
            (
                "intellectual-property",
                vec!["patent", "trademark", "copyright", "ip"],
            ),
            (
                "environmental",
                vec!["environmental", "pollution", "conservation"],
            ),
            ("healthcare", vec!["health", "medical", "patient"]),
            ("education", vec!["education", "school", "university"]),
        ];
        for (tag, keywords) in &tag_patterns {
            if !entry.tags.contains(&tag.to_string()) {
                let matches = keywords
                    .iter()
                    .filter(|kw| title_lower.contains(*kw))
                    .count();
                if matches > 0 {
                    let confidence = (matches as f64 / keywords.len() as f64).min(0.95);
                    result.add_suggestion(EnrichmentSuggestion::new(
                        EnrichmentType::AutoTag,
                        tag.to_string(),
                        confidence,
                        format!("Title contains keywords: {}", keywords.join(", ")),
                    ));
                }
            }
        }
    }
    /// Suggests metadata based on analysis: the category, and remarks about
    /// what is missing.
    fn suggest_metadata(&self, entry: &StatuteEntry, result: &mut EnrichmentResult) {
        // A remark states a fact about the record, so it is certain; it has
        // no value to store.
        if !entry.metadata.contains_key("description") {
            result.add_suggestion(EnrichmentSuggestion::new(
                EnrichmentType::MetadataInference,
                "description".to_string(),
                1.0,
                "Missing description metadata - consider adding statute summary".to_string(),
            ));
        }
        if !entry.metadata.contains_key("category")
            && let Some(category) = entry.tags.first()
        {
            let (confidence, reason) = self.category_confidence(entry, category);
            result.add_suggestion(EnrichmentSuggestion::new(
                EnrichmentType::CategoryClassification,
                category.clone(),
                confidence,
                reason,
            ));
        }
        if entry.effective_date.is_none() && !entry.metadata.contains_key("effective_date_note") {
            result.add_suggestion(EnrichmentSuggestion::new(
                EnrichmentType::MetadataInference,
                "effective_date_note".to_string(),
                1.0,
                "Consider adding effective date information".to_string(),
            ));
        }
    }
    /// How sure it is that `category`, the primary tag of `entry`, is its
    /// category: `(agree + 1/n) / (seen + 1)` for `n` tags, where `seen`
    /// other statutes of the registry carry the tag and have a category and
    /// `agree` of them have this one. Without such statutes that is `1/n`,
    /// one of the tags at random; each statute seen moves it towards the
    /// share that agrees.
    fn category_confidence(&self, entry: &StatuteEntry, category: &String) -> (f64, String) {
        let (mut seen, mut agree) = (0u32, 0u32);
        for other in self.statutes.values() {
            if other.statute.id != entry.statute.id
                && other.tags.contains(category)
                && let Some(theirs) = other.metadata.get("category")
            {
                seen = seen.saturating_add(1);
                agree = agree.saturating_add(u32::from(theirs == category));
            }
        }
        let prior = 1.0 / entry.tags.len().max(1) as f64;
        (
            (f64::from(agree) + prior) / (f64::from(seen) + 1.0),
            format!(
                "Category inferred from primary tag: {category} (first of {} tags; {agree} of \
                 {seen} categorised statutes with this tag have the category)",
                entry.tags.len()
            ),
        )
    }
    /// Remarks on the jurisdiction (nothing to store).
    fn suggest_jurisdiction_metadata(&self, entry: &StatuteEntry, result: &mut EnrichmentResult) {
        let jurisdiction_count = self
            .statutes
            .values()
            .filter(|e| e.jurisdiction == entry.jurisdiction)
            .count();
        if jurisdiction_count > 10 && !entry.metadata.contains_key("jurisdiction_family") {
            result.add_suggestion(EnrichmentSuggestion::new(
                EnrichmentType::JurisdictionInference,
                "jurisdiction_family".to_string(),
                1.0,
                format!(
                    "Part of {} statute family in jurisdiction {}",
                    jurisdiction_count, entry.jurisdiction
                ),
            ));
        }
    }
    /// Applies the suggestions of at least `min_confidence` to a statute and
    /// returns how many changed it.
    ///
    /// * [`EnrichmentType::AutoTag`] adds the tag,
    /// * [`EnrichmentType::RelatedStatute`] adds the reference,
    /// * [`EnrichmentType::CategoryClassification`] stores the suggested
    ///   category under the metadata key `category`,
    /// * [`EnrichmentType::MetadataInference`] names a metadata key; it is
    ///   stored when the value follows from the statute - for `category`, the
    ///   primary tag. The other keys (a missing description or date note) and
    ///   [`EnrichmentType::JurisdictionInference`] are remarks for an editor:
    ///   there is no value to store, and nothing is stored or counted.
    ///
    /// Present values are never overwritten. Every change is recorded like
    /// the same change made by hand (event, modification time, ETag); a
    /// statute that is not changed keeps its ETag. 0.1.6 stored the text
    /// `Auto-enriched: <remark>` as if it were the value.
    ///
    /// # Errors
    ///
    /// [`RegistryError::StatuteNotFound`].
    pub fn apply_enrichment(
        &mut self,
        statute_id: &str,
        suggestions: &[EnrichmentSuggestion],
        min_confidence: f64,
    ) -> RegistryResult<usize> {
        if !self.statutes.contains_key(statute_id) {
            return Err(RegistryError::StatuteNotFound(statute_id.to_string()));
        }
        let mut applied_count = 0;
        for suggestion in suggestions {
            let Some(entry) = self.statutes.get(statute_id) else {
                return Err(RegistryError::StatuteNotFound(statute_id.to_string()));
            };
            if !suggestion.meets_threshold(min_confidence) {
                continue;
            }
            let value = &suggestion.suggestion;
            let category = match suggestion.enrichment_type {
                EnrichmentType::AutoTag => {
                    if !entry.tags.contains(value) {
                        self.add_tag(statute_id, value.as_str())?;
                        applied_count += 1;
                    }
                    continue;
                }
                EnrichmentType::RelatedStatute => {
                    if !entry.references.contains(value) {
                        self.add_reference(statute_id, value)?;
                        applied_count += 1;
                    }
                    continue;
                }
                EnrichmentType::CategoryClassification => Some(value.clone()),
                EnrichmentType::MetadataInference if value == "category" => {
                    entry.tags.first().cloned()
                }
                EnrichmentType::MetadataInference | EnrichmentType::JurisdictionInference => None,
            };
            if let Some(category) = category
                && !entry.metadata.contains_key("category")
            {
                self.add_metadata(statute_id, "category", category)?;
                applied_count += 1;
            }
        }
        Ok(applied_count)
    }
    /// Adds a reference to another statute, with its event.
    fn add_reference(&mut self, statute_id: &str, referenced_id: &str) -> RegistryResult<()> {
        let now = self.now();
        let entry = self
            .statutes
            .get_mut(statute_id)
            .ok_or_else(|| RegistryError::StatuteNotFound(statute_id.to_string()))?;
        entry.references.push(referenced_id.to_string());
        entry.modified_at = now;
        entry.update_etag();
        self.cache.pop(statute_id);
        self.record_event(crate::RegistryEvent::ReferenceAdded {
            statute_id: statute_id.to_string(),
            referenced_id: referenced_id.to_string(),
            timestamp: now,
        });
        Ok(())
    }
    /// Auto-enriches all statutes in the registry.
    pub fn auto_enrich_all(&mut self, config: &EnrichmentConfig) -> Vec<(String, usize)> {
        let statute_ids: Vec<_> = self.statutes.keys().cloned().collect();
        let mut results = Vec::new();
        for statute_id in statute_ids {
            if let Ok(enrichment) = self.analyze_enrichment(&statute_id, config) {
                let high_confidence = enrichment.high_confidence_suggestions(config.min_confidence);
                if !high_confidence.is_empty() {
                    let suggestions: Vec<_> = high_confidence.into_iter().cloned().collect();
                    if let Ok(count) =
                        self.apply_enrichment(&statute_id, &suggestions, config.min_confidence)
                        && count > 0
                    {
                        results.push((statute_id, count));
                    }
                }
            }
        }
        results
    }
}
impl StatuteRegistry {
    /// Records a lineage entry for a statute (the registry keeps the latest
    /// [`crate::DEFAULT_LINEAGE_CAPACITY`]; query them with
    /// [`StatuteRegistry::lineage_of`] and
    /// [`StatuteRegistry::lineage_by_operation`]). 0.1.6 discarded it.
    pub fn record_lineage(&mut self, entry: LineageEntry) {
        self.record_lineage_impl(entry);
    }
}
impl StatuteRegistry {
    /// Scans a statute for PII using the detector: the text (title, effect,
    /// conditions, discretion logic) and the metadata values in key order, one
    /// per line. 0.1.6 read the title and the metadata only.
    pub fn scan_for_pii(
        &mut self,
        statute_id: &str,
        detector: &PiiDetector,
    ) -> RegistryResult<PiiScanResult> {
        let entry = self
            .get(statute_id)
            .ok_or_else(|| RegistryError::StatuteNotFound(statute_id.to_string()))?;
        let content = crate::registry_insights::pii_text(&entry);
        Ok(detector.scan(statute_id, &content))
    }
    /// Generates an audit report based on configuration.
    ///
    /// The numbers are always computed: `total_operations` from
    /// [`StatuteRegistry::metrics`], `pii_detections` from a
    /// [`PiiDetector::new`] scan of every statute's text and metadata,
    /// `avg_quality_score` from the quality scores. The content holds a
    /// summary section and, as configured, the operation counters, the
    /// events of the period (either bound may be open), the quality score
    /// and PII count per statute: CSV (RFC 4180, header
    /// `section,key,value,time`, CRLF line ends), HTML (escaped) or text;
    /// JSON reports carry no content (the report is the JSON).
    pub fn generate_audit_report(&self, config: &AuditReportConfig) -> AuditReport {
        self.audit_report_impl(config)
    }
    /// Generates a compliance dashboard with current metrics.
    ///
    /// As [`StatuteRegistry::generate_compliance_dashboard_with`] without a
    /// sovereignty configuration: `sovereignty_violations` is 0.
    pub fn generate_compliance_dashboard(&mut self, quality_threshold: f64) -> ComplianceDashboard {
        self.dashboard_impl(quality_threshold, None)
    }
    /// Checks if a statute can be accessed from a specific region:
    /// [`StatuteRegistry::sovereignty_decision`]`.allowed`. Unregistered
    /// statutes and statutes of unknown residency are denied (0.1.6 looked
    /// at the requesting region only).
    pub fn check_sovereignty_access(
        &self,
        statute_id: &str,
        requesting_region: &GeographicRegion,
        config: &DataSovereigntyConfig,
    ) -> bool {
        self.sovereignty_decision(statute_id, requesting_region, config)
            .allowed
    }
}
/// Selective export by criteria.
impl StatuteRegistry {
    /// Exports statutes matching a filter predicate.
    pub fn export_filtered_statutes<F>(&self, filter: F) -> Result<String, RegistryError>
    where
        F: Fn(&StatuteEntry) -> bool,
    {
        let filtered: Vec<_> = self
            .statutes
            .values()
            .filter(|entry| filter(entry))
            .collect();
        serde_json::to_string_pretty(&filtered)
            .map_err(|e| RegistryError::InvalidOperation(format!("Export failed: {}", e)))
    }
    /// Exports statutes by status.
    pub fn export_by_status(&self, status: StatuteStatus) -> Result<String, RegistryError> {
        self.export_filtered_statutes(|entry| entry.status == status)
    }
    /// Exports statutes by jurisdiction.
    pub fn export_by_jurisdiction(&self, jurisdiction: &str) -> Result<String, RegistryError> {
        self.export_filtered_statutes(|entry| entry.jurisdiction == jurisdiction)
    }
    /// Exports statutes by tag.
    pub fn export_by_tag(&self, tag: &str) -> Result<String, RegistryError> {
        self.export_filtered_statutes(|entry| entry.tags.iter().any(|t| t == tag))
    }
    /// Exports statutes modified within a date range.
    pub fn export_by_date_range(
        &self,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<String, RegistryError> {
        self.export_filtered_statutes(|entry| {
            entry.modified_at >= start && entry.modified_at <= end
        })
    }
}
