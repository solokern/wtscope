//! Layered settings: defaults, the user's file, the repository's file, then flags.
//!
//! The repository's file arrives with a `git clone`, so it is not trusted. It can make wtscope
//! more careful and name the base, and nothing else. See [`check_floor`].

use crate::{
    args::{MAX_DAYS, Options},
    exit::{Failure, Result},
};
use serde::Deserialize;
use std::{
    env,
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    time::Duration,
};
use wtscope_core::{BaseChoice, DEFAULT_BASES, DEFAULT_PROTECTED, Name};

const REPO_FILE: &str = ".wtscope.toml";
const MAX_BYTES: u64 = 64 * 1024;
/// Entries in one list, and bytes in one entry.
const MAX_ENTRIES: usize = 64;
const MAX_LENGTH: usize = 256;

/// Where a value comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Default,
    User,
    Repo,
    Flag,
}

impl Source {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::User => "user",
            Self::Repo => "repo",
            Self::Flag => "flag",
        }
    }
}

/// A value that remembers which layer set it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Setting<T> {
    pub(crate) value: T,
    pub(crate) source: Source,
}

impl<T> Setting<T> {
    const fn new(value: T) -> Self {
        Self {
            value,
            source: Source::Default,
        }
    }

    fn set(&mut self, value: Option<T>, source: Source) {
        if let Some(value) = value {
            *self = Self { value, source };
        }
    }
}

/// The settings in effect.
#[derive(Clone, Debug)]
pub(crate) struct Config {
    /// Branches to try as the base, best first.
    pub(crate) base: Setting<Vec<String>>,
    /// Patterns of branches that are never cleaned up. Every layer adds, none can take away.
    pub(crate) protected: Vec<Setting<String>>,
    pub(crate) stale_days: Setting<u32>,
    /// Lines of a list in the text output.
    pub(crate) max_lines: Setting<usize>,
    /// The limit for one Git process, in seconds.
    pub(crate) timeout: Setting<u64>,
    /// The files that were read.
    pub(crate) user_file: Option<PathBuf>,
    pub(crate) repo_file: Option<PathBuf>,
}

/// One configuration file. A misspelled key is an error, not a silent default.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Layer {
    base: Option<Vec<String>>,
    #[serde(default)]
    protected: Vec<String>,
    stale_days: Option<u32>,
    max_lines: Option<usize>,
    timeout: Option<u64>,
}

impl Config {
    fn defaults() -> Self {
        Self {
            base: Setting::new(DEFAULT_BASES.map(str::to_owned).to_vec()),
            protected: DEFAULT_PROTECTED
                .map(|name| Setting::new(name.to_owned()))
                .to_vec(),
            stale_days: Setting::new(0),
            max_lines: Setting::new(10),
            timeout: Setting::new(30),
            user_file: None,
            repo_file: None,
        }
    }

    /// Reads all layers for the repository at `root`.
    pub(crate) fn load(root: &Path, options: &Options) -> Result<Self> {
        let mut config = Self::defaults();
        if let Some(path) = user_file()
            && let Some(text) = read_user(&path)?
        {
            config.apply(parse(&text, &path)?, Source::User);
            config.user_file = Some(path);
        }
        if let Some(path) = find_repo_file(root) {
            let layer = parse(&read_repo(&path)?, &path)?;
            check_floor(&layer, &path)?;
            config.apply(layer, Source::Repo);
            config.repo_file = Some(path);
        }
        config.stale_days.set(options.days, Source::Flag);
        config
            .base
            .set(options.base.clone().map(|base| vec![base]), Source::Flag);
        Ok(config)
    }

    fn apply(&mut self, layer: Layer, source: Source) {
        self.base.set(layer.base, source);
        let added = layer
            .protected
            .into_iter()
            .map(|value| Setting { value, source });
        self.protected.extend(added);
        // A repository can ask for more patience than you, not for less.
        let days = layer
            .stale_days
            .filter(|days| source != Source::Repo || *days > self.stale_days.value);
        self.stale_days.set(days, source);
        self.max_lines.set(layer.max_lines, source);
        self.timeout.set(layer.timeout, source);
    }

    /// A base from a flag can be any revision and has to exist.
    pub(crate) fn base_choice(&self) -> BaseChoice {
        match (self.base.source, self.base.value.as_slice()) {
            (Source::Flag, [only]) => BaseChoice::Exactly(only.clone()),
            (_, names) => BaseChoice::FirstOf(names.to_vec()),
        }
    }

