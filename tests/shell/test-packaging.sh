#!/usr/bin/env bash
#
# The package: its version, said in three places; the three files it
# downloads, named in four; what packaging/steps.sh installs against
# contract/files.txt; the gates its check puts in front of a package; the
# recipe's calls of it; and the install file. jayos-moonlander's
# tests/shell/test-packaging.sh is the model, case for case where the two
# packages agree.
#
#   tests/shell/test-packaging.sh
#
# RUN, not read: `steps.sh package` installs into a scratch pkgdir from a
# scratch copy of this tree with stand-in binaries and stand-in sources, and
# what lands is held to contract/files.txt exactly -- a file installed that
# the list does not name fails, and so does a path the list names that nothing
# installed -- because JayOS reads that list to find the commands, the unit
# and the drop-ins, and a modprobe option installed somewhere modprobe does
# not read is a virtual camera Chromium refuses, with nothing failing. The
# stand-in sources are pinned in the scratch tree's own sources.txt, so the
# hash check runs on them; the real pins are held to each other below.
# `steps.sh check` runs against a cargo and suites that only answer, over
# binaries readelf can read. The recipe's functions run with a steps.sh that
# writes down what it was asked, and the install file's with a modinfo and a
# modprobe that do.
#
# Exit 0 when every case passes, 1 when any fails, 2 when it could not run.

set -uo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
STEPS="$ROOT/packaging/steps.sh"
RECIPE="$ROOT/packaging/arch/PKGBUILD"
INSTALL="$ROOT/packaging/arch/jayos-video.install"
FILES="$ROOT/contract/files.txt"
SOURCES="$ROOT/contract/sources.txt"
for f in "$STEPS" "$RECIPE" "$INSTALL" "$FILES" "$SOURCES" "$ROOT/VERSION" "$ROOT/Cargo.toml" \
         "$ROOT/contract/steps.txt" "$ROOT/src/segment.rs" "$ROOT/src/face.rs"; do
    [[ -r "$f" ]] || { echo "test-packaging not exercised: cannot read ${f#"$ROOT"/}" >&2; exit 2; }
done

WORK="$(mktemp -d "${TMPDIR:-/tmp}/jayos-video-packaging.XXXXXX")" || exit 2
trap 'rm -rf "${WORK:?}"' EXIT

PASS=0
FAIL=0
SKIP=0
pass() { PASS=$((PASS + 1)); printf '  \033[32mok\033[0m   %s\n' "$1"; }
bad()  { FAIL=$((FAIL + 1)); printf '  \033[31mfail\033[0m %s\n' "$1"; }
skip() { printf '  skip %s\n' "$1"; SKIP=$((SKIP + 1)); }
check() { # check <what> <expected> <actual>
    if [[ "$2" == "$3" ]]; then pass "$1"; else
        bad "$1"; printf '         expected: %s\n' "$2"; printf '         actual:   %s\n' "$3"; fi
}
says() { if grep -qF -- "$2" <<< "$3"; then pass "$1"; else
             bad "$1"; printf '         wanted: %s\n' "$2"; printf '%s\n' "$3" | sed 's/^/         got:    /'; fi; }
rscode() { grep -vE '^[[:space:]]*//' "$1"; }
# The recipe's array <name>=(...), one element a line, quotes dropped: makepkg
# reads it as bash, and so does this, in a shell of its own.
# shellcheck source=/dev/null
recipe_array() { (source "$RECIPE" >/dev/null 2>&1; eval "printf '%s\n' \"\${$1[@]}\""); }

# ── one version, three places ────────────────────────────────────────────────
echo
echo "the version"
VERSION=$(head -n 1 "$ROOT/VERSION")
# The [package] table's own line: the first `version =` before any other
# table, so a dependency's version is not mistaken for the crate's.
CRATE=$(awk '/^\[/ { t = $0 } t == "[package]" && /^version[[:space:]]*=/ { gsub(/[" ]/, "", $0); sub(/^version=/, ""); print; exit }' "$ROOT/Cargo.toml")
PKGVER=$(sed -n 's/^pkgver=//p' "$RECIPE")
check "VERSION is MAJOR.MINOR.PATCH" "1" "$([[ "$VERSION" =~ ^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]] && echo 1)"
check "Cargo.toml's version is VERSION's" "$VERSION" "$CRATE"
check "and so is the checkout recipe's pkgver, on one line" "$VERSION" "$PKGVER"

