//! Paths, settings, output and the command line, for the two binaries.
//!
//! WHY A COPY AND NOT A DEPENDENCY
//!
//! These five files are JayOS's `rust/crates/jayos-core/src/{cli,emit,infrared,
//! paths,store}.rs` at JayOS commit b8372884, copied whole with their tests,
//! when the camera effects moved out of that tree into this repository. A git
//! dependency on JayOS's workspace would make this repository's build depend
//! on the one it moved out of -- the coupling the move exists to remove -- and
//! jayos-bluetooth, jayos-moonlander, jayos-sony-xm5 and jayos-audio made the
//! same choice for the same reason.
//!
//! `paths` matters most: the daemon's `effects.json` and `status.json`, its
//! socket and lock, the two models' fallback place and the shell's
//! `settings.json`, whose `cameraDevice` key the daemon reads, all have to be
//! where JayOS's Paths.qml and paths.sh put them, so the copy keeps JayOS's
//! resolution order exactly rather than a simplified one that would agree on
//! most machines. `infrared` is the test that keeps an infrared sensor out of
//! the camera the daemon reads, and JayOS's `jayos-camera` and face unlock
//! read the same file there, so the two answer one way.
//!
//! The edits are two module paths -- `crate::emit` in `cli`, and a doc link in
//! `emit` -- since the modules sit under `support` here, and one of this
//! copy's own, which jayos-moonlander's copy carries too: `store::write_atomic`
//! makes its temporary new, at 0600, where JayOS's creates it through any link
//! at its name (`create_temporary` says why).
//!
//! `infrared` was carried again from JayOS commit ab4ecbd1, JayOS's side of the
//! move, whose header now says that this copy exists; the other four are
//! unchanged in JayOS since b8372884.
//!
//! A fix to one copy is a fix to one copy: a change to any of these files in
//! JayOS is carried here by hand, diffed from the commit it was last carried
//! from.

pub mod cli;
pub mod emit;
pub mod infrared;
pub mod paths;
pub mod store;
