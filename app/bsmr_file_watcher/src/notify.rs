//===----------------------------------------------------------------------===//
// Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc
// Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

/*
 * Copyright (c) Meta Platforms, Inc. and affiliates.
 *
 * This source code is dual-licensed under either the MIT license found in the
 * LICENSE-MIT file in the root directory of this source tree or the Apache
 * License, Version 2.0 found in the LICENSE-APACHE file in the root directory
 * of this source tree. You may select, at your option, one of the
 * above-listed licenses.
 */

use std::mem;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::time::Duration;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_common::file_ops::dice::FileChangeTracker;
use bsmr_common::ignores::ignore_set::IgnoreSet;
use bsmr_common::invocation_paths::InvocationPaths;
use bsmr_core::cells::CellResolver;
use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::cells::name::CellName;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_data::FileWatcherEventType;
use bsmr_data::FileWatcherKind;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_events::dispatch::span_async;
use bsmr_fs::paths::abs_norm_path::AbsNormPath;
use bsmr_hash::StdBsmrHashMap;
use dice::DiceTransactionUpdater;
use dupe::Dupe;
use notify::EventKind;
use notify::RecommendedWatcher;
use notify::Watcher;
use notify::event::CreateKind;
use notify::event::MetadataKind;
use notify::event::ModifyKind;
use notify::event::RemoveKind;
use starlark_map::ordered_set::OrderedSet;
use tracing::info;
use uuid::Uuid;

use crate::file_watcher::FileWatcher;
use crate::mergebase::Mergebase;
use crate::stats::FileWatcherStats;

fn ignore_event_kind(event_kind: EventKind) -> bool {
    match event_kind {
        EventKind::Access(_) => true,
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::Ownership))
        | EventKind::Modify(ModifyKind::Metadata(MetadataKind::Permissions)) => false,
        EventKind::Modify(ModifyKind::Metadata(_)) => true,
        _ => false,
    }
}

/// Buffer containing the events that have happened since we last got a message.
/// Used to dedupe events, since notify sends a notification on every change.
#[derive(Allocative)]
struct NotifyFileData {
    ignored: u64,
    #[allocative(skip)]
    events: OrderedSet<(CellPath, EventKind)>,
    /// Why file system changes were missed, if they were
    missed_events: Option<String>,
}

impl NotifyFileData {
    fn new() -> Self {
        Self {
            ignored: 0,
            events: OrderedSet::new(),
            missed_events: None,
        }
    }

    fn process(
        &mut self,
        event: notify::Result<notify::Event>,
        root: &ProjectRoot,
        cells: &CellResolver,
        ignore_specs: &StdBsmrHashMap<CellName, IgnoreSet>,
    ) -> bsmr_error::Result<()> {
        let event = event.map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;

        // A dropped-events notice can lose changes outside its path, and a pathless rescan can
        // cover any path. Neither permits incremental reuse.
        let dropped = matches!(
            event.info(),
            Some("rescan: user dropped" | "rescan: kernel dropped")
        );
        if event.need_rescan() && (dropped || event.paths.is_empty()) {
            self.miss(format!(
                "notify rescan ({})",
                event.info().unwrap_or("no path")
            ));
        }

        for path in &event.paths {
            // Testing shows that we get absolute paths back from the `notify` library.
            // It's not documented though.
            let path = root.relativize(AbsNormPath::new(&path)?)?;

            // We ignore the bsmr-out prefix, as those are uninteresting events caused by us.
            // We also ignore other bsmr-out directories, as if you have two isolation dirs running at once, they are not interesting.
            // We do this in the notify-watcher, rather than a generic layer, as watchman users should configure
            // to ignore bsmr-out, to reduce the number of events, rather than hiding them later.
            if path.starts_with(InvocationPaths::output_dir_prefix()) {
                // We don't want to event add them as ignored events, since they are super common
                // and very boring
                continue;
            }

            let cell_path = cells.get_cell_path(&path);
            let ignore = ignore_specs
                .get(&cell_path.cell())
                // See the comment on the analogous code in `watchman/interface.rs`
                .is_some_and(|ignore| ignore.is_match(cell_path.path()))
                && !crate::is_vcs_identity_path(cell_path.path());

            info!(
                "FileWatcher: {:?} {:?} (ignore = {})",
                path, &event.kind, ignore
            );

            if event.need_rescan() && !ignore {
                self.miss(format!("notify rescan of `{path}`"));
            }

            if ignore || ignore_event_kind(event.kind) {
                self.ignored += 1;
            } else {
                self.events.insert((cell_path, event.kind));
            }
        }
        Ok(())
    }