# ── the three downloads, four places ────────────────────────────────────────
echo
echo "the models and the licence: contract/sources.txt, the recipe and the code"
# sources.txt is the pin. The recipe's source= and sha256sums= say it again,
# since makepkg cannot read a file before it downloads, and the two modules
# name the file they read and the hash they were measured against.
PINS=$(sed -e 's/#.*//' "$SOURCES" | awk 'NF >= 3 { print $1, $2, $3 }')
check "sources.txt pins three files, each a name, a sha256 and an https address at a commit" "3|3" \
    "$(wc -l <<<"$PINS" | tr -d ' ')|$(grep -cE '^[A-Za-z.-]+ [0-9a-f]{64} https://[^ ]+/[0-9a-f]{40}/[^ ]+$' <<<"$PINS")"
WANT_SRC=$(awk '{ print $1 "::" $3 }' <<<"$PINS")
check "the recipe's sources are sources.txt's, name for name and address for address, in its order" \
    "$WANT_SRC" "$(recipe_array source)"
check "and its sha256sums are sources.txt's, in the same order" \
    "$(awk '{ print $2 }' <<<"$PINS")" "$(recipe_array sha256sums)"
for pair in "segment.rs" "face.rs"; do
    FILE=$(rscode "$ROOT/src/$pair" | sed -nE 's/^pub const MODEL_FILE: &str = "(.*)";$/\1/p')
    SHA=$(rscode "$ROOT/src/$pair" | sed -nE 's/^pub const MODEL_SHA256: &str = "([0-9a-f]{64})";$/\1/p')
    check "$pair reads the file sources.txt pins, measured against the same hash" \
        "$FILE $SHA" "$(awk -v f="$FILE" '$1 == f { print $1, $2 }' <<<"$PINS")"
done

# ── what package installs, against files.txt ─────────────────────────────────
echo
echo "steps.sh package, against contract/files.txt"
# A scratch tree: everything step_package reads, stand-in binaries, and
# stand-in sources pinned in the scratch tree's sources.txt -- so the case
# needs no build and no download, and cannot be satisfied by an old build in
# target/.
TREE="$WORK/tree"
SRCDIR="$WORK/sources"
mkdir -p "$TREE/target/release" "$SRCDIR"
cp -R "$ROOT/packaging" "$ROOT/share" "$ROOT/contract" "$TREE/"
cp "$ROOT/LICENSE" "$ROOT/Cargo.toml" "$ROOT/VERSION" "$TREE/"
for b in jayos-video jayos-videod; do
    printf '#!/bin/sh\nexit 0\n' > "$TREE/target/release/$b"
    chmod 755 "$TREE/target/release/$b"
done
: > "$TREE/contract/sources.txt"
while read -r name _ url; do
    printf 'a stand-in for %s\n' "$name" > "$SRCDIR/$name"
    printf '%s %s %s\n' "$name" "$(sha256sum "$SRCDIR/$name" | cut -d' ' -f1)" "$url" >> "$TREE/contract/sources.txt"
done <<<"$PINS"

PKG="$WORK/pkg"
OUT=$(bash "$TREE/packaging/steps.sh" package "$PKG" "$SRCDIR" 2>&1); ST=$?
check "package exits 0" 0 "$ST"
WANT=$(grep -vE '^[[:space:]]*(#|$)' "$FILES" | LC_ALL=C sort)
GOT=$( (cd "$PKG" && find . -type f -o -type l) | sed 's|^\./||' | LC_ALL=C sort)
check "it installs every path files.txt names, and nothing else" "$WANT" "$GOT"
EXTRA=$(comm -13 <(printf '%s\n' "$WANT") <(printf '%s\n' "$GOT"))
MISSING=$(comm -23 <(printf '%s\n' "$WANT") <(printf '%s\n' "$GOT"))
[[ -n "$EXTRA" ]] && printf '         installed, not listed: %s\n' $EXTRA
[[ -n "$MISSING" ]] && printf '         listed, not installed: %s\n' $MISSING
# share/ is laid out as /usr/lib is: each file there lands at the same path
# under usr/lib, byte for byte, so a drop-in added to share/ is installed.
check "every file under share/ is installed under usr/lib, byte for byte" "" \
    "$(cd "$ROOT/share" && find . -type f | sed 's|^\./||' | while IFS= read -r f; do
        cmp -s "$ROOT/share/$f" "$PKG/usr/lib/$f" || echo "$f"
    done)"
