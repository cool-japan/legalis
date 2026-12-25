//! Creating records through the ServiceNow Table API.

use super::{IncidentSeverity, ServiceNowExporter};
use crate::net_export;
use crate::{AuditError, AuditRecord, AuditResult};
use legalis_net::HttpClientOptions;
use legalis_net::http::Request;
use std::time::Duration;

/// A record that ServiceNow created.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CreatedServiceNowRecord {
    /// The table.
    pub table: String,
    /// The record's `sys_id`.
    pub sys_id: String,
    /// The record's number (`INC0010001`), when the table has one.
    pub number: Option<String>,
}

#[derive(serde::Deserialize)]
struct Answer {
    result: serde_json::Map<String, serde_json::Value>,
}

/// Whether `name` is a table name (lower-case letters, digits, `_`).
fn is_table_name(name: &str) -> bool {
    (1..=80).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

impl ServiceNowExporter {
    /// Uses `options` for the HTTP client (trust roots, proxies, client
    /// identity).
    #[must_use]
    pub fn with_http_options(mut self, options: HttpClientOptions) -> Self {
        self.http.set_options(options);
        self
    }

    /// The limit of one request (default 30 s).
    #[must_use]
    pub fn with_attempt_timeout(mut self, timeout: Duration) -> Self {
        self.http.attempt_timeout = timeout;
        self
    }

    /// Creates an incident for `record`, blocking the calling thread (also
    /// inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`ServiceNowExporter::create_incident_async`].
    pub fn create_incident(
        &self,
        record: &AuditRecord,
        severity: IncidentSeverity,
    ) -> AuditResult<CreatedServiceNowRecord> {
        net_export::block_on(|| self.create_incident_async(record, severity))
    }

    /// Creates an incident for `record`.
    ///
    /// # Errors
    ///
    /// A not-configured error without an instance URL or credentials;
    /// [`AuditError::ExportError`] for a refused request; an outcome-unknown
    /// error when the incident may or may not have been created. Nothing is
    /// retried: every request creates an incident.
    pub async fn create_incident_async(
        &self,
        record: &AuditRecord,
        severity: IncidentSeverity,
    ) -> AuditResult<CreatedServiceNowRecord> {
        let body = self.export_incident(record, severity)?;
        self.create("incident", body)
            .await
            .map(|(created, _)| created)
    }

    /// Inserts `record` as a row of `table`, blocking the calling thread
    /// (also inside a Tokio runtime).
    ///
    /// # Errors
    ///
    /// See [`ServiceNowExporter::insert_table_entry_async`].
    pub fn insert_table_entry(
        &self,
        table: &str,
        record: &AuditRecord,
    ) -> AuditResult<CreatedServiceNowRecord> {
        net_export::block_on(|| self.insert_table_entry_async(table, record))
    }

    /// Inserts `record` as a row of `table`.
    ///
    /// # Errors
    ///
    /// As [`ServiceNowExporter::create_incident_async`];
    /// [`AuditError::ExportError`] naming the created row when the table did
    /// not keep the audit id or the record hash (the columns do not exist).
    pub async fn insert_table_entry_async(
        &self,
        table: &str,
        record: &AuditRecord,
    ) -> AuditResult<CreatedServiceNowRecord> {
        let body = self.export_table_entry(record)?;
        let (created, fields) = self.create(table, body).await?;
        for (column, sent) in [
            ("audit_id", record.id.to_string()),
            ("record_hash", record.record_hash.clone()),
        ] {
            let name = format!("{}{column}", self.column_prefix);
            if fields.get(&name).and_then(|v| v.as_str()) != Some(sent.as_str()) {
                return Err(AuditError::ExportError(format!(
                    "ServiceNow created row {} in {table} but did not keep the column {name}",
                    created.sys_id
                )));
            }
        }
        Ok(created)
    }

    async fn create(
        &self,
        table: &str,
        body: String,
    ) -> AuditResult<(
        CreatedServiceNowRecord,
        serde_json::Map<String, serde_json::Value>,
    )> {
        if !is_table_name(table) {
            return Err(AuditError::ExportError(format!(
                "ServiceNow: {table:?} is not a table name"
            )));
        }
        net_export::endpoint(&self.config.instance_url, false, "ServiceNow instance")?;
        let authorization =
            net_export::basic_auth(&self.config.username, &self.config.password, "ServiceNow")?;
        let request = Request::post(&self.table_endpoint(table))?
            .header("Authorization", &authorization)?
            .header("Accept", "application/json")?
            .body(body.into_bytes(), "application/json")?;
        let response = self
            .http
            .client()?
            .send(request)
            .await
            .map_err(|e| net_export::classify(e, false, "ServiceNow"))?;
        let fields = response.json::<Answer>().map(|a| a.result).map_err(|_| {
            AuditError::outcome_unknown("ServiceNow: the answer is not a Table API answer")
        })?;
        let text = |name: &str| {
            fields
                .get(name)
                .and_then(|v| v.as_str())
                .filter(|v| !v.is_empty())
                .map(str::to_string)
        };
        let created = CreatedServiceNowRecord {
            table: table.to_string(),
            sys_id: text("sys_id").ok_or_else(|| {
                AuditError::outcome_unknown("ServiceNow: the answer has no sys_id")
            })?,
            number: text("number"),
        };
        Ok((created, fields))
    }
}

#[cfg(test)]
mod tests {
    use super::super::ServiceNowConfig;
    use super::*;
    use crate::chain::tests::sample;
    use legalis_net::test_util::{MockHttpServer, MockResponse};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn exporter(server: &MockHttpServer) -> ServiceNowExporter {
        ServiceNowExporter::new(ServiceNowConfig::new(
            server.url("/"),
            "audit".into(),
            "pw".into(),
        ))
        .with_http_options(server.client_options())
        .with_attempt_timeout(Duration::from_secs(5))
    }

    #[test]
    fn an_incident_is_created() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/now/table/incident")
            .respond(MockResponse::text(
                201,
                r#"{"result":{"sys_id":"abc","number":"INC0010001"}}"#,
            ));
        let created = exporter(&server).create_incident(&sample(1), IncidentSeverity::High)?;
        assert_eq!(created.sys_id, "abc");
        assert_eq!(created.number.as_deref(), Some("INC0010001"));
        let request = &server.requests()[0];
        // base64("audit:pw"), computed with python3.
        assert_eq!(request.header("authorization"), Some("Basic YXVkaXQ6cHc="));
        let body: serde_json::Value = request.json()?;
        assert_eq!(body["impact"], 2);
        Ok(())
    }

    #[test]
    fn a_table_without_the_columns_is_noticed() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        let record = sample(1);
        server
            .on("POST", "/api/now/table/u_audit")
            .respond_sequence([
                MockResponse::json(
                    201,
                    &serde_json::json!({"result": {
                        "sys_id": "r1",
                        "u_audit_id": record.id,
                        "u_record_hash": record.record_hash,
                    }}),
                ),
                MockResponse::text(201, r#"{"result":{"sys_id":"r2"}}"#),
            ]);
        let e = exporter(&server).with_column_prefix("u_");
        assert_eq!(e.insert_table_entry("u_audit", &record)?.sys_id, "r1");
        let body: serde_json::Value = server.requests()[0].json()?;
        assert!(body["u_actor"].is_string());
        let err = e
            .insert_table_entry("u_audit", &record)
            .err()
            .ok_or("ignored columns")?;
        assert!(err.to_string().contains("r2"), "{err}");
        Ok(())
    }

    #[test]
    fn refusals_and_unknown_outcomes() -> TestResult {
        let server = MockHttpServer::start_tls()?;
        server
            .on("POST", "/api/now/table/incident")
            .respond_sequence([
                MockResponse::text(401, r#"{"error":{"message":"User Not Authenticated"}}"#),
                MockResponse::text(200, "<html>hibernating</html>"),
                MockResponse::reset(),
            ]);
        let e = exporter(&server);
        for unknown in [false, true, true] {
            let err = e
                .create_incident(&sample(1), IncidentSeverity::Low)
                .err()
                .ok_or("accepted")?;
            assert_eq!(err.is_outcome_unknown(), unknown, "{err}");
        }
        for table in ["", "../incident", "Incident", "a/b", "a%2fb"] {
            assert!(e.insert_table_entry(table, &sample(1)).is_err(), "{table}");
        }
        assert_eq!(server.request_count(), 3);
        let missing = ServiceNowExporter::new(ServiceNowConfig::new(
            "https://x.example".into(),
            "u".into(),
            String::new(),
        ));
        assert!(
            missing
                .create_incident(&sample(1), IncidentSeverity::Low)
                .is_err_and(|e| e.is_not_configured())
        );
        Ok(())
    }
}
