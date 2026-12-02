# jayos-video

Camera effects for the JayOS shell: `jayos-videod` reads the webcam, applies
framing, colour, blur, privacy and background effects, and publishes the
result on a `v4l2loopback` virtual camera that every application lists as an
ordinary camera; `jayos-video` is its client, and answers what needs no
daemon -- which nodes are cameras, what a camera offers, and whether anybody
is facing the screen.

`docs/VIDEO.md` is the account: the effects and their order, what each costs,
the two models, the virtual camera's options, and what has only been read.
`docs/RELEASES.md` is how a release is made, and `contract/README.md` what
JayOS may rely on.

## Building

    cd packaging/arch && makepkg -si     # the package, from this checkout
    tools/check.sh                       # everything this repository checks

The recipe downloads the two models beside the build, each pinned by a
commit and a sha256 (`contract/sources.txt`), and installs them with the
programs, the user unit and the module's drop-ins. JayOS builds a release
instead, from its own recipe, which pins one by tag and commit.

For working on the code, `cargo build --no-default-features` leaves the
inference engine out: sixteen seconds against seven minutes, measured in
`docs/VIDEO.md`, *What segmentation costs a build*.

## What it needs

- `v4l2loopback-dkms`, for the virtual camera, built against the running
  kernel's headers. Without it the daemon has nowhere to publish and says so.
- A webcam that offers an uncompressed colour format -- YUYV, UYVY, NV12,
  NV21, YU12, YV12, RGB24 or BGR24 -- at the size asked for. `jayos-video
  probe /dev/video0` says.

## Licence

MIT, as `LICENSE` says. The segmentation model is Apache-2.0 and the face
model MIT, each its publisher's; `docs/VIDEO.md`, *The models*, has where
each comes from.
