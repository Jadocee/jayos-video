//! `journal`, the daemon's one way of saying a line on stderr, against
//! writers and descriptors that refuse it.
//!
//! `eprintln!` panics when stderr refuses a write, and the release profile's
//! `panic = "abort"` makes that the daemon's end. The helper is held here to
//! the two things it is for: a refusal is no panic, and a line is one write.
//! The stderr cases run this program again as a child whose stderr is a pipe
//! the test has already closed the reading end of, since the test's own
//! stderr is the harness's; `eprintln!` is run there too, as the case that
//! shows the pipe really is one a print panics over.

// The directory the pinning case writes its model in, removed whether the
// case passes or fails; only that case, which needs segmentation, uses it.
#[cfg(feature = "segmentation")]
mod common;

#[cfg(feature = "segmentation")]
use common::SocketDir;
use jayos_video::journal::{say, say_to};
use std::fs;
use std::io::{self, BufRead, BufReader, ErrorKind, Read, Write};
use std::process::{Command, ExitStatus, Stdio};

/// A writer that keeps each write it is given apart.
#[derive(Default)]
struct Writes(Vec<Vec<u8>>);

impl Write for Writes {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.push(buf.to_vec());
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A writer that refuses every write, as a stderr whose reader has gone does.
struct Refuses;

impl Write for Refuses {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::from(ErrorKind::BrokenPipe))
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::from(ErrorKind::BrokenPipe))
    }
}

#[test]
fn a_line_is_one_write_newline_and_all() {
    let mut out = Writes::default();
    let dims = 1;
    say_to(&mut out, format_args!("jayos-videod: pinned {dims} symbolic dimension(s)"));
    // A writeln! would have made this four: the text either side of the
    // number, the number, and the newline.
    assert_eq!(out.0, vec![b"jayos-videod: pinned 1 symbolic dimension(s)\n".to_vec()]);
}

#[test]
fn a_writer_that_refuses_every_write_is_no_panic() {
    say_to(&mut Refuses, format_args!("a line nobody takes"));
}

#[test]
fn a_descriptor_that_refuses_every_write_is_no_panic() {
    // /dev/full answers every write with ENOSPC.
    let mut full = fs::OpenOptions::new().write(true).open("/dev/full").expect("/dev/full");
    assert!(
        writeln!(full, "x").is_err(),
        "/dev/full took a write, so this is not the case it means"
    );
    say_to(&mut full, format_args!("a line /dev/full refuses"));

    // A pipe whose reader has gone answers EPIPE, since this program's
    // runtime ignores SIGPIPE: the stderr of a daemon whose journal stream
    // or terminal pipeline has closed.
    let (reader, mut writer) = io::pipe().expect("a pipe");
    drop(reader);
    let refused = writeln!(writer, "x").map_err(|e| e.kind());
    assert_eq!(refused, Err(ErrorKind::BrokenPipe), "the pipe took a write with nobody reading");
    say_to(&mut writer, format_args!("a line nobody will read"));
}

// ── the real stderr, refusing ────────────────────────────────────────────────

/// The variable that makes this program, run again, a child of the test that
/// names it: what the child is to do once its stderr has been closed.
const CHILD: &str = "JAYOS_VIDEO_TEST_JOURNAL";

/// What the child's own lines on stdout begin with, among the harness's.
const MARK: &str = "jayos-video-test-journal: ";

/// What a child of `test` did, doing `what`: its status, the lines it told the
/// test on stdout, and its stderr where that was kept rather than closed.
struct Child {
    status: ExitStatus,
    told: Vec<String>,
    stderr: String,
}

/// Run this program again as a child of `test`, doing `what` once the test
/// says so -- after closing the reading end of the child's stderr where
/// `refused`, so that every write the child makes there is refused.
fn child(test: &str, what: &str, refused: bool) -> Child {
    let mut child = Command::new(std::env::current_exe().expect("this test's own program"))
        .args(["--exact", test, "--nocapture", "--test-threads=1", "--quiet"])
        .env(CHILD, what)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the child starts");
    let stderr = child.stderr.take().expect("its stderr");
    let kept = if refused {
        drop(stderr);
        None
    } else {
        Some(std::thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut text);
            text
        }))
    };
    // Told to go only now, so that nothing it is to do comes before the close.
    let mut stdin = child.stdin.take().expect("its stdin");
    writeln!(stdin, "go").expect("the child is told to go");
    drop(stdin);
    let mut out = String::new();
    child.stdout.take().expect("its stdout").read_to_string(&mut out).expect("its stdout");
    let status = child.wait().expect("the child ends");
    Child {
        status,
        told: out
            .lines()
            .filter_map(|line| line.split_once(MARK).map(|(_, what)| what.to_owned()))
            .collect(),
        stderr: kept.map(|reader| reader.join().unwrap_or_default()).unwrap_or_default(),
    }
}

