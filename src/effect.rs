//! The effects, and the order they happen in.
//!
//! Everything here is pure: a [`Frame`] in, the same frame changed, no device
//! and no clock. That is what lets the whole chain be tested on a build machine
//! with no camera, which is the only kind of machine this repository is built
//! on.
//!
//! THE ORDER IS THE DESIGN. The individual effects are arithmetic; the sequence
//! is the part that can be wrong in a way nobody notices until a picture looks
//! odd and no one can say why.
//!
//! 1. SHARPEN, first, because it is a LENS CORRECTION and its radius belongs to
//!    the sensor's grid rather than to the output's. Sharpening after a
//!    bilinear upscale amplifies the interpolation's own 8-bit stairs instead
//!    of the picture: measured on a quantised 1-D model, sharpen-after-zoom is
//!    2.0 to 2.4 times rougher in second differences on fine texture and 1.2 to
//!    1.4 times on a hard edge, while on a smooth gradient the two are within
//!    3% -- so it is invisible on the signal nobody minds and worst on the
//!    detail a face is made of. This was the wrong way round in the first
//!    version.
//! 2. FRAMING -- zoom, pan. Everything after this is output-referred, so every
//!    radius and block size chosen below is measured in OUTPUT pixels. A blur
//!    applied before a 2x zoom would be twice the radius the person asked for
//!    and would change when they zoomed, which is not a thing a blur slider
//!    should do.
//! 3. MIRROR and FLIP. Index permutations; they commute with everything
//!    per-pixel. Here, so nothing downstream has to think about handedness.
//! 4. COLOUR -- brightness, contrast, gamma, saturation, tint. Before anything
//!    spatial, and this one IS correctness: gamma is not linear, so the average
//!    of two gamma-corrected pixels is not the gamma correction of their
//!    average. Blurring first would apply a curve to a number that is already a
//!    mean -- a slightly wrong picture whose wrongness varies with local
//!    contrast, which reads as inconsistent brightness in the blurred parts.
//! 5. PIXELATE, then BLUR. Both are privacy, and both must be able to destroy
//!    what the sharpener put back -- the other order lets a sharpener
//!    re-amplify the high frequencies a privacy blur left behind, which is a
//!    privacy failure rather than an aesthetic one. Pixelate before blur
//!    because a mosaic then softened is a soft mosaic, while a blur then
//!    mosaicked is just a mosaic.
//! 6. PRIVACY, last, because it is not an effect but an override: it replaces
//!    the picture, and nothing before it needs computing when it is on.
//!
//! THE BACKGROUND EFFECTS ARE HERE AND THE MODEL IS NOT.
//!
//! `background` blurs or replaces everything that is not a person, which needs
//! to know which pixels those are -- a segmentation model. The model lives in
//! `segment.rs`, behind a feature flag, and this file never learns it exists:
//! it is handed a [`Mask`] and composites with it. Everything about the result
//! that can be wrong -- the upsampling, the feathering, the blend, what happens
//! before the first mask arrives -- is arithmetic over that plane, and is
//! tested on a machine with no model compiled in.
//!
//! `blur` and `background` are different features that share a word. `blur`
//! is privacy: it destroys the whole picture, needs no model, and is honest
//! about being a blur. `background` is videoconferencing polish and depends on
//! a model being built in and having answered.
//!
//! Ninety- and two-hundred-seventy-degree rotation. They transpose the frame,
//! and the virtual device's format was negotiated with a width and a height
//! before any of this ran. Rotating by a quarter turn means renegotiating that
//! format, which every consumer of the virtual camera would have to survive
//! mid-stream, and consumers do not. A hundred and eighty degrees is a flip and
//! a mirror, which is why that one IS here.
//!
//! Vignette, film grain, colour-swap novelties. They are a filter menu, not a
//! camera, and a settings page that carries them is a worse settings page.
//!
//! WHAT IT COSTS, MEASURED
//!
//! One core, release build, milliseconds per frame. The budget is 33 ms at
//! thirty frames a second.
//!
//! | effect              | 1280x720 | 1920x1080 |
//! |---------------------|----------|-----------|
//! | decode + encode     |      2.5 |       4.6 |
//! | colour (all of it)  |      2.6 |       6.5 |
//! | mirror + flip       |      2.3 |       6.2 |
//! | pixelate            |      2.3 |       6.4 |
//! | zoom (bilinear)     |      8.4 |      18.6 |
//! | sharpen             |      4.1 |         - |
//! | blur, hardest       |     12.7 |      29.9 |
//! | every one at once   |     21.2 |      50.0 |
//! | background colour   |      7.0 |         - |
//! | background blur     |     17.0 |         - |
//!
//! The last two exclude the segmentation model, which runs on its own thread --
//! see `segment.rs` for why that is sound and what the model costs.
//!
//! Read the last row honestly: at 1080p, everything on at once does not hold
//! thirty frames a second on one core, and frames will be dropped. Every
//! realistic combination does -- a typical zoom-and-mirror-and-brighten is
//! 20 ms there -- and the daemon asks for 720p by default, where the whole
//! chain has twelve milliseconds to spare. It is a real limit and it is named
//! here rather than discovered.
//!
//! The blur is where the time goes, and it was worse: the first version divided
//! by the window width per output sample, which at eleven million samples a
//! frame cost 27.6 ms at 720p on its own. `box_blur_plane` explains what
//! replaced it.
//!
//! ON DUPLICATING THE CAMERA'S OWN CONTROLS
//!
//! Brightness, contrast, gamma and saturation are things a UVC webcam usually
//! implements ITSELF, and JayOS's `jayos-camera set` already writes them -- its
//! Camera page draws whatever the device reports. Doing in software what the sensor
//! can do in hardware is worse: the camera applies its correction before
//! quantising to eight bits, and this applies it after, so the software version
//! throws away levels the hardware version keeps.
//!
//! They are here anyway, for the case the hardware one does not cover: plenty
//! of cheap sensors declare no gamma control and some declare nothing at all,
//! and a control that exists only on some machines is not something a settings
//! page can rely on. The rule the interface should state, and which
//! docs/VIDEO.md and JayOS's Camera page do, is: use the camera's own control
//! when it has one, and these when it does not.

