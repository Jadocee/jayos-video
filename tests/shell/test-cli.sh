#!/usr/bin/env bash
#
# The camera pipeline's contracts, exercised through the real binary.
#
#   tests/shell/test-cli.sh
#
# Runs the programs in JAYOS_VIDEO_BIN_DIR, or target/release, or
# target/debug, the first that holds both. tools/check.sh points it at the
# debug build it has just made, and packaging/steps.sh's check at the release
# build it is about to package.
#
# WHY THIS EXISTS, NEXT TO THE RUST TESTS
#
# `cargo test` covers the arithmetic: the format conversions, the effects, the
# engine. It cannot cover the COMMAND LINE, and the command line is where this
# went wrong once already -- `jayos-video pipe --size 320x240` parsed as a
# valueless `--size` plus a stray positional, and the helper that papers over
# that spelling hands the FIRST positional to every flag that asks. Four flags,
# one value, and the failure was "/tmp/clip.yuyv is not a size". A unit test
# would not have found it because a unit test does not type a command line.
#
# So this drives the binary. It needs no camera and no kernel module: the
# pipeline reads a file and writes a file, which is the seam the crate is built
# around.
#
# WHAT IT CANNOT CHECK is anything involving a device -- opening a camera,
# publishing on a loopback node, the daemon's socket under load. Those are named
# at the end rather than skipped silently.

set -uo pipefail

SRC="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
if [[ -n "${JAYOS_VIDEO_BIN_DIR:-}" ]]; then
    DIR=$JAYOS_VIDEO_BIN_DIR
elif [[ -x "$SRC/target/release/jayos-video" && -x "$SRC/target/release/jayos-videod" ]]; then
    DIR="$SRC/target/release"
else
    DIR="$SRC/target/debug"
fi
BIN="$DIR/jayos-video"
DAEMON="$DIR/jayos-videod"

if [[ ! -x "$BIN" ]]; then
    echo "  no jayos-video in $DIR: run cargo build, or set JAYOS_VIDEO_BIN_DIR" >&2
    exit 2
fi

PASS=0
FAIL=0
SKIP=0
WORK="$(mktemp -d "${TMPDIR:-/tmp}/jayos-video-test.XXXXXX")"
trap 'rm -rf "$WORK"' EXIT

check() {
    local what="$1" want="$2" got="$3"
    if [[ "$want" == "$got" ]]; then
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m %s\n       wanted: %s\n       got:    %s\n' \
            "$what" "$want" "$got"
    fi
}

ok() {
    local what="$1"; shift
    if "$@" >/dev/null 2>&1; then
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m %s\n' "$what"
    fi
}

no() {
    local what="$1"; shift
    if "$@" >/dev/null 2>&1; then
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m %s (it succeeded and should not have)\n' "$what"
    else
        PASS=$((PASS + 1))
    fi
}

# A case that could not run, which is neither a pass nor a failure. Without jq
# this suite dropped `jayos-video devices` and `jayos-video status` into the grey
# uncounted sentence at the else below, and ended green on a smaller run with a
# smaller pass count and nothing saying why. No colour and a two-space gutter,
# so it lines up with fail above and matches the `^  skip ` tools/check.sh
# collects, as JayOS's install.sh does.
skip() { printf '  skip %s\n' "$1"; SKIP=$((SKIP + 1)); }

# ── a clip to work on ────────────────────────────────────────────────────────
#
# Written by the pipeline itself is circular, so it is written here: a gradient
# with a hard vertical edge, which is a picture a broken conversion changes.
W=64
H=32
FRAMES=5
CLIP="$WORK/clip.yuyv"
: > "$CLIP"
for ((n = 0; n < FRAMES; n++)); do
    for ((y = 0; y < H; y++)); do
        for ((x = 0; x < W; x += 2)); do
            v=$(( (x * 4 + y * 8 + n * 40) % 256 ))
            printf "\\$(printf '%03o' "$v")\\200\\$(printf '%03o' "$v")\\200"
        done
    done
