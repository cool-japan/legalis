//! Legalis API Server Binary
//!
//! Standalone HTTP server for the Legalis REST API.

use legalis_api::config::{CompressionConfig, Config};
use legalis_api::{AppState, create_router_with_compression, logging};
use std::process::ExitCode;
use std::sync::Arc;
use tokio::signal;
use tracing::info;

/// Run the server; a start-up or serve error is printed in its readable
/// (`Display`) form and the process exits with status 1.
#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("legalis-api-server: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Process-wide TLS set-up before anything can build a client.
    legalis_api::init_process()?;

    // Load configuration from environment
    let config = Config::from_env();
    let compression = CompressionConfig::from_env()?;

    // Initialize logging
    logging::init_logging();

    let bind_addr = config.bind_addr();
    info!("Starting Legalis API server");
    info!("Configuration:");
    info!("  Host: {}", config.host);
    info!("  Port: {}", config.port);
    info!("  Log level: {}", config.log_level);
    info!("  Max body size: {} bytes", config.max_body_size);
    info!("  Request timeout: {}s", config.request_timeout_secs);
    info!(
        "  Compression: {} (level {}, min size {} bytes)",
        if compression.enabled { "on" } else { "off" },
        compression.level,
        compression.min_size
    );

    // Create application state
    let state = Arc::new(AppState::new());

    // Create router
    let app = create_router_with_compression(state, compression);

    // Create TCP listener
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    info!("Server listening on http://{}", bind_addr);
    info!("Health check: http://{}/health", bind_addr);
    info!("Metrics: http://{}/metrics", bind_addr);
    info!("API docs: http://{}/api-docs/openapi.json", bind_addr);

    // Start server with graceful shutdown
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    info!("Server shutdown complete");
    Ok(())
}

/// Wait for shutdown signal (Ctrl+C or SIGTERM).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(e) = signal::ctrl_c().await {
            // Without a Ctrl+C handler, wait for the other signal instead.
            tracing::error!("Failed to install Ctrl+C handler: {e}");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        match signal::unix::signal(signal::unix::SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(e) => {
                tracing::error!("Failed to install SIGTERM handler: {e}");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {
            info!("Received Ctrl+C, shutting down gracefully...");
        }
        _ = terminate => {
            info!("Received SIGTERM, shutting down gracefully...");
        }
    }
}
