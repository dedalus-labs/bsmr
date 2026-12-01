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

use std::fmt::Display;
use std::fmt::Formatter;
use std::io::Write;

use bsmr_client_ctx::client_ctx::BsmrSubcommand;
use bsmr_client_ctx::client_ctx::ClientCommandContext;
use bsmr_client_ctx::common::BsmrArgMatches;
use bsmr_client_ctx::event_log_options::EventLogOptions;
use bsmr_client_ctx::events_ctx::EventsCtx;
use bsmr_client_ctx::exit_result::ClientIoError;
use bsmr_client_ctx::exit_result::ExitResult;
use bsmr_data::ReUploadMetrics;
use bsmr_event_log::stream_value::StreamValue;
use bsmr_event_observer::display;
use bsmr_event_observer::display::TargetDisplayOptions;
use bsmr_hash::StdBsmrHashMap;
use tokio_stream::StreamExt;

use crate::LogCommandOutputFormat;
use crate::LogCommandOutputFormatWithWriter;
use crate::transform_format;

/// Outputs stats about uploads to RE from the selected invocation.
#[derive(Debug, clap::Parser)]
pub struct WhatUploadedCommand {
    #[clap(flatten)]
    event_log: EventLogOptions,
    #[clap(flatten)]
    output: LogCommandOutputFormat,
    #[clap(
        long = "aggregate-by-ext",
        help = "Aggregates the output by file extension"
    )]
    aggregate_by_extension: bool,
}

#[derive(serde::Serialize)]
struct ActionRecord {
    action: String,
    digests_uploaded: u64,
    bytes_uploaded: u64,
}

impl Display for ActionRecord {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}\t{}\t{}",
            self.action, self.digests_uploaded, self.bytes_uploaded
        )
    }
}

#[derive(serde::Serialize)]
struct ExtensionRecord {
    extension: String,
    digests_uploaded: u64,
    bytes_uploaded: u64,
}

impl Display for ExtensionRecord {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}\t{}\t{}",
            self.extension, self.digests_uploaded, self.bytes_uploaded
        )
    }
}

fn get_action_record(
    state: &StdBsmrHashMap<u64, bsmr_data::ActionExecutionStart>,
    upload: &ReUploadEvent,
) -> ActionRecord {
    let digests_uploaded = upload.inner.digests_uploaded.unwrap_or_default();
    let bytes_uploaded = upload.inner.bytes_uploaded.unwrap_or_default();
    let unknown = "unknown action".to_owned();
    let action_str = if let Some(action) = state.get(&upload.parent_span_id) {
        display::display_action_identity(
            action.key.as_ref(),
            action.name.as_ref(),
            TargetDisplayOptions::for_log(),
        )
        .unwrap_or(unknown)
    } else {
        unknown
    };
    ActionRecord {
        action: action_str,
        digests_uploaded,
        bytes_uploaded,
    }
}

/// Describes a successful upload of a locally executed action's outputs to the remote cache.
fn cache_upload_record(upload: &bsmr_data::CacheUploadEnd) -> ActionRecord {
    let action = display::display_action_identity(
        upload.key.as_ref(),
        upload.name.as_ref(),
        TargetDisplayOptions::for_log(),
    )
    .unwrap_or_else(|_| "unknown action".to_owned());
    ActionRecord {
        action,
        digests_uploaded: (upload.file_digests.len() + upload.tree_digests.len()) as u64,
        bytes_uploaded: upload.output_bytes.unwrap_or_default(),
    }
}

fn print_uploads(
    output: &mut LogCommandOutputFormatWithWriter,
    record: &ActionRecord,
) -> Result<(), ClientIoError> {
    match output {
        LogCommandOutputFormatWithWriter::Readable(w)
        | LogCommandOutputFormatWithWriter::Tabulated(w) => Ok(writeln!(w, "{record}")?),
        LogCommandOutputFormatWithWriter::Csv(writer) => Ok(writer.serialize(record)?),
        LogCommandOutputFormatWithWriter::Json(w) => {
            serde_json::to_writer(w.by_ref(), &record)?;
            w.write_all("\n".as_bytes())?;
            Ok(())
        }
    }
}