check "the sources land where the code reads them, byte for byte" "" \
    "$(while read -r name _ _; do
           case "$name" in
               *.onnx)    cmp -s "$SRCDIR/$name" "$PKG/usr/share/jayos-video/models/$name" || echo "$name" ;;
               *.LICENSE) cmp -s "$SRCDIR/$name" "$PKG/usr/share/licenses/jayos-video/$name" || echo "$name" ;;
               *)         echo "$name" ;;
           esac
       done <<<"$PINS")"
MODELS_DIR=$(rscode "$ROOT/src/models.rs" | sed -nE 's/^pub const PACKAGE_DIR: &str = "\/(.*)";$/\1/p')
check "and models.rs's PACKAGE_DIR is that directory" "usr/share/jayos-video/models" "$MODELS_DIR"
check "the two programs are 755, everything else 644" "755 755|" \
    "$(stat -c %a "$PKG"/usr/bin/* | paste -sd' ' -)|$(cd "$PKG" && find . -type f ! -path './usr/bin/*' ! -perm 644 | paste -sd' ' -)"
check "the contract it installs lists itself: files.txt names every file in contract/" "" \
    "$(cd "$ROOT/contract" && for f in *; do grep -qxF "usr/share/jayos-video/contract/$f" "$FILES" || echo "$f"; done)"

OUT=$(bash "$TREE/packaging/steps.sh" package 2>&1); ST=$?
check "package with no pkgdir: refused, with the usage" "1" "$ST"
says "naming the verbs" "usage: steps.sh fetch | build | check | package <pkgdir> <sources>" "$OUT"
OUT=$(bash "$TREE/packaging/steps.sh" package "$WORK/pkg-nosrc" 2>&1); ST=$?
check "package with no sources directory: refused" "1" "$ST"

# A source that is not the file pinned: refused by name, whatever makepkg
# checked against a recipe whose hash was edited by hand.
cp -R "$SRCDIR" "$WORK/sources-bad"
FIRST=$(awk 'NR == 1 { print $1 }' <<<"$PINS")
printf 'another file\n' > "$WORK/sources-bad/$FIRST"
OUT=$(bash "$TREE/packaging/steps.sh" package "$WORK/pkg-bad" "$WORK/sources-bad" 2>&1); ST=$?
check "a source whose hash is not sources.txt's: refused" "1" "$ST"
says "naming it" "$FIRST is " "$OUT"
cp -R "$SRCDIR" "$WORK/sources-short"
LAST=$(awk 'END { print $1 }' <<<"$PINS")
mv "$WORK/sources-short/$LAST" "$WORK/sources-short/$LAST.gone"
OUT=$(bash "$TREE/packaging/steps.sh" package "$WORK/pkg-short" "$WORK/sources-short" 2>&1); ST=$?
check "a source that is missing: refused" "1" "$ST"
says "naming it" "no $LAST in $WORK/sources-short" "$OUT"

rm -f "$TREE/target/release/jayos-videod"
OUT=$(bash "$TREE/packaging/steps.sh" package "$WORK/pkg2" "$SRCDIR" 2>&1); ST=$?
check "package before a build: refused" 1 "$ST"
says "saying so" "could not install jayos-video jayos-videod; build first" "$OUT"
OUT=$(bash "$TREE/packaging/steps.sh" frobnicate 2>&1); ST=$?
check "a verb steps.sh does not have: refused" 1 "$ST"

# ── the gates check puts in front of a package ───────────────────────────────
echo
echo "steps.sh check"
# THE STAND-IN BINARIES ARE BUILT HERE, by the C compiler cargo links with, so
# each links libc alone on any machine and the NEEDED gate reads it as it
# reads a real build. They were the machine's own env(1) and true(1), and on
# Ubuntu 26.04's runner env is uutils' multicall binary, which links
# libselinux and libsystemd: the gate refused it, and v1.0.0's release with
# it. ENV_BIN runs its first argument, so `jayos-video segment` runs the
# `segment` below, which answers as a build with the engine does; TRUE_BIN
# does nothing, as a build without the engine says nothing.
ENV_BIN="$WORK/standin-env"
TRUE_BIN="$WORK/standin-true"
standins() {
    printf '#include <unistd.h>\nint main(int argc, char **argv) {\n    if (argc > 1) {\n        execvp(argv[1], argv + 1);\n        return 127;\n    }\n    return 0;\n}\n' \
        > "$ENV_BIN.c"
    printf 'int main(void) { return 0; }\n' > "$TRUE_BIN.c"
    command -v cc >/dev/null 2>&1 && cc -o "$ENV_BIN" "$ENV_BIN.c" && cc -o "$TRUE_BIN" "$TRUE_BIN.c"
}
if ! command -v readelf >/dev/null 2>&1; then
    skip "check's gates not exercised: readelf (binutils) is not installed"
