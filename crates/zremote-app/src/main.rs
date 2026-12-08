fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();

    if std::env::args().any(|a| a == "--version" || a == "-V") {
        println!(
            "zremote {} (protocol {})",
            env!("CARGO_PKG_VERSION"),
            zremote_proto::PROTOCOL_VERSION
        );
        return Ok(());
    }

    let backend = zremote_host::capture::detect();
    tracing::info!(?backend, "zremote starting (UI arrives in Phase 1)");
    Ok(())
}
