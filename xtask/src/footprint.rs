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
    crate::asm::check(&target_dir.join("dist"))?;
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
    match measure_ui(&exe) {
        Ok(ui) => {
            rows.push(Row::max(
                "startup to window",
                500.0,
                ui.startup_ms.round(),
                "ms",
            ));
            // App memory = private memory (USS) minus the GL driver libraries' own pages.
            // Heap allocated by the driver still counts as ours (conservative). Xvfb uses Mesa
            // llvmpipe, a CPU renderer machines with a GPU don't load (docs/perf/LOG.md).
            let app = ui.uss_mb - ui.gl_driver_mb;
            rows.push(Row::max("RAM idle (app private)", 50.0, app.round(), "MB"));
            rows.push(Row::info(
                "  + GL driver private",
                format!("{:.0} MB", ui.gl_driver_mb),
            ));
            rows.push(Row::info("  total RSS", format!("{:.0} MB", ui.rss_mb)));
            rows.push(Row::max(
                "CPU idle",
                0.01,
                (ui.cpu_cores * 1000.0).round() / 1000.0,
                "cores",
            ));
        }
        Err(e) => {
            eprintln!("UI measurement skipped: {e:#}");
            rows.push(Row::pending("startup to window", "≤ 500 ms"));
            rows.push(Row::pending("RAM idle", "≤ 50 MB"));
        }
    }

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

struct UiNumbers {
    startup_ms: f64,
    rss_mb: f64,
    uss_mb: f64,
    gl_driver_mb: f64,
    cpu_cores: f64,
}

/// Launch the app on a fresh Xvfb: time until its window is mapped, then idle RAM/CPU.
fn measure_ui(exe: &std::path::Path) -> Result<UiNumbers> {
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{ConnectionExt as _, MapState};

    let x = crate::tools::Xvfb::start(1280, 800)?;
    let (conn, screen) = x11rb::connect(Some(&x.display))?;
    let root = conn.setup().roots[screen].root;
    let start = Instant::now();
    let mut child = std::process::Command::new(exe)
        .env("DISPLAY", &x.display)
        .env_remove("WAYLAND_DISPLAY")
        .env("ZREMOTE_LOG", "error")
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let startup_ms = loop {
        let tree = conn.query_tree(root)?.reply()?;
        let mapped = tree.children.iter().any(|w| {
            conn.get_window_attributes(*w)
                .ok()
                .and_then(|c| c.reply().ok())
                .is_some_and(|a| a.map_state == MapState::VIEWABLE)
        });
        if mapped {
            break start.elapsed().as_secs_f64() * 1000.0;
        }
        if start.elapsed() > std::time::Duration::from_secs(10) {
            let _ = child.kill();
            bail!("window never appeared");
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    std::thread::sleep(std::time::Duration::from_secs(2));
    let pid = child.id();
    let cpu0 = crate::perf::proc_cpu_s(pid)?;
    let t0 = Instant::now();
    std::thread::sleep(std::time::Duration::from_secs(3));
    let cpu_cores = (crate::perf::proc_cpu_s(pid)? - cpu0) / t0.elapsed().as_secs_f64();
    let rss_mb = crate::perf::rss_mb(pid).context("rss")?;
    let uss_mb = crate::perf::uss_mb(pid).context("uss")?;
    let gl_driver_mb = crate::perf::gl_driver_private_mb(pid).unwrap_or(0.0);
    let _ = child.kill();
    let _ = child.wait();
    Ok(UiNumbers {
        startup_ms,
        rss_mb,
        uss_mb,
        gl_driver_mb,
        cpu_cores,
    })
}
