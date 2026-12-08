//! `cargo xtask <command>` — see `docs/dev/xtask.md`.

mod deps;
mod footprint;
mod perf;
mod report;
mod tools;

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

const USAGE: &str = "\
usage: cargo xtask <command>

  footprint [--no-clean]   build profile `dist`, report binary size / deps / build time
  check-deps               enforce crate dependency rules (docs/architecture.md)
  fetch-tools              download Xvfb/Xephyr/nasm into .tools/ (no sudo)
  test-x11                 run all tests with X11 integration tests on a fresh Xvfb
  dist-windows             cross-compile zremote.exe with cargo-xwin
  perf [--scene S] [--seconds N]
                           host on Xvfb + client on localhost; scenes: static typing scroll video";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("footprint") => footprint::run(!args.iter().any(|a| a == "--no-clean")),
        Some("check-deps") => deps::run(),
        Some("fetch-tools") => tools::fetch(),
        Some("test-x11") => tools::test_x11(),
        Some("dist-windows") => dist_windows(),
        Some("perf") => perf::run(&args[1..]),
        _ => {
            println!("{USAGE}");
            Ok(())
        }
    }
}

pub fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

pub fn cargo() -> Command {
    let mut c = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(root());
    c
}

fn dist_windows() -> Result<()> {
    let status = cargo()
        .args(["xwin", "build", "--profile", "dist", "-p", "zremote-app"])
        .args(["--target", "x86_64-pc-windows-msvc"])
        .status()
        .context("running cargo xwin")?;
    if !status.success() {
        bail!("cargo xwin failed — is it installed? see docs/dev/setup.md");
    }
    println!("built target/x86_64-pc-windows-msvc/dist/zremote.exe");
    Ok(())
}
