//! Dev tools without sudo: `.deb` packages extracted into `.tools/`, plus an Xvfb guard.

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::root;

const PACKAGES: &[&str] = &["xvfb", "xserver-xephyr", "nasm"];
const MINGW: &[&str] = &[
    "binutils-mingw-w64-x86-64",
    "gcc-mingw-w64-base",
    "gcc-mingw-w64-x86-64-posix",
    "gcc-mingw-w64-x86-64-posix-runtime",
    "g++-mingw-w64-x86-64-posix",
    "mingw-w64-x86-64-dev",
    "mingw-w64-common",
];

fn tools_dir() -> PathBuf {
    root().join(".tools")
}

/// NASM for native Windows builds. 2.16.x on purpose: NASM 3.02 segfaults on `-fwin64 -g`
/// (cargo passes DEBUG=true for `profile.release` with debuginfo), and openh264 then silently
/// builds without assembly. nasm.us publishes no checksums; this is the hash of the file we
/// tested, so a changed upload fails loudly.
const NASM_WIN_VERSION: &str = "2.16.03";
const NASM_WIN_SHA256: &str = "3ee4782247bcb874378d02f7eab4e294a84d3d15f3f6ee2de2f47a46aa7226e6";

/// Linux: `apt-get download` + `dpkg-deb -x` into `.tools/` (no root needed).
/// Windows: nasm.exe into `.tools/usr/bin/`, where `.cargo/config.toml` points `NASM`.
pub fn fetch(mingw: bool) -> Result<()> {
    if cfg!(windows) {
        if mingw {
            println!("--mingw is for cross-compiling from Linux; skipped on Windows");
        }
        return fetch_nasm_windows();
    }
    let debs = tools_dir().join("debs");
    std::fs::create_dir_all(&debs)?;
    let ok = Command::new("apt-get")
        .arg("download")
        .args(PACKAGES)
        .args(if mingw { MINGW } else { &[] })
        .current_dir(&debs)
        .status()
        .context("apt-get")?
        .success();
    if !ok {
        bail!("apt-get download failed");
    }
    for entry in std::fs::read_dir(&debs)? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "deb") {
            let ok = Command::new("dpkg-deb")
                .arg("-x")
                .arg(&path)
                .arg(tools_dir())
                .status()?
                .success();
            if !ok {
                bail!("dpkg-deb -x {} failed", path.display());
            }
        }
    }
    println!("tools in {}", tools_dir().join("usr/bin").display());
    Ok(())
}

/// Download the pinned NASM zip with the curl.exe / tar.exe that ship with Windows 10+.
fn fetch_nasm_windows() -> Result<()> {
    let v = NASM_WIN_VERSION;
    let dl = tools_dir().join("dl");
    std::fs::create_dir_all(&dl)?;
    let zip = dl.join(format!("nasm-{v}-win64.zip"));
    let url = format!("https://www.nasm.us/pub/nasm/releasebuilds/{v}/win64/nasm-{v}-win64.zip");
    let ok = Command::new("curl.exe")
        .args(["-sSfL", "-o"])
        .arg(&zip)
        .arg(&url)
        .status()
        .context("curl.exe")?
        .success();
    if !ok {
        bail!("download failed: {url}");
    }

    let out = Command::new("certutil")
        .args(["-hashfile"])
        .arg(&zip)
        .arg("SHA256")
        .output()
        .context("certutil")?;
    let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
    let hash: String = text
        .lines()
        .map(|l| l.replace(' ', ""))
        .find(|l| l.len() == 64 && l.chars().all(|c| c.is_ascii_hexdigit()))
        .unwrap_or_default();
    if hash != NASM_WIN_SHA256 {
        let _ = std::fs::remove_file(&zip);
        bail!("{url}: sha256 {hash:?} != pinned {NASM_WIN_SHA256}");
    }

    let ok = Command::new("tar.exe")
        .arg("-xf")
        .arg(&zip)
        .current_dir(&dl)
        .status()
        .context("tar.exe")?
        .success();
    if !ok {
        bail!("tar -xf {} failed", zip.display());
    }
    let bin = tools_dir().join("usr/bin");
    std::fs::create_dir_all(&bin)?;
    let exe = bin.join("nasm.exe");
    std::fs::copy(dl.join(format!("nasm-{v}/nasm.exe")), &exe)?;
    println!("nasm {v} in {}", exe.display());
    println!("if openh264 was already built without it: cargo clean -p openh264-sys2");
    Ok(())
}

/// Find a binary on PATH, else in `.tools/usr/bin`.
pub fn find(name: &str) -> Option<PathBuf> {
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .chain([tools_dir().join("usr/bin")])
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Headless X server, killed on drop.
pub struct Xvfb {
    child: Child,
    pub display: String,
}

impl Xvfb {
    pub fn start(width: u32, height: u32) -> Result<Self> {
        let bin = find("Xvfb").context("Xvfb not found — run `cargo xtask fetch-tools`")?;
        let n = (90..200)
            .find(|n| !PathBuf::from(format!("/tmp/.X11-unix/X{n}")).exists())
            .context("no free X display number")?;
        let child = Command::new(bin)
            .arg(format!(":{n}"))
            .args([
                "-screen",
                "0",
                &format!("{width}x{height}x24"),
                "-nolisten",
                "tcp",
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let socket = PathBuf::from(format!("/tmp/.X11-unix/X{n}"));
        let start = Instant::now();
        while !socket.exists() {
            if start.elapsed() > Duration::from_secs(5) {
                bail!("Xvfb :{n} did not start");
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Ok(Self {
            child,
            display: format!(":{n}"),
        })
    }
}

impl Drop for Xvfb {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// All workspace tests, with the X11 integration tests enabled against a fresh Xvfb.
pub fn test_x11() -> Result<()> {
    let x = Xvfb::start(1920, 1080)?;
    let ok = crate::cargo()
        .args(["test", "--workspace"])
        .env("DISPLAY", &x.display)
        .env("ZREMOTE_X11_TEST", "1")
        // Run against the Xvfb, never the desktop's Wayland session (its portal dialog).
        .env("XDG_SESSION_TYPE", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .status()?
        .success();
    if !ok {
        bail!("tests failed");
    }
    Ok(())
}
