//! Putting the daemon on a machine.
//!
//! Before a connection is opened the machine is asked what it is and which daemon it has. When
//! the daemon there is missing or another release, the binaries built for that machine are sent
//! over ssh's stdin as a tar archive and swapped into place whole.
//!
//! ```text
//! <data>/zdt/remote/<version>/<triple>/       here: zdt-hostd, zdt-agentd, VERSION
//! ~/.local/share/zdt/bin/<version>/           there: the same, unpacked
//! ~/.local/share/zdt/bin/current -> <version> there: what is run
//! ```

use std::path::{Path, PathBuf};

use crate::error::HostError;
use crate::ssh::{self, Target};

/// One line saying which daemon is installed: `zdt-hostd <semver> <protocol> <triple>`.
#[must_use]
pub fn version_line() -> String {
    format!(
        "zdt-hostd {} {} {}\n",
        env!("CARGO_PKG_VERSION"),
        crate::PROTOCOL,
        crate::triple()
    )
}

/// What the machine said about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Probe {
    /// What it is built as, as a release names it.
    pub triple: String,
    /// The version line of the daemon installed there, when there is one.
    pub installed: Option<String>,
    /// Its login shell.
    pub shell: String,
}

impl Probe {
    /// Whether the daemon there is the one this editor speaks with.
    #[must_use]
    pub fn is_current(&self) -> bool {
        self.installed
            .as_deref()
            .is_some_and(|line| line.trim() == version_line().trim())
    }
}

/// Asks `target` what it is and what it has.
pub async fn probe(target: &Target, bin: &str) -> Result<Probe, HostError> {
    let script = format!(
        "uname -sm; printf 'shell=%s\\n' \"$SHELL\"; cat {bin}/current/VERSION 2>/dev/null || true"
    );
    let out = ssh::run(target, &script, &[]).await?;
    let mut lines = out.lines();
    let uname = lines.next().unwrap_or_default();
    let mut probe = Probe {
        triple: triple_of(uname),
        ..Probe::default()
    };
    for line in lines {
        if let Some(shell) = line.strip_prefix("shell=") {
            probe.shell = shell.to_owned();
        } else if line.starts_with("zdt-hostd ") {
            probe.installed = Some(line.to_owned());
        }
    }
    Ok(probe)
}

/// The target triple `uname -sm` describes.
#[must_use]
pub fn triple_of(uname: &str) -> String {
    let mut parts = uname.split_whitespace();
    let system = parts.next().unwrap_or_default();
    let machine = parts.next().unwrap_or_default();
    let arch = match machine {
        "x86_64" | "amd64" => "x86_64",
        "aarch64" | "arm64" => "aarch64",
        other => other,
    };
    let os = match system {
        "Linux" => "unknown-linux-gnu",
        "Darwin" => "apple-darwin",
        other => other,
    };
    format!("{arch}-{os}")
}

/// Where the binaries for `triple` are on this machine.
///
/// `configured` names a directory: one holding `zdt-hostd` itself is used as it is, which is
/// what a build directory is; any other holds one directory per triple. Empty means the data
/// directory.
#[must_use]
pub fn binaries_for(configured: &Path, triple: &str) -> PathBuf {
    if !configured.as_os_str().is_empty() {
        if configured.join("zdt-hostd").is_file() {
            return configured.to_path_buf();
        }
        return configured.join(triple);
    }
    dirs::data_dir()
        .unwrap_or_default()
        .join("zdt")
        .join("remote")
        .join(env!("CARGO_PKG_VERSION"))
        .join(triple)
}

