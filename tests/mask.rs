//! What the background effects must be true of, with no model in the build.
//!
//! This is the point of keeping `mask.rs` free of any knowledge of inference:
//! everything that can visibly go wrong with background blur -- a staircase
//! edge, a coloured fringe, a shimmer, the whole picture blurred because no
//! mask arrived -- is arithmetic over a plane of confidences, and all of it is
//! exercised here on a machine with no camera, no model and no `tract`.

use qs_video::effect::{Background, Pipeline, Privacy, Settings};
use qs_video::mask::{self, Mask};
use qs_video::pixel::{Frame, NEUTRAL};

/// A frame with structure, so a blur has something to destroy.
fn picture(w: usize, h: usize) -> Frame {
    let cw = w / 2;
    let mut f = Frame::blank(w, h);
    for row in 0..h {
        for x in 0..w {
            f.y[row * w + x] = ((x * 9 + row * 5) % 256) as u8;
        }
        for x in 0..cw {
            f.u[row * cw + x] = ((x * 3) % 256) as u8;
            f.v[row * cw + x] = ((row * 7 + 40) % 256) as u8;
        }
    }
    f
}

/// A mask with the left half foreground and the right half background.
fn split_mask(w: usize, h: usize) -> Mask {
    let mut m = Mask::new(w, h);
    for row in 0..h {
        for x in 0..w {
            m.data[row * w + x] = if x < w / 2 { 255 } else { 0 };
        }
    }
    m
}

#[test]
fn no_mask_means_the_picture_is_left_alone() {
    // THE CASE THAT MATTERS MOST. It covers a build with no model compiled in,
    // the seconds before the first inference finishes, and a model that has
    // stopped answering. Treating a missing mask as "all background" would blur
    // or replace the entire picture INCLUDING THE PERSON, which is far worse
    // than doing nothing.
    let want = picture(64, 32);
    for background in [Background::Blur, Background::Colour] {
        let mut got = want.clone();
        let s = Settings { background, ..Default::default() };
        Pipeline::new().apply(&s, &mut got);
        assert_eq!(got, want, "{background:?} changed the picture with no mask");
    }
}

#[test]
fn a_mask_replaces_only_what_it_calls_background() {
    let src = picture(64, 32);
    let m = split_mask(64, 32);
    let mut got = src.clone();
    let s = Settings {
        background: Background::Colour,
        background_colour: "#ff0000".into(),
        // No feathering, so the boundary is exactly where the mask says.
        background_feather: 0,
        ..Default::default()
    };
    Pipeline::new().apply_with_mask(&s, &mut got, Some(&m));

    // The far left is untouched; the far right is the colour.
    let row = 16;
    assert_eq!(got.y[row * 64], src.y[row * 64], "the foreground was changed");
    let (ry, _, _) = qs_video::pixel::rgb_to_ycbcr(255, 0, 0);
    assert_eq!(got.y[row * 64 + 63], ry, "the background is not the colour asked for");
}

#[test]
fn the_background_blur_leaves_the_foreground_sharp() {
    let src = picture(128, 64);
    let m = split_mask(128, 64);
    let mut got = src.clone();
    let s = Settings {
        background: Background::Blur,
        background_blur: 100,
        background_feather: 0,
        ..Default::default()
    };
    Pipeline::new().apply_with_mask(&s, &mut got, Some(&m));

    // Variation along a row, left half against right half. The blurred side
    // must be flatter and the sharp side unchanged.
    let row = 32;
    let rough = |f: &Frame, from: usize, to: usize| {
        (from + 1..to - 1)
            .map(|x| (f.y[row * 128 + x] as i32 * 2 - f.y[row * 128 + x - 1] as i32
                      - f.y[row * 128 + x + 1] as i32).abs())
            .sum::<i32>()
    };
    assert_eq!(rough(&got, 0, 50), rough(&src, 0, 50), "the foreground was blurred");
    assert!(
        rough(&got, 80, 126) < rough(&src, 80, 126) / 2,
        "the background was not blurred"
    );
}

