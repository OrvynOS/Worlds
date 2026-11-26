//! A stand-in world model speaking the model process protocol (see model.rs): reads the start
//! message and key changes from stdin, writes length-prefixed JPEG frames to stdout at its fps.
//! It draws with the dream world, so it tests the whole process path without a GPU.

use std::collections::HashSet;
use std::io::{BufRead, Write};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use orvyn_worlds::dream::Dream;

fn main() {
    let (tx, rx) = mpsc::channel::<serde_json::Value>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str(&line)
                && tx.send(v).is_err()
            {
                break;
            }
        }
    });
    let start = rx.recv().expect("start message");
    assert_eq!(start["type"], "start");
    let (w, h, fps) = (start["width"].as_u64().unwrap_or(640) as usize, start["height"].as_u64().unwrap_or(360) as usize, start["fps"].as_u64().unwrap_or(24).max(1));
    eprintln!("mock world model: {w}x{h} at {fps} fps, image {:?}", start["image"]);
    let mut world = Dream::new(start["prompt"].as_str().unwrap_or(""), 42, w, h);
    let mut keys: HashSet<String> = HashSet::new();
    let frame = Duration::from_secs_f64(1.0 / fps as f64);
    let mut out = std::io::stdout().lock();
    loop {
        let t = Instant::now();
        while let Ok(m) = rx.try_recv() {
            match m["type"].as_str() {
                Some("keys") => keys = m["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default(),
                Some("stop") => return,
                _ => {}
            }
        }
        world.step(&keys, 1.0 / fps as f32);
        let jpeg = world.jpeg(75);
        if out.write_all(&(jpeg.len() as u32).to_be_bytes()).and_then(|_| out.write_all(&jpeg)).and_then(|_| out.flush()).is_err() {
            return;
        }
        if let Some(rest) = frame.checked_sub(t.elapsed()) {
            std::thread::sleep(rest);
        }
    }
}
