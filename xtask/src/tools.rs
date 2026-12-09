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

/// `apt-get download` + `dpkg-deb -x` into `.tools/` (no root needed).
pub fn fetch(mingw: bool) -> Result<()> {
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
        .env_remove("WAYLAND_DISPLAY")
        .status()?
        .success();
    if !ok {
        bail!("tests failed");
    }
    Ok(())
}

/// Run zremote as a throwaway machine: its own config dir (identity, remembered devices) under
/// target/, and a random LAN discovery port, so harness runs never touch the user's settings
/// or answer the real LAN.
pub fn isolate(cmd: &mut Command) -> &mut Command {
    let dir = crate::root().join("target/xtask-config");
    cmd.env("XDG_CONFIG_HOME", &dir)
        .env("APPDATA", &dir)
        .env("ZREMOTE_DISCOVERY_PORT", "0")
        .env_remove("ZREMOTE_SERVER")
}