    /// Records that events were missed, keeping the first reason.
    fn miss(&mut self, reason: String) {
        info!("FileWatcher: {reason}, clearing graph state");
        self.missed_events.get_or_insert(reason);
    }

    fn sync(self) -> (bsmr_data::FileWatcherStats, Option<FileChangeTracker>) {
        // The changes that go into the DICE transaction
        let mut changed = FileChangeTracker::new();
        // If we missed events, sync2() will drop the entire DICE graph. Surface that to
        // telemetry/UI by reusing the fresh-instance fields the watchman path uses for
        // the equivalent wipe.
        let base = if let Some(reason) = &self.missed_events {
            bsmr_data::FileWatcherStats {
                fresh_instance: true,
                fresh_instance_data: Some(bsmr_data::FreshInstance {
                    new_mergebase: false,
                    cleared_dice: true,
                    cleared_dep_files: false,
                }),
                incomplete_events_reason: Some(reason.clone()),
                ..Default::default()
            }
        } else {
            Default::default()
        };
        let mut stats = FileWatcherStats::new(base, self.events.len());
        stats.add_ignored(self.ignored);

        for (cell_path, event_kind) in self.events {
            let cell_path_str = cell_path.to_string();
            match event_kind {
                EventKind::Create(create_kind) => match create_kind {
                    CreateKind::File => {
                        changed.file_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Create,
                            FileWatcherKind::File,
                        );
                    }
                    CreateKind::Folder => {
                        changed.dir_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Create,
                            FileWatcherKind::Directory,
                        );
                    }
                    CreateKind::Any | CreateKind::Other => {
                        changed.file_added_or_removed(cell_path.clone());
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Create,
                            FileWatcherKind::File,
                        );
                        changed.dir_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Create,
                            FileWatcherKind::Directory,
                        );
                    }
                },
                EventKind::Modify(modify_kind) => match modify_kind {
                    ModifyKind::Data(_) | ModifyKind::Metadata(_) => {
                        changed.file_contents_changed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Modify,
                            FileWatcherKind::File,
                        );
                    }
                    ModifyKind::Name(_) | ModifyKind::Any | ModifyKind::Other => {
                        changed.file_added_or_removed(cell_path.clone());
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Create,
                            FileWatcherKind::File,
                        );
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Delete,
                            FileWatcherKind::File,
                        );
                        changed.dir_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Create,
                            FileWatcherKind::Directory,
                        );
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Delete,
                            FileWatcherKind::Directory,
                        );
                    }
                },
                EventKind::Remove(remove_kind) => match remove_kind {
                    RemoveKind::File => {
                        changed.file_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Delete,
                            FileWatcherKind::File,
                        );
                    }
                    RemoveKind::Folder => {
                        changed.dir_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Delete,
                            FileWatcherKind::Directory,
                        );
                    }
                    RemoveKind::Any | RemoveKind::Other => {
                        changed.file_added_or_removed(cell_path.clone());
                        stats.add(
                            cell_path_str.clone(),
                            FileWatcherEventType::Delete,
                            FileWatcherKind::File,
                        );
                        changed.dir_added_or_removed(cell_path);
                        stats.add(
                            cell_path_str,
                            FileWatcherEventType::Delete,
                            FileWatcherKind::Directory,
                        );
                    }
                },
                _ => {}
            }
        }

        let stats = stats.finish();
        let changed = if self.missed_events.is_some() {
            None
        } else {
            Some(changed)
        };

        (stats, changed)
    }
}

#[derive(Default)]
struct NotifyEventBarrier {
    expected: Option<PathBuf>,
    observed: bool,
}

#[derive(Allocative)]
pub struct NotifyFileWatcher {
    #[allocative(skip)]
    #[expect(unused)]
    // FIXME(JakobDegen): Clarify if this just needs to be kept alive or can be removed?
    watcher: RecommendedWatcher,
    data: Arc<Mutex<bsmr_error::Result<NotifyFileData>>>,
    #[allocative(skip)]
    barrier: Arc<(Mutex<NotifyEventBarrier>, Condvar)>,
    #[allocative(skip)]
    barrier_dir: PathBuf,
    #[allocative(skip)]
    sync_lock: Mutex<()>,
}

