# The contract with JayOS

JayOS's shell runs this package's commands from `/usr/bin`: its Camera page
runs `jayos-video status`, `set` and `reset` and `jayos-videod check`, and
starts and stops `jayos-videod.service`; its idle service runs `jayos-video
look` before the screen dims; its `webcam.sh` and doctor read `status`. Its
Camera page builds this package, with a recipe of its own, from another
repository. These files are what the two sides agree on, in a form each side
can test against without the other's code. JayOS vendors a copy of this
directory, records the release it came from and each file's sha256, and holds
its side to the copy -- a release's copy, since JayOS builds the release its
recipe pins and vendors the same one (`docs/RELEASES.md`).

| File | What it is | Made by |
|---|---|---|
| `VERSION` | The schema of the files below: 1. A reader refuses a newer one. | hand |
| `verbs.txt` | The verbs of `jayos-video`, in its dispatch's order. JayOS may run these and no others. | generated |
| `daemon-verbs.txt` | The verbs of `jayos-videod`. JayOS may run these and no others. | generated |
| `settings.txt` | The keys `jayos-video set` takes, which are the keys of `get` and of the `settings` object in `status`. JayOS's Camera page sets these and no others. | generated |
| `status-keys.txt` | The keys of the object `jayos-video status` prints. A key whose value is unknown is left out, so a reader treats each as optional. | generated |
| `steps.txt` | The verbs of `packaging/steps.sh` and their arguments: everything JayOS's recipe calls. | generated |
| `files.txt` | Every path the package installs, relative to `/`. JayOS reads it for where the commands, the unit and the drop-ins are; `tests/shell/test-packaging.sh` holds `steps.sh package` to it exactly, both ways. | hand |
| `sources.txt` | The files both recipes download beside the release, with their sha256 and where each comes from: the two models and the face model's licence. JayOS's recipe names the same three. | hand |
| `runtime.txt` | The files the two programs write and read. JayOS reads what the daemon writes, and writes the one setting the daemon reads. | hand |

The generated files are made by `tools/contract.sh`, which reads the code
rather than describing it, and which fails when any of them differs from
what the code now says (`tools/check.sh` runs it). After an intended change:

    tools/contract.sh --write

then commit the result, make a release, and pin it in JayOS
(`tools/package-release.sh jayos-video <version>` there).

The `.txt` files carry a header of `#` lines; a reader skips them.
