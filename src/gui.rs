//! The SeamCraft window: clips on the left, the loop preview in the centre, creative direction,
//! generation and export on the right.

use crate::pipeline::{self, Analysis, Bridge, ExportOptions, GenSettings, Preview, Session};
use eframe::egui::{
    self, pos2, vec2, Align, Color32, ColorImage, CornerRadius, Layout, Margin, Rect, RichText, Sense, Stroke, StrokeKind,
    TextureHandle, TextureOptions, Vec2,
};
use image::RgbaImage;
use sc_core::*;
use sc_media::Tools;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;

const BG: Color32 = Color32::from_rgb(22, 25, 26);
const PANEL: Color32 = Color32::from_rgb(27, 31, 32);
const CARD: Color32 = Color32::from_rgb(34, 39, 41);
const CARD_HI: Color32 = Color32::from_rgb(43, 49, 51);
const BORDER: Color32 = Color32::from_rgb(52, 59, 61);
const BLUE: Color32 = Color32::from_rgb(47, 106, 163);
const TEAL: Color32 = Color32::from_rgb(58, 167, 157);
const ORANGE: Color32 = Color32::from_rgb(239, 122, 76);
const TEXT: Color32 = Color32::from_rgb(232, 236, 236);
const MUTED: Color32 = Color32::from_rgb(139, 149, 151);
/// The logo artwork's own backdrop, so it sits seamlessly on the preview area.
const LOGO_BG: Color32 = Color32::from_rgb(28, 32, 32);
const LOGO: &[u8] = include_bytes!("../assets/logo.png");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Slot {
    A,
    B,
}

enum Msg {
    Probed(Slot, Result<VideoInfo, String>),
    Thumb(Slot, f64, Result<RgbaImage, String>),
    Analyzed(String, Arc<Analysis>),
    Progress(f32, String),
    Concepts(Result<Vec<TransitionConcept>, String>),
    Generated(Result<(Bridge, Preview), String>),
    Exported(Result<Vec<PathBuf>, String>),
    WanInstalled(Result<PathBuf, String>),
}

#[derive(Default)]
struct ClipState {
    info: Option<VideoInfo>,
    loading: bool,
    error: Option<String>,
    point: f64,
    thumb: Option<TextureHandle>,
    thumb_for: f64,
    thumb_due: Option<f64>,
}

struct Job {
    label: String,
    progress: f32,
    msg: String,
    cancel: Arc<AtomicBool>,
}

struct PreviewState {
    frames: Vec<ColorImage>,
    a_len: usize,
    bridge_len: usize,
    b_len: usize,
    fps: f64,
    tex: TextureHandle,
    shown: usize,
    pos: f64,
    playing: bool,
}

struct Shot {
    path: PathBuf,
    frame: u32,
    requested: bool,
}

pub struct SeamApp {
    cfg: Config,
    tools: Result<Tools, String>,
    logo: TextureHandle,
    logo_size: Vec2,
    a: ClipState,
    b: ClipState,
    match_b: bool,
    analysis: Option<(String, Arc<Analysis>)>,
    director: DirectorKind,
    idea: String,
    refine_text: String,
    concepts: Vec<TransitionConcept>,
    selected: Option<usize>,
    gen: GenSettings,
    format: ExportFormat,
    handles: bool,
    handle_count: usize,
    audio: bool,
    job: Option<Job>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    bridge: Option<Bridge>,
    bridge_key: Option<String>,
    preview: Option<PreviewState>,
    compare: bool,
    wipe: f32,
    status: String,
    last_export: Option<Vec<PathBuf>>,
    settings_open: bool,
    draft: Config,
    keys: HashMap<String, String>,
    settings_msg: String,
    shot: Option<Shot>,
    card_rects: [Rect; 2],
    /// Clips given on the command line (`seamcraft --a x.mp4 --b y.mp4`), loaded on the first frame.
    pending: Vec<(Slot, PathBuf)>,
    /// Scripted run (`--direct`, `--generate`): plan and/or generate as soon as both clips load.
    auto_direct: bool,
    auto_generate: bool,
    /// Cached Local Wan install state: (checked at, ready, bytes still to download, partly downloaded).
    wan: (f64, bool, u64, bool),
}

fn color_image(img: &RgbaImage) -> ColorImage {
    ColorImage::from_rgba_unmultiplied([img.width() as usize, img.height() as usize], img.as_raw())
}

fn card() -> egui::Frame {
    egui::Frame::new().fill(CARD).corner_radius(CornerRadius::same(10)).inner_margin(Margin::same(12)).stroke(Stroke::new(1.0_f32, BORDER))
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.add_space(6.0);
    ui.label(RichText::new(title).size(11.5).color(MUTED).strong());
    ui.add_space(2.0);
}

fn big_button(text: &str, fill: Color32, width: f32) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_string()).strong().size(15.0).color(Color32::WHITE))
        .fill(fill)
        .min_size(vec2(width, 38.0))
        .corner_radius(CornerRadius::same(8))
}

fn icon_data() -> egui::IconData {
    let logo = image::load_from_memory(LOGO).map(|i| i.to_rgba8()).unwrap_or_else(|_| RgbaImage::new(1, 1));
    let size = 256u32;
    let mut canvas = RgbaImage::from_pixel(size, size, image::Rgba([28, 32, 32, 255]));
    let w = 236u32;
    let h = (logo.height() as f32 * w as f32 / logo.width().max(1) as f32).round() as u32;
    let scaled = image::imageops::resize(&logo, w, h.max(1), image::imageops::FilterType::Lanczos3);
    image::imageops::overlay(&mut canvas, &scaled, ((size - w) / 2) as i64, ((size - h.min(size)) / 2) as i64);
    egui::IconData { rgba: canvas.into_raw(), width: size, height: size }
}

pub fn run(screenshot: Option<PathBuf>, open_a: Option<PathBuf>, open_b: Option<PathBuf>, direct: bool, generate: bool, generator: Option<ProviderKind>) {
    let mut vp = egui::ViewportBuilder::default()
        .with_title("SeamCraft")
        .with_app_id("seamcraft")
        .with_inner_size([1440.0, 900.0])
        .with_min_inner_size([1120.0, 720.0])
        .with_icon(icon_data());
    #[allow(unused_mut)]
    let mut opts = eframe::NativeOptions::default();
    if screenshot.is_some() {
        vp = vp.with_active(false);
        #[cfg(target_os = "windows")]
        {
            vp = vp.with_window_level(egui::WindowLevel::AlwaysOnBottom);
        }
        #[cfg(target_os = "macos")]
        {
            opts.event_loop_builder = Some(Box::new(|b| {
                use winit::platform::macos::EventLoopBuilderExtMacOS;
                b.with_activate_ignoring_other_apps(false);
            }));
        }
    }
    opts.viewport = vp;
    if let Err(e) = eframe::run_native("SeamCraft", opts, Box::new(move |cc| {
        let mut app = SeamApp::new(cc, screenshot);
        app.pending.extend(open_a.map(|p| (Slot::A, p)));
        app.pending.extend(open_b.map(|p| (Slot::B, p)));
        app.auto_direct = direct || generate;
        app.auto_generate = generate;
        if let Some(g) = generator {
            app.gen.provider = g;
        }
        Ok(Box::new(app))
    })) {
        eprintln!("SeamCraft couldn't open its window: {e}");
        std::process::exit(1);
    }
}

