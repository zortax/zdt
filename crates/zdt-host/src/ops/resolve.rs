//! What a directory is, as the machine sees it.

use std::path::Path;

use zdt_core::Project;

use crate::error::HostError;
use crate::request::Resolved;

/// Resolves `dir`: canonical, its two roots, its repository, and the machine around it.
pub fn resolve(dir: &Path) -> Result<Resolved, HostError> {
    let dir = expand_home(dir);
    let dir = dir.as_path();
    let root = std::fs::canonicalize(dir).map_err(|error| HostError::io(dir, &error))?;
    if !root.is_dir() {
        return Err(HostError::Io {
            path: dir.to_path_buf(),
            kind: crate::error::IoKind::NotFound,
            message: "not a directory".to_owned(),
        });
    }
    let project = Project::session(&root);
    let dot_git = zdt_git::Repo::open(&root).ok().map(|repo| repo.dot_git());
    Ok(Resolved {
        git_branch: project.git_branch(),
        tooling_root: project.tooling_root().to_path_buf(),
        root,
        dot_git,
        home: dirs::home_dir().unwrap_or_default(),
        shell: std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned()),
        triple: crate::triple(),
    })
}

/// `~` at the front of `path`, as this machine's home directory.
fn expand_home(path: &Path) -> std::path::PathBuf {
    let Ok(rest) = path.strip_prefix("~") else {
        return path.to_path_buf();
    };
    match dirs::home_dir() {
        Some(home) => home.join(rest),
        None => path.to_path_buf(),
    }
}
