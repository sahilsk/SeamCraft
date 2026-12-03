//! Offline procedural transitions and the post-gen "Creator Polish" engine (speed-ramp
//! retiming, directional motion blur, boundary colour and grain matching). Multi-threaded CPU.

use image::{imageops, RgbaImage};
use sc_analyze::ColorStats;
use sc_core::{ClipSignals, SpeedCurve, Style};

type Px = [f32; 4];

#[inline]
fn get(img: &RgbaImage, x: i32, y: i32) -> Px {
    let w = img.width() as i32;
    let h = img.height() as i32;
    let x = x.clamp(0, w - 1);
    let y = y.clamp(0, h - 1);
    let i = ((y * w + x) * 4) as usize;
    let r = &img.as_raw()[i..i + 4];
    [r[0] as f32, r[1] as f32, r[2] as f32, 255.0]
}

/// Bilinear sample at pixel coordinates.
#[inline]
pub fn sample(img: &RgbaImage, fx: f32, fy: f32) -> Px {
    let x0 = fx.floor();
    let y0 = fy.floor();
    let (tx, ty) = (fx - x0, fy - y0);
    let (x0, y0) = (x0 as i32, y0 as i32);
    let a = get(img, x0, y0);
    let b = get(img, x0 + 1, y0);
    let c = get(img, x0, y0 + 1);
    let d = get(img, x0 + 1, y0 + 1);
    let mut o = [0.0; 4];
    for k in 0..3 {
        let top = a[k] + (b[k] - a[k]) * tx;
        let bot = c[k] + (d[k] - c[k]) * tx;
        o[k] = top + (bot - top) * ty;
    }
    o[3] = 255.0;
    o
}

#[inline]
fn mix(a: Px, b: Px, t: f32) -> Px {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t, 255.0]
}
#[inline]
fn luma(c: Px) -> f32 {
    (0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]) / 255.0
}
#[inline]
fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    if e1 <= e0 {
        return if x >= e1 { 1.0 } else { 0.0 };
    }
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn hash(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}
fn h01(a: u64, b: u64, c: u64) -> f32 {
    (hash(a.wrapping_mul(73856093) ^ b.wrapping_mul(19349663) ^ c.wrapping_mul(83492791)) >> 40) as f32 / (1u64 << 24) as f32
}
fn value_noise(x: f32, y: f32, seed: u64) -> f32 {
    let (xi, yi) = (x.floor(), y.floor());
    let (tx, ty) = (x - xi, y - yi);
    let (sx, sy) = (tx * tx * (3.0 - 2.0 * tx), ty * ty * (3.0 - 2.0 * ty));
    let (xi, yi) = (xi as i64 as u64, yi as i64 as u64);
    let v = |dx: u64, dy: u64| h01(xi.wrapping_add(dx), yi.wrapping_add(dy), seed);
    let top = v(0, 0) + (v(1, 0) - v(0, 0)) * sx;
    let bot = v(0, 1) + (v(1, 1) - v(0, 1)) * sx;
    top + (bot - top) * sy
}

/// Fill a w×h image in parallel, row bands per thread.
pub fn par_fill<F: Fn(u32, u32) -> Px + Sync>(w: u32, h: u32, f: F) -> RgbaImage {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4).clamp(1, 16);
    let rows_per = ((h as usize) + threads - 1) / threads;
    let band = rows_per * w as usize * 4;
    std::thread::scope(|s| {
        for (ci, chunk) in buf.chunks_mut(band.max(4)).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (k, p) in chunk.chunks_mut(4).enumerate() {
                    let idx = ci * rows_per * w as usize + k;
                    let c = f((idx % w as usize) as u32, (idx / w as usize) as u32);
                    p[0] = c[0].clamp(0.0, 255.0) as u8;
                    p[1] = c[1].clamp(0.0, 255.0) as u8;
                    p[2] = c[2].clamp(0.0, 255.0) as u8;
                    p[3] = 255;
                }
            });
        }
    });
    RgbaImage::from_raw(w, h, buf).expect("buffer size")
}

/// Parameters the procedural transitions take from the analysis.
#[derive(Clone, Debug)]
pub struct FxParams {
    /// Camera direction to continue (unit-ish): x>0 = camera pans right, y>0 = tilts down.
    pub dir: (f32, f32),
    pub anchor_a: (f32, f32),
    pub anchor_b: (f32, f32),
    pub seed: u64,
    pub accent: [f32; 3],
}