elif ! standins; then
    skip "check's gates not exercised: no C compiler here built the stand-in binaries"
else
    # A cargo that answers 0 and writes down what it was asked, and two suites
    # that answer as a file says: the gates are steps.sh's, and what cargo or
    # the suites find is their own business.
    mkdir -p "$WORK/bin" "$TREE/tests/shell"
    printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$*" >> %q\nprintf "%%s\\n" "${RUSTFLAGS-<unset>}" >> %q\nexit 0\n' \
        "$WORK/cargo.calls" "$WORK/cargo.flags" > "$WORK/bin/cargo"
    # ld.mold, for steps.sh to find as the recipes' makedepends put it there;
    # nothing runs it, since the cargo links nothing.
    printf '#!/bin/sh\nexit 0\n' > "$WORK/bin/ld.mold"
    printf '#!/bin/sh\necho '"'"'{"built_in": true, "model_present": false}'"'"'\n' > "$WORK/bin/segment"
    chmod +x "$WORK/bin/cargo" "$WORK/bin/ld.mold" "$WORK/bin/segment"
    for s in test-cli.sh test-look.sh; do
        printf '#!/usr/bin/env bash\nprintf "%%s %%s\\n" %q "$JAYOS_VIDEO_BIN_DIR" >> %q\nexit "$(cat %q 2>/dev/null || echo 0)"\n' \
            "$s" "$WORK/suite.bin" "$WORK/suite.status" > "$TREE/tests/shell/$s"
    done
    touch "$TREE/Cargo.lock"
    stepcheck() { (PATH="$WORK/bin:$PATH" bash "$TREE/packaging/steps.sh" check 2>&1); }

    rm -f "$TREE"/target/release/jayos-*
    OUT=$(stepcheck); ST=$?
    check "no build: refused" 1 "$ST"
    says "saying so" "build first" "$OUT"

    cp "$ENV_BIN" "$TREE/target/release/jayos-video"
    cp "$TRUE_BIN" "$TREE/target/release/jayos-videod"
    : > "$WORK/cargo.calls"; : > "$WORK/suite.bin"
    OUT=$(stepcheck); ST=$?
    check "binaries that link libc alone, with the engine, tests and suites passing: exit 0" 0 "$ST"
    check "the tests ran frozen, in the dev profile, with segmentation" "test --frozen --features segmentation" \
        "$(cat "$WORK/cargo.calls")"
    check "and each suite was handed the build just made" \
        "test-cli.sh $TREE/target/release|test-look.sh $TREE/target/release" \
        "$(paste -sd'|' "$WORK/suite.bin")"

    # A release jayos-video that says it was built without the engine: a
    # package that would install the models and never read them.
    cp "$TRUE_BIN" "$TREE/target/release/jayos-video"
    : > "$WORK/cargo.calls"
    OUT=$(stepcheck); ST=$?
    check "a build without segmentation: refused before the tests" "1|" "$ST|$(cat "$WORK/cargo.calls")"
    says "saying so" "says it was built without segmentation" "$OUT"
    cp "$ENV_BIN" "$TREE/target/release/jayos-video"

    # The first program here that links something outside glibc and
    # gcc-libs, read with the same readelf the gate uses.
    LINKS=""
    for c in /usr/bin/curl /usr/bin/python3 /usr/bin/xmllint /usr/bin/ssh; do
        [[ -x "$c" ]] || continue
        if grep -qvxE 'libc\.so\.6|libm\.so\.6|libgcc_s\.so\.1|ld-linux-x86-64\.so\.2|ld-linux-aarch64\.so\.1' \
            < <(readelf -d "$c" 2>/dev/null | sed -n 's/.*(NEEDED).*\[\(.*\)\]$/\1/p'); then
            LINKS=$c
            break
        fi
    done
    if [[ -n "$LINKS" ]]; then
        cp "$LINKS" "$TREE/target/release/jayos-videod"
        OUT=$(stepcheck); ST=$?
        check "a binary that links a library depends= does not install: refused" 1 "$ST"
        says "naming the library" "links what depends= does not install" "$OUT"
        cp "$TRUE_BIN" "$TREE/target/release/jayos-videod"
    else
        skip "the NEEDED refusal not exercised: no program here links a library outside glibc and gcc-libs"
    fi

    echo 1 > "$WORK/suite.status"
    OUT=$(stepcheck); ST=$?
    check "a suite failing: refused" 1 "$ST"
    echo 2 > "$WORK/suite.status"
    OUT=$(stepcheck); ST=$?
    check "and its 2 is a failure too, over binaries just built" 1 "$ST"
    says "saying the suite's status" "tests/shell/test-cli.sh exited 2" "$OUT"
    rm -f "$WORK/suite.status"

    # MOLD LINKS IT, through RUSTFLAGS: build and check start cargo with mold's
    # flag, after whatever makepkg.conf set and once; and with no ld.mold each
    # refuses before cargo, naming it.
    : > "$WORK/cargo.flags"
    OUT=$(stepcheck); ST=$?
    check "check starts cargo with mold's flag in RUSTFLAGS" "0|-C link-arg=-fuse-ld=mold" \
        "$ST|$(paste -sd'|' "$WORK/cargo.flags")"
    stepbuild() { (env -u RUSTFLAGS PATH="$WORK/bin:$PATH" "$@" bash "$TREE/packaging/steps.sh" build 2>&1); }
    : > "$WORK/cargo.flags"; : > "$WORK/cargo.calls"; OUT=$(stepbuild); ST=$?
    check "and build does too" "0|-C link-arg=-fuse-ld=mold" "$ST|$(paste -sd'|' "$WORK/cargo.flags")"
    check "build is the release build of both programs, frozen, with segmentation by name" \
        "build --frozen --release --features segmentation --bin jayos-video --bin jayos-videod" "$(cat "$WORK/cargo.calls")"
    : > "$WORK/cargo.flags"; OUT=$(stepbuild RUSTFLAGS=-Cforce-frame-pointers=yes); ST=$?
    check "after the RUSTFLAGS makepkg set, which stay" "0|-Cforce-frame-pointers=yes -C link-arg=-fuse-ld=mold" \
        "$ST|$(paste -sd'|' "$WORK/cargo.flags")"
    : > "$WORK/cargo.flags"; OUT=$(stepbuild RUSTFLAGS="-C link-arg=-fuse-ld=mold"); ST=$?
    check "and not a second time over a RUSTFLAGS that has it already" "0|-C link-arg=-fuse-ld=mold" \
        "$ST|$(paste -sd'|' "$WORK/cargo.flags")"
    # A PATH of links to every command the fakes and this machine have but
    # ld.mold, so a machine that has mold runs these as one that does not.
    NOMOLD="$WORK/no-mold-bin"
    mkdir -p "$NOMOLD"
    IFS=: read -ra _dirs <<<"$WORK/bin:$PATH"
    for _d in "${_dirs[@]}"; do
        for _f in "$_d"/*; do
            [[ -x "$_f" && ! -d "$_f" && "${_f##*/}" != ld.mold && ! -e "$NOMOLD/${_f##*/}" ]] && ln -s "$_f" "$NOMOLD/${_f##*/}"
        done
    done
    for verb in build check; do
        : > "$WORK/cargo.calls"
        OUT=$(PATH="$NOMOLD" bash "$TREE/packaging/steps.sh" "$verb" 2>&1); ST=$?
        check "with no mold, $verb refuses before cargo is asked anything" "1|1|" \
            "$ST|$(grep -c 'mold is not installed, and this build links with it' <<<"$OUT")|$(cat "$WORK/cargo.calls")"
    done
fi

# ── the recipe calls the steps, and nothing else ─────────────────────────────
echo
echo "packaging/arch/PKGBUILD"
# Its functions, run as makepkg runs them -- each in its own errexit shell --
# with startdir in a scratch tree whose steps.sh writes down what it is asked.
RT="$WORK/recipe"
mkdir -p "$RT/packaging/arch"
cp "$RECIPE" "$RT/packaging/arch/PKGBUILD"
printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$*" >> %q\n' "$WORK/steps.calls" > "$RT/packaging/steps.sh"
: > "$WORK/steps.calls"
for fn in prepare build check package; do
    (cd "$RT/packaging/arch" && startdir="$RT/packaging/arch" srcdir="$WORK/src" pkgdir="$WORK/pkgdir" \
        bash -eE -c "source ./PKGBUILD; $fn") || bad "the recipe's $fn() failed"
done
check "prepare, build, check and package call fetch, build, check and package <pkgdir> <srcdir>" \
    "fetch|build|check|package $WORK/pkgdir $WORK/src" "$(paste -sd'|' "$WORK/steps.calls")"
check "every verb it calls is one contract/steps.txt lists" "" \
    "$(cut -d' ' -f1 "$WORK/steps.calls" | while IFS= read -r v; do
        grep -qxF "$v" < <(grep -vE '^#' "$ROOT/contract/steps.txt" | cut -d' ' -f1) || echo "$v"; done)"
