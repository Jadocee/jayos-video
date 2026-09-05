//! Publishing frames on a virtual camera.
//!
//! WRITE(), NOT STREAMING I/O, AND THAT IS A CHOICE
//!
//! V4L2 offers two ways to hand a driver a frame: the same `REQBUFS` /
//! `QUERYBUF` / `mmap` / `QBUF` / `STREAMON` dance the capture side uses, or
//! `write()`. `v4l2loopback` supports both.
//!
//! This takes `write()`, and the argument is not laziness. The streaming path
//! on an OUTPUT queue buys one thing: the frame is copied once rather than
//! twice, because the application fills the driver's own buffer instead of its
//! own. Against that it costs the whole buffer state machine on a second
//! device -- a queue that has to be re-queued after a `STREAMOFF`, mappings
//! that have to be torn down in the right order relative to `REQBUFS 0`, and a
//! second place for a dequeue to block forever when a consumer goes away.
//!
//! The copy it saves is one `memcpy` of a frame per frame. At 1280x720 YUYV
//! that is 1.8 MB and about a tenth of a millisecond, against a 33 ms budget.
//! The state machine it saves is where the bugs are.
//!
//! AND THE OTHER USUAL ARGUMENT FOR STREAMING I/O DOES NOT APPLY HERE.
//!
//! On a normal output device, `QBUF`/`DQBUF` gives back-pressure: dequeue
//! blocks until the device has finished with a buffer, so a producer that is
//! too fast is throttled by the consumer. `v4l2loopback` does not work that
//! way. Its `vidioc_dqbuf` on an output queue rotates the FIFO and hands back
//! the head whatever state it is in, and its `poll` returns `POLLOUT`
//! unconditionally for an output-token opener. So the back-pressure a streaming
//! producer would be buying is fictitious on this driver, and what is left of
//! the trade really is one `memcpy` against a buffer-index state machine.
//!
//! WHAT THE OUTPUT SIDE MUST SAY THAT THE CAPTURE SIDE NEED NOT
//!
//! On a capture device, `bytesperline`, `sizeimage`, `colorspace` and
//! `quantization` are ANSWERS: the driver knows what its sensor produces and
//! fills them in. On an output device they are QUESTIONS, and this program is
//! the only thing that knows the answer -- it is the source. Left at zero, the
//! consumer on the other side has no way to learn whether the luma range is
//! 0..255 or 16..235, and the usual result is a picture with grey blacks in
//! one application and crushed ones in another.
//!
//! So the format written here is fully specified, including the two colour
//! fields that are easy to leave out and invisible until someone compares two
//! applications side by side.
//!
//! AND THE WRITE IS NOT POLLED FIRST, which looks like an omission.
//!
//! `v4l2_loopback_write` contains no `wait_event` and no consumer check: it
//! takes the mutex, copies into the next buffer, stamps it and wakes the
//! readers. It cannot block and it cannot return `EAGAIN`, whether anything is
//! reading or not -- with no consumer the frames are simply overwritten in
//! turn. A `poll` for `POLLOUT` before each write would therefore be a syscall
//! that always says yes, plus a second place for a spurious `POLLERR` to be
//! mistaken for a lost device.
//!
//! What DOES have to be checked is the return count. The same function
//! truncates a write longer than one buffer to the buffer size, and accepts a
//! SHORT one -- setting `bytesused` to whatever arrived, which a consumer then
//! reads as a partial picture. So the frame is length-checked before the call
//! and the count is compared after it.

use std::io;
use std::path::Path;

use super::abi::{self, buf_type, c_name, PixFormat};
use super::dev::Device;

/// A virtual camera this process is the source for.
pub struct Output {
    dev: Device,
    format: PixFormat,
}

