//! Run the Worlds server. Environment:
//! - WORLDS_KEY (required): the key Orvyn's API signs session tokens with (≥ 32 characters);
//! - ORVYN_API_URL: where to report usage;
//! - WORLDS_SLOTS: sessions at once (default 1: one per GPU);
//! - WORLDS_MODELS_FILE: JSON, model id → { "command": [...], "fps": 24 } (see model.rs);
//! - DATA_DIR (default ./worlds-data), PORT (default 8091), WORLDS_IDLE_SECONDS (default 90).

use std::collections::BTreeMap;
use std::path::PathBuf;

use anyhow::{ensure, Context, Result};
use orvyn_worlds::server::{app, Config};

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

#[tokio::main]
async fn main() -> Result<()> {
    let key = env("WORLDS_KEY").context("set WORLDS_KEY (the key Orvyn's API signs sessions with)")?;
    ensure!(key.len() >= 32, "WORLDS_KEY must be at least 32 characters");
    let models = match env("WORLDS_MODELS_FILE") {
        Some(f) => serde_json::from_slice(&std::fs::read(&f).with_context(|| format!("reading {f}"))?).with_context(|| format!("{f}: {{ id: {{ command: [...], fps }} }}"))?,
        None => BTreeMap::new(),
    };
    let data_dir = PathBuf::from(env("DATA_DIR").unwrap_or_else(|| "worlds-data".into()));
    std::fs::create_dir_all(&data_dir)?;
    let config = Config {
        key,
        api: env("ORVYN_API_URL"),
        slots: env("WORLDS_SLOTS").and_then(|v| v.parse().ok()).unwrap_or(1),
        models,
        data_dir,
        idle_seconds: env("WORLDS_IDLE_SECONDS").and_then(|v| v.parse().ok()).unwrap_or(90),
    };
    let port: u16 = env("PORT").and_then(|v| v.parse().ok()).unwrap_or(8091);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    eprintln!("orvyn-worlds on :{port} ({} slot(s), models: dream{})", config.slots, config.models.keys().map(|k| format!(", {k}")).collect::<String>());
    axum::serve(listener, app(config)).with_graceful_shutdown(async { let _ = tokio::signal::ctrl_c().await; }).await?;
    Ok(())
}
