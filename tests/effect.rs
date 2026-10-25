//! What the effects chain must be true of.
//!
//! No camera, no clock, no device. Every case is a synthetic frame and an
//! arithmetic expectation, which is the only kind of test the build machine can
//! run and -- more usefully -- the only kind that is right about every webcam
//! rather than about the author's.
//!
//! The properties worth stating outright:
//!
//!   * EVERYTHING OFF MEANS NOTHING CHANGED. Byte for byte. A person who turns
//!     the sliders back to zero is asking for their camera back.
//!   * The geometric effects are their own inverse, so applying one twice is
//!     the identity. That catches an off-by-one in a row swap, which is
//!     otherwise a picture that looks fine.
//!   * A blur of a FLAT frame is the same flat frame. This is the one that
//!     catches the classic edge bug: a window that shortens at the borders
//!     averages fewer samples there, and the result is a frame with a lighter
//!     or darker band around it that nobody notices until they look for it.

use jayos_video::effect::{
    blur_radius, box_blur_plane, pixel_block, Background, Pipeline, Privacy, Settings,
};
use jayos_video::pixel::{Frame, NEUTRAL};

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

fn flat(w: usize, h: usize, luma: u8) -> Frame {
    let mut f = Frame::blank(w, h);
    f.y.fill(luma);
    f
}

#[test]
fn everything_off_changes_nothing() {
    let want = picture(32, 16);
    let mut got = want.clone();
    Pipeline::new().apply(&Settings::default(), &mut got);
    assert_eq!(got, want, "a pass-through pipeline must pass through");
    assert!(Settings::default().is_identity());
}

#[test]
fn a_default_pipeline_does_not_black_the_picture() {
    // The luma table is built in `new`, and a `Default` that skipped it would
    // map every pixel through an array of zeroes. Both constructors, because
    // there are two and only one of them is obvious.
    let want = picture(16, 8);
    for mut p in [Pipeline::new(), Pipeline::default()] {
        let mut got = want.clone();
        let s = Settings { brightness: 1, ..Default::default() };
        p.apply(&s, &mut got);
        assert!(got.y.iter().any(|&v| v > 8), "the picture went black");
    }
}

#[test]
fn mirror_and_flip_are_their_own_inverse() {
    let want = picture(32, 16);
    for s in [
        Settings { mirror: true, ..Default::default() },
        Settings { flip: true, ..Default::default() },
        Settings { mirror: true, flip: true, ..Default::default() },
    ] {
        let mut got = want.clone();
        let mut p = Pipeline::new();
        p.apply(&s, &mut got);
        assert_ne!(got, want, "the effect did nothing at all");
        p.apply(&s, &mut got);
        assert_eq!(got, want, "twice was not the identity");
    }
}

#[test]
fn mirror_and_flip_together_are_a_half_turn() {
    let src = picture(8, 4);
    let mut got = src.clone();
    Pipeline::new().apply(&Settings { mirror: true, flip: true, ..Default::default() }, &mut got);
    for row in 0..4 {
        for x in 0..8 {
            assert_eq!(got.y[row * 8 + x], src.y[(3 - row) * 8 + (7 - x)]);
        }
    }
}

#[test]
fn a_blur_of_a_flat_frame_is_the_same_flat_frame() {
    // The edge test. A sliding window that shortens at the borders averages
    // fewer samples there and leaves a band; one that clamps does not.
    for strength in [1, 25, 50, 100] {
        let mut f = flat(64, 48, 200);
        Pipeline::new().apply(&Settings { blur: strength, ..Default::default() }, &mut f);
        assert!(f.y.iter().all(|&v| v == 200), "blur {strength} left a band: {:?}..", &f.y[..8]);
        assert!(f.u.iter().all(|&v| v == NEUTRAL));
    }
}

#[test]
fn a_blur_flattens_without_moving_the_average() {
    // Blur must reduce variation and keep the overall brightness. A blur that
    // shifted the mean would be a brightness change wearing a blur's name.
    //
    // AT A REALISTIC SIZE, deliberately. The radius scales with the frame's
    // height, so a 48-pixel-tall test frame gets a one-pixel radius and three
    // passes of that flatten almost nothing -- the first draft of this test
    // used one and failed for that reason rather than for a bug. Which is
    // itself worth knowing: the setting is a fraction of the picture, so a
    // small picture really does get a small blur.
    let src = picture(320, 240);
    let mut got = src.clone();
    Pipeline::new().apply(&Settings { blur: 60, ..Default::default() }, &mut got);

    let mean = |p: &[u8]| p.iter().map(|&v| v as f64).sum::<f64>() / p.len() as f64;
    let spread = |p: &[u8]| {
        let m = mean(p);
        (p.iter().map(|&v| (v as f64 - m).powi(2)).sum::<f64>() / p.len() as f64).sqrt()
    };
    assert!((mean(&got.y) - mean(&src.y)).abs() < 3.0, "the blur moved the average");
    assert!(spread(&got.y) < spread(&src.y) / 2.0, "the blur did not flatten anything");
}

