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
//! THE LOCK IS NOT THE SOCKET, for the reason the Sony daemon's server
//! (jayos-sony-xm5: src/sony/serve.rs) sets out at length: a socket file left
//! behind by a daemon that was killed is
//! indistinguishable from one a live daemon is listening on, and "unlink it and
//! bind again" is how two daemons come to be running. `daemon.lock`, held with
//! `flock` for the life of the process, is the mutex; only its holder may
//! conclude that a socket is debris.

use std::ffi::CString;
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::support::paths;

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
///
/// A SYMLINK HERE IS REFUSED, NOT FOLLOWED. `DirBuilder::recursive(true)`
/// treats EEXIST as success after a `stat` that resolves the link, and
/// `fs::set_permissions` chmods what the link points at -- so the two lines
/// this used to be would chmod an arbitrary directory to 0700 and then put the
/// daemon's socket and lock inside it. The Sony daemon's copy
/// (jayos-sony-xm5: src/sony/mod.rs, `ensure_private_dir`) has the long
/// version of this comment, the experiment that measured it, and the credit;
/// this is the same function in a second crate and gets the same fix rather
/// than a shared one, because the two daemons deliberately share no module --
/// they no longer share a repository -- and a helper crate for four lines is
/// the worse trade.
///
/// The descriptor is returned so callers can do every later create, replace
/// and unlink relative to it — `openat`, `unlinkat`, `fstatat`, `fchmodat` —
/// and the check is atomic with every operation that follows, not just with
/// the chmod.
///
/// Where `XDG_RUNTIME_DIR` is unset, `paths::run_dir` falls back to logind's
/// `/run/user/<uid>` where that is this user's, else to a 0700 directory under
/// the home, and never to `/tmp`, where anyone can make a name first. An
/// `XDG_RUNTIME_DIR` pointed at a shared place is taken as it is, though, so
/// this function still refuses a directory that is not this user's rather
/// than chmodding it.
pub fn ensure_private_dir(path: &std::path::Path) -> std::io::Result<fs::File> {
    fs::DirBuilder::new().recursive(true).mode(0o700).create(path)?;

    let dir = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
    {
        Ok(dir) => dir,
        // Both errnos: O_NOFOLLOW answers ELOOP for a symlink, but with
        // O_DIRECTORY set as well Linux answers ENOTDIR -- measured, not read.
        // The `lstat` tells a symlink from anything else; in the ordinary run
        // only the symlink arm is reachable, since a regular file wearing this
        // name is refused above with EEXIST.
        // jayos-sony-xm5: src/sony/mod.rs has the long version.
        Err(e) if matches!(e.raw_os_error(), Some(libc::ELOOP) | Some(libc::ENOTDIR)) => {
            let what = match fs::symlink_metadata(path) {
                Ok(m) if m.file_type().is_symlink() => {
                    "a symbolic link, which this daemon will not write through"
                }
                _ => "not a directory",
            };
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{} is {what}", path.display()),
            ));
        }
        Err(e) => return Err(e),
    };

    // SAFETY: getuid cannot fail and has no preconditions.
    let ours = unsafe { libc::getuid() };
    let owner = dir.metadata()?.uid();
    if owner != ours {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{} belongs to uid {owner}, not {ours}", path.display()),
        ));
    }

    dir.set_permissions(fs::Permissions::from_mode(0o700))?;
    Ok(dir)
}

fn c_name(name: &str) -> std::io::Result<CString> {
    CString::new(name.as_bytes())
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "null in filename"))
}

