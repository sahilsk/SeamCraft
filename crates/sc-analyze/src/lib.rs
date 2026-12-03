//! Pure-Rust analysis of the frames around the cut: camera momentum (block-matching optical
//! flow), light/dark anchors, palette, exposure, grain and the contact sheet for the Director.

use image::{imageops, RgbaImage};
use sc_core::ClipSignals;

/// Working width for analysis.
const AW: u32 = 128;

struct Gray {
    w: usize,
    h: usize,
    px: Vec<f32>,
}

impl Gray {
    fn from(img: &RgbaImage) -> Gray {
        let h = ((AW as f32) * img.height() as f32 / img.width().max(1) as f32).round().max(8.0) as u32;
        let small = imageops::resize(img, AW, h, imageops::FilterType::Triangle);
        let px = small
            .pixels()
            .map(|p| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0)
            .collect();
        Gray { w: AW as usize, h: h as usize, px }
    }
    #[inline]
    fn at(&self, x: i32, y: i32) -> f32 {
        let x = x.clamp(0, self.w as i32 - 1) as usize;
        let y = y.clamp(0, self.h as i32 - 1) as usize;
        self.px[y * self.w + x]
    }
}

/// Best (dx, dy) moving block (bx, by, bw, bh) of `a` onto `b`.
fn block_flow(a: &Gray, b: &Gray, bx: i32, by: i32, bw: i32, bh: i32, r: i32) -> (f32, f32, f32) {
    let mut best = (0, 0, f32::MAX);
    let mut zero = f32::MAX;
    for dy in -r..=r {
        for dx in -r..=r {
            let mut sad = 0.0;
            for y in (by..by + bh).step_by(2) {
                for x in (bx..bx + bw).step_by(2) {
                    sad += (a.at(x, y) - b.at(x + dx, y + dy)).abs();
                }
            }
            if dx == 0 && dy == 0 {
                zero = sad;
            }
            if sad < best.2 - 1e-6 || (sad <= best.2 + 1e-6 && dx * dx + dy * dy < best.0 * best.0 + best.1 * best.1) {
                best = (dx, dy, sad);
            }
        }
    }
    // a(x) ≈ b(x + d): the content moved by d between the frames.
    let confidence = if zero > 0.0 { 1.0 - best.2 / zero } else { 0.0 };
    (best.0 as f32, best.1 as f32, confidence)
}

/// Camera momentum over a burst: (content dx per frame, dy per frame) as fractions of the
/// frame, and the zoom per frame (>1 = pushing in).
pub fn momentum(frames: &[RgbaImage]) -> (f32, f32, f32) {
    if frames.len() < 2 {
        return (0.0, 0.0, 1.0);
    }
    let grays: Vec<Gray> = frames.iter().map(Gray::from).collect();
    let (gw, gh) = (grays[0].w as i32, grays[0].h as i32);
    let (cols, rows) = (4, 3);
    let (bw, bh) = (gw / (cols + 1), gh / (rows + 1));
    let mut sx = 0.0;
    let mut sy = 0.0;
    let mut sz = 0.0;
    let mut n = 0.0;
    let step = (grays.len() / 8).max(1);
    let mut i = 0;
    while i + step < grays.len() {
        let (a, b) = (&grays[i], &grays[i + step]);
        let mut flows = Vec::new();
        for r in 0..rows {
            for c in 0..cols {
                let bx = (gw - cols * bw) / 2 + c * bw;
                let by = (gh - rows * bh) / 2 + r * bh;
                let (dx, dy, conf) = block_flow(a, b, bx, by, bw, bh, 7);
                let cx = bx as f32 + bw as f32 / 2.0 - gw as f32 / 2.0;
                let cy = by as f32 + bh as f32 / 2.0 - gh as f32 / 2.0;
                flows.push((dx, dy, cx, cy, conf));
            }
        }
        let mut xs: Vec<f32> = flows.iter().map(|f| f.0).collect();
        let mut ys: Vec<f32> = flows.iter().map(|f| f.1).collect();
        xs.sort_by(|p, q| p.partial_cmp(q).unwrap());
        ys.sort_by(|p, q| p.partial_cmp(q).unwrap());
        let (mx, my) = (xs[xs.len() / 2], ys[ys.len() / 2]);
        // Divergence of the residual flow = zoom.
        let mut div = 0.0;
        let mut wsum = 0.0;
        for (dx, dy, cx, cy, conf) in &flows {
            let r2 = cx * cx + cy * cy;
            if r2 > 1.0 {
                div += ((dx - mx) * cx + (dy - my) * cy) / r2 * conf.max(0.05);
                wsum += conf.max(0.05);
            }
        }
        let z = if wsum > 0.0 { div / wsum } else { 0.0 };
        sx += mx / gw as f32 / step as f32;
        sy += my / gh as f32 / step as f32;
        sz += z / step as f32;
        n += 1.0;
        i += step;
    }
    if n == 0.0 {
        return (0.0, 0.0, 1.0);
    }
    (sx / n, sy / n, 1.0 + sz / n)
}