#[test]
fn the_blur_radius_scales_with_the_frame() {
    // The same slider must look the same at every resolution, which means the
    // radius in pixels has to grow with the picture.
    assert!(blur_radius(100, 1080) > blur_radius(100, 480));
    assert_eq!(blur_radius(0, 1080), 0, "off is off");
    assert!(blur_radius(1, 480) >= 1, "the faintest setting still does something");
    assert!(pixel_block(1, 480) >= 2, "a one-pixel mosaic block is not a mosaic");
    assert_eq!(pixel_block(0, 1080), 0);
}

#[test]
fn a_box_blur_pass_leaves_a_constant_plane_constant() {
    // The same property one level down, so a failure says which layer.
    let mut tmp = Vec::new();
    for r in [1usize, 3, 17, 64] {
        let mut plane = vec![77u8; 40 * 30];
        box_blur_plane(&mut plane, 40, 30, r, &mut tmp);
        assert!(plane.iter().all(|&v| v == 77), "radius {r} disturbed a flat plane");
    }
}

#[test]
fn pixelate_makes_uniform_blocks() {
    let mut f = picture(64, 48);
    Pipeline::new().apply(&Settings { pixelate: 100, ..Default::default() }, &mut f);
    let block = pixel_block(100, 48);
    assert!(block >= 2);
    // Every pixel inside a block equals the block's top-left pixel.
    for by in (0..48).step_by(block) {
        for bx in (0..64).step_by(block) {
            let want = f.y[by * 64 + bx];
            for row in by..(by + block).min(48) {
                for x in bx..(bx + block).min(64) {
                    assert_eq!(f.y[row * 64 + x], want, "block at {bx},{by} is not uniform");
                }
            }
        }
    }
}

#[test]
fn saturation_at_the_bottom_is_monochrome() {
    let mut f = picture(16, 8);
    Pipeline::new().apply(&Settings { saturation: -100, ..Default::default() }, &mut f);
    assert!(f.u.iter().all(|&c| c == NEUTRAL), "colour survived a -100 saturation");
    assert!(f.v.iter().all(|&c| c == NEUTRAL));
}

#[test]
fn saturation_leaves_brightness_alone() {
    // The reason the pipeline works in Y'CbCr at all: turning the colour up
    // must not turn the picture up.
    let src = picture(16, 8);
    for s in [-100, -40, 50, 100] {
        let mut got = src.clone();
        Pipeline::new().apply(&Settings { saturation: s, ..Default::default() }, &mut got);
        assert_eq!(got.y, src.y, "saturation {s} touched the luma plane");
    }
}

#[test]
fn tint_moves_the_two_chroma_planes_in_opposite_directions() {
    // Warm is more red and less blue. If both moved the same way it would be a
    // brightness change on the chroma planes rather than a colour shift.
    let src = Frame::blank(16, 8);
    let mut warm = src.clone();
    let mut cool = src.clone();
    Pipeline::new().apply(&Settings { tint: 100, ..Default::default() }, &mut warm);
    Pipeline::new().apply(&Settings { tint: -100, ..Default::default() }, &mut cool);
    assert!(warm.v[0] > NEUTRAL, "warm did not add red");
    assert!(warm.u[0] < NEUTRAL, "warm did not remove blue");
    assert!(cool.v[0] < NEUTRAL);
    assert!(cool.u[0] > NEUTRAL);
    assert_eq!(warm.y, src.y, "tint touched the luma plane");
}

#[test]
fn brightness_and_contrast_go_the_way_they_say() {
    let src = picture(16, 8);
    let mean = |f: &Frame| f.y.iter().map(|&v| v as f64).sum::<f64>() / f.y.len() as f64;

    let mut up = src.clone();
    Pipeline::new().apply(&Settings { brightness: 60, ..Default::default() }, &mut up);
    let mut down = src.clone();
    Pipeline::new().apply(&Settings { brightness: -60, ..Default::default() }, &mut down);
    assert!(mean(&up) > mean(&src) + 20.0);
    assert!(mean(&down) < mean(&src) - 20.0);

    // Contrast at the bottom collapses the picture onto mid-grey.
    let mut flatten = src.clone();
    Pipeline::new().apply(&Settings { contrast: -100, ..Default::default() }, &mut flatten);
    assert!(flatten.y.iter().all(|&v| v == 128), "contrast -100 is not flat");
}

