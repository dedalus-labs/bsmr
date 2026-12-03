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

use std::fmt::Write as _;

#[cfg(unix)]
fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let permissions = std::fs::metadata(path)
        .expect("Failed to get metadata")
        .permissions();
    permissions.mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_path: &str) -> bool {
    false
}

/// Reads a listing that alternates bundled paths and source paths, one per line,
/// and writes the Rust `DATA` array that embeds each file with its executable bit.
fn main() {
    let mut args = std::env::args().skip(1);
    let listing_path = args.next().expect("Expected path to the source listing");
    let out_path = args.next().expect("Expected path to write the Rust source");
    let listing = std::fs::read_to_string(&listing_path).expect("Failed to read the listing");

    let mut out = String::from("pub(crate) const DATA: &[crate::BundledFile] = &[\n");
    let mut lines = listing.lines();
    while let Some(path) = lines.next() {
        let source = lines.next().expect("Expected a source path after each bundled path");
        writeln!(
            out,
            "crate::BundledFile {{\n  path: {path:?},\n  contents: include_bytes!({data:?}),\n  is_executable: {exec},\n}},",
            data = format!("includes/{path}/__data"),
            exec = is_executable(source),
        )
        .expect("Writing to a String cannot fail");
    }
    out.push_str("];\n");
    std::fs::write(&out_path, out).expect("Failed to write");
}
