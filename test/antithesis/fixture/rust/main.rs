//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Entrypoint for the deterministic Rust fixture binary.

fn main() {
    println!(
        "rust:{}:{:016x}",
        antithesis_math::revision(),
        antithesis_math::checksum(64)
    );
}
