//! `cargo xtask perf`: host on Xvfb + headless client on localhost, 4 scenes.
//! Targets mirror docs/scope.md §5 — change both together.

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::Value;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    ConnectionExt, CreateGCAux, CreateWindowAux, Gcontext, Rectangle, Window, WindowClass,
};
use x11rb::rust_connection::RustConnection;
use zremote_client::marker;

use crate::report::{self, Row, Status};
use crate::tools::Xvfb;
use crate::{cargo, root};

const W: u16 = 1920;
const H: u16 = 1080;
const PIN: &str = "246810";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scene {
    Static,
    Typing,
    Scroll,
    Video,
}

impl Scene {
    const ALL: [Scene; 4] = [Scene::Static, Scene::Typing, Scene::Scroll, Scene::Video];

    fn name(self) -> &'static str {
        match self {
            Scene::Static => "static",
            Scene::Typing => "typing",
            Scene::Scroll => "scroll",
            Scene::Video => "video",
        }
    }

    fn max_kbps(self) -> f64 {
        match self {
            Scene::Static => 50.0,
            Scene::Typing | Scene::Scroll => 3000.0,
            Scene::Video => 8000.0,
        }
    }

    /// Host CPU target in cores (scope: ≤ 2% / ≤ 20% of a 4-core machine).
    fn max_host_cores(self) -> f64 {
        if self == Scene::Static { 0.08 } else { 0.80 }
    }
}

/// Network profiles from docs/scope.md §8 (netem args per direction on loopback).
pub const NETEM: &[(&str, &str)] = &[
    ("good", "delay 10ms 1ms loss 0.1%"),
    ("wifi", "delay 25ms 15ms distribution normal loss 2%"),
    // A link narrower than the video: the app must back off by delay, not by loss.
    ("slow", "delay 20ms rate 3mbit"),
];

pub fn run(args: &[String]) -> Result<()> {
    let seconds: u64 = arg(args, "--seconds")
        .map(str::parse)
        .transpose()?
        .unwrap_or(8);
    let only = arg(args, "--scene");
    let profile = arg(args, "--profile").unwrap_or("lan");
    // Frame rate the client asks for (`connect --fps`); the host's own 30 otherwise.
    let fps = arg(args, "--fps");

    if !args.iter().any(|a| a == "--no-build") {
        let ok = cargo()
            .args(["build", "--release", "-p", "zremote-app"])
            .status()?
            .success();
        if !ok {
            bail!("release build failed");
        }
    }
    let bin = root().join("target/release/zremote");

    let mut all_rows = Vec::new();
    let mut json = serde_json::Map::new();
    for scene in Scene::ALL {
        if only.is_some_and(|o| o != scene.name()) {
            continue;
        }
        let r = run_scene(&bin, scene, seconds, fps).with_context(|| scene.name())?;
        let rows = if profile == "lan" {
            rows(scene, &r)
        } else {
            netem_rows(scene, &r)
        };
        report::print(
            &format!(
                "Perf — {} ({seconds}s, 1920x1080, network: {profile})",
                scene.name()
            ),
            &rows,
        );
        json.insert(scene.name().into(), r.json.clone());
        all_rows.extend(rows);
    }

    let out = root().join("target/reports");
    std::fs::create_dir_all(&out)?;
    std::fs::write(
        out.join(format!("perf-{profile}.json")),
        serde_json::to_string_pretty(&json)?,
    )?;
    if !report::all_pass(&all_rows) {
        bail!("perf targets not met");
    }
    Ok(())
}

fn arg<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let i = args.iter().position(|a| a == flag)?;
    args.get(i + 1).map(String::as_str)
}

struct SceneResult {
    json: Value,
    host_cores: f64,
    host_rss_mb: f64,
    client_rss_mb: f64,
}

