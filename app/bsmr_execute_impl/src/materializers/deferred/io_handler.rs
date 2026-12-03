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

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::LazyLock;

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_common::file_ops::metadata::FileDigest;
use bsmr_core::bsmr_env;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_core::fs::project_rel_path::ProjectRelativePathBuf;
use bsmr_directory::directory::directory::Directory;
use bsmr_directory::directory::directory_iterator::DirectoryIterator;
use bsmr_directory::directory::directory_iterator::DirectoryIteratorPathStack;
use bsmr_directory::directory::entry::DirectoryEntry;
use bsmr_directory::directory::walk::unordered_entry_walk;
use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_events::dispatch::EventDispatcher;
use bsmr_execute::artifact_value::ArtifactValue;
use bsmr_execute::digest::CasDigestFromReExt;
use bsmr_execute::digest::CasDigestToReExt;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::directory::ActionDirectoryEntry;
use bsmr_execute::directory::ActionDirectoryMember;
use bsmr_execute::directory::ActionSharedDirectory;
use bsmr_execute::execute::blocking::BlockingExecutor;
use bsmr_execute::execute::blocking::IoRequest;
use bsmr_execute::execute::clean_output_paths::cleanup_path;
use bsmr_execute::execute::local_cache::LocalActionCache;
use bsmr_execute::execute::local_cache::LocalCacheMaterialization;
use bsmr_execute::execute::local_cache::parallel_cache_io;
use bsmr_execute::materialize::http::http_download;
use bsmr_execute::materialize::materializer::CasNotFoundError;
use bsmr_execute::materialize::materializer::CopiedArtifact;
use bsmr_execute::materialize::materializer::CopiedFileMode;
use bsmr_execute::materialize::materializer::WriteRequest;
use bsmr_execute::materialize::utils::dynamic_priority_handle::DynamicPriorityHandle;
use bsmr_execute::output_size::OutputSize;
use bsmr_execute::re::error::RemoteExecutionError;
use bsmr_execute::re::manager::ReConnectionManager;
use bsmr_fs::error::IoResultExt;
use bsmr_fs::fs_util;
use bsmr_fs::fs_util::ReadDir;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_hash::StdBsmrHashMap;
use bsmr_hash::StdBsmrHashSet;
use bsmr_http::HttpClient;
use chrono::Duration;
use chrono::Utc;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use futures::future::BoxFuture;
use futures::future::Future;
use futures::future::FutureExt;
use futures::future::TryFutureExt;
use gazebo::prelude::VecExt;
use remote_execution::NamedDigest;
use remote_execution::NamedDigestWithPermissions;
use remote_execution::TCode;
use remote_execution::TDigest;
use tracing::instrument;

use crate::materializers::deferred::ArtifactMaterializationMethod;
use crate::materializers::deferred::ArtifactMaterializationStage;
use crate::materializers::deferred::ArtifactTree;
use crate::materializers::deferred::LowPriorityMaterializerCommand;
use crate::materializers::deferred::MaterializeEntryError;
use crate::materializers::deferred::MaterializerSender;
use crate::materializers::deferred::SharedMaterializingError;
use crate::materializers::deferred::Version;
use crate::materializers::deferred::WriteFile;
use crate::materializers::deferred::artifact_tree::MaterializationMethodToProto;
use crate::materializers::deferred::clean_stale::CleanInvalidatedPathRequest;
use crate::materializers::immediate;
use crate::materializers::io::MaterializeTreeStructure;
use crate::materializers::io::materialize_files;

#[derive(Allocative)]
pub struct DefaultIoHandler {
    fs: ProjectRoot,
    digest_config: DigestConfig,
    output_path: ProjectRelativePathBuf,
    re_client_manager: Arc<ReConnectionManager>,
    /// Executor for blocking IO operations
    io_executor: Arc<dyn BlockingExecutor>,
    http_client: HttpClient,
    /// Receives the bytes of every CAS download, so later local action cache hits find them.
    local_cache: Arc<LocalActionCache>,
}

