//! The camera effects daemon.
//!
//!     jayos-videod                   run in the foreground until stopped
//!     jayos-videod once              open everything, publish one frame, exit
//!     jayos-videod check             say what it would do, touch no device
//!
//! Reads a webcam, applies the effects in force, and publishes the result on a
//! `v4l2loopback` device that every other application opens as an ordinary
//! camera. It replaces `camera-effects`, the third-party C++ daemon the shell
//! used to only report on.
//!
//! WHAT IS WHERE
//!
//! Almost nothing is here. The pixel work is in `pixel`, the effects in
//! `effect`, the two ends of the pipeline in `v4l2::capture` and
//! `v4l2::output`, the socket and the file layout in `control`. This file is
//! the wiring -- and the wiring is the part that cannot be tested without a
//! camera and a kernel module, which is exactly why it was kept this thin.
//!
//! ONE THREAD DOES THE VIDEO, AND IT NEVER WAITS FOR ANYTHING ELSE
//!
//! A frame arrives every 33 milliseconds and the whole pipeline has to fit in
//! that. So the video loop owns the camera, the effects and the output, and
//! touches no lock: commands reach it as messages on a channel, which it drains
//! once per frame. A setting changed from the settings page therefore takes
//! effect on the next frame -- at most 33ms, which is below what anybody can
//! see.
//!
//! The socket thread does the accepting. It cannot do the answering, because
//! the answer is a fact about state the video loop owns; so it forwards the
//! line with a reply channel and waits.
//!
//! WHY THERE IS NO SIGNAL HANDLER
//!
//! A handler may do almost nothing that is safe, and everything that would need
//! doing here -- unlinking the socket, stopping the stream -- is not on that
//! list. SIGTERM therefore ends the process the way it ends any process: the
//! kernel drops the `flock` and closes the fds, which is what `STREAMOFF` and
//! `REQBUFS 0` would have done. The socket file is left behind, which is
//! precisely the case `control::Bound::take` is built to clean up next time.
//!
//! WHEN THE CAMERA GOES AWAY
//!
//! Unplugging a webcam is normal, and so is a laptop resuming from suspend with
//! its camera reset. The loop treats a lost camera as a state rather than as a
//! fault: it drops the capture, keeps publishing a black frame so that whatever
//! is watching sees something honest rather than the last picture frozen
//! forever, and retries the open every couple of seconds. Nothing else in the
//! process notices.

use jayos_core::{cli::Args, emit, store};
use jayos_video::control::{self, Bound};
use jayos_video::effect::{Pipeline, Settings};
use jayos_video::mask::Mask;
use jayos_video::pixel::{self, Frame};
use jayos_video::segment::{self, Worker};
use jayos_video::v4l2::abi::{self, fourcc_name, PixFormat};
use jayos_video::v4l2::capture::{Capture, FRAME_TIMEOUT};
use jayos_video::v4l2::dev::{Device, Direction};
use jayos_video::v4l2::output::Output;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Sender, TryRecvError};
use std::time::{Duration, Instant};

/// What the daemon asks the camera for when nothing says otherwise.
///
/// 720p30 rather than 1080p, for three reasons in increasing order of weight:
/// it is what essentially every webcam offers uncompressed over USB2 (1080p
/// YUYV is 124 MB/s, past what a USB2 camera will give without compressing);
/// it is what conferencing applications send anyway; and it is where the
/// effects chain has headroom. Measured, one core: the whole chain with every
/// effect on is 21 ms a frame at 720p and 50 at 1080p, against a 33 ms budget.
/// `effect`'s header carries the table.
const DEFAULT_WIDTH: u32 = 1280;
const DEFAULT_HEIGHT: u32 = 720;
const DEFAULT_FPS: u32 = 30;

/// How long to wait before trying a lost camera again.
const REOPEN_AFTER: Duration = Duration::from_secs(2);

/// How often the status document is rewritten.
///
/// Once a second. The document exists so a settings page can show a frame rate
/// and a count; rewriting it per frame would be thirty file renames a second
/// for a number nobody reads that fast.
const STATUS_EVERY: Duration = Duration::from_secs(1);

