//! What the format conversions must be true of.
//!
//! These need no camera, which is the point: the build machine has none, and a
//! conversion that is only exercised against whatever webcam the author owned
//! is a conversion that is right about one webcam. Every case below is
//! synthetic and every expectation is arithmetic.
//!
//! THE PROPERTY THAT MATTERS MOST is the 4:2:2 round trip being EXACTLY the
//! identity. YUYV in, planar, YUYV out, byte for byte. If that ever fails, the
//! pipeline is degrading a picture it was asked to leave alone -- someone who
//! turns every effect off should get their camera back untouched, and that is
//! a thing to assert rather than to hope for.

use jayos_video::pixel::{self, Frame, PixelError, NEUTRAL};
use jayos_video::v4l2::abi::pix;

/// A deterministic picture with structure in it.
///
/// Not random and not flat: a gradient plus a hard edge, so a conversion that
/// drops a column, swaps a plane or averages the wrong pair of samples changes
/// the answer. A flat grey frame passes almost any broken conversion.
fn picture(w: usize, h: usize) -> Frame {
    let cw = w / 2;
    let mut f = Frame::blank(w, h);
    for row in 0..h {
        for x in 0..w {
            f.y[row * w + x] = ((x * 7 + row * 13) % 256) as u8;
        }
        for x in 0..cw {
            f.u[row * cw + x] = ((x * 3 + row * 5) % 256) as u8;
            f.v[row * cw + x] = ((x * 11 + row * 2 + 64) % 256) as u8;
        }
    }
    f
}

#[test]
fn yuyv_round_trip_is_exact() {
    let want = picture(16, 8);
    let mut bytes = Vec::new();
    pixel::encode(pix::YUYV, &want, &mut bytes).unwrap();
    assert_eq!(bytes.len(), 16 * 8 * 2);

    let mut back = Frame::blank(2, 2);
    pixel::decode(pix::YUYV, 16, 8, &bytes, &mut back).unwrap();
    assert_eq!(back, want, "4:2:2 through the pipeline must be lossless");
}

#[test]
fn uyvy_round_trip_is_exact() {
    let want = picture(16, 8);
    let mut bytes = Vec::new();
    pixel::encode(pix::UYVY, &want, &mut bytes).unwrap();
    let mut back = Frame::blank(2, 2);
    pixel::decode(pix::UYVY, 16, 8, &bytes, &mut back).unwrap();
    assert_eq!(back, want);
}

#[test]
fn yuyv_and_uyvy_are_the_same_picture_shuffled() {
    // The two formats carry identical information in a different byte order.
    // Encoding one picture as both and decoding each must give the picture
    // back -- and the BYTES must differ, or the two code paths are the same
    // path and one of them is untested.
    let want = picture(8, 4);
    let (mut a, mut b) = (Vec::new(), Vec::new());
    pixel::encode(pix::YUYV, &want, &mut a).unwrap();
    pixel::encode(pix::UYVY, &want, &mut b).unwrap();
    assert_ne!(a, b, "YUYV and UYVY must not produce identical bytes");
    assert_eq!(a.len(), b.len());

    let mut f = Frame::blank(2, 2);
    pixel::decode(pix::YUYV, 8, 4, &a, &mut f).unwrap();
    assert_eq!(f, want);
    pixel::decode(pix::UYVY, 8, 4, &b, &mut f).unwrap();
    assert_eq!(f, want);
}

#[test]
fn yu12_and_yv12_swap_the_chroma_planes() {
    // One character apart in the fourcc, and getting it wrong turns faces blue.
    // Decoding the SAME bytes as each must give frames whose u and v are
    // exchanged.
    let src: Vec<u8> = (0..(8 * 4 + 4 * 2 * 2)).map(|i| (i % 251) as u8).collect();
    let mut a = Frame::blank(2, 2);
    let mut b = Frame::blank(2, 2);
    pixel::decode(pix::YU12, 8, 4, &src, &mut a).unwrap();
    pixel::decode(pix::YV12, 8, 4, &src, &mut b).unwrap();
    assert_eq!(a.y, b.y, "the luma plane is in the same place in both");
    assert_eq!(a.u, b.v);
    assert_eq!(a.v, b.u);
    assert_ne!(a.u, a.v, "the fixture must have distinguishable planes");
}

