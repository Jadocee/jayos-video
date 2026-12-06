//! A line the daemon says on stderr: the journal, when systemd runs it, and a
//! terminal when a person does.
//!
//! ONE WRITE A LINE, AND NO PANIC WHATEVER STDERR ANSWERS. `eprintln!` panics
//! when stderr refuses a write -- a pipe whose reader has gone, say, which is
//! EPIPE once Rust's runtime has ignored SIGPIPE -- and under the release
//! profile's `panic = "abort"` a panic on any thread is the daemon's end, and
//! the virtual camera's with it. A refusal is ignored: a line is the last
//! word, with nowhere left to report that it could not be said. And stderr is
//! unbuffered, so `writeln!` writes each piece of its format apart -- three
//! writes a line, under strace -- and a process that ends between two of them
//! leaves half a line behind. So the line is made whole first, newline and
//! all, and written once.
//!
//! Every line said from a thread the daemon keeps running goes through here:
//! the control socket's lapses (`control::serve`) and the segmentation model's
//! pinning (`segment.rs`). What the daemon prints as it starts and as it ends
//! is `support::emit`'s and `support::store`'s, JayOS's copies, where a
//! refusal can only change how a process that is not serving ends.

use std::fmt;
use std::io::{self, Write};

/// Say `line` on stderr.
pub fn say(line: fmt::Arguments<'_>) {
    say_to(&mut io::stderr().lock(), line);
}

/// Say `line` to `out`, as [`say`] says it to stderr.
///
/// The writer is a parameter so that `tests/journal.rs` can hand it one that
/// refuses every write, and one that counts the writes a line takes.
pub fn say_to(out: &mut impl Write, line: fmt::Arguments<'_>) {
    let text = format!("{line}\n");
    let _ = out.write_all(text.as_bytes());
}
