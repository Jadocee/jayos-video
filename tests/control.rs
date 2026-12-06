//! `control::ensure_private_dir`, against a real filesystem.
//!
//! WHY THIS FILE EXISTS AT ALL. `jayos-video` had no test for `control.rs`, and
//! the function under test here was two lines that followed a symlink: a
//! `DirBuilder::recursive(true)` treats EEXIST as success after a `stat` that
//! resolves the link, and `fs::set_permissions` then chmods what the link
//! points at. So a symlink planted at the daemon's runtime directory would
//! have had the daemon chmod an arbitrary directory to 0700 and put
//! `daemon.sock` and `daemon.lock` inside it.
//!
//! Reported against another project's Python daemon (read, not run); the
//! identical hole was
//! in both copies of this function this tree held -- the Sony daemon's, which
//! has since moved (jayos-sony-xm5: src/sony/mod.rs has the long comment, and
//! tests/sony_publish.rs the same experiment).
//!
//! The socket half of that section is here too. `Bound::take` resolves its own
//! path through `paths::run_dir`, which reads the environment, so the rule it
//! depends on was split out as `clear_stale_socket(path)`, and the bind itself
//! as `Bound::take_in(dir)` -- testable without the `set_var` race `jayos-sony`
//! grew `Env::hold` for (jayos-sony-xm5: src/bin/jayos-sony.rs).