use crate::mask::{self, Mask};
use crate::pixel::{clamp8, Frame, NEUTRAL};
use serde::{Deserialize, Serialize};

/// What to do with the picture.
///
/// One flat struct, serialised as the daemon's whole configuration. Defaults
/// are "do nothing", so a settings file with one key in it is a valid one and
/// an absent file is a pass-through pipeline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// 100 is the whole frame; 400 is four times in. Below 100 is refused
    /// rather than clamped to a zoom out, because there is nothing outside the
    /// frame to zoom out to.
    pub zoom: i32,
    /// Where the crop sits, as a percentage of the slack the zoom leaves.
    /// -100 is hard left or top, 100 is hard right or bottom, 0 is centred. In
    /// units of slack rather than pixels so that panning does not have to be
    /// re-chosen every time the zoom changes.
    pub pan_x: i32,
    pub pan_y: i32,

    /// Left to right.
    ///
    /// DEFAULT OFF, and this is the one default worth arguing about. A mirrored
    /// self-view feels right because it is what a mirror does, and every
    /// conferencing application already mirrors YOUR OWN preview for exactly
    /// that reason -- while sending the unmirrored picture to everyone else.
    /// Mirroring here would therefore do two wrong things at once: everyone
    /// else would see your text and your face backwards, and your own preview,
    /// mirrored a second time by the application, would look correct. The
    /// person would then be the only one who could not see the problem.
    pub mirror: bool,
    /// Top to bottom. With `mirror`, a half turn -- which is what a camera
    /// mounted upside down needs.
    pub flip: bool,

    /// -100 to 100, added to luma.
    pub brightness: i32,
    /// -100 to 100. 0 is unchanged, 100 doubles the distance from mid-grey.
    pub contrast: i32,
    /// -100 to 100. Positive lifts the midtones, negative deepens them.
    ///
    /// A LOOK, NOT A COLORIMETRIC OPERATION. This applies a power curve to Y',
    /// which is already gamma-encoded; a colorimetrically correct gamma would
    /// linearise first, and nothing here does. It is the right trade for a
    /// webcam effect and the wrong word for what it does, so the word is
    /// explained rather than changed -- everybody's slider is called gamma.
    pub gamma: i32,
    /// -100 to 100. -100 is monochrome, 100 is twice the colour.
    pub saturation: i32,
    /// -100 (cooler, bluer) to 100 (warmer, more orange).
    ///
    /// CALLED TINT AND NOT TEMPERATURE, DELIBERATELY.
    ///
    /// A camera's own `V4L2_CID_WHITE_BALANCE_TEMPERATURE` takes a real Kelvin
    /// value and the sensor applies it as a channel gain on raw Bayer data,
    /// before demosaicing and before quantising to eight bits, where it is
    /// exact and free. This is an offset on Cb and Cr of an
    /// already-demosaiced, already-clipped, already-8-bit picture. The two are
    /// not the same operation and the better one is on the Camera page.
    ///
    /// Naming this "temperature" would put two controls with the same name and
    /// different meanings in the same settings panel, one of them a worse copy
    /// of the other -- which is exactly the mistake the header above warns
    /// about, made in the interface instead of in the code.
    pub tint: i32,

    /// 0 to 100. An unsharp mask against a soft lens.
    pub sharpen: i32,
    /// 0 to 100, scaled to the frame's height so the same number looks the
    /// same at every resolution.
    pub blur: i32,
    /// 0 to 100, likewise.
    pub pixelate: i32,

    /// What to do with everything that is not a person.
    ///
    /// Needs a segmentation model, so it does nothing at all in a build without
    /// one -- and the daemon says so rather than silently ignoring it.
    pub background: Background,
    /// How hard to blur the background, when `background` is `blur`. Scaled to
    /// the frame's height like every other radius here.
    pub background_blur: i32,
    /// The colour used when `background` is `colour`, as `#rrggbb`.
    pub background_colour: String,
    /// How far to soften the mask's edge, 0 to 100.
    ///
    /// A blur of the MASK rather than of the picture: it widens the band where
    /// foreground fades into background, which is the difference between depth
    /// of field and a cut-out.
    pub background_feather: i32,

    /// The override.
    pub privacy: Privacy,
}

/// What replaces the background.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Background {
    #[default]
    Off,
    /// Blur it, leaving the person sharp.
    Blur,
    /// A flat colour.
    Colour,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            zoom: 100,
            pan_x: 0,
            pan_y: 0,
            mirror: false,
            flip: false,
            brightness: 0,
            contrast: 0,
            gamma: 0,
            saturation: 0,
            tint: 0,
            sharpen: 0,
            blur: 0,
            pixelate: 0,
            background: Background::Off,
            background_blur: 60,
            background_colour: "#303034".into(),
            background_feather: 30,
            privacy: Privacy::Off,
        }
    }
}

