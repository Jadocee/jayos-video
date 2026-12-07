//! `control::serve`, the daemon's socket, out of descriptors: what it says,
//! and that it serves again once it has them back.
//!
//! WHY THIS IS A PROGRAM OF ITS OWN, and not part of `tests/control.rs`. The
//! test of the server runs this program again as the server, with its
//! descriptor table filled -- a table filled in this process would starve
//! every test running beside it, and the client has to be another process
//! anyway, being one that still has descriptors to connect with. Starting a
//! process copies every descriptor this one holds into it until it runs the
//! program, and `tests/control.rs`'s tests drop a `daemon.lock` and take it
//! again at once: run beside them, a copy of the lock made at that moment
//! held the `flock` a moment longer, and the second take was refused in 8 of
//! 120 runs. Cargo runs one test program at a time, and nothing in this one
//! holds a lock for a new process to copy.
//!
//! WHAT WAS BROKEN. `serve_one` took its reader's duplicate of a connection
//! with an `expect`, so a process a descriptor short ended at the next
//! client, under the release profile's `panic = "abort"`, and the virtual
//! camera with it; and the accept loop went straight back to `accept` when
//! that failed, which spun a core for as long as no descriptor came free.

mod common;

use common::SocketDir;
use jayos_video::control::{Lapse, BACK_OFF, QUIET};
use std::fs;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

// ── a lapse, said once ───────────────────────────────────────────────────────

/// A connection the server could not accept at `at`, out of descriptors.
fn fail(lapse: &mut Lapse, at: Instant) -> Option<String> {
    lapse.failed("accept a connection", &std::io::Error::from_raw_os_error(libc::EMFILE), at)
}

#[test]
fn a_lapse_is_said_once_with_its_cause_and_its_end_once_with_its_count() {
    let mut lapse = Lapse::default();
    let start = Instant::now();
    let first = fail(&mut lapse, start).expect("the first failure of a lapse is said");
    assert!(first.starts_with("could not accept a connection: "), "{first}");
    assert!(first.contains("Too many open files"), "the cause is not in what was said: {first}");
    // Whatever failed after the first: the duplicate's failure is the same
    // lapse as the accept's.
    let duplicate = std::io::Error::from_raw_os_error(libc::EMFILE);
    for i in 1..50u32 {
        let again =
            lapse.failed("duplicate a connection to read it", &duplicate, start + BACK_OFF * i);
        assert_eq!(again, None, "failure {i} of a lapse already said was said again");
    }
    let end = start + Duration::from_secs(5);
    assert_eq!(lapse.served(end).as_deref(), Some("serving again, after 50 failed tries"));
    assert_eq!(lapse.served(end), None, "a connection served with no lapse behind it was said");

    // The next lapse, a quiet later, is said afresh, and owes nothing to this
    // one: its failures were all said.
    let next = fail(&mut lapse, end + QUIET).expect("a lapse a quiet after the last line is said");
    assert!(!next.contains("unsaid"), "failures already said were carried as unsaid: {next}");
    assert_eq!(lapse.served(end + QUIET).as_deref(), Some("serving again, after 1 failed try"));
}

#[test]
fn a_lapse_soon_after_the_last_line_is_said_once_the_quiet_has_passed() {
    let second = Duration::from_secs(1);
    let mut lapse = Lapse::default();
    let start = Instant::now();
    assert!(fail(&mut lapse, start).is_some());
    assert!(lapse.served(start + second).is_some());

    // Two short lapses inside the quiet: neither said, and neither lost.
    assert_eq!(fail(&mut lapse, start + 10 * second), None);
    assert_eq!(lapse.served(start + 11 * second), None, "the end of a lapse never said was said");
    assert_eq!(fail(&mut lapse, start + 20 * second), None);
    assert_eq!(fail(&mut lapse, start + 21 * second), None);
    assert_eq!(lapse.served(start + 22 * second), None);

    // A third that outlasts the quiet: said at its first failure past it,
    // with the four before counted -- three from the two lapses before it,
    // one its own.
    assert_eq!(fail(&mut lapse, start + 30 * second), None);
    let late =
        fail(&mut lapse, start + second + QUIET).expect("a lapse that outlasts the quiet is said");
    assert!(late.contains(", after 4 failures that went unsaid;"), "{late}");
    let end = lapse.served(start + 2 * second + QUIET);
    assert_eq!(end.as_deref(), Some("serving again, after 2 failed tries"));
}

