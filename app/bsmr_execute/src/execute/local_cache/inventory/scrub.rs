//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Re-verifies stored blobs at rest, off the build path, and removes any whose bytes changed.

use std::collections::HashSet;
use std::fs;
use std::fs::File;
use std::io;
use std::sync::TryLockError;

use bsmr_common::file_ops::metadata::FileDigest;
use prost::Message;

use super::super::LocalActionCache;
use super::super::LocalActionResult;
use super::super::LocalCacheError;
use super::super::LocalDigest;
use super::super::io_error;
use super::cache_entries;
use super::read_action_result;
use crate::digest_config::DigestConfig;

/// Counts the work of one bounded scrub pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct LocalCacheScrub {
    pub verified_blobs: u64,
    pub verified_bytes: u64,
    pub removed_blobs: u64,
}

impl LocalActionCache {
    /// Re-hashes the blobs named by stored action results until `byte_budget` bytes are read,
    /// resuming after the action the previous pass ended on. A blob whose bytes no longer match
    /// its digest is deleted, so the next lookup misses and the action reruns or refetches.
    pub fn scrub(
        &self,
        byte_budget: u64,
        digest_config: DigestConfig,
    ) -> bsmr_error::Result<LocalCacheScrub> {
        let _lock = self.shared_lock()?;
        let mut actions = cache_entries(&self.root.join("ac"))?;
        actions.sort_by(|left, right| left.path.cmp(&right.path));
        // One pass at a time: a pass that finds another running has nothing left to do.
        let mut cursor = match self.scrub_cursor.try_lock() {
            Ok(cursor) => cursor,
            Err(TryLockError::WouldBlock) => return Ok(LocalCacheScrub::default()),
            Err(TryLockError::Poisoned(_)) => panic!("scrub cursor is never poisoned"),
        };
        let start = cursor
            .as_ref()
            .map_or(0, |last| actions.partition_point(|entry| &entry.path <= last));
        let mut scrub = LocalCacheScrub::default();
        let mut seen = HashSet::new();
        for action in actions[start..].iter().chain(&actions[..start]) {
            if scrub.verified_bytes >= byte_budget {
                break;
            }
            let result = read_action_result(&action.path)?;
            for digest in self.stored_digests(&result)? {
                if seen.insert(self.blob_path(&digest)) {
                    self.scrub_blob(&digest, digest_config, &mut scrub)?;
                }
            }
            *cursor = Some(action.path.clone());
        }
        Ok(scrub)
    }

    /// Lists every blob digest an action result names, including files inside stored trees.
    fn stored_digests(&self, result: &LocalActionResult) -> bsmr_error::Result<Vec<LocalDigest>> {
        let mut digests: Vec<LocalDigest> = result
            .output_files
            .iter()
            .map(|file| file.digest.clone())
            .chain(result.stdout.iter().cloned())
            .chain(result.stderr.iter().cloned())
            .collect();
        for directory in &result.output_directories {
            let tree_digest = &directory.tree_digest;
            digests.push(tree_digest.clone());
            let Some(tree_bytes) = self.read_blob_unverified(tree_digest)? else {
                continue;
            };
            let tree = remote_execution::Tree::decode(tree_bytes.as_slice()).map_err(|source| {
                LocalCacheError::DecodeTree {
                    path: self.blob_path(tree_digest),
                    source,
                }
            })?;
            for file in tree
                .root
                .iter()
                .chain(tree.children.iter())
                .flat_map(|directory| &directory.files)
            {
                let file = file
                    .digest
                    .as_ref()
                    .ok_or(LocalCacheError::MissingFileDigest)?;
                digests.push(LocalDigest {
                    algorithm: tree_digest.algorithm.clone(),
                    hash: file.hash.clone(),
                    size: file.size_bytes,
                });
            }
        }
        Ok(digests)
    }

    /// Hashes one stored blob and deletes it when its bytes no longer match its digest.
    fn scrub_blob(
        &self,
        digest: &LocalDigest,
        digest_config: DigestConfig,
        scrub: &mut LocalCacheScrub,
    ) -> bsmr_error::Result<()> {
        let path = self.blob_path(digest);
        let expected = digest.to_file_digest(digest_config)?;
        let input = match File::open(&path) {
            Ok(input) => input,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(io_error("open", &path, error)),
        };
        let obtained = FileDigest::from_reader(input, digest_config.cas_digest_config())?;
        scrub.verified_blobs += 1;
        scrub.verified_bytes += obtained.size();
        if obtained == *expected.data() {
            return Ok(());
        }
        fs::remove_file(&path).map_err(|error| io_error("remove corrupt blob", &path, error))?;
        scrub.removed_blobs += 1;
        tracing::warn!(
            path = %path.display(),
            expected = %expected,
            obtained = %obtained,
            "removed a local action cache blob whose bytes no longer match its digest"
        );
        Ok(())
    }
}
