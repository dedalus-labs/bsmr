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

use std::borrow::Cow;
use std::env;
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fmt;
use std::fmt::Display;
use std::fs::File;
use std::io::BufReader;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

use bsmr_cli_proto::DaemonProcessInfo;
use bsmr_cli_proto::daemon_api_client::DaemonApiClient;
use bsmr_common::client_utils::RetryError;
use bsmr_common::client_utils::get_channel_tcp;
use bsmr_common::client_utils::get_channel_uds;
use bsmr_common::client_utils::retrying;
use bsmr_common::daemon_connection::BSMR_AUTH_TOKEN_HEADER;
use bsmr_common::daemon_connection::ConnectionType;
use bsmr_common::daemon_dir::DaemonDir;
use bsmr_common::init::DaemonStartupConfig;
use bsmr_common::invocation_paths::InvocationPaths;
use bsmr_core::bsmr_env;
use bsmr_data::DaemonWasStartedReason;
use bsmr_error::BsmrErrorContext;
use bsmr_error::ErrorTag;
use bsmr_error::bsmr_error;
use bsmr_error::conversion::from_any_with_tag;
use bsmr_error::internal_error;
use bsmr_events::daemon_id::DaemonId;
use bsmr_fs::fs_util;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_resource_control::spawn_daemon::create_daemon_spawn_command;
use bsmr_util::truncate::truncate;
use bsmr_wrapper_common::kill::process_exists;
use bsmr_wrapper_common::pid::Pid;
use dupe::Dupe;
use futures::FutureExt;
use futures::future::try_join3;
use serde::Deserialize;
use tokio::io::AsyncReadExt;
use tokio::time::timeout;
use tonic::Request;
use tonic::Status;
use tonic::codegen::InterceptedService;
use tonic::metadata::AsciiMetadataValue;
use tonic::service::Interceptor;
use tonic::transport::Channel;

use crate::command_outcome::CommandOutcome;
use crate::daemon::client::BsmrdClient;
use crate::daemon::client::BsmrdClientConnector;
use crate::daemon::client::BsmrdLifecycleLock;
use crate::daemon::client::kill;
use crate::daemon::client::kill::hard_kill_until;
use crate::daemon::daemon_windows::spawn_background_process_on_windows;
use crate::daemon_constraints;
use crate::daemon_constraints::get_possibly_nested_invocation_daemon_uuid;
use crate::events_ctx::DaemonEventsCtx;
use crate::events_ctx::EventsCtx;
use crate::immediate_config::ImmediateConfigContext;
use crate::startup_deadline::StartupDeadline;
use crate::subscribers::classify_server_stderr::classify_server_stderr;
use crate::subscribers::stdout_stderr_forwarder::StdoutStderrForwarder;

#[cfg(all(fbcode_build, target_os = "linux"))]
mod linux_unsandbox;

#[cfg(all(fbcode_build, target_os = "linux"))]
use self::linux_unsandbox::get_unix_daemon_and_args;

/// The client side matcher for DaemonConstraints.
#[derive(Clone, Debug)]
pub struct DaemonConstraintsRequest {
    /// The version of bsmr.
    version: String,
    /// Sandcastle id.
    user_version: Option<String>,
    desired_trace_io_state: DesiredTraceIoState,
    nested_invocation_daemon_uuid: Option<String>,
    pub reject_daemon: Option<String>,
    pub reject_materializer_state: Option<String>,
    pub daemon_startup_config: DaemonStartupConfig,
}

#[derive(Debug, derive_more::Display)]
pub(crate) enum ConstraintUnsatisfiedReason {
    #[display("Version mismatch")]
    Version,
    #[display("User version mismatch")]
    UserVersion,
    #[display("Startup config mismatch")]
    StartupConfig,
    #[display("Reject daemon id")]
    RejectDaemonId,
    #[display("Trace IO mismatch")]
    TraceIo,
    #[display("Sqlite identity mismatch")]
    SqliteIdentity,
}

impl ConstraintUnsatisfiedReason {
    pub(crate) fn to_daemon_was_started_reason(&self) -> bsmr_data::DaemonWasStartedReason {
        match self {
            ConstraintUnsatisfiedReason::Version => {
                bsmr_data::DaemonWasStartedReason::ConstraintMismatchVersion
            }
            ConstraintUnsatisfiedReason::UserVersion => {
                bsmr_data::DaemonWasStartedReason::ConstraintMismatchUserVersion
            }
            ConstraintUnsatisfiedReason::StartupConfig => {
                bsmr_data::DaemonWasStartedReason::ConstraintMismatchStartupConfig
            }
            ConstraintUnsatisfiedReason::RejectDaemonId => {
                bsmr_data::DaemonWasStartedReason::ConstraintRejectDaemonId
            }
            ConstraintUnsatisfiedReason::TraceIo => {
                bsmr_data::DaemonWasStartedReason::ConstraintMismatchTraceIo
            }
            ConstraintUnsatisfiedReason::SqliteIdentity => {
                bsmr_data::DaemonWasStartedReason::ConstraintMismatchSqliteIdentity
            }
        }
    }
}

impl DaemonConstraintsRequest {
    pub fn new(
        immediate_config: &ImmediateConfigContext<'_>,
        desired_trace_io_state: DesiredTraceIoState,
    ) -> bsmr_error::Result<Self> {
        Ok(Self {
            version: daemon_constraints::version()?,
            user_version: daemon_constraints::user_version()?,
            desired_trace_io_state,
            nested_invocation_daemon_uuid: get_possibly_nested_invocation_daemon_uuid(),
            reject_daemon: None,
            reject_materializer_state: None,
            daemon_startup_config: immediate_config.daemon_startup_config()?.clone(),
        })
    }

    fn is_trace_io_requested(&self) -> bool {
        matches!(self.desired_trace_io_state, DesiredTraceIoState::Enabled)
    }

