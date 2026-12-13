//! Guard: openh264 must be built with its SIMD assembly.
//!
//! openh264-sys2 silently falls back to plain C when `nasm` fails, and the encoder gets about
//! 4x slower (1080p: ~112 ms vs ~30 ms per frame on Windows). Its build script leaves a line
//! in `output`; this check turns that line into an error.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Result, bail};

use crate::root;

const FALLBACK: &str = "not using any assembly";

/// `cargo xtask check-asm [DIR...]`: every profile dir under DIR (default `target/`)
/// that built openh264 must have linked the assembly.
pub fn run(args: &[String]) -> Result<()> {
    let dirs: Vec<PathBuf> = if args.is_empty() {
        vec![root().join("target")]
    } else {
        args.iter().map(PathBuf::from).collect()
    };
    for dir in &dirs {
        check(dir)?;
    }
    Ok(())
}

/// Checks the newest openh264-sys2 build of each `build/` dir below `dir`.
pub fn check(dir: &Path) -> Result<()> {
    let mut outputs = Vec::new();
    find_outputs(dir, 0, &mut outputs);
    if outputs.is_empty() {
        bail!("no openh264-sys2 build found under {}", dir.display());
    }

    // Old builds of the same profile stay on disk: only the newest one per `build/` dir counts.
    let mut newest: Vec<(PathBuf, PathBuf, SystemTime)> = Vec::new();
    for out in outputs {
        let Some(build_dir) = out.ancestors().find(|a| a.ends_with("build")) else {
            continue;
        };
        let mtime = std::fs::metadata(&out)
            .and_then(|m| m.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        match newest.iter_mut().find(|(b, _, _)| b == build_dir) {
            Some(entry) if entry.2 < mtime => *entry = (build_dir.to_path_buf(), out, mtime),
            Some(_) => {}
            None => newest.push((build_dir.to_path_buf(), out, mtime)),
        }
    }

    let mut bad = Vec::new();
    for (_, out, _) in &newest {
        let text = std::fs::read_to_string(out).unwrap_or_default();
        if text.contains(FALLBACK) {
            bad.push(out.display().to_string());
        } else {
            println!("asm ok: {}", out.display());
        }
    }
    if !bad.is_empty() {
        bail!(
            "openh264 was built WITHOUT assembly (encoder ~4x slower):\n  {}\n\
             fix: `cargo xtask fetch-tools` (puts a working nasm in .tools/), or set NASM to a \
             nasm that works; NASM 3.x crashes with `-fwin64 -g`, use 2.16.x on Windows. \
             Then `cargo clean -p openh264-sys2` and build again.",
            bad.join("\n  ")
        );
    }
    Ok(())
}

/// `.../build/openh264-sys2-<hash>/output` (classic layout) or
/// `.../build/openh264-sys2/<hash>/output` (build-dir layout).
fn find_outputs(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            // Skip big dirs that never hold build-script output.
            let name = entry.file_name();
            if matches!(name.to_str(), Some("deps" | "incremental" | ".fingerprint")) {
                continue;
            }
            find_outputs(&path, depth + 1, found);
        } else if entry.file_name() == "output"
            && path
                .components()
                .any(|c| c.as_os_str().to_string_lossy().starts_with("openh264-sys2"))
        {
            found.push(path);
        }
    }
}
