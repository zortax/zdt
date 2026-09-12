//! A machine at the far end of one connection.
//!
//! One stream, multiplexed. The editor asks on the control channel and waits for the answer under
//! its id; a terminal, a server, a watch and a search each get a channel of their own. Two tasks
//! on the runtime carry the frames: one reads and dispatches, one writes whatever the channels
//! and the callers hand it.
//!
//! The handle outlives the connection. A call while the connection is gone fails at once, and a
//! new connection through [`Remote::reconnect`] serves every clone that was made before it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::sync::{mpsc, oneshot};
use zdt_core::search::files::Walk;
use zdt_core::search::grep::{Cancel, Hit, Query};
use zdt_core::tree::{Entry, Filter, Reader};
use zdt_core::watch::Change;

use crate::error::HostError;
use crate::local::STREAM_DEPTH;
use crate::machine::Stream;
use crate::mux::{Control, OpenKind};
use crate::process::{Exec, Stdio};
use crate::request::{Exit, Request, Resize, Response, TerminalSpec};
use crate::watch::{WatchEvent, WatchHandle, Watching};
use crate::wire::{self, CONTROL, DATA_LIMIT, Frame};

/// How many frames the writer holds before a caller waits.
const OUT_DEPTH: usize = 1024;

/// How long a stream's pipes are, for a program's stdio and the agent socket.
const PIPE: usize = 64 * 1024;

/// What arrives on one channel, in order.
enum Item {
    Data(Vec<u8>),
    Exited(Exit),
    Closed,
}

/// Where a channel's frames go.
struct End {
    items: mpsc::Sender<Item>,
}

/// A channel being opened: who waits for its number, and where its frames go.
type Opening = (oneshot::Sender<Result<u32, HostError>>, End);

/// One connection's live state, replaced whole on reconnect.
struct Link {
    out: mpsc::Sender<Frame>,
    pending: Mutex<HashMap<u64, oneshot::Sender<Result<Response, HostError>>>>,
    opening: Mutex<HashMap<u64, Opening>>,
    streams: Mutex<HashMap<u32, End>>,
}

impl Link {
    /// Fails everything that was waiting, which the connection ending does.
    fn fail_all(&self, name: &str) {
        let pending = std::mem::take(&mut *lock(&self.pending));
        for (_, waiting) in pending {
            let _ = waiting.send(Err(HostError::Disconnected(name.to_owned())));
        }
        let opening = std::mem::take(&mut *lock(&self.opening));
        for (_, (waiting, _)) in opening {
            let _ = waiting.send(Err(HostError::Disconnected(name.to_owned())));
        }
        lock(&self.streams).clear();
    }
}

struct Inner {
    name: String,
    handle: tokio::runtime::Handle,
    next_id: AtomicU64,
    link: RwLock<Option<Arc<Link>>>,
    /// The triple the far end said it is built as.
    triple: Mutex<String>,
}

/// A machine at the far end of a connection.
///
/// Cloning one is cloning a handle.
#[derive(Clone)]
pub struct Remote {
    inner: Arc<Inner>,
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Remote {
    /// A handle for the machine called `name`, not connected yet.
    ///
    /// `handle` is the runtime the frames are carried on.
    #[must_use]
    pub fn new(name: impl Into<String>, handle: tokio::runtime::Handle) -> Self {
        Self {
            inner: Arc::new(Inner {
                name: name.into(),
                handle,
                next_id: AtomicU64::new(1),
                link: RwLock::new(None),
                triple: Mutex::new(String::new()),
            }),
        }
    }

    /// What the machine is called.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.inner.name
    }

    /// What the far end is built as, once it has said.
    #[must_use]
    pub fn triple(&self) -> String {
        lock(&self.inner.triple).clone()
    }