#[test]
fn a_shortage_that_comes_and_goes_says_at_most_two_lines_in_a_quiet() {
    // An hour of every other connection failing, ten a second: the shape of a
    // process at the edge of its limit, with something else of its own taking
    // a descriptor and giving it back. A line per lapse would be 18,000.
    let mut lapse = Lapse::default();
    let start = Instant::now();
    let turns = 36_000u32;
    let mut said = Vec::new();
    for i in 0..turns {
        let now = start + BACK_OFF * i;
        let line = if i % 2 == 0 { fail(&mut lapse, now) } else { lapse.served(now) };
        if let Some(line) = line {
            said.push((now, line));
        }
    }
    let quiets = (BACK_OFF * turns).as_secs() / QUIET.as_secs();
    let first = &said[..said.len().min(4)];
    assert!(
        said.len() as u64 <= 2 * (quiets + 1),
        "{} lines in an hour, from {first:?}",
        said.len()
    );
    let starts: Vec<Instant> =
        said.iter().filter(|(_, line)| line.starts_with("could not")).map(|(at, _)| *at).collect();
    for pair in starts.windows(2) {
        assert!(pair[1] - pair[0] >= QUIET, "two lapses said within a quiet of each other");
    }
    // And not quiet for good: the shortage is still said, a quiet at a time.
    let least = quiets - 1;
    assert!(starts.len() as u64 >= least, "only {} lapses said in an hour of them", starts.len());
}

// ── the server, out of descriptors ───────────────────────────────────────────

/// The variable that makes this program, run again, the server for
/// `serving_survives_running_out_of_descriptors`: the directory it binds in.
const SERVER: &str = "JAYOS_VIDEO_TEST_SERVER_RUN";

/// What the server's own lines on stdout begin with, among the harness's.
const MARK: &str = "jayos-video-test-server: ";

/// How long a client of the server waits for it before the test calls it lost.
const PATIENCE: Duration = Duration::from_secs(5);

