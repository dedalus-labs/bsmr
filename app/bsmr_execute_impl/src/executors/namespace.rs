//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Stages declared actions for execution in a verified Linux namespace runtime.

pub(crate) mod inputs;
pub(crate) mod runtime;

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use bsmr_common::execution::NAMESPACE_PROFILE;
use bsmr_core::fs::artifact_path_resolver::ArtifactFs;
use bsmr_core::fs::project::ProjectRoot;
use bsmr_directory::directory::directory::Directory;
use bsmr_execute::digest_config::DigestConfig;
use bsmr_execute::execute::prepared::PreparedAction;
use bsmr_execute::execute::request::CommandExecutionRequest;
use bsmr_sandbox::GuestOutput;
use parking_lot::Mutex;
use remote_execution as RE;

use self::runtime::Runtime;
use super::firecracker;

/// Keeps one verified runtime warm while active commands retain their own owners.
#[derive(Default)]
pub struct NamespaceCache {
    /// The most recently requested pinned snapshot. File verification never holds this lock.
    current: Mutex<Option<Arc<Runtime>>>,
    /// Verified host Bubblewrap runtime for built-in Linux declared-input isolation.
    host: Mutex<Option<Arc<HostRuntime>>>,
}

#[derive(Debug)]
struct HostRuntime {
    launcher: PathBuf,
    digest: String,
    mounts: Vec<OsString>,
}

#[derive(Clone)]
enum NamespaceRuntime {
    Pinned(Arc<Runtime>),
    Host(Arc<HostRuntime>),
}

/// Owns the verified runtime shared by one command's isolated local actions.
pub struct NamespaceExecutor {
    /// Remains alive through execution, descendant cleanup, and output import.
    runtime: NamespaceRuntime,
    /// A command shares verified input bytes. Every action receives read-only links.
    inputs: Mutex<Option<Arc<inputs::Cache>>>,
}

/// Holds private action trees until execution, descendant cleanup and output import finish.
pub(crate) struct NamespaceAction {
    directory: tempfile::TempDir,
    outputs: Vec<GuestOutput>,
    pub(crate) arguments: Vec<OsString>,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Input)]
enum NamespaceError {
    #[error("namespace execution requires a supported Linux launcher, host is {0}/{1}")]
    UnsupportedHost(&'static str, &'static str),
    #[cfg(target_os = "linux")]
    #[error(
        "Linux isolated builds require Bubblewrap (`bwrap`) with unprivileged user namespaces enabled; install `bubblewrap` and verify `bwrap --unshare-user --ro-bind / / true` succeeds ({0})"
    )]
    HostUnavailable(String),
}

impl NamespaceCache {
    /// Release the retained snapshot without revoking references held by active commands.
    pub fn clear(&self) {
        let retired = self.current.lock().take();
        drop(retired);
        let retired_host = self.host.lock().take();
        drop(retired_host);
    }

    /// Verify current source bytes before reusing or replacing the retained snapshot.
    ///
    /// A failed load leaves the prior snapshot untouched. Concurrent loads can each
    /// prepare a private copy, and running commands keep their snapshots after replacement.
    pub fn load(&self, manifest: &Path) -> bsmr_error::Result<NamespaceExecutor> {
        // Ubuntu bubblewrap 0.9.0-1ubuntu0.3, independently pinned before reading project data.
        let launcher = match (std::env::consts::OS, std::env::consts::ARCH) {
            ("linux", "aarch64") => {
                "cd6b143283b464baf078ab09ca19dadc5bcc2423b833c4f9dd7e83f9ba1b640b"
            }
            ("linux", "x86_64") => {
                "e318903862396f96de3df57264e0158682b952fd3fb53ac23d876413e7b30f71"
            }
            (os, arch) => return Err(NamespaceError::UnsupportedHost(os, arch).into()),
        };
        let previous = self.current.lock().clone();
        let runtime = Runtime::load(manifest, launcher, previous.as_ref())?;
        let retired = self.current.lock().replace(Arc::clone(&runtime));
        drop(retired);
        Ok(NamespaceExecutor {
            runtime: NamespaceRuntime::Pinned(runtime),
            inputs: Mutex::new(None),
        })
    }

