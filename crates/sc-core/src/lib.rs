//! Domain types shared by the engine, the CLI and the window.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::{Path, PathBuf};

/// An exact frame rate such as 30000/1001.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rational {
    pub num: u32,
    pub den: u32,
}

impl Rational {
    pub fn new(num: u32, den: u32) -> Self {
        Self { num, den: den.max(1) }
    }
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.split('/');
        let n: f64 = it.next()?.trim().parse().ok()?;
        let d: f64 = match it.next() {
            Some(d) => d.trim().parse().ok()?,
            None => 1.0,
        };
        if n <= 0.0 || d <= 0.0 {
            return None;
        }
        if n.fract() == 0.0 && d.fract() == 0.0 {
            Some(Self::new(n as u32, d as u32))
        } else {
            Some(Self::new((n / d * 1000.0).round() as u32, 1000))
        }
    }
    pub fn as_f64(&self) -> f64 {
        self.num as f64 / self.den as f64
    }
    /// Length of one frame in seconds.
    pub fn frame_secs(&self) -> f64 {
        self.den as f64 / self.num as f64
    }
    pub fn pretty(&self) -> String {
        let v = self.as_f64();
        if (v - v.round()).abs() < 0.0005 {
            format!("{} fps", v.round())
        } else {
            format!("{:.3} fps", v)
        }
    }
}