#[test]
fn upscaling_a_mask_is_smooth_rather_than_blocky() {
    // Nearest-neighbour upsampling is the single most recognisable cheap
    // virtual-background artefact: the outline becomes a staircase of blocks
    // the size of one mask sample. Bilinear must produce intermediate values.
    let mut small = Mask::new(4, 4);
    for row in 0..4 {
        for x in 0..4 {
            small.data[row * 4 + x] = if x < 2 { 255 } else { 0 };
        }
    }
    let mut big = Mask::default();
    mask::upscale(&small, 64, 64, &mut big);
    assert!(big.is_consistent());
    assert_eq!(big.data[0], 255, "the far left should stay foreground");
    assert_eq!(big.data[63], 0, "the far right should stay background");
    let between = big.data[..64].iter().filter(|&&v| v > 10 && v < 245).count();
    assert!(between >= 8, "only {between} intermediate values -- this is nearest, not bilinear");
}

#[test]
fn upscaling_reaches_both_edges_exactly() {
    // The step is computed from width-1 so the last output pixel lands on the
    // last input sample rather than half a step past it -- otherwise the mask
    // stops a pixel short of the border and a rim of background survives all
    // the way round the frame.
    let mut small = Mask::new(3, 3);
    small.data = vec![0, 128, 255, 0, 128, 255, 0, 128, 255];
    let mut big = Mask::default();
    mask::upscale(&small, 33, 33, &mut big);
    assert_eq!(big.data[0], 0);
    assert_eq!(big.data[32], 255, "the last column should reach the last sample");
    assert_eq!(big.data[32 * 33], 0);
    assert_eq!(big.data[33 * 33 - 1], 255);
}

#[test]
fn an_upscale_to_the_same_size_is_a_copy() {
    let m = split_mask(16, 8);
    let mut out = Mask::default();
    mask::upscale(&m, 16, 8, &mut out);
    assert_eq!(out, m);
}

#[test]
fn the_temporal_blend_moves_toward_the_new_mask_without_jumping() {
    // The shimmer fix. A new mask must move the held one, and must not replace
    // it outright, or the smoothing does nothing.
    let mut held = Mask::new(4, 1);
    held.data = vec![0, 0, 0, 0];
    let mut next = Mask::new(4, 1);
    next.data = vec![255, 255, 255, 255];

    mask::blend_in(&mut held, &next, 85);
    assert!(held.data[0] > 0, "the blend did not move at all");
    assert!(held.data[0] < 255, "the blend replaced the mask outright");
    let after_one = held.data[0];

    mask::blend_in(&mut held, &next, 85);
    assert!(held.data[0] > after_one, "the second blend did not move further");

    // And it converges rather than oscillating.
    for _ in 0..40 {
        mask::blend_in(&mut held, &next, 85);
    }
    assert!(held.data[0] >= 253, "the blend did not converge, it reached {}", held.data[0]);
}

#[test]
fn a_blend_across_a_size_change_replaces_rather_than_indexes() {
    // The mask arrives from another thread and the frame's size can change
    // under it. Blending across that would index one buffer with another's
    // geometry.
    let mut held = Mask::new(4, 4);
    let next = Mask::opaque(8, 8);
    mask::blend_in(&mut held, &next, 85);
    assert_eq!(held.width, 8);
    assert_eq!(held.height, 8);
    assert!(held.is_consistent());
    assert!(held.data.iter().all(|&v| v == 255));
}

#[test]
fn feathering_widens_the_transition() {
    let mut m = split_mask(128, 64);
    let sharp = m.data[..128].iter().filter(|&&v| v > 10 && v < 245).count();
    let mut scratch = Vec::new();
    mask::feather(&mut m, 100, &mut scratch);
    let soft = m.data[..128].iter().filter(|&&v| v > 10 && v < 245).count();
    assert_eq!(sharp, 0, "the fixture should start with a hard edge");
    assert!(soft > 0, "feathering did not soften anything");
}

#[test]
fn feathering_at_zero_does_nothing() {
    let m = split_mask(64, 32);
    let mut got = m.clone();
    let mut scratch = Vec::new();
    mask::feather(&mut got, 0, &mut scratch);
    assert_eq!(got, m);
}

#[test]
fn compositing_a_mismatched_mask_is_a_no_op_rather_than_a_panic() {
    // Same reason as the blend: the mask comes from another thread.
    let want = picture(32, 16);
    let mut got = want.clone();
    let bg = Frame::blank(32, 16);
    mask::composite(&mut got, &bg, &Mask::new(8, 8));
    assert_eq!(got, want);
    // And a background of the wrong size.
    mask::composite(&mut got, &Frame::blank(8, 8), &Mask::opaque(32, 16));
    assert_eq!(got, want);
}