    fn satisfied(
        &self,
        daemon: &bsmr_cli_proto::DaemonConstraints,
    ) -> Result<(), ConstraintUnsatisfiedReason> {
        if self.version != daemon.version {
            return Err(ConstraintUnsatisfiedReason::Version);
        }

        if !is_nested_invocation(self.nested_invocation_daemon_uuid.as_ref(), daemon)
            && self.user_version != daemon.user_version
        {
            return Err(ConstraintUnsatisfiedReason::UserVersion);
        }

        let server_daemon_startup_config = daemon.daemon_startup_config.as_ref().and_then(|c| {
            let server = DaemonStartupConfig::deserialize(c);
            if let Err(e) = server.as_ref() {
                tracing::warn!("Daemon returned invalid DaemonStartupConfig: {:#}", e);
            }
            server.ok()
        });

        if Some(&self.daemon_startup_config) != server_daemon_startup_config.as_ref() {
            return Err(ConstraintUnsatisfiedReason::StartupConfig);
        }

        if let Some(r) = &self.reject_daemon {
            if *r == daemon.daemon_id {
                return Err(ConstraintUnsatisfiedReason::RejectDaemonId);
            }
        }

        // At this point, if ExtraDaemonConstraints is missing, we'll reuse the daemon (as that
        // means it failed to start), if not we proceed to check further constraints.

        let extra = match &daemon.extra {
            Some(e) => e,
            None => return Ok(()),
        };

        match (self.desired_trace_io_state, extra.trace_io_enabled) {
            (DesiredTraceIoState::Enabled, false) => {
                return Err(ConstraintUnsatisfiedReason::TraceIo);
            }
            (DesiredTraceIoState::Disabled, true) => {
                return Err(ConstraintUnsatisfiedReason::TraceIo);
            }
            _ => {}
        }

        if let Some(r) = &self.reject_materializer_state {
            if extra.materializer_state_identity.as_ref() == Some(r) {
                return Err(ConstraintUnsatisfiedReason::SqliteIdentity);
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Dupe)]
pub enum DesiredTraceIoState {
    Enabled,
    Disabled,
    Existing,
}

#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant)]
pub enum BsmrdConnectOptions {
    ExistingOnly,
    Options(BsmrdConnectDaemonOptions),
}

#[derive(Debug, Clone)]
pub struct BsmrdConnectDaemonOptions {
    pub(crate) constraints: DaemonConstraintsRequest,
    /// Start the daemon by asking the installed Bsmr wrapper to re-exec it
    /// outside of the AI sandbox.
    ///
    /// The normal Unix daemon startup path runs the daemon executable directly:
    ///
    /// ```text
    /// <daemon-exe> --isolation-dir <dir> daemon ...
    /// ```
    ///
    /// When this is set and the current process certificate has an `agent.id`
    /// identity attribute, Bsmr preserves the normal daemon argv, but prefixes
    /// it with the wrapper command and the canonical daemon executable:
    ///
    /// ```text
    /// /usr/local/bin/bsmr unsandbox-daemon <daemon-exe> --isolation-dir <dir> daemon ...
    /// ```
    ///
    /// This _only_ works if the wrapper is installed at `/usr/local/bin/bsmr`,
    /// as the BPFJailer policy only allows executables with that path the
    /// ability to exit the jail. Wrappers that support the `unsandbox-daemon`
    /// are installed setuid-root, and must be from a release build on or after
    /// 20260630.
    ///
    /// The wrapper owns the privileged/sandbox-specific part of the flow: it
    /// validates that the requested executable is the Bsmr daemon associated
    /// with the caller, escapes the AI sandbox where supported, and then execs
    /// the daemon executable with the original daemon argv. From this client's
    /// point of view, the spawned process still follows the ordinary Unix Bsmr
    /// daemon startup contract: it forks, the launcher exits, and this code
    /// waits for that launcher process before connecting to the daemon socket,
    /// it just takes longer.
    ///
    /// This must remain a daemon-start-only path. The wrapper command is
    /// intentionally constructed only around Bsmr's normal `daemon` argv, so
    /// enabling this option should not create a general mechanism for
    /// unsandboxing arbitrary Bsmr commands or user-provided executables.
    #[cfg(all(fbcode_build, target_os = "linux"))]
    pub(crate) allow_daemon_start_unsandboxed_via_wrapper: bool,
}

async fn get_channel(
    endpoint: ConnectionType,
    change_to_parent_dir: bool,
) -> bsmr_error::Result<Channel> {
    match endpoint {
        ConnectionType::Uds { unix_socket } => {
            Ok(get_channel_uds(&unix_socket, change_to_parent_dir).await?)
        }
        ConnectionType::Tcp { port } => Ok(get_channel_tcp(Ipv4Addr::LOCALHOST, port).await?),
    }
}

#[derive(Clone)]
pub struct BsmrAddAuthTokenInterceptor {
    auth_token: AsciiMetadataValue,
}

impl Interceptor for BsmrAddAuthTokenInterceptor {
    fn call(&mut self, mut request: Request<()>) -> Result<Request<()>, Status> {
        request
            .metadata_mut()
            .append(BSMR_AUTH_TOKEN_HEADER, self.auth_token.clone());
        Ok(request)
    }
}

pub async fn new_daemon_api_client(
    endpoint: ConnectionType,
    auth_token: String,
) -> bsmr_error::Result<DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>> {
    let channel = get_channel(endpoint, true).await?;
    Ok(DaemonApiClient::with_interceptor(
        channel,
        BsmrAddAuthTokenInterceptor {
            auth_token: AsciiMetadataValue::try_from(auth_token)
                .map_err(|e| from_any_with_tag(e, ErrorTag::InvalidAuthToken))?,
        },
    )
    .max_encoding_message_size(usize::MAX)
    .max_decoding_message_size(usize::MAX))
}

pub fn bsmrd_startup_timeout() -> bsmr_error::Result<Duration> {
    Ok(Duration::from_secs(
        bsmr_env!("BSMRD_STARTUP_TIMEOUT", type=u64)?.unwrap_or(10),
    ))
}

pub fn bsmrd_startup_init_timeout() -> bsmr_error::Result<Duration> {
    Ok(Duration::from_secs(
        bsmr_env!("BSMRD_STARTUP_INIT_TIMEOUT", type=u64)?.unwrap_or(90),
    ))
}

struct ExecutableAndArgs<'a> {
    executable: OsString,
    args: Vec<Cow<'a, str>>,
}

#[cfg(not(all(fbcode_build, target_os = "linux")))]
async fn get_unix_daemon_and_args<'a>(
    _options: &BsmrdConnectDaemonOptions,
    args: Vec<&'a str>,
) -> bsmr_error::Result<ExecutableAndArgs<'a>> {
    Ok(ExecutableAndArgs {
        executable: get_daemon_exe()?.into_os_string(),
        args: args.into_iter().map(Cow::Borrowed).collect(),
    })
}

/// Responsible for starting the daemon when no daemon is running.
/// This struct holds a lock such that only one daemon is ever started per daemon directory.
struct BsmrdLifecycle<'a> {
    paths: &'a InvocationPaths,
    lock: BsmrdLifecycleLock,
}

