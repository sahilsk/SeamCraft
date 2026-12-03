//! In-app installer for the local Wan engine and models: downloads into the standard folder
//! (resumable, cancellable, with progress). Generation itself never touches the network.

use sc_core::{LocalWan, ProgressFn, WAN_DOWNLOADS};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// What is installed and what is still missing.
pub struct WanStatus {
    pub engine: Option<PathBuf>,
    pub missing_models: Vec<&'static str>,
    pub bytes_to_download: u64,
    /// A download was started earlier and can resume.
    pub partial: bool,
}

impl WanStatus {
    pub fn ready(&self) -> bool {
        self.engine.is_some() && self.missing_models.is_empty()
    }
}

pub fn status(cfg: &LocalWan) -> WanStatus {
    let r = cfg.resolved();
    let engine = Some(PathBuf::from(&r.engine_path)).filter(|p| !r.engine_path.is_empty() && p.is_file());
    let models = LocalWan::install_dir().join("models");
    let set = [&r.diffusion_model, &r.text_encoder, &r.clip_vision, &r.vae];
    let mut missing = Vec::new();
    let mut partial = false;
    let mut bytes = if engine.is_none() { 60_000_000 } else { 0 };
    for (d, path) in WAN_DOWNLOADS.iter().zip(set) {
        if path.is_empty() || !Path::new(path).is_file() {
            missing.push(d.label);
            let have = std::fs::metadata(models.join(format!("{}.part", d.file))).map(|m| m.len()).unwrap_or(0);
            partial |= have > 0;
            bytes += d.bytes.saturating_sub(have);
        }
    }
    WanStatus { engine, missing_models: missing, bytes_to_download: bytes, partial }
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(30)).timeout_read(Duration::from_secs(120)).build()
}

/// Download `url` to `dest`, resuming a `.part` file. `on` gets bytes written so far this call.
fn fetch(url: &str, dest: &Path, cancel: &AtomicBool, on: &mut dyn FnMut(u64)) -> Result<(), String> {
    let part = PathBuf::from(format!("{}.part", dest.to_string_lossy()));
    let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
    let mut req = agent().get(url).set("User-Agent", "SeamCraft");
    if have > 0 {
        req = req.set("Range", &format!("bytes={have}-"));
    }
    let resp = req.call().map_err(|e| format!("Download failed ({url}): {e}"))?;
    let append = have > 0 && resp.status() == 206;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(append)
        .truncate(!append)
        .open(&part)
        .map_err(|e| e.to_string())?;
    let mut r = resp.into_reader();
    let mut buf = vec![0u8; 1 << 20];
    let mut done = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Paused. Press Install again to resume where it stopped.".into());
        }
        let n = r.read(&mut buf).map_err(|e| format!("Download interrupted: {e}. Press Install again to resume."))?;
        if n == 0 {
            break;
        }
        f.write_all(&buf[..n]).map_err(|e| format!("Couldn't write the file (is the disk full?): {e}"))?;
        done += n as u64;
        on(done);
    }
    drop(f);
    std::fs::rename(&part, dest).map_err(|e| e.to_string())
}

fn engine_url() -> Result<String, String> {
    let v: serde_json::Value = agent()
        .get("https://api.github.com/repos/leejet/stable-diffusion.cpp/releases/latest")
        .set("User-Agent", "SeamCraft")
        .call()
        .map_err(|e| format!("Couldn't look up the engine release: {e}"))?
        .into_json()
        .map_err(|e| e.to_string())?;
    let want: &[&str] = if cfg!(target_os = "macos") {
        &["darwin", "arm64"]
    } else if cfg!(windows) {
        &["win", "avx2"]
    } else {
        &["linux"]
    };
    v["assets"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a["browser_download_url"].as_str())
        .find(|u| {
            let l = u.to_lowercase();
            l.ends_with(".zip") && want.iter().all(|w| l.contains(w))
        })
        .map(String::from)
        .ok_or_else(|| "No prebuilt engine for this computer in the latest release.".into())
}

fn unzip(zip: &Path, into: &Path) -> Result<(), String> {
    let ok = std::process::Command::new("unzip").arg("-qo").arg(zip).arg("-d").arg(into).status().map(|s| s.success()).unwrap_or(false)
        || std::process::Command::new("tar").arg("-xf").arg(zip).arg("-C").arg(into).status().map(|s| s.success()).unwrap_or(false);
    if ok { Ok(()) } else { Err("Couldn't unpack the engine archive.".into()) }
}

/// Install whatever is missing. Returns the install folder.
pub fn install(cfg: &LocalWan, progress: ProgressFn, cancel: &AtomicBool) -> Result<PathBuf, String> {
    install_parts(cfg, true, true, progress, cancel)
}

/// Install the engine and/or the models (only what's missing).
pub fn install_parts(cfg: &LocalWan, want_engine: bool, want_models: bool, progress: ProgressFn, cancel: &AtomicBool) -> Result<PathBuf, String> {
    let root = LocalWan::install_dir();
    let engine_dir = root.join("engine");
    let models = root.join("models");
    std::fs::create_dir_all(&engine_dir).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&models).map_err(|e| e.to_string())?;
    let st = status(cfg);
    let total = if want_models { st.bytes_to_download } else { 60_000_000 }.max(1);
    let mut base = 0u64;
    let gb = |b: u64| b as f64 / 1e9;
    if st.engine.is_none() && want_engine {
        progress(0.0, "Finding the prebuilt Wan engine (stable-diffusion.cpp)");
        let url = engine_url()?;
        let zip = engine_dir.join("sd-engine.zip");
        fetch(&url, &zip, cancel, &mut |d| progress((base + d) as f32 / total as f32, &format!("Engine: {:.0} MB", d as f64 / 1e6)))?;
        unzip(&zip, &engine_dir)?;
        let _ = std::fs::remove_file(&zip);
        let exe = if cfg!(windows) { "sd-cli.exe" } else { "sd-cli" };
        let cli = sc_core::find_file(&engine_dir, exe, 4).into_iter().next().ok_or("The engine archive had no sd-cli program.")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755));
        }
        #[cfg(target_os = "macos")]
        let _ = std::process::Command::new("xattr").args(["-dr", "com.apple.quarantine"]).arg(&engine_dir).status();
        base += 60_000_000;
    }
    let r = cfg.resolved();
    let set = [&r.diffusion_model, &r.text_encoder, &r.clip_vision, &r.vae];
    for (d, path) in WAN_DOWNLOADS.iter().zip(set) {
        if !want_models || (!path.is_empty() && Path::new(path).is_file()) {
            continue;
        }
        let dest = models.join(d.file);
        let already = std::fs::metadata(format!("{}.part", dest.to_string_lossy())).map(|m| m.len()).unwrap_or(0);
        let remaining = d.bytes.saturating_sub(already);
        fetch(d.url, &dest, cancel, &mut |done| {
            let f = (base + done.min(remaining)) as f32 / total as f32;
            progress(f.min(0.999), &format!("{}: {:.1} of {:.1} GB", d.label, gb(already + done), gb(d.bytes)));
        })?;
        base += remaining;
    }
    progress(1.0, if want_models { "Wan is installed" } else { "Engine installed" });
    Ok(root)
}