#[test]
fn serving_survives_running_out_of_descriptors() {
    if let Some(run) = std::env::var_os(SERVER) {
        return be_the_server(Path::new(&run));
    }
    let scratch = SocketDir::new("descriptors");
    let run = scratch.path().join("run");
    let mut server = Server::start(&run, "serving_survives_running_out_of_descriptors");

    // Every descriptor taken, and then the server started, so that its first
    // `accept` is one with nothing to hold what it would return.
    let full = server.ask("fill");
    assert!(full.starts_with("full "), "{full}");
    // The daemon's own start with no descriptor for its thread's handle on
    // the listener: an error saying so, where an `expect` ended the daemon.
    let shared = server.ask("share");
    assert!(
        shared.starts_with(
            "refused: the control socket could not be handed to its thread: Too many open files"
        ),
        "{shared}"
    );
    assert_eq!(server.ask("serve"), "serving");
    std::thread::sleep(Duration::from_secs(1));
    let cpu: u64 = server.ask("cpu").strip_prefix("cpu ").and_then(|n| n.parse().ok()).expect("µs");
    assert!(
        cpu < 250_000,
        "a second's shortage, with no client waiting, cost the server {cpu} µs of CPU: a loop that \
         goes straight back to accept"
    );
    let said = server.said();
    assert_eq!(
        said.iter().filter(|line| line.contains("control socket: could not")).count(),
        1,
        "with no client waiting, the shortage was not said once and once only: {said:?}"
    );

    // A client waits through it, and then one descriptor comes free: the
    // server takes the connection into it and has none left for the reader's
    // duplicate, which was the `expect`.
    let socket = run.join("daemon.sock");
    let mut waiting = UnixStream::connect(&socket).expect("a connection waits in the queue");
    waiting.set_read_timeout(Some(PATIENCE)).expect("a read timeout");
    writeln!(waiting, "status").expect("the line is queued");
    assert_eq!(server.ask("free one"), "freed one");
    let mut got = String::new();
    match waiting.read_to_string(&mut got) {
        Ok(_) => assert_eq!(
            got, "",
            "the connection that waited was answered with no descriptor to spare"
        ),
        // Closed with its line unread, which is how Linux tells the client.
        Err(e) if e.kind() == ErrorKind::ConnectionReset => {}
        Err(e) => panic!(
            "the connection that waited was not taken once a descriptor came free: {e}; the server \
             said:\n{}",
            server.said().join("\n")
        ),
    }

    // Every descriptor back: the server answers again, and says so once.
    assert_eq!(server.ask("free all"), "freed all");
    let mut client = UnixStream::connect(&socket).expect("it connects");
    client.set_read_timeout(Some(PATIENCE)).expect("a read timeout");
    writeln!(client, "status").expect("the line is sent");
    let mut reply = String::new();
    if let Err(e) = BufReader::new(&client).read_line(&mut reply) {
        panic!(
            "the server stopped serving once it ran out of descriptors: {e}; it said:\n{}",
            server.said().join("\n")
        );
    }
    assert_eq!(reply, "pong status\n");
    // The lapse's end is said after the reply is written, so it is waited for
    // before the server is ended, which could otherwise cut it off.
    server.until_said("control socket: serving again");

    let said = server.finish();
    let ours: Vec<&String> = said.iter().filter(|line| line.contains("control socket: ")).collect();
    assert_eq!(ours.len(), 2, "the lapse and its end, and nothing else: {said:?}");
    assert!(
        ours[0].starts_with(
            "jayos-videod: control socket: could not accept a connection: Too many open files"
        ),
        "the first failure, with its cause: {}",
        ours[0]
    );
    let tries: u64 = ours[1]
        .strip_prefix("jayos-videod: control socket: serving again, after ")
        .and_then(|rest| rest.strip_suffix(" failed tries"))
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("the end of the lapse, with its count: {}", ours[1]));
    // A second of tries at one a tenth of a second, and the one that could not
    // duplicate: several failures, said once.
    assert!(tries >= 4, "only {tries} failures counted in a second and more of them");
}

