//! The only place that starts Git, always in a way that cannot change the repository.

use crate::{
    Error, Name, Result,
    process::{self, Finished, Limits, Stopped},
    scratch::Scratch,
};
use std::{
    env,
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

/// Bytes of output that are kept of one Git process, for each of stdout and stderr.
pub(crate) const MAX_OUTPUT: usize = 16 * 1024 * 1024;

/// Read-only, and no programs that a configuration file names. `-c` beats every such file.
const ALWAYS: [&str; 7] = [
    // Otherwise `git status` writes a refreshed index.
    "--no-optional-locks",
    "--no-pager",
    // A path is a path, also if it starts with `:(glob)` or has a `*` in it.
    "--literal-pathspecs",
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

/// Drivers that run a program on the content of a file, includes with any condition, and whether to
/// use a file system monitor. Whether `gitdir:`, `onbranch:` or one that a later Git adds holds can
/// differ from worktree to worktree.
const FILTERS: &str =
    r"^(filter\..*\.(clean|process|required)|includeif\..*|core\.fsmonitor(hookversion)?)$";

/// A Git program and the limits for each of its runs.
#[derive(Clone, Debug)]
pub(crate) struct Git {
    program: PathBuf,
    /// Inherited variables that no run gets.
    dropped: Vec<OsString>,
    /// Inherited variables with settings, which a [`Scratch`] repository does not get either.
    settings: Vec<OsString>,
    limits: Limits,
}

/// Filter drivers that Git knows about, as arguments that turn them off.
#[derive(Clone, Debug, Default)]
pub(crate) struct Filters {
    off: Vec<OsString>,
    /// Another worktree may have different ones, because an include has a condition or because some of
    /// these may come from the `config.worktree` of the worktree that was asked.
    pub(crate) vary: bool,
    /// The user has turned on the monitor that is a part of Git. Any other value of
    /// `core.fsmonitor` may be a program, and then this is `false`. See [`crate::monitor`].
    pub(crate) monitored: bool,
}

impl Filters {
    pub(crate) fn any(&self) -> bool {
        !self.off.is_empty()
    }

    /// The same with more settings for one run.
    pub(crate) fn with(&self, settings: &[&str]) -> Self {
        let mut filters = self.clone();
        filters.off.extend(settings.iter().map(OsString::from));
        filters
    }
}

impl Git {
    /// Finds `git` in `PATH`, once, so that every run uses the same one.
    pub(crate) fn find(time: Duration) -> Result<Self> {
        let program = process::find("git").ok_or(Error::NoGit)?;
        let starts_with = |name: &OsString, prefix: &str| {
            let name = name.as_bytes();
            name.starts_with(prefix.as_bytes())
        };
        let inherited = env::vars_os().map(|(name, _)| name);
        let (kept, dropped): (Vec<_>, Vec<_>) = inherited
            .filter(|name| starts_with(name, "GIT_"))
            .partition(|name| KEPT.iter().any(|kept| starts_with(name, kept)));
        let is_setting = |name: &OsString| starts_with(name, "GIT_CONFIG_");
        Ok(Self {
            program,
            dropped,
            settings: kept.into_iter().filter(is_setting).collect(),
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
        self.complete(self.command(dir, &filters.off, args), args, input)
    }

    /// Runs `git <args>` in a [`Scratch`] repository, which keeps the objects that it writes.
    ///
    /// Apart from `settings`, there is no configuration, neither of the repository nor of the
    /// user. So there are no merge drivers and no filters, whatever `.gitattributes` asks for, and
    /// Git merges such files as text. The attributes themselves come from the commit `attributes`.
    pub(crate) fn finish_apart(
        &self,
        scratch: &Scratch,
        settings: &[OsString],
        attributes: &str,
        args: &[&OsStr],
    ) -> Result<Finished> {
        // Git looks for this file even without any configuration.
        let no_file = ["-c", "core.attributesFile=/dev/null"].map(OsString::from);
        let settings = [&no_file, settings].concat();
        let mut command = self.command(scratch.folder(), &settings, args);
        for name in &self.settings {
            command.env_remove(name);
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_ATTR_NOSYSTEM", "1")
            .env("GIT_ATTR_SOURCE", attributes)
            .env("GIT_DIR", scratch.folder())
            .env("GIT_OBJECT_DIRECTORY", scratch.objects())
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &scratch.alternates);
        self.complete(command, args, Vec::new())
    }

    /// What all runs have in common.
    fn command(&self, dir: &Path, settings: &[OsString], args: &[&OsStr]) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(ALWAYS)
            .args(settings)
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
        command
    }

    fn complete(&self, mut command: Command, args: &[&OsStr], input: Vec<u8>) -> Result<Finished> {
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
        let args = ["config", "-z", "--get-regexp", FILTERS].map(OsStr::new);
        let done = self.finish(dir, &Filters::default(), &args, Vec::new())?;
        if done.code == Some(1) && done.stdout.is_empty() {
            return Ok(Filters::default());
        }
        parse_filters(&success(&args, done)?)
    }

    /// Whether this Git has a file system monitor of its own. For one before 2.36, `true` is the name
    /// of a program to ask.
    pub(crate) fn has_monitor(&self, dir: &Path) -> bool {
        let about = self.run(dir, &["version", "--build-options"]);
        about.is_ok_and(|about| {
            let mut lines = about.split(|b| *b == b'\n');
            lines.any(|line| line == b"feature: fsmonitor--daemon")
        })
    }
}

/// Reads records of a key, a line break and a value. Without a `=` in the file, there is only a key.
fn parse_filters(output: &[u8]) -> Result<Filters> {
    let mut filters = Filters::default();
    let (mut monitors, mut has_hook_version) = (Vec::new(), false);
    for record in output.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let mut parts = record.splitn(2, |b| *b == b'\n');
        let (key, value) = (parts.next().unwrap_or_default(), parts.next());
        if key == b"core.fsmonitor" {
            monitors.push(value);
            continue;
        }
        if key == b"core.fsmonitorhookversion" {
            has_hook_version = true;
            continue;
        }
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
    // The last one counts. But that is the one of `ALWAYS`, so look at the one before. Git knows more
    // words for it than `true`, but this one is beyond doubt. The version only matters for programs.
    let is_ours = monitors.pop() == Some(Some(b"false"));
    filters.monitored = is_ours && !has_hook_version && monitors.pop() == Some(Some(b"true"));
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
        let filters = parse_filters(
            b"filter.lfs.clean\ngit-lfs clean\0filter.lfs.required\0filter.a b.process\nx\ny=z\0",
        );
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
        for condition in [
            "onbranch:x",
            "gitdir:**/x",
            "gitdir/i:~/X/",
            "hasconfig:remote.*.url:x",
        ] {
            let key = format!("includeif.{condition}.path\n/x\0");
            assert!(parse_filters(key.as_bytes()).unwrap().vary, "{condition}");
        }
        assert!(parse_filters(b"filter.a=b.clean\nx\0").is_err());
    }

    #[test]
    fn only_the_word_true_turns_the_monitor_on() {
        for (output, want) in [
            ("core.fsmonitor\ntrue\0", true),
            ("core.fsmonitor\n/tmp/evil\0core.fsmonitor\ntrue\0", true),
            ("core.fsmonitor\ntrue\0core.fsmonitor\n/tmp/evil\0", false),
            (
                "core.fsmonitor\ntrue\0core.fsmonitorhookversion\n2\0",
                false,
            ),
            (
                "core.fsmonitorhookversion\n2\0core.fsmonitor\ntrue\0",
                false,
            ),
            ("core.fsmonitor\ntrue\n/tmp/evil\0", false),
            ("core.fsmonitor\ntrue; /tmp/evil\0", false),
            ("core.fsmonitor\nsh -c true\0", false),
            ("core.fsmonitor\n true\0", false),
            ("core.fsmonitor\nTRUE\0", false),
            ("core.fsmonitor\nyes\0", false),
            ("core.fsmonitor\nfalse\0", false),
            ("core.fsmonitor\n\0", false),
            ("core.fsmonitor\0", false),
            ("", false),
        ] {
            // What the option in `ALWAYS` adds.
            let all = format!("{output}core.fsmonitor\nfalse\0");
            let filters = parse_filters(all.as_bytes()).unwrap();
            assert_eq!(filters.monitored, want, "{output:?}");
            assert!(!filters.vary && !filters.any(), "{output:?}");
            let without = parse_filters(output.as_bytes()).unwrap();
            assert!(!without.monitored, "{output:?}");
        }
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