#[test]
fn nv12_and_nv21_swap_the_interleaved_chroma() {
    let src: Vec<u8> = (0..(8 * 4 * 3 / 2)).map(|i| (i % 251) as u8).collect();
    let mut a = Frame::blank(2, 2);
    let mut b = Frame::blank(2, 2);
    pixel::decode(pix::NV12, 8, 4, &src, &mut a).unwrap();
    pixel::decode(pix::NV21, 8, 4, &src, &mut b).unwrap();
    assert_eq!(a.u, b.v);
    assert_eq!(a.v, b.u);
}

#[test]
fn four_two_zero_upsamples_by_duplicating_rows() {
    // Chroma row n serves luma rows 2n and 2n+1. Asserted rather than assumed,
    // because the alternative -- an interpolation -- would make this test fail
    // and is a change worth noticing.
    let src: Vec<u8> = (0..(4 * 4 * 3 / 2)).map(|i| (i % 251) as u8).collect();
    let mut f = Frame::blank(2, 2);
    pixel::decode(pix::YU12, 4, 4, &src, &mut f).unwrap();
    let cw = 2;
    assert_eq!(f.u[0..cw], f.u[cw..cw * 2], "rows 0 and 1 share a chroma row");
    assert_eq!(f.u[cw * 2..cw * 3], f.u[cw * 3..cw * 4], "rows 2 and 3 too");
    assert_ne!(f.u[0..cw], f.u[cw * 2..cw * 3], "but rows 0 and 2 do not");
}

#[test]
fn grey_has_no_colour() {
    let src: Vec<u8> = (0..32).map(|i| i as u8).collect();
    let mut f = Frame::blank(2, 2);
    pixel::decode(pix::GREY, 8, 4, &src, &mut f).unwrap();
    assert_eq!(f.y, src);
    assert!(f.u.iter().all(|&c| c == NEUTRAL), "a monochrome frame is neutral, not black");
    assert!(f.v.iter().all(|&c| c == NEUTRAL));
}

#[test]
fn rgb_round_trips_within_the_error_of_four_two_two() {
    // Not exact, and cannot be: RGB is 4:4:4 and the pipeline is 4:2:2, so two
    // horizontally adjacent pixels of different colour share one chroma sample
    // on the way in. The test asserts the error is SMALL rather than zero, and
    // the bound is what a chroma average of two neighbours can cost.
    let w = 16;
    let h = 4;
    let mut src = vec![0u8; w * h * 3];
    for row in 0..h {
        for x in 0..w {
            let p = (row * w + x) * 3;
            src[p] = (x * 16) as u8;
            src[p + 1] = (row * 60) as u8;
            src[p + 2] = 255 - (x * 16) as u8;
        }
    }
    let mut f = Frame::blank(2, 2);
    pixel::decode(pix::RGB24, w, h, &src, &mut f).unwrap();
    let mut back = Vec::new();
    pixel::encode(pix::RGB24, &f, &mut back).unwrap();

    let worst = src.iter().zip(&back).map(|(a, b)| (*a as i32 - *b as i32).abs()).max().unwrap();
    assert!(worst <= 24, "worst channel error was {worst}, which is more than 4:2:2 explains");
}

#[test]
fn bgr_is_rgb_with_the_ends_swapped() {
    let w = 8;
    let h = 2;
    let mut rgb = vec![0u8; w * h * 3];
    for i in 0..(w * h) {
        rgb[i * 3] = (i * 9) as u8;
        rgb[i * 3 + 1] = (i * 5) as u8;
        rgb[i * 3 + 2] = (i * 17) as u8;
    }
    let bgr: Vec<u8> = rgb.chunks(3).flat_map(|p| [p[2], p[1], p[0]]).collect();

    let mut a = Frame::blank(2, 2);
    let mut b = Frame::blank(2, 2);
    pixel::decode(pix::RGB24, w, h, &rgb, &mut a).unwrap();
    pixel::decode(pix::BGR24, w, h, &bgr, &mut b).unwrap();
    assert_eq!(a, b, "the same picture in two byte orders is one picture");
}