impl fmt::Display for Rational {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.den == 1 {
            write!(f, "{}", self.num)
        } else {
            write!(f, "{}/{}", self.num, self.den)
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ColorTags {
    pub primaries: Option<String>,
    pub transfer: Option<String>,
    pub matrix: Option<String>,
    pub range: Option<String>,
}

impl ColorTags {
    pub fn label(&self) -> String {
        match self.primaries.as_deref() {
            Some("bt709") => "Rec.709".into(),
            Some("bt2020") => match self.transfer.as_deref() {
                Some("smpte2084") => "Rec.2020 PQ".into(),
                Some("arib-std-b67") => "Rec.2020 HLG".into(),
                _ => "Rec.2020".into(),
            },
            Some("smpte170m") | Some("bt470bg") => "Rec.601".into(),
            Some(other) => other.to_string(),
            None => "untagged (Rec.709 assumed)".into(),
        }
    }
    /// The tags written to an export: the source's own, or Rec.709 when untagged.
    pub fn for_export(&self) -> (String, String, String) {
        let p = self.primaries.clone().unwrap_or_else(|| "bt709".into());
        let t = self.transfer.clone().unwrap_or_else(|| "bt709".into());
        let m = self.matrix.clone().unwrap_or_else(|| "bt709".into());
        (p, t, m)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AudioInfo {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VideoInfo {
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub codec: String,
    pub duration: f64,
    pub pix_fmt: String,
    pub sar: String,
    pub color: ColorTags,
    pub audio: Option<AudioInfo>,
}

impl VideoInfo {
    pub fn file_name(&self) -> String {
        file_name(&self.path)
    }
    pub fn summary(&self) -> String {
        format!(
            "{}×{} · {} · {} · {}",
            self.width,
            self.height,
            self.fps.pretty(),
            self.codec,
            timecode(self.duration, self.fps)
        )
    }
    /// Latest time a frame can be grabbed from.
    pub fn last_frame_time(&self) -> f64 {
        (self.duration - self.fps.frame_secs()).max(0.0)
    }
}

pub fn file_name(p: &Path) -> String {
    p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
}

/// HH:MM:SS:FF timecode.
pub fn timecode(secs: f64, fps: Rational) -> String {
    let fr = fps.as_f64().round().max(1.0) as u64;
    let total = (secs.max(0.0) * fps.as_f64()).round() as u64;
    let ff = total % fr;
    let s = total / fr;
    format!("{:02}:{:02}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60, ff)
}

/// The creator-style transition archetypes from the Filmmaker Transition Playbook.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Style {
    PortalZoom,
    ShapeMorph,
    WhipPan,
    SkyReveal,
    PassingWipe,
    LightLeak,
    Glitch,
    Dissolve,
}

impl Style {
    pub const ALL: [Style; 8] = [
        Style::PortalZoom,
        Style::ShapeMorph,
        Style::WhipPan,
        Style::SkyReveal,
        Style::PassingWipe,
        Style::LightLeak,
        Style::Glitch,
        Style::Dissolve,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            Style::PortalZoom => "Zoom-Through Portal",
            Style::ShapeMorph => "Match-Cut Shape Morph",
            Style::WhipPan => "Whip-Pan Momentum",
            Style::SkyReveal => "Sky / Luma Reveal",
            Style::PassingWipe => "Passing-Object Wipe",
            Style::LightLeak => "Light Leak",
            Style::Glitch => "Glitch / Digital",
            Style::Dissolve => "Soft Dissolve",
        }
    }
    pub fn slug(&self) -> &'static str {
        match self {
            Style::PortalZoom => "portal_zoom_morph",
            Style::ShapeMorph => "shape_match_morph",
            Style::WhipPan => "whip_pan_momentum",
            Style::SkyReveal => "sky_luma_reveal",
            Style::PassingWipe => "passing_object_wipe",
            Style::LightLeak => "light_leak",
            Style::Glitch => "glitch",
            Style::Dissolve => "dissolve",
        }
    }
    pub fn from_slug(s: &str) -> Option<Style> {
        let s = s.trim().to_lowercase().replace(['-', ' '], "_");
        Style::ALL.iter().copied().find(|st| {
            st.slug() == s || s.contains(st.slug()) || st.slug().starts_with(&s) && s.len() >= 4
        })
        .or_else(|| {
            if s.contains("portal") || s.contains("zoom") {
                Some(Style::PortalZoom)
            } else if s.contains("morph") || s.contains("shape") || s.contains("match") {
                Some(Style::ShapeMorph)
            } else if s.contains("whip") || s.contains("pan") || s.contains("speed") {
                Some(Style::WhipPan)
            } else if s.contains("sky") || s.contains("luma") {
                Some(Style::SkyReveal)
            } else if s.contains("wipe") || s.contains("pass") {
                Some(Style::PassingWipe)
            } else if s.contains("leak") || s.contains("flare") {
                Some(Style::LightLeak)
            } else if s.contains("glitch") {
                Some(Style::Glitch)
            } else if s.contains("dissolve") || s.contains("fade") {
                Some(Style::Dissolve)
            } else {
                None
            }
        })
    }
    pub fn blurb(&self) -> &'static str {
        match self {
            Style::PortalZoom => "Punch into a dark or round anchor in A, emerge from B.",
            Style::ShapeMorph => "A shape or horizon in A flows into matching geometry in B.",
            Style::WhipPan => "Carry A's camera momentum into a blurred sweep that lands on B.",
            Style::SkyReveal => "Tilt up into the light, reveal B brightest-first, tilt down.",
            Style::PassingWipe => "A foreground object sweeps across the frame and reveals B.",
            Style::LightLeak => "A warm burst of light washes A out and settles on B.",
            Style::Glitch => "Digital tearing and colour split snap from A to B.",
            Style::Dissolve => "A clean, soft cross-dissolve.",
        }
    }
    /// Does the procedural version draw its own motion blur?
    pub fn has_own_blur(&self) -> bool {
        matches!(self, Style::PortalZoom | Style::WhipPan | Style::SkyReveal)
    }
}

/// How fast the transition moves over its length (the speed ramp).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpeedCurve {
    Linear,
    EaseInOutCubic,
    ExpoInCubicOut,
    Snap,
}

impl SpeedCurve {
    pub const ALL: [SpeedCurve; 4] = [
        SpeedCurve::ExpoInCubicOut,
        SpeedCurve::EaseInOutCubic,
        SpeedCurve::Snap,
        SpeedCurve::Linear,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            SpeedCurve::Linear => "Even (no ramp)",
            SpeedCurve::EaseInOutCubic => "Smooth ease in/out",
            SpeedCurve::ExpoInCubicOut => "Hard ramp: expo in, peak, cubic out",
            SpeedCurve::Snap => "Snap: slow build, fast landing",
        }
    }
    pub fn slug(&self) -> &'static str {
        match self {
            SpeedCurve::Linear => "linear",
            SpeedCurve::EaseInOutCubic => "ease_in_out_cubic",
            SpeedCurve::ExpoInCubicOut => "ease_in_expo_out_cubic",
            SpeedCurve::Snap => "snap",
        }
    }
    pub fn from_slug(s: &str) -> SpeedCurve {
        let s = s.to_lowercase();
        if s.contains("expo") {
            SpeedCurve::ExpoInCubicOut
        } else if s.contains("snap") || s.contains("quint") {
            SpeedCurve::Snap
        } else if s.contains("linear") || s.contains("even") {
            SpeedCurve::Linear
        } else {
            SpeedCurve::EaseInOutCubic
        }
    }
    /// Progress (0..1) at time t (0..1). Always 0 at 0 and 1 at 1.
    pub fn apply(&self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            SpeedCurve::Linear => t,
            SpeedCurve::EaseInOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
            SpeedCurve::ExpoInCubicOut => {
                if t < 0.5 {
                    let u = t * 2.0;
                    let e = if u <= 0.0 { 0.0 } else { (2f32.powf(10.0 * u - 10.0) - 2f32.powf(-10.0)) / (1.0 - 2f32.powf(-10.0)) };
                    e * 0.5
                } else {
                    let u = (t - 0.5) * 2.0;
                    0.5 + (1.0 - (1.0 - u).powi(3)) * 0.5
                }
            }
            SpeedCurve::Snap => {
                if t < 0.6 {
                    let u = t / 0.6;
                    u.powi(5) * 0.55
                } else {
                    let u = (t - 0.6) / 0.4;
                    0.55 + (1.0 - (1.0 - u).powi(2)) * 0.45
                }
            }
        }
    }
    /// Speed relative to the curve's own peak (0..1).
    pub fn relative_speed(&self, t: f32) -> f32 {
        let d = |x: f32| {
            let h = 0.004;
            (self.apply((x + h).min(1.0)) - self.apply((x - h).max(0.0))) / (2.0 * h)
        };
        let mut peak = 0.0f32;
        for i in 0..=100 {
            peak = peak.max(d(i as f32 / 100.0));
        }
        if peak <= 0.0 {
            0.0
        } else {
            (d(t) / peak).clamp(0.0, 1.0)
        }
    }
}

