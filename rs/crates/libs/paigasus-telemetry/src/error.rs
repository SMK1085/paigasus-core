// SPDX-License-Identifier: Apache-2.0

//! Errors that the exporter set-up returns. No variant holds a header value.

use std::path::PathBuf;

use crate::config::{ConfigCheckError, HeadersFileError};

/// The exporter set-up failed.
#[derive(Debug, thiserror::Error)]
pub enum InitError {
    /// The extra CA file could not be read.
    #[error("cannot read the CA file {}", path.display())]
    CaRead {
        /// The path of the file.
        path: PathBuf,
        /// The cause.
        #[source]
        source: std::io::Error,
    },
    /// The extra CA file holds no valid PEM certificate.
    #[error("the CA file {} is not a valid PEM bundle", path.display())]
    CaParse {
        /// The path of the file.
        path: PathBuf,
        /// The cause. A CA bundle is public.
        #[source]
        source: reqwest::Error,
    },
    /// The extra CA file holds no certificate.
    #[error("the CA file {} holds no certificate", path.display())]
    CaEmpty {
        /// The path of the file.
        path: PathBuf,
    },
    /// The HTTP client could not be built.
    #[error("cannot build the HTTP client of exporter {exporter}")]
    Client {
        /// The name of the exporter.
        exporter: String,
        /// The cause. The client holds no header value: the adapter adds them to each request.
        #[source]
        source: reqwest::Error,
    },
    /// The config failed a boot check. The host checks it before `init`, so this is a guard.
    #[error(transparent)]
    Config(#[from] ConfigCheckError),
    /// A `headers_file` could not be read.
    #[error(transparent)]
    Headers(#[from] HeadersFileError),
    /// The OTLP exporter could not be built.
    #[error("cannot build the OTLP exporter {exporter}")]
    Exporter {
        /// The name of the exporter.
        exporter: String,
        /// The cause, boxed so that no OTel type is in this API. The endpoint has no user info.
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
}
