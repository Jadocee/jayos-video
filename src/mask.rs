//! Segmentation masks: where the person is, and what to do with the rest.
//!
//! NOTHING IN THIS FILE KNOWS WHAT A NEURAL NETWORK IS, which is deliberate.
//! A mask is a plane of confidences and everything worth testing about
//! background replacement -- the upsampling, the feathering, the compositing,
//! the behaviour when no mask has arrived yet -- is arithmetic over that plane.
//! It is all exercised on a build machine with no model, no camera and no
//! `tract` compiled in. `segment.rs` is the part that produces a mask, is a
//! hundred lines, and is the only part behind a feature flag.
//!
//! THE MASK IS SMALL AND THE FRAME IS NOT.
//!
//! The model this was measured against takes a 256x144 input and returns a
//! 256x144 mask, against a 1280x720 frame -- one mask sample per five pixels
//! each way. So the mask is upsampled, and how it is upsampled is most of what
//! the result looks like:
//!
//!   * BILINEAR, not nearest. Nearest gives every output pixel the confidence
//!     of the nearest mask sample, so the person's outline becomes a staircase
//!     of five-pixel blocks. It is the single most recognisable "cheap virtual
//!     background" artefact there is.
//!   * FEATHERED, after upsampling. Even bilinear leaves the transition about
//!     as wide as one mask sample, and a hard-ish edge between a sharp
//!     foreground and a blurred background reads as a cut-out. A small blur of
//!     the MASK -- not of the picture -- widens the transition into something
//!     that looks like depth of field.
//!
//! WHY THE MASK IS SMOOTHED ACROSS TIME AS WELL
//!
//! A segmentation model run on consecutive frames does not return consecutive
//! masks. The edge moves a sample or two between frames even when nothing in
//! the room does, and against a blurred background that shows up as a shimmer
//! along the shoulders -- the most complained-about artefact of every
//! background-blur implementation there is. Averaging each new mask into the
//! last one costs one pass and removes it.
//!
//! It also means a mask that arrives late is not a problem. The video loop runs
//! at thirty frames a second and the model produces masks at whatever rate it
//! manages; the loop uses the newest one it has, and because they are averaged
//! anyway, reusing one for two or three frames is invisible.

use crate::pixel::{clamp8, Frame, NEUTRAL};

/// A plane of confidences: 0 is certainly background, 255 certainly foreground.
///
/// Bytes rather than floats. The model answers in floats and they are quantised
/// on the way in, which costs nothing visible -- a mask is a blend weight, and
/// 256 levels of blend is more than the eight bits of picture underneath it can
/// show.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Mask {
    pub width: usize,
    pub height: usize,
    pub data: Vec<u8>,
}

impl Mask {
    pub fn new(width: usize, height: usize) -> Mask {
        Mask { width, height, data: vec![0; width * height] }
    }

    /// A mask that says "all foreground", which is what "no background effect"
    /// means and what a pipeline falls back to when no model has answered yet.
    pub fn opaque(width: usize, height: usize) -> Mask {
        Mask { width, height, data: vec![255; width * height] }
    }

    pub fn is_consistent(&self) -> bool {
        self.data.len() == self.width * self.height
    }

    fn reshape(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.data.clear();
        self.data.resize(width * height, 0);
    }
}

/// Bilinear upsample of `src` into `dst` at the destination's own size.
///
/// The same 16.16 fixed point the frame resampler uses, and the same edge rule:
/// sample coordinates are clamped rather than wrapped, so the outermost row and
/// column extend outward instead of folding around.
pub fn upscale(src: &Mask, width: usize, height: usize, dst: &mut Mask) {
    dst.reshape(width, height);
    if src.width == 0 || src.height == 0 || width == 0 || height == 0 {
        return;
    }
    if src.width == width && src.height == height {
        dst.data.copy_from_slice(&src.data);
        return;
    }
    // The step maps the destination's span onto the source's. Computed from
    // width-1 rather than width so that the last output pixel lands exactly on
    // the last input sample instead of half a step past it -- which is the
    // difference between an edge that reaches the border and one that stops a
    // pixel short of it.
    let sx_step = if width > 1 {
        (((src.width - 1) as i64) << 16) / (width as i64 - 1)
    } else {
        0
    };
    let sy_step = if height > 1 {
        (((src.height - 1) as i64) << 16) / (height as i64 - 1)
    } else {
        0
    };
    for row in 0..height {
        let sy = sy_step * row as i64;
        let iy = ((sy >> 16) as usize).min(src.height - 1);
        let iy1 = (iy + 1).min(src.height - 1);
        let fy = (sy & 0xffff) as i32;
        for x in 0..width {
            let sx = sx_step * x as i64;
            let ix = ((sx >> 16) as usize).min(src.width - 1);
            let ix1 = (ix + 1).min(src.width - 1);
            let fx = (sx & 0xffff) as i32;
            let a = src.data[iy * src.width + ix] as i32;
            let b = src.data[iy * src.width + ix1] as i32;
            let c = src.data[iy1 * src.width + ix] as i32;
            let d = src.data[iy1 * src.width + ix1] as i32;
            let top = a + (((b - a) * fx) >> 16);
            let bot = c + (((d - c) * fx) >> 16);
            dst.data[row * width + x] = clamp8(top + (((bot - top) * fy) >> 16));
        }
    }
}