/// One transition idea from the Creative Director.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransitionConcept {
    pub archetype: Style,
    pub title: String,
    pub why: String,
    pub prompt: String,
    pub speed_curve: SpeedCurve,
    #[serde(default)]
    pub camera_tags: Vec<String>,
    #[serde(default)]
    pub score: f32,
    /// Suggested bridge length in seconds.
    #[serde(default = "default_duration")]
    pub recommended_duration_secs: f32,
    /// e.g. "Subtle / realistic" or "Stylised / dynamic".
    #[serde(default)]
    pub variation: String,
}

fn default_duration() -> f32 {
    2.0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExportFormat {
    ProRes422,
    ProRes422HQ,
    H264,
    H265,
    PngSequence,
}

impl ExportFormat {
    pub const ALL: [ExportFormat; 5] = [
        ExportFormat::ProRes422,
        ExportFormat::ProRes422HQ,
        ExportFormat::H264,
        ExportFormat::H265,
        ExportFormat::PngSequence,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            ExportFormat::ProRes422 => "ProRes 422 (.mov) — for editing",
            ExportFormat::ProRes422HQ => "ProRes 422 HQ (.mov)",
            ExportFormat::H264 => "H.264 high bitrate (.mp4)",
            ExportFormat::H265 => "H.265 10-bit (.mp4)",
            ExportFormat::PngSequence => "PNG image sequence (folder)",
        }
    }
    pub fn ext(&self) -> &'static str {
        match self {
            ExportFormat::ProRes422 | ExportFormat::ProRes422HQ => "mov",
            ExportFormat::H264 | ExportFormat::H265 => "mp4",
            ExportFormat::PngSequence => "",
        }
    }
    pub fn from_slug(s: &str) -> Option<ExportFormat> {
        match s.to_lowercase().replace(['-', '_', ' '], "").as_str() {
            "prores" | "prores422" => Some(ExportFormat::ProRes422),
            "proreshq" | "prores422hq" => Some(ExportFormat::ProRes422HQ),
            "h264" | "mp4" | "avc" => Some(ExportFormat::H264),
            "h265" | "hevc" => Some(ExportFormat::H265),
            "png" | "pngsequence" | "png-seq" => Some(ExportFormat::PngSequence),
            _ => None,
        }
    }
}

/// The output the bridge is rendered at.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TargetSpec {
    pub width: u32,
    pub height: u32,
    pub fps: Rational,
    pub color: ColorTags,
}

impl TargetSpec {
    pub fn from_clip(v: &VideoInfo) -> Self {
        Self { width: v.width, height: v.height, fps: v.fps, color: v.color.clone() }
    }
    pub fn label(&self) -> String {
        format!("{}×{} · {} · {}", self.width, self.height, self.fps.pretty(), self.color.label())
    }
}