/// The child's half: wait for the test to say go, do `what`, and tell the
/// test it got past it, on stdout, which is still open.
fn be_the_child(what: &str) {
    let mut go = String::new();
    io::stdin().lock().read_line(&mut go).expect("the test says go");
    let done = match what.split_once(':') {
        None if what == "say" => {
            say(format_args!("a line to a stderr that refuses it"));
            "said".to_owned()
        }
        None if what == "eprintln" => {
            eprintln!("a line to a stderr that refuses it");
            "printed".to_owned()
        }
        Some(("pin", model)) => pin(model),
        _ => panic!("the test asked its child for {what:?}"),
    };
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{MARK}{done}");
    let _ = out.flush();
}

#[test]
fn saying_survives_a_stderr_that_refuses_it_where_a_print_does_not() {
    if let Ok(what) = std::env::var(CHILD) {
        return be_the_child(&what);
    }
    let test = "saying_survives_a_stderr_that_refuses_it_where_a_print_does_not";
    // The case that shows the pipe is one a print panics over: without it,
    // the case after would pass over a stderr that took every write.
    let printed = child(test, "eprintln", true);
    assert!(
        !printed.status.success() && printed.told.is_empty(),
        "eprintln! to a stderr with no reader went past: {:?}, {:?}",
        printed.status,
        printed.told
    );
    let said = child(test, "say", true);
    assert!(
        said.status.success(),
        "say ended its process over a refused stderr: {:?}",
        said.status
    );
    assert_eq!(said.told, vec!["said"]);
    // And with stderr kept, the line is there, whole: a say that said
    // nothing would pass the case above.
    let kept = child(test, "say", false);
    assert!(kept.status.success(), "{:?}", kept.status);
    assert_eq!(kept.stderr, "a line to a stderr that refuses it\n");
}

// ── the segmentation model's pinning, said on a refusing stderr ─────────────

/// A model as protobuf, with the one thing `onnx::pin_batch` pins: a graph
/// input whose dimension is the symbol `batch`. ONNX's field numbers, as
/// `onnx.rs` names them: ModelProto.graph 7, GraphProto.input 11,
/// ValueInfoProto.type 2, TypeProto.tensor_type 1, its shape 2,
/// TensorShapeProto.dim 1 and Dimension.dim_param 2.
#[cfg(feature = "segmentation")]
fn model_with_a_symbolic_batch() -> Vec<u8> {
    fn field(number: u8, body: &[u8]) -> Vec<u8> {
        assert!(body.len() < 0x80, "one byte of length is all this writes");
        let mut out = vec![(number << 3) | 2, body.len() as u8];
        out.extend_from_slice(body);
        out
    }
    let dim = field(2, b"batch");
    let shape = field(1, &dim);
    let tensor = field(2, &shape);
    let ty = field(1, &tensor);
    let input = field(2, &ty);
    let graph = field(11, &input);
    field(7, &graph)
}

/// Load the model at `path`, which pins its batch and says so on the way,
/// and tell what came of the load. Whether tract can run what is left is not
/// the question; reaching the end is.
#[cfg(feature = "segmentation")]
fn pin(path: &str) -> String {
    match jayos_video::segment::Segmenter::load(std::path::Path::new(path)) {
        Ok(_) => "loaded".to_owned(),
        Err(_) => "refused".to_owned(),
    }
}

#[cfg(not(feature = "segmentation"))]
fn pin(_: &str) -> String {
    unreachable!("the pinning case is compiled only with segmentation")
}

#[cfg(feature = "segmentation")]
#[test]
fn pinning_a_model_survives_a_stderr_that_refuses_the_line() {
    if let Ok(what) = std::env::var(CHILD) {
        return be_the_child(&what);
    }
    let test = "pinning_a_model_survives_a_stderr_that_refuses_the_line";
    let scratch = SocketDir::new("journal");
    let model = scratch.path().join("pin-me.onnx");
    fs::write(&model, model_with_a_symbolic_batch()).expect("the model");
    let what = format!("pin:{}", model.display());

    // With stderr kept, the line is there: the model reaches log_pinned.
    let kept = child(test, &what, false);
    assert!(kept.status.success(), "{:?}: {}", kept.status, kept.stderr);
    assert!(
        kept.stderr.contains(
            "jayos-videod: pinned 1 symbolic dimension(s) and dropped 0 value_info entries"
        ),
        "the model did not reach the line it is here for: {}",
        kept.stderr
    );
    // And with it refused, the load still ends as it would have.
    let refused = child(test, &what, true);
    assert!(refused.status.success(), "the pinning line ended its process: {:?}", refused.status);
    assert_eq!(refused.told, kept.told);
}