#[test]
fn a_server_started_in_the_background_answers() {
    // The case the two below are measured against: a function that always
    // failed would pass both of them.
    let scratch = SocketDir::new("background");
    let socket = scratch.path().join("daemon.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket).expect("a listener");
    jayos_video::control::serve_in_background(&listener, |line| format!("pong {line}"))
        .expect("the server starts");
    let mut client = UnixStream::connect(&socket).expect("it connects");
    client.set_read_timeout(Some(PATIENCE)).expect("a read timeout");
    writeln!(client, "status").expect("the line is sent");
    let mut reply = String::new();
    BufReader::new(&client).read_line(&mut reply).expect("an answer");
    assert_eq!(reply, "pong status\n");
}

/// The variable that makes this program, run again, the child of
/// `a_thread_the_system_will_not_start_is_an_error_not_a_panic`: the
/// directory it binds in.
const NO_THREAD: &str = "JAYOS_VIDEO_TEST_NO_THREAD_RUN";

#[test]
fn a_thread_the_system_will_not_start_is_an_error_not_a_panic() {
    if let Some(run) = std::env::var_os(NO_THREAD) {
        return start_with_no_room_for_a_thread(Path::new(&run));
    }
    let test = "a_thread_the_system_will_not_start_is_an_error_not_a_panic";
    let scratch = SocketDir::new("no-thread");
    let out = Command::new(std::env::current_exe().expect("this test's own program"))
        .args(["--exact", test, "--nocapture", "--test-threads=1", "--quiet"])
        .env(NO_THREAD, scratch.path().join("run"))
        // A thread's stack is two MiB unless this says less, and the child's
        // ceiling leaves room for less.
        .env_remove("RUST_MIN_STACK")
        .output()
        .expect("the child runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let told: Vec<&str> =
        stdout.lines().filter_map(|line| line.split_once(MARK).map(|(_, what)| what)).collect();
    assert!(
        out.status.success(),
        "a thread the system refused ended the process: {:?}\n{}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(told.len(), 1, "{stdout}");
    assert!(
        told[0].starts_with("refused: the control socket's thread could not be started: "),
        "{}",
        told[0]
    );
}

/// The child's half: bind, then lower the ceiling on its address space to
/// what it has mapped and half a MiB more -- room for what starting a thread
/// allocates, and none for the thread's own stack -- and start the server.
fn start_with_no_room_for_a_thread(run: &Path) {
    let bound = jayos_video::control::Bound::take_in(run).expect("the child binds");
    let status = fs::read_to_string("/proc/self/status").expect("its status");
    let mapped_kib: u64 = status
        .lines()
        .find_map(|line| line.strip_prefix("VmSize:"))
        .and_then(|rest| rest.trim().strip_suffix("kB"))
        .and_then(|kib| kib.trim().parse().ok())
        .expect("its VmSize");
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a live struct for getrlimit to fill.
    let got = unsafe { libc::getrlimit(libc::RLIMIT_AS, &mut limit) };
    assert_eq!(got, 0, "getrlimit: {}", std::io::Error::last_os_error());
    limit.rlim_cur = ((mapped_kib + 512) * 1024).min(limit.rlim_max);
    // SAFETY: as above. Lowering the soft limit asks for no privilege.
    let set = unsafe { libc::setrlimit(libc::RLIMIT_AS, &limit) };
    assert_eq!(set, 0, "setrlimit: {}", std::io::Error::last_os_error());
    let started =
        jayos_video::control::serve_in_background(&bound.listener, |line| format!("pong {line}"));
    tell(&match started {
        Ok(()) => "started".to_owned(),
        Err(why) => format!("refused: {why}"),
    });
}

/// The server's half: this program run again with `SERVER` set, holding the
/// socket and doing as the test says on stdin, a line at a time, until stdin
/// ends.
fn be_the_server(run: &Path) {
    // A low ceiling, so that filling the table is a few dozen opens rather than
    // a million on a machine whose limit is that.
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `limit` is a live struct for getrlimit to fill.
    let got = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) };
    assert_eq!(got, 0, "getrlimit: {}", std::io::Error::last_os_error());
    limit.rlim_cur = limit.rlim_cur.min(64);
    // SAFETY: as above. Lowering the soft limit asks for no privilege.
    let set = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &limit) };
    assert_eq!(set, 0, "setrlimit: {}", std::io::Error::last_os_error());

    let bound = jayos_video::control::Bound::take_in(run).expect("the server binds");
    // The daemon's own arrangement: a handle on the listener for the thread
    // that serves, taken while there is a descriptor for it.
    let mut listener = Some(bound.listener.try_clone().expect("a handle for the serving thread"));
    let mut held: Vec<fs::File> = Vec::new();
    let mut cpu_at_start = 0;
    tell("ready");
    for command in std::io::stdin().lines() {
        let command = command.expect("a line from the test");
        match command.as_str() {
            "fill" => {
                loop {
                    match fs::File::open("/dev/null") {
                        Ok(file) => held.push(file),
                        Err(e) if e.raw_os_error() == Some(libc::EMFILE) => break,
                        Err(e) => panic!("filling the descriptor table: {e}"),
                    }
                }
                tell(&format!("full {}", held.len()));
            }
            "share" => {
                let started = jayos_video::control::serve_in_background(&bound.listener, |line| {
                    format!("pong {line}")
                });
                tell(&match started {
                    Ok(()) => "started".to_owned(),
                    Err(why) => format!("refused: {why}"),
                });
            }
            "serve" => {
                let listener = listener.take().expect("the server is started once");
                cpu_at_start = cpu_micros();
                std::thread::spawn(move || {
                    jayos_video::control::serve(&listener, |line| format!("pong {line}"));
                });
                tell("serving");
            }
            "cpu" => tell(&format!("cpu {}", cpu_micros() - cpu_at_start)),
            "free one" => {
                held.pop();
                tell("freed one");
            }
            "free all" => {
                held.clear();
                tell("freed all");
            }
            other => panic!("the test asked the server for {other:?}"),
        }
    }
}

/// A line to the test, on stdout, which was open before the table was filled.
fn tell(what: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{MARK}{what}");
    let _ = out.flush();
}

