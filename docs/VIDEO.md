# The camera effects

`jayos-videod` reads the real webcam, applies mirror, zoom, colour, blur and
the rest, and publishes the result on a `v4l2loopback` device that appears in
every application's camera list as an ordinary camera. Applications that pick
the real device see the real picture; applications that pick the virtual one
see the processed picture. `jayos-video` is its client, and answers the
questions that need no daemon: which nodes are cameras, what a camera offers,
whether segmentation is built in, and whether anybody is facing the screen.

This page is the pipeline's. The settings page that draws it -- JayOS's
Camera page, with the camera's own controls above the effects -- and the idle
cycle that asks the look are JayOS's, and its `docs/features/CAMERA.md` has
them. **Prefer the camera's own control where it has one**: the sensor applies
its correction before quantising to eight bits and the effects chain applies
it after, so the hardware version keeps levels the software version throws
away. The software ones exist because plenty of cheap sensors publish very few
controls and some publish none.

---

## What the package installs

`contract/files.txt` is the list, and `tests/shell/test-packaging.sh` holds
`packaging/steps.sh package` to it exactly:

- `/usr/bin/jayos-video` and `/usr/bin/jayos-videod`;
- `/usr/lib/systemd/user/jayos-videod.service`, **not enabled**;
- `/usr/lib/modprobe.d/jayos-video.conf`, the virtual camera's options, and
  `/usr/lib/modules-load.d/jayos-video.conf`, which loads it at every boot;
- the two models under `/usr/share/jayos-video/models/` (*The models*, below);
- the contract, under `/usr/share/jayos-video/contract/`, and the licences.

The install file loads the module at once where it is built for the running
kernel and not loaded already, so the effects need no restart to have
somewhere to publish. A module already loaded keeps its options until its next
load, since unloading it would take the device from whatever has it open.
Nothing there fails the install: the files are in place, and the next boot
applies them.

The module itself is `v4l2loopback-dkms`, an optional dependency: a package
that ships no kernel cannot choose which kernel's headers a machine builds
against. JayOS's bootstrap installs it with the running kernel's headers.

**The daemon is off until somebody turns it on.** It holds the webcam for as
long as it runs -- the light comes on and the real device becomes unavailable
to anything wanting it exclusively -- and that is not a thing to start at
login because a package happened to ship it. JayOS's Camera page starts and
stops it; from a terminal:

```
systemctl --user enable --now jayos-videod.service
```

**The unit limits what the daemon may do**, since 2026-12-06, with the
directives a user manager applies without a namespace, each a prctl or a
seccomp filter: no new privileges, Unix sockets alone, no namespaces, no
real-time policy, no setuid or setgid files, no personality change, no
memory both writable and executable, native system calls only, and a umask
of 0077. None touches the camera, the loopback device, the daemon's files or
its socket, and `tests/shell/test-packaging.sh` holds each to the daemon's
code: it starts no program, opens no socket but its own Unix one, and tract
generates no code at run time. The namespaced ones -- `ProtectSystem=`,
`PrivateTmp=` and the rest -- bring `PrivateUsers=` with them in a user unit,
which would put the devices' owners out of reach, and are not taken. Its
start limit is in `[Unit]` now, where systemd reads it; in `[Service]` the
interval was ignored and the daemon restarted for good.

A file of the same name in `/etc/modprobe.d/` or `/etc/modules-load.d/` masks
the package's, as `/etc` does for any drop-in of an identical basename. JayOS
wrote both files there itself before this package carried them, and removes
its copies once the package's are in place, where they are still the ones it
wrote.

### `exclusive_caps=1` is not optional

```
options v4l2loopback video_nr=10 card_label="Arch Virtual Camera" exclusive_caps=1 max_buffers=4
```

Without `exclusive_caps=1` the loopback device advertises `VIDEO_CAPTURE` and
`VIDEO_OUTPUT` at the same time, and Chromium refuses any V4L2 device that
does -- the check is in its own source. That means Chrome, Edge, Electron,
Zoom, Slack, Discord, Teams and every browser-based meeting tool will not list
the virtual camera at all, while mpv, ffplay and OBS show it working
perfectly. It is the single most common way this ends up half-working.