/// Where the bridge clip's frames come from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProviderKind {
    OfflineFx,
    LocalWan,
    Kling,
    Luma,
    Runway,
    Veo,
    GenericRest,
}

impl ProviderKind {
    pub const ALL: [ProviderKind; 7] = [
        ProviderKind::OfflineFx,
        ProviderKind::LocalWan,
        ProviderKind::Kling,
        ProviderKind::Luma,
        ProviderKind::Runway,
        ProviderKind::Veo,
        ProviderKind::GenericRest,
    ];
    pub fn label(&self) -> &'static str {
        match self {
            ProviderKind::OfflineFx => "Built-in offline FX (instant, no AI)",
            ProviderKind::LocalWan => "Local Wan FLF2V (air-gapped, on this computer)",
            ProviderKind::Kling => "Kling (start + end frame)",
            ProviderKind::Luma => "Luma Ray (keyframes)",
            ProviderKind::Runway => "Runway (first + last frame)",
            ProviderKind::Veo => "Google Veo (first + last frame)",
            ProviderKind::GenericRest => "Other REST video API",
        }
    }
    pub fn slug(&self) -> &'static str {
        match self {
            ProviderKind::OfflineFx => "fx",
            ProviderKind::LocalWan => "local-wan",
            ProviderKind::Kling => "kling",
            ProviderKind::Luma => "luma",
            ProviderKind::Runway => "runway",
            ProviderKind::Veo => "veo",
            ProviderKind::GenericRest => "rest",
        }
    }
    pub fn from_slug(s: &str) -> Option<ProviderKind> {
        let s = s.to_lowercase();
        ProviderKind::ALL.iter().copied().find(|p| p.slug() == s).or(match s.as_str() {
            "offline" | "procedural" => Some(ProviderKind::OfflineFx),
            "local" | "wan" | "localwan" | "local_wan" => Some(ProviderKind::LocalWan),
            "generic" | "cloud" | "api" => Some(ProviderKind::GenericRest),
            _ => None,
        })
    }
    pub fn is_ai(&self) -> bool {
        !matches!(self, ProviderKind::OfflineFx)
    }
    /// Sends frames over the network?
    pub fn is_cloud(&self) -> bool {
        !matches!(self, ProviderKind::OfflineFx | ProviderKind::LocalWan)
    }
    pub fn secret_name(&self) -> Option<&'static str> {
        match self {
            ProviderKind::OfflineFx | ProviderKind::LocalWan => None,
            other => Some(other.slug()),
        }
    }
}

/// Which vision model the Director Brain talks to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirectorKind {
    /// Built-in rule-based director: works offline using the motion/anchor analysis.
    Builtin,
    OpenAi,
    Anthropic,
    Gemini,
}

impl DirectorKind {
    pub const ALL: [DirectorKind; 4] =
        [DirectorKind::Builtin, DirectorKind::Anthropic, DirectorKind::OpenAi, DirectorKind::Gemini];
    pub fn label(&self) -> &'static str {
        match self {
            DirectorKind::Builtin => "Built-in director (offline)",
            DirectorKind::OpenAi => "OpenAI-compatible vision model",
            DirectorKind::Anthropic => "Anthropic Claude vision",
            DirectorKind::Gemini => "Google Gemini vision",
        }
    }
    pub fn slug(&self) -> &'static str {
        match self {
            DirectorKind::Builtin => "builtin",
            DirectorKind::OpenAi => "openai",
            DirectorKind::Anthropic => "anthropic",
            DirectorKind::Gemini => "gemini",
        }
    }
    pub fn from_slug(s: &str) -> Option<DirectorKind> {
        let s = s.to_lowercase();
        DirectorKind::ALL.iter().copied().find(|d| d.slug() == s).or(match s.as_str() {
            "offline" | "auto" => Some(DirectorKind::Builtin),
            "claude" => Some(DirectorKind::Anthropic),
            "vlm" | "ollama" => Some(DirectorKind::OpenAi),
            _ => None,
        })
    }
    pub fn secret_name(&self) -> Option<&'static str> {
        match self {
            DirectorKind::Builtin => None,
            DirectorKind::OpenAi => Some("openai"),
            DirectorKind::Anthropic => Some("anthropic"),
            DirectorKind::Gemini => Some("gemini"),
        }
    }
}

