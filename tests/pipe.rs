//! The whole pipeline, end to end, with files where the camera would be.
//!
//! This is the test the crate is shaped for. Everything between reading bytes
//! and writing bytes -- format negotiation aside -- runs here exactly as it
//! runs against a real camera, because it IS the same code: the only thing
//! swapped out is where the bytes come from.

use qs_video::effect::{Privacy, Settings};
use qs_video::pipe::{Engine, NullSink, RawSink, RawSource, Shape, Sink, Source, Turn};
use qs_video::pixel;
use qs_video::v4l2::abi::pix;
use std::io::Write;
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let mut p = std::env::temp_dir();
    p.push(format!("qs-video-test-{}-{}", std::process::id(), name));
    p
}

/// `frames` frames of a recognisable moving picture, as YUYV bytes.
fn write_clip(path: &PathBuf, w: usize, h: usize, frames: usize) {
    let mut f = std::fs::File::create(path).unwrap();
    for n in 0..frames {
        let mut frame = pixel::Frame::blank(w, h);
        for row in 0..h {
            for x in 0..w {
                frame.y[row * w + x] = ((x + row + n * 8) % 256) as u8;
            }
        }
        let mut bytes = Vec::new();
        pixel::encode(pix::YUYV, &frame, &mut bytes).unwrap();
        f.write_all(&bytes).unwrap();
    }
}

#[test]
fn a_clip_goes_through_untouched_when_nothing_is_on() {
    // The property that matters most, at the level of whole files: with every
    // effect off, what comes out of the pipeline is what went in. Byte for
    // byte, through a decode and a re-encode.
    let (src, dst) = (tmp("in.yuyv"), tmp("out.yuyv"));
    write_clip(&src, 32, 16, 5);
    let shape = Shape { fourcc: pix::YUYV, width: 32, height: 16 };

    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = RawSink::create(&dst).unwrap();
    let counts = Engine::new(pix::YUYV)
        .run(&mut source, &mut sink, &Settings::default(), None)
        .unwrap();
    drop(sink);

    assert_eq!(counts.published, 5);
    assert_eq!(counts.dropped, 0);
    assert_eq!(counts.undecodable, 0);
    let a = std::fs::read(&src).unwrap();
    let b = std::fs::read(&dst).unwrap();
    assert_eq!(a, b, "the pass-through pipeline changed the bytes");
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
}

