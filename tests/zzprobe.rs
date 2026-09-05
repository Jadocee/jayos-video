use qs_video::effect::{box_blur_plane, Background, Pipeline, Settings};
use qs_video::mask::{self, Mask};
use qs_video::pixel::{Frame, NEUTRAL};

fn picture(w: usize, h: usize) -> Frame {
    let mut f = Frame::blank(w, h);
    for (i, p) in f.y.iter_mut().enumerate() {
        *p = ((i * 7) % 251) as u8;
    }
    for (i, p) in f.u.iter_mut().enumerate() {
        *p = ((i * 11) % 251) as u8;
    }
    for (i, p) in f.v.iter_mut().enumerate() {
        *p = ((i * 13) % 251) as u8;
    }
    f
}

#[test]
fn probe_blur_radius_bigger_than_plane() {
    for (w, h) in [(1usize, 1usize), (2, 2), (4, 3), (8, 5), (3, 9), (16, 16)] {
        for r in [1usize, 2, 5, 40, 300, 5000] {
            let mut plane: Vec<u8> = (0..w * h).map(|i| (i * 17 % 256) as u8).collect();
            let mut tmp = Vec::new();
            box_blur_plane(&mut plane, w, h, r, &mut tmp);
            assert_eq!(plane.len(), w * h);
        }
    }
    eprintln!("box_blur_plane survives radius > dimensions");
}

#[test]
fn probe_feather_extremes() {
    for (w, h) in [(1usize, 1usize), (2, 1), (1, 2), (256, 144), (4, 4)] {
        for s in [0i32, 1, 30, 100, -50, 1000] {
            let mut m = Mask::opaque(w, h);
            let mut scratch = Vec::new();
            mask::feather(&mut m, s, &mut scratch);
            assert!(m.is_consistent(), "{w}x{h} strength {s}");
        }
    }
    // The exact case in the brief: 144 rows, strength 100 -> r = 28.
    let mut m = Mask::new(256, 144);
    for row in 0..144 {
        for x in 0..256 {
            m.data[row * 256 + x] = if x < 128 { 255 } else { 0 };
        }
    }
    let mut scratch = Vec::new();
    mask::feather(&mut m, 100, &mut scratch);
    eprintln!("feather r=28 edge row: {:?}", &m.data[72 * 256 + 100..72 * 256 + 156]);
}

#[test]
fn probe_upscale_degenerate() {
    let mut dst = Mask::default();
    for (sw, sh) in [(0usize, 0usize), (1, 1), (1, 5), (5, 1), (2, 2)] {
        let src = Mask::opaque(sw, sh);
        for (dw, dh) in [(0usize, 0usize), (1, 1), (2, 2), (7, 3), (64, 64)] {
            mask::upscale(&src, dw, dh, &mut dst);
            assert!(dst.is_consistent(), "{sw}x{sh} -> {dw}x{dh}");
            if sw > 0 && sh > 0 && dw > 0 && dh > 0 {
                assert!(dst.data.iter().all(|&v| v == 255), "{sw}x{sh} -> {dw}x{dh} lost the mask");
            }
        }
    }
    eprintln!("upscale degenerate sizes are fine");
}

#[test]
fn probe_composite_every_size() {
    for w in [2usize, 4, 6, 8, 34, 128] {
        for h in [1usize, 2, 3, 5, 17, 65] {
            let mut f = picture(w, h);
            let bg = Frame::blank(w, h);
            let m = Mask::new(w, h);
            mask::composite(&mut f, &bg, &m);
            assert!(f.is_consistent(), "{w}x{h}");
            assert!(f.y.iter().all(|&v| v == 0), "{w}x{h} luma not replaced");
            assert!(f.u.iter().all(|&v| v == NEUTRAL), "{w}x{h} chroma not replaced");
        }
    }
    eprintln!("composite bounds hold for odd heights and width 2");
}

