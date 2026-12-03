//! Fast media engine: ffprobe/ffmpeg as subprocesses. Only the boundary seconds of each clip are
//! ever decoded; frames move through pipes as raw RGBA, never through temporary video files.

use image::RgbaImage;
use sc_core::{AudioInfo, ColorTags, ExportFormat, Rational, TargetSpec, VideoInfo};
use serde_json::Value;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};

#[derive(Clone, Debug)]
pub struct Tools {
    pub ffmpeg: PathBuf,
    pub ffprobe: PathBuf,
    pub version: String,
}

fn which(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(&exe)).find(|p| p.is_file())
}

fn try_version(bin: &Path) -> Option<String> {
    let out = Command::new(bin).arg("-version").stdin(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(text.lines().next().unwrap_or("ffmpeg").to_string())
}

impl Tools {
    /// Find ffmpeg and ffprobe: the configured path, PATH, then the usual install folders
    /// (apps started from the Finder don't see the shell's PATH).
    pub fn locate(configured: &str) -> Result<Tools, String> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if !configured.trim().is_empty() {
            candidates.push(PathBuf::from(configured.trim()));
        }
        if let Some(p) = which("ffmpeg") {
            candidates.push(p);
        }
        for p in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg", "C:\\ffmpeg\\bin\\ffmpeg.exe"] {
            candidates.push(PathBuf::from(p));
        }
        for ff in candidates {
            if let Some(version) = try_version(&ff) {
                let probe_name = if cfg!(windows) { "ffprobe.exe" } else { "ffprobe" };
                let ffprobe = ff.with_file_name(probe_name);
                let ffprobe = if ffprobe.is_file() { ffprobe } else { which("ffprobe").unwrap_or(ffprobe) };
                if try_version(&ffprobe).is_none() {
                    return Err(format!("Found ffmpeg at {} but not ffprobe next to it.", ff.display()));
                }
                return Ok(Tools { ffmpeg: ff, ffprobe, version });
            }
        }
        Err("ffmpeg was not found. Install it (macOS: `brew install ffmpeg`) or set its path in Settings.".into())
    }

    pub fn probe(&self, path: &Path) -> Result<VideoInfo, String> {
        let out = Command::new(&self.ffprobe)
            .args(["-v", "error", "-print_format", "json", "-show_streams", "-show_format"])
            .arg(path)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Couldn't run ffprobe: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "Couldn't read {}: {}",
                sc_core::file_name(path),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        let v: Value = serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())?;
        let streams = v["streams"].as_array().cloned().unwrap_or_default();
        let vs = streams
            .iter()
            .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"].as_i64() != Some(1))
            .ok_or_else(|| format!("{} has no video stream.", sc_core::file_name(path)))?;
        let as_ = streams.iter().find(|s| s["codec_type"] == "audio");
        let s = |val: &Value| val.as_str().map(|x| x.to_string());
        let fps = s(&vs["avg_frame_rate"])
            .and_then(|f| Rational::parse(&f))
            .or_else(|| s(&vs["r_frame_rate"]).and_then(|f| Rational::parse(&f)))
            .unwrap_or(Rational::new(30, 1));
        let duration = s(&vs["duration"])
            .and_then(|d| d.parse::<f64>().ok())
            .or_else(|| s(&v["format"]["duration"]).and_then(|d| d.parse::<f64>().ok()))
            .unwrap_or(0.0);
        let tag = |k: &str| s(&vs[k]).filter(|x| x != "unknown" && !x.is_empty());
        Ok(VideoInfo {
            path: path.to_path_buf(),
            width: vs["width"].as_u64().unwrap_or(0) as u32,
            height: vs["height"].as_u64().unwrap_or(0) as u32,
            fps,
            codec: s(&vs["codec_name"]).unwrap_or_else(|| "?".into()),
            duration,
            pix_fmt: s(&vs["pix_fmt"]).unwrap_or_default(),
            sar: s(&vs["sample_aspect_ratio"]).filter(|x| x != "0:1").unwrap_or_else(|| "1:1".into()),
            color: ColorTags {
                primaries: tag("color_primaries"),
                transfer: tag("color_transfer"),
                matrix: tag("color_space"),
                range: tag("color_range"),
            },
            audio: as_.map(|a| AudioInfo {
                codec: s(&a["codec_name"]).unwrap_or_default(),
                sample_rate: s(&a["sample_rate"]).and_then(|r| r.parse().ok()).unwrap_or(48000),
                channels: a["channels"].as_u64().unwrap_or(2) as u32,
            }),
        })
    }

    /// Scale-to-cover then centre-crop, so mismatched clips fit the target exactly.
    pub fn fit_filter(w: u32, h: u32) -> String {
        format!("scale={w}:{h}:force_original_aspect_ratio=increase:flags=bicubic,crop={w}:{h},setsar=1")
    }

    /// Decode frames from `start` (seconds) for at most `duration` seconds / `max_frames` frames,
    /// scaled to w×h. Uses input seeking, so only the requested window is decoded.
    pub fn frames(
        &self,
        path: &Path,
        start: f64,
        duration: Option<f64>,
        max_frames: Option<usize>,
        w: u32,
        h: u32,
        resample_fps: Option<Rational>,
    ) -> Result<Vec<RgbaImage>, String> {
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
        cmd.arg("-ss").arg(format!("{:.6}", start.max(0.0)));
        if let Some(d) = duration {
            cmd.arg("-t").arg(format!("{:.6}", d.max(0.001)));
        }
        cmd.arg("-i").arg(path);
        let mut vf = Self::fit_filter(w, h);
        if let Some(f) = resample_fps {
            vf = format!("fps={f},{vf}");
        }
        cmd.args(["-an", "-sn", "-vf", &vf]);
        if let Some(m) = max_frames {
            cmd.arg("-frames:v").arg(m.to_string());
        }
        cmd.args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"]);
        let out = cmd.stdin(Stdio::null()).output().map_err(|e| format!("Couldn't run ffmpeg: {e}"))?;
        if !out.status.success() {
            return Err(format!("ffmpeg couldn't read frames: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let size = (w * h * 4) as usize;
        Ok(out
            .stdout
            .chunks_exact(size)
            .filter_map(|c| RgbaImage::from_raw(w, h, c.to_vec()))
            .collect())
    }

    /// The single frame shown at time `t`.
    pub fn frame_at(&self, path: &Path, t: f64, w: u32, h: u32) -> Result<RgbaImage, String> {
        if let Some(f) = self.frames(path, t, None, Some(1), w, h, None)?.into_iter().next() {
            return Ok(f);
        }
        // Past the last decodable frame: take the last one of the final second.
        self.frames(path, (t - 1.0).max(0.0), Some(1.0 + 0.001), None, w, h, None)?
            .pop()
            .ok_or_else(|| format!("No frame at {t:.3}s in {}", sc_core::file_name(path)))
    }

    /// The `count` frames that end with the frame at `a_out` (inclusive).
    pub fn tail_burst(&self, v: &VideoInfo, a_out: f64, count: usize, w: u32, h: u32) -> Result<Vec<RgbaImage>, String> {
        let fs = v.fps.frame_secs();
        let start = (a_out - (count as f64 - 1.0) * fs).max(0.0);
        let mut f = self.frames(&v.path, start, Some(count as f64 * fs + fs * 0.5), Some(count), w, h, None)?;
        f.truncate(count);
        Ok(f)
    }

    /// The `count` frames that start with the frame at `b_in` (inclusive).
    pub fn head_burst(&self, v: &VideoInfo, b_in: f64, count: usize, w: u32, h: u32) -> Result<Vec<RgbaImage>, String> {
        self.frames(&v.path, b_in, None, Some(count), w, h, None)
    }

    pub fn open_sink(&self, out: &Path, fmt: ExportFormat, spec: &TargetSpec) -> Result<Sink, String> {
        if fmt == ExportFormat::PngSequence {
            std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
            return Ok(Sink::Png { dir: out.to_path_buf(), next: 0 });
        }
        if let Some(dir) = out.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        let (prim, trc, matrix) = spec.color.for_export();
        let scale_matrix = match matrix.as_str() {
            "bt2020nc" | "bt2020c" => "bt2020",
            "smpte170m" | "bt470bg" => "bt601",
            _ => "bt709",
        };
        let mut cmd = Command::new(&self.ffmpeg);
        cmd.args(["-y", "-hide_banner", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgba"])
            .arg("-s")
            .arg(format!("{}x{}", spec.width, spec.height))
            .arg("-framerate")
            .arg(spec.fps.to_string())
            .args(["-i", "-", "-vf"])
            .arg(format!("scale=out_color_matrix={scale_matrix}:out_range=tv,setparams=color_primaries={prim}:color_trc={trc}:colorspace={matrix}:range=tv"));
        match fmt {
            ExportFormat::ProRes422 | ExportFormat::ProRes422HQ => {
                let profile = if fmt == ExportFormat::ProRes422HQ { "3" } else { "2" };
                cmd.args(["-c:v", "prores_ks", "-profile:v", profile, "-vendor", "apl0", "-pix_fmt", "yuv422p10le"]);
            }
            ExportFormat::H264 => {
                cmd.args(["-c:v", "libx264", "-preset", "slow", "-crf", "14", "-pix_fmt", "yuv420p", "-movflags", "+faststart"]);
            }
            ExportFormat::H265 => {
                cmd.args(["-c:v", "libx265", "-preset", "medium", "-crf", "16", "-pix_fmt", "yuv420p10le", "-tag:v", "hvc1", "-x265-params", "log-level=error"]);
            }
            ExportFormat::PngSequence => unreachable!(),
        }
        cmd.arg("-color_primaries").arg(&prim).arg("-color_trc").arg(&trc).arg("-colorspace").arg(&matrix);
        cmd.arg("-r").arg(spec.fps.to_string()).arg(out);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Couldn't start ffmpeg: {e}"))?;
        let stdin = child.stdin.take().ok_or("no ffmpeg stdin")?;
        Ok(Sink::Pipe { child, stdin: Some(stdin), w: spec.width, h: spec.height, frames: 0 })
    }

    /// Crossfaded audio for the exported span. The bridge overlaps A's frames from `a_start`
    /// with B's frames from `b_in`; A's sound fades into B's over the bridge, and `handles`
    /// frames of untouched sound sit on each side.
    pub fn audio_bridge(
        &self,
        a: &VideoInfo,
        a_start: f64,
        b: &VideoInfo,
        b_in: f64,
        bridge_frames: usize,
        handles: usize,
        fps: Rational,
        out: &Path,
    ) -> Result<(), String> {
        if a.audio.is_none() || b.audio.is_none() {
            return Err("Both clips need a sound track for the audio bridge.".into());
        }
        let fs = fps.frame_secs();
        let d = bridge_frames as f64 * fs;
        let len_a = (handles + bridge_frames) as f64 * fs;
        let total = (bridge_frames + 2 * handles) as f64 * fs;
        let a_seg = (a_start - handles as f64 * fs).max(0.0);
        let b_start = b_in.max(0.0);
        let filter = format!(
            "[0:a]aresample=48000,aformat=channel_layouts=stereo[a0];[1:a]aresample=48000,aformat=channel_layouts=stereo[a1];\
             [a0][a1]acrossfade=d={d:.6}:c1=tri:c2=tri,apad=whole_dur={total:.6},atrim=0:{total:.6}[out]"
        );
        let status = Command::new(&self.ffmpeg)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-nostdin"])
            .arg("-ss").arg(format!("{a_seg:.6}")).arg("-t").arg(format!("{len_a:.6}")).arg("-i").arg(&a.path)
            .arg("-ss").arg(format!("{b_start:.6}")).arg("-t").arg(format!("{len_a:.6}")).arg("-i").arg(&b.path)
            .args(["-filter_complex", &filter, "-map", "[out]", "-c:a", "pcm_s24le"])
            .arg(out)
            .output()
            .map_err(|e| e.to_string())?;
        if !status.status.success() {
            return Err(format!("Audio bridge failed: {}", String::from_utf8_lossy(&status.stderr).trim()));
        }
        Ok(())
    }

    /// Stream `count` frames from `start` one at a time (for full-size bridges that shouldn't
    /// sit in memory all at once).
    pub fn reader(&self, path: &Path, start: f64, count: usize, w: u32, h: u32) -> Result<FrameReader, String> {
        let mut child = Command::new(&self.ffmpeg)
            .args(["-hide_banner", "-loglevel", "error", "-nostdin"])
            .arg("-ss")
            .arg(format!("{:.6}", start.max(0.0)))
            .arg("-i")
            .arg(path)
            .args(["-an", "-sn", "-vf", &Self::fit_filter(w, h)])
            .arg("-frames:v")
            .arg(count.to_string())
            .args(["-f", "rawvideo", "-pix_fmt", "rgba", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Couldn't run ffmpeg: {e}"))?;
        let stdout = child.stdout.take().ok_or("no ffmpeg output")?;
        Ok(FrameReader { child, stdout, w, h, last: None })
    }

    /// Decode every frame of a (short) generated video at w×h.
    pub fn decode_all(&self, path: &Path, w: u32, h: u32) -> Result<Vec<RgbaImage>, String> {
        self.frames(path, 0.0, None, None, w, h, None)
    }

    /// Make a synthetic test clip (used by tests and the CLI's `demo`).
    pub fn make_test_clip(&self, out: &Path, source: &str, secs: f64, w: u32, h: u32, fps: Rational) -> Result<(), String> {
        let src = format!("{source}=size={w}x{h}:rate={fps}");
        let status = Command::new(&self.ffmpeg)
            .args(["-y", "-hide_banner", "-loglevel", "error", "-nostdin", "-f", "lavfi", "-i", &src])
            .args(["-f", "lavfi", "-i", &format!("sine=frequency=330:duration={secs}")])
            .arg("-t").arg(format!("{secs}"))
            .args(["-vf", "setparams=color_primaries=bt709:color_trc=bt709:colorspace=bt709:range=tv"])
            .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest"])
            .args(["-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709"])
            .arg(out)
            .output()
            .map_err(|e| e.to_string())?;
        if status.status.success() {
            Ok(())
        } else {
            Err(String::from_utf8_lossy(&status.stderr).to_string())
        }
    }
}

/// Frames read one by one from ffmpeg. When the source runs out, the last frame repeats.
pub struct FrameReader {
    child: Child,
    stdout: std::process::ChildStdout,
    w: u32,
    h: u32,
    last: Option<RgbaImage>,
}

impl FrameReader {
    /// The next frame, and whether it is a real one (false = source ended, last frame repeated).
    pub fn next(&mut self) -> Option<(RgbaImage, bool)> {
        let mut buf = vec![0u8; (self.w * self.h * 4) as usize];
        match self.stdout.read_exact(&mut buf) {
            Ok(()) => {
                let img = RgbaImage::from_raw(self.w, self.h, buf)?;
                self.last = Some(img.clone());
                Some((img, true))
            }
            Err(_) => self.last.clone().map(|l| (l, false)),
        }
    }
}

impl Drop for FrameReader {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Where exported frames go: an ffmpeg encoder or a PNG folder.
pub enum Sink {
    Pipe { child: Child, stdin: Option<ChildStdin>, w: u32, h: u32, frames: usize },
    Png { dir: PathBuf, next: usize },
}

impl Sink {
    pub fn push(&mut self, img: &RgbaImage) -> Result<(), String> {
        match self {
            Sink::Pipe { stdin, w, h, frames, .. } => {
                if img.width() != *w || img.height() != *h {
                    return Err("Frame size changed during export.".into());
                }
                stdin
                    .as_mut()
                    .ok_or("encoder closed")?
                    .write_all(img.as_raw())
                    .map_err(|e| format!("Encoder stopped: {e}"))?;
                *frames += 1;
                Ok(())
            }
            Sink::Png { dir, next } => {
                let p = dir.join(format!("frame_{:05}.png", *next));
                img.save(&p).map_err(|e| e.to_string())?;
                *next += 1;
                Ok(())
            }
        }
    }
    pub fn finish(self) -> Result<usize, String> {
        match self {
            Sink::Pipe { mut child, stdin, frames, .. } => {
                drop(stdin);
                let mut err = String::new();
                if let Some(mut e) = child.stderr.take() {
                    let _ = e.read_to_string(&mut err);
                }
                let st = child.wait().map_err(|e| e.to_string())?;
                if st.success() {
                    Ok(frames)
                } else {
                    Err(format!("Encoding failed: {}", err.trim()))
                }
            }
            Sink::Png { next, .. } => Ok(next),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boundary_bursts_and_export_match_spec() {
        let Ok(t) = Tools::locate("") else { return };
        let dir = std::env::temp_dir().join("sc-media-test");
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("a.mp4");
        t.make_test_clip(&clip, "testsrc2", 3.0, 320, 180, Rational::new(30000, 1001)).unwrap();
        let info = t.probe(&clip).unwrap();
        assert_eq!(info.fps, Rational::new(30000, 1001));
        assert_eq!((info.width, info.height), (320, 180));
        let tail = t.tail_burst(&info, info.last_frame_time(), 16, 160, 90).unwrap();
        assert_eq!(tail.len(), 16);
        let head = t.head_burst(&info, 0.0, 16, 160, 90).unwrap();
        assert_eq!(head.len(), 16);
        let spec = TargetSpec::from_clip(&info);
        let out = dir.join("out.mov");
        let mut sink = t.open_sink(&out, ExportFormat::ProRes422, &spec).unwrap();
        let f = t.frame_at(&clip, 1.0, 320, 180).unwrap();
        for _ in 0..12 {
            sink.push(&f).unwrap();
        }
        assert_eq!(sink.finish().unwrap(), 12);
        let o = t.probe(&out).unwrap();
        assert_eq!(o.fps, Rational::new(30000, 1001));
        assert_eq!(o.codec, "prores");
    }
}