/// An endpoint the user can point SeamCraft at (base URL + model). Keys live in the keyring.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Endpoint {
    pub base_url: String,
    pub model: String,
}

impl Endpoint {
    fn new(base_url: &str, model: &str) -> Self {
        Self { base_url: base_url.into(), model: model.into() }
    }
}

/// The fully offline Wan 2.1/2.2 First-Last-Frame-to-Video engine. Every weight is read from
/// a local path; nothing is downloaded and no network is used.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LocalWan {
    /// stable-diffusion.cpp's `sd` program (built with Metal / Vulkan / CUDA).
    pub engine_path: String,
    /// Quantised GGUF diffusion model, e.g. wan2.1-flf2v-14b-720p-Q4_K_M.gguf
    pub diffusion_model: String,
    /// UMT5-XXL text encoder (GGUF or safetensors).
    pub text_encoder: String,
    /// CLIP-vision-H encoder.
    pub clip_vision: String,
    /// Wan 3D VAE.
    pub vae: String,
    /// Native generation size (Wan: 832×480 / 480×832 / 1280×720...).
    pub width: u32,
    pub height: u32,
    /// Frames to generate: must be 4n+1 (17, 33, 49, 81).
    pub frames: u32,
    pub steps: u32,
    pub cfg_scale: f32,
    pub flow_shift: f32,
    /// Decode the VAE in tiles to stay inside GPU memory.
    pub vae_tiling: bool,
    /// Keep weights in system RAM and move layers to the GPU as needed.
    pub offload_to_cpu: bool,
    /// Extra engine arguments, space separated.
    pub extra_args: String,
}

impl Default for LocalWan {
    fn default() -> Self {
        Self {
            engine_path: String::new(),
            diffusion_model: String::new(),
            text_encoder: String::new(),
            clip_vision: String::new(),
            vae: String::new(),
            width: 832,
            height: 480,
            frames: 33,
            steps: 20,
            cfg_scale: 5.0,
            flow_shift: 3.0,
            vae_tiling: true,
            offload_to_cpu: true,
            extra_args: String::new(),
        }
    }
}

/// Nearest valid Wan frame count (4n+1, at least 5).
pub fn wan_frame_count(n: u32) -> u32 {
    let k = ((n.max(5) as f32 - 1.0) / 4.0).round() as u32;
    k.max(1) * 4 + 1
}

/// Files called `name` under `dir`, at most `depth` folders down (no links followed).
pub fn find_file(dir: &Path, name: &str, depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else { return out };
    for e in entries.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let p = e.path();
        if ft.is_file() && e.file_name().to_string_lossy() == name {
            out.push(p);
        } else if ft.is_dir() && depth > 0 {
            out.extend(find_file(&p, name, depth - 1));
        }
    }
    out
}

/// One file of the local Wan install.
#[derive(Clone, Debug)]
pub struct WanDownload {
    pub label: &'static str,
    pub url: &'static str,
    pub file: &'static str,
    pub bytes: u64,
}

