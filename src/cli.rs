//! `seamcraft probe | suggest | generate | demo` — the headless command line.

use crate::pipeline::{self, ExportOptions, GenSettings, Session};
use clap::{Args, Subcommand};
use sc_core::*;
use sc_media::Tools;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

#[derive(Subcommand, Debug)]
pub enum Cmd {
    /// Show resolution, exact frame rate, codec, duration and colour of clips.
    Probe {
        #[arg(long)]
        a: Option<PathBuf>,
        #[arg(long)]
        b: Option<PathBuf>,
        /// More clips.
        files: Vec<PathBuf>,
    },
    /// Analyse the cut and print the Director Brain's transition ideas.
    Suggest {
        #[command(flatten)]
        clips: ClipArgs,
        #[command(flatten)]
        dir: DirectorArgs,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Make the bridge clip and export it.
    Generate {
        #[command(flatten)]
        clips: ClipArgs,
        #[command(flatten)]
        dir: DirectorArgs,
        /// Use this prompt as-is (skips the Director Brain).
        #[arg(long)]
        prompt: Option<String>,
        /// Archetype: portal_zoom_morph, shape_match_morph, whip_pan_momentum, sky_luma_reveal,
        /// passing_object_wipe, light_leak, glitch, dissolve.
        #[arg(long)]
        style: Option<String>,
        /// Speed ramp: ease_in_expo_out_cubic, ease_in_out_cubic, snap, linear.
        #[arg(long)]
        curve: Option<String>,
        /// Bridge length in seconds (1.5–3.5; default: the Director's recommendation).
        #[arg(long)]
        duration: Option<f32>,
        /// fx, local-wan, kling, luma, runway, veo, rest.
        #[arg(long)]
        provider: Option<String>,
        #[arg(long, default_value = "prores")]
        format: String,
        /// Alignment handle frames from A and B on each side (0–10).
        #[arg(long, default_value_t = 0)]
        handles: usize,
        /// Also write a crossfaded audio track (.wav).
        #[arg(long)]
        audio: bool,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long)]
        no_color_match: bool,
        /// Output file (or folder for png).
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Install the local Wan engine (stable-diffusion.cpp) and/or its models, or show what's there.
    SetupWan {
        /// Only the engine (about 60 MB).
        #[arg(long)]
        engine_only: bool,
        /// Only the models (about 26 GB).
        #[arg(long)]
        models_only: bool,
        /// Just report what's installed.
        #[arg(long)]
        status: bool,
    },
    /// Make two synthetic test clips and a bridge between them (a self-test).
    Demo {
        /// Folder to write into.
        #[arg(long, default_value = "seamcraft-demo")]
        folder: PathBuf,
    },
}

#[derive(Args, Debug)]
pub struct ClipArgs {
    /// Outgoing clip.
    #[arg(long)]
    pub a: PathBuf,
    /// Incoming clip.
    #[arg(long)]
    pub b: PathBuf,
    /// A's out-point in seconds (default: its last frame).
    #[arg(long)]
    pub a_out: Option<f64>,
    /// B's in-point in seconds (default: 0).
    #[arg(long)]
    pub b_in: Option<f64>,
    /// Output spec follows clip a (default) or b.
    #[arg(long, default_value = "a")]
    pub match_clip: String,
}

#[derive(Args, Debug)]
pub struct DirectorArgs {
    /// Your creative idea (Guided mode), e.g. "turn the grass into bushes as I walk forward".
    #[arg(long)]
    pub idea: Option<String>,
    /// builtin, anthropic, openai, gemini.
    #[arg(long)]
    pub director: Option<String>,
}

fn tools(cfg: &Config) -> Result<Tools, String> {
    Tools::locate(&cfg.ffmpeg_path)
}

fn session(t: &Tools, c: &ClipArgs) -> Result<Session, String> {
    let a = t.probe(&c.a)?;
    let b = t.probe(&c.b)?;
    let mut s = Session::new(a, b);
    if let Some(x) = c.a_out {
        s.a_out = x.clamp(0.0, s.a.last_frame_time());
    }
    if let Some(x) = c.b_in {
        s.b_in = x.clamp(0.0, s.b.last_frame_time());
    }
    if c.match_clip.to_lowercase().starts_with('b') {
        s.spec = TargetSpec::from_clip(&s.b);
    }
    Ok(s)
}

