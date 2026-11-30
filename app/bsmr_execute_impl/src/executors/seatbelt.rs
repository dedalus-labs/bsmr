//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Stages declared actions for execution inside a verified macOS Seatbelt sandbox.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use bsmr_common::execution::SEATBELT_PROFILE;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_directory::directory::directory::Directory;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::execute::prepared::PreparedAction;
use bsmr_execute::execute::request::CommandExecutionRequest;
use bsmr_sandbox::GuestOutput;
use parking_lot::Mutex;
use remote_execution as RE;

use super::firecracker;
use super::namespace::inputs;

/// Keeps one verified macOS Seatbelt probe warm across commands in the daemon.
#[derive(Default)]
pub struct SeatbeltCache {
    current: Mutex<Option<Arc<SeatbeltRuntime>>>,
}

struct SeatbeltRuntime {
    digest: String,
    /// `PATH` inside the sandbox: the resolved developer tool directories, then `/usr/bin:/bin`.
    path: OsString,
    developer_dir: PathBuf,
    xcode_root: PathBuf,
    sdk_root: PathBuf,
}

/// Owns the verified Seatbelt runtime and per-command verified input cache.
pub struct SeatbeltExecutor {
    runtime: Arc<SeatbeltRuntime>,
    inputs: Mutex<Option<Arc<inputs::Cache>>>,
}

/// Holds private staged inputs, Seatbelt profile, and outputs until validated import finishes.
pub(crate) struct SeatbeltAction {
    _directory: tempfile::TempDir,
    workspace: PathBuf,
    outputs: Vec<GuestOutput>,
    pub(crate) arguments: Vec<OsString>,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum SeatbeltError {
    #[cfg(not(target_os = "macos"))]
    #[error("macOS Seatbelt isolation is only available on macOS (host is {0}/{1})")]
    UnsupportedHost(&'static str, &'static str),
    #[cfg(target_os = "macos")]
    #[error("macOS Seatbelt isolation requires root-owned /usr/bin/sandbox-exec: {0}")]
    Unavailable(String),
    #[cfg(target_os = "macos")]
    #[error(
        "macOS isolated builds require Xcode Command Line Tools (`xcode-select --install`): {0}"
    )]
    Toolchain(String),
}

impl SeatbeltCache {
    pub fn load(&self) -> bsmr_error::Result<Arc<SeatbeltExecutor>> {
        let mut slot = self.current.lock();
        let runtime = match slot.as_ref() {
            Some(c) => Arc::clone(c),
            None => Arc::clone(slot.insert(Arc::new(probe_seatbelt()?))),
        };
        Ok(Arc::new(SeatbeltExecutor {
            runtime,
            inputs: Mutex::new(None),
        }))
    }
}

