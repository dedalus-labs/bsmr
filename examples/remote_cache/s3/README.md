<!-- ===----------------------------------------------------------------------=== -->
<!-- Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Shared remote cache on S3

This example runs a cache-only [NativeLink](https://github.com/TraceMachina/nativelink) server that
every Bessemer client can share. Builds still run locally. An action another machine already ran
downloads its outputs instead of running again.

```text
bsmr client ──grpc──> NativeLink :50051 read-write
           └─grpc──> NativeLink :50052 read-only action cache
CAS = verify -> disk (150 GB, LRU) -> S3 cas/
AC  = completeness check -> disk (4 GB, LRU) -> S3 ac/
```

Every blob is checked against its digest on upload, so the cache never serves wrong bytes. An
action cache entry whose outputs are gone counts as a miss, so expired or evicted objects only cost
a rebuild.

## Start the server

1. Create an S3 bucket in the same region as your build machines, so reads cost no transfer.
   Reach it through a VPC gateway endpoint rather than a NAT gateway. Add a lifecycle rule that
   expires objects after a few weeks: the cache is content-addressed, so expiry costs one cold
   build and never wrong bytes.
2. Give the server credentials that can get, put, delete and list objects in that bucket.
3. Start NativeLink v1.9.0 or later:

   ```console
   export AWS_REGION=us-west-2
   export BSMR_CACHE_BUCKET=my-build-cache
   export NATIVELINK_DATA_DIR=/var/cache/nativelink
   mkdir -p "$NATIVELINK_DATA_DIR"/{ac,cas}/{content,tmp}
   nativelink nativelink.json
   ```

Put the server behind TLS and an authenticating proxy before exposing it beyond a trusted network.
Bessemer sends any header the proxy needs.

## Point clients at it

Add this to `~/.bsmr/config` to use the cache from every project, or to one project's `.bsmr`:

```ini
[bsmr_re_client]
address = grpcs://cache.example.com
instance_name = main
http_headers = <header-name>:$BSMR_CACHE_TOKEN
```

A client that may read the cache but must not publish to it uses the read-only listener and adds:

```ini
[bsmr]
default_allow_cache_upload = false
```

Every client must use the same isolation directory. Output paths contain its name, so a different
name produces different cache keys and no shared hits.