/// Remove a leftover socket at `path` -- AND ONLY A SOCKET.
///
/// The caller holds `daemon.lock`, which proves no live daemon of ours is
/// listening. It proves nothing about a regular file, a symlink or a fifo
/// wearing the name, and the `remove_file` this used to be would have deleted
/// any of them. `symlink_metadata` judges a symlink as a symlink rather than as
/// whatever it points at, and anything that is not a socket makes the daemon
/// refuse to start: a daemon that will not start is visible, and somebody
/// else's file quietly disappearing is not.
///
/// A FUNCTION RATHER THAN FOUR LINES INSIDE `Bound::take`, because `take`
/// resolves its own path through `paths::run_dir` and so can only be tested by
/// setting an environment variable -- which is the race `jayos-sony` grew
/// `Env::hold` for (jayos-sony-xm5: src/bin/jayos-sony.rs). This takes the path,
/// so `tests/control.rs` can hand it one.
///
/// NOT OUR FINDING: a report against another daemon's runtime directory, read
/// and not run. The Sony daemon's `bind` (jayos-sony-xm5: src/sony/serve.rs)
/// has the same rule.
pub fn clear_stale_socket(path: &std::path::Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            let _ = fs::remove_file(path);
            Ok(())
        }
        Ok(_) => Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            format!("{} exists and is not a socket", path.display()),
        )),
        // Nothing there, or a path this process cannot stat: the `bind` that
        // follows is the one that reports it, with the error the kernel gives.
        Err(_) => Ok(()),
    }
}

// ── the server ───────────────────────────────────────────────────────────────

/// The exclusive right to be the daemon, and the socket that comes with it.
pub struct Bound {
    pub listener: UnixListener,
    /// Held for the life of the process. Dropping it releases the `flock`, so
    /// it is kept in the struct rather than in a local that would be optimised
    /// into nothing.
    _lock: fs::File,
    /// The socket's directory, as the descriptor `ensure_private_dir`
    /// verified, the socket's name in it, and the inode the bind made.
    ///
    /// KEPT FOR THE DAEMON'S LIFE, which is plan 23's item 8 in the code that
    /// stayed in this repository. `take` bound through this descriptor so a
    /// directory swapped after the check could not redirect the bind -- and
    /// then dropped it and kept the PATH, so the unlink in `Drop` went back to
    /// whatever stood at that path by then. Anything running as this user
    /// that renamed the runtime directory and put another in its place could
    /// have the daemon's exit delete a socket it never made, and leave its own
    /// behind. The Sony daemon had the same shape and the same fix
    /// (jayos-sony-xm5: src/sony/serve.rs, `Here`).
    dir: fs::File,
    name: CString,
    ino: libc::ino_t,
}

impl Bound {
    /// Become the daemon, or report who already is.
    ///
    /// Every file operation after `ensure_private_dir` is done relative to the
    /// directory descriptor it returns — `openat`, `fstatat`, `unlinkat`,
    /// `fchmodat` — so a swap of the directory between the check and the
    /// operations cannot redirect them.  The socket is bound through
    /// `/proc/self/fd/<N>/<socket_name>`, which the kernel resolves through the
    /// descriptor, not the pathname.
    pub fn take() -> std::io::Result<Bound> {
        Bound::take_in(&paths::run_dir(WIDGET))
    }

