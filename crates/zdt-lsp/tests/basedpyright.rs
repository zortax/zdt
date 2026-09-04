//! The shipped `basedpyright` entry, against the real server.
//!
//! Skipped when the server is not installed, because a machine without it is not a defect in
//! this crate.

use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use lsp_types::Position;
use zdt_core::config::Config;
use zdt_lsp::client::{Client, Notice};
use zdt_lsp::registry::wanted_for;

/// A project with one Python file in it.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("zdt-basedpyright-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("a directory");
        std::fs::write(root.join("pyproject.toml"), "[project]\nname = \"smoke\"\n")
            .expect("a file");
        Self(root)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn installed(command: &str) -> bool {
    std::process::Command::new(command)
        .arg("--version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok()
}

#[tokio::test]
async fn the_shipped_entry_starts_and_answers_for_a_python_file() {
    let servers = &Config::default().lsp.servers;
    let server = servers.get("basedpyright").expect("basedpyright ships");
    if !installed(&server.command) {
        eprintln!("skipped: {} is not installed", server.command);
        return;
    }

    let temp = Temp::new();
    let file = temp.0.join("main.py");
    let text = "def greet(name: str) -> str:\n    return \"hi \" + name\n\nprint(undefined_name)\n";
    std::fs::write(&file, text).expect("a file");

    let wanted = wanted_for(servers, "python", &file, &temp.0);
    assert_eq!(wanted.len(), 1, "one server claims python");
    assert_eq!(wanted[0].root, temp.0, "rooted at the pyproject");

    let (notices, inbox) = mpsc::channel::<Notice>();
    let mut client = Client::start(&wanted[0], notices)
        .await
        .expect("the server starts");
    client.open(&file, "python", 1, text.to_owned());

    // A hover on `greet` says what it is.
    let hover = client
        .hover(&file, Position::new(0, 5))
        .await
        .expect("the server answers")
        .expect("the definition has a hover");
    let shown = match hover.contents {
        lsp_types::HoverContents::Markup(markup) => markup.value,
        lsp_types::HoverContents::Scalar(lsp_types::MarkedString::String(text)) => text,
        other => format!("{other:?}"),
    };
    assert!(
        shown.contains("greet"),
        "the hover names the function: {shown}"
    );

    // And the undefined name is reported.
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut reported = Vec::new();
    while Instant::now() < deadline {
        if let Ok(Notice::Diagnostics { diagnostics, .. }) = inbox.try_recv()
            && !diagnostics.is_empty()
        {
            reported = diagnostics;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        reported
            .iter()
            .any(|diagnostic| diagnostic.message.contains("undefined_name")),
        "the undefined name is diagnosed: {reported:?}"
    );

    client.shutdown().await.expect("a clean shutdown");
}