impl Output {
    /// Open `node` and tell it what is about to arrive.
    ///
    /// `fourcc`, `width` and `height` are asserted rather than negotiated: this
    /// is the producer. The device may still adjust `sizeimage`, and what comes
    /// back is what [`Output::format`] reports -- a fourcc the module does not
    /// know is refused outright with `EINVAL`, which is better than a stream of
    /// frames nothing can read.
    pub fn open(node: &Path, fourcc: u32, width: u32, height: u32) -> io::Result<Output> {
        let dev = Device::open(node, true)?;

        let cap = dev.capability()?;
        let caps = cap.node_caps();
        if caps & abi::cap::VIDEO_OUTPUT == 0 {
            // WHICH of the two reasons this is, because they need opposite
            // actions and the capability bit alone does not say.
            //
            // AND NOTE WHAT THIS MEANS FOR THIS PROCESS. The predicate is
            // "is the output stream token still free", which is a property of
            // the DEVICE and not of which opener you are -- so once this daemon
            // is streaming, its own `QUERYCAP` on the node returns
            // VIDEO_CAPTURE too. Anything that tried to re-open the output
            // while still holding the first fd would therefore be told
            // `AddrInUse`, naming a producer that is itself. The daemon does
            // not reopen the output for exactly this reason: a lost loopback
            // ends the process and lets systemd start it clean.
            //
            // Under `exclusive_caps=1` -- the setting every browser needs --
            // v4l2loopback reports VIDEO_OUTPUT only while no producer is
            // streaming, and flips to VIDEO_CAPTURE as soon as one is. So a
            // loopback node that refuses to be an output is not misconfigured:
            // it already has a producer, and the answer is to stop that one
            // rather than to reload the module.
            let loopback = c_name(&cap.driver).contains("loopback");
            let taken = loopback && caps & abi::cap::VIDEO_CAPTURE != 0;
            return Err(io::Error::new(
                if taken { io::ErrorKind::AddrInUse } else { io::ErrorKind::InvalidInput },
                if taken {
                    format!(
                        "{} already has a producer -- with exclusive_caps=1 the device reports \
                         itself as a capture node once something is streaming to it",
                        node.display()
                    )
                } else {
                    format!(
                        "{} is not an output device -- is the v4l2loopback module loaded, and \
                         is this the right node?",
                        node.display()
                    )
                },
            ));
        }
        if caps & abi::cap::READWRITE == 0 {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} does not accept write(), which is how frames are sent", node.display()),
            ));
        }

        // bytesperline for a packed format is width * bytes-per-pixel; for a
        // planar one it is the LUMA plane's stride, which is just the width.
        // sizeimage is the whole frame either way.
        let bytesperline = match fourcc {
            abi::pix::YUYV | abi::pix::UYVY => width * 2,
            abi::pix::RGB24 | abi::pix::BGR24 => width * 3,
            _ => width,
        };
        let sizeimage = crate::pixel::frame_size(fourcc, width as usize, height as usize)
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} has no fixed frame size", abi::fourcc_name(fourcc)),
                )
            })? as u32;

        let want = PixFormat {
            width,
            height,
            pixelformat: fourcc,
            // Progressive. A webcam is never interlaced and `ANY` on an output
            // queue asks the driver to guess about a picture only we can see.
            field: abi::field::NONE,
            bytesperline,
            sizeimage,
            // The two that are easy to omit. See the module header.
            colorspace: abi::colorspace::SMPTE170M,
            quantization: abi::quantization::FULL_RANGE,
            ycbcr_enc: abi::ycbcr_enc::E601,
            ..Default::default()
        };
        let format = dev.set_format(buf_type::VIDEO_OUTPUT, &want)?;
        if format.pixelformat != fourcc {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "{} would not take {}; it chose {} instead",
                    node.display(),
                    abi::fourcc_name(fourcc),
                    abi::fourcc_name(format.pixelformat)
                ),
            ));
        }
        Ok(Output { dev, format })
    }

    /// What the device agreed to.
    pub fn format(&self) -> &PixFormat {
        &self.format
    }

    pub fn node(&self) -> &str {
        self.dev.node()
    }

    /// Publish one frame.
    ///
    /// `Ok(false)` means the device would not take it within the timeout and
    /// the frame was dropped. Dropping is right: the next frame is 33ms away
    /// and is more current than this one, so a pipeline that queued them would
    /// be publishing an ever-growing delay.
    ///
    /// A short count is treated as a dropped frame rather than retried, and
    /// that is the important half. `v4l2_loopback_write` sets the buffer's
    /// `bytesused` to whatever it was given, so writing the remainder
    /// afterwards would not finish the frame -- it would publish the tail as a
    /// SECOND frame, and every frame after that would be split the same way.
    pub fn write(&mut self, frame: &[u8]) -> io::Result<bool> {
        if frame.len() != self.format.sizeimage as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!(
                    "the frame is {} bytes and {} wants {}",
                    frame.len(),
                    self.dev.node(),
                    self.format.sizeimage
                ),
            ));
        }
        // SAFETY: `frame` is a live slice of exactly `len` bytes and the fd is
        // open for writing.
        let n = unsafe {
            libc::write(self.dev.fd(), frame.as_ptr().cast::<libc::c_void>(), frame.len())
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            // EAGAIN cannot come from v4l2loopback's write, but the fd could be
            // some other output device on a machine set up by hand. A frame
            // not taken is a dropped frame, not a fault.
            if err.raw_os_error() == Some(libc::EAGAIN) {
                return Ok(false);
            }
            return Err(err);
        }
        Ok(n as usize == frame.len())
    }
}