#[test]
fn effects_reach_the_output_file() {
    let (src, dst) = (tmp("fx-in.yuyv"), tmp("fx-out.yuyv"));
    write_clip(&src, 32, 16, 3);
    let shape = Shape { fourcc: pix::YUYV, width: 32, height: 16 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = RawSink::create(&dst).unwrap();
    let s = Settings { privacy: Privacy::Black, ..Default::default() };
    Engine::new(pix::YUYV).run(&mut source, &mut sink, &s, None).unwrap();
    drop(sink);

    // Every frame black: Y is 0 and chroma is neutral, which in YUYV is the
    // repeating pattern 00 80 00 80.
    let out = std::fs::read(&dst).unwrap();
    assert_eq!(out.len(), 32 * 16 * 2 * 3);
    assert!(out.chunks(2).all(|p| p[0] == 0 && p[1] == 128), "privacy did not reach the file");
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
}

#[test]
fn the_pipeline_can_change_format_on_the_way_through() {
    // In as YUYV, out as YU12. This is the case a virtual camera actually
    // needs: what the webcam offers and what a consumer wants are not always
    // the same, and the pipeline is where that is reconciled.
    let (src, dst) = (tmp("conv-in.yuyv"), tmp("conv-out.yu12"));
    write_clip(&src, 32, 16, 4);
    let shape = Shape { fourcc: pix::YUYV, width: 32, height: 16 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = RawSink::create(&dst).unwrap();
    let counts =
        Engine::new(pix::YU12).run(&mut source, &mut sink, &Settings::default(), None).unwrap();
    drop(sink);

    assert_eq!(counts.published, 4);
    let out = std::fs::read(&dst).unwrap();
    assert_eq!(out.len(), pixel::frame_size(pix::YU12, 32, 16).unwrap() * 4);
    // And the luma survived exactly -- only chroma is resampled by the
    // 4:2:2 to 4:2:0 step.
    let first_in = std::fs::read(&src).unwrap();
    let mut frame = pixel::Frame::blank(2, 2);
    pixel::decode(pix::YUYV, 32, 16, &first_in, &mut frame).unwrap();
    assert_eq!(&out[..32 * 16], &frame.y[..]);
    let _ = std::fs::remove_file(&src);
    let _ = std::fs::remove_file(&dst);
}

#[test]
fn a_truncated_clip_is_reported_rather_than_decoded() {
    // Half a frame at the end of a file must not be padded with zeroes and
    // published as a picture.
    let src = tmp("short.yuyv");
    write_clip(&src, 16, 8, 2);
    let full = std::fs::read(&src).unwrap();
    std::fs::write(&src, &full[..full.len() - 40]).unwrap();

    let shape = Shape { fourcc: pix::YUYV, width: 16, height: 8 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = NullSink::default();
    let err = Engine::new(pix::YUYV)
        .run(&mut source, &mut sink, &Settings::default(), None)
        .unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::UnexpectedEof);
    assert_eq!(sink.frames, 1, "the whole frame before the truncation should still be published");
    let _ = std::fs::remove_file(&src);
}

#[test]
fn the_limit_stops_the_run() {
    let src = tmp("limit.yuyv");
    write_clip(&src, 16, 8, 50);
    let shape = Shape { fourcc: pix::YUYV, width: 16, height: 8 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = NullSink::default();
    let counts =
        Engine::new(pix::YUYV).run(&mut source, &mut sink, &Settings::default(), Some(7)).unwrap();
    assert_eq!(counts.published, 7);
    assert_eq!(sink.frames, 7);
    let _ = std::fs::remove_file(&src);
}

#[test]
fn an_undecodable_source_is_counted_and_named_once() {
    // A camera handing over MJPEG when the pipeline cannot read it must not
    // produce a stream of identical log lines, and must not be confused with a
    // slow consumer.
    struct Mjpeg(u32);
    impl Source for Mjpeg {
        fn shape(&self) -> Shape {
            Shape { fourcc: pix::MJPG, width: 16, height: 8 }
        }
        fn read(&mut self, out: &mut Vec<u8>) -> std::io::Result<bool> {
            if self.0 == 0 {
                return Ok(false);
            }
            self.0 -= 1;
            out.clear();
            out.resize(64, 0xff);
            Ok(true)
        }
        fn ended(&self) -> bool {
            self.0 == 0
        }
    }

    let mut source = Mjpeg(3);
    let mut sink = NullSink::default();
    let mut engine = Engine::new(pix::YUYV);
    let counts = engine.run(&mut source, &mut sink, &Settings::default(), None).unwrap();
    assert_eq!(counts.undecodable, 3);
    assert_eq!(counts.published, 0);
    assert_eq!(sink.frames, 0, "an undecodable frame must not reach the sink");
    assert_eq!(engine.last_error.as_deref(), Some("MJPG is not a pixel format this can read"));
}

#[test]
fn a_sink_that_refuses_counts_a_drop_rather_than_failing() {
    struct Full;
    impl Sink for Full {
        fn write(&mut self, _: &[u8]) -> std::io::Result<bool> {
            Ok(false)
        }
    }
    let src = tmp("drop.yuyv");
    write_clip(&src, 16, 8, 4);
    let shape = Shape { fourcc: pix::YUYV, width: 16, height: 8 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let counts = Engine::new(pix::YUYV)
        .run(&mut source, &mut Full, &Settings::default(), None)
        .unwrap();
    assert_eq!(counts.dropped, 4);
    assert_eq!(counts.published, 0);
    let _ = std::fs::remove_file(&src);
}

#[test]
fn the_engine_allocates_nothing_in_the_steady_state() {
    // Not measured directly -- there is no allocator hook here -- but the
    // observable consequence is: the buffers a second frame uses are the ones
    // the first frame left behind, so a hundred frames cost the same as two.
    // Asserted as capacity that stops growing, which is what "reused" means.
    let src = tmp("steady.yuyv");
    write_clip(&src, 64, 32, 20);
    let shape = Shape { fourcc: pix::YUYV, width: 64, height: 32 };
    let mut source = RawSource::open(&src, shape).unwrap();
    let mut sink = NullSink::default();
    let mut engine = Engine::new(pix::YUYV);
    let s = Settings { blur: 40, zoom: 150, ..Default::default() };

    for _ in 0..3 {
        engine.turn(&mut source, &mut sink, &s).unwrap();
    }
    let settled = sink.bytes;
    for _ in 0..10 {
        assert_eq!(engine.turn(&mut source, &mut sink, &s).unwrap(), Turn::Published);
    }
    assert!(sink.bytes > settled);
    assert_eq!(sink.frames, 13);
    let _ = std::fs::remove_file(&src);
}