    /// Verify the system Bubblewrap binary and unprivileged namespaces once per daemon.
    pub fn load_host(&self) -> bsmr_error::Result<Arc<NamespaceExecutor>> {
        let mut slot = self.host.lock();
        let runtime = match slot.as_ref() {
            Some(c) => Arc::clone(c),
            None => Arc::clone(slot.insert(Arc::new(probe_host_bwrap()?))),
        };
        Ok(Arc::new(NamespaceExecutor {
            runtime: NamespaceRuntime::Host(runtime),
            inputs: Mutex::new(None),
        }))
    }
}

#[cfg(target_os = "linux")]
fn probe_host_bwrap() -> bsmr_error::Result<HostRuntime> {
    use std::process::Command;

    use bsmr_common::cas_digest::CasDigestData;
    use bsmr_common::cas_digest::DigestAlgorithm;

    let launcher = ["/usr/bin/bwrap", "/bin/bwrap"]
        .into_iter()
        .map(PathBuf::from)
        .find(|p| p.is_file())
        .ok_or_else(|| {
            NamespaceError::HostUnavailable("`bwrap` not found in /usr/bin or /bin".into())
        })?;

    let mut mounts = vec![OsString::from("--ro-bind"), "/usr".into(), "/usr".into()];
    for entry in ["/bin", "/sbin", "/lib", "/lib64"] {
        match fs::symlink_metadata(entry) {
            Ok(m) if m.file_type().is_symlink() => {
                mounts.extend([
                    "--symlink".into(),
                    fs::read_link(entry)?.into(),
                    entry.into(),
                ]);
            }
            Ok(m) if m.is_dir() => mounts.extend(["--ro-bind", entry, entry].map(OsString::from)),
            _ => {}
        }
    }
    for etc in [
        "/etc/alternatives",
        "/etc/ld.so.cache",
        "/etc/ld.so.conf",
        "/etc/ld.so.conf.d",
    ] {
        if Path::new(etc).exists() {
            mounts.extend(["--ro-bind", etc, etc].map(OsString::from));
        }
    }

    let mut hasher = CasDigestData::digester_for_algorithm(DigestAlgorithm::Sha256);
    hasher.update(b"bsmr-host-bwrap-v1\0");
    hasher.update(std::env::consts::ARCH.as_bytes());
    hasher.update(&fs::read(&launcher)?);
    if let Ok(os_release) = fs::read("/etc/os-release") {
        hasher.update(&os_release);
    }
    for program in ["/usr/bin/cc", "/usr/bin/python3"] {
        if let Ok(out) = Command::new(program).arg("--version").output()
            && out.status.success()
        {
            hasher.update(program.as_bytes());
            hasher.update(&out.stdout);
        }
    }

    // Bind verified alternative linkers on PATH read-only under /bsmr-host-tools without exposing HOME.
    let mut host_tools = false;
    if let Some(path_env) = std::env::var_os("PATH") {
        let dirs: Vec<PathBuf> = std::env::split_paths(&path_env).collect();
        for tool in ["ld.wild", "wild", "ld.mold", "mold", "ld.lld"] {
            if let Some(found) = dirs.iter().map(|d| d.join(tool)).find(|p| p.is_file()) {
                let canonical = fs::canonicalize(&found)?;
                if !canonical.starts_with("/usr/") && !canonical.starts_with("/bin/") {
                    if !host_tools {
                        mounts.extend(["--dir", "/bsmr-host-tools"].map(OsString::from));
                        host_tools = true;
                    }
                    mounts.extend([
                        "--ro-bind".into(),
                        canonical.clone().into(),
                        format!("/bsmr-host-tools/{tool}").into(),
                    ]);
                    hasher.update(tool.as_bytes());
                    hasher.update(&fs::read(&canonical)?);
                }
            }
        }
    }
    let digest = hasher.finalize().raw_digest().to_string();

    let mut base = [
        "--unshare-user",
        "--unshare-net",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--hostname",
        "bsmr-action",
        "--disable-userns",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--uid",
        "0",
        "--gid",
        "0",
        "--clearenv",
    ]
    .map(OsString::from)
    .to_vec();
    base.extend(mounts.iter().cloned());
    base.extend(["--tmpfs", "/tmp", "--dev", "/dev", "--proc", "/proc", "--"].map(OsString::from));
    let out = Command::new(&launcher)
        .args(&base)
        .arg("/usr/bin/true")
        .output()
        .map_err(|e| NamespaceError::HostUnavailable(e.to_string()))?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(NamespaceError::HostUnavailable(msg).into());
    }
    Ok(HostRuntime {
        launcher,
        digest,
        mounts,
    })
}

