//! Director Brain (built-in playbook + vision models) and the bridge generators
//! (offline FX, air-gapped local Wan FLF2V, and direct cloud start+end-frame APIs).

use base64::Engine as _;
use image::RgbaImage;
use sc_core::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

mod playbook;
pub mod wan_setup;
pub use playbook::{BuiltinDirector, PLAYBOOK};

// ---------------------------------------------------------------------------------------------
// Helpers

pub fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub fn encode_jpeg(img: &RgbaImage, max_w: u32) -> Vec<u8> {
    let img = if img.width() > max_w {
        let h = (img.height() as f32 * max_w as f32 / img.width() as f32).round() as u32;
        image::imageops::resize(img, max_w, h.max(1), image::imageops::FilterType::Triangle)
    } else {
        img.clone()
    };
    let rgb = image::DynamicImage::ImageRgba8(img).to_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = rgb.write_to(&mut out, image::ImageFormat::Jpeg);
    out.into_inner()
}

pub fn encode_png(img: &RgbaImage) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    let _ = img.write_to(&mut out, image::ImageFormat::Png);
    out.into_inner()
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(20)).timeout(Duration::from_secs(300)).build()
}

fn http_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, resp) => {
            let body = resp.into_string().unwrap_or_default();
            let body: String = body.chars().take(400).collect();
            match code {
                401 | 403 => format!("The service refused the API key ({code}). Check it in Settings. {body}"),
                429 => format!("The service says too many requests or no credit left (429). {body}"),
                _ => format!("The service answered {code}: {body}"),
            }
        }
        ureq::Error::Transport(t) => format!("Couldn't reach the service: {t}"),
    }
}

