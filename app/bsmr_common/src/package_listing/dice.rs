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

use allocative::Allocative;
use async_trait::async_trait;
use bsmr_core::cells::cell_path::CellPathRef;
use bsmr_core::package::PackageLabel;
use bsmr_events::dispatch::async_record_root_spans;
use bsmr_events::span::SpanId;
use bsmr_util::time_span::TimeSpan;
use dice::DiceComputations;
use dice::Key;
use dice::OkPagableValueSerialize;
use dice::ValueSerialize;
use dice_futures::cancellation::CancellationContext;
use dupe::Dupe;
use pagable::Pagable;
use pagable::pagable_typetag;
use smallvec::SmallVec;

use crate::file_ops::dice::DiceFileComputations;
use crate::package_listing::interpreter::InterpreterPackageListingResolver;
use crate::package_listing::listing::PackageListing;
use crate::package_listing::resolver::PackageListingResolver;
use crate::rust_graph::entry::Entry;

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum PrivatePackageError {
    #[error("reserved private Cargo package path exists on disk: `{0}`")]
    Collision(PackageLabel),
    #[error("reserved Go external-module package path exists on disk: `{0}`")]
    GoCollision(PackageLabel),
    #[error("missing generated Go manifest for external module package `{0}`; run `bsmr go sync`")]
    MissingGoManifest(PackageLabel),
}

#[derive(
    Clone,
    Dupe,
    derive_more::Display,
    Debug,
    Eq,
    Hash,
    PartialEq,
    Allocative,
    Pagable
)]
#[pagable_typetag(dice::DiceKeyDyn)]
pub struct PackageListingKey(pub PackageLabel);

pub struct PackageListingKeyActivationData {
    pub time_span: TimeSpan,
    pub spans: SmallVec<[SpanId; 1]>,
}

#[async_trait]
impl Key for PackageListingKey {
    type Value = bsmr_error::Result<PackageListing>;
    async fn compute(
        &self,
        ctx: &mut DiceComputations,
        _cancellations: &CancellationContext,
    ) -> Self::Value {
        let now = TimeSpan::start_now();

        let (result, spans) = async_record_root_spans(async {
            if let Some(entry) = Entry::parse(self.0)? {
                if DiceFileComputations::read_path_metadata_if_exists(ctx, self.0.as_cell_path())
                    .await?
                    .is_some()
                {
                    return Err(PrivatePackageError::Collision(self.0).into());
                }
                crate::rust_graph::dice::validate_entry(ctx, &entry).await?;
                return Ok(PackageListing::cargo_plan());
            }
            if crate::go_manifests::is_virtual_package(self.0) {
                if DiceFileComputations::read_path_metadata_if_exists(ctx, self.0.as_cell_path())
                    .await?
                    .is_some()
                {
                    return Err(PrivatePackageError::GoCollision(self.0).into());
                }
                let manifests = crate::go_manifests::get_go_manifests(ctx).await?;
                if !manifests.contains_key(&self.0) {
                    return Err(PrivatePackageError::MissingGoManifest(self.0).into());
                }
                return Ok(PackageListing::go_manifest());
            }
            InterpreterPackageListingResolver::new(ctx)
                .resolve(self.0.dupe())
                .await
        })
        .await;

        ctx.store_evaluation_data(PackageListingKeyActivationData {
            time_span: now.end_now(),
            spans,
        })?;

        result
    }

    fn equality(x: &Self::Value, y: &Self::Value) -> bool {
        match (x, y) {
            (Ok(x), Ok(y)) => x == y,
            _ => false,
        }
    }

    fn value_serialize() -> impl ValueSerialize<Value = Self::Value> {
        OkPagableValueSerialize::<Self::Value>::new()
    }
}

pub struct DicePackageListingResolver<'compute, 'dice>(pub &'compute mut DiceComputations<'dice>);

#[async_trait]
impl PackageListingResolver for DicePackageListingResolver<'_, '_> {
    async fn resolve(&mut self, package: PackageLabel) -> bsmr_error::Result<PackageListing> {
        self.0.compute(&PackageListingKey(package)).await?
    }

    async fn get_enclosing_package(
        &mut self,
        path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<PackageLabel> {
        InterpreterPackageListingResolver::new(self.0)
            .get_enclosing_package(path)
            .await
    }

    async fn get_enclosing_packages(
        &mut self,
        path: CellPathRef<'async_trait>,
        enclosing_violation_path: CellPathRef<'async_trait>,
    ) -> bsmr_error::Result<Vec<PackageLabel>> {
        InterpreterPackageListingResolver::new(self.0)
            .get_enclosing_packages(path, enclosing_violation_path)
            .await
    }
}

impl DicePackageListingResolver<'_, '_> {
    pub async fn resolve_package_listing(
        &mut self,
        package: PackageLabel,
    ) -> bsmr_error::Result<PackageListing> {
        self.resolve(package).await
    }
}
