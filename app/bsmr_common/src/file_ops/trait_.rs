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

use async_trait::async_trait;
use bsmr_core::cells::cell_path::CellPathRef;
use bsmr_core::cells::name::CellName;
use bsmr_fs::paths::file_name::FileNameBuf;
use dice::LinearRecomputeDiceComputations;

use crate::file_ops::dice::DiceFileComputations;
use crate::file_ops::metadata::RawPathMetadata;
use crate::file_ops::metadata::ReadDirOutput;
use crate::ignores::file_ignores::FileIgnoreResult;

#[async_trait]
pub trait FileOps: Send + Sync {
    async fn read_file_if_exists(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<Option<String>>;

    /// Return the list of file outputs, sorted.
    async fn read_dir(&self, path: CellPathRef<'async_trait>) -> bsmr_error::Result<ReadDirOutput>;

    async fn is_ignored(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<FileIgnoreResult>;

    async fn read_path_metadata_if_exists(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<Option<RawPathMetadata>>;

    async fn buildfiles<'a>(&self, cell: CellName) -> bsmr_error::Result<Arc<[FileNameBuf]>>;

    /// Reports whether `path` is backed by a generated Go manifest in the user state root.
    async fn has_go_manifest(&self, _path: CellPathRef<'async_trait>) -> bsmr_error::Result<bool> {
        Ok(false)
    }
}

/// A wrapper around DiceComputations for places that want to interact with a dyn FileOps.
///
/// In general, it's better to use DiceFileComputations directly.
pub struct DiceFileOps<'c, 'd>(pub &'c LinearRecomputeDiceComputations<'d>);

#[async_trait]
impl FileOps for DiceFileOps<'_, '_> {
    async fn read_file_if_exists(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<Option<String>> {
        DiceFileComputations::read_file_if_exists(&mut self.0.get(), path).await
    }

    async fn read_dir(&self, path: CellPathRef<'async_trait>) -> bsmr_error::Result<ReadDirOutput> {
        DiceFileComputations::read_dir(&mut self.0.get(), path).await
    }

    async fn read_path_metadata_if_exists(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<Option<RawPathMetadata>> {
        DiceFileComputations::read_path_metadata_if_exists(&mut self.0.get(), path).await
    }

    async fn is_ignored(
        &self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<FileIgnoreResult> {
        DiceFileComputations::is_ignored(&mut self.0.get(), path).await
    }

    async fn buildfiles<'a>(&self, cell: CellName) -> bsmr_error::Result<Arc<[FileNameBuf]>> {
        DiceFileComputations::buildfiles(&mut self.0.get(), cell).await
    }

    async fn has_go_manifest(&self, path: CellPathRef<'async_trait>) -> bsmr_error::Result<bool> {
        let manifests = crate::go_manifests::get_go_manifests(&mut self.0.get()).await?;
        Ok(crate::go_manifests::has_manifest(&manifests, path))
    }
}
