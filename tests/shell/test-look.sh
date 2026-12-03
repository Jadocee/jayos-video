#!/usr/bin/env bash
#
# The look: `jayos-video look`, which JayOS's idle service runs a lead before
# the screen would dim, to ask the webcam whether anybody is facing it.
#
#   tests/shell/test-look.sh
#
# Runs the programs in JAYOS_VIDEO_BIN_DIR, or target/release, or
# target/debug, the first that holds jayos-video -- as tests/shell/test-cli.sh
# does.
#
# WHY THIS EXISTS. Every way the look can go wrong is the same wrong in the
# end -- a machine that never locks, or a camera that turns its light on for
# nothing -- and none of it shows on a machine where JayOS's switch is off,
# which is every machine until somebody turns it on. So the binary is driven
# rather than read: it refuses before it reaches a camera when it has no
# model, or none it can load; it reads the package's model before one left in
# the state directory; and with the model, where this machine has it, it
# finds no face in a black frame and reaches the camera only after the model
# has loaded. The order is read from the source as well, since a binary with
# no model can show only the first half of it.
#
# The other half -- the idle cycle's arithmetic, the hold, the switch -- is
# JayOS's, and its tools/test-attention.sh runs it.
#
# WHAT IT CANNOT CHECK is a camera: no device is opened from here, and the
# model has seen still frames, not a person in front of a webcam.
#
# Exit 0 when every case passes, 1 when any fails, 2 when it could not run.

set -uo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
FACE="$SRC/src/face.rs"
VIDEO_RS="$SRC/src/bin/jayos-video.rs"
MODELS_RS="$SRC/src/models.rs"
if [[ -n "${JAYOS_VIDEO_BIN_DIR:-}" ]]; then
    DIR=$JAYOS_VIDEO_BIN_DIR
elif [[ -x "$SRC/target/release/jayos-video" ]]; then
    DIR="$SRC/target/release"
else
    DIR="$SRC/target/debug"
fi
BIN="$DIR/jayos-video"

for f in "$FACE" "$VIDEO_RS" "$MODELS_RS"; do
    [[ -r "$f" ]] || { echo "test-look not exercised: cannot read ${f#"$SRC"/}" >&2; exit 2; }
done
if [[ ! -x "$BIN" ]]; then
    echo "  test-look not exercised: no jayos-video in $DIR (cargo build, or set JAYOS_VIDEO_BIN_DIR)" >&2
    exit 2
fi
if ! command -v jq >/dev/null 2>&1; then
    echo "  test-look not exercised: no jq to read the look's answers" >&2
    exit 2
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/jayos-video-look.XXXXXX")" || exit 2
trap 'rm -rf "${WORK:?}"' EXIT