#[test]
fn the_colour_matrix_agrees_with_bt601() {
    // Asserted against the PUBLISHED FORMULA evaluated in floating point, not
    // against numbers remembered and typed in. The first draft of this test
    // asserted Cb=84 for pure red; the correct value is 84.97, which rounds to
    // 85, and the implementation was right. A test whose expectations come from
    // the same place as the code -- or from the author's memory -- agrees with
    // whatever it is given.
    fn reference(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
        let (r, g, b) = (r as f64, g as f64, b as f64);
        (
            0.299 * r + 0.587 * g + 0.114 * b,
            -0.168736 * r - 0.331264 * g + 0.5 * b + 128.0,
            0.5 * r - 0.418688 * g - 0.081312 * b + 128.0,
        )
    }

    // Every fifth value on each axis: 140k colours, enough to find a wrong
    // coefficient and quick enough to run on every build.
    let mut worst = 0.0f64;
    for r in (0..=255u16).step_by(5) {
        for g in (0..=255u16).step_by(5) {
            for b in (0..=255u16).step_by(5) {
                let (r, g, b) = (r as u8, g as u8, b as u8);
                let got = pixel::rgb_to_ycbcr(r, g, b);
                let want = reference(r, g, b);
                // The reference is clamped the same way the implementation is:
                // pure red's Cr is 255.5, and a byte cannot hold it.
                let want =
                    (want.0.clamp(0.0, 255.0), want.1.clamp(0.0, 255.0), want.2.clamp(0.0, 255.0));
                for (a, b) in
                    [(got.0 as f64, want.0), (got.1 as f64, want.1), (got.2 as f64, want.2)]
                {
                    worst = worst.max((a - b).abs());
                }
            }
        }
    }
    // One step. That is what sixteen bits of fraction and a round-half-up buys,
    // and anything larger means a coefficient is wrong rather than rounded.
    assert!(worst <= 1.0, "the fixed-point matrix is {worst} off the published one");

    // And the values that must be EXACT, because they are the ones a person
    // would notice: greys carry no colour difference at either end.
    assert_eq!(pixel::rgb_to_ycbcr(0, 0, 0), (0, 128, 128));
    assert_eq!(pixel::rgb_to_ycbcr(255, 255, 255), (255, 128, 128));
    assert_eq!(pixel::rgb_to_ycbcr(128, 128, 128), (128, 128, 128));
    assert_eq!(pixel::ycbcr_to_rgb(0, 128, 128), (0, 0, 0));
    assert_eq!(pixel::ycbcr_to_rgb(255, 128, 128), (255, 255, 255));
    // The primaries, at the values the formula actually gives.
    assert_eq!(pixel::rgb_to_ycbcr(255, 0, 0), (76, 85, 255));
    assert_eq!(pixel::rgb_to_ycbcr(0, 255, 0), (150, 44, 21));
    assert_eq!(pixel::rgb_to_ycbcr(0, 0, 255), (29, 255, 107));
}

#[test]
fn the_matrix_round_trips_every_grey() {
    // Every neutral value must survive both directions unchanged. A rounding
    // constant dropped from one of the two matrices shows up here as a
    // one-step drift and nowhere else.
    for v in 0..=255u8 {
        let (r, g, b) = pixel::ycbcr_to_rgb(v, 128, 128);
        assert_eq!((r, g, b), (v, v, v), "grey {v} did not survive");
        assert_eq!(pixel::rgb_to_ycbcr(r, g, b), (v, 128, 128));
    }
}

#[test]
fn a_short_buffer_is_refused_rather_than_read_past() {
    let src = vec![0u8; 10];
    let mut f = Frame::blank(2, 2);
    let err = pixel::decode(pix::YUYV, 8, 4, &src, &mut f).unwrap_err();
    assert_eq!(err, PixelError::Short { need: 64, got: 10 });
}

#[test]
fn an_odd_width_is_refused() {
    let src = vec![0u8; 4096];
    let mut f = Frame::blank(2, 2);
    assert_eq!(pixel::decode(pix::YUYV, 7, 4, &src, &mut f).unwrap_err(), PixelError::OddWidth(7));
}

#[test]
fn a_compressed_format_is_named_rather_than_guessed_at() {
    let src = vec![0u8; 4096];
    let mut f = Frame::blank(2, 2);
    let err = pixel::decode(pix::MJPG, 8, 4, &src, &mut f).unwrap_err();
    assert_eq!(err, PixelError::Unsupported("MJPG".into()));
    assert!(!pixel::can_decode(pix::MJPG));
    assert!(!pixel::can_encode(pix::MJPG));
}

