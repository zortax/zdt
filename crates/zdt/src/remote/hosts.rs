//! Every machine there is a connection to.
//!
//! Built in the application's scope, beside the session registry: a connection outlives every
//! window and every session on it. A link is asked for by name, made once, and kept; asking
//! again while it is being made waits for the same one.

use std::cell::{OnceCell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use rustc_hash::FxHashMap;
use zdt_host::{Machine, Remote};
use zgui::reactive::prelude::*;
use zgui::reactive::{LocalStorage, Owner, RwSignal};

use crate::notify::Announcer;
use crate::session::{HostName, SessionId};
use crate::settings::Settings;

/// How long to wait after a connection drops before the first try, and the longest the wait
/// grows to.
const RETRY_FLOOR: Duration = Duration::from_millis(500);
const RETRY_CEILING: Duration = Duration::from_secs(30);

/// Which part of connecting is happening.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Step {
    /// Asking the machine what it is.
    Probing,
    /// Sending the daemon over.
    Installing,
    /// Starting the daemon.
    Starting,
}

impl Step {
    /// What the step is, for a message.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Probing => "connecting to",
            Self::Installing => "installing zdt-hostd on",
            Self::Starting => "starting zdt-hostd on",
        }
    }
}

/// Where a connection is.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum LinkState {
    /// Being made.
    Connecting(Step),
    /// Up.
    Up,
    /// Was up and dropped; tried again after the wait.
    Down {
        /// Why.
        reason: String,
        /// How long until the next try.
        retry_in: Duration,
    },
    /// Never came up. Tried again only when asked.
    Failed(String),
}

impl LinkState {
    /// The word a badge shows.
    #[must_use]
    pub const fn word(&self) -> &'static str {
        match self {
            Self::Connecting(_) => "connecting",
            Self::Up => "up",
            Self::Down { .. } => "down",
            Self::Failed(_) => "failed",
        }
    }
}

/// One machine's connection.
///
/// Cloning one is cloning a handle.
#[derive(Clone)]
pub struct Link {
    inner: Rc<LinkInner>,
}

struct LinkInner {
    name: HostName,
    remote: Remote,
    state: RwSignal<LinkState, LocalStorage>,
    /// The same, for whoever is waiting on it from a task.
    ready: tokio::sync::watch::Sender<LinkState>,
    /// The sessions on this machine, told when the connection comes back.
    sessions: RefCell<Vec<SessionId>>,
    /// The agent daemon there, made the first time a session asks.
    agent: OnceCell<zdt_agent_client::AgentClient>,
    /// What was probed, kept for the terminals' shell.
    shell: RefCell<String>,
}

impl Link {
    /// What the machine is called.
    #[must_use]
    pub fn name(&self) -> &HostName {
        &self.inner.name
    }

    /// The machine, as something a session works on.
    #[must_use]
    pub fn machine(&self) -> Machine {
        Machine::Remote(self.inner.remote.clone())
    }

    /// Where the connection is. Tracked.
    #[must_use]
    pub fn state(&self) -> LinkState {
        self.inner.state.get()
    }

    /// The same, without subscribing.
    #[must_use]
    pub fn state_untracked(&self) -> LinkState {
        self.inner.state.get_untracked()
    }

    /// Whether the connection is up. Tracked.
    #[must_use]
    pub fn is_up(&self) -> bool {
        self.inner.state.with(|state| *state == LinkState::Up)
    }

    /// The agent daemon on this machine, reached the first time it is asked for.
    #[must_use]
    pub fn agent(&self) -> zdt_agent_client::AgentClient {
        self.inner
            .agent
            .get_or_init(|| zdt_agent_client::AgentClient::install(self.machine()))
            .clone()
    }

    /// Notes a session that works on this machine.
    pub fn attach(&self, session: SessionId) {
        let mut sessions = self.inner.sessions.borrow_mut();
        if !sessions.contains(&session) {
            sessions.push(session);
        }
    }

    /// Forgets one.
    pub fn detach(&self, session: SessionId) {
        self.inner
            .sessions
            .borrow_mut()
            .retain(|held| *held != session);
    }

    /// The sessions on this machine.
    #[must_use]
    pub fn sessions(&self) -> Vec<SessionId> {
        self.inner.sessions.borrow().clone()
    }

    fn set_state(&self, state: LinkState) {
        if self.inner.state.with_untracked(|held| *held != state) {
            self.inner.state.set(state.clone());
        }
        let _ = self.inner.ready.send(state);
    }
}

/// Every connection, by the machine's name.
///
/// Cloning one is cloning a handle.
#[derive(Clone)]
pub struct Hosts {
    inner: Rc<Inner>,
}

struct Inner {
    settings: Settings,
    /// The application's own scope, which every connection's tasks hang off.
    owner: Owner,
    links: RefCell<FxHashMap<HostName, Link>>,
    /// What says the set of connections changed, so a picker listing them redraws.
    revision: RwSignal<u64, LocalStorage>,
    /// What connections say, when nobody nearer is listening.
    announcer: RefCell<Option<Announcer>>,
    /// Called when a connection comes back up, with the sessions on it.
    recovered: RefCell<Option<Recovered>>,
}

