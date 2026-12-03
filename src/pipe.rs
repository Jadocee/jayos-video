//! Frames in, effects, frames out -- with the two ends behind traits.
//!
//! THIS FILE EXISTS TO MAKE THE REST OF THE CRATE TESTABLE.
//!
//! The build machine has no camera and no `v4l2loopback`. Without a seam, the
//! only thing that could be tested would be the arithmetic in `effect.rs`, and
//! everything joining it to a device -- the format negotiation, the decode, the
//! re-encode, the size checks, the frame accounting -- would be exercised for
//! the first time on somebody's laptop.
//!
//! So the pipeline does not know what a camera is. It reads from a [`Source`]
//! and writes to a [`Sink`], and there are two implementations of each: one
//! pair that talks to V4L2, and one pair that reads and writes files. The file
//! pair is not a mock -- it is a real feature, `jayos-video pipe`, which is how
//! someone reproduces a complaint about the picture without owning the camera
//! that produced it. It is also what `tests/shell/test-cli.sh` drives.
//!
//! The same code runs in both cases. That is the point: a test that exercised a
//! parallel implementation would prove something about the parallel
//! implementation.

use std::io::{self, Read, Write};
use std::path::Path;

use crate::effect::{Pipeline, Settings};
use crate::mask::Mask;
use crate::pixel::{self, Frame};
use crate::v4l2::abi::fourcc_name;
use crate::v4l2::capture::{Capture, FRAME_TIMEOUT};
use crate::v4l2::output::Output;

/// What a source is producing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shape {
    pub fourcc: u32,
    pub width: usize,
    pub height: usize,
}

impl std::fmt::Display for Shape {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}x{} {}", self.width, self.height, fourcc_name(self.fourcc))
    }
}

/// Somewhere frames come from.
pub trait Source {
    fn shape(&self) -> Shape;
    /// Fill `out` with the next frame. `Ok(false)` is "nothing this time" --
    /// a timeout on a camera, end-of-file on a file. [`Source::ended`]
    /// distinguishes them.
    fn read(&mut self, out: &mut Vec<u8>) -> io::Result<bool>;
    /// Whether there will never be another frame.
    fn ended(&self) -> bool {
        false
    }
}

/// Something that can say where the person is.
///
/// A TRAIT, so `pipe.rs` never learns what a neural network is. The daemon's
/// implementation hands frames to a thread; `jayos-video pipe --segment` runs the
/// model inline; a test's returns a shape it made up. All three drive the same
/// compositing code, which is the point.
pub trait Masker {
    /// The mask for this frame, at whatever resolution the masker works in, or
    /// `None` when it has no answer yet.
    fn mask(&mut self, frame: &Frame) -> Option<Mask>;
}

/// Somewhere frames go.
pub trait Sink {
    /// `Ok(false)` means the frame was dropped rather than written, which is
    /// not an error -- see [`Output::write`].
    fn write(&mut self, frame: &[u8]) -> io::Result<bool>;
}

// ── the V4L2 pair ────────────────────────────────────────────────────────────

impl Source for Capture {
    fn shape(&self) -> Shape {
        let f = self.format();
        Shape { fourcc: f.pixelformat, width: f.width as usize, height: f.height as usize }
    }

    fn read(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        Capture::read(self, out, FRAME_TIMEOUT)
    }
}

impl Sink for Output {
    fn write(&mut self, frame: &[u8]) -> io::Result<bool> {
        Output::write(self, frame)
    }
}

// ── the file pair ────────────────────────────────────────────────────────────

/// Frames read from a file of raw, headerless, back-to-back frames.
///
/// A format with no container is the right one here: the whole point is to
/// exercise the pipeline, and a container would mean a parser between the test
/// and the thing being tested. `ffmpeg -pix_fmt yuyv422 -f rawvideo` writes
/// exactly this, and so does `jayos-video pipe` at the other end, so a captured
/// frame can be replayed.
pub struct RawSource {
    reader: Box<dyn Read>,
    shape: Shape,
    frame_bytes: usize,
    ended: bool,
}

impl RawSource {
    pub fn open(path: &Path, shape: Shape) -> io::Result<RawSource> {
        let frame_bytes =
            pixel::frame_size(shape.fourcc, shape.width, shape.height).ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} has no fixed frame size to read", fourcc_name(shape.fourcc)),
                )
            })?;
        // "-" is stdin, so this composes in a shell pipeline the way every
        // other helper in this repository does.
        let reader: Box<dyn Read> = if path == Path::new("-") {
            Box::new(io::stdin())
        } else {
            Box::new(std::fs::File::open(path)?)
        };
        Ok(RawSource { reader, shape, frame_bytes, ended: false })
    }
}

impl Source for RawSource {
    fn shape(&self) -> Shape {
        self.shape
    }

