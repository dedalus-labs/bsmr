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

use std::fs::File;
use std::fs::create_dir_all;
use std::time::Duration;

use async_trait::async_trait;
use bsmr_cli_proto::daemon_api_client::*;
use bsmr_cli_proto::new_generic::NewGenericRequest;
use bsmr_cli_proto::new_generic::NewGenericResponse;
use bsmr_cli_proto::*;
use bsmr_common::daemon_dir::DaemonDir;
use bsmr_data::error::ErrorTag;
use bsmr_error::BsmrErrorContext;
use bsmr_event_log::stream_value::StreamValue;
use bsmr_fs::error::IoResultExt;
use bsmr_fs::fs_util;
use bsmr_fs::paths::abs_norm_path::AbsNormPathBuf;
use bsmr_fs::paths::file_name::FileName;
use futures::Stream;
use futures::StreamExt;
use futures::TryStreamExt;
use futures::future::BoxFuture;
use futures::pin_mut;
use futures::stream;
use tonic::Request;
use tonic::Status;
use tonic::codegen::InterceptedService;
use tonic::transport::Channel;

use crate::command_outcome::CommandOutcome;
use crate::console_interaction_stream::ConsoleInteractionStream;
use crate::daemon::client::connect::BsmrAddAuthTokenInterceptor;
use crate::events_ctx::DaemonEventsCtx;
use crate::events_ctx::EventsCtx;
use crate::events_ctx::PartialResultCtx;
use crate::events_ctx::PartialResultHandler;

pub mod connect;
pub mod kill;

use crate::startup_deadline::StartupDeadline;

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Environment)]
enum LifecycleError {
    #[error("Missing `{}` file in `{}` directory", BsmrdLifecycleLock::BSMRD_LIFECYCLE, _0.display())]
    MissingLifecycle(AbsNormPathBuf),
    #[error("Another bsmr daemon holds `{}`", _0.display())]
    DaemonLockHeld(AbsNormPathBuf),
}

/// Lock `bsmrd.lock` for the calling daemon. Keep the file open until the daemon exits.
///
/// A recorded PID can name an unrelated process once the OS reuses it. The kernel
/// releases this lock when the daemon exits, so the lock proves the daemon is alive.
pub fn lock_daemon(daemon_dir: &DaemonDir) -> bsmr_error::Result<File> {
    let path = daemon_dir.bsmrd_lock();
    let file = File::create(&path)?;
    match fs4::fs_std::FileExt::try_lock_exclusive(&file) {
        Ok(()) => Ok(file),
        Err(e) if is_contended(&e) => Err(LifecycleError::DaemonLockHeld(path).into()),
        Err(e) => Err(e.into()),
    }
}

/// Whether a failed non-blocking lock means another process holds the lock.
fn is_contended(error: &std::io::Error) -> bool {
    error.raw_os_error() == fs4::lock_contended_error().raw_os_error()
}

/// We need to make sure that all calls to the daemon in bsmrd flush the tailers after completion.
/// The connector wraps all bsmrd calls with flushing.
pub struct BsmrdClientConnector {
    client: BsmrdClient,
    pub cgroup_path_of_bsmr_daemon: Option<String>,
}

impl BsmrdClientConnector {
    pub fn with_flushing(&mut self) -> FlushingBsmrdClient<'_> {
        FlushingBsmrdClient {
            inner: &mut self.client,
        }
    }

    pub fn daemon_constraints(&self) -> &bsmr_cli_proto::DaemonConstraints {
        &self.client.constraints
    }
}

pub struct BsmrdLifecycleLock {
    daemon_dir: DaemonDir,
    lock_file: File,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = BsmrdLifecycleLock)]
#[error("Error locking bsmrd.lifecycle: {error:#}")]
pub struct LifecycleLockError {
    #[source]
    error: bsmr_error::Error,
}

impl BsmrdLifecycleLock {
    const BSMRD_LIFECYCLE: &'static str = "bsmrd.lifecycle";
    const BSMRD_PREV_DIR: &'static str = "prev";

