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
//!
//! A camera can also go without saying so: its node is still there after a
//! resume, every call on it succeeds, and no frame comes. That is a lost
//! camera too, four seconds on ([`stalled`]), opened again after a wait that
//! grows while it goes on sending nothing. And one that is not there yet when
//! the daemon starts is waited for ([`wait_for_camera`]), since a login with
//! the webcam unplugged is as ordinary as unplugging it after.

use jayos_video::choose::{choose, remembered_camera};
use jayos_video::control::{self, Bound};
use jayos_video::effect::{Pipeline, Settings};
use jayos_video::journal;
use jayos_video::mask::Mask;
use jayos_video::pixel::{self, Frame};
use jayos_video::segment::{self, Worker};
use jayos_video::support::{cli::Args, emit, store};
use jayos_video::v4l2::abi::{self, fourcc_name, PixFormat};
use jayos_video::v4l2::capture::{readable, Capture, FRAME_TIMEOUT};
use jayos_video::v4l2::output::Output;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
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

/// How long a camera may send nothing before it counts as lost. Two of the
/// waits `turn` makes, so one slow frame in a dark room is not it.
const STALLED_AFTER: Duration = Duration::from_secs(2 * FRAME_TIMEOUT.as_secs());

/// The longest wait before opening a camera again that opens and then sends
/// nothing. Each open turns its light on and costs the USB bus a stream.
const STALL_WAIT_AT_MOST: Duration = Duration::from_secs(60);

/// How often the status document is rewritten.
///
/// Once a second. The document exists so a settings page can show a frame rate
/// and a count; rewriting it per frame would be thirty file renames a second
/// for a number nobody reads that fast.
const STATUS_EVERY: Duration = Duration::from_secs(1);

const DEV_DIR: &str = "/dev";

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

