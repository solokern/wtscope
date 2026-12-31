//! A private folder that is an empty repository, for the one Git command that has to write objects.

use crate::{Error, Result};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder},
    io::{self, ErrorKind},
    os::unix::{ffi::OsStrExt, ffi::OsStringExt, fs::DirBuilderExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    thread,
    time::{Duration, SystemTime},
};

/// It reads the objects of another repository and keeps new ones to itself. It has no
/// configuration of its own to speak of, and is deleted when it goes out of scope.
#[derive(Debug)]
pub(crate) struct Scratch {
    folder: PathBuf,
    /// Where the other repository has its objects, as Git wants it in the environment.
    pub(crate) alternates: OsString,
}

impl Scratch {
    /// `common_dir` is the folder that all worktrees of the other repository share.
    pub(crate) fn new(common_dir: &Path, sha256: bool) -> Result<Self> {
        let parent = env::temp_dir();
        let failed = |error| {
            let context = format!("use the temporary folder {}", parent.display());
            Error::io(context)(error)
        };
        // Absolute, because Git runs somewhere else.
        let folder = parent.canonicalize().and_then(|p| private_folder(&p));
        let scratch = Self {
            folder: folder.map_err(failed)?,
            alternates: quote(&common_dir.join("objects")),
        };
        scratch.fill(common_dir, sha256).map_err(failed)?;
        Ok(scratch)
    }

    pub(crate) fn folder(&self) -> &Path {
        &self.folder
    }

    pub(crate) fn objects(&self) -> PathBuf {
        self.folder.join("objects")
    }

    fn fill(&self, common_dir: &Path, sha256: bool) -> io::Result<()> {
        for name in ["objects", "refs"] {
            DirBuilder::new()
                .mode(0o700)
                .create(self.folder.join(name))?;
        }
        fs::write(self.folder.join("HEAD"), "ref: refs/heads/none\n")?;
        let (version, format) = if sha256 {
            (1, "[extensions]\nobjectFormat = sha256\n")
        } else {
            (0, "")
        };
        let config = format!("[core]\nrepositoryFormatVersion = {version}\nbare = true\n{format}");
        fs::write(self.folder.join("config"), config)?;
        // The commits at which a shallow clone ends. Without it, their parents would be missing.
        match fs::read(common_dir.join("shallow")) {
            Ok(shallow) => fs::write(self.folder.join("shallow"), shallow),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A Git that was stopped may still be putting a last file here.
        for _ in 0..20 {
            match fs::remove_dir_all(&self.folder) {
                Err(error) if error.kind() != ErrorKind::NotFound => {
                    thread::sleep(Duration::from_millis(10));
                }
                _ => return,
            }
        }
    }
}

/// A new folder that nobody else can look into. One that exists already is never used, even if
/// somebody guessed the name.
fn private_folder(parent: &Path) -> io::Result<PathBuf> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let mut result = Err(ErrorKind::AlreadyExists.into());
    for _ in 0..100 {
        let time = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        let time = time.map_or(0, |time| time.subsec_nanos());
        let next = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("wtscope-{}-{next}-{time:08x}", std::process::id());
        let folder = parent.join(name);
        result = DirBuilder::new()
            .mode(0o700)
            .create(&folder)
            .map(|()| folder);
        if !matches!(&result, Err(error) if error.kind() == ErrorKind::AlreadyExists) {
            break;
        }
    }
    result
}

/// One entry of `GIT_ALTERNATE_OBJECT_DIRECTORIES`, quoted because a `:` would end it.
fn quote(path: &Path) -> OsString {
    let mut quoted = vec![b'"'];
    for &byte in OsStr::as_bytes(path.as_os_str()) {
        if matches!(byte, b'"' | b'\\') {
            quoted.push(b'\\');
        }
        quoted.push(byte);
    }
    quoted.push(b'"');
    OsString::from_vec(quoted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn only_the_owner_can_look_inside_and_nothing_is_left() {
        let scratch = Scratch::new(Path::new("/does/not/exist"), false).unwrap();
        let folder = scratch.folder().to_owned();
        for path in [&folder, &scratch.objects()] {
            let mode = path.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        let other = Scratch::new(Path::new("/does/not/exist"), true).unwrap();
        assert_ne!(other.folder(), folder);
        drop(scratch);
        assert!(!folder.exists() && other.folder().exists());
    }

    #[test]
    fn a_path_stays_one_entry() {
        assert_eq!(quote(Path::new("/a:b/\"c\\")), r#""/a:b/\"c\\""#);
    }
}