/// Plain-words camera description from content motion.
pub fn describe_camera(mx: f32, my: f32, zoom: f32) -> String {
    let mut parts = Vec::new();
    if mx < -0.004 {
        parts.push("panning right");
    } else if mx > 0.004 {
        parts.push("panning left");
    }
    if my < -0.004 {
        parts.push("tilting down");
    } else if my > 0.004 {
        parts.push("tilting up");
    }
    if zoom > 1.004 {
        parts.push("pushing in");
    } else if zoom < 0.996 {
        parts.push("pulling out");
    }
    if parts.is_empty() {
        "static / locked-off".into()
    } else {
        parts.join(" and ")
    }
}

fn hue_name(r: f32, g: f32, b: f32) -> String {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    let s = if max - min < 1e-4 { 0.0 } else { (max - min) / (1.0 - (2.0 * l - 1.0).abs()).max(1e-4) };
    if s < 0.18 {
        return if l < 0.2 { "near-black".into() } else if l > 0.8 { "bright white".into() } else { "neutral grey".into() };
    }
    let h = if max == r {
        60.0 * (((g - b) / (max - min)) % 6.0)
    } else if max == g {
        60.0 * ((b - r) / (max - min) + 2.0)
    } else {
        60.0 * ((r - g) / (max - min) + 4.0)
    };
    let h = if h < 0.0 { h + 360.0 } else { h };
    let name = match h as u32 {
        0..=14 | 345..=360 => "red",
        15..=44 => "warm orange",
        45..=69 => "golden yellow",
        70..=159 => "green",
        160..=199 => "teal",
        200..=259 => "blue",
        260..=299 => "violet",
        _ => "magenta",
    };
    let shade = if l < 0.3 { "deep " } else if l > 0.7 { "pale " } else { "" };
    format!("{shade}{name}")
}

