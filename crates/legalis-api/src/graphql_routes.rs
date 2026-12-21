//! GraphQL HTTP routes (`graphql` feature).
//!
//! Mounts `POST /graphql` and `GET /graphql/playground` on the main router.
//! Without the `graphql` feature this module is not compiled and the server
//! simply has no GraphQL routes.

use std::sync::Arc;

use axum::{
    Extension, Router,
    response::IntoResponse,
    routing::{get, post},
};

use crate::types::AppState;

/// GraphQL handler.
async fn graphql_handler(
    schema: Extension<crate::graphql::LegalisSchema>,
    req: async_graphql_axum::GraphQLRequest,
) -> async_graphql_axum::GraphQLResponse {
    schema.execute(req.into_inner()).await.into()
}

/// GraphQL playground handler.
async fn graphql_playground() -> impl IntoResponse {
    axum::response::Html(async_graphql::http::playground_source(
        async_graphql::http::GraphQLPlaygroundConfig::new("/graphql"),
    ))
}

/// Adds the GraphQL routes to `router`.
///
/// The schema shares the application's WebSocket broadcaster so that GraphQL
/// subscriptions see the same events as `/ws`.
pub(crate) fn mount(router: Router<Arc<AppState>>, state: &AppState) -> Router<Arc<AppState>> {
    let graphql_state =
        crate::graphql::GraphQLState::with_broadcaster(state.ws_broadcaster.clone());
    let schema = crate::graphql::create_schema(graphql_state);
    router
        .route("/graphql", post(graphql_handler).layer(Extension(schema)))
        .route("/graphql/playground", get(graphql_playground))
}
