// SPDX-License-Identifier: Apache-2.0

//! The input of a Put and its checks (SMA-1178, spec section 7.7). An error names the field and
//! the rule. It never holds a value of the request.

use std::fmt;

use paigasus_iam_core::ExportBackend;
use paigasus_iam_core::model_registry::RecordState;
use zeroize::Zeroizing;

use crate::application::error::TenancyError;
use crate::application::models::credentials::MAX_SECRET_BYTES;
use crate::application::tool_policies::mcp_servers::validate_url;

/// The longest public key in bytes.
pub const MAX_PUBLIC_KEY_BYTES: usize = 200;

/// The fixed text of the path rule.
const REASON_OTLP_PATH: &str = "remove the OTLP path from the endpoint: the gateway adds it";

/// The ends of a Langfuse path that the gateway adds itself.
const OTLP_PATH_ENDS: [&str; 2] = ["/api/public/otel", "/v1/traces"];

/// The target of one Put, as the request gave it.
pub struct PutTarget {
    pub endpoint: String,
    pub backend: Option<ExportBackend>,
    pub state: Option<RecordState>,
    /// `None` keeps the stored secret.
    pub secret: Option<Zeroizing<String>>,
}

/// `Debug` shows no secret and no endpoint. The endpoint is not checked yet, so it can hold user
/// info.
impl fmt::Debug for PutTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PutTarget")
            .field("backend", &self.backend.as_ref().map(ExportBackend::kind))
            .field("state", &self.state)
            .field("secret", &self.secret.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

/// A checked target. It has no `Debug`, because it holds the clear secret.
pub(crate) struct ValidTarget {
    /// `as_str()` of this URL is the stored form.
    pub endpoint: url::Url,
    pub backend: ExportBackend,
    pub state: RecordState,
    pub secret: Option<Zeroizing<String>>,
}

/// 1 to `max` bytes of visible ASCII with no space. The gateway puts the value into a header.
fn is_header_value(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|b| b.is_ascii_graphic())
}

/// The MCP URL rule, with the export error, plus one rule for Langfuse: the path must not end in
/// the OTLP path, because the gateway adds it.
fn validate_endpoint(raw: &str, backend: &ExportBackend) -> Result<url::Url, TenancyError> {
    let url = validate_url(raw).map_err(|e| match e {
        TenancyError::McpServerUrlInvalid { reason } => TenancyError::UsageExportEndpointInvalid { reason },
        other => other,
    })?;
    match backend {
        ExportBackend::Langfuse { .. } => {
            let path = url.path().trim_end_matches('/');
            if OTLP_PATH_ENDS.iter().any(|end| path.ends_with(end)) {
                return Err(TenancyError::UsageExportEndpointInvalid { reason: REASON_OTLP_PATH });
            }
        }
    }
    Ok(url)
}

