// SPDX-License-Identifier: Apache-2.0

//! The write-time rules of a channel target (spec §5.4): the webhook URL and the email address.
//!
//! A webhook refusal never says why (no oracle): every refusal is
//! [`AdminError::TargetNotAllowed`], which the transports answer with [`TARGET_NOT_ALLOWED`].
//! The send-time rules for a host name are in the webhook adapter.

use std::net::IpAddr;

use paigasus_agent_host_core::outbox::address::is_global;
use url::{Host, Url};

use crate::application::agents::AdminError;

/// The one text of every target refusal, at write time and at send time.
pub const TARGET_NOT_ALLOWED: &str = "target not allowed or not reachable";

/// The longest email address, in bytes (the path limit of RFC 5321).
const EMAIL_MAX_BYTES: usize = 254;

/// The longest local part of an email address, in bytes (RFC 5321 4.5.3.1.1).
const EMAIL_LOCAL_MAX_BYTES: usize = 64;

/// Parse a webhook target. It must be `https`, with no user info and with a host. An IP literal
/// must pass [`is_global`] unless `allow_private` is set. The `url` crate reads every IPv4 form
/// (`2130706433`, `0x7f.1`, `0177.0.0.1`) as the plain address, so the check sees the real
/// address. A URL that does not parse is refused the same way.
pub fn parse_webhook_target(raw: &str, allow_private: bool) -> Result<Url, AdminError> {
    let url = Url::parse(raw).map_err(|_| AdminError::TargetNotAllowed)?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(AdminError::TargetNotAllowed);
    }
    let ip = match url.host() {
        None | Some(Host::Domain("")) => return Err(AdminError::TargetNotAllowed),
        Some(Host::Domain(_)) => None,
        Some(Host::Ipv4(v4)) => Some(IpAddr::V4(v4)),
        Some(Host::Ipv6(v6)) => Some(IpAddr::V6(v6)),
    };
    if let Some(ip) = ip
        && !allow_private
        && !is_global(ip)
    {
        return Err(AdminError::TargetNotAllowed);
    }
    Ok(url)
}

/// Check the syntax of an email address that an admin sets: one `@`, a local part and a domain
/// that are not empty, a local part of at most 64 bytes, no white space and no control character,
/// at most 254 bytes. The address must also parse as a `lettre` address, the parser of the
/// send, so a target that the send would refuse (for example an empty domain label) is refused
/// here. Every refusal is `InvalidField("target")`.
pub fn parse_email_target(raw: &str) -> Result<String, AdminError> {
    let invalid = AdminError::InvalidField("target");
    if raw.len() > EMAIL_MAX_BYTES || raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid);
    }
    match raw.split_once('@') {
        Some((local, domain)) if !local.is_empty() && local.len() <= EMAIL_LOCAL_MAX_BYTES && !domain.is_empty() && !domain.contains('@') && raw.parse::<lettre::Address>().is_ok() => {
            Ok(raw.to_owned())
        }
        _ => Err(invalid),
    }
}
