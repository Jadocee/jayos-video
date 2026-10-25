//! The camera effects pipeline, from the command line.
//!
//!     jayos-video devices            every video node, and what each one is for
//!     jayos-video probe DEV          the formats, sizes and rates DEV offers
//!     jayos-video status             what the daemon is doing
//!     jayos-video get                the effect settings in force
//!     jayos-video set KEY VALUE      change one of them
//!     jayos-video reset              turn every effect off
//!     jayos-video segment            whether the background effects can work
//!     jayos-video pipe               run the pipeline over files, with no daemon
//!
//! WHAT THIS IS
//!
//! `jayos-videod` reads a webcam, applies effects and publishes the result on a
//! `v4l2loopback` device that other applications open as an ordinary camera.
//! This is the client: it asks the daemon questions, tells it what to change,
//! and -- with `pipe` -- runs the same pipeline over a file when there is no
//! daemon and no camera at all.
//!
//! `devices` IS NOT `jayos-camera list`, WHICH IS THE POINT
//!
//! That verb answers "which cameras could a person choose from", by reading the
//! kernel's names out of sysfs. This one answers "which node can be captured
//! from and which can be published to", which only `VIDIOC_QUERYCAP` knows: a
//! loopback node and a webcam are both `/dev/videoN` and only their capability
//! bits tell them apart. Two questions, two answers, and neither is derivable
//! from the other.
//!
//! WHY `pipe` EXISTS
//!
//! Three reasons, in increasing order of how much they matter:
//!
//!   * it is how somebody reproduces a complaint about the picture without
//!     owning the camera that produced it;
//!   * it is how the effects are previewed while being adjusted, with no
//!     virtual device involved;
//!   * it is how `tools/test-video.sh` exercises the whole pipeline on a build
//!     machine with no camera and no kernel module -- the same decode, the same
//!     effects, the same encode, with files at the two ends.

use jayos_core::{cli::Args, emit, store};
use jayos_video::control;
use jayos_video::effect::Settings;
use jayos_video::pipe::{Engine, Masker, RawSink, RawSource, Shape};
use jayos_video::pixel;
use jayos_video::v4l2::abi::{self, fourcc_name};
use jayos_video::v4l2::dev::{Device, Direction};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// How long the daemon gets to answer.
///
/// It answers from state already in memory, between frames -- so a reply takes
/// microseconds and this bound exists for the case where it is wedged, not for
/// the case where it is busy. Short enough that a settings page asking on its
/// open path does not visibly wait.
const ASK_TIMEOUT: Duration = Duration::from_secs(2);

/// Where the video nodes are.
const DEV_DIR: &str = "/dev";

// ── devices ──────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct NodeInfo {
    node: String,
    driver: String,
    card: String,
    /// Frames can be read from it: a camera, or a loopback with a producer.
    capture: bool,
    /// Frames can be written to it: a virtual camera waiting for a producer.
    output: bool,
    /// The driver is `v4l2loopback`.
    loopback: bool,
    /// Why the node could not be asked. Present only when it could not.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

#[derive(Debug, Serialize)]
struct Devices {
    nodes: Vec<NodeInfo>,
    /// The node the daemon would publish to if it were started now, or absent.
    ///
    /// COMPUTED HERE rather than left to the caller, because the rule has a
    /// subtlety worth writing once: under `exclusive_caps=1` a loopback device
    /// reports itself as an OUTPUT only while nothing is producing on it, so
    /// "the loopback node" and "a node we can write to" are the same question
    /// only when the daemon is not already running.
    #[serde(skip_serializing_if = "Option::is_none")]
    publish_to: Option<String>,
    /// Whether any `v4l2loopback` node exists at all. False means the module is
    /// not loaded, which is the first thing to tell somebody.
    module_loaded: bool,
}