pub(crate) fn validate(input: PutTarget) -> Result<ValidTarget, TenancyError> {
    let invalid = |field: &'static str| TenancyError::UsageExportFieldInvalid { field };
    let backend = input.backend.ok_or_else(|| invalid("backend"))?;
    match &backend {
        ExportBackend::Langfuse { public_key } => {
            if !is_header_value(public_key, MAX_PUBLIC_KEY_BYTES) {
                return Err(invalid("langfuse.public_key"));
            }
        }
    }
    let endpoint = validate_endpoint(&input.endpoint, &backend)?;
    let state = input.state.ok_or_else(|| invalid("state"))?;
    if input.secret.as_ref().is_some_and(|s| !is_header_value(s, MAX_SECRET_BYTES)) {
        return Err(invalid("secret"));
    }
    Ok(ValidTarget {
        endpoint,
        backend,
        state,
        secret: input.secret,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::error::ErrorClass;
    use crate::application::tool_policies::mcp_servers::audit_url;

    fn langfuse(public_key: &str) -> Option<ExportBackend> {
        Some(ExportBackend::Langfuse { public_key: public_key.to_owned() })
    }

    fn secret(v: &str) -> Option<Zeroizing<String>> {
        Some(Zeroizing::new(v.to_owned()))
    }

    fn input(endpoint: &str) -> PutTarget {
        PutTarget {
            endpoint: endpoint.to_owned(),
            backend: langfuse("pk-lf-1"),
            state: Some(RecordState::Active),
            secret: secret("sk-lf-1"),
        }
    }

    fn stored(endpoint: &str) -> Result<String, TenancyError> {
        validate(input(endpoint)).map(|v| v.endpoint.as_str().to_owned())
    }

    fn error_of(input: PutTarget) -> Option<TenancyError> {
        validate(input).err()
    }

    fn field(field: &'static str) -> Option<TenancyError> {
        Some(TenancyError::UsageExportFieldInvalid { field })
    }

    #[test]
    fn the_endpoint_has_one_stored_form() {
        for raw in ["https://a", "https://a/", "https://A"] {
            assert_eq!(stored(raw).as_deref(), Ok("https://a/"), "{raw}");
        }
    }

    #[test]
    fn an_endpoint_with_the_otlp_path_is_refused() {
        for raw in [
            "https://a/api/public/otel",
            "https://a/api/public/otel/",
            "https://a/api/public/otel/v1/traces",
            "https://a/x/v1/traces",
        ] {
            assert_eq!(stored(raw), Err(TenancyError::UsageExportEndpointInvalid { reason: REASON_OTLP_PATH }), "{raw}");
        }
        assert_eq!(stored("https://a/langfuse").as_deref(), Ok("https://a/langfuse"));
    }

    #[test]
    fn each_url_rule_gives_the_export_error() {
        let long = format!("https://a/{}", "p".repeat(2039));
        assert_eq!(long.len(), 2049);
        for raw in ["https://a/?q=1", "https://a/#f", "https://u:p@a/", "ftp://a/", "https:///x", "not a url", &long] {
            let error = stored(raw).expect_err(raw);
            assert!(matches!(error, TenancyError::UsageExportEndpointInvalid { .. }), "{raw}: {error:?}");
            assert_eq!(error.class(), ErrorClass::Validation);
        }
        assert!(stored(&long[..2048]).is_ok());
    }

    #[test]
    fn the_fields_have_exact_limits() {
        let public_key = |value: String| {
            let mut i = input("https://a");
            i.backend = langfuse(&value);
            error_of(i)
        };
        assert_eq!(public_key(String::new()), field("langfuse.public_key"));
        assert_eq!(public_key("k".to_owned()), None);
        assert_eq!(public_key("k".repeat(200)), None);
        assert_eq!(public_key("k".repeat(201)), field("langfuse.public_key"));

        let with_secret = |value: String| {
            let mut i = input("https://a");
            i.secret = secret(&value);
            error_of(i)
        };
        assert_eq!(with_secret(String::new()), field("secret"));
        assert_eq!(with_secret("s".to_owned()), None);
        assert_eq!(with_secret("s".repeat(8192)), None);
        assert_eq!(with_secret("s".repeat(8193)), field("secret"));

        for bad in ["a b", "a\u{7}b", "a\u{e9}b"] {
            assert_eq!(public_key(bad.to_owned()), field("langfuse.public_key"), "{bad:?}");
            assert_eq!(with_secret(bad.to_owned()), field("secret"), "{bad:?}");
        }
    }

    #[test]
    fn a_secret_with_a_newline_at_its_end_is_refused() {
        for bad in ["sk-lf-abc\n", "sk-lf-abc\r\n"] {
            let mut i = input("https://a");
            i.secret = secret(bad);
            assert_eq!(error_of(i), field("secret"), "{bad:?}");
        }
    }

    #[test]
    fn an_absent_secret_is_not_an_error_here() {
        let mut i = input("https://a");
        i.secret = None;
        assert!(validate(i).is_ok_and(|v| v.secret.is_none()));
    }

    #[test]
    fn an_absent_backend_or_state_is_refused() {
        let mut no_backend = input("https://a");
        no_backend.backend = None;
        assert_eq!(error_of(no_backend), field("backend"));
        let mut no_state = input("https://a");
        no_state.state = None;
        assert_eq!(error_of(no_state), field("state"));
    }

    #[test]
    fn an_unusual_address_keeps_one_form() {
        for (raw, audit) in [
            ("https://[2001:db8::1]:3000/langfuse", "https://[2001:db8::1]:3000"),
            ("https://b\u{fc}cher.example/lf", "https://xn--bcher-kva.example"),
        ] {
            let first = validate(input(raw)).unwrap().endpoint;
            assert_eq!(stored(first.as_str()).as_deref(), Ok(first.as_str()), "{raw}");
            assert_eq!(audit_url(&first), audit);
        }
    }

    #[test]
    fn a_put_input_prints_no_secret() {
        let mut i = input("https://user:canary-password@a");
        i.secret = secret("canary-secret");
        let text = format!("{i:?}");
        assert!(text.contains("<redacted>") && text.contains("langfuse"), "{text}");
        assert!(!text.contains("canary"), "{text}");
    }

    #[test]
    fn no_error_repeats_a_value() {
        let cases = [
            input("https://canary.example.com/?canary=1"),
            input("https://canary.example.com/api/public/otel"),
            {
                let mut i = input("https://a");
                i.backend = langfuse("canary key");
                i
            },
            {
                let mut i = input("https://a");
                i.secret = secret("canary secret");
                i
            },
        ];
        for case in cases {
            let error = error_of(case).expect("each case is refused");
            assert!(!format!("{error} {error:?}").contains("canary"), "{error:?}");
        }
    }
}