    pub async fn lock_with_timeout(
        daemon_dir: DaemonDir,
        deadline: StartupDeadline,
    ) -> Result<BsmrdLifecycleLock, LifecycleLockError> {
        async fn lock_inner(
            daemon_dir: DaemonDir,
            deadline: StartupDeadline,
        ) -> bsmr_error::Result<BsmrdLifecycleLock> {
            create_dir_all(&daemon_dir.path)?;
            let lifecycle_path = daemon_dir
                .path
                .as_path()
                .join(BsmrdLifecycleLock::BSMRD_LIFECYCLE);
            let file = File::create(lifecycle_path)?;
            let fileref = &file;
            deadline
                .retrying(
                    "locking bsmrd lifecycle",
                    Duration::from_millis(5),
                    Duration::from_millis(100),
                    || async { Ok(fs4::fs_std::FileExt::try_lock_exclusive(fileref)?) },
                )
                .await?;

            Ok(BsmrdLifecycleLock {
                lock_file: file,
                daemon_dir,
            })
        }

        lock_inner(daemon_dir, deadline)
            .await
            .map_err(|e| LifecycleLockError { error: e })
    }

    /// Remove everything except `bsmrd.lifecycle` file which is the lock file.
    /// If `keep_prev` is true, backup previous daemon logs to `prev` dir for debugging.
    pub fn clean_daemon_dir(&self, keep_prev: bool) -> bsmr_error::Result<()> {
        let prev_daemon_dir = self
            .daemon_dir
            .path
            .join(FileName::new(Self::BSMRD_PREV_DIR).unwrap());
        if keep_prev {
            if prev_daemon_dir.is_dir() {
                fs_util::remove_dir_all(&prev_daemon_dir).categorize_internal()?;
            }
            fs_util::create_dir_all(&prev_daemon_dir)?;
        }

        let mut seen_lifecycle = false;
        for p in fs_util::read_dir(&self.daemon_dir.path).categorize_internal()? {
            let p = p?;
            if p.file_name() == Self::BSMRD_LIFECYCLE {
                seen_lifecycle = true;
                continue;
            }
            if keep_prev {
                if p.file_name() != Self::BSMRD_PREV_DIR {
                    let file_name = p.file_name();
                    let file_name = FileName::from_os_string(&file_name)?;
                    fs_util::rename(p.path(), prev_daemon_dir.join(file_name))
                        .categorize_internal()?;
                }
            } else {
                fs_util::remove_all(p.path()).categorize_internal()?;
            }
        }
        if !seen_lifecycle {
            // Self-check.
            return Err(LifecycleError::MissingLifecycle(self.daemon_dir.path.clone()).into());
        }
        Ok(())
    }

    pub fn daemon_dir(&self) -> &DaemonDir {
        &self.daemon_dir
    }

    /// Whether the recorded daemon may still be running, so its PID may be signalled.
    ///
    /// A daemon creates `bsmrd.lock` before it writes its record and holds the lock until it
    /// exits, so a missing or unheld lock means the record is stale and its PID and port may
    /// now belong to another process.
    pub fn daemon_is_running(&self) -> bsmr_error::Result<bool> {
        let file = match File::open(self.daemon_dir.bsmrd_lock()) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e.into()),
        };
        match fs4::fs_std::FileExt::try_lock_shared(&file) {
            Ok(()) => Ok(false),
            Err(e) if is_contended(&e) => Ok(true),
            Err(e) => Err(e.into()),
        }
    }

    /// Waits until the recorded daemon exits. The kernel wakes the wait when the daemon
    /// releases `bsmrd.lock`, which it holds for its whole life.
    pub async fn wait_for_daemon_exit(&self) -> bsmr_error::Result<()> {
        let lock = self.daemon_dir.bsmrd_lock();
        tokio::task::spawn_blocking(move || -> bsmr_error::Result<()> {
            let file = match File::open(&lock) {
                Ok(file) => file,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(e.into()),
            };
            fs4::fs_std::FileExt::lock_shared(&file)?;
            fs4::fs_std::FileExt::unlock(&file)?;
            Ok(())
        })
        .await?
    }
}