/// What the camera shows when it is not showing the camera.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Privacy {
    #[default]
    Off,
    /// A black frame. Unambiguous: nobody mistakes it for a camera that has
    /// frozen or a call that has dropped.
    Black,
    /// The last frame before privacy was turned on, held.
    ///
    /// The polite option -- the picture does not lurch -- and the dishonest
    /// one, because a still frame of a person is exactly what a person looks
    /// like when they are pretending to be at their desk. Offered, not
    /// defaulted to.
    Freeze,
}

impl Settings {
    /// Bring every field into the range its documentation claims.
    ///
    /// CALLED ON EVERY LOAD, because these come from a JSON file a person may
    /// edit and from a socket anything may write. Every loop below indexes with
    /// arithmetic derived from these numbers; a zoom of 0 is a division by
    /// zero, and a negative blur radius is a slice index that panics.
    pub fn clamp(&mut self) {
        self.zoom = self.zoom.clamp(100, 400);
        self.pan_x = self.pan_x.clamp(-100, 100);
        self.pan_y = self.pan_y.clamp(-100, 100);
        self.brightness = self.brightness.clamp(-100, 100);
        self.contrast = self.contrast.clamp(-100, 100);
        self.gamma = self.gamma.clamp(-100, 100);
        self.saturation = self.saturation.clamp(-100, 100);
        self.tint = self.tint.clamp(-100, 100);
        self.sharpen = self.sharpen.clamp(0, 100);
        self.blur = self.blur.clamp(0, 100);
        self.pixelate = self.pixelate.clamp(0, 100);
        self.background_blur = self.background_blur.clamp(0, 100);
        self.background_feather = self.background_feather.clamp(0, 100);
        // An unparseable colour becomes the default rather than failing the
        // whole settings load: one bad hex string should not take the pipeline
        // down, and the value it falls back to is visible enough to notice.
        if crate::mask::parse_colour(&self.background_colour).is_none() {
            self.background_colour = "#303034".into();
        }
    }

    /// Whether this asks for something a segmentation model has to provide.
    pub fn wants_mask(&self) -> bool {
        self.background != Background::Off && self.privacy == Privacy::Off
    }

    /// Whether this would change the picture at all.
    ///
    /// The fast path that matters: a daemon running with everything off should
    /// copy frames and touch nothing, and a person who turns every slider back
    /// to zero should get their camera back byte for byte. Checked rather than
    /// assumed, so "off" cannot quietly become "almost off".
    pub fn is_identity(&self) -> bool {
        *self == Settings::default()
    }
}

/// The scratch space an effects chain needs, kept across frames.
///
/// A `Pipeline` rather than free functions because three of the effects cannot
/// work in place -- a blur reading pixels it has already written is a smear,
/// not a blur -- and allocating their scratch per frame is thirty allocations a
/// second of a megabyte each.
#[derive(Debug)]
pub struct Pipeline {
    /// A whole second frame, for the effects that read one and write another.
    scratch: Frame,
    /// One plane's worth, for the separable blur's intermediate pass.
    plane: Vec<u8>,
    /// The last frame delivered, for `Privacy::Freeze`.
    held: Option<Frame>,
    /// The most recent mask, upsampled to the frame and smoothed across time.
    ///
    /// Held here rather than passed in, because the temporal average is state:
    /// the whole point is that this frame's mask depends on the last one's.
    held_mask: Mask,
    /// The newest mask, feathered, before it is averaged into `small_mask`.
    fresh_mask: Mask,
    /// Whether `small_mask` holds anything worth compositing. Not
    /// `small_mask.width > 0`: a mask is only meaningful once one has arrived,
    /// and an empty one and a never-set one look the same from the outside.
    have_mask: bool,
    /// Frames since the last mask arrived. See [`MASK_EXPIRES_AFTER`].
    stale: u32,
    /// The temporally-averaged mask, at the MODEL's resolution.
    ///
    /// The average is kept small and upsampled per frame rather than kept
    /// large: see the note in `background` for the seven milliseconds that
    /// buys.
    small_mask: Mask,
    /// The background, built per frame and composited through the mask.
    background: Frame,
    /// 256 entries: brightness, contrast and gamma folded into one table.
    luma: [u8; 256],
    /// What `luma` was built for, so it is rebuilt only when it changes.
    luma_for: (i32, i32, i32),
}

/// `Default` is `new`, not a derive.
///
/// A derived one would leave `luma` all zeroes and `luma_for` claiming to hold
/// the neutral setting, so the first frame through a default pipeline would be
/// mapped through a table of zeroes -- a black picture, from a struct that
/// says every effect is off.
impl Default for Pipeline {
    fn default() -> Pipeline {
        Pipeline::new()
    }
}

impl Pipeline {
    pub fn new() -> Pipeline {
        let mut p = Pipeline {
            scratch: Frame::blank(0, 0),
            plane: Vec::new(),
            held_mask: Mask::default(),
            fresh_mask: Mask::default(),
            small_mask: Mask::default(),
            have_mask: false,
            stale: 0,
            background: Frame::blank(0, 0),
            held: None,
            luma: [0; 256],
            // Not (0,0,0): that is a real setting, and leaving the cache
            // claiming to hold it would skip the first build and use a table
            // of zeroes -- a black picture.
            luma_for: (i32::MIN, 0, 0),
        };
        p.build_luma(0, 0, 0);
        p
    }