/// Light, colour and shape signals of one frame (the one at the cut).
pub fn frame_signals(img: &RgbaImage) -> ClipSignals {
    let (gw, gh) = (32u32, 18u32);
    let small = imageops::resize(img, gw, gh, imageops::FilterType::Triangle);
    let lum = |p: &image::Rgba<u8>| (0.2126 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.0722 * p[2] as f32) / 255.0;
    let mut bright = (0.5, 0.5, -1.0f32);
    let mut dark = (0.5, 0.5, 2.0f32);
    let (mut sum, mut sum2, mut sat, mut warm) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let (mut center, mut cn, mut border, mut bn, mut top, mut tn) = (0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut top_blue = 0.0f32;
    let mut rows = vec![0.0f32; gh as usize];
    let mut buckets: std::collections::BTreeMap<String, f32> = Default::default();
    for (x, y, p) in small.enumerate_pixels() {
        let l = lum(p);
        let (r, g, b) = (p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0);
        sum += l;
        sum2 += l * l;
        let mx = r.max(g).max(b);
        let mn = r.min(g).min(b);
        sat += if mx > 0.0 { (mx - mn) / mx } else { 0.0 };
        warm += r - b;
        rows[y as usize] += l / gw as f32;
        let (nx, ny) = ((x as f32 + 0.5) / gw as f32, (y as f32 + 0.5) / gh as f32);
        if l > bright.2 {
            bright = (nx, ny, l);
        }
        if l < dark.2 {
            dark = (nx, ny, l);
        }
        let cxd = (nx - 0.5).abs();
        let cyd = (ny - 0.5).abs();
        if cxd < 0.2 && cyd < 0.2 {
            center += l;
            cn += 1.0;
        } else if cxd > 0.35 || cyd > 0.35 {
            border += l;
            bn += 1.0;
        }
        if ny < 0.33 {
            top += l;
            tn += 1.0;
            top_blue += b - r * 0.9;
        }
        *buckets.entry(hue_name(r, g, b)).or_default() += 1.0;
    }
    let n = (gw * gh) as f32;
    let mean = sum / n;
    let contrast = (sum2 / n - mean * mean).max(0.0).sqrt();
    let center_mean = center / cn.max(1.0);
    let border_mean = border / bn.max(1.0);
    let top_mean = top / tn.max(1.0);
    let mut horizon = None;
    let mut best = 0.12;
    for y in 2..gh as usize - 2 {
        let above = (rows[y - 2] + rows[y - 1]) / 2.0;
        let below = (rows[y] + rows[y + 1]) / 2.0;
        if (above - below).abs() > best {
            best = (above - below).abs();
            horizon = Some(y as f32 / gh as f32);
        }
    }
    let mut pal: Vec<(String, f32)> = buckets.into_iter().collect();
    pal.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap());
    ClipSignals {
        bright_anchor: bright,
        dark_anchor: dark,
        mean_luma: mean,
        contrast,
        saturation: sat / n,
        warmth: warm / n,
        center_dark: center_mean < border_mean * 0.7 && center_mean < 0.35,
        sky_top: top_mean > mean * 1.15 && top_mean > 0.5 && top_blue / tn.max(1.0) > -0.05,
        horizon,
        palette: pal.into_iter().take(3).map(|p| p.0).collect(),
        ..Default::default()
    }
}

/// Full analysis of one side of the cut. `boundary` is the exact cut frame (A_out or B_in);
/// `burst` is the run of frames leading into (A) or out of (B) the cut.
pub fn analyze(burst: &[RgbaImage], boundary: &RgbaImage) -> ClipSignals {
    let mut s = frame_signals(boundary);
    let (mx, my, z) = momentum(burst);
    s.motion_x = mx;
    s.motion_y = my;
    s.zoom = z;
    s.camera = describe_camera(mx, my, z);
    s.grain = grain_level(boundary);
    s
}

/// Grain/noise estimate: spread of luma around its 3×3 neighbourhood mean, at full resolution.
pub fn grain_level(img: &RgbaImage) -> f32 {
    let (w, h) = (img.width() as i32, img.height() as i32);
    if w < 8 || h < 8 {
        return 0.0;
    }
    let raw = img.as_raw();
    let l = |x: i32, y: i32| {
        let i = ((y * w + x) * 4) as usize;
        0.2126 * raw[i] as f32 + 0.7152 * raw[i + 1] as f32 + 0.0722 * raw[i + 2] as f32
    };
    let mut devs = Vec::new();
    let step = ((w * h) as f32 / 40000.0).sqrt().max(1.0) as i32;
    let mut y = 1;
    while y < h - 1 {
        let mut x = 1;
        while x < w - 1 {
            let c = l(x, y);
            let m = (l(x - 1, y) + l(x + 1, y) + l(x, y - 1) + l(x, y + 1)) / 4.0;
            devs.push((c - m).abs());
            x += step;
        }
        y += step;
    }
    devs.sort_by(|a, b| a.partial_cmp(b).unwrap());
    // The median ignores real edges, which are rare compared with flat, grainy areas.
    devs.get(devs.len() / 2).copied().unwrap_or(0.0)
}

#[derive(Clone, Copy, Debug)]
pub struct ColorStats {
    pub mean: [f32; 3],
    pub std: [f32; 3],
}

