//! Where a remote points, without the credentials that its URL may contain.

use crate::{Name, clean};

/// The address of a remote. Whoever wrote it may have put a password or a token in it, so only the
/// parts that cannot be one are kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// The address without user name, password and query. `None` if it is not clear where they end.
    pub url: Option<Name>,
    /// Something was taken out of `url`.
    pub redacted: bool,
    /// In small letters. `None` for a local folder.
    pub host: Option<Name>,
    /// The user or organization. `None` if the address does not look like `host/owner/repo`.
    pub owner: Option<Name>,
    /// Without `.git`. On hosts with nested groups, it includes the inner ones: `group/repo`.
    pub repo: Option<Name>,
}

/// An address in its parts. Nothing has been checked yet.
struct Parts<'a> {
    /// `https://`, or nothing in `host:path`.
    scheme: &'a str,
    /// Everything before the last `@` of the authority.
    user: Option<&'a str>,
    /// With the port, if there is one.
    host: &'a str,
    /// The `/` or `:` between host and path.
    separator: &'a str,
    path: &'a str,
    /// From the first `?` or `#` on.
    query: &'a str,
}

impl<'a> Parts<'a> {
    fn of(url: &'a str) -> Self {
        let user_and_host = |authority: &'a str| match authority.rsplit_once('@') {
            Some((user, host)) => (Some(user), host),
            None => (None, authority),
        };
        if let Some(start) = url.find("://").map(|at| at + 3) {
            let (scheme, rest) = url.split_at(start);
            let end = rest.find(['?', '#']).unwrap_or(rest.len());
            let (rest, query) = rest.split_at(end);
            let end = rest.find('/').unwrap_or(rest.len());
            let (authority, path) = rest.split_at(end);
            let (user, host) = user_and_host(authority);
            return Self {
                scheme,
                user,
                host,
                separator: "",
                path,
                query,
            };
        }
        // A slash before the colon makes it a local folder, to Git as well.
        let remote = url.split_once(':').filter(|(host, _)| !host.contains('/'));
        let (user, host) = remote.map_or((None, ""), |(authority, _)| user_and_host(authority));
        Self {
            scheme: "",
            user,
            host,
            separator: if remote.is_some() { ":" } else { "" },
            path: remote.map_or(url, |(_, path)| path),
            query: "",
        }
    }

    /// Whether every part is what it seems to be. A password with a `/`, `?` or `#` in it ends the
    /// authority too early, and a piece of it would look like a host or an owner.
    fn is_clear(&self) -> bool {
        let is_scheme = |c: char| c.is_ascii_alphanumeric() || "+-.".contains(c);
        let scheme = self.scheme.strip_suffix("://").unwrap_or_default();
        let (host, port) = self.host_and_port();
        let is_host = |c: char| c.is_ascii_alphanumeric() || "-._[]:".contains(c);
        let has_at = |text: &str| text.contains('@') || text.contains("%40");
        scheme.chars().all(is_scheme)
            && host.chars().all(is_host)
            && (host.starts_with('[') || !host.contains(':'))
            && port.chars().all(|c| c.is_ascii_digit())
            && !has_at(self.path)
            && !has_at(self.query)
            // `ext::sh -c ...` and other helpers.
            && !(self.separator == ":" && self.path.starts_with(':'))
    }

    fn host_and_port(&self) -> (&'a str, &'a str) {
        match self.host.rsplit_once(':') {
            // The colons of `[::1]` are not followed by a port.
            Some((host, port)) if !port.ends_with(']') => (host, port),
            _ => (self.host, ""),
        }
    }

    /// Owner and repository.
    fn place(&self) -> Option<[Name; 2]> {
        if self.host.is_empty() {
            return None;
        }
        let path = self.path.trim_matches('/');
        let path = path.strip_suffix(".git").unwrap_or(path);
        let (owner, repo) = path.split_once('/')?;
        let is_plain = |part: &str| {
            let is_plain = |c: char| c.is_ascii_alphanumeric() || "-._~+".contains(c);
            part.contains(|c| c != '.') && part.chars().all(is_plain)
        };
        (is_plain(owner) && repo.split('/').all(is_plain)).then(|| [owner, repo].map(Name::from))
    }
}

impl Remote {
    pub(crate) fn parse(url: &[u8]) -> Self {
        let url = clean(url);
        let parts = Parts::of(&url);
        if !parts.is_clear() {
            return Self {
                url: None,
                redacted: true,
                host: None,
                owner: None,
                repo: None,
            };
        }
        // The user name that every Git server has is not a secret, and SSH needs it.
        let user = parts.user.filter(|user| *user == "git");
        let at = if user.is_some() { "@" } else { "" };
        let shown = [
            parts.scheme,
            user.unwrap_or_default(),
            at,
            parts.host,
            parts.separator,
            parts.path,
        ];
        let host = parts.host_and_port().0.to_ascii_lowercase();
        let (owner, repo) = parts.place().map(|[owner, repo]| (owner, repo)).unzip();
        Self {
            url: Some(Name::from(shown.concat().as_str())),
            redacted: parts.user != user || !parts.query.is_empty(),
            host: (!host.is_empty()).then(|| Name::from(&*host)),
            owner,
            repo,
        }
    }

