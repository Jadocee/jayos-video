//! The kernel ABI for V4L2 STREAMING: ioctl numbers, structs, constants.
//!
//! EVERY NUMBER HERE WAS COMPUTED, NOT REMEMBERED, for the reason
//! `jayos-hw`'s sibling `v4l2::abi` gives at length: `_IOWR` encodes
//! `sizeof(struct)` into the ioctl number, so a struct laid out differently
//! from the kernel's produces a number the kernel does not recognise. That is
//! the good failure. The bad one is a struct that is the right SIZE and the
//! wrong SHAPE, which the kernel accepts and fills in at the wrong offsets.
//!
//! A C program including `<linux/videodev2.h>` printed every `_IOWR`
//! expansion, every `sizeof`, and every `offsetof` below. The
//! `const _: () = assert!(...)` lines are that check made permanent: they fail
//! the build rather than the run.
//!
//! WHY THIS IS NOT `jayos_hw::v4l2::abi`
//!
//! The two sets do not overlap. That module carries the CONTROL ioctls --
//! `QUERY_EXT_CTRL`, `QUERYMENU`, `G/S_EXT_CTRLS` -- and this one carries the
//! STREAMING ioctls, and no number appears in both. Sharing them would mean
//! depending on `jayos-hw`, which links a bundled SQLite for an unrelated
//! binary's sake; the workspace's own header explains why that is the thing to
//! avoid. What is genuinely duplicated is the twenty lines of `Fd` guard and
//! `EINTR` retry in `query.rs`, and twenty lines is cheaper than the coupling.
//!
//! THE TWO ALIGNMENT TRAPS, both found by `offsetof` rather than by reading
//!
//!   * `struct v4l2_format` is 208 bytes and its `fmt` union starts at offset
//!     EIGHT, not four. The union contains `struct v4l2_window`, which holds a
//!     pointer, so the union is 8-aligned and four bytes of padding follow
//!     `type`. Transcribed naively as `{ u32, PixFormat }` -- every arm of
//!     which is `u32` -- Rust would place `pix` at offset 4 and make the whole
//!     thing 52 bytes. Wrong size AND wrong shape.
//!   * `struct v4l2_buffer` puts `timestamp` at offset 24, not 20, because
//!     `struct timeval` is 8-aligned on a 64-bit build. Four more bytes of
//!     padding, after `field`.
//!
//! And the near-miss that proves neither is a general rule:
//! `struct v4l2_streamparm`'s union really is at offset 4, because every arm of
//! THAT one is 4-aligned. Two unions, two answers, and the only way to know
//! which is which is to ask the compiler.
//!
//! SIXTY-FOUR BIT ONLY, DELIBERATELY
//!
//! `timeval` is two 64-bit words here. On a 32-bit build it is two 32-bit
//! words, `v4l2_buffer` is 68 bytes rather than 88, and every ioctl number
//! that embeds its size differs -- which the kernel handles through a
//! compat layer this code would have to know about. The size assertions below
//! fail the build on such a target rather than let it run, and the shell
//! this belongs to is x86_64 and aarch64 in practice.

/// SIXTY-FOUR BIT, ASSERTED RATHER THAN ASSUMED.
///
/// Every size below is an LP64 size, and the module header explains why a
/// 32-bit build would need a different set. This is the one line that turns
/// that from a paragraph into a build failure -- and it is not hypothetical
/// arithmetic: on a 32-bit target with glibc's `_TIME_BITS=64`,
/// `struct v4l2_buffer` is 76 bytes and `VIDIOC_QBUF` becomes `0xc04c560f`, a
/// number NO kernel implements. The compat layer knows 68 and the native layer
/// knows 88; 76 is nobody's, so the failure would be `ENOTTY` on every call
/// with nothing to say why.
const _: () = assert!(
    std::mem::size_of::<usize>() == 8,
    "this ABI is transcribed for 64-bit userspace (see the module header)"
);

// ── ioctl numbers ────────────────────────────────────────────────────────────

