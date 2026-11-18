//! Which node is the camera, and which the virtual one.
//!
//! IN THE LIBRARY, not in `jayos-videod`, because two programs ask it now: the
//! effects daemon, for the camera it reads and the loopback it publishes on,
//! and `jayos-video look`, for the camera it opens for a few seconds to see
//! whether anybody is in front of the screen. Copied, the two would drift in
//! the one place where drifting matters -- the look would open an infrared
//! sensor, or the loopback node itself, where the daemon knew better.
//! Moved here unchanged from `bin/jayos-videod.rs`, with its tests.

use crate::pixel;
use crate::v4l2::abi;
use crate::v4l2::dev::{Device, Direction};
use jayos_core::infrared;
use jayos_core::store;
use std::path::{Path, PathBuf};

/// One end of the pipeline, chosen.
#[derive(Debug, Clone)]
pub struct Choice {
    pub camera: Option<PathBuf>,
    pub output: Option<PathBuf>,
    /// Why the camera is `None`, for the message.
    pub why: String,
}

pub fn nodes(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<(u32, PathBuf)> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if let Some(rest) = name.strip_prefix("video") {
            if let Ok(n) = rest.parse::<u32>() {
                out.push((n, entry.path()));
            }
        }
    }
    out.sort_by_key(|(n, _)| *n);
    out.into_iter().map(|(_, p)| p).collect()
}

/// Pick a camera and a loopback node.
///
/// The camera the settings page remembered wins, then the first real capture
/// device that offers a format this crate can read and is not an infrared
/// sensor. Those conditions are not decoration: a machine can have an
/// infrared sensor or an MJPEG-only camera on a lower node number than the
/// webcam, and picking by node number alone finds it. The infrared one was
/// found anyway until 2026-11-18, since GREY is a format this crate reads: a
/// Windows Hello camera -- the Surface Laptop Studio 2's is one USB camera
/// with its webcam (jayos_core::infrared) -- came before the webcam and was
/// the camera the effects published.
pub fn choose(dir: &Path, want_camera: Option<&str>, want_output: Option<&str>) -> Choice {
    let mut camera = None;
    let mut output = None;
    let mut saw_capture = false;
    let mut saw_undecodable = false;
    let mut saw_infrared = false;

    // An explicit choice is honoured without inspection: somebody who names a
    // node means it, and refusing it because the probe disagreed would be this
    // program overruling a person about their own hardware.
    if let Some(w) = want_camera {
        camera = Some(PathBuf::from(w));
    }
    if let Some(w) = want_output {
        output = Some(PathBuf::from(w));
    }

    for node in nodes(dir) {
        if camera.is_some() && output.is_some() {
            break;
        }
        let Ok(dev) = Device::open(&node, false) else { continue };
        let Ok(cap) = dev.capability() else { continue };
        let dir_of = Direction::of(&cap);
        let loopback = abi::c_name(&cap.driver).contains("loopback");

        if loopback {
            if output.is_none() && dir_of.output {
                output = Some(node.clone());
            }
            continue;
        }
        if camera.is_none() && dir_of.capture {
            saw_capture = true;
            let formats: Vec<u32> = dev
                .formats(abi::buf_type::VIDEO_CAPTURE)
                .map(|f| f.iter().map(|f| f.fourcc).collect())
                .unwrap_or_default();
            match kind(&formats) {
                Kind::Infrared => saw_infrared = true,
                Kind::Camera => camera = Some(node.clone()),
                Kind::Undecodable => saw_undecodable = true,
            }
        }
    }

    let why = why_none(camera.is_some(), saw_capture, saw_undecodable, saw_infrared);
    Choice { camera, output, why }
}

/// What a capture node is to the chooser, by the formats it offers.
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    /// Every format greyscale: face unlock's, never the webcam.
    Infrared,
    /// A format this crate decodes, and not infrared.
    Camera,
    /// Nothing this crate decodes -- MJPEG alone, today.
    Undecodable,
}