struct MaterializationStat {
    file_count: u64,
    total_bytes: u64,
}

#[async_trait]
pub trait IoHandler: Sized + Sync + Send + 'static {
    fn write<'a>(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        write: Arc<WriteFile>,
        version: Version,
        command_sender: Arc<MaterializerSender<Self>>,
        cancellations: &'a CancellationContext,
    ) -> BoxFuture<'a, Result<(), SharedMaterializingError>>;

    async fn immediate_write<'a>(
        self: &Arc<Self>,
        generate: Box<dyn FnOnce() -> bsmr_error::Result<Vec<WriteRequest>> + Send + 'a>,
    ) -> bsmr_error::Result<Vec<ArtifactValue>>;

    fn clean_path<'a>(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        version: Version,
        command_sender: Arc<MaterializerSender<Self>>,
        cancellations: &'a CancellationContext,
    ) -> BoxFuture<'a, Result<(), bsmr_error::Error>>;

    async fn clean_invalidated_path<'a>(
        self: &Arc<Self>,
        request: CleanInvalidatedPathRequest,
        cancellations: &'a CancellationContext,
    ) -> bsmr_error::Result<()>;

    async fn materialize_entry(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        method: Arc<ArtifactMaterializationMethod>,
        entry: ActionDirectoryEntry<ActionSharedDirectory>,
        priority_control: DynamicPriorityHandle,
        event_dispatcher: EventDispatcher,
        cancellations: &CancellationContext,
    ) -> Result<(), MaterializeEntryError>;

    fn create_ttl_refresh(
        self: &Arc<Self>,
        tree: &ArtifactTree,
        min_ttl: Duration,
    ) -> Option<BoxFuture<'static, bsmr_error::Result<()>>>;

    fn read_dir(&self, path: &AbsNormPathBuf) -> bsmr_error::Result<ReadDir>;
    fn output_path(&self) -> &ProjectRelativePathBuf;
    fn re_client_manager(&self) -> &Arc<ReConnectionManager>;
    fn fs(&self) -> &ProjectRoot;
    fn digest_config(&self) -> DigestConfig;
}

impl DefaultIoHandler {
    pub fn new(
        fs: ProjectRoot,
        digest_config: DigestConfig,
        output_path: ProjectRelativePathBuf,
        re_client_manager: Arc<ReConnectionManager>,
        io_executor: Arc<dyn BlockingExecutor>,
        http_client: HttpClient,
        local_cache: Arc<LocalActionCache>,
    ) -> Self {
        Self {
            fs,
            digest_config,
            output_path,
            re_client_manager,
            io_executor,
            http_client,
            local_cache,
        }
    }

