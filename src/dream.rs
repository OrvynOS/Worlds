//! The built-in dream world: a generated landscape you fly through, rendered on the CPU (a
//! "voxel space" terrain renderer: a height map and a colour map, drawn column by column, near to
//! far, with sky and fog). No GPU, no model: it lets every part of a world session run anywhere,
//! and it's a world worth wandering in its own right. The prompt seeds the land and picks the
//! palette, so each world is its own place.
//!
//! Keys: w/s forward and back, a/d sideways, left/right turn, up/down look, space rises.

use std::collections::HashSet;

const MAP: usize = 1024;

#[derive(Clone, Copy)]
struct Palette {
    sky_top: [f32; 3],
    sky_low: [f32; 3],
    sun: [f32; 3],
    water: [f32; 3],
    low: [f32; 3],
    mid: [f32; 3],
    high: [f32; 3],
    peak: [f32; 3],
}

const PALETTES: [(&str, Palette); 4] = [
    // Gold dusk (Orvyn's).
    ("dusk", Palette { sky_top: [0.06, 0.05, 0.10], sky_low: [0.98, 0.62, 0.28], sun: [1.0, 0.82, 0.45], water: [0.10, 0.16, 0.24], low: [0.55, 0.42, 0.22], mid: [0.33, 0.27, 0.18], high: [0.48, 0.38, 0.30], peak: [0.95, 0.85, 0.70] }),
    // Glacier morning.
    ("ice", Palette { sky_top: [0.20, 0.38, 0.62], sky_low: [0.80, 0.90, 0.98], sun: [1.0, 0.98, 0.92], water: [0.12, 0.30, 0.42], low: [0.36, 0.48, 0.42], mid: [0.44, 0.52, 0.58], high: [0.70, 0.78, 0.86], peak: [0.97, 0.98, 1.0] }),
    // Green valley.
    ("valley", Palette { sky_top: [0.24, 0.45, 0.78], sky_low: [0.78, 0.86, 0.92], sun: [1.0, 0.95, 0.80], water: [0.08, 0.24, 0.36], low: [0.30, 0.52, 0.22], mid: [0.22, 0.40, 0.18], high: [0.42, 0.38, 0.32], peak: [0.92, 0.92, 0.94] }),
    // Night bloom.
    ("night", Palette { sky_top: [0.01, 0.01, 0.04], sky_low: [0.16, 0.08, 0.30], sun: [0.75, 0.55, 1.0], water: [0.03, 0.05, 0.12], low: [0.10, 0.22, 0.28], mid: [0.18, 0.14, 0.30], high: [0.30, 0.20, 0.42], peak: [0.80, 0.70, 0.98] }),
];

fn pick_palette(prompt: &str) -> Palette {
    let p = prompt.to_lowercase();
    for (word, pal) in PALETTES {
        let hit = match word {
            "dusk" => ["dusk", "sunset", "gold", "desert", "evening"].iter().any(|w| p.contains(w)),
            "ice" => ["ice", "snow", "glacier", "frozen", "winter", "arctic"].iter().any(|w| p.contains(w)),
            "valley" => ["valley", "green", "forest", "meadow", "spring", "river"].iter().any(|w| p.contains(w)),
            _ => ["night", "moon", "star", "dream", "neon", "glow"].iter().any(|w| p.contains(w)),
        };
        if hit {
            return pal;
        }
    }
    PALETTES[(fnv(prompt) % PALETTES.len() as u64) as usize].1
}

fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

