//! Commands for somebody else to run. This crate runs none of them.

use crate::Name;

/// A program with its arguments, each exactly as it has to arrive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupCommand(Vec<String>);

impl CleanupCommand {
    /// `git worktree remove -- <path>`, which refuses if there are changes. `None` if the path
    /// cannot be written down as it is.
    pub(crate) fn remove_worktree(folder: Option<&Name>, path: &Name) -> Option<Self> {
        Self::git(folder, &["worktree", "remove"], path)
    }

    /// `git branch -d -- <branch>`, which refuses if the branch is not merged. `None` if the name
    /// cannot be written down as it is.
    pub(crate) fn delete_branch(folder: Option<&Name>, branch: &Name) -> Option<Self> {
        Self::git(folder, &["branch", "-d"], branch)
    }

    /// After the `--`, Git takes even `--force` for a name.
    fn git(folder: Option<&Name>, command: &[&str], operand: &Name) -> Option<Self> {
        let mut args = vec!["git".to_owned()];
        for name in folder.into_iter().chain([operand]) {
            if !name.is_plain() {
                return None;
            }
        }
        if let Some(folder) = folder {
            args.extend(["-C".to_owned(), folder.to_string()]);
        }
        args.extend(command.iter().map(|&arg| arg.to_owned()));
        args.extend(["--".to_owned(), operand.to_string()]);
        Some(Self(args))
    }

    /// The program and its arguments, to run without a shell.
    #[must_use]
    pub fn args(&self) -> &[String] {
        &self.0
    }

    /// One line for a POSIX shell.
    ///
    /// ```
    /// # use wtscope_core::shell_quote;
    /// assert_eq!(shell_quote("it's"), r"'it'\''s'");
    /// ```
    #[must_use]
    pub fn to_shell(&self) -> String {
        let args = self.0.iter().map(|arg| shell_quote(arg));
        args.collect::<Vec<_>>().join(" ")
    }
}

/// The argument as a POSIX shell has to read it, quoted if need be.
#[must_use]
pub fn shell_quote(arg: &str) -> String {
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"/._-+@:,%".contains(&b);
    if !arg.is_empty() && arg.bytes().all(is_plain) {
        return arg.to_owned();
    }
    format!("'{}'", arg.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_names_stay_operands() {
        for name in [
            "-f",
            "-D",
            "--all",
            "--force",
            "--",
            "-",
            "$(rm -rf ~)",
            "a;b",
            "a b",
        ] {
            let command = CleanupCommand::delete_branch(None, &name.into()).unwrap();
            assert_eq!(command.args(), ["git", "branch", "-d", "--", name]);
        }
        let command = CleanupCommand::remove_worktree(Some(&"/r".into()), &"/a b;c".into());
        let command = command.unwrap();
        assert_eq!(command.to_shell(), "git -C /r worktree remove -- '/a b;c'");
    }

    #[test]
    fn a_name_that_cannot_be_shown_gets_no_command() {
        for name in ["a\nb", "a\x1b[31m", "a\u{202e}b"] {
            assert_eq!(CleanupCommand::delete_branch(None, &name.into()), None);
            assert_eq!(
                CleanupCommand::delete_branch(Some(&name.into()), &"a".into()),
                None
            );
            assert_eq!(CleanupCommand::remove_worktree(None, &name.into()), None);
        }
        let bytes = Name::from(&b"a\xff"[..]);
        assert_eq!(CleanupCommand::delete_branch(None, &bytes), None);
    }
}
