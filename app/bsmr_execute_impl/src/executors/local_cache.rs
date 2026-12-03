//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Restores and publishes local command results through the shared disk AC/CAS.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bsmr_common::file_ops::metadata::FileMetadata;
use bsmr_common::file_ops::metadata::TrackedFileDigest;
use bsmr_core::content_hash::ContentBasedPathHash;
use bsmr_core::execution_types::executor_config::RemoteExecutorUseCase;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_directory::directory::directory::Directory;
use bsmr_directory::directory::directory_iterator::DirectoryIterator;
use bsmr_directory::directory::directory_iterator::DirectoryIteratorPathStack;
use bsmr_directory::directory::entry::DirectoryEntry;
use bsmr_directory::directory::walk::unordered_entry_walk;
use bsmr_error::BsmrErrorContext;
use bsmr_execute::artifact_value::ArtifactValue;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::directory::ActionDirectoryMember;
use bsmr_execute::directory::directory_to_re_tree;
use bsmr_execute::directory::extract_artifact_value;
use bsmr_execute::directory::re_tree_to_directory;
use bsmr_execute::execute::blocking::BlockingExecutor;
use bsmr_execute::execute::cache_uploader::CacheUploadInfo;
use bsmr_execute::execute::cache_uploader::CacheUploadOutcome;
use bsmr_execute::execute::cache_uploader::CacheUploadResults;
use bsmr_execute::execute::cache_uploader::DepFileCacheUploadOutcome;
use bsmr_execute::execute::cache_uploader::IntoRemoteDepFile;
use bsmr_execute::execute::cache_uploader::UploadCache;
use bsmr_execute::execute::executor_stage_async;
use bsmr_execute::execute::kind::CommandExecutionKind;
use bsmr_execute::execute::local_cache::LocalActionCache;
use bsmr_execute::execute::local_cache::LocalActionPin;
use bsmr_execute::execute::local_cache::LocalActionReservation;
use bsmr_execute::execute::local_cache::LocalActionResult;
use bsmr_execute::execute::local_cache::LocalCachePublication;
use bsmr_execute::execute::local_cache::LocalDigest;
use bsmr_execute::execute::local_cache::LocalOutputBlobs;
use bsmr_execute::execute::local_cache::LocalOutputDirectory;
use bsmr_execute::execute::local_cache::LocalOutputFile;
use bsmr_execute::execute::local_cache::parallel_cache_io;
use bsmr_execute::execute::manager::CommandExecutionManager;
use bsmr_execute::execute::manager::CommandExecutionManagerExt;
use bsmr_execute::execute::output::CommandStdStreams;
use bsmr_execute::execute::output::StdStreamPair;
use bsmr_execute::execute::prepared::PreparedCommand;
use bsmr_execute::execute::prepared::PreparedCommandOptionalExecutor;
use bsmr_execute::execute::request::CommandExecutionOutput;
use bsmr_execute::execute::result::CommandExecutionMetadata;
use bsmr_execute::execute::result::CommandExecutionResult;
use bsmr_execute::materialize::materializer::CasDownloadInfo;
use bsmr_execute::materialize::materializer::DeclareArtifactPayload;
use bsmr_execute::materialize::materializer::DeclareMatchOutcome;
use bsmr_execute::materialize::materializer::Materializer;
use bsmr_fs::paths::forward_rel_path::ForwardRelativePath;
use bsmr_hash::BsmrIndexMap;
use bsmr_util::time_span::TimeSpan;
use chrono::DateTime;
use chrono::Utc;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use prost::Message;
use remote_execution::TActionResult2;

use crate::incremental_actions_helper::save_content_based_incremental_state;

/// Checks the user-level disk cache before invoking a local command.
pub struct LocalActionCacheChecker {
    pub artifact_fs: ArtifactFs,
    pub materializer: Arc<dyn Materializer>,
    pub incremental_db_state: Arc<crate::sqlite::incremental_state_db::IncrementalDbState>,
    pub blocking_executor: Arc<dyn BlockingExecutor>,
    pub cache: Arc<LocalActionCache>,
    /// The remote CAS that supplies output bytes this cache never stored, if the executor has one.
    pub remote_cas: Option<RemoteExecutorUseCase>,
}