/// The CPU time this process has spent, user and system, in microseconds.
fn cpu_micros() -> u64 {
    // SAFETY: all zeroes is a valid rusage, for getrusage to fill.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a live, writable struct for the call.
    let got = unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) };
    assert_eq!(got, 0, "getrusage: {}", std::io::Error::last_os_error());
    let micros = |t: libc::timeval| t.tv_sec as u64 * 1_000_000 + t.tv_usec as u64;
    micros(usage.ru_utime) + micros(usage.ru_stime)
}

/// The test's half: the server's process, what it tells the test, and what it
/// says on stderr, each line read on a thread of its own so that a server
/// that stops answering fails the test rather than hanging it.
struct Server {
    child: Child,
    stdin: Option<ChildStdin>,
    told: Receiver<String>,
    stderr: Receiver<String>,
    stderr_reader: Option<JoinHandle<()>>,
    said: Vec<String>,
}

impl Server {
    /// This program run again, as the server, by the name of the test that
    /// runs it.
    fn start(run: &Path, test: &str) -> Server {
        let mut child = Command::new(std::env::current_exe().expect("this test's own program"))
            .args(["--exact", test, "--nocapture", "--test-threads=1", "--quiet"])
            .env(SERVER, run)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the server's process starts");
        let stdout = child.stdout.take().expect("its stdout");
        let stderr = child.stderr.take().expect("its stderr");
        let (to_test, told) = mpsc::channel();
        std::thread::spawn(move || {
            // Found anywhere in a line, since the harness may have begun one.
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some((_, what)) = line.split_once(MARK) {
                    if to_test.send(what.to_owned()).is_err() {
                        return;
                    }
                }
            }
        });
        let (to_test, said) = mpsc::channel();
        let stderr_reader = std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                let _ = to_test.send(line);
            }
        });
        let mut server = Server {
            stdin: child.stdin.take(),
            child,
            told,
            stderr: said,
            stderr_reader: Some(stderr_reader),
            said: Vec::new(),
        };
        let ready = server.answer("starting");
        assert_eq!(ready, "ready");
        server
    }

    /// Have the server do something, and wait for it to say it has.
    fn ask(&mut self, command: &str) -> String {
        let stdin = self.stdin.as_mut().expect("the server is still being asked");
        if let Err(e) = writeln!(stdin, "{command}").and_then(|()| stdin.flush()) {
            panic!("asking the server to {command}: {e}; it said:\n{}", self.said().join("\n"));
        }
        self.answer(command)
    }

    fn answer(&mut self, to: &str) -> String {
        match self.told.recv_timeout(Duration::from_secs(30)) {
            Ok(answer) => answer,
            Err(e) => panic!(
                "no answer from the server to {to}: {e}; it said:\n{}",
                self.said().join("\n")
            ),
        }
    }

    /// Wait, as long as a client would, for a line on stderr holding `text`.
    fn until_said(&mut self, text: &str) {
        let deadline = Instant::now() + PATIENCE;
        while !self.said.iter().any(|line| line.contains(text)) {
            match self.stderr.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(line) => self.said.push(line),
                Err(e) => panic!(
                    "the server never said {text:?}: {e}; it said:\n{}",
                    self.said.join("\n")
                ),
            }
        }
    }

    /// Every line the server has written to stderr so far.
    fn said(&mut self) -> Vec<String> {
        while let Ok(line) = self.stderr.try_recv() {
            self.said.push(line);
        }
        self.said.clone()
    }

    /// End the server -- its loop ends with its stdin -- and everything it
    /// wrote to stderr.
    fn finish(mut self) -> Vec<String> {
        drop(self.stdin.take());
        let status = self.child.wait().expect("the server's process ends");
        if let Some(reader) = self.stderr_reader.take() {
            let _ = reader.join();
        }
        let said = self.said();
        assert!(
            status.success(),
            "the server's process failed ({status}); it said:\n{}",
            said.join("\n")
        );
        said
    }
}

impl Drop for Server {
    /// A test that failed part-way leaves no server behind it.
    fn drop(&mut self) {
        drop(self.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
