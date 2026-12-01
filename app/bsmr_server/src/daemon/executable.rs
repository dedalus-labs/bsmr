//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Tracks the running daemon executable's identity and signals when it is replaced on disk.

use std::fs::Metadata;
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::bsmr_error;
use futures::channel::mpsc;
use futures::channel::mpsc::UnboundedReceiver;
use futures::channel::mpsc::UnboundedSender;

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExecutableFingerprint {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    len: u64,
    modified: Option<SystemTime>,
}

impl ExecutableFingerprint {
    /// Extracts a comparable identity from filesystem metadata without hashing the binary.
    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            #[cfg(unix)]
            dev: metadata.dev(),
            #[cfg(unix)]
            ino: metadata.ino(),
            len: metadata.len(),
            modified: metadata.modified().ok(),
        }
    }
}

/// Captures the canonical path and filesystem identity of the running daemon executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExecutableIdentity {
    path: PathBuf,
    fingerprint: ExecutableFingerprint,
}

impl ExecutableIdentity {
    /// Records the canonical path and metadata of the current process's executable.
    pub(crate) fn capture_current() -> bsmr_error::Result<Self> {
        let exe = std::env::current_exe()
            .bsmr_error_context("Failed to determine daemon executable path")?;
        let path = std::fs::canonicalize(&exe).with_bsmr_error_context(|| {
            format!(
                "Failed to canonicalize daemon executable `{}`",
                exe.display()
            )
        })?;
        let metadata = std::fs::metadata(&path).with_bsmr_error_context(|| {
            format!("Failed to inspect daemon executable `{}`", path.display())
        })?;
        Ok(Self {
            path,
            fingerprint: ExecutableFingerprint::from_metadata(&metadata),
        })
    }

    /// Returns whether the executable on disk still matches the binary that started this daemon.
    pub(crate) fn is_current(&self) -> bool {
        let Ok(metadata) = std::fs::metadata(&self.path) else {
            return false;
        };
        ExecutableFingerprint::from_metadata(&metadata) == self.fingerprint
    }

    /// Returns the canonical path of the daemon executable.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(target_os = "linux")]
struct WatchHandle {
    task: tokio::task::JoinHandle<()>,
}

#[cfg(target_os = "linux")]
impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(not(target_os = "linux"))]
struct WatchHandle {
    _watcher: notify::RecommendedWatcher,
}

/// Watches the daemon executable for on-disk replacement without polling and also supports
/// synchronous checks on incoming client requests.
pub(crate) struct ExecutableReplacementMonitor {
    identity: Arc<ExecutableIdentity>,
    replaced: Arc<AtomicBool>,
    sender: UnboundedSender<()>,
    _watch: WatchHandle,
}

impl ExecutableReplacementMonitor {
    /// Captures the current executable's identity and starts an OS watcher on its parent directory.
    pub(crate) fn start() -> bsmr_error::Result<(Self, UnboundedReceiver<()>)> {
        let identity = Arc::new(ExecutableIdentity::capture_current()?);
        let parent = identity.path().parent().ok_or_else(|| {
            bsmr_error!(
                ErrorTag::Environment,
                "Daemon executable `{}` has no parent directory to watch",
                identity.path().display()
            )
        })?;

        let replaced = Arc::new(AtomicBool::new(false));
        let (sender, receiver) = mpsc::unbounded();

        let watch = start_watch(
            parent,
            Arc::clone(&identity),
            Arc::clone(&replaced),
            sender.clone(),
        )?;

        // Close the startup race if the executable changed before the watch was registered.
        if !identity.is_current() && !replaced.swap(true, Ordering::AcqRel) {
            let _ = sender.unbounded_send(());
        }

        Ok((
            Self {
                identity,
                replaced,
                sender,
                _watch: watch,
            },
            receiver,
        ))
    }

    /// Checks whether the daemon executable is still unchanged on disk and signals shutdown if not.
    pub(crate) fn check_current(&self) -> bool {
        if self.replaced.load(Ordering::Acquire) {
            return false;
        }
        if self.identity.is_current() {
            return true;
        }
        if !self.replaced.swap(true, Ordering::AcqRel) {
            let _ = self.sender.unbounded_send(());
        }
        false
    }
}