    pub(crate) fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout.value)
    }

    pub(crate) fn min_age(&self) -> Duration {
        Duration::from_secs(u64::from(self.stale_days.value) * 24 * 60 * 60)
    }
}

/// The security floor: what a repository may never decide, whatever else changes here.
///
/// There is no key at all, in any layer, that lets wtscope write, run hooks or other programs,
/// use another Git, or print names and commands without the usual care.
fn check_floor(layer: &Layer, path: &Path) -> Result<()> {
    let off_limits = [
        ("max_lines", layer.max_lines.is_some()),
        ("timeout", layer.timeout.is_some()),
    ];
    let Some((key, _)) = off_limits.into_iter().find(|(_, is_set)| *is_set) else {
        return Ok(());
    };
    Err(Failure::config(format!(
        "{}: {key} belongs into your own configuration. A repository can set base, protected and stale_days",
        path.display()
    )))
}

/// Reads one file and checks all of its values.
fn parse(text: &str, path: &Path) -> Result<Layer> {
    let wrong = |what: String| Failure::config(format!("{}: {what}", path.display()));
    let layer: Layer = toml::from_str(text).map_err(|error| {
        // The full message quotes the file over several lines.
        let before = error.span().and_then(|span| text.get(..span.start));
        let line = before.map_or(1, |before| before.matches('\n').count() + 1);
        wrong(format!("line {line}: {}", error.message()))
    })?;
    if let Some(base) = &layer.base {
        if base.is_empty() {
            return Err(wrong("base is an empty list".to_owned()));
        }
        check_list("base", base, |name| {
            // These would be patterns or revisions, and `--base` is the place for a revision.
            !name.contains(['*', '?', '[', '\\', '^', '~', ':', ' ']) && !name.contains("..")
        })
        .map_err(wrong)?;
    }
    check_list("protected", &layer.protected, |_| true).map_err(wrong)?;
    for (name, value, range) in [
        (
            "stale_days",
            layer.stale_days.map(u64::from),
            0..=u64::from(MAX_DAYS),
        ),
        ("max_lines", layer.max_lines.map(|n| n as u64), 1..=1000),
        ("timeout", layer.timeout, 1..=3600),
    ] {
        if value.is_some_and(|value| !range.contains(&value)) {
            let (low, high) = range.into_inner();
            return Err(wrong(format!("{name} must be between {low} and {high}")));
        }
    }
    Ok(layer)
}

fn check_list(
    key: &str,
    list: &[String],
    is_valid: impl Fn(&str) -> bool,
) -> std::result::Result<(), String> {
    if list.len() > MAX_ENTRIES {
        return Err(format!("{key} has more than {MAX_ENTRIES} entries"));
    }
    let is_name = |name: &String| {
        !name.is_empty()
            && name.len() <= MAX_LENGTH
            && !name.starts_with('-')
            && Name::from(name.as_str()).is_plain()
            && is_valid(name)
    };
    match list.iter().find(|name| !is_name(name)) {
        Some(name) => Err(format!("{key}: {name:?} is not a branch name")),
        None => Ok(()),
    }
}

/// `$XDG_CONFIG_HOME/wtscope/config.toml`, or the usual place of the system.
fn user_file() -> Option<PathBuf> {
    let folder = |name| {
        let path = env::var_os(name).map(PathBuf::from);
        path.filter(|p| p.is_absolute())
    };
    let usual = if cfg!(target_os = "macos") {
        "Library/Application Support"
    } else {
        ".config"
    };
    let config = folder("XDG_CONFIG_HOME").or_else(|| Some(folder("HOME")?.join(usual)))?;
    Some(config.join("wtscope/config.toml"))
}

/// `.wtscope.toml` next to the `.git` of the worktree that `root` is in.
fn find_repo_file(root: &Path) -> Option<PathBuf> {
    // A broken link must be refused, not skipped.
    let exists = |path: &Path| path.symlink_metadata().is_ok();
    let root = root.canonicalize().ok()?;
    let top = root
        .ancestors()
        .find(|folder| exists(&folder.join(".git")))?;
    Some(top.join(REPO_FILE)).filter(|file| exists(file))
}