use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn work(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("qs-video-control-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).expect("a working directory");
    base
}

/// A directory of its own under /tmp, for the three tests that bind a socket
/// by its path, removed with everything in it when the test ends, whether it
/// passed or failed.
///
/// Not `work`'s, under `std::env::temp_dir()`: a socket's path has to fit in
/// `sun_path`, 108 bytes with the NUL that ends it, and a long TMPDIR put
/// `<TMPDIR>/qs-video-control-same-name-<pid>/run/daemon.sock` past that, so
/// those tests failed at a `bind` of their own, not at the daemon's:
/// `Bound::take_in` binds through its directory's descriptor, by a name that
/// is short however deep the directory is. Under `/tmp` the longest of their
/// paths is about half the limit, and `mkdtemp` makes the directory 0700,
/// under a name nobody else had, in a directory anybody can write to.
struct SocketDir(PathBuf);

impl SocketDir {
    fn new(name: &str) -> SocketDir {
        let template = CString::new(format!("/tmp/qs-video-control-{name}-XXXXXX"))
            .expect("a template with no NUL in it");
        let mut bytes = template.into_bytes_with_nul();
        // SAFETY: `bytes` is a NUL-terminated buffer that outlives the call,
        // and mkdtemp writes nothing but its six trailing X's.
        let made = unsafe { libc::mkdtemp(bytes.as_mut_ptr().cast()) };
        assert!(!made.is_null(), "mkdtemp: {}", std::io::Error::last_os_error());
        bytes.pop();
        SocketDir(PathBuf::from(OsString::from_vec(bytes)))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn mode_of(path: &std::path::Path) -> u32 {
    fs::metadata(path).expect("it exists").permissions().mode() & 0o777
}

#[test]
fn a_symlinked_directory_is_refused_rather_than_chmodded() {
    let base = work("symlinked-dir");
    let target = base.join("target");
    let link = base.join("link");
    fs::create_dir_all(&target).expect("the target");
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).expect("wide open");
    std::os::unix::fs::symlink(&target, &link).expect("the link");

    let err = jayos_video::control::ensure_private_dir(&link)
        .expect_err("a symlinked directory was accepted");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
    assert!(err.to_string().contains("symbolic link"), "{err}");
    assert_eq!(mode_of(&target), 0o755, "the symlink's target was chmodded through the link");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn a_real_directory_is_created_private_and_an_open_one_is_tightened() {
    // The negative control. Refusing a symlink is only worth anything if the
    // ordinary cases still work -- otherwise the test above is satisfied by a
    // function that refuses everything.
    let base = work("ordinary");

    let fresh = base.join("a").join("b");
    jayos_video::control::ensure_private_dir(&fresh).expect("a fresh directory is created");
    assert_eq!(mode_of(&fresh), 0o700);
    // The parent it had to create on the way is private too.
    assert_eq!(mode_of(&base.join("a")), 0o700);

    let loose = base.join("loose");
    fs::create_dir(&loose).expect("the directory");
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).expect("wide open");
    jayos_video::control::ensure_private_dir(&loose).expect("an existing directory is accepted");
    assert_eq!(mode_of(&loose), 0o700, "an existing directory was left readable");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn only_a_socket_is_cleared_from_the_socket_path() {
    let scratch = SocketDir::new("stale-socket");
    let base = scratch.path();

    // The case the removal exists for: a real socket left by a daemon that was
    // killed. Bound by a listener that is then dropped, so the file survives
    // its process -- which is exactly the state being cleared.
    let live = base.join("real.sock");
    let listener = std::os::unix::net::UnixListener::bind(&live).expect("a socket");
    drop(listener);
    assert!(live.exists(), "the test did not reproduce a stale socket");
    jayos_video::control::clear_stale_socket(&live).expect("a stale socket is cleared");
    assert!(!live.exists(), "the stale socket was left in the way");

    // Nothing there at all is not an error -- the ordinary first start.
    jayos_video::control::clear_stale_socket(&base.join("absent.sock"))
        .expect("an absent path is fine");

    // And the cases the lock says nothing about.
    let file = base.join("file.sock");
    fs::write(&file, "not ours\n").expect("planted");
    let link = base.join("link.sock");
    std::os::unix::fs::symlink("/dev/null", &link).expect("planted");
    let dir = base.join("dir.sock");
    fs::create_dir(&dir).expect("planted");

    for (what, path) in [("a regular file", &file), ("a symlink", &link), ("a directory", &dir)] {
        let err = jayos_video::control::clear_stale_socket(path)
            .expect_err(&format!("{what} at the socket path was accepted"));
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{what}: {err}");
        assert!(fs::symlink_metadata(path).is_ok(), "{what} at the socket path was deleted");
    }
}

#[test]
fn a_regular_file_wearing_the_directory_name_is_refused_and_left_alone() {
    // Refused EARLIER than the symlink case, and the difference is worth
    // pinning because it is what makes the error message correct.
    // `DirBuilder::recursive(true)` swallows EEXIST only when the path is a
    // directory; for a regular file it returns EEXIST, so this never reaches
    // the O_NOFOLLOW open. AlreadyExists, not PermissionDenied -- and the file
    // is untouched either way, which is the property that matters.
    let base = work("regular-file");
    let path = base.join("not-a-directory");
    fs::write(&path, "in the way\n").expect("the file");

    let err =
        jayos_video::control::ensure_private_dir(&path).expect_err("a regular file was accepted");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(fs::read_to_string(&path).expect("still there"), "in the way\n");
    assert!(
        fs::symlink_metadata(&path).expect("still there").file_type().is_file(),
        "the file in the way was replaced by a directory"
    );
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn a_directory_swapped_after_the_bind_is_not_where_the_socket_is_unlinked() {
    // PLAN 23, ITEM 8, in the daemon that stayed. The bind already went
    // through the directory descriptor, so a swap BEFORE it could not
    // redirect it. Then the descriptor was dropped and `Drop` unlinked by
    // PATH -- so a directory renamed away and replaced after the bind had the
    // daemon's exit delete the socket in the replacement, which it never
    // made, and leave its own behind in the directory that moved.
    let scratch = SocketDir::new("swap");
    let base = scratch.path();
    let run = base.join("run");
    let bound = jayos_video::control::Bound::take_in(&run).expect("it binds");
    assert!(run.join("daemon.sock").exists(), "the bind made no socket to test against");

    let moved = base.join("moved");
    fs::rename(&run, &moved).expect("the directory moves");
    fs::create_dir(&run).expect("a decoy directory");
    let decoy = std::os::unix::net::UnixListener::bind(run.join("daemon.sock")).expect("a decoy");

    drop(bound);
    assert!(
        fs::symlink_metadata(run.join("daemon.sock")).is_ok(),
        "the daemon's exit unlinked a socket in a directory it did not bind in"
    );
    assert!(
        fs::symlink_metadata(moved.join("daemon.sock")).is_err(),
        "and left its own socket behind in the directory that moved"
    );
    drop(decoy);
}

#[test]
fn only_the_socket_the_bind_made_is_unlinked_at_exit() {
    // The same directory this time, and the name reused: the daemon's socket
    // unlinked by somebody, and another put in its place. The directory
    // descriptor alone does not tell the two apart; the inode does. The
    // newcomer gets a fresh inode number because the daemon's listener still
    // holds its own -- which is also why this cannot be flaky.
    let scratch = SocketDir::new("same-name");
    let base = scratch.path();
    let run = base.join("run");
    let sock = run.join("daemon.sock");

    let bound = jayos_video::control::Bound::take_in(&run).expect("it binds");
    fs::remove_file(&sock).expect("the daemon's socket goes");
    let other = std::os::unix::net::UnixListener::bind(&sock).expect("another takes the name");
    drop(bound);
    assert!(fs::symlink_metadata(&sock).is_ok(), "the exit unlinked a socket it did not make");
    drop(other);

    // A regular file at the name after the daemon's socket went. The inode
    // check alone already leaves it, so this half is not what holds the type
    // check -- `remove_if_ours` says why nothing here can.
    fs::remove_file(&sock).expect("the other socket goes");
    let bound = jayos_video::control::Bound::take_in(&run).expect("it binds again");
    fs::remove_file(&sock).expect("the daemon's socket goes");
    fs::write(&sock, "not ours\n").expect("planted");
    drop(bound);
    assert_eq!(fs::read_to_string(&sock).expect("still there"), "not ours\n");

    // And the ordinary exit, without which both halves above are satisfied by
    // a `Drop` that unlinks nothing at all.
    fs::remove_file(&sock).expect("the planted file goes");
    let bound = jayos_video::control::Bound::take_in(&run).expect("it binds a third time");
    assert!(sock.exists(), "the bind made no socket");
    drop(bound);
    assert!(fs::symlink_metadata(&sock).is_err(), "the daemon's own socket outlived it");
}

#[test]
fn a_second_daemon_is_refused_while_the_first_holds_the_lock() {
    // The lock is the whole of what keeps two daemons from one socket: a
    // second that took it would clear the first's socket as debris and bind
    // its own. Once the first has gone the lock is free, however it went.
    let scratch = SocketDir::new("second");
    let run = scratch.path().join("run");

    let first = jayos_video::control::Bound::take_in(&run).expect("the first binds");
    let second = jayos_video::control::Bound::take_in(&run);
    assert_eq!(
        second.err().map(|e| e.kind()),
        Some(std::io::ErrorKind::AddrInUse),
        "a second daemon took the lock the first holds"
    );
    assert!(run.join("daemon.sock").exists(), "the refused one cleared the first's socket");
    drop(first);
    let third = jayos_video::control::Bound::take_in(&run);
    assert!(third.is_ok(), "the lock stayed taken after its holder went: {:?}", third.err());
}