#[async_trait]
impl PreparedCommandOptionalExecutor for LocalActionCacheChecker {
    async fn maybe_execute(
        &self,
        command: &PreparedCommand<'_, '_>,
        manager: CommandExecutionManager,
        _cancellations: &CancellationContext,
    ) -> ControlFlow<CommandExecutionResult, CommandExecutionManager> {
        let action = command.prepared_action.action_and_blobs.action.dupe();
        let output_blobs = match self.remote_cas {
            Some(_) => LocalOutputBlobs::Optional,
            None => LocalOutputBlobs::Required,
        };
        let (result, pin) = match executor_stage_async(
            bsmr_data::CacheQuery {
                action_digest: action.to_string(),
                cache_type: bsmr_data::CacheType::ActionCache.into(),
            },
            async {
                loop {
                    if let Some(reservation) = self
                        .blocking_executor
                        .execute_io_inline(|| self.cache.try_reserve_action(&action, output_blobs))
                        .await?
                    {
                        break bsmr_error::Ok(reservation);
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            },
        )
        .await
        {
            Ok(LocalActionReservation::Hit { result, pin }) => (result, pin),
            Ok(LocalActionReservation::Lease(lease)) => {
                return ControlFlow::Continue(manager.with_local_action_lease(lease));
            }
            Err(error) => return ControlFlow::Break(manager.error("local_action_cache", error)),
        };

        let start = TimeSpan::start_now();
        let manager = manager.claim().await;
        let restored = executor_stage_async(
            bsmr_data::CacheHit {
                action_digest: action.to_string(),
                action_key: None,
                cache_type: bsmr_data::CacheType::ActionCache.into(),
            },
            restore_result(
                &self.artifact_fs,
                self.materializer.as_ref(),
                self.cache.dupe(),
                self.remote_cas,
                pin,
                command,
                result,
            ),
        )
        .await;
        let (outputs, streams, freshness) = match restored {
            Ok(restored) => restored,
            Err(error) => {
                return ControlFlow::Break(manager.error("local_action_cache_restore", error));
            }
        };
        let digest = action.dupe();
        let kind = if freshness.is_match() {
            CommandExecutionKind::UpToDate { digest }
        } else {
            CommandExecutionKind::LocalActionCache { digest }
        };

        let mut result = manager.success(
            kind,
            outputs,
            streams,
            CommandExecutionMetadata::empty(start.end_now()),
        );
        if let Some(run_action_key) = command.request.run_action_key()
            && !command.request.outputs_cleanup
        {
            save_content_based_incremental_state(
                run_action_key.clone(),
                &self.incremental_db_state,
                &self.artifact_fs,
                &result,
            );
        }
        tracing::info!(action = %action, "restored action from the local disk cache");
        result.cache_upload_result = bsmr_data::UploadResult::NotAttempted;
        ControlFlow::Break(result)
    }
}

/// Serves an action from the local disk cache before asking the remote action cache.
pub struct LayeredActionCacheChecker {
    pub local: Arc<dyn PreparedCommandOptionalExecutor>,
    pub remote: Arc<dyn PreparedCommandOptionalExecutor>,
}

#[async_trait]
impl PreparedCommandOptionalExecutor for LayeredActionCacheChecker {
    async fn maybe_execute(
        &self,
        command: &PreparedCommand<'_, '_>,
        manager: CommandExecutionManager,
        cancellations: &CancellationContext,
    ) -> ControlFlow<CommandExecutionResult, CommandExecutionManager> {
        let manager = self
            .local
            .maybe_execute(command, manager, cancellations)
            .await?;
        self.remote
            .maybe_execute(command, manager, cancellations)
            .await
    }
}

/// Publishes every result to the local disk cache and, when allowed, to the remote cache.
pub struct LayeredCacheUploader {
    pub local: Arc<dyn UploadCache>,
    pub remote: Arc<dyn UploadCache>,
}

#[async_trait]
impl UploadCache for LayeredCacheUploader {
    fn is_local_action_cache(&self) -> bool {
        self.local.is_local_action_cache()
    }

    async fn upload(
        &self,
        info: &CacheUploadInfo<'_>,
        result: &CommandExecutionResult,
        re_result: Option<TActionResult2>,
        dep_file_bundle: Option<&mut dyn IntoRemoteDepFile>,
        action: &bsmr_execute::execute::action_digest_and_blobs::ActionDigestAndBlobs,
    ) -> bsmr_error::Result<CacheUploadResults> {
        let local = self.local.upload(info, result, None, None, action).await?;
        // A dep file bundle is offered only when the action allows remote dep file uploads.
        if !info.destinations.remote && dep_file_bundle.is_none() {
            return Ok(local);
        }
        // Events carry one upload outcome per action, and a failed local publication already
        // returned an error, so the remote outcome is the one left to report.
        self.remote
            .upload(info, result, re_result, dep_file_bundle, action)
            .await
    }
}

/// Publishes successful command results to the user-level disk cache.
pub struct LocalActionCacheUploader {
    pub artifact_fs: ArtifactFs,
    pub blocking_executor: Arc<dyn BlockingExecutor>,
    pub cache: Arc<LocalActionCache>,
}

#[async_trait]
impl UploadCache for LocalActionCacheUploader {
    fn is_local_action_cache(&self) -> bool {
        true
    }

    async fn upload(
        &self,
        info: &CacheUploadInfo<'_>,
        result: &CommandExecutionResult,
        _re_result: Option<TActionResult2>,
        _dep_file_bundle: Option<&mut dyn IntoRemoteDepFile>,
        action: &bsmr_execute::execute::action_digest_and_blobs::ActionDigestAndBlobs,
    ) -> bsmr_error::Result<CacheUploadResults> {
        if !info.destinations.local {
            return Ok(CacheUploadResults {
                cache_upload_outcome: CacheUploadOutcome::ExecutorUploadDisabled,
                dep_file_cache_upload_outcome: DepFileCacheUploadOutcome::NoDepFileBundle,
                dep_file_cache_upload_key: None,
            });
        }
        if !result.was_locally_executed() && !result.has_remote_outputs() {
            return Ok(CacheUploadResults {
                cache_upload_outcome: CacheUploadOutcome::NonLocalExecution,
                dep_file_cache_upload_outcome: DepFileCacheUploadOutcome::NoDepFileBundle,
                dep_file_cache_upload_key: None,
            });
        }
        if !has_supported_output_roots(&self.artifact_fs, result)? {
            tracing::info!(
                action = %action.action,
                "kept an unsupported symlink output root out of the local action cache"
            );
            return Ok(CacheUploadResults {
                cache_upload_outcome: CacheUploadOutcome::ExecutorUploadDisabled,
                dep_file_cache_upload_outcome: DepFileCacheUploadOutcome::NoDepFileBundle,
                dep_file_cache_upload_key: None,
            });
        }
        let action_name = info.target.as_proto_action_name();
        if action_name.category == "python_wheel"
            && !is_portable_python_wheel_result(&self.artifact_fs, result)?
        {
            tracing::info!(
                action = %action.action,
                "kept a platform wheel out of the local action cache"
            );
            return Ok(CacheUploadResults {
                cache_upload_outcome: CacheUploadOutcome::ExecutorUploadDisabled,
                dep_file_cache_upload_outcome: DepFileCacheUploadOutcome::NoDepFileBundle,
                dep_file_cache_upload_key: None,
            });
        }
        let streams = result.report.std_streams.clone().into_bytes().await?;
        self.blocking_executor
            .execute_io_inline(|| {
                publish_result(
                    &self.artifact_fs,
                    &self.cache,
                    info.digest_config,
                    // Remote outputs stay deferred; their bytes reach the cache once materialized.
                    result.was_locally_executed(),
                    &result.outputs,
                    &streams,
                    &action.action,
                )
            })
            .await?;
        tracing::debug!(action = %action.action, "published action to the local disk cache");
        Ok(CacheUploadResults {
            cache_upload_outcome: CacheUploadOutcome::Success,
            dep_file_cache_upload_outcome: DepFileCacheUploadOutcome::NoDepFileBundle,
            dep_file_cache_upload_key: None,
        })
    }
}

async fn restore_result(
    artifact_fs: &ArtifactFs,
    materializer: &dyn Materializer,
    cache: Arc<LocalActionCache>,
    remote_cas: Option<RemoteExecutorUseCase>,
    pin: Arc<LocalActionPin>,
    command: &PreparedCommand<'_, '_>,
    result: LocalActionResult,
) -> bsmr_error::Result<(
    BsmrIndexMap<CommandExecutionOutput, ArtifactValue>,
    CommandStdStreams,
    DeclareMatchOutcome,
)> {
    let digest_config = command.digest_config;
    validate_output_paths(
        command
            .request
            .paths()
            .output_paths()
            .iter()
            .map(|(path, _)| path.to_string()),
        &result,
    )?;
    let mut input = command
        .request
        .paths()
        .input_directory()
        .clone()
        .into_builder();
    for file in &result.output_files {
        let digest = file.digest.to_file_digest(digest_config)?;
        input.insert(
            re_path(&file.path)?,
            DirectoryEntry::Leaf(ActionDirectoryMember::File(FileMetadata {
                digest,
                is_executable: file.executable,
            })),
        )?;
    }
    for output_directory in &result.output_directories {
        let digest = &output_directory.tree_digest;
        digest.to_file_digest(digest_config)?;
        let bytes = cache.read_blob(digest, digest_config)?.ok_or_else(|| {
            bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::MaterializationError,
                "Local cache tree disappeared after lookup: {}",
                digest.hash
            )
        })?;
        let tree = remote_execution::Tree::decode(bytes.as_slice())?;
        let directory =
            re_tree_to_directory(&tree, &DateTime::<Utc>::MAX_UTC, digest_config, true)?;
        input.insert(
            re_path(&output_directory.path)?,
            DirectoryEntry::Dir(directory),
        )?;
    }

    let mut declarations = Vec::with_capacity(command.request.paths().output_paths().len());
    let mut outputs = BsmrIndexMap::with_capacity(command.request.paths().output_paths().len());
    for (requested, (path, _)) in command
        .request
        .outputs()
        .zip(command.request.paths().output_paths())
    {
        if let Some(value) = extract_artifact_value(&input, path, digest_config)? {
            let configuration_path = if materializer.is_eager_materialization_enabled()
                && requested.has_content_based_path()
            {
                Some(
                    requested
                        .resolve_configuration_hash_path(artifact_fs)?
                        .path
                        .to_owned(),
                )
            } else {
                None
            };
            declarations.push(DeclareArtifactPayload {
                path: requested
                    .resolve(
                        artifact_fs,
                        requested
                            .has_content_based_path()
                            .then(|| value.content_based_path_hash())
                            .as_ref(),
                    )?
                    .path
                    .to_owned(),
                artifact: value.dupe(),
                configuration_path,
            });
            outputs.insert(requested.cloned(), value);
        }
    }

    // Checked before declaring, which would otherwise make every output match.
    let freshness = materializer
        .declare_match(
            declarations
                .iter()
                .map(|declaration| (declaration.path.clone(), declaration.artifact.dupe()))
                .collect(),
        )
        .await?;
    let mut stored = Vec::with_capacity(declarations.len());
    let mut deferred = Vec::new();
    for declaration in declarations {
        if has_artifact_blobs(&cache, &declaration.artifact)? {
            stored.push(declaration);
        } else {
            deferred.push(declaration);
        }
    }
    materializer
        .declare_local_cache_many(cache.dupe(), pin.dupe(), digest_config, stored)
        .await?;
    if !deferred.is_empty() {
        let re_use_case = remote_cas.ok_or_else(|| {
            bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::MaterializationError,
                "Local cache output blobs disappeared after lookup"
            )
        })?;
        materializer
            .declare_cas_many(
                Arc::new(CasDownloadInfo::new_declared(re_use_case)),
                deferred,
            )
            .await?;
    }