const DEV_DIR: &str = "/dev";

// ── choosing the two devices ─────────────────────────────────────────────────

/// One end of the pipeline, chosen.
#[derive(Debug, Clone)]
struct Choice {
    camera: Option<PathBuf>,
    output: Option<PathBuf>,
    /// Why the camera is `None`, for the message.
    why: String,
}

fn nodes(dir: &Path) -> Vec<PathBuf> {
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
/// device that offers a format this crate can read. That last condition is not
/// decoration: a machine can have an infrared sensor or an MJPEG-only camera on
/// a lower node number than the webcam, and picking by node number alone finds
/// it.
fn choose(dir: &Path, want_camera: Option<&str>, want_output: Option<&str>) -> Choice {
    let mut camera = None;
    let mut output = None;
    let mut saw_capture = false;
    let mut saw_undecodable = false;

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
            let usable = dev
                .formats(abi::buf_type::VIDEO_CAPTURE)
                .map(|f| f.iter().any(|f| pixel::can_decode(f.fourcc)))
                .unwrap_or(false);
            if usable {
                camera = Some(node.clone());
            } else {
                saw_undecodable = true;
            }
        }
    }

    let why = if camera.is_some() {
        String::new()
    } else if saw_undecodable {
        "a camera was found but it offers no format this can read -- \
         MJPEG-only cameras are not supported yet"
            .into()
    } else if saw_capture {
        "a capture device was found but could not be asked what it offers".into()
    } else {
        "no camera was found".into()
    };
    Choice { camera, output, why }
}

