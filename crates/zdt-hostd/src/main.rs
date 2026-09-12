//! The host daemon.
//!
//! One process per connection, started by the editor over ssh with the connection on its stdio.
//! It serves the editor's requests against this machine's files and processes, and it ends when
//! the connection does.
//!
//! ```text
//! zdt ──ssh──► zdt-hostd ──► files, git, language servers, terminals, zdt-agentd
//! ```

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("--stdio") => {}
        Some("--version") => {
            println!(
                "zdt-hostd {} {} {}",
                env!("CARGO_PKG_VERSION"),
                zdt_host::PROTOCOL,
                zdt_host::triple()
            );
            return Ok(());
        }
        Some(other) => anyhow::bail!("unknown argument: {other}"),
        None => anyhow::bail!("usage: zdt-hostd --stdio | --version"),
    }

    // Everything said goes to stderr, which ssh carries back to the editor's log.
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("ZDT_LOG")
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .init();

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    runtime.block_on(async {
        let stdin = tokio::io::stdin();
        let stdout = tokio::io::stdout();
        zdt_host::serve::serve(stdin, stdout, zdt_host::Local::new()).await
    })?;
    tracing::info!("the editor hung up");
    Ok(())
}
