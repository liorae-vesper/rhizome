//! Rhizome HTTP service entry point.

use std::env;

use axum::{Router, http::header, routing::get};
use rhizome::Database;
use tokio::net::TcpListener;
#[cfg(unix)]
use tokio::signal::unix;

/// Reads the preferred environment variable, then the legacy name, then the default.
fn setting(
  name: &str,
  legacy: &str,
  default: &str,
) -> Result<String, env::VarError> {
  match env::var(name) {
    Err(env::VarError::NotPresent) => match env::var(legacy) {
      Err(env::VarError::NotPresent) => Ok(default.to_owned()),
      value => value,
    },
    value => value,
  }
}

/// Initializes SQLite and serves the HTTP health route until graceful shutdown.
#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
  let url = setting(
    "RHIZOME_DATABASE_URL",
    "RIZOMA_DATABASE_URL",
    "rhizome.sqlite",
  )?;
  let path = url
    .strip_prefix("jdbc:sqlite:")
    .or_else(|| url.strip_prefix("sqlite:"))
    .unwrap_or(&url);
  let mut database = Database::open(path)?;
  database.initialize()?;

  let host = setting("RHIZOME_HTTP_HOST", "RIZOMA_HTTP_HOST", "127.0.0.1")?;
  let port =
    setting("RHIZOME_HTTP_PORT", "RIZOMA_HTTP_PORT", "8080")?.parse::<u16>()?;
  let listener = TcpListener::bind((host.as_str(), port)).await?;
  println!("Listening on {}", listener.local_addr()?);

  let app = Router::new().route(
    "/health",
    get(|| async {
      (
        [(header::CONTENT_TYPE, "application/json")],
        r#"{"status":"ok"}"#,
      )
    }),
  );
  axum::serve(listener, app)
    .with_graceful_shutdown(shutdown())
    .await?;
  Ok(())
}

/// Waits for Ctrl+C or, when available on Unix, SIGTERM.
async fn shutdown() {
  #[cfg(unix)]
  if let Ok(mut terminate) = unix::signal(unix::SignalKind::terminate()) {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {},
        _ = terminate.recv() => {},
    }
    return;
  }
  let _ = tokio::signal::ctrl_c().await;
}