/// The camera the settings page remembered, if any.
///
/// The SAME `cameraDevice` key the Camera page writes, deliberately: a person
/// who chose their camera there has already answered this question, and asking
/// it twice in two places is how the two come to disagree.
fn remembered_camera() -> Option<String> {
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

// ── what the daemon publishes about itself ───────────────────────────────────

#[derive(Debug, Clone, Serialize)]
struct Status {
    running: bool,
    /// Whether frames are flowing right now, which is not the same as running:
    /// a daemon with an unplugged camera is running and not streaming.
    streaming: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    camera: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fps: Option<u32>,
    /// Frames published in the last second, measured rather than requested.
    published_per_second: u32,
    published: u64,
    dropped: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    /// Whether the background effects can work, and why not when they cannot.
    segmentation: segment::Report,
    settings: Settings,
}

fn write_status(status: &Status) {
    let path = control::status_path();
    if let Some(parent) = path.parent() {
        let _ = control::ensure_private_dir(parent);
    }
    let _ = store::write_json(&path, status);
}

// ── the settings the daemon owns ─────────────────────────────────────────────

fn load_settings() -> Settings {
    let mut s: Settings = store::read_json(control::settings_path()).unwrap_or_default();
    s.clamp();
    s
}

fn save_settings(s: &Settings) -> std::io::Result<()> {
    let path = control::settings_path();
    if let Some(parent) = path.parent() {
        let _dir = control::ensure_private_dir(parent)?;
    }
    store::write_json(&path, s)
}

/// Apply `set KEY VALUE` to a copy of the settings.
///
/// THE KEY LIST IS THE SERIALISED SHAPE, not a second table. The setting is
/// applied by building a one-key JSON object and merging it, so a field added
/// to `Settings` is settable the moment it exists and cannot be forgotten here.
/// `deny_unknown_fields` on the struct then turns a typo into an error rather
/// than a silent no-op.
fn apply_set(current: &Settings, key: &str, value: &str) -> Result<Settings, String> {
    let mut doc = serde_json::to_value(current).map_err(|e| e.to_string())?;
    // The value is whatever JSON it parses as, and a bare word otherwise --
    // so `set privacy black` works without quoting and `set blur 40` is a
    // number rather than the string "40".
    let parsed: serde_json::Value =
        serde_json::from_str(value).unwrap_or_else(|_| serde_json::Value::String(value.to_owned()));
    let Some(map) = doc.as_object_mut() else {
        return Err("the settings are not an object".into());
    };
    if !map.contains_key(key) {
        let mut known: Vec<&str> = map.keys().map(|k| k.as_str()).collect();
        known.sort_unstable();
        return Err(format!("{key} is not a setting; try one of: {}", known.join(", ")));
    }
    map.insert(key.to_owned(), parsed);
    let mut next: Settings = serde_json::from_value(doc).map_err(|e| format!("{key}: {e}"))?;
    next.clamp();
    Ok(next)
}

/// One line from a client, and where its answer goes.
struct Command {
    line: String,
    reply: Sender<String>,
}

fn err_json(message: impl std::fmt::Display) -> String {
    serde_json::json!({ "error": message.to_string() }).to_string()
}

// ── the video loop ───────────────────────────────────────────────────────────

/// Everything the loop owns.
struct Daemon {
    settings: Settings,
    fx: Pipeline,
    frame: Frame,
    raw: Vec<u8>,
    encoded: Vec<u8>,
    capture: Option<Capture>,
    output: Output,
    out_fourcc: u32,
    width: u32,
    height: u32,
    fps: Option<u32>,
    camera_node: PathBuf,
    want: PixFormat,
    want_fps: u32,
    published: u64,
    dropped: u64,
    error: Option<String>,
    next_reopen: Instant,
    /// The segmentation thread, when one is wanted and could be started.
    ///
    /// STARTED LAZILY AND STOPPED WHEN UNWANTED. Loading the model costs 60 ms
    /// and holding it costs memory, and a pipeline whose background is off
    /// would be paying both for a mask it discards. `Settings::wants_mask` is
    /// the switch.
    segmenter: Option<Worker>,
    /// Why there is no segmenter, when one was asked for. Reported once rather
    /// than retried every frame -- a missing model file will still be missing
    /// in 33 milliseconds.
    segment_error: Option<String>,
    /// The newest mask, at the model's resolution.
    mask: Option<Mask>,
    /// The loopback stopped taking frames.
    ///
    /// A FLAG SET BY THE REAL WRITE, not a probe. The first version asked
    /// whether the output was still alive by calling `write(&[])` -- which
    /// `Output::write` refuses on the length check before it touches the fd, so
    /// it returned `Err` unconditionally and the guard around it reduced to "the
    /// camera is gone, so exit". Unplugging a webcam killed the daemon, and the
    /// reopen path this file's header describes at length was unreachable.
    ///
    /// There is no need for a probe: every frame is already a liveness test, and
    /// the black frame published while the camera is missing is one too.
    output_failed: bool,
}

impl Daemon {
    /// One turn: read a frame if there is one, process it, publish it.
    fn turn(&mut self) -> bool {
        let Some(cap) = self.capture.as_mut() else {
            // No camera. Publish black so that whatever is watching sees an
            // honest absence rather than the last frame held forever, and try
            // to get the camera back.
            self.publish_black();
            if Instant::now() >= self.next_reopen {
                self.reopen();
            } else {
                // Roughly a frame's worth, so the retry loop is not a spin.
                std::thread::sleep(Duration::from_millis(33));
            }
            return false;
        };

        match cap.read(&mut self.raw, FRAME_TIMEOUT) {
            Ok(true) => {}
            Ok(false) => return false,
            Err(e) => {
                self.error = Some(format!("{}: {e}", self.camera_node.display()));
                self.capture = None;
                self.next_reopen = Instant::now() + REOPEN_AFTER;
                return false;
            }
        }
        let fmt = *cap.format();
        if pixel::decode(
            fmt.pixelformat,
            fmt.width as usize,
            fmt.height as usize,
            &self.raw,
            &mut self.frame,
        )
        .is_err()
        {
            self.dropped += 1;
            return false;
        }
        // The segmentation thread, if this pipeline wants a mask.
        //
        // OFFERED THE FRAME BEFORE THE EFFECTS RUN, not after: the model should
        // see the camera's picture rather than a zoomed, colour-corrected,
        // half-blurred one. It is the same picture a person is in either way,
        // and the un-effected frame is the one the model was trained on.
        self.tend_segmenter();
        if let Some(w) = self.segmenter.as_mut() {
            w.offer(&self.frame);
        }

        let mask = self.mask.as_ref();
        self.fx.apply_with_mask(&self.settings, &mut self.frame, mask);
        if pixel::encode(self.out_fourcc, &self.frame, &mut self.encoded).is_err() {
            self.dropped += 1;
            return false;
        }
        self.write_encoded()
    }

    /// Start, stop and drain the segmentation thread.
    fn tend_segmenter(&mut self) {
        if !self.settings.wants_mask() {
            // Dropping the worker closes the channel, which ends its thread.
            // The mask goes with it: a stale mask applied when the background
            // is turned back on would composite this second's person against
            // last minute's outline.
            self.segmenter = None;
            self.mask = None;
            self.segment_error = None;
            return;
        }
        if self.segmenter.is_none() && self.segment_error.is_none() {
            match Worker::spawn(&segment::model_path()) {
                Ok(w) => self.segmenter = Some(w),
                Err(e) => self.segment_error = Some(e),
            }
        }
        if let Some(w) = self.segmenter.as_mut() {
            match w.collect() {
                Some(Ok(m)) => self.mask = Some(m),
                Some(Err(e)) => {
                    // The thread failed. Reported, and not restarted in a loop
                    // -- whatever broke will break again in 33 milliseconds.
                    self.segment_error = Some(e);
                    self.segmenter = None;
                    // AND THE MASK GOES WITH IT. Holding it meant
                    // `MASK_EXPIRES_AFTER` could never fire: the pipeline only
                    // counts staleness on frames it is given no mask, and this
                    // handed it the same one forever. A dead segmenter left the
                    // person's outline cut into the picture for as long as the
                    // daemon ran.
                    self.mask = None;
                }
                None => {}
            }
        }
    }

    fn write_encoded(&mut self) -> bool {
        match self.output.write(&self.encoded) {
            Ok(true) => {
                self.published += 1;
                self.error = None;
                true
            }
            Ok(false) => {
                self.dropped += 1;
                false
            }
            Err(e) => {
                // The loopback going away is fatal in a way a camera going away
                // is not: there is nowhere to publish, and nothing this process
                // can do about it. Reported, and the loop ends.
                self.error = Some(format!("{}: {e}", self.output.node()));
                self.output_failed = true;
                false
            }
        }
    }

    /// A black frame at the output's size, for when there is no camera.
    fn publish_black(&mut self) {
        self.frame.reshape(self.width as usize, self.height as usize);
        self.fx.apply(
            &Settings { privacy: jayos_video::effect::Privacy::Black, ..Default::default() },
            &mut self.frame,
        );
        if pixel::encode(self.out_fourcc, &self.frame, &mut self.encoded).is_ok() {
            // The result matters here as much as anywhere: with no camera this
            // is the ONLY thing still writing, so it is the only thing that can
            // notice the loopback going away.
            if let Err(e) = self.output.write(&self.encoded) {
                self.error = Some(format!("{}: {e}", self.output.node()));
                self.output_failed = true;
            }
        }
    }

    fn reopen(&mut self) {
        self.next_reopen = Instant::now() + REOPEN_AFTER;
        match Capture::open(&self.camera_node, &self.want, self.want_fps) {
            Ok(c) => {
                self.fps = c.rate();
                self.capture = Some(c);
                self.error = None;
            }
            Err(e) => self.error = Some(format!("{}: {e}", self.camera_node.display())),
        }
    }

    /// Answer one client line.
    fn dispatch(&mut self, line: &str) -> String {
        let mut parts = line.split_whitespace();
        match parts.next().unwrap_or("") {
            "status" => serde_json::to_string(&self.status(0)).unwrap_or_else(err_json),
            "get" => serde_json::to_string(&self.settings).unwrap_or_else(err_json),
            "set" => {
                let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
                    return err_json("usage: set KEY VALUE");
                };
                match apply_set(&self.settings, key, value) {
                    Ok(next) => {
                        self.settings = next;
                        if let Err(e) = save_settings(&self.settings) {
                            // Applied but not remembered. Worth saying: the
                            // slider will move and the setting will be gone
                            // after a restart, and silence would make that a
                            // mystery.
                            return err_json(format!("set, but not saved: {e}"));
                        }
                        serde_json::to_string(&self.settings).unwrap_or_else(err_json)
                    }
                    Err(e) => err_json(e),
                }
            }
            "reset" => {
                self.settings = Settings::default();
                if let Err(e) = save_settings(&self.settings) {
                    return err_json(format!("reset, but not saved: {e}"));
                }
                serde_json::to_string(&self.settings).unwrap_or_else(err_json)
            }
            "" => err_json("no command"),
            other => err_json(format!("{other} is not a command; try status, get, set or reset")),
        }
    }

    fn status(&self, per_second: u32) -> Status {
        let fmt = self.capture.as_ref().map(|c| *c.format());
        Status {
            running: true,
            streaming: self.capture.is_some(),
            camera: Some(self.camera_node.display().to_string()),
            output: Some(self.output.node().to_owned()),
            format: fmt.map(|f| fourcc_name(f.pixelformat)),
            width: fmt.map(|f| f.width),
            height: fmt.map(|f| f.height),
            fps: self.fps,
            published_per_second: per_second,
            published: self.published,
            dropped: self.dropped,
            error: self.error.clone(),
            segmentation: segment::Report {
                running: self.segmenter.is_some(),
                error: self.segment_error.clone().or(segment::Report::absent().error),
                ..segment::Report::absent()
            },
            settings: self.settings.clone(),
        }
    }
}

