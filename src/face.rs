//! Finding a face, and whether it is turned towards the screen.
//!
//! THE SEGMENTATION MODEL CANNOT ANSWER THIS, which is why there is a second
//! one. `segment.rs` says which pixels are a person; it cannot tell a face from
//! the back of a head, so a keep-awake built on it would hold the screen on
//! for somebody asleep in the chair or turned away reading a book. What is
//! wanted is narrower -- *a face, facing this way* -- and a face detector that
//! also places the eyes, the nose and the mouth answers it.
//!
//! YUNET, the detector `howdy-next` already uses to find a face before it
//! matches one (JayOS's docs/features/FACE-UNLOCK.md, *It does not need
//! python-dlib*). The file read here is opencv_zoo's
//! `face_detection_yunet_2023mar.onnx`, 232,589 bytes, MIT-licensed;
//! docs/VIDEO.md, *The face model*, has where it comes from and its sha256.
//! Like the segmentation model it is not in the repository: the recipes
//! download it at a pinned commit and check it against that sha256
//! (contract/sources.txt), and the package installs it with its licence.
//!
//! WHETHER TRACT LOADS IT AT ALL was the question this whole feature waited
//! on (JayOS's docs/development/plans/25-webcam-attention-keep-awake.md), because the segmentation
//! model did not load as published -- `onnx.rs` exists for that. RUN in
//! the build container, `jayos-video probe-model` over the
//! published file with tract 0.21.17: it reads, optimises and runs as
//! published, with no rewrite. Its input is a fixed `1x3x640x640` and its
//! twelve outputs are the four heads below at three strides. So
//! [`Detector::load`] reads the file straight, and refuses one whose outputs
//! are not those twelve, since the decode below is written for exactly that
//! layout. (The dynamic export beside it, `face_detection_yunet_2026may.onnx`,
//! reads and optimises too, with symbolic height and width; it was not run,
//! and is not what this reads.)
//!
//! WHAT IT COSTS, measured on the same container -- the Xeon at
//! 2.10GHz `segment.rs`'s numbers come from -- with no camera: the frames were
//! still photographs replayed through `pipe.rs`'s file source.
//!
//! * one inference on zeros: 124 ms, the mean of five after one, one thread
//! * one frame through a look, letterbox and decode included: about 150 ms
//! * a whole look that answers on its first frame, the process's start and the
//!   model's load included: 0.17-0.25 s over five runs, 33.5 MB at its peak
//!
//! Six times the segmentation model, and it does not matter: a look is a
//! handful of frames once per idle period, not a video loop. So none of it
//! needs the threading `segment.rs` has; the caller runs the model inline and
//! stops at the first frame that answers.
//!
//! WHAT IS DECODED HERE AND WHY BY HAND. The model's outputs are raw per-cell
//! scores and offsets, not faces: OpenCV's `FaceDetectorYN` turns them into
//! boxes and landmarks in C++ (modules/objdetect/src/face_detect.cpp,
//! `postProcess`). That arithmetic is twenty lines and is copied below, and it
//! is compiled and tested whether or not the inference engine is, against
//! tensors made up in the tests rather than a model nobody here can ship.

use crate::pixel::Frame;
use std::path::PathBuf;

/// Where the model is, beside the segmentation model (`models.rs`).
pub fn model_path() -> PathBuf {
    crate::models::find(MODEL_FILE)
}

/// The model's file name, in the package's directory and the state directory.
pub const MODEL_FILE: &str = "face-detection-yunet.onnx";

/// The sha256 of the published file this module was written against.
///
/// Not checked at load -- the output layout is, which is what the decode
/// depends on -- but named so a doctor or a person can tell the file they
/// have from the one that was measured.
pub const MODEL_SHA256: &str = "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4";

/// The model's input is square and fixed: the 2023mar export declares
/// `1x3x640x640`, and a reshape inside it is built for that size.
pub const MODEL_SIDE: usize = 640;

/// The three output strides, in the order the model names them.
pub const STRIDES: [usize; 3] = [8, 16, 32];

/// The four heads, as the model names them with a stride after: `cls_8`,
/// `obj_8`, `bbox_8`, `kps_8`, and so on.
pub const HEADS: [&str; 4] = ["cls", "obj", "bbox", "kps"];