PASS=0
FAIL=0
SKIP=0
pass() { PASS=$((PASS + 1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { FAIL=$((FAIL + 1)); printf '  \033[31mfail\033[0m %s\n' "$1"; }
# A case that could not run: neither a pass nor a finding. Two spaces and no
# colour, so tools/check.sh finds `^  skip `.
skip() { printf '  skip %s\n' "$1"; SKIP=$((SKIP + 1)); }
check() {
    if [[ "$2" == "$3" ]]; then pass "$1"; else
        bad "$1"
        printf '         expected: %s\n' "$2"
        printf '         actual:   %s\n' "$3"
    fi
}
# Comments stripped before a grep over the source: face.rs's comments name
# the model and its hash, and would satisfy a check with the code deleted.
rscode() { grep -vE '^[[:space:]]*//' "$1"; }

PACKAGE_DIR=$(rscode "$MODELS_RS" | sed -nE 's/^pub const PACKAGE_DIR: &str = "(.*)";$/\1/p')
MODEL_FILE=$(rscode "$FACE" | sed -nE 's/^pub const MODEL_FILE: &str = "(.*)";$/\1/p')
WANT_SHA=$(rscode "$FACE" | sed -nE 's/^pub const MODEL_SHA256: &str = "([0-9a-f]{64})";$/\1/p')
check "models.rs and face.rs name the package's directory, the file and its hash" "1|1|1" \
    "$([[ -n "$PACKAGE_DIR" ]] && echo 1)|$([[ -n "$MODEL_FILE" ]] && echo 1)|$([[ -n "$WANT_SHA" ]] && echo 1)"
PACKAGED="$PACKAGE_DIR/$MODEL_FILE"

# ── where the model is looked for ────────────────────────────────────────────
echo "Where the model is looked for"

STATE="$WORK/state"
mkdir -p "$STATE"
REPORT=$(QS_STATE_VIDEO="$STATE" "$BIN" face 2>/dev/null)
BUILT_IN=$(jq -r '.built_in' <<<"$REPORT" 2>/dev/null)
if [[ -f "$PACKAGED" ]]; then
    check "with the package installed, face names its model, present" "$PACKAGED|true" \
        "$(jq -r '"\(.model_path)|\(.model_present)"' <<<"$REPORT" 2>&1)"
else
    check "with no model anywhere, face names the package's path as the one missing" "$PACKAGED|false" \
        "$(jq -r '"\(.model_path)|\(.model_present)"' <<<"$REPORT" 2>&1)"
fi
if [[ "$BUILT_IN" == "false" ]]; then
    check "and, built without the engine, says so" \
        "this jayos-video was built without --features segmentation" \
        "$(jq -r '.error' <<<"$REPORT" 2>&1)"
fi

# A copy left in the state directory, which is what a person did by hand
# before the package carried the model: read only where the package's is not
# there, so it never stands in front of the pinned one. Its own directory,
# so the case below is not answered by it.
HAND="$WORK/by-hand"
mkdir -p "$HAND"
printf 'left here by hand\n' > "$HAND/$MODEL_FILE"
REPORT=$(QS_STATE_VIDEO="$HAND" "$BIN" face 2>/dev/null)
if [[ -f "$PACKAGED" ]]; then
    check "a copy in the state directory does not stand in front of the package's" "$PACKAGED" \
        "$(jq -r '.model_path' <<<"$REPORT" 2>&1)"
else
    check "with no package, the state directory's copy is the one read" "$HAND/$MODEL_FILE|true" \
        "$(jq -r '"\(.model_path)|\(.model_present)"' <<<"$REPORT" 2>&1)"
fi

# ── the look, before any camera ──────────────────────────────────────────────
echo "The look, before any camera"

# No model: refused, and the device it was given is never named -- the
# refusal comes before the camera, so the light never comes on for a look
# that cannot answer.
OUT=$("$BIN" look --model="$WORK/absent.onnx" --device="$WORK/video0" 2>/dev/null); RC=$?
check "no model: refused with exit 1, and a failure envelope" "1|false" \
    "$RC|$(jq -r '.ok' <<<"$OUT" 2>&1)"
ERR=$(jq -r '.error' <<<"$OUT" 2>/dev/null)
if [[ "$ERR" == "no face model at $WORK/absent.onnx"* && "$ERR" != *video0* ]]; then
    pass "the refusal names the model, and the camera was never reached"
else
    bad "the refusal does not name the model first: $ERR"
fi
if [[ "$ERR" == *"the jayos-video package installs it"* ]]; then
    pass "and says what installs it"
else
    bad "the refusal does not say the package installs the model: $ERR"
fi

# A file that is not a model: refused by the load, still before the camera.
printf 'this is not an ONNX file\n' > "$WORK/junk.onnx"
OUT=$("$BIN" look --model="$WORK/junk.onnx" --device="$WORK/video0" 2>/dev/null); RC=$?
ERR=$(jq -r '.error' <<<"$OUT" 2>/dev/null)
if [[ "$BUILT_IN" == "true" ]]; then
    WANT="$WORK/junk.onnx: "
else
    WANT="this jayos-video was built without --features segmentation"
fi
if [[ "$RC" == 1 && "$ERR" == "$WANT"* && "$ERR" != *video0* ]]; then
    pass "a file that is not a model is refused by the load, before the camera ($BUILT_IN)"
else
    bad "a file that is not a model: exit $RC, $ERR"
fi
OUT=$("$BIN" probe-model "$WORK/junk.onnx" 2>/dev/null); RC=$?
if [[ "$BUILT_IN" == "true" ]]; then
    check "probe-model names the stage a file that is not a model fails at" "1|" \
        "$RC|$(jq -r '.reached' <<<"$OUT" 2>&1)"
else
    check "probe-model, built without the engine, refuses" "1|false" "$RC|$(jq -r '.ok' <<<"$OUT" 2>&1)"
fi
"$BIN" look --bogus >/dev/null 2>&1; RC=$?
check "an unknown flag is refused as could-not-run, exit 2" "2" "$RC"

# ── the look, with this machine's model ──────────────────────────────────────
#
# The model this machine reads, where it has one: the package's, or one in the
# state directory where no package is installed (QS_STATE_VIDEO, for a
# checkout). The published file, by its hash, or nothing here runs on it.
MODEL=$("$BIN" face 2>/dev/null | jq -r '.model_path' 2>/dev/null)
if [[ "$BUILT_IN" != "true" ]]; then
    skip "the face model on a frame not exercised: jayos-video was built without --features segmentation"
elif [[ ! -f "$MODEL" ]]; then
    skip "the face model on a frame not exercised: no model at $MODEL (the jayos-video package installs it)"
elif [[ "$(sha256sum "$MODEL" | cut -d' ' -f1)" != "$WANT_SHA" ]]; then
    skip "the face model on a frame not exercised: $MODEL is not the file face.rs names"
else
    echo "The look, with this machine's model"
    # Black 512x512 YUYV frames -- Y 16, Cb and Cr 128 -- made by doubling
    # one pixel pair eighteen times: 2 bytes times 2^18 is one frame.
    printf '\020\200' > "$WORK/frame.yuyv"
    for _ in $(seq 1 18); do
        cat "$WORK/frame.yuyv" "$WORK/frame.yuyv" > "$WORK/double.yuyv"
        mv "$WORK/double.yuyv" "$WORK/frame.yuyv"
    done
    cat "$WORK/frame.yuyv" "$WORK/frame.yuyv" "$WORK/frame.yuyv" > "$WORK/black.yuyv"
    if [[ "$(wc -c < "$WORK/black.yuyv")" != $((3 * 512 * 512 * 2)) ]]; then
        bad "the black frames are not three 512x512 YUYV frames: $(wc -c < "$WORK/black.yuyv") bytes"
    else
        OUT=$("$BIN" look --model="$MODEL" --in="$WORK/black.yuyv" --size=512x512 --frames=2 2>/dev/null); RC=$?
        check "a black frame holds nobody: absent, two frames looked at, no face" "0|absent|2|0" \
            "$RC|$(jq -r '"\(.answer)|\(.frames)|\(.faces)"' <<<"$OUT" 2>&1)"
        OUT=$("$BIN" look --in="$WORK/black.yuyv" --size=512x512 --frames=1 2>/dev/null); RC=$?
        check "and with no --model, the model face names is the one used" "0|absent" \
            "$RC|$(jq -r '.answer' <<<"$OUT" 2>&1)"
        head -c 1000 "$WORK/black.yuyv" > "$WORK/short.yuyv"
        OUT=$("$BIN" look --model="$MODEL" --in="$WORK/short.yuyv" --size=512x512 2>/dev/null); RC=$?
        check "a frame cut short is a failure, not an answer" "1|false" "$RC|$(jq -r '.ok' <<<"$OUT" 2>&1)"
        # A device that is a plain file: reached, and refused, only now that
        # the model has loaded -- the order the light depends on.
        : > "$WORK/not-a-camera"
        OUT=$("$BIN" look --model="$MODEL" --device="$WORK/not-a-camera" --seconds=1 2>/dev/null); RC=$?
        ERR=$(jq -r '.error' <<<"$OUT" 2>/dev/null)
        if [[ "$RC" == 1 && "$ERR" == "$WORK/not-a-camera"* ]]; then
            pass "with the model loaded, the camera is the next thing reached, and a node that is not one refused"
        else
            bad "a device that is not a camera: exit $RC, $ERR"
        fi
        OUT=$("$BIN" probe-model "$MODEL" 2>/dev/null); RC=$?
        check "probe-model runs the published file as published: twelve outputs, the input 640 square" \
            "0|ran|12|1,3,640,640,F32" \
            "$RC|$(jq -r '"\(.reached)|\(.outputs | length)|\(.inputs[0].fact)"' <<<"$OUT" 2>&1)"
    fi
fi

# ── the order, read ──────────────────────────────────────────────────────────
#
# The model is loaded before the camera is opened, in the one function that
# opens it, and the camera is closed before the answer is printed.
echo "The order, read"
LOOK_FN=$(rscode "$VIDEO_RS" | awk '/^fn look\(args: &Args\) -> ExitCode \{$/,/^\}$/')
LOAD_AT=$(grep -n 'Detector::load(&model)' <<<"$LOOK_FN" | head -1 | cut -d: -f1)
OPEN_AT=$(grep -n 'Capture::open(&node' <<<"$LOOK_FN" | head -1 | cut -d: -f1)
if [[ -n "$LOAD_AT" && -n "$OPEN_AT" ]] && (( LOAD_AT < OPEN_AT )); then
    pass "jayos-video's look loads the model before it opens the camera"
else
    bad "the look opens the camera before it knows it can answer (load at ${LOAD_AT:-none}, open at ${OPEN_AT:-none})"
fi
if grep -qE '^    drop\(capture\);$' <<<"$LOOK_FN"; then
    pass "and closes the camera before it prints what it saw"
else
    bad "the camera is still open while the answer is printed"
fi

echo ""
SKIPPED=""
(( SKIP > 0 )) && SKIPPED=", $SKIP not exercised"
if (( FAIL > 0 )); then
    printf '  \033[31m%d passed, %d failed%s\033[0m\n' "$PASS" "$FAIL" "$SKIPPED"
    exit 1
fi
printf '  \033[32m%d passed%s\033[0m\n' "$PASS" "$SKIPPED"
