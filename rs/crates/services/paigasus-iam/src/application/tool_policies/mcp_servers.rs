// SPDX-License-Identifier: Apache-2.0

//! The MCP server registry of an organization: put, delete and list.
//!
//! **A write.** Authorize, validate, then one transaction: `list_in` (it takes the advisory lock
//! of the organization and `FOR UPDATE` on its rows), the limit and the duplicate checks,
//! `upsert_in` or `delete_in`, one audit entry and one `iam.policy.mcp_servers.changed` event,
//! commit. `upsert_in` and `delete_in` take no lock themselves. So a put must call `list_in`
//! before it checks: else two concurrent puts can both pass the limit.
//!
//! **The URL.** IAM checks the syntax only (spec section 5.1.1). It stores the parsed form
//! (`url::Url::as_str`). The audit entry and the logs show `scheme://host[:port]` only (P-4),
//! because a URL path can identify a private system. The event holds no URL.

use paigasus_iam_core::tool_policy::McpServer;
use paigasus_iam_core::{Action, AuditEntry, AuditOutcome, Clock, IdGenerator};
use paigasus_kernel::Prn;
use paigasus_kernel::tool_policy::{NameGrammar, is_valid_name_part, name_key};
use serde_json::json;
use uuid::Uuid;

use super::{ToolPolicyService, events};
use crate::application::error::TenancyError;

/// The longest URL in bytes, as the caller wrote it and as stored.
pub(crate) const MAX_URL_BYTES: usize = 2048;

/// The longest label in bytes (the catalog grammar of `is_valid_name_part`).
const MAX_LABEL_BYTES: usize = 64;

/// The most bytes of one server in a `GetCompiledToolPoliciesResponse`, with its tag and length.
/// The field numbers are below 16, so each tag is one byte.
pub(crate) const MAX_MCP_SERVER_RECORD_BYTES: usize = {
    // A bool is its tag and one byte. A timestamp holds the seconds (at most 5 bytes up to the
    // year 3058) and the nanoseconds (at most 5 bytes).
    let enabled = 2;
    let timestamp = field_bytes((1 + 5) + (1 + 5));
    field_bytes(field_bytes(MAX_LABEL_BYTES) + field_bytes(MAX_URL_BYTES) + enabled + 2 * timestamp)
};

/// The encoded size of a protobuf field of `len` bytes: a tag of one byte, the length as a varint
/// (7 bits in each byte) and the bytes.
const fn field_bytes(len: usize) -> usize {
    let (mut prefix, mut rest) = (1, len >> 7);
    while rest > 0 {
        prefix += 1;
        rest >>= 7;
    }
    1 + prefix + len
}

/// An accepted put.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutMcpOutcome {
    /// The server as stored.
    pub server: McpServer,
    /// `true` when the label was new.
    pub created: bool,
    /// `true` when an existing label got another URL.
    pub url_changed: bool,
}

/// Checks the label grammar `[A-Za-z0-9_-]{1,64}` (the namespace grammar of the catalog) and
/// returns the label key: `name_key(label)`, the label in lower case.
pub(crate) fn validate_label(label: &str) -> Result<String, TenancyError> {
    if !is_valid_name_part(label, NameGrammar::Catalog) {
        return Err(TenancyError::McpServerLabelInvalid);
    }
    Ok(name_key(label))
}

