//! Finding the person: the segmentation model, and the thread it runs on.
//!
//! THE ONLY PART OF THIS CRATE THAT NEEDS A NEURAL NETWORK, and it is behind a
//! feature flag, on by default, for a reason worth stating in numbers:
//! `tract-onnx` is most of what this crate compiles, and most of the time and
//! size of a release build (docs/VIDEO.md, *What segmentation costs a build*,
//! has the measurement). The package builds it once per release, so it is on
//! there (Cargo.toml says why); `--no-default-features` is the quick build
//! for working on everything else, which is all `effect.rs` does.
//!
//! So the daemon says plainly when it was built without it, and `mask.rs` --
//! which is everything about what a mask is FOR -- is compiled and tested
//! either way.
//!
//! WHAT WAS MEASURED, because the architecture follows from it
//!
//! MediaPipe Selfie Segmentation, on an Intel Xeon at 2.10GHz -- a slow shared
//! VM, so these are pessimistic:
//!
//! * square model, 256x256 input: 39.9 ms median
//! * landscape model, 256x144 input: 19.3 ms median
//! * threads used: ONE -- `cpu/wall = 1.00`, one thread in the process
//!
//! Nineteen milliseconds against a 33 ms frame budget would be most of it. But
//! tract is single-threaded and so is the video loop, so the model does not
//! have to be paid for out of that budget at all: it runs on its own thread and
//! overlaps. Three of four cores are idle during inference either way.
//!
//! End to end at 720p on the same machine, measured through `jayos-video pipe
//! --segment`, which runs the model INLINE and is therefore the serial total:
//!
//! * background colour: ~27 ms, of which ~20 is the model
//! * background blur: ~34-41 ms, of which ~20 is the model and ~12 the blur
//! * neither: ~2.2 ms
//!
//! So the work left on the video thread once the model is asynchronous is
//! around 7 ms for a colour background and 17 for a blurred one, against 33.
//! It fits, on the slowest machine available to test on.
//!
//! Hence [`Segmenter::spawn`]: a thread that takes frames and returns masks,
//! and a video loop that uses the newest mask it has. The masks are averaged
//! across time anyway (see `mask::blend_in`), so one that is a frame or two old
//! is invisible -- and that is what makes an asynchronous design correct here
//! rather than merely convenient.
//!
//! THE LANDSCAPE MODEL, not the square one. It is 16:9, which is what a webcam
//! produces, so the picture is not squashed on the way in; and it is half the
//! pixels, which is where the 39.9 against 19.3 comes from.

use crate::mask::Mask;
use crate::pixel::Frame;
use std::path::{Path, PathBuf};

/// Where the model is: the package's copy, or one in the state directory
/// (`models.rs` says which wins, and why).
///
/// Not in the repository. It is 462 KB of Apache-2.0 weights, which the
/// recipes download from the publisher at a pinned commit and check against
/// its sha256 (contract/sources.txt), rather than a copy kept here that
/// would have to be licensed, attributed and kept in step.
pub fn model_path() -> PathBuf {
    crate::models::find(MODEL_FILE)
}

/// The model's file name, in the package's directory and the state directory.
pub const MODEL_FILE: &str = "selfie-segmentation.onnx";

/// The sha256 of the published file this module was measured against:
/// `onnx/model.onnx` of onnx-community/mediapipe_selfie_segmentation_landscape
/// at commit 2497d5bec26c626c7b3c4edc6e1fefc21b64f6c3, 462,338 bytes.
///
/// Not checked at load, as the face model's is not; contract/sources.txt pins
/// the same hash for the recipes, and tests/shell/test-packaging.sh holds the
/// two to each other.
pub const MODEL_SHA256: &str = "7a0adcfdb1715d3b0ff0f61486d8a181c33f4a208343a5abfccbc6540e872d24";

/// What the model expects. Both are properties of the published file rather
/// than choices, and neither model accepts any other size.
pub const MODEL_WIDTH: usize = 256;
pub const MODEL_HEIGHT: usize = 144;