impl<'a> BsmrdLifecycle<'a> {
    async fn lock_with_timeout(
        paths: &'a InvocationPaths,
        deadline: StartupDeadline,
    ) -> bsmr_error::Result<BsmrdLifecycle<'a>> {
        Ok(BsmrdLifecycle::<'a> {
            paths,
            lock: BsmrdLifecycleLock::lock_with_timeout(paths.daemon_dir()?, deadline).await?,
        })
    }

    fn clean_daemon_dir(&self) -> bsmr_error::Result<()> {
        self.lock
            .clean_daemon_dir(true)
            .bsmr_error_context("Cleaning daemon dir")
            .tag(ErrorTag::DaemonDirCleanupFailed)
    }

    async fn start_server(&self, options: &BsmrdConnectDaemonOptions) -> bsmr_error::Result<()> {
        let constraints = &options.constraints;
        let mut args = vec!["--isolation-dir", self.paths.isolation.as_str(), "daemon"];

        let daemon_id = DaemonId::new();
        let daemon_id_s = daemon_id.to_string();

        args.push("--daemon-id");
        args.push(&daemon_id_s);

        if constraints.is_trace_io_requested() {
            args.push("--enable-trace-io");
        }

        if let Some(r) = &constraints.reject_materializer_state {
            args.push("--reject-materializer-state");
            args.push(r);
        }

        let mut daemon_env_vars = Vec::new();

        daemon_env_vars.push((OsStr::new("RUST_BACKTRACE"), OsStr::new("1")));

        // TODO(nga): We create too many backtraces during `attrs.source()` coercion. Can be
        //   reproduced with this command:
        //   ```
        //   bsmr --isolation-dir=xx audit providers root//:bsmr --quiet
        //   ```
        //   Which regresses from 15s to 80s when `RUST_LIB_BACKTRACE` is set. So we disable
        //   backtraces in the daemon unless the user has explicitly asked for them. We
        //   intentionally avoid considering the `RUST_BACKTRACE` variables that bsmr was invoked
        //   with, because a lot of Rust tooling sets those without meaning to influence this
        //   behavior.
        daemon_env_vars.push((
            OsStr::new("RUST_LIB_BACKTRACE"),
            OsStr::new(bsmr_env!("BSMR_LIB_BACKTRACE")?.unwrap_or("0")),
        ));

        if env::var_os("FORCE_WANT_RESTART").is_some() {
            // Disable restarter for the actual daemon command, even if it was forced, otherwise we
            // restart the daemon when it exits.
            daemon_env_vars.push((OsStr::new("FORCE_WANT_RESTART"), OsStr::new("false")));
        }

        if cfg!(unix) {
            // On Unix we spawn a process which forks and exits, and here we wait for that spawned
            // process to terminate. That process is usually the Bsmr daemon executable, but may be
            // the installed Bsmr wrapper, which runs the daemon on our behalf after unsandboxing it.
            let ExecutableAndArgs { executable, args } =
                get_unix_daemon_and_args(options, args).await?;

            self.start_server_unix(
                executable,
                args,
                &daemon_env_vars,
                &constraints.daemon_startup_config,
                &daemon_id,
            )
            .await
        } else {
            self.start_server_windows(args, &daemon_env_vars, &constraints.daemon_startup_config)
        }
    }

    fn start_server_windows(
        &self,
        mut args: Vec<&str>,
        daemon_env_vars: &[(&OsStr, &OsStr)],
        daemon_startup_config: &DaemonStartupConfig,
    ) -> bsmr_error::Result<()> {
        let daemon_startup_config = daemon_startup_config.serialize()?;
        args.extend(["--dont-daemonize"]);
        spawn_background_process_on_windows(
            self.paths.project_root().root(),
            &get_daemon_exe()?,
            args.into_iter()
                .chain(std::iter::once(daemon_startup_config.as_str())),
            daemon_env_vars,
        )
    }

    async fn start_server_unix(
        &self,
        executable: OsString,
        args: Vec<Cow<'_, str>>,
        daemon_env_vars: &[(&OsStr, &OsStr)],
        daemon_startup_config: &DaemonStartupConfig,
        daemon_id: &DaemonId,
    ) -> bsmr_error::Result<()> {
        let project_dir = self.paths.project_root();
        let timeout_secs = bsmrd_startup_timeout()?;

        // Create a unique name that we know won't overlap with other bsmr daemons and has enough
        // information to understand at least a little bit about which daemon it is
        let repo_name = project_dir
            .root()
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let unit_name = format!(
            "bsmr-daemon.{}.{}.{}",
            &repo_name,
            self.paths.isolation.as_str(),
            &daemon_id,
        );

        let (cmd, resource_control_args) = create_daemon_spawn_command(
            &daemon_startup_config.resource_control,
            executable,
            unit_name,
            project_dir.root(),
        )
        .await?;
        let mut cmd: tokio::process::Command = cmd.into();

        cmd.current_dir(project_dir.root())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        cmd.args(args.iter().map(Cow::as_ref));

        cmd.arg(daemon_startup_config.serialize()?);

        cmd.args(&resource_control_args);

        if bsmr_env!("BSMR_DAEMON_LOG_TO_FILE", type=u8)? == Some(1) {
            cmd.env("BSMR_LOG_TO_FILE_PATH", self.paths.log_dir().as_os_str());
        }

        for (key, val) in daemon_env_vars {
            cmd.env(key, val);
        }

        // For Unix, set a daemon process title
        #[cfg(unix)]
        {
            use std::ffi::OsString;

            let mut title = OsString::new();
            title.push("bsmrd");
            if let Some(dir) = project_dir.root().file_name() {
                title.push("[");
                if let Some(parent) = project_dir
                    .root()
                    .parent()
                    .and_then(|parent| parent.file_name())
                {
                    title.push(parent);
                    title.push("/");
                }
                title.push(dir);
                title.push("]");
            }
            cmd.arg0(title);
        }

        let mut child = cmd.spawn()?;
        let mut stdout_taken = child
            .stdout
            .take()
            .ok_or_else(|| internal_error!("Child should have its stdout piped"))?;
        let mut stderr_taken = child
            .stderr
            .take()
            .ok_or_else(|| internal_error!("Child should have its stderr piped"))?;

        let status_fut = async {
            let result = timeout(timeout_secs, child.wait()).await;
            match result {
                Err(_elapsed) => {
                    // The command has timed out, kill the process and wait
                    child.kill().await.bsmr_error_context(
                        "Error killing process after bsmr daemon launch timing out",
                    )?;
                    // This should return immediately as kill() waits for the process to end. We wait here again to fetch the ExitStatus
                    // Signal termination is not considered a success, so wait() results in an appropriate ExitStatus
                    bsmr_error::Ok(
                        child
                            .wait()
                            .await
                            .bsmr_error_context("Daemon startup timed out")?,
                    )
                }
                Ok(result) => result.map_err(bsmr_error::Error::from),
            }
        };
        let stdout_fut = async {
            let mut buf = Vec::new();
            stdout_taken
                .read_to_end(&mut buf)
                .await
                .bsmr_error_context("Error reading stdout of child")?;
            Ok(buf)
        };
        let stderr_fut = async {
            let mut buf = Vec::new();
            stderr_taken
                .read_to_end(&mut buf)
                .await
                .bsmr_error_context("Error reading stderr of child")?;
            Ok(buf)
        };

        // `bsmr daemon` will either:
        // * fork and kill parent (daemonize) on Unix
        // * or spawn another process and exit on Windows
        // so we wait for termination of the child process.
        let joined = try_join3(status_fut, stdout_fut, stderr_fut).await;
        match joined {
            Err(error) => Err(BsmrdConnectError::BsmrDaemonLaunchFailed { error }.into()),
            Ok((status, stdout, stderr)) => {
                if !status.success() {
                    let exit_status_error = bsmr_error::Error::from(status);
                    Err(BsmrdConnectError::BsmrDaemonStartupFailed {
                        stdout: String::from_utf8_lossy(&stdout).to_string(),
                        stderr: String::from_utf8_lossy(&stderr).to_string(),
                        exit_status_error,
                    }
                    .into())
                } else {
                    Ok(())
                }
            }
        }
    }
}

/// Represents an established connection to the daemon. We then upgrade it into a
/// BootstrapBsmrdClient by querying constraints. This is a separate step so that we retry
/// establishing the channel but not querying constraints.
pub struct BsmrdChannel {
    info: DaemonProcessInfo,
    daemon_dir: DaemonDir,
    client: DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>,
}

impl BsmrdChannel {
    /// Upgrade this BsmrdChannel to a BootstrapBsmrdClient.
    pub async fn upgrade(self) -> bsmr_error::Result<BootstrapBsmrdClient> {
        let Self {
            info,
            daemon_dir,
            mut client,
        } = self;

        let constraints = get_constraints(&mut client)
            .await
            .bsmr_error_context("Error obtaining daemon constraints")?;

        Ok(BootstrapBsmrdClient {
            info,
            daemon_dir,
            client,
            constraints,
        })
    }
}