impl SeamApp {
    fn new(cc: &eframe::CreationContext, screenshot: Option<PathBuf>) -> Self {
        let ctx = &cc.egui_ctx;
        ctx.set_theme(egui::ThemePreference::Dark);
        let mut v = egui::Visuals::dark();
        v.panel_fill = PANEL;
        v.window_fill = PANEL;
        v.extreme_bg_color = Color32::from_rgb(18, 21, 22);
        v.faint_bg_color = CARD;
        v.selection.bg_fill = BLUE;
        v.selection.stroke = Stroke::new(1.0_f32, TEXT);
        v.hyperlink_color = TEAL;
        v.window_stroke = Stroke::new(1.0_f32, BORDER);
        v.override_text_color = Some(TEXT);
        for w in [&mut v.widgets.inactive, &mut v.widgets.hovered, &mut v.widgets.active, &mut v.widgets.open] {
            w.corner_radius = CornerRadius::same(6);
        }
        v.widgets.inactive.bg_fill = CARD_HI;
        v.widgets.inactive.weak_bg_fill = CARD_HI;
        v.widgets.hovered.weak_bg_fill = Color32::from_rgb(55, 63, 66);
        v.widgets.hovered.bg_fill = Color32::from_rgb(55, 63, 66);
        v.widgets.active.weak_bg_fill = BLUE;
        v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, BORDER);
        ctx.set_visuals_of(egui::Theme::Dark, v);
        ctx.all_styles_mut(|s| {
            s.spacing.item_spacing = vec2(8.0, 7.0);
            s.spacing.button_padding = vec2(10.0, 5.0);
            use egui::{FontId, TextStyle};
            s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Button, FontId::proportional(14.0));
            s.text_styles.insert(TextStyle::Small, FontId::proportional(11.5));
            s.text_styles.insert(TextStyle::Heading, FontId::proportional(19.0));
        });
        let logo_img = image::load_from_memory(LOGO).map(|i| i.to_rgba8()).unwrap_or_else(|_| RgbaImage::new(2, 1));
        let logo_size = vec2(logo_img.width() as f32, logo_img.height() as f32);
        let logo = ctx.load_texture("logo", color_image(&logo_img), TextureOptions::LINEAR);
        let cfg = Config::load();
        let tools = Tools::locate(&cfg.ffmpeg_path);
        let (tx, rx) = channel();
        let status = match &tools {
            Ok(t) => format!("Ready · {}", t.version.split(" Copyright").next().unwrap_or("ffmpeg")),
            Err(e) => e.clone(),
        };
        let provider = cfg.provider;
        let gen = GenSettings { provider, ..Default::default() };
        SeamApp {
            director: cfg.director,
            draft: cfg.clone(),
            cfg,
            tools,
            logo,
            logo_size,
            a: ClipState::default(),
            b: ClipState::default(),
            match_b: false,
            analysis: None,
            idea: String::new(),
            refine_text: String::new(),
            concepts: Vec::new(),
            selected: None,
            gen,
            format: ExportFormat::ProRes422,
            handles: true,
            handle_count: 5,
            audio: true,
            job: None,
            tx,
            rx,
            bridge: None,
            bridge_key: None,
            preview: None,
            compare: false,
            wipe: 0.5,
            status,
            last_export: None,
            settings_open: false,
            keys: HashMap::new(),
            settings_msg: String::new(),
            shot: screenshot.map(|path| Shot { path, frame: 0, requested: false }),
            card_rects: [Rect::NOTHING; 2],
            pending: Vec::new(),
            auto_direct: false,
            auto_generate: false,
            wan: (-10.0, false, 0, false),
        }
    }

    fn clip(&mut self, s: Slot) -> &mut ClipState {
        match s {
            Slot::A => &mut self.a,
            Slot::B => &mut self.b,
        }
    }

    fn session(&self) -> Option<Session> {
        let (a, b) = (self.a.info.clone()?, self.b.info.clone()?);
        let spec = if self.match_b { TargetSpec::from_clip(&b) } else { TargetSpec::from_clip(&a) };
        Some(Session { a, b, a_out: self.a.point, b_in: self.b.point, spec })
    }

    fn session_key(s: &Session) -> String {
        format!("{}|{:.4}|{}|{:.4}|{}x{}@{}", s.a.path.display(), s.a_out, s.b.path.display(), s.b_in, s.spec.width, s.spec.height, s.spec.fps)
    }

    fn busy(&self) -> bool {
        self.job.is_some()
    }

    fn load_clip(&mut self, slot: Slot, path: PathBuf, ctx: &egui::Context) {
        let Ok(tools) = self.tools.clone() else {
            self.status = "ffmpeg is needed to read clips: set it in Settings.".into();
            return;
        };
        let c = self.clip(slot);
        c.loading = true;
        c.error = None;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Probed(slot, tools.probe(&path)));
            ctx.request_repaint();
        });
    }

    fn request_thumb(&mut self, slot: Slot, ctx: &egui::Context) {
        let Ok(tools) = self.tools.clone() else { return };
        let c = self.clip(slot);
        let Some(info) = c.info.clone() else { return };
        let t = c.point;
        c.thumb_due = None;
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let w = 480u32;
            let h = ((w as f32 * info.height as f32 / info.width.max(1) as f32) / 2.0).round() as u32 * 2;
            let r = tools.frame_at(&info.path, t, w, h.max(2));
            let _ = tx.send(Msg::Thumb(slot, t, r));
            ctx.request_repaint();
        });
    }

    fn start_job<F>(&mut self, label: &str, ctx: &egui::Context, work: F)
    where
        F: FnOnce(&Sender<Msg>, &(dyn Fn(f32, &str) + Sync), &AtomicBool) + Send + 'static,
    {
        let cancel = Arc::new(AtomicBool::new(false));
        self.job = Some(Job { label: label.into(), progress: 0.0, msg: "Starting…".into(), cancel: cancel.clone() });
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let txp = tx.clone();
            let ctxp = ctx.clone();
            let progress = move |f: f32, m: &str| {
                let _ = txp.send(Msg::Progress(f, m.to_string()));
                ctxp.request_repaint();
            };
            work(&tx, &progress, &cancel);
            ctx.request_repaint();
        });
    }

    /// Analysis for the current session (cached), computed inside a worker.
    fn analysis_for(&self, s: &Session) -> Option<Arc<Analysis>> {
        let key = Self::session_key(s);
        self.analysis.as_ref().filter(|(k, _)| *k == key).map(|(_, a)| a.clone())
    }

    fn run_director(&mut self, ctx: &egui::Context, refine: bool) {
        let (Some(s), Ok(tools)) = (self.session(), self.tools.clone()) else { return };
        let cached = self.analysis_for(&s);
        let cfg = self.cfg.clone();
        let kind = self.director;
        let idea = Some(self.idea.clone());
        let (notes, prev) = if refine {
            (Some(self.refine_text.clone()), self.selected.and_then(|i| self.concepts.get(i).cloned()))
        } else {
            (None, None)
        };
        let label = if refine { "Refining" } else if self.idea.trim().is_empty() { "Auto-Director" } else { "Directing your idea" };
        self.start_job(label, ctx, move |tx, progress, _cancel| {
            let key = Self::session_key(&s);
            let an = match cached {
                Some(a) => a,
                None => match pipeline::analyze(&tools, &s, progress) {
                    Ok(a) => {
                        let a = Arc::new(a);
                        let _ = tx.send(Msg::Analyzed(key, a.clone()));
                        a
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::Concepts(Err(e)));
                        return;
                    }
                },
            };
            let r = pipeline::direct(&cfg, kind, &an, idea, notes, prev, &|f, m| progress(0.5 + f * 0.5, m));
            let _ = tx.send(Msg::Concepts(r));
        });
    }

    fn run_generate(&mut self, ctx: &egui::Context) {
        let (Some(s), Ok(tools)) = (self.session(), self.tools.clone()) else { return };
        let cached = self.analysis_for(&s);
        let cfg = self.cfg.clone();
        let mut g = self.gen.clone();
        if g.prompt.trim().is_empty() {
            g.prompt = format!("{}. {}", g.style.label(), g.style.blurb());
        }
        self.bridge_key = Some(Self::session_key(&s));
        self.start_job("Generating", ctx, move |tx, progress, cancel| {
            let key = Self::session_key(&s);
            let an = match cached {
                Some(a) => a,
                None => match pipeline::analyze(&tools, &s, &|f, m| progress(f * 0.15, m)) {
                    Ok(a) => {
                        let a = Arc::new(a);
                        let _ = tx.send(Msg::Analyzed(key, a.clone()));
                        a
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::Generated(Err(e)));
                        return;
                    }
                },
            };
            let r = pipeline::generate(&tools, &cfg, &s, &an, &g, &|f, m| progress(0.15 + f * 0.75, m), cancel).and_then(|b| {
                progress(0.93, "Building the loop preview");
                let p = pipeline::preview(&tools, &s, &b, 640)?;
                Ok((b, p))
            });
            let _ = tx.send(Msg::Generated(r));
        });
    }

    fn run_export(&mut self, ctx: &egui::Context) {
        let (Some(s), Ok(tools), Some(bridge)) = (self.session(), self.tools.clone(), self.bridge.clone()) else { return };
        let opts = ExportOptions {
            format: self.format,
            handles: if self.handles { self.handle_count } else { 0 },
            audio: self.audio && s.a.audio.is_some() && s.b.audio.is_some(),
            folder: PathBuf::from(&self.cfg.export_dir),
            out: None,
        };
        self.start_job("Exporting", ctx, move |tx, progress, cancel| {
            let _ = tx.send(Msg::Exported(pipeline::export(&tools, &s, &bridge, &opts, progress, cancel)));
        });
    }

    fn refresh_wan(&mut self, now: f64) {
        if now - self.wan.0 > 2.0 {
            let st = sc_ai::wan_setup::status(&self.cfg.local_wan);
            self.wan = (now, st.ready(), st.bytes_to_download, st.partial);
        }
    }

    fn run_wan_install(&mut self, ctx: &egui::Context) {
        let cfg = self.cfg.local_wan.clone();
        self.start_job("Installing Wan", ctx, move |tx, progress, cancel| {
            let _ = tx.send(Msg::WanInstalled(sc_ai::wan_setup::install(&cfg, progress, cancel)));
        });
    }

    /// The "use it with Wan" card: install state, one-click install, and the steps.
    fn wan_card(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let now = ui.input(|i| i.time);
        self.refresh_wan(now);
        let (_, ready, bytes, partial) = self.wan;
        let installing = self.job.as_ref().map(|j| j.label == "Installing Wan").unwrap_or(false);
        egui::Frame::new().fill(Color32::from_rgb(30, 36, 37)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(10)).stroke(Stroke::new(1.0_f32, if ready { TEAL } else { ORANGE })).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if ready {
                ui.label(RichText::new("✔ Wan is installed and runs fully offline").strong().color(TEAL));
                ui.label(RichText::new("Each AI bridge takes a few minutes on this computer. Your clips never leave it.").size(12.0).color(MUTED));
            } else {
                ui.label(RichText::new("Use the Wan AI model").strong());
                ui.label(RichText::new(format!("One-time setup: downloads the Wan engine and its best-quality models (about {:.0} GB) into {}. After that, no internet is needed.", (bytes as f64 / 1e9).max(0.1), short_path(&LocalWan::install_dir().to_string_lossy()))).size(12.0).color(MUTED));
                let w = ui.available_width();
                let label = if installing { "Installing…" } else if partial { "Resume Wan install" } else { "Install Wan" };
                if ui.add_enabled(!self.busy(), big_button(label, BLUE, w)).clicked() {
                    self.run_wan_install(ctx);
                }
            }
            ui.add_space(2.0);
            for (i, step) in [
                "Install Wan (once).",
                "Load Clip A and Clip B on the left.",
                "Type your idea or press Auto for suggestions.",
                "Keep Generator on \"Local Wan\" and press Generate bridge.",
                "Watch the loop preview, then Export.",
            ]
            .iter()
            .enumerate()
            {
                let done = i == 0 && ready;
                ui.label(RichText::new(format!("{} {}", if done { "✔".to_string() } else { format!("{}.", i + 1) }, step)).size(12.0).color(if done { TEAL } else { TEXT }));
            }
        });
    }

    fn handle_messages(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Probed(slot, r) => {
                    let c = self.clip(slot);
                    c.loading = false;
                    match r {
                        Ok(info) => {
                            c.point = if slot == Slot::A { info.last_frame_time() } else { 0.0 };
                            c.info = Some(info);
                            c.thumb = None;
                            c.thumb_due = Some(0.0);
                            self.status = format!("Loaded Clip {:?}", slot);
                        }
                        Err(e) => c.error = Some(e),
                    }
                }
                Msg::Thumb(slot, t, r) => {
                    if let Ok(img) = r {
                        let ci = color_image(&img);
                        let c = self.clip(slot);
                        match &mut c.thumb {
                            Some(tex) => tex.set(ci, TextureOptions::LINEAR),
                            None => c.thumb = Some(ctx.load_texture(format!("thumb{slot:?}"), ci, TextureOptions::LINEAR)),
                        }
                        c.thumb_for = t;
                    }
                }
                Msg::Analyzed(key, an) => self.analysis = Some((key, an)),
                Msg::Progress(f, msg) => {
                    if let Some(j) = &mut self.job {
                        j.progress = f;
                        j.msg = msg;
                    }
                }
                Msg::Concepts(r) => {
                    self.job = None;
                    match r {
                        Ok(c) => {
                            self.status = format!("The Director Brain proposed {} option(s).", c.len());
                            self.concepts = c;
                            self.select_concept(0);
                            self.refine_text.clear();
                        }
                        Err(e) => self.status = e,
                    }
                }
                Msg::Generated(r) => {
                    self.job = None;
                    match r {
                        Ok((b, p)) => {
                            self.status = format!("Bridge ready: {} frames via {}.", b.n, b.provider_name);
                            self.bridge = Some(b);
                            let frames: Vec<ColorImage> = p.frames.iter().map(color_image).collect();
                            if let Some(first) = frames.first().cloned() {
                                let tex = ctx.load_texture("preview", first, TextureOptions::LINEAR);
                                let mut pv = PreviewState { frames, a_len: p.a_len, bridge_len: p.bridge_len, b_len: p.b_len, fps: p.fps, tex, shown: usize::MAX, pos: 0.0, playing: true };
                                if self.shot.is_some() {
                                    pv.pos = (p.a_len + p.bridge_len * 9 / 20) as f64;
                                    pv.playing = false;
                                }
                                self.preview = Some(pv);
                                self.compare = false;
                            }
                        }
                        Err(e) => self.status = e,
                    }
                }
                Msg::WanInstalled(r) => {
                    self.job = None;
                    self.wan.0 = -10.0;
                    match r {
                        Ok(dir) => {
                            self.gen.provider = ProviderKind::LocalWan;
                            self.status = format!("Wan is installed in {}. It now runs offline for every AI bridge.", short_path(&dir.to_string_lossy()));
                        }
                        Err(e) => self.status = e,
                    }
                }
                Msg::Exported(r) => {
                    self.job = None;
                    match r {
                        Ok(files) => {
                            self.status = format!("Saved {}", files.first().map(|f| file_name(f)).unwrap_or_default());
                            self.last_export = Some(files);
                        }
                        Err(e) => self.status = e,
                    }
                }
            }
        }
    }

    fn select_concept(&mut self, i: usize) {
        if let Some(c) = self.concepts.get(i) {
            self.selected = Some(i);
            self.gen.style = c.archetype;
            self.gen.curve = c.speed_curve;
            self.gen.prompt = c.prompt.clone();
            self.gen.duration = c.recommended_duration_secs.clamp(1.5, 3.5);
        }
    }

    // ------------------------------------------------------------------------------------- UI

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_centered(|ui| {
            let h = 34.0;
            let w = h * self.logo_size.x / self.logo_size.y.max(1.0);
            let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            ui.painter().image(self.logo.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            ui.add_space(4.0);
            ui.label(RichText::new("Seam").size(22.0).strong().color(TEXT));
            ui.add_space(-8.0);
            ui.label(RichText::new("Craft").size(22.0).color(TEAL));
            ui.add_space(12.0);
            ui.label(RichText::new("Cinematic bridge clips for seamless cuts").color(MUTED));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("⚙  Settings").clicked() {
                    self.draft = self.cfg.clone();
                    self.keys.clear();
                    self.settings_msg.clear();
                    self.settings_open = true;
                }
                let (txt, col) = match &self.tools {
                    Ok(_) => ("ffmpeg ready", TEAL),
                    Err(_) => ("ffmpeg missing", ORANGE),
                };
                ui.label(RichText::new(txt).color(col).size(12.5));
                let gen = self.gen.provider;
                let mode = if gen.is_cloud() { ("☁ cloud generator", MUTED) } else { ("🔒 offline", TEAL) };
                ui.label(RichText::new(mode.0).color(mode.1).size(12.5));
            });
        });
    }

    fn clip_card(&mut self, ui: &mut egui::Ui, slot: Slot, ctx: &egui::Context) {
        let (name, role, color) = match slot {
            Slot::A => ("CLIP A", "outgoing", BLUE),
            Slot::B => ("CLIP B", "incoming", TEAL),
        };
        let signals = self.analysis.as_ref().map(|(_, a)| if slot == Slot::A { a.a_sig.clone() } else { a.b_sig.clone() });
        let resp = card().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 10.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 5.0, color);
                ui.label(RichText::new(name).strong().size(13.0));
                ui.label(RichText::new(role).color(MUTED).size(12.0));
                if self.clip(slot).info.is_some() {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.small_button("Replace").clicked() {
                            if let Some(p) = pick_video() {
                                self.load_clip(slot, p, ctx);
                            }
                        }
                    });
                }
            });
            let c = self.clip(slot);
            if c.info.is_none() {
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 116.0), Sense::click());
                let hovered = resp.hovered();
                let p = ui.painter();
                p.rect_filled(r, CornerRadius::same(8), if hovered { CARD_HI } else { Color32::from_rgb(29, 33, 35) });
                let s = Stroke::new(1.2_f32, if hovered { color } else { BORDER });
                let pts = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
                for w in pts.windows(2) {
                    p.extend(egui::Shape::dashed_line(&[w[0], w[1]], s, 6.0, 4.0));
                }
                let text = if c.loading { "Reading clip…".to_string() } else { "Drop a video here\nor click to browse".to_string() };
                p.text(r.center() - vec2(0.0, 8.0), egui::Align2::CENTER_CENTER, "⬇", egui::FontId::proportional(22.0), color);
                p.text(r.center() + vec2(0.0, 26.0), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(13.0), MUTED);
                if let Some(e) = &c.error {
                    ui.label(RichText::new(e).color(ORANGE).size(12.0));
                }
                if resp.clicked() {
                    if let Some(p) = pick_video() {
                        self.load_clip(slot, p, ctx);
                    }
                }
                return;
            }
            let info = c.info.clone().unwrap();
            ui.label(RichText::new(info.file_name()).strong());
            ui.label(RichText::new(info.summary()).color(MUTED).size(12.0));
            ui.label(
                RichText::new(format!(
                    "{} · {}",
                    info.color.label(),
                    info.audio.as_ref().map(|a| format!("audio {} Hz", a.sample_rate)).unwrap_or("no audio".into())
                ))
                .color(MUTED)
                .size(12.0),
            );
            // Boundary frame with motion arrow and anchors.
            let w = ui.available_width();
            let h = w * info.height as f32 / info.width.max(1) as f32;
            let (r, _) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
            let p = ui.painter();
            p.rect_filled(r, CornerRadius::same(6), Color32::BLACK);
            if let Some(t) = &c.thumb {
                p.image(t.id(), r, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            }
            p.rect_stroke(r, CornerRadius::same(6), Stroke::new(1.5_f32, color), StrokeKind::Inside);
            let tag = if slot == Slot::A { "A_out" } else { "B_in" };
            let tag_r = Rect::from_min_size(r.left_top() + vec2(6.0, 6.0), vec2(48.0, 18.0));
            p.rect_filled(tag_r, CornerRadius::same(4), color);
            p.text(tag_r.center(), egui::Align2::CENTER_CENTER, tag, egui::FontId::proportional(11.5), Color32::WHITE);
            if let Some(sig) = &signals {
                let (cx, cy) = (-sig.motion_x, -sig.motion_y);
                let len = (cx * cx + cy * cy).sqrt();
                if len > 0.002 {
                    let d = vec2(cx, cy) / len * (r.width() * 0.18);
                    let from = r.center() - d * 0.5;
                    p.arrow(from, d, Stroke::new(3.0_f32, ORANGE));
                }
                let mark = |p: &egui::Painter, a: (f32, f32, f32), fill: Color32| {
                    let pt = pos2(r.left() + a.0 * r.width(), r.top() + a.1 * r.height());
                    p.circle_stroke(pt, 7.0, Stroke::new(2.0_f32, fill));
                };
                mark(p, sig.bright_anchor, Color32::from_rgb(255, 214, 102));
                mark(p, sig.dark_anchor, Color32::from_rgb(120, 140, 255));
                let lab = Rect::from_min_size(pos2(r.left() + 6.0, r.bottom() - 24.0), vec2(r.width() - 12.0, 18.0));
                p.rect_filled(lab, CornerRadius::same(4), Color32::from_black_alpha(170));
                p.text(lab.left_center() + vec2(6.0, 0.0), egui::Align2::LEFT_CENTER, format!("camera {}", sig.camera), egui::FontId::proportional(11.5), TEXT);
            }
            // Scrubber over the boundary window.
            let fs = info.fps.frame_secs();
            let last = info.last_frame_time();
            let (lo, hi) = if slot == Slot::A { ((last - 10.0).max(0.0), last) } else { (0.0, last.min(10.0)) };
            let now = ui.input(|i| i.time);
            let c = self.clip(slot);
            let mut point = c.point;
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(if slot == Slot::A { "Out-point" } else { "In-point" }).size(12.0).color(MUTED));
                ui.label(RichText::new(timecode(point, info.fps)).monospace().color(TEXT));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("▶").on_hover_text("One frame later").clicked() {
                        point = (point + fs).min(hi);
                    }
                    if ui.small_button("◀").on_hover_text("One frame earlier").clicked() {
                        point = (point - fs).max(lo);
                    }
                });
            });
            ui.spacing_mut().slider_width = ui.available_width() - 8.0;
            ui.add(egui::Slider::new(&mut point, lo..=hi).show_value(false));
            ui.label(
                RichText::new(if slot == Slot::A {
                    "Where A ends. A keeps playing right up to here, under the bridge."
                } else {
                    "Where B starts. B is already playing from here, under the bridge."
                })
                .size(11.0)
                .color(MUTED),
            );
            let c = self.clip(slot);
            if (point - c.point).abs() > 1e-9 {
                c.point = point;
                c.thumb_due = Some(now + 0.12);
            }
        });
        self.card_rects[if slot == Slot::A { 0 } else { 1 }] = resp.response.rect;
    }

    fn left_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            section(ui, "CLIPS");
            self.clip_card(ui, Slot::A, ctx);
            ui.add_space(4.0);
            self.clip_card(ui, Slot::B, ctx);
            section(ui, "OUTPUT MATCHES");
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut self.match_b, false, "Clip A");
                    ui.selectable_value(&mut self.match_b, true, "Clip B");
                });
                match self.session() {
                    Some(s) => {
                        ui.label(RichText::new(s.spec.label()).size(12.5));
                        if let Some(m) = s.mismatch() {
                            ui.label(RichText::new(format!("Clips differ ({m}). The boundary frames are scaled and centre-cropped to fit.")).size(12.0).color(ORANGE));
                        }
                    }
                    None => {
                        ui.label(RichText::new("Size, exact frame rate and colour space follow the chosen clip.").size(12.0).color(MUTED));
                    }
                }
            });
        });
    }

    fn right_panel(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let ready = self.session().is_some() && self.tools.is_ok();
        let busy = self.busy();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            section(ui, "CREATIVE DIRECTION");
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::TextEdit::multiline(&mut self.idea)
                        .hint_text("Describe how you want this transition to look (optional)… e.g. “the grass turns into bushes as I walk forward”")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY),
                );
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("director")
                        .width(ui.available_width() - 122.0)
                        .selected_text(RichText::new(self.director.label()).size(12.5))
                        .show_ui(ui, |ui| {
                            for d in DirectorKind::ALL {
                                ui.selectable_value(&mut self.director, d, d.label());
                            }
                        });
                    let label = if self.idea.trim().is_empty() { "Auto ✨" } else { "Direct ✨" };
                    if ui.add_enabled(ready && !busy, big_button(label, ORANGE, 88.0)).on_hover_text("Analyse the cut and plan transitions").clicked() {
                        self.run_director(ctx, false);
                    }
                });
                if !ready {
                    ui.label(RichText::new("Load both clips to start.").size(12.0).color(MUTED));
                } else if self.idea.trim().is_empty() {
                    ui.label(RichText::new("Leave it blank and the Auto-Director proposes 3 motivated transitions.").size(12.0).color(MUTED));
                }
            });

            if !self.concepts.is_empty() {
                section(ui, "DIRECTOR BRAIN SUGGESTIONS");
                let mut clicked = None;
                for (i, c) in self.concepts.iter().enumerate() {
                    let sel = self.selected == Some(i);
                    let fr = egui::Frame::new()
                        .fill(if sel { CARD_HI } else { CARD })
                        .corner_radius(CornerRadius::same(10))
                        .inner_margin(Margin::same(10))
                        .stroke(Stroke::new(if sel { 1.5_f32 } else { 1.0 }, if sel { ORANGE } else { BORDER }));
                    let r = fr
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(&c.title).strong());
                                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                    ui.label(RichText::new(format!("{:.1}s", c.recommended_duration_secs)).size(11.5).color(MUTED));
                                });
                            });
                            ui.horizontal_wrapped(|ui| {
                                chip(ui, c.archetype.label(), BLUE);
                                if !c.variation.is_empty() {
                                    chip(ui, &c.variation, CARD_HI);
                                }
                                chip(ui, c.speed_curve.slug(), Color32::from_rgb(90, 64, 52));
                            });
                            if !c.why.is_empty() {
                                ui.label(RichText::new(&c.why).size(12.0).color(MUTED));
                            }
                        })
                        .response;
                    if r.interact(Sense::click()).clicked() {
                        clicked = Some(i);
                    }
                    ui.add_space(2.0);
                }
                if let Some(i) = clicked {
                    self.select_concept(i);
                }
                if self.selected.is_some() {
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut self.refine_text).hint_text("Tweak it: “faster at the midpoint”, “keep the camera low”…").desired_width(ui.available_width() - 72.0));
                        if ui.add_enabled(ready && !busy && !self.refine_text.trim().is_empty(), egui::Button::new("Refine")).clicked() {
                            self.run_director(ctx, true);
                        }
                    });
                }
            }

            section(ui, "TRANSITION");
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                                ui.label(RichText::new("Generator").size(12.0).color(MUTED));
                egui::ComboBox::from_id_salt("provider").width(ui.available_width() - 26.0).selected_text(self.gen.provider.label()).show_ui(ui, |ui| {
                    ui.selectable_value(&mut self.gen.provider, ProviderKind::LocalWan, ProviderKind::LocalWan.label());
                    ui.selectable_value(&mut self.gen.provider, ProviderKind::OfflineFx, ProviderKind::OfflineFx.label());
                    ui.separator();
                    egui::CollapsingHeader::new(RichText::new("Other generators (cloud, need a key)").size(12.5).color(MUTED))
                        .default_open(self.gen.provider.is_cloud())
                        .show(ui, |ui| {
                            for p in ProviderKind::ALL.into_iter().filter(|p| p.is_cloud()) {
                                ui.selectable_value(&mut self.gen.provider, p, p.label());
                            }
                        });
                });
                if self.gen.provider == ProviderKind::LocalWan {
                    self.wan_card(ui, ctx);
                } else {
                    let (note, col) = provider_status(&self.cfg, self.gen.provider);
                    ui.label(RichText::new(note).size(12.0).color(col));
                    if self.gen.provider == ProviderKind::OfflineFx {
                        if ui.link(RichText::new("Want AI-generated transitions? Use the Wan model").size(12.0)).clicked() {
                            self.gen.provider = ProviderKind::LocalWan;
                        }
                    }
                }
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    for s in Style::ALL {
                        let sel = self.gen.style == s;
                        let b = egui::Button::new(RichText::new(s.label()).size(12.0).color(if sel { Color32::WHITE } else { TEXT }))
                            .fill(if sel { BLUE } else { CARD_HI })
                            .corner_radius(CornerRadius::same(12));
                        if ui.add(b).on_hover_text(s.blurb()).clicked() {
                            self.gen.style = s;
                        }
                    }
                });
                ui.add_space(4.0);
                ui.label(RichText::new("Cinematography prompt").size(12.0).color(MUTED));
                ui.add(egui::TextEdit::multiline(&mut self.gen.prompt).hint_text("Filled in by the Director Brain — or write your own.").desired_rows(4).desired_width(f32::INFINITY));
                ui.add_space(4.0);
                ui.label(RichText::new("Speed ramp").size(12.0).color(MUTED));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("curve").width(ui.available_width() - 26.0).selected_text(self.gen.curve.label()).show_ui(ui, |ui| {
                        for c in SpeedCurve::ALL {
                            ui.selectable_value(&mut self.gen.curve, c, c.label());
                        }
                    });
                });
                curve_plot(ui, self.gen.curve);
                ui.label(RichText::new("Both clips keep playing at real speed through the bridge; the ramp shapes how fast the transition moves.").size(11.5).color(MUTED));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Length").size(12.0).color(MUTED));
                    ui.spacing_mut().slider_width = 150.0;
                    ui.add(egui::Slider::new(&mut self.gen.duration, 1.5..=3.5).step_by(0.1).suffix(" s"));
                    if let Some(s) = self.session() {
                        ui.label(RichText::new(format!("{} frames", pipeline::span(&s, self.gen.duration).n)).size(12.0).color(MUTED));
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.gen.color_match, "Colour match");
                    ui.checkbox(&mut self.gen.grain_match, "Grain match");
                });
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Peak blur").size(12.0).color(MUTED));
                    ui.spacing_mut().slider_width = 110.0;
                    ui.add(egui::Slider::new(&mut self.gen.motion_blur, 0.0..=0.1).show_value(false));
                    ui.label(RichText::new("Seed").size(12.0).color(MUTED));
                    ui.add(egui::DragValue::new(&mut self.gen.seed).range(0..=999_999));
                    if ui.small_button("🎲").clicked() {
                        self.gen.seed = (ui.input(|i| i.time) * 7919.0) as u64 % 999_999;
                    }
                });
                ui.add_space(4.0);
                let w = ui.available_width();
                let wan_missing = self.gen.provider == ProviderKind::LocalWan && !self.wan.1;
                if ui.add_enabled(ready && !busy && !wan_missing, big_button("Generate bridge", ORANGE, w)).on_disabled_hover_text(if wan_missing { "Install Wan first (just above)." } else { "Load both clips first." }).clicked() {
                    self.run_generate(ctx);
                }
            });

            if let Some(j) = &self.job {
                ui.add_space(4.0);
                card().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(RichText::new(&j.label).strong());
                    ui.add(egui::ProgressBar::new(j.progress.clamp(0.0, 1.0)).text(RichText::new(&j.msg).size(12.0)).fill(BLUE));
                    let stop = if j.label == "Installing Wan" { "Pause (resume any time)" } else { "Cancel" };
                    if ui.button(stop).clicked() {
                        j.cancel.store(true, Ordering::Relaxed);
                    }
                });
            }

            section(ui, "EXPORT");
            card().show(ui, |ui| {
                ui.set_width(ui.available_width());
                egui::ComboBox::from_id_salt("format").width(ui.available_width() - 26.0).selected_text(self.format.label()).show_ui(ui, |ui| {
                    for f in ExportFormat::ALL {
                        ui.selectable_value(&mut self.format, f, f.label());
                    }
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.handles, "Alignment handles");
                    ui.add_enabled(self.handles, egui::DragValue::new(&mut self.handle_count).range(2..=5).suffix(" frames"));
                });
                let has_audio = self.session().map(|s| s.a.audio.is_some() && s.b.audio.is_some()).unwrap_or(true);
                ui.add_enabled(has_audio, egui::Checkbox::new(&mut self.audio, "Crossfaded audio track (.wav)"));
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Saving to").size(12.0).color(MUTED));
                    ui.label(RichText::new(short_path(&self.cfg.export_dir)).size(12.0));
                    if ui.small_button("Change…").clicked() {
                        if let Some(d) = rfd::FileDialog::new().set_directory(&self.cfg.export_dir).pick_folder() {
                            self.cfg.export_dir = d.to_string_lossy().to_string();
                            let _ = self.cfg.save();
                        }
                    }
                });
                let stale = self.bridge.is_some() && self.session().map(|s| Some(Self::session_key(&s)) != self.bridge_key).unwrap_or(false);
                if stale {
                    ui.label(RichText::new("The cut points changed since this bridge was made: generate again.").size(12.0).color(ORANGE));
                }
                let w = ui.available_width();
                if ui.add_enabled(self.bridge.is_some() && !busy && !stale, big_button("Export bridge clip", TEAL, w)).clicked() {
                    self.run_export(ctx);
                }
                let n = self.bridge.as_ref().map(|b| b.n).or_else(|| self.session().map(|s| pipeline::span(&s, self.gen.duration).n)).unwrap_or(48);
                ui.label(RichText::new(pipeline::placement(n, if self.handles { self.handle_count } else { 0 })).size(11.5).color(MUTED));
                if let Some(files) = &self.last_export {
                    for f in files {
                        ui.label(RichText::new(format!("✔ {}", file_name(f))).size(12.0).color(TEAL));
                    }
                    if let Some(f) = files.first() {
                        if ui.small_button("Show in folder").clicked() {
                            reveal(f);
                        }
                    }
                }
            });
            ui.add_space(12.0);
        });
    }

    fn center(&mut self, ui: &mut egui::Ui) {
        let full = ui.available_rect_before_wrap();
        let bar_h = 74.0;
        let view = Rect::from_min_max(full.min + vec2(16.0, 16.0), pos2(full.max.x - 16.0, full.max.y - bar_h - 10.0));
        let p = ui.painter().clone();
        p.rect_filled(view, CornerRadius::same(12), LOGO_BG);
        p.rect_stroke(view, CornerRadius::same(12), Stroke::new(1.0_f32, BORDER), StrokeKind::Inside);
        let aspect = self.session().map(|s| s.spec.width as f32 / s.spec.height.max(1) as f32).unwrap_or(16.0 / 9.0);
        let fit = |r: Rect| {
            let (w, h) = if r.width() / r.height() > aspect { (r.height() * aspect, r.height()) } else { (r.width(), r.width() / aspect) };
            Rect::from_center_size(r.center(), vec2(w, h))
        };
        let inner = fit(view.shrink(14.0));
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let dt = ui.input(|i| i.stable_dt as f64).min(0.1);

        let both = self.a.thumb.is_some() && self.b.thumb.is_some();
        if both && (self.compare || self.preview.is_none()) {
            let split = inner.left() + inner.width() * self.wipe;
            let (ta, tb) = (self.a.thumb.as_ref().unwrap(), self.b.thumb.as_ref().unwrap());
            p.image(ta.id(), Rect::from_min_max(inner.min, pos2(split, inner.max.y)), Rect::from_min_max(pos2(0.0, 0.0), pos2(self.wipe, 1.0)), Color32::WHITE);
            p.image(tb.id(), Rect::from_min_max(pos2(split, inner.min.y), inner.max), Rect::from_min_max(pos2(self.wipe, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
            p.line_segment([pos2(split, inner.top()), pos2(split, inner.bottom())], Stroke::new(2.0_f32, ORANGE));
            badge(&p, inner.left_top() + vec2(10.0, 10.0), "A_out", BLUE);
            badge(&p, pos2(inner.right() - 60.0, inner.top() + 10.0), "B_in", TEAL);
            if self.preview.is_none() {
                let r = Rect::from_center_size(pos2(inner.center().x, inner.bottom() - 30.0), vec2(470.0, 34.0));
                p.rect_filled(r, CornerRadius::same(17), Color32::from_black_alpha(190));
                p.text(r.center(), egui::Align2::CENTER_CENTER, "The cut: A_out | B_in. Direct and generate the bridge.", egui::FontId::proportional(13.5), TEXT);
            }
        } else if let Some(pv) = &mut self.preview {
            if pv.playing {
                pv.pos += dt * pv.fps;
                ui.ctx().request_repaint();
            }
            let n = pv.frames.len().max(1);
            let idx = (pv.pos as usize) % n;
            if idx != pv.shown {
                pv.tex.set(pv.frames[idx].clone(), TextureOptions::LINEAR);
                pv.shown = idx;
            }
            p.rect_filled(inner, CornerRadius::ZERO, Color32::BLACK);
            p.image(pv.tex.id(), inner, uv, Color32::WHITE);
            let (label, col) = if idx < pv.a_len {
                ("CLIP A", BLUE)
            } else if idx < pv.a_len + pv.bridge_len {
                ("BRIDGE", ORANGE)
            } else {
                ("CLIP B", TEAL)
            };
            badge(&p, inner.left_top() + vec2(10.0, 10.0), label, col);
        } else {
            // Empty state.
            let h = (view.height() * 0.22).min(150.0);
            let w = h * self.logo_size.x / self.logo_size.y.max(1.0);
            let lr = Rect::from_center_size(view.center() - vec2(0.0, h * 0.55), vec2(w, h));
            p.image(self.logo.id(), lr, uv, Color32::WHITE);
            let ty = lr.bottom() + 34.0;
            p.text(pos2(view.center().x - 4.0, ty), egui::Align2::RIGHT_CENTER, "Seam", egui::FontId::proportional(36.0), TEXT);
            p.text(pos2(view.center().x - 4.0, ty), egui::Align2::LEFT_CENTER, "Craft", egui::FontId::proportional(36.0), TEAL);
            p.text(pos2(view.center().x, ty + 40.0), egui::Align2::CENTER_CENTER, "Drop Clip A and Clip B to build a seamless bridge", egui::FontId::proportional(16.0), MUTED);
            let steps = ["1  Pick the cut frames", "2  Direct the transition", "3  Generate, polish & export"];
            let sw = 214.0;
            let total = sw * 3.0 + 24.0;
            for (i, s) in steps.iter().enumerate() {
                let r = Rect::from_min_size(pos2(view.center().x - total / 2.0 + i as f32 * (sw + 12.0), ty + 72.0), vec2(sw, 34.0));
                p.rect_filled(r, CornerRadius::same(17), CARD);
                p.rect_stroke(r, CornerRadius::same(17), Stroke::new(1.0_f32, [BLUE, ORANGE, TEAL][i]), StrokeKind::Inside);
                p.text(r.center(), egui::Align2::CENTER_CENTER, *s, egui::FontId::proportional(13.5), TEXT);
            }
        }

        // Transport + timeline.
        let bar = Rect::from_min_max(pos2(view.left(), view.bottom() + 10.0), pos2(view.right(), full.max.y - 8.0));
        let mut ui2 = ui.new_child(egui::UiBuilder::new().max_rect(bar).layout(Layout::left_to_right(Align::Center)));
        let has_preview = self.preview.is_some();
        ui2.horizontal(|ui| {
            if let Some(pv) = &mut self.preview {
                let label = if pv.playing { "⏸ Pause" } else { "▶ Play" };
                if ui.add(egui::Button::new(label).min_size(vec2(84.0, 30.0))).clicked() {
                    pv.playing = !pv.playing;
                }
            } else {
                ui.add_enabled(false, egui::Button::new("▶ Play").min_size(vec2(84.0, 30.0)));
            }
            let can_compare = self.a.thumb.is_some() && self.b.thumb.is_some();
            ui.add_enabled_ui(can_compare, |ui| {
                ui.toggle_value(&mut self.compare, "A | B wipe");
            });
            if self.compare {
                ui.add(egui::Slider::new(&mut self.wipe, 0.0..=1.0).show_value(false));
            }
            // Timeline.
            let tl_w = ui.available_width() - 8.0;
            let (r, resp) = ui.allocate_exact_size(vec2(tl_w.max(60.0), 30.0), Sense::click_and_drag());
            let pp = ui.painter();
            pp.rect_filled(r, CornerRadius::same(6), CARD);
            if let Some(pv) = &mut self.preview {
                let n = pv.frames.len().max(1) as f32;
                let seg = |start: usize, len: usize| Rect::from_min_max(pos2(r.left() + r.width() * start as f32 / n, r.top()), pos2(r.left() + r.width() * (start + len) as f32 / n, r.bottom()));
                pp.rect_filled(seg(0, pv.a_len), CornerRadius::same(6), BLUE.gamma_multiply(0.75));
                pp.rect_filled(seg(pv.a_len, pv.bridge_len), CornerRadius::same(2), ORANGE);
                pp.rect_filled(seg(pv.a_len + pv.bridge_len, pv.b_len), CornerRadius::same(6), TEAL.gamma_multiply(0.75));
                pp.text(seg(0, pv.a_len).center(), egui::Align2::CENTER_CENTER, "A tail", egui::FontId::proportional(12.0), Color32::WHITE);
                pp.text(seg(pv.a_len, pv.bridge_len).center(), egui::Align2::CENTER_CENTER, "bridge", egui::FontId::proportional(12.0), Color32::WHITE);
                pp.text(seg(pv.a_len + pv.bridge_len, pv.b_len).center(), egui::Align2::CENTER_CENTER, "B head", egui::FontId::proportional(12.0), Color32::WHITE);
                let x = r.left() + r.width() * ((pv.pos as usize % pv.frames.len().max(1)) as f32 + 0.5) / n;
                pp.line_segment([pos2(x, r.top() - 3.0), pos2(x, r.bottom() + 3.0)], Stroke::new(2.0_f32, Color32::WHITE));
                if let Some(pos) = resp.interact_pointer_pos() {
                    pv.pos = (((pos.x - r.left()) / r.width()).clamp(0.0, 0.999) * n) as f64;
                    pv.playing = false;
                }
            } else {
                pp.text(r.center(), egui::Align2::CENTER_CENTER, if has_preview { "" } else { "Loop preview:  last 2 s of A  +  bridge  +  first 2 s of B" }, egui::FontId::proportional(12.5), MUTED);
            }
        });
    }

    fn settings_window(&mut self, ctx: &egui::Context) {
        if !self.settings_open {
            return;
        }
        let mut open = true;
        let mut save = false;
        egui::Window::new("Settings").open(&mut open).collapsible(false).resizable(true).default_size([620.0, 640.0]).show(ctx, |ui| {
            egui::ScrollArea::vertical().max_height(560.0).show(ui, |ui| {
                let d = &mut self.draft;
                section(ui, "MEDIA");
                path_row(ui, "ffmpeg program (blank = find it)", &mut d.ffmpeg_path, false);
                path_row(ui, "Save bridges to", &mut d.export_dir, true);

                section(ui, "LOCAL WAN FLF2V — FULLY OFFLINE");
                ui.label(RichText::new("Runs Wan 2.1 First-Last-Frame-to-Video on this computer through stable-diffusion.cpp (Metal on Mac, Vulkan/CUDA elsewhere). Weights are read only from these files; nothing is sent anywhere, and the engine is closed after each bridge so its memory is freed.").size(12.0).color(MUTED));
                ui.label(RichText::new(format!("Leave a path blank to use the files scripts/setup-local-wan.sh installs in {}.", short_path(&LocalWan::install_dir().to_string_lossy()))).size(12.0).color(MUTED));
                let w = &mut d.local_wan;
                path_row(ui, "Engine (stable-diffusion.cpp sd-cli)", &mut w.engine_path, false);
                path_row(ui, "Diffusion model (.gguf)", &mut w.diffusion_model, false);
                path_row(ui, "Text encoder (UMT5)", &mut w.text_encoder, false);
                path_row(ui, "CLIP vision encoder", &mut w.clip_vision, false);
                path_row(ui, "Wan VAE", &mut w.vae, false);
                ui.horizontal(|ui| {
                    ui.label("Size");
                    ui.add(egui::DragValue::new(&mut w.width).range(256..=1920).speed(16));
                    ui.label("×");
                    ui.add(egui::DragValue::new(&mut w.height).range(256..=1920).speed(16));
                    ui.label("Frames");
                    let mut f = w.frames;
                    if ui.add(egui::DragValue::new(&mut f).range(5..=121).speed(4)).changed() {
                        w.frames = wan_frame_count(f);
                    }
                    ui.label(RichText::new("(4n+1)").color(MUTED).size(12.0));
                });
                ui.horizontal(|ui| {
                    ui.label("Steps");
                    ui.add(egui::DragValue::new(&mut w.steps).range(4..=60));
                    ui.label("CFG");
                    ui.add(egui::DragValue::new(&mut w.cfg_scale).range(1.0..=12.0).speed(0.1));
                    ui.label("Flow shift");
                    ui.add(egui::DragValue::new(&mut w.flow_shift).range(1.0..=12.0).speed(0.1));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut w.vae_tiling, "VAE tiling (saves GPU memory)");
                    ui.checkbox(&mut w.offload_to_cpu, "Offload weights to RAM");
                });
                ui.horizontal(|ui| {
                    ui.label("Extra engine arguments");
                    ui.add(egui::TextEdit::singleline(&mut w.extra_args).desired_width(f32::INFINITY));
                });
                match w.check() {
                    Ok(()) => ui.label(RichText::new("✔ All model files found").color(TEAL).size(12.0)),
                    Err(_) => ui.label(RichText::new("Not installed yet: pick \"Local Wan\" as the Generator and press Install Wan.").color(MUTED).size(12.0)),
                };

                section(ui, "DIRECTOR BRAIN (VISION MODELS)");
                for (kind, ep) in [(DirectorKind::Anthropic, &mut d.anthropic), (DirectorKind::OpenAi, &mut d.openai), (DirectorKind::Gemini, &mut d.gemini)] {
                    endpoint_rows(ui, kind.label(), ep, kind.secret_name().unwrap(), &mut self.keys, "");
                }
                egui::CollapsingHeader::new(RichText::new("OTHER GENERATORS (CLOUD VIDEO SERVICES)").size(11.5).color(MUTED).strong()).default_open(false).show(ui, |ui| {
                for (kind, ep) in [(ProviderKind::Kling, &mut d.kling), (ProviderKind::Luma, &mut d.luma), (ProviderKind::Runway, &mut d.runway), (ProviderKind::Veo, &mut d.veo), (ProviderKind::GenericRest, &mut d.rest)] {
                    let hint = if kind == ProviderKind::Kling { "ACCESS_KEY:SECRET_KEY" } else { "" };
                    endpoint_rows(ui, kind.label(), ep, kind.secret_name().unwrap(), &mut self.keys, hint);
                }
                });
                ui.label(RichText::new(format!("Settings: {} · keys go to the system keychain.", short_path(&Config::path().to_string_lossy()))).size(11.5).color(MUTED));
            });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.add(big_button("Save", TEAL, 120.0)).clicked() {
                    save = true;
                }
                ui.label(RichText::new(&self.settings_msg).size(12.0).color(MUTED));
            });
        });
        if save {
            let mut msgs = Vec::new();
            for (name, val) in self.keys.drain() {
                if !val.trim().is_empty() {
                    match Secrets::set(&name, &val) {
                        Ok(w) => msgs.push(format!("{name} key saved to {w}")),
                        Err(e) => msgs.push(format!("{name}: {e}")),
                    }
                }
            }
            self.draft.director = self.director;
            self.draft.provider = self.gen.provider;
            self.cfg = self.draft.clone();
            match self.cfg.save() {
                Ok(_) => msgs.insert(0, "Saved.".into()),
                Err(e) => msgs.insert(0, format!("Couldn't save: {e}")),
            }
            self.tools = Tools::locate(&self.cfg.ffmpeg_path);
            self.settings_msg = msgs.join(" · ");
        }
        if !open {
            self.settings_open = false;
        }
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let (dropped, pos) = ctx.input(|i| (i.raw.dropped_files.clone(), i.pointer.latest_pos()));
        let paths: Vec<PathBuf> = dropped.into_iter().filter_map(|f| f.path).collect();
        if paths.is_empty() {
            return;
        }
        if paths.len() >= 2 {
            self.load_clip(Slot::A, paths[0].clone(), ctx);
            self.load_clip(Slot::B, paths[1].clone(), ctx);
            return;
        }
        let p = paths[0].clone();
        let slot = match pos {
            Some(pt) if self.card_rects[1].contains(pt) => Slot::B,
            Some(pt) if self.card_rects[0].contains(pt) => Slot::A,
            _ if self.a.info.is_none() => Slot::A,
            _ => Slot::B,
        };
        self.load_clip(slot, p, ctx);
    }

    fn screenshot_tick(&mut self, ctx: &egui::Context) {
        let Some(shot) = &mut self.shot else { return };
        shot.frame += 1;
        ctx.request_repaint();
        let waiting = self.job.is_some()
            || self.auto_direct
            || self.auto_generate
            || !self.pending.is_empty()
            || self.a.loading
            || self.b.loading
            || self.a.thumb_due.is_some()
            || self.b.thumb_due.is_some();
        let Some(shot) = &mut self.shot else { return };
        if shot.frame >= 120 && !shot.requested && (!waiting || shot.frame > 1500) {
            shot.requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(egui::UserData::default()));
        }
        let shots: Vec<Arc<ColorImage>> = ctx.input(|i| {
            i.raw.events.iter().filter_map(|e| if let egui::Event::Screenshot { image, .. } = e { Some(image.clone()) } else { None }).collect()
        });
        if let Some(img) = shots.first() {
            let [w, h] = img.size;
            let bytes: Vec<u8> = img.pixels.iter().flat_map(|c| c.to_array()).collect();
            let code = match RgbaImage::from_raw(w as u32, h as u32, bytes) {
                Some(rgba) => {
                    if let Some(dir) = shot.path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    match rgba.save(&shot.path) {
                        Ok(()) => 0,
                        Err(e) => {
                            eprintln!("Couldn't save screenshot: {e}");
                            1
                        }
                    }
                }
                None => 1,
            };
            std::process::exit(code);
        }
        if shot.frame > 2400 {
            eprintln!("No screenshot arrived.");
            std::process::exit(1);
        }
    }
}

