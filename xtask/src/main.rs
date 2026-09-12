//! Repository chores.
//!
//! `cargo xtask remote-bins [--target <triple>]` builds `zdt-hostd` and `zdt-agentd` for a
//! machine and puts them where the editor sends them from:
//! `<data>/zdt/remote/<version>/<triple>/`. A triple other than this machine's builds through
//! `cross` when it is installed, and `cargo --target` otherwise.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("remote-bins") => {
            let mut target: Option<String> = None;
            while let Some(flag) = args.next() {
                match flag.as_str() {
                    "--target" => target = args.next(),
                    other => anyhow::bail!("unknown argument: {other}"),
                }
            }
            remote_bins(target.as_deref())
        }
        _ => {
            println!("usage: cargo xtask remote-bins [--target <triple>]");
            Ok(())
        }
    }
}

/// The workspace's top, from where this task runs.
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// This machine's triple, as `rustc` says.
fn host_triple() -> anyhow::Result<String> {
    let out = Command::new("rustc").arg("-vV").output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|line| line.strip_prefix("host: "))
        .map(str::to_owned)
        .ok_or_else(|| anyhow::anyhow!("rustc did not say its host"))
}

/// Builds the two daemons for `target` and copies them beside a version line.
fn remote_bins(target: Option<&str>) -> anyhow::Result<()> {
    let host = host_triple()?;
    let triple = target.unwrap_or(&host).to_owned();
    let root = workspace();

    let mut build = if triple != host && which("cross") {
        Command::new("cross")
    } else {
        Command::new("cargo")
    };
    build
        .current_dir(&root)
        .args(["build", "--release", "-p", "zdt-hostd", "-p", "zdt-agentd"]);
    if triple != host {
        build.args(["--target", &triple]);
    }
    let status = build.status()?;
    anyhow::ensure!(status.success(), "the build failed");

    let built = if triple == host {
        root.join("target").join("release")
    } else {
        root.join("target").join(&triple).join("release")
    };
    let version = env!("CARGO_PKG_VERSION");
    let out = dirs::data_dir()
        .ok_or_else(|| anyhow::anyhow!("there is no data directory"))?
        .join("zdt")
        .join("remote")
        .join(version)
        .join(&triple);
    std::fs::create_dir_all(&out)?;
    for name in ["zdt-hostd", "zdt-agentd"] {
        std::fs::copy(built.join(name), out.join(name))?;
    }
    // The protocol number is read off the daemon itself, so the line here is the one it says.
    let said = Command::new(out.join("zdt-hostd"))
        .arg("--version")
        .output()?;
    let line = String::from_utf8_lossy(&said.stdout);
    std::fs::write(out.join("VERSION"), line.as_ref())?;
    println!("{}", out.display());
    Ok(())
}

/// Whether `program` is on the search path.
fn which(program: &str) -> bool {
    Command::new(program)
        .arg("--version")
        .output()
        .is_ok_and(|out| out.status.success())
}