/// Checks the URL rules of spec section 5.1.1: scheme `https` or `http`, a host, no user info, no
/// query, no fragment, at most 2048 bytes. Returns the parsed URL; its `as_str()` is the stored
/// form.
///
/// The checks on the raw text close gaps of the parser. The parser drops an empty query (`?`) and
/// an empty fragment (`#`). It removes tabs and newlines, and it trims spaces. For `http` and
/// `https` it also accepts `https:///x` and `http:h/x` and reads a host from them. An IPv6 zone id
/// (`%25eth0`) fails the parse.
pub(crate) fn validate_url(raw: &str) -> Result<url::Url, TenancyError> {
    let invalid = |reason: &'static str| TenancyError::McpServerUrlInvalid { reason };
    if raw.len() > MAX_URL_BYTES {
        return Err(invalid("the URL is longer than 2048 bytes"));
    }
    if raw.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid("the URL holds a space or a control character"));
    }
    if raw.contains('?') {
        return Err(invalid("the URL has a query"));
    }
    if raw.contains('#') {
        return Err(invalid("the URL has a fragment"));
    }
    let u = url::Url::parse(raw).map_err(|_| invalid("the URL does not parse"))?;
    if !matches!(u.scheme(), "https" | "http") {
        return Err(invalid("the scheme must be https or http"));
    }
    // The text must be `<scheme>://<authority>...` with an authority that is not empty.
    let authority = raw.split_once("://").map(|(_, rest)| rest.split('/').next().unwrap_or(""));
    if !authority.is_some_and(|a| !a.is_empty()) || u.host().is_none() {
        return Err(invalid("the URL has no host"));
    }
    if !u.username().is_empty() || u.password().is_some() || authority.is_some_and(|a| a.contains('@')) {
        return Err(invalid("the URL has user info"));
    }
    if u.as_str().len() > MAX_URL_BYTES {
        return Err(invalid("the URL is longer than 2048 bytes"));
    }
    Ok(u)
}

/// The URL for the audit entry and the logs: `scheme://host[:port]` (P-4). For a URL that passed
/// [`validate_url`] this equals `redact_url` of `paigasus-agent-host-core/src/outbox/address.rs`
/// applied to the stored form.
pub(crate) fn audit_url(u: &url::Url) -> String {
    let host = u.host_str().unwrap_or("");
    match u.port() {
        Some(port) => format!("{}://{host}:{port}", u.scheme()),
        None => format!("{}://{host}", u.scheme()),
    }
}

impl<I: IdGenerator, C: Clock> ToolPolicyService<I, C> {
    /// Adds a server, or changes the URL and the enabled flag of the server with the same label.
    /// Authorized as `ManageMcpServers` at the organization.
    ///
    /// The same label key with another spelling of the label is `mcp-server-duplicate-label`. A
    /// new label when the organization holds `max_mcp_servers` servers is
    /// `mcp-server-limit-exceeded`. An update of an existing label is allowed at the limit.
    pub async fn put_mcp_server(&self, actor: &Prn, org: Uuid, label: &str, url: &str, enabled: bool) -> Result<PutMcpOutcome, TenancyError> {
        let org_prn = self.authorize_org(actor, org, Action::ManageMcpServers).await?;
        let label_key = validate_label(label)?;
        let parsed = validate_url(url)?;
        let stored_url = parsed.as_str().to_owned();

        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // The lock first: the checks below must see every committed row of a concurrent put.
        let current = self.mcp.list_in(&*tx, org).await?;
        // Read the time after the lock. A concurrent put that committed first then has an earlier
        // time, so `updated_at` is never before the `created_at` that it wrote.
        let now = self.clock.now();
        let existing = current.iter().find(|s| s.label_key == label_key);
        match existing {
            Some(s) if s.label != label => return Err(TenancyError::McpServerDuplicateLabel),
            None if current.len() >= self.limits.max_mcp_servers => return Err(TenancyError::McpServerLimitExceeded),
            _ => {}
        }
        let created = existing.is_none();
        let url_changed = existing.is_some_and(|s| s.url != stored_url);
        let server = McpServer {
            label: label.to_owned(),
            label_key,
            url: stored_url,
            enabled,
            created_at: existing.map_or(now, |s| s.created_at),
            updated_at: now,
        };
        self.mcp.upsert_in(&*tx, org, &server).await?;
        let detail = json!({"label": label, "url": audit_url(&parsed), "enabled": enabled, "created": created, "url_changed": url_changed});
        self.record_mcp_write(&*tx, actor, &org_prn, org, "PutMcpServer", detail, corr, now).await?;
        tx.commit().await?;
        Ok(PutMcpOutcome { server, created, url_changed })
    }

