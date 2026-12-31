//! Who would commit and push from a worktree, and whether that is who it should be.

use crate::{
    Name, NoAccount, Remote, Result, gh,
    git::{Filters, Git, success},
    pool::join,
    repo::Folders,
};
use std::{env, ffi::OsStr, fmt, os::unix::ffi::OsStrExt, path::Path, thread, time::Duration};

/// Everything in the configuration that ends up as a name or an address in a commit.
const PEOPLE: &str = r"^(user|author|committer)\.(name|email)$";
/// Also those for one address, such as `credential.https://example.com.helper`.
const HELPERS: &str = r"^credential\.(.*\.)?helper$";

/// Variables that decide who is in a commit, whatever the configuration says.
const PEOPLE_VARIABLES: [&str; 4] = [
    "GIT_AUTHOR_NAME",
    "GIT_AUTHOR_EMAIL",
    "GIT_COMMITTER_NAME",
    "GIT_COMMITTER_EMAIL",
];
/// Variables that `gh` prefers to the account that it is logged in with.
const TOKEN_VARIABLES: [&str; 2] = ["GH_TOKEN", "GITHUB_TOKEN"];

/// The names and accounts that Git and `gh` would use in a folder. No password or token is in
/// here, only whether there is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// `user.name`, as it applies to this folder.
    pub user_name: Option<Name>,
    /// `user.email`, as it applies to this folder.
    pub user_email: Option<Name>,
    /// Where `user_email` is set: `local`, `worktree`, `global`, `system` or `command`.
    pub email_scope: Option<Name>,
    /// Whatever is used instead of these two.
    pub overrides: Vec<Override>,
    /// The remote `origin`.
    pub origin: Option<Remote>,
    /// Where a push to `origin` goes, if that is somewhere else.
    pub push: Vec<Remote>,
    /// The active account of `gh` on github.com.
    pub gh_user: std::result::Result<Name, NoAccount>,
    /// `GH_TOKEN` and `GITHUB_TOKEN`, if they are set.
    pub token_variables: Vec<&'static str>,
    /// The repository has a credential helper of its own. Which one is nobody's business.
    pub local_credential_helper: bool,
}

/// Something that takes the place of `user.name` or `user.email` in a commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Override {
    /// The variable or setting, such as `GIT_AUTHOR_EMAIL` or `author.email`.
    pub name: Name,
    /// The address, if it is one.
    pub email: Option<Name>,
}

/// Who it should be. `None` accepts everybody.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Expected {
    /// The owner of the repository that is pushed to.
    pub owner: Option<String>,
    /// The address in every commit.
    pub email: Option<String>,
    /// The account of `gh`. It takes the place of the owner, which is somebody else in a repository
    /// of an organization. An unknown account is then a mismatch.
    pub gh_user: Option<String>,
}

/// A reason not to commit or push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mismatch {
    /// `user.name` is not set.
    NoName,
    /// `user.email` is not set.
    NoEmail,
    /// Commits would get another address.
    Email {
        /// The setting or variable that it comes from.
        source: Name,
        /// The address.
        found: Name,
        /// The address that was expected.
        expected: String,
    },
    /// The repository belongs to somebody else.
    Owner {
        /// `None` if there is no `origin`, or if its address does not tell.
        found: Option<Name>,
        /// The owner that was expected.
        expected: String,
    },
    /// `gh` works for somebody else than the owner of the repository on GitHub.
    GhUser {
        /// The account of `gh`.
        user: Name,
        /// The owner of the repository.
        owner: Name,
    },
    /// `gh` does not work for the expected account.
    Account {
        /// The account of `gh`, or why there is none.
        found: std::result::Result<Name, NoAccount>,
        /// The account that was expected.
        expected: String,
    },
}

