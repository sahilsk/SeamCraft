<p align="center"><img src="assets/logo.png" alt="SeamCraft logo" width="320"></p>

<h1 align="center">SeamCraft</h1>

<p align="center"><b>Cinematic bridge clips for seamless cuts.</b><br>
A native Rust desktop app and CLI that makes creator-style transitions between two clips
without ever decoding or re-encoding the full videos.</p>

![SeamCraft: Clip A and Clip B with their exact cut frames and measured camera motion, the loop preview frozen on a generated bridge, and the Director Brain's suggestions](docs/screenshot.png)

Drop two clips, pick the exact cut frames, let the **Director Brain** plan a physically motivated
transition (or describe your own idea), generate it, apply the **Creator Polish** (speed ramp,
motion blur, colour and grain match) and export one short, NLE-ready file for Track 2.
See [`SPEC.md`](SPEC.md) for the product spec, [`PLAN.md`](PLAN.md) for the build plan and status,
and [`AGENTS.md`](AGENTS.md) for working on the code.

## Features

- **Boundary-only media engine**: reads only the last seconds of A and the first seconds of B; exact
  rational frame rates (`30000/1001`), colour tags kept on export.
- **Motion & anchor analysis** in pure Rust: camera momentum, brightest/darkest anchors, horizon,
  palette, grain, drawn on the cut frames.
- **Director Brain**: Auto-Director (3 motivated archetypes: portal zoom, shape morph, whip-pan,
  sky reveal, passing-object wipe), Guided mode from your own words, and quick refinements. Works
  offline with the built-in playbook, or with Claude, OpenAI-compatible or Gemini vision models.
- **Generators**: built-in offline FX (instant), **air-gapped Local Wan 2.1/2.2 FLF2V**
  (stable-diffusion.cpp, weights from disk only), or Kling, Luma Ray, Runway and Veo with a pasted key.
- **Creator Polish**: Bezier speed-ramp retiming, directional motion blur at the speed peak,
  boundary colour and grain matching; frame 0 is exactly A_out, the last frame exactly B_in.
- **Export**: ProRes 422 / HQ, H.264, H.265 10-bit or PNG sequence, optional alignment handles,
  crossfaded audio WAV and a `.seamcraft.json` sidecar. Saves to `~/Movies/SeamCraft` by default.

## Needs

- `ffmpeg` and `ffprobe` (macOS: `brew install ffmpeg`), or set the path in Settings.
- Optional: a vision-model key (Anthropic, OpenAI-compatible, Gemini) for the Director Brain; a key for
  Kling / Luma / Runway / Veo; or the Local Wan files for fully offline AI generation.

## Build and run

```
cargo build
./target/debug/seamcraft                         # the window
./target/debug/seamcraft --a A.mp4 --b B.mp4     # the window with clips loaded
./target/debug/seamcraft --screenshot shot.png   # draw, save the window picture, exit
cargo test --workspace                           # unit and media tests
```

Refresh the README picture (needs ffmpeg):

```
./target/debug/seamcraft demo --folder shots/demo
./target/debug/seamcraft --a shots/demo/clip_a.mp4 --b shots/demo/clip_b.mp4 --generate --screenshot shots/readme.png
sips -Z 1600 shots/readme.png --out docs/screenshot.png   # macOS; any resizer works
```

## Command line

```
seamcraft probe --a clip1.mp4 --b clip2.mp4
seamcraft suggest --a clip1.mp4 --b clip2.mp4 --idea "turn the grass into bushes as I walk forward"
seamcraft generate --a clip1.mp4 --b clip2.mp4 --idea "punch through the tunnel shadow" --out bridge.mov
seamcraft generate --a A.mp4 --b B.mp4 --provider local-wan --handles 3 --audio --format prores
seamcraft demo --folder seamcraft-demo           # self-test with synthetic clips
```

Options: `--a-out/--b-in` (seconds), `--style`, `--curve`, `--duration`, `--provider`
(`fx`, `local-wan`, `kling`, `luma`, `runway`, `veo`, `rest`), `--director`
(`builtin`, `anthropic`, `openai`, `gemini`), `--format` (`prores`, `prores-hq`, `h264`, `h265`, `png`).
Keys can also come from `SEAMCRAFT_<NAME>_KEY` (e.g. `SEAMCRAFT_KLING_KEY=ACCESS:SECRET`).

## Using it with the Wan AI model

1. Open SeamCraft. In **Transition → Generator**, choose **Local Wan FLF2V**.
2. Press **Install Wan** (one time). It downloads the prebuilt stable-diffusion.cpp engine and about
   19 GB of models (Wan 2.1 FLF2V 14B Q4_K_M, UMT5-XXL Q8_0, CLIP-vision-H, Wan VAE) into
   `~/Library/Application Support/SeamCraft` (Linux: `~/.local/share/SeamCraft`). You can pause and
   resume it. Prefer the Terminal? `seamcraft setup-wan` does the same (`--engine-only` for just the
   stable-diffusion.cpp engine, `--models-only`, `--status`); `scripts/setup-local-wan.sh` works too.
3. Load **Clip A** and **Clip B** on the left and set the out-point / in-point.
4. Type your idea in **Creative Direction** (or press **Auto** for suggestions) and pick one.
5. Press **Generate bridge**. Wan runs fully offline on your Mac (a few minutes per bridge); the
   real clips are blended in at both ends, so motion never stops.
6. Check the loop preview, then **Export**.

From the command line, once installed: `seamcraft generate --a A.mp4 --b B.mp4 --provider local-wan --idea "..."`
(Wan is also picked automatically when it's installed and no other generator is set.)

Under the hood each bridge gets a job recipe (two real boundary frames, the Director's prompt, a 4n+1
frame count spanning the bridge's real duration); the engine exits afterwards so its memory is
released. Older `sd` builds that take flags still work (Settings → Local Wan → Extra engine arguments).

## Smooth by design

Both clips keep playing at real speed through the bridge: it overlaps A's last frames with B's first
frames, so nothing is ever held still. Lay it out by overlapping the clips by the bridge length on
Track 1 and putting the bridge on Track 2 over the overlap (the export's sidecar lists the exact
timecodes). Full A → bridge → B edits are checked with ffmpeg `freezedetect`.