done >> "$CLIP"

want_bytes=$((W * H * 2 * FRAMES))
check "the fixture is the size YUYV says it is" "$want_bytes" "$(stat -c%s "$CLIP")"

# ── the pass-through contract ────────────────────────────────────────────────
#
# The single most important promise the pipeline makes: with every effect off,
# what comes out is what went in. Somebody who turns the sliders back to zero is
# asking for their camera back, and a pipeline that cannot give it back is one
# that is quietly degrading every frame.
"$BIN" pipe --in="$CLIP" --out="$WORK/same.yuyv" --size=${W}x${H} --format=YUYV 2>/dev/null
ok "everything off is byte-for-byte identical" cmp -s "$CLIP" "$WORK/same.yuyv"

# ── the command line ─────────────────────────────────────────────────────────
#
# The regression this file was written for.
out=$("$BIN" pipe --in "$CLIP" --size 64x32 2>&1)
case "$out" in
    *"--size=1280x720, not --size 1280x720"*) PASS=$((PASS + 1)) ;;
    *) FAIL=$((FAIL + 1))
       printf '  \033[31mfail\033[0m the separated flag spelling should name itself\n       got: %s\n' "$out" ;;
esac

no "an unknown flag is refused" "$BIN" pipe --in="$CLIP" --wobble=3
no "an unknown verb is refused" "$BIN" wobble
no "an odd width is refused" "$BIN" pipe --in="$CLIP" --size=63x32
no "a size that is not a size is refused" "$BIN" pipe --in="$CLIP" --size=big
no "a format this cannot read is refused" "$BIN" pipe --in="$CLIP" --format=MJPG
no "an input that is not there is refused" "$BIN" pipe --in="$WORK/nope.yuyv" --size=${W}x${H}

# ── effects reach the output ─────────────────────────────────────────────────
"$BIN" pipe --in="$CLIP" --out="$WORK/fx.yuyv" --size=${W}x${H} \
    --settings='{"blur":80,"saturation":-100}' 2>/dev/null
no "an effect changes the picture" cmp -s "$CLIP" "$WORK/fx.yuyv"
check "and does not change its length" "$want_bytes" "$(stat -c%s "$WORK/fx.yuyv")"

# Privacy is the one whose output is exactly predictable: black luma, neutral
# chroma, which in YUYV is 00 80 repeated.
"$BIN" pipe --in="$CLIP" --out="$WORK/black.yuyv" --size=${W}x${H} \
    --settings='{"privacy":"black"}' 2>/dev/null
odd=$(od -An -tu1 -v "$WORK/black.yuyv" | tr -s ' ' '\n' | grep -c '^0$')
even=$(od -An -tu1 -v "$WORK/black.yuyv" | tr -s ' ' '\n' | grep -c '^128$')
check "privacy black writes zero luma" "$((W * H * FRAMES))" "$odd"
check "privacy black writes neutral chroma, not zero" "$((W * H * FRAMES))" "$even"

# ── format conversion ────────────────────────────────────────────────────────
"$BIN" pipe --in="$CLIP" --out="$WORK/out.yu12" --size=${W}x${H} \
    --format=YUYV --out-format=I420 2>/dev/null
check "4:2:2 in, 4:2:0 out, at the right size" \
    "$((W * H * 3 / 2 * FRAMES))" "$(stat -c%s "$WORK/out.yu12")"

# ── the frame limit ──────────────────────────────────────────────────────────
"$BIN" pipe --in="$CLIP" --out="$WORK/two.yuyv" --size=${W}x${H} --frames=2 2>/dev/null
check "--frames stops where it says" "$((W * H * 2 * 2))" "$(stat -c%s "$WORK/two.yuyv")"

# ── a truncated clip ─────────────────────────────────────────────────────────
#
# Half a frame at the end must not be zero-padded and published as a picture.
head -c $((want_bytes - 100)) "$CLIP" > "$WORK/short.yuyv"
no "a truncated clip is refused rather than padded" \
    "$BIN" pipe --in="$WORK/short.yuyv" --out="$WORK/t.yuyv" --size=${W}x${H}