impl Drop for BsmrdLifecycleLock {
    fn drop(&mut self) {
        fs4::fs_std::FileExt::unlock(&self.lock_file)
            .expect("Unexpected failure to unlock bsmrd.lifecycle file.")
    }
}

/// This provides a thin wrapper around the proto-generated DaemonApiClient and hides
/// some of the complexity/verbosity of making calls with that. For example, the user
/// doesn't need to deal with tonic::Response/Request and this may provide functions
/// that take more primitive types than the protobuf structure itself.
pub struct BsmrdClient {
    client: DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>,
    constraints: bsmr_cli_proto::DaemonConstraints,
    pub(crate) daemon_dir: DaemonDir,
}

#[derive(Debug, bsmr_error::Error)]
#[bsmr(tag = Tier0)]
enum GrpcToStreamError {
    #[error("bsmr daemon returned an empty CommandProgress")]
    EmptyCommandProgress,
}

/// Convert tonic error to our error.
///
/// This function **must** be used explicitly to convert the error, because we want a tag.
pub(crate) fn tonic_status_to_error(status: tonic::Status) -> bsmr_error::Error {
    let mut tags = vec![ErrorTag::ClientGrpc];
    if status.code() == tonic::Code::ResourceExhausted {
        // The error looks like this:
        // ```
        // status: ResourceExhausted
        // message: "Cannot return body with more than 4GB of data but got 4294992775 bytes"
        // details: [], metadata: MetadataMap { headers: {} }
        // ```
        if status
            .message()
            .contains("Cannot return body with more than")
        {
            tags.push(ErrorTag::GrpcResponseMessageTooLarge);
        }
    }
    bsmr_error::Error::from(status).tag(tags)
}

/// Translates a tonic streaming response into a stream of StreamValues, the set of things that can flow across the gRPC
/// event stream.
fn grpc_to_stream(
    response: bsmr_error::Result<tonic::Response<tonic::Streaming<MultiCommandProgress>>>,
) -> impl Stream<Item = bsmr_error::Result<StreamValue>> {
    let stream = match response {
        Ok(response) => response.into_inner(),
        Err(e) => return futures::stream::once(futures::future::ready(Err(e))).left_stream(),
    };

    let stream = stream
        .map_err(tonic_status_to_error)
        .map_ok(|e| stream::iter(e.messages.into_iter().map(bsmr_error::Ok)))
        .try_flatten();

    stream::unfold(stream, |mut stream| async {
        let msg = match stream.try_next().await {
            Ok(Some(msg)) => msg,
            Ok(None) => return None,
            Err(e) => return Some((Err(e), stream)),
        };
        let value = match msg.progress {
            Some(command_progress::Progress::Event(e)) => Some(Ok(StreamValue::Event(e))),
            Some(command_progress::Progress::Result(res)) => Some(Ok(StreamValue::Result(res))),
            Some(command_progress::Progress::PartialResult(res)) => {
                Some(Ok(StreamValue::PartialResult(res)))
            }
            None => Some(Err(GrpcToStreamError::EmptyCommandProgress.into())),
        };

        value.map(|v| (v, stream))
    })
    .right_stream()
}