#[cfg(target_os = "macos")]
fn probe_seatbelt() -> bsmr_error::Result<SeatbeltRuntime> {
    use std::ffi::OsStr;
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;

    use bsmr_common::cas_digest::CasDigestData;
    use bsmr_common::cas_digest::DigestAlgorithm;

    let launcher = Path::new("/usr/bin/sandbox-exec");
    let unavail = |e: String| bsmr_error::Error::from(SeatbeltError::Unavailable(e));
    let meta = fs::symlink_metadata(launcher).map_err(|e| unavail(e.to_string()))?;
    if !meta.file_type().is_file() || meta.uid() != 0 {
        return Err(unavail("unexpected file type or owner".into()));
    }
    let dev = fs::canonicalize(run_stdout("xcode-select", &["-p"])?.trim())
        .map_err(|e| SeatbeltError::Toolchain(e.to_string()))?;
    let xcode_root = dev
        .parent()
        .filter(|p| p.ends_with("Contents") && dev.ends_with("Developer"))
        .and_then(Path::parent)
        .map_or_else(|| dev.clone(), Path::to_path_buf);
    let sdk =
        fs::canonicalize(run_stdout("xcrun", &["--sdk", "macosx", "--show-sdk-path"])?.trim())
            .map_err(|e| SeatbeltError::Toolchain(e.to_string()))?;

    // The `/usr/bin` developer tools are shims that run `xcrun`, which writes a cache in the
    // per-user temp directory and may start Xcode's plug-in scan, both outside the sandbox.
    // Resolving the real tools here, unsandboxed, keeps every shim off the sandboxed `PATH`.
    let mut tools = Vec::new();
    for tool in ["clang", "python3"] {
        let found = fs::canonicalize(run_stdout("xcrun", &["--find", tool])?.trim())
            .map_err(|e| SeatbeltError::Toolchain(e.to_string()))?;
        tools.push(found);
    }
    let mut tool_dirs: Vec<&Path> = tools.iter().filter_map(|t| t.parent()).collect();
    tool_dirs.dedup();
    let mut path = OsString::new();
    for dir in &tool_dirs {
        path.push(dir);
        path.push(":");
    }
    path.push("/usr/bin:/bin");

    let probe_dir = tempfile::Builder::new().prefix("bsmr-sb-").tempdir()?;
    let probe_write = probe_dir.path().join("escape");
    let prof = "(version 1)(deny default)(allow process* sysctl-read file-read-metadata file-map-executable)(allow file-read* (literal \"/\") (subpath \"/System\") (subpath \"/usr\") (subpath \"/bin\") (subpath \"/private/var/db\") (subpath \"/private/preboot\"))";
    let check = |args: &[&OsStr]| {
        Command::new(launcher)
            .args(["-p", prof])
            .args(args)
            .output()
            .map_err(|e| unavail(e.to_string()))
    };
    let ok = check(&["/bin/echo".as_ref(), "ok".as_ref()])?;
    if !ok.status.success() || ok.stdout != b"ok\n" {
        return Err(unavail("allow self-check failed".into()));
    }
    let denied_read = !check(&["/bin/cat".as_ref(), "/etc/hosts".as_ref()])?
        .status
        .success();
    let denied_write = !check(&["/usr/bin/touch".as_ref(), probe_write.as_os_str()])?
        .status
        .success()
        && !probe_write.exists();
    if !denied_read || !denied_write {
        return Err(unavail(
            "kernel Seatbelt failed to deny undeclared read or write".into(),
        ));
    }

    let mut hasher = CasDigestData::digester_for_algorithm(DigestAlgorithm::Sha256);
    hasher.update(b"bsmr-seatbelt-v1\0");
    hasher.update(std::env::consts::ARCH.as_bytes());
    hasher.update(&fs::read(launcher)?);
    hasher.update(run_stdout("/usr/bin/sw_vers", &["-buildVersion"])?.as_bytes());
    for tool in &tools {
        let tool = tool.to_string_lossy();
        hasher.update(tool.as_bytes());
        hasher.update(run_stdout(&tool, &["--version"])?.as_bytes());
    }
    if let Ok(s) =
        fs::read(sdk.join("SDKSettings.json")).or_else(|_| fs::read(sdk.join("SDKSettings.plist")))
    {
        hasher.update(&s);
    }
    Ok(SeatbeltRuntime {
        digest: hasher.finalize().raw_digest().to_string(),
        path,
        developer_dir: dev,
        xcode_root,
        sdk_root: sdk,
    })
}

#[cfg(not(target_os = "macos"))]
fn probe_seatbelt() -> bsmr_error::Result<SeatbeltRuntime> {
    Err(SeatbeltError::UnsupportedHost(std::env::consts::OS, std::env::consts::ARCH).into())
}

