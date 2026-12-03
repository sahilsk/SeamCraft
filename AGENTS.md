# AGENTS.md — working on SeamCraft

Guidance for coding agents (and people) changing this repository.

## What this is

SeamCraft is a native Rust desktop app (eframe/egui) and CLI that generates short "bridge" clips
between the end of Clip A and the start of Clip B. Product spec: `SPEC.md`. Plan and status:
`PLAN.md`. User docs: `README.md`.

## Layout

| Path | Role |
|---|---|
| `Cargo.toml` | Workspace root and the `seamcraft` binary package |
| `src/main.rs` | Argument parsing: window by default, CLI subcommands, `--screenshot` |
| `src/gui.rs` | The three-pane window (clips, preview, direction/generate/export), Settings |
| `src/cli.rs` | `probe`, `suggest`, `generate`, `demo` |
| `src/pipeline.rs` | Analyse → direct → generate → polish → preview → export (shared by GUI and CLI) |
| `crates/sc-core` | Domain types, archetypes, speed curves, config, keychain `Secrets`, traits |
| `crates/sc-media` | ffprobe/ffmpeg subprocess wrapper, boundary bursts, encoders, audio |
| `crates/sc-analyze` | Camera momentum, anchors, palette, grain, contact sheet |
| `crates/sc-polish` | Offline procedural transitions, retiming, motion blur, colour/grain match |
| `crates/sc-ai` | Director Brain (built-in playbook + vision APIs) and video generators |
| `assets/logo.png` | App logo, embedded with `include_bytes!` (window icon, header, start screen) |
| `docs/` | README pictures only |

## Build, test, check

```
cargo build
cargo test --workspace
./target/debug/seamcraft demo --folder shots/demo          # end-to-end self-test (needs ffmpeg)
./target/debug/seamcraft --screenshot shots/now.png        # window must draw and save a PNG
```

Keep the build warning-free. The `--screenshot <file.png>` option must keep working: it opens the
window without taking focus, draws about 120 frames (longer while scripted `--direct`/`--generate`
work runs), saves the picture and exits.

## Rules that must hold

- **Never decode or re-encode whole source videos.** Only seek to the boundary windows.
- **Continuous motion, no held frames:** the bridge overlaps the clips (`pipeline::span`): A keeps
  playing to its out-point and B plays from its in-point, both at real speed. Bridge frame 0 is
  exactly A's real frame at `span.a_start`, the last exactly B's at `span.b_end`. Never build a
  bridge from two still frames, and never retime footage with an ease that starts or ends near zero
  speed (`ramp_map` keeps the ends at real speed). Check edits with ffmpeg `freezedetect`.
- **Exact timing and colour:** export at the target size, rational fps and colour tags.
- **The UI never blocks:** heavy work runs on worker threads, reports progress through the message
  channel in `gui.rs`, and checks the cancel flag.
- **Privacy:** offline FX and Local Wan must make no network calls. Cloud generators and vision
  directors must stay clearly labelled as sending frames off the machine.
- **Secrets:** API keys go through `sc_core::Secrets` (OS keychain, private-file fallback, env vars
  `SEAMCRAFT_<NAME>_KEY`). Never write keys to `config.toml`, logs, tests or the repo.
- **New providers** implement `VideoGenProvider`; **new directors** implement `DirectorBrain`.
  Register them in `sc_ai::make_provider` / `make_director` and the enums in `sc-core`.

## Repository hygiene

- Do not commit build output, renders, videos, audio, model weights or test screenshots.
  `.gitignore` blocks them; images are allowed only in `assets/` (app artwork) and `docs/`
  (README pictures). Keep README pictures resized (about 1600 px wide).
- Use synthetic clips (`Tools::make_test_clip` / `seamcraft demo`) for tests, never real footage.
- Keep `SPEC.md`, `PLAN.md` and `README.md` in step with behaviour changes.

## Known gaps

- Cloud adapters (Kling, Luma, Runway, Veo) follow the public API docs but haven't been run against
  live accounts.
- Local Wan drives stable-diffusion.cpp's `sd` program; flag names can differ between its versions
  (Settings → Local Wan → Extra engine arguments). Static linking is a planned step.