/// Reduce a frame's luma to the model's input size, as RGB in 0..1.
///
/// BOX AVERAGING, not point sampling. Going from 1280x720 to 256x144 throws
/// away twenty-four pixels in twenty-five, and taking one of them means a
/// mask that flickers as fine detail aliases in and out between frames --
/// which the temporal smoothing then has to fight. Averaging the block costs a
/// single pass over the frame and gives a stable input.
///
/// The chroma planes are read too: the model was trained on colour, and a
/// grey-only input measurably worsens the mask around skin against a warm
/// background.
pub fn downscale_rgb(frame: &Frame, out: &mut Vec<f32>) {
    let (mw, mh) = (MODEL_WIDTH, MODEL_HEIGHT);
    out.clear();
    out.resize(3 * mw * mh, 0.0);
    if frame.width == 0 || frame.height == 0 {
        return;
    }
    let cw = frame.chroma_width();
    for my in 0..mh {
        let y0 = my * frame.height / mh;
        let y1 = (((my + 1) * frame.height) / mh).max(y0 + 1).min(frame.height);
        for mx in 0..mw {
            let x0 = mx * frame.width / mw;
            let x1 = (((mx + 1) * frame.width) / mw).max(x0 + 1).min(frame.width);
            let (mut sy, mut su, mut sv, mut n) = (0u32, 0u32, 0u32, 0u32);
            for row in y0..y1 {
                for x in x0..x1 {
                    sy += frame.y[row * frame.width + x] as u32;
                    let c = row * cw + (x / 2);
                    su += frame.u[c] as u32;
                    sv += frame.v[c] as u32;
                    n += 1;
                }
            }
            let n = n.max(1);
            let (r, g, b) =
                crate::pixel::ycbcr_to_rgb((sy / n) as u8, (su / n) as u8, (sv / n) as u8);
            // NCHW: three planes, not interleaved triples.
            let i = my * mw + mx;
            out[i] = r as f32 / 255.0;
            out[mw * mh + i] = g as f32 / 255.0;
            out[2 * mw * mh + i] = b as f32 / 255.0;
        }
    }
}

/// Turn the model's output into a [`Mask`].
///
/// The model answers with confidences in 0..1 and occasionally a hair outside,
/// so the conversion clamps rather than trusting the range -- a value of 1.0001
/// scaled by 255 and cast would wrap to 0, which is a black speck in the middle
/// of a person.
pub fn quantise(values: &[f32], width: usize, height: usize) -> Mask {
    let mut m = Mask::new(width, height);
    for (dst, v) in m.data.iter_mut().zip(values.iter()) {
        *dst = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    }
    m
}

/// What the daemon can say about segmentation without one being built in.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    /// Whether this binary was built with `--features segmentation`.
    pub built_in: bool,
    /// Whether the model file is where it is looked for.
    pub model_present: bool,
    pub model_path: String,
    /// Whether a segmenter is running now.
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Report {
    pub fn absent() -> Report {
        let path = model_path();
        Report {
            built_in: cfg!(feature = "segmentation"),
            model_present: path.exists(),
            model_path: path.display().to_string(),
            running: false,
            error: if cfg!(feature = "segmentation") {
                None
            } else {
                Some("this jayos-videod was built without --features segmentation".into())
            },
        }
    }
}

// ── the model itself ─────────────────────────────────────────────────────────

#[cfg(feature = "segmentation")]
mod backend {
    use super::*;
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
    use tract_onnx::prelude::*;

    // tract 0.23's into_runnable gives the plan behind an Arc, whose `run`
    // takes it so; 0.21's gave the plan itself.
    type Model = Arc<TypedRunnableModel>;

    /// A loaded model.
    pub struct Segmenter {
        model: Model,
        input: Vec<f32>,
    }

    impl Segmenter {
        /// Load and optimise the model at `path`.
        ///
        /// THE FILE IS REWRITTEN IN MEMORY FIRST. The published export declares
        /// a symbolic batch dimension and 145 stale `value_info` entries, and
        /// tract refuses to unify the symbol with 1. `onnx::pin_batch` fixes
        /// that without touching the file on disk, so what somebody downloads
        /// stays byte for byte what was published. Its module header has the
        /// error message and the three things that do not work.
        pub fn load(path: &Path) -> Result<Segmenter, String> {
            let raw = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let (fixed, counts) = crate::onnx::pin_batch(&raw, 1)
                .map_err(|e| format!("{} is not a model this can read: {e}", path.display()))?;
            log_pinned(&counts);

            let model = tract_onnx::onnx()
                .model_for_read(&mut std::io::Cursor::new(&fixed))
                .map_err(|e| format!("{}: {e}", path.display()))?
                .with_input_fact(0, f32::fact([1, 3, MODEL_HEIGHT, MODEL_WIDTH]).into())
                .map_err(|e| format!("{}: {e}", path.display()))?
                .into_optimized()
                .map_err(|e| format!("{}: {e}", path.display()))?
                .into_runnable()
                .map_err(|e| format!("{}: {e}", path.display()))?;
            Ok(Segmenter { model, input: Vec::new() })
        }

        /// One inference. Around 19 ms on the machine this was measured on.
        pub fn mask(&mut self, frame: &Frame) -> Result<Mask, String> {
            downscale_rgb(frame, &mut self.input);
            let tensor: Tensor = tract_ndarray::Array4::from_shape_vec(
                (1, 3, MODEL_HEIGHT, MODEL_WIDTH),
                self.input.clone(),
            )
            .map_err(|e| e.to_string())?
            .into();
            let out = self.model.run(tvec!(tensor.into())).map_err(|e| e.to_string())?;
            let view = out[0].to_plain_array_view::<f32>().map_err(|e| e.to_string())?;
            let values: Vec<f32> = view.iter().copied().collect();
            Ok(quantise(&values, MODEL_WIDTH, MODEL_HEIGHT))
        }
    }