    /// Run the chain over `frame`, in place, with no segmentation mask.
    ///
    /// Every background effect is skipped -- there is nothing to composite
    /// against. That is the honest behaviour for a build without a model and
    /// for the frames before the first mask arrives.
    pub fn apply(&mut self, s: &Settings, frame: &mut Frame) {
        self.apply_with_mask(s, frame, None);
    }

    /// Run the chain over `frame`, using `mask` for the background effects.
    ///
    /// `mask` is at the MODEL's resolution, not the frame's -- upsampling and
    /// smoothing it is this function's job, because both depend on state it
    /// owns.
    pub fn apply_with_mask(&mut self, s: &Settings, frame: &mut Frame, mask: Option<&Mask>) {
        debug_assert!(frame.is_consistent());

        // FORGETTING THE OUTLINE COMES FIRST, BEFORE THE PRIVACY RETURN.
        //
        // `wants_mask` is false while privacy is on as well as while the
        // background is off, and the daemon drops the segmenter in both cases
        // -- so when privacy is switched off again there is no mask, the model
        // has to load and run before there is one, and a held outline would be
        // composited against those frames. Turn privacy on, move, turn it off:
        // without this the first second is cut around where you used to be.
        //
        // Written as `!wants_mask()` rather than repeating the condition, so
        // the two cannot drift.
        if !s.wants_mask() {
            self.have_mask = false;
        }

        // PRIVACY SHORT-CIRCUITS, both kinds. It is an override rather than an
        // effect, so nothing before it needs computing -- and running the chain
        // and then discarding the result would be the most expensive way to
        // publish a still frame.
        //
        // The held frame only serves if it is the same shape. A camera that
        // changed resolution while privacy was on would otherwise have a frame
        // of the old size copied into the new one.
        match s.privacy {
            Privacy::Black => {
                blacken(frame);
                return;
            }
            Privacy::Freeze => {
                match &self.held {
                    Some(h) if h.width == frame.width && h.height == frame.height => {
                        frame.y.copy_from_slice(&h.y);
                        frame.u.copy_from_slice(&h.u);
                        frame.v.copy_from_slice(&h.v);
                    }
                    // Nothing held, or the wrong size. Black rather than the
                    // live picture: turning privacy on must never leak the
                    // frame that is arriving.
                    _ => blacken(frame),
                }
                return;
            }
            Privacy::Off => {}
        }

        if s.sharpen > 0 {
            self.sharpen(s.sharpen, frame);
        }
        if s.zoom > 100 || s.pan_x != 0 || s.pan_y != 0 {
            self.zoom(s, frame);
        }
        if s.mirror {
            mirror(frame);
        }
        if s.flip {
            flip(frame);
        }
        if s.brightness != 0 || s.contrast != 0 || s.gamma != 0 {
            self.build_luma(s.brightness, s.contrast, s.gamma);
            for p in frame.y.iter_mut() {
                *p = self.luma[*p as usize];
            }
        }
        if s.saturation != 0 || s.tint != 0 {
            chroma(s.saturation, s.tint, frame);
        }
        // THE BACKGROUND, BEFORE THE PRIVACY EFFECTS AND AFTER EVERYTHING ELSE.
        //
        // After the geometry, because the mask is composited against the frame
        // as it will be published and a mask upsampled to a pre-zoom frame
        // would be in the wrong place. After the colour, because the background
        // is built FROM the frame and should carry the same correction the
        // foreground does -- a blurred background that missed the brightness
        // slider looks like a different photograph.
        //
        // Before pixelate and blur, because those are privacy: whatever the
        // background is, a privacy blur is entitled to destroy it.
        if s.background != Background::Off {
            self.background(s, frame, mask);
        }

        if s.pixelate > 0 {
            pixelate(s.pixelate, frame);
        }
        if s.blur > 0 {
            self.blur(s.blur, frame);
        }
        self.hold(frame);
    }

