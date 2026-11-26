//! Orvyn Worlds end to end: signed sessions (tampered and expired ones refused), the dream world
//! (real JPEGs; moving changes the view), a full WebSocket session (ready, frames, keys, the time
//! limit, the end), slots (a second player is told it's busy), a model process speaking the
//! protocol, and the usage report Orvyn receives, signed.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use orvyn_worlds::dream::Dream;
use orvyn_worlds::model::ModelDef;
use orvyn_worlds::server::{app, Config};
use orvyn_worlds::token::{self, Claims};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const KEY: &str = "worlds-test-key-0123456789abcdef0123456789";

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn claims(sid: &str, model: &str, seconds: u32) -> Claims {
    Claims { sid: sid.into(), game: "g1".into(), account: "0xabc".into(), model: model.into(), prompt: "a golden dusk over the dunes".into(), image: None, seconds, width: 320, height: 180, exp: now() + 60 }
}

#[test]
fn tokens() {
    let c = claims("s1", "dream", 30);
    let t = token::sign(KEY, &c);
    assert_eq!(token::verify(KEY, &t, now()).unwrap(), c);
    assert!(token::verify("another-key-0123456789abcdef0123456789", &t, now()).is_err(), "wrong key");
    let (body, sig) = t.split_once('.').unwrap();
    let tampered = format!("{}A.{sig}", &body[..body.len() - 1]);
    assert!(token::verify(KEY, &tampered, now()).is_err(), "tampered");
    assert!(token::verify(KEY, &t, now() + 3600).unwrap_err().contains("expired"));
    let mut huge = claims("s2", "dream", 30);
    huge.seconds = 99_999;
    assert!(token::verify(KEY, &token::sign(KEY, &huge), now()).is_err(), "limits");
}

#[test]
fn the_dream_world_renders_and_moves() {
    let mut d = Dream::new("a golden dusk over the dunes", 7, 480, 270);
    let a = d.jpeg(80);
    assert_eq!(&a[..3], &[0xFF, 0xD8, 0xFF], "a JPEG");
    let keys: HashSet<String> = ["w".to_string(), "left".to_string()].into();
    for _ in 0..48 {
        d.step(&keys, 1.0 / 24.0);
    }
    let b = d.jpeg(80);
    assert_ne!(a, b, "moving changes the view");
    // Different prompts make different worlds.
    let other = Dream::new("frozen glacier at night", 7, 480, 270).jpeg(80);
    assert_ne!(a, other);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::write(dir.join("dream-a.jpg"), &a).unwrap();
    std::fs::write(dir.join("dream-b.jpg"), &b).unwrap();
    std::fs::write(dir.join("dream-ice.jpg"), &other).unwrap();
}

/// A fake Orvyn API that collects usage reports.
async fn fake_api() -> (String, mpsc::Receiver<(String, String)>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel(8);
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else { break };
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 65536];
                let mut got = Vec::new();
                loop {
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    got.extend_from_slice(&buf[..n]);
                    let text = String::from_utf8_lossy(&got).to_string();
                    if let Some(at) = text.find("\r\n\r\n") {
                        let len = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap_or(0))).unwrap_or(0);
                        if got.len() >= at + 4 + len {
                            let sig = text.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("x-orvyn-signature:").map(|v| v.trim().to_string())).unwrap_or_default();
                            let body = text[at + 4..at + 4 + len].to_string();
                            let _ = tx.send((body, sig)).await;
                            let _ = sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\n\r\n{}").await;
                            break;
                        }
                    }
                }
            });
        }
    });
    (format!("http://{addr}"), rx)
}

async fn serve(models: BTreeMap<String, ModelDef>, api: Option<String>) -> SocketAddr {
    let data = std::env::temp_dir().join(format!("orvyn-worlds-test-{}-{}", std::process::id(), now()));
    let config = Config { key: KEY.into(), api, slots: 1, models, data_dir: data, idle_seconds: 30 };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app(config)).await.unwrap() });
    addr
}

type Ws = tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

async fn connect(addr: SocketAddr, c: &Claims) -> Ws {
    let url = format!("ws://{addr}/play?token={}", token::sign(KEY, c));
    tokio_tungstenite::connect_async(url).await.expect("connect").0
}

async fn text(ws: &mut Ws) -> serde_json::Value {
    loop {
        match tokio::time::timeout(Duration::from_secs(20), ws.next()).await.expect("a message in time") {
            Some(Ok(Message::Text(t))) => {
                let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                // "loading" comes first while the world starts.
                if v["type"] != "loading" {
                    return v;
                }
            }
            Some(Ok(_)) => continue,
            other => panic!("socket ended: {other:?}"),
        }
    }
}

