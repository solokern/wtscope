//! `wtscope init`: the text that makes an agent run wtscope at the right moment.

use crate::{args::Options, json::render, output};
use serde::Serialize;
use std::process::ExitCode;

/// What all of them have in common: when to run which command.
const TRIGGERS: &str = include_str!("../assets/init.md");

/// The program that reads the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Host {
    Claude,
    Codex,
    Cursor,
    /// Any agent that knows the `SKILL.md` format.
    Skill,
}

impl Host {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        let all = [Self::Claude, Self::Codex, Self::Cursor, Self::Skill];
        all.into_iter().find(|host| host.name() == name)
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Skill => "skill",
        }
    }
}

/// Where the text belongs, and what this host needs around the common part.
struct Place {
    file: &'static str,
    /// The text is the whole file. Otherwise, it is added to one that may have more in it.
    is_file: bool,
    before: &'static str,
    after: &'static str,
}

const fn place(host: Option<Host>) -> Place {
    match host {
        None => Place {
            file: "AGENTS.md",
            is_file: false,
            before: "",
            after: "",
        },
        Some(Host::Claude) => Place {
            file: "CLAUDE.md",
            is_file: false,
            before: "",
            after: "\nThe worktrees that Claude Code makes for `--worktree` and for subagents are checked as well.\n",
        },
        Some(Host::Codex) => Place {
            file: "AGENTS.md",
            is_file: false,
            before: "",
            after: "\nIn a read-only sandbox, `merge-check` cannot use its temporary folder and exits with 2. Ask to run it outside of the sandbox.\n",
        },
        Some(Host::Cursor) => Place {
            file: ".cursor/rules/wtscope.mdc",
            is_file: true,
            before: "---\ndescription: Check the other Git worktrees with wtscope before an edit, a commit, a merge or a push\nalwaysApply: true\n---\n\n",
            after: "",
        },
        Some(Host::Skill) => Place {
            file: "wtscope/SKILL.md",
            is_file: true,
            before: "---\nname: wtscope\ndescription: Checks all Git worktrees of a repository without changing anything. Use it when you start work in a repository that has other worktrees or agents, before you edit a file, commit, merge or push, and when somebody asks which worktrees can be deleted.\n---\n\n",
            after: "",
        },
    }
}

/// Prints the text to stdout, and to stderr where it belongs. Writes no file.
pub(crate) fn print(options: &Options) -> ExitCode {
    let place = place(options.host);
    let content = [place.before, TRIGGERS, place.after].concat();
    if options.json {
        output::print(&json(options.host, &place, content));
    } else {
        output::print(&content);
        output::warn(&if place.is_file {
            format!("save this as {}", place.file)
        } else {
            format!("add this to {}", place.file)
        });
    }
    ExitCode::SUCCESS
}

fn json(host: Option<Host>, place: &Place, content: String) -> String {
    #[derive(Serialize)]
    struct Body {
        host: Option<&'static str>,
        file: &'static str,
        action: &'static str,
        content: String,
    }
    let body = Body {
        host: host.map(Host::name),
        file: place.file,
        action: if place.is_file { "create" } else { "append" },
        content,
    };
    render("init", body)
}