/// `VIDIOC_QUERYCAP` -- `_IOR('V', 0, struct v4l2_capability)`.
pub const VIDIOC_QUERYCAP: libc::c_ulong = 0x8068_5600;

/// `VIDIOC_ENUM_FMT` -- `_IOWR('V', 2, struct v4l2_fmtdesc)`.
pub const VIDIOC_ENUM_FMT: libc::c_ulong = 0xc040_5602;

/// `VIDIOC_G_FMT` -- `_IOWR('V', 4, struct v4l2_format)`.
pub const VIDIOC_G_FMT: libc::c_ulong = 0xc0d0_5604;

/// `VIDIOC_S_FMT` -- `_IOWR('V', 5, struct v4l2_format)`.
pub const VIDIOC_S_FMT: libc::c_ulong = 0xc0d0_5605;

/// `VIDIOC_TRY_FMT` -- `_IOWR('V', 64, struct v4l2_format)`.
///
/// The same negotiation as `S_FMT` without committing to it. Used to ask what
/// a device WOULD give before deciding whether to take it.
pub const VIDIOC_TRY_FMT: libc::c_ulong = 0xc0d0_5640;

/// `VIDIOC_REQBUFS` -- `_IOWR('V', 8, struct v4l2_requestbuffers)`.
pub const VIDIOC_REQBUFS: libc::c_ulong = 0xc014_5608;

/// `VIDIOC_QUERYBUF` -- `_IOWR('V', 9, struct v4l2_buffer)`.
pub const VIDIOC_QUERYBUF: libc::c_ulong = 0xc058_5609;

/// `VIDIOC_QBUF` -- `_IOWR('V', 15, struct v4l2_buffer)`.
pub const VIDIOC_QBUF: libc::c_ulong = 0xc058_560f;

/// `VIDIOC_DQBUF` -- `_IOWR('V', 17, struct v4l2_buffer)`.
pub const VIDIOC_DQBUF: libc::c_ulong = 0xc058_5611;

/// `VIDIOC_STREAMON` -- `_IOW('V', 18, int)`.
pub const VIDIOC_STREAMON: libc::c_ulong = 0x4004_5612;

/// `VIDIOC_STREAMOFF` -- `_IOW('V', 19, int)`.
///
/// Returns every buffer to the caller, queued or not, and drops whatever the
/// driver had in flight. It is the reset, not just the stop.
pub const VIDIOC_STREAMOFF: libc::c_ulong = 0x4004_5613;

/// `VIDIOC_G_PARM` -- `_IOWR('V', 21, struct v4l2_streamparm)`.
pub const VIDIOC_G_PARM: libc::c_ulong = 0xc0cc_5615;

/// `VIDIOC_S_PARM` -- `_IOWR('V', 22, struct v4l2_streamparm)`.
///
/// How a frame RATE is asked for. The format ioctls carry width, height and
/// fourcc and no rate at all, which is the single most surprising thing about
/// the interface.
pub const VIDIOC_S_PARM: libc::c_ulong = 0xc0cc_5616;

/// `VIDIOC_ENUM_FRAMESIZES` -- `_IOWR('V', 74, struct v4l2_frmsizeenum)`.
pub const VIDIOC_ENUM_FRAMESIZES: libc::c_ulong = 0xc02c_564a;

/// `VIDIOC_ENUM_FRAMEINTERVALS` -- `_IOWR('V', 75, struct v4l2_frmivalenum)`.
pub const VIDIOC_ENUM_FRAMEINTERVALS: libc::c_ulong = 0xc034_564b;

// ── enums the kernel counts from zero ────────────────────────────────────────

/// `enum v4l2_buf_type`.
pub mod buf_type {
    pub const VIDEO_CAPTURE: u32 = 1;
    pub const VIDEO_OUTPUT: u32 = 2;
    pub const VIDEO_CAPTURE_MPLANE: u32 = 9;
    pub const VIDEO_OUTPUT_MPLANE: u32 = 10;
}

