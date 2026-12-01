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

use std::sync::LazyLock;

use bsmr_core::cells::cell_path::CellPath;
use bsmr_core::package::PackageLabel;
use bsmr_hash::StdBsmrHashSet;
use dice::DiceTransaction;
use dice_futures::drop::DropTogether;
use dice_futures::spawn::spawn_dropcancel;
use dupe::Dupe;
use futures::Stream;
use futures::StreamExt;
use futures::channel::mpsc;
use futures::future::FutureExt;
use futures::stream::FuturesUnordered;
use gazebo::prelude::*;
use tokio::sync::Semaphore;

use crate::file_ops::trait_::DiceFileOps;
use crate::file_ops::trait_::FileOps;
use crate::native_toolchains::is_go_acquisition;
use crate::package_listing::find_build_source;
use crate::package_listing::is_python_virtual_environment;

/// Resolves a list of CellPath to a stream of Package representing all the
/// packages recursively contained in the paths (used for resolving patterns
/// like `//module/...`). There's no guarantees about the order that results
/// are returned, if ordering is important the caller needs to handle it.
pub fn find_package_roots_stream(
    ctx: &DiceTransaction,
    paths: Vec<CellPath>,
) -> impl Stream<Item = bsmr_error::Result<PackageLabel>> + '_ {
    // Ideally we wouldn't take a Transaction here, but if we pull things like the package_listing_resolver
    // out of the ctx, that resolver would have a lifetime bound to the ctx and then we couldn't
    // do a tokio::spawn. So, we need to only pull those things out within the spawned task.
    // This will likely need to be changed to be another trait so we can write some tests.

    // TODO(cjhopman): Convert this to a inline defined stream when support for those is good.
    let (packages_tx, packages_rx) = mpsc::unbounded();

    // We don't wait on the task finishing. The packages_rx we return will naturally end when the tx side is dropped.
    let ctx_data = ctx.per_transaction_data();
    let mut ctx = ctx.dupe();
    let spawned = spawn_dropcancel(
        |_cancellations| {
            async move {
                // ignore because the errors will be sent back via the stream
                drop(
                    ctx.with_linear_recompute(|ctx| async move {
                        collect_package_roots(&DiceFileOps(&ctx), paths, |res| {
                            packages_tx.unbounded_send(res)
                        })
                        .await
                    })
                    .await,
                );

                bsmr_error::Ok(())
            }
            .boxed()
        },
        &*ctx_data.spawner,
        ctx_data,
    );

    DropTogether::new(packages_rx, spawned)
}

pub async fn collect_package_roots<E>(
    file_ops: &dyn FileOps,
    paths: Vec<CellPath>,
    mut collector: impl FnMut(bsmr_error::Result<PackageLabel>) -> Result<(), E>,
) -> Result<(), E> {
    // While we are discovering packages we may also be trying to load them. Both of these can
    // require reading dirs so we want to leave some capacity to serve the package loading.
    // We should make sure this is less than the semaphore used for limiting total read_dir.
    // TODO(cjhopman): We could probably figure out some form of tiered semaphore and tokio
    // num threads configuration to coordinate these.
    static SEMAPHORE: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(300));
    let semaphore = &SEMAPHORE;

    let mut queue = FuturesUnordered::new();
    let mut seen = StdBsmrHashSet::default();

    let list_dir = |path: CellPath| async move {
        let _permit = semaphore.acquire().await.unwrap();
        let listing = file_ops.read_dir(path.as_ref()).await;
        (path, listing)
    };

    for path in paths {
        match file_ops
            .is_ignored(path.as_ref())
            .await
            .map(|v| v.is_ignored())
        {
            Ok(true) => {
                // TODO(cjhopman): Ignoring this matches legacy behavior, but we'd like this to be an error.
            }
            Ok(false) => {
                if seen.insert(path.clone()) {
                    queue.push(list_dir(path));
                }
            }
            Err(e) => collector(Err(
                e.context(format!("Error resolving recursive spec `{path}/...`"))
            ))?,
        }
    }

    while let Some((path, listing)) = queue.next().await {
        let (buildfile_candidates, listing, has_go_manifest) = {
            let r = async {
                let buildfiles = file_ops.buildfiles(path.cell()).await?;
                let has_go = file_ops.has_go_manifest(path.as_ref()).await?;
                bsmr_error::Ok((buildfiles, listing?.included, has_go))
            }
            .await;

            match r {
                Ok(r) => r,
                Err(e) => {
                    collector(Err(
                        e.context(format!("Error resolving recursive spec `{path}/...`"))
                    ))?;
                    continue;
                }
            }
        };

        if is_python_virtual_environment(&listing) {
            continue;
        }

        if has_go_manifest
            || find_build_source(
                &buildfile_candidates,
                &listing,
                true,
                path.path().is_empty(),
            )
            .is_some()
        {
            collector(PackageLabel::from_cell_path(path.as_ref()))?;
        }

        // The rev() call isn't necessary, it ends up causing us to slightly prefer running
        // things in order and we've encountered a specific case that benefits a lot from it
        // (due to having some huge things in an `apps/` dir).
        for entry in listing.iter().rev() {
            // An acquired Go SDK is local state whose vendored sources carry native manifests.
            if entry.file_type.is_dir() && !is_go_acquisition(entry.file_name.as_str()) {
                let child = path.join(&entry.file_name);
                if seen.insert(child.clone()) {
                    queue.push(list_dir(child));
                }
            }
        }
    }

    Ok(())
}

/// From a given root, this will walk the file tree and find all recursive "package
/// roots" (i.e. directories that contain build files). It will return all the
/// found roots.
pub(crate) async fn find_package_roots(
    cell_path: CellPath,
    fs: &dyn FileOps,
) -> bsmr_error::Result<Vec<PackageLabel>> {
    let mut results = Vec::new();
    collect_package_roots(fs, vec![cell_path], |res| {
        results.push(res);
        bsmr_error::Ok(())
    })
    .await?;
    let mut results: Vec<_> = results.into_try_map(|v| v)?;
    results.sort();
    Ok(results)
}
