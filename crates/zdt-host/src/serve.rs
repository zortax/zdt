//! The far end of a connection: serving an editor's requests on this machine.
//!
//! One connection, one [`Local`]. Control requests are answered on the runtime; every channel
//! opened is a task of its own bridging bytes between the wire and a program, a socket, a watch
//! or a search.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::mpsc;

use crate::error::HostError;
use crate::local::Local;
use crate::mux::{Control, OpenKind};
use crate::request::{Exit, Request, Resize, TerminalSpec};
use crate::watch::{WatchEvent, WatchHandle};
use crate::wire::{self, CONTROL, DATA_LIMIT, Frame};

/// How many frames the writer holds before a channel task waits.
const OUT_DEPTH: usize = 1024;

/// How many changes a watch batches into one frame at most.
const WATCH_BATCH: usize = 256;

/// Where a channel's input goes, and what a close or a resize reaches.
struct Sink {
    /// Bytes from the editor. Dropped on close, which the channel's task sees as the end.
    input: Option<mpsc::Sender<Vec<u8>>>,
    /// A terminal's grid size.
    resize: Option<mpsc::UnboundedSender<Resize>>,
    /// A watch, for its sync.
    watch: Option<Arc<WatchHandle>>,
    /// A search, for its cancel.
    cancel: Option<zdt_core::search::grep::Cancel>,
}