    /// Whether this is on github.com. That includes the usual names in `~/.ssh/config` for a
    /// second account, such as `github.com-work`, `github-work` and `work-github`.
    #[must_use]
    pub fn is_github(&self) -> bool {
        let host = self.host.as_ref().map(ToString::to_string);
        host.is_some_and(|host| {
            matches!(&*host, "github.com" | "www.github.com" | "ssh.github.com")
                || host.starts_with("github.com-")
                || (host.contains("github") && !host.contains('.'))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: Option<&Name>) -> String {
        name.map_or_else(|| "-".to_owned(), ToString::to_string)
    }

    // In the next two, `H` is the host and `~` is an `@`, so that no scanner takes them for real.
    #[test]
    fn every_way_to_write_the_same_repository() {
        for (url, shown, redacted) in [
            ("https://H/Own/my.repo", "https://H/Own/my.repo", false),
            ("https://H/Own/my.repo.git", "", false),
            ("https://H/Own/my.repo/", "", false),
            ("https://H:443/Own/my.repo.git", "", false),
            ("git://H/Own/my.repo.git", "", false),
            ("ssh://git~H/Own/my.repo.git", "", false),
            ("ssh://git~H:22/Own/my.repo.git", "", false),
            ("git~H:Own/my.repo.git", "", false),
            ("git~H:/Own/my.repo", "", false),
            ("H:Own/my.repo", "", false),
            ("me~H:Own/my.repo", "H:Own/my.repo", true),
            (
                "https://SECRET~H/Own/my.repo",
                "https://H/Own/my.repo",
                true,
            ),
            (
                "https://me:SECRET~H/Own/my.repo",
                "https://H/Own/my.repo",
                true,
            ),
            (
                "https://git:SECRET~H/Own/my.repo",
                "https://H/Own/my.repo",
                true,
            ),
            (
                "https://me:SEC~RET~H/Own/my.repo",
                "https://H/Own/my.repo",
                true,
            ),
            (
                "https://H/Own/my.repo?key=SECRET",
                "https://H/Own/my.repo",
                true,
            ),
            (
                "https://H/Own/my.repo#SECRET",
                "https://H/Own/my.repo",
                true,
            ),
        ] {
            let url = url.replace('H', "GitHub.com").replace('~', "@");
            let shown = shown.replace('H', "GitHub.com").replace('~', "@");
            let remote = Remote::parse(url.as_bytes());
            let want = if shown.is_empty() { &url } else { &shown };
            assert_eq!(&text(remote.url.as_ref()), want);
            assert_eq!(remote.redacted, redacted, "{url}");
            let place = [&remote.host, &remote.owner, &remote.repo].map(|n| text(n.as_ref()));
            assert_eq!(place, ["github.com", "Own", "my.repo"], "{url}");
            assert!(remote.is_github());
        }
        let nested = Remote::parse(b"git@gitlab.com:a/b/c.git");
        assert_eq!(
            (text(nested.owner.as_ref()), text(nested.repo.as_ref())),
            ("a".into(), "b/c".into())
        );
    }

    #[test]
    fn a_password_that_breaks_the_url_is_not_shown_in_part() {
        for url in [
            "https://me:SEC/RET~H/o/r",
            "https://me:1/SECRET~H/o/r",
            "https://me:1?SECRET~H/o/r",
            "https://me:1#SECRET~H/o/r",
            "https://SEC/RET:x~H/o/r",
            "https://me%3ASECRET%40H/o/r",
            "https://H/me:SECRET%40H/o/r",
            "https://me:SECRET/o/r",
            "me:SECRET~H:o/r",
            "me:SEC/RET~H:o/r",
            "ext::sh -c SECRET",
            "ext::https://SECRET/o/r",
            "helper::https://me:SECRET~H/o/r",
        ] {
            let url = url.replace('H', "h.com").replace('~', "@");
            let remote = Remote::parse(url.as_bytes());
            assert_eq!(remote.url, None, "{url}");
            assert!(remote.redacted && remote.owner.is_none() && !remote.is_github());
            assert!(!format!("{remote:?}").contains("SEC"), "{remote:?}");
        }
    }

    #[test]
    fn addresses_without_an_owner() {
        for url in [
            "/srv/git/repo.git",
            "../repo",
            "./a:b/c",
            "file:///srv/git/repo.git",
            "https://github.com/only",
            "https://github.com/owner/.git",
            "https://github.com/../repo",
            "https://github.com/a b/repo",
            "https://github.com",
            "",
        ] {
            let remote = Remote::parse(url.as_bytes());
            assert_eq!(text(remote.url.as_ref()), url);
            assert_eq!((&remote.owner, remote.redacted), (&None, false), "{url}");
        }
        let remote = Remote::parse(b"https://h.com/o\x1b[31m/r");
        assert_eq!(text(remote.url.as_ref()), "https://h.com/o\u{fffd}/r");
        assert_eq!(remote.owner, None);
        assert_eq!(
            text(Remote::parse(b"ssh://[::1]:22/o/r").url.as_ref()),
            "ssh://[::1]:22/o/r"
        );
    }

    #[test]
    fn hosts_that_are_github() {
        for (host, want) in [
            ("github.com", true),
            ("ssh.github.com", true),
            ("github.com-work", true),
            ("github-work", true),
            ("work-github", true),
            ("gitlab.com", false),
            ("github.example.com", false),
            ("notgithub.com", false),
        ] {
            let remote = Remote::parse(format!("{host}:o/r").as_bytes());
            assert_eq!(remote.is_github(), want, "{host}");
        }
    }
}