/// Every `/dev/videoN`, in numeric order.
///
/// Numeric rather than lexicographic: `/dev/video10` sorts before `/dev/video2`
/// as a string, and a list that puts them in that order reads as broken.
fn video_nodes(dir: &Path) -> Vec<PathBuf> {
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

fn inspect(node: &Path) -> NodeInfo {
    let name = node.display().to_string();
    // Read-only: opening a camera for writing is a stronger claim than this
    // needs, and on some drivers it fails outright.
    match Device::open(node, false).and_then(|d| d.capability()) {
        Ok(cap) => {
            let dir = Direction::of(&cap);
            let driver = abi::c_name(&cap.driver);
            NodeInfo {
                node: name,
                loopback: driver.contains("loopback"),
                driver,
                card: abi::c_name(&cap.card),
                capture: dir.capture,
                output: dir.output,
                error: None,
            }
        }
        Err(e) => NodeInfo {
            node: name,
            driver: String::new(),
            card: String::new(),
            capture: false,
            output: false,
            loopback: false,
            error: Some(e.to_string()),
        },
    }
}

fn devices(dir: &Path) -> Devices {
    let nodes: Vec<NodeInfo> = video_nodes(dir).iter().map(|p| inspect(p)).collect();
    let module_loaded = nodes.iter().any(|n| n.loopback);
    let publish_to = nodes.iter().find(|n| n.loopback && n.output).map(|n| n.node.clone());
    Devices { nodes, publish_to, module_loaded }
}

// ── probe ────────────────────────────────────────────────────────────────────

#[derive(Debug, Serialize)]
struct Mode {
    format: String,
    fourcc: u32,
    description: String,
    compressed: bool,
    /// Whether this crate can turn frames of this format into pixels.
    ///
    /// The honest field. A camera that offers only MJPEG is a camera this
    /// pipeline cannot read, and saying so here is better than a daemon that
    /// starts and publishes nothing.
    usable: bool,
    sizes: Vec<SizeInfo>,
}

#[derive(Debug, Serialize)]
struct SizeInfo {
    width: u32,
    height: u32,
    rates: Vec<u32>,
}

fn probe(args: &Args) -> ExitCode {
    // positional(0), not (1). `Args::positional` counts AFTER the subcommand,
    // so for `jayos-video probe /dev/video0` the node is index 0 -- which is what
    // `jayos-camera` does and what this got wrong. Both `probe` and `set` were off
    // by one and had therefore never worked at all: every invocation fell
    // through to its own usage message. Nothing caught it because the suite
    // exercises the JSON verbs and `pipe`, neither of which takes a positional.
    let Some(node) = args.positional(0) else {
        return emit::failure("usage: jayos-video probe /dev/videoN");
    };
    let dev = match Device::open(Path::new(node), false) {
        Ok(d) => d,
        Err(e) => return emit::failure(format!("{node}: {e}")),
    };
    let formats = match dev.formats(abi::buf_type::VIDEO_CAPTURE) {
        Ok(f) => f,
        Err(e) => return emit::failure(format!("{node}: {e}")),
    };
    let modes: Vec<Mode> = formats
        .iter()
        .map(|f| {
            let sizes = dev
                .frame_sizes(f.fourcc)
                .unwrap_or_default()
                .into_iter()
                .map(|(w, h)| SizeInfo {
                    width: w,
                    height: h,
                    rates: dev.frame_rates(f.fourcc, w, h).unwrap_or_default(),
                })
                .collect();
            Mode {
                format: f.name(),
                fourcc: f.fourcc,
                description: f.description.clone(),
                compressed: f.compressed,
                usable: pixel::can_decode(f.fourcc),
                sizes,
            }
        })
        .collect();

    #[derive(Serialize)]
    struct Probe<'a> {
        node: &'a str,
        card: String,
        modes: Vec<Mode>,
        /// The format the daemon would pick. Absent when none is usable, which
        /// is the case worth reporting rather than leaving to be inferred.
        #[serde(skip_serializing_if = "Option::is_none")]
        would_use: Option<String>,
    }
    let would_use = modes.iter().find(|m| m.usable).map(|m| m.format.clone());
    emit::json(&Probe { node, card: dev.card().unwrap_or_default(), modes, would_use })
}

// ── talking to the daemon ────────────────────────────────────────────────────