    /// Chooses placement only after checking the actual source and destination devices.
    ///
    /// A clone never touches its source. A hard link shares the source inode, so it is used only
    /// for build outputs, never source files, and only when the copy keeps the source's mode.
    fn place_copy(&self, copied: &CopiedArtifact) -> bsmr_error::Result<CopiedFileMode> {
        #[cfg(unix)]
        if matches!(copied.mode, CopiedFileMode::Copy { .. })
            && self.local_cache.materialization() != LocalCacheMaterialization::Copy
        {
            let mut walk =
                unordered_entry_walk(copied.dest_entry.as_ref().map_dir(Directory::as_ref));
            while let Some((path, entry)) = walk.next() {
                if let DirectoryEntry::Leaf(ActionDirectoryMember::File(_)) = entry {
                    let source = self.fs.resolve(copied.src.join(path.get()));
                    let destination = self.fs.resolve(copied.dest.join(path.get()));
                    let parent = destination.parent().ok_or_else(|| {
                        bsmr_error::internal_error!("placement destination has no parent")
                    })?;
                    if fs_util::metadata(source).categorize_internal()?.dev()
                        != fs_util::metadata(parent).categorize_internal()?.dev()
                    {
                        return Ok(copied.mode);
                    }
                }
            }
        }
        Ok(match (copied.mode, self.local_cache.materialization()) {
            (
                CopiedFileMode::Copy {
                    executable_bit_override,
                },
                LocalCacheMaterialization::Reflink,
            ) => CopiedFileMode::Clone {
                executable_bit_override,
            },
            (
                CopiedFileMode::Copy {
                    executable_bit_override: None,
                },
                LocalCacheMaterialization::Hardlink,
            ) if copied.src.starts_with(&self.output_path) => CopiedFileMode::HardLinkReadOnly,
            (mode, _) => mode,
        })
    }
    /// Materializes an `entry` at `path`, using the materialization `method`
    #[instrument(level = "debug", skip(self, stat, cancellations), fields(path = %path, method = %method, entry = %entry))]
    async fn materialize_entry_span(
        &self,
        path: ProjectRelativePathBuf,
        method: Arc<ArtifactMaterializationMethod>,
        entry: ActionDirectoryEntry<ActionSharedDirectory>,
        priority_control: DynamicPriorityHandle,
        stat: &mut MaterializationStat,
        cancellations: &CancellationContext,
    ) -> Result<(), MaterializeEntryError> {
        // Materialize the dir structure, and symlinks
        self.io_executor
            .execute_io(
                Box::new(MaterializeTreeStructure {
                    path: path.clone(),
                    entry: entry.dupe(),
                }),
                cancellations,
            )
            .await?;

        // Materialize files
        match method.as_ref() {
            ArtifactMaterializationMethod::CasDownload { info } => {
                let mut files = Vec::new();
                let mut downloaded = Vec::new();

                {
                    let mut walk = unordered_entry_walk(entry.as_ref().map_dir(Directory::as_ref));

                    while let Some((entry_path, entry)) = walk.next() {
                        if let DirectoryEntry::Leaf(ActionDirectoryMember::File(f)) = entry {
                            let name = path.join(entry_path.get());
                            let digest = maybe_tombstone_digest(f.digest.data())?.to_re();

                            tracing::trace!(name = %name, digest = %digest, "push download");
                            let absolute = self.fs.resolve(&name);
                            downloaded.push((f.digest.dupe(), absolute.clone().into_path_buf()));
                            let name = absolute.as_maybe_relativized_str()?.to_owned();

                            files.push(NamedDigestWithPermissions {
                                named_digest: NamedDigest {
                                    name,
                                    digest,
                                    ..Default::default()
                                },
                                is_executable: f.is_executable,
                                ..Default::default()
                            });
                        }
                    }
                }
                stat.file_count = files.len().try_into().unwrap_or_default();
                stat.total_bytes = files
                    .iter()
                    .map(|x| u64::try_from(x.named_digest.digest.size_in_bytes).unwrap_or_default())
                    .sum();

                let connection = self.re_client_manager.get_re_connection();
                let re_client = connection.get_client().with_use_case(info.re_use_case);

                re_client
                    .materialize_files(files, priority_control.dupe())
                    .await
                    .map_err(|e| match e.find_typed_context::<RemoteExecutionError>() {
                        Some(re_error) if re_error.code == TCode::NOT_FOUND => {
                            MaterializeEntryError::NotFound(CasNotFoundError {
                                path: Arc::from(path),
                                info: info.dupe(),
                                directory: entry,
                                error: Arc::from(e),
                            })
                        }
                        _ => MaterializeEntryError::Error(e.context({
                            format!("Error materializing files declared by action: {info}")
                        })),
                    })?;

                // The download was verified as it streamed. The copy into the local CAS hashes the
                // bytes it writes, because the output path can change before the copy reads it, and
                // runs off the build path; the command waits for it before it ends.
                let cache = self.local_cache.dupe();
                let io_executor = self.io_executor.dupe();
                let digest_config = self.digest_config;
                let publication = tokio::spawn(async move {
                    let published = io_executor
                        .execute_io_inline(|| {
                            let publication = cache.begin_publication()?;
                            parallel_cache_io(&downloaded, |(digest, source)| {
                                publication.publish_file(digest, source, digest_config)
                            })
                        })
                        .await;
                    if let Err(error) = published {
                        tracing::warn!(
                            "local action cache did not keep downloaded outputs: {error:#}"
                        );
                    }
                });
                self.local_cache.track_publication(publication);
            }
            ArtifactMaterializationMethod::LocalCache {
                cache,
                pin,
            } => {
                let mut files = Vec::new();
                {
                    let mut walk = unordered_entry_walk(entry.as_ref().map_dir(Directory::as_ref));
                    while let Some((entry_path, entry)) = walk.next() {
                        if let DirectoryEntry::Leaf(ActionDirectoryMember::File(file)) = entry {
                            stat.file_count += 1;
                            stat.total_bytes += file.digest.size();
                            files.push((
                                self.fs.resolve(path.join(entry_path.get())).into_path_buf(),
                                file.digest.dupe(),
                                file.is_executable,
                            ));
                        }
                    }
                }
                let pin = pin.dupe();
                let restored = self
                    .io_executor
                    .execute_io_inline(|| cache.restore_files(&files))
                    .await;
                drop(pin);
                restored?;
            }
            ArtifactMaterializationMethod::HttpDownload { info } => {
                async {
                    let downloaded = http_download(
                        &self.http_client,
                        &self.fs,
                        self.digest_config,
                        &path,
                        &info.url,
                        &info.checksum,
                        info.metadata.is_executable,
                    )
                    .await?;

                    // Check that the size we got was the one that we expected. This isn't strictly
                    // speaking necessary here, but since an invalid size would break actions
                    // running on RE, it's a good idea to catch it here when materializing so that
                    // our test suite can surface bugs when downloading things locally.
                    if downloaded.size() != info.metadata.digest.size() {
                        return Err(bsmr_error::bsmr_error!(
                            ErrorTag::DownloadSizeMismatch,
                            "Downloaded size ({}) does not match expected size ({})",
                            downloaded.size(),
                            info.metadata.digest.size(),
                        ));
                    }
                    stat.file_count = 1;
                    stat.total_bytes = info.metadata.digest.size();
                    Ok(())
                }
                .boxed()
                .await
                .with_bsmr_error_context(|| {
                    format!(
                        "Error materializing HTTP resource declared by target `{}`",
                        info.owner
                    )
                })?;
            }
            ArtifactMaterializationMethod::LocalCopy(_, copied_artifacts) => {
                self.io_executor
                    .execute_io_inline(|| {
                        for a in copied_artifacts {
                            let count_and_bytes = a.dest_entry.calc_output_count_and_bytes(false);
                            stat.file_count += count_and_bytes.count;
                            stat.total_bytes += count_and_bytes.bytes;

                            materialize_files(
                                a.dest_entry.as_ref(),
                                &self.fs.resolve(&a.src),
                                &self.fs.resolve(&a.dest),
                                self.place_copy(a)?,
                            )?;
                        }
                        Ok(())
                    })
                    .await?;
            }
            ArtifactMaterializationMethod::Write(write) => {
                stat.file_count = 1;
                self.io_executor
                    .execute_io_inline(|| {
                        let data =
                            zstd::bulk::decompress(&write.compressed_data, write.decompressed_size)
                                .bsmr_error_context("Error decompressing data")?;
                        stat.total_bytes = write.decompressed_size as u64;
                        self.fs.write_file(&path, data, write.is_executable)
                    })
                    .await?;
            }
            #[cfg(test)]
            ArtifactMaterializationMethod::Test => unimplemented!(),
        };
        Ok(())
    }
}