/// A detection below this is not a face. OpenCV's own demo uses 0.9, and the
/// cost of a false face here is a screen that stays on, so it is kept.
pub const SCORE_THRESHOLD: f32 = 0.9;

/// Overlap above which two boxes are one face. OpenCV's demo's 0.3.
pub const NMS_IOU: f32 = 0.3;

/// A point in frame pixels.
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

/// One face, in the pixels of the frame it was found in.
///
/// The five landmarks are in OpenCV's order: right eye, left eye, nose tip,
/// right corner of the mouth, left corner of the mouth -- the person's right
/// and left. Nothing below depends on which eye is which, only on there being
/// two.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Face {
    pub score: f32,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub landmarks: [Point; 5],
}

impl Face {
    fn area(&self) -> f32 {
        self.w.max(0.0) * self.h.max(0.0)
    }

    fn iou(&self, other: &Face) -> f32 {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w).min(other.x + other.w);
        let y1 = (self.y + self.h).min(other.y + other.h);
        let inter = (x1 - x0).max(0.0) * (y1 - y0).max(0.0);
        let union = self.area() + other.area() - inter;
        if union <= 0.0 {
            0.0
        } else {
            inter / union
        }
    }

    /// The same face in a frame `1/scale` the size.
    fn unscaled(&self, scale: f32) -> Face {
        let s = if scale > 0.0 { 1.0 / scale } else { 1.0 };
        let mut lm = self.landmarks;
        for p in lm.iter_mut() {
            p.x *= s;
            p.y *= s;
        }
        Face {
            score: self.score,
            x: self.x * s,
            y: self.y * s,
            w: self.w * s,
            h: self.h * s,
            landmarks: lm,
        }
    }
}

/// Fit a frame into the model's square, as BGR in 0..255, NCHW.
///
/// LETTERBOXED, NOT STRETCHED. A 16:9 frame squashed into a square turns every
/// face into a narrower one, and the landmark test below reads the distance
/// between the eyes against the width of the face. So the frame is scaled to
/// fit, placed at the top left -- where the decode's coordinates begin -- and
/// the rest is left black, which the model reads as nothing.
///
/// BGR AND UNSCALED because that is what the model was trained on: OpenCV's
/// detector hands it `blobFromImage` of an 8-bit BGR picture with no mean and
/// no scale, and a 0..1 input reads to it as a black frame.
///
/// Box-averaged for the reason `segment::downscale_rgb` gives: a 1280-wide
/// frame into 640 keeps one pixel in four, and point sampling aliases.
///
/// Returns the scale, model pixels per frame pixel.
pub fn letterbox_bgr(frame: &Frame, out: &mut Vec<f32>) -> f32 {
    let side = MODEL_SIDE;
    out.clear();
    out.resize(3 * side * side, 0.0);
    if frame.width == 0 || frame.height == 0 {
        return 0.0;
    }
    let scale = (side as f32 / frame.width as f32).min(side as f32 / frame.height as f32);
    let mw = ((frame.width as f32 * scale).round() as usize).clamp(1, side);
    let mh = ((frame.height as f32 * scale).round() as usize).clamp(1, side);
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
            let i = my * side + mx;
            out[i] = b as f32;
            out[side * side + i] = g as f32;
            out[2 * side * side + i] = r as f32;
        }
    }
    scale
}

/// One stride's four heads, as flat slices.
pub struct Head<'a> {
    pub stride: usize,
    /// `(side/stride)^2` class scores.
    pub cls: &'a [f32],
    /// As many objectness scores.
    pub obj: &'a [f32],
    /// Four per cell: the centre's offset in cells, then log width and height.
    pub bbox: &'a [f32],
    /// Ten per cell: five landmarks, each an offset in cells.
    pub kps: &'a [f32],
}