/// Ask the daemon something and print its reply verbatim.
///
/// The replies are already JSON, so they are passed through rather than parsed
/// and re-serialised -- which would mean this program carrying a second copy of
/// every shape the daemon can answer with.
fn relay(line: &str) -> ExitCode {
    match control::ask(line, ASK_TIMEOUT) {
        Ok(reply) => {
            println!("{reply}");
            // The daemon answers a refused command with an `error` key. It is
            // still a well-formed answer, and the exit status has to say which
            // it was or a script cannot tell.
            match serde_json::from_str::<serde_json::Value>(&reply) {
                Ok(v) if v.get("error").is_some() => ExitCode::FAILURE,
                _ => ExitCode::SUCCESS,
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // No socket. The daemon is not running, which is a fact rather than
            // a failure of this program -- but the caller asked a question that
            // has no answer, so the status says so.
            println!("{}", serde_json::json!({ "running": false }));
            ExitCode::FAILURE
        }
        Err(e) => emit::failure(format!("jayos-videod: {e}")),
    }
}

/// `status`, which must answer even when the daemon is not running.
fn status() -> ExitCode {
    match control::ask("status", ASK_TIMEOUT) {
        Ok(reply) => {
            println!("{reply}");
            ExitCode::SUCCESS
        }
        Err(_) => {
            // The last document the daemon wrote, if there is one, with
            // `running` corrected. A page can then show what the effects were
            // set to even while nothing is running -- which is what somebody
            // opening the page for the first time after a reboot sees.
            let mut doc = store::read_json::<serde_json::Value>(control::status_path())
                .unwrap_or_else(|| serde_json::json!({}));
            if let Some(map) = doc.as_object_mut() {
                map.insert("running".into(), serde_json::Value::Bool(false));
                map.remove("fps");
            }
            println!("{doc}");
            ExitCode::SUCCESS
        }
    }
}

// ── pipe ─────────────────────────────────────────────────────────────────────

/// Parse `1280x720`.
fn parse_size(text: &str) -> Option<(usize, usize)> {
    let (w, h) = text.split_once(['x', 'X'])?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// Parse a four-character code, or one of the names people actually type.
fn parse_fourcc(text: &str) -> Option<u32> {
    let t = text.trim();
    match t.to_ascii_uppercase().as_str() {
        "YUYV" | "YUY2" => Some(abi::pix::YUYV),
        "UYVY" => Some(abi::pix::UYVY),
        "NV12" => Some(abi::pix::NV12),
        "NV21" => Some(abi::pix::NV21),
        "YU12" | "I420" | "YUV420" => Some(abi::pix::YU12),
        "YV12" => Some(abi::pix::YV12),
        "GREY" | "GRAY" => Some(abi::pix::GREY),
        "RGB3" | "RGB24" => Some(abi::pix::RGB24),
        "BGR3" | "BGR24" => Some(abi::pix::BGR24),
        _ => None,
    }
}

/// THE FLAGS TAKE THEIR VALUES WITH AN `=`, and this is worth explaining
/// because it is not a style preference.
///
/// `jayos_core::cli` does not pair `--name value`: its header says so, and gives
/// the reason -- the scripts these replaced treated `--unread` as a flag and
/// `--limit 3` as two separate arguments, so guessing differently would eat a
/// positional. The `value_or_next` helper that papers over it returns the FIRST
/// positional, whichever flag asked, which works for a command with one such
/// flag and silently gives every flag the same value for a command with four.
/// `pipe` has five.
///
/// So they are read with `value`, which only sees `--name=value`, and the
/// separated spelling is DETECTED rather than misread: `pipe` takes no
/// positional arguments at all, so a positional can only be a value that lost
/// its flag, and the message says exactly that.
fn stray_positionals(args: &Args) -> Option<String> {
    let stray = args.rest();
    if stray.is_empty() {
        return None;
    }
    Some(format!(
        "jayos-video pipe takes no arguments of its own, and got: {}\n\
         write the values onto their flags -- --size=1280x720, not --size 1280x720",
        stray.join(" ")
    ))
}

fn pipe(args: &Args) -> ExitCode {
    if let Some(complaint) = stray_positionals(args) {
        return emit::failure(complaint);
    }
    let input = args.value("in").unwrap_or("-");
    let output = args.value("out").unwrap_or("-");
    let size = args.value("size").unwrap_or("1280x720");
    let in_fmt = args.value("format").unwrap_or("YUYV");
    let out_fmt = args.value("out-format").unwrap_or(in_fmt);

    let Some((width, height)) = parse_size(size) else {
        return emit::failure(format!("{size} is not a size; write it as 1280x720"));
    };
    if width % 2 != 0 {
        return emit::failure(format!("{width} is an odd width, which 4:2:2 cannot carry"));
    }
    let Some(fourcc) = parse_fourcc(in_fmt) else {
        return emit::failure(format!("{in_fmt} is not a format this reads"));
    };
    let Some(out_fourcc) = parse_fourcc(out_fmt) else {
        return emit::failure(format!("{out_fmt} is not a format this writes"));
    };
    if !pixel::can_encode(out_fourcc) {
        return emit::failure(format!("{} cannot be written", fourcc_name(out_fourcc)));
    }

    // The settings: a JSON file, a JSON literal, or the daemon's own.
    let settings = match load_settings(args) {
        Ok(s) => s,
        Err(e) => return emit::failure(e),
    };

    let shape = Shape { fourcc, width, height };
    let mut source = match RawSource::open(Path::new(input), shape) {
        Ok(s) => s,
        Err(e) => return emit::failure(format!("{input}: {e}")),
    };
    let mut sink = match RawSink::create(Path::new(output)) {
        Ok(s) => s,
        Err(e) => return emit::failure(format!("{output}: {e}")),
    };
    let limit = match args.value("frames").and_then(|v| v.trim().parse::<u64>().ok()) {
        Some(n) if n > 0 => Some(n),
        _ => None,
    };

    // The model, when asked for and built in.
    #[cfg(feature = "segmentation")]
    let mut inline = if args.has("segment") {
        match jayos_video::segment::Segmenter::load(&jayos_video::segment::model_path()) {
            Ok(s) => Some(InlineMasker(s)),
            Err(e) => return emit::failure(e),
        }
    } else {
        None
    };
    #[cfg(not(feature = "segmentation"))]
    if args.has("segment") {
        return emit::failure(
            "this jayos-video was built without --features segmentation; \
             see docs/CAMERA.md",
        );
    }

    let mut engine = Engine::new(out_fourcc);
    #[cfg(feature = "segmentation")]
    let masker: Option<&mut dyn Masker> = match inline.as_mut() {
        Some(m) => Some(m),
        None => None,
    };
    #[cfg(not(feature = "segmentation"))]
    let masker: Option<&mut dyn Masker> = None;

    match engine.run_with(&mut source, &mut sink, &settings, limit, masker) {
        Ok(counts) => {
            // To stderr, because stdout may BE the video.
            eprintln!(
                "{} published, {} dropped, {} undecodable{}",
                counts.published,
                counts.dropped,
                counts.undecodable,
                engine.last_error.as_deref().map(|e| format!(" ({e})")).unwrap_or_default()
            );
            if counts.published == 0 {
                return ExitCode::FAILURE;
            }
            ExitCode::SUCCESS
        }
        Err(e) => emit::failure(e),
    }
}

/// Where `pipe` gets its effect settings.
fn load_settings(args: &Args) -> Result<Settings, String> {
    let mut s = if let Some(text) = args.value("settings") {
        // A literal wins over a path, so a caller can pass either without
        // saying which. `{` cannot begin a filename anyone means.
        if text.trim_start().starts_with('{') {
            serde_json::from_str(text).map_err(|e| format!("the settings are not valid: {e}"))?
        } else {
            let body = std::fs::read_to_string(text).map_err(|e| format!("{text}: {e}"))?;
            serde_json::from_str(&body).map_err(|e| format!("{text}: {e}"))?
        }
    } else if args.has("live") {
        // What the daemon is set to right now. For previewing a change against
        // a recording without retyping it.
        store::read_json(control::settings_path()).unwrap_or_default()
    } else {
        Settings::default()
    };
    s.clamp();
    Ok(s)
}

// ── set ──────────────────────────────────────────────────────────────────────

// ── segmentation ─────────────────────────────────────────────────────────────

/// Whether the background effects can work, and what is missing when they
/// cannot.
///
/// Answered WITHOUT the daemon, because the two things that stop it working --
/// a binary built without the feature and a model file that is not there -- are
/// both facts about this machine rather than about a running process. Somebody
/// whose background blur does nothing should be able to find out why without
/// first getting the daemon to start.
fn segment_report() -> ExitCode {
    emit::json(&jayos_video::segment::Report::absent())
}

/// Runs the model inline, one frame at a time, for `pipe --segment`.
///
/// Synchronous, unlike the daemon's, and deliberately: `pipe` is not real time,
/// so a mask per frame is exactly what somebody comparing settings against a
/// recording wants -- no reuse, no temporal blend from a previous run, the same
/// answer every time it is run on the same file.
#[cfg(feature = "segmentation")]
struct InlineMasker(jayos_video::segment::Segmenter);

#[cfg(feature = "segmentation")]
impl Masker for InlineMasker {
    fn mask(&mut self, frame: &jayos_video::pixel::Frame) -> Option<jayos_video::mask::Mask> {
        match self.0.mask(frame) {
            Ok(m) => Some(m),
            Err(e) => {
                eprintln!("jayos-video: {e}");
                None
            }
        }
    }
}

fn set(args: &Args) -> ExitCode {
    // 0 and 1. See the note in `probe`: this was 1 and 2, so `jayos-video set`
    // never reached the daemon and the whole settings page's write path was
    // dead.
    let (Some(key), Some(value)) = (args.positional(0), args.positional(1)) else {
        return emit::failure("usage: jayos-video set KEY VALUE");
    };
    // Validated by the daemon, which owns the settings and knows the keys.
    // Checking here too would be a second list to keep in step with the first.
    relay(&format!("set {key} {value}"))
}

fn main() -> ExitCode {
    let args = Args::from_env();
    let known =
        ["in", "out", "size", "format", "out-format", "frames", "settings", "live", "segment"];
    if let Some(code) = args.reject_unknown(&known) {
        return code;
    }

    match args.command_or("status") {
        "devices" => emit::json(&devices(Path::new(DEV_DIR))),
        "probe" => probe(&args),
        "status" => status(),
        "get" => relay("get"),
        "set" => set(&args),
        "reset" => relay("reset"),
        "segment" => segment_report(),
        "pipe" => pipe(&args),
        other => emit::unknown_command(
            "jayos-video",
            other,
            &["devices", "probe", "status", "get", "set", "reset", "segment", "pipe"],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_separated_flag_spelling_is_named_rather_than_misread() {
        // `--size 320x240` parses as a valueless --size and a stray positional.
        // Reading it with `value_or_next` would have handed "/tmp/clip.yuyv" to
        // every flag in the command, which is how this was found -- by running
        // it, not by reading it.
        let args = Args::parse(
            "jayos-video".into(),
            ["pipe", "--in", "/tmp/a.yuyv", "--size", "320x240"]
                .iter()
                .map(std::ffi::OsString::from),
        );
        let complaint = stray_positionals(&args).expect("the stray values should be noticed");
        assert!(complaint.contains("/tmp/a.yuyv"), "{complaint}");
        assert!(complaint.contains("--size=1280x720"), "the fix should be shown: {complaint}");

        // And the supported spelling leaves nothing stray.
        let args = Args::parse(
            "jayos-video".into(),
            ["pipe", "--in=/tmp/a.yuyv", "--size=320x240"].iter().map(std::ffi::OsString::from),
        );
        assert_eq!(stray_positionals(&args), None);
        assert_eq!(args.value("in"), Some("/tmp/a.yuyv"));
        assert_eq!(args.value("size"), Some("320x240"));
    }

    #[test]
    fn sizes_parse_the_way_people_write_them() {
        assert_eq!(parse_size("1280x720"), Some((1280, 720)));
        assert_eq!(parse_size("640X480"), Some((640, 480)));
        assert_eq!(parse_size(" 320 x 240 "), Some((320, 240)));
        assert_eq!(parse_size("1280"), None);
        assert_eq!(parse_size("axb"), None);
    }

    #[test]
    fn the_aliases_people_type_reach_the_right_format() {
        // YUY2 and I420 are the names ffmpeg and every camera utility use;
        // refusing them because the kernel spells them differently is a papercut
        // with no upside.
        assert_eq!(parse_fourcc("yuy2"), Some(abi::pix::YUYV));
        assert_eq!(parse_fourcc("YUYV"), Some(abi::pix::YUYV));
        assert_eq!(parse_fourcc("i420"), Some(abi::pix::YU12));
        assert_eq!(parse_fourcc("YUV420"), Some(abi::pix::YU12));
        assert_eq!(parse_fourcc("gray"), Some(abi::pix::GREY));
        assert_eq!(parse_fourcc("mjpg"), None, "a format this cannot decode is not offered");
    }

    #[test]
    fn video_nodes_come_back_in_numeric_order() {
        // video10 sorts before video2 as a string, and a device list in that
        // order reads as broken.
        let dir = std::env::temp_dir().join(format!("qs-video-nodes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["video10", "video2", "video0", "video11", "not-a-video", "videoX"] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        let got: Vec<String> = video_nodes(&dir)
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(got, ["video0", "video2", "video10", "video11"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_empty_dev_directory_is_reported_as_no_module_rather_than_no_answer() {
        let dir = std::env::temp_dir().join(format!("qs-video-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let d = devices(&dir);
        assert!(d.nodes.is_empty());
        assert!(!d.module_loaded);
        assert_eq!(d.publish_to, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
