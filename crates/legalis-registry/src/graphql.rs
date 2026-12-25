//! GraphQL API for statute registry.
//!
//! This module provides a GraphQL interface for querying and
//! mutating the statute registry.

use super::*;
use async_graphql::{EmptySubscription, FieldResult, Object, Schema, SimpleObject};
use std::sync::Arc;
use tokio::sync::RwLock;

/// GraphQL-compatible statute entry.
#[derive(SimpleObject, Clone)]
pub struct GraphQLStatuteEntry {
    pub registry_id: String,
    pub statute_id: String,
    pub title: String,
    pub version: i32,
    pub status: String,
    pub jurisdiction: String,
    pub tags: Vec<String>,
    pub created_at: String,
    pub modified_at: String,
}

impl From<&StatuteEntry> for GraphQLStatuteEntry {
    fn from(entry: &StatuteEntry) -> Self {
        Self {
            registry_id: entry.registry_id.to_string(),
            statute_id: entry.statute.id.clone(),
            title: entry.statute.title.clone(),
            version: entry.version as i32,
            status: format!("{:?}", entry.status),
            jurisdiction: entry.jurisdiction.clone(),
            tags: entry.tags.clone(),
            created_at: entry.created_at.to_rfc3339(),
            modified_at: entry.modified_at.to_rfc3339(),
        }
    }
}

/// GraphQL query root.
pub struct QueryRoot {
    registry: Arc<RwLock<StatuteRegistry>>,
}

impl QueryRoot {
    /// Creates a new query root.
    pub fn new(registry: Arc<RwLock<StatuteRegistry>>) -> Self {
        Self { registry }
    }
}

#[Object]
impl QueryRoot {
    /// Gets a statute by ID.
    async fn statute(&self, id: String) -> FieldResult<Option<GraphQLStatuteEntry>> {
        let mut registry = self.registry.write().await;
        Ok(registry.get(&id).map(|e| GraphQLStatuteEntry::from(&e)))
    }

    /// Lists all statutes.
    async fn statutes(&self) -> FieldResult<Vec<GraphQLStatuteEntry>> {
        let registry = self.registry.read().await;
        Ok(registry
            .list()
            .iter()
            .map(|e| GraphQLStatuteEntry::from(*e))
            .collect())
    }

    /// Lists active statutes.
    async fn active_statutes(&self) -> FieldResult<Vec<GraphQLStatuteEntry>> {
        let registry = self.registry.read().await;
        Ok(registry
            .list_active()
            .iter()
            .map(|e| GraphQLStatuteEntry::from(*e))
            .collect())
    }

    /// Searches statutes by tag.
    async fn statutes_by_tag(&self, tag: String) -> FieldResult<Vec<GraphQLStatuteEntry>> {
        let registry = self.registry.read().await;
        Ok(registry
            .query_by_tag(&tag)
            .iter()
            .map(|e| GraphQLStatuteEntry::from(*e))
            .collect())
    }

    /// Searches statutes by jurisdiction.
    async fn statutes_by_jurisdiction(
        &self,
        jurisdiction: String,
    ) -> FieldResult<Vec<GraphQLStatuteEntry>> {
        let registry = self.registry.read().await;
        Ok(registry
            .query_by_jurisdiction(&jurisdiction)
            .iter()
            .map(|e| GraphQLStatuteEntry::from(*e))
            .collect())
    }

    /// Gets statute count.
    async fn statute_count(&self) -> FieldResult<i32> {
        let registry = self.registry.read().await;
        Ok(registry.count() as i32)
    }
}

/// GraphQL mutation root.
pub struct MutationRoot {
    registry: Arc<RwLock<StatuteRegistry>>,
}

impl MutationRoot {
    /// Creates a new mutation root.
    pub fn new(registry: Arc<RwLock<StatuteRegistry>>) -> Self {
        Self { registry }
    }
}

#[Object]
impl MutationRoot {
    /// Sets the status of a statute.
    ///
    /// `status` is one of the names the `status` field prints (`Draft`,
    /// `UnderReview`, `Approved`, `Active`, `Repealed`, `Superseded`).
    /// Returns `true` once the status is stored; an unknown status name or
    /// statute is a GraphQL error and nothing changes.
    async fn set_status(&self, id: String, status: String) -> FieldResult<bool> {
        let status_enum = parse_status(&status)?;
        let mut registry = self.registry.write().await;
        registry.set_status(&id, status_enum).map_err(field_error)?;
        Ok(true)
    }

    /// Adds a tag to a statute.
    ///
    /// Returns `true` when the tag was added and `false` when the statute
    /// already had it; an unknown statute is a GraphQL error.
    async fn add_tag(&self, id: String, tag: String) -> FieldResult<bool> {
        let mut registry = self.registry.write().await;
        let had_tag = statute_has_tag(&registry, &id, &tag)?;
        registry.add_tag(&id, tag).map_err(field_error)?;
        Ok(!had_tag)
    }

    /// Removes a tag from a statute.
    ///
    /// Returns `true` when the tag was removed and `false` when the statute
    /// did not have it; an unknown statute is a GraphQL error.
    async fn remove_tag(&self, id: String, tag: String) -> FieldResult<bool> {
        let mut registry = self.registry.write().await;
        let had_tag = statute_has_tag(&registry, &id, &tag)?;
        registry.remove_tag(&id, &tag).map_err(field_error)?;
        Ok(had_tag)
    }
}

/// The status named as the `status` field prints it.
fn parse_status(status: &str) -> FieldResult<StatuteStatus> {
    match status {
        "Draft" => Ok(StatuteStatus::Draft),
        "UnderReview" => Ok(StatuteStatus::UnderReview),
        "Approved" => Ok(StatuteStatus::Approved),
        "Active" => Ok(StatuteStatus::Active),
        "Repealed" => Ok(StatuteStatus::Repealed),
        "Superseded" => Ok(StatuteStatus::Superseded),
        other => Err(async_graphql::Error::new(format!(
            "unknown statute status {other:?}; expected one of Draft, UnderReview, \
             Approved, Active, Repealed, Superseded"
        ))),
    }
}

/// Whether statute `id` carries `tag`; an unknown statute is an error.
fn statute_has_tag(registry: &StatuteRegistry, id: &str, tag: &str) -> FieldResult<bool> {
    registry
        .list()
        .into_iter()
        .find(|entry| entry.statute.id == id)
        .map(|entry| entry.tags.iter().any(|t| t == tag))
        .ok_or_else(|| field_error(RegistryError::StatuteNotFound(id.to_string())))
}

fn field_error(err: RegistryError) -> async_graphql::Error {
    async_graphql::Error::new(err.to_string())
}

/// Creates a GraphQL schema for the registry.
pub fn create_schema(
    registry: Arc<RwLock<StatuteRegistry>>,
) -> Schema<QueryRoot, MutationRoot, EmptySubscription> {
    Schema::build(
        QueryRoot::new(Arc::clone(&registry)),
        MutationRoot::new(registry),
        EmptySubscription,
    )
    .finish()
}

#[cfg(test)]
#[path = "graphql_tests.rs"]
mod tests;