/// Client used for connection setup. Can be used to create BsmrdClientConnector instances later.
#[derive(Clone)]
pub struct BootstrapBsmrdClient {
    info: DaemonProcessInfo,
    daemon_dir: DaemonDir,
    client: DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>,
    /// The constraints for the daemon we're connected to.
    constraints: bsmr_cli_proto::DaemonConstraints,
}

impl BootstrapBsmrdClient {
    pub async fn connect(
        paths: &InvocationPaths,
        options: BsmrdConnectOptions,
        events_ctx: &mut EventsCtx,
    ) -> bsmr_error::Result<Self> {
        let daemon_dir = paths.daemon_dir()?;

        fs_util::create_dir_all(&daemon_dir.path)
            .with_bsmr_error_context(|| format!("Error creating daemon dir: {daemon_dir}"))?;

        let res = match &options {
            BsmrdConnectOptions::ExistingOnly => establish_connection_existing(&daemon_dir).await,
            BsmrdConnectOptions::Options(options) => {
                establish_connection(paths, options, events_ctx).await
            }
        };

        if let Err(e) = res {
            Err(daemon_connect_error(e, paths)
                .await
                .tag([ErrorTag::DaemonConnect]))
        } else {
            res
        }
    }

    pub fn to_connector(self) -> BsmrdClientConnector {
        let cgroup_path_of_bsmr_daemon = {
            #[cfg(target_os = "linux")]
            {
                bsmr_resource_control::cgroup_tree::read_cgroup_path_of_bsmr_daemon(self.info.pid)
                    .ok()
                    .flatten()
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        };
        BsmrdClientConnector {
            client: BsmrdClient {
                daemon_dir: self.daemon_dir,
                client: self.client,
                constraints: self.constraints,
            },
            cgroup_path_of_bsmr_daemon,
        }
    }

    pub(crate) async fn kill(&mut self, reason: &str) -> bsmr_error::Result<Pid> {
        kill::kill(&mut self.client, &self.info, reason).await?;
        Pid::from_i64(self.info.pid)
    }

    async fn kill_for_constraints_mismatch(&mut self) -> bsmr_error::Result<Pid> {
        self.kill("client expected different bsmrd constraints")
            .await
    }

    pub fn pid(&self) -> i64 {
        self.info.pid
    }
}

/// Attempt to connect to a daemon that can satisfy specified constraints.
/// If the daemon does not match constraints (different version or does not enable I/O tracing),
/// it will kill it and restart it with the correct constraints.
/// This behavior can be overridden by passing `BsmrdConnectOptions::ExistingOnly`.
/// In that case, then any existing bsmr daemon (regardless of constraint) is accepted.
pub async fn connect_bsmrd(
    options: BsmrdConnectOptions,
    events_ctx: &mut EventsCtx,
    paths: &InvocationPaths,
) -> bsmr_error::Result<BsmrdClientConnector> {
    match BootstrapBsmrdClient::connect(paths, options, events_ctx).await {
        Ok(client) => Ok(client.to_connector()),
        Err(e) => {
            events_ctx.handle_daemon_connection_failure();
            Err(e)
        }
    }
}

pub async fn establish_connection_existing(
    daemon_dir: &DaemonDir,
) -> bsmr_error::Result<BootstrapBsmrdClient> {
    let deadline = StartupDeadline::duration_from_now(bsmrd_startup_timeout()?)?;
    deadline
        .run(
            "establishing connection to existing Bsmr daemon",
            async move {
                BsmrdProcessInfo::load(daemon_dir)?
                    .create_channel()
                    .await?
                    .upgrade()
                    .await
            },
        )
        .await
}

async fn establish_connection(
    paths: &InvocationPaths,
    options: &BsmrdConnectDaemonOptions,
    events_ctx: &mut EventsCtx,
) -> bsmr_error::Result<BootstrapBsmrdClient> {
    // There are many places where `establish_connection_inner` may hang.
    // If it does, better print something to the user instead of hanging quietly forever.
    let timeout = bsmrd_startup_init_timeout()?;
    let deadline = StartupDeadline::duration_from_now(timeout)?;
    deadline
        .down(
            "establishing connection to Bsmr daemon or start a daemon",
            |timeout| establish_connection_inner(paths, options, timeout, events_ctx),
        )
        .await
}

fn explain_failed_to_connect_reason(reason: bsmr_data::DaemonWasStartedReason) -> &'static str {
    match reason {
        DaemonWasStartedReason::UnknownReason => "Unknown reason",
        DaemonWasStartedReason::ConstraintMismatchVersion => "Version mismatch",
        DaemonWasStartedReason::ConstraintMismatchUserVersion => "User version mismatch",
        DaemonWasStartedReason::ConstraintMismatchStartupConfig => "Startup config mismatch",
        DaemonWasStartedReason::ConstraintRejectDaemonId => "Reject daemon id",
        DaemonWasStartedReason::ConstraintMismatchTraceIo => "Trace IO mismatch",
        DaemonWasStartedReason::ConstraintMismatchSqliteIdentity => "Sqlite identity mismatch",
        DaemonWasStartedReason::CouldNotConnectToDaemon => {
            // TODO(nga): get rid of this variant.
            "Could not connect to daemon"
        }
        DaemonWasStartedReason::TimedOutConnectingToDaemon => "Timed out connecting to daemon",
        DaemonWasStartedReason::TimeoutCalculationError => "Timeout calculation error",
        DaemonWasStartedReason::NoBsmrdInfo => "No bsmrd.info",
        DaemonWasStartedReason::CouldNotLoadBsmrdInfo => "Could not load bsmrd.info",
        DaemonWasStartedReason::NoDaemonProcess => "bsmr daemon is not running",
    }
}

