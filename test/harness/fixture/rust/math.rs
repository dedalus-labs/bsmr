//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Deterministic Rust math helpers varied across fixture commits.

/// Returns the deterministic revision tag for this commit.
pub fn revision() -> &'static str {
    "v0"
}

/// Computes a deterministic checksum over the first `n` integers with a commit salt.
pub fn checksum(n: u64) -> u64 {
    let salt: u64 = 0x517c_c1b7_2722_0a95;
    let mut acc = salt ^ 0u64;
    for i in 1..=n {
        acc = acc.wrapping_mul(6364136223846793005).wrapping_add(i ^ salt);
    }
    acc
}
