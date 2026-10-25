# The camera

Two separate things share the word, and keeping them apart is most of what
there is to understand here.

**The camera's own controls** are settings inside the webcam: brightness,
exposure, focus, white balance, whatever its firmware publishes. `jayos-camera`
reads and writes them, and the Camera page in the control room draws whatever
the device reports. Changing one changes the picture for *every* application,
because it changes what the sensor produces.

**The effects** are a second camera. `jayos-videod` reads the real webcam, applies
mirror, zoom, colour, blur and the rest, and publishes the result on a
`v4l2loopback` device that appears in every application's camera list as an
ordinary camera. Applications that pick the real device see the real picture;
applications that pick the virtual one see the processed picture.

**Prefer the camera's own control where it has one.** The sensor applies its
correction before quantising to eight bits and the effects chain applies it
after, so the hardware version keeps levels the software version throws away.
The software ones exist because plenty of cheap sensors publish very few
controls and some publish none.

---

## Turning the effects on

Nothing is enabled by default, deliberately: `jayos-videod` holds the webcam for as
long as it runs — the light comes on and the real device becomes unavailable to
anything wanting it exclusively — and that is not a thing to start at login
because a package happened to ship it.

```
# once, as root: the virtual camera
sudo pacman -S linux-headers v4l2loopback-dkms
```

```
# /etc/modprobe.d/jayos-video.conf
options v4l2loopback video_nr=10 card_label="Arch Virtual Camera" exclusive_caps=1 max_buffers=4
```

```
# /etc/modules-load.d/jayos-video.conf
v4l2loopback
```

```
# then, as you
systemctl --user enable --now jayos-videod.service
```

A machine set up before 2026-10-25 has the two files as `qs-video.conf`, which
works the same: modprobe and systemd-modules-load read every `.conf` in those
directories, whatever it is called. Its `qs-videod.service` is replaced at the next install, enabled and
started where it was (`install.d/30-services.sh`, *Helpers under their old
names*).

### `exclusive_caps=1` is not optional

Without it the loopback device advertises `VIDEO_CAPTURE` and `VIDEO_OUTPUT` at
the same time, and Chromium refuses any V4L2 device that does — the check is in
its own source. That means Chrome, Edge, Electron, Zoom, Slack, Discord, Teams
and every browser-based meeting tool will not list the virtual camera at all,
while mpv, ffplay and OBS show it working perfectly. It is the single most
common way this ends up half-working.

With it, the device reports itself as an *output* while nothing is producing,
and as a *capture* device once `jayos-videod` is streaming. The consequence to know
about: **the virtual camera is invisible to Chrome until the daemon is running**,
and a page that already enumerated its cameras will not notice one appearing. So
start the daemon before joining the call, not after.

---

## Using it

**The control room's Camera page carries both halves**, under Hardware: the
camera's own controls first, then a *Camera effects* heading with the daemon
under it. That part shows what the daemon is doing — which camera, which virtual
device, frames a second — starts and stops it, and draws every setting below as
a row. When the daemon is not running it says what *would* happen instead: which
camera it found, which loopback node, and what is missing.

They were two pages until the split proved to cost more than it explained. The
camera chosen on the page is the `cameraDevice` key, which is also what the
daemon reads as its input, so the daemon's camera was being chosen on the page
that never mentioned it; and "prefer the camera's own control" is advice best
taken with those controls on the same screen. The distinction above is kept as
the page's two halves rather than as two sidebar entries.

