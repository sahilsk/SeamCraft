//! The end-to-end SeamCraft pipeline shared by the window and the command line:
//! boundary bursts → analysis → Director Brain → generation → Creator Polish → preview → export.

use image::RgbaImage;
use sc_core::*;
use sc_media::Tools;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The two clips and the chosen cut points.
#[derive(Clone)]
pub struct Session {
    pub a: VideoInfo,
    pub b: VideoInfo,
    /// Time of A's last frame (the bridge's first frame).
    pub a_out: f64,
    /// Time of B's first frame (the bridge's last frame).
    pub b_in: f64,
    pub spec: TargetSpec,
}

impl Session {
    pub fn new(a: VideoInfo, b: VideoInfo) -> Session {
        let a_out = a.last_frame_time();
        let spec = TargetSpec::from_clip(&a);
        Session { a, b, a_out, b_in: 0.0, spec }
    }
    pub fn mismatch(&self) -> Option<String> {
        let (a, b) = (&self.a, &self.b);
        let mut d = Vec::new();
        if (a.width, a.height) != (b.width, b.height) {
            d.push(format!("size {}×{} vs {}×{}", a.width, a.height, b.width, b.height));
        }
        if a.fps != b.fps {
            d.push(format!("frame rate {} vs {}", a.fps.pretty(), b.fps.pretty()));
        }
        if a.color.primaries != b.color.primaries {
            d.push(format!("colour {} vs {}", a.color.label(), b.color.label()));
        }
        if d.is_empty() { None } else { Some(d.join(", ")) }
    }
}

pub fn small_size(spec: &TargetSpec, w: u32) -> (u32, u32) {
    let h = ((w as f32 * spec.height as f32 / spec.width.max(1) as f32) / 2.0).round() as u32 * 2;
    (w, h.max(2))
}

pub struct Analysis {
    pub a_tail: Vec<RgbaImage>,
    pub b_head: Vec<RgbaImage>,
    pub a_sig: ClipSignals,
    pub b_sig: ClipSignals,
}

/// Grab the 16-frame bursts either side of the cut and measure them.
pub fn analyze(tools: &Tools, s: &Session, progress: ProgressFn) -> Result<Analysis, String> {
    let (sw, sh) = small_size(&s.spec, 320);
    progress(0.05, "Reading the last 16 frames of Clip A");
    let a_tail = tools.tail_burst(&s.a, s.a_out, 16, sw, sh)?;
    progress(0.2, "Reading the first 16 frames of Clip B");
    let b_head = tools.head_burst(&s.b, s.b_in, 16, sw, sh)?;
    progress(0.35, "Grabbing the exact cut frames");
    let a_out_frame = tools.frame_at(&s.a.path, s.a_out, s.spec.width, s.spec.height)?;
    let b_in_frame = tools.frame_at(&s.b.path, s.b_in, s.spec.width, s.spec.height)?;
    progress(0.5, "Measuring camera momentum and light anchors");
    let a_sig = sc_analyze::analyze(&a_tail, &a_out_frame);
    let b_sig = sc_analyze::analyze(&b_head, &b_in_frame);
    Ok(Analysis { a_tail, b_head, a_sig, b_sig })
}

pub fn direct(
    cfg: &Config,
    kind: DirectorKind,
    an: &Analysis,
    idea: Option<String>,
    notes: Option<String>,
    previous: Option<TransitionConcept>,
    progress: ProgressFn,
) -> Result<Vec<TransitionConcept>, String> {
    let brain = sc_ai::make_director(cfg, kind)?;
    let input = DirectorInput {
        a_tail: &an.a_tail,
        b_head: &an.b_head,
        a_signals: &an.a_sig,
        b_signals: &an.b_sig,
        user_direction: idea.filter(|i| !i.trim().is_empty()),
        refinement_notes: notes.filter(|n| !n.trim().is_empty()),
        previous,
    };
    brain.direct(&input, progress)
}

#[derive(Clone, Debug)]
pub struct GenSettings {
    pub provider: ProviderKind,
    pub style: Style,
    pub curve: SpeedCurve,
    pub prompt: String,
    pub duration: f32,
    pub seed: u64,
    pub color_match: bool,
    pub grain_match: bool,
    /// Motion blur at the speed peak, fraction of the frame width.
    pub motion_blur: f32,
}

impl Default for GenSettings {
    fn default() -> Self {
        GenSettings {
            provider: ProviderKind::OfflineFx,
            style: Style::WhipPan,
            curve: SpeedCurve::ExpoInCubicOut,
            prompt: String::new(),
            duration: 2.0,
            seed: 42,
            color_match: true,
            grain_match: true,
            motion_blur: 0.04,
        }
    }
}

