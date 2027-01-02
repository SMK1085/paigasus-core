// SPDX-License-Identifier: Apache-2.0

//! The gRPC answer of each failure of a usage read (SMA-1158), and of a call that is off: a code, a fixed message and a
//! `google.rpc.ErrorInfo` of the gateway domain. No part holds a value of the request, of IAM or of
//! the database.

use std::collections::HashMap;

use paigasus_observability::correlation::Retryable;
use paigasus_proto::error::GATEWAY_DOMAIN;
use paigasus_proto::paigasus::common::v1::{Capability, ErrorReason};
use tonic::{Code, Status};
use tonic_types::{ErrorDetails, StatusExt};

use crate::adapters::grpc::usage::request::InvalidField;
use crate::adapters::http::error::GatewayError;
use crate::domain::usage_read::UsageReadError;

/// The message of a read that passed its time budget. The console shows it.
const TOO_SLOW: &str = "The usage query took too long. Use a shorter time range.";

/// The fixed message of a reason.
fn message(reason: ErrorReason, retryable: Retryable) -> &'static str {
    match reason {
        ErrorReason::MissingAuthorization => "The request has no credential.",
        ErrorReason::InvalidApiKey => "The credential is not valid.",
        ErrorReason::UsageDpopUnsupported => "The usage reads do not accept a DPoP-bound token. Use a Bearer token.",
        ErrorReason::InsufficientPermissions => "The caller is not permitted to perform this action.",
        ErrorReason::UsageRequestInvalid => "A field of the usage request is not valid.",
        ErrorReason::UsageRecordNotFound => "The usage record does not exist.",
        ErrorReason::RateLimited => "Too many usage requests. Try again later.",
        ErrorReason::IamUnavailable => "The authorization service is not available.",
        ErrorReason::StoreUnavailable if retryable == Retryable::No => TOO_SLOW,
        ErrorReason::StoreUnavailable => "The usage store is not available.",
        ErrorReason::CapabilityDisabled => "This function is not enabled on this gateway.",
        _ => "An internal error occurred.",
    }
}

fn build(reason: ErrorReason, code: Code, field: Option<&'static str>, retryable: Retryable) -> Status {
    build_with(reason, code, field.map(|field| ("field", field.to_owned())), retryable)
}