With it, the device reports itself as an *output* while nothing is producing,
and as a *capture* device once `jayos-videod` is streaming. The consequence to
know about: **the virtual camera is invisible to Chrome until the daemon is
running**, and a page that already enumerated its cameras will not notice one
appearing. So start the daemon before joining the call, not after.

---

## The command line

```
jayos-video devices             every video node, and what each one is for
jayos-video probe /dev/video0   the formats, sizes and rates that camera offers
jayos-video status              what the daemon is doing
jayos-video get                 the effects in force
jayos-video set blur 60         change one
jayos-video reset               turn them all off
jayos-video segment             whether background effects can work here
jayos-video face                whether a look can work here
jayos-video look                whether anybody is facing the screen
```

`contract/verbs.txt` is the whole list, made from the dispatch itself. Every
verb prints JSON and needs no daemon to answer; the ones that change the
effects are relayed to it.

The daemon owns the settings file (`~/.local/state/quickshell/video/effects.json`)
and is the only writer. Change them through `jayos-video set`, not by editing
it -- a second writer means a lost update every time a slider moves while the
daemon is saving. `contract/runtime.txt` lists every file the two programs
write and read; the paths are JayOS's, since its shell reads them.

**A connection the daemon cannot take is waited out**, since 2026-12-06.
Each connection to its socket needs a descriptor, and the line's reader a
second. A daemon with one descriptor left ended at the next client, since the
release build aborts on a panic, and the virtual camera went with it; and
with none left, a failed accept was tried again at once, which spun a core
for as long as the shortage lasted. Now the socket's thread says the first failure in the
journal, with its cause, tries again every tenth of a second, and says
nothing more until a connection is served, when it says so with how many
tries failed; a shortage that comes and goes says at most two lines a minute.
The video loop waits on none of it (`control::serve`; `tests/serve.rs` runs
it out of descriptors).

**Nothing the daemon says can end it**, and a socket thread it cannot have is
a failure to start, said as one, since the same day. Every line said from a
thread the daemon keeps running -- the socket's lapses, and the segmentation
model's pinning each time the background is turned on -- is one write to
stderr whose refusal is ignored (`src/journal.rs`), where `eprintln!`
panicked over a stderr that refused it, a journal stream or a terminal
pipeline whose reader had gone. And as it starts, a thread for the socket
that the system will not give it -- no descriptor for the thread's handle on
the listener, or no room for the thread -- ends the daemon with the reason
and an exit status, as any other failure to start does, where it was a panic
(`control::serve_in_background`). What it prints as it starts and as it ends
is JayOS's copied `support/` code's, and is unchanged.

