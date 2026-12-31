//! Which account the GitHub program `gh` uses. The only place that starts it, and only to ask that.

use crate::{
    Name, clean,
    git::MAX_OUTPUT,
    process::{self, Limits},
};
use std::{fmt, process::Command, time::Duration};

/// `gh` asks GitHub whether its tokens are still good. Without a network, that must not take long.
const MAX_TIME: Duration = Duration::from_secs(10);

/// Why it is not known which account `gh` uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAccount {
    /// There is no `gh` in `PATH`.
    NotInstalled,
    /// It is not logged in to github.com.
    LoggedOut,
    /// It could not be run, or took too long.
    NoAnswer,
}

impl fmt::Display for NoAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotInstalled => "gh is not installed",
            Self::LoggedOut => "gh has no active account on github.com",
            Self::NoAnswer => "gh did not answer",
        })
    }
}

/// The active account on github.com. Of all that `gh` prints, only this name is kept.
pub(crate) fn account(timeout: Duration) -> Result<Name, NoAccount> {
    let program = process::find("gh").ok_or(NoAccount::NotInstalled)?;
    let mut command = Command::new(program);
    command
        .args(["auth", "status", "--hostname", "github.com"])
        // `gh` may be a wrapper that reads settings from the current folder.
        .current_dir("/")
        .env("NO_COLOR", "1")
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1");
    for name in ["CLICOLOR_FORCE", "GH_FORCE_TTY", "GH_DEBUG", "DEBUG"] {
        command.env_remove(name);
    }
    let limits = Limits {
        time: timeout.min(MAX_TIME),
        output: MAX_OUTPUT,
    };
    let done = process::run(&mut command, Vec::new(), limits).map_err(|_| NoAccount::NoAnswer)?;
    // Older versions answer on stderr.
    let output = [done.stdout, done.stderr].concat();
    let account = parse(&String::from_utf8_lossy(&output)).map(|name| Name::from(&*name));
    account.ok_or(NoAccount::LoggedOut)
}

/// Finds `Logged in to github.com account NAME (...)`, which was `... as NAME (...)` before 2.40.
/// The line starts differently if the token could not be checked, and the account is still active.
fn parse(output: &str) -> Option<String> {
    let (mut current, mut first) = (None, None);
    let mut has_marks = false;
    for line in output.lines() {
        if let Some((_, rest)) = line.split_once("in to ") {
            current = rest.strip_prefix("github.com ").and_then(name);
            first = first.or_else(|| current.clone());
        } else if let Some((_, active)) = line.split_once("Active account: ") {
            has_marks = true;
            if active.trim() == "true" {
                return current;
            }
        }
    }
    // Versions without the mark know only one account.
    first.filter(|_| !has_marks)
}

/// `account NAME (keyring)`. Anything else, such as `using token (GH_TOKEN)`, has no name.
fn name(rest: &str) -> Option<String> {
    let rest = rest
        .strip_prefix("account ")
        .or_else(|| rest.strip_prefix("as "))?;
    let name = rest.split_whitespace().next()?;
    let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_[]".contains(c);
    name.chars()
        .all(is_plain)
        .then(|| clean(name.as_bytes()).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_active_account() {
        for (output, want) in [
            (
                "github.com\n  ✓ Logged in to github.com account one (keyring)\n  - Active account: false\n  \
                 - Token: gho_****\n\n  ✓ Logged in to github.com account two-x (keyring)\n  - Active account: true\n",
                "two-x",
            ),
            (
                "  X Timeout trying to log in to github.com account me (keyring)\n  - Active account: true\n",
                "me",
            ),
            (
                "  X Failed to log in to github.com account me (default)\n  - Active account: true\n",
                "me",
            ),
            (
                "github.com\n  ✓ Logged in to github.com as me (oauth_token)\n",
                "me",
            ),
        ] {
            assert_eq!(parse(output).as_deref(), Some(want), "{output}");
        }
    }

    #[test]
    fn no_account_is_not_guessed_at() {
        for output in [
            "",
            "You are not logged into any GitHub hosts. To log in, run: gh auth login\n",
            "  X Failed to log in to github.com using token (GH_TOKEN)\n  - Active account: true\n  \
             - The token in GH_TOKEN is invalid.\n\n  ✓ Logged in to github.com account me (keyring)\n  \
             - Active account: false\n",
            "  ✓ Logged in to ghe.example.com account me (keyring)\n  - Active account: true\n",
            "  ✓ Logged in to github.com account me (keyring)\n  - Active account: false\n",
            "  ✓ Logged in to github.com account m\u{1b}[31me (keyring)\n",
        ] {
            assert_eq!(parse(output), None, "{output}");
        }
    }
}
