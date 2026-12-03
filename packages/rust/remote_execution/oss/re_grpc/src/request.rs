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

use std::sync::Arc;

pub use crate::digest::*;
use crate::grpc::Platform as TPlatform;
use crate::response::TActionResult2;

#[derive(Default)]
pub struct ActionResultRequest {
    pub digest: TDigest,
    pub platform: Option<TPlatform>,
    pub _dot_dot: (),
}

/// Hashes blob bytes in the order they arrive, so a download is verified without reading it back.
pub trait BlobHasher: Send {
    /// Feeds the next bytes of the blob.
    fn update(&mut self, bytes: &[u8]);

    /// Returns the lowercase hexadecimal hash of every byte fed so far.
    fn finish(self: Box<Self>) -> String;
}

/// Creates one fresh [`BlobHasher`] per downloaded blob.
pub type BlobHasherFactory = Arc<dyn Fn() -> Box<dyn BlobHasher> + Send + Sync>;

#[derive(Default)]
pub struct DownloadRequest {
    pub inlined_digests: Option<Vec<TDigest>>,
    pub file_digests: Option<Vec<NamedDigestWithPermissions>>,
    /// Verifies every blob against its digest while it streams; a mismatch fails the download.
    pub blob_hasher: Option<BlobHasherFactory>,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct NamedDigestWithPermissions {
    pub named_digest: NamedDigest,
    pub is_executable: bool,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct NamedDigest {
    pub name: String,
    pub digest: TDigest,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct UploadRequest {
    pub files_with_digest: Option<Vec<NamedDigest>>,
    pub inlined_blobs_with_digest: Option<Vec<InlinedBlobWithDigest>>,
    pub directories: Option<Vec<Path>>,
    pub upload_only_missing: bool,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct Path {
    pub path: String,
    pub follow_symlinks: bool,
    pub digest: Option<TDigest>,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct InlinedBlobWithDigest {
    pub blob: Vec<u8>,
    pub digest: TDigest,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct FindMissingBlobsRequest {
    pub digests: Vec<TDigest>,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct GetDigestsTtlRequest {
    pub digests: Vec<TDigest>,
    pub _dot_dot: (),
}

#[derive(Default)]
pub struct ExtendDigestsTtlRequest {
    pub digests: Vec<TDigest>,
    pub ttl: i64,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct ExecuteRequest {
    pub action_digest: TDigest,
    pub skip_cache_lookup: bool,
    pub execution_policy: Option<TExecutionPolicy>,
    pub host_runtime_requirements: THostRuntimeRequirements,
    pub gang: Option<GangSpecification>,
    pub _dot_dot: (),
}

#[derive(Clone)]
pub struct GangSpecification {
    pub workers_spec: GangWorkersSpec,
    pub _dot_dot: (),
}

#[derive(Clone)]
pub enum GangWorkersSpec {
    EnumeratedSpec(EnumeratedGangSpec),
}

impl GangWorkersSpec {
    pub fn enumerated_spec(spec: EnumeratedGangSpec) -> Self {
        GangWorkersSpec::EnumeratedSpec(spec)
    }
}

#[derive(Clone, Default)]
pub struct EnumeratedGangSpec {
    pub workers: Vec<GangMember>,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct GangMember {
    pub host_runtime_requirements: THostRuntimeRequirements,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct TDependency {
    pub smc_tier: String,
    pub id: String,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct TExecutionPolicy {
    pub priority: i32,
    pub affinity_keys: Vec<String>,
    pub region_preference: String,
    pub setup_preference_key: String,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct THostResourceRequirements {
    pub mem_bytes: i64,
    pub cpu_units: i64,
    pub input_files_bytes: i64,
    pub resource_units: i64,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct THostRuntimeRequirements {
    pub platform: TPlatform,
    pub host_resource_requirements: THostResourceRequirements,
    pub dependencies: Vec<TDependency>,
    pub _dot_dot: (),
}

#[derive(Clone, Default)]
pub struct WriteActionResultRequest {
    pub action_digest: TDigest,
    pub action_result: TActionResult2,
    pub platform: Option<TPlatform>,
    pub _dot_dot: (),
}