/// The four model files (about 26 GB), from their public Hugging Face repositories.
pub const WAN_DOWNLOADS: [WanDownload; 4] = [
    WanDownload { label: "Wan 2.1 FLF2V 14B (Q8_0, best quality)", url: "https://huggingface.co/city96/Wan2.1-FLF2V-14B-720P-gguf/resolve/main/wan2.1-flf2v-14b-720p-Q8_0.gguf", file: WAN_DIFFUSION_FILE, bytes: 18_150_000_000 },
    WanDownload { label: "UMT5-XXL text encoder (Q8_0)", url: "https://huggingface.co/city96/umt5-xxl-encoder-gguf/resolve/main/umt5-xxl-encoder-Q8_0.gguf", file: WAN_TEXT_FILE, bytes: 6_040_000_000 },
    WanDownload { label: "CLIP vision H", url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged/resolve/main/split_files/clip_vision/clip_vision_h.safetensors", file: WAN_VISION_FILE, bytes: 1_264_219_396 },
    WanDownload { label: "Wan 2.1 VAE", url: "https://huggingface.co/Comfy-Org/Wan_2.1_ComfyUI_repackaged/resolve/main/split_files/vae/wan_2.1_vae.safetensors", file: WAN_VAE_FILE, bytes: 253_815_318 },
];

/// File names the setup script installs (and SeamCraft looks for when a path is left blank).
pub const WAN_DIFFUSION_FILE: &str = "wan2.1-flf2v-14b-720p-Q8_0.gguf";
/// Smaller variants that are also accepted if already downloaded.
pub const WAN_DIFFUSION_ALTERNATIVES: [&str; 3] = ["wan2.1-flf2v-14b-720p-Q6_K.gguf", "wan2.1-flf2v-14b-720p-Q5_K_M.gguf", "wan2.1-flf2v-14b-720p-Q4_K_M.gguf"];
pub const WAN_TEXT_FILE: &str = "umt5-xxl-encoder-Q8_0.gguf";
pub const WAN_VISION_FILE: &str = "clip_vision_h.safetensors";
pub const WAN_VAE_FILE: &str = "wan_2.1_vae.safetensors";

impl LocalWan {
    /// Where `scripts/setup-local-wan.sh` installs the engine and models:
    /// ~/Library/Application Support/SeamCraft (macOS), ~/.local/share/SeamCraft (Linux).
    pub fn install_dir() -> PathBuf {
        dirs::data_dir().unwrap_or_else(|| home().join(".local/share")).join("SeamCraft")
    }

    /// The settings with blank paths filled in from the standard install folder.
    pub fn resolved(&self) -> LocalWan {
        let root = Self::install_dir();
        let pick = |set: &str, candidates: &[PathBuf]| -> String {
            if !set.trim().is_empty() {
                return set.trim().to_string();
            }
            candidates.iter().find(|p| p.is_file()).map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
        };
        let exe = |n: &str| if cfg!(windows) { format!("{n}.exe") } else { n.to_string() };
        let engine = root.join("engine");
        let models = root.join("models");
        let mut r = self.clone();
        let mut candidates = vec![engine.join(exe("sd-cli")), engine.join("bin").join(exe("sd-cli"))];
        // Prebuilt archives unpack into a folder of their own: look a few levels down.
        candidates.extend(find_file(&engine, &exe("sd-cli"), 4));
        candidates.extend([engine.join(exe("sd")), engine.join("bin").join(exe("sd"))]);
        r.engine_path = pick(&self.engine_path, &candidates);
        let mut diff = vec![models.join(WAN_DIFFUSION_FILE)];
        diff.extend(WAN_DIFFUSION_ALTERNATIVES.iter().map(|f| models.join(f)));
        r.diffusion_model = pick(&self.diffusion_model, &diff);
        r.text_encoder = pick(&self.text_encoder, &[models.join(WAN_TEXT_FILE)]);
        r.clip_vision = pick(&self.clip_vision, &[models.join(WAN_VISION_FILE)]);
        r.vae = pick(&self.vae, &[models.join(WAN_VAE_FILE)]);
        r
    }

    /// Every required file (after filling blanks from the install folder), with a plain reason
    /// for the first one that's missing.
    pub fn check(&self) -> Result<(), String> {
        let r = self.resolved();
        let items = [
            ("engine (stable-diffusion.cpp sd-cli)", &r.engine_path),
            ("diffusion model (.gguf)", &r.diffusion_model),
            ("text encoder (UMT5)", &r.text_encoder),
            ("CLIP vision encoder", &r.clip_vision),
            ("Wan VAE", &r.vae),
        ];
        for (what, p) in items {
            if p.trim().is_empty() {
                return Err(format!("Local Wan: no {what} found. Run scripts/setup-local-wan.sh or set it in Settings."));
            }
            if !Path::new(p.trim()).is_file() {
                return Err(format!("Local Wan: the {what} file isn't there: {p}"));
            }
        }
        if self.frames % 4 != 1 {
            return Err(format!("Local Wan: frame count must be 4n+1 (17, 33, 49...), not {}.", self.frames));
        }
        if self.width % 16 != 0 || self.height % 16 != 0 {
            return Err("Local Wan: width and height must be multiples of 16.".into());
        }
        Ok(())
    }
}

/// Settings kept in ~/.config/seamcraft/config.toml. API keys are not stored here
/// (they go to the OS keyring; see [`Secrets`]).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Bumped when defaults change so older settings files can be upgraded once.
    /// (A file without it is from before versioning: 0.)
    #[serde(default = "settings_version_unset")]
    pub settings_version: u32,
    pub ffmpeg_path: String,
    pub export_dir: String,
    pub director: DirectorKind,
    pub provider: ProviderKind,
    pub openai: Endpoint,
    pub anthropic: Endpoint,
    pub gemini: Endpoint,
    pub kling: Endpoint,
    pub luma: Endpoint,
    pub runway: Endpoint,
    pub veo: Endpoint,
    pub rest: Endpoint,
    pub local_wan: LocalWan,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            settings_version: Self::VERSION,
            ffmpeg_path: String::new(),
            export_dir: default_export_dir().to_string_lossy().to_string(),
            director: DirectorKind::Builtin,
            // The person's choice: Wan, offline, is the generator (built-in FX until it's installed).
            provider: ProviderKind::LocalWan,
            openai: Endpoint::new("https://api.openai.com/v1", "gpt-4o"),
            anthropic: Endpoint::new("https://api.anthropic.com/v1", "claude-sonnet-5-5"),
            gemini: Endpoint::new("https://generativelanguage.googleapis.com/v1beta", "gemini-2.5-flash"),
            kling: Endpoint::new("https://api-singapore.klingai.com", "kling-v2-1"),
            luma: Endpoint::new("https://api.lumalabs.ai/dream-machine/v1", "ray-2"),
            runway: Endpoint::new("https://api.dev.runwayml.com/v1", "gen4_turbo"),
            veo: Endpoint::new("https://generativelanguage.googleapis.com/v1beta", "veo-3.1-generate-preview"),
            rest: Endpoint::new("", ""),
            local_wan: LocalWan::default(),
        }
    }
}