impl NotifyFileWatcher {
    pub fn new(
        root: &ProjectRoot,
        cells: CellResolver,
        ignore_specs: StdBsmrHashMap<CellName, IgnoreSet>,
    ) -> bsmr_error::Result<Self> {
        let data = Arc::new(Mutex::new(Ok(NotifyFileData::new())));
        let data2 = data.dupe();
        let root2 = root.dupe();
        let barrier = Arc::new((Mutex::new(NotifyEventBarrier::default()), Condvar::new()));
        let barrier2 = barrier.dupe();
        let barrier_dir = match root.output_root() {
            Some(output_root) => output_root.as_path().join(".notify-barrier"),
            None => root
                .root()
                .as_path()
                .join(InvocationPaths::output_dir_prefix().as_str()),
        };
        std::fs::create_dir_all(&barrier_dir)
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;
        let barrier_dir = std::fs::canonicalize(&barrier_dir)
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;
        let external_barrier = root.output_root().is_some();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let observed_barrier = event.as_ref().ok().and_then(|event| {
                    let barrier = barrier2.0.lock().unwrap();
                    barrier
                        .expected
                        .as_ref()
                        .filter(|expected| event.paths.iter().any(|path| path == *expected))
                        .cloned()
                });
                let mut guard = data2.lock().unwrap();
                if let Ok(state) = &mut *guard {
                    if let Err(e) = state.process(event, &root2, &cells, &ignore_specs) {
                        *guard = Err(e);
                    }
                }
                // Pending state that cannot apply incrementally makes `sync2` fail or discard the
                // graph after the marker exists, so it completes the barrier. This is what keeps
                // an overflow that dropped the marker's own event from stranding the waiter.
                // Holding the data lock keeps a later barrier from taking this state's release.
                let incremental = matches!(&*guard, Ok(state) if state.missed_events.is_none());
                if observed_barrier.is_some() || !incremental {
                    let mut barrier = barrier2.0.lock().unwrap();
                    if barrier.expected.is_some()
                        && (!incremental || barrier.expected == observed_barrier)
                    {
                        barrier.observed = true;
                        barrier2.1.notify_all();
                    }
                }
                drop(guard);
            })
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;
        watcher
            .watch(root.root().as_path(), notify::RecursiveMode::Recursive)
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;
        if external_barrier {
            watcher
                .watch(&barrier_dir, notify::RecursiveMode::NonRecursive)
                .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher))?;
        }
        Ok(Self {
            watcher,
            data,
            barrier,
            barrier_dir,
            sync_lock: Mutex::new(()),
        })
    }

    /// Waits until the watcher callback has processed every event queued before this call, or
    /// until pending state already forces `sync2` to discard the graph.
    fn synchronize_events(&self) -> bsmr_error::Result<()> {
        let marker = self
            .barrier_dir
            .join(format!(".bsmr-notify-barrier-{}", Uuid::new_v4()));
        {
            let mut barrier = self.barrier.0.lock().unwrap();
            barrier.expected = Some(marker.clone());
            barrier.observed = false;
        }

        if let Err(error) = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&marker)
        {
            self.barrier.0.lock().unwrap().expected = None;
            return Err(from_any_with_tag(
                error,
                bsmr_error::ErrorTag::NotifyWatcher,
            ));
        }

        let barrier = self.barrier.0.lock().unwrap();
        let (mut barrier, timeout) = self
            .barrier
            .1
            .wait_timeout_while(barrier, Duration::from_secs(10), |state| !state.observed)
            .unwrap();
        let observed = barrier.observed;
        barrier.expected = None;
        barrier.observed = false;
        drop(barrier);

        let remove_result = std::fs::remove_file(&marker)
            .map_err(|e| from_any_with_tag(e, bsmr_error::ErrorTag::NotifyWatcher));
        if timeout.timed_out() && !observed {
            return Err(from_any_with_tag(
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!(
                        "notify did not observe its synchronization marker `{}`",
                        marker.display()
                    ),
                ),
                bsmr_error::ErrorTag::NotifyWatcher,
            ));
        }
        remove_result
    }

    fn sync2(
        &self,
        mut dice: DiceTransactionUpdater,
    ) -> bsmr_error::Result<(bsmr_data::FileWatcherStats, DiceTransactionUpdater)> {
        let _sync = self.sync_lock.lock().unwrap();
        self.synchronize_events()?;
        let old = {
            let mut guard = self.data.lock().unwrap();
            mem::replace(&mut *guard, Ok(NotifyFileData::new()))
        };
        let (stats, changes) = old?.sync();
        if let Some(changes) = changes {
            changes.write_to_dice(&mut dice)?;
        } else {
            // We missed some file system notifications, so we drop everything
            dice = dice.unstable_take();
        }
        Ok((stats, dice))
    }
}

