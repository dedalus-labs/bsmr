//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Entrypoint for the deterministic Go fixture binary.
package main

import (
	"fmt"

	"example.com/bsmr-antithesis-go/pkg"
)

func main() {
	fmt.Printf("go:%s:%016x\n", pkg.Revision(), pkg.Digest(64))
}
