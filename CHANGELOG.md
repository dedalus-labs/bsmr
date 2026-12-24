<!-- ===----------------------------------------------------------------------=== -->
<!-- Upstream-Source: facebook/buck2@1560aca2002865cd73d7cafb22c705cfb640b2bc -->
<!-- Modifications Copyright (c) 2026 Dedalus Labs, Inc. and its contributors -->
<!-- SPDX-License-Identifier: Apache-2.0 -->
<!-- ===----------------------------------------------------------------------=== -->

# Changelog

Notable changes to Bessemer are recorded here. Release entries are generated
from conventional commits and reviewed before publication.

## [0.0.23](https://github.com/dedalus-labs/bsmr/compare/v0.0.22...v0.0.23) (2026-12-24)


### Features

* **build:** emit receipt from the build ([#693](https://github.com/dedalus-labs/bsmr/issues/693)) ([dbc5f0e](https://github.com/dedalus-labs/bsmr/commit/dbc5f0e0c56ec172dbc1850f883505c992fb0211))
* **deps:** carry component contracts in receipts ([#724](https://github.com/dedalus-labs/bsmr/issues/724)) ([e618cfc](https://github.com/dedalus-labs/bsmr/commit/e618cfc5da03b24714c766fea5bd3dfccb68e784))
* **deps:** declare interface contracts on components ([#692](https://github.com/dedalus-labs/bsmr/issues/692)) ([5ddd512](https://github.com/dedalus-labs/bsmr/commit/5ddd512c798867ae3008e48316f16e8b21a9826f))
* **deps:** enforce monotonic ratchets for durable contracts ([#723](https://github.com/dedalus-labs/bsmr/issues/723)) ([9d875e8](https://github.com/dedalus-labs/bsmr/commit/9d875e8d6349e5b82294bfb1ef62282d59fff75e))
* **go:** resolve imports of code that buf.gen.yaml generates into a module ([#718](https://github.com/dedalus-labs/bsmr/issues/718)) ([d790e17](https://github.com/dedalus-labs/bsmr/commit/d790e17f629455cee942444e214f6ca9e6840e2b))
* **protobuf:** add fallible lint and breaking subtargets ([#719](https://github.com/dedalus-labs/bsmr/issues/719)) ([2161ac8](https://github.com/dedalus-labs/bsmr/commit/2161ac8e201f752dc91e91692de715cfcc8fcd69))
* **protobuf:** compile proto_library targets to descriptor sets ([#710](https://github.com/dedalus-labs/bsmr/issues/710)) ([b5f34c5](https://github.com/dedalus-labs/bsmr/commit/b5f34c54e98d5ab90a9d028dfca708bf579acab1))
* **protobuf:** generate Go and Connect-Go code from descriptor sets ([#711](https://github.com/dedalus-labs/bsmr/issues/711)) ([b59ae28](https://github.com/dedalus-labs/bsmr/commit/b59ae28b5a1009b07aa7fd39b64acf2cde03ae0a))
* **protobuf:** generate TypeScript and Connect-ES code as package sources ([#712](https://github.com/dedalus-labs/bsmr/issues/712)) ([6fe2e1e](https://github.com/dedalus-labs/bsmr/commit/6fe2e1e9845286738e9a27b5643fcbf41f0151ca))
* **protobuf:** infer a proto_library from buf.yaml ([#713](https://github.com/dedalus-labs/bsmr/issues/713)) ([35faec0](https://github.com/dedalus-labs/bsmr/commit/35faec0d47e81ae6b9708da2189c690452e93bcb))
* **protobuf:** infer generator targets from buf.gen.yaml ([#714](https://github.com/dedalus-labs/bsmr/issues/714)) ([19ca7a4](https://github.com/dedalus-labs/bsmr/commit/19ca7a40e6e44bb6f0d91c5d6d452a3667116af1))
* **protobuf:** pin buf and its Go, Connect-Go and ES generators ([#708](https://github.com/dedalus-labs/bsmr/issues/708)) ([b3bf29f](https://github.com/dedalus-labs/bsmr/commit/b3bf29fa2ab5ea3fc5aa034627a4d5d450c28e9d))
* **protobuf:** place generated TypeScript in the pnpm package that owns out ([#715](https://github.com/dedalus-labs/bsmr/issues/715)) ([2cdd8d7](https://github.com/dedalus-labs/bsmr/commit/2cdd8d778efddd55c7c2f320b80229f22de4eaae))


### Bug Fixes

* **cache:** reserve temporary files for output unsharing ([#775](https://github.com/dedalus-labs/bsmr/issues/775)) ([45f7062](https://github.com/dedalus-labs/bsmr/commit/45f7062038d806b5101f5a39c5a27bbdb2a17c46))
* **ci:** verify pinned uv archives on native runners ([#768](https://github.com/dedalus-labs/bsmr/issues/768)) ([508837f](https://github.com/dedalus-labs/bsmr/commit/508837f94f448203a6019a7f3f3a6af863942d83))
* **go:** keep Go packages building beside a protobuf workspace that cannot ([#745](https://github.com/dedalus-labs/bsmr/issues/745)) ([3da8697](https://github.com/dedalus-labs/bsmr/commit/3da869737e143cb435c1c1edf96838e4454ec432))
* **go:** name the module directory when a Go command runs at a root without a module ([#760](https://github.com/dedalus-labs/bsmr/issues/760)) ([b9f4835](https://github.com/dedalus-labs/bsmr/commit/b9f4835710e36d582c63779e7d19824333ec0528))
* **rust:** report why declared input isolation is unavailable ([#767](https://github.com/dedalus-labs/bsmr/issues/767)) ([69565d1](https://github.com/dedalus-labs/bsmr/commit/69565d1f3baa6bfafae10cae29e8a50671c50027))

## [0.0.22](https://github.com/dedalus-labs/bsmr/compare/v0.0.21...v0.0.22) (2026-12-05)


### Features

* **rust:** admit the pinned Rust 1.100.1 toolchain ([#684](https://github.com/dedalus-labs/bsmr/issues/684)) ([1bb445f](https://github.com/dedalus-labs/bsmr/commit/1bb445f43dcedb175bf03ca91b83834c255f09f8))


### Bug Fixes

* **config:** stop root discovery at [project] root = . and require regular .bsmr files ([#682](https://github.com/dedalus-labs/bsmr/issues/682)) ([f9cc009](https://github.com/dedalus-labs/bsmr/commit/f9cc009d047687592da09c71b98defc658d877ba))
* **go:** treat nested go.mod directories as module boundaries ([#668](https://github.com/dedalus-labs/bsmr/issues/668)) ([270dd9e](https://github.com/dedalus-labs/bsmr/commit/270dd9e1ad198a8675d9bdd4b4d228ad173a9a84))

## [0.0.21](https://github.com/dedalus-labs/bsmr/compare/v0.0.20...v0.0.21) (2026-12-04)


### Features

* **re:** fetch request headers from a credential helper ([#657](https://github.com/dedalus-labs/bsmr/issues/657)) ([d98d72a](https://github.com/dedalus-labs/bsmr/commit/d98d72a5e64a7f81f53bb97563ab72682de71539))

## [0.0.20](https://github.com/dedalus-labs/bsmr/compare/v0.0.19...v0.0.20) (2026-12-03)


### Features

* **cache:** choose local cache restoration from the output filesystem ([#632](https://github.com/dedalus-labs/bsmr/issues/632)) ([0b0e1d0](https://github.com/dedalus-labs/bsmr/commit/0b0e1d08ac4e9e84241d3cf79d668d40547e450f))


### Bug Fixes

* **cache:** verify bytes once as they enter a store ([#641](https://github.com/dedalus-labs/bsmr/issues/641)) ([ee8b706](https://github.com/dedalus-labs/bsmr/commit/ee8b7063fd507d272d1bfbd41bf0226b7adc8f72))
* **materializer:** safely place copied outputs ([#633](https://github.com/dedalus-labs/bsmr/issues/633)) ([c2247c4](https://github.com/dedalus-labs/bsmr/commit/c2247c4949cedab909b054c2ec079bfd380076ca))
* **prelude:** store archives and cacheable genrules in the local action cache ([#643](https://github.com/dedalus-labs/bsmr/issues/643)) ([617d25b](https://github.com/dedalus-labs/bsmr/commit/617d25b350c3ecd6c90ffb28dd637759484709f0))
* **re:** treat action cache entries with evicted outputs as misses ([#642](https://github.com/dedalus-labs/bsmr/issues/642)) ([542adee](https://github.com/dedalus-labs/bsmr/commit/542adee3cb419945b05cfe5d8344430ca2a2ff07))


### Performance Improvements

* **bundled:** read every prelude executable bit in one action ([#648](https://github.com/dedalus-labs/bsmr/issues/648)) ([5aaf157](https://github.com/dedalus-labs/bsmr/commit/5aaf157d7fad1311ed7eccd302afa2eaa6c8126e))
* **go:** cache internal links of binaries built without cgo ([#634](https://github.com/dedalus-labs/bsmr/issues/634)) ([4b5507c](https://github.com/dedalus-labs/bsmr/commit/4b5507c427fba116f799ced3ea8995632a273b72))
* **http:** stop re-deriving Go dirhashes when restoring cached blobs ([#646](https://github.com/dedalus-labs/bsmr/issues/646)) ([8c4fb70](https://github.com/dedalus-labs/bsmr/commit/8c4fb704c27b4200ed6e80a76f3976988c4688b2))
* **rust:** hash the verified compiler only after its files change ([#637](https://github.com/dedalus-labs/bsmr/issues/637)) ([74bfb67](https://github.com/dedalus-labs/bsmr/commit/74bfb67048a5ed772dc62056019151d567fe4d68))

## [0.0.19](https://github.com/dedalus-labs/bsmr/compare/v0.0.18...v0.0.19) (2026-12-03)


### Features

* **cache:** restore local cache hits as read-only hard links ([#630](https://github.com/dedalus-labs/bsmr/issues/630)) ([597a029](https://github.com/dedalus-labs/bsmr/commit/597a02974bb442ee2f1f1a89e68c35ac1a13c49a))
* **rust:** link Cargo's -fuse-ld choice with the pinned linker ([#625](https://github.com/dedalus-labs/bsmr/issues/625)) ([73ce503](https://github.com/dedalus-labs/bsmr/commit/73ce503fe81ec58f53a75abf07bd003dbdbbf439))
* **toolchains:** pin one linker per kind of link ([#622](https://github.com/dedalus-labs/bsmr/issues/622)) ([9b88969](https://github.com/dedalus-labs/bsmr/commit/9b8896909ab232704ea4f20983ec3fe601765d2f))


### Bug Fixes

* **cache:** layer the local action cache under remote-enabled executors ([#613](https://github.com/dedalus-labs/bsmr/issues/613)) ([0587ef7](https://github.com/dedalus-labs/bsmr/commit/0587ef767c3061fbbc56c14ff008090864bc5862))
* **cache:** record remote results in the local action cache without their bytes ([#623](https://github.com/dedalus-labs/bsmr/issues/623)) ([ee808cb](https://github.com/dedalus-labs/bsmr/commit/ee808cb80c3e3ef270f536387a95479ded929424))
* **go:** build the SDK archive on the invoking command's daemon ([#631](https://github.com/dedalus-labs/bsmr/issues/631)) ([5671d13](https://github.com/dedalus-labs/bsmr/commit/5671d1342d0929ef591c9eb90d5b13f60160b912))
* **re:** size HTTP/2 windows for remote cache downloads ([#645](https://github.com/dedalus-labs/bsmr/issues/645)) ([d5bfed1](https://github.com/dedalus-labs/bsmr/commit/d5bfed1bccb1260153c946926f490c1df824c57f))
* **re:** upload outputs from their content-hash path ([#621](https://github.com/dedalus-labs/bsmr/issues/621)) ([1f42aab](https://github.com/dedalus-labs/bsmr/commit/1f42aab4a4262c6d67157e2bf1097509e5734020))


### Performance Improvements

* **daemon:** collect shared state after the daemon starts serving ([#636](https://github.com/dedalus-labs/bsmr/issues/636)) ([810fe5d](https://github.com/dedalus-labs/bsmr/commit/810fe5da82324efd2fcfb3dad40626b191a23f2b))
* **go:** share synchronized module graphs across checkouts ([#617](https://github.com/dedalus-labs/bsmr/issues/617)) ([9d851a9](https://github.com/dedalus-labs/bsmr/commit/9d851a9d40b217a92374d485342fa6113aa18ec0))

## [0.0.18](https://github.com/dedalus-labs/bsmr/compare/v0.0.17...v0.0.18) (2026-12-02)


### Features

* **deps:** pin third-party release binaries by host archive digest ([#576](https://github.com/dedalus-labs/bsmr/issues/576)) ([df0326c](https://github.com/dedalus-labs/bsmr/commit/df0326cddecc35bc6d8ac640f839248af707986d))


### Bug Fixes

* **daemon:** exit when the bsmr executable is replaced ([#592](https://github.com/dedalus-labs/bsmr/issues/592)) ([f45e668](https://github.com/dedalus-labs/bsmr/commit/f45e66851a7338d391f8f17584343e0000717096))
* **re:** disable Nagle on remote execution connections ([#604](https://github.com/dedalus-labs/bsmr/issues/604)) ([4e4867f](https://github.com/dedalus-labs/bsmr/commit/4e4867f493c5265363d0f7ec4756de0594ad8cdd))

## [0.0.17](https://github.com/dedalus-labs/bsmr/compare/v0.0.16...v0.0.17) (2026-12-02)


### Features

* **cache:** bound local action storage ([#244](https://github.com/dedalus-labs/bsmr/issues/244)) ([1543a60](https://github.com/dedalus-labs/bsmr/commit/1543a60d98ef213f81611215d78da51b5deeae7a))
* **cache:** collect local storage during initialization ([#246](https://github.com/dedalus-labs/bsmr/issues/246)) ([9ad0481](https://github.com/dedalus-labs/bsmr/commit/9ad048108991d566504bee4e1a0b60a969eab9de))
* **cache:** inventory local action storage ([#241](https://github.com/dedalus-labs/bsmr/issues/241)) ([83bc06c](https://github.com/dedalus-labs/bsmr/commit/83bc06ce8c96ceffe4c26746e8dfeb829c88432a))
* **rust:** acquire and verify the pinned toolchain on first Rust build ([#593](https://github.com/dedalus-labs/bsmr/issues/593)) ([8c05482](https://github.com/dedalus-labs/bsmr/commit/8c05482091473df74c222726f1ae8c766baff26e))


### Bug Fixes

* **build:** resolve build-report output paths to materialized files ([#591](https://github.com/dedalus-labs/bsmr/issues/591)) ([4050a8e](https://github.com/dedalus-labs/bsmr/commit/4050a8e667458e2f84c35d0c92be311e966ee385))
* **cache:** collect interrupted writes ([#247](https://github.com/dedalus-labs/bsmr/issues/247)) ([2468d17](https://github.com/dedalus-labs/bsmr/commit/2468d17d5c44157eeec0db44d6b413657973c3ce))
* **cache:** pin deferred local cache hits ([#243](https://github.com/dedalus-labs/bsmr/issues/243)) ([8d1c97f](https://github.com/dedalus-labs/bsmr/commit/8d1c97f277b7ae5ce33e355975a74c0cb350c065))
* **cache:** publish action closures atomically ([#242](https://github.com/dedalus-labs/bsmr/issues/242)) ([f7aa5bd](https://github.com/dedalus-labs/bsmr/commit/f7aa5bd2c75163816dccb862dfba2dc0571a2a14))
* **go:** run the SDK build with the parent's config ([#600](https://github.com/dedalus-labs/bsmr/issues/600)) ([34c2d8d](https://github.com/dedalus-labs/bsmr/commit/34c2d8d3ba9f01e98d0ef2a7c543f8588b932bd9))
* **harness:** clone the Go fixture without hardlinks ([#601](https://github.com/dedalus-labs/bsmr/issues/601)) ([6d24e1f](https://github.com/dedalus-labs/bsmr/commit/6d24e1f5070c815f94b43df03d22feb395083391))
* **materializer:** hard-link read-only content-based outputs instead of copying ([#431](https://github.com/dedalus-labs/bsmr/issues/431)) ([3211201](https://github.com/dedalus-labs/bsmr/commit/32112013b3ada36f49fd3cdb71cf6aa45e375a6e))
* **rust:** allow host /etc/ld.so.preload libraries in system Rust identity ([#596](https://github.com/dedalus-labs/bsmr/issues/596)) ([f123a62](https://github.com/dedalus-labs/bsmr/commit/f123a620479314a873c1ea16cc6725b00d4520c5))
* **rust:** keep non-Rust targets loadable when the pinned Rust toolchain is absent ([#588](https://github.com/dedalus-labs/bsmr/issues/588)) ([0c04894](https://github.com/dedalus-labs/bsmr/commit/0c04894904ea0281dec1249d1e62c554af72d40f))
* **rust:** limit build-script working directories to package sources ([#595](https://github.com/dedalus-labs/bsmr/issues/595)) ([6cfd85c](https://github.com/dedalus-labs/bsmr/commit/6cfd85c346bf399d922f01e51ab476f330c59292))
* **rust:** run all native Cargo build units in the declared-input sandbox ([#594](https://github.com/dedalus-labs/bsmr/issues/594)) ([c2824ae](https://github.com/dedalus-labs/bsmr/commit/c2824ae543a93d1f1595850fee98490e48eedaf9))

## [0.0.16](https://github.com/dedalus-labs/bsmr/compare/v0.0.15...v0.0.16) (2026-12-01)


### Features

* **config:** read user settings from ~/.bsmr/config below the repo .bsmr ([#563](https://github.com/dedalus-labs/bsmr/issues/563)) ([743bd87](https://github.com/dedalus-labs/bsmr/commit/743bd874f1f943b390065de433ffaa037178d67a))


### Bug Fixes

* **config:** say a cell outside the project root is outside the project ([#562](https://github.com/dedalus-labs/bsmr/issues/562)) ([b95491c](https://github.com/dedalus-labs/bsmr/commit/b95491c3009bb9d0e0687ea943b76482565283b1))
* **cxx:** let C and C++ compiles follow the build's cache upload policy ([#577](https://github.com/dedalus-labs/bsmr/issues/577)) ([bb419b5](https://github.com/dedalus-labs/bsmr/commit/bb419b565d41966dfdf1390486fd20c72422a39a))
* **go:** keep sync --check from recording Go SDK metadata ([#580](https://github.com/dedalus-labs/bsmr/issues/580)) ([4899e9b](https://github.com/dedalus-labs/bsmr/commit/4899e9b2ae8e7700086f54445325624f69cba52d))
* **log:** count uploads of locally executed actions in summary and what-uploaded ([#578](https://github.com/dedalus-labs/bsmr/issues/578)) ([f240b65](https://github.com/dedalus-labs/bsmr/commit/f240b65ba83f7555ccc41fd771b19505bc75da6c))
* **re:** apply --config and --config-file to the daemon's remote execution client ([#564](https://github.com/dedalus-labs/bsmr/issues/564)) ([ad6368e](https://github.com/dedalus-labs/bsmr/commit/ad6368e23bc79cb17ed22c48d22451eef627921c))
* **re:** let grpc:// and grpcs:// decide TLS and reject conflicts ([#561](https://github.com/dedalus-labs/bsmr/issues/561)) ([c8fb942](https://github.com/dedalus-labs/bsmr/commit/c8fb942c1b5d020b86d07da7e591c6f9dbb7c3e7))

## [0.0.15](https://github.com/dedalus-labs/bsmr/compare/v0.0.14...v0.0.15) (2026-12-01)


### Features

* **deps:** pin images and managed versions, read pins with deps show ([#558](https://github.com/dedalus-labs/bsmr/issues/558)) ([224c58b](https://github.com/dedalus-labs/bsmr/commit/224c58b271d9c5f9797614a9c636cb307522143b))


### Bug Fixes

* **go:** record the pinned Go SDK on first build ([#566](https://github.com/dedalus-labs/bsmr/issues/566)) ([09e16b9](https://github.com/dedalus-labs/bsmr/commit/09e16b9f75554600275b5d7738f7ee07802216ff))
* **pnpm:** take workspace packages from the frozen lockfile ([#569](https://github.com/dedalus-labs/bsmr/issues/569)) ([ae975ff](https://github.com/dedalus-labs/bsmr/commit/ae975ff21827dd5c0c4cdaf2e13286ef6bc5313d))
* **rust:** cache sandboxed links and build-script runs locally ([#565](https://github.com/dedalus-labs/bsmr/issues/565)) ([f417ded](https://github.com/dedalus-labs/bsmr/commit/f417dedcb4fb62044a90c0ef8a2bce1cf73da1cf))
* **rust:** keep only files on the package path in crate source snapshots ([#559](https://github.com/dedalus-labs/bsmr/issues/559)) ([127c5d3](https://github.com/dedalus-labs/bsmr/commit/127c5d37cfe1309f59dd43db5127926c13123837))
* **rust:** name the missing pinned toolchain plainly ([#567](https://github.com/dedalus-labs/bsmr/issues/567)) ([4db8d8b](https://github.com/dedalus-labs/bsmr/commit/4db8d8b531e2b8a1991f959d21954e03c41282ad))
* **sandbox:** keep Xcode shims off the macOS sandbox PATH and install uv ([#556](https://github.com/dedalus-labs/bsmr/issues/556)) ([6a2dd3d](https://github.com/dedalus-labs/bsmr/commit/6a2dd3d009c6db471b9d7bb4967e93c368c78da6))

## [0.0.14](https://github.com/dedalus-labs/bsmr/compare/v0.0.13...v0.0.14) (2026-11-30)


### Bug Fixes

* **deps:** isolate git from the caller's repository and harden the cache ([#545](https://github.com/dedalus-labs/bsmr/issues/545)) ([85ae00b](https://github.com/dedalus-labs/bsmr/commit/85ae00ba81daa5db19b6d1149696891993fa3687))
* **rust:** pass SDKROOT and DEVELOPER_DIR to rustc ([#547](https://github.com/dedalus-labs/bsmr/issues/547)) ([6cc7ae3](https://github.com/dedalus-labs/bsmr/commit/6cc7ae3513dcc9529c395f2f8ab022edf2bbce13))
* **sandbox:** run resolved developer tools inside macOS Seatbelt ([#541](https://github.com/dedalus-labs/bsmr/issues/541)) ([04f3cd4](https://github.com/dedalus-labs/bsmr/commit/04f3cd48039e55bb72240c7690c91346d389244c))

## [0.0.13](https://github.com/dedalus-labs/bsmr/compare/v0.0.12...v0.0.13) (2026-11-30)


### ⚠ BREAKING CHANGES

* **deps:** declare dependencies in bsmr.toml by git or dir and version ([#540](https://github.com/dedalus-labs/bsmr/issues/540))

### Features

* **deps:** declare dependencies in bsmr.toml by git or dir and version ([#540](https://github.com/dedalus-labs/bsmr/issues/540)) ([1058174](https://github.com/dedalus-labs/bsmr/commit/1058174a8ff5d5324b28f8da863772e6c09d7e4d))
* **go:** add go_module_archive rule and virtual module package support ([#521](https://github.com/dedalus-labs/bsmr/issues/521)) ([0575ca6](https://github.com/dedalus-labs/bsmr/commit/0575ca66dae68dad7b1c0430a93053d9ed176d6f))
* **go:** add go.sum parser, h1 validation, and proxy URL helpers ([#519](https://github.com/dedalus-labs/bsmr/issues/519)) ([18456c1](https://github.com/dedalus-labs/bsmr/commit/18456c11b8f8a4dc53f9ce0bac3f0687a78bc7ca))
* **go:** fingerprint Go module sync inputs and update Go docs ([#524](https://github.com/dedalus-labs/bsmr/issues/524)) ([1840761](https://github.com/dedalus-labs/bsmr/commit/1840761e9bbb9ab5a57467c86144b6561a187cb9))
* **go:** lower verified external Go modules into virtual manifests ([#523](https://github.com/dedalus-labs/bsmr/issues/523)) ([05ba3a6](https://github.com/dedalus-labs/bsmr/commit/05ba3a6606970080d2df86ecc6bdc23c5dc2ed8c))
* **go:** populate verified GOMODCACHE from go.sum without vendoring ([#522](https://github.com/dedalus-labs/bsmr/issues/522)) ([3766b38](https://github.com/dedalus-labs/bsmr/commit/3766b38e2c1733fd58066fbe4b9a1a2e9340f541))
* **go:** verify Go module zips by h1 hash in HTTP downloads and cache ([#520](https://github.com/dedalus-labs/bsmr/issues/520)) ([d301232](https://github.com/dedalus-labs/bsmr/commit/d301232c2dda8ece1e32ae19e4b5fb24b302b938))
* **init:** pin discovered Cargo, Go, and Python toolchains ([#538](https://github.com/dedalus-labs/bsmr/issues/538)) ([11c515e](https://github.com/dedalus-labs/bsmr/commit/11c515edf8545d7d7db68ce3ae5476f48a593d88))
* **reapi:** enable remote caching on default platform ([#507](https://github.com/dedalus-labs/bsmr/issues/507)) ([022819f](https://github.com/dedalus-labs/bsmr/commit/022819fb21326ad213d868c7e7a5125276c0d996))
* **rust:** generate third-party Rust dependency set inside bsmr ([#492](https://github.com/dedalus-labs/bsmr/issues/492)) ([f1f7e0e](https://github.com/dedalus-labs/bsmr/commit/f1f7e0e18a8cd13b19d4451c7344c75bea23a089))


### Bug Fixes

* **ci:** run self-host and Rust tests for CLI and reference changes ([#528](https://github.com/dedalus-labs/bsmr/issues/528)) ([8ff76c5](https://github.com/dedalus-labs/bsmr/commit/8ff76c501e7db8479199db8f89ed62798a27a412))
* **deps:** create bsmr.lock when running deps update --catalog ([#513](https://github.com/dedalus-labs/bsmr/issues/513)) ([86e7465](https://github.com/dedalus-labs/bsmr/commit/86e746563795d3fdd9e635aeecbd90b31a6c8dce))
* **deps:** mark only the winning candidate selected in deps explain ([#517](https://github.com/dedalus-labs/bsmr/issues/517)) ([b0fc83f](https://github.com/dedalus-labs/bsmr/commit/b0fc83f3ed435648ad035c307dc1f3d58a3b6022))
* **deps:** match repository allow-list on whole URL path segments ([#514](https://github.com/dedalus-labs/bsmr/issues/514)) ([df750af](https://github.com/dedalus-labs/bsmr/commit/df750af0001a3da04cb74505fa16d8223ac69bc5))
* **deps:** verify bound native lockfiles during deps update and explain ([#516](https://github.com/dedalus-labs/bsmr/issues/516)) ([cd1abc4](https://github.com/dedalus-labs/bsmr/commit/cd1abc40ff88398092416a3b8e87af1c314bad17))
* **deps:** verify external component manifest digests against provides/requires ([#515](https://github.com/dedalus-labs/bsmr/issues/515)) ([26f8635](https://github.com/dedalus-labs/bsmr/commit/26f8635f529c3a6a1ec968a64f2ae9530988e60c))
* **init:** bundle default system toolchains for first-run builds ([#527](https://github.com/dedalus-labs/bsmr/issues/527)) ([2f0d584](https://github.com/dedalus-labs/bsmr/commit/2f0d584b52e7b8036835344fd053c977bc33dcf2))
* **rust:** name missing Cargo.lock and support nested Cargo workspaces ([#536](https://github.com/dedalus-labs/bsmr/issues/536)) ([ae86997](https://github.com/dedalus-labs/bsmr/commit/ae869978ce0528b0edf937c422f199311656b96b))

## [0.0.12](https://github.com/dedalus-labs/bsmr/compare/v0.0.11...v0.0.12) (2026-11-29)


### Features

* **go:** load generated Go manifests from the user state root ([#484](https://github.com/dedalus-labs/bsmr/issues/484)) ([93fe9a6](https://github.com/dedalus-labs/bsmr/commit/93fe9a6bcbf9e362ad14db7f26d4d964b8df9dbb))
* **go:** support nested Go modules from monorepo root ([#500](https://github.com/dedalus-labs/bsmr/issues/500)) ([2f59e26](https://github.com/dedalus-labs/bsmr/commit/2f59e26a3ee9bb15c15f3f2d0534f952e46507e9))
* **go:** write Go manifests to state root and auto-sync on build ([#499](https://github.com/dedalus-labs/bsmr/issues/499)) ([7fa90fe](https://github.com/dedalus-labs/bsmr/commit/7fa90fe13ca8913bbd89a45e0602462f66a16a84))
* **init:** write only non-default settings in .bsmr ([#483](https://github.com/dedalus-labs/bsmr/issues/483)) ([7507843](https://github.com/dedalus-labs/bsmr/commit/7507843fd2d2b7cd38f29334811e293fc006a710))
* **rust:** add verified Linux host bwrap declared-input executor ([#497](https://github.com/dedalus-labs/bsmr/issues/497)) ([5cfca5f](https://github.com/dedalus-labs/bsmr/commit/5cfca5fdc0a5f02b3b74adc369dda49ed7022501))
* **rust:** add verified macOS Seatbelt declared-input executor ([#486](https://github.com/dedalus-labs/bsmr/issues/486)) ([ab15d58](https://github.com/dedalus-labs/bsmr/commit/ab15d582b718f86b5e5b78f9557238505989d30f))
* **rust:** cache verified system-toolchain compiles ([#428](https://github.com/dedalus-labs/bsmr/issues/428)) ([255ea6d](https://github.com/dedalus-labs/bsmr/commit/255ea6d8203ee7b94feb5bb3cc994e16c061ec15))
* **rust:** observe verified compilers before graph reuse ([#433](https://github.com/dedalus-labs/bsmr/issues/433)) ([cee1f3f](https://github.com/dedalus-labs/bsmr/commit/cee1f3f5ee88fb8bb6199c74f91bd7ac1f22de71))
* **rust:** plumb per-action declared_inputs_only sandbox routing ([#496](https://github.com/dedalus-labs/bsmr/issues/496)) ([5625e1a](https://github.com/dedalus-labs/bsmr/commit/5625e1a986b8bbdde5efb156bf2a2f93f52aa37f))
* **state:** reclaim action tmp dirs and bound checkouts and http-v1 ([#491](https://github.com/dedalus-labs/bsmr/issues/491)) ([431bd1b](https://github.com/dedalus-labs/bsmr/commit/431bd1b08245f497150ea40e1552caf7fbb9556b))
* **typescript:** add deterministic PATH/HOME, dist-script workspace deps, and test_inputs ([#489](https://github.com/dedalus-labs/bsmr/issues/489)) ([b829762](https://github.com/dedalus-labs/bsmr/commit/b8297627d32f33f20b3a1a1c78560e6271ff1add))


### Bug Fixes

* **build:** report commit-bearing dev versions for unreleased builds ([#429](https://github.com/dedalus-labs/bsmr/issues/429)) ([45bd47d](https://github.com/dedalus-labs/bsmr/commit/45bd47dc34963d073f92959714a1a8e33b3416a2))
* **build:** report unchanged cached outputs as up to date ([#430](https://github.com/dedalus-labs/bsmr/issues/430)) ([226c70b](https://github.com/dedalus-labs/bsmr/commit/226c70b0e21a358d098776e8872cb7c912bc1224))
* **cli:** shrink help to core commands, delete legacy flags, and clean help text ([#493](https://github.com/dedalus-labs/bsmr/issues/493)) ([63b3e1e](https://github.com/dedalus-labs/bsmr/commit/63b3e1e82bbbd65c35270f4aeaadca813139dcfd))
* **cli:** unify --show-output and print real paths in repro commands ([#494](https://github.com/dedalus-labs/bsmr/issues/494)) ([8d21861](https://github.com/dedalus-labs/bsmr/commit/8d218618edd9bc089f5700e76d89a0da9ead214d))
* **daemon:** exit after 15m idle, pause timer during active commands, and disambiguate process title ([#490](https://github.com/dedalus-labs/bsmr/issues/490)) ([15587a6](https://github.com/dedalus-labs/bsmr/commit/15587a68819579fe8b027cc61509dee09e111bb8))
* **daemon:** never dial a daemon record whose lock is not held ([#506](https://github.com/dedalus-labs/bsmr/issues/506)) ([0f47c9f](https://github.com/dedalus-labs/bsmr/commit/0f47c9f235190ca278021d967a668a88c42fa842))
* **errors:** make user-facing errors actionable and strip internal names ([#495](https://github.com/dedalus-labs/bsmr/issues/495)) ([fcc237b](https://github.com/dedalus-labs/bsmr/commit/fcc237bec89fd9d73ea795ce4c270c37aab766ab))
* **go:** emit compact manifests without copyright headers ([#477](https://github.com/dedalus-labs/bsmr/issues/477)) ([ce4a307](https://github.com/dedalus-labs/bsmr/commit/ce4a307a5989db67e82848cdd8564975918d9ed5))
* **go:** refuse generated manifests left in the project tree ([#503](https://github.com/dedalus-labs/bsmr/issues/503)) ([cc53d45](https://github.com/dedalus-labs/bsmr/commit/cc53d45feedeac02a8450dcf1bff194831b13c61))
* **go:** retain upstream lexer attribution and license ([#476](https://github.com/dedalus-labs/bsmr/issues/476)) ([6277bc4](https://github.com/dedalus-labs/bsmr/commit/6277bc41a9088100bf3432c2748bc4285ef98c8f))
* **go:** stop deleting tracked files during toolchain setup ([#479](https://github.com/dedalus-labs/bsmr/issues/479)) ([179472d](https://github.com/dedalus-labs/bsmr/commit/179472d1c9476523fa590e936bd7492af8adea69))
* **python:** support polyglot roots, directory aliases, lockfile hints, and case-insensitive wheel metadata ([#488](https://github.com/dedalus-labs/bsmr/issues/488)) ([d970568](https://github.com/dedalus-labs/bsmr/commit/d97056897f4f7aad50fcd7bce6204e6e8872dc5d))
* **re:** populate Action.platform per REAPI v2.2 ([#480](https://github.com/dedalus-labs/bsmr/issues/480)) ([477f5ab](https://github.com/dedalus-labs/bsmr/commit/477f5ab0418c4493def48db71629728547c74d26))
* **rust:** fix macOS tar symlink mode, sysroot rust-objcopy, and Python 3.9 relpath ([#498](https://github.com/dedalus-labs/bsmr/issues/498)) ([16f0850](https://github.com/dedalus-labs/bsmr/commit/16f0850d72dbd9b6d52d3d141401578c9952652c))
* **rust:** verify generated inputs against hashed action files ([#432](https://github.com/dedalus-labs/bsmr/issues/432)) ([7bc5efe](https://github.com/dedalus-labs/bsmr/commit/7bc5efecc9f7dcdb99e3b27199b271873af1278c))
* **test:** fail when no tests ran ([#485](https://github.com/dedalus-labs/bsmr/issues/485)) ([7fb4063](https://github.com/dedalus-labs/bsmr/commit/7fb4063274ea047d88889e2e8487172df6cf1948))
* unbreak self-host CI after the show-output and root-defaults changes ([#526](https://github.com/dedalus-labs/bsmr/issues/526)) ([2e6d241](https://github.com/dedalus-labs/bsmr/commit/2e6d2414fa31d7a59221682688c30ac8d1744b96))
* **watcher:** ignore node_modules and isolate pnpm/rust graph inputs ([#487](https://github.com/dedalus-labs/bsmr/issues/487)) ([97b2f7c](https://github.com/dedalus-labs/bsmr/commit/97b2f7cc0b333bf926063b4c5421007764c70f22))

## [0.0.11](https://github.com/dedalus-labs/bsmr/compare/v0.0.10...v0.0.11) (2026-11-29)


### Features

* **cli:** add bsmr deps receipt create and verify commands ([#467](https://github.com/dedalus-labs/bsmr/issues/467)) ([9228527](https://github.com/dedalus-labs/bsmr/commit/92285272b6ce8f8d34ce74ca926952d318889014))
* **cli:** add bsmr deps verify, explain, and update commands ([#466](https://github.com/dedalus-labs/bsmr/issues/466)) ([14d14a0](https://github.com/dedalus-labs/bsmr/commit/14d14a09835d9da2b38e16038ef95e85eb69195a))
* **deps:** add catalog-driven dependency-set update ([#463](https://github.com/dedalus-labs/bsmr/issues/463)) ([3a6d919](https://github.com/dedalus-labs/bsmr/commit/3a6d919bc4c2bd51e53297b18f2c9668887f2314))
* **deps:** add component manifest and dependency-set model ([#459](https://github.com/dedalus-labs/bsmr/issues/459)) ([f60fee3](https://github.com/dedalus-labs/bsmr/commit/f60fee340f678222fa069c5c34cfb5ef5b0f8d85))
* **deps:** add contract conflict and closure explanation ([#464](https://github.com/dedalus-labs/bsmr/issues/464)) ([f8943e1](https://github.com/dedalus-labs/bsmr/commit/f8943e186895d80ba6582ab1b55f3219963e8d8c))
* **deps:** add dependency lockfile model and native lockfile bindings ([#460](https://github.com/dedalus-labs/bsmr/issues/460)) ([82088f1](https://github.com/dedalus-labs/bsmr/commit/82088f16d3a365656b315fdd430aee3c0e923109))
* **deps:** add dependency-set digest kinds, errors, and contract ranges ([#458](https://github.com/dedalus-labs/bsmr/issues/458)) ([224d628](https://github.com/dedalus-labs/bsmr/commit/224d628115833ee1d880bf9bbe1d61daccf59b30))
* **deps:** add immutable release receipt model and verifier ([#462](https://github.com/dedalus-labs/bsmr/issues/462)) ([726ac43](https://github.com/dedalus-labs/bsmr/commit/726ac43340702b3d1a5fd52da7e3d6da0dede216))
* **deps:** add offline lockfile verifier and build gate ([#461](https://github.com/dedalus-labs/bsmr/issues/461)) ([8b279cc](https://github.com/dedalus-labs/bsmr/commit/8b279cc7bdf2a92dc4661b0dbd9793d2c7cb8e03))
* **go:** support stripped native binaries ([#402](https://github.com/dedalus-labs/bsmr/issues/402)) ([cfac26a](https://github.com/dedalus-labs/bsmr/commit/cfac26ad76cf22dfd4392b02e470e9492f451d1f))
* **output:** expose the selected isolation root ([#435](https://github.com/dedalus-labs/bsmr/issues/435)) ([4058840](https://github.com/dedalus-labs/bsmr/commit/4058840f3f53a30ae997061933a038aff6193831))
* **output:** keep checkout outputs in the user state root ([#472](https://github.com/dedalus-labs/bsmr/issues/472)) ([1837ea4](https://github.com/dedalus-labs/bsmr/commit/1837ea4486c6e4b05b6039866d2fa736ea0c4cce))
* **output:** support external output root in ProjectRoot and executors ([#471](https://github.com/dedalus-labs/bsmr/issues/471)) ([2acccde](https://github.com/dedalus-labs/bsmr/commit/2acccde033b5441a45314a02b8ce4a7dc3ea9928))


### Bug Fixes

* **build:** declare tempfile and toml in the build API manifest ([#422](https://github.com/dedalus-labs/bsmr/issues/422)) ([43d40f2](https://github.com/dedalus-labs/bsmr/commit/43d40f25bfa76991144ccf8340e1da0955b0981a))
* **ci:** qualify exact Go toolchain pins ([#444](https://github.com/dedalus-labs/bsmr/issues/444)) ([b387749](https://github.com/dedalus-labs/bsmr/commit/b387749d6da7018c47e6ad96611e0d837da45220))
* **ci:** qualify shared user stores ([#442](https://github.com/dedalus-labs/bsmr/issues/442)) ([a6de633](https://github.com/dedalus-labs/bsmr/commit/a6de633745bea5ea15fae2ba29c70f9d4e7949f4))
* **ci:** qualify the Cargo user store ([#441](https://github.com/dedalus-labs/bsmr/issues/441)) ([141f639](https://github.com/dedalus-labs/bsmr/commit/141f63972b5af484c10dc43de0b5b7ab8dfedd72))
* **ci:** read VOUCHED.td from the base branch tip ([#434](https://github.com/dedalus-labs/bsmr/issues/434)) ([37d71f6](https://github.com/dedalus-labs/bsmr/commit/37d71f67bd14be51ac2f9234510679211ebd4993))
* **daemon:** identify the daemon by a held lock, not a reusable PID ([#425](https://github.com/dedalus-labs/bsmr/issues/425)) ([44310d8](https://github.com/dedalus-labs/bsmr/commit/44310d89227d9fed625fffeaa8479c18d9850957))
* **daemon:** stop deleting temporary dump directories ([#443](https://github.com/dedalus-labs/bsmr/issues/443)) ([a18a975](https://github.com/dedalus-labs/bsmr/commit/a18a9753f3454f0d992748f6cacdb2c1450ed7a4))
* **deps:** drop bytemuck's nightly SIMD features from the self-build manifest ([34737b6](https://github.com/dedalus-labs/bsmr/commit/34737b6f81fd13572210573736d09e3b9bf6cc1e))
* **deps:** restore canonical Cargo.lock order ([#421](https://github.com/dedalus-labs/bsmr/issues/421)) ([da2b5af](https://github.com/dedalus-labs/bsmr/commit/da2b5afcadb37f3b1f9f10930d736672f29aa1b2))
* **deps:** unblock merge queue dependency audits ([#411](https://github.com/dedalus-labs/bsmr/issues/411)) ([ed7e7aa](https://github.com/dedalus-labs/bsmr/commit/ed7e7aaf4e3aa203d2c0d5c436d6e7e694bfa3cf))
* **docs:** retain generated site assets ([#151](https://github.com/dedalus-labs/bsmr/issues/151)) ([d2196e9](https://github.com/dedalus-labs/bsmr/commit/d2196e94540475280d2c02a4322ed23ca1fd3a0a))
* **go:** build with the verified SDK archive instead of a source-tree copy ([#440](https://github.com/dedalus-labs/bsmr/issues/440)) ([a9ef553](https://github.com/dedalus-labs/bsmr/commit/a9ef553b7a0454d77cc1818e51d5c2eb7214baf2))
* **go:** compile the bootstrap wrapper as a build action ([#448](https://github.com/dedalus-labs/bsmr/issues/448)) ([13b6b1e](https://github.com/dedalus-labs/bsmr/commit/13b6b1ed65b6b6217825fad57604481416d4c9ff))
* **go:** create a missing toolchains// package before the SDK build ([#416](https://github.com/dedalus-labs/bsmr/issues/416)) ([72bcf53](https://github.com/dedalus-labs/bsmr/commit/72bcf53cddc818aa8ab7e4ee12dc91b6c6d52f76))
* **go:** drop the select_lock import and check_version left by the lock removal ([4065e04](https://github.com/dedalus-labs/bsmr/commit/4065e04c18834cacb32caa40d96dbcd39e225818))
* **go:** let a cell-root go.mod define the toolchains package ([#455](https://github.com/dedalus-labs/bsmr/issues/455)) ([d4a98b9](https://github.com/dedalus-labs/bsmr/commit/d4a98b951e82331669ae4a08fdf21090b7da5939))
* **go:** read verified SDK metadata from the user root during evaluation ([#454](https://github.com/dedalus-labs/bsmr/issues/454)) ([aec3a06](https://github.com/dedalus-labs/bsmr/commit/aec3a06ff9e65654b4d82bb5e4a2492a3fd007da))
* **go:** require an exact toolchain pin in go.mod ([#437](https://github.com/dedalus-labs/bsmr/issues/437)) ([a796e52](https://github.com/dedalus-labs/bsmr/commit/a796e5211038d4a5d16699f200aafefafbb68b5c))
* **go:** run the SDK from its archive output instead of a source-tree copy ([#453](https://github.com/dedalus-labs/bsmr/issues/453)) ([16dbbe7](https://github.com/dedalus-labs/bsmr/commit/16dbbe773e2585f48df9c56c71eaed92d265956e))
* **go:** select package sources for the requested target ([#401](https://github.com/dedalus-labs/bsmr/issues/401)) ([91b4f15](https://github.com/dedalus-labs/bsmr/commit/91b4f15455ce4875168f014ba92558bcf58ff37b))
* **go:** stop writing the project toolchain lock ([#456](https://github.com/dedalus-labs/bsmr/issues/456)) ([7018b53](https://github.com/dedalus-labs/bsmr/commit/7018b5313711309d626ae431acb8c362778b849d))
* **materializer:** check a directory artifact once per command ([#449](https://github.com/dedalus-labs/bsmr/issues/449)) ([094cf39](https://github.com/dedalus-labs/bsmr/commit/094cf3998aeceb48fe54bc90398cda035e2275e9))
* **rust:** clear the new heapless and url advisories ([#457](https://github.com/dedalus-labs/bsmr/issues/457)) ([242456e](https://github.com/dedalus-labs/bsmr/commit/242456e6cbb36839f268966e0602771679bba96b))
* **rust:** link transitive dependencies and cache native compiles ([#418](https://github.com/dedalus-labs/bsmr/issues/418)) ([7230a04](https://github.com/dedalus-labs/bsmr/commit/7230a04085d22314a8058985c0aed0d31b6e5386))
* **status:** omit the daemon auth token from status output ([#417](https://github.com/dedalus-labs/bsmr/issues/417)) ([563a168](https://github.com/dedalus-labs/bsmr/commit/563a168995806689c24b8249323054f6e77ae0c9))
* **test:** avoid colliding Cargo reference binaries ([#445](https://github.com/dedalus-labs/bsmr/issues/445)) ([936c28e](https://github.com/dedalus-labs/bsmr/commit/936c28eb2406d5d78f99617c8fce305b68476adf))
* **typescript:** run vitest suites in bsmr test ([#427](https://github.com/dedalus-labs/bsmr/issues/427)) ([132eca7](https://github.com/dedalus-labs/bsmr/commit/132eca75fadaebc62881dc1880a96b7c2eae4ff7))
* **watcher:** complete the notify barrier when an overflow forces a full rescan ([#451](https://github.com/dedalus-labs/bsmr/issues/451)) ([52a282a](https://github.com/dedalus-labs/bsmr/commit/52a282a001e17e222f0909ca0809ddae7ba94dd5))
* **watcher:** scope notify rescans to source paths ([#420](https://github.com/dedalus-labs/bsmr/issues/420)) ([5413e61](https://github.com/dedalus-labs/bsmr/commit/5413e6117579f0d106ab13747594adb27f215c24))

## [0.0.10](https://github.com/dedalus-labs/bsmr/compare/v0.0.9...v0.0.10) (2026-10-01)


### Features

* **oci:** add explicit BuildKit worker ([#380](https://github.com/dedalus-labs/bsmr/issues/380)) ([ef4ac7e](https://github.com/dedalus-labs/bsmr/commit/ef4ac7e6a6755e987c7ef5154ab6537a225abe88))
* **oci:** compose images from layer metadata ([#378](https://github.com/dedalus-labs/bsmr/issues/378)) ([72cb28e](https://github.com/dedalus-labs/bsmr/commit/72cb28e23d676c3ddf70d57b4304d0c8e6e82d35))
* **oci:** expose native image rules ([#379](https://github.com/dedalus-labs/bsmr/issues/379)) ([4126c68](https://github.com/dedalus-labs/bsmr/commit/4126c6891ec3e3aa9a517868168804050c170e84))
* **oci:** pack declared artifact layers ([#377](https://github.com/dedalus-labs/bsmr/issues/377)) ([785d715](https://github.com/dedalus-labs/bsmr/commit/785d715799c0eda6a78996fbc077a31e03a66d7b))
* **oci:** verify complete image layouts ([#376](https://github.com/dedalus-labs/bsmr/issues/376)) ([8454829](https://github.com/dedalus-labs/bsmr/commit/84548297867130dc9b1e64e2fda1d63b844e767f))

## [0.0.9](https://github.com/dedalus-labs/bsmr/compare/v0.0.8...v0.0.9) (2026-09-29)


### Features

* **build-report:** expose producer action digests ([#221](https://github.com/dedalus-labs/bsmr/issues/221)) ([71c2659](https://github.com/dedalus-labs/bsmr/commit/71c26599dbe1beec4203301d4bc856ba2638ed37))
* **build:** capture experimental file snapshots ([#374](https://github.com/dedalus-labs/bsmr/issues/374)) ([4fecc68](https://github.com/dedalus-labs/bsmr/commit/4fecc686d7bab8420a7ecd621e0db371e597cf77))
* **go:** sync packages named by go.mod tool directives ([#364](https://github.com/dedalus-labs/bsmr/issues/364)) ([e3f0efc](https://github.com/dedalus-labs/bsmr/commit/e3f0efc0693b09265acf69d65dce2a485f8484ff))
* **rust:** add pluggable compiler backends ([#56](https://github.com/dedalus-labs/bsmr/issues/56)) ([934595a](https://github.com/dedalus-labs/bsmr/commit/934595adf9a67aa0d6476ac57120cb1207ddbcf9))


### Bug Fixes

* **go:** contribute the Go toolchain to toolchains// instead of owning a package ([#363](https://github.com/dedalus-labs/bsmr/issues/363)) ([2f962af](https://github.com/dedalus-labs/bsmr/commit/2f962afb6532d01ae1131512f24fe89075b94914))
* **go:** embed debug.BuildInfo and use cell-relative labels for nested sync roots ([#370](https://github.com/dedalus-labs/bsmr/issues/370)) ([979bb18](https://github.com/dedalus-labs/bsmr/commit/979bb18eca27bd287ce26931594c99988cfa3ef4))
* **go:** keep shared tools in the selected cell ([#373](https://github.com/dedalus-labs/bsmr/issues/373)) ([6e83e78](https://github.com/dedalus-labs/bsmr/commit/6e83e788262baf6ea04979bd8fb77ecb09be65aa))
* **release:** retain merged build report changes ([#375](https://github.com/dedalus-labs/bsmr/issues/375)) ([cff6b55](https://github.com/dedalus-labs/bsmr/commit/cff6b558ed1d63c45c8c60787d40cb225f203ae3))

## [0.0.8](https://github.com/dedalus-labs/bsmr/compare/v0.0.7...v0.0.8) (2026-09-28)


### Features

* **actions:** preserve source links in copied trees ([#300](https://github.com/dedalus-labs/bsmr/issues/300)) ([3ee9900](https://github.com/dedalus-labs/bsmr/commit/3ee99001ae2e7788108c69d607bcdbe5b113e7c7))
* **cargo:** export build-script execution settings ([#273](https://github.com/dedalus-labs/bsmr/issues/273)) ([ab18a0a](https://github.com/dedalus-labs/bsmr/commit/ab18a0ae95955c251d45ec33803aac702bcd40a2))
* **ci:** bind runner dispatches to approved revisions ([#235](https://github.com/dedalus-labs/bsmr/issues/235)) ([ee4362b](https://github.com/dedalus-labs/bsmr/commit/ee4362b218af88417f9ad2b9bc78eb92e8a98b7c))
* **ci:** build main revisions on office capacity ([#252](https://github.com/dedalus-labs/bsmr/issues/252)) ([5e95c69](https://github.com/dedalus-labs/bsmr/commit/5e95c6960ea1c99ff6eaa5562ad9c78269e67448))
* **ci:** preserve runner ownership across handoff ([#234](https://github.com/dedalus-labs/bsmr/issues/234)) ([27c3e62](https://github.com/dedalus-labs/bsmr/commit/27c3e6238e0abe611e4b5594ed9cde422a48ea14))
* **ci:** route approved native Mac builds ([#236](https://github.com/dedalus-labs/bsmr/issues/236)) ([b14dd1b](https://github.com/dedalus-labs/bsmr/commit/b14dd1b019d03cd1193dc51ed7bd59f4093a8ef1))
* **exec:** accept owned command input ([#337](https://github.com/dedalus-labs/bsmr/issues/337)) ([7bcc103](https://github.com/dedalus-labs/bsmr/commit/7bcc1034717645d22431b1e893f165df1ad43b37))
* **rust:** admit the pinned Rust 1.98 toolchain ([#228](https://github.com/dedalus-labs/bsmr/issues/228)) ([20c4da4](https://github.com/dedalus-labs/bsmr/commit/20c4da4234d0928091ffffa28a95d1b77c0cc823))
* **rust:** carry Cargo build-script metadata ([#283](https://github.com/dedalus-labs/bsmr/issues/283)) ([dc55008](https://github.com/dedalus-labs/bsmr/commit/dc55008d40ec7f44e2eb117574b88610706b4fb9))
* **rust:** compile locked external packages ([#226](https://github.com/dedalus-labs/bsmr/issues/226)) ([d0423cd](https://github.com/dedalus-labs/bsmr/commit/d0423cd8a6640c64540ceecb0469568fa7d0fb0a))
* **rust:** compile macros within declared inputs ([#270](https://github.com/dedalus-labs/bsmr/issues/270)) ([bb3c528](https://github.com/dedalus-labs/bsmr/commit/bb3c5286308b7e8abe35f1829e869730a2dbcddc))
* **rust:** declare extra workspace sources ([#316](https://github.com/dedalus-labs/bsmr/issues/316)) ([38fd55f](https://github.com/dedalus-labs/bsmr/commit/38fd55f35e57ce390545304d445e946eb8e37653))
* **rust:** discover Cargo workspace roots ([#329](https://github.com/dedalus-labs/bsmr/issues/329)) ([d9ac426](https://github.com/dedalus-labs/bsmr/commit/d9ac426aeaf19f549853f9c3cf81de8a3978a7aa))
* **rust:** execute Cargo integration tests ([#290](https://github.com/dedalus-labs/bsmr/issues/290)) ([fa9299b](https://github.com/dedalus-labs/bsmr/commit/fa9299b261af1e955118e27a25ad100c40406f1a))
* **rust:** execute declared Cargo build scripts ([#274](https://github.com/dedalus-labs/bsmr/issues/274)) ([728fd00](https://github.com/dedalus-labs/bsmr/commit/728fd00a6fab102fd58f30593a7245a9629e6476))
* **rust:** honor configured linker drivers ([#294](https://github.com/dedalus-labs/bsmr/issues/294)) ([e8b89c2](https://github.com/dedalus-labs/bsmr/commit/e8b89c26a6796529545e914e53dc4e49d50f5497))
* **rust:** plan package roots together ([#322](https://github.com/dedalus-labs/bsmr/issues/322)) ([5ffcc6a](https://github.com/dedalus-labs/bsmr/commit/5ffcc6a2bc8f5530169c1ff7311a42b892744413))
* **rust:** preserve declared library formats ([#276](https://github.com/dedalus-labs/bsmr/issues/276)) ([ee37902](https://github.com/dedalus-labs/bsmr/commit/ee37902a207cb64cdb2202eb5fa80da77e206c4e))
* **rust:** preserve package-qualified root selections ([#323](https://github.com/dedalus-labs/bsmr/issues/323)) ([014d060](https://github.com/dedalus-labs/bsmr/commit/014d060d779d4a823eed2abad0591d63f703d6fb))
* **rust:** run scripts from captured checkouts ([#304](https://github.com/dedalus-labs/bsmr/issues/304)) ([3b35082](https://github.com/dedalus-labs/bsmr/commit/3b350828e89c4734bbf66c2369ab9f0bc154489f))
* **rust:** support native cross-crate lto ([#232](https://github.com/dedalus-labs/bsmr/issues/232)) ([69ee145](https://github.com/dedalus-labs/bsmr/commit/69ee14563d0062d1b46dbc64c128fd6cc7f9cac8))
* **rust:** track Cargo build selections ([#231](https://github.com/dedalus-labs/bsmr/issues/231)) ([776d86d](https://github.com/dedalus-labs/bsmr/commit/776d86d3d8d338d8e065619b6540ad2cd0625ef8))
* **rust:** track checkout metadata per command ([#302](https://github.com/dedalus-labs/bsmr/issues/302)) ([4401e0a](https://github.com/dedalus-labs/bsmr/commit/4401e0af664736bed57cdf9f8f1f570069656625))
* **sandbox:** activate declared namespace execution ([#267](https://github.com/dedalus-labs/bsmr/issues/267)) ([116a6f2](https://github.com/dedalus-labs/bsmr/commit/116a6f2a4cc48e9d5231bd9b89e2af2c51e16476))
* **sandbox:** authenticate native file capabilities ([#346](https://github.com/dedalus-labs/bsmr/issues/346)) ([b668ecc](https://github.com/dedalus-labs/bsmr/commit/b668ecc37465d67d2e3a9cd373606c557970914e))
* **sandbox:** collect completed native outputs ([#352](https://github.com/dedalus-labs/bsmr/issues/352)) ([856245b](https://github.com/dedalus-labs/bsmr/commit/856245b41cd674385f52828785909b56b0736d82))
* **sandbox:** confine the native action launcher ([#345](https://github.com/dedalus-labs/bsmr/issues/345)) ([8b944bd](https://github.com/dedalus-labs/bsmr/commit/8b944bd9546bbe80804f8c51626fe466e59a59b6))
* **sandbox:** own native action execution ([#351](https://github.com/dedalus-labs/bsmr/issues/351)) ([9456829](https://github.com/dedalus-labs/bsmr/commit/945682905771082dc9fc2b50bf81fcc7129e6a6b))
* **sandbox:** prepare declared native workspaces ([#348](https://github.com/dedalus-labs/bsmr/issues/348)) ([0c5126f](https://github.com/dedalus-labs/bsmr/commit/0c5126f9178cee513442b27fabc1330b34dd9984))
* **sandbox:** reuse verified native runtime files ([#354](https://github.com/dedalus-labs/bsmr/issues/354)) ([d7f0205](https://github.com/dedalus-labs/bsmr/commit/d7f020504fe76c2de0e1d49bbd10948f7a8eb602))
* **sandbox:** share immutable runtime file payloads ([#308](https://github.com/dedalus-labs/bsmr/issues/308)) ([c4bb1cf](https://github.com/dedalus-labs/bsmr/commit/c4bb1cf4e33b505954b04974707ef1884f8bd345))
* **sandbox:** snapshot native input archives ([#347](https://github.com/dedalus-labs/bsmr/issues/347)) ([b6d39e7](https://github.com/dedalus-labs/bsmr/commit/b6d39e7fa2e12030a5fefd8509cb8382b9024bd5))
* **sandbox:** supervise native action completion ([#339](https://github.com/dedalus-labs/bsmr/issues/339)) ([a986006](https://github.com/dedalus-labs/bsmr/commit/a986006c1256272b9d0084e69ca82b3520026be7))
* **sandbox:** validate local output trees ([#265](https://github.com/dedalus-labs/bsmr/issues/265)) ([aeda83c](https://github.com/dedalus-labs/bsmr/commit/aeda83ce09d69118f09b9684bf08cda30cc2de96))
* **sandbox:** verify namespace runtime snapshots ([#264](https://github.com/dedalus-labs/bsmr/issues/264)) ([eedc81d](https://github.com/dedalus-labs/bsmr/commit/eedc81def9efb658e24b22f308b08537b12e9fcd))


### Bug Fixes

* **archive:** extract sources with the current owner ([#277](https://github.com/dedalus-labs/bsmr/issues/277)) ([cdfec25](https://github.com/dedalus-labs/bsmr/commit/cdfec25183e92b5759377f3a59261498981f05ba))
* **cargo:** preserve dependency lint caps ([#278](https://github.com/dedalus-labs/bsmr/issues/278)) ([ee264d6](https://github.com/dedalus-labs/bsmr/commit/ee264d6132d453b815abe0813b42a653c81779c1))
* **ci:** preserve Cargo between compiler cache saves ([#258](https://github.com/dedalus-labs/bsmr/issues/258)) ([7816057](https://github.com/dedalus-labs/bsmr/commit/78160579ba95bf874474350e8d966a47041c07ee))
* **ci:** retain the Cargo planner dependency cache ([#238](https://github.com/dedalus-labs/bsmr/issues/238)) ([ff13ce4](https://github.com/dedalus-labs/bsmr/commit/ff13ce41b4a48b2decec833220733f5e2550bc97))
* **ci:** reuse the qualified engine build profile ([#280](https://github.com/dedalus-labs/bsmr/issues/280)) ([5f5d0fd](https://github.com/dedalus-labs/bsmr/commit/5f5d0fdeb3c22cb602aadcd05a945d1068354655))
* **ci:** wait for owned runner observations ([#256](https://github.com/dedalus-labs/bsmr/issues/256)) ([fba5b1a](https://github.com/dedalus-labs/bsmr/commit/fba5b1abc11cb73f02cfa5fe4d86e8ee911db28f))
* **cxx:** name macOS shared libraries correctly ([#330](https://github.com/dedalus-labs/bsmr/issues/330)) ([cd63347](https://github.com/dedalus-labs/bsmr/commit/cd633475b2dc75557e02402dd3d17a0353c9c242))
* **git:** isolate pinned source acquisition ([#225](https://github.com/dedalus-labs/bsmr/issues/225)) ([56aae4a](https://github.com/dedalus-labs/bsmr/commit/56aae4aa55fa4d6563555757b4a7710787e38c21))
* **rust:** bind compiler manifest paths to package sources ([#309](https://github.com/dedalus-labs/bsmr/issues/309)) ([c8e2ab0](https://github.com/dedalus-labs/bsmr/commit/c8e2ab018e93bf178653e684a2f378ae640a95af))
* **rust:** build Cargo directory defaults ([#328](https://github.com/dedalus-labs/bsmr/issues/328)) ([c0f190a](https://github.com/dedalus-labs/bsmr/commit/c0f190a82cdc7f536a8eef4d5e36914e61865618))
* **rust:** declare cargo cfg names for lint checking ([#305](https://github.com/dedalus-labs/bsmr/issues/305)) ([b0de8c4](https://github.com/dedalus-labs/bsmr/commit/b0de8c41869cac88f1afdc507db7c492dd6a3fcc))
* **rust:** forward build-script linker arguments ([#285](https://github.com/dedalus-labs/bsmr/issues/285)) ([36c12a2](https://github.com/dedalus-labs/bsmr/commit/36c12a249ca650fc91b9c0a372a608ae51940292))
* **rust:** honor build-script diagnostics ([#223](https://github.com/dedalus-labs/bsmr/issues/223)) ([3cc3db7](https://github.com/dedalus-labs/bsmr/commit/3cc3db7b08633dad217375eb89d519828a6c51e1))
* **rust:** honor native compiler toolchains ([#279](https://github.com/dedalus-labs/bsmr/issues/279)) ([edc0dd5](https://github.com/dedalus-labs/bsmr/commit/edc0dd5a3ca02f0413d386877fce527fca2379b2))
* **rust:** materialize transitive dependency inputs ([#282](https://github.com/dedalus-labs/bsmr/issues/282)) ([3d5657f](https://github.com/dedalus-labs/bsmr/commit/3d5657f9d827ebc9fe2de631adf36d22ebd174a9))
* **rust:** pass manifest links to build scripts ([#307](https://github.com/dedalus-labs/bsmr/issues/307)) ([5956108](https://github.com/dedalus-labs/bsmr/commit/59561084779e1b77590764de52088af04caefdc5))
* **rust:** pin compiler archive lengths ([#286](https://github.com/dedalus-labs/bsmr/issues/286)) ([5be9590](https://github.com/dedalus-labs/bsmr/commit/5be9590e97f31c4e35fe0b61bfce5d32e01bb197))
* **rust:** preserve build-script runtime contracts ([#272](https://github.com/dedalus-labs/bsmr/issues/272)) ([d2d3322](https://github.com/dedalus-labs/bsmr/commit/d2d3322e2c2712534e1806d08ee1caf23b2bcfd9))
* **rust:** preserve declared compiler inputs ([#314](https://github.com/dedalus-labs/bsmr/issues/314)) ([7927cc7](https://github.com/dedalus-labs/bsmr/commit/7927cc716f7449a730c1a50d43fc39268f42c33e))
* **rust:** preserve optional Cargo target selection ([#326](https://github.com/dedalus-labs/bsmr/issues/326)) ([3d18f7d](https://github.com/dedalus-labs/bsmr/commit/3d18f7da269847d3cae43d69c992034a4f73d410))
* **rust:** preserve package source layouts ([#310](https://github.com/dedalus-labs/bsmr/issues/310)) ([26c939f](https://github.com/dedalus-labs/bsmr/commit/26c939f7380f4fb709252d34f2508161b79fc9ad))
* **rust:** preserve test source locations ([#292](https://github.com/dedalus-labs/bsmr/issues/292)) ([723590d](https://github.com/dedalus-labs/bsmr/commit/723590d48adf135e506269426a5d2dd77f7ae9dc))
* **rust:** retain complete git dependency trees ([#306](https://github.com/dedalus-labs/bsmr/issues/306)) ([6d73870](https://github.com/dedalus-labs/bsmr/commit/6d73870cb4e7617098740c6c74a83285bfceb892))
* **rust:** retain declared target entrypoint paths ([#327](https://github.com/dedalus-labs/bsmr/issues/327)) ([beb9b86](https://github.com/dedalus-labs/bsmr/commit/beb9b863865ff8502719183b242b7b77c22a6dbf))
* **rust:** retain declared test workspace inputs ([#341](https://github.com/dedalus-labs/bsmr/issues/341)) ([e5806df](https://github.com/dedalus-labs/bsmr/commit/e5806dfc3315042083fa9d3a23a2516af6b64f32))
* **rust:** retain excluded path dependency sources ([#230](https://github.com/dedalus-labs/bsmr/issues/230)) ([3ba50df](https://github.com/dedalus-labs/bsmr/commit/3ba50df0e46389d96429202cecc46b0213a3850f))
* **rust:** retain workspace test fixtures ([#293](https://github.com/dedalus-labs/bsmr/issues/293)) ([6650679](https://github.com/dedalus-labs/bsmr/commit/66506795b28d6ae87e4a80b1b5fece89706756fd))
* **rust:** reuse locked git source archives ([#298](https://github.com/dedalus-labs/bsmr/issues/298)) ([13b1f49](https://github.com/dedalus-labs/bsmr/commit/13b1f496a67ccbd43d077d9d454c1e5a8df599a5))
* **rust:** share joint compilation selections ([#324](https://github.com/dedalus-labs/bsmr/issues/324)) ([b2caaf2](https://github.com/dedalus-labs/bsmr/commit/b2caaf29b32fed14441144af2e71a0a5b24f646f))
* **rust:** validate native filegroup inputs ([#312](https://github.com/dedalus-labs/bsmr/issues/312)) ([d6e1749](https://github.com/dedalus-labs/bsmr/commit/d6e174992b80f74aea52839238c6558bc6d0ef68))
* **rust:** validate selected compiler flags ([#229](https://github.com/dedalus-labs/bsmr/issues/229)) ([143a50a](https://github.com/dedalus-labs/bsmr/commit/143a50a4879a77f14387e126190ad2970be93f1a))
* **sandbox:** admit complete compiler runtime archives ([#281](https://github.com/dedalus-labs/bsmr/issues/281)) ([eab05bd](https://github.com/dedalus-labs/bsmr/commit/eab05bd1092001a73ab66caf59a1cdb1c4067097))
* **sandbox:** bind isolation before action reuse ([#266](https://github.com/dedalus-labs/bsmr/issues/266)) ([34efa71](https://github.com/dedalus-labs/bsmr/commit/34efa71822792b42c45afecc69160597136ad01f))
* **sandbox:** consume cancellation readiness before stopping ([#350](https://github.com/dedalus-labs/bsmr/issues/350)) ([2f43c2c](https://github.com/dedalus-labs/bsmr/commit/2f43c2c1ede6c1e5bc8ec5020452c55c3028b412))
* **sandbox:** permit private process controls ([#342](https://github.com/dedalus-labs/bsmr/issues/342)) ([215fa73](https://github.com/dedalus-labs/bsmr/commit/215fa73009e3ac919cc5453cf9db48987924de99))
* **sandbox:** stage native inputs without VM transport ([#288](https://github.com/dedalus-labs/bsmr/issues/288)) ([13818b4](https://github.com/dedalus-labs/bsmr/commit/13818b43c073ca5bc2a16297d6dccfa398a936a1))
* **sandbox:** stream large native input trees ([#311](https://github.com/dedalus-labs/bsmr/issues/311)) ([d184ebb](https://github.com/dedalus-labs/bsmr/commit/d184ebb8639c28421cb98c612a0e8fe05a84b7ef))
* **source:** preserve literal unix symlink targets ([#299](https://github.com/dedalus-labs/bsmr/issues/299)) ([aee44da](https://github.com/dedalus-labs/bsmr/commit/aee44dacdce9000c28849b0a4b424129b7c6283f))
* **test:** honor sandbox environment isolation ([#289](https://github.com/dedalus-labs/bsmr/issues/289)) ([0f36c5f](https://github.com/dedalus-labs/bsmr/commit/0f36c5f5a6926204a6323225b73e3313214f5b8b))
* **watcher:** invalidate state on pathless overflow ([#320](https://github.com/dedalus-labs/bsmr/issues/320)) ([2cc17c9](https://github.com/dedalus-labs/bsmr/commit/2cc17c9635a861e10f7c9dd443c17f66bcd856e8))


### Performance Improvements

* **sandbox:** retain verified runtime snapshots ([#321](https://github.com/dedalus-labs/bsmr/issues/321)) ([15f18b6](https://github.com/dedalus-labs/bsmr/commit/15f18b68e5d95b7a159ccdf0ee22fec98b1d86a6))
* **sandbox:** share verified readonly input snapshots ([#332](https://github.com/dedalus-labs/bsmr/issues/332)) ([36dc99c](https://github.com/dedalus-labs/bsmr/commit/36dc99c32d1b3cac44a4a73450683c43ddd943d6))

## [0.0.7](https://github.com/dedalus-labs/bsmr/compare/v0.0.6...v0.0.7) (2026-09-21)


### Features

* **rust:** describe cargo entrypoints ([#212](https://github.com/dedalus-labs/bsmr/issues/212)) ([a064213](https://github.com/dedalus-labs/bsmr/commit/a064213865287448d3d9d8573b1b19564a73c783))
* **rust:** execute configured cargo plans ([#214](https://github.com/dedalus-labs/bsmr/issues/214)) ([55b1eac](https://github.com/dedalus-labs/bsmr/commit/55b1eacf9083847fc7c08c2702640be52700ad93))
* **rust:** export native compiler metadata ([#207](https://github.com/dedalus-labs/bsmr/issues/207)) ([043418a](https://github.com/dedalus-labs/bsmr/commit/043418a1b3a9f35167d69a250658fc032b746794))
* **rust:** lower configured cargo units ([#211](https://github.com/dedalus-labs/bsmr/issues/211)) ([5a4bf46](https://github.com/dedalus-labs/bsmr/commit/5a4bf460157fd40396692d6ba88b8e265e75ac3b))
* **rust:** plan configured cargo units ([#204](https://github.com/dedalus-labs/bsmr/issues/204)) ([f0d77c3](https://github.com/dedalus-labs/bsmr/commit/f0d77c32bdce305397cb9db9e40108c74804245a))
* **rust:** preserve literal compiler inputs ([#203](https://github.com/dedalus-labs/bsmr/issues/203)) ([d7f1124](https://github.com/dedalus-labs/bsmr/commit/d7f112478b8046c1e3e2b0b0fc9323c57c201809))
* **rust:** verify acquired cargo sources ([#208](https://github.com/dedalus-labs/bsmr/issues/208)) ([46080cf](https://github.com/dedalus-labs/bsmr/commit/46080cfdf0343c8159fa46bb34329a566978029a))


### Bug Fixes

* **release:** commit every product version file ([#218](https://github.com/dedalus-labs/bsmr/issues/218)) ([7edcd2c](https://github.com/dedalus-labs/bsmr/commit/7edcd2c173a23654d8eb7afb268b136cab1d70dc))
* **rust:** bound cargo compiler flags ([#205](https://github.com/dedalus-labs/bsmr/issues/205)) ([1a9abfc](https://github.com/dedalus-labs/bsmr/commit/1a9abfcb106ef7d5a2bf40ffabf2f96dcc49fcd6))
* **rust:** isolate cargo source ownership ([#206](https://github.com/dedalus-labs/bsmr/issues/206)) ([74ced4e](https://github.com/dedalus-labs/bsmr/commit/74ced4ea12eb2944c92bd7283472089d7fce0740))
* **rust:** materialize cargo library builds ([#217](https://github.com/dedalus-labs/bsmr/issues/217)) ([51e66aa](https://github.com/dedalus-labs/bsmr/commit/51e66aa212e640839c26426a2daaa2f7a5ed0762))
* **rust:** validate declared source directory inputs ([#201](https://github.com/dedalus-labs/bsmr/issues/201)) ([e719f14](https://github.com/dedalus-labs/bsmr/commit/e719f14624566799c8d28d9d19ba459918a47ccd))

## [0.0.6](https://github.com/dedalus-labs/bsmr/compare/v0.0.5...v0.0.6) (2026-09-21)


### Features

* **pnpm:** execute native scripts with checked outputs ([#194](https://github.com/dedalus-labs/bsmr/issues/194)) ([16c9b63](https://github.com/dedalus-labs/bsmr/commit/16c9b63bd39dc2bf69930d53a860f20f7631c8f6))
* **rust:** acquire pinned compiler artifacts ([#179](https://github.com/dedalus-labs/bsmr/issues/179)) ([000ca79](https://github.com/dedalus-labs/bsmr/commit/000ca79ea48c84fbeb5a5f13cc60acf11e2c5211))
* **rust:** infer native builds from cargo manifests ([#181](https://github.com/dedalus-labs/bsmr/issues/181)) ([f291f39](https://github.com/dedalus-labs/bsmr/commit/f291f3992e8e801a512085671591f666a04cdf04))
* **rust:** lower resolved graphs into native rules ([#180](https://github.com/dedalus-labs/bsmr/issues/180)) ([3b3fd1a](https://github.com/dedalus-labs/bsmr/commit/3b3fd1a0b2097295c084ceb9fdfc673c4034d626))


### Bug Fixes

* **cache:** publish finalized artifact paths ([#188](https://github.com/dedalus-labs/bsmr/issues/188)) ([3678c9f](https://github.com/dedalus-labs/bsmr/commit/3678c9fee2d6f61c86463f271f2602eb9e9d28b5))
* **ci:** stop rust aggregation when a run is canceled ([#200](https://github.com/dedalus-labs/bsmr/issues/200)) ([28d00ed](https://github.com/dedalus-labs/bsmr/commit/28d00edd1dcc36febc725c358dd172080c82fca5))
* **pnpm:** execute declared workspace binaries ([#199](https://github.com/dedalus-labs/bsmr/issues/199)) ([1b1630b](https://github.com/dedalus-labs/bsmr/commit/1b1630b240ecf54d6978fc6b57a890b0291c468d))
* **release:** complete published version metadata ([#170](https://github.com/dedalus-labs/bsmr/issues/170)) ([26dbf15](https://github.com/dedalus-labs/bsmr/commit/26dbf15cf458f42048fface2204d46d1a08a2feb))
* **rust:** validate compiler inputs before caching ([#178](https://github.com/dedalus-labs/bsmr/issues/178)) ([c591c57](https://github.com/dedalus-labs/bsmr/commit/c591c57a55fea64bc096b7474086f8fd9b2041c8))


### Performance Improvements

* **pnpm:** publish installed workspaces in place ([#174](https://github.com/dedalus-labs/bsmr/issues/174)) ([fc35d0d](https://github.com/dedalus-labs/bsmr/commit/fc35d0dd21117a1f41eb7ea558e8a87b94c2aa32))
* **rust:** stage only cargo target entrypoints ([#185](https://github.com/dedalus-labs/bsmr/issues/185)) ([1abc00a](https://github.com/dedalus-labs/bsmr/commit/1abc00a5d0404a71ae6625b0f2d81d8533858fd8))

## [0.0.5](https://github.com/dedalus-labs/bsmr/compare/v0.0.4...v0.0.5) (2026-09-15)


### Bug Fixes

* **deps:** update h2 to 0.4.19 ([#168](https://github.com/dedalus-labs/bsmr/issues/168)) ([678df2e](https://github.com/dedalus-labs/bsmr/commit/678df2e1f2271bc833b5fe276410c76aff216fd6))
* **release:** require immutable published versions ([#167](https://github.com/dedalus-labs/bsmr/issues/167)) ([302fdec](https://github.com/dedalus-labs/bsmr/commit/302fdec71866b3ee1e84b0d5b399190e89775737))

## [0.0.4](https://github.com/dedalus-labs/bsmr/compare/v0.0.3...v0.0.4) (2026-09-15)


### Features

* **go:** cache explicit internal links ([#164](https://github.com/dedalus-labs/bsmr/issues/164)) ([139ad4b](https://github.com/dedalus-labs/bsmr/commit/139ad4b74f7e83c64dbec8671d6749c2d4b4a262))
* **go:** cache pinned compiler actions ([#163](https://github.com/dedalus-labs/bsmr/issues/163)) ([533f8ae](https://github.com/dedalus-labs/bsmr/commit/533f8ae042ca582c7f452365724904365a0e71d1))


### Bug Fixes

* **cargo:** publish native builds to the local cache ([#156](https://github.com/dedalus-labs/bsmr/issues/156)) ([f1a4ae3](https://github.com/dedalus-labs/bsmr/commit/f1a4ae36b9b3f07eb3ad1176852fe20025f80b24))
* **go:** retain embedded files in internal tests ([#162](https://github.com/dedalus-labs/bsmr/issues/162)) ([248aea6](https://github.com/dedalus-labs/bsmr/commit/248aea65dd76307141856d3bff44a91987b1c260))
* **release:** advance past the historical mutable release ([#165](https://github.com/dedalus-labs/bsmr/issues/165)) ([363f228](https://github.com/dedalus-labs/bsmr/commit/363f22858b102f6aa4ee690433c920f9b46d059d))


### Performance Improvements

* **cache:** deduplicate concurrent action misses ([#158](https://github.com/dedalus-labs/bsmr/issues/158)) ([9ea30a8](https://github.com/dedalus-labs/bsmr/commit/9ea30a8a103c60426d5c8147c4b956f23a5aa888))
* **cache:** restore outputs with filesystem clones ([#157](https://github.com/dedalus-labs/bsmr/issues/157)) ([ae0ba46](https://github.com/dedalus-labs/bsmr/commit/ae0ba461b489c4b1469c75455097698c6cc0fd50))

## [0.0.3](https://github.com/dedalus-labs/bsmr/compare/v0.0.2...v0.0.3) (2026-08-22)


### Features

* complete Bessemer identity cutover ([#138](https://github.com/dedalus-labs/bsmr/issues/138)) ([b192ce2](https://github.com/dedalus-labs/bsmr/commit/b192ce27ab027a5527f7566d18238f4e1e6226a4))
* **core:** rename output root ([#130](https://github.com/dedalus-labs/bsmr/issues/130)) ([8f6c745](https://github.com/dedalus-labs/bsmr/commit/8f6c745bb2369bd9b7809b86521f62ab7bcb232e))
* **sandbox:** isolate actions with Firecracker ([#65](https://github.com/dedalus-labs/bsmr/issues/65)) ([f0ffa0e](https://github.com/dedalus-labs/bsmr/commit/f0ffa0e273110072e82e4eaea922e0cf6a5dbc4d))


### Bug Fixes

* **release:** compile Firecracker transport on Windows ([#143](https://github.com/dedalus-labs/bsmr/issues/143)) ([8bd3060](https://github.com/dedalus-labs/bsmr/commit/8bd30603d2d88fd27545cdd3ecbd5b74f3d5d537))
* **tools:** follow output root rename ([#131](https://github.com/dedalus-labs/bsmr/issues/131)) ([1e3b3e1](https://github.com/dedalus-labs/bsmr/commit/1e3b3e1f4cc28d8cea8ebb30e2a943137d880c58))


### Performance Improvements

* **ci:** classify exact merge groups ([#79](https://github.com/dedalus-labs/bsmr/issues/79)) ([b9c2acf](https://github.com/dedalus-labs/bsmr/commit/b9c2acfd8c12e1d71659f8ed44ae1524796ef4da))

## [0.0.2](https://github.com/dedalus-labs/bsmr/compare/v0.0.1...v0.0.2) (2026-08-20)


### Features

* **node:** catalog active native runtimes ([#118](https://github.com/dedalus-labs/bsmr/issues/118)) ([0ba5a13](https://github.com/dedalus-labs/bsmr/commit/0ba5a13abf88e419ed12ebca8fd0ff78dca91c30))
* **pnpm:** honor exact workspace node runtime ([#119](https://github.com/dedalus-labs/bsmr/issues/119)) ([13414c6](https://github.com/dedalus-labs/bsmr/commit/13414c6619e183ca316dadcc73fc50629c7b0ecd))


### Bug Fixes

* **release:** harden post-release synchronization ([#123](https://github.com/dedalus-labs/bsmr/issues/123)) ([dca546b](https://github.com/dedalus-labs/bsmr/commit/dca546b6e9564360d5c60a5bf1bceea175cfec4c))
* **typescript:** preserve declared source symlinks ([#120](https://github.com/dedalus-labs/bsmr/issues/120)) ([56ed73f](https://github.com/dedalus-labs/bsmr/commit/56ed73f8309f3835c368e38d2fbe24029c5e5e1e))

## 0.0.1 (2026-08-20)


### Features

* **cli:** add a beginner help surface ([#59](https://github.com/dedalus-labs/bsmr/issues/59)) ([a148518](https://github.com/dedalus-labs/bsmr/commit/a14851842e26591e44ed9392f34d64a311f92484))
* **core:** add canonical version-set identity ([#44](https://github.com/dedalus-labs/bsmr/issues/44)) ([1d702eb](https://github.com/dedalus-labs/bsmr/commit/1d702eb047ea44d9300a6de41ef3bb237e5955e1))
* **events:** expose stable test-attempt observations ([#73](https://github.com/dedalus-labs/bsmr/issues/73)) ([1b655bc](https://github.com/dedalus-labs/bsmr/commit/1b655bc55feb1597b1561d2647444d6af5f8605a))
* **go:** add native hermetic builds ([#63](https://github.com/dedalus-labs/bsmr/issues/63)) ([1cb5638](https://github.com/dedalus-labs/bsmr/commit/1cb5638aab13dafd5d152d2fc583715ce13ad877))
* **node:** land native pnpm and TypeScript stack ([#92](https://github.com/dedalus-labs/bsmr/issues/92)) ([95c02ca](https://github.com/dedalus-labs/bsmr/commit/95c02ca767684d11322dc15c905d2f1db70aa5fc))
* **pnpm:** add frozen install adapter ([#43](https://github.com/dedalus-labs/bsmr/issues/43)) ([105e195](https://github.com/dedalus-labs/bsmr/commit/105e1951feac166a10d2f83d0f1e4a1b68bdfe65))
* **project:** unify native TypeScript and Rust builds ([#57](https://github.com/dedalus-labs/bsmr/issues/57)) ([8dc2791](https://github.com/dedalus-labs/bsmr/commit/8dc2791ee1f8fd8421b83f69bdf935414741c1fd))


### Bug Fixes

* **ci:** avoid blocked pnpm action ([#35](https://github.com/dedalus-labs/bsmr/issues/35)) ([84b17e3](https://github.com/dedalus-labs/bsmr/commit/84b17e3f022c75b2898eb82a00c2e5636f427b8a))
* **ci:** skip unaffected Rust lanes ([#27](https://github.com/dedalus-labs/bsmr/issues/27)) ([8636444](https://github.com/dedalus-labs/bsmr/commit/8636444796c884cb4bc4f4c9795838bd21ea1c0d))
* **core:** close incremental correctness races ([#49](https://github.com/dedalus-labs/bsmr/issues/49)) ([a6c3822](https://github.com/dedalus-labs/bsmr/commit/a6c3822dd0a9765ceef2ea78b44c68f39668b540))
* **deps:** make Rust updates compatibility-safe ([#106](https://github.com/dedalus-labs/bsmr/issues/106)) ([8b26a95](https://github.com/dedalus-labs/bsmr/commit/8b26a959961b5cb3d2dc12829f00f7d0da2a38d9))
* **deps:** patch lru use-after-free ([#64](https://github.com/dedalus-labs/bsmr/issues/64)) ([29721b7](https://github.com/dedalus-labs/bsmr/commit/29721b72f371460e81f90496353141b678140fde))
* **deps:** patch lru use-after-free ([#74](https://github.com/dedalus-labs/bsmr/issues/74)) ([e5b84da](https://github.com/dedalus-labs/bsmr/commit/e5b84da58091bece03ad0f2611d200205a6a5328))
* **governance:** own maintained Bessemer modules ([#11](https://github.com/dedalus-labs/bsmr/issues/11)) ([e7de592](https://github.com/dedalus-labs/bsmr/commit/e7de59216db44a90099f448b6a45f1f7baff4fa6))
* **governance:** scope Bessemer code ownership ([#10](https://github.com/dedalus-labs/bsmr/issues/10)) ([98e097e](https://github.com/dedalus-labs/bsmr/commit/98e097e28a8ca37b253d05b0e3c1cb99b2b65db6))
* **materializer:** restore missing CAS outputs ([#53](https://github.com/dedalus-labs/bsmr/issues/53)) ([9e62b5e](https://github.com/dedalus-labs/bsmr/commit/9e62b5ebaa8a6262b31e8ea6c1b8ee4f8c20c0bc))
* **native:** isolate polyglot workspace analysis ([#107](https://github.com/dedalus-labs/bsmr/issues/107)) ([adafc91](https://github.com/dedalus-labs/bsmr/commit/adafc91cb2457be15120d70c6ae4fd5651084ee8))
* **release:** finalize 0.0.1 bootstrap ([#115](https://github.com/dedalus-labs/bsmr/issues/115)) ([f9c10d5](https://github.com/dedalus-labs/bsmr/commit/f9c10d576d6de440c5c19edda7a52a870e73f154))
* **release:** pass workspace as a string ([#116](https://github.com/dedalus-labs/bsmr/issues/116)) ([18791aa](https://github.com/dedalus-labs/bsmr/commit/18791aa340db015cdb7cd6f0b3f0a1ab3a57c82a))
* **release:** repair release PR synchronization ([#114](https://github.com/dedalus-labs/bsmr/issues/114)) ([749c673](https://github.com/dedalus-labs/bsmr/commit/749c6737d402f215354bd3ce7de6c3e2b1e11fca))
* **release:** stop bundled CLI execution ([#117](https://github.com/dedalus-labs/bsmr/issues/117)) ([3793f99](https://github.com/dedalus-labs/bsmr/commit/3793f99f60915834a94c8f433b4f821d2f1c19a9))
* **release:** use repository token for cargo-dist ([#112](https://github.com/dedalus-labs/bsmr/issues/112)) ([79ceb20](https://github.com/dedalus-labs/bsmr/commit/79ceb20251f3c00238fe22037f6f09a3e2d53124))
* **typescript:** preserve package-local config imports ([#108](https://github.com/dedalus-labs/bsmr/issues/108)) ([be58413](https://github.com/dedalus-labs/bsmr/commit/be5841364bd2f426d66abdfc13296a5d04de75d3))


### Performance Improvements

* **benchmarks:** generate orchestration fixtures ([#50](https://github.com/dedalus-labs/bsmr/issues/50)) ([9b02a03](https://github.com/dedalus-labs/bsmr/commit/9b02a037049909334e40648af0682628b35e3b19))
* **benchmarks:** measure warm output restoration ([#54](https://github.com/dedalus-labs/bsmr/issues/54)) ([1945f32](https://github.com/dedalus-labs/bsmr/commit/1945f32eace7e6512a7897c87b2db1372c8d7351))
* **benchmarks:** run correctness-gated comparisons ([#51](https://github.com/dedalus-labs/bsmr/issues/51)) ([39edf6d](https://github.com/dedalus-labs/bsmr/commit/39edf6de8e39eca273a76f5dd9a05c88c01f6e66))
* **ci:** parallelize Rust checks ([#22](https://github.com/dedalus-labs/bsmr/issues/22)) ([388201c](https://github.com/dedalus-labs/bsmr/commit/388201cf91e445ee8b8ddf69b8de8889edf4e2b8))
