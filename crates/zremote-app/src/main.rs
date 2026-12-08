#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod config;
mod ui;

fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    attach_console();
    let filter = std::env::var("ZREMOTE_LOG").unwrap_or_else(|_| "info".into());
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_max_level(filter.parse().unwrap_or(tracing::Level::INFO))
        .init();

    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!(
                "zremote {} (protocol {})",
                env!("CARGO_PKG_VERSION"),
                zremote_proto::PROTOCOL_VERSION
            );
            Ok(())
        }
        Some("host") => cli::host(&cli::Args::new(args[1..].to_vec())),
        Some("connect") => cli::connect(&cli::Args::new(args[1..].to_vec())),
        Some("--help" | "-h") => {
            println!(
                "zremote            open the app\nzremote host       headless host\nzremote connect    headless client"
            );
            Ok(())
        }
        _ => {
            // `zremote --connect ADDR --pin PIN`: open the app and connect right away.
            let a = cli::Args::new(args);
            let auto = match a.value("--connect") {
                Some(t) => Some((
                    cli::target(t, a.value("--server"))?,
                    a.value("--pin").unwrap_or("").to_owned(),
                )),
                None => None,
            };
            ui::run(auto)
        }
    }
}

/// Release builds use the GUI subsystem (no console window); CLI modes reattach to the
/// terminal they were started from so output is visible.
#[cfg(windows)]
fn attach_console() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    // SAFETY: plain Win32 calls with constant arguments.
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        // Absolute SendInput coordinates and DXGI pixels must agree: be per-monitor DPI aware.
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}