fn mix(a: [f32; 3], b: [f32; 3], t: f32) -> [f32; 3] {
    let t = t.clamp(0.0, 1.0);
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

/// Tileable value noise (fractal), 0..1.
fn noise_map(seed: u64) -> Vec<f32> {
    let mut out = vec![0.0f32; MAP * MAP];
    let hash = |x: i64, y: i64, o: u64| {
        let mut h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ seed ^ o;
        h ^= h >> 31;
        h = h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        h ^= h >> 29;
        (h >> 40) as f32 / (1u64 << 24) as f32
    };
    let (mut amp, mut total) = (1.0f32, 0.0f32);
    for octave in 0..7u32 {
        let cells = 4i64 << octave; // cells across the map at this octave (tileable)
        let size = MAP as f32 / cells as f32;
        for y in 0..MAP {
            let fy = y as f32 / size;
            let (y0, ty) = (fy.floor() as i64, fy.fract());
            let sy = ty * ty * (3.0 - 2.0 * ty);
            for x in 0..MAP {
                let fx = x as f32 / size;
                let (x0, tx) = (fx.floor() as i64, fx.fract());
                let sx = tx * tx * (3.0 - 2.0 * tx);
                let g = |a: i64, b: i64| hash(a.rem_euclid(cells), b.rem_euclid(cells), octave as u64);
                let top = g(x0, y0) + (g(x0 + 1, y0) - g(x0, y0)) * sx;
                let bot = g(x0, y0 + 1) + (g(x0 + 1, y0 + 1) - g(x0, y0 + 1)) * sx;
                out[y * MAP + x] += (top + (bot - top) * sy) * amp;
            }
        }
        total += amp;
        amp *= 0.5;
    }
    for v in &mut out {
        *v /= total;
    }
    out
}

pub struct Dream {
    pub width: usize,
    pub height: usize,
    heights: Vec<f32>,
    colors: Vec<[f32; 3]>,
    pal: Palette,
    water: f32,
    x: f32,
    y: f32,
    z: f32,
    angle: f32,
    horizon: f32,
    t: f32,
}

impl Dream {
    pub fn new(prompt: &str, seed: u64, width: usize, height: usize) -> Dream {
        let pal = pick_palette(prompt);
        let s = seed ^ fnv(prompt);
        let raw = noise_map(s);
        // Shape: valleys flatter, peaks sharper.
        let heights: Vec<f32> = raw.iter().map(|v| ((v - 0.35).max(0.0) * 1.6).powf(1.6) * 260.0).collect();
        let water = 14.0;
        let detail = noise_map(s.rotate_left(17));
        let colors = heights
            .iter()
            .zip(&detail)
            .enumerate()
            .map(|(i, (h, d))| {
                // Light from the north-west: compare with the neighbour.
                let (x, y) = (i % MAP, i / MAP);
                let n = heights_at(&raw, (x + MAP - 2) % MAP, (y + MAP - 2) % MAP);
                let shade = (0.75 + (raw[i] - n) * 6.0).clamp(0.45, 1.25);
                let base = if *h < water + 2.0 {
                    pal.low
                } else if *h < 70.0 {
                    mix(pal.low, pal.mid, (*h - water) / 56.0)
                } else if *h < 150.0 {
                    mix(pal.mid, pal.high, (*h - 70.0) / 80.0)
                } else {
                    mix(pal.high, pal.peak, (*h - 150.0) / 60.0)
                };
                let grain = 0.85 + d * 0.3;
                [base[0] * shade * grain, base[1] * shade * grain, base[2] * shade * grain]
            })
            .collect();
        let mut d = Dream { width, height, heights, colors, pal, water, x: 512.0, y: 512.0, z: 0.0, angle: 0.0, horizon: height as f32 * 0.38, t: 0.0 };
        // Start over land at a modest height, facing the most land ahead, gliding above it.
        let (mut best, mut at) = (f32::MIN, (512.0f32, 512.0f32, 0.0f32));
        for gy in (0..MAP).step_by(32) {
            for gx in (0..MAP).step_by(32) {
                let h = d.heights[gy * MAP + gx];
                if !(25.0..=70.0).contains(&h) {
                    continue;
                }
                for k in 0..8 {
                    let a = k as f32 * std::f32::consts::FRAC_PI_4;
                    // Land ahead (forward is -sin, -cos): sample along the view.
                    let ahead: f32 = (1..=12)
                        .map(|i| {
                            let r = i as f32 * 24.0;
                            let (x, y) = (gx as f32 - a.sin() * r, gy as f32 - a.cos() * r);
                            let v = d.heights[((y as i64).rem_euclid(MAP as i64) as usize) * MAP + (x as i64).rem_euclid(MAP as i64) as usize];
                            if v > d.water { v.min(160.0) } else { -20.0 }
                        })
                        .sum();
                    // Prefer near the middle of the map, so every world starts somewhere similar.
                    let score = ahead - ((gx as f32 - 512.0).abs() + (gy as f32 - 512.0).abs()) * 0.2;
                    if score > best {
                        best = score;
                        at = (gx as f32, gy as f32, a);
                    }
                }
            }
        }
        (d.x, d.y, d.angle) = at;
        d.z = d.ground(d.x, d.y) + 60.0;
        d
    }

    fn ground(&self, x: f32, y: f32) -> f32 {
        let i = ((y as i64).rem_euclid(MAP as i64) as usize) * MAP + (x as i64).rem_euclid(MAP as i64) as usize;
        self.heights[i].max(self.water)
    }

    /// Height above the highest land in the next 40 units ahead (tests: never flying into hills).
    pub fn clearance_ahead(&self) -> f32 {
        let (s, c) = self.angle.sin_cos();
        (0..=4).map(|i| self.z - self.ground(self.x - s * i as f32 * 10.0, self.y - c * i as f32 * 10.0)).fold(f32::MAX, f32::min)
    }

    /// Move by the keys held for `dt` seconds.
    pub fn step(&mut self, keys: &HashSet<String>, dt: f32) {
        let k = |n: &str| keys.contains(n);
        let speed = 90.0 * dt;
        let (s, c) = self.angle.sin_cos();
        let (mut dx, mut dy) = (0.0f32, 0.0f32);
        if k("w") {
            dx -= s * speed;
            dy -= c * speed;
        }
        if k("s") {
            dx += s * speed;
            dy += c * speed;
        }
        if k("a") {
            dx -= c * speed;
            dy += s * speed;
        }
        if k("d") {
            dx += c * speed;
            dy -= s * speed;
        }
        if k("left") {
            self.angle += 1.4 * dt;
        }
        if k("right") {
            self.angle -= 1.4 * dt;
        }
        if k("up") {
            self.horizon = (self.horizon + 160.0 * dt).min(self.height as f32 * 0.9);
        }
        if k("down") {
            self.horizon = (self.horizon - 160.0 * dt).max(-(self.height as f32) * 0.2);
        }
        self.x += dx;
        self.y += dy;
        // Glide above the land, looking ahead: rise before a hill instead of flying into it (the
        // nearer the slope, the more it counts). Space climbs; otherwise settle back.
        let (fs, fc) = self.angle.sin_cos();
        let ahead = [0.0f32, 25.0, 50.0, 75.0, 100.0]
            .iter()
            .map(|&d| self.ground(self.x - fs * d, self.y - fc * d) + 40.0 - d * 0.35)
            .fold(f32::MIN, f32::max);
        let target = ahead.max(self.ground(self.x, self.y) + 40.0);
        if k("space") {
            self.z += 80.0 * dt;
        } else {
            self.z -= 25.0 * dt;
        }
        // Climb toward the floor ahead smoothly (fast, but not a jump), never below the ground here.
        if self.z < target {
            self.z += ((target - self.z) * 6.0 * dt).max(0.0);
        }
        let here = self.ground(self.x, self.y) + 12.0;
        self.z = self.z.clamp(here, target + 260.0);
        self.t += dt;
    }

    /// The current view as RGB bytes (width × height × 3).
    pub fn render(&self) -> Vec<u8> {
        let (w, h) = (self.width, self.height);
        let mut px = vec![0u8; w * h * 3];
        let p = &self.pal;
        // Sky: gradient to the horizon, a soft sun glow ahead.
        let sun_x = w as f32 * (0.5 + ((self.angle * 0.7).sin() * 0.6));
        for y in 0..h {
            let t = ((y as f32 - (self.horizon - h as f32 * 0.6)) / (h as f32 * 0.6)).clamp(0.0, 1.0);
            let base = mix(p.sky_top, p.sky_low, t * t);
            for x in 0..w {
                let d = (((x as f32 - sun_x) / w as f32).powi(2) + ((y as f32 - self.horizon + 18.0) / h as f32).powi(2)).sqrt();
                let glow = (0.35 / (d * 9.0 + 0.35)).powf(1.8);
                let c = mix(base, p.sun, glow);
                let i = (y * w + x) * 3;
                px[i] = (c[0] * 255.0) as u8;
                px[i + 1] = (c[1] * 255.0) as u8;
                px[i + 2] = (c[2] * 255.0) as u8;
            }
        }
        // Terrain, near to far, with a y-buffer per column.
        let mut ybuf = vec![h as f32; w];
        let (s, c) = self.angle.sin_cos();
        let far = 700.0f32;
        let (mut z, mut dz) = (1.0f32, 0.6f32);
        let fog_col = mix(p.sky_low, p.sky_top, 0.15);
        while z < far {
            let (lx, ly) = (-c * z - s * z + self.x, s * z - c * z + self.y);
            let (rx, ry) = (c * z - s * z + self.x, -s * z - c * z + self.y);
            let (ddx, ddy) = ((rx - lx) / w as f32, (ry - ly) / w as f32);
            let (mut mx, mut my) = (lx, ly);
            let fog = (z / far).powf(1.4);
            let scale = 240.0 / z;
            for col in 0..w {
                let i = ((my as i64).rem_euclid(MAP as i64) as usize) * MAP + (mx as i64).rem_euclid(MAP as i64) as usize;
                let ground = self.heights[i];
                let is_water = ground < self.water;
                let height = ground.max(self.water);
                let top = (self.z - height) * scale + self.horizon;
                if top < ybuf[col] {
                    let mut color = if is_water {
                        // Water: the sky's colour, rippling.
                        let ripple = ((mx * 0.05 + my * 0.031 + self.t * 1.6).sin() + (mx * 0.023 - my * 0.047 - self.t * 1.1).sin()) * 0.025;
                        mix(p.water, p.sky_low, 0.25 + ripple)
                    } else {
                        self.colors[i]
                    };
                    color = mix(color, fog_col, fog);
                    let from = top.max(0.0) as usize;
                    let to = (ybuf[col] as usize).min(h);
                    for y in from..to {
                        let j = (y * w + col) * 3;
                        px[j] = (color[0].clamp(0.0, 1.0) * 255.0) as u8;
                        px[j + 1] = (color[1].clamp(0.0, 1.0) * 255.0) as u8;
                        px[j + 2] = (color[2].clamp(0.0, 1.0) * 255.0) as u8;
                    }
                    ybuf[col] = top;
                }
                mx += ddx;
                my += ddy;
            }
            z += dz;
            dz += 0.012;
        }
        px
    }

    /// The current view as a JPEG.
    pub fn jpeg(&self, quality: u8) -> Vec<u8> {
        let rgb = self.render();
        let mut out = Vec::with_capacity(self.width * self.height / 4);
        let enc = jpeg_encoder::Encoder::new(&mut out, quality);
        enc.encode(&rgb, self.width as u16, self.height as u16, jpeg_encoder::ColorType::Rgb).expect("jpeg");
        out
    }
}

fn heights_at(map: &[f32], x: usize, y: usize) -> f32 {
    map[y * MAP + x]
}