#[allow(clippy::collapsible_match)]
async fn establish_connection_inner(
    paths: &InvocationPaths,
    options: &BsmrdConnectDaemonOptions,
    deadline: StartupDeadline,
    events_ctx: &mut EventsCtx,
) -> bsmr_error::Result<BootstrapBsmrdClient> {
    let constraints = &options.constraints;
    let daemon_dir = paths.daemon_dir()?;

    let res = deadline
        .half()?
        .run("connecting to existing bsmr daemon", {
            try_connect_existing_before_acquiring_lifecycle_lock(&daemon_dir, constraints).map(Ok)
        })
        .await;
    if let Ok(connect_before_restart) = res {
        if let ConnectBeforeRestart::Accepted(client) = connect_before_restart {
            return Ok(client);
        };
    }

    // At this point, we've either failed to connect to bsmrd or bsmrd had the wrong constraints.
    // Get the lifecycle lock to ensure we don't have races with other processes as we check and change things.
    let lifecycle_lock = deadline
        .down("acquire lifecycle lock", |deadline| {
            BsmrdLifecycle::lock_with_timeout(paths, deadline)
        })
        .await?;

    // Even if we didn't connect before, it's possible that we just raced with another invocation
    // starting the server, so we try to connect again while holding the lock.
    let daemon_was_started_reason = {
        match BsmrdProcessInfo::load_if_exists(&daemon_dir) {
            // A stale record's endpoint may belong to another process, so it is never dialed.
            Ok(Some(_)) if !lifecycle_lock.lock.daemon_is_running()? => {
                DaemonWasStartedReason::NoDaemonProcess
            }
            Ok(Some(bsmrd_info)) => {
                match try_connect_existing(&bsmrd_info, &deadline, &lifecycle_lock).await {
                    Ok(channel) => {
                        let mut client = channel.upgrade().await?;

                        let reason = match constraints.satisfied(&client.constraints) {
                            Ok(()) => return Ok(client),
                            Err(reason) => reason,
                        };

                        if is_nested_invocation(
                            get_possibly_nested_invocation_daemon_uuid().as_ref(),
                            &client.constraints,
                        ) {
                            match reason {
                                ConstraintUnsatisfiedReason::TraceIo
                                | ConstraintUnsatisfiedReason::StartupConfig => {
                                    return Err(BsmrdConnectError::NestedConstraintMismatch {
                                        reason,
                                    }
                                    .into());
                                }
                                _ => (),
                            }
                        }

                        events_ctx
                            .eprintln(&format!(
                                "bsmr daemon constraint mismatch: {reason}; killing daemon..."
                            ))
                            .await?;

                        deadline
                            .run(
                                "sending kill command to the Bsmr daemon",
                                client.kill_for_constraints_mismatch(),
                            )
                            .await?;

                        events_ctx.eprintln("Starting new bsmr daemon...").await?;

                        reason.to_daemon_was_started_reason()
                    }
                    Err(reason) if lifecycle_lock.lock.daemon_is_running()? => {
                        events_ctx
                            .eprintln(&format!(
                                "Could not connect to bsmr daemon ({}), killing daemon..",
                                explain_failed_to_connect_reason(reason)
                            ))
                            .await?;

                        hard_kill_until(&bsmrd_info.info, &deadline)
                            .await
                            .map_err(|error| BsmrdConnectError::DaemonKillFailed { error })?;

                        reason
                    }
                    Err(reason) => {
                        events_ctx.eprintln("Starting new bsmr daemon...").await?;

                        reason
                    }
                }
            }
            Ok(None) => {
                events_ctx.eprintln("Starting new bsmr daemon...").await?;

                bsmr_data::DaemonWasStartedReason::NoBsmrdInfo
            }
            Err(e) => {
                events_ctx
                    .eprintln(&format!(
                        "Could not load bsmrd.info: {e}, starting new bsmr daemon..."
                    ))
                    .await?;

                bsmr_data::DaemonWasStartedReason::CouldNotLoadBsmrdInfo
            }
        }
    };

    deadline
        .down(
            &format!(
                "starting new bsmr daemon for reason: {}",
                explain_failed_to_connect_reason(daemon_was_started_reason)
            ),
            |deadline| {
                start_new_bsmrd_and_connect(
                    deadline,
                    &lifecycle_lock,
                    paths,
                    options,
                    events_ctx,
                    daemon_was_started_reason,
                )
            },
        )
        .await
}

async fn start_new_bsmrd_and_connect(
    deadline: StartupDeadline,
    lifecycle_lock: &BsmrdLifecycle<'_>,
    paths: &InvocationPaths,
    options: &BsmrdConnectDaemonOptions,
    events_ctx: &mut EventsCtx,
    daemon_was_started_reason: bsmr_data::DaemonWasStartedReason,
) -> bsmr_error::Result<BootstrapBsmrdClient> {
    let constraints = &options.constraints;

    // Daemon dir may be corrupted. Safer to delete it.
    lifecycle_lock.clean_daemon_dir()?;

    // Now there's definitely no server that can be connected to
    lifecycle_lock
        .start_server(options)
        .await
        .bsmr_error_context("Error starting bsmr daemon")?;
    // It might take a little bit for the daemon server to start up. We could wait for the bsmrd.info
    // file to appear, but it's just as easy to just retry the connection itself.

    let channel = deadline
        .retrying(
            "connect to bsmrd after server start",
            Duration::from_millis(5),
            Duration::from_millis(100),
            || async { BsmrdProcessInfo::load_and_create_channel(&paths.daemon_dir()?).await },
        )
        .await?;

    let client = channel.upgrade().await?;

    if let Err(reason) = constraints.satisfied(&client.constraints) {
        return Err(BsmrdConnectError::BsmrDaemonConstraintWrongAfterStart {
            reason,
            expected: (*constraints).clone(),
            actual: client.constraints,
        }
        .into());
    }

    events_ctx.handle_daemon_started(daemon_was_started_reason);

    events_ctx.eprintln("Connected to new bsmr daemon.").await?;

    Ok(client)
}

#[allow(clippy::large_enum_variant)]
enum ConnectBeforeRestart {
    Accepted(BootstrapBsmrdClient),
    Rejected,
}

/// Connect to bsmrd before attempt to restart the server.
///
/// # Returns
///
/// * `Ok(Some(client))` if we connected to an existing bsmrd
/// * `Ok(None)` if we failed to connect and should restart bsmrd
/// * `Err` if we failed to connect and should abandon startup
async fn try_connect_existing_before_acquiring_lifecycle_lock(
    daemon_dir: &DaemonDir,
    constraints: &DaemonConstraintsRequest,
) -> ConnectBeforeRestart {
    match BsmrdProcessInfo::load_and_create_channel(daemon_dir).await {
        Ok(channel) => {
            let Ok(client) = channel.upgrade().await else {
                return ConnectBeforeRestart::Rejected;
            };
            if constraints.satisfied(&client.constraints).is_ok() {
                ConnectBeforeRestart::Accepted(client)
            } else {
                ConnectBeforeRestart::Rejected
            }
        }
        Err(e) => {
            tracing::debug!("Connect failed: {:#}", e);
            ConnectBeforeRestart::Rejected
        }
    }
}

async fn try_connect_existing(
    bsmrd_info: &BsmrdProcessInfo<'_>,
    timeout: &StartupDeadline,
    lifecycle: &BsmrdLifecycle<'_>,
) -> Result<BsmrdChannel, bsmr_data::DaemonWasStartedReason> {
    let timeout: bsmr_error::Result<_> = try { timeout.min(bsmrd_startup_timeout()?)? };
    let Ok(timeout) = timeout else {
        return Err(bsmr_data::DaemonWasStartedReason::TimeoutCalculationError);
    };
    let Ok(rem_duration) = timeout.rem_duration("connect existing bsmrd") else {
        return Err(bsmr_data::DaemonWasStartedReason::TimedOutConnectingToDaemon);
    };
    match tokio::time::timeout(rem_duration, bsmrd_info.create_channel()).await {
        Ok(Ok(channel)) => Ok(channel),
        Ok(Err(_)) => {
            if lifecycle.lock.daemon_is_running().unwrap_or(true) {
                Err(bsmr_data::DaemonWasStartedReason::CouldNotConnectToDaemon)
            } else {
                Err(bsmr_data::DaemonWasStartedReason::NoDaemonProcess)
            }
        }
        Err(e) => {
            let _assert_type: tokio::time::error::Elapsed = e;
            Err(bsmr_data::DaemonWasStartedReason::TimedOutConnectingToDaemon)
        }
    }
}

pub struct BsmrdProcessInfo<'a> {
    pub(crate) info: DaemonProcessInfo,
    daemon_dir: &'a DaemonDir,
}

