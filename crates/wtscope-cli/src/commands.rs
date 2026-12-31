//! What each subcommand does.

use crate::{
    args::Options,
    config::Config,
    exit::{INCOMPLETE, OVERLAP, Result},
    json, output, text,
};
use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};
use wtscope_core::{Name, Overlaps, Policy, Query, Repo, Scope};

/// The settings, and the repository that they were read for.
fn open(options: &Options) -> Result<(Config, Repo)> {
    let root = root(options);
    let config = Config::load(&root, options)?;
    let repo = Repo::discover(&Query {
        root,
        base: config.base_choice(),
        timeout: config.timeout(),
    })?;
    Ok((config, repo))
}

/// The folder that all of it is about.
pub(crate) fn root(options: &Options) -> PathBuf {
    options.root.clone().unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn overview(options: &Options) -> Result<ExitCode> {
    let (config, repo) = open(options)?;
    let overview = repo.overview();
    output::print(&if options.json {
        json::overview(&repo, &overview)
    } else {
        text::overview(&repo, &overview, config.max_lines.value)
    });
    Ok(ExitCode::SUCCESS)
}

pub(crate) fn overlaps(options: &Options, scope: &Scope, gate: bool) -> Result<ExitCode> {
    let (config, repo) = open(options)?;
    let overlaps = repo.overlaps(scope)?;
    output::print(&if options.json {
        json::overlaps(&repo, scope, &overlaps)
    } else {
        text::overlaps(&repo, &overlaps, config.max_lines.value)
    });
    Ok(ExitCode::from(if gate { verdict(&overlaps) } else { 0 }))
}

/// An overlap that was found is certain, whatever could not be inspected. "None" is only certain
/// if everything was.
fn verdict(overlaps: &Overlaps) -> u8 {
    match (overlaps.files.is_empty(), overlaps.is_complete()) {
        (false, _) => OVERLAP,
        (true, false) => INCOMPLETE,
        (true, true) => 0,
    }
}

pub(crate) fn stale(options: &Options) -> Result<ExitCode> {
    let (config, repo) = open(options)?;
    let policy = Policy {
        protected: config.protected.iter().map(|p| p.value.clone()).collect(),
        min_age: config.min_age(),
        command_folder: options.root.as_ref().map(|_| main_folder(&repo)),
    };
    let stale = repo.stale(&policy)?;
    output::print(&if options.json {
        json::stale(&repo, &stale, config.stale_days.value)
    } else {
        text::stale(&repo, &stale, config.max_lines.value)
    });
    Ok(ExitCode::SUCCESS)
}

/// Where to run commands if you may be somewhere else: a folder that no cleanup removes.
fn main_folder(repo: &Repo) -> Name {
    let main = repo.worktrees.first().filter(|w| !w.missing);
    main.map_or_else(|| Name::from(repo.common_dir()), |w| w.path.clone())
}

pub(crate) fn config(options: &Options) -> Result<ExitCode> {
    let root: &Path = &root(options);
    let config = Config::load(root, options)?;
    output::print(&if options.json {
        json::config(&config)
    } else {
        text::config(&config)
    });
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wtscope_core::{Error, Overlap, Problem};

    #[test]
    fn the_gate_only_opens_if_everything_was_inspected() {
        let files = vec![Overlap {
            file: "a".into(),
            touches: Vec::new(),
        }];
        let problems = vec![Problem {
            worktree: None,
            error: Error::NoWorktree,
        }];
        for (files, problems, want) in [
            (vec![], vec![], 0),
            (vec![], problems.clone(), 2),
            (files.clone(), vec![], 1),
            (files, problems, 1),
        ] {
            let overlaps = Overlaps {
                files,
                problems,
                ..Overlaps::default()
            };
            assert_eq!(verdict(&overlaps), want);
        }
    }
}