impl eframe::App for SeamApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        for (slot, p) in std::mem::take(&mut self.pending) {
            self.load_clip(slot, p, ctx);
        }
        self.handle_messages(ctx);
        self.handle_drops(ctx);
        let clips_ready = self.a.info.is_some() && self.b.info.is_some();
        if self.auto_direct && clips_ready && !self.busy() {
            self.auto_direct = false;
            self.run_director(ctx, false);
        } else if self.auto_generate && !self.auto_direct && !self.busy() && !self.concepts.is_empty() {
            self.auto_generate = false;
            self.run_generate(ctx);
        }
        let now = ctx.input(|i| i.time);
        for slot in [Slot::A, Slot::B] {
            if let Some(due) = self.clip(slot).thumb_due {
                if now >= due {
                    self.request_thumb(slot, ctx);
                } else {
                    ctx.request_repaint_after(std::time::Duration::from_millis(40));
                }
            }
        }
        if self.busy() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        egui::TopBottomPanel::top("top").exact_height(58.0).frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(16, 8)).stroke(Stroke::new(1.0_f32, BORDER))).show(ctx, |ui| self.top_bar(ui));
        egui::TopBottomPanel::bottom("status").exact_height(28.0).frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::symmetric(16, 5))).show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&self.status).size(12.0).color(MUTED));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("SeamCraft {} · saving to {}", env!("CARGO_PKG_VERSION"), short_path(&self.cfg.export_dir))).size(12.0).color(MUTED));
                });
            });
        });
        egui::SidePanel::left("clips").exact_width(330.0).resizable(false).frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::same(12))).show(ctx, |ui| self.left_panel(ui, ctx));
        egui::SidePanel::right("direct").exact_width(380.0).resizable(false).frame(egui::Frame::new().fill(PANEL).inner_margin(Margin::same(12))).show(ctx, |ui| self.right_panel(ui, ctx));
        egui::CentralPanel::default().frame(egui::Frame::new().fill(BG)).show(ctx, |ui| self.center(ui));
        self.settings_window(ctx);
        self.screenshot_tick(ctx);
    }
}

