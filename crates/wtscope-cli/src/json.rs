//! The JSON form. Its shape is a promise: see `schemas/v1.output.schema.json`.

use crate::{
    config::{Config, Setting},
    exit::Failure,
    text::note,
};
use serde::Serialize;
use std::path::Path;
use wtscope_core::{
    Base, Candidate, Name, Overlap, Overlaps, Overview, Problem, Repo, Scope, Stale, Summary,
    Touch, Worktree, clean,
};

/// Goes up when a field changes its meaning or goes away. New fields do not count.
const SCHEMA_VERSION: u32 = 1;
/// Ignored files and folders that are listed by name. All of them are counted.
const MAX_IGNORED: usize = 20;

#[derive(Serialize)]
struct Envelope<T> {
    schema_version: u32,
    kind: &'static str,
    #[serde(flatten)]
    body: T,
}

/// One line with the fields of `body` and what all kinds have.
pub(crate) fn render<T: Serialize>(kind: &'static str, body: T) -> String {
    let envelope = Envelope {
        schema_version: SCHEMA_VERSION,
        kind,
        body,
    };
    // Serializing plain structs of numbers and strings cannot fail.
    let mut out = serde_json::to_string(&envelope).unwrap_or_default();
    out.push('\n');
    out
}

/// A revision and its commit.
#[derive(Serialize)]
pub(crate) struct BaseBody {
    name: String,
    commit: String,
}

impl From<&Base> for BaseBody {
    fn from(base: &Base) -> Self {
        Self {
            name: base.name.to_string(),
            commit: base.id.clone(),
        }
    }
}

fn base(repo: &Repo) -> Option<BaseBody> {
    repo.base.as_ref().map(BaseBody::from)
}

/// What identifies a worktree.
#[derive(Serialize)]
struct Identity {
    path: String,
    branch: Option<String>,
    head: Option<String>,
    current: bool,
}

fn identity(repo: &Repo, index: usize) -> Identity {
    let worktree = repo.worktrees.get(index);
    let text = |name: Option<&Name>| name.map(ToString::to_string);
    Identity {
        path: text(worktree.map(|w| &w.path)).unwrap_or_default(),
        branch: text(worktree.and_then(|w| w.branch.as_ref())),
        head: worktree.and_then(|w| w.head.clone()),
        current: repo.current == Some(index),
    }
}

#[derive(Serialize)]
struct ProblemBody {
    path: Option<String>,
    message: String,
}

fn problems(repo: &Repo, problems: &[Problem]) -> Vec<ProblemBody> {
    let body = |problem: &Problem| ProblemBody {
        path: problem.worktree.map(|i| identity(repo, i).path),
        message: problem.error.to_string(),
    };
    problems.iter().map(body).collect()
}

#[derive(Serialize)]
struct OverlapsBody {
    complete: bool,
    base: Option<BaseBody>,
    overlap_count: usize,
    identical_count: usize,
    overlaps: Vec<OverlapBody>,
    problems: Vec<ProblemBody>,
    notes: Vec<String>,
}

#[derive(Serialize)]
struct OverlapBody {
    file: String,
    worktrees: Vec<TouchBody>,
}

#[derive(Serialize)]
struct TouchBody {
    #[serde(flatten)]
    worktree: Identity,
    states: Vec<&'static str>,
}

fn overlaps_body(repo: &Repo, overlaps: &Overlaps) -> OverlapsBody {
    let touch = |touch: &Touch| TouchBody {
        worktree: identity(repo, touch.worktree),
        states: touch.states(),
    };
    let overlap = |overlap: &Overlap| OverlapBody {
        file: overlap.file.to_string(),
        worktrees: overlap.touches.iter().map(touch).collect(),
    };
    OverlapsBody {
        complete: overlaps.is_complete(),
        base: base(repo),
        overlap_count: overlaps.files.len(),
        identical_count: overlaps.identical,
        overlaps: overlaps.files.iter().map(overlap).collect(),
        problems: problems(repo, &overlaps.problems),
        notes: note(repo, &overlaps.unfiltered).into_iter().collect(),
    }
}

pub(crate) fn overlaps(repo: &Repo, scope: &Scope, overlaps: &Overlaps) -> String {
    #[derive(Serialize)]
    struct Body {
        scope: &'static str,
        worktree_count: usize,
        #[serde(flatten)]
        overlaps: OverlapsBody,
    }
    let body = Body {
        scope: match scope {
            Scope::All => "all",
            Scope::Current => "current",
            Scope::Paths(_) => "paths",
        },
        worktree_count: repo.worktrees.iter().filter(|w| w.is_active()).count(),
        overlaps: overlaps_body(repo, overlaps),
    };
    render("overlaps", body)
}

#[derive(Serialize)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each is a field of the output"
)]
struct SummaryBody {
    #[serde(flatten)]
    identity: Identity,
    main: bool,
    detached: bool,
    bare: bool,
    missing: bool,
    locked: bool,
    lock_reason: Option<String>,
    in_progress: Option<&'static str>,
    ahead: Option<usize>,
    behind: Option<usize>,
    staged: Option<usize>,
    unstaged: Option<usize>,
    untracked: Option<usize>,
    conflicted: Option<usize>,
    overlap_count: usize,
}