#[test]
fn gamma_lifts_and_deepens_the_midtones_only() {
    // The ends are fixed points of a gamma curve: black stays black and white
    // stays white, whichever way the slider goes. That is what distinguishes it
    // from brightness.
    let mut f = Frame::blank(4, 2);
    f.y = vec![0, 64, 128, 200, 255, 0, 64, 255];
    let src = f.clone();
    let mut up = f.clone();
    Pipeline::new().apply(&Settings { gamma: 80, ..Default::default() }, &mut up);
    let mut dn = f;
    Pipeline::new().apply(&Settings { gamma: -80, ..Default::default() }, &mut dn);

    assert_eq!(up.y[0], 0, "gamma moved black");
    assert_eq!(up.y[4], 255, "gamma moved white");
    assert_eq!(dn.y[0], 0);
    assert_eq!(dn.y[4], 255);
    assert!(up.y[2] > src.y[2], "positive gamma did not lift the midtone");
    assert!(dn.y[2] < src.y[2], "negative gamma did not deepen it");
}

#[test]
fn the_luma_table_is_rebuilt_when_the_settings_change() {
    // The table is cached on the three values it was built for. A cache that
    // never invalidates is a settings panel whose first slider is the only one
    // that works.
    let src = picture(16, 8);
    let mut p = Pipeline::new();
    let mut a = src.clone();
    p.apply(&Settings { brightness: 50, ..Default::default() }, &mut a);
    let mut b = src.clone();
    p.apply(&Settings { brightness: -50, ..Default::default() }, &mut b);
    assert_ne!(a.y, b.y, "the second setting reused the first one's table");
    // And back again, on the same pipeline.
    let mut c = src.clone();
    p.apply(&Settings { brightness: 50, ..Default::default() }, &mut c);
    assert_eq!(a.y, c.y);
}

#[test]
fn privacy_black_is_black_and_not_green() {
    // Zero in the chroma planes is the most negative colour difference there
    // is, not the absence of one. A frame blacked that way comes out deep
    // green, which is the classic version of this bug.
    let mut f = picture(16, 8);
    Pipeline::new().apply(&Settings { privacy: Privacy::Black, ..Default::default() }, &mut f);
    assert!(f.y.iter().all(|&v| v == 0));
    assert!(f.u.iter().all(|&v| v == NEUTRAL), "the black frame has a colour cast");
    assert!(f.v.iter().all(|&v| v == NEUTRAL));
}

#[test]
fn privacy_freeze_holds_the_last_live_frame() {
    let mut p = Pipeline::new();
    let first = picture(16, 8);
    let mut live = first.clone();
    p.apply(&Settings::default(), &mut live);

    // A different picture arrives, but privacy is now on: what comes out is
    // the one before it.
    let mut later = flat(16, 8, 250);
    p.apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut later);
    assert_eq!(later, first, "freeze did not hold the previous frame");

    // And it keeps holding it.
    let mut later2 = flat(16, 8, 10);
    p.apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut later2);
    assert_eq!(later2, first);
}

#[test]
fn freeze_with_nothing_held_is_black_rather_than_whatever_was_there() {
    // Turning privacy on before the first frame must not leak the frame that
    // is arriving. Black is the safe answer.
    let mut f = picture(16, 8);
    Pipeline::new().apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut f);
    assert!(f.y.iter().all(|&v| v == 0), "freeze leaked the live picture");
}

#[test]
fn freeze_does_not_hold_a_frame_of_the_wrong_size() {
    // A camera that changes resolution under a frozen pipeline would otherwise
    // have a frame of the old size copied into the new one -- a panic, or a
    // published frame of the wrong length.
    let mut p = Pipeline::new();
    let mut small = picture(16, 8);
    p.apply(&Settings::default(), &mut small);
    let mut big = picture(32, 16);
    p.apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut big);
    assert_eq!(big.width, 32);
    assert!(big.is_consistent());
    assert!(big.y.iter().all(|&v| v == 0), "the held frame was the wrong size and used anyway");
}

