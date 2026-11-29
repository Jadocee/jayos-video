//! Pixel formats, and the one representation everything in the middle uses.
//!
//! THE PIPELINE WORKS IN PLANAR Y'CbCr 4:2:2, AND THAT IS THE LOAD-BEARING
//! DECISION IN THIS CRATE.
//!
//! The obvious choice is RGB: it is what image code is written in, and every
//! effect is expressible in it. It is also wrong here, twice over.
//!
//! First, because of what the effects actually are. The list this crate
//! implements is brightness, contrast, gamma, saturation, tint, blur,
//! pixelate, mirror, flip, crop. In Y'CbCr:
//!
//!   * brightness, contrast and gamma touch the Y plane and nothing else --
//!     one third of the bytes, and no risk of shifting hue, which is exactly
//!     what happens when you scale R, G and B by the same factor and clip one
//!     of them.
//!   * SATURATION IS A SCALE OF Cb AND Cr AROUND 128. That is the definition of
//!     the colour-difference planes. In RGB the same effect is a matrix
//!     multiply per pixel with a luma weight vector.
//!   * tint is an offset on Cb and Cr, for the same reason.
//!   * blur, pixelate, mirror, flip and crop are per-plane and do not care.
//!
//! So the format that supposedly needs converting to for colour work is the
//! one in which the colour work is a multiply and an add on half the data.
//!
//! Second, because of where the frames come from and go. A webcam emits
//! Y'CbCr; a `v4l2loopback` device is happy to take it. Converting to RGB and
//! back would be two full passes per frame, both lossy in the corners of the
//! gamut, purely to arrive back where it started.
//!
//! WHY 4:2:2 AND NOT 4:2:0
//!
//! Because YUYV -- what essentially every webcam offers uncompressed -- IS
//! 4:2:2, and unpacking it to planar 4:2:2 loses nothing at all. Choosing 4:2:0
//! internally would throw away half the vertical chroma resolution on the way
//! in and interpolate it back on the way out, for no gain: the saving is memory
//! bandwidth on a buffer that is already small enough not to matter.
//!
//! Cameras that emit 4:2:0 (NV12, YU12) are upsampled on the way in, which
//! invents nothing -- it duplicates rows -- and is exactly what the display
//! pipeline would have done later anyway.
//!
//! EVEN WIDTHS ONLY, AND ODD HEIGHTS ARE FINE
//!
//! 4:2:2 shares one chroma sample between two horizontally adjacent pixels, so
//! an odd width has a last column with half a sample. Every camera mode in
//! existence is even-width, and the alternative -- a padded chroma column that
//! every effect has to know not to read -- is a class of off-by-one bug in
//! exchange for supporting nothing. Odd widths are refused at the boundary.
//!
//! HEIGHT IS A DIFFERENT MATTER, and getting it wrong here was a crash. The
//! internal format subsamples horizontally only, so an odd height costs it
//! nothing -- but the 4:2:0 formats on the way in and out subsample vertically
//! too, and V4L2 defines their chroma planes as CEIL(h/2) rows rather than
//! h/2. Written with a truncating divide, `frame_size` reported 461,760 bytes
//! for 640x481 YU12 where the truth is 462,080, and the decode then indexed
//! 320 bytes past the end of the buffer. With `panic = "abort"` in release that
//! is a daemon crash, on a number that comes from a driver.
//!
//! So every 4:2:0 plane below is `div_ceil(2)` rows, and the odd-height cases
//! are tested for every format rather than assumed away.

use crate::v4l2::abi::{fourcc_name, pix};

/// A frame in planar Y'CbCr 4:2:2: full-resolution luma, half-width chroma.
///
/// Three separate `Vec`s rather than one buffer with offsets. The planes are
/// written by different loops with different bounds, and separate vectors let
/// the borrow checker see that a loop over `y` cannot touch `u` -- which is
/// what makes the effect code readable without `unsafe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: usize,
    pub height: usize,
    /// `width * height`.
    pub y: Vec<u8>,
    /// `(width / 2) * height`.
    pub u: Vec<u8>,
    /// `(width / 2) * height`.
    pub v: Vec<u8>,
}

/// Neutral chroma: the value that means "no colour difference".
pub const NEUTRAL: u8 = 128;

/// An empty frame: no pixels, consistent, and cheap to make.
///
/// For a pipeline's scratch space before it has seen its first frame and knows
/// what size to be.
impl Default for Frame {
    fn default() -> Frame {
        Frame::blank(0, 0)
    }
}