    /// `take`, in a directory the caller names.
    ///
    /// Public for the reason `clear_stale_socket` is a function: `take`
    /// resolves its directory through `paths::run_dir`, which reads the
    /// environment, and a test that set `XDG_RUNTIME_DIR` would race every
    /// other test in the binary that spawns a process. `tests/control.rs`
    /// hands this a scratch directory instead.
    pub fn take_in(run: &std::path::Path) -> std::io::Result<Bound> {
        let dir = ensure_private_dir(run)?;
        let dir_fd = dir.as_raw_fd();

        let c_lock = c_name("daemon.lock")?;
        // SAFETY: dir_fd is a valid directory descriptor; c_lock outlives the call.
        let lock_fd = unsafe {
            libc::openat(
                dir_fd,
                c_lock.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_CLOEXEC,
                0o600,
            )
        };
        if lock_fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let lock = unsafe { fs::File::from_raw_fd(lock_fd) };

        // Without waiting: a daemon that waited would sit in the background
        // forever behind a running one, which is worse than saying so.
        // try_lock is flock(LOCK_EX|LOCK_NB), which needed an unsafe call of
        // libc's before std had it.
        if lock.try_lock().is_err() {
            return Err(std::io::Error::new(
                ErrorKind::AddrInUse,
                "another jayos-videod already holds the lock",
            ));
        }

        // Only now, holding the lock, is a leftover socket certainly debris.
        // AND IT REMOVES ONLY A SOCKET — see `clear_stale_socket`.
        //
        // `fstatat` with `AT_SYMLINK_NOFOLLOW`, so a symlink is judged as a
        // symlink.  `unlinkat` removes only what was checked.
        let socket_name = "daemon.sock";
        let c_socket = c_name(socket_name)?;
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir_fd valid, c_socket outlives the call, stat is live.
        let rc = unsafe {
            libc::fstatat(dir_fd, c_socket.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW)
        };
        if rc == 0 {
            if (stat.st_mode & libc::S_IFMT) == libc::S_IFSOCK {
                // SAFETY: dir_fd valid, c_socket outlives the call.
                let _ = unsafe { libc::unlinkat(dir_fd, c_socket.as_ptr(), 0) };
            } else {
                return Err(std::io::Error::new(
                    ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", run.join(socket_name).display()),
                ));
            }
        } else {
            let e = std::io::Error::last_os_error();
            if e.kind() != ErrorKind::NotFound {
                return Err(e);
            }
        }

        // Bind through `/proc/self/fd/<N>/<name>` so the kernel resolves the
        // directory through the descriptor, not the pathname.
        let proc_socket = format!("/proc/self/fd/{dir_fd}/{socket_name}");
        let listener = UnixListener::bind(&proc_socket)?;

        // AFTER the bind, because `bind` applies the umask and there is no
        // create-with-mode for a socket.
        // SAFETY: dir_fd valid, c_socket outlives the call.
        if unsafe { libc::fchmodat(dir_fd, c_socket.as_ptr(), 0o600, 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }

        // The inode the bind made, so `Drop` can tell this socket from one
        // somebody put at the same name since. Read through the descriptor
        // for the same reason as everything above.
        let mut made: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir_fd valid, c_socket outlives the call, made is live.
        if unsafe { libc::fstatat(dir_fd, c_socket.as_ptr(), &mut made, libc::AT_SYMLINK_NOFOLLOW) }
            != 0
        {
            return Err(std::io::Error::last_os_error());
        }

        Ok(Bound { listener, _lock: lock, dir, name: c_socket, ino: made.st_ino })
    }

    /// Unlink the socket if, and only if, it is still the one the bind made: a
    /// socket, at that name, in that directory, with that inode. Anything else
    /// at the name is somebody else's and is left alone.
    ///
    /// The inode number should not have been handed to a newcomer while this
    /// runs: a bound AF_UNIX socket keeps its path, and so the inode, referenced
    /// until it is closed (net/unix/af_unix.c -- read, not measured), and
    /// `Drop` runs before the listener field is dropped. The type check is for
    /// a number reused anyway, by a file that is not a socket, and costs
    /// nothing; no test here can provoke that reuse, so it is held by this
    /// sentence rather than by a mutation.
    fn remove_if_ours(&self) {
        let dir_fd = self.dir.as_raw_fd();
        let mut stat: libc::stat = unsafe { std::mem::zeroed() };
        // SAFETY: dir_fd is a directory descriptor this struct owns; the name
        // outlives the call; stat is a live, writable struct.
        let rc = unsafe {
            libc::fstatat(dir_fd, self.name.as_ptr(), &mut stat, libc::AT_SYMLINK_NOFOLLOW)
        };
        if rc == 0 && (stat.st_mode & libc::S_IFMT) == libc::S_IFSOCK && stat.st_ino == self.ino {
            // SAFETY: as above.
            let _ = unsafe { libc::unlinkat(dir_fd, self.name.as_ptr(), 0) };
        }
    }
}

impl Drop for Bound {
    fn drop(&mut self) {
        self.remove_if_ours();
    }
}

/// The longest command line accepted, in bytes.
///
/// A line over this is not a client of ours -- `ask` below refuses to send one
/// -- so it is either a different program or a probe.
pub const MAX_LINE: usize = 4096;

/// How long a connection may hold the accept loop without finishing its line.
const IDLE: Duration = Duration::from_secs(3);

/// How long the server waits after a connection it could not take or serve,
/// before it asks for the next.
///
/// The failure this is for is the process out of descriptors, and `accept`
/// then fails at once, every time, whether or not a client is waiting: Linux
/// reserves the new descriptor before it looks at the queue (net/socket.c,
/// `__sys_accept4_file`, read; `tests/serve.rs` sees the failure said with no
/// client waiting). A loop that went straight back to it would spin a core
/// the video loop needs for as long as the shortage lasted. A tenth of a
/// second costs a waiting client little against the two seconds
/// `jayos-video` waits for an answer, and costs the core nothing.
pub const BACK_OFF: Duration = Duration::from_millis(100);

/// How long after a line about one lapse the next lapse waits to be said.
///
/// A shortage at the edge of the limit comes and goes with whatever else the
/// process holds open for a moment -- the status file is rewritten every
/// second -- so lapses can follow one another for as long as it lasts, and a
/// line for each would write the journal as fast as clients connect.
pub const QUIET: Duration = Duration::from_secs(60);

/// What the server has said of the connections it could not take or serve.
///
/// A LAPSE IS SAID ONCE, at its first failure, with its cause, and its end
/// once, with how many failed in it: a process out of descriptors fails every
/// connection it is offered, and a line for each would write the journal at
/// the rate it is asked. A lapse that begins within [`QUIET`] of the last line
/// is said once that time has passed, if it lasts that long, and its failures
/// until then are counted into the line that says it, so a shortage that
/// comes and goes says at most two lines in any [`QUIET`].
///
/// It decides what to say and nothing else -- the caller writes the line and
/// waits [`BACK_OFF`] -- so that `tests/serve.rs` can step it through an hour
/// of failures without a clock.
#[derive(Debug, Default)]
pub struct Lapse {
    /// Failures since a connection was last served: nonzero is a lapse.
    failures: u64,
    /// Whether this lapse has been said, so that its end is said too.
    said: bool,
    /// Failures no line has counted yet, carried to the next line that does.
    unsaid: u64,
    /// When the last line was said.
    last: Option<Instant>,
}

impl Lapse {
    /// A connection that could not be taken or served: what the server could
    /// not do, and the error that stopped it. The line to say, where this
    /// failure is the one that says its lapse.
    pub fn failed(&mut self, what: &str, why: &std::io::Error, now: Instant) -> Option<String> {
        self.failures += 1;
        if self.said {
            return None;
        }
        if self.last.is_some_and(|at| now.saturating_duration_since(at) < QUIET) {
            self.unsaid += 1;
            return None;
        }
        self.said = true;
        self.last = Some(now);
        let earlier = match std::mem::take(&mut self.unsaid) {
            0 => String::new(),
            1 => ", after a failure that went unsaid".to_owned(),
            n => format!(", after {n} failures that went unsaid"),
        };
        Some(format!(
            "could not {what}: {why}{earlier}; trying again every {} ms, and saying no more \
             until a connection is served",
            BACK_OFF.as_millis()
        ))
    }

