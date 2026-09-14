//! `control::ensure_private_dir`, against a real filesystem.
//!
//! WHY THIS FILE EXISTS AT ALL. `qs-video` had no test for `control.rs`, and
//! the function under test here was two lines that followed a symlink: a
//! `DirBuilder::recursive(true)` treats EEXIST as success after a `stat` that
//! resolves the link, and `fs::set_permissions` then chmods what the link
//! points at. So a symlink planted at the daemon's runtime directory would
//! have had the daemon chmod an arbitrary directory to 0700 and put
//! `daemon.sock` and `daemon.lock` inside it.
//!
//! Reported by delarosa1312/omarchy-sony-xm5 (MIT), `docs/hardening.md`, "The
//! runtime directory", against their own Python daemon; the identical hole was
//! in both copies of this function here -- `qs_hw::sony::ensure_private_dir`
//! has the long comment, and `sony_publish.rs` the same experiment.
//!
//! The socket half of that section is here too. `Bound::take` resolves its own
//! path through `paths::run_dir`, which reads the environment, so the rule it
//! depends on was split out as `clear_stale_socket(path)` -- testable without
//! the `set_var` race `qs-sony.rs` grew `Env::hold` for.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

fn work(name: &str) -> PathBuf {
    let base = std::env::temp_dir().join(format!("qs-video-control-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&base);
    fs::create_dir_all(&base).expect("a working directory");
    base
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

    let err =
        qs_video::control::ensure_private_dir(&link).expect_err("a symlinked directory was accepted");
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
    qs_video::control::ensure_private_dir(&fresh).expect("a fresh directory is created");
    assert_eq!(mode_of(&fresh), 0o700);
    // The parent it had to create on the way is private too.
    assert_eq!(mode_of(&base.join("a")), 0o700);

    let loose = base.join("loose");
    fs::create_dir(&loose).expect("the directory");
    fs::set_permissions(&loose, fs::Permissions::from_mode(0o755)).expect("wide open");
    qs_video::control::ensure_private_dir(&loose).expect("an existing directory is accepted");
    assert_eq!(mode_of(&loose), 0o700, "an existing directory was left readable");
    let _ = fs::remove_dir_all(&base);
}

#[test]
fn only_a_socket_is_cleared_from_the_socket_path() {
    let base = work("stale-socket");

    // The case the removal exists for: a real socket left by a daemon that was
    // killed. Bound by a listener that is then dropped, so the file survives
    // its process -- which is exactly the state being cleared.
    let live = base.join("real.sock");
    let listener = std::os::unix::net::UnixListener::bind(&live).expect("a socket");
    drop(listener);
    assert!(live.exists(), "the test did not reproduce a stale socket");
    qs_video::control::clear_stale_socket(&live).expect("a stale socket is cleared");
    assert!(!live.exists(), "the stale socket was left in the way");

    // Nothing there at all is not an error -- the ordinary first start.
    qs_video::control::clear_stale_socket(&base.join("absent.sock")).expect("an absent path is fine");

    // And the cases the lock says nothing about.
    let file = base.join("file.sock");
    fs::write(&file, "not ours\n").expect("planted");
    let link = base.join("link.sock");
    std::os::unix::fs::symlink("/dev/null", &link).expect("planted");
    let dir = base.join("dir.sock");
    fs::create_dir(&dir).expect("planted");

    for (what, path) in [("a regular file", &file), ("a symlink", &link), ("a directory", &dir)] {
        let err = qs_video::control::clear_stale_socket(path)
            .expect_err(&format!("{what} at the socket path was accepted"));
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{what}: {err}");
        assert!(fs::symlink_metadata(path).is_ok(), "{what} at the socket path was deleted");
    }
    let _ = fs::remove_dir_all(&base);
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

    let err = qs_video::control::ensure_private_dir(&path).expect_err("a regular file was accepted");
    assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists, "{err}");
    assert_eq!(fs::read_to_string(&path).expect("still there"), "in the way\n");
    assert!(
        fs::symlink_metadata(&path).expect("still there").file_type().is_file(),
        "the file in the way was replaced by a directory"
    );
    let _ = fs::remove_dir_all(&base);
}