    /// Whether a connection is up.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.inner
            .link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Speaks to the far end over `reader` and `writer`, from hello to welcome.
    ///
    /// Every clone of this handle serves the new connection from here on. The future answers
    /// once the connection ends, with why.
    pub async fn connect<R, W>(
        &self,
        mut reader: R,
        mut writer: W,
    ) -> Result<impl std::future::Future<Output = String> + Send + use<R, W>, HostError>
    where
        R: AsyncRead + Send + Unpin + 'static,
        W: AsyncWrite + Send + Unpin + 'static,
    {
        let hello = Frame::control(&Control::Hello {
            version: crate::PROTOCOL,
            editor: env!("CARGO_PKG_VERSION").to_owned(),
        })?;
        wire::write(&mut writer, &hello)
            .await
            .map_err(|error| HostError::Refused(format!("cannot say hello: {error}")))?;
        let welcome = wire::read(&mut reader)
            .await
            .map_err(|error| HostError::Refused(format!("no welcome: {error}")))?
            .ok_or_else(|| HostError::Refused("the far end hung up before a welcome".to_owned()))?;
        match wire::decode::<Control>(&welcome.payload)? {
            Control::Welcome { version, triple } if version == crate::PROTOCOL => {
                *lock(&self.inner.triple) = triple;
            }
            Control::Welcome { version, .. } => {
                return Err(HostError::Refused(format!(
                    "the far end speaks protocol {version}, this editor speaks {}",
                    crate::PROTOCOL
                )));
            }
            Control::Refused { reason } => return Err(HostError::Refused(reason)),
            other => {
                return Err(HostError::Refused(format!(
                    "expected a welcome, got {other:?}"
                )));
            }
        }

        let (out, mut outbox) = mpsc::channel::<Frame>(OUT_DEPTH);
        let link = Arc::new(Link {
            out,
            pending: Mutex::new(HashMap::new()),
            opening: Mutex::new(HashMap::new()),
            streams: Mutex::new(HashMap::new()),
        });
        *self
            .inner
            .link
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Arc::clone(&link));

        let writing = self.inner.handle.spawn(async move {
            while let Some(frame) = outbox.recv().await {
                if let Err(error) = wire::write(&mut writer, &frame).await {
                    return format!("the connection would not take a frame: {error}");
                }
            }
            "the connection was closed".to_owned()
        });

        let remote = self.clone();
        let reading = self.inner.handle.spawn(async move {
            let why = loop {
                match wire::read(&mut reader).await {
                    Ok(Some(frame)) => remote.take(&link, frame).await,
                    Ok(None) => break "the far end hung up".to_owned(),
                    Err(error) => break format!("the connection broke: {error}"),
                }
            };
            link.fail_all(remote.name());
            let mut held = remote
                .inner
                .link
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if held.as_ref().is_some_and(|held| Arc::ptr_eq(held, &link)) {
                held.take();
            }
            why
        });

