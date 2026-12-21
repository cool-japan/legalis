//! `legalis serve`: start the REST API server and say honestly what it
//! serves.
//!
//! GraphQL (`POST /graphql`, `GET /graphql/playground`) is only compiled in
//! with the `graphql` cargo feature of this crate (which enables
//! `legalis-api/graphql`). Instead of trusting the feature flag, the server
//! asks the built router whether the GraphQL routes answer, so the startup
//! message matches what is actually mounted.

use anyhow::{Context, Result};
use std::sync::Arc;

/// Path probed to detect the GraphQL routes.
pub const GRAPHQL_PROBE_PATH: &str = "/graphql/playground";

/// `true` when this binary was built with the `graphql` feature.
pub const fn graphql_feature_enabled() -> bool {
    cfg!(feature = "graphql")
}

/// Ask `router` whether the GraphQL routes are mounted (any answer other
/// than 404 for [`GRAPHQL_PROBE_PATH`]).
pub async fn graphql_mounted(router: &axum::Router) -> bool {
    use tower::ServiceExt;
    let Ok(request) = axum::http::Request::builder()
        .method(axum::http::Method::GET)
        .uri(GRAPHQL_PROBE_PATH)
        .body(axum::body::Body::empty())
    else {
        return false;
    };
    match router.clone().oneshot(request).await {
        Ok(response) => response.status() != axum::http::StatusCode::NOT_FOUND,
        Err(never) => match never {},
    }
}

/// The startup line describing GraphQL availability.
pub fn graphql_summary(mounted: bool, base_url: &str) -> String {
    if mounted {
        format!("GraphQL: {base_url}/graphql (playground: {base_url}/graphql/playground)")
    } else {
        "GraphQL: not available in this build (rebuild legalis with `--features graphql`)"
            .to_string()
    }
}

/// Run the API server on `host:port` until it stops.
pub async fn run(host: &str, port: u16) -> Result<()> {
    legalis_api::init_process()
        .map_err(|e| anyhow::anyhow!("cannot install the TLS crypto provider: {e}"))?;

    println!("Starting Legalis API server on {}:{}...", host, port);
    let state = Arc::new(legalis_api::AppState::new());
    let app = legalis_api::create_router(state);
    let graphql = graphql_mounted(&app).await;
    let listener = tokio::net::TcpListener::bind(format!("{}:{}", host, port))
        .await
        .with_context(|| format!("cannot bind {}:{}", host, port))?;
    let base_url = format!("http://{}:{}", host, port);
    println!("Server listening on {}", base_url);
    println!("REST API: {}/api/v1", base_url);
    println!("{}", graphql_summary(graphql, &base_url));
    axum::serve(listener, app).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn graphql_probe_matches_the_feature() {
        let state = Arc::new(legalis_api::AppState::new());
        let app = legalis_api::create_router(state);
        assert_eq!(graphql_mounted(&app).await, graphql_feature_enabled());
    }

    #[test]
    fn summary_is_honest() {
        assert!(graphql_summary(true, "http://h:1").contains("http://h:1/graphql"));
        let off = graphql_summary(false, "http://h:1");
        assert!(off.contains("not available"));
        assert!(off.contains("--features graphql"));
    }
}
