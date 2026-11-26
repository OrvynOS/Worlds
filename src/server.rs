//! The Worlds server: `GET /health`, and `GET /play?token=…` (a WebSocket).
//!
//! Client ↔ server, over the WebSocket:
//! - server → `{"type":"ready","width","height","fps","seconds"}` once the world is up, or
//!   `{"type":"busy"}` / `{"type":"error","message"}` and close;
//! - client → `{"type":"keys","keys":["w","right"]}` whenever held keys change, `{"type":"end"}`;
//! - server → binary JPEG frames, `{"type":"time","left":seconds}` each second,
//!   `{"type":"ended","reason","seconds"}` at the end.
//!
//! Each session holds one slot (a GPU, or a CPU share for the dream world) for at most the
//! seconds its token allows. When it ends, the seconds used are reported to Orvyn.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::json;
use tokio::sync::Semaphore;

use crate::model::{ModelDef, Source};
use crate::token;

pub struct Config {
    pub key: String,
    /// Orvyn's API, for usage reports (None: not reported, e.g. tests).
    pub api: Option<String>,
    /// Sessions at once (GPUs on a GPU host).
    pub slots: usize,
    pub models: BTreeMap<String, ModelDef>,
    pub data_dir: PathBuf,
    /// Seconds a client may stay silent (no keys) before the session ends.
    pub idle_seconds: u64,
}

pub struct AppState {
    pub config: Config,
    pub slots: Semaphore,
    pub http: reqwest::Client,
}

pub fn app(config: Config) -> Router {
    let slots = Semaphore::new(config.slots.max(1));
    let state = Arc::new(AppState { config, slots, http: reqwest::Client::builder().timeout(Duration::from_secs(20)).build().expect("http client") });
    Router::new()
        .route("/health", get(health))
        .route("/play", get(play))
        .route("/still", get(still))
        .with_state(state)
}

async fn health(State(s): State<Arc<AppState>>) -> Json<serde_json::Value> {
    let mut models: Vec<&str> = s.config.models.keys().map(String::as_str).collect();
    models.insert(0, "dream");
    Json(json!({ "ok": true, "freeSlots": s.slots.available_permits(), "slots": s.config.slots, "models": models }))
}

#[derive(Deserialize)]
struct PlayQuery {
    token: String,
}

/// GET /still?token=…: a dream world's first view as a JPEG (Orvyn uses it as the world's thumbnail).
/// The token is signed like a session's; only the built-in dream world renders stills.
async fn still(State(s): State<Arc<AppState>>, Query(q): Query<PlayQuery>) -> Response {
    use axum::http::{header, StatusCode};
    let claims = match token::verify(&s.config.key, &q.token, now()) {
        Ok(c) => c,
        Err(e) => return (StatusCode::FORBIDDEN, e).into_response(),
    };
    if claims.model != "dream" {
        return (StatusCode::BAD_REQUEST, "stills are only made for dream worlds").into_response();
    }
    let seed = claims.game.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    let (prompt, w, h) = (claims.prompt.clone(), claims.width as usize, claims.height as usize);
    match tokio::task::spawn_blocking(move || crate::dream::Dream::new(&prompt, seed, w, h).jpeg(88)).await {
        Ok(jpeg) => ([(header::CONTENT_TYPE, "image/jpeg"), (header::CACHE_CONTROL, "no-store")], jpeg).into_response(),
        Err(_) => (StatusCode::INTERNAL_SERVER_ERROR, "couldn't render").into_response(),
    }
}

