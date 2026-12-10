// SPDX-License-Identifier: Apache-2.0

//! Trace export for Paigasus services (SMA-798 phase 2).
//!
//! This crate holds the exporter configuration and the boot checks. Only this crate names
//! OpenTelemetry types.

mod config;
mod sampler;
mod traceparent;

pub use config::{ConfigCheckError, DEFAULT_ROOT_SPANS, ExporterConfig, HeadersFileError, MAX_EXPORTERS, OtlpExporterConfig, SecretHeaders, TracesConfig, read_headers_file};

/// Temporary re-exports so that no item is dead code before the pipeline wires them.
#[doc(hidden)]
pub mod pipeline {
    pub use crate::sampler::{MASK_KEY, RootSampler, mask_of};
    pub use crate::traceparent::{format_traceparent, parse_traceparent};
}