/// Play until the session ends: frames received, and the end message.
async fn play_out(ws: &mut Ws) -> (usize, serde_json::Value) {
    let mut frames = 0;
    loop {
        match tokio::time::timeout(Duration::from_secs(20), ws.next()).await.expect("in time") {
            Some(Ok(Message::Binary(b))) => {
                assert_eq!(&b[..3], &[0xFF, 0xD8, 0xFF]);
                frames += 1;
            }
            Some(Ok(Message::Text(t))) => {
                let v: serde_json::Value = serde_json::from_str(&t).unwrap();
                if v["type"] == "ended" {
                    return (frames, v);
                }
            }
            Some(Ok(_)) => {}
            other => panic!("socket ended early: {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dream_session_plays_out_and_is_reported() {
    let (api, mut reports) = fake_api().await;
    let addr = serve(BTreeMap::new(), Some(api)).await;
    let c = claims("sess-dream", "dream", 3);
    let mut ws = connect(addr, &c).await;
    let ready = text(&mut ws).await;
    assert_eq!(ready["type"], "ready", "{ready}");
    assert_eq!(ready["fps"], 24);

    // A second player while the only slot is taken.
    let mut other = connect(addr, &claims("sess-other", "dream", 3)).await;
    assert_eq!(text(&mut other).await["type"], "busy");

    ws.send(Message::Text(r#"{"type":"keys","keys":["w","right","rm -rf"]}"#.into())).await.unwrap();
    let (frames, end) = play_out(&mut ws).await;
    assert_eq!(end["reason"], "time's up", "{end}");
    assert!(frames >= 40, "about 24 frames a second for 3 s: got {frames}");

    let (body, sig) = tokio::time::timeout(Duration::from_secs(10), reports.recv()).await.expect("a usage report").unwrap();
    assert_eq!(sig, token::sign_report(KEY, &body), "signed with the shared key");
    let v: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["sid"], "sess-dream");
    let secs = v["seconds"].as_f64().unwrap();
    assert!((2.5..5.0).contains(&secs), "seconds used: {secs}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_model_process_streams_through_the_protocol() {
    let mock = env!("CARGO_BIN_EXE_worlds-mock-model");
    let models: BTreeMap<String, ModelDef> = [("yume".to_string(), serde_json::from_value(serde_json::json!({ "command": [mock], "fps": 12 })).unwrap())].into();
    let addr = serve(models, None).await;
    let mut ws = connect(addr, &claims("sess-model", "yume", 2)).await;
    let ready = text(&mut ws).await;
    assert_eq!(ready["type"], "ready", "{ready}");
    assert_eq!(ready["fps"], 12);
    ws.send(Message::Text(r#"{"type":"keys","keys":["w"]}"#.into())).await.unwrap();
    let (frames, end) = play_out(&mut ws).await;
    assert!(frames >= 12, "frames from the model process: {frames}");
    assert_eq!(end["reason"], "time's up");

    // A model this server doesn't have.
    let mut ws = connect(addr, &claims("sess-none", "worldplay", 2)).await;
    let (_, end) = play_out(&mut ws).await;
    assert!(end["reason"].as_str().unwrap().contains("isn't on this server"), "{end}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bad_token_is_refused() {
    let addr = serve(BTreeMap::new(), None).await;
    let url = format!("ws://{addr}/play?token=not-a-token");
    let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
    let v = text(&mut ws).await;
    assert_eq!(v["type"], "error");
}

#[test]
fn flying_forward_rises_over_hills_instead_of_into_them() {
    // Fly forward for 20 seconds: the camera should never sit in or just above a slope it's
    // about to hit (the near terrain would fill the screen).
    let mut d = Dream::new("a golden dusk over the dunes", 3, 320, 180);
    let keys: HashSet<String> = ["w".to_string()].into();
    let mut lowest = f32::MAX;
    for _ in 0..(20 * 24) {
        d.step(&keys, 1.0 / 24.0);
        lowest = lowest.min(d.clearance_ahead());
    }
    assert!(lowest > 5.0, "the camera got within {lowest} of the land ahead");
}

#[tokio::test(flavor = "multi_thread")]
async fn stills_for_thumbnails() {
    let addr = serve(BTreeMap::new(), None).await;
    let c = claims("still-1", "dream", 30);
    let ok = reqwest::get(format!("http://{addr}/still?token={}", token::sign(KEY, &c))).await.unwrap();
    assert_eq!(ok.status(), 200);
    let bytes = ok.bytes().await.unwrap();
    assert_eq!(&bytes[..3], &[0xFF, 0xD8, 0xFF], "a JPEG");
    let bad = reqwest::get(format!("http://{addr}/still?token=nope")).await.unwrap();
    assert_eq!(bad.status(), 403);
    let gpu = reqwest::get(format!("http://{addr}/still?token={}", token::sign(KEY, &claims("still-2", "yume", 30)))).await.unwrap();
    assert_eq!(gpu.status(), 400, "only dream worlds");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_world_is_the_same_place_every_visit() {
    let addr = serve(BTreeMap::new(), None).await;
    let get = |sid: &str, game: &str| {
        let mut c = claims(sid, "dream", 30);
        c.game = game.into();
        reqwest::get(format!("http://{addr}/still?token={}", token::sign(KEY, &c)))
    };
    let a = get("visit-1", "g-same").await.unwrap().bytes().await.unwrap();
    let b = get("visit-2", "g-same").await.unwrap().bytes().await.unwrap();
    let other = get("visit-3", "g-other").await.unwrap().bytes().await.unwrap();
    assert_eq!(a, b, "two visits to one world see the same land");
    assert_ne!(a, other, "another world (same prompt) is another place");
}