#[test]
fn an_opaque_mask_composites_to_the_foreground_exactly() {
    let want = picture(32, 16);
    let mut got = want.clone();
    let mut bg = Frame::blank(32, 16);
    mask::fill(&mut bg, [255, 0, 0]);
    mask::composite(&mut got, &bg, &Mask::opaque(32, 16));
    assert_eq!(got, want, "a fully-foreground mask must change nothing");
}

#[test]
fn an_empty_mask_composites_to_the_background_exactly() {
    let mut got = picture(32, 16);
    let mut bg = Frame::blank(32, 16);
    mask::fill(&mut bg, [0, 128, 255]);
    mask::composite(&mut got, &bg, &Mask::new(32, 16));
    assert_eq!(got, bg, "a fully-background mask must give the background back");
}

#[test]
fn filling_a_frame_with_grey_gives_neutral_chroma() {
    let mut f = picture(16, 8);
    mask::fill(&mut f, [128, 128, 128]);
    assert!(f.y.iter().all(|&v| v == 128));
    assert!(f.u.iter().all(|&v| v == NEUTRAL));
    assert!(f.v.iter().all(|&v| v == NEUTRAL));
}

#[test]
fn colours_parse_the_way_people_write_them() {
    assert_eq!(mask::parse_colour("#ff0000"), Some([255, 0, 0]));
    assert_eq!(mask::parse_colour("00FF80"), Some([0, 255, 128]));
    assert_eq!(mask::parse_colour("  #123456  "), Some([0x12, 0x34, 0x56]));
    // Refused rather than defaulted, so the caller can report a typo.
    assert_eq!(mask::parse_colour("#fff"), None);
    assert_eq!(mask::parse_colour("red"), None);
    assert_eq!(mask::parse_colour("#gggggg"), None);
    assert_eq!(mask::parse_colour(""), None);
}

#[test]
fn a_bad_colour_in_the_settings_falls_back_rather_than_failing() {
    let mut s = Settings { background_colour: "chartreuse".into(), ..Default::default() };
    s.clamp();
    assert_eq!(s.background_colour, "#303034");
    assert!(mask::parse_colour(&s.background_colour).is_some());
}

#[test]
fn wants_mask_says_when_the_model_is_actually_needed() {
    // What the daemon uses to decide whether to run inference at all. Running
    // it for a pipeline that would discard the answer is 19 ms a frame spent
    // on nothing.
    assert!(!Settings::default().wants_mask());
    assert!(Settings { background: Background::Blur, ..Default::default() }.wants_mask());
    assert!(Settings { background: Background::Colour, ..Default::default() }.wants_mask());
    // Privacy replaces the picture, so the background underneath it is moot.
    assert!(!Settings {
        background: Background::Blur,
        privacy: Privacy::Black,
        ..Default::default()
    }
    .wants_mask());
}

#[test]
fn the_background_survives_every_awkward_size() {
    let each = [Background::Blur, Background::Colour];
    for (w, h) in [(2usize, 2usize), (6, 3), (34, 17), (128, 64)] {
        for background in each {
            let mut f = picture(w, h);
            let m = split_mask(w.max(2), h.max(1));
            let s = Settings { background, ..Default::default() };
            Pipeline::new().apply_with_mask(&s, &mut f, Some(&m));
            assert!(f.is_consistent(), "{background:?} at {w}x{h} left the planes inconsistent");
        }
    }
}

#[test]
fn a_mask_at_the_models_resolution_is_upsampled_to_the_frame() {
    // The real case: a 256x144 mask against a 1280x720 frame. Nothing should
    // need the two to match.
    let mut f = picture(256, 144);
    let mut small = Mask::new(64, 36);
    for row in 0..36 {
        for x in 0..64 {
            small.data[row * 64 + x] = if x < 32 { 255 } else { 0 };
        }
    }
    let s = Settings { background: Background::Colour, ..Default::default() };
    Pipeline::new().apply_with_mask(&s, &mut f, Some(&small));
    assert!(f.is_consistent());
    // The left edge kept its picture, the right edge became the background.
    assert_ne!(f.y[144 / 2 * 256], f.y[144 / 2 * 256 + 255]);
}
