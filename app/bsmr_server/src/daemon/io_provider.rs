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

use bsmr_common::cas_digest::CasDigestConfig;
use bsmr_common::io::IoProvider;
use bsmr_common::io::fs::FsIoProvider;
use bsmr_common::io::trace::TracingIoProvider;
use bsmr_common::legacy_configs::configs::LegacyBsmrConfig;
use bsmr_core::fs::project::ProjectRoot;

pub async fn create_io_provider(
    fb: fbinit::FacebookInit,
    project_fs: ProjectRoot,
    root_config: &LegacyBsmrConfig,
    cas_digest_config: CasDigestConfig,
    trace_io: bool,
    _use_eden_thrift_read: bool,
) -> bsmr_error::Result<Arc<dyn IoProvider>> {
    let _allow_unused = (fb, root_config);
    let is_eden = false;

    if trace_io {
        Ok(Arc::new(TracingIoProvider::new(Box::new(
            FsIoProvider::new(project_fs, cas_digest_config, is_eden),
        ))))
    } else {
        Ok(Arc::new(FsIoProvider::new(
            project_fs,
            cas_digest_config,
            is_eden,
        )))
    }
}
