# Releases

A jayos-video release is a signed tag, `vMAJOR.MINOR.PATCH`, on `main`, whose
`VERSION` file says `MAJOR.MINOR.PATCH` -- and `Cargo.toml`'s version and the
checkout recipe's `pkgver` say the same, which `tests/shell/test-packaging.sh`
holds. JayOS builds a release and nothing else: its recipe,
`pkgbuilds/jayos-video/PKGBUILD` there, pins one by tag and by commit, and its
suites hold its Camera page, its idle service, its `webcam.sh` and its doctor
to the same release's `contract/` and install file, which it vendors. A recipe
that built whatever `main` held at the moment of the build would let two
machines a day apart hold two packages under one version, and JayOS's copy of
the contract name a commit `main` had moved past. The scripts here are
jayos-moonlander's with the name changed, so one key and one habit sign every
jayos-* release.

## Making one

On `main`, up to date with origin, with `VERSION`, `Cargo.toml` and
`packaging/arch/PKGBUILD` raised to the version to release and that commit
pushed:

    tools/release.sh            # a dry run: the version, and every refusal
    tools/release.sh --apply    # the signed tag, checked and pushed

It refuses a branch other than `main`, a `main` that is not `origin/main`,
changes to tracked files, a `VERSION` that is not `MAJOR.MINOR.PATCH` or not
newer than the newest release, a commit already released, a commit whose
`tools/check.sh` does not pass -- run in a worktree of the commit itself,
since this repository has no CI and that check is the gate a release stands
on -- signing that is not SSH, no signing key, and a
`.github/allowed_signers` on `origin/main` with no key in it. The releases it
counts are origin's tags, not the clone's: a tag made in a clone and never
pushed is no release. After the tag is made it is verified against
`origin/main`'s `.github/allowed_signers`, as the workflow will verify it, and
a tag that fails is deleted before anything is pushed.

The check builds the inference engine, so a release takes the seven minutes
`docs/VIDEO.md`, *What segmentation costs a build*, measures, and more on a
slower machine.

`.github/workflows/release.yml` runs on the pushed tag. It holds no key and
makes no tag: `tools/publish-release.sh verify` asks again that the tag is
annotated, signed by a key `origin/main`'s `.github/allowed_signers` lists --
`main`'s, never the tag's own tree's, so a tag cannot bring the key that
signs it -- on `main`, and that `VERSION` at the tag is its version;
`tools/check.sh` runs at the tag; `notes` writes the release's notes, the
commits since the release before it, counting only tags that verify as
releases; and `publish` makes the GitHub release with them.

It does that in two jobs, since 2026-12-06. The first verifies the tag and
runs the check under a token that can only read: the check runs cargo's build
scripts and every dependency's code, tract among them, and a hosted runner's
passwordless sudo reaches the job's token in the runner's memory whether or
not a step was handed it. The second, the only job whose token can write,
starts once the first has passed, checks the tag out afresh, verifies it
again, writes the notes and publishes, running nothing but this repository's
scripts and `gh`. `tests/shell/test-release.sh` holds each job to its
permission.

Ubuntu's runner has no mold, the linker the recipe builds with, so the
workflow installs it from Ubuntu's archive before the check. Without it the
check links with Rust's own linker and lists that link as not exercised.

The check holds every shell script to ShellCheck with
`--extended-analysis=false`, an option ShellCheck took from 0.10.0, since
2027-01-01. Ubuntu 24.04's archive carries 0.9.0, which refuses it, so the
workflow installs 0.12.0 from the project's own release before the check,
refused unless its tarball has the sha256 pinned beside the step. The machine
a release is made on needs ShellCheck 0.10 or later as well: without it the
check ends with that step not exercised, exit 2, and `tools/release.sh`
refuses the release.

Then, in JayOS, `tools/package-release.sh jayos-video <version> --apply` pins
the release: it fetches the tag, verifies it against JayOS's own
`.github/allowed_signers`, writes its version and commit into the recipe, and
vendors its `contract/` and `packaging/arch/jayos-video.install` into
`tools/fixtures/jayos-video-contract/` there, with their sums. That is a
change to JayOS, made and committed there, and its suites say whether the
release still fits.

## The key

`.github/allowed_signers` holds the public half of the release key that
JayOS's, jayos-audio's, jayos-bluetooth's and jayos-moonlander's files hold,
one line in ssh-keygen's ALLOWED SIGNERS format with `namespaces="git"`. The
clone that signs needs `git config gpg.format ssh` and `git config
user.signingkey <the public key's file>`.

For each release: raise `VERSION` (and `Cargo.toml` and the checkout recipe's
`pkgver` with it), merge to `main`, then `tools/release.sh`, then
`tools/release.sh --apply`, then JayOS's
`tools/package-release.sh jayos-video <version> --apply`.

The first is 1.0.0, the code as it left JayOS, tagged on 2026-12-04 and
pinned by JayOS's recipe by tag and commit. Its workflow run, then one job,
failed in `tests/shell/test-packaging.sh` on the ubuntu-26.04 runner, whose
`env` links libselinux and libsystemd and was refused as a stand-in for a
binary that links libc alone, so it has no release page; the suite builds its
stand-ins itself now. JayOS builds from the signed tag and not from the page.

## What has run, and what has only been read

Run, last on 2026-12-06, in a container that is not Arch (Ubuntu 24.04, Rust
1.100.1, OpenSSH installed for the release suite): `tests/shell/test-release.sh`,
59 assertions, against scratch repositories, a bare origin and two keys
`ssh-keygen` made for the run -- every refusal above, a release made, signed,
verified and pushed, a stranger's key refused with the tag deleted unpushed,
`verify` over a lightweight tag, an unsigned one, a stranger's, one off
`main` and one whose `VERSION` says otherwise, the notes counted from the
release before, `publish`'s call of `gh release create` against a stand-in,
and the workflow's two jobs, each held to its permission, with every action
pinned by commit.

On GitHub's runners the workflow, as one job, verified v1.0.0 and failed its
check, as above, so nothing was published. A workflow runs from the file at
its tag, and v1.0.0's is not run again: `1.0.1` follows it, with the two jobs
and the fixes made since. `1.0.2` opens a camera that has stopped sending
again, and waits for one that is not there when the daemon starts. Read, not
run: makepkg, which this container does not have, so neither recipe has run
under it; pacman installing what it makes; the workflow as two jobs; and
`gh release create` against GitHub.