        Ok(async move {
            tokio::select! {
                why = reading => why.unwrap_or_else(|_| "the reader died".to_owned()),
                why = writing => why.unwrap_or_else(|_| "the writer died".to_owned()),
            }
        })
    }

    /// One frame off the wire.
    async fn take(&self, link: &Arc<Link>, frame: Frame) {
        if frame.channel != CONTROL {
            let end = lock(&link.streams)
                .get(&frame.channel)
                .map(|end| end.items.clone());
            if let Some(items) = end {
                let _ = items.send(Item::Data(frame.payload)).await;
            }
            return;
        }
        let control = match wire::decode::<serde_json::Value>(&frame.payload).and_then(|value| {
            serde_json::from_value::<Control>(value)
                .map_err(|error| HostError::Refused(error.to_string()))
        }) {
            Ok(control) => control,
            Err(error) => {
                tracing::debug!("a control message this build has no word for: {error}");
                return;
            }
        };
        match control {
            Control::Response { id, body } => {
                if let Some(waiting) = lock(&link.pending).remove(&id) {
                    let _ = waiting.send(body);
                }
            }
            Control::Opened { id, channel } => {
                if let Some((waiting, end)) = lock(&link.opening).remove(&id) {
                    lock(&link.streams).insert(channel, end);
                    let _ = waiting.send(Ok(channel));
                }
            }
            Control::Failed { id, error } => {
                if let Some((waiting, _)) = lock(&link.opening).remove(&id) {
                    let _ = waiting.send(Err(error));
                }
            }
            Control::Exited { channel, exit } => {
                let items = lock(&link.streams)
                    .get(&channel)
                    .map(|end| end.items.clone());
                if let Some(items) = items {
                    let _ = items.send(Item::Exited(exit)).await;
                }
            }
            Control::Close { channel } => {
                let end = lock(&link.streams).remove(&channel);
                if let Some(end) = end {
                    let _ = end.items.send(Item::Closed).await;
                }
            }
            Control::Hello { .. }
            | Control::Welcome { .. }
            | Control::Refused { .. }
            | Control::Request { .. }
            | Control::Open { .. }
            | Control::Resize { .. } => {}
        }
    }

    fn link(&self) -> Result<Arc<Link>, HostError> {
        self.inner
            .link
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .ok_or_else(|| HostError::Disconnected(self.inner.name.clone()))
    }

    fn next_id(&self) -> u64 {
        self.inner.next_id.fetch_add(1, Ordering::Relaxed)
    }

    /// Sends one frame, waiting for room.
    async fn send(&self, link: &Link, frame: Frame) -> Result<(), HostError> {
        link.out
            .send(frame)
            .await
            .map_err(|_| HostError::Disconnected(self.inner.name.clone()))
    }

    /// Sends bytes on `channel`, in frames no larger than the limit.
    pub async fn send_data(&self, channel: u32, bytes: &[u8]) -> Result<(), HostError> {
        let link = self.link()?;
        for chunk in bytes.chunks(DATA_LIMIT) {
            self.send(&link, Frame::data(channel, chunk.to_vec()))
                .await?;
        }
        Ok(())
    }

    /// Says a channel is done, from this side.
    pub fn close_channel(&self, channel: u32) {
        let Ok(link) = self.link() else {
            return;
        };
        lock(&link.streams).remove(&channel);
        let Ok(frame) = Frame::control(&Control::Close { channel }) else {
            return;
        };
        if let Err(mpsc::error::TrySendError::Full(frame)) = link.out.try_send(frame) {
            let out = link.out.clone();
            self.inner.handle.spawn(async move {
                let _ = out.send(frame).await;
            });
        }
    }

    /// Asks, and waits for the answer.
    pub async fn call(&self, request: Request) -> Result<Response, HostError> {
        let link = self.link()?;
        let id = self.next_id();
        let (answer, waiting) = oneshot::channel();
        lock(&link.pending).insert(id, answer);
        let frame = Frame::control(&Control::Request { id, body: request })?;
        if let Err(error) = self.send(&link, frame).await {
            lock(&link.pending).remove(&id);
            return Err(error);
        }
        waiting
            .await
            .unwrap_or_else(|_| Err(HostError::Disconnected(self.inner.name.clone())))
    }

    /// The same, from a thread that may block.
    pub fn call_blocking(&self, request: Request) -> Result<Response, HostError> {
        self.inner.handle.block_on(self.call(request))
    }

    /// Opens a channel of `kind`, answering its number and where its frames arrive.
    async fn open(&self, kind: OpenKind) -> Result<(u32, mpsc::Receiver<Item>), HostError> {
        let link = self.link()?;
        let id = self.next_id();
        let (items, arriving) = mpsc::channel::<Item>(STREAM_DEPTH);
        let (answer, waiting) = oneshot::channel();
        lock(&link.opening).insert(id, (answer, End { items }));
        let frame = Frame::control(&Control::Open { id, kind })?;
        if let Err(error) = self.send(&link, frame).await {
            lock(&link.opening).remove(&id);
            return Err(error);
        }
        let channel = waiting
            .await
            .unwrap_or_else(|_| Err(HostError::Disconnected(self.inner.name.clone())))?;
        Ok((channel, arriving))
    }

    // ---- Streams ---------------------------------------------------------------------------

    /// Watches `root` at the far end.
    pub async fn watch(&self, root: &Path, dot_git: Option<&Path>) -> Result<Watching, HostError> {
        let (channel, mut arriving) = self
            .open(OpenKind::Watch {
                root: root.to_path_buf(),
                dot_git: dot_git.map(Path::to_path_buf),
            })
            .await?;
        let (sender, changes) = mpsc::channel::<Change>(crate::watch::WAITING);
        let flooded = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = Arc::clone(&flooded);
        self.inner.handle.spawn(async move {
            while let Some(item) = arriving.recv().await {
                let Item::Data(bytes) = item else {
                    return;
                };
                match wire::decode::<WatchEvent>(&bytes) {
                    Ok(WatchEvent::Changes(batch)) => {
                        for change in batch {
                            if sender.try_send(change).is_err() {
                                flag.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    Ok(WatchEvent::Flooded) => flag.store(true, Ordering::Relaxed),
                    Err(error) => tracing::debug!("a watch event did not read: {error}"),
                }
            }
        });
        Ok(Watching {
            changes,
            flooded,
            handle: WatchHandle::Remote {
                remote: self.clone(),
                channel,
            },
        })
    }

    /// Searches `root` at the far end.
    pub async fn grep(
        &self,
        root: &Path,
        query: Query,
        cancel: Cancel,
    ) -> Result<mpsc::Receiver<Vec<Hit>>, HostError> {
        let (channel, arriving) = self
            .open(OpenKind::Grep {
                root: root.to_path_buf(),
                query,
            })
            .await?;
        let remote = self.clone();
        // The cancel token has no wake of its own, so it is looked at between batches and on a
        // short beat while nothing arrives.
        let stop = move || cancel.is_stopped();
        Ok(self.batches::<Vec<Hit>>(channel, arriving, Some(Box::new(stop)), remote))
    }

    /// Walks `root` at the far end.
    pub async fn walk(
        &self,
        root: &Path,
        options: Walk,
    ) -> Result<mpsc::Receiver<Vec<String>>, HostError> {
        let (channel, arriving) = self
            .open(OpenKind::Walk {
                root: root.to_path_buf(),
                options,
            })
            .await?;
        Ok(self.batches::<Vec<String>>(channel, arriving, None, self.clone()))
    }

    /// Decodes one JSON batch per frame into a channel, until the far end closes.
    fn batches<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        channel: u32,
        mut arriving: mpsc::Receiver<Item>,
        stop: Option<Box<dyn Fn() -> bool + Send>>,
        remote: Remote,
    ) -> mpsc::Receiver<T> {
        let (sender, receiver) = mpsc::channel::<T>(STREAM_DEPTH);
        self.inner.handle.spawn(async move {
            let beat = std::time::Duration::from_millis(100);
            loop {
                let item = tokio::select! {
                    item = arriving.recv() => item,
                    () = tokio::time::sleep(beat), if stop.is_some() => {
                        if stop.as_ref().is_some_and(|stop| stop()) { break; }
                        continue;
                    }
                };
                let Some(Item::Data(bytes)) = item else {
                    break;
                };
                if stop.as_ref().is_some_and(|stop| stop()) {
                    break;
                }
                match wire::decode::<T>(&bytes) {
                    Ok(batch) => {
                        if sender.send(batch).await.is_err() {
                            break;
                        }
                    }
                    Err(error) => tracing::debug!("a batch did not read: {error}"),
                }
            }
            remote.close_channel(channel);
        });
        receiver
    }

    /// Bridges a bytes-both-ways channel to a local pipe.
    ///
    /// The near end of the pipe is answered; the far end is driven by a task: what is written
    /// goes out as data frames, and a close from here ends the channel from this side.
    fn pipe(&self, channel: u32, mut arriving: mpsc::Receiver<Item>) -> tokio::io::DuplexStream {
        let (near, far) = tokio::io::duplex(PIPE);
        let (mut far_read, mut far_write) = tokio::io::split(far);
        let remote = self.clone();
        self.inner.handle.spawn(async move {
            let mut buffer = vec![0u8; DATA_LIMIT];
            let mut writing_open = true;
            loop {
                tokio::select! {
                    read = far_read.read(&mut buffer), if writing_open => match read {
                        Ok(0) | Err(_) => {
                            writing_open = false;
                            remote.close_channel(channel);
                        }
                        Ok(count) => {
                            if remote.send_data(channel, &buffer[..count]).await.is_err() {
                                break;
                            }
                        }
                    },
                    item = arriving.recv() => match item {
                        Some(Item::Data(bytes)) => {
                            if far_write.write_all(&bytes).await.is_err() {
                                break;
                            }
                        }
                        Some(Item::Exited(_)) => {}
                        Some(Item::Closed) | None => break,
                    },
                }
            }
            let _ = far_write.shutdown().await;
            remote.close_channel(channel);
        });
        near
    }

    /// Starts `exec` at the far end with its stdio piped.
    pub async fn spawn_process(&self, exec: &Exec) -> Result<Stdio, HostError> {
        let (channel, arriving) = self.open(OpenKind::Process(exec.clone())).await?;
        let near = self.pipe(channel, arriving);
        let (reader, writer) = tokio::io::split(near);
        let remote = self.clone();
        let finish: crate::process::Finish = Box::new(move || {
            Box::pin(async move {
                remote.close_channel(channel);
            })
        });
        Ok(Stdio {
            reader: Box::new(reader),
            writer: Box::new(writer),
            finish,
        })
    }

    /// Connects to the agent daemon at the far end.
    pub async fn connect_agent(&self) -> Result<Stream, HostError> {
        let (channel, arriving) = self.open(OpenKind::Agent).await?;
        Ok(Box::new(self.pipe(channel, arriving)))
    }

    /// Starts a program behind a pseudo terminal at the far end.
    ///
    /// The pipes answer at once; the program starts behind them. A program that cannot be
    /// started says why as the terminal's output and ends.
    #[must_use]
    pub fn open_terminal(&self, spec: TerminalSpec) -> TerminalPipes {
        let (input, input_rx) = flume::bounded::<Vec<u8>>(STREAM_DEPTH);
        let (output_tx, output) = flume::bounded::<Vec<u8>>(STREAM_DEPTH);
        let (resize, resize_rx) = flume::unbounded::<Resize>();
        let (exit_tx, exit) = flume::bounded::<Exit>(1);
        let remote = self.clone();
        self.inner.handle.spawn(async move {
            let (channel, mut arriving) = match remote.open(OpenKind::Terminal(spec)).await {
                Ok(opened) => opened,
                Err(error) => {
                    let _ = output_tx
                        .send_async(format!("cannot start: {error}\r\n").into_bytes())
                        .await;
                    let _ = exit_tx.send(Exit {
                        code: Some(1),
                        signal: None,
                    });
                    return;
                }
            };
            loop {
                tokio::select! {
                    typed = input_rx.recv_async() => match typed {
                        Ok(bytes) => {
                            if remote.send_data(channel, &bytes).await.is_err() {
                                break;
                            }
                        }
                        // The emulator went away, which is what ends the program.
                        Err(_) => break,
                    },
                    size = resize_rx.recv_async() => {
                        if let Ok(size) = size
                            && let Ok(link) = remote.link()
                            && let Ok(frame) = Frame::control(&Control::Resize { channel, size })
                        {
                            let _ = remote.send(&link, frame).await;
                        }
                    }
                    item = arriving.recv() => match item {
                        Some(Item::Data(bytes)) => {
                            if output_tx.send_async(bytes).await.is_err() {
                                break;
                            }
                        }
                        Some(Item::Exited(exit)) => {
                            let _ = exit_tx.send(exit);
                        }
                        Some(Item::Closed) | None => break,
                    },
                }
            }
            drop(output_tx);
            remote.close_channel(channel);
        });
        TerminalPipes {
            input,
            output,
            resize,
            exit,
        }
    }

    /// What reads directories for a tree rooted at `root`, from a worker.
    #[must_use]
    pub fn tree_reader(&self, root: &Path) -> RemoteReader {
        RemoteReader {
            remote: self.clone(),
            root: root.to_path_buf(),
            fresh: false,
        }
    }
}

/// The ends of a terminal at the far end, for the emulator to hold.
pub struct TerminalPipes {
    /// What is typed.
    pub input: flume::Sender<Vec<u8>>,
    /// What the program draws.
    pub output: flume::Receiver<Vec<u8>>,
    /// The grid's size, whenever it changes.
    pub resize: flume::Sender<Resize>,
    /// How the program ended, once it has.
    pub exit: flume::Receiver<Exit>,
}

/// A tree reader over a machine at the far end.
///
/// Each read is one round trip, made from the worker the tree runs on.
pub struct RemoteReader {
    remote: Remote,
    root: PathBuf,
    fresh: bool,
}

impl Reader for RemoteReader {
    fn read(&mut self, path: &Path, filter: Filter) -> Option<Vec<Entry>> {
        let fresh = std::mem::take(&mut self.fresh);
        match self.remote.call_blocking(Request::List {
            root: self.root.clone(),
            dir: path.to_path_buf(),
            filter,
            fresh,
        }) {
            Ok(Response::Entries(entries)) => entries,
            _ => None,
        }
    }

    fn read_many(&mut self, paths: &[PathBuf], filter: Filter) -> Vec<Option<Vec<Entry>>> {
        if paths.is_empty() {
            return Vec::new();
        }
        if std::mem::take(&mut self.fresh) {
            // One fresh read of the first directory reads the rules again for the rest.
            let _ = self.remote.call_blocking(Request::List {
                root: self.root.clone(),
                dir: self.root.clone(),
                filter,
                fresh: true,
            });
        }
        match self.remote.call_blocking(Request::ListMany {
            root: self.root.clone(),
            dirs: paths.to_vec(),
            filter,
        }) {
            Ok(Response::Listings(listings)) if listings.len() == paths.len() => listings,
            _ => paths.iter().map(|_| None).collect(),
        }
    }

    fn reset(&mut self) {
        self.fresh = true;
    }
}