// ── starting up ──────────────────────────────────────────────────────────────

struct Plan {
    camera: PathBuf,
    output: PathBuf,
    width: u32,
    height: u32,
    fps: u32,
    out_fourcc: u32,
}

fn plan(args: &Args) -> Result<Plan, String> {
    let want_camera = args.value_or_next("camera").map(|s| s.to_owned()).or_else(remembered_camera);
    let want_output = args.value_or_next("output").map(|s| s.to_owned());
    let choice = choose(Path::new(DEV_DIR), want_camera.as_deref(), want_output.as_deref());

    let camera = choice.camera.ok_or(choice.why)?;
    let output = choice.output.ok_or_else(|| {
        "no v4l2loopback device to publish on -- is the module loaded? \
         `sudo modprobe v4l2loopback exclusive_caps=1 card_label=\"Arch Virtual Camera\"`"
            .to_string()
    })?;

    let (width, height) = match args.value_or_next("size") {
        Some(text) => {
            let (w, h) = text
                .split_once(['x', 'X'])
                .ok_or_else(|| format!("{text} is not a size; write it as 1280x720"))?;
            let w: u32 = w.trim().parse().map_err(|_| format!("{text} is not a size"))?;
            let h: u32 = h.trim().parse().map_err(|_| format!("{text} is not a size"))?;
            if w % 2 != 0 {
                return Err(format!("{w} is an odd width, which 4:2:2 cannot carry"));
            }
            (w, h)
        }
        None => (DEFAULT_WIDTH, DEFAULT_HEIGHT),
    };
    Ok(Plan {
        camera,
        output,
        width,
        height,
        fps: args.number("fps", DEFAULT_FPS as i64).clamp(1, 240) as u32,
        // YUYV out. It is what every consumer of a virtual camera handles, and
        // it is what the pipeline holds internally -- so a pass-through daemon
        // does no chroma resampling at all.
        out_fourcc: abi::pix::YUYV,
    })
}