async fn play(State(s): State<Arc<AppState>>, Query(q): Query<PlayQuery>, ws: WebSocketUpgrade) -> Response {
    ws.on_upgrade(move |socket| session(s, q.token, socket)).into_response()
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

async fn send(ws: &mut WebSocket, v: serde_json::Value) -> bool {
    ws.send(Message::Text(v.to_string().into())).await.is_ok()
}

async fn session(s: Arc<AppState>, token: String, mut ws: WebSocket) {
    let claims = match token::verify(&s.config.key, &token, now()) {
        Ok(c) => c,
        Err(e) => {
            send(&mut ws, json!({ "type": "error", "message": e })).await;
            return;
        }
    };
    let Ok(_slot) = s.slots.try_acquire() else {
        send(&mut ws, json!({ "type": "busy", "message": "Every world is in use right now. Try again in a minute." })).await;
        return;
    };
    // Only play time counts (from the first frame): loading a model is never the player's time.
    let (reason, seconds) = run(&s, &claims, &mut ws).await;
    send(&mut ws, json!({ "type": "ended", "reason": reason, "seconds": (seconds * 10.0).round() / 10.0 })).await;
    let _ = ws.close().await;
    report(&s, &claims, seconds).await;
}

/// Longest a model may take to show its first frame (loading weights, warming up).
const LOAD_SECONDS: u64 = 300;

/// Play the session; returns why it ended and the seconds played (from the first frame).
async fn run(s: &AppState, claims: &token::Claims, ws: &mut WebSocket) -> (String, f64) {
    let dir = s.config.data_dir.join(&claims.sid);
    let _ = tokio::fs::create_dir_all(&dir).await;
    let (reason, played) = play_session(s, claims, ws, &dir).await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    (reason, played)
}

async fn play_session(s: &AppState, claims: &token::Claims, ws: &mut WebSocket, dir: &std::path::Path) -> (String, f64) {
    let none = |r: String| (r, 0.0);
    let _ = send(ws, json!({ "type": "loading" })).await;
    let (mut source, fps) = if claims.model == "dream" {
        let seed = claims.game.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
        (Source::dream(&claims.prompt, seed, claims.width, claims.height).await, 24)
    } else {
        let Some(def) = s.config.models.get(&claims.model) else {
            return none(format!("the {} model isn't on this server", claims.model));
        };
        let mut image = None;
        if let Some(url) = &claims.image {
            match fetch_image(&s.http, url).await {
                Ok(bytes) => {
                    let _ = tokio::fs::write(dir.join("start.png"), bytes).await;
                    image = Some("start.png");
                }
                Err(e) => return none(format!("couldn't load the world's image: {e}")),
            }
        }
        let start = json!({ "type": "start", "prompt": claims.prompt, "image": image, "width": claims.width, "height": claims.height, "fps": def.fps });
        match Source::process(def, dir, start).await {
            Ok(src) => (src, def.fps),
            Err(e) => return none(format!("{e}")),
        }
    };
    // Ready when the first frame exists: the clock starts there.
    let first = match tokio::time::timeout(Duration::from_secs(LOAD_SECONDS), source.next(&HashSet::new(), 0.0)).await {
        Ok(Ok(f)) => f,
        Ok(Err(e)) => {
            source.stop().await;
            return none(format!("the world didn't start: {e}"));
        }
        Err(_) => {
            source.stop().await;
            return none("the world took too long to start".into());
        }
    };
    if !send(ws, json!({ "type": "ready", "width": claims.width, "height": claims.height, "fps": fps, "seconds": claims.seconds, "model": claims.model })).await || ws.send(Message::Binary(first.into())).await.is_err() {
        source.stop().await;
        return none("the player left".into());
    }
    let limit = Duration::from_secs(claims.seconds as u64);
    let idle = Duration::from_secs(s.config.idle_seconds);
    let started = Instant::now();
    let mut last_input = Instant::now();
    let mut keys: HashSet<String> = HashSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs_f64(1.0 / fps as f64));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_second = 0u64;
    let reason = loop {
        if started.elapsed() >= limit {
            break "time's up".to_string();
        }
        if last_input.elapsed() >= idle {
            break "no one was playing".to_string();
        }
        tokio::select! {
            msg = ws.next() => match msg {
                Some(Ok(Message::Text(t))) => {
                    let v: serde_json::Value = serde_json::from_str(&t).unwrap_or_default();
                    match v["type"].as_str() {
                        Some("keys") => {
                            let next: HashSet<String> = v["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str()).filter(|k| ALLOWED.contains(k)).map(String::from).take(8).collect()).unwrap_or_default();
                            last_input = Instant::now();
                            if next != keys {
                                keys = next;
                                if let Err(e) = source.keys(&keys).await {
                                    break format!("the model stopped: {e}");
                                }
                            }
                        }
                        Some("end") => break "the player ended it".to_string(),
                        _ => {}
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break "the player left".to_string(),
                _ => {}
            },
            _ = tick.tick(), if matches!(source, Source::Dream(_)) => {
                let frame = match source.next(&keys, 1.0 / fps as f32).await { Ok(f) => f, Err(e) => break e.to_string() };
                if ws.send(Message::Binary(frame.into())).await.is_err() { break "the player left".to_string(); }
            },
            frame = source.next(&keys, 0.0), if !matches!(source, Source::Dream(_)) => {
                match frame {
                    Ok(f) => if ws.send(Message::Binary(f.into())).await.is_err() { break "the player left".to_string(); },
                    Err(e) => break e.to_string(),
                }
            },
        }
        let second = started.elapsed().as_secs();
        if second != last_second {
            last_second = second;
            send(ws, json!({ "type": "time", "left": claims.seconds as u64 - second.min(claims.seconds as u64) })).await;
        }
    };
    let played = started.elapsed().as_secs_f64().min(claims.seconds as f64);
    source.stop().await;
    (reason, played)
}

/// Keys a world understands.
pub const ALLOWED: &[&str] = &["w", "a", "s", "d", "up", "down", "left", "right", "space", "shift"];

async fn fetch_image(http: &reqwest::Client, url: &str) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(url.starts_with("https://") || url.starts_with("http://127.0.0.1") || url.starts_with("http://localhost"), "images come over https");
    let r = http.get(url).send().await?.error_for_status()?;
    let bytes = r.bytes().await?;
    anyhow::ensure!(bytes.len() <= 20 << 20, "the image is over 20 MB");
    Ok(bytes.to_vec())
}

/// Tell Orvyn how long the session ran (signed with the shared key).
async fn report(s: &AppState, claims: &token::Claims, seconds: f64) {
    let Some(api) = &s.config.api else { return };
    let body = json!({ "sid": claims.sid, "game": claims.game, "account": claims.account, "model": claims.model, "seconds": (seconds * 10.0).round() / 10.0 }).to_string();
    let sig = token::sign_report(&s.config.key, &body);
    for attempt in 0..3 {
        let r = s.http.post(format!("{}/api/worlds/usage", api.trim_end_matches('/'))).header("content-type", "application/json").header("x-orvyn-signature", &sig).body(body.clone()).send().await;
        if r.is_ok_and(|r| r.status().is_success()) {
            return;
        }
        tokio::time::sleep(Duration::from_secs(2 << attempt)).await;
    }
    eprintln!("worlds: couldn't report usage for session {}", claims.sid);
}
