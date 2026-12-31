//! `wtscope merge-check`: would this merge without a conflict?

use crate::{
    args::Options,
    commands::root,
    config::Config,
    exit::{CONFLICT, Failure, Result},
    json::{BaseBody, render},
    output,
    text::{count, more},
};
use serde::Serialize;
use std::process::ExitCode;
use wtscope_core::{MergeCheck, short};

pub(crate) fn check(options: &Options) -> Result<ExitCode> {
    // No default: an answer about the wrong branch is a wrong answer.
    let base = options.base.as_deref().ok_or_else(|| {
        Failure::usage("merge-check needs --base <ref>, the branch that you want to merge into")
    })?;
    let head = options.head.as_deref().unwrap_or("HEAD");
    let root = root(options);
    let config = Config::load(&root, options)?;
    let check = MergeCheck::run(&root, base, head, config.timeout())?;
    output::print(&if options.json {
        json(&check)
    } else {
        text(&check, config.max_lines.value)
    });
    Ok(ExitCode::from(if check.clean { 0 } else { CONFLICT }))
}

/// What a reader has to know before trusting the answer.
fn notes(check: &MergeCheck) -> Vec<&'static str> {
    let moved = "the conflict is about a folder that was moved, not about a single file. git merge shows the details";
    let attributes = "Git before 2.41 cannot read .gitattributes without a checkout, so rules such as merge=union were not applied";
    let notes = [
        (!check.clean && check.conflicts.is_empty(), moved),
        (!check.attributes, attributes),
    ];
    let notes = notes.into_iter().filter(|(applies, _)| *applies);
    notes.map(|(_, note)| note).collect()
}

fn text(check: &MergeCheck, max_lines: usize) -> String {
    let verdict = if check.clean {
        "clean".to_owned()
    } else {
        format!("CONFLICT, {}", count(check.conflicts.len(), "file"))
    };
    let mut out = format!(
        "{verdict}, {} {} into {} {}, merge base {}\n",
        check.head.name,
        short(&check.head.id),
        check.base.name,
        short(&check.base.id),
        short(&check.merge_base),
    );
    let shown = check.conflicts.iter().take(max_lines);
    out.extend(shown.map(|file| format!("{file}\n")));
    out.push_str(&more(check.conflicts.len(), max_lines));
    out.extend(notes(check).iter().map(|note| format!("note {note}\n")));
    out
}

fn json(check: &MergeCheck) -> String {
    #[derive(Serialize)]
    struct Body {
        clean: bool,
        base: BaseBody,
        head: BaseBody,
        merge_base: String,
        conflict_count: usize,
        conflicts: Vec<String>,
        notes: Vec<&'static str>,
    }
    let body = Body {
        clean: check.clean,
        base: (&check.base).into(),
        head: (&check.head).into(),
        merge_base: check.merge_base.clone(),
        conflict_count: check.conflicts.len(),
        conflicts: check.conflicts.iter().map(ToString::to_string).collect(),
        notes: notes(check),
    };
    render("merge-check", body)
}
