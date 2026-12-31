//! The command line.

use crate::{
    exit::{Failure, Result},
    init::Host,
};
use std::{
    ffi::{OsStr, OsString},
    os::unix::ffi::OsStrExt,
    path::PathBuf,
};
use wtscope_core::Scope;

/// What to do.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Command {
    Overview(Options),
    Overlaps {
        options: Options,
        scope: Scope,
        /// Exit with 1 if there is an overlap, and with 2 if nobody can tell.
        gate: bool,
    },
    Stale(Options),
    MergeCheck(Options),
    Identity(Options),
    Config(Options),
    Init(Options),
    Schema,
    AgentGuide,
    Help,
    Version,
}

/// Flags that were given. `None` leaves the decision to the configuration files.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) root: Option<PathBuf>,
    pub(crate) base: Option<String>,
    pub(crate) days: Option<u32>,
    pub(crate) head: Option<String>,
    pub(crate) expect_owner: Option<String>,
    pub(crate) expect_email: Option<String>,
    pub(crate) expect_gh_user: Option<String>,
    pub(crate) host: Option<Host>,
    pub(crate) json: bool,
}

/// Whether errors should be JSON too, decided before the rest is understood.
pub(crate) fn wants_json(args: &[OsString]) -> bool {
    args.iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json")
}

pub(crate) fn parse(args: Vec<OsString>) -> Result<Command> {
    let mut args = Args(args.into_iter());
    let Some(command) = args.0.next() else {
        return Ok(Command::Help);
    };
    match command.to_str() {
        Some("overview") => with_options(args, &["--root", "--base", "--json"], Command::Overview),
        Some("overlaps") => overlaps(args),
        Some("stale") => with_options(
            args,
            &["--root", "--base", "--days", "--json"],
            Command::Stale,
        ),
        Some("merge-check") => with_options(
            args,
            &["--root", "--base", "--head", "--json"],
            Command::MergeCheck,
        ),
        Some("identity") => with_options(
            args,
            &[
                "--root",
                "--expect-owner",
                "--expect-email",
                "--expect-gh-user",
                "--json",
            ],
            Command::Identity,
        ),
        Some("config") => with_options(args, &["--show", "--root", "--json"], Command::Config),
        Some("init") => with_options(args, &["--host", "--json"], Command::Init),
        Some("agent-guide") => with_options(args, &[], |_| Command::AgentGuide),
        Some("--schema") => with_options(args, &[], |_| Command::Schema),
        Some("help" | "-h" | "--help") => with_options(args, &[], |_| Command::Help),
        Some("-V" | "--version") => with_options(args, &[], |_| Command::Version),
        _ => Err(Failure::usage(format!(
            "unknown command {:?}. Use overview, overlaps, stale, merge-check, identity, config, init or agent-guide",
            command.display()
        ))),
    }
}

/// A command that takes nothing but options.
fn with_options(
    mut args: Args,
    known: &[&str],
    command: impl FnOnce(Options) -> Command,
) -> Result<Command> {
    let mut options = Options::default();
    while let Some(arg) = args.0.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            _ if options.accept(&arg, &mut args, known)? => {}
            _ => return Err(unknown(&arg)),
        }
    }
    Ok(command(options))
}

fn overlaps(mut args: Args) -> Result<Command> {
    let mut options = Options::default();
    let (mut gate, mut current) = (false, false);
    let mut paths = Vec::new();
    while let Some(arg) = args.0.next() {
        match arg.to_str() {
            Some("-h" | "--help") => return Ok(Command::Help),
            Some("-V" | "--version") => return Ok(Command::Version),
            Some("--fail-on-overlap") => gate = true,
            Some("--current") => current = true,
            Some("--") => paths.extend(args.0.by_ref().map(PathBuf::from)),
            _ if options.accept(&arg, &mut args, &["--root", "--base", "--json"])? => {}
            _ if arg.as_bytes().starts_with(b"-") => return Err(unknown(&arg)),
            _ => paths.push(PathBuf::from(arg)),
        }
    }
    if paths.iter().any(|path| path.as_os_str().is_empty()) {
        return Err(Failure::usage("a path is empty"));
    }
    let scope = match (current, paths.is_empty()) {
        (false, true) => Scope::All,
        (true, true) => Scope::Current,
        (false, false) => Scope::Paths(paths),
        (true, false) => {
            return Err(Failure::usage(
                "--current and paths exclude each other. Paths are always about the current worktree",
            ));
        }
    };
    Ok(Command::Overlaps {
        options,
        scope,
        gate,
    })
}