fn settings_version_unset() -> u32 {
    0
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Where bridges are saved by default: ~/Movies/SeamCraft (or ~/Videos/SeamCraft).
pub fn default_export_dir() -> PathBuf {
    dirs::video_dir().unwrap_or_else(|| home().join("Movies")).join("SeamCraft")
}

pub fn cache_root() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(std::env::temp_dir).join("SeamCraft")
}

impl Config {
    pub fn path() -> PathBuf {
        home().join(".config").join("seamcraft").join("config.toml")
    }
    pub const VERSION: u32 = 2;

    pub fn load() -> Config {
        let Some(mut c) = std::fs::read_to_string(Self::path()).ok().and_then(|s| toml::from_str::<Config>(&s).ok()) else {
            return Config::default();
        };
        if c.settings_version < 2 {
            // Version 2: Wan (offline) became the default generator.
            if c.provider == ProviderKind::OfflineFx {
                c.provider = ProviderKind::LocalWan;
            }
            c.settings_version = Self::VERSION;
            let _ = c.save();
        }
        c
    }
    pub fn save(&self) -> Result<PathBuf, String> {
        let p = Self::path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let text = toml::to_string_pretty(self).map_err(|e| e.to_string())?;
        std::fs::write(&p, text).map_err(|e| e.to_string())?;
        Ok(p)
    }
    pub fn provider_endpoint(&self, p: ProviderKind) -> Option<&Endpoint> {
        match p {
            ProviderKind::OfflineFx | ProviderKind::LocalWan => None,
            ProviderKind::Kling => Some(&self.kling),
            ProviderKind::Luma => Some(&self.luma),
            ProviderKind::Runway => Some(&self.runway),
            ProviderKind::Veo => Some(&self.veo),
            ProviderKind::GenericRest => Some(&self.rest),
        }
    }
    pub fn director_endpoint(&self, d: DirectorKind) -> Option<&Endpoint> {
        match d {
            DirectorKind::Builtin => None,
            DirectorKind::OpenAi => Some(&self.openai),
            DirectorKind::Anthropic => Some(&self.anthropic),
            DirectorKind::Gemini => Some(&self.gemini),
        }
    }
}

/// API keys: kept in the OS keyring (macOS Keychain, Windows Credential Manager). Where no
/// keyring is available they fall back to a private file readable only by this user.
/// Environment variables such as `SEAMCRAFT_KLING_KEY` always win (handy for the CLI).
pub struct Secrets;

impl Secrets {
    const SERVICE: &'static str = "SeamCraft";