fn download(url: &str, headers: &[(&str, String)], out: &Path) -> Result<(), String> {
    let mut req = agent().get(url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    let resp = req.call().map_err(http_err)?;
    let mut f = std::fs::File::create(out).map_err(|e| e.to_string())?;
    std::io::copy(&mut resp.into_reader(), &mut f).map_err(|e| e.to_string())?;
    Ok(())
}

/// Pull the first JSON object or array out of a model's reply (it may wrap it in prose/fences).
pub fn extract_json(text: &str) -> Option<Value> {
    if let Ok(v) = serde_json::from_str::<Value>(text.trim()) {
        return Some(v);
    }
    for (open, close) in [('{', '}'), ('[', ']')] {
        if let (Some(s), Some(e)) = (text.find(open), text.rfind(close)) {
            if e > s {
                if let Ok(v) = serde_json::from_str::<Value>(&text[s..=e]) {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn job_dir(tag: &str) -> PathBuf {
    let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let d = cache_root().join(format!("{tag}-{ms}"));
    let _ = std::fs::create_dir_all(&d);
    d
}

/// Poll `check` every few seconds until it returns Some, honouring cancel and a deadline.
fn poll<T>(
    progress: ProgressFn,
    cancel: &AtomicBool,
    what: &str,
    limit: Duration,
    mut check: impl FnMut() -> Result<Option<T>, String>,
) -> Result<T, String> {
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Cancelled.".into());
        }
        if let Some(v) = check()? {
            return Ok(v);
        }
        let el = start.elapsed();
        if el > limit {
            return Err(format!("{what} took longer than {} minutes.", limit.as_secs() / 60));
        }
        // An honest "waiting" bar: approaches 90% over the typical wait.
        let f = 0.15 + 0.75 * (1.0 - (-el.as_secs_f32() / 120.0).exp());
        progress(f, &format!("{what}… {}s", el.as_secs()));
        for _ in 0..20 {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Director Brain: vision models

pub struct VisionDirector {
    pub kind: DirectorKind,
    pub endpoint: Endpoint,
    pub key: String,
}

impl VisionDirector {
    pub fn from_config(cfg: &Config, kind: DirectorKind) -> Result<VisionDirector, String> {
        let endpoint = cfg.director_endpoint(kind).cloned().ok_or("Pick a vision model in Settings.")?;
        let key = kind.secret_name().and_then(Secrets::get).unwrap_or_default();
        let local = endpoint.base_url.contains("127.0.0.1") || endpoint.base_url.contains("localhost");
        if key.is_empty() && !local {
            return Err(format!("Add your {} API key in Settings (or use the built-in director).", kind.label()));
        }
        Ok(VisionDirector { kind, endpoint, key })
    }

    fn user_text(input: &DirectorInput) -> String {
        let sig = |s: &ClipSignals| {
            format!(
                "camera {}; content motion per frame x={:+.4} y={:+.4} zoom={:.4}; brightest region at ({:.2},{:.2}) value {:.2}; darkest at ({:.2},{:.2}) value {:.2}; mean luma {:.2}, contrast {:.2}, saturation {:.2}, warmth {:+.2}; centre dark: {}; bright sky on top: {}; horizon row: {}; palette: {}",
                s.camera, s.motion_x, s.motion_y, s.zoom, s.bright_anchor.0, s.bright_anchor.1, s.bright_anchor.2,
                s.dark_anchor.0, s.dark_anchor.1, s.dark_anchor.2, s.mean_luma, s.contrast, s.saturation, s.warmth,
                s.center_dark, s.sky_top, s.horizon.map(|h| format!("{h:.2}")).unwrap_or("none".into()), s.palette.join(", ")
            )
        };
        let mut t = format!(
            "The contact sheet shows 4 frames from the END of Clip A (top row, blue strip; the last one is A_out, the locked first frame) and 4 frames from the START of Clip B (bottom row, teal strip; the first one is B_in, the locked last frame).\n\nMeasured Clip A tail: {}\nMeasured Clip B head: {}\n",
            sig(input.a_signals),
            sig(input.b_signals)
        );
        match &input.user_direction {
            Some(idea) if !idea.trim().is_empty() => t.push_str(&format!(
                "\nGUIDED MODE. The editor's own idea, which you MUST follow: \"{}\"\nGround it in what is actually visible in A_out and B_in, keep A's camera momentum, and return 1-3 variations (one subtle/realistic, one stylised/dynamic, optionally one bold).\n",
                idea.trim()
            )),
            _ => t.push_str("\nAUTO-DIRECTOR MODE. Propose the 3 best physically motivated transitions from the playbook for these two shots.\n"),
        }
        if let (Some(notes), Some(prev)) = (&input.refinement_notes, &input.previous) {
            t.push_str(&format!(
                "\nREFINEMENT. Revise this option: {}\nThe editor's tweak: \"{}\". Return 1-2 revised options.\n",
                serde_json::to_string(prev).unwrap_or_default(),
                notes.trim()
            ));
        }
        t.push_str("\nReply with JSON only: {\"options\":[{\"archetype\":\"portal_zoom_morph|shape_match_morph|whip_pan_momentum|sky_luma_reveal|passing_object_wipe|light_leak|glitch|dissolve\",\"title\":\"short name\",\"variation\":\"Subtle / realistic|Stylised / dynamic|Bold\",\"rationale\":\"why it works for THESE frames\",\"cinematography_prompt\":\"the exact first-last-frame video prompt\",\"speed_curve\":\"ease_in_expo_out_cubic|ease_in_out_cubic|snap|linear\",\"recommended_duration_secs\":2.0,\"camera_tags\":[\"...\"]}]}");
        t
    }

    fn ask(&self, system: &str, text: &str, sheet_jpeg: &[u8]) -> Result<String, String> {
        let img = b64(sheet_jpeg);
        let base = self.endpoint.base_url.trim_end_matches('/');
        match self.kind {
            DirectorKind::OpenAi => {
                let body = json!({
                    "model": self.endpoint.model,
                    "temperature": 0.7,
                    "messages": [
                        {"role": "system", "content": system},
                        {"role": "user", "content": [
                            {"type": "text", "text": text},
                            {"type": "image_url", "image_url": {"url": format!("data:image/jpeg;base64,{img}")}}
                        ]}
                    ]
                });
                let mut req = agent().post(&format!("{base}/chat/completions"));
                if !self.key.is_empty() {
                    req = req.set("Authorization", &format!("Bearer {}", self.key));
                }
                let v: Value = req.send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                v["choices"][0]["message"]["content"].as_str().map(String::from).ok_or_else(|| format!("Unexpected reply: {v}"))
            }
            DirectorKind::Anthropic => {
                let body = json!({
                    "model": self.endpoint.model,
                    "max_tokens": 2000,
                    "system": system,
                    "messages": [{"role": "user", "content": [
                        {"type": "image", "source": {"type": "base64", "media_type": "image/jpeg", "data": img}},
                        {"type": "text", "text": text}
                    ]}]
                });
                let v: Value = agent()
                    .post(&format!("{base}/messages"))
                    .set("x-api-key", &self.key)
                    .set("anthropic-version", "2023-06-01")
                    .send_json(body)
                    .map_err(http_err)?
                    .into_json()
                    .map_err(|e| e.to_string())?;
                let parts = v["content"].as_array().cloned().unwrap_or_default();
                let text: String = parts.iter().filter_map(|p| p["text"].as_str()).collect::<Vec<_>>().join("\n");
                if text.is_empty() { Err(format!("Unexpected reply: {v}")) } else { Ok(text) }
            }
            DirectorKind::Gemini => {
                let body = json!({
                    "systemInstruction": {"parts": [{"text": system}]},
                    "contents": [{"role": "user", "parts": [
                        {"inline_data": {"mime_type": "image/jpeg", "data": img}},
                        {"text": text}
                    ]}],
                    "generationConfig": {"responseMimeType": "application/json", "temperature": 0.7}
                });
                let v: Value = agent()
                    .post(&format!("{base}/models/{}:generateContent", self.endpoint.model))
                    .set("x-goog-api-key", &self.key)
                    .send_json(body)
                    .map_err(http_err)?
                    .into_json()
                    .map_err(|e| e.to_string())?;
                v["candidates"][0]["content"]["parts"][0]["text"].as_str().map(String::from).ok_or_else(|| format!("Unexpected reply: {v}"))
            }
            DirectorKind::Builtin => Err("not a vision model".into()),
        }
    }
}

/// Turn a model's JSON into concepts (tolerant of small schema slips).
pub fn parse_concepts(v: &Value) -> Vec<TransitionConcept> {
    let list = v["options"].as_array().or_else(|| v.as_array()).cloned().unwrap_or_default();
    list.iter()
        .filter_map(|o| {
            let s = |k: &str| o[k].as_str().unwrap_or("").trim().to_string();
            let prompt = [s("cinematography_prompt"), s("prompt")].into_iter().find(|p| !p.is_empty())?;
            let arche = Style::from_slug(&s("archetype")).unwrap_or(Style::ShapeMorph);
            Some(TransitionConcept {
                archetype: arche,
                title: if s("title").is_empty() { arche.label().to_string() } else { s("title") },
                why: [s("rationale"), s("why")].into_iter().find(|p| !p.is_empty()).unwrap_or_default(),
                prompt,
                speed_curve: SpeedCurve::from_slug(&s("speed_curve")),
                camera_tags: o["camera_tags"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
                score: 0.0,
                recommended_duration_secs: o["recommended_duration_secs"].as_f64().unwrap_or(2.0).clamp(1.5, 3.5) as f32,
                variation: s("variation"),
            })
        })
        .take(3)
        .collect()
}

impl DirectorBrain for VisionDirector {
    fn name(&self) -> String {
        format!("{} ({})", self.kind.label(), self.endpoint.model)
    }
    fn direct(&self, input: &DirectorInput, progress: ProgressFn) -> Result<Vec<TransitionConcept>, String> {
        progress(0.2, "Building the contact sheet");
        let sheet = sc_analyze::contact_sheet(input.a_tail, input.b_head, 320);
        let jpeg = encode_jpeg(&sheet, 1400);
        progress(0.4, "Asking the vision model");
        let reply = self.ask(PLAYBOOK, &Self::user_text(input), &jpeg)?;
        progress(0.9, "Reading its ideas");
        let v = extract_json(&reply).ok_or_else(|| format!("The model didn't return JSON: {}", reply.chars().take(300).collect::<String>()))?;
        let c = parse_concepts(&v);
        if c.is_empty() {
            return Err("The model returned no usable options.".into());
        }
        Ok(c)
    }
}

pub fn make_director(cfg: &Config, kind: DirectorKind) -> Result<Box<dyn DirectorBrain>, String> {
    match kind {
        DirectorKind::Builtin => Ok(Box::new(BuiltinDirector)),
        k => Ok(Box::new(VisionDirector::from_config(cfg, k)?)),
    }
}

// ---------------------------------------------------------------------------------------------
// Bridge generators

fn negative_prompt() -> &'static str {
    "jitter, flicker, warping faces, extra limbs, text, watermark, low quality, blurry first frame, blurry last frame, sudden cut, frozen frames"
}

fn full_prompt(req: &BridgeRequest) -> String {
    format!(
        "{} Start exactly on the first frame and land exactly on the last frame. Continuous camera motion, consistent lighting, no jitter.",
        req.prompt.trim()
    )
}

/// The built-in procedural transitions as a provider (for tests and the trait's sake; the
/// pipeline streams FX frames straight to disk instead).
pub struct FxProvider;

impl VideoGenProvider for FxProvider {
    fn name(&self) -> String {
        "Offline FX".into()
    }
    fn supports_end_frame(&self) -> bool {
        true
    }
    fn generate(&self, req: &BridgeRequest, _p: ProgressFn, _c: &AtomicBool) -> Result<BridgeOutput, String> {
        let params = sc_polish::FxParams::from_signals(req.style, req.a_signals, req.b_signals, req.seed);
        let mut out = Vec::with_capacity(req.frames);
        sc_polish::render_bridge(req.style, req.a_out, req.b_in, req.frames, req.curve, &params, |_, f| {
            out.push(f);
            Ok(())
        })?;
        Ok(BridgeOutput::Frames(out))
    }
}

/// Air-gapped Wan 2.1/2.2 FLF2V through stable-diffusion.cpp. Weights are read only from the
/// local paths in Settings, the engine runs with no network access needed, and it is started
/// per bridge, so its weights leave memory (RAM and GPU) as soon as the bridge is done.
pub struct LocalWanProvider {
    pub cfg: LocalWan,
}

const WAN_SCRIPT: &str = include_str!("../../../assets/wan21_flf2v.dgl");

/// How the installed stable-diffusion.cpp takes a job.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EngineStyle {
    /// Current `sd-cli`: a DGL recipe script (`-M dgl --script job.dgl`).
    Script,
    /// Older `sd` builds: command-line flags (`-M vid_gen --init-img ... --end-img ...`).
    Flags,
}

/// Work out which style an engine wants from its name and its `--help` text.
pub fn engine_style(engine: &str) -> EngineStyle {
    let name = Path::new(engine).file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
    if name.starts_with("sd-cli") {
        return EngineStyle::Script;
    }
    let help = std::process::Command::new(engine)
        .arg("--help")
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
        .unwrap_or_default();
    if help.contains("dgl") { EngineStyle::Script } else { EngineStyle::Flags }
}

fn dgl_string(s: &str) -> String {
    s.replace('\\', "/").replace('"', "'").replace(['\n', '\r'], " ")
}

impl LocalWanProvider {
    /// The job recipe for script-style engines, with every placeholder filled.
    pub fn script_text(&self, start: &Path, end: &Path, out: &Path, prompt: &str, seed: u64, spec: &TargetSpec) -> String {
        let c = self.cfg.resolved();
        let (w, h) = self.gen_size(spec);
        let p = |x: &Path| dgl_string(&x.to_string_lossy());
        WAN_SCRIPT
            .replace("{{MODEL}}", &dgl_string(&c.diffusion_model))
            .replace("{{TEXT}}", &dgl_string(&c.text_encoder))
            .replace("{{VAE}}", &dgl_string(&c.vae))
            .replace("{{VISION}}", &dgl_string(&c.clip_vision))
            .replace("{{FIRST}}", &p(start))
            .replace("{{LAST}}", &p(end))
            .replace("{{OUTPUT}}", &p(out))
            .replace("{{PROMPT}}", &dgl_string(prompt))
            .replace("{{NEGATIVE}}", &dgl_string(negative_prompt()))
            .replace("{{SEED}}", &(seed % 2_147_483_647).to_string())
            .replace("{{WIDTH}}", &w.to_string())
            .replace("{{HEIGHT}}", &h.to_string())
            .replace("{{FRAMES}}", &wan_frame_count(c.frames).to_string())
            .replace("{{STEPS}}", &c.steps.to_string())
            .replace("{{CFG}}", &format!("{:.2}", c.cfg_scale))
            .replace("{{FLOW_SHIFT}}", &format!("{:.2}", c.flow_shift))
            // Weights stay in system RAM and layers move to the GPU as needed.
            .replace("{{PARAMS_BACKEND}}", "cpu")
    }

    /// Native generation size closest to the target's aspect.
    pub fn gen_size(&self, spec: &TargetSpec) -> (u32, u32) {
        let (w, h) = (self.cfg.width.max(16), self.cfg.height.max(16));
        let (long, short) = (w.max(h), w.min(h));
        if spec.width >= spec.height { (long, short) } else { (short, long) }
    }
    pub fn command_args(&self, start: &Path, end: &Path, out: &Path, prompt: &str, seed: u64, spec: &TargetSpec) -> Vec<String> {
        let c = &self.cfg.resolved();
        let (w, h) = self.gen_size(spec);
        let mut a: Vec<String> = vec![
            "-M".into(), "vid_gen".into(),
            "--diffusion-model".into(), c.diffusion_model.clone(),
            "--t5xxl".into(), c.text_encoder.clone(),
            "--clip_vision".into(), c.clip_vision.clone(),
            "--vae".into(), c.vae.clone(),
            "--init-img".into(), start.to_string_lossy().into(),
            "--end-img".into(), end.to_string_lossy().into(),
            "-p".into(), prompt.to_string(),
            "-n".into(), negative_prompt().into(),
            "-W".into(), w.to_string(), "-H".into(), h.to_string(),
            "--video-frames".into(), wan_frame_count(c.frames).to_string(),
            "--steps".into(), c.steps.to_string(),
            "--cfg-scale".into(), format!("{}", c.cfg_scale),
            "--flow-shift".into(), format!("{}", c.flow_shift),
            "--sampling-method".into(), "euler".into(),
            "--seed".into(), (seed % 2_147_483_647).to_string(),
            "--diffusion-fa".into(),
            "-o".into(), out.to_string_lossy().into(),
        ];
        if c.vae_tiling {
            a.push("--vae-tiling".into());
        }
        if c.offload_to_cpu {
            a.push("--offload-to-cpu".into());
        }
        a.extend(c.extra_args.split_whitespace().map(String::from));
        a
    }
}

impl VideoGenProvider for LocalWanProvider {
    fn name(&self) -> String {
        "Local Wan FLF2V (air-gapped)".into()
    }
    fn supports_end_frame(&self) -> bool {
        true
    }
    fn generate(&self, req: &BridgeRequest, progress: ProgressFn, cancel: &AtomicBool) -> Result<BridgeOutput, String> {
        self.cfg.check()?;
        let dir = job_dir("wan");
        let (w, h) = self.gen_size(req.spec);
        let start = dir.join("start.png");
        let end = dir.join("end.png");
        sc_polish::fit(req.a_out, w, h).save(&start).map_err(|e| e.to_string())?;
        sc_polish::fit(req.b_in, w, h).save(&end).map_err(|e| e.to_string())?;
        let out = dir.join("bridge.avi");
        // Generate the same span of time as the bridge (Wan runs at 16 fps), so its motion plays
        // at real speed once resampled to the clip's frame rate.
        let secs = req.frames as f64 * req.spec.fps.frame_secs();
        let frames = wan_frame_count(((secs * 16.0).round() as u32).max(17));
        let job_cfg = LocalWanProvider { cfg: LocalWan { frames, ..self.cfg.clone() } };
        let engine = self.cfg.resolved().engine_path;
        let args = match engine_style(&engine) {
            EngineStyle::Script => {
                let job = dir.join("job.dgl");
                std::fs::write(&job, job_cfg.script_text(&start, &end, &out, &full_prompt(req), req.seed, req.spec)).map_err(|e| e.to_string())?;
                let mut a = vec!["-M".to_string(), "dgl".into(), "--script".into(), job.to_string_lossy().to_string()];
                a.extend(self.cfg.extra_args.split_whitespace().map(String::from));
                a
            }
            EngineStyle::Flags => job_cfg.command_args(&start, &end, &out, &full_prompt(req), req.seed, req.spec),
        };
        progress(0.05, "Loading Wan weights from disk (local, offline)");
        let mut cmd = std::process::Command::new(engine.trim());
        cmd.args(&args)
            .current_dir(&dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            // Belt and braces: no proxies, no model hubs.
            .env("HF_HUB_OFFLINE", "1")
            .env_remove("HTTP_PROXY")
            .env_remove("HTTPS_PROXY");
        let mut child = cmd.spawn().map_err(|e| format!("Couldn't start the local engine: {e}"))?;
        // Read the engine's log for step progress ("|=====>   | 7/20").
        let stderr = child.stderr.take();
        let stdout = child.stdout.take();
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        for stream in [stderr.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), stdout.map(|s| Box::new(s) as Box<dyn std::io::Read + Send>)].into_iter().flatten() {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                let mut s = stream;
                while let Ok(n) = s.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let _ = tx.send(String::from_utf8_lossy(&buf[..n]).to_string());
                }
            });
        }
        drop(tx);
        let mut log = String::new();
        let started = Instant::now();
        loop {
            if cancel.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                return Err("Cancelled; the local engine was stopped and its memory freed.".into());
            }
            while let Ok(chunk) = rx.try_recv() {
                log.push_str(&chunk);
                if log.len() > 64_000 {
                    log.drain(..32_000);
                }
                if let Some((done, total)) = last_step(&log) {
                    progress(0.1 + 0.8 * done as f32 / total.max(1) as f32, &format!("Generating locally: step {done}/{total}"));
                }
            }
            if let Some(st) = child.try_wait().map_err(|e| e.to_string())? {
                if !st.success() {
                    let tail: String = log.lines().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
                    return Err(format!("The local engine stopped with an error:\n{tail}"));
                }
                break;
            }
            if started.elapsed() > Duration::from_secs(3 * 3600) {
                let _ = child.kill();
                return Err("Local generation took more than 3 hours and was stopped.".into());
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        // The engine process has exited: its weights are gone from RAM and VRAM.
        let video = [out.clone(), dir.join("bridge.mp4"), dir.join("bridge.webm")].into_iter().find(|p| p.is_file());
        if let Some(v) = video {
            return Ok(BridgeOutput::Video(v));
        }
        // Some builds write numbered PNG frames instead.
        let mut pngs: Vec<PathBuf> = std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map(|x| x == "png").unwrap_or(false) && !p.ends_with("start.png") && !p.ends_with("end.png"))
            .collect();
        pngs.sort();
        if pngs.is_empty() {
            return Err("The local engine finished but wrote no video.".into());
        }
        let frames = pngs.iter().filter_map(|p| image::open(p).ok().map(|i| i.to_rgba8())).collect();
        Ok(BridgeOutput::Frames(frames))
    }
}

fn last_step(log: &str) -> Option<(u32, u32)> {
    let mut found = None;
    for part in log.split(|c: char| c.is_whitespace() || c == '|') {
        if let Some((a, b)) = part.split_once('/') {
            if let (Ok(a), Ok(b)) = (a.parse::<u32>(), b.trim_end_matches(|c: char| !c.is_ascii_digit()).parse::<u32>()) {
                if b > 0 && a <= b && b < 10_000 {
                    found = Some((a, b));
                }
            }
        }
    }
    found
}

/// Direct cloud APIs that take a first and last frame.
pub struct CloudProvider {
    pub kind: ProviderKind,
    pub endpoint: Endpoint,
    pub key: String,
}

impl CloudProvider {
    pub fn from_config(cfg: &Config, kind: ProviderKind) -> Result<CloudProvider, String> {
        let endpoint = cfg.provider_endpoint(kind).cloned().ok_or("Not a cloud provider.")?;
        if endpoint.base_url.trim().is_empty() {
            return Err(format!("Set the {} address in Settings.", kind.label()));
        }
        let key = kind.secret_name().and_then(Secrets::get).unwrap_or_default();
        if key.is_empty() {
            return Err(format!("Paste your {} API key in Settings.", kind.label()));
        }
        Ok(CloudProvider { kind, endpoint, key })
    }

    fn kling_jwt(&self) -> Result<String, String> {
        use hmac::{Hmac, Mac};
        let (ak, sk) = self.key.split_once(':').ok_or("Kling needs \"ACCESS_KEY:SECRET_KEY\" as its key.")?;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let enc = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
        let head = enc(&json!({"alg": "HS256", "typ": "JWT"}));
        let body = enc(&json!({"iss": ak.trim(), "exp": now + 1800, "nbf": now.saturating_sub(5)}));
        let mut mac = Hmac::<sha2::Sha256>::new_from_slice(sk.trim().as_bytes()).map_err(|e| e.to_string())?;
        mac.update(format!("{head}.{body}").as_bytes());
        let sig = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
        Ok(format!("{head}.{body}.{sig}"))
    }
}

fn data_uri_png(img: &RgbaImage) -> String {
    format!("data:image/png;base64,{}", b64(&encode_png(img)))
}

impl VideoGenProvider for CloudProvider {
    fn name(&self) -> String {
        self.kind.label().into()
    }
    fn supports_end_frame(&self) -> bool {
        true
    }
    fn generate(&self, req: &BridgeRequest, progress: ProgressFn, cancel: &AtomicBool) -> Result<BridgeOutput, String> {
        let base = self.endpoint.base_url.trim_end_matches('/').to_string();
        let model = self.endpoint.model.clone();
        let prompt = full_prompt(req);
        let dir = job_dir(self.kind.slug());
        let out = dir.join("bridge.mp4");
        // Send frames no bigger than 1280 on the long side.
        let small = |img: &RgbaImage| {
            let s = (1280.0 / img.width().max(img.height()) as f32).min(1.0);
            let (w, h) = (((img.width() as f32 * s) as u32 / 2 * 2).max(2), ((img.height() as f32 * s) as u32 / 2 * 2).max(2));
            sc_polish::fit(img, w, h)
        };
        let (a, b) = (small(req.a_out), small(req.b_in));
        let landscape = req.spec.width >= req.spec.height;
        progress(0.05, "Uploading the boundary frames");
        let limit = Duration::from_secs(20 * 60);
        match self.kind {
            ProviderKind::Kling => {
                let body = json!({
                    "model_name": model, "mode": "pro", "duration": "5", "cfg_scale": 0.5,
                    "image": b64(&encode_png(&a)), "image_tail": b64(&encode_png(&b)),
                    "prompt": prompt, "negative_prompt": negative_prompt(),
                });
                let auth = format!("Bearer {}", self.kling_jwt()?);
                let v: Value = agent().post(&format!("{base}/v1/videos/image2video")).set("Authorization", &auth).send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                let id = v["data"]["task_id"].as_str().ok_or_else(|| format!("Kling didn't start a job: {v}"))?.to_string();
                let url = poll(progress, cancel, "Kling is generating", limit, || {
                    let auth = format!("Bearer {}", self.kling_jwt()?);
                    let s: Value = agent().get(&format!("{base}/v1/videos/image2video/{id}")).set("Authorization", &auth).call().map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                    match s["data"]["task_status"].as_str().unwrap_or("") {
                        "succeed" => Ok(s["data"]["task_result"]["videos"][0]["url"].as_str().map(String::from)),
                        "failed" => Err(format!("Kling failed: {}", s["data"]["task_status_msg"])),
                        _ => Ok(None),
                    }
                })?;
                download(&url, &[], &out)?;
            }
            ProviderKind::Luma => {
                let body = json!({
                    "prompt": prompt, "model": model, "aspect_ratio": if landscape { "16:9" } else { "9:16" },
                    "keyframes": {"frame0": {"type": "image", "url": data_uri_png(&a)}, "frame1": {"type": "image", "url": data_uri_png(&b)}}
                });
                let auth = format!("Bearer {}", self.key);
                let v: Value = agent().post(&format!("{base}/generations")).set("Authorization", &auth).send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                let id = v["id"].as_str().ok_or_else(|| format!("Luma didn't start a job: {v}"))?.to_string();
                let url = poll(progress, cancel, "Luma is generating", limit, || {
                    let s: Value = agent().get(&format!("{base}/generations/{id}")).set("Authorization", &auth).call().map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                    match s["state"].as_str().unwrap_or("") {
                        "completed" => Ok(s["assets"]["video"].as_str().map(String::from)),
                        "failed" => Err(format!("Luma failed: {}", s["failure_reason"])),
                        _ => Ok(None),
                    }
                })?;
                download(&url, &[], &out)?;
            }
            ProviderKind::Runway => {
                let body = json!({
                    "model": model, "promptText": prompt.chars().take(1000).collect::<String>(), "duration": 5,
                    "ratio": if landscape { "1280:720" } else { "720:1280" },
                    "promptImage": [{"uri": data_uri_png(&a), "position": "first"}, {"uri": data_uri_png(&b), "position": "last"}]
                });
                let auth = format!("Bearer {}", self.key);
                let v: Value = agent().post(&format!("{base}/image_to_video")).set("Authorization", &auth).set("X-Runway-Version", "2024-11-06").send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                let id = v["id"].as_str().ok_or_else(|| format!("Runway didn't start a job: {v}"))?.to_string();
                let url = poll(progress, cancel, "Runway is generating", limit, || {
                    let s: Value = agent().get(&format!("{base}/tasks/{id}")).set("Authorization", &auth).set("X-Runway-Version", "2024-11-06").call().map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                    match s["status"].as_str().unwrap_or("") {
                        "SUCCEEDED" => Ok(s["output"][0].as_str().map(String::from)),
                        "FAILED" | "CANCELLED" => Err(format!("Runway failed: {}", s["failure"])),
                        _ => Ok(None),
                    }
                })?;
                download(&url, &[], &out)?;
            }
            ProviderKind::Veo => {
                let img = |i: &RgbaImage| json!({"bytesBase64Encoded": b64(&encode_png(i)), "mimeType": "image/png"});
                let body = json!({
                    "instances": [{"prompt": prompt, "image": img(&a), "lastFrame": img(&b)}],
                    "parameters": {"aspectRatio": if landscape { "16:9" } else { "9:16" }, "negativePrompt": negative_prompt()}
                });
                let v: Value = agent().post(&format!("{base}/models/{model}:predictLongRunning")).set("x-goog-api-key", &self.key).send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                let name = v["name"].as_str().ok_or_else(|| format!("Veo didn't start a job: {v}"))?.to_string();
                let url = poll(progress, cancel, "Veo is generating", limit, || {
                    let s: Value = agent().get(&format!("{base}/{name}")).set("x-goog-api-key", &self.key).call().map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                    if !s["error"].is_null() {
                        return Err(format!("Veo failed: {}", s["error"]));
                    }
                    if s["done"].as_bool() == Some(true) {
                        let r = &s["response"]["generateVideoResponse"]["generatedSamples"][0]["video"]["uri"];
                        return r.as_str().map(|u| Some(u.to_string())).ok_or_else(|| format!("Veo returned no video: {s}"));
                    }
                    Ok(None)
                })?;
                download(&url, &[("x-goog-api-key", self.key.clone())], &out)?;
            }
            ProviderKind::GenericRest => {
                let body = json!({
                    "prompt": prompt, "negative_prompt": negative_prompt(), "model": model,
                    "start_image": data_uri_png(&a), "end_image": data_uri_png(&b),
                    "duration": req.frames as f64 * req.spec.fps.frame_secs(),
                    "width": req.spec.width, "height": req.spec.height, "fps": req.spec.fps.as_f64(), "seed": req.seed
                });
                let auth = format!("Bearer {}", self.key);
                let v: Value = agent().post(&base).set("Authorization", &auth).send_json(body).map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                let url = if let Some(u) = v["video_url"].as_str() {
                    u.to_string()
                } else {
                    let status = v["status_url"].as_str().ok_or_else(|| format!("Expected video_url or status_url, got: {v}"))?.to_string();
                    poll(progress, cancel, "The service is generating", limit, || {
                        let s: Value = agent().get(&status).set("Authorization", &auth).call().map_err(http_err)?.into_json().map_err(|e| e.to_string())?;
                        match s["status"].as_str().unwrap_or("").to_lowercase().as_str() {
                            "succeeded" | "completed" | "done" | "success" => Ok(s["video_url"].as_str().map(String::from)),
                            "failed" | "error" => Err(format!("The service failed: {s}")),
                            _ => Ok(None),
                        }
                    })?
                };
                download(&url, &[("Authorization", auth.clone())], &out)?;
            }
            ProviderKind::OfflineFx | ProviderKind::LocalWan => unreachable!(),
        }
        progress(0.95, "Downloaded the generated clip");
        Ok(BridgeOutput::Video(out))
    }
}

/// A stand-in for tests: a plain dissolve returned as a "generated" clip of a different length.
pub struct MockProvider;

impl VideoGenProvider for MockProvider {
    fn name(&self) -> String {
        "Mock".into()
    }
    fn supports_end_frame(&self) -> bool {
        true
    }
    fn generate(&self, req: &BridgeRequest, _p: ProgressFn, _c: &AtomicBool) -> Result<BridgeOutput, String> {
        let p = sc_polish::FxParams::from_signals(Style::Dissolve, req.a_signals, req.b_signals, 1);
        let small = |i: &RgbaImage| sc_polish::fit(i, 160, 90);
        let (a, b) = (small(req.a_out), small(req.b_in));
        Ok(BridgeOutput::Frames((0..49).map(|i| sc_polish::render(Style::Dissolve, &a, &b, i as f32 / 48.0, &p)).collect()))
    }
}

pub fn make_provider(cfg: &Config, kind: ProviderKind) -> Result<Box<dyn VideoGenProvider>, String> {
    match kind {
        ProviderKind::OfflineFx => Ok(Box::new(FxProvider)),
        ProviderKind::LocalWan => {
            cfg.local_wan.check()?;
            Ok(Box::new(LocalWanProvider { cfg: cfg.local_wan.clone() }))
        }
        k => Ok(Box::new(CloudProvider::from_config(cfg, k)?)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_model_json_in_prose() {
        let reply = "Here you go:\n```json\n{\"options\":[{\"archetype\":\"portal_zoom_morph\",\"title\":\"Into the tunnel\",\"rationale\":\"dark arch\",\"cinematography_prompt\":\"24mm push...\",\"speed_curve\":\"ease_in_expo -> ease_out_cubic\",\"recommended_duration_secs\":2.5}]}\n```";
        let c = parse_concepts(&extract_json(reply).unwrap());
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].archetype, Style::PortalZoom);
        assert_eq!(c[0].speed_curve, SpeedCurve::ExpoInCubicOut);
        assert!((c[0].recommended_duration_secs - 2.5).abs() < 1e-6);
    }

    #[test]
    fn local_wan_uses_valid_frame_counts_and_local_paths() {
        assert_eq!(wan_frame_count(30), 29);
        assert_eq!(wan_frame_count(33), 33);
        assert_eq!(wan_frame_count(2), 5);
        let mut c = LocalWan::default();
        c.frames = 30;
        c.diffusion_model = "/models/wan.gguf".into();
        let p = LocalWanProvider { cfg: c };
        let spec = TargetSpec { width: 1920, height: 1080, fps: Rational::new(24, 1), color: Default::default() };
        let args = p.command_args(Path::new("/t/s.png"), Path::new("/t/e.png"), Path::new("/t/o.avi"), "x", 3, &spec);
        let i = args.iter().position(|a| a == "--video-frames").unwrap();
        assert_eq!(args[i + 1], "29");
        assert!(args.contains(&"--vae-tiling".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("http")));
        assert_eq!(p.gen_size(&spec), (832, 480));
    }

    #[test]
    fn local_wan_recipe_is_complete() {
        let p = LocalWanProvider { cfg: LocalWan { frames: 30, diffusion_model: "/m/wan.gguf".into(), ..Default::default() } };
        let spec = TargetSpec { width: 1080, height: 1920, fps: Rational::new(30, 1), color: Default::default() };
        let t = p.script_text(Path::new("/j/start.png"), Path::new("/j/end.png"), Path::new("/j/out.avi"), "a \"quoted\" idea", 7, &spec);
        assert!(!t.contains("{{"), "unfilled placeholder");
        assert!(t.contains("frames = 29") && t.contains("width = 480") && t.contains("height = 832"));
        assert!(t.contains("model_path = \"/m/wan.gguf\""));
        assert!(t.contains("'quoted'"));
        assert!(!t.contains("http"));
    }

    #[test]
    fn step_progress_is_read_from_the_engine_log() {
        assert_eq!(last_step("sampling |=====>     | 7/20 - 3.1s/it"), Some((7, 20)));
    }
}
