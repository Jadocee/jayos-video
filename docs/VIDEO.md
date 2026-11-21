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

The virtual camera is the install's. `bootstrap.d/80-desktop.sh` installs
`v4l2loopback-dkms` with the running kernel's headers, and since 2026-11-20,
by the owner's call "Fix any issues from the log", `install.d/60-system.sh`
writes its two files with no question wherever `modinfo` finds the module,
and loads it where it is not loaded: `system/etc/modprobe.d/jayos-video.conf`,
its options, to `/etc/modprobe.d/`, and
`system/etc/modules-load.d/jayos-video.conf`, which loads it at every boot, to
`/etc/modules-load.d/`. The options are these:

```
options v4l2loopback video_nr=10 card_label="Arch Virtual Camera" exclusive_caps=1 max_buffers=4
```

A file of somebody's own that already gives the module options, or already
loads it, is kept and named in the run, and ours is not written beside it,
since modprobe applies every options line it finds. A machine set up from this
page before then has its two files as `jayos-video.conf` already, which the
install finds current, or as `qs-video.conf` from before 2026-10-25, which it
keeps. The module is loaded only once its options are in place, and never
again over one already loaded, since that would take the device from whatever
has it open. A loopback device reads no camera: it shows what `jayos-videod`
writes to it, and nothing until the daemon is started. So the one step left
is the daemon's:

```
# as you
systemctl --user enable --now jayos-videod.service
```

modprobe and systemd-modules-load read every `.conf` in those directories,
whatever it is called. The step is `tools/test-installers.sh`'s, in a box
with modinfo and modprobe stood in for; no module has been loaded here. Its `qs-videod.service` is replaced at the next install, enabled and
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

## Keeping the screen awake

*Control room → Shell services → Privacy and session → Look before dimming*,
`attentionKeepAwake`, **off unless you turn it on.** With it on, the idle
cycle asks the webcam, thirty seconds before the screen would dim, lock or
blank, whether anybody is facing the screen — and holds off while somebody is.
Reading a long page without touching the mouse is then not the same as having
walked away. `docs/development/plans/25-webcam-attention-keep-awake.md` is the plan it was
built from.

**It needs two things the rest of the camera does not**: the camera build of
the helpers, the same one the background effects need (*Why it is opt-in*,
above), and a face model, fetched once. The model is not in the repository, for
the reason the segmentation model is not: it is weights, to be licensed,
attributed and kept in step, and fetching them is a step you take.

```
QS_VIDEO_SEGMENTATION=1 ./install.sh --apply
```

```
curl -Lo ~/.local/state/quickshell/video/face-detection-yunet.onnx \
  https://media.githubusercontent.com/media/opencv/opencv_zoo/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/face_detection_yunet_2023mar.onnx
echo "8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4  $HOME/.local/state/quickshell/video/face-detection-yunet.onnx" | sha256sum -c
```

That is YuNet, opencv_zoo's `face_detection_yunet_2023mar.onnx`: 232,589 bytes,
MIT-licensed, the detector `howdy-next` uses to find a face before it matches
one. `jayos-video face` says whether both halves are there, as `jayos-video
segment` does for the background:

```json
{"built_in": true, "model_present": true, "model_path": "..."}
```

With either missing, or anything else in the way, **the switch holds nothing**
and the screen dims as it always did.

### The camera is a question, not a sensor

Nothing holds the camera for the session — that would be `jayos-videod`'s
objection, a light on all day that nobody asked for. `jayos-video look` opens
it at 640×480, runs the model on frame after frame, and closes it at the first
face turned towards it, or after eight seconds with none. On a ten-minute
timeout the camera is shut for all but a few seconds of each idle period, and
the light coming on means one thing: *the machine is about to dim, and is
checking whether you are there.* The model is loaded before the camera is
opened, so a look that cannot answer never turns the light on to find that
out. No frame is written anywhere; the answer is a word and the boxes of the
faces it saw.

A yes holds the cycle off **once**. A first timeout later the camera is asked
again, and the next answer decides the next time. Input ends all of it. A film
holding an idle inhibitor never opens the camera at all: the look waits on the
same kind of idle monitor the cycle does, one that respects inhibitors — read
from how that monitor behaves for the cycle, not run against Hyprland.

**Bounded at thirty minutes.** A look cannot tell you from a photograph of you,
so attention delays the cycle — the lock with it — and cannot hold it off: past
thirty minutes beyond where the cycle would have started, it runs whatever the
camera sees. With the lock at ten minutes that is three holds, and the lock at
forty minutes at the latest. A keep-awake a photograph defeats is a nuisance; a
lock it defeats would be a way in, which is the line `docs/features/FACE-UNLOCK.md`
draws for face unlock.

**Standing down is the answer at every branch.** No model, no camera, the
camera in use — by `jayos-videod`, a call, or howdy at the lock screen, since a
V4L2 node streams to one reader at a time — a look that fails, is slow, or
answered too long ago to speak for now: the cycle runs. The look never reads
the effects daemon's virtual camera, whose privacy mode publishes a black or
frozen frame and whose blur changes the picture before the model sees it.