impl Frame {
    /// A mid-grey frame of the given size.
    pub fn blank(width: usize, height: usize) -> Frame {
        let cw = width / 2;
        Frame {
            width,
            height,
            y: vec![0; width * height],
            u: vec![NEUTRAL; cw * height],
            v: vec![NEUTRAL; cw * height],
        }
    }

    /// The chroma planes' width.
    pub fn chroma_width(&self) -> usize {
        self.width / 2
    }

    /// Whether the planes are the sizes the dimensions imply.
    ///
    /// Checked at the seams -- after a decode, before an encode -- rather than
    /// trusted, because every effect indexes these planes with arithmetic
    /// derived from `width` and `height`.
    pub fn is_consistent(&self) -> bool {
        self.width.is_multiple_of(2)
            && self.y.len() == self.width * self.height
            && self.u.len() == self.chroma_width() * self.height
            && self.v.len() == self.u.len()
    }

    /// Resize in place to `width` x `height`, discarding the contents.
    ///
    /// For reusing one frame across a stream: the allocation survives, so a
    /// pipeline running at thirty frames a second allocates on the first frame
    /// and never again.
    pub fn reshape(&mut self, width: usize, height: usize) {
        self.width = width;
        self.height = height;
        self.y.clear();
        self.y.resize(width * height, 0);
        let c = (width / 2) * height;
        self.u.clear();
        self.u.resize(c, NEUTRAL);
        self.v.clear();
        self.v.resize(c, NEUTRAL);
    }
}

/// What went wrong turning bytes into a frame, or a frame into bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PixelError {
    /// A format this crate does not decode. Carries the fourcc's four
    /// characters, because "0x47504a4d" in an error message helps nobody.
    Unsupported(String),
    /// The buffer is smaller than the format and dimensions require.
    Short { need: usize, got: usize },
    /// An odd width, which 4:2:2 cannot represent. See the module header.
    OddWidth(usize),
    /// A frame whose planes do not match its dimensions.
    Inconsistent,
}

impl std::fmt::Display for PixelError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PixelError::Unsupported(name) => {
                write!(f, "{name} is not a pixel format this can read")
            }
            PixelError::Short { need, got } => {
                write!(f, "the frame is {got} bytes and the format needs {need}")
            }
            PixelError::OddWidth(w) => write!(f, "{w} is an odd width, which 4:2:2 cannot carry"),
            PixelError::Inconsistent => write!(f, "the frame's planes do not match its size"),
        }
    }
}

impl std::error::Error for PixelError {}

/// How many bytes one frame of `fourcc` at this size occupies.
///
/// `None` for a compressed format, whose size is a property of the picture
/// rather than of the dimensions -- which is the whole reason `bytesused`
/// exists on a dequeued buffer.
pub fn frame_size(fourcc: u32, width: usize, height: usize) -> Option<usize> {
    let px = width * height;
    match fourcc {
        pix::YUYV | pix::UYVY => Some(px * 2),
        // NOT `px * 3 / 2`. The chroma planes are ceil(h/2) rows, so a
        // truncating divide under-reports every odd height -- see the module
        // header, where that arithmetic was a crash.
        pix::NV12 | pix::NV21 | pix::YU12 | pix::YV12 => {
            Some(px + 2 * (width / 2) * height.div_ceil(2))
        }
        pix::RGB24 | pix::BGR24 => Some(px * 3),
        pix::GREY => Some(px),
        _ => None,
    }
}

/// Whether this crate can turn `fourcc` into a [`Frame`].
pub fn can_decode(fourcc: u32) -> bool {
    matches!(
        fourcc,
        pix::YUYV
            | pix::UYVY
            | pix::NV12
            | pix::NV21
            | pix::YU12
            | pix::YV12
            | pix::GREY
            | pix::RGB24
            | pix::BGR24
    )
}

/// Whether this crate can turn a [`Frame`] back into `fourcc`.
pub fn can_encode(fourcc: u32) -> bool {
    matches!(fourcc, pix::YUYV | pix::UYVY | pix::YU12 | pix::NV12 | pix::RGB24 | pix::BGR24)
}

// ── decoding ─────────────────────────────────────────────────────────────────