/// The archive that installs the daemon: the two binaries and the version line.
///
/// Blocking: it reads the binaries.
pub fn archive(binaries: &Path) -> Result<Vec<u8>, HostError> {
    let mut out = Vec::new();
    {
        let mut tar = tar::Builder::new(&mut out);
        for name in ["zdt-hostd", "zdt-agentd"] {
            let path = binaries.join(name);
            let mut file =
                std::fs::File::open(&path).map_err(|error| HostError::io(&path, &error))?;
            tar.append_file(name, &mut file)
                .map_err(|error| HostError::io(&path, &error))?;
        }
        let version = version_line();
        let mut header = tar::Header::new_gnu();
        header.set_size(version.len() as u64);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "VERSION", version.as_bytes())
            .map_err(|error| HostError::io(binaries, &error))?;
        tar.finish()
            .map_err(|error| HostError::io(binaries, &error))?;
    }
    Ok(out)
}

/// Installs `archive` on `target` under `bin`, and points `current` at it.
///
/// Unpacked beside the old version and swapped in by renaming a link, so a connection that
/// breaks half way leaves the old daemon in place.
pub async fn install(target: &Target, bin: &str, archive: &[u8]) -> Result<(), HostError> {
    let version = env!("CARGO_PKG_VERSION");
    let script = format!(
        "set -e; d={bin}; s=\"$d/.staging.$$\"; mkdir -p \"$s\" && tar xf - -C \"$s\" \
         && chmod 755 \"$s\"/zdt-* && rm -rf \"$d/{version}\" && mv \"$s\" \"$d/{version}\" \
         && ln -sfn {version} \"$d/current.new\" && mv -T \"$d/current.new\" \"$d/current\""
    );
    ssh::run(target, &script, archive).await.map(|_| ())
}

/// The script that starts the daemon under `bin`.
///
/// A command run over ssh gets the daemon's own bare `PATH`, never the one a login shell sets,
/// and everything the daemon starts inherits it: a language server, a terminal's program, the
/// agent daemon and the `claude` it looks for. So the login shell is asked what its `PATH` is
/// first, with only its last line taken because a profile may print, and the usual per-user bin
/// directories are added behind it for a profile that sets nothing.
#[must_use]
pub fn start_script(bin: &str) -> String {
    format!(
        "p=$(\"${{SHELL:-/bin/sh}}\" -l -c 'printf %s \"$PATH\"' 2>/dev/null </dev/null | tail -n 1); \
         [ -n \"$p\" ] && PATH=\"$p\"; \
         PATH=\"$PATH:$HOME/.local/bin:$HOME/.cargo/bin:$HOME/.npm-global/bin:$HOME/bin\"; \
         export PATH; exec {bin}/current/zdt-hostd --stdio"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uname_becomes_a_triple() {
        assert_eq!(triple_of("Linux x86_64"), "x86_64-unknown-linux-gnu");
        assert_eq!(triple_of("Linux aarch64"), "aarch64-unknown-linux-gnu");
        assert_eq!(triple_of("Darwin arm64"), "aarch64-apple-darwin");
    }

    #[test]
    fn a_build_directory_is_used_as_it_is() {
        let directory = std::env::temp_dir().join(format!("zdt-deploy-{}", std::process::id()));
        std::fs::create_dir_all(&directory).expect("made");
        std::fs::write(directory.join("zdt-hostd"), "").expect("written");
        assert_eq!(
            binaries_for(&directory, "x86_64-unknown-linux-gnu"),
            directory
        );
        let _ = std::fs::remove_dir_all(&directory);
        assert!(binaries_for(Path::new(""), "x").ends_with("remote/0.1.0/x"));
    }

    #[test]
    fn the_start_script_takes_the_login_shells_path() {
        let script = start_script("~/.local/share/zdt/bin");
        assert!(script.contains("-l -c"));
        assert!(script.contains(".local/bin"));
        assert!(script.ends_with("exec ~/.local/share/zdt/bin/current/zdt-hostd --stdio"));
    }

    #[test]
    fn the_installed_line_is_compared_whole() {
        let probe = Probe {
            installed: Some(version_line()),
            ..Probe::default()
        };
        assert!(probe.is_current());
        let probe = Probe {
            installed: Some("zdt-hostd 0.0.1 1 x".to_owned()),
            ..Probe::default()
        };
        assert!(!probe.is_current());
    }
}
