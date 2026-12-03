# SeamCraft — Product Specification

SeamCraft makes **one short bridge clip** (1.5–3.5 s) that joins the end of Clip A to the start of
Clip B, Benn TK / Sam Kolder style: physically motivated motion, visual anchors and aggressive
speed-ramping, never a generic crossfade. The source videos are never decoded or re-encoded in full.

## 1. Workflow

1. **Zero full-decode ingest.** Drop Clip A (outgoing) and Clip B (incoming); any length, any size.
   `ffprobe` reads size, exact rational frame rate (e.g. `30000/1001`), codec, duration, colour tags
   and audio.
2. **Boundary scrubbing.** Scrub only the last 10 s of A and the first 10 s of B, frame by frame, to
   pick the exact out-point `A_out` and in-point `B_in`. Both frames are shown live.
3. **Motion & anchor analysis (pure Rust).** On the last 16 frames of A and first 16 of B:
   camera momentum (block-matching optical flow → pan / tilt / push / static), brightest and darkest
   anchors, horizon line, centre darkness ("portal" candidate), sky-on-top, palette, exposure,
   contrast, warmth, grain level. Motion arrows and anchors are drawn on the boundary frames.
4. **Director Brain.** A contact sheet (4 tail frames of A over 4 head frames of B) plus the measured
   signals go to a vision model with the **Filmmaker Transition Playbook**:
   - *Guided mode*: the editor types an idea ("the grass turns into bushes as I walk forward"). The
     Director follows it faithfully, grounds it in the real frames, keeps A's momentum, and returns
     1–3 variations (subtle/realistic, stylised/dynamic).
   - *Auto-Director*: with no idea, it proposes the 3 best-motivated archetypes:
     **portal_zoom_morph, shape_match_morph, whip_pan_momentum, sky_luma_reveal,
     passing_object_wipe** (plus light_leak / glitch / dissolve as fallbacks).
   - *Refinement*: edit the prompt directly or type a tweak ("faster at the midpoint", "keep the
     camera low"); the Director revises the selected option.
   - Every option is structured JSON: `archetype`, `rationale`, `cinematography_prompt`,
     `speed_curve`, `recommended_duration_secs`, `camera_tags`, `variation`.
   - A **built-in offline director** applies the same playbook to the measurements with no network.
5. **Bridge synthesis.** Both clips keep playing underneath (see §3). Generators:
   - **Built-in offline FX** (default, instant, private): procedural versions of every archetype.
   - **Local Wan 2.1/2.2 FLF2V — air-gapped**: stable-diffusion.cpp with quantised GGUF weights,
     UMT5 text encoder, CLIP-vision and the Wan VAE, all read from local paths only; Metal / Vulkan /
     CUDA; VAE tiling and CPU offload; valid `4n+1` frame counts at native sizes; the engine runs per
     bridge so weights leave RAM/VRAM as soon as it finishes. Nothing leaves the computer.
   - **Direct cloud APIs** (paste a key in Settings): Kling, Luma Ray, Runway, Google Veo, or any REST
     service with `start_image` + `end_image` → `video_url` / `status_url`.
   - No ComfyUI, Python or workflow tools are needed.
6. **Creator Polish (pure Rust, multi-threaded).** Applied to every AI result:
   - **Bezier speed-ramp retiming** (e.g. ease-in-expo → peak at the midpoint → ease-out-cubic) so a
     floaty 5 s AI clip snaps into a 1.5–3.5 s creator-style move.
   - **Directional motion blur** following the camera momentum, strongest at the speed peak, to hide
     morphing artefacts.
   - **Boundary colour & grain matching**: grade and grain start at A_out's and end at B_in's;
     frames 0 and last are the exact source frames and the next frames ease in, so there is no pop.
7. **Loop preview** `[last 2 s of A] → [bridge] → [first 2 s of B]` with play/pause, scrubbable
   timeline and an A | B wipe of the two cut frames.
8. **NLE-ready export** of the bridge only, at the source size, exact rational fps and colour tags
   (Rec.709 when untagged): ProRes 422 / 422 HQ, H.264, H.265 10-bit, or PNG sequence; optional 2–5
   alignment handle frames per side; optional crossfaded audio WAV of the same span; a `.seamcraft.json`
   sidecar with cut timecodes, prompt, seed, archetype, ramp and placement instructions.
   Default folder: `~/Movies/SeamCraft`.

## 2. Guardrails

- Only the boundary seconds are decoded (input seeking); frames travel through pipes as raw RGBA.
- Exact frame matching at both ends; mismatched clips are scaled-to-cover and centre-cropped to the
  chosen output spec (match A by default, or B).
- All heavy work runs on background threads; the window never blocks; jobs are cancellable.
- API keys live in the OS keychain (fallback: a private 0600 file); settings in
  `~/.config/seamcraft/config.toml`. Cloud generators are clearly labelled as sending the two
  boundary frames and the prompt off the machine; offline modes are labelled as private.
- Clear errors for missing ffmpeg, missing model files, refused keys, unreachable services.

## 3. Continuous motion and placement in the NLE

No frame is ever held still. The bridge is an **overlap**: during its N frames Clip A keeps playing
at real speed up to its out-point while Clip B is already playing from its in-point.
- Bridge frame 0 is exactly A's real frame N−1 frames before the out-point; the last frame is
  exactly B's real frame N−1 frames after the in-point.
- Offline FX transition between the two *moving* streams; the speed curve shapes the transition's
  progress, never the footage's speed.
- AI clips are anchored on those two real frames, speed-ramped so their ends play at real speed
  (one source frame per output frame, never a near-zero ease) and fast through the middle, then the
  real clips are blended in over the first and last ~28% so real motion hands off into and out of
  the generated middle.
- Placement: overlap the clips by N frames on Track 1 (A ends at its out-point, B starts at its
  in-point, B's first N frames under A's last N) and put the bridge on Track 2 over the overlap.
  The sidecar lists the exact timecodes each clip contributes.
- Verified with ffmpeg `freezedetect` on full A → bridge → B edits (no frozen spans) and seam
  PSNR ≈ 46–48 dB against the real frames.