/// Turn a camera's bytes into the pipeline's frame.
///
/// `out` is reshaped and overwritten, so one frame can be reused across a
/// whole stream.
pub fn decode(
    fourcc: u32,
    width: usize,
    height: usize,
    src: &[u8],
    out: &mut Frame,
) -> Result<(), PixelError> {
    if !width.is_multiple_of(2) {
        return Err(PixelError::OddWidth(width));
    }
    if let Some(need) = frame_size(fourcc, width, height) {
        if src.len() < need {
            return Err(PixelError::Short { need, got: src.len() });
        }
    }
    out.reshape(width, height);
    match fourcc {
        pix::YUYV => unpack_422(src, out, 0, 1, 3),
        pix::UYVY => unpack_422(src, out, 1, 0, 2),
        pix::NV12 => unpack_semi_planar(src, out, false),
        pix::NV21 => unpack_semi_planar(src, out, true),
        pix::YU12 => unpack_planar_420(src, out, false),
        pix::YV12 => unpack_planar_420(src, out, true),
        pix::GREY => {
            out.y.copy_from_slice(&src[..width * height]);
            // u and v are already NEUTRAL from `reshape`.
            Ok(())
        }
        pix::RGB24 => unpack_rgb(src, out, 0, 1, 2),
        pix::BGR24 => unpack_rgb(src, out, 2, 1, 0),
        other => Err(PixelError::Unsupported(fourcc_name(other))),
    }
}

/// Packed 4:2:2, parameterised by where the four components sit in each
/// four-byte group.
///
/// YUYV is `Y0 U Y1 V` -- luma at 0 and 2, U at 1, V at 3. UYVY is `U Y0 V Y1`.
/// One function with three offsets rather than two nearly-identical loops,
/// because the two nearly-identical loops is how UYVY comes to have the bug
/// YUYV had fixed.
fn unpack_422(
    src: &[u8],
    out: &mut Frame,
    y0: usize,
    u_at: usize,
    v_at: usize,
) -> Result<(), PixelError> {
    let cw = out.chroma_width();
    let y1 = y0 + 2;
    for row in 0..out.height {
        let s = row * out.width * 2;
        let yd = row * out.width;
        let cd = row * cw;
        for x in 0..cw {
            let g = s + x * 4;
            out.y[yd + x * 2] = src[g + y0];
            out.y[yd + x * 2 + 1] = src[g + y1];
            out.u[cd + x] = src[g + u_at];
            out.v[cd + x] = src[g + v_at];
        }
    }
    Ok(())
}

/// NV12 and NV21: a full luma plane, then one interleaved chroma plane at
/// half width AND half height.
///
/// The vertical upsample is a row duplication: chroma row `n` serves luma rows
/// `2n` and `2n+1`. Not interpolation, deliberately -- interpolating chroma
/// upward invents detail that was never sampled, and the only place anyone
/// would see the difference is a hard colour edge, where duplication is the
/// more honest artefact.
fn unpack_semi_planar(src: &[u8], out: &mut Frame, swapped: bool) -> Result<(), PixelError> {
    let (w, h) = (out.width, out.height);
    let cw = out.chroma_width();
    out.y.copy_from_slice(&src[..w * h]);
    let chroma = &src[w * h..];
    let (u_at, v_at) = if swapped { (1, 0) } else { (0, 1) };
    for row in 0..h {
        let src_row = (row / 2) * cw * 2;
        let cd = row * cw;
        for x in 0..cw {
            out.u[cd + x] = chroma[src_row + x * 2 + u_at];
            out.v[cd + x] = chroma[src_row + x * 2 + v_at];
        }
    }
    Ok(())
}

/// YU12 and YV12: three planes, chroma at half width and half height.
///
/// The two differ only by which of U and V comes first, which is one character
/// in the fourcc and a swapped picture if you get it wrong -- faces go blue.
fn unpack_planar_420(src: &[u8], out: &mut Frame, swapped: bool) -> Result<(), PixelError> {
    let (w, h) = (out.width, out.height);
    let cw = out.chroma_width();
    let plane = cw * h.div_ceil(2);
    out.y.copy_from_slice(&src[..w * h]);
    let first = &src[w * h..w * h + plane];
    let second = &src[w * h + plane..w * h + plane * 2];
    let (up, vp) = if swapped { (second, first) } else { (first, second) };
    for row in 0..h {
        let src_row = (row / 2) * cw;
        let cd = row * cw;
        out.u[cd..cd + cw].copy_from_slice(&up[src_row..src_row + cw]);
        out.v[cd..cd + cw].copy_from_slice(&vp[src_row..src_row + cw]);
    }
    Ok(())
}