    fn read(&mut self, out: &mut Vec<u8>) -> io::Result<bool> {
        out.clear();
        out.resize(self.frame_bytes, 0);
        let mut got = 0;
        while got < self.frame_bytes {
            match self.reader.read(&mut out[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if got == 0 {
            self.ended = true;
            return Ok(false);
        }
        if got < self.frame_bytes {
            // A trailing partial frame is a truncated file, and passing it on
            // would mean decoding uninitialised tail bytes into a picture.
            self.ended = true;
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("the last frame is {got} bytes and should be {}", self.frame_bytes),
            ));
        }
        Ok(true)
    }

    fn ended(&self) -> bool {
        self.ended
    }
}

/// Frames written back-to-back to a file, or to stdout.
pub struct RawSink {
    writer: Box<dyn Write>,
}

impl RawSink {
    pub fn create(path: &Path) -> io::Result<RawSink> {
        let writer: Box<dyn Write> = if path == Path::new("-") {
            Box::new(io::stdout())
        } else {
            Box::new(std::fs::File::create(path)?)
        };
        Ok(RawSink { writer })
    }
}

impl Sink for RawSink {
    fn write(&mut self, frame: &[u8]) -> io::Result<bool> {
        self.writer.write_all(frame)?;
        Ok(true)
    }
}

/// A sink that counts and discards. For measuring what the effects cost
/// without the write getting in the way.
#[derive(Debug, Default)]
pub struct NullSink {
    pub frames: u64,
    pub bytes: u64,
}

impl Sink for NullSink {
    fn write(&mut self, frame: &[u8]) -> io::Result<bool> {
        self.frames += 1;
        self.bytes += frame.len() as u64;
        Ok(true)
    }
}

// ── the engine ───────────────────────────────────────────────────────────────

/// What one turn of the pipeline did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// A frame was read, processed and published.
    Published,
    /// A frame arrived and the sink would not take it. Counted, not retried.
    Dropped,
    /// Nothing arrived within the timeout. The camera is still there.
    Idle,
    /// There will be no more frames.
    Ended,
}

/// How the run has gone so far.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Counts {
    pub published: u64,
    pub dropped: u64,
    pub idle: u64,
    /// Frames the camera handed over that could not be decoded.
    ///
    /// Counted separately from dropped, because they mean something different:
    /// a drop is a slow consumer and a decode failure is a format this crate
    /// cannot read, which is a configuration problem and should be reported as
    /// one rather than buried in a rate.
    pub undecodable: u64,
}

/// Source, effects, sink -- and the buffers they share.
pub struct Engine {
    fx: Pipeline,
    frame: Frame,
    raw: Vec<u8>,
    encoded: Vec<u8>,
    out_fourcc: u32,
    pub counts: Counts,
    /// The last decode error, so a caller can report it once rather than every
    /// frame. Thirty identical lines a second in a journal is not a log.
    pub last_error: Option<String>,
}

impl Engine {
    pub fn new(out_fourcc: u32) -> Engine {
        Engine {
            fx: Pipeline::new(),
            frame: Frame::blank(0, 0),
            raw: Vec::new(),
            encoded: Vec::new(),
            out_fourcc,
            counts: Counts::default(),
            last_error: None,
        }
    }

    /// One frame: read, decode, apply, encode, write.
    ///
    /// Every buffer is reused, so a steady-state pipeline allocates nothing.
    pub fn turn(
        &mut self,
        source: &mut dyn Source,
        sink: &mut dyn Sink,
        settings: &Settings,
    ) -> io::Result<Turn> {
        self.turn_with(source, sink, settings, None)
    }

    /// The same, with something that can produce a segmentation mask.
    pub fn turn_with(
        &mut self,
        source: &mut dyn Source,
        sink: &mut dyn Sink,
        settings: &Settings,
        masker: Option<&mut dyn Masker>,
    ) -> io::Result<Turn> {
        if !source.read(&mut self.raw)? {
            if source.ended() {
                return Ok(Turn::Ended);
            }
            self.counts.idle += 1;
            return Ok(Turn::Idle);
        }
        let shape = source.shape();
        if let Err(e) =
            pixel::decode(shape.fourcc, shape.width, shape.height, &self.raw, &mut self.frame)
        {
            self.counts.undecodable += 1;
            self.last_error = Some(e.to_string());
            return Ok(Turn::Dropped);
        }
        // Asked for BEFORE the effects, so the model sees the camera's picture
        // rather than a zoomed and colour-corrected one.
        let mask = match masker {
            Some(m) if settings.wants_mask() => m.mask(&self.frame),
            _ => None,
        };
        self.fx.apply_with_mask(settings, &mut self.frame, mask.as_ref());
        if let Err(e) = pixel::encode(self.out_fourcc, &self.frame, &mut self.encoded) {
            self.counts.undecodable += 1;
            self.last_error = Some(e.to_string());
            return Ok(Turn::Dropped);
        }
        if sink.write(&self.encoded)? {
            self.counts.published += 1;
            Ok(Turn::Published)
        } else {
            self.counts.dropped += 1;
            Ok(Turn::Dropped)
        }
    }

    /// Run until the source ends or `limit` frames have been published.
    ///
    /// For the file pipeline and for tests. A daemon does not use this -- it
    /// needs to check its socket between frames -- which is why `turn` is
    /// public too.
    pub fn run(
        &mut self,
        source: &mut dyn Source,
        sink: &mut dyn Sink,
        settings: &Settings,
        limit: Option<u64>,
    ) -> io::Result<Counts> {
        self.run_with(source, sink, settings, limit, None)
    }

    /// The same, with a masker.
    pub fn run_with(
        &mut self,
        source: &mut dyn Source,
        sink: &mut dyn Sink,
        settings: &Settings,
        limit: Option<u64>,
        mut masker: Option<&mut dyn Masker>,
    ) -> io::Result<Counts> {
        loop {
            // Reborrowed each turn rather than moved: the option owns a unique
            // reference, and `as_deref_mut` would hand it away on the first
            // iteration.
            let this_turn: Option<&mut dyn Masker> = match masker {
                Some(ref mut m) => Some(&mut **m),
                None => None,
            };
            if let Some(n) = limit {
                if self.counts.published >= n {
                    break;
                }
            }
            match self.turn_with(source, sink, settings, this_turn)? {
                Turn::Ended => break,
                // A file source that returns Idle would spin; only a device
                // does that, and a device's read already waited a timeout.
                _ => continue,
            }
        }
        Ok(self.counts)
    }
}