fn run_scene(
    bin: &std::path::Path,
    scene: Scene,
    seconds: u64,
    fps: Option<&str>,
) -> Result<SceneResult> {
    let x = Xvfb::start(u32::from(W), u32::from(H))?;
    let stop = Arc::new(AtomicBool::new(false));
    let painter = {
        let (display, stop) = (x.display.clone(), stop.clone());
        std::thread::spawn(move || paint(&display, scene, &stop))
    };
    std::thread::sleep(Duration::from_millis(300));

    let port = free_port()?;
    let mut host = Command::new(bin)
        .args([
            "host",
            "--listen",
            &format!("127.0.0.1:{port}"),
            "--pin",
            PIN,
            // Measure the LAN path only: no registration with the built-in server.
            "--server",
            "none",
        ])
        .env("DISPLAY", &x.display)
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_SESSION_TYPE")
        .env("ZREMOTE_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let _host_guard = KillOnDrop(&mut host as *mut Child);
    let stdout = host.stdout.take().context("host stdout")?;
    let mut line = String::new();
    BufReader::new(stdout).read_line(&mut line)?;
    if !line.contains("listening") {
        bail!("host did not start: {line}");
    }

    let cpu0 = proc_cpu_s(host.id())?;
    let t0 = Instant::now();
    let mut client = Command::new(bin)
        .args(["connect", &format!("127.0.0.1:{port}"), "--pin", PIN])
        .args(["--seconds", &seconds.to_string(), "--json", "--measure"])
        .args(fps.map(|f| ["--fps", f]).into_iter().flatten())
        .env("ZREMOTE_LOG", "warn")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()?;
    let mut client_rss = 0f64;
    let mut host_rss = 0f64;
    while client.try_wait()?.is_none() {
        client_rss = client_rss.max(uss_mb(client.id()).unwrap_or(0.0));
        host_rss = host_rss.max(uss_mb(host.id()).unwrap_or(0.0));
        std::thread::sleep(Duration::from_millis(200));
    }
    let host_cores = (proc_cpu_s(host.id())? - cpu0) / t0.elapsed().as_secs_f64();
    let out = client.wait_with_output()?;
    stop.store(true, Ordering::SeqCst);
    let _ = painter.join();

    let text = String::from_utf8_lossy(&out.stdout);
    let json_line = text.lines().last().context("client printed nothing")?;
    let json: Value = serde_json::from_str(json_line).with_context(|| json_line.to_owned())?;
    Ok(SceneResult {
        json,
        host_cores,
        host_rss_mb: host_rss,
        client_rss_mb: client_rss,
    })
}

fn rows(scene: Scene, r: &SceneResult) -> Vec<Row> {
    let f = |k: &str| r.json[k].as_f64();
    let mut rows = vec![Row::max(
        "connect",
        1000.0,
        f("connect_ms").unwrap_or(f64::MAX),
        "ms",
    )];
    if scene != Scene::Static {
        rows.push(opt_max("G2G p50", 40.0, f("g2g_p50_ms"), "ms"));
        rows.push(opt_max("G2G p95", 60.0, f("g2g_p95_ms"), "ms"));
        let fps = f("fps").unwrap_or(0.0);
        rows.push(Row {
            metric: "fps",
            target: "≥ 29".into(),
            actual: format!("{fps:.1}"),
            status: if fps >= 29.0 {
                Status::Pass
            } else {
                Status::Fail
            },
        });
        rows.push(opt_max("frame jitter p95", 8.0, f("jitter_p95_ms"), "ms"));
    }
    rows.push(Row::max(
        "bandwidth",
        scene.max_kbps(),
        f("kbps").unwrap_or(f64::MAX).round(),
        "kbps",
    ));
    rows.push(Row::max(
        "host CPU",
        scene.max_host_cores(),
        round2(r.host_cores),
        "cores",
    ));
    rows.push(Row::max(
        "host RAM (private)",
        150.0,
        r.host_rss_mb.round(),
        "MB",
    ));
    rows.push(Row::max(
        "client RAM (private)",
        150.0,
        r.client_rss_mb.round(),
        "MB",
    ));
    rows
}

/// Degraded networks: the scope target is "still usable, no freeze longer than 200 ms";
/// latency and fps are shown for the record.
fn netem_rows(scene: Scene, r: &SceneResult) -> Vec<Row> {
    let f = |k: &str| r.json[k].as_f64();
    let mut rows = vec![Row::max(
        "connect",
        2000.0,
        f("connect_ms").unwrap_or(f64::MAX),
        "ms",
    )];
    if scene != Scene::Static {
        rows.push(opt_max("longest freeze", 200.0, f("max_gap_ms"), "ms"));
        rows.push(Row::info(
            "G2G p50 / p95",
            format!(
                "{} / {} ms",
                f("g2g_p50_ms").map_or("–".into(), |v| format!("{v:.0}")),
                f("g2g_p95_ms").map_or("–".into(), |v| format!("{v:.0}")),
            ),
        ));
        rows.push(Row::info("fps", format!("{:.1}", f("fps").unwrap_or(0.0))));
    }
    rows.push(Row::info(
        "bandwidth",
        format!("{:.0} kbps", f("kbps").unwrap_or(0.0)),
    ));
    rows
}

/// Build a small image with tc + Xvfb and run the perf harness inside it under netem.
pub fn run_netem(args: &[String]) -> Result<()> {
    let ok = cargo()
        .args(["build", "--release", "-p", "zremote-app"])
        .status()?
        .success()
        && cargo().args(["build", "-p", "xtask"]).status()?.success();
    if !ok {
        bail!("build failed");
    }
    let ok = Command::new("docker")
        .args(["build", "-q", "-t", "zremote-netem", "tools/netem"])
        .current_dir(root())
        .status()?
        .success();
    if !ok {
        bail!("docker build failed");
    }
    let only = arg(args, "--profile");
    let seconds = arg(args, "--seconds").unwrap_or("8");
    let scene = arg(args, "--scene")
        .map(|s| format!(" --scene {s}"))
        .unwrap_or_default();
    let uid = String::from_utf8(Command::new("id").arg("-u").output()?.stdout)?;
    let gid = String::from_utf8(Command::new("id").arg("-g").output()?.stdout)?;
    let mut failed = Vec::new();
    for (name, netem) in NETEM {
        if only.is_some_and(|o| o != *name) {
            continue;
        }
        // Root only for `tc`; the harness runs as the invoking user so reports stay theirs.
        let script = format!(
            "tc qdisc add dev lo root netem {netem} && \
             setpriv --reuid={} --regid={} --clear-groups env HOME=/tmp \
             ./target/debug/xtask perf --no-build --profile {name} --seconds {seconds}{scene}",
            uid.trim(),
            gid.trim()
        );
        let ok = Command::new("docker")
            .args(["run", "--rm", "--cap-add", "NET_ADMIN", "-v"])
            // Same path as on the host: xtask knows the repo root from compile time.
            .arg(format!("{0}:{0}", root().display()))
            .arg("-w")
            .arg(root())
            .args(["zremote-netem", "sh", "-c", &script])
            .status()?
            .success();
        if !ok {
            failed.push(*name);
        }
    }
    if !failed.is_empty() {
        bail!("netem targets not met: {failed:?}");
    }
    Ok(())
}

fn opt_max(metric: &'static str, target: f64, v: Option<f64>, unit: &str) -> Row {
    match v {
        Some(v) => Row::max(metric, target, round2(v), unit),
        None => Row {
            metric,
            target: format!("≤ {target} {unit}"),
            actual: "no data".into(),
            status: Status::Fail,
        },
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

struct KillOnDrop(*mut Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // SAFETY: points at a Child on the caller's stack that outlives this guard.
        let child = unsafe { &mut *self.0 };
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn free_port() -> Result<u16> {
    Ok(std::net::UdpSocket::bind("127.0.0.1:0")?
        .local_addr()?
        .port())
}

/// user + system CPU seconds of a process.
pub fn proc_cpu_s(pid: u32) -> Result<f64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let after = &stat[stat.rfind(')').context("stat")? + 2..];
    let f: Vec<&str> = after.split_whitespace().collect();
    let ticks: f64 = f[11].parse::<f64>()? + f[12].parse::<f64>()?;
    Ok(ticks / 100.0) // CLK_TCK is 100 on Linux
}

/// Unique set size: pages only this process uses (Private_Clean + Private_Dirty).
pub fn uss_mb(pid: u32) -> Option<f64> {
    let rollup = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    let kb: f64 = rollup
        .lines()
        .filter(|l| l.starts_with("Private_Clean:") || l.starts_with("Private_Dirty:"))
        .filter_map(|l| l.split_whitespace().nth(1)?.parse::<f64>().ok())
        .sum();
    Some(kb / 1024.0)
}

/// Private memory of GPU/GL driver libraries mapped into the process (e.g. Mesa llvmpipe on
/// Xvfb maps ~20 MB of private libLLVM/libgallium pages that a machine with a GPU won't have).
pub fn gl_driver_private_mb(pid: u32) -> Option<f64> {
    const DRIVER_LIBS: &[&str] = &[
        "libLLVM",
        "libgallium",
        "/dri/",
        "libGLX_mesa",
        "libEGL_mesa",
        "libgbm",
        "nvidia",
        "libvulkan",
        "libdrm",
    ];
    let smaps = std::fs::read_to_string(format!("/proc/{pid}/smaps")).ok()?;
    let mut driver = false;
    let mut kb = 0.0;
    for line in smaps.lines() {
        let mut parts = line.split_whitespace();
        let first = parts.next().unwrap_or_default();
        if first.contains('-') && first.chars().next().is_some_and(|c| c.is_ascii_hexdigit()) {
            let path = line.split_whitespace().nth(5).unwrap_or_default();
            driver = DRIVER_LIBS.iter().any(|d| path.contains(d));
        } else if driver && (first == "Private_Clean:" || first == "Private_Dirty:") {
            kb += parts
                .next()
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(0.0);
        }
    }
    Some(kb / 1024.0)
}

pub fn rss_mb(pid: u32) -> Option<f64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kb: f64 = status
        .lines()
        .find(|l| l.starts_with("VmRSS:"))?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()?;
    Some(kb / 1024.0)
}

// ---------------------------------------------------------------- scene painter

struct Painter {
    conn: RustConnection,
    win: Window,
    white: Gcontext,
    black: Gcontext,
    ink: Gcontext,
    bg: Gcontext,
    color: Gcontext,
    rng: u64,
}

impl Painter {
    fn rand(&mut self) -> u32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        self.rng as u32
    }

    fn fill(&self, gc: Gcontext, x: i16, y: i16, w: u16, h: u16) {
        let _ = self.conn.poly_fill_rectangle(
            self.win,
            gc,
            &[Rectangle {
                x,
                y,
                width: w,
                height: h,
            }],
        );
    }

    fn marker(&self) {
        let v = marker::encode_value(zremote_proto::clock::wall_us());
        let b = marker::BLOCK as u16;
        let mut white = vec![rect(0, b)];
        let mut black = vec![rect(marker::block_x(1), b)];
        for i in 0..marker::BITS {
            let r = rect(marker::block_x(marker::SYNC + i), b);
            if (v >> (marker::BITS - 1 - i)) & 1 == 1 {
                white.push(r)
            } else {
                black.push(r)
            }
        }
        let _ = self.conn.poly_fill_rectangle(self.win, self.white, &white);
        let _ = self.conn.poly_fill_rectangle(self.win, self.black, &black);
    }
}

fn rect(x: u32, size: u16) -> Rectangle {
    Rectangle {
        x: x as i16,
        y: 0,
        width: size,
        height: size,
    }
}

fn paint(display: &str, scene: Scene, stop: &AtomicBool) {
    if let Err(e) = paint_inner(display, scene, stop) {
        eprintln!("scene painter: {e}");
    }
}

fn paint_inner(display: &str, scene: Scene, stop: &AtomicBool) -> Result<()> {
    let (conn, screen_num) = RustConnection::connect(Some(display))?;
    let screen = conn.setup().roots[screen_num].clone();
    let win = conn.generate_id()?;
    conn.create_window(
        screen.root_depth,
        win,
        screen.root,
        0,
        0,
        W,
        H,
        0,
        WindowClass::INPUT_OUTPUT,
        0,
        &CreateWindowAux::new()
            .background_pixel(0x00EE_EEEE)
            .override_redirect(1),
    )?;
    conn.map_window(win)?;
    let gc = |rgb: u32| -> Result<Gcontext> {
        let id = conn.generate_id()?;
        conn.create_gc(
            id,
            win,
            &CreateGCAux::new().foreground(rgb).graphics_exposures(0),
        )?;
        Ok(id)
    };
    let mut p = Painter {
        white: gc(0xFFFFFF)?,
        black: gc(0x000000)?,
        ink: gc(0x303030)?,
        bg: gc(0xFAFAFA)?,
        color: gc(0x1E6FD9)?,
        conn,
        win,
        rng: 0x9E37_79B9_7F4A_7C15,
    };
    p.fill(p.bg, 200, 100, 1500, 900);
    p.conn.flush()?;

    let tick = Duration::from_micros(16_667);
    let (mut cx, mut cy) = (220i16, 120i16);
    let mut frame = 0u32;
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        match scene {
            Scene::Static => {}
            Scene::Typing => {
                if frame.is_multiple_of(3) {
                    // ~20 characters per second
                    p.fill(p.ink, cx, cy, 9, 14);
                    cx += 11 + if p.rand().is_multiple_of(6) { 8 } else { 0 };
                    if cx > 1650 {
                        cx = 220;
                        cy += 20;
                        if cy > 960 {
                            cy = 120;
                            p.fill(p.bg, 200, 100, 1500, 900);
                        }
                    }
                }
            }
            Scene::Scroll => {
                let step = 8;
                let _ = p.conn.copy_area(
                    win,
                    win,
                    p.white,
                    200,
                    100 + step,
                    200,
                    100,
                    1500,
                    900 - step as u16,
                );
                p.fill(p.bg, 200, 1000 - step, 1500, step as u16);
                if frame.is_multiple_of(2) {
                    let mut x = 220;
                    while x < 1650 {
                        let w = 20 + (p.rand() % 90) as i16;
                        p.fill(p.ink, x, 1000 - step - 2, w as u16, 10);
                        x += w + 12;
                    }
                }
            }
            Scene::Video => {
                let off = (frame * 7) % 1920;
                for i in 0..48u32 {
                    let x = ((i * 40 + off) % 1920) as i16;
                    let c =
                        0x10_10_10u32.wrapping_mul((i + frame) % 15 + 1) ^ (p.rand() & 0x3F3F3F);
                    let _ = p.conn.change_gc(
                        p.color,
                        &x11rb::protocol::xproto::ChangeGCAux::new().foreground(c),
                    );
                    p.fill(p.color, x, 0, 40, H);
                }
                for _ in 0..150 {
                    let (x, y) = ((p.rand() % 1900) as i16, (p.rand() % 1060) as i16);
                    let c = p.rand() & 0xFFFFFF;
                    let _ = p.conn.change_gc(
                        p.color,
                        &x11rb::protocol::xproto::ChangeGCAux::new().foreground(c),
                    );
                    p.fill(p.color, x, y, 24, 24);
                }
            }
        }
        if scene != Scene::Static {
            p.marker();
        }
        p.conn.flush()?;
        frame += 1;
        next += tick;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    Ok(())
}