impl<'a> BsmrdProcessInfo<'a> {
    /// Utility method for places that want to match on the overall result of those two operations.
    async fn load_and_create_channel(
        daemon_dir: &'a DaemonDir,
    ) -> bsmr_error::Result<BsmrdChannel> {
        Self::load(daemon_dir)?.create_channel().await
    }

    pub fn load(daemon_dir: &'a DaemonDir) -> bsmr_error::Result<Self> {
        match Self::load_if_exists(daemon_dir) {
            Ok(Some(info)) => Ok(info),
            Ok(None) => Err(BsmrdConnectError::BsmrdInfoMissing {
                path: daemon_dir.bsmrd_info(),
            }
            .into()),
            Err(e) => Err(e),
        }
    }

    pub fn load_if_exists(daemon_dir: &'a DaemonDir) -> bsmr_error::Result<Option<Self>> {
        let location = daemon_dir.bsmrd_info();
        let file = match File::open(&location) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(e).with_bsmr_error_context(|| {
                    format!("Trying to open bsmrd info, `{}`", location.display())
                });
            }
        };
        let reader = BufReader::new(file);
        let info = serde_json::from_reader(reader)
            .map_err(|error| BsmrdConnectError::BsmrdInfoParseError { location, error })?;

        Ok(Some(BsmrdProcessInfo { info, daemon_dir }))
    }

    pub async fn create_channel(&self) -> bsmr_error::Result<BsmrdChannel> {
        tracing::debug!("Creating channel to: {}", self.info.endpoint);
        let connection_type = ConnectionType::parse(&self.info.endpoint)?;

        let client = new_daemon_api_client(connection_type, self.info.auth_token.clone())
            .await
            .bsmr_error_context("Error connecting")?;

        Ok(BsmrdChannel {
            info: self.info.clone(),
            daemon_dir: self.daemon_dir.clone(),
            client,
        })
    }

    pub async fn hard_kill(&self) -> bsmr_error::Result<()> {
        kill::hard_kill(&self.info).await
    }

    pub fn pid(&self) -> bsmr_error::Result<Pid> {
        Pid::from_i64(self.info.pid)
    }
}

async fn get_constraints(
    client: &mut DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>,
) -> bsmr_error::Result<bsmr_cli_proto::DaemonConstraints> {
    // NOTE: No tailers in bootstrap client, we capture logs if we fail to connect, but
    // otherwise we leave them alone.
    let mut events_ctx = EventsCtx::new(None, vec![Box::new(StdoutStderrForwarder)]);
    let status = DaemonEventsCtx::without_tailers(&mut events_ctx)
        .unpack_oneshot({
            client.status(tonic::Request::new(bsmr_cli_proto::StatusRequest {
                snapshot: false,
                include_tokio_runtime_metrics: false,
            }))
        })
        .await?;

    let status: bsmr_cli_proto::StatusResponse = match status {
        CommandOutcome::Success(r) => Ok(r),
        CommandOutcome::Failure(_) => Err(bsmr_error!(
            ErrorTag::DaemonStatus,
            "Unexpected failure message in status()"
        )),
    }?;

    Ok(status.daemon_constraints.unwrap_or_default())
}

pub fn get_daemon_exe() -> bsmr_error::Result<PathBuf> {
    let exe = env::current_exe().bsmr_error_context("Failed to get current exe")?;
    if bsmr_core::client_only::is_client_only()? {
        let ext = if cfg!(windows) { ".exe" } else { "" };
        Ok(exe
            .parent()
            .ok_or_else(|| internal_error!("Expected current exe to be in a directory"))?
            .join(format!("bsmr-daemon{ext}")))
    } else {
        Ok(exe)
    }
}

#[derive(Debug, bsmr_error::Error)]
#[allow(clippy::large_enum_variant)]
#[bsmr(tag = DaemonConnect)]
enum BsmrdConnectError {
    #[error("bsmr daemon startup failed\nstdout:\n{stdout}\nstderr:\n{stderr}")]
    #[bsmr(tag = DaemonStartupFailed)]
    BsmrDaemonStartupFailed {
        stdout: String,
        stderr: String,
        #[source]
        exit_status_error: bsmr_error::Error,
    },
    #[error("Failed to launch Bessemer daemon: {error:#}")]
    #[bsmr(tag = DaemonLaunchFailed)]
    BsmrDaemonLaunchFailed {
        #[source]
        error: bsmr_error::Error,
    },
    #[error(
        "during bsmr daemon startup, the started process did not match constraints ({reason}).\nexpected: {expected:?}\nactual: {actual:?}"
    )]
    #[bsmr(tag = DaemonConstraintsWrongAfterStart)]
    BsmrDaemonConstraintWrongAfterStart {
        reason: ConstraintUnsatisfiedReason,
        expected: DaemonConstraintsRequest,
        actual: bsmr_cli_proto::DaemonConstraints,
    },
    #[error("bsmr daemon constraint mismatch during nested invocation: {reason}")]
    #[bsmr(tag = DaemonNestedConstraintsMismatch)]
    NestedConstraintMismatch { reason: ConstraintUnsatisfiedReason },
    #[error("bsmrd info {path} does not exist")]
    #[bsmr(tag = BsmrdInfoMissing)]
    BsmrdInfoMissing { path: AbsNormPathBuf },
    #[error("Error parsing daemon info in `{}`. \
                Try deleting that file and running `bsmr killall` before running your command again",
                location.display())]
    #[bsmr(tag = BsmrdInfoParseError)]
    BsmrdInfoParseError {
        location: AbsNormPathBuf,
        #[source]
        error: serde_json::Error,
    },
    #[error("Failed to kill bsmrd: {error:#}")]
    #[bsmr(tag = DaemonKillFailed)]
    DaemonKillFailed {
        #[source]
        error: bsmr_error::Error,
    },
}

async fn daemon_connect_error(
    error: bsmr_error::Error,
    paths: &InvocationPaths,
) -> bsmr_error::Error {
    let error_report: Result<bsmr_data::ErrorReport, RetryError<bsmr_error::Error>> = retrying(
        Duration::from_millis(50),
        Duration::from_millis(100),
        Duration::from_millis(500),
        || async {
            let daemon_dir = paths.daemon_dir()?;
            let error_log = std::fs::read(daemon_dir.bsmrd_error_log())?;

            let error_report = bsmr_data::ErrorReport::deserialize(
                &mut serde_json::Deserializer::from_slice(&error_log),
            )?;
            Ok(error_report)
        },
    )
    .await;

    let error = if let Ok(error_report) = error_report {
        // Daemon wrote an error and most likely quit.
        let daemon_error: bsmr_error::Error = error_report.into();
        if daemon_error.has_tag(ErrorTag::DaemonStateInitFailed) {
            // If error is in this stage of daemon init, exclude connection error details/workaround message.
            // TODO(ctolliday) always hide connection error details/workaround message if there is a structured error from daemon.
            return daemon_error;
        }
        daemon_error
    } else {
        // Daemon crashed or panicked, or is still running but can't be connected to.
        let stderr = paths
            .daemon_dir()
            .and_then(|dir| {
                let stderr = std::fs::read(dir.bsmrd_stderr())?;
                Ok(String::from_utf8_lossy(&stderr).into_owned())
            })
            .unwrap_or_else(|_| "<none>".to_owned());

        let stderr = truncate(&stderr, 64000);
        let error = error
            .context(format!(
                "Error connecting to the daemon, daemon stderr follows:\n{stderr}"
            ))
            .tag([ErrorTag::DaemonConnect]);

        classify_server_stderr(error, &stderr)
    };
    let delete_command = if cfg!(windows) {
        "rmdir /s /q %USERPROFILE%\\.bsmr\\bsmrd"
    } else {
        "rm -rf ~/.bsmr/bsmrd"
    };
    let daemon_process_info = BsmrdProcessInfoDiagnostic::new(paths);

    let kill_command = if daemon_process_info.process_exists() {
        "running `bsmr kill` and your command afterwards.
    Alternatively, try "
    } else {
        ""
    };

    let error_message = format!(
        "Failed to connect to bsmr daemon.
    {daemon_process_info}

    Try {kill_command}running `{delete_command}` and your command afterwards"
    );
    error.context(error_message)
}