fn kind(formats: &[u32]) -> Kind {
    if infrared::looks_infrared(formats) {
        Kind::Infrared
    } else if formats.iter().any(|f| pixel::can_decode(*f)) {
        Kind::Camera
    } else {
        Kind::Undecodable
    }
}

/// Why no camera was chosen, or nothing where one was. An undecodable camera
/// is said before an infrared one: it is the webcam, and the thing to fix.
fn why_none(found: bool, saw_capture: bool, saw_undecodable: bool, saw_infrared: bool) -> String {
    if found {
        String::new()
    } else if saw_undecodable {
        "a camera was found but it offers no format this can read -- \
         MJPEG-only cameras are not supported yet"
            .into()
    } else if saw_infrared {
        "only an infrared camera was found -- the one face unlock uses, not a \
         webcam; name it as cameraDevice to use it anyway"
            .into()
    } else if saw_capture {
        "a capture device was found but could not be asked what it offers".into()
    } else {
        "no camera was found".into()
    }
}

/// The camera the settings page remembered, if any.
///
/// The SAME `cameraDevice` key the Camera page writes, deliberately: a person
/// who chose their camera there has already answered this question, and asking
/// it twice in two places is how the two come to disagree.
pub fn remembered_camera() -> Option<String> {
    let settings: serde_json::Value = store::read_json(jayos_core::paths::settings_path())?;
    let name = settings.get("cameraDevice")?.as_str()?.trim().to_owned();
    if name.is_empty() {
        return None;
    }
    // It may be a `/dev/v4l/by-id/...` symlink, which every ioctl follows
    // happily -- but the status document should name what it resolved to, so a
    // reader is not left comparing a symlink against a node.
    Some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn fcc(c: &[u8; 4]) -> u32 {
        u32::from_le_bytes(*c)
    }

    #[test]
    fn an_infrared_node_is_never_the_webcam_though_grey_decodes() {
        assert!(pixel::can_decode(fcc(b"GREY")), "the reason this has to be said at all");
        assert_eq!(kind(&[fcc(b"GREY")]), Kind::Infrared, "a Windows Hello node");
        assert_eq!(kind(&[fcc(b"YUYV"), fcc(b"MJPG")]), Kind::Camera, "a webcam");
        assert_eq!(
            kind(&[fcc(b"GREY"), fcc(b"YUYV")]),
            Kind::Camera,
            "colour that offers grey too"
        );
        assert_eq!(kind(&[fcc(b"MJPG")]), Kind::Undecodable, "MJPEG alone");
        assert_eq!(kind(&[]), Kind::Undecodable, "a node that said nothing");
    }

    #[test]
    fn the_message_says_the_webcam_first_then_the_infrared_one() {
        assert_eq!(why_none(true, true, true, true), "");
        assert!(why_none(false, true, true, true).contains("MJPEG-only"));
        assert!(why_none(false, true, false, true).contains("only an infrared camera"));
        assert!(why_none(false, true, false, false).contains("could not be asked"));
        assert_eq!(why_none(false, false, false, false), "no camera was found");
    }

    #[test]
    fn video_nodes_come_back_in_numeric_order() {
        let dir = std::env::temp_dir().join(format!("qs-videod-nodes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["video9", "video10", "video1"] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        let got: Vec<String> = nodes(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, ["video1", "video9", "video10"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_dev_says_no_camera_rather_than_nothing() {
        let dir = std::env::temp_dir().join(format!("qs-videod-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = choose(&dir, None, None);
        assert!(c.camera.is_none());
        assert!(c.output.is_none());
        assert_eq!(c.why, "no camera was found");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_explicit_camera_is_honoured_without_being_probed() {
        // The build machine has no /dev/video at all, so this also proves the
        // choice does not depend on one existing.
        let dir = std::env::temp_dir().join(format!("qs-videod-explicit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = choose(&dir, Some("/dev/video7"), Some("/dev/video10"));
        assert_eq!(c.camera, Some(PathBuf::from("/dev/video7")));
        assert_eq!(c.output, Some(PathBuf::from("/dev/video10")));
        assert_eq!(c.why, "");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