    let stdout = read_stream(&cache, &result.stdout, digest_config)?;
    let stderr = read_stream(&cache, &result.stderr, digest_config)?;
    drop(pin);
    Ok((
        outputs,
        CommandStdStreams::Local { stdout, stderr },
        freshness,
    ))
}

/// Reports whether every file of one output is stored in the local CAS.
fn has_artifact_blobs(
    cache: &LocalActionCache,
    artifact: &ArtifactValue,
) -> bsmr_error::Result<bool> {
    let mut walk = unordered_entry_walk(artifact.entry().as_ref().map_dir(Directory::as_ref));
    while let Some((_, entry)) = walk.next() {
        if let DirectoryEntry::Leaf(ActionDirectoryMember::File(file)) = entry
            && !cache.has_blob(&LocalDigest::from_file(&file.digest))?
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn validate_output_paths(
    expected: impl IntoIterator<Item = String>,
    result: &LocalActionResult,
) -> bsmr_error::Result<()> {
    let expected = expected.into_iter().collect::<BTreeSet<_>>();
    let paths = result
        .output_files
        .iter()
        .map(|output| output.path.as_str())
        .chain(
            result
                .output_directories
                .iter()
                .map(|output| output.path.as_str()),
        )
        .collect::<Vec<_>>();
    let actual = paths
        .iter()
        .map(|path| {
            let normalized = re_path(path)?;
            if normalized.as_str() != *path {
                return Err(bsmr_error::bsmr_error!(
                    bsmr_error::ErrorTag::MaterializationError,
                    "Local action cache output path is not canonical: {path}"
                ));
            }
            Ok(path.to_string())
        })
        .collect::<bsmr_error::Result<BTreeSet<_>>>()?;
    if paths.len() != actual.len() || actual != expected {
        return Err(bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::MaterializationError,
            "Local action cache output set does not match declared outputs: expected {expected:?}, cached {actual:?}"
        ));
    }
    Ok(())
}

fn read_stream(
    cache: &LocalActionCache,
    digest: &Option<LocalDigest>,
    digest_config: DigestConfig,
) -> bsmr_error::Result<Vec<u8>> {
    let Some(digest) = digest else {
        return Ok(Vec::new());
    };
    cache.read_blob(digest, digest_config)?.ok_or_else(|| {
        bsmr_error::bsmr_error!(
            bsmr_error::ErrorTag::MaterializationError,
            "Local cache stream disappeared after lookup: {}:{}",
            digest.hash,
            digest.size
        )
    })
}

/// Publishes finalized output bytes under the action's original output paths.
fn publish_result(
    artifact_fs: &ArtifactFs,
    cache: &LocalActionCache,
    digest_config: DigestConfig,
    copy_output_files: bool,
    outputs: &BsmrIndexMap<CommandExecutionOutput, ArtifactValue>,
    streams: &StdStreamPair<Vec<u8>>,
    action: &bsmr_execute::execute::action_digest::ActionDigest,
) -> bsmr_error::Result<()> {
    let mut manifest = LocalActionResult::default();
    let mut files = Vec::new();
    let mut trees = Vec::new();
    for (requested, value) in outputs {
        let command_hash = requested
            .has_content_based_path()
            .then_some(ContentBasedPathHash::OutputArtifact);
        let output = requested
            .as_ref()
            .resolve(artifact_fs, command_hash.as_ref())?;
        let content_hash = requested
            .has_content_based_path()
            .then(|| value.content_based_path_hash());
        let source = requested
            .as_ref()
            .resolve(artifact_fs, content_hash.as_ref())?;
        let root = artifact_fs.fs().resolve(source.path());
        match value.entry().as_ref() {
            DirectoryEntry::Leaf(ActionDirectoryMember::File(file)) => {
                files.push((file.digest.dupe(), root.into_path_buf()));
                manifest.output_files.push(LocalOutputFile {
                    path: output.path().to_string(),
                    digest: LocalDigest::from_file(&file.digest),
                    executable: file.is_executable,
                });
            }
            DirectoryEntry::Dir(directory) => {
                let mut walk =
                    unordered_entry_walk(DirectoryEntry::Dir(directory).map_dir(Directory::as_ref));
                while let Some((relative, entry)) = walk.next() {
                    if let DirectoryEntry::Leaf(ActionDirectoryMember::File(file)) = entry {
                        files.push((
                            file.digest.dupe(),
                            root.join(relative.get()).into_path_buf(),
                        ));
                    }
                }
                let tree = directory_to_re_tree(directory);
                let bytes = tree.encode_to_vec();
                let tree_digest =
                    TrackedFileDigest::from_content(&bytes, digest_config.cas_digest_config());
                trees.push((tree_digest.dupe(), bytes));
                manifest.output_directories.push(LocalOutputDirectory {
                    path: output.path().to_string(),
                    tree_digest: LocalDigest::from_file(&tree_digest),
                });
            }
            DirectoryEntry::Leaf(
                ActionDirectoryMember::Symlink(_) | ActionDirectoryMember::ExternalSymlink(_),
            ) => {
                return Err(bsmr_error::bsmr_error!(
                    bsmr_error::ErrorTag::CacheUploadFailed,
                    "Local action cache does not support a symlink as an output root: {}",
                    output.path()
                ));
            }
        }
    }
    let publication = cache.begin_publication()?;
    if copy_output_files {
        parallel_cache_io(&files, |(digest, source)| {
            publication.publish_file(digest, source, digest_config)
        })?;
    }
    for (digest, bytes) in trees {
        publication.publish_bytes(&digest, &bytes, digest_config)?;
    }
    manifest.stdout = publish_stream(&publication, &streams.stdout, digest_config)?;
    manifest.stderr = publish_stream(&publication, &streams.stderr, digest_config)?;
    publication.finish(action, &manifest)
}

fn publish_stream(
    publication: &LocalCachePublication<'_>,
    bytes: &[u8],
    digest_config: DigestConfig,
) -> bsmr_error::Result<Option<LocalDigest>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    let digest = TrackedFileDigest::from_content(bytes, digest_config.cas_digest_config());
    publication.publish_bytes(&digest, bytes, digest_config)?;
    Ok(Some(LocalDigest::from_file(&digest)))
}