    fn fallback_path() -> PathBuf {
        home().join(".config").join("seamcraft").join("keys.toml")
    }
    fn fallback() -> std::collections::BTreeMap<String, String> {
        std::fs::read_to_string(Self::fallback_path())
            .ok()
            .and_then(|s| toml::from_str(&s).ok())
            .unwrap_or_default()
    }
    pub fn get(name: &str) -> Option<String> {
        if let Ok(v) = std::env::var(format!("SEAMCRAFT_{}_KEY", name.to_uppercase())) {
            if !v.trim().is_empty() {
                return Some(v.trim().to_string());
            }
        }
        if let Ok(entry) = keyring::Entry::new(Self::SERVICE, name) {
            if let Ok(v) = entry.get_password() {
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
        Self::fallback().get(name).cloned().filter(|v| !v.is_empty())
    }
    pub fn has(name: &str) -> bool {
        Self::get(name).is_some()
    }
    /// Store (or, with an empty value, forget) a key. Returns where it went.
    pub fn set(name: &str, value: &str) -> Result<&'static str, String> {
        let value = value.trim();
        if let Ok(entry) = keyring::Entry::new(Self::SERVICE, name) {
            if value.is_empty() {
                let _ = entry.delete_credential();
            } else if entry.set_password(value).is_ok() {
                // Verify with a fresh entry: some platforms only have an in-memory store.
                if keyring::Entry::new(Self::SERVICE, name)
                    .and_then(|e| e.get_password())
                    .map(|v| v == value)
                    .unwrap_or(false)
                {
                    Self::write_fallback(name, "")?;
                    return Ok("system keychain");
                }
            }
        }
        Self::write_fallback(name, value)?;
        Ok(if value.is_empty() { "removed" } else { "private key file" })
    }
    fn write_fallback(name: &str, value: &str) -> Result<(), String> {
        let mut map = Self::fallback();
        if value.is_empty() {
            if map.remove(name).is_none() {
                return Ok(());
            }
        } else {
            map.insert(name.to_string(), value.to_string());
        }
        let p = Self::fallback_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, toml::to_string(&map).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Pluggable traits

/// Progress callback: fraction 0..1 and a short message.
pub type ProgressFn<'a> = &'a (dyn Fn(f32, &str) + Sync);

/// What the camera and light are doing at one side of the cut (filled by sc-analyze).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ClipSignals {
    /// Content motion per frame as a fraction of frame width (x) / height (y).
    pub motion_x: f32,
    pub motion_y: f32,
    /// Scale change per frame (>1 means the camera pushes in).
    pub zoom: f32,
    /// Plain words: "panning right", "pushing in", "static"...
    pub camera: String,
    /// Normalised (x, y) and brightness 0..1 of the brightest and darkest regions.
    pub bright_anchor: (f32, f32, f32),
    pub dark_anchor: (f32, f32, f32),
    pub mean_luma: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub warmth: f32,
    pub center_dark: bool,
    pub sky_top: bool,
    /// Row (0..1) of the strongest horizontal edge, if clear.
    pub horizon: Option<f32>,
    pub palette: Vec<String>,
    /// Estimated grain (noise) level, 0..255 luma units.
    pub grain: f32,
}

/// Everything the Director Brain gets to decide with.
pub struct DirectorInput<'a> {
    pub a_tail: &'a [image::RgbaImage],
    pub b_head: &'a [image::RgbaImage],
    pub a_signals: &'a ClipSignals,
    pub b_signals: &'a ClipSignals,
    /// The user's own creative idea (Guided mode). None = Auto-Director.
    pub user_direction: Option<String>,
    /// A follow-up tweak to apply to `previous`.
    pub refinement_notes: Option<String>,
    pub previous: Option<TransitionConcept>,
}

pub trait DirectorBrain: Send + Sync {
    fn name(&self) -> String;
    fn direct(&self, input: &DirectorInput, progress: ProgressFn) -> Result<Vec<TransitionConcept>, String>;
}

/// A request to synthesise a bridge anchored on two exact frames.
pub struct BridgeRequest<'a> {
    pub a_out: &'a image::RgbaImage,
    pub b_in: &'a image::RgbaImage,
    pub frames: usize,
    pub spec: &'a TargetSpec,
    pub prompt: &'a str,
    pub style: Style,
    pub curve: SpeedCurve,
    pub seed: u64,
    pub a_signals: &'a ClipSignals,
    pub b_signals: &'a ClipSignals,
}

/// What a provider hands back: frames already at the target size, or a video file to decode.
pub enum BridgeOutput {
    Frames(Vec<image::RgbaImage>),
    Video(PathBuf),
}

pub trait VideoGenProvider: Send + Sync {
    fn name(&self) -> String;
    fn supports_end_frame(&self) -> bool;
    fn generate(
        &self,
        req: &BridgeRequest,
        progress: ProgressFn,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<BridgeOutput, String>;
}