impl Identity {
    /// Asks Git and `gh`. Changes nothing. `gh` uses the network, for at most ten seconds.
    ///
    /// # Errors
    ///
    /// If `root` is not in a repository, or if Git cannot be run. A missing or silent `gh` is not
    /// an error.
    pub fn inspect(root: &Path, timeout: Duration) -> Result<Self> {
        let git = Git::find(timeout)?;
        let (folders, people, helpers, origin, push, gh_user) = thread::scope(|scope| {
            let folders = scope.spawn(|| Folders::find(&git, root));
            let people = scope.spawn(|| settings(&git, root, &["--get-regexp", PEOPLE]));
            // Only the names: a helper can be a command with a password in it.
            let helpers =
                scope.spawn(|| settings(&git, root, &["--name-only", "--get-regexp", HELPERS]));
            let origin = scope.spawn(|| addresses(&git, root, &["origin"]));
            let push = scope.spawn(|| addresses(&git, root, &["--push", "--all", "origin"]));
            let gh_user = gh::account(timeout);
            (
                join(folders),
                join(people),
                join(helpers),
                join(origin),
                join(push),
                gh_user,
            )
        });
        // Git answers most of this outside of a repository too, which would hide a wrong folder.
        folders?;
        let (people, helpers, origin, push) = (people?, helpers?, origin?, push?);
        // Later files win. An empty value counts as none, to Git as well.
        let last = |key: &str| {
            let mut found = people.iter().rev();
            found
                .find(|s| s.key == key.as_bytes())
                .filter(|s| !s.value.is_empty())
        };
        let email = last("user.email");
        let from_config = [
            "author.name",
            "author.email",
            "committer.name",
            "committer.email",
        ]
        .into_iter()
        .filter_map(|key| last(key).map(|setting| Override::new(key, &setting.value)));
        let from_environment = PEOPLE_VARIABLES.into_iter().filter_map(|name| {
            env::var_os(name).map(|value| Override::new(name, value.as_bytes()))
        });
        let is_local = |s: &Setting| matches!(&*s.scope, b"local" | b"worktree");
        let is_set = |name: &&str| env::var_os(name).is_some_and(|value| !value.is_empty());
        Ok(Self {
            user_name: last("user.name").map(|s| Name::from(&*s.value)),
            user_email: email.map(|s| Name::from(&*s.value)),
            email_scope: email.map(|s| Name::from(&*s.scope)),
            overrides: from_environment.chain(from_config).collect(),
            push: if push == origin {
                Vec::new()
            } else {
                push.iter().map(|url| Remote::parse(url)).collect()
            },
            origin: origin.first().map(|url| Remote::parse(url)),
            gh_user,
            token_variables: TOKEN_VARIABLES.into_iter().filter(is_set).collect(),
            local_credential_helper: helpers.iter().any(is_local),
        })
    }

    /// Where a push to `origin` goes.
    pub fn destinations(&self) -> impl Iterator<Item = &Remote> {
        let origin = self.origin.iter().filter(|_| self.push.is_empty());
        origin.chain(&self.push)
    }

    /// Every reason not to commit or push. Empty if all is well.
    ///
    /// The owner of a repository on GitHub has to be the account of `gh`, unless that is unknown.
    /// For a repository of an organization, that is never the case, so name the account in
    /// [`Expected::gh_user`]. Then only that one will do, wherever the repository is.
    #[must_use]
    pub fn mismatches(&self, expected: &Expected) -> Vec<Mismatch> {
        let mut found = Vec::new();
        if self.user_name.is_none() {
            found.push(Mismatch::NoName);
        }
        if self.user_email.is_none() {
            found.push(Mismatch::NoEmail);
        }
        if let Some(want) = &expected.email {
            let user = self
                .user_email
                .iter()
                .map(|email| (Name::from("user.email"), email));
            let others = self.overrides.iter();
            let others = others.filter_map(|o| Some((o.name.clone(), o.email.as_ref()?)));
            let wrong = user
                .chain(others)
                .filter(|(_, email)| email.as_bytes() != want.as_bytes());
            found.extend(wrong.map(|(source, email)| Mismatch::Email {
                source,
                found: email.clone(),
                expected: want.clone(),
            }));
        }
        // GitHub does not tell large letters from small ones.
        let same = |a: &[u8], b: &[u8]| a.eq_ignore_ascii_case(b);
        if let Some(want) = &expected.owner {
            let mut owners: Vec<_> = self.destinations().map(|to| to.owner.clone()).collect();
            if owners.is_empty() {
                owners.push(None);
            }
            owners.retain(|owner| {
                !owner
                    .as_ref()
                    .is_some_and(|owner| same(owner.as_bytes(), want.as_bytes()))
            });
            found.extend(owners.into_iter().map(|owner| Mismatch::Owner {
                found: owner,
                expected: want.clone(),
            }));
        }
        if let Some(want) = &expected.gh_user {
            let is_it = |user: &Name| same(user.as_bytes(), want.as_bytes());
            if !self.gh_user.as_ref().is_ok_and(is_it) {
                found.push(Mismatch::Account {
                    found: self.gh_user.clone(),
                    expected: want.clone(),
                });
            }
        } else if let Ok(user) = &self.gh_user {
            let on_github = self.destinations().filter(|to| to.is_github());
            let owners = on_github.filter_map(|to| to.owner.as_ref());
            let wrong = owners.filter(|owner| !same(owner.as_bytes(), user.as_bytes()));
            found.extend(wrong.map(|owner| Mismatch::GhUser {
                user: user.clone(),
                owner: owner.clone(),
            }));
        }
        found.dedup();
        found
    }
}

