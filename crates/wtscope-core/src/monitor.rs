//! The file system monitor that is a part of Git, `git fsmonitor--daemon`. It knows which files have
//! changed, so that `git status` does not have to look at all of them.
//!
//! If `core.fsmonitor` is `true`, Git asks it, and starts one if none is running. That would be a
//! process that stays, and a write into the repository. So it is only asked if somebody has started
//! it already, and in a way in which Git cannot start another one.

use std::{
    fs::Metadata,
    os::unix::{
        fs::{FileTypeExt, MetadataExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};

/// Turns it on for one run.
///
/// The value is spelled out instead of leaving it to the configuration, which could name a program
/// by the time Git reads it. The second setting is out of range, and only the command that would
/// start a monitor reads it. So that command fails before it does anything.
pub(crate) const ON: [&str; 4] = ["-c", "core.fsmonitor=true", "-c", "fsmonitor.ipcThreads=0"];

const SOCKET: &str = "fsmonitor--daemon.ipc";

/// Whether the monitor of the worktree with this Git folder is running.
///
/// A socket that is there proves nothing: it outlives a crash and a restart of the computer. Only on
/// macOS, where this was tested.
pub(crate) fn is_running(git_dir: &Path) -> bool {
    // A link could lead to the socket of any other program, and Git would talk to that one.
    let is_socket = |meta: Metadata| meta.file_type().is_socket();
    cfg!(target_os = "macos")
        && git_dir.join(SOCKET).symlink_metadata().is_ok_and(is_socket)
        && short(git_dir).is_some_and(|folder| UnixStream::connect(folder.join(SOCKET)).is_ok())
}

/// Another path to the same folder. The address of a socket has room for about a hundred bytes, which
/// the folder of a linked worktree often exceeds, and macOS also finds a folder by its number.
fn short(folder: &Path) -> Option<PathBuf> {
    let meta = folder.metadata().ok()?;
    Some(PathBuf::from(format!(
        "/.vol/{}/{}",
        meta.dev(),
        meta.ino()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    /// A monitor can end between the look at its socket and the question. Even then, Git must not
    /// start another one.
    #[test]
    fn git_cannot_start_a_monitor_with_these_settings() {
        let name = format!("wtscope-monitor-{}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        fs::create_dir_all(&folder).unwrap();
        let git = |args: &[&str]| {
            let mut git = Command::new("git");
            git.current_dir(&folder).env("HOME", &folder);
            git.env("GIT_CONFIG_NOSYSTEM", "1")
                .env_remove("XDG_CONFIG_HOME");
            git.args(args).output().unwrap()
        };
        let features = git(&["version", "--build-options"]).stdout;
        // For an older Git, `true` is a program, and `has_monitor` keeps it from getting here.
        if String::from_utf8_lossy(&features).contains("feature: fsmonitor--daemon") {
            git(&["init", "--quiet"]);
            fs::write(folder.join("new.txt"), "x").unwrap();
            let ask = [&ON[..], &["status", "--porcelain"]].concat();
            let done = git(&ask);
            assert!(done.status.success(), "{done:?}");
            assert_eq!(done.stdout, b"?? new.txt\n");
            let traces = ["fsmonitor--daemon.ipc", "fsmonitor--daemon"];
            let traces = traces.map(|trace| folder.join(".git").join(trace).exists());
            let is_watching = git(&["fsmonitor--daemon", "status"]).status.success();
            git(&["fsmonitor--daemon", "stop"]);
            assert_eq!((traces, is_watching), ([false; 2], false));
        }
        fs::remove_dir_all(folder).unwrap();
    }
}