check "depends: the binaries' libraries, systemd for the unit and modules-load, kmod for the install file" \
    "glibc gcc-libs systemd kmod" "$(recipe_array depends | paste -sd' ' -)"
check "optdepends: the virtual camera's module" "v4l2loopback-dkms" \
    "$(recipe_array optdepends | cut -d: -f1 | paste -sd' ' -)"
check "makedepends: cargo, git and mold, which steps.sh links with" "cargo git mold" \
    "$(recipe_array makedepends | paste -sd' ' -)"
check "checkdepends: jq, which the suites read JSON with" "jq" "$(recipe_array checkdepends | paste -sd' ' -)"
check "licences: MIT for the code and the face model, Apache-2.0 for the segmentation model" "MIT Apache-2.0" \
    "$(recipe_array license | paste -sd' ' -)"
check "and the install file beside it is the recipe's" "jayos-video.install" "$(sed -n 's/^install=//p' "$RECIPE")"

# ── the install file ─────────────────────────────────────────────────────────
echo
echo "packaging/arch/jayos-video.install"
# post_install and post_upgrade, sourced as pacman sources the file, with a
# modinfo and a modprobe that write down what they were asked and answer as a
# file says, over a scratch sysfs where the module is loaded or not.
mkdir -p "$WORK/kbin" "$WORK/sys-loaded/module/v4l2loopback" "$WORK/sys-not"
for c in modinfo modprobe; do
    printf '#!/usr/bin/env bash\nprintf "%s %%s\\n" "$*" >> %q\nexit "$(cat %q 2>/dev/null || echo 0)"\n' \
        "$c" "$WORK/kmod.calls" "$WORK/$c.status" > "$WORK/kbin/$c"
    chmod +x "$WORK/kbin/$c"