/// `enum v4l2_memory`.
pub mod memory {
    pub const MMAP: u32 = 1;
    pub const USERPTR: u32 = 2;
    pub const DMABUF: u32 = 4;
}

/// `enum v4l2_field`.
///
/// `NONE` means progressive -- one frame, not two interlaced halves. Every
/// webcam is progressive; `ANY` is what you send when you do not care and want
/// the driver to pick.
pub mod field {
    pub const ANY: u32 = 0;
    pub const NONE: u32 = 1;
    pub const INTERLACED: u32 = 4;
}

/// `enum v4l2_colorspace`, and its two companions.
///
/// These are what say whether the Y'CbCr coming off the sensor is BT.601 or
/// BT.709 and whether it is full-range or studio-range. Getting them wrong is
/// not a crash; it is a picture with grey blacks or crushed shadows, which is
/// why they are read rather than assumed.
pub mod colorspace {
    pub const DEFAULT: u32 = 0;
    pub const SMPTE170M: u32 = 1;
    pub const REC709: u32 = 3;
    pub const JPEG: u32 = 7;
    pub const SRGB: u32 = 8;
}

pub mod quantization {
    pub const DEFAULT: u32 = 0;
    pub const FULL_RANGE: u32 = 1;
    pub const LIM_RANGE: u32 = 2;
}

pub mod ycbcr_enc {
    pub const DEFAULT: u32 = 0;
    pub const E601: u32 = 1;
    pub const E709: u32 = 2;
}

/// `V4L2_CAP_*`, the capability bits.
///
/// `DEVICE_CAPS` is the one that matters and the one most code forgets:
/// when it is set, `capabilities` describes the whole physical DEVICE and
/// `device_caps` describes THIS NODE. A camera that also exposes a metadata
/// node reports `VIDEO_CAPTURE` in `capabilities` on both, so a check against
/// the wrong field opens the metadata node and waits forever for a picture.
pub mod cap {
    pub const VIDEO_CAPTURE: u32 = 0x0000_0001;
    pub const VIDEO_OUTPUT: u32 = 0x0000_0002;
    pub const READWRITE: u32 = 0x0100_0000;
    pub const STREAMING: u32 = 0x0400_0000;
    pub const META_CAPTURE: u32 = 0x0080_0000;
    pub const DEVICE_CAPS: u32 = 0x8000_0000;
    pub const TIMEPERFRAME: u32 = 0x0000_1000;
}

/// `V4L2_BUF_FLAG_*`.
pub mod buf_flag {
    pub const MAPPED: u32 = 0x0000_0001;
    pub const QUEUED: u32 = 0x0000_0002;
    pub const DONE: u32 = 0x0000_0004;
    pub const KEYFRAME: u32 = 0x0000_0008;
    /// The driver could not fill this buffer. The frame is rubbish; the buffer
    /// still has to be re-queued.
    pub const ERROR: u32 = 0x0000_0040;
    pub const TIMESTAMP_MONOTONIC: u32 = 0x0000_2000;
}

/// `V4L2_FMT_FLAG_*`.
pub mod fmt_flag {
    /// The format is compressed -- MJPEG, H.264. A frame in one of these is not
    /// pixels until something decodes it.
    pub const COMPRESSED: u32 = 0x0000_0001;
    /// The kernel is converting in software. Cheap for the driver to claim and
    /// expensive for the machine to honour.
    pub const EMULATED: u32 = 0x0000_0002;
}

/// `V4L2_FRMSIZE_TYPE_*` and `V4L2_FRMIVAL_TYPE_*`.
pub mod frm_type {
    pub const DISCRETE: u32 = 1;
    pub const CONTINUOUS: u32 = 2;
    pub const STEPWISE: u32 = 3;
}

