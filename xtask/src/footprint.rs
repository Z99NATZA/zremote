//! Footprint report. Targets mirror docs/scope.md §6 — change both together.

use std::collections::BTreeSet;
use std::time::Instant;

use anyhow::{Context, Result, bail};

use crate::report::{self, Row};
use crate::{cargo, root};

const MAX_BINARY_MB: f64 = 15.0;
const MAX_DEPS: f64 = 250.0;
const MAX_CLEAN_BUILD_S: f64 = 180.0;

pub fn run(clean: bool) -> Result<()> {
    let target_dir = root().join("target/footprint");
    if clean {
        let _ = std::fs::remove_dir_all(&target_dir);
    }

    let start = Instant::now();
    let status = cargo()
        .args(["build", "--profile", "dist", "-p", "zremote-app"])
        .env("CARGO_TARGET_DIR", &target_dir)
        .status()?;
    if !status.success() {
        bail!("dist build failed");
    }
    let build_s = start.elapsed().as_secs_f64();

    let exe = target_dir
        .join("dist")
        .join(format!("zremote{}", std::env::consts::EXE_SUFFIX));
    let size_mb = std::fs::metadata(&exe)
        .with_context(|| exe.display().to_string())?
        .len() as f64
        / (1024.0 * 1024.0);
    let deps = count_deps()?;

    let mut rows = vec![
        Row::max("binary size", MAX_BINARY_MB, round2(size_mb), "MB"),
        Row::max(
            "dependencies (zremote-app)",
            MAX_DEPS,
            deps as f64,
            "crates",
        ),
    ];
    rows.push(if clean {
        Row::max("clean dist build", MAX_CLEAN_BUILD_S, build_s.round(), "s")
    } else {
        Row::pending("clean dist build", "≤ 180 s")
    });
    rows.push(Row::pending("startup to window", "≤ 500 ms"));
    rows.push(Row::pending("RAM idle", "≤ 50 MB"));

    report::print(
        &format!("Footprint — {} ({})", std::env::consts::OS, exe.display()),
        &rows,
    );

    let json = serde_json::json!({
        "os": std::env::consts::OS,
        "binary_bytes": std::fs::metadata(&exe)?.len(),
        "deps": deps,
        "build_s": if clean { Some(build_s) } else { None },
    });
    let out = root().join("target/reports");
    std::fs::create_dir_all(&out)?;
    std::fs::write(
        out.join("footprint.json"),
        serde_json::to_string_pretty(&json)?,
    )?;

    if !report::all_pass(&rows) {
        bail!("footprint targets not met");
    }
    Ok(())
}

/// Unique external + internal crates linked into the app (normal + build deps).
fn count_deps() -> Result<usize> {
    let out = cargo()
        .args([
            "tree",
            "-p",
            "zremote-app",
            "-e",
            "normal,build",
            "--prefix",
            "none",
        ])
        .output()?;
    if !out.status.success() {
        bail!(
            "cargo tree failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let set: BTreeSet<String> = String::from_utf8(out.stdout)?
        .lines()
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            Some(format!("{} {}", it.next()?, it.next()?))
        })
        .collect();
    Ok(set.len())
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
