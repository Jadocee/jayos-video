//! Where the two models are looked for.
//!
//! THE PACKAGE'S FIRST. Both recipes download the segmentation model and the
//! face model beside the release, each pinned by its sha256
//! (contract/sources.txt), and `packaging/steps.sh package` installs them
//! under [`PACKAGE_DIR`]. Those are the files this code was measured against,
//! so an installed package reads them and nothing else.
//!
//! THE STATE DIRECTORY SECOND, for a build that is not installed: `cargo run`
//! in a checkout, or `jayos-video pipe --segment` from `target/`. Before the
//! package carried them, a person downloaded both by hand into
//! `~/.local/state/quickshell/video/`, and the segmentation model from a
//! branch rather than a commit, so two machines that followed one instruction
//! could hold two models. Read second, a copy left there by hand never stands
//! in front of the pinned one.
//!
//! Neither found answers the package's path, since that is where an install
//! puts it, and the reports name it as the file that is missing.

use crate::support::paths;
use std::path::{Path, PathBuf};

/// Where the package installs the models.
pub const PACKAGE_DIR: &str = "/usr/share/jayos-video/models";

/// `file`, looked for in the package's directory and then the state directory.
pub fn find(file: &str) -> PathBuf {
    find_in(&[PathBuf::from(PACKAGE_DIR), paths::state_dir("video")], file)
}

/// The first of `dirs` that holds `file`, or `file` in the first of them.
pub fn find_in(dirs: &[PathBuf], file: &str) -> PathBuf {
    for dir in dirs {
        let path = dir.join(file);
        if path.is_file() {
            return path;
        }
    }
    dirs.first().map(|d| d.join(file)).unwrap_or_else(|| Path::new(file).to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("jayos-video-models-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("package")).unwrap();
        std::fs::create_dir_all(dir.join("state")).unwrap();
        dir
    }

    #[test]
    fn the_package_copy_wins_over_one_left_by_hand() {
        let dir = scratch("both");
        std::fs::write(dir.join("package/m.onnx"), b"pinned").unwrap();
        std::fs::write(dir.join("state/m.onnx"), b"by hand").unwrap();
        let got = find_in(&[dir.join("package"), dir.join("state")], "m.onnx");
        assert_eq!(got, dir.join("package/m.onnx"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_build_with_no_package_reads_the_state_directory() {
        let dir = scratch("state");
        std::fs::write(dir.join("state/m.onnx"), b"by hand").unwrap();
        let got = find_in(&[dir.join("package"), dir.join("state")], "m.onnx");
        assert_eq!(got, dir.join("state/m.onnx"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn neither_names_the_package_path_as_the_missing_file() {
        let dir = scratch("none");
        let got = find_in(&[dir.join("package"), dir.join("state")], "m.onnx");
        assert_eq!(got, dir.join("package/m.onnx"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_directory_of_the_model_s_name_is_not_the_model() {
        let dir = scratch("dir");
        std::fs::create_dir_all(dir.join("package/m.onnx")).unwrap();
        std::fs::write(dir.join("state/m.onnx"), b"by hand").unwrap();
        let got = find_in(&[dir.join("package"), dir.join("state")], "m.onnx");
        assert_eq!(got, dir.join("state/m.onnx"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