#[async_trait]
impl IoHandler for DefaultIoHandler {
    fn write<'a>(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        write: Arc<WriteFile>,
        version: Version,
        command_sender: Arc<MaterializerSender<Self>>,
        cancellations: &'a CancellationContext,
    ) -> BoxFuture<'a, Result<(), SharedMaterializingError>> {
        self.io_executor
            .execute_io(
                Box::new(WriteIoRequest {
                    path,
                    write,
                    version,
                    command_sender,
                }),
                cancellations,
            )
            .map_err(SharedMaterializingError::Error)
            .boxed()
    }

    async fn immediate_write<'a>(
        self: &Arc<Self>,
        generate: Box<dyn FnOnce() -> bsmr_error::Result<Vec<WriteRequest>> + Send + 'a>,
    ) -> bsmr_error::Result<Vec<ArtifactValue>> {
        immediate::write_to_disk(
            self.fs(),
            self.io_executor.as_ref(),
            self.digest_config(),
            generate,
        )
        .await
    }

    fn clean_path<'a>(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        version: Version,
        command_sender: Arc<MaterializerSender<Self>>,
        cancellations: &'a CancellationContext,
    ) -> BoxFuture<'a, Result<(), bsmr_error::Error>> {
        self.io_executor
            .execute_io(
                Box::new(CleanIoRequest {
                    path,
                    version,
                    command_sender,
                }),
                cancellations,
            )
            .map(|r| r)
            .boxed()
    }

    /// Used to clean paths that are already invalidated and don't need to notify the materializer
    async fn clean_invalidated_path<'a>(
        self: &Arc<Self>,
        request: CleanInvalidatedPathRequest,
        cancellations: &'a CancellationContext,
    ) -> bsmr_error::Result<()> {
        self.io_executor
            .execute_io(Box::new(request), cancellations)
            .await
    }

    /// Materializes an `entry` at `path`, using the materialization `method`
    #[instrument(level = "debug", skip(self, cancellations), fields(path = %path, method = %method, entry = %entry))]
    async fn materialize_entry(
        self: &Arc<Self>,
        path: ProjectRelativePathBuf,
        method: Arc<ArtifactMaterializationMethod>,
        entry: ActionDirectoryEntry<ActionSharedDirectory>,
        priority_control: DynamicPriorityHandle,
        event_dispatcher: EventDispatcher,
        cancellations: &CancellationContext,
    ) -> Result<(), MaterializeEntryError> {
        let action_digest = match method.as_ref() {
            ArtifactMaterializationMethod::CasDownload { info } => {
                info.action_digest().map(|digest| digest.to_string())
            }
            _ => None,
        };
        let materialization_start = bsmr_data::MaterializationStart {
            action_digest: action_digest.clone(),
        };
        event_dispatcher
            .span_async(materialization_start, async move {
                let path_string = path.as_str().to_owned();
                let mut stat = MaterializationStat {
                    file_count: 0,
                    total_bytes: 0,
                };
                let res = self
                    .materialize_entry_span(
                        path,
                        method.dupe(),
                        entry,
                        priority_control,
                        &mut stat,
                        cancellations,
                    )
                    .await;
                let error = res.as_ref().err().map(|e| format!("{e:#}"));

                (
                    res,
                    bsmr_data::MaterializationEnd {
                        action_digest,
                        file_count: stat.file_count,
                        total_bytes: stat.total_bytes,
                        path: path_string,
                        success: error.is_none(),
                        error,
                        method: Some(method.to_proto() as i32),
                    },
                )
            })
            .await?;
        Ok(())
    }

    fn create_ttl_refresh(
        self: &Arc<Self>,
        tree: &ArtifactTree,
        min_ttl: Duration,
    ) -> Option<BoxFuture<'static, bsmr_error::Result<()>>> {
        create_ttl_refresh(tree, &self.re_client_manager, min_ttl, self.digest_config)
            .map(|f| f.boxed())
    }

    fn read_dir(&self, path: &AbsNormPathBuf) -> bsmr_error::Result<ReadDir> {
        fs_util::read_dir(path).categorize_internal()
    }

    fn output_path(&self) -> &ProjectRelativePathBuf {
        &self.output_path
    }

    fn re_client_manager(&self) -> &Arc<ReConnectionManager> {
        &self.re_client_manager
    }

    fn fs(&self) -> &ProjectRoot {
        &self.fs
    }

    fn digest_config(&self) -> DigestConfig {
        self.digest_config
    }
}

