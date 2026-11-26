//! Where a session's frames come from: the built-in dream world, or a world model running as a
//! process (YUME, HY-WorldPlay… behind a small adapter, on the GPU).
//!
//! The model process protocol (an adapter speaks it; see models/orvyn_world.py):
//! - Orvyn writes JSON lines to its stdin: first
//!   `{"type":"start","prompt":…,"image":"start.png"|null,"width":…,"height":…,"fps":…}`, then
//!   `{"type":"keys","keys":["w","right"]}` whenever the held keys change, and `{"type":"stop"}`.
//! - It writes frames to stdout, each a 4-byte big-endian length then a JPEG, as fast as it makes
//!   them (Orvyn streams them on). Logs go to stderr.
//! - It runs in the session's own directory (the start image is there), with the GPU.

use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;

use anyhow::{bail, Context, Result};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

use crate::dream::Dream;

#[derive(Clone, Debug, Deserialize)]
pub struct ModelDef {
    pub command: Vec<String>,
    /// Frames a second the model aims for (the client is told).
    #[serde(default = "fps24")]
    pub fps: u32,
}
fn fps24() -> u32 {
    24
}

pub enum Source {
    Dream(Box<Dream>),
    Process { child: Child, stdin: ChildStdin, frames: mpsc::Receiver<Vec<u8>> },
}

const MAX_FRAME: usize = 8 << 20;

impl Source {
    pub async fn dream(prompt: &str, seed: u64, width: u32, height: u32) -> Source {
        let p = prompt.to_string();
        let d = tokio::task::spawn_blocking(move || Dream::new(&p, seed, width as usize, height as usize)).await.expect("dream");
        Source::Dream(Box::new(d))
    }

    /// Start a model process in `dir` (the session's directory).
    pub async fn process(def: &ModelDef, dir: &Path, start: serde_json::Value) -> Result<Source> {
        let program = def.command.first().context("the model's command is empty")?;
        let mut child = Command::new(program)
            .args(&def.command[1..])
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .with_context(|| format!("couldn't start the model ({program})"))?;
        let mut stdin = child.stdin.take().context("no stdin")?;
        let mut stdout = child.stdout.take().context("no stdout")?;
        let (tx, frames) = mpsc::channel(4);
        tokio::spawn(async move {
            loop {
                let mut len = [0u8; 4];
                if stdout.read_exact(&mut len).await.is_err() {
                    break;
                }
                let n = u32::from_be_bytes(len) as usize;
                if n == 0 || n > MAX_FRAME {
                    break;
                }
                let mut buf = vec![0u8; n];
                if stdout.read_exact(&mut buf).await.is_err() {
                    break;
                }
                // Not a JPEG: stop (the adapter is broken).
                if buf.len() < 3 || buf[..3] != [0xFF, 0xD8, 0xFF] {
                    break;
                }
                if tx.send(buf).await.is_err() {
                    break;
                }
            }
        });
        let mut line = serde_json::to_vec(&start)?;
        line.push(b'\n');
        stdin.write_all(&line).await.context("the model didn't take its start message")?;
        Ok(Source::Process { child, stdin, frames })
    }

    pub async fn keys(&mut self, keys: &HashSet<String>) -> Result<()> {
        if let Source::Process { stdin, .. } = self {
            let mut sorted: Vec<&String> = keys.iter().collect();
            sorted.sort();
            let mut line = serde_json::to_vec(&serde_json::json!({ "type": "keys", "keys": sorted }))?;
            line.push(b'\n');
            stdin.write_all(&line).await?;
        }
        Ok(())
    }

    /// The next frame: the dream world steps by `dt` with `keys`; a model's next frame as it comes.
    pub async fn next(&mut self, keys: &HashSet<String>, dt: f32) -> Result<Vec<u8>> {
        match self {
            Source::Dream(d) => {
                d.step(keys, dt);
                // Rendering takes a few milliseconds: off the async threads.
                let frame = tokio::task::block_in_place(|| d.jpeg(78));
                Ok(frame)
            }
            Source::Process { frames, .. } => match frames.recv().await {
                Some(f) => Ok(f),
                None => bail!("the model stopped sending frames"),
            },
        }
    }

    pub async fn stop(self) {
        if let Source::Process { mut child, mut stdin, .. } = self {
            let _ = stdin.write_all(b"{\"type\":\"stop\"}\n").await;
            drop(stdin);
            if tokio::time::timeout(std::time::Duration::from_secs(3), child.wait()).await.is_err() {
                let _ = child.kill().await;
            }
        }
    }
}