    /// Said on the segmentation thread, which the daemon starts each time
    /// the background is turned on, so through `journal`, which cannot panic
    /// whatever stderr answers: `eprintln!` here was an abort of the daemon
    /// over a stderr that refused the line.
    fn log_pinned(counts: &crate::onnx::Pinned) {
        if counts.dims > 0 || counts.value_info > 0 {
            crate::journal::say(format_args!(
                "jayos-videod: pinned {} symbolic dimension(s) and dropped {} value_info \
                 entries to load the model",
                counts.dims, counts.value_info
            ));
        }
    }

    /// A segmenter running on its own thread.
    ///
    /// ONE FRAME IN FLIGHT, NEVER A QUEUE. The video loop offers a frame; if
    /// the thread is busy, the offer is dropped. Queueing would mean the model
    /// falling steadily further behind the camera and eventually returning
    /// masks for a picture from several seconds ago -- a queue of stale work is
    /// worse than no work.
    pub struct Worker {
        to_model: Sender<Frame>,
        from_model: Receiver<Result<Mask, String>>,
        busy: bool,
    }

    impl Worker {
        /// Start the thread. THE MODEL IS LOADED ON IT, not here.
        ///
        /// The obvious spelling -- load, then spawn a thread around the loaded
        /// model -- puts the load on the CALLER, and the caller is the video
        /// loop. Measured on this machine: `spawn` blocked for 71-81 ms, so a
        /// 4 ms frame became an 80 ms one, about two and a half frame periods
        /// at thirty a second. And `tend_segmenter` drops the worker whenever
        /// the background is switched off, so it was re-paid on every off-to-on
        /// toggle rather than once per daemon -- a visible hitch in a live call
        /// each time somebody changed their mind.
        ///
        /// Which made this file's own header false: it says the model runs on
        /// its own thread and overlaps, and the single most expensive thing in
        /// it did not.
        ///
        /// A load failure comes back over the mask channel, which is already
        /// `Result<Mask, String>` and already reported. The cost is that a bad
        /// model path is discovered one frame later rather than immediately,
        /// which nobody can see.
        pub fn spawn(path: &Path) -> Result<Worker, String> {
            let (to_model, frames) = mpsc::channel::<Frame>();
            let (masks, from_model) = mpsc::channel::<Result<Mask, String>>();
            let path = path.to_path_buf();
            std::thread::Builder::new()
                .name("qs-video-segment".into())
                .spawn(move || {
                    let mut segmenter = match Segmenter::load(&path) {
                        Ok(s) => s,
                        Err(e) => {
                            let _ = masks.send(Err(e));
                            return;
                        }
                    };
                    // Ends when the video loop drops its end of the channel,
                    // which is what happens when the daemon stops.
                    while let Ok(frame) = frames.recv() {
                        let answer = segmenter.mask(&frame);
                        if masks.send(answer).is_err() {
                            return;
                        }
                    }
                })
                .map_err(|e| format!("could not start the segmentation thread: {e}"))?;
            Ok(Worker { to_model, from_model, busy: false })
        }

        /// Hand the thread a frame, if it is not already working on one.
        pub fn offer(&mut self, frame: &Frame) {
            if self.busy {
                return;
            }
            // A clone per inference, not per frame: at 19 ms the thread takes
            // roughly every other frame at 30fps, and 1.4 MB memcpy against a
            // 19 ms model is not where the time goes.
            if self.to_model.send(frame.clone()).is_ok() {
                self.busy = true;
            }
        }

        /// The newest mask, if one has arrived since last asked.
        pub fn collect(&mut self) -> Option<Result<Mask, String>> {
            match self.from_model.try_recv() {
                Ok(m) => {
                    self.busy = false;
                    Some(m)
                }
                Err(TryRecvError::Empty) => None,
                Err(TryRecvError::Disconnected) => {
                    self.busy = false;
                    Some(Err("the segmentation thread stopped".into()))
                }
            }
        }
    }
}

#[cfg(feature = "segmentation")]
pub use backend::{Segmenter, Worker};

/// The stand-in when the feature is off.
///
/// A type that exists and refuses, rather than a `cfg` at every call site: the
/// daemon's loop reads the same either way, and the one place that knows the
/// difference is `Worker::spawn` returning an error that says so.
#[cfg(not(feature = "segmentation"))]
pub struct Worker;

#[cfg(not(feature = "segmentation"))]
impl Worker {
    pub fn spawn(_path: &Path) -> Result<Worker, String> {
        Err("this jayos-videod was built without --features segmentation".into())
    }
    pub fn offer(&mut self, _frame: &Frame) {}
    pub fn collect(&mut self) -> Option<Result<Mask, String>> {
        None
    }
}