/// This is used for testing to ingest digests (via BSMR_TEST_TOMBSTONED_DIGESTS).
fn maybe_tombstone_digest(digest: &FileDigest) -> bsmr_error::Result<&FileDigest> {
    // This has to be of size 1 since size 0 will result in the RE client just producing an empty
    // instead of a not-found error.
    static TOMBSTONE_DIGEST: LazyLock<FileDigest> =
        LazyLock::new(|| FileDigest::new_sha1([0; 20], 1));

    fn convert_digests(val: &str) -> bsmr_error::Result<StdBsmrHashSet<FileDigest>> {
        val.split(' ')
            .map(|digest| {
                let digest = TDigest::from_str(digest)
                    .map_err(|e| from_any_with_tag(e, ErrorTag::InvalidDigest))
                    .with_bsmr_error_context(|| format!("Invalid digest: `{digest}`"))?;
                // This code is only used by E2E tests, so while it's not *a test*, testing_default
                // is an OK choice here.
                let digest = FileDigest::from_re(&digest, DigestConfig::testing_default())?;
                bsmr_error::Ok(digest)
            })
            .collect()
    }

    let tombstoned_digests = bsmr_env!(
        "BSMR_TEST_TOMBSTONED_DIGESTS",
        type=StdBsmrHashSet<FileDigest>,
        converter=convert_digests,
        applicability=testing,
    )?;
    if let Some(digests) = tombstoned_digests {
        if digests.contains(digest) {
            return Ok(&*TOMBSTONE_DIGEST);
        }
    }

    Ok(digest)
}

