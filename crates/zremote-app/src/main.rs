mod cli;

fn main() -> anyhow::Result<()> {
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
        _ => {
            println!("UI arrives next; use `zremote host` / `zremote connect`");
            Ok(())
        }
    }
}