impl BsmrdClient {
    /// Some commands stream events back from the server.
    /// For these commands, we want to be able to manipulate CLI state.
    async fn stream<'i, 'j, T, Res, Handler, Command>(
        &mut self,
        command: Command,
        request: T,
        events_ctx: &mut DaemonEventsCtx<'j>,
        partial_result_handler: &mut Handler,
        console_interaction: Option<ConsoleInteractionStream<'i>>,
    ) -> bsmr_error::Result<CommandOutcome<Res>>
    where
        Command: for<'b> FnOnce(
            &'b mut DaemonApiClient<InterceptedService<Channel, BsmrAddAuthTokenInterceptor>>,
            Request<T>,
        ) -> BoxFuture<
            'b,
            Result<tonic::Response<tonic::Streaming<MultiCommandProgress>>, Status>,
        >,
        Res: TryFrom<command_result::Result, Error = command_result::Result>,
        Handler: PartialResultHandler,
    {
        let Self { client, .. } = self;

        let response = command(client, Request::new(request))
            .await
            .map_err(tonic_status_to_error)
            .bsmr_error_context("Error dispatching request");
        let stream = grpc_to_stream(response);
        pin_mut!(stream);
        events_ctx
            .unpack_stream(partial_result_handler, stream, console_interaction)
            .await
    }

    pub async fn status<'a>(
        &mut self,
        events_ctx: &mut DaemonEventsCtx<'a>,
        snapshot: bool,
        include_tokio_runtime_metrics: bool,
    ) -> bsmr_error::Result<StatusResponse> {
        let outcome = events_ctx
            // Safe to unwrap tailers here because they are instantiated prior to a command being called.
            .unpack_oneshot(self.client.status(Request::new(StatusRequest {
                snapshot,
                include_tokio_runtime_metrics,
            })))
            .await;
        // TODO(nmj): We have a number of things that wish to use status() and return an bsmr_error::Result,
        // for now we'll just turn a "CommandMessage" into a error, but that's really not what we
        // want long term.
        match outcome? {
            CommandOutcome::Success(r) => Ok(r),
            CommandOutcome::Failure(_) => Err(bsmr_error::bsmr_error!(
                bsmr_error::ErrorTag::DaemonStatus,
                "Unexpected failure message in status()"
            )),
        }
    }

    pub async fn set_log_filter<'a>(
        &mut self,
        _events_ctx: &mut DaemonEventsCtx<'a>,
        req: SetLogFilterRequest,
    ) -> bsmr_error::Result<()> {
        self.client.set_log_filter(Request::new(req)).await?;

        Ok(())
    }
}

pub struct FlushingBsmrdClient<'a> {
    inner: &'a mut BsmrdClient,
}

pub enum NoPartialResult {}

impl TryFrom<bsmr_cli_proto::partial_result::PartialResult> for NoPartialResult {
    type Error = bsmr_cli_proto::partial_result::PartialResult;

    fn try_from(v: bsmr_cli_proto::partial_result::PartialResult) -> Result<Self, Self::Error> {
        Err(v)
    }
}

pub struct NoPartialResultHandler;

#[async_trait]
impl PartialResultHandler for NoPartialResultHandler {
    type PartialResult = NoPartialResult;

    async fn handle_partial_result(
        &mut self,
        _ctx: PartialResultCtx<'_>,
        partial_res: Self::PartialResult,
    ) -> bsmr_error::Result<()> {
        match partial_res {}
    }
}

/// Receives StdoutBytes, writes them to stdout.
pub struct StdoutPartialResultHandler;

#[async_trait]
impl PartialResultHandler for StdoutPartialResultHandler {
    type PartialResult = bsmr_cli_proto::StdoutBytes;

    async fn handle_partial_result(
        &mut self,
        mut ctx: PartialResultCtx<'_>,
        partial_res: Self::PartialResult,
    ) -> bsmr_error::Result<()> {
        ctx.stdout(&partial_res.data).await
    }
}

/// Implement a streaming method with full event reporting.
macro_rules! stream_method {
    ($method: ident, $req: ty, $res: ty, $message: ty) => {
        stream_method!($method, $method, $req, $res, $message);
    };

    ($method: ident, $grpc_method: ident, $req: ty, $res: ty, $message: ty) => {
        pub async fn $method<'i, 'j: 'i>(
            &mut self,
            req: $req,
            events_ctx: &mut EventsCtx,
            console_interaction: Option<ConsoleInteractionStream<'j>>,
            handler: &mut impl PartialResultHandler<PartialResult = $message>,
        ) -> bsmr_error::Result<CommandOutcome<$res>> {
            let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
            let res = self
                .inner
                .stream(
                    |d, r| Box::pin(DaemonApiClient::$grpc_method(d, r)),
                    req,
                    &mut events_ctx,
                    // For now we only support handlers that can be constructed like so, and we
                    // don't let anything go out. Eventually if we wanted to stream structured
                    // data, that could change.
                    handler,
                    console_interaction,
                )
                .await;
            events_ctx.flush().await?;
            res
        }
    };
}

