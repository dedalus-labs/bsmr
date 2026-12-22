//===----------------------------------------------------------------------===//
// Copyright (c) 2026 Dedalus Labs, Inc. and its contributors
// SPDX-License-Identifier: Apache-2.0
//===----------------------------------------------------------------------===//

// Runs a credential helper and caches the request headers it prints.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::io;
use std::process::ExitStatus;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::Mutex;

use chrono::DateTime;
use chrono::TimeDelta;
use chrono::Utc;
use futures::FutureExt;
use futures::future::BoxFuture;
use futures::future::Shared;
use tokio::io::AsyncWriteExt;
use tonic::metadata::AsciiMetadataKey;
use tonic::metadata::AsciiMetadataValue;

/// Credentials are refreshed this long before they expire, so a request never carries a token
/// that expires in flight.
const REFRESH_MARGIN: TimeDelta = TimeDelta::seconds(30);

/// A credential helper that failed or broke the protocol.
#[derive(Debug, Clone, thiserror::Error)]
pub(crate) enum CredentialHelperError {
    #[error("Credential helper `{helper}` could not run: {error}")]
    Io {
        helper: Arc<str>,
        error: Arc<io::Error>,
    },

    #[error("Credential helper `{helper}` failed with {status}: {stderr}")]
    Failed {
        helper: Arc<str>,
        status: ExitStatus,
        stderr: String,
    },

    #[error("Credential helper `{helper}` printed an invalid `get` response: {reason}")]
    Malformed { helper: Arc<str>, reason: String },
}

/// Headers from one helper run, valid for new requests until `refresh_at`.
pub(crate) struct Credentials {
    pub(crate) headers: Vec<(AsciiMetadataKey, AsciiMetadataValue)>,
    /// `None` when the helper stated no expiry: the next request runs the helper again.
    refresh_at: Option<DateTime<Utc>>,
}

type Run = Shared<BoxFuture<'static, Result<Arc<Credentials>, CredentialHelperError>>>;

/// The `get` output of the credential helper protocol.
#[derive(serde::Deserialize)]
struct GetCredentialsResponse {
    #[serde(default)]
    headers: BTreeMap<String, Vec<String>>,
    expires: Option<String>,
}

/// Runs `<helper> get` per address and shares each run between concurrent requests.
pub(crate) struct CredentialHelper {
    helper: Arc<str>,
    runs: Mutex<HashMap<String, Run>>,
}

impl CredentialHelper {
    /// Creates a helper that runs `helper`, with no credentials cached yet.
    pub(crate) fn new(helper: &str) -> Self {
        Self {
            helper: helper.into(),
            runs: Mutex::new(HashMap::new()),
        }
    }

    /// Returns credentials for `uri`: the cached ones while fresh, the in-flight run's if one is
    /// running, or a new run's.
    pub(crate) async fn get(&self, uri: &str) -> Result<Arc<Credentials>, CredentialHelperError> {
        let run = {
            let mut runs = self.runs.lock().unwrap();
            match runs.get(uri) {
                Some(run) if reusable(run) => run.clone(),
                _ => {
                    let run = run_helper(self.helper.clone(), uri.to_owned())
                        .boxed()
                        .shared();
                    runs.insert(uri.to_owned(), run.clone());
                    run
                }
            }
        };
        run.await
    }
}

/// Returns whether a run is still in flight, or finished with credentials that are not yet due.
fn reusable(run: &Run) -> bool {
    match run.peek() {
        None => true,
        Some(Ok(credentials)) => credentials
            .refresh_at
            .is_some_and(|refresh_at| Utc::now() < refresh_at),
        Some(Err(_)) => false,
    }
}

/// Runs `<helper> get` with `{"uri": uri}` on stdin and parses its output.
async fn run_helper(
    helper: Arc<str>,
    uri: String,
) -> Result<Arc<Credentials>, CredentialHelperError> {
    let io_error = |error| CredentialHelperError::Io {
        helper: helper.clone(),
        error: Arc::new(error),
    };
    let mut child = tokio::process::Command::new(&*helper)
        .arg("get")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(io_error)?;
    let request = serde_json::json!({ "uri": uri }).to_string();
    let mut stdin = child.stdin.take().expect("stdin is piped");
    // The protocol lets a helper exit without reading its input; only the exit status decides.
    match stdin.write_all(request.as_bytes()).await {
        Err(error) if error.kind() != io::ErrorKind::BrokenPipe => return Err(io_error(error)),
        _ => drop(stdin),
    }
    let output = child.wait_with_output().await.map_err(io_error)?;
    if !output.status.success() {
        return Err(CredentialHelperError::Failed {
            helper,
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        });
    }
    parse_response(&output.stdout)
        .map_err(|reason| CredentialHelperError::Malformed { helper, reason })
}

/// Parses a `get` response into metadata pairs and the time to refresh them.
fn parse_response(stdout: &[u8]) -> Result<Arc<Credentials>, String> {
    let response: GetCredentialsResponse =
        serde_json::from_slice(stdout).map_err(|error| error.to_string())?;
    let refresh_at = response
        .expires
        .map(|expires| {
            let expires = DateTime::parse_from_rfc3339(&expires)
                .map_err(|error| format!("`expires` is not RFC 3339: {error}"))?;
            Ok::<_, String>(expires.to_utc() - REFRESH_MARGIN)
        })
        .transpose()?;
    let mut headers = Vec::new();
    for (name, values) in response.headers {
        let key = AsciiMetadataKey::from_bytes(name.as_bytes())
            .map_err(|error| format!("header name `{name}`: {error}"))?;
        for value in values {
            let value = AsciiMetadataValue::try_from(value.as_str())
                .map_err(|error| format!("header `{name}` value: {error}"))?;
            headers.push((key.clone(), value));
        }
    }
    Ok(Arc::new(Credentials {
        headers,
        refresh_at,
    }))
}