**The preview shows the effects while the daemon publishes.** A V4L2 camera
streams to one consumer at a time, so while the daemon reads the camera the page
is showing, the preview opens the virtual camera instead, with a line under it
saying which picture it is. Start and Stop release the camera first, so the
daemon can open it, and the preview takes up whichever node is live once the
daemon has settled. Where Qt does not list the virtual camera — a loopback
reports itself a capture device only while it has a producer — the page says to
choose it in an application rather than showing the wrong camera. Without
`qt6-multimedia` there is no preview at all and the page says so: the preview is
a file of its own, `CameraPreview.qml`, loaded by URL, so the module's absence
takes the picture and not the controls or the effects. None of this has been
run against a camera. `tools/test-camera-page.sh` runs the page itself under
Qt's `qmltestrunner`, with Qt Multimedia faked so that no run can open a real
webcam, and holds the order there: the camera stopped before `systemctl` runs,
and reopened only after `systemctl stop` returns. Whether the real module lists
the loopback, and how quickly a real camera lets go, stay read.

It does not offer to *enable* the unit, only to start it. Enabling changes what
happens at every login, and what it turns on holds the webcam for as long as it
runs — the same reason the installer ships the unit without enabling it. The
command is shown instead.

Everything is also reachable from the command line:

```
jayos-video devices          every video node, and what each one is for
jayos-video probe /dev/video0   the formats, sizes and rates that camera offers
jayos-video status           what the daemon is doing
jayos-video get              the effects in force
jayos-video set blur 60      change one
jayos-video reset            turn them all off
```

The daemon owns the settings file (`~/.local/state/quickshell/video/effects.json`)
and is the only writer. Change them through `jayos-video set`, not by editing it —
a second writer means a lost update every time a slider moves while the daemon
is saving.

### The effects

| setting | range | what it is for |
|---|---|---|
| `zoom`, `pan_x`, `pan_y` | 100–400, ±100 | digital framing: crop and scale back up |
| `mirror`, `flip` | on/off | `mirror` **defaults to off**, see below |
| `brightness`, `contrast`, `gamma` | ±100 | one 256-entry table, applied to luma only |
| `saturation`, `tint` | ±100 | chroma only; luma is untouched |
| `sharpen` | 0–100 | unsharp mask, against a soft lens. Runs **before** the zoom |
| `blur` | 0–100 | privacy. Scaled to the frame's height |
| `pixelate` | 0–100 | privacy, cheaper |
| `privacy` | `off`, `black`, `freeze` | an override: replaces the picture |
| `background` | `off`, `blur`, `colour` | needs a segmentation model — see below |
| `background_blur` | 0–100 | how hard to blur the background |
| `background_colour` | `#rrggbb` | the colour when `background` is `colour` |
| `background_feather` | 0–100 | how far to soften the mask's edge |

The three menu rows in the Camera page's effects half — `privacy`, `background`
and `background_colour` — draw each choice on two lines, the name over the word
this table's middle column lists. That second line is the string `jayos-video set`
takes, so a menu entry reading "Neutral grey" over `#303034` is telling you
what to type to set any other colour, which is the escape hatch the page's own
note points at. It arrives via `menu()` in `CameraPage.qml` — written for the
effects page before the merge — which built its items from `{value, label}`
pairs and dropped the value until the rows were stacked.

A **camera control's** menu, on the same component, stays one line. Those come
from the kernel through `jayos-camera controls`, and `jayos-hw/src/v4l2/query.rs`
fills a `MenuItem`'s `name` or its `value` and never both — a `MENU` has a name
per index, an `INTEGER_MENU` has a number and no name. So there is no second
line to draw, and `choiceLines()` leaves it empty rather than inventing one.

**Why it is `tint` and not `temperature`.** The camera's own
`V4L2_CID_WHITE_BALANCE_TEMPERATURE` takes a real Kelvin value and the sensor
applies it as a channel gain on raw Bayer data, before demosaicing and before
quantising to eight bits, where it is exact and free. This one is an offset on
the chroma planes of an already-demosaiced, already-clipped, already-8-bit
picture. They are not the same operation and the better one is the camera's
own control, above the effects on the same page — so they do not share a name.

**`gamma` is a look, not a colorimetric operation.** It applies a power curve to
Y', which is already gamma-encoded; a correct gamma would linearise first, and
nothing here does. It is the right trade for a webcam effect and the wrong word
for what it does — but everybody's slider is called gamma.

