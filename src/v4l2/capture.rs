//! Streaming frames out of a camera, with `mmap` buffers.
//!
//! THE SEQUENCE, because the interface is nine calls and the order matters
//!
//! 1. `QUERYCAP` -- and check `device_caps`, not `capabilities`.
//! 2. `S_FMT` -- and BELIEVE THE REPLY, which is the nearest format the driver
//!    could give and not the one that was asked for.
//! 3. `S_PARM` -- the frame rate, which no format ioctl carries.
//! 4. `REQBUFS` -- and believe that reply too; fewer than asked for is normal.
//! 5. `QUERYBUF` + `mmap`, once per buffer.
//! 6. `QBUF` -- every buffer, before starting. A stream started with none
//!    queued has nowhere to put the first frame.
//! 7. `STREAMON`.
//! 8. `poll` then `DQBUF`, use the bytes, `QBUF` it back. Forever.
//! 9. `STREAMOFF`, `munmap`, `REQBUFS 0`.
//!
//! WHY THE BUFFER IS COPIED OUT RATHER THAN LENT
//!
//! A dequeued buffer is the driver's memory, and it is only ours until it is
//! queued again. Handing a borrow of it to the effects chain would be correct
//! and would also mean the camera cannot fill its next frame until the chain
//! has finished with this one -- at four buffers and a slow effect, dropped
//! frames. So [`Capture::read`] copies into a caller-owned buffer and re-queues
//! immediately. The copy is one `memcpy` of a frame, which at 1280x720 YUYV is
//! 1.8 MB and around a tenth of a millisecond; the frame interval is 33.
//!
//! A `Vec` is reused across calls rather than allocated per frame, because
//! thirty allocations a second of two megabytes each is how a daemon that
//! should idle at nothing comes to be visible in a profile.

use std::io;
use std::path::Path;
use std::time::Duration;

use super::abi::{self, buf_type, memory, PixFormat};
use super::dev::Device;

/// How many buffers to ask the driver for.
///
/// Four is the number every V4L2 example uses and there is a reason: one is
/// being filled by the camera, one is being read by us, and two are slack for
/// the case where we are late. Three works; two makes every hiccup a dropped
/// frame. More than four costs memory -- 1080p YUYV is 4 MB apiece -- and buys
/// nothing, because a consumer that is persistently slower than the camera
/// falls behind no matter how deep the queue is.
const WANT_BUFFERS: u32 = 4;

/// The longest side a negotiated frame may have, in pixels.
///
/// The width and height are the driver's answer to `S_FMT`, which a USB camera
/// answers from its own descriptors, and every buffer the pipeline keeps is
/// sized from them: a camera that offered 65535 a side had the daemon reserve
/// gigabytes a frame, and overflowed the `u32` the output's frame size is
/// carried in. 4096 holds every 4K webcam, a size the pipeline already cannot
/// keep up with (docs/VIDEO.md, *What it costs*).
pub const MAX_SIDE: u32 = 4096;

/// Whether the pipeline can read what a camera agreed to, or why not: an
/// uncompressed format it decodes, at an even width, since 4:2:2 carries pixels
/// in pairs, and no side of zero or past [`MAX_SIDE`].
pub fn readable(format: &PixFormat) -> Result<(), String> {
    if !crate::pixel::can_decode(format.pixelformat) {
        return Err(format!(
            "gave {} and this can only read uncompressed formats",
            abi::fourcc_name(format.pixelformat)
        ));
    }
    let (width, height) = (format.width, format.height);
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(format!("gave {width}x{height}, and this reads up to {MAX_SIDE} a side"));
    }
    if !width.is_multiple_of(2) {
        return Err(format!("gave {width}x{height}, an odd width, which 4:2:2 cannot carry"));
    }
    Ok(())
}

/// How long to wait for a frame before concluding something is wrong.
///
/// Long next to a frame interval (33ms at thirty a second) and short next to a
/// person's patience. A camera with auto-exposure hunting in a dark room can
/// genuinely take a moment for its first frame, so this is not tight.
pub const FRAME_TIMEOUT: Duration = Duration::from_secs(2);

