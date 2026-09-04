# The camera

Two separate things share the word, and keeping them apart is most of what
there is to understand here.

**The camera's own controls** are settings inside the webcam: brightness,
exposure, focus, white balance, whatever its firmware publishes. `qs-camera`
reads and writes them, and the Camera page in the control room draws whatever
the device reports. Changing one changes the picture for *every* application,
because it changes what the sensor produces.

**The effects** are a second camera. `qs-videod` reads the real webcam, applies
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

Nothing is enabled by default, deliberately: `qs-videod` holds the webcam for as
long as it runs — the light comes on and the real device becomes unavailable to
anything wanting it exclusively — and that is not a thing to start at login
because a package happened to ship it.

```
# once, as root: the virtual camera
sudo pacman -S linux-headers v4l2loopback-dkms
```

```
# /etc/modprobe.d/qs-video.conf
options v4l2loopback video_nr=10 card_label="Arch Virtual Camera" exclusive_caps=1 max_buffers=4
```

```
# /etc/modules-load.d/qs-video.conf
v4l2loopback
```

```
# then, as you
systemctl --user enable --now qs-videod.service
```

### `exclusive_caps=1` is not optional

Without it the loopback device advertises `VIDEO_CAPTURE` and `VIDEO_OUTPUT` at
the same time, and Chromium refuses any V4L2 device that does — the check is in
its own source. That means Chrome, Edge, Electron, Zoom, Slack, Discord, Teams
and every browser-based meeting tool will not list the virtual camera at all,
while mpv, ffplay and OBS show it working perfectly. It is the single most
common way this ends up half-working.

With it, the device reports itself as an *output* while nothing is producing,
and as a *capture* device once `qs-videod` is streaming. The consequence to know
about: **the virtual camera is invisible to Chrome until the daemon is running**,
and a page that already enumerated its cameras will not notice one appearing. So
start the daemon before joining the call, not after.

---

## Using it

```
qs-video devices          every video node, and what each one is for
qs-video probe /dev/video0   the formats, sizes and rates that camera offers
qs-video status           what the daemon is doing
qs-video get              the effects in force
qs-video set blur 60      change one
qs-video reset            turn them all off
```

The daemon owns the settings file (`~/.local/state/quickshell/video/effects.json`)
and is the only writer. Change them through `qs-video set`, not by editing it —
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

**Why it is `tint` and not `temperature`.** The camera's own
`V4L2_CID_WHITE_BALANCE_TEMPERATURE` takes a real Kelvin value and the sensor
applies it as a channel gain on raw Bayer data, before demosaicing and before
quantising to eight bits, where it is exact and free. This one is an offset on
the chroma planes of an already-demosaiced, already-clipped, already-8-bit
picture. They are not the same operation and the better one is on the Camera
page — so they do not share a name.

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
sharpen  ->  zoom/pan  ->  mirror/flip  ->  colour  ->  pixelate  ->  blur  ->  privacy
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

**Blur last**, so privacy can destroy detail that sharpening put back. The other
order would let the sharpener re-amplify what a privacy blur left behind, which
is a privacy failure and not just an aesthetic one.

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
qs-video pipe --in=clip.yuyv --out=out.yuyv --size=1280x720 --settings='{"blur":60}'
```

Record something to compare against with `ffmpeg -f v4l2 -i /dev/video0 -pix_fmt
yuyv422 -f rawvideo clip.yuyv`, and play the result back with `ffplay -f
rawvideo -pixel_format yuyv422 -video_size 1280x720 out.yuyv`. `--live` uses the
daemon's current settings instead of a literal.

The flags take their values with an `=`. `--size 1280x720` is refused with a
message saying so rather than silently misread.

---

## What is not here

**Background blur and background replacement.** Both need to know which pixels
are a person, which needs a segmentation model. The whole-frame `blur` above is
privacy, not videoconferencing polish, and is honest about being one.

**MJPEG cameras.** The pipeline reads uncompressed formats only. Every webcam
offers YUYV at 720p; some offer *only* MJPEG at 1080p, and on those the daemon
will negotiate 720p or refuse and say why. `qs-video probe` reports a `usable`
flag per format so you can see this before starting anything.

**Quarter-turn rotation.** It transposes the frame, and the virtual device's
width and height were negotiated with its consumers before any of this ran.
A half turn is `mirror` plus `flip`, which is why that one is here.