fn print_extension_stats(
    output: &mut LogCommandOutputFormatWithWriter,
    stats_by_extension: &StdBsmrHashMap<String, ReUploadMetrics>,
) -> Result<(), ClientIoError> {
    let mut records: Vec<ExtensionRecord> = stats_by_extension
        .iter()
        .map(|(ext, m)| ExtensionRecord {
            extension: ext.to_owned(),
            bytes_uploaded: m.bytes_uploaded,
            digests_uploaded: m.digests_uploaded,
        })
        .collect();
    records.sort_by_key(|a| a.bytes_uploaded);
    for record in records {
        match output {
            LogCommandOutputFormatWithWriter::Readable(w)
            | LogCommandOutputFormatWithWriter::Tabulated(w) => {
                writeln!(w, "{record}")?;
            }
            LogCommandOutputFormatWithWriter::Csv(writer) => writer.serialize(record)?,
            LogCommandOutputFormatWithWriter::Json(w) => {
                serde_json::to_writer(w.by_ref(), &record)?;
                w.write_all("\n".as_bytes())?;
            }
        }
    }
    Ok(())
}

struct ReUploadEvent<'a> {
    pub parent_span_id: u64,
    pub inner: &'a bsmr_data::ReUploadEnd,
}

impl BsmrSubcommand for WhatUploadedCommand {
    const COMMAND_NAME: &'static str = "log-what-uploaded";

    async fn exec_impl(
        self,
        _matches: BsmrArgMatches<'_>,
        ctx: ClientCommandContext<'_>,
        _events_ctx: &mut EventsCtx,
    ) -> ExitResult {
        let Self {
            event_log,
            output,
            aggregate_by_extension,
        } = self;

        bsmr_client_ctx::stdio::print_with_writer::<bsmr_error::Error, _>(async move |w| {
            let mut output = transform_format(output, w);
            let log_path = event_log.get(&ctx).await?;

            let (invocation, mut events) = log_path.unpack_stream().await?;
            bsmr_client_ctx::eprintln!(
                "Showing uploads from: {}",
                invocation.display_command_line()
            )?;

            let mut total_digests_uploaded = 0;
            let mut total_bytes_uploaded = 0;
            let mut state = StdBsmrHashMap::default();
            let mut stats_by_extension: StdBsmrHashMap<String, ReUploadMetrics> = StdBsmrHashMap::default();
            while let Some(event) = events.try_next().await? {
                match event {
                    // Insert parent span information so we can refer back to it later.
                    StreamValue::Event(event) => {
                        if let Some(bsmr_data::bsmr_event::Data::SpanStart(start)) = &event.data
                            && let Some(bsmr_data::span_start_event::Data::ActionExecution(
                                action,
                            )) = &start.data
                        {
                            state.insert(event.span_id, action.clone());
                        }

                        if let Some(bsmr_data::bsmr_event::Data::SpanEnd(end)) = &event.data
                            && let Some(bsmr_data::span_end_event::Data::ReUpload(u)) =
                                end.data.as_ref()
                        {
                            let upload = ReUploadEvent {
                                parent_span_id: event.parent_id,
                                inner: u,
                            };
                            if aggregate_by_extension {
                                for (extension, metrics) in &upload.inner.stats_by_extension {
                                    let entry = stats_by_extension
                                        .entry(extension.to_owned())
                                        .or_default();
                                    entry.bytes_uploaded += metrics.bytes_uploaded;
                                    entry.digests_uploaded += metrics.digests_uploaded;
                                }
                            } else {
                                let record = get_action_record(&state, &upload);
                                total_digests_uploaded += record.digests_uploaded;
                                total_bytes_uploaded += record.bytes_uploaded;
                                print_uploads(&mut output, &record)?;
                            }
                        }

                        // Locally executed actions upload their outputs through `CacheUpload`.
                        if !aggregate_by_extension
                            && let Some(bsmr_data::bsmr_event::Data::SpanEnd(end)) = &event.data
                            && let Some(bsmr_data::span_end_event::Data::CacheUpload(u)) =
                                end.data.as_ref()
                            && u.success
                        {
                            let record = cache_upload_record(u);
                            total_digests_uploaded += record.digests_uploaded;
                            total_bytes_uploaded += record.bytes_uploaded;
                            print_uploads(&mut output, &record)?;
                        }
                    }
                    StreamValue::Result(..) | StreamValue::PartialResult(..) => {}
                }
            }
            if aggregate_by_extension {
                print_extension_stats(&mut output, &stats_by_extension)?;
            } else {
                bsmr_client_ctx::eprintln!(
                    "total: digests: {}, bytes: {}",
                    total_digests_uploaded,
                    total_bytes_uploaded
                )?;
            }

            Ok(())
        })
        .await?;
        ExitResult::success()
    }
}