impl FxParams {
    pub fn from_signals(style: Style, a: &ClipSignals, b: &ClipSignals, seed: u64) -> FxParams {
        // Content moving left means the camera pans right; carry that momentum.
        let (mut dx, mut dy) = (-a.motion_x, -a.motion_y);
        if dx.abs() < 0.002 && dy.abs() < 0.002 {
            dx = -b.motion_x;
            dy = -b.motion_y;
        }
        if dx.abs() < 0.002 && dy.abs() < 0.002 {
            dx = 1.0;
            dy = 0.0;
        }
        let pick = |s: &ClipSignals| match style {
            Style::PortalZoom => {
                if s.dark_anchor.2 < 0.35 { (s.dark_anchor.0, s.dark_anchor.1) } else { (s.bright_anchor.0, s.bright_anchor.1) }
            }
            Style::LightLeak | Style::SkyReveal => (s.bright_anchor.0, s.bright_anchor.1),
            _ => (0.5, 0.5),
        };
        FxParams { dir: (dx, dy), anchor_a: pick(a), anchor_b: pick(b), seed, accent: [255.0, 150.0, 80.0] }
    }
}

/// Render one frame of a procedural transition at progress `t` (already speed-ramped).
/// Exactly A at t=0 and exactly B at t=1.
pub fn render(style: Style, a: &RgbaImage, b: &RgbaImage, t: f32, p: &FxParams) -> RgbaImage {
    if t <= 0.0 {
        return a.clone();
    }
    if t >= 1.0 {
        return b.clone();
    }
    let (w, h) = (a.width(), a.height());
    let (wf, hf) = (w as f32, h as f32);
    let bell = (std::f32::consts::PI * t).sin();
    match style {
        Style::Dissolve => par_fill(w, h, |x, y| mix(get(a, x as i32, y as i32), get(b, x as i32, y as i32), smooth(0.0, 1.0, t))),

        Style::WhipPan => {
            let horizontal = p.dir.0.abs() >= p.dir.1.abs();
            let s = if horizontal { p.dir.0.signum() } else { p.dir.1.signum() };
            let len = if horizontal { wf } else { hf };
            let off = t * len;
            let r = 0.22 * len * bell;
            let taps = if r < 1.0 { 1 } else { 16 };
            par_fill(w, h, |x, y| {
                let mut acc = [0.0f32; 4];
                for k in 0..taps {
                    let j = if taps == 1 { 0.0 } else { (k as f32 / (taps - 1) as f32 - 0.5) * 2.0 * r };
                    let u = (if horizontal { x as f32 } else { y as f32 }) + s * off + j;
                    let (img, uu) = if s > 0.0 {
                        if u < len { (a, u) } else { (b, u - len) }
                    } else if u >= 0.0 {
                        (a, u)
                    } else {
                        (b, u + len)
                    };
                    let c = if horizontal { sample(img, uu, y as f32) } else { sample(img, x as f32, uu) };
                    for i in 0..3 {
                        acc[i] += c[i];
                    }
                }
                [acc[0] / taps as f32, acc[1] / taps as f32, acc[2] / taps as f32, 255.0]
            })
        }

        Style::PortalZoom => {
            let (cx, cy) = (wf / 2.0, hf / 2.0);
            let (aax, aay) = (p.anchor_a.0 * wf, p.anchor_a.1 * hf);
            let (abx, aby) = (p.anchor_b.0 * wf, p.anchor_b.1 * hf);
            let max_zoom: f32 = 7.0;
            let sa = (t * max_zoom.ln()).exp();
            let sb = ((1.0 - t) * max_zoom.ln()).exp();
            let ea = smooth(0.0, 0.5, t);
            let eb = smooth(0.5, 1.0, t);
            let (sxa, sya) = (aax + (cx - aax) * ea, aay + (cy - aay) * ea);
            let (sxb, syb) = (cx + (abx - cx) * eb, cy + (aby - cy) * eb);
            let diag = (wf * wf + hf * hf).sqrt();
            let radius = smooth(0.3, 0.7, t) * diag * 1.05;
            let blur = 0.07 * bell;
            par_fill(w, h, |x, y| {
                let (px, py) = (x as f32, y as f32);
                let d = ((px - sxa * (1.0 - t) - sxb * t).powi(2) + (py - sya * (1.0 - t) - syb * t).powi(2)).sqrt();
                let m = if radius < 1.0 { 0.0 } else { 1.0 - smooth(radius * 0.75, radius, d) };
                let mut ca = [0.0; 4];
                let mut cb = [0.0; 4];
                let taps = 5;
                for k in 0..taps {
                    let f = 1.0 + blur * (k as f32 - 2.0) / 2.0;
                    let qa = sample(a, aax + (px - sxa) / (sa * f), aay + (py - sya) / (sa * f));
                    let qb = sample(b, abx + (px - sxb) / (sb * f), aby + (py - syb) / (sb * f));
                    for i in 0..3 {
                        ca[i] += qa[i] / taps as f32;
                        cb[i] += qb[i] / taps as f32;
                    }
                }
                mix(ca, cb, m)
            })
        }

        Style::ShapeMorph => {
            let amp = 0.05 * wf * bell;
            let push = 1.0 + 0.04 * bell;
            let (cx, cy) = (wf / 2.0, hf / 2.0);
            par_fill(w, h, |x, y| {
                let (u, v) = (x as f32 / wf * 4.0, y as f32 / hf * 4.0);
                let n1 = value_noise(u, v, p.seed) - 0.5;
                let n2 = value_noise(u + 17.3, v - 4.1, p.seed + 1) - 0.5;
                let n3 = value_noise(u * 0.6, v * 0.6, p.seed + 2) - 0.5;
                let (px, py) = (cx + (x as f32 - cx) / push, cy + (y as f32 - cy) / push);
                let ca = sample(a, px + n1 * amp * 2.0, py + n2 * amp * 2.0);
                let cb = sample(b, px - n1 * amp * 2.0, py - n2 * amp * 2.0);
                let f = t * 1.6 - 0.3 + n3 * 0.6;
                mix(ca, cb, smooth(0.0, 1.0, f))
            })
        }

        Style::SkyReveal => {
            let shift_a = smooth(0.0, 0.6, t) * 0.35 * hf;
            let shift_b = (1.0 - smooth(0.4, 1.0, t)) * 0.35 * hf;
            let r = 0.06 * hf * bell;
            let f = smooth(0.25, 0.75, t) * 1.4 - 0.2;
            let bloom = 70.0 * bell * bell;
            par_fill(w, h, |x, y| {
                let taps = if r < 1.0 { 1 } else { 8 };
                let mut ca = [0.0; 4];
                let mut cb = [0.0; 4];
                for k in 0..taps {
                    let j = if taps == 1 { 0.0 } else { (k as f32 / (taps - 1) as f32 - 0.5) * 2.0 * r };
                    let qa = sample(a, x as f32, y as f32 - shift_a + j);
                    let qb = sample(b, x as f32, y as f32 + shift_b + j);
                    for i in 0..3 {
                        ca[i] += qa[i] / taps as f32;
                        cb[i] += qb[i] / taps as f32;
                    }
                }
                let lb = luma(cb);
                let m = smooth(0.0, 1.0, (f - (1.0 - lb)) / 0.3 + 0.5);
                let mut c = mix(ca, cb, m);
                let l = luma(c);
                for i in 0..3 {
                    c[i] += bloom * l;
                }
                c
            })
        }

        Style::PassingWipe => {
            let horizontal = p.dir.0.abs() >= p.dir.1.abs();
            let s = if horizontal { p.dir.0.signum() } else { p.dir.1.signum() };
            let len = if horizontal { wf } else { hf };
            let bc = -0.3 * len + 1.6 * len * t;
            let hw = 0.22 * len;
            par_fill(w, h, |x, y| {
                let coord = if horizontal { x as f32 } else { y as f32 };
                // Camera moving right: foreground passes right-to-left.
                let q = if s > 0.0 { len - coord } else { coord };
                let behind = smooth(bc - 2.0, bc + 2.0, q);
                let ca = get(a, x as i32, y as i32);
                let cb = get(b, x as i32, y as i32);
                let base = mix(cb, ca, behind);
                let d = (q - bc).abs();
                let other = if horizontal { y as f32 / hf } else { x as f32 / wf };
                let occl = (1.0 - smooth(hw * 0.55, hw, d)) * 0.97;
                let shade = 14.0 + 22.0 * (1.0 - (d / hw).min(1.0)) * (0.6 + 0.4 * other);
                mix(base, [shade * 1.1, shade, shade * 0.9, 255.0], occl)
            })
        }

        Style::LightLeak => {
            let m = smooth(0.25, 0.75, t);
            let bx = (-0.2 + 1.4 * t) * wf;
            let by = (p.anchor_a.1 * (1.0 - t) + p.anchor_b.1 * t) * hf;
            let rad = 0.6 * wf;
            let inten = bell.powf(1.5) * 1.1;
            par_fill(w, h, |x, y| {
                let base = mix(get(a, x as i32, y as i32), get(b, x as i32, y as i32), m);
                let d2 = ((x as f32 - bx).powi(2) + (y as f32 - by).powi(2)) / (rad * rad);
                let leak = (-d2 * 2.0).exp() * inten;
                let mut o = [0.0; 4];
                for i in 0..3 {
                    let l = (p.accent[i] / 255.0) * leak;
                    o[i] = 255.0 - (255.0 - base[i]) * (1.0 - l.min(1.0));
                }
                o[3] = 255.0;
                o
            })
        }

        Style::Glitch => {
            let g = bell.powf(0.7);
            let step = (t * 24.0).floor() as u64;
            let split = 12.0 * g;
            par_fill(w, h, |x, y| {
                let bh = 8 + (h01(y as u64 / 24, step, p.seed) * 40.0) as u32;
                let band = (y / bh.max(1)) as u64;
                let r1 = h01(band, step, p.seed + 3);
                let r2 = h01(band, step, p.seed + 4);
                let r3 = h01(band, step, p.seed + 5);
                let off = if r2 < g { (r1 - 0.5) * wf * 0.2 * g } else { 0.0 };
                let src = if r3 < smooth(0.0, 1.0, t) { b } else { a };
                let xf = x as f32 + off;
                let r = sample(src, xf + split, y as f32)[0];
                let gg = sample(src, xf, y as f32)[1];
                let bb = sample(src, xf - split, y as f32)[2];
                [r, gg, bb, 255.0]
            })
        }
    }
}