fn start(plan: &Plan) -> Result<Daemon, String> {
    let want = PixFormat {
        width: plan.width,
        height: plan.height,
        // YUYV asked for by name rather than "whatever you have": a camera that
        // would otherwise hand over MJPEG offers YUYV at 720p too, and asking
        // for the one this can read is better than discovering it cannot.
        pixelformat: abi::pix::YUYV,
        field: abi::field::NONE,
        ..Default::default()
    };
    let capture = Capture::open(&plan.camera, &want, plan.fps)
        .map_err(|e| format!("{}: {e}", plan.camera.display()))?;
    let got = *capture.format();
    if !pixel::can_decode(got.pixelformat) {
        return Err(format!(
            "{} gave {} and this can only read uncompressed formats",
            plan.camera.display(),
            fourcc_name(got.pixelformat)
        ));
    }
    // THE OUTPUT IS SIZED FROM WHAT THE CAMERA GAVE, not from what was asked
    // for. `S_FMT` returns the nearest thing the driver could do, and a
    // loopback device set to the requested size while the camera produces
    // another is a stream of frames of the wrong length.
    let output = Output::open(&plan.output, plan.out_fourcc, got.width, got.height)
        .map_err(|e| format!("{}: {e}", plan.output.display()))?;

    Ok(Daemon {
        settings: load_settings(),
        fx: Pipeline::new(),
        frame: Frame::blank(0, 0),
        raw: Vec::new(),
        encoded: Vec::new(),
        fps: capture.rate(),
        capture: Some(capture),
        output,
        out_fourcc: plan.out_fourcc,
        width: got.width,
        height: got.height,
        camera_node: plan.camera.clone(),
        want,
        want_fps: plan.fps,
        published: 0,
        dropped: 0,
        error: None,
        next_reopen: Instant::now(),
        output_failed: false,
        segmenter: None,
        segment_error: None,
        mask: None,
    })
}