pub(crate) fn overview(repo: &Repo, overview: &Overview) -> String {
    #[derive(Serialize)]
    struct Body {
        worktrees: Vec<SummaryBody>,
        #[serde(flatten)]
        overlaps: OverlapsBody,
    }
    let summary = |(i, (worktree, summary)): (usize, (&Worktree, &Summary))| {
        let counts = summary.counts;
        let reason = worktree.locked.as_ref().map(ToString::to_string);
        SummaryBody {
            identity: identity(repo, i),
            main: worktree.main,
            detached: worktree.detached,
            bare: worktree.bare,
            missing: worktree.missing,
            locked: worktree.locked.is_some(),
            lock_reason: reason.filter(|reason| !reason.is_empty()),
            in_progress: worktree.operation.map(wtscope_core::Operation::name),
            ahead: summary.ahead,
            behind: summary.behind,
            staged: counts.map(|c| c.staged),
            unstaged: counts.map(|c| c.unstaged),
            untracked: counts.map(|c| c.untracked),
            conflicted: counts.map(|c| c.conflicted),
            overlap_count: summary.overlaps,
        }
    };
    let worktrees = repo.worktrees.iter().zip(&overview.worktrees).enumerate();
    let body = Body {
        worktrees: worktrees.map(summary).collect(),
        overlaps: overlaps_body(repo, &overview.overlaps),
    };
    render("overview", body)
}

#[derive(Serialize)]
struct CandidateBody {
    #[serde(flatten)]
    identity: Identity,
    verdict: &'static str,
    safe_to_remove: bool,
    reasons: Vec<&'static str>,
    merged: Option<bool>,
    ahead: Option<usize>,
    changes_in_base: Option<bool>,
    dirty_count: Option<usize>,
    ignored_count: usize,
    ignored: Vec<String>,
    upstream_gone: bool,
    idle_days: Option<u64>,
    commands: Vec<Vec<String>>,
}

pub(crate) fn stale(repo: &Repo, stale: &Stale, days: u32) -> String {
    #[derive(Serialize)]
    struct Body {
        complete: bool,
        base: Option<BaseBody>,
        stale_days: u32,
        safe_count: usize,
        worktrees: Vec<CandidateBody>,
        problems: Vec<ProblemBody>,
        notes: Vec<String>,
    }
    let candidate = |c: &Candidate| CandidateBody {
        identity: identity(repo, c.worktree),
        verdict: c.reasons.first().map_or("safe_to_remove", |r| r.name()),
        safe_to_remove: c.is_safe(),
        reasons: c.reasons.iter().map(|r| r.name()).collect(),
        merged: c.merged,
        ahead: c.ahead,
        changes_in_base: c.changes_in_base,
        dirty_count: c.dirty,
        ignored_count: c.ignored.len(),
        ignored: c
            .ignored
            .iter()
            .take(MAX_IGNORED)
            .map(ToString::to_string)
            .collect(),
        upstream_gone: c.upstream_gone,
        idle_days: c.idle.map(|idle| idle.as_secs() / (24 * 60 * 60)),
        commands: c.commands.iter().map(|c| c.args().to_vec()).collect(),
    };
    let body = Body {
        complete: stale.problems.is_empty(),
        base: base(repo),
        stale_days: days,
        safe_count: stale.candidates.iter().filter(|c| c.is_safe()).count(),
        worktrees: stale.candidates.iter().map(candidate).collect(),
        problems: problems(repo, &stale.problems),
        notes: note(repo, &stale.unfiltered).into_iter().collect(),
    };
    render("stale", body)
}

pub(crate) fn config(config: &Config) -> String {
    #[derive(Serialize)]
    struct Body<'a> {
        settings: Settings<'a>,
        protected: Vec<Sourced<&'a str>>,
        user_file: Option<String>,
        repo_file: Option<String>,
    }
    #[derive(Serialize)]
    struct Settings<'a> {
        base: Sourced<&'a [String]>,
        stale_days: Sourced<u32>,
        max_lines: Sourced<usize>,
        timeout: Sourced<u64>,
    }
    #[derive(Serialize)]
    struct Sourced<T> {
        value: T,
        source: &'static str,
    }
    fn sourced<'a, T, U>(setting: &'a Setting<T>, value: impl Fn(&'a T) -> U) -> Sourced<U> {
        Sourced {
            value: value(&setting.value),
            source: setting.source.name(),
        }
    }
    let path = |path: &Path| Name::from(path).to_string();
    let protected = config.protected.iter();
    let body = Body {
        settings: Settings {
            base: sourced(&config.base, Vec::as_slice),
            stale_days: sourced(&config.stale_days, |n| *n),
            max_lines: sourced(&config.max_lines, |n| *n),
            timeout: sourced(&config.timeout, |n| *n),
        },
        protected: protected.map(|p| sourced(p, String::as_str)).collect(),
        user_file: config.user_file.as_deref().map(path),
        repo_file: config.repo_file.as_deref().map(path),
    };
    render("config", body)
}

pub(crate) fn failure(failure: &Failure) -> String {
    #[derive(Serialize)]
    struct Body {
        exit_code: u8,
        error: Reason,
    }
    #[derive(Serialize)]
    struct Reason {
        code: &'static str,
        message: String,
    }
    let body = Body {
        exit_code: failure.kind.code(),
        error: Reason {
            code: failure.kind.name(),
            message: clean(failure.message.as_bytes()).into_owned(),
        },
    };
    render("error", body)
}