struct Session {
    local: Local,
    out: mpsc::Sender<Frame>,
    sinks: Mutex<HashMap<u32, Sink>>,
    next_channel: std::sync::atomic::AtomicU32,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Session {
    async fn control(&self, message: &Control) {
        if let Ok(frame) = Frame::control(message) {
            let _ = self.out.send(frame).await;
        }
    }

    async fn data(&self, channel: u32, bytes: &[u8]) -> bool {
        for chunk in bytes.chunks(DATA_LIMIT) {
            if self
                .out
                .send(Frame::data(channel, chunk.to_vec()))
                .await
                .is_err()
            {
                return false;
            }
        }
        true
    }

    async fn close(&self, channel: u32) {
        lock(&self.sinks).remove(&channel);
        self.control(&Control::Close { channel }).await;
    }

    fn next_channel(&self) -> u32 {
        self.next_channel
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    }
}

/// Serves one editor over `reader` and `writer` until the connection ends.
pub async fn serve<R, W>(mut reader: R, mut writer: W, local: Local) -> Result<(), HostError>
where
    R: AsyncRead + Send + Unpin + 'static,
    W: AsyncWrite + Send + Unpin + 'static,
{
    let hello = wire::read(&mut reader)
        .await
        .map_err(|error| HostError::Refused(format!("no hello: {error}")))?
        .ok_or_else(|| HostError::Refused("the editor hung up before a hello".to_owned()))?;
    let answer = match wire::decode::<Control>(&hello.payload) {
        Ok(Control::Hello { version, .. }) if version == crate::PROTOCOL => Control::Welcome {
            version: crate::PROTOCOL,
            triple: crate::triple(),
        },
        Ok(Control::Hello { version, .. }) => Control::Refused {
            reason: format!(
                "this daemon speaks protocol {}, not {version}",
                crate::PROTOCOL
            ),
        },
        _ => Control::Refused {
            reason: "expected a hello".to_owned(),
        },
    };
    wire::write(&mut writer, &Frame::control(&answer)?)
        .await
        .map_err(|error| HostError::Refused(format!("cannot answer a hello: {error}")))?;
    if matches!(answer, Control::Refused { .. }) {
        return Ok(());
    }

    let (out, mut outbox) = mpsc::channel::<Frame>(OUT_DEPTH);
    let session = Arc::new(Session {
        local,
        out,
        sinks: Mutex::new(HashMap::new()),
        next_channel: std::sync::atomic::AtomicU32::new(1),
    });
    let writing = tokio::spawn(async move {
        while let Some(frame) = outbox.recv().await {
            if wire::write(&mut writer, &frame).await.is_err() {
                return;
            }
        }
    });

    while let Ok(Some(frame)) = wire::read(&mut reader).await {
        if frame.channel != CONTROL {
            let input = lock(&session.sinks)
                .get(&frame.channel)
                .and_then(|sink| sink.input.clone());
            if let Some(input) = input {
                let _ = input.send(frame.payload).await;
            }
            continue;
        }
        let control = match wire::decode::<serde_json::Value>(&frame.payload).and_then(|value| {
            serde_json::from_value::<Control>(value)
                .map_err(|error| HostError::Refused(error.to_string()))
        }) {
            Ok(control) => control,
            Err(error) => {
                tracing::debug!("a control message this daemon has no word for: {error}");
                continue;
            }
        };
        match control {
            Control::Request { id, body } => {
                let session = Arc::clone(&session);
                tokio::spawn(async move {
                    let body = match body {
                        Request::WatchSync { channel } => {
                            let watch = lock(&session.sinks)
                                .get(&channel)
                                .and_then(|sink| sink.watch.clone());
                            if let Some(watch) = watch {
                                watch.sync().await;
                            }
                            Ok(crate::request::Response::Done)
                        }
                        other => session.local.serve(other).await,
                    };
                    session.control(&Control::Response { id, body }).await;
                });
            }
            Control::Open { id, kind } => {
                let session = Arc::clone(&session);
                tokio::spawn(async move { open(session, id, kind).await });
            }
            Control::Resize { channel, size } => {
                let resize = lock(&session.sinks)
                    .get(&channel)
                    .and_then(|sink| sink.resize.clone());
                if let Some(resize) = resize {
                    let _ = resize.send(size);
                }
            }
            Control::Close { channel } => {
                let cancel = lock(&session.sinks)
                    .get(&channel)
                    .and_then(|sink| sink.cancel.clone());
                if let Some(cancel) = cancel {
                    cancel.stop();
                }
                lock(&session.sinks).remove(&channel);
            }
            Control::Hello { .. }
            | Control::Welcome { .. }
            | Control::Refused { .. }
            | Control::Response { .. }
            | Control::Opened { .. }
            | Control::Failed { .. }
            | Control::Exited { .. } => {}
        }
    }
    lock(&session.sinks).clear();
    writing.abort();
    Ok(())
}

/// Opens one channel and runs it to its end.
async fn open(session: Arc<Session>, id: u64, kind: OpenKind) {
    let channel = session.next_channel();
    let (input, input_rx) = mpsc::channel::<Vec<u8>>(crate::local::STREAM_DEPTH);
    let mut sink = Sink {
        input: Some(input),
        resize: None,
        watch: None,
        cancel: None,
    };
    let opened = Control::Opened { id, channel };

    match kind {
        OpenKind::Watch { root, dot_git } => {
            let Some(watching) = crate::watch::watch_local(&root, dot_git.as_deref()) else {
                session
                    .control(&Control::Failed {
                        id,
                        error: HostError::Refused(format!("{} cannot be watched", root.display())),
                    })
                    .await;
                return;
            };
            let crate::watch::Watching {
                mut changes,
                flooded,
                handle,
            } = watching;
            let handle = Arc::new(handle);
            sink.watch = Some(Arc::clone(&handle));
            sink.input = None;
            lock(&session.sinks).insert(channel, sink);
            session.control(&opened).await;
            handle.sync().await;
            while let Some(first) = changes.recv().await {
                let mut batch = vec![first];
                while batch.len() < WATCH_BATCH {
                    match changes.try_recv() {
                        Ok(change) => batch.push(change),
                        Err(_) => break,
                    }
                }
                let event = if flooded.swap(false, std::sync::atomic::Ordering::Relaxed) {
                    WatchEvent::Flooded
                } else {
                    WatchEvent::Changes(batch)
                };
                let Ok(bytes) = wire::encode(&event) else {
                    continue;
                };
                if !lock(&session.sinks).contains_key(&channel)
                    || !session.data(channel, &bytes).await
                {
                    break;
                }
            }
            session.close(channel).await;
        }
        OpenKind::Grep { root, query } => {
            let cancel = zdt_core::search::grep::Cancel::new();
            sink.cancel = Some(cancel.clone());
            sink.input = None;
            lock(&session.sinks).insert(channel, sink);
            session.control(&opened).await;
            let mut hits = session.local.grep(&root, query, cancel);
            while let Some(batch) = hits.recv().await {
                let Ok(bytes) = wire::encode(&batch) else {
                    continue;
                };
                if !session.data(channel, &bytes).await {
                    break;
                }
            }
            session.close(channel).await;
        }
        OpenKind::Walk { root, options } => {
            sink.input = None;
            lock(&session.sinks).insert(channel, sink);
            session.control(&opened).await;
            let mut paths = session.local.walk(&root, options);
            while let Some(batch) = paths.recv().await {
                let Ok(bytes) = wire::encode(&batch) else {
                    continue;
                };
                if !lock(&session.sinks).contains_key(&channel)
                    || !session.data(channel, &bytes).await
                {
                    break;
                }
            }
            session.close(channel).await;
        }
        OpenKind::Process(exec) => {
            let stdio = match crate::process::spawn_local(&exec) {
                Ok(stdio) => stdio,
                Err(error) => {
                    session.control(&Control::Failed { id, error }).await;
                    return;
                }
            };
            lock(&session.sinks).insert(channel, sink);
            session.control(&opened).await;
            bridge(&session, channel, stdio.reader, stdio.writer, input_rx).await;
            (stdio.finish)().await;
            session.close(channel).await;
        }
        OpenKind::Agent => {
            let mut last_spawn = None;
            let stream = match crate::agent::connect_local(&mut last_spawn).await {
                Ok(stream) => stream,
                Err(said) => {
                    session
                        .control(&Control::Failed {
                            id,
                            error: HostError::Refused(said),
                        })
                        .await;
                    return;
                }
            };
            lock(&session.sinks).insert(channel, sink);
            session.control(&opened).await;
            let (reader, writer) = stream.into_split();
            bridge(&session, channel, reader, writer, input_rx).await;
            session.close(channel).await;
        }
        OpenKind::Terminal(spec) => {
            let (resize, resize_rx) = mpsc::unbounded_channel::<Resize>();
            sink.resize = Some(resize);
            lock(&session.sinks).insert(channel, sink);
            match terminal(&session, channel, spec, input_rx, resize_rx).await {
                Ok(exit) => {
                    session.control(&opened).await;
                    let exit = exit.await;
                    session.control(&Control::Exited { channel, exit }).await;
                }
                Err(error) => {
                    lock(&session.sinks).remove(&channel);
                    session.control(&Control::Failed { id, error }).await;
                    return;
                }
            }
            session.close(channel).await;
        }
    }
}

/// Carries bytes between a channel and a program's stdio until either side ends.
async fn bridge<R, W>(
    session: &Arc<Session>,
    channel: u32,
    mut reader: R,
    mut writer: W,
    mut input: mpsc::Receiver<Vec<u8>>,
) where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut buffer = vec![0u8; DATA_LIMIT];
    let mut writing = true;
    loop {
        tokio::select! {
            read = reader.read(&mut buffer) => match read {
                Ok(0) | Err(_) => break,
                Ok(count) => {
                    if !session.data(channel, &buffer[..count]).await {
                        break;
                    }
                }
            },
            typed = input.recv(), if writing => match typed {
                Some(bytes) => {
                    if writer.write_all(&bytes).await.is_err() {
                        break;
                    }
                }
                // The editor closed its side: the program's input ends, its output goes on.
                None => {
                    writing = false;
                    let _ = writer.shutdown().await;
                }
            },
        }
    }
}