/// RGB24 and BGR24, through the BT.601 full-range matrix.
///
/// Full-range rather than studio-range because a camera that hands over RGB has
/// already left the Y'CbCr world, and what it means by 0 is black. See
/// [`rgb_to_ycbcr`] for the coefficients and why these ones.
///
/// The two chroma samples of a 4:2:2 pair are AVERAGED from the two source
/// pixels rather than taken from the first. Taking the first is a sample-drop
/// that shows up as colour fringing on vertical edges; averaging is one add and
/// a shift.
fn unpack_rgb(src: &[u8], out: &mut Frame, r: usize, g: usize, b: usize) -> Result<(), PixelError> {
    let cw = out.chroma_width();
    for row in 0..out.height {
        let s = row * out.width * 3;
        let yd = row * out.width;
        let cd = row * cw;
        for x in 0..cw {
            let p0 = s + x * 6;
            let p1 = p0 + 3;
            let (y0, u0, v0) = rgb_to_ycbcr(src[p0 + r], src[p0 + g], src[p0 + b]);
            let (y1, u1, v1) = rgb_to_ycbcr(src[p1 + r], src[p1 + g], src[p1 + b]);
            out.y[yd + x * 2] = y0;
            out.y[yd + x * 2 + 1] = y1;
            out.u[cd + x] = mean2(u0, u1);
            out.v[cd + x] = mean2(v0, v1);
        }
    }
    Ok(())
}

// ── encoding ─────────────────────────────────────────────────────────────────

/// Turn the pipeline's frame back into `fourcc` bytes.
///
/// `dst` is cleared and refilled. As with [`decode`], the buffer is meant to be
/// reused across a stream.
pub fn encode(fourcc: u32, frame: &Frame, dst: &mut Vec<u8>) -> Result<(), PixelError> {
    if !frame.is_consistent() {
        return Err(PixelError::Inconsistent);
    }
    let need = frame_size(fourcc, frame.width, frame.height)
        .ok_or_else(|| PixelError::Unsupported(fourcc_name(fourcc)))?;
    dst.clear();
    dst.resize(need, 0);
    match fourcc {
        pix::YUYV => pack_422(frame, dst, 0, 1, 3),
        pix::UYVY => pack_422(frame, dst, 1, 0, 2),
        pix::YU12 => pack_planar_420(frame, dst),
        pix::NV12 => pack_semi_planar(frame, dst),
        pix::RGB24 => pack_rgb(frame, dst, 0, 1, 2),
        pix::BGR24 => pack_rgb(frame, dst, 2, 1, 0),
        other => Err(PixelError::Unsupported(fourcc_name(other))),
    }
}

fn pack_422(
    f: &Frame,
    dst: &mut [u8],
    y0: usize,
    u_at: usize,
    v_at: usize,
) -> Result<(), PixelError> {
    let cw = f.chroma_width();
    let y1 = y0 + 2;
    for row in 0..f.height {
        let d = row * f.width * 2;
        let ys = row * f.width;
        let cs = row * cw;
        for x in 0..cw {
            let g = d + x * 4;
            dst[g + y0] = f.y[ys + x * 2];
            dst[g + y1] = f.y[ys + x * 2 + 1];
            dst[g + u_at] = f.u[cs + x];
            dst[g + v_at] = f.v[cs + x];
        }
    }
    Ok(())
}

/// Down to 4:2:0, averaging the two chroma rows that become one.
///
/// Averaging rather than dropping the odd row, for the same reason the RGB
/// decode averages horizontally: a drop is a half-resolution sample taken from
/// one arbitrary side, and on a horizontal colour edge it moves the edge.
fn pack_planar_420(f: &Frame, dst: &mut [u8]) -> Result<(), PixelError> {
    let (w, h) = (f.width, f.height);
    let cw = f.chroma_width();
    let ch = h.div_ceil(2);
    dst[..w * h].copy_from_slice(&f.y);
    let plane = cw * ch;
    let (u_out, v_out) = dst[w * h..].split_at_mut(plane);
    for row in 0..ch {
        let a = row * 2 * cw;
        let b = ((row * 2 + 1).min(h - 1)) * cw;
        for x in 0..cw {
            u_out[row * cw + x] = mean2(f.u[a + x], f.u[b + x]);
            v_out[row * cw + x] = mean2(f.v[a + x], f.v[b + x]);
        }
    }
    Ok(())
}

