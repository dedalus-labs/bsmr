<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Remote execution with EngFlow

This example configures Bessemer remote execution and remote action caching for an [EngFlow](https://www.engflow.com/) cluster.

Running this example end to end requires an EngFlow account, cluster endpoint, and client mTLS certificate.

## Build the example

Export your EngFlow endpoint and PEM certificate path, then build from this directory:

```console
export ENGFLOW_ENDPOINT=your-cluster.engflow.com:443
export ENGFLOW_CERTIFICATE=/path/to/engflow-client.pem
bsmr build //tests:tests
```

Without an EngFlow cluster, validate configuration parsing and execution platform resolution locally:

```console
bsmr ctargets //tests:tests
```