/// A generated, polished bridge held in the cache as raw frames.
#[derive(Clone)]
pub struct Bridge {
    pub dir: PathBuf,
    pub n: usize,
    pub spec: TargetSpec,
    pub settings: GenSettings,
    pub provider_name: String,
    pub span: Span,
}

impl Bridge {
    pub fn frame_path(&self, i: usize) -> PathBuf {
        self.dir.join(format!("f{i:05}.rgba"))
    }
    pub fn frame(&self, i: usize) -> Result<RgbaImage, String> {
        let bytes = std::fs::read(self.frame_path(i)).map_err(|e| e.to_string())?;
        RgbaImage::from_raw(self.spec.width, self.spec.height, bytes).ok_or_else(|| "Damaged cached frame.".into())
    }
    fn write(&self, i: usize, f: &RgbaImage) -> Result<(), String> {
        std::fs::write(self.frame_path(i), f.as_raw()).map_err(|e| e.to_string())
    }
}

fn now_ms() -> u128 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0)
}

/// Where the bridge sits in each clip. The bridge is an overlap: during its `n` frames Clip A
/// keeps playing up to its out-point while Clip B is already playing from its in-point, so every
/// frame is moving footage and nothing is held still.
#[derive(Clone, Copy, Debug)]
pub struct Span {
    pub n: usize,
    /// Time of A's frame under bridge frame 0 (A runs a_start..=a_out during the bridge).
    pub a_start: f64,
    pub a_out: f64,
    /// B runs b_in..=b_end during the bridge.
    pub b_in: f64,
    pub b_end: f64,
}

pub fn span(s: &Session, duration: f32) -> Span {
    let fs = s.spec.fps.frame_secs();
    let mut n = ((duration as f64) * s.spec.fps.as_f64()).round().max(2.0) as usize;
    // Never ask for more frames than either clip has.
    let a_avail = ((s.a_out / fs).floor() as usize + 1).max(2);
    let b_avail = (((s.b.duration - s.b_in) / fs).floor() as usize).max(2);
    n = n.min(a_avail).min(b_avail);
    Span {
        n,
        a_start: (s.a_out - (n as f64 - 1.0) * fs).max(0.0),
        a_out: s.a_out,
        b_in: s.b_in,
        b_end: s.b_in + (n as f64 - 1.0) * fs,
    }
}