#[test]
fn zoom_selects_a_smaller_part_of_the_picture() {
    // A 2x zoom centred should show the middle. Checked by a landmark: a bright
    // square in the centre must get bigger.
    let mut src = Frame::blank(64, 32);
    for row in 12..20 {
        for x in 28..36 {
            src.y[row * 64 + x] = 255;
        }
    }
    let bright = |f: &Frame| f.y.iter().filter(|&&v| v > 200).count();
    let before = bright(&src);
    let mut got = src.clone();
    Pipeline::new().apply(&Settings { zoom: 200, ..Default::default() }, &mut got);
    assert!(bright(&got) > before * 2, "2x zoom did not magnify the landmark");
    assert!(got.is_consistent());
}

#[test]
fn panning_moves_the_crop() {
    let mut src = Frame::blank(64, 32);
    for row in 0..32 {
        for x in 0..8 {
            src.y[row * 64 + x] = 255; // a bright stripe down the LEFT edge
        }
    }
    let mut left = src.clone();
    Pipeline::new().apply(&Settings { zoom: 200, pan_x: -100, ..Default::default() }, &mut left);
    let mut right = src.clone();
    Pipeline::new().apply(&Settings { zoom: 200, pan_x: 100, ..Default::default() }, &mut right);
    let bright = |f: &Frame| f.y.iter().filter(|&&v| v > 200).count();
    assert!(bright(&left) > 0, "panning hard left lost the left edge");
    assert_eq!(bright(&right), 0, "panning hard right still shows the left edge");
}

#[test]
fn a_zoom_of_one_hundred_is_the_picture_back() {
    // Not asserted as byte equality: it is a resample, and a resample of an
    // exact grid is exact only if the arithmetic lands on integers. It does
    // here, and the test says so -- if that ever stops being true the fast
    // path in `apply` (which skips the resample entirely at zoom 100) is doing
    // real work.
    let src = picture(32, 16);
    let mut got = src.clone();
    Pipeline::new().apply(&Settings { zoom: 100, ..Default::default() }, &mut got);
    assert_eq!(got, src);
}

#[test]
fn sharpen_raises_the_local_contrast_it_finds() {
    // An unsharp mask on a step edge overshoots on both sides. That overshoot
    // is the effect; if the picture came back unchanged the mask found nothing.
    let mut src = Frame::blank(32, 8);
    for row in 0..8 {
        for x in 16..32 {
            src.y[row * 32 + x] = 200;
        }
    }
    let mut got = src.clone();
    Pipeline::new().apply(&Settings { sharpen: 100, ..Default::default() }, &mut got);
    let dark_side = got.y[4 * 32 + 15];
    let light_side = got.y[4 * 32 + 16];
    assert!(dark_side < src.y[4 * 32 + 15] + 1, "no undershoot on the dark side");
    assert!(light_side > src.y[4 * 32 + 16], "no overshoot on the light side");
}

#[test]
fn out_of_range_settings_are_clamped_rather_than_trusted() {
    // These arrive from a JSON file a person may edit and from a socket. A zoom
    // of zero is a division; a negative blur is a slice index.
    let mut s = Settings {
        zoom: 0,
        pan_x: -9999,
        pan_y: 9999,
        brightness: 5000,
        contrast: -5000,
        gamma: 700,
        saturation: -700,
        tint: 900,
        sharpen: -50,
        blur: 1000,
        pixelate: -1,
        ..Default::default()
    };
    s.clamp();
    assert_eq!(s.zoom, 100);
    assert_eq!((s.pan_x, s.pan_y), (-100, 100));
    assert_eq!(s.brightness, 100);
    assert_eq!(s.contrast, -100);
    assert_eq!(s.sharpen, 0);
    assert_eq!(s.blur, 100);
    assert_eq!(s.pixelate, 0);

    // And the clamped settings actually run without panicking.
    let mut f = picture(32, 16);
    Pipeline::new().apply(&s, &mut f);
    assert!(f.is_consistent());
}