    /// Blur or replace everything the mask does not call a person.
    ///
    /// NO MASK MEANS NO CHANGE, and that is the important case rather than an
    /// edge one. It covers a build with no model, the seconds before the first
    /// inference finishes, and a model that has stopped answering. The
    /// alternative -- treating a missing mask as "all background" -- would blur
    /// or replace the entire picture including the person, which is a far worse
    /// answer than doing nothing.
    fn background(&mut self, s: &Settings, frame: &mut Frame, mask: Option<&Mask>) {
        // SMOOTHED AND FEATHERED AT THE MODEL'S RESOLUTION, THEN UPSAMPLED.
        //
        // Both operations were done the other way round at first, on the
        // upsampled mask, and it cost about 7 ms a frame at 720p -- two extra
        // passes over 921,600 samples instead of two over 36,864, a factor of
        // twenty-five for no visible gain. Bilinear upsampling smooths anyway,
        // so feathering before it lands in the same place; and a temporal
        // average of the small masks is the same average, computed on the data
        // that actually differs between frames.
        //
        // What it costs is granularity: a radius of one small sample becomes
        // five output pixels at 720p, so the feather slider moves in steps
        // rather than continuously. That is invisible on a soft edge and worth
        // the seven milliseconds.
        // A MASK THAT STOPS ARRIVING EXPIRES.
        //
        // The header above promises that no mask means no change, and lists "a
        // model that has stopped answering" among the cases. It did not: the
        // last mask was composited for as long as the daemon ran, so a person
        // who walked away left their outline cut into the picture indefinitely.
        // A stale shape is worse than no effect -- it is wrong about where the
        // person is, and confidently.
        //
        // Thirty frames is about a second of video and decisively broken: the
        // model answers in twenty milliseconds, so at thirty frames a second a
        // mask arrives every frame or two. Nothing for thirty means the thread
        // is gone, not that it is behind.
        match mask {
            Some(_) => self.stale = 0,
            None => {
                self.stale = self.stale.saturating_add(1);
                if self.stale > MASK_EXPIRES_AFTER {
                    self.have_mask = false;
                }
            }
        }

        if let Some(m) = mask {
            if m.is_consistent() && m.width > 0 && m.height > 0 {
                self.fresh_mask.width = m.width;
                self.fresh_mask.height = m.height;
                self.fresh_mask.data.clear();
                self.fresh_mask.data.extend_from_slice(&m.data);
                mask::feather(&mut self.fresh_mask, s.background_feather, &mut self.plane);
                // A third of the way toward the new mask each time. See
                // `mask::blend_in` for why the average exists at all.
                mask::blend_in(&mut self.small_mask, &self.fresh_mask, 85);
                self.have_mask = true;
            }
        }
        if !self.have_mask {
            return;
        }

        // THE MASK IS PUT THROUGH THE SAME GEOMETRY THE FRAME WAS.
        //
        // The model is given the camera's picture, before any effect runs --
        // which is right, it is what the model was trained on. So the mask it
        // returns describes the SOURCE frame, and by the time it is composited
        // the frame has been zoomed, panned, mirrored and flipped out from
        // under it.
        //
        // Without this the mask stays where the person WAS. Turn on mirror and
        // a background blur together and the person is blurred while the
        // background stays sharp, because the mask still says the left half is
        // the person and the person is now on the right. Found by a review that
        // wrote the test before reading the code.
        //
        // Only geometry, and only the geometry that runs BEFORE this point:
        // sharpen and the colour rows move no pixels, and pixelate and blur
        // come after.
        mask::upscale(&self.small_mask, frame.width, frame.height, &mut self.held_mask);
        let (w, h) = (frame.width, frame.height);
        if s.zoom > 100 || s.pan_x != 0 || s.pan_y != 0 {
            let (x0, y0, src_w, src_h) = crop_rect(s, w, h);
            self.plane.clear();
            self.plane.resize(w * h, 0);
            sample_plane(&self.held_mask.data, w, h, &mut self.plane, w, h, x0, y0, src_w, src_h);
            std::mem::swap(&mut self.held_mask.data, &mut self.plane);
        }
        if s.mirror {
            mirror_plane(&mut self.held_mask.data, w, h);
        }
        if s.flip {
            flip_plane(&mut self.held_mask.data, w, h);
        }

        self.background.reshape(frame.width, frame.height);
        match s.background {
            Background::Blur => {
                self.background.y.copy_from_slice(&frame.y);
                self.background.u.copy_from_slice(&frame.u);
                self.background.v.copy_from_slice(&frame.v);
                let mut bg = std::mem::take(&mut self.background);
                self.blur(s.background_blur, &mut bg);
                self.background = bg;
            }
            Background::Colour => {
                let rgb =
                    mask::parse_colour(&s.background_colour).unwrap_or(mask::DEFAULT_BACKGROUND);
                mask::fill(&mut self.background, rgb);
            }
            Background::Off => return,
        }
        // Taken out and put back so the borrow checker can see that compositing
        // reads the background and writes the frame, which are different
        // buffers on the same struct.
        let bg = std::mem::take(&mut self.background);
        mask::composite(frame, &bg, &self.held_mask);
        self.background = bg;
    }

    /// Remember this frame, in case privacy is turned on next.
    fn hold(&mut self, frame: &Frame) {
        match &mut self.held {
            Some(h) if h.width == frame.width && h.height == frame.height => {
                h.y.copy_from_slice(&frame.y);
                h.u.copy_from_slice(&frame.u);
                h.v.copy_from_slice(&frame.v);
            }
            slot => *slot = Some(frame.clone()),
        }
    }

    /// Brightness, contrast and gamma as one 256-entry table.
    ///
    /// Three per-pixel operations, two of them a multiply and one a power,
    /// become a single array index. At 1280x720 that is 921,600 lookups instead
    /// of 921,600 calls to `powf`, which is the difference between an effect
    /// that is free and one that is the most expensive thing in the pipeline.
    fn build_luma(&mut self, brightness: i32, contrast: i32, gamma: i32) {
        if self.luma_for == (brightness, contrast, gamma) {
            return;
        }
        // Contrast: 0 leaves the picture alone, +100 doubles the distance from
        // mid-grey, -100 flattens it to mid-grey entirely.
        let c = (100 + contrast) as f32 / 100.0;
        // Gamma: the exponent, as a power of two, so the slider is
        // perceptually even either side of zero. +100 is an exponent of 1/2,
        // which LIFTS midtones; -100 is 2, which deepens them.
        let g = 2f32.powf(-gamma as f32 / 100.0);
        for (i, out) in self.luma.iter_mut().enumerate() {
            let mut v = i as f32;
            v = (v - 128.0) * c + 128.0;
            v += brightness as f32;
            v = v.clamp(0.0, 255.0);
            if gamma != 0 {
                v = 255.0 * (v / 255.0).powf(g);
            }
            *out = clamp8(v.round() as i32);
        }
        self.luma_for = (brightness, contrast, gamma);
    }