**Why `mirror` defaults to off.** A mirrored self-view feels right, and every
conferencing application already mirrors *your own preview* for that reason
while sending the unmirrored picture to everyone else. Mirroring here would
therefore send everyone else a backwards picture — text unreadable — while your
own preview, mirrored a second time by the application, looked correct. You
would be the only person unable to see the problem.

**`privacy: freeze`** holds the last frame. It is offered and not defaulted to,
because a still frame of a person is exactly what a person looks like when they
are pretending to be at their desk. `black` is unambiguous.

---

## The order things happen in

```
sharpen -> zoom/pan -> mirror/flip -> colour -> background -> pixelate -> blur -> privacy
```

**Sharpen first**, because it is a lens correction whose radius belongs to the
sensor's grid. Sharpening after a bilinear upscale amplifies the interpolation's
own 8-bit stairs instead of the picture — measured on a quantised model, 2.0–2.4×
rougher on fine texture and 1.2–1.4× on a hard edge, while a smooth gradient is
within 3%. So it is invisible on the signal nobody minds and worst on the detail
a face is made of. This was the wrong way round in the first version.

**Framing next**, so every radius and block size below is measured in *output*
pixels — a blur applied before a 2× zoom would be twice the radius you asked for
and would change when you zoomed.

**Colour before blur**, and this one is correctness rather than taste: gamma is
not linear, so applying a midtone curve to an already-averaged pixel gives a
different and slightly wrong picture, whose wrongness varies with local contrast.

**Background after colour**, because the background is built *from* the frame
and should carry the same correction the foreground does — a blurred background
that missed the brightness slider looks like a different photograph.

It runs after the geometry too, and that costs something: **the mask has to be
put through the same geometry**. The model is given the camera's picture before
any effect runs, which is what it was trained on, so the mask it returns
describes the *source* frame — and by the time it is composited the frame has
been zoomed, panned, mirrored and flipped out from under it. Without matching
the two, turning on mirror and a background blur together blurs the *person* and
leaves the background sharp, because the mask still says the left half is the
person and the person is now on the right.

**A mask that stops arriving expires**, after about a second. A stale outline is
worse than no effect: it is wrong about where the person is and confident about
it. Switching the background off forgets the outline too, so turning it back on
starts from a fresh one rather than from wherever you were standing a minute
ago.

**Blur last**, so privacy can destroy detail that sharpening put back — or that
a background blur left. The other order would let the sharpener re-amplify what
a privacy blur removed, which is a privacy failure and not just an aesthetic
one.

**Privacy short-circuits.** Nothing before it is computed when it is on.

## What it costs

One core, milliseconds per frame. Thirty frames a second gives a 33 ms budget.

| | 1280×720 | 1920×1080 |
|---|---|---|
| decode + encode only | 2.5 | 4.6 |
| colour (all of it) | 2.6 | 6.5 |
| mirror + flip | 2.3 | 6.2 |
| pixelate | 2.3 | 6.4 |
| zoom | 8.4 | 18.6 |
| blur, hardest | 12.7 | 29.9 |
| **every effect at once** | **21.2** | **50.0** |

Read the last row honestly: at 1080p with everything on, it does not hold thirty
frames a second on one core and frames will be dropped. Every realistic
combination does — a typical zoom-and-mirror-and-brighten is 20 ms at 1080p —
and the daemon asks for 720p by default, where the whole chain has twelve
milliseconds to spare.

---

## Reproducing a complaint without the camera

The pipeline reads a file and writes a file, which is the same code path the
daemon runs:

```
jayos-video pipe --in=clip.yuyv --out=out.yuyv --size=1280x720 --settings='{"blur":60}'
```

Record something to compare against with `ffmpeg -f v4l2 -i /dev/video0 -pix_fmt
yuyv422 -f rawvideo clip.yuyv`, and play the result back with `ffplay -f
rawvideo -pixel_format yuyv422 -video_size 1280x720 out.yuyv`. `--live` uses the
daemon's current settings instead of a literal.