#[test]
fn every_effect_leaves_the_frame_consistent() {
    // The planes must still match the dimensions afterwards, or the encoder on
    // the other side writes a buffer of the wrong length.
    let each = [
        Settings { zoom: 250, pan_x: 40, pan_y: -30, ..Default::default() },
        Settings { mirror: true, flip: true, ..Default::default() },
        Settings { brightness: 40, contrast: 30, gamma: -20, ..Default::default() },
        Settings { saturation: 70, tint: -60, ..Default::default() },
        Settings { sharpen: 80, ..Default::default() },
        Settings { blur: 90, ..Default::default() },
        Settings { pixelate: 70, ..Default::default() },
        Settings { privacy: Privacy::Black, ..Default::default() },
    ];
    // Odd-ish sizes, still even-width, to catch arithmetic that assumes a
    // multiple of the block or the radius.
    for (w, h) in [(2usize, 2usize), (6, 4), (34, 18), (64, 48)] {
        for s in &each {
            let mut f = picture(w, h);
            Pipeline::new().apply(s, &mut f);
            assert!(f.is_consistent(), "{s:?} at {w}x{h} left the planes inconsistent");
        }
        // And all of them at once.
        let mut all = Settings {
            zoom: 180,
            pan_x: 20,
            pan_y: 20,
            mirror: true,
            flip: true,
            brightness: 20,
            contrast: 20,
            gamma: 20,
            saturation: 20,
            tint: 20,
            sharpen: 40,
            blur: 40,
            pixelate: 30,
            background: Background::Off,
            background_blur: 60,
            background_colour: "#303034".into(),
            background_feather: 30,
            privacy: Privacy::Off,
        };
        all.clamp();
        let mut f = picture(w, h);
        Pipeline::new().apply(&all, &mut f);
        assert!(f.is_consistent(), "the whole chain at {w}x{h} left the planes inconsistent");
    }
}