fn re_path(path: &str) -> bsmr_error::Result<&ForwardRelativePath> {
    ForwardRelativePath::new_trim_trailing_slashes(path)
        .bsmr_error_context("Path received from the local cache is not normalized")
}

fn is_portable_python_wheel_result(
    artifact_fs: &ArtifactFs,
    result: &CommandExecutionResult,
) -> bsmr_error::Result<bool> {
    let mut wheel_count = 0;
    let mut all_portable = true;
    for output in result.resolve_outputs(artifact_fs) {
        let (_, value) = output?;
        let DirectoryEntry::Dir(directory) = value.entry().as_ref() else {
            continue;
        };
        let mut walk = unordered_entry_walk(DirectoryEntry::Dir(directory.as_ref()));
        while let Some((path, entry)) = walk.next() {
            if !matches!(entry, DirectoryEntry::Leaf(ActionDirectoryMember::File(_))) {
                continue;
            }
            let Some(name) = path.path().last().map(|name| name.as_str()) else {
                continue;
            };
            if name.ends_with(".whl") {
                wheel_count += 1;
                all_portable &= pure_python_wheel_name(name);
            }
        }
    }
    Ok(wheel_count == 1 && all_portable)
}

fn has_supported_output_roots(
    artifact_fs: &ArtifactFs,
    result: &CommandExecutionResult,
) -> bsmr_error::Result<bool> {
    for output in result.resolve_outputs(artifact_fs) {
        let (_, value) = output?;
        if matches!(
            value.entry().as_ref(),
            DirectoryEntry::Leaf(
                ActionDirectoryMember::Symlink(_) | ActionDirectoryMember::ExternalSymlink(_)
            )
        ) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn pure_python_wheel_name(name: &str) -> bool {
    let Some(stem) = name.strip_suffix(".whl") else {
        return false;
    };
    let mut fields = stem.rsplitn(4, '-');
    matches!(fields.next(), Some("any"))
        && matches!(fields.next(), Some("none"))
        && fields.next().is_some_and(|python| python.starts_with("py"))
        && fields.next().is_some()
}

#[cfg(test)]
#[path = "local_cache/publication_tests.rs"]
mod publication_tests;

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use bsmr_execute::execute::local_cache::LocalActionResult;
    use bsmr_execute::execute::local_cache::LocalDigest;
    use bsmr_execute::execute::local_cache::LocalOutputFile;

    use super::parallel_cache_io;
    use super::pure_python_wheel_name;
    use super::validate_output_paths;

    #[test]
    fn only_portable_pure_python_wheels_are_locally_cacheable() {
        assert!(pure_python_wheel_name(
            "django-6.2.dev20260813060032-py3-none-any.whl"
        ));
        assert!(pure_python_wheel_name("demo-1.0-py2.py3-none-any.whl"));
        assert!(!pure_python_wheel_name(
            "pyroaring-1.0-cp314-cp314-macosx_11_0_arm64.whl"
        ));
        assert!(!pure_python_wheel_name("not-a-wheel.txt"));
    }

    #[test]
    fn parallel_io_visits_every_value_exactly_once() -> bsmr_error::Result<()> {
        let values = (0..257).collect::<Vec<_>>();
        let visits = values
            .iter()
            .map(|_| AtomicUsize::new(0))
            .collect::<Vec<_>>();

        parallel_cache_io(&values, |value| {
            visits[*value].fetch_add(1, Ordering::Relaxed);
            Ok(())
        })?;

        assert!(
            visits
                .iter()
                .all(|visits| visits.load(Ordering::Relaxed) == 1)
        );
        Ok(())
    }

    #[test]
    fn cached_outputs_must_exactly_match_declared_outputs() -> bsmr_error::Result<()> {
        let result = LocalActionResult {
            output_files: vec![LocalOutputFile {
                path: "bsmr-out/result".to_owned(),
                digest: LocalDigest {
                    algorithm: "SHA256".to_owned(),
                    hash: "00".repeat(32),
                    size: 0,
                },
                executable: false,
            }],
            ..Default::default()
        };

        validate_output_paths(["bsmr-out/result".to_owned()], &result)?;
        assert!(validate_output_paths(["bsmr-out/other".to_owned()], &result).is_err());
        assert!(validate_output_paths([], &result).is_err());
        Ok(())
    }
}