#[cfg(not(target_os = "linux"))]
fn probe_host_bwrap() -> bsmr_error::Result<HostRuntime> {
    Err(NamespaceError::UnsupportedHost(std::env::consts::OS, std::env::consts::ARCH).into())
}

impl NamespaceRuntime {
    fn launcher(&self) -> PathBuf {
        match self {
            Self::Pinned(r) => r.launcher(),
            Self::Host(r) => r.launcher.clone(),
        }
    }

    fn digest(&self) -> &str {
        match self {
            Self::Pinned(r) => r.digest(),
            Self::Host(r) => &r.digest,
        }
    }

    fn push_root_mounts(&self, arguments: &mut Vec<OsString>) {
        match self {
            Self::Pinned(r) => arguments.extend(["--ro-bind".into(), r.root().into(), "/".into()]),
            Self::Host(r) => arguments.extend(r.mounts.iter().cloned()),
        }
    }
}

impl NamespaceExecutor {
    /// Bind runtime bytes and the execution policy into the action identity before cache lookup.
    pub fn platform(&self) -> RE::Platform {
        RE::Platform {
            properties: [
                ("bsmr.sandbox.backend", "namespace"),
                ("bsmr.sandbox.environment", self.runtime.digest()),
                ("bsmr.sandbox.profile", NAMESPACE_PROFILE),
            ]
            .into_iter()
            .map(|(name, value)| RE::Property {
                name: name.into(),
                value: value.into(),
            })
            .collect(),
        }
    }

    /// Return the launcher copied and verified before any project command is prepared.
    pub(crate) fn launcher(&self) -> PathBuf {
        self.runtime.launcher()
    }