fn chip(ui: &mut egui::Ui, text: &str, fill: Color32) {
    egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(9)).inner_margin(Margin::symmetric(7, 2)).show(ui, |ui| {
        ui.label(RichText::new(text).size(11.0).color(Color32::WHITE));
    });
}

fn badge(p: &egui::Painter, at: egui::Pos2, text: &str, fill: Color32) {
    let r = Rect::from_min_size(at, vec2(8.0 + text.len() as f32 * 8.0, 22.0));
    p.rect_filled(r, CornerRadius::same(5), fill);
    p.text(r.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(12.0), Color32::WHITE);
}

fn curve_plot(ui: &mut egui::Ui, c: SpeedCurve) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(6), Color32::from_rgb(26, 30, 31));
    let pts: Vec<egui::Pos2> = (0..=60)
        .map(|i| {
            let t = i as f32 / 60.0;
            pos2(r.left() + 6.0 + t * (r.width() - 12.0), r.bottom() - 5.0 - c.apply(t) * (r.height() - 10.0))
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(2.0_f32, ORANGE)));
    // Speed (shaded): where the motion blur goes.
    for i in 0..30 {
        let t = (i as f32 + 0.5) / 30.0;
        let v = c.relative_speed(t);
        let x = r.left() + 6.0 + t * (r.width() - 12.0);
        p.line_segment([pos2(x, r.bottom() - 3.0), pos2(x, r.bottom() - 3.0 - v * 8.0)], Stroke::new(3.0_f32, BLUE.gamma_multiply(0.7)));
    }
}

