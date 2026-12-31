//! `wtscope identity`: is this the right name and the right account for this repository?

use crate::{
    args::Options,
    commands::root,
    config::Config,
    exit::{MISMATCH, Result},
    json::render,
    output,
    text::{count, table},
};
use serde::Serialize;
use std::process::ExitCode;
use wtscope_core::{Expected, Identity, Mismatch, Name, Remote};

pub(crate) fn check(options: &Options) -> Result<ExitCode> {
    let root = root(options);
    let config = Config::load(&root, options)?;
    let identity = Identity::inspect(&root, config.timeout())?;
    let expected = Expected {
        owner: options.expect_owner.clone(),
        email: options.expect_email.clone(),
        gh_user: options.expect_gh_user.clone(),
    };
    let mismatches = identity.mismatches(&expected);
    let warnings = warnings(&identity, &expected);
    output::print(&if options.json {
        json(&identity, &mismatches, warnings)
    } else {
        text(&identity, &mismatches, &warnings)
    });
    let is_ok = mismatches.is_empty();
    Ok(ExitCode::from(if is_ok { 0 } else { MISMATCH }))
}

/// What may lead to a surprise without being wrong.
fn warnings(identity: &Identity, expected: &Expected) -> Vec<String> {
    let mut out = Vec::new();
    for thing in &identity.overrides {
        out.push(match &thing.email {
            Some(email) => format!("{} is set to {email}, which beats user.email", thing.name),
            None => format!("{} is set, which beats user.name", thing.name),
        });
    }
    for name in &identity.token_variables {
        out.push(format!(
            "{name} is set, which beats the account that gh is logged in with"
        ));
    }
    if identity.local_credential_helper {
        out.push(
            "this repository has a credential helper of its own, so git may push with another account than gh"
                .to_owned(),
        );
    }
    if identity.origin.is_none() {
        out.push("there is no remote named origin".to_owned());
    }
    for to in identity.destinations() {
        out.extend(about_address(to, expected.gh_user.is_some()));
    }
    if let Err(why) = &identity.gh_user {
        out.push(format!("{why}, so its account was not compared"));
    }
    out
}

/// `is_compared` says that the account of `gh` counts, whatever the address is.
fn about_address(to: &Remote, is_compared: bool) -> Option<String> {
    let text = match (&to.url, &to.owner, &to.host) {
        (None, ..) => {
            "the address of origin is not shown, because it is unclear where a password in it would end"
        }
        (Some(_), ..) if to.redacted => {
            "the address of origin contains a user name, a password or a query, which is not shown"
        }
        (Some(_), None, _) => "the address of origin does not tell who owns the repository",
        // Without a dot, it is most likely from ~/.ssh/config.
        (_, _, Some(host))
            if !is_compared && !to.is_github() && !host.as_bytes().contains(&b'.') =>
        {
            return Some(format!(
                "{host} may be another name for github.com, but the account of gh was not compared"
            ));
        }
        _ => return None,
    };
    Some(text.to_owned())
}

fn show(name: Option<&Name>) -> String {
    name.map_or_else(|| "-".to_owned(), ToString::to_string)
}

fn text(identity: &Identity, mismatches: &[Mismatch], warnings: &[String]) -> String {
    let mut out = if mismatches.is_empty() {
        "ok\n".to_owned()
    } else {
        format!("MISMATCH, {}\n", count(mismatches.len(), "problem"))
    };
    let user = format!(
        "{} <{}>",
        show(identity.user_name.as_ref()),
        show(identity.user_email.as_ref())
    );
    let scope = identity.email_scope.as_ref();
    let row = |name: &str, value: String, more: String| vec![name.to_owned(), value, more];
    let remote = |name: &str, remote: &Remote| {
        let place = remote.owner.as_ref().zip(remote.repo.as_ref());
        let place = place.map_or_else(|| "-".to_owned(), |(owner, repo)| format!("{owner}/{repo}"));
        row(name, place, show(remote.url.as_ref()))
    };
    let mut rows = vec![row(
        "user",
        user,
        scope.map_or_else(String::new, |scope| format!("({scope})")),
    )];
    rows.extend(identity.origin.iter().map(|to| remote("origin", to)));
    rows.extend(identity.push.iter().map(|to| remote("push", to)));
    let gh_user = show(identity.gh_user.as_ref().ok());
    rows.push(row("gh", gh_user, String::new()));
    out.push_str(&table(&rows));
    out.extend(mismatches.iter().map(|m| format!("! {m}\n")));
    out.extend(warnings.iter().map(|w| format!("warning {w}\n")));
    out
}

fn json(identity: &Identity, mismatches: &[Mismatch], warnings: Vec<String>) -> String {
    #[derive(Serialize)]
    struct Body {
        ok: bool,
        user_name: Option<String>,
        user_email: Option<String>,
        user_email_scope: Option<String>,
        origin_url: Option<String>,
        origin_host: Option<String>,
        origin_owner: Option<String>,
        origin_repo: Option<String>,
        push_urls: Vec<Option<String>>,
        gh_user: Option<String>,
        local_credential_helper: bool,
        overrides: Vec<OverrideBody>,
        mismatches: Vec<MismatchBody>,
        warnings: Vec<String>,
    }
    #[derive(Serialize)]
    struct OverrideBody {
        name: String,
        email: Option<String>,
    }
    #[derive(Serialize)]
    struct MismatchBody {
        code: &'static str,
        message: String,
    }
    let text = |name: Option<&Name>| name.map(ToString::to_string);
    let origin = identity.origin.as_ref();
    let people = identity.overrides.iter().map(|thing| OverrideBody {
        name: thing.name.to_string(),
        email: text(thing.email.as_ref()),
    });
    let tokens = identity.token_variables.iter().map(|name| OverrideBody {
        name: (*name).to_owned(),
        email: None,
    });
    let mismatch = |mismatch: &Mismatch| MismatchBody {
        code: mismatch.name(),
        message: mismatch.to_string(),
    };
    let body = Body {
        ok: mismatches.is_empty(),
        user_name: text(identity.user_name.as_ref()),
        user_email: text(identity.user_email.as_ref()),
        user_email_scope: text(identity.email_scope.as_ref()),
        origin_url: text(origin.and_then(|o| o.url.as_ref())),
        origin_host: text(origin.and_then(|o| o.host.as_ref())),
        origin_owner: text(origin.and_then(|o| o.owner.as_ref())),
        origin_repo: text(origin.and_then(|o| o.repo.as_ref())),
        push_urls: identity
            .push
            .iter()
            .map(|to| text(to.url.as_ref()))
            .collect(),
        gh_user: text(identity.gh_user.as_ref().ok()),
        local_credential_helper: identity.local_credential_helper,
        overrides: people.chain(tokens).collect(),
        mismatches: mismatches.iter().map(mismatch).collect(),
        warnings,
    };
    render("identity", body)
}