**The camera it reads** is the `cameraDevice` key of JayOS's `settings.json`,
or the first node offering a format it decodes. A node whose every format is
greyscale is passed over: on a laptop whose Windows Hello camera is the same
USB camera's second node, the infrared picture would otherwise be published
as the webcam. A camera named in `cameraDevice` is still honoured as named,
and where the infrared camera is the only one, the daemon says so rather than
publishing it (`src/choose.rs`, and `src/support/infrared.rs`, which is
JayOS's own test copied, so the two answer one way).

**What the camera agrees to is checked before anything is sized from it.**
The width and height are the driver's answer, which a USB camera gives from
its own descriptors, and every frame buffer is sized from them, so a side of
zero or past 4096, an odd width or a compressed format is refused, at start,
by the look, and when a lost camera is opened again (`capture::readable`).
A camera opened again is taken only at the size the virtual camera was
agreed at with its consumers; at another, it is closed and black published,
with the reason in the status.

**A camera that is not there is waited for.** One missing when the daemon
starts, or held by another program, is looked for every two seconds, with the
reason in the status and once in the journal, and the settings answered for
meanwhile. The status names the camera that would not open, as it does one
that was lost, so that JayOS's preview lets go of the camera it is waiting
for. The daemon ended there, and after five starts its unit gave up, so
a webcam plugged in a minute after the login was never used. A missing
loopback device and a wrong argument still end it at once, since waiting mends
neither, and `once` waits for nothing. There is no virtual camera to choose
until the camera comes, since the loopback is given its size from it.

**A camera that stops sending is opened again.** After a resume or a fault on
the bus a webcam's node can stay, every call on it succeed, and no frame come.
The last picture then stood in a call for as long as that lasted, with the
status saying it was streaming. Four seconds with no good frame now count as a
lost camera: black is published, `streaming` is false and `error` says why, and
the camera is opened again after two seconds, then four, and so on up to a
minute while it opens and still sends nothing. The journal has one line for
it, and a frame clears it.

---

## The effects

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
| `background` | `off`, `blur`, `colour` | needs the segmentation model -- see below |
| `background_blur` | 0–100 | how hard to blur the background |
| `background_colour` | `#rrggbb` | the colour when `background` is `colour` |
| `background_feather` | 0–100 | how far to soften the mask's edge |

`contract/settings.txt` is the list, made from `effect::Settings` itself.

**Why it is `tint` and not `temperature`.** The camera's own
`V4L2_CID_WHITE_BALANCE_TEMPERATURE` takes a real Kelvin value and the sensor
applies it as a channel gain on raw Bayer data, before demosaicing and before
quantising to eight bits, where it is exact and free. This one is an offset on
the chroma planes of an already-demosaiced, already-clipped, already-8-bit
picture. They are not the same operation and the better one is the camera's
own control, so they do not share a name.

**`gamma` is a look, not a colorimetric operation.** It applies a power curve
to Y', which is already gamma-encoded; a correct gamma would linearise first,
and nothing here does. It is the right trade for a webcam effect and the wrong
word for what it does -- but everybody's slider is called gamma.

**Why `mirror` defaults to off.** A mirrored self-view feels right, and every
conferencing application already mirrors *your own preview* for that reason
while sending the unmirrored picture to everyone else. Mirroring here would
therefore send everyone else a backwards picture -- text unreadable -- while
your own preview, mirrored a second time by the application, looked correct.
You would be the only person unable to see the problem.

**`privacy: freeze`** holds the last frame. It is offered and not defaulted
to, because a still frame of a person is exactly what a person looks like
when they are pretending to be at their desk. `black` is unambiguous.

---

## The order things happen in

```
sharpen -> zoom/pan -> mirror/flip -> colour -> background -> pixelate -> blur -> privacy
```

**Sharpen first**, because it is a lens correction whose radius belongs to the
sensor's grid. Sharpening after a bilinear upscale amplifies the
interpolation's own 8-bit stairs instead of the picture -- measured on a
quantised model, 2.0–2.4× rougher on fine texture and 1.2–1.4× on a hard edge,
while a smooth gradient is within 3%. So it is invisible on the signal nobody
minds and worst on the detail a face is made of. This was the wrong way round
in the first version.

**Framing next**, so every radius and block size below is measured in
*output* pixels -- a blur applied before a 2× zoom would be twice the radius
you asked for and would change when you zoomed.

**Colour before blur**, and this one is correctness rather than taste: gamma
is not linear, so applying a midtone curve to an already-averaged pixel gives
a different and slightly wrong picture, whose wrongness varies with local
contrast.

**Background after colour**, because the background is built *from* the frame
and should carry the same correction the foreground does -- a blurred
background that missed the brightness slider looks like a different
photograph.

It runs after the geometry too, and that costs something: **the mask has to
be put through the same geometry**. The model is given the camera's picture
before any effect runs, which is what it was trained on, so the mask it
returns describes the *source* frame -- and by the time it is composited the
frame has been zoomed, panned, mirrored and flipped out from under it.
Without matching the two, turning on mirror and a background blur together
blurs the *person* and leaves the background sharp, because the mask still
says the left half is the person and the person is now on the right.

**A mask that stops arriving expires**, after about a second. A stale outline
is worse than no effect: it is wrong about where the person is and confident
about it. Switching the background off forgets the outline too, so turning it
back on starts from a fresh one rather than from wherever you were standing a
minute ago.

**Blur last**, so privacy can destroy detail that sharpening put back -- or
that a background blur left. The other order would let the sharpener
re-amplify what a privacy blur removed, which is a privacy failure and not
just an aesthetic one.

**Privacy short-circuits.** Nothing before it is computed when it is on.

## What it costs

One core, milliseconds per frame, on a 2.10 GHz Xeon with no camera.
Thirty frames a second gives a 33 ms budget.

| | 1280×720 | 1920×1080 |
|---|---|---|
| decode + encode only | 2.5 | 4.6 |
| colour (all of it) | 2.6 | 6.5 |
| mirror + flip | 2.3 | 6.2 |
| pixelate | 2.3 | 6.4 |
| zoom | 8.4 | 18.6 |
| blur, hardest | 12.7 | 29.9 |
| **every effect at once** | **21.2** | **50.0** |

Read the last row honestly: at 1080p with everything on, it does not hold
thirty frames a second on one core and frames will be dropped. Every
realistic combination does -- a typical zoom-and-mirror-and-brighten is 20 ms
at 1080p -- and the daemon asks for 720p by default, where the whole chain
has twelve milliseconds to spare.

---

## Reproducing a complaint without the camera

The pipeline reads a file and writes a file, which is the same code path the
daemon runs:

```
jayos-video pipe --in=clip.yuyv --out=out.yuyv --size=1280x720 --settings='{"blur":60}'
```

Record something to compare against with `ffmpeg -f v4l2 -i /dev/video0
-pix_fmt yuyv422 -f rawvideo clip.yuyv`, and play the result back with `ffplay
-f rawvideo -pixel_format yuyv422 -video_size 1280x720 out.yuyv`. `--live`
uses the daemon's current settings instead of a literal, and `--segment` runs
the segmentation model on each frame.

The flags take their values with an `=`. `--size 1280x720` is refused with a
message saying so rather than silently misread. `tests/shell/test-cli.sh`
drives all of this over a clip it writes itself.

---

## The models

Two models, neither in the repository: weights are licensed, attributed and
kept in step, and 700 KB of them would be in every clone's history for good.
Both recipes download them beside the release instead, each pinned by a
commit in its address and by its sha256, and install them under
`/usr/share/jayos-video/models/`. `contract/sources.txt` is the pin, and
`tests/shell/test-packaging.sh` holds both recipes' `source=` and
`sha256sums=` and the two modules' `MODEL_FILE` and `MODEL_SHA256` to it.

| file | what it is | licence |
|---|---|---|
| `selfie-segmentation.onnx` | MediaPipe Selfie Segmentation, the 256×144 landscape model, as onnx-community publishes it | Apache-2.0 |
| `face-detection-yunet.onnx` | YuNet, opencv_zoo's `face_detection_yunet_2023mar.onnx`, 232,589 bytes | MIT, its licence installed beside this package's |

**The package's copy is read first, and a copy in the state directory
second** (`src/models.rs`). Before the package carried them, a person
downloaded both by hand into `~/.local/state/quickshell/video/`, and the
segmentation model from a branch rather than a commit, so two machines that
followed one instruction could hold two models. Read second, a copy left there
never stands in front of the pinned one, and a build that is not installed --
`cargo run` in a checkout -- still finds one put there on purpose.
`jayos-video segment` and `jayos-video face` each say which file they would
read and whether it is there:

```json
{"built_in": true, "model_present": true, "model_path": "/usr/share/jayos-video/models/selfie-segmentation.onnx", "running": false}
```

**Both pins were checked against their publishers on 2026-12-06.**
onnx-community's repository is still at the pinned commit, and opencv_zoo's
`main` is the pinned commit; each file's sha256 is the one its publisher's
Git LFS pointer gives. opencv_zoo's one newer YuNet file,
`face_detection_yunet_2026may.onnx` (sha256 `ebafce4e…`), is the dynamic
input sibling *Asking tract* below names: `probe-model` reaches `runnable`
on it and not `ran`, since its height and width are symbolic, so it would
need its input fixed in the code and the facing test measured again, and the
pin stays on the 2023mar file.

**Both are the published files, unmodified.** The segmentation model does not
load as published: it declares a symbolic `batch_size` and 145 stale
`value_info` entries, and tract refuses to unify the symbol with 1.
`jayos-video` rewrites it in memory at load time rather than shipping a
preprocessed file, so what is installed stays byte for byte what was
published, and says so once at startup. YuNet runs as published.

---

## Background blur and replacement

`background` blurs or replaces everything that is not a person. That needs to
know which pixels those are, which is the segmentation model's answer.

**With no mask, the background settings do nothing and the picture is left
alone.** Not blurred, not replaced -- untouched. Treating a missing mask as
"everything is background" would blur the person too, which is a far worse
answer than doing nothing, and it is also what happens for the first second
after the daemon starts, or on a build without the engine, or with the model
missing.

### What segmentation costs a frame

Measured on the same machine as the table above. 256×144 landscape input:

| | ms |
|---|---|
| one inference | 19–21 |
| background colour, end to end, **serial** | ~27 |
| background blur, end to end, **serial** | ~34–41 |

**tract is single-threaded** -- one thread, `cpu/wall = 1.00` -- and so is the
video loop, so the model does not come out of the frame budget. It runs on its
own thread and the loop uses the newest mask it has. What is left on the video
thread is about **7 ms** for a colour background and **17 ms** for a blurred
one, against 33.

The masks are averaged across time, which is what removes the shimmer along
the shoulders that every background-blur implementation has to deal with --
and it is also why a mask that is a frame or two old is invisible, which is
what makes the asynchronous design correct rather than merely convenient.

The **landscape** model, not the square one: 16:9 matches the webcam so the
picture is not squashed on the way in, and it is half the pixels -- 19 ms
against 39.9.

### What segmentation costs a build

The inference engine is the `segmentation` feature, on by default, and the
face detector rides it, since it is the same engine. Measured on 2026-12-02 in
the build container -- four cores of the 2.10 GHz Xeon, cargo stable, the
release profile's fat LTO and one codegen unit, linked with mold:

| | with `segmentation` | `--no-default-features` |
|---|---|---|
| crates built, this one among them | 96 | 13 |
| release build, from nothing | 7 min 25 s | 16 s |
| `jayos-video` | 21.2 MB | 0.57 MB |
| `jayos-videod` | 21.1 MB | 0.65 MB |

In JayOS that cost was on every `install.sh`, which rebuilt every helper, so
the feature waited behind `QS_VIDEO_SEGMENTATION=1` and most machines never
had it. Here a release is built once, by makepkg, so the package builds the
whole pipeline and ships the models beside it, and `packaging/steps.sh check`
refuses a release binary whose `segment` says the engine is not in it.

`--no-default-features` is the quick build for working on everything else:
the masks' upsampling, feathering and compositing (`src/mask.rs`) and the face
detector's decode and facing test (`src/face.rs`) are compiled and tested
either way, and `tools/check.sh` tests both builds.

---

## The face model

`jayos-video look` answers one question for JayOS's idle cycle -- is anybody
facing the screen? -- and JayOS's `docs/features/CAMERA.md`, *Keeping the
screen awake*, has the switch, the cycle and the hold. What is here is the
look itself.

### The camera is a question, not a sensor

Nothing holds the camera for the session -- that would be `jayos-videod`'s
objection, a light on all day that nobody asked for. `jayos-video look` opens
it at 640×480, runs the model on frame after frame, and closes it at the first
face turned towards it, or after eight seconds with none. The model is loaded
before the camera is opened, so a look that cannot answer never turns the
light on to find that out, and the camera is closed before the answer is
printed. No frame is written anywhere; the answer is a word and the boxes of
the faces it saw.

**Standing down is the answer at every branch.** No model, no camera, the
camera in use -- by `jayos-videod`, a call, or howdy at the lock screen, since
a V4L2 node streams to one reader at a time -- or a look that fails: it says
so, and JayOS's cycle runs as it always did. The look never reads the
effects daemon's virtual camera, whose privacy mode publishes a black or
frozen frame and whose blur changes the picture before the model sees it.

### Facing, not merely present

The segmentation model answers *these pixels are a person*, and would hold the
screen on for somebody asleep in the chair or turned away with a book. YuNet
places five points -- the eyes, the nose tip, the corners of the mouth -- and
a face counts only while its nose sits in the middle two-fifths of the line
between its eyes, which is a head turned less than about twenty degrees. It
says nothing about where the eyes look: a face turned to the screen with its
eyes on a book below it counts.

That threshold was set on still photographs, not a camera: eleven of the
photographs in dlib's `examples/faces`, replayed through `jayos-video look
--in`. The model found 66 faces in the ten with people in them, every one of
them 0.90–0.94 against its 0.9 threshold, and none in the photograph of dogs.
56 counted as facing; looked at by eye, the ten that did not are each a head
turned a quarter or more, eight of them with the eyes still on the camera. So
a head turned that far towards a second screen reads as away, and the screen
dims: that is the side this errs on.

### What a look costs

Measured on the same machine as the tables above, with no camera:

| | |
|---|---|
| one inference, 640×640 | 124 ms |
| one frame through a look | about 150 ms |
| a look that answers on its first frame, start to exit | 0.17–0.25 s |
| its peak memory | 33.5 MB |

What the camera itself costs open -- power, and the second or so a webcam
takes to settle its exposure -- has not been measured anywhere, and is the
part the eight seconds are for.

### Asking tract

Whether the inference engine could run this model at all was the question the
look waited on, since the segmentation model did not load as published.
`jayos-video probe-model FILE` answers it for any model: it reads, optimises
and runs the file on zeros, as published, and names the stage it stops at.
YuNet runs as published, with no rewrite; its dynamic sibling,
`face_detection_yunet_2026may.onnx`, optimises with a symbolic height and width
and is not what this reads. `tests/shell/test-look.sh` runs the look and
`probe-model` over the installed model where there is one.

---

## What is not here

**Background images.** A photograph behind you needs an image decoder --
another dependency, for a feature that is a flat colour with extra steps
unless the image is chosen well. `colour` is here; a picture is not.

**MJPEG cameras.** The pipeline reads uncompressed formats only. Every webcam
offers YUYV at 720p; some offer *only* MJPEG at 1080p, and on those the daemon
will negotiate 720p or refuse and say why. `jayos-video probe` reports a
`usable` flag per format so you can see this before starting anything.

**Quarter-turn rotation.** It transposes the frame, and the virtual device's
width and height were negotiated with its consumers before any of this ran.
A half turn is `mirror` plus `flip`, which is why that one is here.

## What has run, and what has only been read

Run, in a container that is not Arch, with no camera and no kernel module:
`cargo test` with and without `segmentation`; `tests/shell/test-cli.sh` and
`tests/shell/test-look.sh` over the release build, with the two pinned models
in a state directory and without them; `tests/shell/test-packaging.sh` and
`tests/shell/test-release.sh`; and `tools/check.sh` over the tree.

Run again on 2026-12-06, under Rust 1.100.1, with no camera, no kernel module
and no model installed: `tools/check.sh`, exit 0, with 180 unit and
integration tests with `segmentation` and 179 without it, the pinning case
being one only `segmentation` has, and `tests/shell/test-cli.sh` 32,
`test-look.sh` 11, `test-packaging.sh` 81 and `test-release.sh` 59, the two
model cases counted as not exercised; `cargo audit` over the lock's 122
crates, no advisory and no warning; `systemd-analyze verify --user` (systemd
255) over the unit, which is what found its start limit in the wrong section,
and `systemd-analyze security --offline` scoring the unit 7.5 where it scored
9.6; `jayos-video probe-model` over both YuNet files, each its publisher's by
sha256; and nineteen mutations, each restored byte for byte and each failing
its test: a size past 4096, a side of zero, an odd width and a compressed
format let through; a camera opened again at another size, and unreadable,
taken; the temporary made through a link, a stale one not removed, and one at
the default mode; the start limit put back under `[Service]`, a limit
misspelled and `NoNewPrivileges=` dropped; the daemon given a `Command`, a TCP
socket and an executable mapping; the lock not taken; and in the workflow, the
check given a write token, the publish not waiting for it, and an action
pinned by tag. Two more, each stand-in built to link libselinux as the
runner's `env` did, failed `tests/shell/test-packaging.sh` as v1.0.0's run
failed.

And for the socket's server, the same day: `tests/serve.rs`, which runs
`control::serve` in a process of its own with its descriptor table filled --
the shortage said once, with its cause, before any client came; a second of
it costing the server less CPU than the quarter of a second the test allows,
859 µs when measured once by hand; a waiting client closed unanswered when
one descriptor came free; and an answer, and the lapse's end said, once all
had -- passed a hundred runs in a row, as `tests/control.rs` did. Seven
mutations, each restored byte for byte, each failed a test: the duplicate's
`expect` put back; the back-off removed; a failed accept skipped, as it was;
the guard that says a lapse once removed; the quiet removed; the failures of
a lapse inside the quiet not carried; and an end line given to a lapse that
was never said. Run first inside `tests/control.rs`, the test's server
process held a copy of another test's lock as it started, and that test
failed in 8 of 120 runs; and its own end line was cut off once in 191 runs,
after the first of the three writes strace shows a line took. The test has a
program of its own now, and the line is one write.

And for the two abort paths left after that, the same day. `tests/journal.rs`
holds the line helper to one write, newline and all, and to no panic over a
writer that refuses every write, over `/dev/full`, and over a pipe with no
reader; and, in a process of its own whose stderr's reader the test has
closed, to no panic where `eprintln!`, run there first, does panic, with the
segmentation model's pinning run there through `Segmenter::load`, over a model
built with a symbolic batch dimension. `tests/serve.rs` starts the socket's
thread with no descriptor for its handle, and with an address space too small
for its stack, each an error naming its cause, and where neither is short,
serving. `tests/shell/test-packaging.sh` holds the daemon's code to no
`expect` or `unwrap`, and to no print macro outside `support/`.
`tests/journal.rs` and `tests/serve.rs` each passed fifty runs in a row. Of
eleven mutations, each restored byte for byte, ten failed a test: the helper's
write `expect`ed, written in pieces, put through `eprintln!`, and saying
nothing; the pinning line and the socket's line each put back to `eprintln!`;
the thread's handle `expect`ed; `thread::spawn` put back; no thread started;
and `run()` `expect`ing the thread. The eleventh, `run()` discarding the
thread's error with `let _`, failed none, since `run()` needed a camera to
reach that line then; a result left unused there instead is refused by the
check's Clippy, as tried.

And for the camera waited for and the one that stops sending: unit tests of
when a camera counts as stalled and of each wait before it is opened again,
and `tests/shell/test-cli.sh`, which starts the daemon over a camera that is
not there, reads its status, sets an effect through it meanwhile, and holds
that a missing loopback, a wrong size and `once` still end at once.

Read, not run: a camera opened, one that stalls, a frame published on a
loopback node, the
daemon's socket under load, the daemon itself out of descriptors -- whose
server `tests/serve.rs` runs -- and its
exit when the socket's thread cannot be had, the daemon under its unit's
limits, Chromium listing the virtual camera, makepkg building either recipe,
pacman installing the package and running its install file, and modprobe
reading the drop-ins from `/usr/lib`.