/// `extra` is one more entry of the metadata.
fn build_with(reason: ErrorReason, code: Code, extra: Option<(&'static str, String)>, retryable: Retryable) -> Status {
    let wire = reason.as_wire_reason().unwrap_or_default();
    let mut metadata = HashMap::from([("retryable".to_owned(), retryable.as_wire().to_owned())]);
    if let Some(ids) = paigasus_observability::current_ids() {
        metadata.insert("request_id".to_owned(), ids.request_id.to_string());
        metadata.insert("correlation_id".to_owned(), ids.correlation_id.to_string());
    }
    if let Some((key, value)) = extra {
        metadata.insert(key.to_owned(), value);
    }
    Status::with_error_details(code, message(reason, retryable), ErrorDetails::with_error_info(wire, &*GATEWAY_DOMAIN, metadata))
}

/// A status with the `ErrorInfo` of the gateway: `retryable`, the ids of the current request and,
/// for an invalid request, `field`.
#[must_use]
pub fn usage_status(reason: ErrorReason, code: Code, field: Option<&'static str>, retryable: bool) -> Status {
    let retryable = if retryable { Retryable::Yes } else { Retryable::No };
    build(reason, code, field, retryable)
}

/// `capability-disabled` (UNIMPLEMENTED) for a call of `capability`, which is off. A retry does not
/// help.
#[must_use]
pub fn capability_disabled(capability: Capability) -> Status {
    let key = capability.as_wire_key().unwrap_or_default();
    build_with(ErrorReason::CapabilityDisabled, Code::Unimplemented, Some(("capability", key)), Retryable::No)
}

/// `usage-request-invalid` with the name of the field.
#[must_use]
pub fn invalid_field(field: InvalidField) -> Status {
    build(ErrorReason::UsageRequestInvalid, Code::InvalidArgument, Some(field.0), Retryable::No)
}

/// The status of an error of the authentication or the authorization.
#[must_use]
pub fn from_gateway_error(error: &GatewayError) -> Status {
    let (reason, code) = match error {
        GatewayError::MissingBearer => (ErrorReason::MissingAuthorization, Code::Unauthenticated),
        GatewayError::InvalidCredential => (ErrorReason::InvalidApiKey, Code::Unauthenticated),
        GatewayError::UsageDpopUnsupported => (ErrorReason::UsageDpopUnsupported, Code::Unauthenticated),
        // The same answer for both, so the key check says nothing about what exists.
        GatewayError::AuthzDenied | GatewayError::UsageScopeOutsideKey => (ErrorReason::InsufficientPermissions, Code::PermissionDenied),
        GatewayError::RateLimited { .. } => (ErrorReason::RateLimited, Code::ResourceExhausted),
        GatewayError::IamUnavailable => (ErrorReason::IamUnavailable, Code::Unavailable),
        // No other error is an answer of the authentication or the authorization of a read.
        _ => return build(ErrorReason::Internal, Code::Internal, None, Retryable::Unknown),
    };
    build(reason, code, None, error.retryable())
}

/// The status of an error of the reader.
#[must_use]
pub fn from_read_error(error: &UsageReadError) -> Status {
    match error {
        UsageReadError::Unavailable => usage_status(ErrorReason::StoreUnavailable, Code::Unavailable, None, true),
        UsageReadError::TooSlow => usage_status(ErrorReason::StoreUnavailable, Code::Unavailable, None, false),
        UsageReadError::InvalidData => build(ErrorReason::Internal, Code::Internal, None, Retryable::Unknown),
        // The checks of the request refuse each such value, so this is a value that they let through.
        UsageReadError::InvalidInput => invalid_field(InvalidField("filter")),
        UsageReadError::FilterNotPossible => invalid_field(InvalidField("filter.model_name")),
    }
}

#[cfg(test)]
mod tests {
    use paigasus_observability::correlation::RequestIds;
    use uuid::Uuid;

    use super::*;

    /// `(code, reason, metadata)` of a status. The domain is checked here.
    fn parts(status: &Status) -> (Code, String, HashMap<String, String>) {
        let info = status.get_details_error_info().expect("an ErrorInfo");
        assert_eq!(info.domain, "gateway.paigasus.io");
        (status.code(), info.reason, info.metadata)
    }

    fn check(status: &Status, code: Code, reason: &str, retryable: &str) {
        let (got_code, got_reason, metadata) = parts(status);
        assert_eq!((got_code, got_reason.as_str(), metadata["retryable"].as_str()), (code, reason, retryable), "{status:?}");
        assert!(!status.message().is_empty());
    }

    #[test]
    fn a_read_error_maps_to_its_status() {
        for (error, code, reason, retryable) in [
            (UsageReadError::Unavailable, Code::Unavailable, "store-unavailable", "true"),
            (UsageReadError::TooSlow, Code::Unavailable, "store-unavailable", "false"),
            (UsageReadError::InvalidData, Code::Internal, "internal", "unknown"),
            (UsageReadError::InvalidInput, Code::InvalidArgument, "usage-request-invalid", "false"),
            (UsageReadError::FilterNotPossible, Code::InvalidArgument, "usage-request-invalid", "false"),
        ] {
            check(&from_read_error(&error), code, reason, retryable);
        }
        assert_eq!(from_read_error(&UsageReadError::TooSlow).message(), TOO_SLOW);
        assert_ne!(from_read_error(&UsageReadError::Unavailable).message(), TOO_SLOW);
        assert_eq!(parts(&from_read_error(&UsageReadError::InvalidInput)).2["field"], "filter");
        assert_eq!(parts(&from_read_error(&UsageReadError::FilterNotPossible)).2["field"], "filter.model_name");
        assert_eq!(parts(&invalid_field(InvalidField("since"))).2["field"], "since");
    }

    #[test]
    fn a_gateway_error_maps_to_its_status() {
        for (error, code, reason) in [
            (GatewayError::MissingBearer, Code::Unauthenticated, "missing-authorization"),
            (GatewayError::InvalidCredential, Code::Unauthenticated, "invalid-api-key"),
            (GatewayError::UsageDpopUnsupported, Code::Unauthenticated, "usage-dpop-unsupported"),
            (GatewayError::AuthzDenied, Code::PermissionDenied, "insufficient-permissions"),
            (GatewayError::UsageScopeOutsideKey, Code::PermissionDenied, "insufficient-permissions"),
            (GatewayError::RateLimited { retry_after_secs: 3 }, Code::ResourceExhausted, "rate-limited"),
            (GatewayError::IamUnavailable, Code::Unavailable, "iam-unavailable"),
            (GatewayError::Internal, Code::Internal, "internal"),
            (GatewayError::MissingScope, Code::Internal, "internal"),
        ] {
            let status = from_gateway_error(&error);
            let (got_code, got_reason, _) = parts(&status);
            assert_eq!((got_code, got_reason.as_str()), (code, reason), "{error:?}");
        }
        // A key outside its scope and a missing right give the same answer.
        let (outside, denied) = (from_gateway_error(&GatewayError::UsageScopeOutsideKey), from_gateway_error(&GatewayError::AuthzDenied));
        assert_eq!((outside.message(), parts(&outside).2), (denied.message(), parts(&denied).2));
    }

    #[tokio::test]
    async fn the_ids_of_the_request_are_in_the_metadata() {
        let ids = RequestIds {
            request_id: Uuid::from_u128(1),
            correlation_id: Uuid::from_u128(2),
        };
        let status = paigasus_observability::correlation::scope_for_test(ids, async { from_read_error(&UsageReadError::Unavailable) }).await;
        let metadata = parts(&status).2;
        assert_eq!(metadata["retryable"], "true");
        assert_eq!(metadata["request_id"], ids.request_id.to_string());
        assert_eq!(metadata["correlation_id"], ids.correlation_id.to_string());
        assert!(!metadata.contains_key("field"));
        assert_eq!(parts(&from_read_error(&UsageReadError::Unavailable)).2.len(), 1, "no ids outside a request");
    }

    #[test]
    fn every_usage_reason_is_in_the_registry_and_in_the_gateway_range() {
        for (reason, number) in [
            (ErrorReason::UsageRequestInvalid, 338),
            (ErrorReason::UsageRecordNotFound, 339),
            (ErrorReason::UsageDpopUnsupported, 340),
        ] {
            assert_eq!(reason as i32, number);
            let wire = reason.as_wire_reason().expect("a registered reason");
            assert!(wire.starts_with("usage-"));
            let status = usage_status(reason, Code::Internal, None, false);
            assert_eq!(parts(&status).1, wire);
            assert_ne!(
                status.message(),
                usage_status(ErrorReason::Internal, Code::Internal, None, false).message(),
                "{wire} has its own message"
            );
        }
    }
}