#[test]
fn frame_sizes_are_the_arithmetic_they_claim() {
    assert_eq!(pixel::frame_size(pix::YUYV, 1280, 720), Some(1_843_200));
    assert_eq!(pixel::frame_size(pix::NV12, 1280, 720), Some(1_382_400));
    assert_eq!(pixel::frame_size(pix::YU12, 1920, 1080), Some(3_110_400));
    assert_eq!(pixel::frame_size(pix::RGB24, 640, 480), Some(921_600));
    assert_eq!(pixel::frame_size(pix::GREY, 640, 480), Some(307_200));
    assert_eq!(pixel::frame_size(pix::MJPG, 1280, 720), None, "compressed has no fixed size");
}

#[test]
fn every_decodable_format_actually_decodes() {
    // A format that `can_decode` claims and `decode` refuses is a lie the rest
    // of the crate believes. Rather than list them twice, walk the same set.
    let all = [
        pix::YUYV,
        pix::UYVY,
        pix::NV12,
        pix::NV21,
        pix::YU12,
        pix::YV12,
        pix::GREY,
        pix::RGB24,
        pix::BGR24,
    ];
    let mut f = Frame::blank(2, 2);
    for fourcc in all {
        assert!(
            pixel::can_decode(fourcc),
            "{} is in the list",
            jayos_video::v4l2::abi::fourcc_name(fourcc)
        );
        let need = pixel::frame_size(fourcc, 8, 4).unwrap();
        let src = vec![64u8; need];
        pixel::decode(fourcc, 8, 4, &src, &mut f).unwrap_or_else(|e| {
            panic!("{} claimed decodable but: {e}", jayos_video::v4l2::abi::fourcc_name(fourcc))
        });
        assert!(f.is_consistent());
    }
}

#[test]
fn every_encodable_format_actually_encodes() {
    let all = [pix::YUYV, pix::UYVY, pix::YU12, pix::NV12, pix::RGB24, pix::BGR24];
    let f = picture(8, 4);
    let mut dst = Vec::new();
    for fourcc in all {
        assert!(pixel::can_encode(fourcc));
        pixel::encode(fourcc, &f, &mut dst).unwrap_or_else(|e| {
            panic!("{} claimed encodable but: {e}", jayos_video::v4l2::abi::fourcc_name(fourcc))
        });
        assert_eq!(dst.len(), pixel::frame_size(fourcc, 8, 4).unwrap());
    }
}

#[test]
fn reshape_keeps_the_planes_consistent() {
    let mut f = Frame::blank(4, 4);
    f.reshape(1280, 720);
    assert!(f.is_consistent());
    assert_eq!(f.y.len(), 1280 * 720);
    assert_eq!(f.u.len(), 640 * 720);
    f.reshape(2, 2);
    assert!(f.is_consistent());
}

#[test]
fn chroma_averaging_rounds_half_up_rather_than_down() {
    // The 4:2:2 round trip is a pure repack and never averages anything, so
    // nothing above notices if the averaging used by the 4:2:0 and RGB paths
    // rounds the wrong way. Found by mutation: changing `(a + b + 1) / 2` to
    // `(a + b) / 2` left every other test in this file green.
    //
    // It is not cosmetic. Rounding down biases every resampled chroma sample
    // half a step toward zero, and zero in a chroma plane is a colour -- so a
    // picture that goes through 4:2:0 repeatedly drifts, always the same way.
    let mut f = Frame::blank(2, 2);
    // Two chroma rows that average to exactly x.5: 10 and 11.
    f.u = vec![10, 11];
    f.v = vec![200, 201];
    f.y = vec![0; 4];

    let mut yu12 = Vec::new();
    pixel::encode(pix::YU12, &f, &mut yu12).unwrap();
    // 2x2 YU12: 4 luma bytes, then one U and one V.
    assert_eq!(yu12[4], 11, "10 and 11 must average to 11, not 10");
    assert_eq!(yu12[5], 201, "200 and 201 must average to 201, not 200");

    // And the same through NV12, whose chroma is interleaved rather than planar
    // -- a second code path with the same arithmetic in it.
    let mut nv12 = Vec::new();
    pixel::encode(pix::NV12, &f, &mut nv12).unwrap();
    assert_eq!(nv12[4], 11);
    assert_eq!(nv12[5], 201);
}

