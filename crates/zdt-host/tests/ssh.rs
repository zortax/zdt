//! The whole way to a machine, through a stand-in for ssh that runs each script here.
//!
//! What ssh does is carry a script and its stdio to a shell elsewhere; the stand-in carries them
//! to a shell here, so the probe, the install, the start and the conversation are all the real
//! thing. Needs the daemons built in `target/debug`, which is why it is ignored by default:
//! `cargo build -p zdt-hostd -p zdt-agentd && cargo test -p zdt-host --test ssh -- --ignored`.

use std::path::PathBuf;

use zdt_host::ssh::Target;
use zdt_host::{Machine, Remote};

/// A program that behaves as ssh does here: the last argument is a script for a shell.
fn fake_ssh() -> PathBuf {
    let path = std::env::temp_dir().join(format!("zdt-fake-ssh-{}", std::process::id()));
    std::fs::write(
        &path,
        "#!/bin/sh\nfor last; do :; done\nexec /bin/sh -c \"$last\"\n",
    )
    .expect("written");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
    }
    path
}

fn target() -> Target {
    Target {
        program: fake_ssh().to_string_lossy().into_owned(),
        target: "localhost".to_owned(),
        options: Vec::new(),
        connect_timeout: 5,
    }
}

/// Where the daemons this test installs go, apart from anything real.
fn bin() -> String {
    format!("/tmp/zdt-ssh-test-{}/bin", std::process::id())
}

fn debug_binaries() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("target")
        .join("debug")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs the daemons built in target/debug"]
async fn a_daemon_is_installed_started_and_spoken_to_over_ssh() {
    let target = target();
    let bin = bin();

    let probe = zdt_host::deploy::probe(&target, &bin)
        .await
        .expect("the probe answers");
    assert!(!probe.triple.is_empty());
    assert!(probe.installed.is_none(), "a fresh place has no daemon");

    let archive = zdt_host::deploy::archive(&debug_binaries()).expect("the binaries are built");
    zdt_host::deploy::install(&target, &bin, &archive)
        .await
        .expect("it installs");
    let probe = zdt_host::deploy::probe(&target, &bin)
        .await
        .expect("the probe answers again");
    assert!(probe.is_current(), "{probe:?}");

    let mut child =
        zdt_host::ssh::spawn(&target, &zdt_host::deploy::start_script(&bin)).expect("ssh starts");
    let (stdout, stdin) = child.take_io().expect("stdio");
    let remote = Remote::new("localhost", tokio::runtime::Handle::current());
    let ending = remote
        .connect(stdout, stdin)
        .await
        .expect("the daemon welcomes");
    tokio::spawn(ending);

    let machine = Machine::Remote(remote);
    let home = machine
        .resolve(std::path::Path::new("~"))
        .await
        .expect("home resolves");
    assert_eq!(home.root, dirs::home_dir().expect("a home"));
    let listed = machine
        .list(&home.root, &home.root, Default::default(), false)
        .await
        .expect("listed");
    assert!(listed.is_some());

    child.kill();
    let _ = zdt_host::ssh::run(
        &target,
        &format!("rm -rf {}", bin.trim_end_matches("/bin")),
        &[],
    )
    .await;
    let _ = std::fs::remove_file(PathBuf::from(&target.program));
}