done
scriptlet() { # scriptlet <function> <sysfs>
    (PATH="$WORK/kbin:$PATH" JAYOS_VIDEO_SYSFS="$2" bash -c "source $(printf %q "$INSTALL"); $1" 2>&1)
}
for fn in post_install post_upgrade; do
    : > "$WORK/kmod.calls"
    OUT=$(scriptlet "$fn" "$WORK/sys-not"); ST=$?
    check "$fn, built and not loaded: modinfo, then modprobe, and loaded" \
        "0|modinfo v4l2loopback|modprobe v4l2loopback" "$ST|$(paste -sd'|' "$WORK/kmod.calls")"
    says "and said" "loaded v4l2loopback" "$OUT"
done
: > "$WORK/kmod.calls"
OUT=$(scriptlet post_upgrade "$WORK/sys-loaded"); ST=$?
check "loaded already: left alone, neither asked" "0|" "$ST|$(paste -sd'|' "$WORK/kmod.calls")"
says "and the options' next load named" "take effect at its next load" "$OUT"
echo 1 > "$WORK/modinfo.status"; : > "$WORK/kmod.calls"
OUT=$(scriptlet post_install "$WORK/sys-not"); ST=$?
check "not built for this kernel: said, no modprobe, never a failed install" "0|modinfo v4l2loopback" \
    "$ST|$(paste -sd'|' "$WORK/kmod.calls")"
says "naming the package that builds it" "v4l2loopback-dkms" "$OUT"
rm -f "$WORK/modinfo.status"
echo 1 > "$WORK/modprobe.status"; : > "$WORK/kmod.calls"
OUT=$(scriptlet post_install "$WORK/sys-not"); ST=$?
check "a modprobe that fails: said, never a failed install" "0|modinfo v4l2loopback|modprobe v4l2loopback" \
    "$ST|$(paste -sd'|' "$WORK/kmod.calls")"
says "naming where to look" "dkms status" "$OUT"
rm -f "$WORK/modprobe.status"

# ── the user unit ────────────────────────────────────────────────────────────
echo
echo "share/systemd/user/jayos-videod.service"
UNIT="$ROOT/share/systemd/user/jayos-videod.service"
# Each key as "[Section] Key=value", comment lines left out.
unit_keys() { awk '/^[[:space:]]*[#;]/ { next } /^\[/ { s = $0; next } /=/ { print s " " $0 }' "$UNIT"; }
check "the start limit's two keys in [Unit], where systemd reads both" \
    "[Unit] StartLimitBurst=5|[Unit] StartLimitIntervalSec=120" \
    "$(unit_keys | grep -F ' StartLimit' | paste -sd'|' -)"
