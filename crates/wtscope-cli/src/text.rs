//! The text form: one line per thing, for people and for prompts.

use crate::config::Config;
use std::fmt::Write;
use wtscope_core::{
    Candidate, Counts, Overlap, Overlaps, Overview, Problem, Reason, Repo, Stale, Summary,
    Worktree, short,
};

/// Ignored files that are named in the list of stale worktrees.
const MAX_IGNORED: usize = 3;

/// `1 file`, `2 files`.
pub(crate) fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// Rows with aligned columns. The last column can be as wide as it likes.
pub(crate) fn table(rows: &[Vec<String>]) -> String {
    let width = |column: usize| {
        let cells = rows.iter().filter_map(|row| row.get(column));
        cells
            .map(|cell| cell.chars().count())
            .max()
            .unwrap_or_default()
    };
    let columns = rows.iter().map(Vec::len).max().unwrap_or_default();
    let widths: Vec<usize> = (0..columns).map(width).collect();
    let mut out = String::new();
    for row in rows {
        let cells = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:width$}"));
        let line = cells.collect::<Vec<_>>().join("  ");
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

fn base(repo: &Repo) -> String {
    repo.base.as_ref().map_or_else(
        || "no base".to_owned(),
        |base| format!("base {} {}", base.name, short(&base.id)),
    )
}

/// The label of a worktree, with a `*` if it is the current one.
fn label(repo: &Repo, index: usize) -> String {
    let label = repo
        .worktrees
        .get(index)
        .map(Worktree::label)
        .unwrap_or_default();
    let mark = if repo.current == Some(index) { "*" } else { "" };
    format!("{label}{mark}")
}

/// Why files may be listed that nobody has edited.
pub(crate) fn note(repo: &Repo, unfiltered: &[usize]) -> Option<String> {
    let labels: Vec<String> = unfiltered.iter().map(|i| label(repo, *i)).collect();
    (!labels.is_empty()).then(|| {
        format!(
            "{}: files with a Git filter, such as Git LFS, may count as changed, because wtscope does not run filters",
            labels.join(", ")
        )
    })
}

/// What a reader has to know before trusting the rest.
fn footer(repo: &Repo, problems: &[Problem], unfiltered: &[usize]) -> String {
    let mut out = String::new();
    for problem in problems {
        let place = problem.worktree.map(|i| format!("{}: ", label(repo, i)));
        let _ = writeln!(
            out,
            "INCOMPLETE {}{}",
            place.unwrap_or_default(),
            problem.error
        );
    }
    if let Some(note) = note(repo, unfiltered) {
        let _ = writeln!(out, "note {note}");
    }
    out
}

/// The answer in one line. It says so if it is not certain, so that nobody takes a 0 for a fact.
fn headline(repo: &Repo, overlaps: &Overlaps, worktrees: usize) -> String {
    format!(
        "{}, {}, {}{}\n",
        count(worktrees, "worktree"),
        count(overlaps.files.len(), "overlapping file"),
        base(repo),
        if overlaps.is_complete() {
            ""
        } else {
            ", INCOMPLETE"
        },
    )
}

/// What is said instead of the rest of a long list.
pub(crate) fn more(total: usize, shown: usize) -> String {
    if total > shown {
        format!("+{} more, see --json\n", total - shown)
    } else {
        String::new()
    }
}

/// `src/a.rs: login* [committed+unstaged], api [committed]`
fn overlap_line(repo: &Repo, overlap: &Overlap) -> String {
    let owner =
        |t: &wtscope_core::Touch| format!("{} [{}]", label(repo, t.worktree), t.states().join("+"));
    let owners: Vec<String> = overlap.touches.iter().map(owner).collect();
    format!("{}: {}\n", overlap.file, owners.join(", "))
}

pub(crate) fn overview(repo: &Repo, overview: &Overview, max_lines: usize) -> String {
    let overlaps = &overview.overlaps;
    let mut out = headline(repo, overlaps, repo.worktrees.len());
    let rows = repo.worktrees.iter().zip(&overview.worktrees).enumerate();
    let rows: Vec<Vec<String>> = rows
        .map(|(i, (worktree, summary))| {
            vec![
                label(repo, i),
                worktree.head.as_deref().map_or("-", short).to_owned(),
                distance(summary),
                state(worktree, summary),
                worktree.path.to_string(),
            ]
        })
        .collect();
    out.push_str(&table(&rows));
    for overlap in overlaps.files.iter().take(max_lines) {
        out.push_str("! ");
        out.push_str(&overlap_line(repo, overlap));
    }
    out.push_str(&more(overlaps.files.len(), max_lines));
    out.push_str(&footer(repo, &overlaps.problems, &overlaps.unfiltered));
    out
}

/// `+3 -1`: commits ahead of the base and behind it.
fn distance(summary: &Summary) -> String {
    let show = |sign: char, n: Option<usize>| n.map_or("?".to_owned(), |n| format!("{sign}{n}"));
    match (summary.ahead, summary.behind) {
        (None, None) => "-".to_owned(),
        (ahead, behind) => format!("{} {}", show('+', ahead), show('-', behind)),
    }
}

fn state(worktree: &Worktree, summary: &Summary) -> String {
    let mut parts = Vec::new();
    if worktree.bare {
        parts.push("bare".to_owned());
    } else if worktree.missing {
        parts.push("missing".to_owned());
    } else if let Some(counts) = summary.counts {
        parts.extend(changes(counts));
    } else {
        parts.push("status failed".to_owned());
    }
    parts.extend(
        worktree
            .operation
            .map(|operation| format!("{operation} in progress")),
    );
    if worktree.locked.is_some() {
        parts.push("locked".to_owned());
    }
    if summary.overlaps > 0 {
        parts.push(count(summary.overlaps, "overlap"));
    }
    parts.join(", ")
}

fn changes(counts: Counts) -> Vec<String> {
    let all = [
        (counts.conflicted, "conflicted"),
        (counts.staged, "staged"),
        (counts.unstaged, "unstaged"),
        (counts.untracked, "untracked"),
    ];
    let parts = all.into_iter().filter(|(n, _)| *n > 0);
    let parts: Vec<String> = parts.map(|(n, name)| format!("{n} {name}")).collect();
    if parts.is_empty() {
        vec!["clean".to_owned()]
    } else {
        parts
    }
}

pub(crate) fn overlaps(repo: &Repo, overlaps: &Overlaps, max_lines: usize) -> String {
    let active = repo.worktrees.iter().filter(|w| w.is_active()).count();
    let mut out = headline(repo, overlaps, active);
    let shown = overlaps.files.iter().take(max_lines);
    out.extend(shown.clone().map(|overlap| overlap_line(repo, overlap)));
    out.push_str(&more(overlaps.files.len(), max_lines));
    if overlaps.identical > 0 {
        let _ = writeln!(
            out,
            "{} changed in the same way, no conflict",
            count(overlaps.identical, "file")
        );
    }
    let mut owners: Vec<usize> = shown
        .flat_map(|overlap| overlap.touches.iter().map(|t| t.worktree))
        .collect();
    owners.sort_unstable();
    owners.dedup();
    let rows = owners.into_iter().filter_map(|i| {
        let path = repo.worktrees.get(i)?.path.to_string();
        Some(vec![label(repo, i), path])
    });
    out.push_str(&table(&rows.collect::<Vec<_>>()));
    out.push_str(&footer(repo, &overlaps.problems, &overlaps.unfiltered));
    out
}

pub(crate) fn stale(repo: &Repo, stale: &Stale, max_lines: usize) -> String {
    let safe: Vec<&Candidate> = stale.candidates.iter().filter(|c| c.is_safe()).collect();
    let mut out = format!(
        "{}, {} safe to remove, {}\n",
        count(stale.candidates.len(), "linked worktree"),
        safe.len(),
        base(repo),
    );
    let rows = stale.candidates.iter().map(|c| {
        let verdict = c.reasons.first().map_or("safe_to_remove", |r| r.name());
        vec![verdict.to_owned(), label(repo, c.worktree), details(c)]
    });
    out.push_str(&table(&rows.collect::<Vec<_>>()));
    for candidate in safe.iter().take(max_lines) {
        out.push_str(&command_line(repo, candidate));
    }
    out.push_str(&more(safe.len(), max_lines));
    out.push_str(&footer(repo, &stale.problems, &stale.unfiltered));
    out
}

/// What speaks for or against removing it, besides the first reason.
fn details(candidate: &Candidate) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.extend(
        candidate
            .reasons
            .iter()
            .skip(1)
            .map(|r| r.name().to_owned()),
    );
    if let Some(dirty) = candidate.dirty.filter(|n| *n > 0) {
        parts.push(format!("{dirty} uncommitted"));
    }
    if let Some(ahead) = candidate.ahead.filter(|n| *n > 0) {
        parts.push(format!("{} not in the base", count(ahead, "commit")));
    }
    if candidate.upstream_gone {
        parts.push("upstream gone".to_owned());
    }
    if candidate.reasons.contains(&Reason::ReviewSquashMerged) {
        parts.extend(candidate.changes_in_base.map(|landed| {
            let text = if landed {
                "all changes are in the base"
            } else {
                "changes differ from the base"
            };
            text.to_owned()
        }));
    }
    if let Some(idle) = candidate.idle {
        parts.push(format!("idle {}", count(days(idle), "day")));
    }
    if !candidate.ignored.is_empty() {
        let names = candidate
            .ignored
            .iter()
            .take(MAX_IGNORED)
            .map(ToString::to_string);
        let mut names = names.collect::<Vec<_>>().join(", ");
        if candidate.ignored.len() > MAX_IGNORED {
            names.push_str(", ...");
        }
        parts.push(format!("{} ignored: {names}", candidate.ignored.len()));
    }
    parts.join(", ")
}

