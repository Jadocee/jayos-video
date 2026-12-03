//! Whether a camera node is an infrared sensor: what face unlock looks for,
//! and what the camera effects and the look at the screen must not take for
//! the webcam.
//!
//! ONE LIST FOR BOTH. `jayos-camera ir` finds the infrared camera face unlock
//! is given, and `jayos-video`'s chooser picks the camera the effects read and
//! the look opens. The chooser took the first node with a format it can
//! decode, and GREY is one, so where a laptop's Windows Hello camera came
//! before its webcam -- the Surface Laptop Studio 2's are two interfaces of
//! one USB camera, `045e:0c53` (linux-hardware.org probe dc4244caae, read)
//! -- the effects would have published the infrared picture. The
//! list was `jayos-camera`'s; it is here so the two cannot disagree about
//! which node is which. The jayos-video package, where the chooser went with
//! the rest of the camera effects, carries its own copy of this file as
//! `src/support/infrared.rs`, so a change here is a change there too.
//!
//! `Z16` and the other depth formats are deliberately absent: depth data is
//! not a greyscale image of a face, and a node publishing only it is not
//! something to point a recogniser at.

/// The formats an infrared sensor advertises.
///
/// Every one is a bare greyscale format. A node whose list contains anything
/// else -- MJPG, YUYV, NV12 -- is the colour sensor. `GREY` is what the
/// overwhelming majority report; the rest are here because a sensor reporting
/// `Y16` and nothing else is no less infrared for it, and because an external
/// module is far likelier than a laptop's built-in sensor to report one of the
/// deeper or interleaved ones.
///
/// AN EXPLICIT LIST, NOT A PATTERN. "Y followed by digits" would be shorter
/// and would be wrong: `YU12` and `YV16` are YUV 4:2:0 and 4:2:2, which are
/// colour, and a rule that swept them in would point a face recogniser at the
/// colour sensor -- the exact mistake this whole section exists to avoid.
///
/// FOUR BYTES, NOT A TRIMMED STRING, and that is the whole point. These are
/// the characters `v4l2_fourcc` is given in `include/uapi/linux/videodev2.h`,
/// copied from lines 599-614 and 810-811, so the only spelling here is the
/// kernel's own. Written as trimmed strings instead, this list carried `Y8 I`
/// for `V4L2_PIX_FMT_Y8I` -- which is `('Y','8','I',' ')` and trims to `Y8I`,
/// so the entry matched nothing, and the test that was supposed to catch that
/// built its expected value from the same wrong tuple and agreed with it.
pub const GREYSCALE_FOURCCS: [[u8; 4]; 13] = [
    *b"GREY", // 8-bit greyscale, and what nearly every IR sensor reports
    *b"Y04 ", *b"Y06 ", *b"Y10 ", *b"Y12 ", *b"Y14 ", *b"Y16 ", *b"Y10B", // Y10BPACK
    *b"Y10P", *b"Y12P", *b"Y14P", // MIPI packed
    *b"Y8I ", *b"Y12I", // L/R interleaved, as depth modules publish
];

/// Whether one fourcc, as the kernel reports it, is a greyscale one.
pub fn is_greyscale(fourcc: u32) -> bool {
    GREYSCALE_FOURCCS.iter().any(|c| u32::from_le_bytes(*c) == fourcc)
}

/// Whether a node's formats are an infrared sensor's: EVERY format
/// greyscale, and at least one. "At least one" is not pedantry: a node that
/// enumerated nothing -- a metadata node, or one that answered `EINVAL` at
/// once -- satisfies "all of them are greyscale" vacuously.
pub fn looks_infrared(fourccs: &[u32]) -> bool {
    !fourccs.is_empty() && fourccs.iter().all(|f| is_greyscale(*f))
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn fcc(c: &[u8; 4]) -> u32 {
        u32::from_le_bytes(*c)
    }

    #[test]
    fn grey_is_the_kernels_fourcc() {
        assert_eq!(fcc(b"GREY"), 0x5945_5247, "V4L2_PIX_FMT_GREY");
        assert!(is_greyscale(0x5945_5247));
    }

    #[test]
    fn an_ir_node_is_all_greyscale_and_a_webcam_is_not() {
        assert!(looks_infrared(&[fcc(b"GREY")]), "a Windows Hello node");
        assert!(looks_infrared(&[fcc(b"GREY"), fcc(b"Y10 ")]), "two depths of grey");
        assert!(!looks_infrared(&[fcc(b"YUYV"), fcc(b"MJPG")]), "a webcam");
        assert!(
            !looks_infrared(&[fcc(b"GREY"), fcc(b"YUYV")]),
            "a colour camera that also offers grey"
        );
        assert!(!looks_infrared(&[]), "nothing enumerated is not a sensor");
        assert!(!looks_infrared(&[fcc(b"Z16 ")]), "depth alone is not a face");
    }

    #[test]
    fn the_packed_and_interleaved_ones_keep_their_trailing_space() {
        assert!(is_greyscale(fcc(b"Y8I ")));
        assert!(!is_greyscale(fcc(b"Y8I\0")));
    }
}