    /// A connection served. The line to say, where it ends a lapse that was
    /// said; a lapse that was not leaves its failures to the next line.
    pub fn served(&mut self, now: Instant) -> Option<String> {
        let failures = std::mem::take(&mut self.failures);
        if !std::mem::take(&mut self.said) {
            return None;
        }
        self.last = Some(now);
        let tries = if failures == 1 { "try" } else { "tries" };
        Some(format!("serving again, after {failures} failed {tries}"))
    }
}

/// Serve the daemon's socket, a connection at a time through [`serve_one`],
/// for the life of the process.
///
/// A CONNECTION IT CANNOT TAKE OR SERVE IS RIDDEN OUT, NOT DIED OF. What it
/// meets is the process out of descriptors, which `accept` and the reader's
/// duplicate each need one of. The duplicate was an `expect`, and under the
/// release profile's `panic = "abort"` a client that connected while the
/// process was a descriptor short ended the daemon, and the virtual camera
/// with it; a failed `accept` went straight back to `accept`, which spun a
/// core until a descriptor came free. Each is now handed to a [`Lapse`],
/// which says it once, and the loop waits [`BACK_OFF`] before asking again --
/// with the connection already closed, so that its descriptor is free first.
pub fn serve(listener: &UnixListener, mut answer: impl FnMut(&str) -> String) {
    let mut lapse = Lapse::default();
    for incoming in listener.incoming() {
        // The connection ends with its arm, before the wait below.
        let failed = match incoming {
            Ok(mut stream) => serve_one(&mut stream, &mut answer)
                .err()
                .map(|why| ("duplicate a connection to read it", why)),
            Err(why) => Some(("accept a connection", why)),
        };
        let now = Instant::now();
        let said = match &failed {
            Some((what, why)) => lapse.failed(what, why, now),
            None => lapse.served(now),
        };
        if let Some(line) = said {
            // Through `journal`, whose line is one write and no panic, where
            // a panic here would be the abort this exists to prevent.
            crate::journal::say(format_args!("jayos-videod: control socket: {line}"));
        }
        if failed.is_some() {
            std::thread::sleep(BACK_OFF);
        }
    }
}

/// Serve `listener` through [`serve`] on a thread of its own, for the life of
/// the process, or say why that thread cannot be had.
///
/// BOTH OF WHAT IT TAKES THE SYSTEM CAN REFUSE: the thread's own handle on the
/// listener is a descriptor, which a process out of them has none of, and the
/// thread needs a stack the system may not map. Each was a panic in the
/// daemon's `run` -- an `expect`, and `thread::spawn`'s own -- which under the
/// release profile's `panic = "abort"` ended the daemon on SIGABRT, the cause
/// left in a panic message, where every other failure to start is a line
/// saying why and an exit status. Now each is an error, with what could not
/// be done and its cause, for the daemon to report so.
pub fn serve_in_background(
    listener: &UnixListener,
    answer: impl FnMut(&str) -> String + Send + 'static,
) -> Result<(), String> {
    let listener = listener
        .try_clone()
        .map_err(|e| format!("the control socket could not be handed to its thread: {e}"))?;
    std::thread::Builder::new()
        .spawn(move || serve(&listener, answer))
        .map_err(|e| format!("the control socket's thread could not be started: {e}"))?;
    Ok(())
}

/// Read one line from a client and write back one reply.
///
/// ONE COMMAND PER CONNECTION, answered and closed, which is the whole
/// protocol. There is no session and no ordering between clients, so a client
/// that dies mid-command costs one connection and nothing else.
///
/// Served on the daemon's own thread rather than a thread apiece: the reply is
/// computed from state already in memory and takes microseconds, so a thread
/// per client would be a thread that exits before it was worth creating.
///
/// AN ERROR IS THE SERVER'S, NEVER THE CLIENT'S: it is returned only where the
/// connection could not be duplicated for its reader, which takes a
/// descriptor of its own, and the caller closes the connection unanswered and
/// waits the shortage out ([`serve`]). A client's own failings -- a line that
/// never comes, or one that is not text -- are not errors: its connection is
/// closed unanswered, as it always was, and the server is no worse for it.
pub fn serve_one(
    stream: &mut UnixStream,
    answer: impl FnOnce(&str) -> String,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(IDLE));
    let _ = stream.set_write_timeout(Some(IDLE));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    // `take` bounds the read: without it a client that never sends a newline
    // makes this grow a String until the machine notices.
    let mut bounded = (&mut reader).take(MAX_LINE as u64);
    if bounded.read_line(&mut line).is_err() {
        return Ok(());
    }
    let reply = answer(line.trim());
    let _ = writeln!(stream, "{reply}");
    let _ = stream.flush();
    Ok(())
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