enum BsmrdProcessInfoDiagnostic {
    DaemonDirUnavailable(bsmr_error::Error),
    MissingBsmrdInfo(DaemonDir),
    LoadError {
        daemon_dir: DaemonDir,
        error: bsmr_error::Error,
    },
    ProcessInfo {
        daemon_dir: DaemonDir,
        info: DaemonProcessInfo,
        pid_present_on_system: Option<bool>,
    },
}

impl BsmrdProcessInfoDiagnostic {
    fn new(paths: &InvocationPaths) -> Self {
        let daemon_dir = match paths.daemon_dir() {
            Ok(daemon_dir) => daemon_dir,
            Err(e) => return BsmrdProcessInfoDiagnostic::DaemonDirUnavailable(e),
        };
        let daemon_dir_for_load = daemon_dir.clone();

        match BsmrdProcessInfo::load_if_exists(&daemon_dir_for_load) {
            Ok(Some(process_info)) => BsmrdProcessInfoDiagnostic::ProcessInfo {
                pid_present_on_system: pid_present_on_system(process_info.info.pid),
                daemon_dir,
                info: process_info.info,
            },
            Ok(None) => BsmrdProcessInfoDiagnostic::MissingBsmrdInfo(daemon_dir),
            Err(e) => BsmrdProcessInfoDiagnostic::LoadError {
                daemon_dir,
                error: e,
            },
        }
    }

    fn process_exists(&self) -> bool {
        match self {
            BsmrdProcessInfoDiagnostic::ProcessInfo {
                pid_present_on_system,
                ..
            } => *pid_present_on_system == Some(true),
            _ => false,
        }
    }

    fn pid_present_for_display(&self) -> &'static str {
        match self {
            BsmrdProcessInfoDiagnostic::ProcessInfo {
                pid_present_on_system,
                ..
            } => match pid_present_on_system {
                Some(true) => "yes",
                Some(false) => "no",
                None => "unknown",
            },
            _ => "unknown",
        }
    }
}

// N.B. that if the daemon has already exited and the pid has been reused, this
// may give incorrect results.
fn pid_present_on_system(pid: i64) -> Option<bool> {
    Pid::from_i64(pid)
        .ok()
        .and_then(|pid| process_exists(pid).ok())
}

impl Display for BsmrdProcessInfoDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BsmrdProcessInfoDiagnostic::ProcessInfo {
                daemon_dir, info, ..
            } => write!(
                f,
                "Daemon process info from {}:
    daemon dir: {}
    pid: {}
    endpoint: {}
    version: {}
    pid present on system: {}",
                daemon_dir.bsmrd_info(),
                daemon_dir.path,
                info.pid,
                info.endpoint,
                info.version,
                self.pid_present_for_display(),
            ),
            BsmrdProcessInfoDiagnostic::MissingBsmrdInfo(daemon_dir) => write!(
                f,
                "Daemon process info from {}:
    daemon dir: {}
    status: <missing>",
                daemon_dir.bsmrd_info(),
                daemon_dir.path,
            ),
            BsmrdProcessInfoDiagnostic::LoadError { daemon_dir, error } => write!(
                f,
                "Daemon process info from {}:
    daemon dir: {}
    status: unavailable: {error:#}",
                daemon_dir.bsmrd_info(),
                daemon_dir.path,
            ),
            BsmrdProcessInfoDiagnostic::DaemonDirUnavailable(error) => {
                write!(f, "Daemon process info unavailable: {error:#}")
            }
        }
    }
}