#[test]
fn probe_background_take_and_restore() {
    // Is `self.background` ever left empty for the next frame?
    let mut p = Pipeline::new();
    let m = Mask::opaque(64, 36);
    for s in [
        Settings { background: Background::Blur, ..Default::default() },
        Settings { background: Background::Colour, ..Default::default() },
        Settings { background: Background::Blur, background_blur: 0, ..Default::default() },
    ] {
        for _ in 0..3 {
            let mut f = picture(64, 36);
            p.apply_with_mask(&s, &mut f, Some(&m));
            assert!(f.is_consistent());
        }
    }
    eprintln!("no path leaves the background frame taken");
}

#[test]
fn probe_resolution_change_under_a_background() {
    let mut p = Pipeline::new();
    let s = Settings { background: Background::Colour, ..Default::default() };
    let m = Mask::new(256, 144); // all background
    let mut a = picture(128, 72);
    p.apply_with_mask(&s, &mut a, Some(&m));
    assert!(a.y.iter().all(|&v| v < 60), "128x72 was not replaced: {:?}", &a.y[..4]);
    // The camera changes resolution. Same mask object, new frame size.
    let mut b = picture(320, 180);
    p.apply_with_mask(&s, &mut b, Some(&m));
    eprintln!("after a size change, first luma bytes: {:?}", &b.y[..8]);
    assert!(b.is_consistent());
    // And a frame with NO new mask at the new size.
    let mut c = picture(320, 180);
    let before = c.y.clone();
    p.apply_with_mask(&s, &mut c, None);
    eprintln!("no-mask frame changed: {}", c.y != before);
}

#[test]
fn probe_repeated_same_mask() {
    // The daemon hands the SAME mask every frame until a new one arrives.
    let mut p = Pipeline::new();
    let s = Settings { background: Background::Colour, ..Default::default() };
    let mut m = Mask::new(256, 144);
    for row in 0..144 {
        for x in 0..256 {
            m.data[row * 256 + x] = if x < 128 { 255 } else { 0 };
        }
    }
    let mut seen = Vec::new();
    for _ in 0..10 {
        let mut f = picture(256, 144);
        p.apply_with_mask(&s, &mut f, Some(&m));
        seen.push(f.y[72 * 256 + 128]);
    }
    eprintln!("edge pixel over ten frames with one unchanging mask: {seen:?}");
}

#[test]
fn probe_blend_in_consistency() {
    let mut held = Mask::opaque(4, 4);
    let next = Mask::new(8, 2);
    mask::blend_in(&mut held, &next, 85);
    assert!(held.is_consistent());
    // An inconsistent `next`: does held inherit the inconsistency?
    let mut held2 = Mask::opaque(4, 4);
    let mut bad = Mask::opaque(8, 2);
    bad.data.truncate(3);
    mask::blend_in(&mut held2, &bad, 85);
    eprintln!("held after a bad next: consistent={} len={} dims={}x{}",
        held2.is_consistent(), held2.data.len(), held2.width, held2.height);
}

#[test]
fn probe_colour_strings() {
    for t in ["#ffffff", "ffffff", "  #00ff00 ", "###abcdef", "#ABCDEF", "#fff",
              "#gggggg", "", "#ffffff\n", "0xffffff", "ffffff  ", "#ffffff#"] {
        eprintln!("{t:?} -> {:?}", mask::parse_colour(t));
    }
    // Whatever survives clamp must then be usable.
    for t in ["###abcdef", "  ff0000", "#FfAa00"] {
        let mut s = Settings { background_colour: t.into(), ..Default::default() };
        s.clamp();
        let mut f = picture(8, 4);
        let sb = Settings { background: Background::Colour, ..s.clone() };
        Pipeline::new().apply_with_mask(&sb, &mut f, Some(&Mask::new(8, 4)));
        eprintln!("  after clamp {:?} -> luma {}", s.background_colour, f.y[0]);
    }
}
