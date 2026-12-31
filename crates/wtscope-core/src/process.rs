//! Runs one program with a limit on its time and on its output.

use std::{
    env,
    io::{self, Read, Write},
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

/// What a program may use up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub(crate) time: Duration,
    /// Bytes on each of stdout and stderr.
    pub(crate) output: usize,
}

#[derive(Debug)]
pub(crate) struct Finished {
    /// `None` if a signal ended it.
    pub(crate) code: Option<i32>,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}

/// Why there is no [`Finished`]. The program is no longer running.
#[derive(Debug)]
pub(crate) enum Stopped {
    Io(io::Error),
    Time,
    Output,
}

impl From<io::Error> for Stopped {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stream {
    Out,
    Err,
}

/// The program of this name in `PATH`.
pub(crate) fn find(name: &str) -> Option<PathBuf> {
    let path = env::var_os("PATH").unwrap_or_default();
    let is_program = |file: &PathBuf| {
        let meta = file.metadata();
        meta.is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    env::split_paths(&path)
        // A relative entry would run a program that lies in somebody's repository.
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(name))
        .find(is_program)
}

/// Runs the program to its end, or stops it at the first limit that it hits.
///
/// Each stream has a thread of its own. If a grandchild keeps one open, that thread is left behind
/// instead of being waited for, so the time limit holds in any case.
pub(crate) fn run(
    command: &mut Command,
    input: Vec<u8>,
    limits: Limits,
) -> Result<Finished, Stopped> {
    let start = Instant::now();
    command
        .stdin(if input.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    let result = communicate(&mut child, input, limits, start);
    if result.is_err() {
        let _ = child.kill();
        // A killed process may need a moment in the kernel. Nobody has to wait for that.
        let _ = thread::Builder::new().spawn(move || child.wait());
    }
    result
}

fn communicate(
    child: &mut Child,
    input: Vec<u8>,
    limits: Limits,
    start: Instant,
) -> Result<Finished, Stopped> {
    let (sender, receiver) = mpsc::channel();
    if let Some(mut stdin) = child.stdin.take() {
        // A program that stops reading early says why on stderr.
        thread::Builder::new().spawn(move || stdin.write_all(&input))?;
    }
    if let Some(stdout) = child.stdout.take() {
        let sender = sender.clone();
        thread::Builder::new()
            .spawn(move || sender.send((Stream::Out, read(stdout, limits.output))))?;
    }
    if let Some(stderr) = child.stderr.take() {
        thread::Builder::new()
            .spawn(move || sender.send((Stream::Err, read(stderr, limits.output))))?;
    }
    let left = || limits.time.saturating_sub(start.elapsed());
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    loop {
        match receiver.recv_timeout(left()) {
            Ok((_, Ok(None))) => return Err(Stopped::Output),
            Ok((_, Err(error))) => return Err(error.into()),
            Ok((Stream::Out, Ok(Some(bytes)))) => stdout = bytes,
            Ok((Stream::Err, Ok(Some(bytes)))) => stderr = bytes,
            Err(RecvTimeoutError::Timeout) => return Err(Stopped::Time),
            // Both threads are done.
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    // Its streams are closed, so it is about to exit, or already has.
    let mut pause = Duration::from_micros(20);
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Finished {
                code: status.code(),
                stdout,
                stderr,
            });
        }
        if left().is_zero() {
            return Err(Stopped::Time);
        }
        thread::sleep(pause);
        pause = (pause * 2).min(Duration::from_millis(10));
    }
}

/// Everything up to the end, or `None` if that is more than `limit` bytes.
fn read(stream: impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    stream.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() <= limit).then_some(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMITS: Limits = Limits {
        time: Duration::from_secs(20),
        output: 200_000,
    };

    fn sh(script: &str, input: &[u8], limits: Limits) -> Result<Finished, Stopped> {
        run(
            Command::new("/bin/sh").args(["-c", script]),
            input.to_vec(),
            limits,
        )
    }

    #[test]
    fn both_streams_the_input_and_the_code_come_through() {
        let done = sh("cat; echo no >&2; exit 3", b"hello", LIMITS).unwrap();
        assert_eq!(done.code, Some(3));
        assert_eq!(
            (&*done.stdout, &*done.stderr),
            (&b"hello"[..], &b"no\n"[..])
        );
        assert_eq!(sh("kill -9 $$", b"", LIMITS).unwrap().code, None);
    }

    #[test]
    fn large_input_and_output_do_not_block_each_other() {
        let input = vec![b'x'; 200_000];
        assert_eq!(sh("cat", &input, LIMITS).unwrap().stdout, input);
        assert_eq!(sh("exit 0", &input, LIMITS).unwrap().code, Some(0));
    }

    #[test]
    fn endless_output_is_stopped_on_either_stream() {
        for script in ["yes", "yes >&2"] {
            let start = Instant::now();
            let stopped = sh(script, b"", LIMITS).unwrap_err();
            assert!(matches!(stopped, Stopped::Output), "{script}");
            assert!(start.elapsed() < Duration::from_secs(10));
        }
    }

    #[test]
    fn the_time_limit_holds_even_for_a_grandchild_with_an_open_pipe() {
        let limits = Limits {
            time: Duration::from_millis(100),
            ..LIMITS
        };
        for script in ["sleep 30", "sleep 30 & sleep 30", "sleep 30 & exit 0"] {
            let start = Instant::now();
            let stopped = sh(script, b"", limits).unwrap_err();
            assert!(matches!(stopped, Stopped::Time), "{script}");
            assert!(start.elapsed() < Duration::from_secs(10), "{script}");
        }
    }

    #[test]
    fn a_program_that_closes_its_output_still_has_to_end_in_time() {
        let limits = Limits {
            time: Duration::from_millis(100),
            ..LIMITS
        };
        let stopped = sh("exec >&- 2>&-; sleep 30", b"", limits).unwrap_err();
        assert!(matches!(stopped, Stopped::Time));
    }

    #[test]
    fn a_missing_program_is_an_error() {
        let stopped = run(&mut Command::new("/does/not/exist"), Vec::new(), LIMITS);
        assert!(matches!(stopped, Err(Stopped::Io(_))));
    }
}