pub fn color_stats(img: &RgbaImage) -> ColorStats {
    let raw = img.as_raw();
    let step = ((raw.len() / 4) / 60000).max(1) * 4;
    let mut s = [0.0f64; 3];
    let mut s2 = [0.0f64; 3];
    let mut n = 0.0f64;
    let mut i = 0;
    while i + 3 < raw.len() {
        for c in 0..3 {
            let v = raw[i + c] as f64;
            s[c] += v;
            s2[c] += v * v;
        }
        n += 1.0;
        i += step;
    }
    let mut mean = [0.0f32; 3];
    let mut std = [0.0f32; 3];
    for c in 0..3 {
        let m = s[c] / n.max(1.0);
        mean[c] = m as f32;
        std[c] = ((s2[c] / n.max(1.0) - m * m).max(0.0)).sqrt() as f32;
    }
    ColorStats { mean, std }
}

/// 4 frames from A's tail over 4 frames from B's head, each `cell_w` wide, with a thin
/// coloured strip marking which side is which.
pub fn contact_sheet(a_tail: &[RgbaImage], b_head: &[RgbaImage], cell_w: u32) -> RgbaImage {
    let first = a_tail.first().or(b_head.first());
    let aspect = first.map(|f| f.height() as f32 / f.width().max(1) as f32).unwrap_or(0.5625);
    let cell_h = (cell_w as f32 * aspect).round() as u32;
    let gap = 4;
    let strip = 6;
    let w = cell_w * 4 + gap * 5;
    let h = (cell_h + strip) * 2 + gap * 3;
    let mut sheet = RgbaImage::from_pixel(w, h, image::Rgba([20, 22, 23, 255]));
    let pick = |v: &[RgbaImage]| -> Vec<RgbaImage> {
        if v.is_empty() {
            return vec![];
        }
        (0..4).map(|i| v[(i * (v.len() - 1)) / 3].clone()).collect()
    };
    for (row, (frames, color)) in [(pick(a_tail), [47, 106, 163, 255]), (pick(b_head), [58, 167, 157, 255])].into_iter().enumerate() {
        let y0 = gap + row as u32 * (cell_h + strip + gap);
        for (i, f) in frames.iter().enumerate() {
            let x0 = gap + i as u32 * (cell_w + gap);
            let cell = imageops::resize(f, cell_w, cell_h, imageops::FilterType::Triangle);
            imageops::overlay(&mut sheet, &cell, x0 as i64, (y0 + strip) as i64);
            for y in y0..y0 + strip - 2 {
                for x in x0..x0 + cell_w {
                    sheet.put_pixel(x, y, image::Rgba(color));
                }
            }
        }
    }
    sheet
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pattern(shift: i32) -> RgbaImage {
        RgbaImage::from_fn(256, 144, |x, y| {
            let v = (((x as i32 + shift) / 9 + (y as i32) / 13) % 2 * 200 + ((x as i32 + shift) % 37) * 1) as u8;
            image::Rgba([v, v, v, 255])
        })
    }

    #[test]
    fn detects_pan_direction() {
        // Content moves left by 4 px/frame at 256 wide (camera panning right).
        let frames: Vec<RgbaImage> = (0..8).map(|i| pattern(i * 4)).collect();
        let (mx, _my, _z) = momentum(&frames);
        assert!(mx < -0.004, "mx = {mx}");
        assert!(describe_camera(mx, 0.0, 1.0).contains("panning right"));
    }

    #[test]
    fn finds_anchors() {
        let img = RgbaImage::from_fn(320, 180, |x, y| {
            if x > 250 && y < 40 { image::Rgba([255, 255, 255, 255]) } else if x < 60 && y > 140 { image::Rgba([0, 0, 0, 255]) } else { image::Rgba([120, 120, 120, 255]) }
        });
        let s = frame_signals(&img);
        assert!(s.bright_anchor.0 > 0.7 && s.bright_anchor.1 < 0.3);
        assert!(s.dark_anchor.0 < 0.25 && s.dark_anchor.1 > 0.7);
    }
}