fn run(args: &Args, once: bool) -> ExitCode {
    let bound = match Bound::take() {
        Ok(b) => b,
        Err(e) => return emit::failure(e),
    };
    let plan = match plan(args) {
        Ok(p) => p,
        Err(e) => return emit::failure(e),
    };
    let mut daemon = match start(&plan) {
        Ok(d) => d,
        Err(e) => return emit::failure(e),
    };

    if once {
        // The self-test: one frame all the way through, and say what happened.
        // Enough to prove the module is loaded, the camera opens, the format
        // was agreed and a consumer would see something.
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if daemon.turn() {
                return emit::json(&daemon.status(0));
            }
        }
        return emit::failure(
            daemon.error.unwrap_or_else(|| "no frame arrived within five seconds".into()),
        );
    }

    // The socket thread. It accepts and forwards; it does not answer, because
    // the answer is a fact about state the video loop owns.
    let (tx, rx) = mpsc::channel::<Command>();
    let listener = bound.listener.try_clone().expect("a listener can be cloned");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (reply_tx, reply_rx) = mpsc::channel();
            let mut answer = None;
            control::serve_one(&mut stream, |line| {
                if tx.send(Command { line: line.to_owned(), reply: reply_tx }).is_err() {
                    return err_json("the daemon is stopping");
                }
                // Bounded: the video loop drains this once per frame, so an
                // answer is at most a frame away unless it has stopped.
                answer = reply_rx.recv_timeout(Duration::from_secs(2)).ok();
                answer.clone().unwrap_or_else(|| err_json("the daemon did not answer in time"))
            });
        }
    });

    let mut last_status = Instant::now();
    let mut since_status = 0u64;
    write_status(&daemon.status(0));

    loop {
        daemon.turn();

        // Drain the mailbox. A loop rather than one message, so a page that
        // sends several settings at once does not spread them over several
        // frames and show the picture changing in steps.
        loop {
            match rx.try_recv() {
                Ok(cmd) => {
                    let reply = daemon.dispatch(&cmd.line);
                    let _ = cmd.reply.send(reply);
                }
                Err(TryRecvError::Empty) => break,
                // The socket thread is gone, which means the listener failed.
                // The video keeps running; nothing can change it any more.
                Err(TryRecvError::Disconnected) => break,
            }
        }

        let elapsed = last_status.elapsed();
        if elapsed >= STATUS_EVERY {
            let per_second =
                ((daemon.published - since_status) as f64 / elapsed.as_secs_f64()).round() as u32;
            write_status(&daemon.status(per_second));
            since_status = daemon.published;
            last_status = Instant::now();
        }

        // The output going away is the one thing this cannot survive. A camera
        // going away is not -- that is a state, and the loop keeps publishing a
        // black frame and retrying, which is what this file's header promises.
        if daemon.output_failed {
            break;
        }
    }
    emit::failure(daemon.error.unwrap_or_else(|| "the pipeline stopped".into()))
}