/// Render a whole procedural bridge of `n` frames with the speed curve applied.
pub fn render_bridge(style: Style, a: &RgbaImage, b: &RgbaImage, n: usize, curve: SpeedCurve, p: &FxParams, mut emit: impl FnMut(usize, RgbaImage) -> Result<(), String>) -> Result<(), String> {
    let n = n.max(2);
    for i in 0..n {
        let t = i as f32 / (n - 1) as f32;
        emit(i, render(style, a, b, curve.apply(t), p))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Creator Polish

/// Scale-to-cover and centre-crop to exactly w×h.
pub fn fit(img: &RgbaImage, w: u32, h: u32) -> RgbaImage {
    if img.width() == w && img.height() == h {
        return img.clone();
    }
    let s = (w as f32 / img.width() as f32).max(h as f32 / img.height() as f32);
    let (sw, sh) = ((img.width() as f32 * s).ceil() as u32, (img.height() as f32 * s).ceil() as u32);
    let scaled = imageops::resize(img, sw.max(w), sh.max(h), imageops::FilterType::CatmullRom);
    imageops::crop_imm(&scaled, (scaled.width() - w) / 2, (scaled.height() - h) / 2, w, h).to_image()
}

fn blend(a: &RgbaImage, b: &RgbaImage, t: f32) -> RgbaImage {
    if t <= 0.0 {
        return a.clone();
    }
    if t >= 1.0 {
        return b.clone();
    }
    par_fill(a.width(), a.height(), |x, y| mix(get(a, x as i32, y as i32), get(b, x as i32, y as i32), t))
}

/// Bezier speed-ramp retiming: resample `frames` to `n` frames so the motion follows `curve`
/// (frames between source frames are blended).
pub fn retime(frames: &[RgbaImage], n: usize, curve: SpeedCurve) -> Vec<RgbaImage> {
    if frames.is_empty() {
        return vec![];
    }
    let last = (frames.len() - 1) as f32;
    (0..n.max(2))
        .map(|i| {
            let t = i as f32 / (n.max(2) - 1) as f32;
            let s = curve.apply(t) * last;
            let i0 = s.floor() as usize;
            let i1 = (i0 + 1).min(frames.len() - 1);
            let f = s - i0 as f32;
            if f < 0.02 || i0 == i1 {
                frames[i0].clone()
            } else if f > 0.98 {
                frames[i1].clone()
            } else {
                blend(&frames[i0], &frames[i1], f)
            }
        })
        .collect()
}

/// Creator speed ramp for a generated clip of `len` frames squeezed into `n`: the ends play at
/// real speed (one source frame per output frame, so motion hands off smoothly to the real
/// footage) and the middle speeds up following `curve`'s shape. Returns, for each output frame,
/// the fractional source frame to show.
pub fn ramp_map(len: usize, n: usize, curve: SpeedCurve) -> Vec<f32> {
    let n = n.max(2);
    let last = (len.max(1) - 1) as f32;
    if len <= 1 {
        return vec![0.0; n];
    }
    // Real speed in normalised units: one source frame per output frame.
    let v0 = ((n - 1) as f32 / last).clamp(0.0, 1.0);
    let steps = 400;
    let shape: Vec<f32> = (0..=steps).map(|k| curve.relative_speed(k as f32 / steps as f32).max(0.0)).collect();
    let mean = shape.iter().sum::<f32>() / shape.len() as f32;
    let v: Vec<f32> = shape.iter().map(|s| if mean > 1e-6 { v0 + (1.0 - v0) * s / mean } else { 1.0 }).collect();
    let mut cum = vec![0.0f32; steps + 1];
    for k in 1..=steps {
        cum[k] = cum[k - 1] + (v[k] + v[k - 1]) * 0.5 / steps as f32;
    }
    let total = cum[steps].max(1e-6);
    (0..n)
        .map(|i| {
            let t = i as f32 / (n - 1) as f32;
            let x = t * steps as f32;
            let k = (x.floor() as usize).min(steps - 1);
            let f = x - k as f32;
            let c = cum[k] + (cum[k + 1] - cum[k]) * f;
            (c / total * last).clamp(0.0, last)
        })
        .collect()
}

/// Resample `frames` along a `ramp_map`.
pub fn ramp_retime(frames: &[RgbaImage], n: usize, curve: SpeedCurve) -> Vec<RgbaImage> {
    if frames.is_empty() {
        return vec![];
    }
    ramp_map(frames.len(), n, curve)
        .into_iter()
        .map(|s| {
            let i0 = s.floor() as usize;
            let i1 = (i0 + 1).min(frames.len() - 1);
            let f = s - i0 as f32;
            if f < 0.02 || i0 == i1 {
                frames[i0].clone()
            } else if f > 0.98 {
                frames[i1].clone()
            } else {
                blend(&frames[i0], &frames[i1], f)
            }
        })
        .collect()
}

/// Weight of the real footage at progress t when a generated clip sits between two running
/// clips: A's real frames fade out over the first `edge` of the bridge, B's fade in over the last.
pub fn handoff_weights(t: f32, edge: f32) -> (f32, f32) {
    (1.0 - smooth(0.0, edge, t), smooth(1.0 - edge, 1.0, t))
}

/// Mix real footage into a generated frame (see `handoff_weights`).
pub fn handoff(gen: &RgbaImage, real_a: &RgbaImage, real_b: &RgbaImage, t: f32, edge: f32) -> RgbaImage {
    let (wa, wb) = handoff_weights(t, edge);
    if wa >= 0.999 {
        return real_a.clone();
    }
    if wb >= 0.999 {
        return real_b.clone();
    }
    let g = if wa > 0.001 { blend(gen, real_a, wa) } else { gen.clone() };
    if wb > 0.001 { blend(&g, real_b, wb) } else { g }
}

/// Directional (shutter) blur of `len` pixels along `dir`.
pub fn directional_blur(img: &RgbaImage, dir: (f32, f32), len: f32) -> RgbaImage {
    if len < 1.0 {
        return img.clone();
    }
    let n = (dir.0 * dir.0 + dir.1 * dir.1).sqrt().max(1e-6);
    let (ux, uy) = (dir.0 / n, dir.1 / n);
    let taps = ((len / 1.5) as usize).clamp(2, 20);
    par_fill(img.width(), img.height(), |x, y| {
        let mut acc = [0.0f32; 4];
        for k in 0..taps {
            let j = (k as f32 / (taps - 1) as f32 - 0.5) * len;
            let c = sample(img, x as f32 + ux * j, y as f32 + uy * j);
            for i in 0..3 {
                acc[i] += c[i];
            }
        }
        [acc[0] / taps as f32, acc[1] / taps as f32, acc[2] / taps as f32, 255.0]
    })
}

pub struct PolishOptions {
    pub curve: SpeedCurve,
    /// Direction of the motion blur (camera momentum).
    pub blur_dir: (f32, f32),
    /// Blur at the speed peak, as a fraction of frame width.
    pub max_blur: f32,
    pub color_match: bool,
    pub grain_match: bool,
    pub seed: u64,
}

/// Grade transfer: move `img`'s per-channel mean/spread towards `target`.
fn color_transfer(img: &RgbaImage, target: ColorStats, amount: f32) -> RgbaImage {
    let src = sc_analyze::color_stats(img);
    let mut gain = [1.0f32; 3];
    let mut off = [0.0f32; 3];
    for c in 0..3 {
        let g = if src.std[c] > 1.0 { (target.std[c] / src.std[c]).clamp(0.6, 1.6) } else { 1.0 };
        gain[c] = 1.0 + (g - 1.0) * amount;
        off[c] = (target.mean[c] - src.mean[c] * g) * amount;
    }
    par_fill(img.width(), img.height(), |x, y| {
        let p = get(img, x as i32, y as i32);
        [p[0] * gain[0] + off[0], p[1] * gain[1] + off[1], p[2] * gain[2] + off[2], 255.0]
    })
}

fn add_grain(img: &RgbaImage, sigma: f32, seed: u64) -> RgbaImage {
    if sigma < 0.3 {
        return img.clone();
    }
    let w = img.width() as u64;
    par_fill(img.width(), img.height(), |x, y| {
        let i = y as u64 * w + x as u64;
        // Sum of uniforms ≈ gaussian.
        let n = (h01(i, seed, 1) + h01(i, seed, 2) + h01(i, seed, 3) - 1.5) * 2.0 * sigma * 1.4;
        let p = get(img, x as i32, y as i32);
        [p[0] + n, p[1] + n, p[2] + n, 255.0]
    })
}

/// Precomputed boundary looks for polishing.
pub struct PolishCtx {
    pub sa: ColorStats,
    pub sb: ColorStats,
    pub ga: f32,
    pub gb: f32,
    pub width: f32,
}

impl PolishCtx {
    pub fn new(a_out: &RgbaImage, b_in: &RgbaImage, a: &ClipSignals, b: &ClipSignals) -> PolishCtx {
        PolishCtx { sa: sc_analyze::color_stats(a_out), sb: sc_analyze::color_stats(b_in), ga: a.grain, gb: b.grain, width: a_out.width() as f32 }
    }
}

/// Polish one interior frame `i` of `n`: motion blur at the ramp peak, colour and grain
/// interpolated from A_out's look (t=0) to B_in's (t=1).
pub fn polish_frame(f: &RgbaImage, i: usize, n: usize, ctx: &PolishCtx, o: &PolishOptions) -> RgbaImage {
    let t = i as f32 / (n.max(2) - 1) as f32;
    let mut f = f.clone();
    if o.max_blur > 0.0 {
        let v = o.curve.relative_speed(t);
        let len = o.max_blur * ctx.width * ((v - 0.35) / 0.65).max(0.0);
        f = directional_blur(&f, o.blur_dir, len);
    }
    if o.color_match {
        let mut target = ctx.sa;
        for c in 0..3 {
            target.mean[c] = ctx.sa.mean[c] + (ctx.sb.mean[c] - ctx.sa.mean[c]) * t;
            target.std[c] = ctx.sa.std[c] + (ctx.sb.std[c] - ctx.sa.std[c]) * t;
        }
        f = color_transfer(&f, target, 0.85);
    }
    if o.grain_match {
        let want = ctx.ga + (ctx.gb - ctx.ga) * t;
        let have = sc_analyze::grain_level(&f);
        f = add_grain(&f, (want - have).max(0.0), o.seed.wrapping_add(i as u64));
    }
    f
}

/// Polish a whole bridge in place and lock its boundaries (frame 0 = A_out, last = B_in).
pub fn polish(frames: &mut [RgbaImage], a_out: &RgbaImage, b_in: &RgbaImage, a: &ClipSignals, b: &ClipSignals, o: &PolishOptions) {
    let n = frames.len();
    if n < 2 {
        return;
    }
    let ctx = PolishCtx::new(a_out, b_in, a, b);
    for i in 1..n - 1 {
        frames[i] = polish_frame(&frames[i], i, n, &ctx, o);
    }
    frames[0] = a_out.clone();
    frames[n - 1] = b_in.clone();
    // Ease the boundaries over a second frame so the first/last generated frames never pop.
    if n >= 6 {
        frames[1] = blend(a_out, &frames[1], 0.5);
        frames[n - 2] = blend(&frames[n - 2], b_in, 0.5);
    }
}

/// Bring generated frames (any size, any count) to exactly `n` frames at w×h.
pub fn conform(frames: Vec<RgbaImage>, n: usize, w: u32, h: u32) -> Vec<RgbaImage> {
    let fitted: Vec<RgbaImage> = frames.iter().map(|f| fit(f, w, h)).collect();
    retime(&fitted, n, SpeedCurve::Linear)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(v: u8) -> RgbaImage {
        RgbaImage::from_fn(96, 64, |x, y| image::Rgba([v, (x * 2) as u8, (255 - v).wrapping_add(y as u8), 255]))
    }

    #[test]
    fn every_style_is_exact_at_the_ends() {
        let (a, b) = (solid(20), solid(220));
        let p = FxParams { dir: (1.0, 0.0), anchor_a: (0.3, 0.6), anchor_b: (0.7, 0.4), seed: 7, accent: [255.0, 150.0, 80.0] };
        for s in Style::ALL {
            let mut out = Vec::new();
            render_bridge(s, &a, &b, 12, SpeedCurve::ExpoInCubicOut, &p, |_, f| {
                out.push(f);
                Ok(())
            })
            .unwrap();
            assert_eq!(out[0], a, "{s:?} start");
            assert_eq!(out[11], b, "{s:?} end");
            assert_eq!(out.len(), 12);
            let mid = render(s, &a, &b, 0.5, &p);
            assert_ne!(mid, a, "{s:?} middle should change");
        }
    }

    #[test]
    fn speed_curves_are_monotonic_and_anchored() {
        for c in SpeedCurve::ALL {
            assert!(c.apply(0.0).abs() < 1e-4 && (c.apply(1.0) - 1.0).abs() < 1e-4, "{c:?}");
            let mut prev = -1.0;
            for i in 0..=50 {
                let v = c.apply(i as f32 / 50.0);
                assert!(v >= prev - 1e-5, "{c:?} not monotonic");
                prev = v;
            }
        }
    }

    #[test]
    fn polish_keeps_exact_boundaries() {
        let (a, b) = (solid(30), solid(200));
        let mut frames: Vec<RgbaImage> = (0..10).map(|i| solid(30 + i * 15)).collect();
        let s = ClipSignals { grain: 3.0, ..Default::default() };
        polish(&mut frames, &a, &b, &s, &s, &PolishOptions { curve: SpeedCurve::ExpoInCubicOut, blur_dir: (1.0, 0.0), max_blur: 0.05, color_match: true, grain_match: true, seed: 1 });
        assert_eq!(frames[0], a);
        assert_eq!(frames[9], b);
        assert_eq!(retime(&frames, 20, SpeedCurve::Snap).len(), 20);
    }

    #[test]
    fn ramp_plays_real_speed_at_the_ends_and_never_freezes() {
        // A 5 s generated clip squeezed into 2 s.
        let m = ramp_map(121, 48, SpeedCurve::ExpoInCubicOut);
        assert_eq!(m.len(), 48);
        assert!(m[0].abs() < 1e-3 && (m[47] - 120.0).abs() < 1e-3);
        for w in m.windows(2) {
            let step = w[1] - w[0];
            assert!(step > 0.6, "frame step {step} looks like a freeze");
        }
        let (wa, wb) = handoff_weights(0.0, 0.3);
        assert_eq!((wa, wb), (1.0, 0.0));
        let (wa, wb) = handoff_weights(1.0, 0.3);
        assert_eq!((wa, wb), (0.0, 1.0));
    }
}