/// Generate the bridge: `duration × fps` frames. Frame 0 is exactly A's frame at `a_start` and the
/// last is exactly B's frame at `b_end`; both clips keep moving underneath at real speed.
pub fn generate(
    tools: &Tools,
    cfg: &Config,
    s: &Session,
    an: &Analysis,
    g: &GenSettings,
    progress: ProgressFn,
    cancel: &AtomicBool,
) -> Result<Bridge, String> {
    let sp = span(s, g.duration);
    let n = sp.n;
    let (w, h) = (s.spec.width, s.spec.height);
    let dir = cache_root().join(format!("bridge-{}", now_ms()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let provider = sc_ai::make_provider(cfg, g.provider)?;
    let bridge = Bridge { dir, n, spec: s.spec.clone(), settings: g.clone(), provider_name: provider.name(), span: sp };
    let params = sc_polish::FxParams::from_signals(g.style, &an.a_sig, &an.b_sig, g.seed);
    let blur_dir = params.dir;
    let check = |i: usize, what: &str| -> Result<(), String> {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        progress(0.1 + 0.85 * i as f32 / n as f32, &format!("{what} frame {}/{}", i + 1, n));
        Ok(())
    };
    let mut ra = tools.reader(&s.a.path, sp.a_start, n, w, h)?;
    let mut rb = tools.reader(&s.b.path, sp.b_in, n, w, h)?;
    if g.provider == ProviderKind::OfflineFx {
        // Both clips stream through the transition at real speed; the speed curve only shapes
        // how fast the transition itself happens. Frames go straight to the cache.
        let mut fa_cur = ra.next().ok_or("Couldn't read Clip A at the bridge.")?.0;
        let mut fb_cur = rb.next().ok_or("Couldn't read Clip B at the bridge.")?.0;
        let ctx = sc_polish::PolishCtx::new(&fa_cur, &fb_cur, &an.a_sig, &an.b_sig);
        let opts = sc_polish::PolishOptions {
            curve: g.curve,
            blur_dir,
            max_blur: if g.style.has_own_blur() { 0.0 } else { g.motion_blur },
            color_match: false,
            grain_match: g.grain_match,
            seed: g.seed,
        };
        for i in 0..n {
            check(i, "Rendering")?;
            if i > 0 {
                fa_cur = ra.next().map(|f| f.0).unwrap_or(fa_cur);
                fb_cur = rb.next().map(|f| f.0).unwrap_or(fb_cur);
            }
            let t = g.curve.apply(i as f32 / (n - 1) as f32);
            let f = sc_polish::render(g.style, &fa_cur, &fb_cur, t, &params);
            let f = if i == 0 || i == n - 1 { f } else { sc_polish::polish_frame(&f, i, n, &ctx, &opts) };
            bridge.write(i, &f)?;
        }
    } else {
        // AI: generate from A's first bridge frame to B's last, then hand real motion in and out.
        let a_first = tools.frame_at(&s.a.path, sp.a_start, w, h)?;
        let b_last = tools.frame_at(&s.b.path, sp.b_end, w, h)?;
        let req = BridgeRequest {
            a_out: &a_first,
            b_in: &b_last,
            frames: n,
            spec: &s.spec,
            prompt: &g.prompt,
            style: g.style,
            curve: g.curve,
            seed: g.seed,
            a_signals: &an.a_sig,
            b_signals: &an.b_sig,
        };
        let raw = match provider.generate(&req, &|f, m| progress(f * 0.75, m), cancel)? {
            BridgeOutput::Frames(f) => f,
            BridgeOutput::Video(p) => {
                progress(0.77, "Decoding the generated clip");
                tools.decode_all(&p, w, h)?
            }
        };
        if raw.len() < 2 {
            return Err("The generator returned fewer than 2 frames.".into());
        }
        progress(0.8, "Speed-ramping: real speed at the ends, fast through the middle");
        let fitted: Vec<RgbaImage> = raw.iter().map(|f| sc_polish::fit(f, w, h)).collect();
        let mut frames = sc_polish::ramp_retime(&fitted, n, g.curve);
        progress(0.85, "Motion blur, colour and grain matching");
        let opts = sc_polish::PolishOptions { curve: g.curve, blur_dir, max_blur: g.motion_blur, color_match: g.color_match, grain_match: g.grain_match, seed: g.seed };
        sc_polish::polish(&mut frames, &a_first, &b_last, &an.a_sig, &an.b_sig, &opts);
        // Motion handoff: the real clips keep playing into and out of the generated middle.
        let (mut la, mut lb) = (a_first.clone(), b_last.clone());
        for (i, f) in frames.iter().enumerate() {
            check(i, "Blending")?;
            la = ra.next().map(|x| x.0).unwrap_or(la);
            lb = rb.next().map(|x| x.0).unwrap_or(lb);
            let t = i as f32 / (n - 1) as f32;
            bridge.write(i, &sc_polish::handoff(f, &la, &lb, t, 0.28))?;
        }
    }
    progress(1.0, "Bridge ready");
    Ok(bridge)
}

pub struct Preview {
    pub frames: Vec<RgbaImage>,
    pub a_len: usize,
    pub bridge_len: usize,
    pub b_len: usize,
    pub fps: f64,
}

/// [2 s of A before the bridge] → [bridge] → [2 s of B after it], at preview size: exactly the
/// frames the edit will play, so the loop shows whether the cut is seamless.
pub fn preview(tools: &Tools, s: &Session, bridge: &Bridge, width: u32) -> Result<Preview, String> {
    let (pw, ph) = small_size(&s.spec, width);
    let fps = s.spec.fps.as_f64();
    let pfps = fps.min(30.0);
    let resample = if fps > 30.5 { Some(Rational::new(30, 1)) } else { None };
    let fs = s.spec.fps.frame_secs();
    let sp = bridge.span;
    let a_from = (sp.a_start - 2.0).max(0.0);
    let a = if sp.a_start - a_from > fs * 0.5 {
        tools.frames(&s.a.path, a_from, Some(sp.a_start - a_from - fs * 0.5), None, pw, ph, resample)?
    } else {
        vec![]
    };
    let b = tools.frames(&s.b.path, sp.b_end + fs, Some(2.0), None, pw, ph, resample)?;
    let step = (fps / pfps).max(1.0);
    let mut mid = Vec::new();
    let mut k = 0.0;
    while (k as usize) < bridge.n {
        let f = bridge.frame(k as usize)?;
        mid.push(image::imageops::resize(&f, pw, ph, image::imageops::FilterType::Triangle));
        k += step;
    }
    let (a_len, bridge_len, b_len) = (a.len(), mid.len(), b.len());
    let mut frames = a;
    frames.extend(mid);
    frames.extend(b);
    Ok(Preview { frames, a_len, bridge_len, b_len, fps: pfps })
}

#[derive(Clone, Debug)]
pub struct ExportOptions {
    pub format: ExportFormat,
    pub handles: usize,
    pub audio: bool,
    /// Folder to save into (created if missing).
    pub folder: PathBuf,
    /// Exact output path (CLI `--out`); otherwise a name is made up in `folder`.
    pub out: Option<PathBuf>,
}

/// How to lay the bridge in an editor.
pub fn placement(n: usize, handles: usize) -> String {
    let mut t = format!(
        "Overlap the clips by {n} frames on Track 1: Clip A ends at its out-point, Clip B starts at its in-point, and B's first {n} frames sit under A's last {n}. Put the bridge on Track 2 exactly over that overlap; it starts on A's real frame and ends on B's, and both keep playing through it."
    );
    if handles > 0 {
        t.push_str(&format!(" The file starts {handles} frames early and ends {handles} frames late (alignment handles that match the clips exactly), so line up its first {handles} frames with A."));
    }
    t
}

fn safe_stem(p: &Path) -> String {
    p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default().chars().map(|c| if c.is_alphanumeric() || c == '-' { c } else { '_' }).take(24).collect()
}

/// Write the NLE-ready bridge (plus optional handles, audio and a sidecar with how it was made).
pub fn export(tools: &Tools, s: &Session, bridge: &Bridge, o: &ExportOptions, progress: ProgressFn, cancel: &AtomicBool) -> Result<Vec<PathBuf>, String> {
    let fmt = o.format;
    let out = match &o.out {
        Some(p) => p.clone(),
        None => {
            let name = format!("SeamCraft_{}_to_{}_{}", safe_stem(&s.a.path), safe_stem(&s.b.path), now_ms() % 1_000_000);
            let p = o.folder.join(name);
            if fmt.ext().is_empty() { p } else { p.with_extension(fmt.ext()) }
        }
    };
    let spec = &bridge.spec;
    let (w, h) = (spec.width, spec.height);
    let fs = spec.fps.frame_secs();
    let hcount = o.handles;
    progress(0.02, "Reading alignment handles");
    let sp = bridge.span;
    let a_handles = if hcount > 0 {
        let start = sp.a_start - hcount as f64 * fs;
        let mut f = tools.frames(&s.a.path, start.max(0.0), Some(hcount as f64 * fs - fs * 0.5), Some(hcount), w, h, None)?;
        f.truncate(hcount);
        f
    } else {
        vec![]
    };
    let b_handles = if hcount > 0 { tools.frames(&s.b.path, sp.b_end + fs, None, Some(hcount), w, h, None)? } else { vec![] };
    let mut sink = tools.open_sink(&out, fmt, spec)?;
    let total = a_handles.len() + bridge.n + b_handles.len();
    let mut done = 0;
    let tick = |done: usize| progress(0.05 + 0.85 * done as f32 / total.max(1) as f32, &format!("Encoding frame {done}/{total}"));
    for f in &a_handles {
        sink.push(f)?;
        done += 1;
        tick(done);
    }
    for i in 0..bridge.n {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        sink.push(&bridge.frame(i)?)?;
        done += 1;
        tick(done);
    }
    for f in &b_handles {
        sink.push(f)?;
        done += 1;
        tick(done);
    }
    sink.finish()?;
    let mut written = vec![out.clone()];
    if o.audio {
        progress(0.93, "Crossfading the audio");
        let wav = PathBuf::from(format!("{}_audio.wav", out.with_extension("").to_string_lossy()));
        tools.audio_bridge(&s.a, sp.a_start, &s.b, sp.b_in, bridge.n, a_handles.len(), spec.fps, &wav)?;
        written.push(wav);
    }
    let side = PathBuf::from(format!("{}.seamcraft.json", out.with_extension("").to_string_lossy()));
    let g = &bridge.settings;
    let meta = serde_json::json!({
        "app": "SeamCraft",
        "clip_a": s.a.path, "a_out_seconds": s.a_out, "a_out_timecode": timecode(s.a_out, s.a.fps),
        "clip_b": s.b.path, "b_in_seconds": s.b_in, "b_in_timecode": timecode(s.b_in, s.b.fps),
        "frames": bridge.n, "handles_each_side": a_handles.len(), "fps": spec.fps.to_string(),
        "size": [spec.width, spec.height], "color": spec.color.label(), "format": fmt.label(),
        "generator": bridge.provider_name, "archetype": g.style.slug(), "speed_curve": g.curve.slug(),
        "prompt": g.prompt, "seed": g.seed,
        "bridge_covers_a": [timecode(sp.a_start, s.a.fps), timecode(sp.a_out, s.a.fps)],
        "a_start_seconds": sp.a_start, "b_end_seconds": sp.b_end,
        "bridge_covers_b": [timecode(sp.b_in, s.b.fps), timecode(sp.b_end, s.b.fps)],
        "placement": placement(bridge.n, a_handles.len()),
    });
    std::fs::write(&side, serde_json::to_string_pretty(&meta).unwrap_or_default()).map_err(|e| e.to_string())?;
    written.push(side);
    progress(1.0, "Exported");
    Ok(written)
}