/// You may link this file into a dotfiles repository, so links are fine.
fn read_user(path: &Path) -> Result<Option<String>> {
    match File::open(path) {
        Ok(file) => read(file, path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(unreadable(path, &e.to_string())),
    }
}

/// A link could make an error message quote some other file, so only a regular file will do.
fn read_repo(path: &Path) -> Result<String> {
    let before = path
        .symlink_metadata()
        .map_err(|e| unreadable(path, &e.to_string()))?;
    if !before.is_file() {
        return Err(unreadable(path, "it is not a regular file"));
    }
    let file = File::open(path).map_err(|e| unreadable(path, &e.to_string()))?;
    let after = file
        .metadata()
        .map_err(|e| unreadable(path, &e.to_string()))?;
    if (before.dev(), before.ino()) != (after.dev(), after.ino()) {
        return Err(unreadable(path, "it was replaced in the meantime"));
    }
    read(file, path)
}

fn read(file: File, path: &Path) -> Result<String> {
    let mut text = String::new();
    match file.take(MAX_BYTES + 1).read_to_string(&mut text) {
        Err(e) => Err(unreadable(path, &e.to_string())),
        Ok(size) if size as u64 > MAX_BYTES => Err(unreadable(path, "it is larger than 64 KiB")),
        Ok(_) => Ok(text),
    }
}

fn unreadable(path: &Path, why: &str) -> Failure {
    Failure::config(format!("cannot read {}: {why}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::Kind;

    fn apply(config: &mut Config, text: &str, source: Source) -> Result<()> {
        let path = Path::new("x.toml");
        let layer = parse(text, path)?;
        if source == Source::Repo {
            check_floor(&layer, path)?;
        }
        config.apply(layer, source);
        Ok(())
    }

    #[test]
    fn later_layers_win_and_protection_adds_up() {
        let mut config = Config::defaults();
        let user = "base = ['main']\nprotected = ['a']\nmax_lines = 3\ntimeout = 5";
        apply(&mut config, user, Source::User).unwrap();
        apply(
            &mut config,
            "base = ['dev']\nprotected = ['b']",
            Source::Repo,
        )
        .unwrap();
        assert_eq!(config.base.value, ["dev"]);
        assert_eq!(config.base.source, Source::Repo);
        let added = config.protected.iter().rev().take(2).rev();
        let added: Vec<_> = added.map(|p| (p.value.as_str(), p.source)).collect();
        assert_eq!(added, [("a", Source::User), ("b", Source::Repo)]);
        assert_eq!(config.protected.len(), DEFAULT_PROTECTED.len() + 2);
        assert_eq!((config.max_lines.value, config.timeout.value), (3, 5));
        assert_eq!(
            config.base_choice(),
            BaseChoice::FirstOf(vec!["dev".into()])
        );
    }

    #[test]
    fn a_repository_can_only_raise_the_age() {
        for (user, repo, want) in [(30, 7, (30, Source::User)), (7, 30, (30, Source::Repo))] {
            let mut config = Config::defaults();
            apply(&mut config, &format!("stale_days = {user}"), Source::User).unwrap();
            apply(&mut config, &format!("stale_days = {repo}"), Source::Repo).unwrap();
            let days = config.stale_days;
            assert_eq!((days.value, days.source), want);
        }
    }

    #[test]
    fn a_repository_cannot_go_below_the_floor() {
        for text in [
            "max_lines = 1",
            "timeout = 3600",
            "git = '/tmp/evil'",
            "allow_writes = true",
            "sanitize = false",
            "unprotected = ['main']",
            "[hooks]\npost_scan = 'evil'",
        ] {
            let mut config = Config::defaults();
            let failure = apply(&mut config, text, Source::Repo).unwrap_err();
            assert_eq!(failure.kind, Kind::Config, "{text}");
        }
    }

    #[test]
    fn bad_values_name_the_file_and_the_key() {
        let many = format!("protected = [{}]", "'x',".repeat(65));
        let long = format!("protected = ['{}']", "x".repeat(257));
        for (text, want) in [
            ("base = []", "empty list"),
            ("base = 'main'", "line 1: "),
            ("\n\nbase = 3", "line 3: "),
            ("base = ['--all']", "not a branch name"),
            ("base = ['refs/*']", "not a branch name"),
            ("base = ['HEAD~3']", "not a branch name"),
            ("protected = ['']", "not a branch name"),
            ("protected = [\"a\\nb\"]", "not a branch name"),
            ("protected = [\"a\\u202eb\"]", "not a branch name"),
            (&many, "more than 64"),
            (&long, "not a branch name"),
            ("stale_days = 4000", "between 0 and 3650"),
            ("stale_days = -1", "line 1: "),
            ("max_lines = 0", "between 1 and 1000"),
            ("timeout = 0", "between 1 and 3600"),
            ("nonsense", "line 1: "),
        ] {
            let message = parse(text, Path::new("x.toml")).unwrap_err().message;
            assert!(message.starts_with("x.toml: "), "{message}");
            assert!(
                message.contains(want) && !message.contains('\n'),
                "{message}"
            );
        }
    }
}
