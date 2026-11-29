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

use bsmr_core::execution_types::executor_config::RePlatformFields;
use bsmr_execute::digest::CasDigestToReExt;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::execute::action_digest_and_blobs::ActionDigestAndBlobs;
use bsmr_execute::execute::action_digest_and_blobs::ActionDigestAndBlobsBuilder;
use remote_execution as RE;
use remote_execution::TActionResult2;
use remote_execution::TExecutedActionMetadata;

use crate::executors::to_re_platform::RePlatformFieldsToRePlatform;

/// Create an empty action result for permission check.
pub(crate) fn empty_action_result(
    platform: &RePlatformFields,
    digest_config: DigestConfig,
) -> bsmr_error::Result<(ActionDigestAndBlobs, TActionResult2)> {
    let mut blobs = ActionDigestAndBlobsBuilder::new(digest_config);

    let re_platform = platform.to_re_platform();

    let command = blobs.add_command(&RE::Command {
        arguments: vec![
            "/command".to_owned(),
            "-to".to_owned(),
            "check".to_owned(),
            "permission".to_owned(),
            // Random string for xbgs.
            "EMPTY_ACTION_RESULT_fztiucvwawdmarhheqoz".to_owned(),
        ],
        #[allow(deprecated)]
        platform: Some(re_platform.clone()),
        ..Default::default()
    });

    let action = blobs.build(&RE::Action {
        command_digest: Some(command.to_grpc()),
        #[cfg(not(fbcode_build))]
        platform: Some(re_platform),
        ..Default::default()
    });

    let action_result = TActionResult2 {
        stdout_raw: Some(Vec::new()),
        stderr_raw: Some(Vec::new()),
        exit_code: 0,
        execution_metadata: TExecutedActionMetadata {
            execution_attempts: 0,
            ..Default::default()
        },
        ..Default::default()
    };

    Ok((action, action_result))
}