impl Status {
    /// Before there is a camera to start over. `camera` is the one that would
    /// not open, where there is one. Named, a page that shows a preview knows
    /// this is waiting for the same camera, and lets go of it.
    fn waiting(settings: &Settings, camera: Option<&Path>, why: &str) -> Status {
        Status {
            running: true,
            streaming: false,
            camera: camera.map(|path| path.display().to_string()),
            output: None,
            format: None,
            width: None,
            height: None,
            fps: None,
            published_per_second: 0,
            published: 0,
            dropped: 0,
            error: Some(why.to_owned()),
            segmentation: segment::Report::absent(),
            settings: settings.clone(),
        }
    }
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
        return Err(format!("{key} is not a setting. Try one of: {}", known.join(", ")));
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

/// Whether a camera opened again can stand in for the one the daemon started
/// with: readable, and at the size the virtual camera was agreed at with its
/// consumers, which every frame written to it has to be.
///
/// A camera that came back at another size, another device at its node or
/// the same one choosing differently, went unchecked: its frames were decoded
/// at the new size and dropped at the output one by one, and a camera that
/// came back at 65535 a side was sized from without a look.
fn fits(format: &PixFormat, width: u32, height: u32) -> Result<(), String> {
    readable(format)?;
    if (format.width, format.height) != (width, height) {
        return Err(format!(
            "came back at {}x{}, and the virtual camera was agreed at {width}x{height}",
            format.width, format.height
        ));
    }
    Ok(())
}

/// Whether a camera that has given no good frame for `silent` is one to close
/// and open again. By the time and not by the number of empty reads: a frame
/// the driver marks as bad, and an EAGAIN, are empty reads that come at once.
fn stalled(silent: Duration) -> bool {
    silent >= STALLED_AFTER
}

/// How long to leave a camera before opening it again, the `stalls`th time
/// running that it was open and sent nothing: twice as long each time.
fn stall_wait(stalls: u32) -> Duration {
    REOPEN_AFTER.saturating_mul(1 << stalls.saturating_sub(1).min(10)).min(STALL_WAIT_AT_MOST)
}

fn err_json(message: impl std::fmt::Display) -> String {
    serde_json::json!({ "error": message.to_string() }).to_string()
}

/// Answer one client line, over the settings it may change. `status` is the
/// whole document, which only its caller can make.
fn answer(line: &str, settings: &mut Settings, status: impl FnOnce() -> Status) -> String {
    let mut parts = line.split_whitespace();
    match parts.next().unwrap_or("") {
        "status" => serde_json::to_string(&status()).unwrap_or_else(err_json),
        "get" => serde_json::to_string(settings).unwrap_or_else(err_json),
        "set" => {
            let (Some(key), Some(value)) = (parts.next(), parts.next()) else {
                return err_json("usage: set KEY VALUE");
            };
            match apply_set(settings, key, value) {
                Ok(next) => {
                    *settings = next;
                    if let Err(e) = save_settings(settings) {
                        // Applied but not remembered. Worth saying: the
                        // slider will move and the setting will be gone
                        // after a restart, and silence would make that a
                        // mystery.
                        return err_json(format!("set, but not saved: {e}"));
                    }
                    serde_json::to_string(settings).unwrap_or_else(err_json)
                }
                Err(e) => err_json(e),
            }
        }
        "reset" => {
            *settings = Settings::default();
            if let Err(e) = save_settings(settings) {
                return err_json(format!("reset, but not saved: {e}"));
            }
            serde_json::to_string(settings).unwrap_or_else(err_json)
        }
        "" => err_json("no command"),
        other => err_json(format!("{other} is not a command. Try status, get, set or reset")),
    }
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
    /// When the camera last gave a good frame, or was opened.
    last_frame: Instant,
    /// How many times running it was open and sent nothing. Not zero until a
    /// frame comes, however often it has been opened since.
    stalls: u32,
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
            Ok(true) => {
                self.last_frame = Instant::now();
                self.stalls = 0;
            }
            Ok(false) => {
                if stalled(self.last_frame.elapsed()) {
                    self.stalls = self.stalls.saturating_add(1);
                    let why = format!("{} stopped sending frames", self.camera_node.display());
                    // Once for a camera that goes on doing it, and not each
                    // time it is opened again.
                    if self.stalls == 1 {
                        journal::say(format_args!(
                            "jayos-videod: {why}, so it is opened again until it sends one"
                        ));
                    }
                    self.lose_camera(why, stall_wait(self.stalls));
                }
                return false;
            }
            Err(e) => {
                self.lose_camera(format!("{}: {e}", self.camera_node.display()), REOPEN_AFTER);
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

    /// Close the camera, say why, and try it again after `wait`.
    fn lose_camera(&mut self, why: String, wait: Duration) {
        self.error = Some(why);
        self.capture = None;
        self.next_reopen = Instant::now() + wait;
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
            Ok(c) => match fits(c.format(), self.width, self.height) {
                Ok(()) => {
                    self.fps = c.rate();
                    self.capture = Some(c);
                    self.last_frame = Instant::now();
                    // One that stalled opened as well as this the last time:
                    // a frame is what clears its error, in `write_encoded`.
                    if self.stalls == 0 {
                        self.error = None;
                    }
                }
                // Closed again, and black published until a camera that fits
                // comes back: the error says why.
                Err(why) => self.error = Some(format!("{} {why}", self.camera_node.display())),
            },
            Err(e) => self.error = Some(format!("{}: {e}", self.camera_node.display())),
        }
    }

    /// Answer one client line.
    fn dispatch(&mut self, line: &str) -> String {
        let mut settings = self.settings.clone();
        let reply = answer(line, &mut settings, || self.status(0));
        self.settings = settings;
        reply
    }

    fn status(&self, per_second: u32) -> Status {
        let fmt = self.capture.as_ref().map(|c| *c.format());
        Status {
            running: true,
            streaming: self.capture.is_some() && self.stalls == 0,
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

/// Why the daemon could not start.
enum Blocked {
    /// The camera is missing or will not open: plugged in, or let go of by
    /// another program, it starts. Which one, where there was one to try.
    Camera(Option<PathBuf>, String),
    /// Anything else, which waiting does not mend.
    Other(String),
}

impl Blocked {
    fn why(self) -> String {
        match self {
            Blocked::Camera(_, why) | Blocked::Other(why) => why,
        }
    }
}

impl From<String> for Blocked {
    fn from(why: String) -> Self {
        Blocked::Other(why)
    }
}

fn plan(args: &Args) -> Result<Plan, Blocked> {
    let want_camera = args.value_or_next("camera").map(|s| s.to_owned()).or_else(remembered_camera);
    let want_output = args.value_or_next("output").map(|s| s.to_owned());
    let choice = choose(Path::new(DEV_DIR), want_camera.as_deref(), want_output.as_deref());

    let output = choice.output.ok_or_else(|| {
        "no v4l2loopback device to publish on. Is the module loaded? \
         `sudo modprobe v4l2loopback exclusive_caps=1 card_label=\"Arch Virtual Camera\"`"
            .to_string()
    })?;

    let (width, height) = match args.value_or_next("size") {
        Some(text) => {
            let (w, h) = text
                .split_once(['x', 'X'])
                .ok_or_else(|| format!("{text} is not a size. Write it as 1280x720"))?;
            let w: u32 = w.trim().parse().map_err(|_| format!("{text} is not a size"))?;
            let h: u32 = h.trim().parse().map_err(|_| format!("{text} is not a size"))?;
            if !w.is_multiple_of(2) {
                return Err(format!("{w} is an odd width, which 4:2:2 cannot carry").into());
            }
            (w, h)
        }
        None => (DEFAULT_WIDTH, DEFAULT_HEIGHT),
    };
    // The camera last, since it is the one thing worth waiting for.
    let camera = choice.camera.ok_or(Blocked::Camera(None, choice.why))?;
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

fn start(plan: &Plan) -> Result<Daemon, Blocked> {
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
    let blocked = |why: String| {
        Blocked::Camera(Some(plan.camera.clone()), format!("{}{why}", plan.camera.display()))
    };
    let capture =
        Capture::open(&plan.camera, &want, plan.fps).map_err(|e| blocked(format!(": {e}")))?;
    let got = *capture.format();
    readable(&got).map_err(|why| blocked(format!(" {why}")))?;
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
        last_frame: Instant::now(),
        stalls: 0,
        output_failed: false,
        segmenter: None,
        segment_error: None,
        mask: None,
    })
}

/// The daemon, once there is a camera to start it over; or why there cannot be.
///
/// It ended here, as for anything else it could not start with, and the unit
/// gives up after five starts: a webcam plugged in, or let go of, a minute
/// after the login was never used until somebody started the unit by hand. The
/// settings are answered for meanwhile, so the page that asks is told what is
/// being waited for rather than left to time out.
fn wait_for_camera(args: &Args, rx: &Receiver<Command>) -> Result<Daemon, String> {
    let mut settings = load_settings();
    let mut said = String::new();
    loop {
        let (camera, why) = match plan(args).and_then(|plan| start(&plan)) {
            Ok(daemon) => return Ok(daemon),
            Err(Blocked::Other(why)) => return Err(why),
            Err(Blocked::Camera(camera, why)) => (camera, why),
        };
        if why != said {
            journal::say(format_args!("jayos-videod: waiting for the camera: {why}"));
            said.clone_from(&why);
        }
        write_status(&Status::waiting(&settings, camera.as_deref(), &why));
        let next = Instant::now() + REOPEN_AFTER;
        while let Some(left) = next.checked_duration_since(Instant::now()) {
            match rx.recv_timeout(left) {
                Ok(cmd) => {
                    let now = settings.clone();
                    let reply = answer(&cmd.line, &mut settings, || {
                        Status::waiting(&now, camera.as_deref(), &why)
                    });
                    let _ = cmd.reply.send(reply);
                }
                Err(RecvTimeoutError::Timeout) => break,
                // No socket thread: nothing will ask, and the camera may come.
                Err(RecvTimeoutError::Disconnected) => std::thread::sleep(left),
            }
        }
    }
}

fn run(args: &Args, once: bool) -> ExitCode {
    let bound = match Bound::take() {
        Ok(b) => b,
        Err(e) => return emit::failure(e),
    };
    if once {
        // The self-test: one frame all the way through, and say what happened.
        // Enough to prove the module is loaded, the camera opens, the format
        // was agreed and a consumer would see something. It waits for no
        // camera: what it is asked is whether there is one.
        let mut daemon = match plan(args).and_then(|plan| start(&plan)) {
            Ok(d) => d,
            Err(blocked) => return emit::failure(blocked.why()),
        };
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
    // the answer is a fact about state the video loop owns. A connection it
    // cannot take or serve is `control::serve`'s to ride out, so a process
    // short of descriptors keeps its video and answers again once it is not;
    // a thread it cannot have at all is a failure to start, said as one.
    let (tx, rx) = mpsc::channel::<Command>();
    let serving = control::serve_in_background(&bound.listener, move |line| {
        let (reply_tx, reply_rx) = mpsc::channel();
        if tx.send(Command { line: line.to_owned(), reply: reply_tx }).is_err() {
            return err_json("the daemon is stopping");
        }
        // Bounded: the video loop drains this once per frame, so an answer is
        // at most a frame away unless it has stopped.
        reply_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|_| err_json("the daemon did not answer in time"))
    });
    if let Err(why) = serving {
        return emit::failure(why);
    }

    let mut daemon = match wait_for_camera(args, &rx) {
        Ok(d) => d,
        Err(why) => return emit::failure(why),
    };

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
        Some("no v4l2loopback device to publish on. Is the module loaded?".into())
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

    fn format(pixelformat: u32, width: u32, height: u32) -> PixFormat {
        PixFormat { width, height, pixelformat, ..Default::default() }
    }

    #[test]
    fn a_camera_back_at_the_agreed_size_is_taken_again() {
        assert_eq!(fits(&format(abi::pix::YUYV, 1280, 720), 1280, 720), Ok(()));
        // Another uncompressed format is decoded as it comes; only the size
        // is the virtual camera's.
        assert_eq!(fits(&format(abi::pix::NV12, 1280, 720), 1280, 720), Ok(()));
    }

    #[test]
    fn a_camera_back_at_another_size_or_unreadable_is_not() {
        let why = fits(&format(abi::pix::YUYV, 640, 480), 1280, 720).unwrap_err();
        assert!(why.contains("640x480") && why.contains("1280x720"), "{why}");
        let why = fits(&format(abi::pix::YUYV, 65535, 65535), 1280, 720).unwrap_err();
        assert!(why.contains("a side"), "{why}");
        assert!(fits(&format(abi::pix::MJPG, 1280, 720), 1280, 720).is_err());
    }

    #[test]
    fn a_camera_is_lost_by_how_long_it_has_sent_nothing() {
        assert!(!stalled(Duration::ZERO));
        // One wait that came back empty is a dark room.
        assert!(!stalled(FRAME_TIMEOUT));
        assert!(!stalled(FRAME_TIMEOUT * 2 - Duration::from_millis(1)));
        assert!(stalled(FRAME_TIMEOUT * 2));
    }

    #[test]
    fn a_camera_that_goes_on_stalling_is_left_longer_each_time_up_to_a_minute() {
        let waits: Vec<u64> = (1..=7).map(|n| stall_wait(n).as_secs()).collect();
        assert_eq!(waits, [2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(stall_wait(u32::MAX), STALL_WAIT_AT_MOST);
    }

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
}