/// `v4l2_fourcc(a, b, c, d)`, which is the macro and not a table.
///
/// A `const fn` rather than a list of literals because the macro is four
/// characters in a `u32` and writing `0x5659_5559` instead of `fourcc(b"YUYV")`
/// is how the sibling module's infrared detection came to carry a code that was
/// wrong -- and how its test came to build the same wrong value and agree.
pub const fn fourcc(code: &[u8; 4]) -> u32 {
    (code[0] as u32) | ((code[1] as u32) << 8) | ((code[2] as u32) << 16) | ((code[3] as u32) << 24)
}

/// Render a fourcc back to its four characters, for messages.
///
/// Non-printable bytes become `?`: a driver may report a code that is not four
/// ASCII characters, and a diagnostic that pastes raw bytes into a terminal is
/// how a control sequence reaches it.
pub fn fourcc_name(v: u32) -> String {
    (0..4)
        .map(|i| {
            let b = ((v >> (8 * i)) & 0xff) as u8;
            if b.is_ascii_graphic() || b == b' ' {
                b as char
            } else {
                '?'
            }
        })
        .collect()
}

/// The pixel formats named anywhere in this crate.
///
/// Computed by the macro above, so `YU12` and `YV12` -- which differ by one
/// character and swap the two chroma planes -- cannot be transposed by a typo
/// in a hex literal that nothing would catch.
pub mod pix {
    use super::fourcc;
    pub const YUYV: u32 = fourcc(b"YUYV");
    pub const UYVY: u32 = fourcc(b"UYVY");
    pub const NV12: u32 = fourcc(b"NV12");
    pub const NV21: u32 = fourcc(b"NV21");
    /// Planar YUV 4:2:0, U before V. The kernel calls it `V4L2_PIX_FMT_YUV420`.
    pub const YU12: u32 = fourcc(b"YU12");
    /// The same planes, V before U. `V4L2_PIX_FMT_YVU420`.
    pub const YV12: u32 = fourcc(b"YV12");
    pub const MJPG: u32 = fourcc(b"MJPG");
    pub const JPEG: u32 = fourcc(b"JPEG");
    pub const RGB24: u32 = fourcc(b"RGB3");
    pub const BGR24: u32 = fourcc(b"BGR3");
    pub const GREY: u32 = fourcc(b"GREY");
}

const _: () = assert!(pix::YUYV == 0x5659_5559, "computed from the fourcc macro");
const _: () = assert!(pix::NV12 == 0x3231_564e, "computed from the fourcc macro");
const _: () = assert!(pix::MJPG == 0x4750_4a4d, "computed from the fourcc macro");
const _: () = assert!(pix::YU12 == 0x3231_5559, "YU12 and YV12 differ by one byte");
const _: () = assert!(pix::YV12 == 0x3231_5659, "YU12 and YV12 differ by one byte");

// ── structs ──────────────────────────────────────────────────────────────────

/// `struct v4l2_capability`, 104 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Capability {
    pub driver: [u8; 16],
    pub card: [u8; 32],
    pub bus_info: [u8; 32],
    pub version: u32,
    pub capabilities: u32,
    pub device_caps: u32,
    pub reserved: [u32; 3],
}

const _: () = assert!(
    std::mem::size_of::<Capability>() == 104,
    "VIDIOC_QUERYCAP encodes 104 as the size of this struct"
);

impl Capability {
    /// The capability bits that describe THIS NODE.
    ///
    /// `device_caps` when the driver says it filled it in, `capabilities`
    /// otherwise -- which is the pre-3.3 kernel case and also every driver that
    /// never adopted the newer field.
    pub fn node_caps(&self) -> u32 {
        if self.capabilities & cap::DEVICE_CAPS != 0 {
            self.device_caps
        } else {
            self.capabilities
        }
    }
}

/// `struct v4l2_fmtdesc`, 64 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FmtDesc {
    pub index: u32,
    pub type_: u32,
    pub flags: u32,
    pub description: [u8; 32],
    pub pixelformat: u32,
    pub mbus_code: u32,
    pub reserved: [u32; 3],
}

const _: () = assert!(
    std::mem::size_of::<FmtDesc>() == 64,
    "VIDIOC_ENUM_FMT encodes 64 as the size of this struct"
);

