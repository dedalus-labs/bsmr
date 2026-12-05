# ===----------------------------------------------------------------------===
# Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
# SPDX-License-Identifier: Apache-2.0
# ===----------------------------------------------------------------------===

# Runs `go tool vet` as a cacheable per-package action over declared Go inputs.

load("@prelude//utils:bsmrconfig.bzl", "read_bool")
load(":packages.bzl", "GoPkg")
load(":toolchain.bzl", "GoToolchainInfo", "get_toolchain_env_vars")

_VET = read_bool("go", "vet", default = False, root_cell = True)

def vet_enabled() -> bool:
    """Reports whether root configuration requests `go vet` as default package output."""
    return _VET

def vet_package(
    actions: AnalysisActions,
    go_toolchain: GoToolchainInfo,
    pkg_import_path: str,
    package_root: str,
    go_files: list[Artifact],
    s_files: list[Artifact],
    deps: dict[str, GoPkg],
    imports: set[str],
    import_map: dict[str, str] | None,
    standard: bool,
    vetx_only: bool,
) -> Artifact:
    """Declares a `go tool vet` action producing package facts or checking diagnostics."""
    mode = "facts" if vetx_only else "check"
    out_vetx = actions.declare_output("go_vet_{}.vetx".format(mode), has_content_based_path = True)
    if len(go_files) == 0:
        actions.write(out_vetx.as_output(), "")
        return out_vetx

    required_pkgs = set(imports) - set(["unsafe", "builtin", "C"])
    cfg_import_map = {}
    package_file = {}
    package_vetx = {}
    standard_map = {}
    for imp in required_pkgs:
        dep = deps.get(imp)
        if dep == None:
            fail("cannot find package '{}' while running go vet on '{}'".format(imp, pkg_import_path))
        cfg_import_map[imp] = imp
        package_file[imp] = dep.export_file
        package_vetx[imp] = dep.vetx_file
        if dep.standard:
            standard_map[imp] = True
    if "unsafe" in imports:
        cfg_import_map["unsafe"] = "unsafe"
        standard_map["unsafe"] = True
    if import_map:
        cfg_import_map.update(import_map)

    go_version = ""
    if go_toolchain.version != None:
        go_version = "go1.{}.{}".format(go_toolchain.version.minor, go_toolchain.version.patch)

    vetcfg = {
        "Compiler": "gc",
        "Dir": package_root if package_root else ".",
        "GoFiles": go_files,
        "GoVersion": go_version,
        "ID": pkg_import_path,
        "IgnoredFiles": [],
        "ImportMap": cfg_import_map,
        "ImportPath": pkg_import_path,
        "NonGoFiles": s_files,
        "PackageFile": package_file,
        "PackageVetx": package_vetx,
        "Standard": standard_map,
        "SucceedOnTypecheckFailure": False,
        "VetxOnly": vetx_only,
        "VetxOutput": out_vetx.as_output(),
    }
    vetcfg_args = actions.write_json(
        "go_vet_{}.cfg".format(mode),
        vetcfg,
        with_inputs = True,
        has_content_based_path = True,
    )
    vet_cmd = [
        go_toolchain.go_wrapper,
        ["--go", go_toolchain.vet],
        "--",
        ["-unsafeptr=false"] if standard else [],
        cmd_args(vetcfg_args, hidden = [out_vetx.as_output()]),
    ]
    actions.run(
        vet_cmd,
        env = get_toolchain_env_vars(go_toolchain),
        category = "go_vet",
        identifier = "{} [{}]".format(pkg_import_path, mode),
        allow_local_cache_upload = go_toolchain.allow_local_cache_upload,
    )
    return out_vetx