/// What runs when a connection comes back up.
type Recovered = Rc<dyn Fn(&Link)>;

impl Hosts {
    /// No connections yet.
    #[must_use]
    pub fn new(settings: Settings, owner: Owner) -> Self {
        Self {
            inner: Rc::new(Inner {
                settings,
                owner,
                links: RefCell::new(FxHashMap::default()),
                revision: RwSignal::new_local(0),
                announcer: RefCell::new(None),
                recovered: RefCell::new(None),
            }),
        }
    }

    /// Says what to do when a connection comes back up.
    pub fn on_recovered(&self, then: impl Fn(&Link) + 'static) {
        *self.inner.recovered.borrow_mut() = Some(Rc::new(then));
    }

    /// The connection to `name`, when one has been asked for.
    #[must_use]
    pub fn link(&self, name: &HostName) -> Option<Link> {
        self.inner.links.borrow().get(name).cloned()
    }

    /// Every connection, by name. Tracked.
    #[must_use]
    pub fn links(&self) -> Vec<Link> {
        let _ = self.inner.revision.get();
        let mut links: Vec<Link> = self.inner.links.borrow().values().cloned().collect();
        links.sort_by(|one, two| one.name().cmp(two.name()));
        links
    }

    /// Every machine the configuration names, connected or not.
    #[must_use]
    pub fn configured(&self) -> Vec<HostName> {
        self.inner.settings.with_untracked(|config| {
            config
                .remote
                .hosts
                .keys()
                .map(|name| HostName(name.clone()))
                .collect()
        })
    }

    /// The connection to `name`, up.
    ///
    /// Made when there is none, and waited for when one is being made. `announcer` hears how it
    /// goes.
    pub async fn connect(
        &self,
        name: &HostName,
        announcer: Option<Announcer>,
    ) -> Result<Link, zdt_host::HostError> {
        if let Some(announcer) = announcer.clone() {
            *self.inner.announcer.borrow_mut() = Some(announcer);
        }
        let (link, fresh) = self.link_for(name);
        if fresh || matches!(link.state_untracked(), LinkState::Failed(_)) {
            link.set_state(LinkState::Connecting(Step::Probing));
            let hosts = self.clone();
            let starting = link.clone();
            self.inner.owner.with(|| {
                zdt_view::detached(async move { hosts.maintain(starting).await });
            });
        }
        let mut ready = link.inner.ready.subscribe();
        loop {
            let state = ready.borrow_and_update().clone();
            match state {
                LinkState::Up => return Ok(link),
                LinkState::Failed(reason) => return Err(zdt_host::HostError::Refused(reason)),
                LinkState::Connecting(_) | LinkState::Down { .. } => {}
            }
            if ready.changed().await.is_err() {
                return Err(zdt_host::HostError::Disconnected(name.0.clone()));
            }
        }
    }

    /// The link for `name`, made if there is none. Answers whether it was made now.
    fn link_for(&self, name: &HostName) -> (Link, bool) {
        if let Some(link) = self.link(name) {
            return (link, false);
        }
        let handle = tokio::runtime::Handle::current();
        let (ready, _) = tokio::sync::watch::channel(LinkState::Connecting(Step::Probing));
        let link = self.inner.owner.with(|| Link {
            inner: Rc::new(LinkInner {
                name: name.clone(),
                remote: Remote::new(name.0.clone(), handle),
                state: RwSignal::new_local(LinkState::Connecting(Step::Probing)),
                ready,
                sessions: RefCell::new(Vec::new()),
                agent: OnceCell::new(),
                shell: RefCell::new(String::new()),
            }),
        });
        self.inner
            .links
            .borrow_mut()
            .insert(name.clone(), link.clone());
        self.inner.revision.update(|held| *held += 1);
        (link, true)
    }

    /// How `name` is reached, and where its daemon lives.
    fn plan(&self, name: &HostName) -> (zdt_host::ssh::Target, String, std::path::PathBuf) {
        self.inner.settings.with_untracked(|config| {
            let host = config
                .remote
                .hosts
                .get(&name.0)
                .cloned()
                .unwrap_or_default();
            let target = zdt_host::ssh::Target {
                program: std::env::var("ZDT_SSH").unwrap_or_default(),
                target: if host.ssh.is_empty() {
                    name.0.clone()
                } else {
                    host.ssh.clone()
                },
                options: host.options.clone(),
                connect_timeout: config.remote.connect_timeout,
            };
            let binaries = std::path::PathBuf::from(&config.remote.binaries);
            (target, host.bin.clone(), binaries)
        })
    }