    /// Removes the server with the label key of `label`. `Ok(false)` when no such server exists;
    /// then nothing is written. The audit entry names the stored label. Authorized as
    /// `ManageMcpServers` at the organization.
    pub async fn delete_mcp_server(&self, actor: &Prn, org: Uuid, label: &str) -> Result<bool, TenancyError> {
        let org_prn = self.authorize_org(actor, org, Action::ManageMcpServers).await?;
        let label_key = validate_label(label)?;
        let now = self.clock.now();
        let corr = self.ids.new_correlation_id();
        let tx = self.uow.begin().await?;
        // Lock and list, as a put does. The audit entry names the stored label, not the
        // caller's spelling.
        let current = self.mcp.list_in(&*tx, org).await?;
        let Some(stored) = current.into_iter().find(|s| s.label_key == label_key) else {
            // Nothing to delete: drop the transaction, with no audit entry and no event.
            return Ok(false);
        };
        if !self.mcp.delete_in(&*tx, org, &label_key).await? {
            return Ok(false);
        }
        self.record_mcp_write(&*tx, actor, &org_prn, org, "DeleteMcpServer", json!({"label": stored.label}), corr, now).await?;
        tx.commit().await?;
        Ok(true)
    }

    /// Every server of the organization, disabled ones included, sorted by label key.
    /// Authorized as `ReadMcpServers` at the organization.
    pub async fn list_mcp_servers(&self, actor: &Prn, org: Uuid) -> Result<Vec<McpServer>, TenancyError> {
        self.authorize_org(actor, org, Action::ReadMcpServers).await?;
        Ok(self.mcp.list(org).await?)
    }

