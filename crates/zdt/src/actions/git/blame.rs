//! Who last changed this line, and when.

use crate::workspace::Workspace;

/// Who last touched a line, in the status line.
pub(super) fn blame(workspace: &Workspace, path: &std::path::Path, line: usize) {
    let (path, workspace) = (path.to_path_buf(), workspace.clone());
    zdt_view::detached(async move {
        let Some(directory) = path.parent().map(std::path::Path::to_path_buf) else {
            return;
        };
        let argv = vec![
            "git".to_owned(),
            "blame".to_owned(),
            "--porcelain".to_owned(),
            "-L".to_owned(),
            format!("{},{}", line + 1, line + 1),
            "--".to_owned(),
            path.to_string_lossy().into_owned(),
        ];
        let said = workspace
            .machine()
            .run(argv, &directory)
            .await
            .ok()
            .filter(zdt_host::Output::success)
            .and_then(|output| blame_line(&String::from_utf8_lossy(&output.stdout)));
        match said {
            Some(said) => workspace.say(said),
            None => workspace.say("no blame for this line"),
        }
    });
}

/// What `git blame --porcelain` said about one line, as one line.
///
/// Nothing when the file is untracked. That means "there is nothing to say".
pub(super) fn blame_line(text: &str) -> Option<String> {
    let mut author = None;
    let mut when = None;
    let mut summary = None;
    for said in text.lines() {
        if let Some(rest) = said.strip_prefix("author ") {
            author = Some(rest.to_owned());
        } else if let Some(rest) = said.strip_prefix("author-time ") {
            when = rest.parse::<i64>().ok();
        } else if let Some(rest) = said.strip_prefix("summary ") {
            summary = Some(rest.to_owned());
        }
    }

    let author = author?;
    let summary = summary.unwrap_or_default();
    match when {
        Some(when) => Some(format!("{author}, {} — {summary}", zdt_gitui::ago(when))),
        None => Some(format!("{author} — {summary}")),
    }
}