/// The model's outputs, as faces in model pixels -- before overlap removal.
///
/// The arithmetic is `FaceDetectorYN::postProcess`'s: a cell's score is the
/// geometric mean of its class and objectness scores, each clamped to 0..1;
/// the box centre is the cell plus the offset, times the stride; the size is
/// `exp` of the log size, times the stride; and each landmark is the cell plus
/// its offset, times the stride.
///
/// THE LENGTHS ARE CHECKED, not trusted. A model whose outputs are another
/// size -- another export, another input size -- would otherwise be read past
/// the end of a slice or, worse, decoded into faces that are not there.
pub fn decode(heads: &[Head<'_>], side: usize, threshold: f32) -> Result<Vec<Face>, String> {
    let mut faces = Vec::new();
    for h in heads {
        if h.stride == 0 || !side.is_multiple_of(h.stride) {
            return Err(format!("stride {} does not divide {side}", h.stride));
        }
        let cols = side / h.stride;
        let cells = cols * cols;
        let lengths = [
            (h.cls.len(), 1, "cls"),
            (h.obj.len(), 1, "obj"),
            (h.bbox.len(), 4, "bbox"),
            (h.kps.len(), 10, "kps"),
        ];
        for (got, per, name) in lengths {
            if got != cells * per {
                return Err(format!(
                    "{name}_{} holds {got} values where {cells} cells need {}",
                    h.stride,
                    cells * per
                ));
            }
        }
        let s = h.stride as f32;
        for idx in 0..cells {
            let score = (h.cls[idx].clamp(0.0, 1.0) * h.obj[idx].clamp(0.0, 1.0)).sqrt();
            if score.is_nan() || score < threshold {
                continue;
            }
            let (r, c) = ((idx / cols) as f32, (idx % cols) as f32);
            let b = &h.bbox[idx * 4..idx * 4 + 4];
            let cx = (c + b[0]) * s;
            let cy = (r + b[1]) * s;
            let w = b[2].exp() * s;
            let hgt = b[3].exp() * s;
            let k = &h.kps[idx * 10..idx * 10 + 10];
            let mut landmarks = [Point::default(); 5];
            for (n, p) in landmarks.iter_mut().enumerate() {
                p.x = (k[2 * n] + c) * s;
                p.y = (k[2 * n + 1] + r) * s;
            }
            faces.push(Face { score, x: cx - w / 2.0, y: cy - hgt / 2.0, w, h: hgt, landmarks });
        }
    }
    Ok(faces)
}

/// Overlapping boxes reduced to the best of each, best first.
pub fn nms(mut faces: Vec<Face>, iou: f32) -> Vec<Face> {
    faces.sort_by(|a, b| b.score.partial_cmp(&a.score).unwrap_or(std::cmp::Ordering::Equal));
    let mut kept: Vec<Face> = Vec::new();
    for f in faces {
        if kept.iter().all(|k| k.iou(&f) <= iou) {
            kept.push(f);
        }
    }
    kept
}

/// The faces the model's outputs describe, in the pixels of a frame that was
/// letterboxed at `scale`.
pub fn faces(heads: &[Head<'_>], scale: f32) -> Result<Vec<Face>, String> {
    let found = decode(heads, MODEL_SIDE, SCORE_THRESHOLD)?;
    Ok(nms(found, NMS_IOU).iter().map(|f| f.unscaled(scale)).collect())
}

// ── turned towards the screen ────────────────────────────────────────────────

/// How far either way the nose may sit from the middle of the eyes, as a
/// fraction of the distance between them, and still count as facing.
///
/// 0.5 is the middle; a head turned to profile carries the nose past the far
/// eye. Read off the stills it was set against (docs/VIDEO.md, *The face
/// model*, has them): of 66 faces in ten group photographs, 56 read
/// 0.32-0.68 and ten 0.23-0.29, 0.72-0.84 or -0.03. Looked at by eye in the
/// five photographs that hold all ten, every one of the ten is a head turned
/// a quarter or more, eight of them with the eyes still on the camera, and
/// the 36 faces counted beside them are within about twenty degrees -- one
/// with its eyes on a telephone. So a head turned that far reads as away,
/// eyes or not, and that is the side this errs on: a face missed dims the
/// screen, which is what happens with the switch off; a face wrongly counted
/// keeps a machine awake. A camera has not been through it.
pub const ACROSS_TOLERANCE: f32 = 0.2;

/// The distance between the eyes, as a fraction of the box's width, below
/// which the face is turned too far for the nose to be read at all. The 66
/// faces above measured 0.33-0.55, the turned ones as well as the rest, so
/// this never decided one of them: YuNet at its 0.9 threshold found no face
/// in profile in them to try it on. It is here for the one it finds, whose
/// eyes collapse together.
pub const MIN_EYE_SPREAD: f32 = 0.25;

/// What the landmarks say about which way a face is turned.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize)]
pub struct Facing {
    /// Where the nose sits along the line between the eyes: 0 at one eye, 1 at
    /// the other, 0.5 between them. Roll-free -- a head tilted sideways moves
    /// the line with it.
    pub across: f32,
    /// The distance between the eyes over the width of the box.
    pub spread: f32,
    pub facing: bool,
}

/// Whether a face is turned towards the camera.
///
/// THE NOSE BETWEEN THE EYES. Turning the head moves the nose tip towards the
/// far eye faster than it moves the eyes, so its position along the eye line
/// is a yaw estimate that needs no 3D model and no calibration -- the
/// cheapest test five landmarks can give, and the one the plan named. It says
/// nothing about where the eyes themselves are looking: somebody facing the
/// screen with their eyes on a book below it counts as facing. That is the
/// weaker half of "attention", and nothing short of a gaze model answers it.
pub fn facing(face: &Face) -> Facing {
    let [e1, e2, nose, _, _] = face.landmarks;
    let (vx, vy) = (e2.x - e1.x, e2.y - e1.y);
    let d2 = vx * vx + vy * vy;
    let spread = if face.w > 0.0 { d2.sqrt() / face.w } else { 0.0 };
    if d2 <= f32::EPSILON || !spread.is_finite() {
        return Facing { across: f32::NAN, spread: 0.0, facing: false };
    }
    let across = ((nose.x - e1.x) * vx + (nose.y - e1.y) * vy) / d2;
    let facing =
        across.is_finite() && (across - 0.5).abs() <= ACROSS_TOLERANCE && spread >= MIN_EYE_SPREAD;
    Facing { across, spread, facing }
}

// ── what can be said without the engine ──────────────────────────────────────

/// Whether a look can work on this machine, and what is missing when it
/// cannot -- the face detector's half of `segment::Report`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Report {
    pub built_in: bool,
    pub model_present: bool,
    pub model_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl Report {
    pub fn now() -> Report {
        let path = model_path();
        let present = path.exists();
        let error = if !cfg!(feature = "segmentation") {
            Some("this jayos-video was built without --features segmentation".into())
        } else if !present {
            Some(format!("no face model at {}", path.display()))
        } else {
            None
        };
        Report {
            built_in: cfg!(feature = "segmentation"),
            model_present: present,
            model_path: path.display().to_string(),
            error,
        }
    }
}

// ── the model itself ─────────────────────────────────────────────────────────

#[cfg(feature = "segmentation")]
mod backend {
    use super::*;
    use std::path::Path;
    use tract_onnx::prelude::*;

    // tract 0.23's into_runnable gives the plan behind an Arc, whose `run`
    // takes it so; 0.21's gave the plan itself.
    type Model = Arc<TypedRunnableModel>;

    /// A loaded detector, and the order its outputs come back in.
    pub struct Detector {
        model: Model,
        /// For each stride in [`STRIDES`] and head in [`HEADS`], the index of
        /// that output in what `run` returns.
        slots: [[usize; 4]; 3],
        input: Vec<f32>,
    }

    /// The output's name: the ONNX value name tract keeps as the outlet's
    /// label, or the producing node's name where it kept none.
    fn output_names(model: &TypedModel) -> TractResult<Vec<String>> {
        let mut names = Vec::new();
        for o in model.output_outlets()? {
            let name = model
                .outlet_label(*o)
                .map(str::to_owned)
                .unwrap_or_else(|| model.node(o.node).name.clone());
            names.push(name);
        }
        Ok(names)
    }

    impl Detector {
        /// Load the model at `path`, and check it is the one this decodes.
        pub fn load(path: &Path) -> Result<Detector, String> {
            let at = |e: TractError| format!("{}: {e}", path.display());
            let model = tract_onnx::onnx()
                .model_for_path(path)
                .map_err(at)?
                .with_input_fact(0, f32::fact([1, 3, MODEL_SIDE, MODEL_SIDE]).into())
                .map_err(at)?
                .into_optimized()
                .map_err(at)?;
            let names = output_names(&model).map_err(at)?;
            let mut slots = [[0usize; 4]; 3];
            for (si, stride) in STRIDES.iter().enumerate() {
                for (hi, head) in HEADS.iter().enumerate() {
                    let want = format!("{head}_{stride}");
                    slots[si][hi] = names.iter().position(|n| *n == want).ok_or_else(|| {
                        format!(
                            "{} has no output {want}, so it is not the YuNet export this \
                             reads (its outputs: {})",
                            path.display(),
                            names.join(", ")
                        )
                    })?;
                }
            }
            let model = model.into_runnable().map_err(at)?;
            Ok(Detector { model, slots, input: Vec::new() })
        }

        /// The faces in one frame, in its own pixels.
        pub fn detect(&mut self, frame: &Frame) -> Result<Vec<Face>, String> {
            let scale = letterbox_bgr(frame, &mut self.input);
            let tensor: Tensor = tract_ndarray::Array4::from_shape_vec(
                (1, 3, MODEL_SIDE, MODEL_SIDE),
                std::mem::take(&mut self.input),
            )
            .map_err(|e| e.to_string())?
            .into();
            let out = self.model.run(tvec!(tensor.into())).map_err(|e| e.to_string())?;
            let mut flat: Vec<Vec<f32>> = Vec::with_capacity(out.len());
            for t in out.iter() {
                let view = t.to_plain_array_view::<f32>().map_err(|e| e.to_string())?;
                flat.push(view.iter().copied().collect());
            }
            let get = |i: usize| flat.get(i).map(Vec::as_slice).unwrap_or(&[]);
            let heads: Vec<Head<'_>> = STRIDES
                .iter()
                .enumerate()
                .map(|(si, &stride)| Head {
                    stride,
                    cls: get(self.slots[si][0]),
                    obj: get(self.slots[si][1]),
                    bbox: get(self.slots[si][2]),
                    kps: get(self.slots[si][3]),
                })
                .collect();
            faces(&heads, scale)
        }
    }

    /// One input or output of a model, as tract understood it.
    #[derive(Debug, Clone, serde::Serialize)]
    pub struct Port {
        pub name: String,
        pub fact: String,
    }

    /// What `probe-model` found.
    #[derive(Debug, Clone, serde::Serialize)]
    pub struct Probe {
        pub path: String,
        pub bytes: u64,
        /// The stage reached: "read", "optimised", "runnable", "ran".
        pub reached: String,
        pub inputs: Vec<Port>,
        pub outputs: Vec<Port>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub ms_per_run: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pub error: Option<String>,
    }

    /// Whether tract can load, optimise and run a model, as published.
    ///
    /// The plan's one question in a command: no rewrite is applied, no input
    /// size is assumed, and the stage it fails at is named -- the segmentation
    /// model failed in analysis, at node #116, and that is the kind of answer
    /// this exists to give before anyone writes code around a model. The run
    /// is on zeros, which is enough to say the graph executes, and is timed
    /// over five runs after one warm-up.
    pub fn probe(path: &Path) -> Probe {
        let mut p = Probe {
            path: path.display().to_string(),
            bytes: std::fs::metadata(path).map(|m| m.len()).unwrap_or(0),
            reached: String::new(),
            inputs: Vec::new(),
            outputs: Vec::new(),
            ms_per_run: None,
            error: None,
        };
        let model = match tract_onnx::onnx().model_for_path(path) {
            Ok(m) => m,
            Err(e) => {
                p.error = Some(format!("{e:?}"));
                return p;
            }
        };
        p.reached = "read".into();
        let typed = match model.into_optimized() {
            Ok(m) => m,
            Err(e) => {
                p.error = Some(format!("{e:?}"));
                return p;
            }
        };
        p.reached = "optimised".into();
        let ports = |outlets: &[OutletId]| -> Vec<Port> {
            outlets
                .iter()
                .map(|o| Port {
                    name: typed
                        .outlet_label(*o)
                        .map(str::to_owned)
                        .unwrap_or_else(|| typed.node(o.node).name.clone()),
                    fact: typed.outlet_fact(*o).map(|f| format!("{f:?}")).unwrap_or_default(),
                })
                .collect()
        };
        p.inputs = ports(typed.input_outlets().unwrap_or(&[]));
        p.outputs = ports(typed.output_outlets().unwrap_or(&[]));
        let shape: Option<Vec<usize>> =
            typed.input_fact(0).ok().and_then(|f| f.shape.as_concrete().map(<[usize]>::to_vec));
        let plan = match typed.into_runnable() {
            Ok(m) => m,
            Err(e) => {
                p.error = Some(format!("{e:?}"));
                return p;
            }
        };
        p.reached = "runnable".into();
        let Some(shape) = shape else {
            p.error = Some("the input's shape is not concrete, so it was not run".into());
            return p;
        };
        let input = match Tensor::zero::<f32>(&shape) {
            Ok(t) => t,
            Err(e) => {
                p.error = Some(format!("{e:?}"));
                return p;
            }
        };
        if let Err(e) = plan.run(tvec!(input.clone().into())) {
            p.error = Some(format!("{e:?}"));
            return p;
        }
        let start = std::time::Instant::now();
        for _ in 0..5 {
            if let Err(e) = plan.run(tvec!(input.clone().into())) {
                p.error = Some(format!("{e:?}"));
                return p;
            }
        }
        p.ms_per_run = Some(start.elapsed().as_secs_f64() * 1000.0 / 5.0);
        p.reached = "ran".into();
        p
    }
}

#[cfg(feature = "segmentation")]
pub use backend::{probe, Detector, Port, Probe};

/// The stand-in when the feature is off, for the reason `segment::Worker`'s
/// gives: one type that refuses, rather than a `cfg` at every call site.
#[cfg(not(feature = "segmentation"))]
pub struct Detector;

#[cfg(not(feature = "segmentation"))]
impl Detector {
    pub fn load(_path: &std::path::Path) -> Result<Detector, String> {
        Err("this jayos-video was built without --features segmentation".into())
    }
    pub fn detect(&mut self, _frame: &Frame) -> Result<Vec<Face>, String> {
        Err("this jayos-video was built without --features segmentation".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Heads for a 64-pixel square, all zero but where `hits` says.
    ///
    /// The real model is 640 square; the decode does not care, and a small
    /// side keeps the made-up tensors small enough to reason about.
    struct Made {
        cls: Vec<Vec<f32>>,
        obj: Vec<Vec<f32>>,
        bbox: Vec<Vec<f32>>,
        kps: Vec<Vec<f32>>,
    }

    const SIDE: usize = 64;

    fn made() -> Made {
        let mut m = Made { cls: vec![], obj: vec![], bbox: vec![], kps: vec![] };
        for s in STRIDES {
            let cells = (SIDE / s) * (SIDE / s);
            m.cls.push(vec![0.0; cells]);
            m.obj.push(vec![0.0; cells]);
            m.bbox.push(vec![0.0; cells * 4]);
            m.kps.push(vec![0.0; cells * 10]);
        }
        m
    }

    fn heads(m: &Made) -> Vec<Head<'_>> {
        STRIDES
            .iter()
            .enumerate()
            .map(|(i, &stride)| Head {
                stride,
                cls: &m.cls[i],
                obj: &m.obj[i],
                bbox: &m.bbox[i],
                kps: &m.kps[i],
            })
            .collect()
    }

    /// Put a detection at stride index `si`, cell (r, c).
    fn hit(m: &mut Made, si: usize, r: usize, c: usize, cls: f32, obj: f32) {
        let cols = SIDE / STRIDES[si];
        let idx = r * cols + c;
        m.cls[si][idx] = cls;
        m.obj[si][idx] = obj;
        // A box one stride square, centred on the cell's corner plus half.
        m.bbox[si][idx * 4] = 0.5;
        m.bbox[si][idx * 4 + 1] = 0.5;
        m.bbox[si][idx * 4 + 2] = 0.0; // exp(0) = 1 stride
        m.bbox[si][idx * 4 + 3] = 0.0;
        for n in 0..5 {
            m.kps[si][idx * 10 + 2 * n] = 0.1 * n as f32;
            m.kps[si][idx * 10 + 2 * n + 1] = 0.2;
        }
    }

    #[test]
    fn a_cell_becomes_a_box_where_opencv_puts_it() {
        let mut m = made();
        // stride 8, row 2, column 3: centre (3.5*8, 2.5*8) = (28, 20), 8 wide.
        hit(&mut m, 0, 2, 3, 1.0, 1.0);
        let got = decode(&heads(&m), SIDE, 0.5).unwrap();
        assert_eq!(got.len(), 1);
        let f = &got[0];
        assert!((f.score - 1.0).abs() < 1e-6);
        assert!((f.x - 24.0).abs() < 1e-4 && (f.y - 16.0).abs() < 1e-4, "{f:?}");
        assert!((f.w - 8.0).abs() < 1e-4 && (f.h - 8.0).abs() < 1e-4, "{f:?}");
        // Landmark n is (c + 0.1n, r + 0.2) * 8.
        assert!((f.landmarks[2].x - (3.0 + 0.2) * 8.0).abs() < 1e-4);
        assert!((f.landmarks[2].y - (2.0 + 0.2) * 8.0).abs() < 1e-4);
    }

    #[test]
    fn the_score_is_the_geometric_mean_and_is_clamped() {
        let mut m = made();
        // sqrt(0.81 * 1.0) = 0.9, at the threshold; 1.5 is clamped to 1.
        hit(&mut m, 1, 0, 0, 0.81, 1.5);
        let got = decode(&heads(&m), SIDE, 0.9).unwrap();
        assert_eq!(got.len(), 1, "0.9 is not below a 0.9 threshold");
        assert!((got[0].score - 0.9).abs() < 1e-5);
        // Below it, nothing.
        let mut m = made();
        hit(&mut m, 1, 0, 0, 0.8, 1.0);
        assert!(decode(&heads(&m), SIDE, 0.9).unwrap().is_empty());
        // A negative score clamps to 0 rather than going NaN through sqrt.
        let mut m = made();
        hit(&mut m, 1, 0, 0, -1.0, 1.0);
        assert!(decode(&heads(&m), SIDE, 0.0).unwrap().iter().all(|f| f.score == 0.0));
    }

    #[test]
    fn outputs_of_the_wrong_size_are_refused_rather_than_read() {
        let mut m = made();
        m.kps[2].pop();
        let err = decode(&heads(&m), SIDE, 0.5).unwrap_err();
        assert!(err.contains("kps_32"), "{err}");
        let m = made();
        assert!(decode(&heads(&m), 60, 0.5).is_err(), "32 does not divide 60");
    }

    #[test]
    fn overlapping_boxes_keep_only_the_best() {
        let mut m = made();
        hit(&mut m, 0, 2, 3, 0.95, 1.0);
        hit(&mut m, 0, 2, 3, 0.95, 1.0); // the same cell is one box
                                         // The same place at stride 16 overlaps it heavily: (1.5*16, 1.5*16)
                                         // is 16 wide centred on (24, 24), against 8 wide centred on (28, 20).
        hit(&mut m, 1, 1, 1, 1.0, 1.0);
        // Far away, at stride 32, row 1 column 1: kept.
        hit(&mut m, 2, 1, 1, 0.92, 1.0);
        let got = nms(decode(&heads(&m), SIDE, 0.5).unwrap(), 0.1);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].score >= got[1].score, "best first");
        assert!((got[0].score - 1.0).abs() < 1e-6, "the stride-16 box is the best");
    }

    #[test]
    fn faces_come_back_in_frame_pixels() {
        let mut m = made();
        hit(&mut m, 0, 2, 3, 1.0, 1.0);
        let found = decode(&heads(&m), SIDE, 0.5).unwrap();
        // A frame letterboxed at half scale: model pixels are doubled.
        let back = found[0].unscaled(0.5);
        assert!((back.x - 48.0).abs() < 1e-4 && (back.w - 16.0).abs() < 1e-4);
        assert!((back.landmarks[0].y - found[0].landmarks[0].y * 2.0).abs() < 1e-4);
    }

    fn face_with(eyes: [(f32, f32); 2], nose: (f32, f32), w: f32) -> Face {
        let p = |(x, y): (f32, f32)| Point { x, y };
        Face {
            score: 1.0,
            x: 0.0,
            y: 0.0,
            w,
            h: w,
            landmarks: [p(eyes[0]), p(eyes[1]), p(nose), p((0.0, 0.0)), p((0.0, 0.0))],
        }
    }

    #[test]
    fn a_nose_between_the_eyes_is_facing() {
        let f = facing(&face_with([(30.0, 40.0), (70.0, 40.0)], (50.0, 60.0), 100.0));
        assert!((f.across - 0.5).abs() < 1e-6);
        assert!((f.spread - 0.4).abs() < 1e-6);
        assert!(f.facing);
    }

    #[test]
    fn a_nose_past_the_tolerance_is_turned_away() {
        // 0.5 + 0.25: past ACROSS_TOLERANCE either way.
        let f = facing(&face_with([(30.0, 40.0), (70.0, 40.0)], (60.0, 60.0), 100.0));
        assert!((f.across - 0.75).abs() < 1e-6);
        assert!(!f.facing);
        let f = facing(&face_with([(30.0, 40.0), (70.0, 40.0)], (40.0, 60.0), 100.0));
        assert!(!f.facing);
        // Just inside is facing.
        let f = facing(&face_with([(30.0, 40.0), (70.0, 40.0)], (57.0, 60.0), 100.0));
        assert!(f.facing, "{f:?}");
    }

    #[test]
    fn a_tilted_head_is_read_along_its_own_eye_line() {
        // The same face as the first, rolled forty-five degrees: the nose is
        // still midway along the eye line, though not midway in x.
        let f = facing(&face_with([(30.0, 30.0), (60.0, 60.0)], (55.0, 35.0), 100.0));
        assert!((f.across - 0.5).abs() < 1e-5, "{f:?}");
        assert!(f.facing);
    }

    #[test]
    fn eyes_too_close_together_are_not_read_as_facing() {
        let f = facing(&face_with([(45.0, 40.0), (55.0, 40.0)], (50.0, 60.0), 100.0));
        assert!((f.across - 0.5).abs() < 1e-6);
        assert!(!f.facing, "spread 0.1 is a profile, whatever the nose says");
        // Both eyes on one point: nothing to measure along.
        let f = facing(&face_with([(50.0, 40.0), (50.0, 40.0)], (50.0, 60.0), 100.0));
        assert!(!f.facing);
    }

    #[test]
    fn a_letterboxed_frame_keeps_its_shape_and_its_colour_order() {
        // 1280x720 of pure red: the top 360 rows of the square are red, in
        // BGR order, and the rest is black.
        let mut frame = Frame::blank(1280, 720);
        let (y, u, v) = crate::pixel::rgb_to_ycbcr(255, 0, 0);
        frame.y.iter_mut().for_each(|p| *p = y);
        frame.u.iter_mut().for_each(|p| *p = u);
        frame.v.iter_mut().for_each(|p| *p = v);
        let mut out = Vec::new();
        let scale = letterbox_bgr(&frame, &mut out);
        assert!((scale - 0.5).abs() < 1e-6);
        let side = MODEL_SIDE;
        let at = |plane: usize, row: usize, col: usize| out[plane * side * side + row * side + col];
        assert!(
            at(2, 0, 0) > 200.0 && at(0, 0, 0) < 60.0,
            "red is the third plane: {}",
            at(2, 0, 0)
        );
        assert!(at(2, 359, 639) > 200.0, "the last row of the picture");
        assert_eq!(at(2, 360, 0), 0.0, "below the picture is black");
        assert_eq!(at(1, 639, 639), 0.0);
        assert!(out.iter().all(|v| (0.0..=255.0).contains(v)), "unscaled 0..255");
    }

    #[test]
    fn white_is_255_in_every_plane_not_one() {
        // The model reads 0..255; a plane scaled to 0..1 reads to it as black,
        // and a range check alone cannot tell, since 1.0 is inside 0..255.
        let mut frame = Frame::blank(640, 480);
        let (y, u, v) = crate::pixel::rgb_to_ycbcr(255, 255, 255);
        frame.y.iter_mut().for_each(|p| *p = y);
        frame.u.iter_mut().for_each(|p| *p = u);
        frame.v.iter_mut().for_each(|p| *p = v);
        let mut out = Vec::new();
        assert!((letterbox_bgr(&frame, &mut out) - 1.0).abs() < 1e-6, "640 wide is 640 across");
        let side = MODEL_SIDE;
        for plane in 0..3 {
            let px = out[plane * side * side + 100 * side + 100];
            assert!(px > 240.0, "plane {plane} of white is {px}");
        }
    }

    #[test]
    fn an_empty_frame_letterboxes_to_black() {
        let mut out = vec![1.0; 4];
        assert_eq!(letterbox_bgr(&Frame::blank(0, 0), &mut out), 0.0);
        assert_eq!(out.len(), 3 * MODEL_SIDE * MODEL_SIDE);
        assert!(out.iter().all(|v| *v == 0.0));
    }
}
