//! What more than one test program under `tests/` needs: a directory to bind
//! a socket in.
//!
//! A module rather than a copy in each, since cargo builds every file under
//! `tests/` as a program of its own, and a copy would be a second account of
//! why the directory is where it is.

use std::ffi::{CString, OsString};
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};

/// A directory of its own under /tmp, for each test that binds a socket by
/// its path or connects to one, removed with everything in it when the test
/// ends, whether it passed or failed.
///
/// Not under `std::env::temp_dir()`, where `tests/control.rs`'s `work` puts
/// its directories: a socket's path has to fit in `sun_path`, 108 bytes with
/// the NUL that ends it, and a long TMPDIR put
/// `<TMPDIR>/qs-video-control-same-name-<pid>/run/daemon.sock` past that, so
/// those tests failed at a `bind` of their own, not at the daemon's:
/// `Bound::take_in` binds through its directory's descriptor, by a name that
/// is short however deep the directory is. Under `/tmp` the longest of their
/// paths is about half the limit, and `mkdtemp` makes the directory 0700,
/// under a name nobody else had, in a directory anybody can write to.
pub struct SocketDir(PathBuf);

impl SocketDir {
    pub fn new(name: &str) -> SocketDir {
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

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for SocketDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