/// Implement a bi-directional streaming method with full event reporting.
macro_rules! bidirectional_stream_method {
    ($method: ident, $req: ty, $res: ty, $message: ty) => {
        bidirectional_stream_method!($method, $method, $req, $res, $message);
    };

    ($method: ident, $grpc_method: ident, $req: ty, $res: ty, $message: ty) => {
        pub async fn $method(
            &mut self,
            context: ClientContext,
            requests: impl Stream<Item = $req> + Send + Sync + 'static,
            events_ctx: &mut EventsCtx,
            handler: &mut impl PartialResultHandler<PartialResult = $message>,
        ) -> bsmr_error::Result<CommandOutcome<$res>> {
            let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
            let req = create_client_stream(context, requests);
            let res = self
                .inner
                .stream(
                    |d, r| Box::pin(DaemonApiClient::$method(d, r)),
                    req,
                    &mut events_ctx,
                    handler,
                    None,
                )
                .await;
            events_ctx.flush().await?;
            res
        }
    };
}

/// Implement a oneshot method with full event reporting.
macro_rules! oneshot_method {
    ($method: ident, $req: ty, $res: ty) => {
        oneshot_method!($method, $method, $req, $res);
    };

    ($method: ident, $grpc_method: ident, $req: ty, $res: ty) => {
        pub async fn $method(
            &mut self,
            req: $req,
            events_ctx: &mut EventsCtx,
        ) -> bsmr_error::Result<CommandOutcome<$res>> {
            let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
            let res = events_ctx
                .unpack_oneshot({ self.inner.client.$method(Request::new(req)) })
                .await;
            events_ctx.flush().await?;
            res
        }
    };
}

/// Implement a method that does not produce a CommandResult and does not produce any events.
macro_rules! debug_method {
    ($method: ident, $req: ty, $res: ty) => {
        debug_method!($method, $method, $req, $res);
    };

    ($method: ident, $grpc_method: ident, $req: ty, $res: ty) => {
        pub async fn $method(
            &mut self,
            req: $req,
            events_ctx: &mut EventsCtx,
        ) -> bsmr_error::Result<$res> {
            let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
            let out = self.inner.client.$method(Request::new(req)).await;
            events_ctx.flush().await?;
            Ok(out?.into_inner())
        }
    };
}

/// Wrap a method that exists on the BsmrdClient, with flushing.
macro_rules! wrap_method {
    ($method: ident ($($param: ident : $param_type: ty),*), $res: ty) => {
        pub async fn $method(&mut self, events_ctx: &mut EventsCtx, $($param: $param_type)*) -> bsmr_error::Result<$res> {
            let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
            let out = self
                .inner
                .$method(&mut events_ctx, $($param)*)
                .await;
            events_ctx.flush().await?;
            out
        }
    };
 }