/// One `mmap`ed buffer, unmapped when dropped.
struct Mapped {
    ptr: *mut libc::c_void,
    len: usize,
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: `ptr`/`len` came from the `mmap` in `Capture::open` and this
        // runs once.
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

/// A camera that is streaming.
pub struct Capture {
    dev: Device,
    buffers: Vec<Mapped>,
    format: PixFormat,
    /// What the driver granted when asked for a rate, or `None` when it does
    /// not do rates at all.
    rate: Option<u32>,
    streaming: bool,
}

impl Capture {
    /// Open `node`, negotiate a format, and start streaming.
    ///
    /// `want` is a request. What comes back in [`Capture::format`] is what the
    /// driver agreed to, and the two differ often enough that every caller has
    /// to read the second rather than assume the first.
    pub fn open(node: &Path, want: &PixFormat, fps: u32) -> io::Result<Capture> {
        let dev = Device::open(node, false)?;

        let cap = dev.capability()?;
        let caps = cap.node_caps();
        if caps & abi::cap::VIDEO_CAPTURE == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a capture device", node.display()),
            ));
        }
        if caps & abi::cap::STREAMING == 0 {
            // read()-only devices exist, and none of them is a webcam. Refusing
            // is better than a REQBUFS that fails three calls later with an
            // errno that does not say this.
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("{} does not support streaming I/O", node.display()),
            ));
        }

        let format = dev.set_format(buf_type::VIDEO_CAPTURE, want)?;
        let rate = dev.set_rate(buf_type::VIDEO_CAPTURE, fps)?;

        let count = dev.request_buffers(buf_type::VIDEO_CAPTURE, memory::MMAP, WANT_BUFFERS)?;
        if count == 0 {
            return Err(io::Error::other(format!("{} granted no buffers", node.display())));
        }

        let mut cap_dev = Capture { dev, buffers: Vec::new(), format, rate, streaming: false };
        for index in 0..count {
            let buf = cap_dev.dev.query_buffer(buf_type::VIDEO_CAPTURE, memory::MMAP, index)?;
            // SAFETY: `offset` and `length` are what QUERYBUF just reported for
            // this device, which is precisely what mmap on a V4L2 fd expects.
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    buf.length as usize,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_SHARED,
                    cap_dev.dev.fd(),
                    buf.mem_offset() as libc::off_t,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(io::Error::last_os_error());
            }
            cap_dev.buffers.push(Mapped { ptr, len: buf.length as usize });
        }

        // Every buffer queued BEFORE STREAMON. A stream started with an empty
        // queue has nowhere to put the first frame, and some drivers refuse
        // outright.
        for index in 0..count {
            let mut b = abi::Buffer::new(buf_type::VIDEO_CAPTURE, memory::MMAP, index);
            cap_dev.dev.queue(&mut b)?;
        }
        cap_dev.dev.stream_on(buf_type::VIDEO_CAPTURE)?;
        cap_dev.streaming = true;
        Ok(cap_dev)
    }

    /// What the driver agreed to, which is not necessarily what was asked for.
    pub fn format(&self) -> &PixFormat {
        &self.format
    }

    /// The frame rate the driver granted, or `None` if it does not do rates.
    pub fn rate(&self) -> Option<u32> {
        self.rate
    }

    pub fn node(&self) -> &str {
        self.dev.node()
    }

    /// Wait for the next frame and copy it into `out`.
    ///
    /// `Ok(false)` means the wait expired with no frame. Not an error: see
    /// [`Device::wait_readable`]. `out` is left untouched in that case, so a
    /// caller may keep showing the previous frame.
    ///
    /// A buffer flagged `ERROR` is re-queued and reported as no frame. The
    /// driver is saying the contents are rubbish, and passing rubbish down the
    /// pipeline to be blurred and published is worse than a skipped frame.
    pub fn read(&mut self, out: &mut Vec<u8>, timeout: Duration) -> io::Result<bool> {
        if !self.dev.wait_readable(timeout)? {
            return Ok(false);
        }
        let mut buf = match self.dev.dequeue(buf_type::VIDEO_CAPTURE, memory::MMAP) {
            Ok(b) => b,
            // EAGAIN after a successful poll is a race the interface allows --
            // another reader took the frame, or the driver changed its mind.
            // Not a fault; there is simply nothing to read this time round.
            Err(e) if e.raw_os_error() == Some(libc::EAGAIN) => return Ok(false),
            Err(e) => return Err(e),
        };

        let index = buf.index as usize;
        let bad = buf.flags & abi::buf_flag::ERROR != 0;
        if !bad {
            let map = self.buffers.get(index).ok_or_else(|| {
                io::Error::other(format!(
                    "the driver returned buffer {index}, which was never mapped"
                ))
            })?;
            // `bytesused` and not `length`: the mapping is the size of the
            // BIGGEST frame, and a compressed format fills a different amount of
            // it every time. Copying `length` for MJPEG appends whatever the
            // previous frame left behind.
            let used = (buf.bytesused as usize).min(map.len);
            out.clear();
            out.reserve(used);
            // SAFETY: `map.ptr` is a live mapping of `map.len` bytes and `used`
            // is at most that; `out` has reserved `used` bytes; the two regions
            // cannot overlap because one is a device mapping and the other is
            // this process's heap.
            unsafe {
                std::ptr::copy_nonoverlapping(map.ptr.cast::<u8>(), out.as_mut_ptr(), used);
                out.set_len(used);
            }
        }

        // Re-queued whether the frame was good or not. A buffer that is not
        // given back is a buffer the camera can never fill again, and four
        // such mistakes stop the stream permanently.
        self.dev.queue(&mut buf)?;
        Ok(!bad)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.streaming {
            let _ = self.dev.stream_off(buf_type::VIDEO_CAPTURE);
        }
        // The mappings go first: REQBUFS 0 frees the driver's memory, and
        // freeing memory that is still mapped is the driver's problem to
        // refuse rather than ours to cause.
        self.buffers.clear();
        let _ = self.dev.request_buffers(buf_type::VIDEO_CAPTURE, memory::MMAP, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn format(pixelformat: u32, width: u32, height: u32) -> PixFormat {
        PixFormat { width, height, pixelformat, ..Default::default() }
    }

    #[test]
    fn a_decodable_format_at_a_webcams_size_is_readable() {
        assert_eq!(readable(&format(abi::pix::YUYV, 1280, 720)), Ok(()));
        assert_eq!(readable(&format(abi::pix::NV12, MAX_SIDE, MAX_SIDE)), Ok(()));
    }

    #[test]
    fn a_size_past_max_side_or_of_zero_is_refused_before_anything_is_sized_from_it() {
        for (w, h) in
            [(65535, 65535), (MAX_SIDE + 2, 720), (1280, MAX_SIDE + 1), (0, 720), (1280, 0)]
        {
            let why = readable(&format(abi::pix::YUYV, w, h)).unwrap_err();
            assert!(why.contains(&format!("{w}x{h}")), "{why}");
        }
    }

    #[test]
    fn an_odd_width_and_a_compressed_format_are_refused() {
        assert!(readable(&format(abi::pix::YUYV, 641, 480)).unwrap_err().contains("odd width"));
        let why = readable(&format(abi::pix::MJPG, 1280, 720)).unwrap_err();
        assert!(why.contains("uncompressed"), "{why}");
    }
}