check "the daemon's limits, each in [Service]" \
    "NoNewPrivileges=yes|RestrictAddressFamilies=AF_UNIX|RestrictNamespaces=yes|RestrictRealtime=yes|RestrictSUIDSGID=yes|LockPersonality=yes|MemoryDenyWriteExecute=yes|SystemCallArchitectures=native|UMask=0077" \
    "$(unit_keys | grep -E '^\[Service\] (NoNewPrivileges|Restrict[A-Za-z]+|LockPersonality|MemoryDenyWriteExecute|SystemCallArchitectures|UMask)=' \
        | sed 's/^\[Service\] //' | paste -sd'|' -)"
# What each limit forbids, sought in the code the unit runs: every source
# file but the client's, which the unit never starts, up to its tests, with
# comment lines left out, so a comment naming a call cannot stand in for it.
mapfile -t DAEMON_SRC < <(find "$ROOT/src" -name '*.rs' ! -path "$ROOT/src/bin/jayos-video.rs" | sort)
daemon_code() {
    local f
    for f in "${DAEMON_SRC[@]}"; do
        awk '/^#\[cfg\(test\)\]/ { exit } /^[[:space:]]*\/\// { next } { print }' "$f"
    done
}
CODE=$(daemon_code)
forbids() { # forbids <what> <pattern the code must not hold>
    local found
    found=$(grep -nE -- "$2" <<<"$CODE" | head -3)
    if [[ -z "$found" ]]; then pass "$1"; else bad "$1"; printf '         | %s\n' "$found"; fi
}
check "the code read for it is the daemon's: its own file and the library's" "1|0" \
    "$(printf '%s\n' "${DAEMON_SRC[@]}" | grep -c '/src/bin/jayos-videod\.rs$')|$(printf '%s\n' "${DAEMON_SRC[@]}" | grep -c '/src/bin/jayos-video\.rs$')"
forbids "NoNewPrivileges: it starts no other program" 'Command::new|process::Command|libc::exec|posix_spawn'
forbids "RestrictAddressFamilies=AF_UNIX: no socket but a Unix one" 'TcpStream|TcpListener|UdpSocket|libc::socket\(|AF_INET|AF_NETLINK|AF_PACKET'
forbids "RestrictNamespaces: it makes none" 'unshare|setns|CLONE_NEW'
forbids "RestrictRealtime: no real-time policy" 'sched_setscheduler|SCHED_FIFO|SCHED_RR|SCHED_DEADLINE'
forbids "RestrictSUIDSGID: no setuid or setgid mode" 'S_ISUID|S_ISGID|0o[1-7][0-7]{3}\b'
forbids "LockPersonality: no personality call" 'personality'
forbids "MemoryDenyWriteExecute: nothing mapped executable" 'PROT_EXEC|mprotect'
# And what the release profile's panic = "abort" makes of a panic: the
# daemon's end, and the virtual camera's. So no expect or unwrap, whose
# failure the system or a client can bring; and no print macro outside
# support/, JayOS's copies, which print only as the daemon starts and ends:
# eprintln! panics where stderr refuses the line, and every line said from a
# thread the daemon keeps running goes through journal, which cannot.
forbids "panic = \"abort\": no expect or unwrap in the daemon's code" '\.(expect|unwrap)\('
check "and no print macro outside support/: its threads' lines go through journal" "" \
    "$(for f in "${DAEMON_SRC[@]}"; do
        [[ "$f" == "$ROOT/src/support/"* ]] && continue
        awk '/^#\[cfg\(test\)\]/ { exit } /^[[:space:]]*\/\// { next } { print FILENAME ":" FNR ": " $0 }' "$f"
    done | grep -E '\b(e?print(ln)?)!' | sed "s|^$ROOT/||" | head -3)"
check "and no code generator among the crates it links" "" \
    "$(grep -oE '^name = "(cranelift[a-z_-]*|dynasm[a-z_-]*|wasmtime[a-z_-]*|llvm[a-z_-]*|inkwell)"' "$ROOT/Cargo.lock" || true)"
# systemd's own reading of the file, where systemd-analyze is installed: a key
# it does not know, or one in a section that does not take it, is a line
# naming the file. ExecStart is pointed at a program that exists, which verify
# asks for, and the user manager is given a runtime directory of its own.
if ! command -v systemd-analyze >/dev/null 2>&1; then
    skip "systemd's reading of the unit not exercised: systemd-analyze is not installed"