fn is_nested_invocation(
    bsmr_daemon_uuid: Option<&String>,
    daemon: &bsmr_cli_proto::DaemonConstraints,
) -> bool {
    bsmr_daemon_uuid == Some(&daemon.daemon_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn constraints(trace_io_enabled: bool) -> bsmr_cli_proto::DaemonConstraints {
        bsmr_cli_proto::DaemonConstraints {
            version: "version".to_owned(),
            user_version: Some("test".to_owned()),
            daemon_id: "foo".to_owned(),
            extra: Some(bsmr_cli_proto::ExtraDaemonConstraints {
                trace_io_enabled,
                materializer_state_identity: None,
            }),
            daemon_startup_config: Some(
                serde_json::to_string(&DaemonStartupConfig::testing_empty()).unwrap(),
            ),
        }
    }

    fn request(desired_trace_io_state: DesiredTraceIoState) -> DaemonConstraintsRequest {
        DaemonConstraintsRequest {
            version: "version".to_owned(),
            user_version: Some("test".to_owned()),
            desired_trace_io_state,
            nested_invocation_daemon_uuid: None,
            reject_daemon: None,
            reject_materializer_state: None,
            daemon_startup_config: DaemonStartupConfig::testing_empty(),
        }
    }

    #[test]
    fn test_constraints_equal_for_same_constraints() {
        let req = request(DesiredTraceIoState::Enabled);
        let daemon = constraints(true);
        assert!(req.satisfied(&daemon).is_ok());
    }

    #[test]
    fn test_constraints_equal_for_trace_io_existing() {
        let req = request(DesiredTraceIoState::Existing);
        let daemon = constraints(true);
        assert!(req.satisfied(&daemon).is_ok());
    }

    #[test]
    fn test_constraints_unequal_for_trace_io() {
        let req = request(DesiredTraceIoState::Disabled);
        let daemon = constraints(true);
        assert!(req.satisfied(&daemon).is_err());
    }

    #[test]
    fn test_trace_io_is_enabled() {
        let c = request(DesiredTraceIoState::Enabled);
        assert!(c.is_trace_io_requested());

        let c = request(DesiredTraceIoState::Disabled);
        assert!(!c.is_trace_io_requested());
    }

    #[test]
    fn test_reject_daemon() {
        let mut req = DaemonConstraintsRequest {
            version: "foo".to_owned(),
            user_version: None,
            desired_trace_io_state: DesiredTraceIoState::Existing,
            reject_daemon: None,
            nested_invocation_daemon_uuid: None,
            reject_materializer_state: None,
            daemon_startup_config: DaemonStartupConfig::testing_empty(),
        };

        let daemon = bsmr_cli_proto::DaemonConstraints {
            version: "foo".to_owned(),
            user_version: None,
            daemon_id: "ddd".to_owned(),
            extra: None,
            daemon_startup_config: Some(
                serde_json::to_string(&DaemonStartupConfig::testing_empty()).unwrap(),
            ),
        };

        assert!(req.satisfied(&daemon).is_ok());
        req.reject_daemon = Some("zzz".to_owned());
        assert!(req.satisfied(&daemon).is_ok());
        req.reject_daemon = Some("ddd".to_owned());
        assert!(req.satisfied(&daemon).is_err());
    }

    #[test]
    fn test_reject_materializer_state() {
        let mut req = DaemonConstraintsRequest {
            version: "foo".to_owned(),
            user_version: None,
            desired_trace_io_state: DesiredTraceIoState::Existing,
            reject_daemon: None,
            nested_invocation_daemon_uuid: None,
            reject_materializer_state: None,
            daemon_startup_config: DaemonStartupConfig::testing_empty(),
        };

        let daemon = bsmr_cli_proto::DaemonConstraints {
            version: "foo".to_owned(),
            user_version: None,
            daemon_id: "ddd".to_owned(),
            extra: Some(bsmr_cli_proto::ExtraDaemonConstraints {
                trace_io_enabled: false,
                materializer_state_identity: Some("mmm".to_owned()),
            }),
            daemon_startup_config: Some(
                serde_json::to_string(&DaemonStartupConfig::testing_empty()).unwrap(),
            ),
        };

        assert!(req.satisfied(&daemon).is_ok());
        req.reject_materializer_state = Some("zzz".to_owned());
        assert!(req.satisfied(&daemon).is_ok());
        req.reject_materializer_state = Some("mmm".to_owned());
        assert!(req.satisfied(&daemon).is_err());
    }

    #[test]
    fn test_daemon_buster() {
        let mut req = DaemonConstraintsRequest {
            version: "foo".to_owned(),
            user_version: None,
            desired_trace_io_state: DesiredTraceIoState::Existing,
            reject_daemon: None,
            nested_invocation_daemon_uuid: None,
            reject_materializer_state: None,
            daemon_startup_config: DaemonStartupConfig::testing_empty(),
        };

        let daemon = bsmr_cli_proto::DaemonConstraints {
            version: "foo".to_owned(),
            user_version: None,
            daemon_id: "ddd".to_owned(),
            extra: Some(bsmr_cli_proto::ExtraDaemonConstraints {
                trace_io_enabled: false,
                materializer_state_identity: Some("mmm".to_owned()),
            }),
            daemon_startup_config: Some(
                serde_json::to_string(&DaemonStartupConfig::testing_empty()).unwrap(),
            ),
        };

        assert!(req.satisfied(&daemon).is_ok());
        req.daemon_startup_config.daemon_buster = Some("1".to_owned());
        assert!(req.satisfied(&daemon).is_err());
    }

    #[cfg(not(windows))]
    #[test]
    fn test_format_daemon_process_info_active() {
        let pid = i64::from(std::process::id());
        let process_info = DaemonProcessInfo {
            pid,
            endpoint: "tcp:44805".to_owned(),
            version: "92ca877522e06be7580a7ea2d622a3c06712322a".to_owned(),
            auth_token: "redacted".to_owned(),
        };
        let daemon_dir = DaemonDir {
            path: AbsNormPathBuf::new("/tmp/bsmrd".into()).expect("daemon dir should be valid"),
        };
        let wrapper = BsmrdProcessInfoDiagnostic::ProcessInfo {
            daemon_dir,
            info: process_info,
            pid_present_on_system: Some(true),
        };

        assert_eq!(
            wrapper.to_string(),
            format!(
                "Daemon process info from /tmp/bsmrd/bsmrd.info:\n    daemon dir: /tmp/bsmrd\n    pid: {pid}\n    endpoint: tcp:44805\n    version: 92ca877522e06be7580a7ea2d622a3c06712322a\n    pid present on system: yes"
            )
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_format_daemon_process_info_missing_pid() {
        let process_info = DaemonProcessInfo {
            pid: 999_999_999,
            endpoint: "tcp:44805".to_owned(),
            version: "92ca877522e06be7580a7ea2d622a3c06712322a".to_owned(),
            auth_token: "redacted".to_owned(),
        };
        let daemon_dir = DaemonDir {
            path: AbsNormPathBuf::new("/tmp/bsmrd".into()).expect("daemon dir should be valid"),
        };
        let wrapper = BsmrdProcessInfoDiagnostic::ProcessInfo {
            daemon_dir,
            info: process_info,
            pid_present_on_system: Some(false),
        };

        assert_eq!(
            wrapper.to_string(),
            "Daemon process info from /tmp/bsmrd/bsmrd.info:\n    daemon dir: /tmp/bsmrd\n    pid: 999999999\n    endpoint: tcp:44805\n    version: 92ca877522e06be7580a7ea2d622a3c06712322a\n    pid present on system: no"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_format_daemon_process_info_missing_bsmrd_info() {
        let daemon_dir = DaemonDir {
            path: AbsNormPathBuf::new("/tmp/bsmrd".into()).expect("daemon dir should be valid"),
        };

        assert_eq!(
            BsmrdProcessInfoDiagnostic::MissingBsmrdInfo(daemon_dir).to_string(),
            "Daemon process info from /tmp/bsmrd/bsmrd.info:\n    daemon dir: /tmp/bsmrd\n    status: <missing>"
        );
    }

    #[test]
    fn test_format_daemon_process_info_daemon_dir_unavailable() {
        assert_eq!(
            BsmrdProcessInfoDiagnostic::DaemonDirUnavailable(internal_error!("no daemon dir"))
                .to_string(),
            "Daemon process info unavailable: no daemon dir (internal error)"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn test_format_daemon_process_info_load_error() {
        let daemon_dir = DaemonDir {
            path: AbsNormPathBuf::new("/tmp/bsmrd".into()).expect("daemon dir should be valid"),
        };

        assert_eq!(
            BsmrdProcessInfoDiagnostic::LoadError {
                daemon_dir,
                error: internal_error!("failed to load bsmrd.info"),
            }
            .to_string(),
            "Daemon process info from /tmp/bsmrd/bsmrd.info:\n    daemon dir: /tmp/bsmrd\n    status: unavailable: failed to load bsmrd.info (internal error)"
        );
    }

    #[test]
    fn test_constraints_nested_invocation_diff_user_version() {
        let mut req = DaemonConstraintsRequest {
            version: "foo".to_owned(),
            user_version: Some("fake_version_1".to_owned()),
            desired_trace_io_state: DesiredTraceIoState::Existing,
            nested_invocation_daemon_uuid: None,
            reject_daemon: None,
            reject_materializer_state: None,
            daemon_startup_config: DaemonStartupConfig::testing_empty(),
        };

        let daemon = bsmr_cli_proto::DaemonConstraints {
            version: "foo".to_owned(),
            user_version: Some("fake_version_2".to_owned()),
            daemon_id: "ddd".to_owned(),
            extra: Some(bsmr_cli_proto::ExtraDaemonConstraints {
                trace_io_enabled: false,
                materializer_state_identity: Some("mmm".to_owned()),
            }),
            daemon_startup_config: Some(
                serde_json::to_string(&DaemonStartupConfig::testing_empty()).unwrap(),
            ),
        };

        assert!(req.satisfied(&daemon).is_err());

        req.nested_invocation_daemon_uuid = Some("ddd".to_owned());
        assert!(req.satisfied(&daemon).is_ok());
    }
}