/// Spawn a task to refresh TTLs.
pub(super) fn create_ttl_refresh(
    tree: &ArtifactTree,
    re_manager: &Arc<ReConnectionManager>,
    min_ttl: Duration,
    digest_config: DigestConfig,
) -> Option<impl Future<Output = bsmr_error::Result<()>> + use<>> {
    let mut digests_to_refresh = StdBsmrHashMap::<_, StdBsmrHashSet<_>>::new();

    let ttl_deadline = Utc::now() + min_ttl;

    for data in tree.iter_without_paths() {
        let (entry, method) = match &data.stage {
            ArtifactMaterializationStage::Declared { entry, method } => (entry, method),
            ArtifactMaterializationStage::Materialized {
                metadata,
                method: Some(method),
                ..
            } => (metadata, method),
            ArtifactMaterializationStage::Materialized { method: None, .. } => continue,
        };
        if let ArtifactMaterializationMethod::CasDownload { info } = method.as_ref() {
            let mut walk = unordered_entry_walk(entry.as_ref().map_dir(Directory::as_ref));
            while let Some((_entry_path, entry)) = walk.next() {
                if let DirectoryEntry::Leaf(ActionDirectoryMember::File(file)) = entry {
                    let needs_refresh = file.digest.expires().unwrap_or_default() < ttl_deadline;
                    tracing::trace!("{} needs_refresh: {}", file, needs_refresh);
                    if needs_refresh {
                        digests_to_refresh
                            .entry(info.re_use_case)
                            .or_default()
                            .insert(file.digest.dupe());
                    }
                }
            }
        }
    }

    if digests_to_refresh.is_empty() {
        return None;
    }

    let re_manager = re_manager.dupe();

    let fut = async move {
        // We need to pick *a number* to not send an unbounded amount of digests here. 500 seems
        // broadly reasonable.
        const REFRESH_CHUNK_SIZE: usize = 500;

        let re_connection = re_manager.get_re_connection();
        let re_client = re_connection.get_client();

        for (use_case, digests_to_refresh) in digests_to_refresh {
            let mut digests_to_refresh = digests_to_refresh.into_iter().collect::<Vec<_>>();
            digests_to_refresh.sort();

            for chunk in digests_to_refresh.as_slice().chunks(REFRESH_CHUNK_SIZE) {
                tracing::debug!("Update {} TTLs", chunk.len());

                let digests_expires = re_client
                    .dupe()
                    .with_use_case(use_case)
                    .get_digest_expirations(chunk.iter().map(|d| d.to_re()).collect())
                    .await?;

                let mut digests_expires = digests_expires.into_try_map(|(digest, expires)| {
                    bsmr_error::Ok((FileDigest::from_re(&digest, digest_config)?, expires))
                })?;
                digests_expires.sort();

                if chunk.len() != digests_expires.len() {
                    return Err(bsmr_error::bsmr_error!(
                        ErrorTag::DigestTtlMismatch,
                        "Invalid response from get_digests_ttl: expected {}, got {} digests",
                        chunk.len(),
                        digests_expires.len()
                    ));
                }

                for (digest, (matching_digest, expires)) in chunk.iter().zip(&digests_expires) {
                    if digest.data() != matching_digest {
                        return Err(bsmr_error::bsmr_error!(
                            ErrorTag::DigestTtlInvalidResponse,
                            "Invalid response from get_digests_ttl"
                        ));
                    }

                    digest.update_expires(*expires);
                }
            }
        }

        bsmr_error::Ok(())
    }
    .map(|res| {
        if let Err(e) = &res {
            tracing::info!("TTL Refresh failed: {:#}", e);
        }

        res
    });

    Some(fut)
}