fn pack_semi_planar(f: &Frame, dst: &mut [u8]) -> Result<(), PixelError> {
    let (w, h) = (f.width, f.height);
    let cw = f.chroma_width();
    let ch = h.div_ceil(2);
    dst[..w * h].copy_from_slice(&f.y);
    let chroma = &mut dst[w * h..];
    for row in 0..ch {
        let a = row * 2 * cw;
        let b = ((row * 2 + 1).min(h - 1)) * cw;
        for x in 0..cw {
            chroma[row * cw * 2 + x * 2] = mean2(f.u[a + x], f.u[b + x]);
            chroma[row * cw * 2 + x * 2 + 1] = mean2(f.v[a + x], f.v[b + x]);
        }
    }
    Ok(())
}

fn pack_rgb(f: &Frame, dst: &mut [u8], r: usize, g: usize, b: usize) -> Result<(), PixelError> {
    let cw = f.chroma_width();
    for row in 0..f.height {
        let d = row * f.width * 3;
        let ys = row * f.width;
        let cs = row * cw;
        for x in 0..cw {
            let (u, v) = (f.u[cs + x], f.v[cs + x]);
            for half in 0..2 {
                let (rr, gg, bb) = ycbcr_to_rgb(f.y[ys + x * 2 + half], u, v);
                let p = d + (x * 2 + half) * 3;
                dst[p + r] = rr;
                dst[p + g] = gg;
                dst[p + b] = bb;
            }
        }
    }
    Ok(())
}

// ── the colour matrix ────────────────────────────────────────────────────────

/// BT.601 full-range RGB to Y'CbCr.
///
/// WHY 601 AND WHY FULL RANGE, since both halves of that are a choice:
///
/// 601 because it is what `V4L2_COLORSPACE_SMPTE170M` means and what UVC
/// webcams overwhelmingly report. 709 differs in the luma weights (0.2126 /
/// 0.7152 / 0.0722 against 0.299 / 0.587 / 0.114) and using the wrong one
/// shifts saturated colours -- reds go dark under 709 coefficients, greens
/// light. It is a subtle error and a real one.
///
/// Full range because this conversion exists only for the RGB paths, which are
/// the ones where a device has already decided that 0 means black. A camera's
/// own Y'CbCr is passed through untouched and never goes near this matrix, so
/// nothing here can crush a studio-range camera's blacks.
///
/// Fixed point, 16 bits of fraction. Floating point would be clearer and this
/// runs a few million times a second; the constants are the same numbers scaled
/// by 65536 and rounded.
pub fn rgb_to_ycbcr(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let (r, g, b) = (r as i32, g as i32, b as i32);
    let y = (19595 * r + 38470 * g + 7471 * b + 32768) >> 16;
    let cb = ((-11056 * r - 21712 * g + 32768 * b + 32768) >> 16) + 128;
    let cr = ((32768 * r - 27440 * g - 5328 * b + 32768) >> 16) + 128;
    (clamp8(y), clamp8(cb), clamp8(cr))
}

/// The inverse.
pub fn ycbcr_to_rgb(y: u8, cb: u8, cr: u8) -> (u8, u8, u8) {
    let y = y as i32;
    let cb = cb as i32 - 128;
    let cr = cr as i32 - 128;
    let r = y + ((91881 * cr + 32768) >> 16);
    let g = y - ((22554 * cb + 46802 * cr + 32768) >> 16);
    let b = y + ((116130 * cb + 32768) >> 16);
    (clamp8(r), clamp8(g), clamp8(b))
}

/// Clamp to a byte. Named because it appears in every colour path and
/// `.clamp(0, 255) as u8` written out eight times is eight chances to write
/// `256`.
#[inline]
pub fn clamp8(v: i32) -> u8 {
    v.clamp(0, 255) as u8
}

/// The mean of two samples, rounded half up.
///
/// Named rather than written out at its six call sites, because `(a + b + 1) / 2`
/// is indistinguishable at a glance from `(a + b) / 2` and the `+ 1` is the
/// whole difference between a chroma plane that keeps its level and one that
/// drifts half a step darker every time it is resampled. It is also, spelled as
/// integers, exactly `div_ceil` -- which is what it is NOT for, and why the
/// name says mean. Spelled with `div_ceil` because for a non-negative sum the
/// two are the same expression, and this one does not read as a dropped `+ 1`.
#[inline]
fn mean2(a: u8, b: u8) -> u8 {
    (a as u16 + b as u16).div_ceil(2) as u8
}