    /// Snapshot analyzed inputs and construct mounts without exposing the host project tree.
    pub(crate) fn prepare(
        &self,
        prepared: &PreparedAction,
        request: &CommandExecutionRequest,
        artifact_fs: &ArtifactFs,
        digest_config: DigestConfig,
    ) -> bsmr_error::Result<NamespaceAction> {
        firecracker::validate_action_policy(prepared, request)?;
        let project = artifact_fs.fs();
        let command = firecracker::decode_re_command(prepared, digest_config)?;
        let action = firecracker::sandbox_action(&command, request)?;
        let staging = artifact_fs
            .fs()
            .resolve(artifact_fs.output_path_resolver().root());
        fs::create_dir_all(&staging)?;
        let directory = tempfile::Builder::new()
            .prefix(".bsmr-namespace-")
            .tempdir_in(&staging)?;
        let inputs = directory.path().join("inputs");
        let outputs = directory.path().join("outputs");
        fs::create_dir(&outputs)?;
        let cache = {
            let mut cache = self.inputs.lock();
            if cache.is_none() {
                *cache = Some(Arc::new(inputs::Cache::new(&staging)?));
            }
            Arc::clone(cache.as_ref().expect("input cache initialized"))
        };
        cache.stage(
            project,
            &inputs,
            request.paths().input_directory(),
            digest_config,
        )?;

        let mut parents = Vec::<PathBuf>::new();
        let scratch = action.environment.get("BSMR_SCRATCH_PATH").map(Path::new);
        if let Some(scratch) = scratch {
            firecracker::validate_guest_path(scratch)?;
        }
        for parent in action
            .outputs
            .iter()
            .map(|output| output.path.parent().expect("validated output has a parent"))
            .chain(scratch)
        {
            if !parents.iter().any(|root| parent.starts_with(root)) {
                parents.retain(|root| !root.starts_with(parent));
                parents.push(parent.to_owned());
            }
        }
        let mut readonly_roots = Vec::new();
        inputs::collect_readonly_roots(
            request.paths().input_directory().as_ref(),
            Path::new(""),
            &parents,
            &action.outputs,
            &mut readonly_roots,
        )?;
        for (input, is_dir) in &readonly_roots {
            let destination = outputs.join(input);
            fs::create_dir_all(destination.parent().expect("input has a parent"))?;
            if *is_dir {
                fs::create_dir(&destination)?;
            } else {
                fs::File::create(destination)?;
            }
        }

        let mut arguments = [
            "--unshare-user",
            "--unshare-net",
            "--unshare-pid",
            "--unshare-ipc",
            "--unshare-uts",
            "--hostname",
            "bsmr-action",
            "--disable-userns",
            "--die-with-parent",
            "--new-session",
            "--cap-drop",
            "ALL",
            "--uid",
            "0",
            "--gid",
            "0",
            "--clearenv",
        ]
        .map(OsString::from)
        .to_vec();
        self.runtime.push_root_mounts(&mut arguments);
        arguments.extend([
            "--ro-bind".into(),
            inputs.clone().into(),
            "/workspace".into(),
        ]);
        for parent in parents {
            fs::create_dir_all(inputs.join(&parent))?;
            fs::create_dir_all(outputs.join(&parent))?;
            arguments.extend([
                "--bind".into(),
                outputs.join(&parent).into(),
                Path::new("/workspace").join(parent).into(),
            ]);
        }
        for (input, _) in readonly_roots {
            arguments.extend([
                "--ro-bind".into(),
                inputs.join(&input).into(),
                Path::new("/workspace").join(input).into(),
            ]);
        }
        // The linker resolves its executable through procfs in this private PID namespace.
        arguments
            .extend(["--tmpfs", "/tmp", "--dev", "/dev", "--proc", "/proc"].map(OsString::from));
        // A process may configure its own OOM score. Kernel control trees stay immutable.
        for control in [
            "/proc/sys",
            "/proc/sysrq-trigger",
            "/proc/irq",
            "/proc/bus",
            "/proc/fs",
        ] {
            arguments.extend(["--ro-bind", control, control].map(OsString::from));
        }
        let default_path = match &self.runtime {
            NamespaceRuntime::Pinned(_) => "/usr/bin:/bin",
            NamespaceRuntime::Host(_) => "/bsmr-host-tools:/usr/local/bin:/usr/bin:/bin",
        };
        for (name, value) in [
            ("PATH", default_path),
            ("HOME", "/tmp"),
            ("TMPDIR", "/tmp"),
            ("BSMR_SCRATCH_PATH", "/tmp"),
        ] {
            arguments.extend(["--setenv".into(), name.into(), value.into()]);
        }
        for (name, value) in action.environment {
            arguments.extend(["--setenv".into(), name.into(), value.into()]);
        }
        let mut cwd = PathBuf::from("/workspace");
        cwd.extend(action.working_directory.components());
        arguments.extend([
            "--setenv".into(),
            "PWD".into(),
            cwd.clone().into(),
            "--chdir".into(),
            cwd.into(),
            "--".into(),
        ]);
        arguments.extend(action.arguments.into_iter().map(OsString::from));
        Ok(NamespaceAction {
            directory,
            outputs: action.outputs,
            arguments,
        })
    }
}

impl NamespaceAction {
    /// Import only validated declared outputs after the namespace's complete process tree exits.
    pub(crate) fn import_outputs(&self, project: &ProjectRoot) -> bsmr_error::Result<()> {
        let outputs = self.directory.path().join("outputs");
        firecracker::validate_local_outputs(&outputs, &self.outputs)?;
        firecracker::import_outputs(&outputs, project, &self.outputs)
    }
}