/// `struct v4l2_pix_format`, 48 bytes.
///
/// The trailing three fields are a union in the header (`ycbcr_enc` and
/// `hsv_enc` share four bytes). Flattened to the Y'CbCr arm, because a webcam
/// does not emit HSV and the size is the same either way.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PixFormat {
    pub width: u32,
    pub height: u32,
    pub pixelformat: u32,
    pub field: u32,
    pub bytesperline: u32,
    pub sizeimage: u32,
    pub colorspace: u32,
    pub priv_: u32,
    pub flags: u32,
    pub ycbcr_enc: u32,
    pub quantization: u32,
    pub xfer_func: u32,
}

const _: () = assert!(std::mem::size_of::<PixFormat>() == 48, "struct v4l2_pix_format is 48 bytes");

/// `struct v4l2_format`, 208 bytes, with its union at offset EIGHT.
///
/// THE PADDING IS EXPLICIT AND MUST BE. See the module header: the union is
/// 8-aligned because one of its arms holds a pointer, and every arm this code
/// touches is 4-aligned, so nothing about the Rust declaration would produce
/// that alignment on its own. `_pad` is the four bytes the C compiler inserts;
/// `raw` is the union as bytes, sized so the whole is 208.
///
/// Bytes rather than a Rust union because only one arm is ever read here and a
/// `union` would need `unsafe` at each access to say so.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Format {
    pub type_: u32,
    _pad: u32,
    raw: [u8; 200],
}

const _: () = assert!(
    std::mem::size_of::<Format>() == 208,
    "VIDIOC_S_FMT encodes 208 as the size of this struct"
);
const _: () = assert!(
    std::mem::offset_of!(Format, raw) == 8,
    "the fmt union starts at offset 8, not 4 (see the module header)"
);

impl Format {
    /// An empty `v4l2_format` for `type_`.
    pub fn new(type_: u32) -> Format {
        Format { type_, _pad: 0, raw: [0; 200] }
    }

    /// The `fmt.pix` arm.
    pub fn pix(&self) -> PixFormat {
        let mut out = PixFormat::default();
        // SAFETY: `PixFormat` is 48 bytes of plain `u32`s with no padding and
        // no invalid bit patterns, and `raw` is 200 bytes, so the read is in
        // bounds and every result is a valid `PixFormat`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.raw.as_ptr(),
                (&mut out as *mut PixFormat).cast::<u8>(),
                std::mem::size_of::<PixFormat>(),
            );
        }
        out
    }

    pub fn set_pix(&mut self, pix: &PixFormat) {
        self.raw = [0; 200];
        // SAFETY: as above, in the other direction.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (pix as *const PixFormat).cast::<u8>(),
                self.raw.as_mut_ptr(),
                std::mem::size_of::<PixFormat>(),
            );
        }
    }
}

/// `struct v4l2_requestbuffers`, 20 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct RequestBuffers {
    pub count: u32,
    pub type_: u32,
    pub memory: u32,
    pub capabilities: u32,
    pub flags: u8,
    pub reserved: [u8; 3],
}

const _: () = assert!(
    std::mem::size_of::<RequestBuffers>() == 20,
    "VIDIOC_REQBUFS encodes 20 as the size of this struct"
);

/// `struct timeval` as a 64-bit build lays it out: two 64-bit words.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TimeVal {
    pub tv_sec: i64,
    pub tv_usec: i64,
}

const _: () = assert!(std::mem::size_of::<TimeVal>() == 16, "64-bit struct timeval");

/// `struct v4l2_timecode`, 16 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct TimeCode {
    pub type_: u32,
    pub flags: u32,
    pub frames: u8,
    pub seconds: u8,
    pub minutes: u8,
    pub hours: u8,
    pub userbits: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<TimeCode>() == 16, "struct v4l2_timecode");