/// Average `next` into `held`, in place, weighted `alpha` out of 255 toward the
/// new one.
///
/// The temporal smoothing the module header argues for. `alpha` at 255 is "use
/// the new mask outright" and at 0 is "never update"; something around a third
/// removes the shoulder shimmer without making the mask visibly lag a person
/// who moves.
///
/// Sizes that disagree are not blended -- the new one replaces the old. That
/// happens when the frame size changes under a running pipeline, and blending
/// across it would be indexing one buffer with another's geometry.
pub fn blend_in(held: &mut Mask, next: &Mask, alpha: u16) {
    if held.width != next.width || held.height != next.height {
        held.width = next.width;
        held.height = next.height;
        held.data.clear();
        held.data.extend_from_slice(&next.data);
        return;
    }
    let a = alpha.min(255) as u32;
    let inv = 255 - a;
    for (h, n) in held.data.iter_mut().zip(next.data.iter()) {
        *h = (((*h as u32) * inv + (*n as u32) * a + 127) / 255) as u8;
    }
}

/// Soften the mask's edge, in place.
///
/// A blur of the MASK, which is not the same thing as a blur of the picture:
/// it widens the band over which foreground fades into background, so the join
/// looks like depth of field rather than like a cut-out.
///
/// The radius is in the mask's OWN samples and scales with its height, so this
/// is applied before upsampling -- where it costs a pass over 37,000 samples
/// rather than 921,600. `Pipeline::background` has the measurement.
pub fn feather(mask: &mut Mask, strength: i32, scratch: &mut Vec<u8>) {
    let r = (strength.clamp(0, 100) as usize * mask.height / 500)
        .max(if strength > 0 { 1 } else { 0 });
    if r == 0 {
        return;
    }
    crate::effect::box_blur_plane(&mut mask.data, mask.width, mask.height, r, scratch);
}

/// Blend `background` into `frame` where the mask says background.
///
/// `frame` is the foreground and is written in place: where the mask is 255 it
/// is left alone, where it is 0 it becomes `background`, and in between the two
/// are mixed.
///
/// THE CHROMA PLANES TAKE THE MASK AT HALF WIDTH, and averaging the two samples
/// that share a chroma column is not fussiness -- taking just the left one
/// shifts the colour edge half a pixel left of the luma edge, which on a
/// blurred background shows as a coloured fringe down one side of the person.
///
/// Sizes that do not match are a no-op rather than a panic: the mask arrives
/// from another thread and the frame's size can change under it.
pub fn composite(frame: &mut Frame, background: &Frame, mask: &Mask) {
    if !frame.is_consistent()
        || frame.width != background.width
        || frame.height != background.height
        || mask.width != frame.width
        || mask.height != frame.height
        || !mask.is_consistent()
    {
        return;
    }
    for (i, (f, b)) in frame.y.iter_mut().zip(background.y.iter()).enumerate() {
        let m = mask.data[i] as u32;
        *f = (((*f as u32) * m + (*b as u32) * (255 - m) + 127) / 255) as u8;
    }
    let cw = frame.chroma_width();
    for row in 0..frame.height {
        for x in 0..cw {
            // The two mask samples that share this chroma column, averaged.
            // Taking just the left one shifts the colour edge half a pixel off
            // the luma edge, which on a blurred background shows as a coloured
            // fringe down one side of the person.
            let m = (mask.data[row * frame.width + x * 2] as u32
                + mask.data[row * frame.width + x * 2 + 1] as u32)
                .div_ceil(2);
            let i = row * cw + x;
            frame.u[i] =
                (((frame.u[i] as u32) * m + (background.u[i] as u32) * (255 - m) + 127) / 255) as u8;
            frame.v[i] =
                (((frame.v[i] as u32) * m + (background.v[i] as u32) * (255 - m) + 127) / 255) as u8;
        }
    }
}

/// Fill a frame with one colour, for a solid background.
pub fn fill(frame: &mut Frame, rgb: [u8; 3]) {
    let (y, u, v) = crate::pixel::rgb_to_ycbcr(rgb[0], rgb[1], rgb[2]);
    frame.y.fill(y);
    frame.u.fill(u);
    frame.v.fill(v);
}

/// Parse `#rrggbb` or `rrggbb`.
///
/// Returns `None` rather than a default on anything else, so a typo in
/// settings.json is reported by the caller instead of silently becoming black.
pub fn parse_colour(text: &str) -> Option<[u8; 3]> {
    let hex = text.trim().trim_start_matches('#');
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
    Some([byte(0)?, byte(2)?, byte(4)?])
}

/// A neutral mid-grey, for a background nobody chose a colour for.
///
/// Grey rather than black or green: black reads as a broken camera and green
/// reads as an unkeyed chroma screen, and both are things somebody would report
/// as a bug.
pub const DEFAULT_BACKGROUND: [u8; 3] = [0x30, 0x30, 0x34];

/// What the neutral chroma value is, re-exported so callers checking a filled
/// frame do not have to reach into `pixel`.
pub const NEUTRAL_CHROMA: u8 = NEUTRAL;