#[test]
fn a_neutral_frame_stays_neutral_through_four_two_zero() {
    // The consequence of the rounding, stated as the property somebody would
    // actually notice: a grey picture must survive a trip through 4:2:0 without
    // acquiring a colour cast.
    let f = Frame::blank(8, 4);
    let mut bytes = Vec::new();
    pixel::encode(pix::YU12, &f, &mut bytes).unwrap();
    let mut back = Frame::blank(2, 2);
    pixel::decode(pix::YU12, 8, 4, &bytes, &mut back).unwrap();
    assert!(back.u.iter().all(|&c| c == NEUTRAL), "grey acquired a cast: {:?}", &back.u[..4]);
    assert!(back.v.iter().all(|&c| c == NEUTRAL));
}

#[test]
fn odd_heights_do_not_run_off_the_end_of_a_four_two_zero_buffer() {
    // A CONFIRMED CRASH, not a hypothetical. `frame_size` computed the 4:2:0
    // planes as `w * h * 3 / 2`, which truncates: at 640x481 it reported
    // 461,760 bytes where the truth is 462,080, and the decode then indexed 320
    // bytes past the end. With `panic = "abort"` in the release profile that is
    // a daemon abort, on a height that came from a driver.
    //
    // V4L2 defines the chroma planes of a 4:2:0 format as ceil(h/2) rows.
    for (w, h) in [(640usize, 481usize), (8, 3), (8, 1), (320, 241), (2, 5)] {
        for fourcc in [pix::YU12, pix::YV12, pix::NV12, pix::NV21] {
            let truth = w * h + 2 * ((w / 2) * h.div_ceil(2));
            assert_eq!(
                pixel::frame_size(fourcc, w, h),
                Some(truth),
                "{} at {w}x{h}",
                jayos_video::v4l2::abi::fourcc_name(fourcc)
            );
            // And a buffer of exactly that size decodes without panicking.
            let src = vec![128u8; truth];
            let mut f = Frame::blank(2, 2);
            pixel::decode(fourcc, w, h, &src, &mut f).unwrap();
            assert!(f.is_consistent());
            assert_eq!(f.height, h);
        }
    }
}

#[test]
fn an_odd_height_round_trips_through_four_two_zero() {
    // The encode side has the same arithmetic and the same trap.
    for (w, h) in [(8usize, 3usize), (16, 5), (640, 481)] {
        let mut f = Frame::blank(w, h);
        for i in 0..f.y.len() {
            f.y[i] = (i % 251) as u8;
        }
        let mut bytes = Vec::new();
        pixel::encode(pix::YU12, &f, &mut bytes).unwrap();
        assert_eq!(bytes.len(), pixel::frame_size(pix::YU12, w, h).unwrap());
        let mut back = Frame::blank(2, 2);
        pixel::decode(pix::YU12, w, h, &bytes, &mut back).unwrap();
        assert_eq!(back.y, f.y, "luma must survive an odd height exactly");
        assert!(back.is_consistent());
    }
}

#[test]
fn every_format_survives_every_awkward_size() {
    // A sweep rather than a list, because the sizes that break things are the
    // ones nobody thinks to write down: one-pixel-tall, one-chroma-column-wide,
    // and every parity of height.
    let all = [
        pix::YUYV,
        pix::UYVY,
        pix::NV12,
        pix::NV21,
        pix::YU12,
        pix::YV12,
        pix::GREY,
        pix::RGB24,
        pix::BGR24,
    ];
    let mut f = Frame::blank(2, 2);
    for w in [2usize, 4, 6, 64] {
        for h in [1usize, 2, 3, 5, 16, 17] {
            for fourcc in all {
                let need = pixel::frame_size(fourcc, w, h).unwrap();
                let src = vec![100u8; need];
                pixel::decode(fourcc, w, h, &src, &mut f).unwrap_or_else(|e| {
                    panic!("{} at {w}x{h}: {e}", jayos_video::v4l2::abi::fourcc_name(fourcc))
                });
                assert!(f.is_consistent(), "{w}x{h} left the planes inconsistent");
                if pixel::can_encode(fourcc) {
                    let mut out = Vec::new();
                    pixel::encode(fourcc, &f, &mut out).unwrap();
                    assert_eq!(out.len(), need);
                }
            }
        }
    }
}