# ── settings from a file ─────────────────────────────────────────────────────
echo '{"mirror":true}' > "$WORK/s.json"
ok "settings load from a file" \
    "$BIN" pipe --in="$CLIP" --out="$WORK/m.yuyv" --size=${W}x${H} --settings="$WORK/s.json"
no "a mirror is not a no-op" cmp -s "$CLIP" "$WORK/m.yuyv"
echo '{"blurr":10}' > "$WORK/bad.json"
no "a misspelled setting is refused rather than ignored" \
    "$BIN" pipe --in="$CLIP" --out="$WORK/b.yuyv" --size=${W}x${H} --settings="$WORK/bad.json"

# ── the JSON verbs answer without a daemon ───────────────────────────────────
#
# The settings page runs these on its open path. They must produce a document
# rather than hanging or printing a diagnostic, on a machine with no camera and
# no daemon -- which is exactly what a fresh install is.
# jq, not python3: JayOS has no Python, and a suite that reached for it to parse
# a line of JSON would put it back. jq is in the recipes' checkdepends.
if command -v jq >/dev/null 2>&1; then
    for verb in devices status; do
        out=$("$BIN" "$verb" 2>/dev/null)
        if printf '%s' "$out" | jq -e . >/dev/null 2>&1; then
            PASS=$((PASS + 1))
        else
            FAIL=$((FAIL + 1))
            printf '  \033[31mfail\033[0m jayos-video %s should print JSON\n       got: %s\n' \
                "$verb" "$out"
        fi
    done
else
    skip "the JSON verbs (jayos-video devices, jayos-video status) not exercised: jq is not installed"
fi

if [[ -x "$DAEMON" ]]; then
    if command -v jq >/dev/null 2>&1; then
        out=$("$DAEMON" check 2>/dev/null)
        if printf '%s' "$out" | jq -e 'has("ready")' >/dev/null 2>&1; then
            PASS=$((PASS + 1))
        else
            FAIL=$((FAIL + 1))
            printf '  \033[31mfail\033[0m jayos-videod check should print JSON with a ready key\n'
        fi
    fi
    no "jayos-videod refuses an unknown verb" "$DAEMON" wobble
    no "jayos-videod refuses an unknown flag" "$DAEMON" check --wobble=1
fi

# ── a daemon with no camera yet ──────────────────────────────────────────────
#
# A webcam unplugged at the login is one to wait for. The camera is named, so
# this is the same on a machine that has one, and the output is a file, which is
# never opened before there is a camera.
if [[ -x "$DAEMON" ]] && command -v jq >/dev/null 2>&1; then
    mkdir -m 700 "$WORK/run" "$WORK/home"
    alone=(env XDG_RUNTIME_DIR="$WORK/run" HOME="$WORK/home")
    GONE="$WORK/no-such-camera"
    : > "$WORK/loopback"
    told() { # told <args...>: the daemon run to its end, its status and its error
        local rc
        "${alone[@]}" timeout 10 "$DAEMON" "$@" > "$WORK/told" 2>/dev/null
        rc=$?
        printf '%s|%s' "$rc" "$(jq -r '.error // ""' "$WORK/told" 2>/dev/null)"
    }
    check "once, with no camera, ends at once and says so" "1|$GONE: " \
        "$(told once --camera="$GONE" --output="$WORK/loopback" | cut -c1-$((2 + ${#GONE} + 2)))"
    check "a size that is not one ends it, camera or none" "1|large is not a size. Write it as 1280x720" \
        "$(told run --camera="$GONE" --output="$WORK/loopback" --size=large)"
    if compgen -G '/dev/video*' >/dev/null; then
        skip "a daemon with no loopback device not exercised: this machine has video nodes, and one may be it"
    else
        check "no loopback device ends it, camera or none" "1|no v4l2loopback device to publish on." \
            "$(told run --camera="$GONE" | cut -d. -f1)."
    fi

    "${alone[@]}" "$DAEMON" run --camera="$GONE" --output="$WORK/loopback" > "$WORK/waiting.out" 2> "$WORK/waiting.err" &
    WAITING=$!
    for _ in $(seq 50); do
        out=$("${alone[@]}" "$BIN" status 2>/dev/null)
        [[ "$(jq -r '.running' <<<"$out" 2>/dev/null)" == true ]] && break
        sleep 0.1
    done
    check "with no camera the daemon runs, streams nothing and says which camera" "true|false|$GONE|yes" \
        "$(jq -r --arg c "$GONE" '[.running, .streaming, .camera, (if (.error // "" | startswith($c + ": ")) then "yes" else .error end)] | map(tostring) | join("|")' <<<"$out")"
    out=$("${alone[@]}" "$BIN" set blur 40 2>/dev/null)
    check "an effect set meanwhile is taken, and kept in its file" "40|40" \
        "$(jq -r '.blur' <<<"$out")|$(jq -r '.blur' "$WORK/home/.local/state/quickshell/video/effects.json" 2>/dev/null)"
    sleep 4.5
    check "two tries later it is still waiting, has said so once, and has written it down" "running|1|false" \
        "$(kill -0 "$WAITING" 2>/dev/null && echo running || echo ended)|$(grep -c 'waiting for the camera' "$WORK/waiting.err")|$(jq -r '.streaming' "$WORK/home/.local/state/quickshell/video/status.json" 2>/dev/null)"
    kill "$WAITING" 2>/dev/null
    wait "$WAITING" 2>/dev/null