    /// Crop to the zoom rectangle and scale it back to the full frame.
    ///
    /// The rectangle itself comes from [`crop_rect`], which the MASK also uses:
    /// a mask composited against a zoomed frame has to be zoomed the same way,
    /// and two copies of this arithmetic is two chances for them to disagree.
    ///
    /// Bilinear rather than nearest. Nearest is one lookup against four plus
    /// three interpolations, and it is also what makes a digitally-zoomed
    /// webcam look like a webcam from 2003: at 2x every output pixel is a
    /// doubled input pixel, so straight lines go to staircases. The cost is
    /// paid once per output pixel and the pipeline has the budget.
    fn zoom(&mut self, s: &Settings, frame: &mut Frame) {
        let (w, h) = (frame.width, frame.height);
        let cw = frame.chroma_width();
        let (x0, y0, src_w, src_h) = crop_rect(s, w, h);

        self.scratch.reshape(w, h);
        // Luma, at full resolution.
        sample_plane(&frame.y, w, h, &mut self.scratch.y, w, h, x0, y0, src_w, src_h);
        // Chroma, at half width and the same height. The source rectangle is
        // halved horizontally to match, which is why it is computed in whole
        // pixels above and divided here rather than the other way round.
        sample_plane(
            &frame.u,
            cw,
            h,
            &mut self.scratch.u,
            cw,
            h,
            x0 / 2,
            y0,
            (src_w / 2).max(1),
            src_h,
        );
        sample_plane(
            &frame.v,
            cw,
            h,
            &mut self.scratch.v,
            cw,
            h,
            x0 / 2,
            y0,
            (src_w / 2).max(1),
            src_h,
        );
        std::mem::swap(frame, &mut self.scratch);
    }

    /// Unsharp mask: the picture, plus what a small blur removed from it.
    fn sharpen(&mut self, amount: i32, frame: &mut Frame) {
        let (w, h) = (frame.width, frame.height);
        self.plane.clear();
        self.plane.extend_from_slice(&frame.y);
        // Radius 1 -- a 3x3 box. The point is to recover the highest
        // frequencies a soft lens lost, and those live one pixel apart.
        box_blur_plane(&mut self.plane, w, h, 1, &mut self.scratch.y);
        // 100 on the slider is 1.5x the difference. Above about two the
        // picture rings visibly, which is a worse artefact than the softness.
        let k = amount * 3 / 2;
        for (dst, blurred) in frame.y.iter_mut().zip(self.plane.iter()) {
            let d = *dst as i32 - *blurred as i32;
            *dst = clamp8(*dst as i32 + d * k / 100);
        }
    }

    /// A blur big enough to be privacy rather than softness.
    ///
    /// Three box passes, which is the standard cheap approximation of a
    /// gaussian: the box's frequency response has ringing sidelobes and
    /// convolving it with itself three times all but removes them. Each pass is
    /// a sliding window -- one add and one subtract per output pixel -- so the
    /// cost does not grow with the radius, which is what makes a hundred-pixel
    /// blur affordable at all.
    fn blur(&mut self, strength: i32, frame: &mut Frame) {
        let (w, h) = (frame.width, frame.height);
        let cw = frame.chroma_width();
        let r = blur_radius(strength, h);
        if r == 0 {
            return;
        }
        for _ in 0..3 {
            box_blur_plane(&mut frame.y, w, h, r, &mut self.plane);
        }
        // The chroma planes are half as wide, so the same visual radius is
        // half as many samples horizontally. Passing `r` unchanged would blur
        // colour twice as far as brightness -- which is not visible as a blur,
        // but is visible as colour bleeding past the edges of the blurred
        // shape.
        let cr = (r / 2).max(1);
        for _ in 0..3 {
            box_blur_plane(&mut frame.u, cw, h, cr, &mut self.plane);
            box_blur_plane(&mut frame.v, cw, h, cr, &mut self.plane);
        }
    }
}

/// How many frames a mask may go unrefreshed before it is discarded.
///
/// See `Pipeline::background`. About a second at thirty frames a second, and
/// the model answers roughly every frame, so reaching this means the
/// segmentation thread has stopped rather than fallen behind.
pub const MASK_EXPIRES_AFTER: u32 = 30;

/// The source rectangle a zoom and pan select, in whole pixels.
///
/// Shared by the frame and by the segmentation mask. The mask is produced from
/// the camera's picture, before any of this runs, so compositing it against a
/// frame that has since been cropped and scaled requires cropping and scaling
/// the mask by exactly the same amount -- and "exactly" is why this is one
/// function rather than the same six lines written twice.
fn crop_rect(s: &Settings, w: usize, h: usize) -> (i64, i64, i64, i64) {
    let zoom = s.zoom.max(100) as i64;
    let src_w = (w as i64 * 100) / zoom;
    let src_h = (h as i64 * 100) / zoom;
    let slack_x = w as i64 - src_w;
    let slack_y = h as i64 - src_h;
    // pan is a percentage of the slack: -100 is hard against one edge.
    let x0 = (slack_x * (s.pan_x as i64 + 100)) / 200;
    let y0 = (slack_y * (s.pan_y as i64 + 100)) / 200;
    (x0, y0, src_w, src_h)
}

/// Reverse every row of one plane.
fn mirror_plane(plane: &mut [u8], w: usize, h: usize) {
    for row in 0..h {
        plane[row * w..row * w + w].reverse();
    }
}

