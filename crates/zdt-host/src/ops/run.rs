//! Running a program and waiting for it.

use std::path::Path;

use crate::error::HostError;
use crate::request::Output;

/// Runs `argv` in `cwd` and answers what it left behind.
pub fn run(argv: &[String], cwd: &Path) -> Result<Output, HostError> {
    let Some((program, rest)) = argv.split_first() else {
        return Err(HostError::Refused("nothing to run".to_owned()));
    };
    let output = std::process::Command::new(program)
        .args(rest)
        .current_dir(cwd)
        .output()
        .map_err(|error| HostError::io(Path::new(program), &error))?;
    Ok(Output {
        status: output.status.code(),
        stdout: output.stdout.into(),
        stderr: output.stderr.into(),
    })
}