fn days(time: std::time::Duration) -> usize {
    usize::try_from(time.as_secs() / (24 * 60 * 60)).unwrap_or(usize::MAX)
}

fn command_line(repo: &Repo, candidate: &Candidate) -> String {
    if candidate.commands.is_empty() {
        let label = label(repo, candidate.worktree);
        return format!(
            "# {label}: a name has characters that cannot be shown, so there is no command\n"
        );
    }
    let commands = candidate
        .commands
        .iter()
        .map(wtscope_core::CleanupCommand::to_shell);
    commands.collect::<Vec<_>>().join(" && ") + "\n"
}

pub(crate) fn config(config: &Config) -> String {
    let row =
        |name: &str, value: String, source: &str| vec![name.to_owned(), value, source.to_owned()];
    let mut rows = vec![
        row(
            "base",
            config.base.value.join(" "),
            config.base.source.name(),
        ),
        row(
            "stale_days",
            config.stale_days.value.to_string(),
            config.stale_days.source.name(),
        ),
        row(
            "max_lines",
            config.max_lines.value.to_string(),
            config.max_lines.source.name(),
        ),
        row(
            "timeout",
            config.timeout.value.to_string(),
            config.timeout.source.name(),
        ),
    ];
    let protected = config.protected.iter();
    rows.extend(protected.map(|p| row("protected", p.value.clone(), p.source.name())));
    let mut out = table(&rows);
    for (name, file) in [
        ("user file", &config.user_file),
        ("repo file", &config.repo_file),
    ] {
        let file = file.as_deref().map(wtscope_core::Name::from);
        let _ = writeln!(
            out,
            "{name}: {}",
            file.map_or("none".to_owned(), |f| f.to_string())
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_line_up_without_trailing_space() {
        let rows = [vec!["a", "bb", ""], vec!["größe", "c", "x"]];
        let rows = rows.map(|row| row.into_iter().map(str::to_owned).collect::<Vec<_>>());
        assert_eq!(table(&rows), "a      bb\ngröße  c   x\n");
        assert_eq!(table(&[]), "");
    }
}
