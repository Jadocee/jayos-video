//! An open video node, and the ioctls that are not about streaming.
//!
//! Opening, asking what a device is, asking what formats it offers, and
//! negotiating one. `capture.rs` and `output.rs` both start here and diverge
//! only once buffers are involved.
//!
//! WHY THE RETRY LOOP AROUND EVERY IOCTL IS NOT DECORATION
//!
//! `EINTR` is genuinely reachable here in a way it is not in the sibling
//! control code. That code opens `O_NONBLOCK` and makes calls that return
//! immediately. This one blocks in `DQBUF` waiting for a frame -- tens of
//! milliseconds at thirty frames a second -- and a daemon that will eventually
//! grow a timer or a signal has a window for a signal to land in. An
//! unretried `EINTR` there is a dropped frame at best and a stream that stops
//! at worst.

use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::io::RawFd;
use std::path::Path;

use super::abi::{self, buf_type, c_name, fourcc_name, Capability, Fract, FrmIvalEnum,
                 FrmSizeEnum, Format, FmtDesc, PixFormat, StreamParm};

/// No device offers thousands of formats or sizes. A runaway guard against a
/// driver whose enumeration never returns `EINVAL`, not a limit anything real
/// reaches.
const MAX_ENUM: u32 = 256;

/// An open video node, closed when dropped.
pub struct Device {
    fd: RawFd,
    node: String,
}

impl Drop for Device {
    fn drop(&mut self) {
        // SAFETY: `self.fd` came from `open` below and this runs once.
        unsafe { libc::close(self.fd) };
    }
}

/// `ioctl`, retrying `EINTR`.
///
/// # Safety
/// `arg` must point at a struct of exactly the size `request` encodes.
unsafe fn ioctl<T>(fd: RawFd, request: libc::c_ulong, arg: *mut T) -> io::Result<()> {
    loop {
        // SAFETY: the caller's contract.
        let rc = unsafe { libc::ioctl(fd, request as _, arg) };
        if rc >= 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err);
    }
}

