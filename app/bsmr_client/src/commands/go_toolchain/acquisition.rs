//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Verifies a locked official Go SDK from its build action output.

//! Uses the locked Go SDK where the verified archive action materialized it.
//!
//! The archive action authenticates the download against the lock, so the source tree
//! holds no SDK copy and no metadata that could drift from the lock.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use super::GoToolchainError;
use super::GoToolchainLock;

/// Returns the `go` executable of a materialized SDK whose own version matches the lock.
pub(crate) fn sdk_go(sdk: &Path, lock: &GoToolchainLock) -> Result<PathBuf, GoToolchainError> {
    let path = sdk.join("VERSION");
    let declared = fs::read_to_string(&path).map_err(|error| GoToolchainError::Read {
        path,
        message: error.to_string(),
    })?;
    let declared = declared.lines().next().unwrap_or_default();
    if declared != format!("go{}", lock.version) {
        return Err(GoToolchainError::SdkVersion {
            locked: lock.version.clone(),
            declared: declared.to_owned(),
        });
    }
    Ok(sdk.join("bin/go"))
}