    /// The audit entry and the event of one registry write, with one correlation id.
    #[allow(clippy::too_many_arguments)]
    async fn record_mcp_write(
        &self,
        tx: &dyn paigasus_iam_core::Transaction,
        actor: &Prn,
        org_prn: &Prn,
        org: Uuid,
        action: &str,
        detail: serde_json::Value,
        corr: Uuid,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Result<(), TenancyError> {
        self.outbox.enqueue(tx, &events::mcp_servers_changed(&*self.ids, corr, actor, org_prn, org, now)).await?;
        let entry = AuditEntry {
            id: self.ids.new_audit_id(),
            occurred_at: now,
            actor_prn: Some(actor.canonical()),
            action: action.to_owned(),
            resource_prn: Some(org_prn.canonical()),
            outcome: AuditOutcome::Committed,
            determining_policies: vec![],
            detail,
            correlation_id: Some(corr),
        };
        self.audit.record(tx, &entry).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::tool_policies::tests::{Harness, MAX_MCP_SERVERS, bare_harness, harness};
    use paigasus_iam_core::{Action, EventType};

    /// A harness whose actor holds both registry actions and `ReadCompiledToolPolicies`.
    fn mcp_harness() -> Harness {
        let h = harness();
        for action in [Action::ManageMcpServers, Action::ReadMcpServers, Action::ReadCompiledToolPolicies] {
            h.authz.allow(action, &h.org_prn);
        }
        h
    }

    async fn put(h: &Harness, label: &str, url: &str, enabled: bool) -> Result<PutMcpOutcome, TenancyError> {
        h.svc.put_mcp_server(&h.actor, h.org, label, url, enabled).await
    }

    fn url_invalid(raw: &str) -> bool {
        matches!(validate_url(raw), Err(TenancyError::McpServerUrlInvalid { .. }))
    }

    #[test]
    fn the_record_bound_is_the_size_of_the_largest_server() {
        use paigasus_proto::paigasus::iam::v1 as pb;
        use prost::Message;

        let label = "a".repeat(MAX_LABEL_BYTES);
        validate_label(&label).expect("the longest label");
        validate_label(&format!("{label}a")).expect_err("one byte more");
        let at = prost_types::Timestamp {
            seconds: (1 << 35) - 1,
            nanos: 999_999_999,
        };
        let url = format!("https://h/{}", "a".repeat(MAX_URL_BYTES - "https://h/".len()));
        validate_url(&url).expect("the longest URL");
        let server = pb::McpServer {
            label,
            url,
            enabled: true,
            created_at: Some(at),
            updated_at: Some(at),
        };
        let response = |servers: usize| pb::GetCompiledToolPoliciesResponse {
            mcp_servers: vec![server.clone(); servers],
            ..Default::default()
        };
        assert_eq!(response(3).encoded_len(), 3 * MAX_MCP_SERVER_RECORD_BYTES);
    }

    #[test]
    fn url_rules_cover_empty_query_and_ipv6() {
        for ok in ["https://mcp.example.com/mcp", "http://10.0.0.5:8080/x", "https://[2001:db8::1]:8443/mcp"] {
            assert!(validate_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "ftp://h/x",
            "https://u:p@h/x",
            "https://h/x?a=1",
            "http://h:8080/mcp?",
            "https://h/x#f",
            "https:///x",
            "https://[fe80::1%25eth0]/x",
            &format!("https://h/{}", "a".repeat(2040)),
        ] {
            assert!(url_invalid(bad), "{bad}");
        }
    }

    /// More cases of the URL rules: user info with no password, an empty fragment, no `//`, a
    /// text that the parser would trim or clean, and the 2048-byte boundary.
    #[test]
    fn url_rules_cover_the_edges() {
        for bad in [
            "https://u@h/x",
            "https://@h/x",
            "https://h/x#",
            "http:h/x",
            "https:/h/x",
            " https://h/x",
            "https://h/x ",
            "https://h/\tx",
            "https://h/\nx",
            "mailto:a@h",
            "",
            "h/x",
        ] {
            assert!(url_invalid(bad), "{bad:?}");
        }
        let at_limit = format!("https://h/{}", "a".repeat(2048 - "https://h/".len()));
        assert_eq!(at_limit.len(), 2048);
        assert!(validate_url(&at_limit).is_ok());
        assert!(url_invalid(&format!("{at_limit}a")));
    }

    /// The stored URL is the parsed form: lower-case scheme and host, no default port.
    #[test]
    fn the_stored_url_is_the_parsed_form() {
        assert_eq!(validate_url("HTTPS://MCP.Example.com:443/mcp").unwrap().as_str(), "https://mcp.example.com/mcp");
        assert_eq!(validate_url("http://10.0.0.5:8080/x").unwrap().as_str(), "http://10.0.0.5:8080/x");
    }

    /// The URL error never holds the URL, because a refused URL can hold a secret.
    #[test]
    fn the_url_error_does_not_echo_the_url() {
        let err = validate_url("https://u:hunter2@h/x?token=s3cret").unwrap_err();
        let text = err.to_string();
        assert!(!text.contains("hunter2") && !text.contains("s3cret"), "{text}");
    }

    /// P-4: `scheme://host[:port]`, which equals `redact_url` of
    /// `paigasus-agent-host-core/src/outbox/address.rs` on these fixtures.
    #[test]
    fn audit_url_matches_the_redact_url_rule() {
        for (raw, want) in [
            ("https://mcp.example.com/secret/path", "https://mcp.example.com"),
            ("http://10.0.0.5:8080/x", "http://10.0.0.5:8080"),
            ("https://[2001:db8::1]:8443/mcp", "https://[2001:db8::1]:8443"),
            ("https://mcp.example.com", "https://mcp.example.com"),
        ] {
            assert_eq!(audit_url(&validate_url(raw).unwrap()), want, "{raw}");
        }
    }

    #[test]
    fn the_label_rules_and_the_label_key() {
        assert_eq!(validate_label("GitHub_mcp-1").unwrap(), "github_mcp-1");
        assert_eq!(validate_label(&"a".repeat(64)).unwrap(), "a".repeat(64));
        for bad in ["", "a.b", "a b", "é", &"a".repeat(65)] {
            assert_eq!(validate_label(bad), Err(TenancyError::McpServerLabelInvalid), "{bad:?}");
        }
    }

    #[test]
    fn the_event_wire_name_round_trips() {
        assert_eq!(EventType::parse("iam.policy.mcp_servers.changed"), Some(EventType::McpServersChanged));
        assert_eq!(EventType::McpServersChanged.as_wire(), "iam.policy.mcp_servers.changed");
    }

    #[tokio::test]
    async fn a_put_writes_an_audit_entry_and_one_event_in_one_transaction() {
        let h = mcp_harness();
        let got = put(&h, "github", "https://mcp.example.com/secret/path", true).await.unwrap();
        assert!(got.created && !got.url_changed);
        assert_eq!(got.server.label_key, "github");
        assert_eq!(got.server.url, "https://mcp.example.com/secret/path");
        assert_eq!(h.uow.commits(), 1);

        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 1);
        assert_eq!(audit[0].action, "PutMcpServer");
        assert_eq!(audit[0].resource_prn.as_deref(), Some(h.org_prn.canonical().as_str()));
        assert_eq!(
            audit[0].detail,
            serde_json::json!({"label": "github", "url": "https://mcp.example.com", "enabled": true, "created": true, "url_changed": false})
        );

        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].event_type, EventType::McpServersChanged);
        assert_eq!(events[0].payload, serde_json::json!({"org_id": h.org.to_string()}));
        assert_eq!(events[0].correlation_id, audit[0].correlation_id, "the event and the audit entry share one correlation id");
        assert_eq!(events[0].actor_prn.as_deref(), Some(h.actor.canonical().as_str()));
    }

