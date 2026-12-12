// SPDX-License-Identifier: Apache-2.0

//! Trace export for Paigasus services (SMA-798 phase 2).
//!
//! This crate holds the exporter configuration, the boot checks and the trace pipeline. Only this
//! crate names OpenTelemetry types.

mod config;
mod error;
mod filter;
mod http;
mod observer;
mod provider;
mod sampler;
mod span;
mod traceparent;

#[cfg(test)]
mod no_otel_env;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

pub use config::{ConfigCheckError, DEFAULT_ROOT_SPANS, ExporterConfig, HeadersFileError, MAX_EXPORTERS, OtlpExporterConfig, SecretHeaders, TracesConfig, read_headers_file};

pub use observer::{DropReason, TraceExportObserver};

pub use error::InitError;

pub use provider::{BoxedLayer, Installed, ServiceInfo, Telemetry, init};

pub use span::{
    CONTENT_TRUNCATED_KEY, INPUT_KEY, OUTPUT_KEY, SESSION_ID_KEY, USER_ID_KEY, add_event, link_traceparent, prepare_trace_ids, set_content, set_error_status, set_metadata, set_trace_ids,
    traceparent_of,
};