/// Starts `spec` behind a pseudo terminal and bridges it to `channel`.
///
/// Answers once the program has started, with what tells how it ended.
async fn terminal(
    session: &Arc<Session>,
    channel: u32,
    spec: TerminalSpec,
    mut input: mpsc::Receiver<Vec<u8>>,
    mut resize: mpsc::UnboundedReceiver<Resize>,
) -> Result<impl std::future::Future<Output = Exit>, HostError> {
    use portable_pty::{CommandBuilder, PtySize, native_pty_system};

    let pair = native_pty_system()
        .openpty(PtySize {
            rows: spec.lines.max(1),
            cols: spec.columns.max(1),
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|error| HostError::Refused(error.to_string()))?;
    let mut command = match spec.argv.split_first() {
        Some((first, rest)) => {
            let mut command = CommandBuilder::new(first);
            command.args(rest);
            command
        }
        None => {
            CommandBuilder::new(std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".to_owned()))
        }
    };
    for (name, value) in &spec.env {
        command.env(name, value);
    }
    command.cwd(&spec.cwd);
    let mut child = pair
        .slave
        .spawn_command(command)
        .map_err(|error| HostError::Refused(error.to_string()))?;
    drop(pair.slave);
    let mut reader = pair
        .master
        .try_clone_reader()
        .map_err(|error| HostError::Refused(error.to_string()))?;
    let mut writer = pair
        .master
        .take_writer()
        .map_err(|error| HostError::Refused(error.to_string()))?;
    let master = Arc::new(Mutex::new(pair.master));

    // What the program draws, on a thread of its own: the reader blocks.
    {
        let session = Arc::clone(session);
        let handle = tokio::runtime::Handle::current();
        std::thread::Builder::new()
            .name("zdt-host-pty-read".to_owned())
            .spawn(move || {
                use std::io::Read as _;
                let mut buffer = vec![0u8; DATA_LIMIT];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) | Err(_) => return,
                        Ok(count) => {
                            let bytes = buffer[..count].to_vec();
                            if !handle.block_on(session.data(channel, &bytes)) {
                                return;
                            }
                        }
                    }
                }
            })
            .map_err(|error| HostError::Refused(error.to_string()))?;
    }

    // What is typed, and how big the grid is.
    let killer = child.clone_killer();
    let master_for_size = Arc::clone(&master);
    tokio::spawn(async move {
        use std::io::Write as _;
        loop {
            tokio::select! {
                typed = input.recv() => match typed {
                    Some(bytes) => {
                        if writer.write_all(&bytes).is_err() {
                            break;
                        }
                    }
                    None => break,
                },
                size = resize.recv() => match size {
                    Some(size) => {
                        if let Ok(master) = master_for_size.lock() {
                            let _ = master.resize(PtySize {
                                rows: size.lines,
                                cols: size.columns,
                                pixel_width: size.cell_width.saturating_mul(size.columns),
                                pixel_height: size.cell_height.saturating_mul(size.lines),
                            });
                        }
                    }
                    None => break,
                },
            }
        }
        // The editor let go: the program ends with it.
        let mut killer = killer;
        let _ = killer.kill();
    });

    Ok(async move {
        tokio::task::spawn_blocking(move || {
            let status = child.wait();
            drop(master);
            match status {
                Ok(status) => Exit {
                    code: Some(status.exit_code() as i32),
                    signal: None,
                },
                Err(_) => Exit::default(),
            }
        })
        .await
        .unwrap_or_default()
    })
}
