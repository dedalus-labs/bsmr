<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

This page contains generic debugging advice for developers of Bessemer; this advice is descriptive
(based on what people usually do today) not prescriptive (you're welcome to come up with your own
ideas).

## Normal logic bugs

We usually debug normal logic bugs by looking at the code, writing finer grained tests, or standard
`println!` debugging.

Use of a traditional debugger is not common, but it probably works using standard tools in OSS.

Bessemer has many commands to retrieve information about the build, particularly `bsmr log`, `bsmr
audit` and `bsmr debug`, which can be helpful.

## Running builds

Run the source build through Cargo from the repository root:

```sh
cargo run --locked --bin bsmr -- --isolation-dir=dev --help
```

Replace `--help` with the command you want to debug. Keep `--isolation-dir=dev`
to give this build its own daemon and output directory. This separates it from
your installed Bessemer daemon and changes cache keys that contain output paths.

To run the binary in another checkout, use `cargo build --locked --bin bsmr`,
then invoke the absolute path to `target/debug/bsmr` from that checkout.
On Windows, the binary is `target/debug/bsmr.exe`.

Rust builds also need the Cargo planner in `target/debug`. Build it once with
`cargo +1.98.0 build --locked --manifest-path tools/cargo/Cargo.toml --target-dir target`.

## Logging

bsmr emits most of its logs in a structured form that is best interacted with via `bsmr logs`
commands.

We additionally have some tracing logging, though it's sparse and not in very widespread use. Use
the `BSMR_LOG` environment variable to enable trace logging. Requires daemon restart:

```bash
bsmr kill
BSMR_LOG=module_name=trace bsmr <command>
# Example
BSMR_LOG=starlark=trace bsmr uquery cell//path/to:target
BSMR_LOG=bsmr_execute_impl::materializers=trace bsmr build cell//path/to:target
```

Use `cargo run --locked --bin bsmr -- --isolation-dir=dev <command>` to run local
changes. Restart only that daemon with the same prefix followed by `kill`.

See
[tracing-subscriber docs](https://docs.rs/tracing-subscriber/0.2.17/tracing_subscriber/filter/struct.EnvFilter.html)
for filter syntax.