#[async_trait]
impl FileWatcher for NotifyFileWatcher {
    async fn sync(
        &self,
        dice: DiceTransactionUpdater,
    ) -> bsmr_error::Result<(DiceTransactionUpdater, Mergebase)> {
        span_async(
            bsmr_data::FileWatcherStart {
                provider: bsmr_data::FileWatcherProvider::RustNotify as i32,
            },
            async {
                let (stats, res) = match self.sync2(dice) {
                    Ok((stats, dice)) => {
                        let mergebase = Mergebase(Arc::new(stats.branched_from_revision.clone()));
                        ((Some(stats)), Ok((dice, mergebase)))
                    }
                    Err(e) => (None, Err(e)),
                };
                (res, bsmr_data::FileWatcherEnd { stats })
            },
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use bsmr_core::cells::cell_root_path::CellRootPathBuf;
    use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
    use notify::event::Flag;

    use super::*;

    /// Processes one notify event and reports whether the sync clears graph state.
    fn rescan_clears(info: Option<&str>, path: Option<&str>) -> bsmr_error::Result<bool> {
        let directory = tempfile::tempdir()?;
        let root = ProjectRoot::new(AbsNormPathBuf::new(directory.path().canonicalize()?)?)?;
        let cells = CellResolver::testing_with_name_and_path(
            CellName::testing_new("root"),
            CellRootPathBuf::testing_new(""),
        );
        let ignore_specs = StdBsmrHashMap::from_iter([(
            CellName::testing_new("root"),
            IgnoreSet::from_ignore_spec("ignored", true)?,
        )]);
        let mut event = notify::Event::new(EventKind::Other).set_flag(Flag::Rescan);
        if let Some(info) = info {
            event = event.set_info(info);
        }
        if let Some(path) = path {
            event = event.add_path(root.root().as_path().join(path));
        }
        let mut data = NotifyFileData::new();
        data.process(Ok(event), &root, &cells, &ignore_specs)?;
        let (stats, changes) = data.sync();
        let cleared = stats
            .fresh_instance_data
            .is_some_and(|fresh| fresh.cleared_dice);
        assert_eq!(changes.is_none(), cleared);
        assert_eq!(stats.fresh_instance, cleared);
        Ok(cleared)
    }

    /// A rescan without a path may cover any source, so it clears graph state.
    #[test]
    fn invariant_pathless_rescan_clears() -> bsmr_error::Result<()> {
        assert!(rescan_clears(None, None)?);
        Ok(())
    }

    /// A dropped-events notice loses events outside its path, so it clears graph state.
    #[test]
    fn invariant_dropped_rescan_clears() -> bsmr_error::Result<()> {
        assert!(rescan_clears(
            Some("rescan: kernel dropped"),
            Some("bsmr-out/v2/gen")
        )?);
        assert!(rescan_clears(
            Some("rescan: user dropped"),
            Some("ignored/cache")
        )?);
        Ok(())
    }

    /// A rescan scoped to build output names no source, so it keeps graph state.
    #[test]
    fn invariant_output_rescan_keeps_state() -> bsmr_error::Result<()> {
        assert!(!rescan_clears(None, Some("bsmr-out/v2/gen"))?);
        Ok(())
    }

    /// A rescan scoped to an ignored directory names no source, so it keeps graph state.
    #[test]
    fn invariant_ignored_rescan_keeps_state() -> bsmr_error::Result<()> {
        assert!(!rescan_clears(None, Some("ignored/cache"))?);
        Ok(())
    }

    /// A rescan of a source directory may hide source changes, so it clears graph state.
    #[test]
    fn invariant_source_rescan_clears() -> bsmr_error::Result<()> {
        assert!(rescan_clears(None, Some("src"))?);
        Ok(())
    }
}