/// `struct v4l2_buffer`, 88 bytes, with `timestamp` at offset 24.
///
/// `_pad` is the four bytes between `field` and `timestamp` that the C
/// compiler inserts to 8-align `struct timeval`. `m` is the union -- an
/// `offset`, a `userptr`, a `planes` pointer or an `fd` -- held as eight bytes
/// because only the `offset` arm is used and only in one place.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct Buffer {
    pub index: u32,
    pub type_: u32,
    pub bytesused: u32,
    pub flags: u32,
    pub field: u32,
    _pad: u32,
    pub timestamp: TimeVal,
    pub timecode: TimeCode,
    pub sequence: u32,
    pub memory: u32,
    pub m: [u8; 8],
    pub length: u32,
    pub reserved2: u32,
    pub request_fd: i32,
}

const _: () = assert!(
    std::mem::size_of::<Buffer>() == 88,
    "VIDIOC_QBUF encodes 88 as the size of this struct"
);
// EVERY FIELD AFTER THE FIRST HOLE, not just the two either side of it.
//
// The size assertion alone does not catch the failure this file exists to
// prevent: a struct can be 88 bytes with its fields at the wrong offsets, and
// the kernel accepts that one and fills it in wrongly. `timestamp` and `m` were
// pinned because they sit next to the two padding holes; the four between them
// are pinned because they are what a mis-transcription actually moves.
const _: () = assert!(
    std::mem::offset_of!(Buffer, timestamp) == 24,
    "timestamp is at 24, not 20, because struct timeval is 8-aligned"
);
const _: () = assert!(std::mem::offset_of!(Buffer, timecode) == 40, "timecode follows timestamp");
const _: () = assert!(std::mem::offset_of!(Buffer, sequence) == 56, "sequence follows timecode");
const _: () = assert!(std::mem::offset_of!(Buffer, memory) == 60, "memory follows sequence");
const _: () = assert!(std::mem::offset_of!(Buffer, m) == 64, "the m union is at 64");
const _: () = assert!(std::mem::offset_of!(Buffer, length) == 72, "length follows the m union");

impl Buffer {
    pub fn new(type_: u32, memory: u32, index: u32) -> Buffer {
        Buffer {
            index,
            type_,
            bytesused: 0,
            flags: 0,
            field: 0,
            _pad: 0,
            timestamp: TimeVal::default(),
            timecode: TimeCode::default(),
            sequence: 0,
            memory,
            m: [0; 8],
            length: 0,
            reserved2: 0,
            request_fd: 0,
        }
    }

    /// The `m.offset` arm: where in the device's memory this buffer starts,
    /// which is what `mmap`'s offset argument wants.
    pub fn mem_offset(&self) -> u32 {
        u32::from_ne_bytes([self.m[0], self.m[1], self.m[2], self.m[3]])
    }
}

/// `struct v4l2_fract`, 8 bytes. A frame INTERVAL, so 1/30 is thirty per second.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Fract {
    pub numerator: u32,
    pub denominator: u32,
}

const _: () = assert!(std::mem::size_of::<Fract>() == 8, "struct v4l2_fract");

/// `struct v4l2_streamparm`, 204 bytes, with its union at offset FOUR.
///
/// Four, not eight, and that is not an inconsistency to paper over: every arm
/// of THIS union is 4-aligned, so the compiler had no reason to pad. The
/// difference from `Format` above is the whole argument for computing rather
/// than assuming.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct StreamParm {
    pub type_: u32,
    raw: [u8; 200],
}

const _: () = assert!(
    std::mem::size_of::<StreamParm>() == 204,
    "VIDIOC_S_PARM encodes 204 as the size of this struct"
);
const _: () = assert!(
    std::mem::offset_of!(StreamParm, raw) == 4,
    "this union really is at offset 4, unlike v4l2_format's"
);

/// `struct v4l2_captureparm`, 40 bytes. The first arm of the union above.
///
/// `v4l2_outputparm` is the same size with the same two leading fields and
/// `timeperframe` at the same offset, so one struct serves both directions.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub struct CaptureParm {
    pub capability: u32,
    pub capturemode: u32,
    pub timeperframe: Fract,
    pub extendedmode: u32,
    pub readbuffers: u32,
    pub reserved: [u32; 4],
}