/// Swap the rows of one plane top to bottom.
fn flip_plane(plane: &mut [u8], w: usize, h: usize) {
    for row in 0..h / 2 {
        swap_rows(plane, w, row, h - 1 - row);
    }
}

/// The blur radius in pixels, from a slider and the frame's height.
///
/// Scaled by height so that the same setting looks the same at 480p and 1080p.
/// A radius in raw pixels would be a blur that weakens every time someone picks
/// a higher resolution, which reads as the setting having been forgotten.
pub fn blur_radius(strength: i32, height: usize) -> usize {
    (strength.clamp(0, 100) as usize * height / 1800).max(if strength > 0 { 1 } else { 0 })
}

/// The mosaic block size, from a slider and the frame's height. Scaled for the
/// same reason.
pub fn pixel_block(strength: i32, height: usize) -> usize {
    (strength.clamp(0, 100) as usize * height / 1500).max(if strength > 0 { 2 } else { 0 })
}

/// One separable box-blur pass: horizontal, then vertical.
///
/// `tmp` is the caller's scratch, resized as needed and left holding rubbish.
///
/// THE SLIDING WINDOW is what makes this affordable. The naive form sums
/// `2r+1` samples per output pixel; this one keeps a running total and moves it
/// along by adding the sample entering the window and subtracting the one
/// leaving. Two operations per pixel, whatever the radius.
///
/// AND THE DIVISION IS A MULTIPLY, which is not premature. Measured at
/// 1280x720 with the blur at its hardest setting, the version that wrote
/// `sum / window` took 27.6 ms per frame -- against a budget of 33 ms at thirty
/// frames a second, with every other effect still to pay for. Nine plane
/// passes, two directions each, is around eleven million divisions per frame,
/// and an integer division is tens of cycles where a multiply is three.
///
/// `recip` is `floor(2^32 / window) + 1`, and `(sum * recip) >> 32` is then
/// EXACTLY `sum / window` for every sum a window of bytes can hold. That is
/// checked rather than asserted: `blur_reciprocal_is_exact` in the test suite
/// walks every window size the radius can produce against every sum reachable
/// with it.
///
/// Edges CLAMP -- the window is filled by repeating the edge sample rather than
/// by shortening the window. Shortening it means the average near an edge is
/// over fewer samples, which is a lighter or darker band all the way round a
/// blurred frame; clamping gives the edge pixel more weight, which is
/// invisible.
///
/// THE VERTICAL PASS GOES IN STRIPS, for the cache. Walking one column at a
/// time touches `tmp[row * w + x]`, a new cache line every sample, and at 720p
/// that is a miss per sample for the whole plane. A strip of columns keeps
/// `STRIP` running sums at once and reads each row left to right, so every line
/// fetched is used `STRIP` times before it is evicted.
pub fn box_blur_plane(plane: &mut [u8], w: usize, h: usize, r: usize, tmp: &mut Vec<u8>) {
    if r == 0 || w == 0 || h == 0 {
        return;
    }
    tmp.clear();
    tmp.resize(w * h, 0);
    let window = (2 * r + 1) as u64;
    let recip = ((1u64 << 32) / window) + 1;
    let mean = |sum: u32| ((sum as u64 * recip) >> 32) as u8;

    // Horizontal, into tmp.
    for row in 0..h {
        let line = &plane[row * w..row * w + w];
        let out = &mut tmp[row * w..row * w + w];
        let mut sum: u32 = 0;
        for i in 0..=r {
            sum += line[i.min(w - 1)] as u32;
        }
        // The window starts hanging off the left edge by r samples, all of
        // them the first pixel.
        sum += line[0] as u32 * r as u32;
        for x in 0..w {
            out[x] = mean(sum);
            let leaving = line[x.saturating_sub(r)] as u32;
            let entering = line[(x + r + 1).min(w - 1)] as u32;
            sum = sum - leaving + entering;
        }
    }

    // Vertical, back into plane, a strip of columns at a time.
    //
    // Sixty-four is one cache line's worth of bytes, so a strip's running sums
    // are 64 u32s -- 256 bytes, comfortably in registers-plus-L1 -- while each
    // row read brings in exactly the line the next 64 columns need.
    const STRIP: usize = 64;
    let mut sums = [0u32; STRIP];
    let mut x0 = 0;
    while x0 < w {
        let n = STRIP.min(w - x0);
        sums[..n].fill(0);
        for i in 0..=r {
            let row = i.min(h - 1) * w;
            for k in 0..n {
                sums[k] += tmp[row + x0 + k] as u32;
            }
        }
        for k in 0..n {
            sums[k] += tmp[x0 + k] as u32 * r as u32;
        }
        for row in 0..h {
            let out_at = row * w + x0;
            let leave_at = row.saturating_sub(r) * w + x0;
            let enter_at = (row + r + 1).min(h - 1) * w + x0;
            for k in 0..n {
                plane[out_at + k] = mean(sums[k]);
                sums[k] = sums[k] - tmp[leave_at + k] as u32 + tmp[enter_at + k] as u32;
            }
        }
        x0 += n;
    }
}

/// Replace each block with its average.
///
/// In place and in one pass per plane: the average is taken from the block's
/// own pixels before any of them is overwritten, so there is no scratch buffer
/// and no smear.
fn pixelate(strength: i32, frame: &mut Frame) {
    let block = pixel_block(strength, frame.height);
    if block < 2 {
        return;
    }
    let (w, h) = (frame.width, frame.height);
    let cw = frame.chroma_width();
    block_average(&mut frame.y, w, h, block);
    // Half the block on the half-width plane, so the colour mosaic lines up
    // with the luma one instead of straddling it.
    let cb = (block / 2).max(1);
    block_average(&mut frame.u, cw, h, cb);
    block_average(&mut frame.v, cw, h, cb);
}

