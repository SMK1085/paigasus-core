// SPDX-License-Identifier: Apache-2.0

//! Trace export for Paigasus services (SMA-798 phase 2).
//!
//! This crate holds the exporter configuration and the boot checks. Only this crate names
//! OpenTelemetry types.

mod config;

pub use config::{ConfigCheckError, DEFAULT_ROOT_SPANS, ExporterConfig, HeadersFileError, MAX_EXPORTERS, OtlpExporterConfig, SecretHeaders, TracesConfig, read_headers_file};