const _: () = assert!(
    std::mem::size_of::<CaptureParm>() == 40,
    "struct v4l2_captureparm is 40 bytes, as is v4l2_outputparm"
);

impl StreamParm {
    pub fn new(type_: u32) -> StreamParm {
        StreamParm { type_, raw: [0; 200] }
    }

    pub fn parm(&self) -> CaptureParm {
        let mut out = CaptureParm::default();
        // SAFETY: 40 bytes of plain `u32` read out of a 200-byte array.
        unsafe {
            std::ptr::copy_nonoverlapping(
                self.raw.as_ptr(),
                (&mut out as *mut CaptureParm).cast::<u8>(),
                std::mem::size_of::<CaptureParm>(),
            );
        }
        out
    }

    pub fn set_parm(&mut self, parm: &CaptureParm) {
        self.raw = [0; 200];
        // SAFETY: as above, in the other direction.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (parm as *const CaptureParm).cast::<u8>(),
                self.raw.as_mut_ptr(),
                std::mem::size_of::<CaptureParm>(),
            );
        }
    }
}

/// `struct v4l2_frmsizeenum`, 44 bytes.
///
/// The union is `discrete` (two `u32`) or `stepwise` (six `u32`), at offset 12,
/// and 12 + 24 + 8 of reserved is the 44. Held as the larger arm with the
/// smaller read out of its front, which is what the discrete case is.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FrmSizeEnum {
    pub index: u32,
    pub pixel_format: u32,
    pub type_: u32,
    pub stepwise: [u32; 6],
    pub reserved: [u32; 2],
}

const _: () = assert!(
    std::mem::size_of::<FrmSizeEnum>() == 44,
    "VIDIOC_ENUM_FRAMESIZES encodes 44 as the size of this struct"
);

impl FrmSizeEnum {
    pub fn new(index: u32, pixel_format: u32) -> FrmSizeEnum {
        FrmSizeEnum { index, pixel_format, type_: 0, stepwise: [0; 6], reserved: [0; 2] }
    }

    /// The `discrete` arm: width and height.
    pub fn discrete(&self) -> (u32, u32) {
        (self.stepwise[0], self.stepwise[1])
    }

    /// The `stepwise` arm: min, max and step for each axis.
    pub fn stepwise_wh(&self) -> (u32, u32, u32, u32, u32, u32) {
        (
            self.stepwise[0],
            self.stepwise[1],
            self.stepwise[2],
            self.stepwise[3],
            self.stepwise[4],
            self.stepwise[5],
        )
    }
}

/// `struct v4l2_frmivalenum`, 52 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct FrmIvalEnum {
    pub index: u32,
    pub pixel_format: u32,
    pub width: u32,
    pub height: u32,
    pub type_: u32,
    pub stepwise: [u32; 6],
    pub reserved: [u32; 2],
}

const _: () = assert!(
    std::mem::size_of::<FrmIvalEnum>() == 52,
    "VIDIOC_ENUM_FRAMEINTERVALS encodes 52 as the size of this struct"
);

impl FrmIvalEnum {
    pub fn new(index: u32, pixel_format: u32, width: u32, height: u32) -> FrmIvalEnum {
        FrmIvalEnum {
            index,
            pixel_format,
            width,
            height,
            type_: 0,
            stepwise: [0; 6],
            reserved: [0; 2],
        }
    }

    /// The `discrete` arm: a `v4l2_fract` interval.
    pub fn discrete(&self) -> Fract {
        Fract { numerator: self.stepwise[0], denominator: self.stepwise[1] }
    }
}

/// A NUL-terminated fixed array as the kernel writes them.
///
/// The same five lines as `jayos_hw::v4l2::abi::c_name`, and duplicated rather
/// than depended on for the reason in the module header.
pub fn c_name(raw: &[u8]) -> String {
    let end = raw.iter().position(|&b| b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).trim().to_owned()
}
