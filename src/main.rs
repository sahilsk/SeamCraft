//! SeamCraft — cinematic AI and procedural bridge clips between two video clips.
//!
//! `seamcraft` opens the window; `seamcraft probe|suggest|generate|demo` runs headless.

mod cli;
mod gui;
mod pipeline;

use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug)]
#[command(name = "seamcraft", version, about = "SeamCraft — cinematic bridge clips for seamless cuts")]
struct Args {
    /// Open the window, draw ~120 frames, save its picture to this PNG and exit.
    #[arg(long, value_name = "FILE.png")]
    screenshot: Option<PathBuf>,
    /// Open the window with this outgoing clip loaded.
    #[arg(long)]
    a: Option<PathBuf>,
    /// Open the window with this incoming clip loaded.
    #[arg(long)]
    b: Option<PathBuf>,
    /// Open the window with this generator chosen (fx, local-wan, kling, luma, runway, veo, rest).
    #[arg(long)]
    generator: Option<String>,
    /// With clips given: run the Director Brain as soon as they load.
    #[arg(long)]
    direct: bool,
    /// With clips given: direct, then generate the top suggestion.
    #[arg(long)]
    generate: bool,
    #[command(subcommand)]
    cmd: Option<cli::Cmd>,
}

fn main() {
    let args = Args::parse();
    match args.cmd {
        Some(cmd) => {
            if let Err(e) = cli::run(cmd) {
                eprintln!("\nerror: {e}");
                std::process::exit(1);
            }
        }
        None => gui::run(args.screenshot, args.a, args.b, args.direct, args.generate, args.generator.as_deref().and_then(sc_core::ProviderKind::from_slug)),
    }
}