fn provider_status(cfg: &Config, p: ProviderKind) -> (String, Color32) {
    match p {
        ProviderKind::OfflineFx => ("Procedural transitions rendered right here — instant and private.".into(), TEAL),
        ProviderKind::LocalWan => match cfg.local_wan.check() {
            Ok(()) => (format!("🔒 Air-gapped: Wan runs on this computer ({}×{}, {} frames).", cfg.local_wan.width, cfg.local_wan.height, cfg.local_wan.frames), TEAL),
            Err(_) => (
                format!(
                    "Not installed on this computer yet. Press Install Wan (prebuilt engine + about 26 GB of models into {}). Until then the built-in FX are used.",
                    short_path(&LocalWan::install_dir().to_string_lossy())
                ),
                ORANGE,
            ),
        },
        k => {
            if k.secret_name().map(Secrets::has).unwrap_or(false) {
                ("Key saved. The two boundary frames and the prompt are sent to this service.".into(), MUTED)
            } else {
                ("Paste this service's API key in Settings.".into(), ORANGE)
            }
        }
    }
}

fn endpoint_rows(ui: &mut egui::Ui, title: &str, ep: &mut Endpoint, secret: &str, keys: &mut HashMap<String, String>, hint: &str) {
    ui.add_space(2.0);
    ui.label(RichText::new(title).strong().size(13.0));
    egui::Grid::new(format!("ep-{secret}")).num_columns(2).spacing([8.0, 4.0]).show(ui, |ui| {
        ui.label(RichText::new("Address").size(12.0).color(MUTED));
        ui.add(egui::TextEdit::singleline(&mut ep.base_url).desired_width(420.0));
        ui.end_row();
        ui.label(RichText::new("Model").size(12.0).color(MUTED));
        ui.add(egui::TextEdit::singleline(&mut ep.model).desired_width(420.0));
        ui.end_row();
        ui.label(RichText::new("API key").size(12.0).color(MUTED));
        let has = Secrets::has(secret);
        let entry = keys.entry(secret.to_string()).or_default();
        let h = if has { "•••••••• saved (type to replace)".to_string() } else if hint.is_empty() { "paste key".into() } else { hint.to_string() };
        ui.add(egui::TextEdit::singleline(entry).password(true).hint_text(h).desired_width(420.0));
        ui.end_row();
    });
}

fn path_row(ui: &mut egui::Ui, label: &str, value: &mut String, folder: bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(12.0).color(MUTED));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.small_button("Browse…").clicked() {
                let picked = if folder { rfd::FileDialog::new().pick_folder() } else { rfd::FileDialog::new().pick_file() };
                if let Some(p) = picked {
                    *value = p.to_string_lossy().to_string();
                }
            }
            ui.add(egui::TextEdit::singleline(value).desired_width(ui.available_width()));
        });
    });
}

fn pick_video() -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_title("Choose a video clip")
        .add_filter("Video", &["mp4", "mov", "mxf", "mkv", "m4v", "avi", "webm", "mts", "m2ts", "braw", "r3d"])
        .add_filter("Any file", &["*"])
        .pick_file()
}

fn short_path(p: &str) -> String {
    let home = home().to_string_lossy().to_string();
    if !home.is_empty() && p.starts_with(&home) {
        format!("~{}", &p[home.len()..])
    } else {
        p.to_string()
    }
}

fn reveal(p: &std::path::Path) {
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg("-R").arg(p).spawn();
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(format!("/select,{}", p.display())).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(p.parent().unwrap_or(p)).spawn();
}