#[test]
fn settings_survive_a_round_trip_through_json() {
    let mut want = Settings {
        zoom: 175,
        pan_x: -20,
        mirror: true,
        blur: 45,
        privacy: Privacy::Freeze,
        ..Default::default()
    };
    want.clamp();
    let text = serde_json::to_string(&want).unwrap();
    let got: Settings = serde_json::from_str(&text).unwrap();
    assert_eq!(got, want);
    // A file with one key is valid, and every other key takes its default.
    let partial: Settings = serde_json::from_str(r#"{"blur":30}"#).unwrap();
    assert_eq!(partial, Settings { blur: 30, ..Default::default() });
    // A key nobody knows is refused rather than ignored, so a typo in a
    // hand-edited file is reported instead of silently doing nothing.
    assert!(serde_json::from_str::<Settings>(r#"{"blurr":30}"#).is_err());
}

#[test]
fn the_blur_reciprocal_is_exact() {
    // `box_blur_plane` replaces `sum / window` with `(sum * recip) >> 32`,
    // because eleven million integer divisions a frame was the difference
    // between 27.6 ms and fitting in a 33 ms budget. That substitution is only
    // allowed if it is EXACT, so this walks every window the blur can produce
    // against every sum a window of bytes can hold.
    //
    // Windows, not radii: `window = 2r + 1`, and r is bounded by the tallest
    // frame anyone will use -- 4320 (8K) over 1800 is 240, so 512 is well past
    // anything reachable.
    for r in 1..=512usize {
        let window = (2 * r + 1) as u64;
        let recip = ((1u64 << 32) / window) + 1;
        // The interesting sums are the boundaries, plus every sum outright for
        // the small windows where a rounding error would hide.
        let edges = [0u64, 1, window - 1, window, window + 1, 255 * window - 1, 255 * window];
        for sum in edges {
            assert_eq!((sum * recip) >> 32, sum / window, "window {window} sum {sum} is not exact");
        }
        if r <= 24 {
            for sum in 0..=(255 * window) {
                assert_eq!((sum * recip) >> 32, sum / window, "window {window} sum {sum}");
            }
        }
    }
}

#[test]
fn the_striped_vertical_pass_agrees_with_a_plain_one() {
    // The vertical pass runs 64 columns at a time for the cache. A strip that
    // is mishandled at the right-hand edge -- where the last strip is narrower
    // -- would leave a band down one side, so the widths below straddle the
    // strip size deliberately.
    fn reference(plane: &[u8], w: usize, h: usize, r: usize) -> Vec<u8> {
        // The naive definition: for each output, average the clamped window.
        let mut horiz = vec![0u8; w * h];
        for row in 0..h {
            for x in 0..w {
                let mut sum = 0u32;
                for k in 0..=(2 * r) {
                    let sx = (x + k).saturating_sub(r).min(w - 1);
                    sum += plane[row * w + sx] as u32;
                }
                horiz[row * w + x] = (sum / (2 * r + 1) as u32) as u8;
            }
        }
        let mut out = vec![0u8; w * h];
        for row in 0..h {
            for x in 0..w {
                let mut sum = 0u32;
                for k in 0..=(2 * r) {
                    let sy = (row + k).saturating_sub(r).min(h - 1);
                    sum += horiz[sy * w + x] as u32;
                }
                out[row * w + x] = (sum / (2 * r + 1) as u32) as u8;
            }
        }
        out
    }

    let mut tmp = Vec::new();
    for (w, h) in [(1usize, 1usize), (2, 3), (63, 9), (64, 9), (65, 9), (130, 7), (200, 40)] {
        for r in [1usize, 2, 7] {
            let mut plane: Vec<u8> =
                (0..w * h).map(|i| ((i * 37 + i / w * 11) % 256) as u8).collect();
            let want = reference(&plane, w, h, r);
            box_blur_plane(&mut plane, w, h, r, &mut tmp);
            assert_eq!(plane, want, "{w}x{h} radius {r} disagrees with the naive definition");
        }
    }
}

#[test]
fn sharpen_happens_before_the_zoom_not_after() {
    // The order was wrong in the first version, and the difference shows in the
    // WIDTH of the overshoot an unsharp mask leaves at an edge.
    //
    // Sharpened at source resolution, a one-pixel overshoot is then magnified
    // by the zoom, so at 4x it spans several output pixels. Sharpened after the
    // resample it would span about one, because the mask's radius is one output
    // pixel wherever it runs. Counting how far the sharpened result departs from
    // an unsharpened zoom of the same picture therefore says which order ran,
    // without reaching inside the pipeline.
    //
    // Measured: eleven output pixels in the right order, three in the wrong
    // one. The threshold is six, comfortably between them.
    let (w, h) = (64usize, 16usize);
    let mut src = Frame::blank(w, h);
    for row in 0..h {
        for x in 0..w {
            src.y[row * w + x] = if x < w / 2 { 40 } else { 210 };
        }
    }

    let mut plain = src.clone();
    Pipeline::new().apply(&Settings { zoom: 400, ..Default::default() }, &mut plain);
    let mut sharp = src.clone();
    Pipeline::new().apply(&Settings { zoom: 400, sharpen: 100, ..Default::default() }, &mut sharp);

    let row = h / 2;
    let spread = (0..w).filter(|&x| plain.y[row * w + x] != sharp.y[row * w + x]).count();
    assert!(spread > 0, "the sharpen did nothing at all");
    assert!(
        spread >= 6,
        "the overshoot spans {spread} output pixels; sharpening before a 4x zoom spreads \
         it over about eleven, and sharpening AFTER the resample confines it to about three"
    );
}

#[test]
fn privacy_short_circuits_the_whole_chain() {
    // Privacy is an override, not an effect: running the chain and then
    // discarding the result is the most expensive way to publish a still frame.
    // Asserted as the observable consequence -- a frozen frame is the held one
    // exactly, with no trace of the blur and zoom that were also switched on.
    let mut p = Pipeline::new();
    let first = picture(32, 16);
    let mut live = first.clone();
    p.apply(&Settings::default(), &mut live);
    assert_eq!(live, first);

    let mut later = picture(32, 16);
    p.apply(
        &Settings {
            privacy: Privacy::Freeze,
            blur: 100,
            zoom: 300,
            mirror: true,
            brightness: 90,
            ..Default::default()
        },
        &mut later,
    );
    assert_eq!(later, first, "freeze must publish the held frame, not a processed one");

    let mut blackened = picture(32, 16);
    p.apply(
        &Settings { privacy: Privacy::Black, blur: 100, zoom: 300, ..Default::default() },
        &mut blackened,
    );
    assert!(blackened.y.iter().all(|&v| v == 0));
    assert!(blackened.u.iter().all(|&v| v == NEUTRAL));
}

#[test]
fn the_held_frame_does_not_go_stale_after_privacy_is_turned_off() {
    // Turning privacy off must resume the live picture, and the NEXT freeze
    // must hold something newer than the first one did.
    let mut p = Pipeline::new();
    let first = picture(16, 8);
    let mut a = first.clone();
    p.apply(&Settings::default(), &mut a);

    let mut frozen = flat(16, 8, 200);
    p.apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut frozen);
    assert_eq!(frozen, first);

    let mut live = flat(16, 8, 200);
    p.apply(&Settings::default(), &mut live);
    assert_eq!(live, flat(16, 8, 200), "the live picture did not resume");

    let mut second = flat(16, 8, 10);
    p.apply(&Settings { privacy: Privacy::Freeze, ..Default::default() }, &mut second);
    assert_eq!(second, flat(16, 8, 200), "the second freeze held the stale frame");
}