The flags take their values with an `=`. `--size 1280x720` is refused with a
message saying so rather than silently misread.

---

## The background effects

`background` blurs or replaces everything that is not a person. That needs to
know which pixels those are, which needs a segmentation model — and that is the
one part of this you have to opt into.

### Why it is opt-in

`tract`, the inference engine, brings **119 transitive crates** into a workspace
that has ten, adds about **three minutes** to a thirty-second release build,
and produces a **17 MB binary** — against **50 MB for all 42 helpers together**,
measured 2026-09-13 by summing `rust/target/release/qs-*`. An earlier draft of
this sentence said 778 MB for forty helpers; neither number was reproducible
from anything in the tree, and the corrected one makes the point *harder*, not
softer: one opt-in feature would be a third of the entire shipped helper set.
Somebody who wants a mirrored, zoomed, privacy-blurred webcam — everything above
this section — should not compile an inference engine to get it.

```
QS_VIDEO_SEGMENTATION=1 ./install.sh --apply
```

Then the model, once. It is not in the repository: 462 KB of Apache-2.0 weights
would have to be licensed, attributed and kept in step, and downloading it is a
step you take deliberately.

```
curl -Lo ~/.local/state/quickshell/video/selfie-segmentation.onnx   https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape/resolve/main/onnx/model.onnx
```

The Camera page's Background section says which half is missing, in the
section itself rather than as an error. `jayos-video segment` answers the same
question from a terminal:

```json
{"built_in": true, "model_present": true, "model_path": "...", "running": false}
```

**With either half missing, the background settings do nothing and the picture
is left alone.** Not blurred, not replaced — untouched. Treating a missing mask
as "everything is background" would blur the person too, which is a far worse
answer than doing nothing, and it is also what happens for the first second
after the daemon starts.

### The model is the published file, unmodified

It does not load as-is: it declares a symbolic `batch_size` and 145 stale
`value_info` entries, and tract refuses to unify the symbol with 1. `jayos-video`
rewrites it in memory at load time rather than asking you to preprocess it, so
what you download stays byte for byte what was published. You will see it say so
once at startup.

### What it costs

Measured on the same slow machine as the table above. MediaPipe Selfie
Segmentation, 256×144 landscape input:

| | ms |
|---|---|
| one inference | 19–21 |
| background colour, end to end, **serial** | ~27 |
| background blur, end to end, **serial** | ~34–41 |

**tract is single-threaded** — one thread, `cpu/wall = 1.00` — and so is the
video loop, so the model does not come out of the frame budget. It runs on its
own thread and the loop uses the newest mask it has. What is left on the video
thread is about **7 ms** for a colour background and **17 ms** for a blurred
one, against 33. Three of four cores are idle during inference either way.

The masks are averaged across time, which is what removes the shimmer along the
shoulders that every background-blur implementation has to deal with — and it is
also why a mask that is a frame or two old is invisible, which is what makes the
asynchronous design correct rather than merely convenient.

The **landscape** model, not the square one: 16:9 matches the webcam so the
picture is not squashed on the way in, and it is half the pixels — 19 ms against
39.9.

---

## What is not here

**Background images.** A photograph behind you needs an image decoder — another
dependency, for a feature that is a flat colour with extra steps unless the
image is chosen well. `colour` is here; a picture is not.

**MJPEG cameras.** The pipeline reads uncompressed formats only. Every webcam
offers YUYV at 720p; some offer *only* MJPEG at 1080p, and on those the daemon
will negotiate 720p or refuse and say why. `jayos-video probe` reports a `usable`
flag per format so you can see this before starting anything.

**Quarter-turn rotation.** It transposes the frame, and the virtual device's
width and height were negotiated with its consumers before any of this ran.
A half turn is `mirror` plus `flip`, which is why that one is here.
