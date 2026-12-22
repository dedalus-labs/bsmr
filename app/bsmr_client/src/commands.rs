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

pub mod build;
pub mod bxl;
pub mod clean;
pub mod clean_stale;
pub mod ctargets;
pub mod deps;
pub mod expand_external_cell;
pub mod go;
pub(crate) mod go_generated;
pub(crate) mod go_graph;
pub(crate) mod go_graph_error;
pub(crate) mod go_manifest;
pub(crate) mod go_mod_cache;
pub(crate) mod go_toolchain;
pub mod help_env;
pub mod init;
mod init_pins;
pub mod install;
pub mod kill;
pub mod killall;
pub mod lsp;
pub mod profile;
pub mod query;
pub mod root;
pub mod run;
pub mod server;
pub mod status;
pub mod subscribe;
pub mod targets;
pub mod test;

#[cfg(test)]
mod go_graph_tests;
#[cfg(test)]
mod go_manifest_tests;
#[cfg(test)]
mod go_tests;
#[cfg(test)]
mod go_toolchain_tests;
