//! `cargo xtask <command>` — see `docs/dev/xtask.md`.

mod asm;
mod deps;
mod footprint;
mod perf;
mod png;
mod report;
mod tools;

use std::path::PathBuf;
use std::process::Command;

use anyhow::{Context, Result, bail};

const USAGE: &str = "\
usage: cargo xtask <command>

  footprint [--no-clean]   build profile `dist`, report binary size / deps / build time
  check-deps               enforce crate dependency rules (docs/architecture.md)
  check-asm [DIR...]       fail if openh264 was built without its SIMD assembly
  fetch-tools [--mingw]    download Xvfb/Xephyr/nasm (+ mingw-w64) into .tools/ (no sudo);
                           on Windows: nasm.exe only
  test-x11                 run all tests with X11 integration tests on a fresh Xvfb
  dist-windows             cross-compile zremote.exe with cargo-xwin
  screenshot DISPLAY OUT   save an X display as PNG (UI checks on Xvfb)
  perf [--scene S] [--seconds N]
                           host on Xvfb + client on localhost; scenes: static typing scroll video
  perf-netem [--profile good|wifi]
                           same, inside docker under tc netem (bad Wi-Fi / good internet)";

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("footprint") => footprint::run(!args.iter().any(|a| a == "--no-clean")),
        Some("check-deps") => deps::run(),
        Some("check-asm") => asm::run(&args[1..]),
        Some("fetch-tools") => tools::fetch(args.iter().any(|a| a == "--mingw")),
        Some("test-x11") => tools::test_x11(),
        Some("dist-windows") => dist_windows(),
        Some("screenshot") => screenshot(&args[1..]),
        Some("perf") => perf::run(&args[1..]),
        Some("perf-netem") => perf::run_netem(&args[1..]),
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
    if let Some(gcc) = tools::find("x86_64-w64-mingw32-gcc-posix") {
        return dist_windows_mingw(&gcc);
    }
    let status = cargo()
        .args(["xwin", "build", "--profile", "dist", "-p", "zremote-app"])
        .args(["--target", "x86_64-pc-windows-msvc"])
        .status()
        .context("running cargo xwin")?;
    if !status.success() {
        bail!("no Windows toolchain: run `cargo xtask fetch-tools --mingw` or install cargo-xwin");
    }
    asm::check(&root().join("target/x86_64-pc-windows-msvc/dist"))?;
    println!("built target/x86_64-pc-windows-msvc/dist/zremote.exe");
    Ok(())
}

/// mingw-w64 build. openh264 is C++, and rustc links `-lstdc++` dynamically; putting a copy of
/// `libstdc++.a` named `libstdc++.dll.a` first on the search path makes the linker take the
/// static archive, so the .exe needs no MinGW DLLs.
fn dist_windows_mingw(gcc: &std::path::Path) -> Result<()> {
    let bin = gcc.parent().context("gcc dir")?;
    let tool = |n: &str| bin.join(format!("x86_64-w64-mingw32-{n}"));
    let static_dir = root().join("target/win-static");
    std::fs::create_dir_all(&static_dir)?;
    for lib in ["libstdc++", "libgcc_eh", "libwinpthread"] {
        let out = Command::new(tool("g++-posix"))
            .arg(format!("-print-file-name={lib}.a"))
            .output()?;
        let path = String::from_utf8(out.stdout)?.trim().to_owned();
        if std::path::Path::new(&path).is_file() {
            std::fs::copy(&path, static_dir.join(format!("{lib}.dll.a")))?;
        }
    }
    let rustflags = format!(
        "-C target-feature=+crt-static -C link-arg=-static -L native={}",
        static_dir.display()
    );
    let path = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let status = cargo()
        .args([
            "build",
            "--profile",
            "dist",
            "-p",
            "zremote-app",
            "--target",
            "x86_64-pc-windows-gnu",
        ])
        .env("PATH", path)
        .env(
            "CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER",
            tool("gcc-posix"),
        )
        .env("CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS", rustflags)
        .env("CC_x86_64_pc_windows_gnu", tool("gcc-posix"))
        .env("CXX_x86_64_pc_windows_gnu", tool("g++-posix"))
        .env("AR_x86_64_pc_windows_gnu", tool("ar"))
        .status()?;
    if !status.success() {
        bail!("mingw build failed");
    }
    asm::check(&root().join("target/x86_64-pc-windows-gnu/dist"))?;
    let exe = root().join("target/x86_64-pc-windows-gnu/dist/zremote.exe");
    let out = Command::new(tool("objdump")).arg("-p").arg(&exe).output()?;
    let dlls: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| l.trim().strip_prefix("DLL Name: ").map(str::to_owned))
        .collect();
    let foreign: Vec<&String> = dlls
        .iter()
        .filter(|d| d.starts_with("lib") || d.contains("pthread") || d.contains("gcc"))
        .collect();
    if !foreign.is_empty() {
        bail!("{} still needs non-system DLLs: {foreign:?}", exe.display());
    }
    let size = std::fs::metadata(&exe)?.len() as f64 / (1024.0 * 1024.0);
    println!("built {} ({size:.2} MB, system DLLs only)", exe.display());
    Ok(())
}

fn screenshot(args: &[String]) -> Result<()> {
    let [display, out] = args else {
        bail!("usage: cargo xtask screenshot DISPLAY OUT.png")
    };
    // SAFETY: single-threaded at this point; the capturer reads DISPLAY right after.
    unsafe {
        std::env::set_var("DISPLAY", display);
        std::env::remove_var("WAYLAND_DISPLAY");
    }
    let mut cap = zremote_capture::open(zremote_capture::Backend::X11)?;
    let f = cap
        .next_frame(std::time::Duration::from_secs(2))?
        .context("no frame")?;
    png::write_bgra(
        std::path::Path::new(out),
        f.width,
        f.height,
        f.stride,
        &f.data,
    )?;
    println!("{out}: {}x{}", f.width, f.height);
    Ok(())
}
