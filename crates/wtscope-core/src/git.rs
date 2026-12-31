//! The only place that starts Git, always in a way that cannot change the repository.

use crate::{
    Error, Name, Result,
    process::{self, Finished, Limits, Stopped},
};
use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::{ffi::OsStrExt, fs::PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// Bytes of output that are kept of one Git process, for each of stdout and stderr.
pub(crate) const MAX_OUTPUT: usize = 16 * 1024 * 1024;

/// Read-only, and no programs that a configuration file names. `-c` beats every such file.
const ALWAYS: [&str; 6] = [
    // Otherwise `git status` writes a refreshed index.
    "--no-optional-locks",
    "--no-pager",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
];

/// Inherited settings that say how to find or trust a repository. All others, such as `GIT_DIR` in
/// a hook, would make Git look at a different repository or write a trace, and are dropped.
const KEPT: [&str; 4] = [
    "GIT_CONFIG_",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_EXEC_PATH",
];

/// Drivers that run a program on the content of a file, and includes that depend on the branch.
const FILTERS: &str = r"^(filter\..*\.(clean|process|required)|includeif\.onbranch:.*)$";

/// A Git program and the limits for each of its runs.
#[derive(Clone, Debug)]
pub(crate) struct Git {
    program: PathBuf,
    dropped: Vec<OsString>,
    limits: Limits,
}

/// Filter drivers that Git knows about, as arguments that turn them off.
#[derive(Clone, Debug, Default)]
pub(crate) struct Filters {
    off: Vec<OsString>,
    /// Another branch may bring in different ones.
    pub(crate) vary: bool,
}

impl Filters {
    pub(crate) fn any(&self) -> bool {
        !self.off.is_empty()
    }
}

impl Git {
    /// Finds `git` in `PATH`, once, so that every run uses the same one.
    pub(crate) fn find(time: Duration) -> Result<Self> {
        let path = env::var_os("PATH").unwrap_or_default();
        let is_program = |file: &PathBuf| {
            let meta = file.metadata();
            meta.is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        let program = env::split_paths(&path)
            // A relative entry would run a `git` that lies in somebody's repository.
            .filter(|folder| folder.is_absolute())
            .map(|folder| folder.join("git"))
            .find(is_program)
            .ok_or(Error::NoGit)?;
        let is_dropped = |name: &OsString| {
            let name = name.as_bytes();
            name.starts_with(b"GIT_") && !KEPT.iter().any(|kept| name.starts_with(kept.as_bytes()))
        };
        Ok(Self {
            program,
            dropped: env::vars_os()
                .map(|(name, _)| name)
                .filter(is_dropped)
                .collect(),
            limits: Limits {
                time,
                output: MAX_OUTPUT,
            },
        })
    }

    /// Runs `git <args>` in `dir` and returns whatever comes of it. The first argument is the
    /// Git command.
    pub(crate) fn finish(
        &self,
        dir: &Path,
        filters: &Filters,
        args: &[&OsStr],
        input: Vec<u8>,
    ) -> Result<Finished> {
        let mut command = Command::new(&self.program);
        command
            .args(ALWAYS)
            .args(&filters.off)
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            // In a partial clone, fail instead of downloading objects. Git before 2.45 does not
            // know the first one, and stops at the second.
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "none");
        for name in &self.dropped {
            command.env_remove(name);
        }
        process::run(&mut command, input, self.limits).map_err(|stopped| match stopped {
            Stopped::Io(error) => Error::io("run git")(error),
            Stopped::Time => Error::Timeout {
                command: command_of(args),
                limit: self.limits.time,
            },
            Stopped::Output => Error::TooMuchOutput {
                command: command_of(args),
                limit: self.limits.output,
            },
        })
    }

    /// The output of a run that has to succeed.
    pub(crate) fn run(&self, dir: &Path, args: &[&str]) -> Result<Vec<u8>> {
        let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        self.run_with(dir, &args, Vec::new())
    }

    /// The same, for arguments that are not text, and with something on stdin.
    pub(crate) fn run_with(&self, dir: &Path, args: &[&OsStr], input: Vec<u8>) -> Result<Vec<u8>> {
        success(args, self.finish(dir, &Filters::default(), args, input)?)
    }

    /// Which filter drivers are configured. Git LFS is one of them. They are programs that
    /// `git status` would run, and they may write.
    pub(crate) fn filters(&self, dir: &Path) -> Result<Filters> {
        let args = ["config", "-z", "--name-only", "--get-regexp", FILTERS].map(OsStr::new);
        let done = self.finish(dir, &Filters::default(), &args, Vec::new())?;
        if done.code == Some(1) && done.stdout.is_empty() {
            return Ok(Filters::default());
        }
        parse_filters(&success(&args, done)?)
    }
}

fn parse_filters(output: &[u8]) -> Result<Filters> {
    let mut filters = Filters::default();
    for key in output.split(|b| *b == 0).filter(|key| !key.is_empty()) {
        if !key.starts_with(b"filter.") {
            filters.vary = true;
            continue;
        }
        // Git would take everything up to the `=` for the key, and the driver would stay on.
        if key.contains(&b'=') {
            return Err(Error::unexpected("config", key));
        }
        let value: &[u8] = if key.ends_with(b".required") {
            b"=false"
        } else {
            b"="
        };
        let setting = OsString::from(OsStr::from_bytes(&[key, value].concat()));
        filters.off.extend(["-c".into(), setting]);
    }
    Ok(filters)
}

/// The output of a finished run, or what Git has to say about its failure.
pub(crate) fn success(args: &[&OsStr], done: Finished) -> Result<Vec<u8>> {
    if done.code == Some(0) {
        return Ok(done.stdout);
    }
    Err(Error::Git {
        command: command_of(args),
        message: explain(&done.stderr, done.code),
    })
}

fn explain(stderr: &[u8], code: Option<i32>) -> Name {
    let lines = || {
        stderr
            .split(|b| *b == b'\n')
            .filter(|line| !line.is_empty())
    };
    let reason = lines().find_map(|line| {
        line.strip_prefix(b"fatal: ")
            .or_else(|| line.strip_prefix(b"error: "))
    });
    match (reason.or_else(|| lines().next()), code) {
        (Some(line), _) => Name::from(line.get(..300).unwrap_or(line)),
        (None, Some(code)) => Name::from(format!("exit code {code}").as_str()),
        (None, None) => Name::from("ended by a signal"),
    }
}

fn command_of(args: &[&OsStr]) -> String {
    args.first()
        .map_or_else(String::new, |arg| arg.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_are_turned_off_by_name() {
        let filters = parse_filters(b"filter.lfs.clean\0filter.lfs.required\0filter.a b.process\0");
        let filters = filters.unwrap();
        let want = [
            "-c",
            "filter.lfs.clean=",
            "-c",
            "filter.lfs.required=false",
            "-c",
            "filter.a b.process=",
        ];
        assert_eq!(filters.off, want);
        assert!(filters.any() && !filters.vary);
        assert!(!parse_filters(b"").unwrap().any());
        assert!(parse_filters(b"includeif.onbranch:x.path\0").unwrap().vary);
        assert!(parse_filters(b"filter.a=b.clean\0").is_err());
    }

    #[test]
    fn failures_quote_the_line_that_explains_them() {
        for (stderr, code, want) in [
            (
                &b"warning: x\nfatal: bad\x1b[31m thing\nmore"[..],
                Some(128),
                "bad\u{fffd} thing",
            ),
            (b"usage: git x", Some(129), "usage: git x"),
            (b"", Some(7), "exit code 7"),
            (b"", None, "ended by a signal"),
        ] {
            assert_eq!(explain(stderr, code).to_string(), want);
        }
    }
}