`quickshell -p "$SHELL_QML_PATH" ipc call idle status` says what attention is
doing: `attentionHolds`, `attentionLooking` and `attentionLastLook`, which is
`present`, `absent` or why the last look could not answer.

### Facing, not merely present

The segmentation model answers *these pixels are a person*, and would hold the
screen on for somebody asleep in the chair or turned away with a book. YuNet
places five points — the eyes, the nose tip, the corners of the mouth — and a
face counts only while its nose sits in the middle two-fifths of the line
between its eyes, which is a head turned less than about twenty degrees. It
says nothing about where the eyes look: a face turned to the screen with its
eyes on a book below it counts.

That threshold was set on still photographs, not a camera: eleven of the
photographs in dlib's `examples/faces`, replayed through `jayos-video look
--in` on 2026-11-07 in the build container. The model found 66 faces in the ten
with people in them, every one of them 0.90–0.94 against its 0.9 threshold, and
none in the photograph of dogs. 56 counted as facing; looked at by eye, the ten
that did not are each a head turned a quarter or more, eight of them with the
eyes still on the camera. So a head turned that far towards a second screen
reads as away, and the screen dims: that is the side this errs on.

### What it costs

Measured on 2026-11-07 on the build container — the 2.10 GHz Xeon of the table
above — with no camera:

| | |
|---|---|
| one inference, 640×640 | 124 ms |
| one frame through a look | about 150 ms |
| a look that answers on its first frame, start to exit | 0.17–0.25 s |
| its peak memory | 33.5 MB |

What the camera itself costs open — power, and the second or so a webcam takes
to settle its exposure — has not been measured anywhere, and is the part the
eight seconds are for.

### Asking tract

Whether the inference engine could run this model at all was the question the
feature waited on, since the segmentation model did not load as published.
`jayos-video probe-model FILE` answers it for any model: it reads, optimises and
runs the file on zeros, as published, and names the stage it stops at. YuNet
runs as published, with no rewrite; its dynamic sibling,
`face_detection_yunet_2026may.onnx`, optimises with a symbolic height and width
and is not what this reads.

---

## On the Surface Laptop Studio 2

The owner's machine. Checked on 2026-11-18 against what others report, since no
Surface has run any of this here.

- **Its front camera is a USB camera**, `045e:0c53` "Surface Camera Front",
  driven by `uvcvideo` (a linux-hardware.org probe of a Laptop Studio 2,
  dc4244caae, on a linux-surface 6.9 kernel). It is not one of the Intel IPU6
  sensors that need libcamera, so the daemon reads it as it reads any webcam,
  and `jayos-camera` reads its controls. linux-surface's issue #2185 (June
  2026, a 6.19 linux-surface kernel) reports both cameras working as UVC,
  frames captured. Their wiki's *Camera Support* page still marks the model
  "?", and its *Supported Devices* table marks the cameras working. Arch's and
  CachyOS's kernels build `uvcvideo`, but nobody has reported a stock kernel
  on this machine. There is no rear camera.
- **Its Windows Hello camera came first, and was taken for the webcam.** The
  infrared camera is the same USB camera's second node. The daemon took the
  first node offering a format it decodes, and GREY is one, so where the
  infrared node came first the effects published it. The look at the screen
  (*Keeping the screen awake*) opened it too, and so did the Camera page's
  fallback. The daemon's chooser now passes over a node whose every format is
  greyscale, which is `jayos-camera ir`'s own test, kept in one place
  (`rust/crates/jayos-core/src/infrared.rs`). `jayos-camera list` marks each
  node `infrared`, and the page falls back to a camera that is not, before one
  that is. A camera named in `cameraDevice` is still honoured as named.
  Where the infrared camera is the only one, the daemon says so rather than
  publishing it.
- **Its effects processor does nothing here.** Windows draws its Studio
  Effects on the machine's Movidius VPU, which has no Linux driver. The
  effects on this page run on the processor, as on any machine (*What it
  costs*).
- **Which formats and sizes it offers is not known.** `jayos-video probe`
  says, on the machine, and *MJPEG cameras* below applies if it offers only
  MJPEG at the size asked for.

`rust/crates/jayos-video/src/choose.rs` and `jayos-core`'s tests hold the
choice by the formats a node offers. `tools/test-camera-page.sh` holds the
helper's mark and runs the page's fallback under Qt, with an infrared node
listed first.

**And not its metadata node, nor the infrared camera's name.** Since
2026-11-18, two more things hold.

- **A metadata node is not a camera.** Every UVC interface lists a metadata node
  beside its picture, and with the infrared interface first, "the first node
  that is not infrared" was the infrared camera's metadata node. `jayos-camera
  list` marks each node `capture` where it enumerates capture formats at all,
  from the same enumeration as `infrared` (`marks`, held by its tests). The
  page's fallback, `hw.sh get webcam` and the webcam overlay take the first
  colour picture.
- **The camera is remembered by path.** Both cameras in the one USB device
  claim one `by-id` name, so the one the page remembered could open the
  infrared camera on another boot. It is the `by-path` name now
  (`docs/features/FACE-UNLOCK.md`, *On the Surface Laptop Studio 2*), and
  jayos-videod reads the same key.

A name remembered before this is still a `by-id` one until the camera is chosen
again on the page.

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