#[cfg(target_os = "macos")]
fn run_stdout(program: &str, args: &[&str]) -> bsmr_error::Result<String> {
    let out = std::process::Command::new(program)
        .args(args)
        .output()
        .map_err(|e| SeatbeltError::Toolchain(format!("{program}: {e}")))?;
    if !out.status.success() {
        return Err(SeatbeltError::Toolchain(format!(
            "{program}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
        .into());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

impl SeatbeltExecutor {
    pub fn platform(&self) -> RE::Platform {
        let prop = |n: &str, v: &str| RE::Property {
            name: n.into(),
            value: v.into(),
        };
        RE::Platform {
            properties: vec![
                prop("bsmr.sandbox.backend", "seatbelt"),
                prop("bsmr.sandbox.profile", SEATBELT_PROFILE),
                prop("bsmr.sandbox.runtime", &self.runtime.digest),
            ],
        }
    }

    pub(crate) fn launcher(&self) -> PathBuf {
        PathBuf::from("/usr/bin/sandbox-exec")
    }

    pub(crate) fn prepare(
        &self,
        prepared: &PreparedAction,
        request: &CommandExecutionRequest,
        artifact_fs: &ArtifactFs,
        digest_config: DigestConfig,
    ) -> bsmr_error::Result<SeatbeltAction> {
        firecracker::validate_action_policy(prepared, request)?;
        let project = artifact_fs.fs();
        let action = firecracker::sandbox_action(
            &firecracker::decode_re_command(prepared, digest_config)?,
            request,
        )?;
        let staging = project.resolve(artifact_fs.output_path_resolver().root());
        fs::create_dir_all(&staging)?;
        let directory = tempfile::Builder::new()
            .prefix(".bsmr-sb-")
            .tempdir_in(&staging)?;
        let (workspace, tmp) = (
            directory.path().join("workspace"),
            directory.path().join("tmp"),
        );
        fs::create_dir(&tmp)?;

        let mut parents = Vec::<PathBuf>::new();
        let scratch = action.environment.get("BSMR_SCRATCH_PATH").map(Path::new);
        if let Some(s) = scratch {
            firecracker::validate_guest_path(s)?;
        }
        for p in action
            .outputs
            .iter()
            .map(|o| o.path.parent().expect("output parent"))
            .chain(scratch)
        {
            if !parents.iter().any(|r| p.starts_with(r)) {
                parents.retain(|r| !r.starts_with(p));
                parents.push(p.to_owned());
            }
        }
        let mut readonly = Vec::new();
        inputs::collect_readonly_roots(
            request.paths().input_directory().as_ref(),
            Path::new(""),
            &parents,
            &action.outputs,
            &mut readonly,
        )?;
        let cache = {
            let mut slot = self.inputs.lock();
            match slot.as_ref() {
                Some(c) => Arc::clone(c),
                None => Arc::clone(slot.insert(Arc::new(inputs::Cache::new(&staging)?))),
            }
        };
        cache.stage(
            project,
            &workspace,
            request.paths().input_directory(),
            digest_config,
        )?;
        for p in &parents {
            fs::create_dir_all(workspace.join(p))?;
        }
        let (real_ws, real_tmp) = (fs::canonicalize(&workspace)?, fs::canonicalize(&tmp)?);
        let cwd = real_ws.join(&action.working_directory);
        fs::create_dir_all(&cwd)?;

        let profile_path = directory.path().join("policy.sb");
        fs::write(
            &profile_path,
            self.render_profile(&real_ws, &real_tmp, &parents, &readonly),
        )?;
        let mut arguments: Vec<OsString> = vec![
            "-f".into(),
            profile_path.into(),
            "--".into(),
            "/usr/bin/env".into(),
            "-i".into(),
            "-C".into(),
            cwd.clone().into(),
        ];
        let env = |k: &str, v: &Path| {
            let mut s = OsString::from(format!("{k}="));
            s.push(v);
            s
        };
        arguments.extend([
            {
                let mut path = OsString::from("PATH=");
                path.push(&self.runtime.path);
                path
            },
            env("HOME", &real_tmp),
            env("TMPDIR", &real_tmp),
            env("BSMR_SCRATCH_PATH", &real_tmp),
            env("SDKROOT", &self.runtime.sdk_root),
            env("DEVELOPER_DIR", &self.runtime.developer_dir),
            env("PWD", &cwd),
        ]);
        arguments.extend(
            action
                .environment
                .into_iter()
                .map(|(k, v)| format!("{k}={v}").into()),
        );
        arguments.extend(action.arguments.into_iter().map(OsString::from));
        Ok(SeatbeltAction {
            _directory: directory,
            workspace: real_ws,
            outputs: action.outputs,
            arguments,
        })
    }

    fn render_profile(
        &self,
        ws: &Path,
        tmp: &Path,
        writable: &[PathBuf],
        readonly: &[(PathBuf, bool)],
    ) -> String {
        let sub = |p: &Path| {
            format!(
                "  (subpath \"{}\")\n",
                p.to_string_lossy()
                    .replace('\\', "\\\\")
                    .replace('"', "\\\"")
            )
        };
        let mut sb = String::from(
            "(version 1)\n(deny default)\n(allow process* sysctl-read mach-lookup ipc-posix-shm* file-read-metadata file-map-executable pseudo-tty)\n\
             (allow file-read* (literal \"/\") (literal \"/Library/Preferences/com.apple.dt.Xcode.plist\") \
             (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/random\") (literal \"/dev/urandom\") \
             (subpath \"/dev/fd\") (subpath \"/System\") (subpath \"/usr\") (subpath \"/bin\") (subpath \"/sbin\") \
             (subpath \"/Library/Developer/CommandLineTools\") (subpath \"/private/var/db\") (subpath \"/private/preboot\")\n",
        );
        for root in [ws, tmp, &self.runtime.xcode_root, &self.runtime.sdk_root] {
            sb.push_str(&sub(root));
        }
        sb.push_str(")\n(allow file-write* (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/dtracehelper\")\n");
        sb.push_str(&sub(tmp));
        for p in writable {
            sb.push_str(&sub(&ws.join(p)));
        }
        sb.push_str(")\n");
        if !readonly.is_empty() {
            sb.push_str("(deny file-write*\n");
            for (r, _) in readonly {
                sb.push_str(&sub(&ws.join(r)));
            }
            sb.push_str(")\n");
        }
        sb
    }
}

impl SeatbeltAction {
    pub(crate) fn import_outputs(&self, project: &ProjectRoot) -> bsmr_error::Result<()> {
        firecracker::validate_local_outputs(&self.workspace, &self.outputs)?;
        firecracker::import_outputs(&self.workspace, project, &self.outputs)
    }
}