else
    skip "a daemon with no camera yet not exercised: jq or jayos-videod is not there"
fi

# ── the verbs that take arguments ────────────────────────────────────────────
#
# `set` and `probe` were BOTH off by one -- `positional(1)` and `(2)` where
# `support::cli` counts from 0 after the subcommand -- so each fell straight
# through to its own usage message and had never once worked. The whole
# settings page's write path was dead, and nothing here noticed because the
# suite only ever exercised the JSON verbs and `pipe`, none of which takes a
# positional.
#
# The check cannot assert success: there is no daemon and no camera here. What
# it CAN assert is that the argument was seen at all -- a verb that answers with
# its own usage message did not get past parsing.
usage_of() { "$BIN" "$@" 2>&1 | head -1; }

case "$(usage_of set blur 60)" in
    *"usage: jayos-video set"*)
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m jayos-video set KEY VALUE does not see its two arguments\n' ;;
    *) PASS=$((PASS + 1)) ;;
esac

case "$(usage_of probe /dev/video0)" in
    *"usage: jayos-video probe"*)
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m jayos-video probe DEV does not see its argument\n' ;;
    *) PASS=$((PASS + 1)) ;;
esac

# And with the arguments genuinely missing, the usage message IS the right
# answer -- otherwise the check above would pass on a verb that ignores them.
case "$(usage_of set)" in
    *"usage: jayos-video set"*) PASS=$((PASS + 1)) ;;
    *) FAIL=$((FAIL + 1))
       printf '  \033[31mfail\033[0m jayos-video set with no arguments should say how to use it\n' ;;
esac
case "$(usage_of probe)" in
    *"usage: jayos-video probe"*) PASS=$((PASS + 1)) ;;
    *) FAIL=$((FAIL + 1))
       printf '  \033[31mfail\033[0m jayos-video probe with no argument should say how to use it\n' ;;
esac

# ── segmentation ─────────────────────────────────────────────────────────────
#
# The background effects need a model. What is checked here is the part that
# does NOT: that the report is honest about whether the feature is compiled in
# and whether the model is present, and that asking for a background with no
# mask available leaves the picture alone rather than blurring the person too.
if command -v jq >/dev/null 2>&1; then
    out=$("$BIN" segment 2>/dev/null)
    if printf '%s' "$out" | jq -e 'has("built_in") and has("model_present")' >/dev/null 2>&1; then
        PASS=$((PASS + 1))
    else
        FAIL=$((FAIL + 1))
        printf '  \033[31mfail\033[0m jayos-video segment should report built_in and model_present\n'
    fi
    BUILT=$(printf '%s' "$out" | jq -r '.built_in' 2>/dev/null)