fn block_average(plane: &mut [u8], w: usize, h: usize, block: usize) {
    let mut y0 = 0;
    while y0 < h {
        let y1 = (y0 + block).min(h);
        let mut x0 = 0;
        while x0 < w {
            let x1 = (x0 + block).min(w);
            let mut sum: u32 = 0;
            for row in y0..y1 {
                for x in x0..x1 {
                    sum += plane[row * w + x] as u32;
                }
            }
            let n = ((y1 - y0) * (x1 - x0)) as u32;
            let mean = (sum / n) as u8;
            for row in y0..y1 {
                plane[row * w + x0..row * w + x1].fill(mean);
            }
            x0 = x1;
        }
        y0 = y1;
    }
}

/// Saturation and tint, both of which are transforms of the chroma
/// planes and neither of which touches luma.
///
/// That is the property that makes them cheap here and expensive in RGB: in
/// Y'CbCr, "more colour" is a scale about the neutral point and "warmer" is a
/// translation, and brightness is not involved in either. The RGB equivalents
/// are a matrix multiply per pixel and a per-channel gain that also changes
/// brightness unless it is corrected for.
fn chroma(saturation: i32, tint: i32, frame: &mut Frame) {
    let sat = 100 + saturation; // 0..200, as hundredths
                                // A third of the slider, in chroma steps. Full warm is +33 on Cr and -33 on
                                // Cb, which is a visible but not cartoonish shift -- roughly the difference
                                // between daylight and a warm bulb.
    let temp = tint / 3;
    for (u, v) in frame.u.iter_mut().zip(frame.v.iter_mut()) {
        // Temperature BEFORE saturation, so that turning the colour up also
        // turns up the warmth that was added -- which is what someone adjusting
        // both expects. The other order makes saturation deaf to the tint.
        let mut cb = *u as i32 - NEUTRAL as i32 - temp;
        let mut cr = *v as i32 - NEUTRAL as i32 + temp;
        cb = cb * sat / 100;
        cr = cr * sat / 100;
        *u = clamp8(cb + NEUTRAL as i32);
        *v = clamp8(cr + NEUTRAL as i32);
    }
}

/// Left to right, every plane.
fn mirror(frame: &mut Frame) {
    let (w, h) = (frame.width, frame.height);
    let cw = frame.chroma_width();
    mirror_plane(&mut frame.y, w, h);
    mirror_plane(&mut frame.u, cw, h);
    mirror_plane(&mut frame.v, cw, h);
}

/// Top to bottom: a row swap, so no per-pixel work at all.
fn flip(frame: &mut Frame) {
    let (w, h) = (frame.width, frame.height);
    let cw = frame.chroma_width();
    flip_plane(&mut frame.y, w, h);
    flip_plane(&mut frame.u, cw, h);
    flip_plane(&mut frame.v, cw, h);
}

fn swap_rows(plane: &mut [u8], w: usize, a: usize, b: usize) {
    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
    let (first, rest) = plane.split_at_mut(hi * w);
    first[lo * w..lo * w + w].swap_with_slice(&mut rest[..w]);
}

/// Black, and NEUTRAL chroma rather than zero.
///
/// Zero in the chroma planes is not grey -- it is the most negative colour
/// difference there is, and a "black" frame written that way comes out a deep
/// green. The value that means "no colour" is 128.
fn blacken(frame: &mut Frame) {
    frame.y.fill(0);
    frame.u.fill(NEUTRAL);
    frame.v.fill(NEUTRAL);
}

/// Bilinear resample of one plane from a source rectangle to a whole
/// destination.
///
/// 16.16 fixed point. The rectangle is in source pixels; the destination is
/// always the full plane.
#[expect(
    clippy::too_many_arguments,
    reason = "two planes with their sizes and a rectangle, as each of the four callers holds them"
)]
fn sample_plane(
    src: &[u8],
    sw: usize,
    sh: usize,
    dst: &mut [u8],
    dw: usize,
    dh: usize,
    x0: i64,
    y0: i64,
    rw: i64,
    rh: i64,
) {
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return;
    }
    let step_x = (rw << 16) / dw as i64;
    let step_y = (rh << 16) / dh as i64;
    for row in 0..dh {
        let sy = (y0 << 16) + step_y * row as i64;
        let iy = (sy >> 16).clamp(0, sh as i64 - 1) as usize;
        let fy = (sy & 0xffff) as i32;
        let iy1 = (iy + 1).min(sh - 1);
        for x in 0..dw {
            let sx = (x0 << 16) + step_x * x as i64;
            let ix = (sx >> 16).clamp(0, sw as i64 - 1) as usize;
            let fx = (sx & 0xffff) as i32;
            let ix1 = (ix + 1).min(sw - 1);

            let a = src[iy * sw + ix] as i32;
            let b = src[iy * sw + ix1] as i32;
            let c = src[iy1 * sw + ix] as i32;
            let d = src[iy1 * sw + ix1] as i32;
            let top = a + (((b - a) * fx) >> 16);
            let bot = c + (((d - c) * fx) >> 16);
            dst[row * dw + x] = clamp8(top + (((bot - top) * fy) >> 16));
        }
    }
}