/// Watches `parent` via Linux `inotify` on the Tokio reactor without spawning an extra OS thread.
#[cfg(target_os = "linux")]
fn start_watch(
    parent: &Path,
    identity: Arc<ExecutableIdentity>,
    replaced: Arc<AtomicBool>,
    sender: UnboundedSender<()>,
) -> bsmr_error::Result<WatchHandle> {
    use std::os::fd::AsFd;
    use std::os::fd::AsRawFd;
    use std::os::fd::BorrowedFd;
    use std::os::fd::RawFd;

    use nix::sys::inotify::AddWatchFlags;
    use nix::sys::inotify::InitFlags;
    use nix::sys::inotify::Inotify;
    use tokio::io::unix::AsyncFd;

    struct InotifyFd(Inotify);

    impl AsFd for InotifyFd {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0.as_fd()
        }
    }

    impl AsRawFd for InotifyFd {
        fn as_raw_fd(&self) -> RawFd {
            self.0.as_fd().as_raw_fd()
        }
    }

    let inotify = Inotify::init(InitFlags::IN_NONBLOCK | InitFlags::IN_CLOEXEC).map_err(|e| {
        bsmr_error!(
            ErrorTag::Environment,
            "Failed to initialize inotify for daemon executable `{}`: {e}",
            identity.path().display()
        )
    })?;
    let flags = AddWatchFlags::IN_ATTRIB
        | AddWatchFlags::IN_CLOSE_WRITE
        | AddWatchFlags::IN_CREATE
        | AddWatchFlags::IN_DELETE
        | AddWatchFlags::IN_DELETE_SELF
        | AddWatchFlags::IN_MODIFY
        | AddWatchFlags::IN_MOVE_SELF
        | AddWatchFlags::IN_MOVED_FROM
        | AddWatchFlags::IN_MOVED_TO;
    inotify.add_watch(parent, flags).map_err(|e| {
        bsmr_error!(
            ErrorTag::Environment,
            "Failed to watch daemon executable directory `{}`: {e}",
            parent.display()
        )
    })?;
    // SAFETY: `InotifyFd` exclusively owns the inotify descriptor for the lifetime of `AsyncFd`.
    let async_fd = unsafe { AsyncFd::register(InotifyFd(inotify)) }.map_err(|e| {
        bsmr_error!(
            ErrorTag::Environment,
            "Failed to register inotify descriptor for `{}`: {e}",
            parent.display()
        )
    })?;
    let task = tokio::spawn(async move {
        loop {
            if replaced.load(Ordering::Acquire) {
                break;
            }
            let Ok(mut guard) = async_fd.readable().await else {
                break;
            };
            match guard.try_io(|inner| {
                inner
                    .get_ref()
                    .0
                    .read_events()
                    .map_err(|err| std::io::Error::from_raw_os_error(err as i32))
            }) {
                Ok(Ok(_events)) => {
                    if !identity.is_current() && !replaced.swap(true, Ordering::AcqRel) {
                        let _ = sender.unbounded_send(());
                        break;
                    }
                }
                Ok(Err(_)) => break,
                Err(_would_block) => continue,
            }
        }
    });
    Ok(WatchHandle { task })
}

/// Watches `parent` non-recursively via `notify` on non-Linux platforms.
#[cfg(not(target_os = "linux"))]
fn start_watch(
    parent: &Path,
    identity: Arc<ExecutableIdentity>,
    replaced: Arc<AtomicBool>,
    sender: UnboundedSender<()>,
) -> bsmr_error::Result<WatchHandle> {
    use notify::RecursiveMode;
    use notify::Watcher;

    let parent_buf = parent.to_path_buf();
    let exe_name = identity
        .path()
        .file_name()
        .map(std::ffi::OsStr::to_os_string);
    let identity_cb = Arc::clone(&identity);
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if replaced.load(Ordering::Acquire) {
            return;
        }
        let should_check = match event {
            Ok(event) => {
                event.need_rescan()
                    || event.paths.is_empty()
                    || event
                        .paths
                        .iter()
                        .any(|path| path == &parent_buf || path.file_name() == exe_name.as_deref())
            }
            Err(_) => true,
        };
        if should_check && !identity_cb.is_current() && !replaced.swap(true, Ordering::AcqRel) {
            let _ = sender.unbounded_send(());
        }
    })
    .map_err(|e| {
        bsmr_error!(
            ErrorTag::Environment,
            "Failed to initialize watcher for daemon executable `{}`: {e}",
            identity.path().display()
        )
    })?;

    watcher
        .watch(parent, RecursiveMode::NonRecursive)
        .map_err(|e| {
            bsmr_error!(
                ErrorTag::Environment,
                "Failed to watch daemon executable directory `{}`: {e}",
                parent.display()
            )
        })?;
    Ok(WatchHandle { _watcher: watcher })
}
