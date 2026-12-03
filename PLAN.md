# SeamCraft — Implementation Plan and Status

One Cargo workspace in this folder; the root package builds the single `seamcraft` program
(window by default, CLI with subcommands).

| Crate | Role | Status |
|---|---|---|
| `crates/sc-core` | Domain types, playbook archetypes, speed curves, config, keychain secrets, `DirectorBrain` and `VideoGenProvider` traits | done |
| `crates/sc-media` | ffprobe/ffmpeg wrapper: probe, boundary bursts, exact frame grab, ProRes/H.264/H.265/PNG sinks with colour tags, audio crossfade, test clips | done, tested on synthetic clips |
| `crates/sc-analyze` | Camera momentum (block-matching flow + divergence for zoom), anchors, horizon, palette, grain, colour stats, contact sheet | done, tested |
| `crates/sc-polish` | Offline procedural archetypes, speed-ramp retiming, directional blur, colour/grain match, boundary locking | done, tested |
| `crates/sc-ai` | Built-in playbook director (auto / guided / refine), vision directors (Anthropic, OpenAI-compatible, Gemini), generators: offline FX, air-gapped Local Wan FLF2V, Kling, Luma, Runway, Veo, generic REST, mock | done; cloud and Wan calls not run here (no keys or weights) |
| root `src/` | `pipeline.rs` (analyse → direct → generate → polish → preview → export), `cli.rs`, `gui.rs` | done |

## Phases

1. **Core & media engine** — done. `cargo test -p sc-media` makes a 30000/1001 test clip, reads
   16-frame bursts and writes a ProRes file at the exact rate.
2. **Analyzer & polish** — done. Tests check pan direction, anchors, every archetype is exactly A at
   frame 0 and exactly B at the last frame, curves are monotonic, polish keeps the boundaries.
3. **Director Brain & generators** — done. Tests parse model JSON wrapped in prose, check guided
   mode follows the idea, refinement re-times it, and Local Wan uses 4n+1 frames, local paths only
   and VAE tiling.
4. **CLI** — done: `probe`, `suggest --idea`, `generate --idea/--prompt`, `demo` (end-to-end self-test).
5. **GUI** — done: three panes, Creative Direction box, suggestion cards with rationale and
   refinement, speed-ramp selector with curve plot, generator picker, Settings with keys and Wan
   model paths, loop preview, export.

## Choices made

- **Threads + channels instead of tokio**: egui is immediate-mode; plain worker threads keep the
  window responsive with fewer moving parts. Every job reports progress and can be cancelled.
- **Multi-threaded CPU instead of wgpu** for FX and polish: works everywhere with no GPU setup; a
  1080p bridge renders in a few seconds. A wgpu path is a possible later speed-up.
- **Local Wan runs stable-diffusion.cpp's `sd` engine as a child process** rather than static FFI:
  same native code and GPU back-ends, no Python, no network, and weights are freed when it exits.
  Static linking is the next step if a single self-contained binary is wanted.

## Changes after review

- **No more held frames.** Bridges were built from two still frames and the speed ramp eased from
  near-zero speed, so the picture froze at both ends. Now the bridge overlaps the clips and both keep
  playing (`pipeline::span`, `Tools::reader`); AI clips use `ramp_map` (real speed at the ends) and
  `handoff` (real footage blended in and out). Checked with `freezedetect` on full edits.
- **Local Wan works with the current engine**: stable-diffusion.cpp's `sd-cli` takes a DGL recipe;
  SeamCraft writes one per job (`assets/wan21_flf2v.dgl`), auto-finds files installed by
  `scripts/setup-local-wan.sh`, and picks Wan by default once it's installed.

## Next

- Verify each cloud adapter against a live account (request shapes follow the public docs but were
  not exercised here).
- Run a real Wan bridge on this Mac once the models are installed; static-link stable-diffusion.cpp; batch cut-list (EDL/XML) mode; project history with seed locking.