    /// Says how connecting to `name` is going.
    fn tell(&self, name: &HostName, step: Step) {
        let key = format!("remote:{name}");
        if let Some(announcer) = self.inner.announcer.borrow().as_ref() {
            announcer.progress(
                &key,
                zgui_ui::toast::Toast::new(format!("{} {name}\u{2026}", step.label()))
                    .kind(zgui_ui::toast::ToastKind::Loading)
                    .persistent(),
            );
        }
    }

    /// Says connecting to `name` ended, and how.
    fn told(&self, name: &HostName, outcome: Result<(), &str>) {
        let key = format!("remote:{name}");
        if let Some(announcer) = self.inner.announcer.borrow().as_ref() {
            announcer.clear(&key);
            if let Err(reason) = outcome {
                announcer.fail(format!("{name}"), Some(reason.to_owned()));
            }
        }
    }

    /// One connection's whole life: up, down, and up again, until the application ends.
    async fn maintain(&self, link: Link) {
        let name = link.name().clone();
        let mut pause = RETRY_FLOOR;
        let mut was_up = false;
        loop {
            match self.bring_up(&link).await {
                Ok(ending) => {
                    pause = RETRY_FLOOR;
                    link.set_state(LinkState::Up);
                    self.told(&name, Ok(()));
                    if was_up && let Some(recovered) = self.inner.recovered.borrow().clone() {
                        recovered(&link);
                    }
                    was_up = true;
                    let why = ending.await;
                    tracing::warn!("{name}: {why}");
                    let reconnect = self
                        .inner
                        .settings
                        .with_untracked(|config| config.remote.reconnect);
                    if !reconnect {
                        link.set_state(LinkState::Failed(why));
                        return;
                    }
                    link.set_state(LinkState::Down {
                        reason: why,
                        retry_in: pause,
                    });
                }
                Err(error) => {
                    let reason = error.to_string();
                    if !was_up {
                        // Never came up: said once, and tried again only when asked.
                        link.set_state(LinkState::Failed(reason.clone()));
                        self.told(&name, Err(&reason));
                        return;
                    }
                    link.set_state(LinkState::Down {
                        reason,
                        retry_in: pause,
                    });
                }
            }
            tokio::time::sleep(pause).await;
            pause = (pause * 2).min(RETRY_CEILING);
            link.set_state(LinkState::Connecting(Step::Probing));
        }
    }

    /// Probes, installs when the daemon there is not this release's, starts it, and speaks.
    ///
    /// Answers what ends when the connection does.
    async fn bring_up(
        &self,
        link: &Link,
    ) -> Result<impl std::future::Future<Output = String> + use<>, zdt_host::HostError> {
        let name = link.name().clone();
        let (target, bin, binaries) = self.plan(&name);

        self.tell(&name, Step::Probing);
        let probe = zdt_host::deploy::probe(&target, &bin).await?;
        *link.inner.shell.borrow_mut() = probe.shell.clone();

        if !probe.is_current() {
            self.tell(&name, Step::Installing);
            let directory = zdt_host::deploy::binaries_for(&binaries, &probe.triple);
            let archive = zgui::task::blocking({
                let directory = directory.clone();
                move || zdt_host::deploy::archive(&directory)
            })
            .await
            .map_err(|error| {
                zdt_host::HostError::Refused(format!(
                    "{error}; build zdt-hostd and zdt-agentd for {} into {}",
                    probe.triple,
                    directory.display()
                ))
            })?;
            // On the background runtime: feeding an archive through ssh is a great many small
            // writes, and the frame loop must not be the thread polling them.
            let (installing, installed_bin) = (target.clone(), bin.clone());
            zgui::task::background(async move {
                zdt_host::deploy::install(&installing, &installed_bin, &archive).await
            })
            .await?;
        }

        self.tell(&name, Step::Starting);
        let mut child = zdt_host::ssh::spawn(&target, &zdt_host::deploy::start_script(&bin))?;
        let complaints = child.complaints.clone();
        let Some((stdout, stdin)) = child.take_io() else {
            return Err(zdt_host::HostError::Refused("ssh has no stdio".to_owned()));
        };
        let connected = link.inner.remote.connect(stdout, stdin).await;
        let ending = match connected {
            Ok(ending) => ending,
            Err(error) => {
                child.kill();
                let said = complaints.text();
                let said = said.trim();
                return Err(if said.is_empty() {
                    error
                } else {
                    zdt_host::HostError::Refused(format!("{error}\n{said}"))
                });
            }
        };
        Ok(async move {
            let why = ending.await;
            child.kill();
            let said = complaints.text();
            if said.trim().is_empty() {
                why
            } else {
                format!("{why}\n{}", said.trim())
            }
        })
    }
}

/// Publishes `hosts` to every window.
pub fn provide(hosts: Hosts) {
    zgui::reactive::provide_local_context(hosts);
}

/// The registry, from inside a component, when there is one.
#[must_use]
pub fn try_use_hosts() -> Option<Hosts> {
    zgui::reactive::use_local_context::<Hosts>()
}
