//! Where the daemon's files live, and the socket the client talks to it over.
//!
//! THE DAEMON OWNS THE SETTINGS FILE. Nothing else writes it.
//!
//! The obvious arrangement is the one the rest of the shell uses: the settings
//! panel writes `settings.json` and everything reads it. That is right for
//! settings the shell itself acts on, and wrong here, because the daemon is
//! also a writer -- it has to persist what the socket told it. Two writers on
//! one file means a lost update every time somebody moves a slider while the
//! daemon is saving, and the loser is whichever wrote first.
//!
//! So the page does not edit a file. It sends a line to the daemon, the daemon
//! changes its own state and saves it, and the file has exactly one writer. The
//! page learns the current values by asking, which it has to do anyway -- the
//! daemon may have been started with different ones.
//!
//! THE LOCK IS NOT THE SOCKET, for the reason `qs_hw::sony::serve` sets out at
//! length: a socket file left behind by a daemon that was killed is
//! indistinguishable from one a live daemon is listening on, and "unlink it and
//! bind again" is how two daemons come to be running. `daemon.lock`, held with
//! `flock` for the life of the process, is the mutex; only its holder may
//! conclude that a socket is debris.

use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use qs_core::paths;

/// The widget name every path below is built from.
const WIDGET: &str = "video";

/// `~/.local/state/quickshell/video/effects.json` -- what the effects are set
/// to, remembered across restarts.
pub fn settings_path() -> PathBuf {
    paths::state_dir(WIDGET).join("effects.json")
}

/// `~/.local/state/quickshell/video/status.json` -- what the daemon is doing.
///
/// A file rather than only a socket reply, because the settings page wants to
/// show whether the daemon is running at all, and a file that is absent answers
/// that without a connection attempt and a timeout.
pub fn status_path() -> PathBuf {
    paths::state_dir(WIDGET).join("status.json")
}

/// `$XDG_RUNTIME_DIR/quickshell/video/daemon.sock`.
pub fn socket_path() -> PathBuf {
    paths::run_dir(WIDGET).join("daemon.sock")
}

pub fn lock_path() -> PathBuf {
    paths::run_dir(WIDGET).join("daemon.lock")
}

/// Create `path` as a private directory, and make it one if it already exists.
///
/// The mode is set at CREATION as well as after: `create_dir_all` applies the
/// umask, so create-then-chmod leaves a window in which the directory is
/// group-readable and anything watching can open a handle that survives the
/// chmod.
pub fn ensure_private_dir(path: &std::path::Path) -> std::io::Result<()> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
}

// ── the server ───────────────────────────────────────────────────────────────

/// The exclusive right to be the daemon, and the socket that comes with it.
pub struct Bound {
    pub listener: UnixListener,
    /// Held for the life of the process. Dropping it releases the `flock`, so
    /// it is kept in the struct rather than in a local that would be optimised
    /// into nothing.
    _lock: fs::File,
    socket: PathBuf,
}

impl Bound {
    /// Become the daemon, or report who already is.
    pub fn take() -> std::io::Result<Bound> {
        let run = paths::run_dir(WIDGET);
        ensure_private_dir(&run)?;

        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(lock_path())?;
        // SAFETY: `lock` is an open file and the fd outlives the call.
        let rc = unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(std::io::Error::new(
                ErrorKind::AddrInUse,
                "another qs-videod already holds the lock",
            ));
        }

        // Only now, holding the lock, is a leftover socket certainly debris.
        let socket = socket_path();
        let _ = fs::remove_file(&socket);
        let listener = UnixListener::bind(&socket)?;
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
        Ok(Bound { listener, _lock: lock, socket })
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.socket);
    }
}

/// The longest command line accepted, in bytes.
///
/// A line over this is not a client of ours -- `ask` below refuses to send one
/// -- so it is either a different program or a probe.
pub const MAX_LINE: usize = 4096;

/// How long a connection may hold the accept loop without finishing its line.
const IDLE: Duration = Duration::from_secs(3);

/// Read one line from a client and write back one reply.
///
/// ONE COMMAND PER CONNECTION, answered and closed, which is the whole
/// protocol. There is no session and no ordering between clients, so a client
/// that dies mid-command costs one connection and nothing else.
///
/// Served on the daemon's own thread rather than a thread apiece: the reply is
/// computed from state already in memory and takes microseconds, so a thread
/// per client would be a thread that exits before it was worth creating.
pub fn serve_one(stream: &mut UnixStream, answer: impl FnOnce(&str) -> String) {
    let _ = stream.set_read_timeout(Some(IDLE));
    let _ = stream.set_write_timeout(Some(IDLE));
    let mut reader = BufReader::new(stream.try_clone().expect("a socket can be cloned"));
    let mut line = String::new();
    // `take` bounds the read: without it a client that never sends a newline
    // makes this grow a String until the machine notices.
    let mut bounded = (&mut reader).take(MAX_LINE as u64);
    if bounded.read_line(&mut line).is_err() {
        return;
    }
    let reply = answer(line.trim());
    let _ = writeln!(stream, "{reply}");
    let _ = stream.flush();
}

// ── the client ───────────────────────────────────────────────────────────────

/// Send one line to the daemon and read its reply.
///
/// The timeout is what turns "the daemon is wedged" into an error message
/// instead of a settings page that never finishes drawing.
pub fn ask(line: &str, timeout: Duration) -> std::io::Result<String> {
    if line.len() >= MAX_LINE {
        return Err(std::io::Error::new(ErrorKind::InvalidInput, "the command is too long"));
    }
    let mut stream = UnixStream::connect(socket_path())?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    writeln!(stream, "{line}")?;
    stream.flush()?;
    let mut reply = String::new();
    BufReader::new(stream).take(MAX_LINE as u64).read_line(&mut reply)?;
    Ok(reply.trim().to_owned())
}
