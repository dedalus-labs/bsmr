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

/// Watches the daemon executable for on-disk replacement without polling and also supports
/// synchronous checks on incoming client requests.
pub(crate) struct ExecutableReplacementMonitor {
    identity: Arc<ExecutableIdentity>,
    replaced: Arc<AtomicBool>,
    sender: UnboundedSender<()>,
    _watcher: notify::RecommendedWatcher,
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

        let watcher = start_watch(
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
                _watcher: watcher,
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

/// Watches `parent` non-recursively, because a replacement renames a new file over the old
/// path and a watch on the old file would never see it.
fn start_watch(
    parent: &Path,
    identity: Arc<ExecutableIdentity>,
    replaced: Arc<AtomicBool>,
    sender: UnboundedSender<()>,
) -> bsmr_error::Result<notify::RecommendedWatcher> {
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
    Ok(watcher)
}