impl Override {
    /// Only an address is kept.
    fn new(name: &str, value: &[u8]) -> Self {
        let is_email = name.to_ascii_lowercase().ends_with("email");
        Self {
            name: Name::from(name),
            email: is_email.then(|| Name::from(value)),
        }
    }
}

impl Mismatch {
    /// The name used in JSON.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NoName => "no_name",
            Self::NoEmail => "no_email",
            Self::Email { .. } => "email",
            Self::Owner { .. } => "owner",
            Self::GhUser { .. } | Self::Account { .. } => "gh_user",
        }
    }
}

impl fmt::Display for Mismatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoName => f.write_str("user.name is not set"),
            Self::NoEmail => f.write_str("user.email is not set"),
            Self::Email {
                source,
                found,
                expected,
            } => write!(f, "{source} is {found}, not {}", Name::from(&**expected)),
            Self::Owner { found, expected } => {
                let expected = Name::from(&**expected);
                match found {
                    Some(found) => write!(f, "origin belongs to {found}, not to {expected}"),
                    None => write!(f, "origin does not tell its owner, expected {expected}"),
                }
            }
            Self::GhUser { user, owner } => {
                write!(
                    f,
                    "gh is logged in as {user}, but origin belongs to {owner}"
                )
            }
            Self::Account { found, expected } => {
                let expected = Name::from(&**expected);
                match found {
                    Ok(user) => write!(f, "gh is logged in as {user}, not as {expected}"),
                    Err(why) => write!(f, "{why}, expected {expected}"),
                }
            }
        }
    }
}

/// One line of `git config --show-scope`.
struct Setting {
    scope: Vec<u8>,
    key: Vec<u8>,
    /// Empty if only names were asked for.
    value: Vec<u8>,
}

fn settings(git: &Git, root: &Path, which: &[&str]) -> Result<Vec<Setting>> {
    let args = [&["config", "-z", "--show-scope"], which].concat();
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let done = git.finish(root, &Filters::default(), &args, Vec::new())?;
    if done.code == Some(1) && done.stdout.is_empty() {
        return Ok(Vec::new());
    }
    let output = success(&args, done)?;
    let fields: Vec<&[u8]> = output.split(|b| *b == 0).collect();
    let pairs = fields.as_chunks().0.iter().filter_map(|[scope, entry]| {
        let mut entry = entry.splitn(2, |b| *b == b'\n');
        Some(Setting {
            scope: scope.to_vec(),
            key: entry.next()?.to_vec(),
            value: entry.next().unwrap_or_default().to_vec(),
        })
    });
    Ok(pairs.collect())
}