impl Device {
    /// Open a video node.
    ///
    /// BLOCKING, unlike the control code's open. A capture loop wants `DQBUF`
    /// to wait for the next frame rather than spin on `EAGAIN`, and the wait is
    /// the frame interval. Callers that need a deadline get one from
    /// [`Device::wait_readable`], which is a `poll` rather than a busy loop.
    pub fn open(node: &Path, write: bool) -> io::Result<Device> {
        let raw = std::ffi::CString::new(node.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL"))?;
        let flags = if write { libc::O_RDWR } else { libc::O_RDONLY };
        // SAFETY: `raw` is NUL-terminated and outlives the call.
        let fd = unsafe { libc::open(raw.as_ptr(), flags | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Device { fd, node: node.display().to_string() })
    }

    pub fn fd(&self) -> RawFd {
        self.fd
    }

    pub fn node(&self) -> &str {
        &self.node
    }

    /// `VIDIOC_QUERYCAP`.
    pub fn capability(&self) -> io::Result<Capability> {
        let mut cap = Capability {
            driver: [0; 16],
            card: [0; 32],
            bus_info: [0; 32],
            version: 0,
            capabilities: 0,
            device_caps: 0,
            reserved: [0; 3],
        };
        // SAFETY: `Capability` is the 104 bytes VIDIOC_QUERYCAP encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_QUERYCAP, &mut cap) }?;
        Ok(cap)
    }

    /// The `card` field: what the driver calls this device.
    pub fn card(&self) -> io::Result<String> {
        Ok(c_name(&self.capability()?.card))
    }

    /// Wait until the device has something to say, or the timeout expires.
    ///
    /// `poll` rather than a blocking `DQBUF`, because a blocking `DQBUF` on a
    /// camera that has been unplugged does not return -- the driver is gone and
    /// nothing completes the call. With a timeout the loop notices, and the
    /// difference between a daemon that reports a lost camera and one that
    /// hangs is exactly this call.
    ///
    /// `Ok(false)` is the timeout. It is not an error: a camera that produced
    /// no frame for a moment is a camera, and only the caller knows how many
    /// consecutive timeouts amount to a fault.
    pub fn wait_readable(&self, timeout: std::time::Duration) -> io::Result<bool> {
        self.wait(libc::POLLIN, timeout)
    }

    fn wait(&self, events: libc::c_short, timeout: std::time::Duration) -> io::Result<bool> {
        let mut pfd = libc::pollfd { fd: self.fd, events, revents: 0 };
        // Milliseconds, saturating: `poll` takes an `int`, and a duration long
        // enough to overflow one is a caller asking to wait forever, which -1
        // would also mean.
        let ms = timeout.as_millis().min(i32::MAX as u128) as libc::c_int;
        loop {
            // SAFETY: one initialised `pollfd`, and the count matches.
            let rc = unsafe { libc::poll(&mut pfd, 1, ms) };
            if rc < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            if rc == 0 {
                return Ok(false);
            }
            // POLLERR and POLLHUP mean the device went away -- an unplugged
            // camera, or a loopback module removed under a running daemon. A
            // caller told only "readable" would then call DQBUF and get ENODEV,
            // which is the same answer three syscalls later.
            if pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL) != 0 {
                return Err(io::Error::from_raw_os_error(libc::ENODEV));
            }
            return Ok(true);
        }
    }

    /// Every pixel format the device offers for `type_`, in its own order.
    ///
    /// The driver's order is meaningful -- it is roughly preference -- so it is
    /// preserved rather than sorted. Enumeration ends on `EINVAL`, which is the
    /// interface's way of saying "no more" and not an error.
    pub fn formats(&self, type_: u32) -> io::Result<Vec<FormatInfo>> {
        let mut out = Vec::new();
        for index in 0..MAX_ENUM {
            let mut desc = FmtDesc {
                index,
                type_,
                flags: 0,
                description: [0; 32],
                pixelformat: 0,
                mbus_code: 0,
                reserved: [0; 3],
            };
            // SAFETY: `FmtDesc` is the 64 bytes VIDIOC_ENUM_FMT encodes.
            match unsafe { ioctl(self.fd, abi::VIDIOC_ENUM_FMT, &mut desc) } {
                Ok(()) => out.push(FormatInfo {
                    fourcc: desc.pixelformat,
                    description: c_name(&desc.description),
                    compressed: desc.flags & abi::fmt_flag::COMPRESSED != 0,
                    emulated: desc.flags & abi::fmt_flag::EMULATED != 0,
                }),
                Err(e) if e.raw_os_error() == Some(libc::EINVAL) => break,
                Err(e) => return Err(e),
            }
        }
        Ok(out)
    }

    /// The discrete frame sizes offered for one format.
    ///
    /// Only the discrete ones. A stepwise or continuous range is reported by
    /// exactly one enumeration entry describing the whole range, and a webcam
    /// that answers that way is answering "any size you like" -- there is no
    /// list to show. The caller gets an empty vector and should ask for what it
    /// wants rather than pick from a menu.
    pub fn frame_sizes(&self, fourcc: u32) -> io::Result<Vec<(u32, u32)>> {
        let mut out = Vec::new();
        for index in 0..MAX_ENUM {
            let mut e = FrmSizeEnum::new(index, fourcc);
            // SAFETY: `FrmSizeEnum` is the 44 bytes the ioctl encodes.
            match unsafe { ioctl(self.fd, abi::VIDIOC_ENUM_FRAMESIZES, &mut e) } {
                Ok(()) => {
                    if e.type_ != abi::frm_type::DISCRETE {
                        break;
                    }
                    out.push(e.discrete());
                }
                Err(err) if err.raw_os_error() == Some(libc::EINVAL) => break,
                Err(err) => return Err(err),
            }
        }
        Ok(out)
    }

    /// The discrete frame RATES offered for one format and size, as frames per
    /// second, highest first.
    ///
    /// The kernel reports INTERVALS -- 1/30 of a second -- and a settings page
    /// wants rates, so the reciprocal is taken here rather than in three
    /// callers. A zero numerator would be a driver reporting an infinite rate;
    /// it is skipped rather than divided by.
    pub fn frame_rates(&self, fourcc: u32, width: u32, height: u32) -> io::Result<Vec<u32>> {
        let mut out = Vec::new();
        for index in 0..MAX_ENUM {
            let mut e = FrmIvalEnum::new(index, fourcc, width, height);
            // SAFETY: `FrmIvalEnum` is the 52 bytes the ioctl encodes.
            match unsafe { ioctl(self.fd, abi::VIDIOC_ENUM_FRAMEINTERVALS, &mut e) } {
                Ok(()) => {
                    if e.type_ != abi::frm_type::DISCRETE {
                        break;
                    }
                    let iv = e.discrete();
                    if iv.numerator != 0 && iv.denominator != 0 {
                        out.push(iv.denominator / iv.numerator);
                    }
                }
                Err(err) if err.raw_os_error() == Some(libc::EINVAL) => break,
                Err(err) => return Err(err),
            }
        }
        out.sort_unstable_by(|a, b| b.cmp(a));
        out.dedup();
        Ok(out)
    }

    /// `VIDIOC_G_FMT`.
    pub fn get_format(&self, type_: u32) -> io::Result<PixFormat> {
        let mut f = Format::new(type_);
        // SAFETY: `Format` is the 208 bytes VIDIOC_G_FMT encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_G_FMT, &mut f) }?;
        Ok(f.pix())
    }

    /// `VIDIOC_S_FMT`, returning what the driver actually chose.
    ///
    /// THE RETURN VALUE IS THE POINT. `S_FMT` does not fail when it cannot give
    /// you what you asked for; it gives you the nearest thing it can and writes
    /// that back into the struct. A caller that ignores the reply and assumes
    /// 1280x720 because it asked for 1280x720 computes every stride and buffer
    /// size in the pipeline from a number the camera never agreed to.
    pub fn set_format(&self, type_: u32, want: &PixFormat) -> io::Result<PixFormat> {
        let mut f = Format::new(type_);
        f.set_pix(want);
        // SAFETY: `Format` is the 208 bytes VIDIOC_S_FMT encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_S_FMT, &mut f) }?;
        Ok(f.pix())
    }

    /// Ask for a frame rate, and report what was granted.
    ///
    /// Best-effort by design. A device with no `V4L2_CAP_TIMEPERFRAME` cannot
    /// be told a rate at all and answers `EINVAL` or silently ignores it, and
    /// neither is a reason to refuse to stream -- the camera simply runs at
    /// whatever it runs at. So the error is swallowed and the ACTUAL interval
    /// is read back, which is the only honest answer.
    pub fn set_rate(&self, type_: u32, fps: u32) -> io::Result<Option<u32>> {
        if fps == 0 {
            return Ok(None);
        }
        let mut parm = StreamParm::new(type_);
        let mut cp = abi::CaptureParm { timeperframe: Fract { numerator: 1, denominator: fps },
                                        ..Default::default() };
        parm.set_parm(&cp);
        // SAFETY: `StreamParm` is the 204 bytes VIDIOC_S_PARM encodes.
        let _ = unsafe { ioctl(self.fd, abi::VIDIOC_S_PARM, &mut parm) };

        let mut back = StreamParm::new(type_);
        // SAFETY: as above, for the read.
        unsafe { ioctl(self.fd, abi::VIDIOC_G_PARM, &mut back) }?;
        cp = back.parm();
        if cp.capability & abi::cap::TIMEPERFRAME == 0 {
            return Ok(None);
        }
        let iv = cp.timeperframe;
        if iv.numerator == 0 || iv.denominator == 0 {
            return Ok(None);
        }
        Ok(Some(iv.denominator / iv.numerator))
    }

    /// `VIDIOC_STREAMON`.
    pub fn stream_on(&self, type_: u32) -> io::Result<()> {
        let mut t = type_ as libc::c_int;
        // SAFETY: VIDIOC_STREAMON encodes `sizeof(int)`, which is what `t` is.
        unsafe { ioctl(self.fd, abi::VIDIOC_STREAMON, &mut t) }
    }

    /// `VIDIOC_STREAMOFF`.
    ///
    /// Returns every buffer to userspace, queued or in flight, and discards
    /// their contents. A caller that stops and restarts must re-queue all of
    /// them; it is a reset rather than a pause.
    pub fn stream_off(&self, type_: u32) -> io::Result<()> {
        let mut t = type_ as libc::c_int;
        // SAFETY: as above.
        unsafe { ioctl(self.fd, abi::VIDIOC_STREAMOFF, &mut t) }
    }

    /// `VIDIOC_REQBUFS`, returning the count the driver granted.
    ///
    /// Fewer than asked for is normal and not an error. Zero is how buffers are
    /// FREED -- the interface overloads the same call -- so a request for zero
    /// is the teardown path rather than a failure.
    pub fn request_buffers(&self, type_: u32, memory: u32, count: u32) -> io::Result<u32> {
        let mut r = abi::RequestBuffers {
            count,
            type_,
            memory,
            capabilities: 0,
            flags: 0,
            reserved: [0; 3],
        };
        // SAFETY: `RequestBuffers` is the 20 bytes VIDIOC_REQBUFS encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_REQBUFS, &mut r) }?;
        Ok(r.count)
    }

    /// `VIDIOC_QUERYBUF`.
    pub fn query_buffer(&self, type_: u32, memory: u32, index: u32) -> io::Result<abi::Buffer> {
        let mut b = abi::Buffer::new(type_, memory, index);
        // SAFETY: `Buffer` is the 88 bytes VIDIOC_QUERYBUF encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_QUERYBUF, &mut b) }?;
        Ok(b)
    }

    /// `VIDIOC_QBUF`.
    pub fn queue(&self, buf: &mut abi::Buffer) -> io::Result<()> {
        // SAFETY: `Buffer` is the 88 bytes VIDIOC_QBUF encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_QBUF, buf) }
    }

    /// `VIDIOC_DQBUF`.
    pub fn dequeue(&self, type_: u32, memory: u32) -> io::Result<abi::Buffer> {
        let mut b = abi::Buffer::new(type_, memory, 0);
        // SAFETY: `Buffer` is the 88 bytes VIDIOC_DQBUF encodes.
        unsafe { ioctl(self.fd, abi::VIDIOC_DQBUF, &mut b) }?;
        Ok(b)
    }
}

/// One entry from `VIDIOC_ENUM_FMT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatInfo {
    pub fourcc: u32,
    pub description: String,
    pub compressed: bool,
    /// The kernel is converting in software. Reported because a format that is
    /// free on paper and expensive in practice is worth knowing about before
    /// picking it.
    pub emulated: bool,
}

impl FormatInfo {
    pub fn name(&self) -> String {
        fourcc_name(self.fourcc)
    }
}

/// Which of the two directions a node is good for.
///
/// Both, for a loopback device: `v4l2loopback` without `exclusive_caps` reports
/// capture AND output on the same node, which is exactly the ambiguity the
/// module parameter exists to remove.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Direction {
    pub capture: bool,
    pub output: bool,
}

impl Direction {
    /// Read from the capability bits for THIS NODE, not for the device.
    pub fn of(cap: &Capability) -> Direction {
        let c = cap.node_caps();
        Direction {
            capture: c & abi::cap::VIDEO_CAPTURE != 0,
            output: c & abi::cap::VIDEO_OUTPUT != 0,
        }
    }
}

/// The buffer type for a direction.
pub fn buf_type_for(output: bool) -> u32 {
    if output {
        buf_type::VIDEO_OUTPUT
    } else {
        buf_type::VIDEO_CAPTURE
    }
}
