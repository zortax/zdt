//! The two ends of a connection, joined by a pipe in one process.

use std::path::PathBuf;

use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use zdt_core::search::files::Walk;
use zdt_core::search::grep::{Cancel, Query};
use zdt_core::tree::Filter;
use zdt_host::request::GitRequest;
use zdt_host::{Exec, Local, Machine, Remote};

/// A remote machine that is this one, at the far end of a pipe.
async fn joined() -> Machine {
    let (editor_side, daemon_side) = tokio::io::duplex(64 * 1024);
    let (daemon_read, daemon_write) = tokio::io::split(daemon_side);
    tokio::spawn(async move {
        let _ = zdt_host::serve::serve(daemon_read, daemon_write, Local::new()).await;
    });
    let remote = Remote::new("self", tokio::runtime::Handle::current());
    let (editor_read, editor_write) = tokio::io::split(editor_side);
    let ending = remote
        .connect(editor_read, editor_write)
        .await
        .expect("the handshake succeeds");
    tokio::spawn(ending);
    Machine::Remote(remote)
}

fn temp(name: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!("zdt-mux-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("src")).expect("made");
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").expect("written");
    root
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn requests_cross_the_pipe() {
    let root = temp("requests");
    let machine = joined().await;
    assert!(!machine.is_local());

    let path = root.join("note.txt");
    machine
        .write(&path, b"hello\n".to_vec())
        .await
        .expect("written");
    let read = machine.read(&path, None).await.expect("read");
    assert_eq!(&*read.bytes, b"hello\n");
    assert!(
        machine
            .read(&root.join("nowhere"), None)
            .await
            .expect_err("missing")
            .is_not_found()
    );

    let listed = machine
        .list(&root, &root, Filter::default(), false)
        .await
        .expect("listed")
        .expect("a directory");
    assert_eq!(listed.len(), 2);

    let resolved = machine.resolve(&root).await.expect("resolved");
    assert_eq!(resolved.root, std::fs::canonicalize(&root).expect("real"));

    let head = machine
        .git(GitRequest::Head { root: root.clone() })
        .await
        .expect("asked");
    assert!(matches!(head, zdt_host::GitResponse::Head(None)));

    let output = machine
        .run(vec!["echo".to_owned(), "hi".to_owned()], &root)
        .await
        .expect("ran");
    assert!(output.success());
    assert_eq!(&*output.stdout, b"hi\n");
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn walks_and_greps_stream_across() {
    let root = temp("streams");
    let machine = joined().await;
    let walked = machine
        .walk_all(&root, Walk::default())
        .await
        .expect("walked");
    assert_eq!(walked, ["src/main.rs"]);

    let query = Query {
        pattern: "main".to_owned(),
        ..Query::default()
    };
    let mut hits = machine
        .grep(&root, query, Cancel::new())
        .await
        .expect("started");
    let mut found = Vec::new();
    while let Some(batch) = hits.recv().await {
        found.extend(batch);
    }
    assert_eq!(found.len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_process_speaks_through_its_channel() {
    let machine = joined().await;
    let stdio = machine
        .spawn_process(&Exec {
            program: "cat".to_owned(),
            args: Vec::new(),
            cwd: std::env::temp_dir(),
            env: Default::default(),
        })
        .await
        .expect("started");
    let zdt_host::Stdio {
        mut reader,
        mut writer,
        finish,
    } = stdio;
    writer.write_all(b"ping\n").await.expect("written");
    let mut line = [0u8; 5];
    reader.read_exact(&mut line).await.expect("echoed");
    assert_eq!(&line, b"ping\n");
    // Closing the input ends `cat`, and its output ends with it.
    writer.shutdown().await.expect("closed");
    drop(writer);
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).await.expect("ended");
    assert!(rest.is_empty());
    finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watch_reports_a_write() {
    let root = temp("watch");
    let machine = joined().await;
    let mut watching = machine.watch(&root, None).await.expect("watched");
    watching.handle.sync().await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    std::fs::write(root.join("src/lib.rs"), "").expect("written");
    let change = tokio::time::timeout(std::time::Duration::from_secs(5), watching.changes.recv())
        .await
        .expect("in time")
        .expect("a change");
    assert!(change.path.ends_with("lib.rs"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminal_runs_a_program() {
    let machine = joined().await;
    let pipes = machine
        .open_terminal(zdt_host::TerminalSpec {
            argv: vec![
                "sh".to_owned(),
                "-c".to_owned(),
                "echo hello; exit 3".to_owned(),
            ],
            cwd: std::env::temp_dir(),
            env: Default::default(),
            columns: 80,
            lines: 24,
        })
        .expect("a remote machine");
    let mut drawn = Vec::new();
    while let Ok(bytes) = pipes.output.recv_async().await {
        drawn.extend(bytes);
    }
    assert!(String::from_utf8_lossy(&drawn).contains("hello"));
    let exit = pipes.exit.try_recv().expect("an exit status");
    assert_eq!(exit.code, Some(3));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dropped_connection_fails_what_waits() {
    let (editor_side, daemon_side) = tokio::io::duplex(64 * 1024);
    let (daemon_read, daemon_write) = tokio::io::split(daemon_side);
    let serving = tokio::spawn(async move {
        let _ = zdt_host::serve::serve(daemon_read, daemon_write, Local::new()).await;
    });
    let remote = Remote::new("self", tokio::runtime::Handle::current());
    let (editor_read, editor_write) = tokio::io::split(editor_side);
    let ending = remote
        .connect(editor_read, editor_write)
        .await
        .expect("the handshake succeeds");
    assert!(remote.is_connected());
    serving.abort();
    let why = tokio::time::timeout(std::time::Duration::from_secs(5), ending)
        .await
        .expect("it ends");
    assert!(!why.is_empty());
    assert!(!remote.is_connected());
    let machine = Machine::Remote(remote);
    let error = machine
        .read(std::path::Path::new("/x"), None)
        .await
        .expect_err("nothing answers");
    assert!(matches!(error, zdt_host::HostError::Disconnected(_)));
}
