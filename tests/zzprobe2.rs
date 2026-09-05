use qs_video::effect::{Background, Pipeline, Settings};
use qs_video::mask::Mask;
use qs_video::pixel::Frame;

/// A frame whose left half is white and right half is black.
fn split_picture(w: usize, h: usize) -> Frame {
    let mut f = Frame::blank(w, h);
    for row in 0..h {
        for x in 0..w {
            f.y[row * w + x] = if x < w / 2 { 235 } else { 16 };
        }
    }
    f
}

/// A mask that calls the left half a person and the right half background.
fn split_mask(w: usize, h: usize) -> Mask {
    let mut m = Mask::new(w, h);
    for row in 0..h {
        for x in 0..w {
            m.data[row * w + x] = if x < w / 2 { 255 } else { 0 };
        }
    }
    m
}

const BG_Y: u8 = 48; // #303034 -> luma 48

fn describe(f: &Frame) -> Vec<(usize, u8)> {
    let row = f.height / 2;
    (0..8).map(|i| {
        let x = i * (f.width - 1) / 7;
        (x, f.y[row * f.width + x])
    }).collect()
}

#[test]
fn mirror_moves_the_picture_but_not_the_mask() {
    let (w, h) = (128usize, 72usize);
    let m = split_mask(w, h);
    let s = Settings {
        background: Background::Colour,
        background_feather: 0,
        mirror: true,
        ..Default::default()
    };
    let mut f = split_picture(w, h);
    Pipeline::new().apply_with_mask(&s, &mut f, Some(&m));
    eprintln!("mirror + background: {:?}", describe(&f));
    // After the mirror the person (235) is on the RIGHT of the output. The
    // mask still says the LEFT is the person, so the person is the part that
    // gets replaced.
    let row = h / 2;
    let left = f.y[row * w + 4];
    let right = f.y[row * w + w - 5];
    eprintln!("left={left} right={right}  (person was 235, background is {BG_Y})");
    assert_ne!(right, BG_Y, "the mirrored person was replaced by the background");
}

#[test]
fn a_pan_moves_the_picture_but_not_the_mask() {
    let (w, h) = (128usize, 72usize);
    let m = split_mask(w, h);
    let s = Settings {
        background: Background::Colour,
        background_feather: 0,
        zoom: 200,
        pan_x: -100, // hard left: the crop is entirely the person
        ..Default::default()
    };
    let mut f = split_picture(w, h);
    let mut zoomed_only = split_picture(w, h);
    Pipeline::new().apply(&Settings { background: Background::Off, ..s.clone() }, &mut zoomed_only);
    eprintln!("zoom only:              {:?}", describe(&zoomed_only));
    Pipeline::new().apply_with_mask(&s, &mut f, Some(&m));
    eprintln!("zoom + background:      {:?}", describe(&f));
    let row = h / 2;
    let replaced = (0..w).filter(|&x| f.y[row * w + x] == BG_Y).count();
    eprintln!("pixels replaced by the background on the middle row: {replaced}/{w}");
    eprintln!("pixels that were person in the zoomed picture: {}/{w}",
        (0..w).filter(|&x| zoomed_only.y[row * w + x] > 100).count());
    assert_eq!(replaced, 0, "the crop was all person, yet {replaced} pixels were replaced");
}

#[test]
fn a_flip_moves_the_picture_but_not_the_mask() {
    let (w, h) = (128usize, 72usize);
    // Top half person, bottom half not.
    let mut f = Frame::blank(w, h);
    let mut m = Mask::new(w, h);
    for row in 0..h {
        for x in 0..w {
            let person = row < h / 2;
            f.y[row * w + x] = if person { 235 } else { 16 };
            m.data[row * w + x] = if person { 255 } else { 0 };
        }
    }
    let s = Settings {
        background: Background::Colour,
        background_feather: 0,
        flip: true,
        ..Default::default()
    };
    Pipeline::new().apply_with_mask(&s, &mut f, Some(&m));
    let col = w / 2;
    let top = f.y[2 * w + col];
    let bottom = f.y[(h - 3) * w + col];
    eprintln!("flip + background: top={top} bottom={bottom} (person 235, bg {BG_Y})");
    assert_ne!(bottom, BG_Y, "the flipped person was replaced by the background");
}