else
    # Two things drop out of here, not one, and the second is invisible from
    # this line: the segment report itself, and -- because BUILT never learns
    # the answer -- the `--segment is refused when not built in` case below,
    # whose `[[ "$BUILT" == "false" ]]` is simply false for "unknown". A sweep
    # that converted only the obvious jq guard above left both uncounted.
    skip "the segmentation report not exercised: jq is not installed"
    skip "and with it the refusal of --segment on a build without the feature"
    BUILT=unknown
fi

# THE CASE THAT MATTERS: a background asked for, no mask available, picture
# untouched. Treating a missing mask as "all background" would blur the person
# as well, which is far worse than doing nothing -- and on a build without the
# feature, or before a model is installed, this is the ONLY path.
"$BIN" pipe --in="$CLIP" --out="$WORK/nomask.yuyv" --size=${W}x${H} \
    --settings='{"background":"blur"}' 2>/dev/null
ok "a background with no mask leaves the picture alone" cmp -s "$CLIP" "$WORK/nomask.yuyv"

"$BIN" pipe --in="$CLIP" --out="$WORK/nomask2.yuyv" --size=${W}x${H} \
    --settings='{"background":"colour","background_colour":"#ff0000"}' 2>/dev/null
ok "and so does a colour background" cmp -s "$CLIP" "$WORK/nomask2.yuyv"

# A bad colour must fall back rather than fail the whole pipeline.
ok "an unparseable background colour falls back" \
    "$BIN" pipe --in="$CLIP" --out="$WORK/badcol.yuyv" --size=${W}x${H} \
        --settings='{"background":"colour","background_colour":"chartreuse"}'

if [[ "$BUILT" == "false" ]]; then
    no "--segment is refused when the feature is not built in" \
        "$BIN" pipe --in="$CLIP" --size=${W}x${H} --segment
fi

# And with the model, where this machine has it -- the package's, or one in
# the state directory for a checkout: the published file runs through the
# whole pipeline, a mask a frame, and the clip comes out whole. Whether the
# mask is a good one is a picture's question, not a gradient's.
if [[ "$BUILT" == "true" ]]; then
    SEG_MODEL=$("$BIN" segment 2>/dev/null | jq -r 'select(.model_present) | .model_path' 2>/dev/null)
    if [[ -n "$SEG_MODEL" ]]; then
        ok "with the segmentation model, a background blur runs over the clip" \
            "$BIN" pipe --in="$CLIP" --out="$WORK/seg.yuyv" --size=${W}x${H} --segment \
                --settings='{"background":"blur"}'
        check "and keeps its length" "$want_bytes" "$(stat -c%s "$WORK/seg.yuyv" 2>/dev/null)"
    else
        skip "the segmentation model through pipe not exercised: no model installed (the jayos-video package installs it)"
    fi
fi

# ── what was not checked ─────────────────────────────────────────────────────
if [[ -e /dev/video0 ]]; then
    printf '  \033[33mnote\033[0m /dev/video0 exists but opening a camera is not exercised here\n'
else
    printf '  \033[90mnot checked: opening a camera, publishing on a loopback node, the\n'
    printf '  daemon socket -- this machine has no /dev/video and no v4l2loopback\033[0m\n'
fi

# A run that could not exercise a case has covered less than its pass count
# suggests, so the number rides on the red line as well as the green one -- a
# failing run is exactly when the missing coverage is worth knowing about.
SKIPPED=""
(( SKIP > 0 )) && SKIPPED=", $SKIP not exercised"
if (( FAIL > 0 )); then
    printf '  \033[31m%d passed, %d failed%s\033[0m\n' "$PASS" "$FAIL" "$SKIPPED"
    exit 1
fi
printf '  \033[32m%d passed%s\033[0m\n' "$PASS" "$SKIPPED"