else
    mkdir -p "$WORK/unit" "$WORK/unit-run"
    chmod 700 "$WORK/unit-run"
    sed "s|^ExecStart=.*|ExecStart=$(command -v true)|" "$UNIT" > "$WORK/unit/jayos-videod.service"
    OUT=$(cd "$WORK/unit" && XDG_RUNTIME_DIR="$WORK/unit-run" systemd-analyze verify --user ./jayos-videod.service 2>&1)
    check "systemd-analyze verify: no key it does not know, nor one out of its section" "" \
        "$(grep -F 'jayos-videod.service:' <<<"$OUT" || true)"
fi

# ── the crate is linked with mold ────────────────────────────────────────────
echo
echo ".cargo/config.toml and tools/check.sh: mold links the crate"
MOLD_CFG="$ROOT/.cargo/config.toml"
if [[ ! -f "$MOLD_CFG" ]]; then
    bad ".cargo/config.toml is gone, and nothing links the crate with mold"
elif python3 -c 'import tomllib' 2>/dev/null; then
    check "it holds one setting: mold, as the x86_64 linker's argument" \
        '{"target": {"x86_64-unknown-linux-gnu": {"rustflags": ["-C", "link-arg=-fuse-ld=mold"]}}}' \
        "$(python3 -I -c 'import json, sys, tomllib; print(json.dumps(tomllib.load(open(sys.argv[1], "rb")), sort_keys=True))' "$MOLD_CFG" 2>&1)"
else
    skip ".cargo/config.toml as TOML not exercised: no python3 with tomllib"
fi
check "and packaging/steps.sh appends the same flag" "1" \
    "$(grep -vE '^[[:space:]]*#' "$STEPS" | grep -cxF 'MOLD_FLAG="-C link-arg=-fuse-ld=mold"')"
# tools/check.sh's crate step, read rather than run, since running it is a
# cargo build: its builds and its tests each through the one array an empty
# RUSTFLAGS goes into, only where there is no ld.mold, with the counted skip;
# and the build without the default feature tested beside the one with it.
RUST_STEP=$(sed -n '/^rust_checks() {$/,/^}$/p' "$ROOT/tools/check.sh" | grep -vE '^[[:space:]]*#')
check "tools/check.sh builds and tests through it, falling back only with no ld.mold, said as a skip" "2|1|1|1" \
    "$(grep -cE '^[[:space:]]+env "\$\{link\[@\]\}" cargo (build|test) --locked \|\| return 1$' <<<"$RUST_STEP")|$(grep -cE '^[[:space:]]+if ! command -v ld\.mold >/dev/null 2>&1; then$' <<<"$RUST_STEP")|$(grep -cE '^[[:space:]]+link=\(RUSTFLAGS=\)$' <<<"$RUST_STEP")|$(grep -cF 'skip linking the crate with mold not exercised' <<<"$RUST_STEP")"
check "and tests the build without segmentation too" "1" \
    "$(grep -cE '^[[:space:]]+env "\$\{link\[@\]\}" CARGO_TARGET_DIR="\$ROOT/target/no-default" cargo test --locked --no-default-features \|\| return 1$' <<<"$RUST_STEP")"
# And the two verdicts after them, as jayos-moonlander's check.sh has them:
# clippy over every target with its warnings refused, through the same array,
# and rustfmt's check, each a counted skip where its tool is not installed.
check "tools/check.sh refuses clippy's warnings and checks rustfmt's format, each a counted skip without its tool" "1|1|1|1" \
    "$(grep -cE '^[[:space:]]+env "\$\{link\[@\]\}" cargo clippy --locked --all-targets -- -D warnings \|\| return 1$' <<<"$RUST_STEP")|$(grep -cE '^[[:space:]]+cargo fmt --check \|\| return 1$' <<<"$RUST_STEP")|$(grep -cF '  skip clippy not exercised: cargo clippy is not installed' <<<"$RUST_STEP")|$(grep -cF '  skip rustfmt not exercised: cargo fmt is not installed' <<<"$RUST_STEP")"

echo
SKIPPED=""
(( SKIP > 0 )) && SKIPPED=", $SKIP not exercised"
if (( FAIL )); then
    printf '  \033[31m%d passed, %d failed%s\033[0m\n' "$PASS" "$FAIL" "$SKIPPED"
    exit 1
fi
printf '  \033[32m%d passed%s\033[0m\n' "$PASS" "$SKIPPED"
exit 0