/// Say what would happen, without opening anything that streams.
fn check(args: &Args) -> ExitCode {
    let want_camera = args.value_or_next("camera").map(|s| s.to_owned()).or_else(remembered_camera);
    let want_output = args.value_or_next("output").map(|s| s.to_owned());
    let choice = choose(Path::new(DEV_DIR), want_camera.as_deref(), want_output.as_deref());

    #[derive(Serialize)]
    struct Check {
        ready: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        camera: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        output: Option<String>,
        module_loaded: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        error: Option<String>,
        segmentation: segment::Report,
        settings: Settings,
    }
    let module_loaded = choice.output.is_some();
    let error = if choice.camera.is_none() {
        Some(choice.why.clone())
    } else if !module_loaded {
        Some("no v4l2loopback device to publish on -- is the module loaded?".into())
    } else {
        None
    };
    emit::json(&Check {
        ready: error.is_none(),
        camera: choice.camera.map(|p| p.display().to_string()),
        output: choice.output.map(|p| p.display().to_string()),
        module_loaded,
        error,
        segmentation: segment::Report::absent(),
        settings: load_settings(),
    })
}

fn main() -> ExitCode {
    let args = Args::from_env();
    let known = ["camera", "output", "size", "fps"];
    if let Some(code) = args.reject_unknown(&known) {
        return code;
    }
    match args.command_or("run") {
        "run" => run(&args, false),
        "once" => run(&args, true),
        "check" => check(&args),
        other => emit::unknown_command("jayos-videod", other, &["run", "once", "check"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setting_a_key_by_name_changes_only_that_key() {
        let base = Settings::default();
        let got = apply_set(&base, "blur", "40").unwrap();
        assert_eq!(got.blur, 40);
        assert_eq!(got.zoom, base.zoom);
        assert_eq!(Settings { blur: 40, ..Default::default() }, got);
    }

    #[test]
    fn a_key_nobody_knows_is_refused_with_the_list() {
        let err = apply_set(&Settings::default(), "blurr", "40").unwrap_err();
        assert!(err.contains("blurr is not a setting"), "{err}");
        assert!(err.contains("blur"), "the list of real keys should be offered: {err}");
    }

    #[test]
    fn a_bare_word_reaches_an_enum_and_a_bare_number_reaches_a_number() {
        // `set privacy black` must work without quoting, and `set blur 40` must
        // not become the string "40".
        let got = apply_set(&Settings::default(), "privacy", "black").unwrap();
        assert_eq!(got.privacy, jayos_video::effect::Privacy::Black);
        let got = apply_set(&Settings::default(), "mirror", "true").unwrap();
        assert!(got.mirror);
        let got = apply_set(&Settings::default(), "blur", "40").unwrap();
        assert_eq!(got.blur, 40);
    }

    #[test]
    fn a_value_of_the_wrong_shape_is_refused_rather_than_coerced() {
        assert!(apply_set(&Settings::default(), "blur", "loud").is_err());
        assert!(apply_set(&Settings::default(), "privacy", "purple").is_err());
        assert!(apply_set(&Settings::default(), "mirror", "7").is_err());
    }

    #[test]
    fn a_set_beyond_the_range_is_clamped_rather_than_refused() {
        // A slider that reports 150 because of a rounding error should not fail
        // the whole command; it should mean "as far as it goes".
        let got = apply_set(&Settings::default(), "blur", "5000").unwrap();
        assert_eq!(got.blur, 100);
        let got = apply_set(&Settings::default(), "zoom", "-3").unwrap();
        assert_eq!(got.zoom, 100);
    }

    #[test]
    fn every_setting_is_reachable_by_name() {
        // The set path builds a one-key object and merges it, so this walks the
        // serialised shape rather than a list written out again -- a field
        // added to `Settings` is covered the moment it exists.
        let doc = serde_json::to_value(Settings::default()).unwrap();
        for (key, value) in doc.as_object().unwrap() {
            let text = match value {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            apply_set(&Settings::default(), key, &text)
                .unwrap_or_else(|e| panic!("{key} could not be set to its own default: {e}"));
        }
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
