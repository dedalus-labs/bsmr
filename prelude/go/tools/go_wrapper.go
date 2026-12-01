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

package main

import (
	"bufio"
	"encoding/json"
	"flag"
	"fmt"
	"io"
	"log"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
)

// loadArgs expands response files into the wrapped tool's argument vector.
func loadArgs(args []string) []string {
	newArgs := make([]string, 0, 0)
	for _, arg := range args {
		if !strings.HasPrefix(arg, "@") {
			newArgs = append(newArgs, arg)
		} else {
			file, _ := os.Open(arg[1:])
			defer file.Close()
			scanner := bufio.NewScanner(file)
			for scanner.Scan() {
				newArgs = append(newArgs, scanner.Text())
			}
		}
	}
	return newArgs
}

// jsonStreamToArray converts concatenated Go JSON values into one JSON array.
func jsonStreamToArray(r io.Reader, w io.Writer) error {
	var objs []any
	for dec := json.NewDecoder(r); dec.More(); {
		var obj any
		if err := dec.Decode(&obj); err != nil {
			return fmt.Errorf("failed to decode json: %w", err)
		}
		objs = append(objs, obj)
	}
	if err := json.NewEncoder(w).Encode(objs); err != nil {
		return fmt.Errorf("failed to encode json: %w", err)
	}
	return nil
}

// hasExtldFlag reports whether the wrapped linker delegates to a host C/C++ linker.
func hasExtldFlag(args []string) bool {
	for _, arg := range args {
		if arg == "-extld" || strings.HasPrefix(arg, "-extld=") {
			return true
		}
	}
	return false
}

// main runs one Go tool with only declared toolchain and scratch environment.
func main() {
	os.Args = loadArgs(os.Args)
	var wrappedBinary = flag.String("go", "", "wrapped go binary")
	var goRoot = flag.String("goroot", "", "go root")
	var defaultGoOS = flag.String("default-goos", "", "default GOOS (if not set by env)")
	var defaultGoArch = flag.String("default-goarch", "", "default GOARCH (if not set by env)")
	var outputFile = flag.String("output", "", "file to redirect stdout to")
	var convertJsonStream = flag.Bool("convert-json-stream", false, "convert json stream to array")
	flag.Parse()
	unknownArgs := flag.Args()

	if *wrappedBinary == "" {
		log.Fatal("No wrapped binary specified")
	}

	absWrappedBinary, err := filepath.Abs(*wrappedBinary)
	if err != nil {
		log.Fatalf("Failed to resolve wrapped binary: %s", err)
	}

	envs := map[string]string{
		"GOENV":       "off",
		"GOFLAGS":     "",
		"GOTOOLCHAIN": "local",
	}
	for _, name := range []string{
		"BSMR_SCRATCH_PATH",
		"CC",
		"CGO_ENABLED",
		"GO111MODULE",
		"GOARCH",
		"GOARM",
		"GODEBUG",
		"GOEXPERIMENT",
		"GOOS",
		"GOROOT",
	} {
		if value, ok := os.LookupEnv(name); ok {
			envs[name] = value
		}
	}

	if _, hasCC := envs["CC"]; hasCC || hasExtldFlag(unknownArgs) {
		if path, ok := os.LookupEnv("PATH"); ok {
			envs["PATH"] = path
		}
	}

	goroot := *goRoot
	if goroot == "" {
		goroot = envs["GOROOT"]
	}

	if os.Getenv("GOOS") == "" && *defaultGoOS != "" {
		envs["GOOS"] = *defaultGoOS
	}
	if os.Getenv("GOARCH") == "" && *defaultGoArch != "" {
		envs["GOARCH"] = *defaultGoArch
	}

	if goroot != "" {
		absGoroot, err := filepath.Abs(goroot)
		if err != nil {
			log.Fatalf("Failed to resolve GOROOT: %s", err)
		}
		envs["GOROOT"] = absGoroot
	}

	if bsmrScratchPath, ok := envs["BSMR_SCRATCH_PATH"]; ok {
		absBsmrScratchPath, err := filepath.Abs(bsmrScratchPath)
		if err != nil {
			log.Fatalf("Failed to resolve BSMR_SCRATCH_PATH: %s", err)
		}
		envs["GOCACHE"] = absBsmrScratchPath
		envs["TMPDIR"] = absBsmrScratchPath
	}

	cwd, err := os.Getwd()
	if err != nil {
		log.Fatalf("Failed to get current working directory: %s", err)
	}

	for i, arg := range unknownArgs {
		unknownArgs[i] = strings.ReplaceAll(arg, "%cwd%", cwd)
	}

	var output *os.File
	if *outputFile == "" {
		output = os.Stdout
	} else {
		output, err = os.Create(*outputFile)
		if err != nil {
			log.Fatalf("Error creating output file: %s", err)
			os.Exit(1)
		}
		defer output.Close()
	}

	cmd := exec.Command(absWrappedBinary, unknownArgs...)

	cmd.Env = make([]string, 0, len(envs)/2)
	for k, v := range envs {
		cmd.Env = append(cmd.Env, k+"="+v)
	}

	stdout, err := cmd.StdoutPipe()
	if err != nil {
		log.Fatalf("Error creating stdout pipe: %s", err)
	}
	defer stdout.Close()

	cmd.Stderr = os.Stderr

	if err := cmd.Start(); err != nil {
		log.Fatalf("Error starting command: %s", err)
	}

	if *convertJsonStream {
		if err := jsonStreamToArray(stdout, output); err != nil {
			log.Fatalf("Error converting json stream: %s", err)
		}
	} else {
		if _, err := io.Copy(output, stdout); err != nil {
			log.Fatalf("Error copying stdout: %s", err)
		}
	}

	err = cmd.Wait()
	if err != nil {
		exitCode := 1
		if exitErr, ok := err.(*exec.ExitError); ok {
			exitCode = exitErr.ExitCode()
		}
		fmt.Fprintln(os.Stderr, "Error running command:", err)
		os.Exit(exitCode)
	}
}