fn print_progress(f: f32, m: &str) {
    eprint!("\r[{:>3.0}%] {:<60}", f * 100.0, m.chars().take(60).collect::<String>());
}

fn print_info(v: &VideoInfo) {
    println!("{}", v.path.display());
    println!("  {}×{}  {} ({})  {}  {:.3}s  {}  SAR {}", v.width, v.height, v.fps.pretty(), v.fps, v.codec, v.duration, v.color.label(), v.sar);
    match &v.audio {
        Some(a) => println!("  audio: {} {} Hz, {} ch", a.codec, a.sample_rate, a.channels),
        None => println!("  audio: none"),
    }
}

fn print_concepts(c: &[TransitionConcept]) {
    for (i, k) in c.iter().enumerate() {
        println!("\n{}. {} [{}] — {}", i + 1, k.title, k.archetype.slug(), k.variation);
        println!("   why: {}", k.why);
        println!("   ramp: {}   length: {:.1}s", k.speed_curve.slug(), k.recommended_duration_secs);
        println!("   prompt: {}", k.prompt);
    }
}

pub fn run(cmd: Cmd) -> Result<(), String> {
    let cfg = Config::load();
    match cmd {
        Cmd::Probe { a, b, files } => {
            let t = tools(&cfg)?;
            let all: Vec<PathBuf> = a.into_iter().chain(b).chain(files).collect();
            if all.is_empty() {
                return Err("Give clips with --a/--b or as file names.".into());
            }
            for p in all {
                print_info(&t.probe(&p)?);
            }
            Ok(())
        }
        Cmd::Suggest { clips, dir, json } => {
            let t = tools(&cfg)?;
            let s = session(&t, &clips)?;
            let an = pipeline::analyze(&t, &s, &print_progress)?;
            let kind = dir.director.as_deref().and_then(DirectorKind::from_slug).unwrap_or(cfg.director);
            let c = pipeline::direct(&cfg, kind, &an, dir.idea, None, None, &print_progress)?;
            eprintln!();
            if json {
                println!("{}", serde_json::to_string_pretty(&serde_json::json!({"a": an.a_sig, "b": an.b_sig, "options": c})).unwrap_or_default());
            } else {
                println!("Clip A ends {} · Clip B opens {}", an.a_sig.camera, an.b_sig.camera);
                print_concepts(&c);
            }
            Ok(())
        }
        Cmd::Generate { clips, dir, prompt, style, curve, duration, provider, format, handles, audio, seed, no_color_match, out } => {
            let t = tools(&cfg)?;
            let s = session(&t, &clips)?;
            if let Some(m) = s.mismatch() {
                eprintln!("Note: clips differ ({m}); rendering at {}.", s.spec.label());
            }
            let an = pipeline::analyze(&t, &s, &print_progress)?;
            let mut g = GenSettings { seed, color_match: !no_color_match, ..Default::default() };
            g.provider = match provider.as_deref() {
                Some(p) => ProviderKind::from_slug(p).ok_or_else(|| format!("Unknown provider {p}"))?,
                None if cfg.provider == ProviderKind::LocalWan && cfg.local_wan.check().is_err() => {
                    eprintln!("Wan isn't installed yet (seamcraft setup-wan), so the built-in FX are used.");
                    ProviderKind::OfflineFx
                }
                None => cfg.provider,
            };
            match prompt {
                Some(p) => {
                    g.prompt = p;
                    g.style = style.as_deref().and_then(Style::from_slug).unwrap_or(Style::ShapeMorph);
                    g.curve = curve.as_deref().map(SpeedCurve::from_slug).unwrap_or(SpeedCurve::ExpoInCubicOut);
                    g.duration = duration.unwrap_or(2.0);
                }
                None => {
                    let kind = dir.director.as_deref().and_then(DirectorKind::from_slug).unwrap_or(cfg.director);
                    let c = pipeline::direct(&cfg, kind, &an, dir.idea, None, None, &print_progress)?;
                    let pick = c.first().ok_or("The Director Brain returned no ideas.")?;
                    eprintln!("\nDirector picked: {} — {}", pick.title, pick.why);
                    g.prompt = pick.prompt.clone();
                    g.style = style.as_deref().and_then(Style::from_slug).unwrap_or(pick.archetype);
                    g.curve = curve.as_deref().map(SpeedCurve::from_slug).unwrap_or(pick.speed_curve);
                    g.duration = duration.unwrap_or(pick.recommended_duration_secs);
                }
            }
            g.duration = g.duration.clamp(0.5, 4.0);
            let cancel = AtomicBool::new(false);
            let bridge = pipeline::generate(&t, &cfg, &s, &an, &g, &print_progress, &cancel)?;
            let fmt = ExportFormat::from_slug(&format).ok_or_else(|| format!("Unknown format {format}"))?;
            let opts = ExportOptions { format: fmt, handles: handles.min(10), audio, folder: PathBuf::from(&cfg.export_dir), out };
            let files = pipeline::export(&t, &s, &bridge, &opts, &print_progress, &cancel)?;
            eprintln!();
            println!("Bridge: {} frames ({:.2}s) at {} via {}", bridge.n, bridge.n as f64 * s.spec.fps.frame_secs(), s.spec.label(), bridge.provider_name);
            for f in files {
                println!("  wrote {}", f.display());
            }
            Ok(())
        }
        Cmd::SetupWan { engine_only, models_only, status } => {
            let st = sc_ai::wan_setup::status(&cfg.local_wan);
            let show = |st: &sc_ai::wan_setup::WanStatus| {
                println!("Install folder: {}", LocalWan::install_dir().display());
                match &st.engine {
                    Some(e) => println!("  engine: {}", e.display()),
                    None => println!("  engine: not installed"),
                }
                if st.missing_models.is_empty() {
                    println!("  models: all four present");
                } else {
                    println!("  models missing: {} ({:.1} GB to download)", st.missing_models.join(", "), st.bytes_to_download as f64 / 1e9);
                }
            };
            if status {
                show(&st);
                return Ok(());
            }
            let cancel = AtomicBool::new(false);
            sc_ai::wan_setup::install_parts(&cfg.local_wan, !models_only, !engine_only, &print_progress, &cancel)?;
            eprintln!();
            show(&sc_ai::wan_setup::status(&cfg.local_wan));
            Ok(())
        }
        Cmd::Demo { folder } => {
            let t = tools(&cfg)?;
            std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
            let fps = Rational::new(24000, 1001);
            let (a, b) = (folder.join("clip_a.mp4"), folder.join("clip_b.mp4"));
            eprintln!("Making test clips…");
            t.make_test_clip(&a, "testsrc2", 4.0, 1280, 720, fps)?;
            t.make_test_clip(&b, "mandelbrot", 4.0, 1280, 720, fps)?;
            let s = Session::new(t.probe(&a)?, t.probe(&b)?);
            let an = pipeline::analyze(&t, &s, &print_progress)?;
            let c = pipeline::direct(&cfg, DirectorKind::Builtin, &an, None, None, None, &print_progress)?;
            eprintln!();
            print_concepts(&c);
            let pick = &c[0];
            let g = GenSettings { style: pick.archetype, curve: pick.speed_curve, prompt: pick.prompt.clone(), duration: pick.recommended_duration_secs, ..Default::default() };
            let cancel = AtomicBool::new(false);
            let bridge = pipeline::generate(&t, &cfg, &s, &an, &g, &print_progress, &cancel)?;
            let opts = ExportOptions { format: ExportFormat::ProRes422, handles: 3, audio: true, folder: folder.clone(), out: Some(folder.join("bridge.mov")) };
            let files = pipeline::export(&t, &s, &bridge, &opts, &print_progress, &cancel)?;
            eprintln!();
            for f in files {
                println!("wrote {}", f.display());
            }
            Ok(())
        }
    }
}