impl FlushingBsmrdClient<'_> {
    stream_method!(
        aquery,
        AqueryRequest,
        AqueryResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        cquery,
        CqueryRequest,
        CqueryResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        uquery,
        UqueryRequest,
        UqueryResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        targets,
        TargetsRequest,
        TargetsResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        targets_show_outputs,
        TargetsRequest,
        TargetsShowOutputsResponse,
        NoPartialResult
    );
    stream_method!(
        ctargets,
        ConfiguredTargetsRequest,
        ConfiguredTargetsResponse,
        NoPartialResult
    );
    stream_method!(build, BuildRequest, BuildResponse, NoPartialResult);
    stream_method!(bxl, BxlRequest, BxlResponse, bsmr_cli_proto::StdoutBytes);
    stream_method!(test, TestRequest, TestResponse, NoPartialResult);
    stream_method!(install, InstallRequest, InstallResponse, NoPartialResult);
    stream_method!(
        audit,
        GenericRequest,
        GenericResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        starlark,
        GenericRequest,
        GenericResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        new_generic_impl,
        NewGenericRequestMessage,
        NewGenericResponseMessage,
        NoPartialResult
    );
    stream_method!(
        clean_stale,
        CleanStaleRequest,
        CleanStaleResponse,
        NoPartialResult
    );
    stream_method!(
        file_status,
        FileStatusRequest,
        GenericResponse,
        bsmr_cli_proto::StdoutBytes
    );
    stream_method!(
        profile,
        profile2,
        ProfileRequest,
        ProfileResponse,
        NoPartialResult
    );
    stream_method!(
        allocative,
        AllocativeRequest,
        AllocativeResponse,
        NoPartialResult
    );

    bidirectional_stream_method!(lsp, LspRequest, LspResponse, LspMessage);
    bidirectional_stream_method!(dap, DapRequest, DapResponse, DapMessage);
    bidirectional_stream_method!(
        subscription,
        SubscriptionRequestWrapper,
        SubscriptionCommandResponse,
        SubscriptionResponseWrapper
    );

    oneshot_method!(flush_dep_files, FlushDepFilesRequest, GenericResponse);
    oneshot_method!(await_maintenance, AwaitMaintenanceRequest, GenericResponse);
    stream_method!(
        hydration,
        HydrationRequest,
        HydrationResponse,
        NoPartialResult
    );

    oneshot_method!(unstable_crash, UnstableCrashRequest, GenericResponse);
    debug_method!(
        unstable_heap_dump,
        UnstableHeapDumpRequest,
        UnstableHeapDumpResponse
    );
    debug_method!(
        unstable_flush_pgo_profile,
        UnstableFlushPgoProfileRequest,
        UnstableFlushPgoProfileResponse
    );
    debug_method!(
        unstable_allocator_stats,
        UnstableAllocatorStatsRequest,
        UnstableAllocatorStatsResponse
    );
    debug_method!(
        unstable_dice_dump,
        UnstableDiceDumpRequest,
        UnstableDiceDumpResponse
    );

    pub async fn status(
        &mut self,
        events_ctx: &mut EventsCtx,
        snapshot: bool,
        include_tokio_runtime_metrics: bool,
    ) -> bsmr_error::Result<StatusResponse> {
        let mut events_ctx = DaemonEventsCtx::new(self.inner, events_ctx)?;
        let out = self
            .inner
            .status(&mut events_ctx, snapshot, include_tokio_runtime_metrics)
            .await;
        events_ctx.flush().await?;
        out
    }

    wrap_method!(set_log_filter(log_filter: SetLogFilterRequest), ());
    stream_method!(trace_io, TraceIoRequest, TraceIoResponse, NoPartialResult);

    pub async fn new_generic(
        &mut self,
        context: bsmr_cli_proto::ClientContext,
        req: NewGenericRequest,
        events_ctx: &mut EventsCtx,
        stdin: Option<ConsoleInteractionStream<'_>>,
    ) -> bsmr_error::Result<CommandOutcome<NewGenericResponse>> {
        let req = serde_json::to_string(&req)
            .bsmr_error_context("Could not serialize `NewGenericRequest`")?;
        let req = bsmr_cli_proto::NewGenericRequestMessage {
            context: Some(context),
            new_generic_request: req,
        };
        let command_outcome: CommandOutcome<bsmr_cli_proto::NewGenericResponseMessage> = self
            .new_generic_impl(req, events_ctx, stdin, &mut NoPartialResultHandler)
            .await?;
        match command_outcome {
            CommandOutcome::Success(resp) => {
                let resp = serde_json::from_str(&resp.new_generic_response)
                    .bsmr_error_context("Could not deserialize `NewGenericResponse`")?;
                Ok(CommandOutcome::Success(resp))
            }
            CommandOutcome::Failure(code) => Ok(CommandOutcome::Failure(code)),
        }
    }
}

/// Create a stream that is sent over as a parameter via GRPC to the daemon.
///
/// Ensures that we send a proper ClientContext message, and that the inner type is wrapped
/// properly into a [`StreamingRequest`]
fn create_client_stream<
    T: Into<StreamingRequest>,
    InStream: Stream<Item = T> + Send + Sync + 'static,
>(
    context: ClientContext,
    requests: InStream,
) -> impl Stream<Item = StreamingRequest> + Send + Sync + 'static {
    let init_req = StreamingRequest {
        request: Some(streaming_request::Request::Context(context)),
    };
    stream::once(async move { init_req }).chain(requests.map(|request| request.into()))
}