impl Options {
    /// Takes `arg` and its value if it is one of the `known` flags.
    fn accept(&mut self, arg: &OsStr, args: &mut Args, known: &[&str]) -> Result<bool> {
        for flag in known {
            match *flag {
                "--show" if arg == "--show" => return Ok(true),
                "--json" if arg == "--json" => {
                    self.json = true;
                    return Ok(true);
                }
                "--show" | "--json" => {}
                flag => {
                    if let Some(value) = args.value(arg, flag)? {
                        self.set(flag, value)?;
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }

    fn set(&mut self, flag: &str, value: OsString) -> Result<()> {
        if value.is_empty() {
            return Err(Failure::usage(format!("{flag} needs a value")));
        }
        if flag == "--root" {
            self.root = Some(value.into());
            return Ok(());
        }
        let text = value
            .into_string()
            .map_err(|_| Failure::usage(format!("{flag}: the value is not valid UTF-8")))?;
        match flag {
            "--days" => {
                let days = text.parse().ok().filter(|days| *days <= MAX_DAYS);
                self.days = Some(days.ok_or_else(|| {
                    Failure::usage(format!("--days takes a whole number up to {MAX_DAYS}"))
                })?);
            }
            "--host" => {
                self.host = Some(Host::parse(&text).ok_or_else(|| {
                    Failure::usage("--host takes claude, codex, cursor or skill")
                })?);
            }
            "--head" => self.head = Some(text),
            "--expect-owner" => self.expect_owner = Some(text),
            "--expect-email" => self.expect_email = Some(text),
            "--expect-gh-user" => self.expect_gh_user = Some(text),
            _ => self.base = Some(text),
        }
        Ok(())
    }
}

/// Ten years.
pub(crate) const MAX_DAYS: u32 = 3650;

fn unknown(arg: &OsStr) -> Failure {
    Failure::usage(format!(
        "unexpected {:?}. See wtscope --help",
        arg.display()
    ))
}

struct Args(std::vec::IntoIter<OsString>);

impl Args {
    /// The value of `--flag value` or `--flag=value`, if `arg` is that flag.
    fn value(&mut self, arg: &OsStr, flag: &str) -> Result<Option<OsString>> {
        let Some(rest) = arg.as_bytes().strip_prefix(flag.as_bytes()) else {
            return Ok(None);
        };
        match rest {
            [] => {
                let value = self.0.next().filter(|next| next != "--");
                let missing = || Failure::usage(format!("{flag} needs a value"));
                value.ok_or_else(missing).map(Some)
            }
            [b'=', value @ ..] => Ok(Some(OsStr::from_bytes(value).to_owned())),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::Kind;

    fn read(line: &str) -> Result<Command> {
        parse(line.split_whitespace().map(OsString::from).collect())
    }

    #[test]
    fn both_ways_to_give_a_value() {
        let want = || {
            Command::Stale(Options {
                root: Some("/r".into()),
                base: Some("main".into()),
                days: Some(7),
                json: true,
                ..Options::default()
            })
        };
        for line in [
            "stale --root /r --base main --days 7 --json",
            "stale --json --days=7 --base=main --root=/r",
        ] {
            assert_eq!(read(line), Ok(want()), "{line}");
        }
    }

    #[test]
    fn every_flag_ends_up_in_its_own_place() {
        let want = Command::MergeCheck(Options {
            base: Some("a".into()),
            head: Some("b".into()),
            ..Options::default()
        });
        assert_eq!(read("merge-check --head b --base=a"), Ok(want));
        let want = Command::Identity(Options {
            expect_owner: Some("a".into()),
            expect_email: Some("b".into()),
            expect_gh_user: Some("c".into()),
            ..Options::default()
        });
        let line = "identity --expect-email=b --expect-gh-user c --expect-owner a";
        assert_eq!(read(line), Ok(want));
        let want = Command::Init(Options {
            host: Some(Host::Cursor),
            json: true,
            ..Options::default()
        });
        assert_eq!(read("init --host cursor --json"), Ok(want));
    }

    #[test]
    fn overlaps_takes_a_scope() {
        let scope = |line: &str| match read(line) {
            Ok(Command::Overlaps { scope, gate, .. }) => (scope, gate),
            other => panic!("{other:?}"),
        };
        assert_eq!(scope("overlaps"), (Scope::All, false));
        assert_eq!(scope("overlaps --fail-on-overlap"), (Scope::All, true));
        assert_eq!(scope("overlaps --current"), (Scope::Current, false));
        let paths = Scope::Paths(vec!["src/a.rs".into(), "--json".into()]);
        assert_eq!(scope("overlaps src/a.rs -- --json"), (paths, false));
    }

    #[test]
    fn mistakes_say_what_to_do() {
        for (line, want) in [
            ("frobnicate", "Use overview, overlaps"),
            ("--json", "unknown command"),
            ("overview --days 3", "unexpected"),
            ("overview extra", "unexpected"),
            ("overlaps --root", "needs a value"),
            ("overlaps --root= a", "needs a value"),
            ("overlaps --base -- a", "needs a value"),
            ("overlaps --fail", "unexpected"),
            ("overlaps --current a", "exclude each other"),
            ("stale --days -1", "whole number"),
            ("stale --days 9999", "up to 3650"),
            ("stale --fail-on-overlap", "unexpected"),
            ("config --all", "unexpected"),
            ("--schema x", "unexpected"),
            ("agent-guide x", "unexpected"),
            ("merge-check main", "unexpected"),
            ("merge-check --base", "needs a value"),
            ("merge-check --base= --head x", "needs a value"),
            ("identity --base main", "unexpected"),
            ("identity --expect-owner", "needs a value"),
            ("identity --expect-email=", "needs a value"),
            ("identity --expect-gh-user", "needs a value"),
            ("identity --expect-gh-user=", "needs a value"),
            ("overview --expect-gh-user x", "unexpected"),
            ("init claude", "unexpected"),
            ("init --host emacs", "claude, codex, cursor or skill"),
        ] {
            let failure = read(line).unwrap_err();
            assert_eq!(failure.kind, Kind::Usage, "{line}");
            assert!(
                failure.message.contains(want),
                "{line}: {}",
                failure.message
            );
        }
    }

    #[test]
    fn every_command_has_help_and_a_version() {
        assert_eq!(read(""), Ok(Command::Help));
        for command in [
            "overview",
            "overlaps",
            "stale",
            "merge-check",
            "identity",
            "config",
            "init",
            "agent-guide",
            "help",
            "--schema",
        ] {
            for (flag, want) in [
                ("-h", Command::Help),
                ("--help", Command::Help),
                ("-V", Command::Version),
                ("--version", Command::Version),
            ] {
                assert_eq!(read(&format!("{command} {flag}")), Ok(want), "{command}");
            }
        }
    }

    #[test]
    fn json_is_known_even_when_the_rest_is_wrong() {
        let args = |line: &str| -> Vec<_> { line.split(' ').map(OsString::from).collect() };
        assert!(wants_json(&args("nope --json")));
        assert!(!wants_json(&args("overlaps -- --json")));
    }
}