    /// The write takes the org lock first: `list_in` comes before `upsert_in`, and the unlocked
    /// `list` is not used. The Postgres test `a_put_waits_for_the_org_lock_and_then_sees_the_limit`
    /// pins the same order against real locks.
    #[tokio::test]
    async fn a_put_lists_under_the_lock_before_it_writes() {
        let h = mcp_harness();
        put(&h, "github", "https://mcp.example.com/mcp", true).await.unwrap();
        assert_eq!(h.mcp.calls(), ["list_in", "upsert_in"]);
    }

    #[tokio::test]
    async fn a_url_change_is_marked_in_the_audit_detail() {
        let h = mcp_harness();
        put(&h, "github", "https://a.example.com/mcp", true).await.unwrap();
        let again = put(&h, "github", "https://a.example.com/mcp", false).await.unwrap();
        assert!(!again.created && !again.url_changed, "the same URL is not a change");
        let changed = put(&h, "github", "https://b.example.com/mcp", true).await.unwrap();
        assert!(!changed.created && changed.url_changed);
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 3);
        assert_eq!(audit[2].detail["url_changed"], true);
        assert_eq!(audit[2].detail["created"], false);
        assert_eq!(audit[2].detail["url"], "https://b.example.com");
        assert_eq!(h.outbox.0.lock().unwrap().len(), 3);
    }

    #[tokio::test]
    async fn a_case_variant_label_is_a_duplicate() {
        let h = mcp_harness();
        put(&h, "github", "https://a.example.com/mcp", true).await.unwrap();
        assert_eq!(put(&h, "GitHub", "https://b.example.com/mcp", true).await, Err(TenancyError::McpServerDuplicateLabel));
        assert_eq!(h.audit.0.lock().unwrap().len(), 1, "a refused put writes no audit entry");
        assert_eq!(h.outbox.0.lock().unwrap().len(), 1, "a refused put enqueues no event");
        assert_eq!(h.svc.list_mcp_servers(&h.actor, h.org).await.unwrap()[0].url, "https://a.example.com/mcp");
    }

    #[tokio::test]
    async fn the_fifty_first_server_is_refused() {
        assert_eq!(MAX_MCP_SERVERS, 50);
        let h = mcp_harness();
        for i in 0..MAX_MCP_SERVERS {
            put(&h, &format!("s{i}"), "https://mcp.example.com/mcp", true).await.unwrap();
        }
        assert_eq!(put(&h, "s50", "https://mcp.example.com/mcp", true).await, Err(TenancyError::McpServerLimitExceeded));
        let updated = put(&h, "s7", "https://other.example.com/mcp", false).await.unwrap();
        assert!(!updated.created && updated.url_changed, "an update of an existing label at the limit is allowed");
        assert_eq!(h.svc.list_mcp_servers(&h.actor, h.org).await.unwrap().len(), MAX_MCP_SERVERS);
        assert_eq!(h.audit.0.lock().unwrap().len(), MAX_MCP_SERVERS + 1);
    }

    #[tokio::test]
    async fn deleting_an_absent_label_writes_nothing() {
        let h = mcp_harness();
        assert_eq!(h.svc.delete_mcp_server(&h.actor, h.org, "absent").await, Ok(false));
        assert!(h.audit.0.lock().unwrap().is_empty());
        assert!(h.outbox.0.lock().unwrap().is_empty());
        assert_eq!(h.uow.commits(), 0);
    }

    #[tokio::test]
    async fn deleting_a_label_writes_an_audit_entry_and_one_event() {
        let h = mcp_harness();
        put(&h, "github", "https://a.example.com/mcp", true).await.unwrap();
        assert_eq!(h.svc.delete_mcp_server(&h.actor, h.org, "GitHub").await, Ok(true), "the delete matches the label key");
        assert_eq!(h.mcp.calls()[2..], ["list_in", "delete_in"], "the delete locks and lists first");
        assert!(h.svc.list_mcp_servers(&h.actor, h.org).await.unwrap().is_empty());
        let audit = h.audit.0.lock().unwrap().clone();
        assert_eq!(audit.len(), 2);
        assert_eq!(audit[1].action, "DeleteMcpServer");
        assert_eq!(audit[1].detail, serde_json::json!({"label": "github"}), "the audit entry names the stored label");
        let events = h.outbox.0.lock().unwrap().clone();
        assert_eq!(events.len(), 2);
        assert_eq!(events[1].event_type, EventType::McpServersChanged);
        assert_eq!(events[1].correlation_id, audit[1].correlation_id);
        assert_eq!(h.uow.commits(), 2);
    }

    #[tokio::test]
    async fn an_invalid_label_or_url_writes_nothing() {
        let h = mcp_harness();
        assert_eq!(put(&h, "a.b", "https://a.example.com/mcp", true).await, Err(TenancyError::McpServerLabelInvalid));
        assert!(matches!(put(&h, "ok", "https://a.example.com/mcp?k=v", true).await, Err(TenancyError::McpServerUrlInvalid { .. })));
        assert_eq!(h.svc.delete_mcp_server(&h.actor, h.org, "a.b").await, Err(TenancyError::McpServerLabelInvalid));
        assert!(h.mcp.calls().is_empty());
        assert!(h.audit.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn an_org_member_cannot_list_servers() {
        let h = bare_harness();
        // An org member reads tool policies, but does not hold the registry actions.
        h.authz.allow(Action::ReadToolPolicies, &h.org_prn);
        assert_eq!(h.svc.list_mcp_servers(&h.actor, h.org).await, Err(TenancyError::Forbidden));
        assert_eq!(put(&h, "github", "https://a.example.com/mcp", true).await, Err(TenancyError::Forbidden));
        assert_eq!(h.svc.delete_mcp_server(&h.actor, h.org, "github").await, Err(TenancyError::Forbidden));
        assert!(h.mcp.calls().is_empty());
    }

    /// `ReadMcpServers` alone lists, and does not write.
    #[tokio::test]
    async fn the_read_action_does_not_write() {
        let h = bare_harness();
        h.authz.allow(Action::ReadMcpServers, &h.org_prn);
        assert_eq!(h.svc.list_mcp_servers(&h.actor, h.org).await, Ok(vec![]));
        assert_eq!(put(&h, "github", "https://a.example.com/mcp", true).await, Err(TenancyError::Forbidden));
    }

    #[tokio::test]
    async fn get_compiled_returns_only_enabled_servers() {
        let h = mcp_harness();
        put(&h, "github", "https://a.example.com/mcp", true).await.unwrap();
        put(&h, "jira", "https://b.example.com/mcp", false).await.unwrap();
        let got = h.svc.get_compiled(&h.actor, h.org, None).await.unwrap();
        assert_eq!(got.mcp_servers.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["github"]);
        assert_eq!(h.svc.list_mcp_servers(&h.actor, h.org).await.unwrap().len(), 2, "the list shows disabled servers too");
    }
}
