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
    modified: SystemTime,
}

impl ExecutableFingerprint {
    /// Extracts a comparable identity from filesystem metadata without hashing the binary.
    fn from_metadata(path: &Path, metadata: &Metadata) -> bsmr_error::Result<Self> {
        let modified = metadata.modified().with_bsmr_error_context(|| {
            format!(
                "Failed to read the modification time of daemon executable `{}`",
                path.display()
            )
        })?;
        Ok(Self {
            #[cfg(unix)]
            dev: metadata.dev(),
            #[cfg(unix)]
            ino: metadata.ino(),
            len: metadata.len(),
            modified,
        })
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
        let fingerprint = ExecutableFingerprint::from_metadata(&path, &metadata)?;
        Ok(Self { path, fingerprint })
    }

    /// Returns whether the executable on disk still matches the binary that started this daemon.
    /// A removed executable is not current.
    pub(crate) fn is_current(&self) -> bsmr_error::Result<bool> {
        let metadata = match std::fs::metadata(&self.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => {
                return Err(error).with_bsmr_error_context(|| {
                    format!(
                        "Failed to inspect daemon executable `{}`",
                        self.path.display()
                    )
                });
            }
        };
        Ok(ExecutableFingerprint::from_metadata(&self.path, &metadata)? == self.fingerprint)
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
        if !identity.is_current()? && !replaced.swap(true, Ordering::AcqRel) {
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
    pub(crate) fn check_current(&self) -> bsmr_error::Result<bool> {
        if self.replaced.load(Ordering::Acquire) {
            return Ok(false);
        }
        if self.identity.is_current()? {
            return Ok(true);
        }
        if !self.replaced.swap(true, Ordering::AcqRel) {
            let _ = self.sender.unbounded_send(());
        }
        Ok(false)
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
    use nix::sys::inotify::AddWatchFlags;
    use nix::sys::inotify::InitFlags;
    use nix::sys::inotify::Inotify;
    use tokio::io::Interest;
    use tokio::io::unix::AsyncFd;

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
    // `InotifyFd` owns its descriptor, which is the I/O-safety contract the unsafe replacement
    // for this constructor asks callers to promise.
    #[allow(deprecated)]
    let async_fd = AsyncFd::with_interest(InotifyFd(inotify), Interest::READABLE).map_err(|e| {
        bsmr_error!(
            ErrorTag::Environment,
            "Failed to register inotify descriptor for `{}`: {e}",
            parent.display()
        )
    })?;
    let task = tokio::spawn(async move {
        if let Err(error) = watch_events(&async_fd, &identity, &replaced, &sender).await {
            // Requests still compare the executable on arrival, so a replacement is caught on
            // the next command even without the watcher.
            tracing::error!(
                "Stopped watching daemon executable `{}`: {error:#}",
                identity.path().display()
            );
        }
    });
    Ok(WatchHandle { task })
}

/// Owns the inotify descriptor registered with the Tokio reactor.
#[cfg(target_os = "linux")]
struct InotifyFd(nix::sys::inotify::Inotify);

#[cfg(target_os = "linux")]
impl std::os::fd::AsRawFd for InotifyFd {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        use std::os::fd::AsFd;
        self.0.as_fd().as_raw_fd()
    }
}

#[cfg(target_os = "linux")]
impl InotifyFd {
    /// Drains pending events. Their contents do not matter: any event triggers a comparison.
    fn read_events(&self) -> std::io::Result<()> {
        self.0.read_events().map(drop).map_err(std::io::Error::from)
    }
}

/// Reads inotify events until the executable stops matching, then signals replacement once.
#[cfg(target_os = "linux")]
async fn watch_events(
    async_fd: &tokio::io::unix::AsyncFd<InotifyFd>,
    identity: &ExecutableIdentity,
    replaced: &AtomicBool,
    sender: &UnboundedSender<()>,
) -> bsmr_error::Result<()> {
    while !replaced.load(Ordering::Acquire) {
        let mut guard = async_fd.readable().await?;
        match guard.try_io(|inner| inner.get_ref().read_events()) {
            Ok(Ok(())) => {}
            Ok(Err(error)) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Ok(Err(error)) => return Err(error.into()),
            Err(_would_block) => continue,
        }
        if !identity.is_current()? && !replaced.swap(true, Ordering::AcqRel) {
            let _ = sender.unbounded_send(());
        }
    }
    Ok(())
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
        if !should_check {
            return;
        }
        match identity_cb.is_current() {
            Ok(true) => {}
            Ok(false) => {
                if !replaced.swap(true, Ordering::AcqRel) {
                    let _ = sender.unbounded_send(());
                }
            }
            // Requests still compare the executable on arrival.
            Err(error) => tracing::error!("Failed to check daemon executable: {error:#}"),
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
