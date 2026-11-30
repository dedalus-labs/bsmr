//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Package pkg provides deterministic arithmetic varied across fixture commits.
package pkg

// Revision returns the deterministic revision tag for this commit.
func Revision() string {
	return "v0"
}

// Digest computes a deterministic 64-bit hash over n iterations with a commit salt.
func Digest(n uint64) uint64 {
	const salt uint64 = 0x9e3779b97f4a7c15
	acc := salt ^ 0
	for i := uint64(1); i <= n; i++ {
		acc = acc*2862933555777941757 + (i ^ salt)
	}
	return acc
}