struct WriteIoRequest {
    path: ProjectRelativePathBuf,
    write: Arc<WriteFile>,
    version: Version,
    command_sender: Arc<MaterializerSender<DefaultIoHandler>>,
}

impl WriteIoRequest {
    fn execute_inner(&self, project_fs: &ProjectRoot) -> bsmr_error::Result<()> {
        cleanup_path(project_fs, &self.path)?;
        let data =
            zstd::bulk::decompress(&self.write.compressed_data, self.write.decompressed_size)
                .bsmr_error_context("Error decompressing data")?;
        project_fs.write_file(&self.path, data, self.write.is_executable)?;
        Ok(())
    }
}

impl IoRequest for WriteIoRequest {
    fn execute(self: Box<Self>, project_fs: &ProjectRoot) -> bsmr_error::Result<()> {
        // NOTE: No spans here! We should perhaps add one, but this needs to be considered
        // carefully as it's a lot of spans, and we haven't historically emitted those for writes.
        let res = self.execute_inner(project_fs);

        // If the materializer has shut down, we ignore this.
        drop(self.command_sender.send_low_priority(
            LowPriorityMaterializerCommand::MaterializationFinished {
                path: self.path,
                timestamp: Utc::now(),
                version: self.version,
                result: res.dupe().map_err(SharedMaterializingError::Error),
            },
        ));

        res
    }
}

struct CleanIoRequest {
    path: ProjectRelativePathBuf,
    version: Version,
    command_sender: Arc<MaterializerSender<DefaultIoHandler>>,
}

impl IoRequest for CleanIoRequest {
    fn execute(self: Box<Self>, project_fs: &ProjectRoot) -> bsmr_error::Result<()> {
        // NOTE: No spans here! We should perhaps add one, but this needs to be considered
        // carefully as it's a lot of spans, and we haven't historically emitted those for writes.
        let res = cleanup_path(project_fs, &self.path);

        // If the materializer has shut down, we ignore this.
        drop(self.command_sender.send_low_priority(
            LowPriorityMaterializerCommand::CleanupFinished {
                path: self.path,
                version: self.version,
                result: res.dupe().map_err(SharedMaterializingError::Error),
            },
        ));

        res
    }
}