/// What `git remote get-url` prints, credentials included. Empty if there is no such remote.
fn addresses(git: &Git, root: &Path, which: &[&str]) -> Result<Vec<Vec<u8>>> {
    let args = [&["remote", "get-url"], which].concat();
    let args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let done = git.finish(root, &Filters::default(), &args, Vec::new())?;
    if done.code == Some(2) && done.stdout.is_empty() {
        return Ok(Vec::new());
    }
    let output = success(&args, done)?;
    let lines = output
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty());
    Ok(lines.map(<[u8]>::to_vec).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(url: &str, gh_user: &str) -> Identity {
        Identity {
            user_name: Some("Test".into()),
            user_email: Some("test@example.com".into()),
            email_scope: Some("local".into()),
            overrides: Vec::new(),
            origin: Some(Remote::parse(url.as_bytes())),
            push: Vec::new(),
            gh_user: Ok(gh_user.into()),
            token_variables: Vec::new(),
            local_credential_helper: false,
        }
    }

    fn names(identity: &Identity, owner: Option<&str>, email: Option<&str>) -> String {
        let expected = Expected {
            owner: owner.map(str::to_owned),
            email: email.map(str::to_owned),
            gh_user: None,
        };
        let found = identity.mismatches(&expected);
        let names: Vec<_> = found.iter().map(Mismatch::name).collect();
        names.join(" ")
    }

    #[test]
    fn the_account_has_to_own_the_repository_on_github() {
        let mut who = identity("https://github.com/Acme/shop", "acme");
        assert_eq!(names(&who, Some("ACME"), Some("test@example.com")), "");
        assert_eq!(names(&who, Some("other"), None), "owner");
        who.gh_user = Ok("octocat".into());
        assert_eq!(names(&who, Some("acme"), None), "gh_user");
        who.gh_user = Err(NoAccount::LoggedOut);
        assert_eq!(names(&who, None, None), "");
        let elsewhere = identity("https://gitlab.com/acme/shop", "octocat");
        assert_eq!(names(&elsewhere, None, None), "");
    }

    #[test]
    fn an_expected_account_takes_the_place_of_the_owner() {
        let messages = |who: &Identity, account: &str| {
            let found = who.mismatches(&Expected {
                owner: Some("acme-org".into()),
                gh_user: Some(account.into()),
                ..Expected::default()
            });
            let codes = found.iter().map(|m| format!("{}: {m}", m.name()));
            codes.collect::<Vec<_>>().join("\n")
        };
        let mut who = identity("https://github.com/acme-org/shop", "Alice");
        assert_eq!(messages(&who, "alice"), "");
        let want = "gh_user: gh is logged in as Alice, not as bob";
        assert_eq!(messages(&who, "bob"), want);
        // Not even the owner will do, and it does not matter where the repository is.
        who.gh_user = Ok("acme-org".into());
        let want = "gh_user: gh is logged in as acme-org, not as alice";
        assert_eq!(messages(&who, "alice"), want);
        who.origin = Some(Remote::parse(b"https://gitlab.com/acme-org/shop"));
        assert_eq!(messages(&who, "alice"), want);
        for (why, want) in [
            (NoAccount::NotInstalled, "gh is not installed"),
            (
                NoAccount::LoggedOut,
                "gh has no active account on github.com",
            ),
            (NoAccount::NoAnswer, "gh did not answer"),
        ] {
            who.gh_user = Err(why);
            let want = format!("gh_user: {want}, expected alice");
            assert_eq!(messages(&who, "alice"), want);
        }
    }

    #[test]
    fn what_counts_is_where_a_push_goes() {
        let mut who = identity("https://github.com/upstream/shop", "acme");
        assert_eq!(names(&who, None, None), "gh_user");
        who.push = vec![Remote::parse(b"git@github.com:acme/shop.git")];
        assert_eq!(names(&who, Some("acme"), None), "");
        who.push.push(Remote::parse(b"/mnt/copy"));
        assert_eq!(names(&who, Some("acme"), None), "owner");
    }

    #[test]
    fn an_expected_address_has_to_be_in_every_commit() {
        let mut who = identity("/srv/shop", "acme");
        who.overrides = vec![
            Override::new("GIT_AUTHOR_NAME", b"somebody"),
            Override::new("GIT_AUTHOR_EMAIL", b"other@example.com"),
        ];
        assert_eq!(who.overrides.first().unwrap().email, None);
        assert_eq!(names(&who, None, None), "");
        assert_eq!(names(&who, None, Some("test@example.com")), "email");
        who.user_email = None;
        assert_eq!(names(&who, None, Some("other@example.com")), "no_email");
        who.origin = None;
        who.user_name = None;
        assert_eq!(names(&who, Some("acme"), None), "no_name no_email owner");
    }
}
