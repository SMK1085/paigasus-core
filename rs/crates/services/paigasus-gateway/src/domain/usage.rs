// SPDX-License-Identifier: Apache-2.0

//! The usage record of one model request, and the two ports that take it (SMA-1122).
//!
//! One request gives one [`UsageRecord`]. It holds numbers, names of configured things and ids. It
//! holds no prompt, no answer, no tool argument, no key, no e-mail address and no vendor text. The
//! one text that a client controls is the model name, and [`clean_model_name`] bounds it.
//!
//! The kinds `mcp` and `agent` are reserved. This version makes only `model` and `judge` rows.

use std::sync::Arc;
use std::time::SystemTime;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::{Prices, validate_model_name};
use uuid::Uuid;

use super::usage_cost::{CostStatus, CostUsd};

/// The model name of a record whose request had a name that no model can have. The parentheses and
/// the space make it impossible as the name of a model.
const INVALID_MODEL_NAME: &str = "(invalid name)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    /// A request of a user.
    Model,
    /// A call of the tool policy judge, made by the gateway itself.
    Judge,
}

impl UsageKind {
    pub const ALL: [UsageKind; 2] = [UsageKind::Model, UsageKind::Judge];

    pub fn as_str(self) -> &'static str {
        match self {
            UsageKind::Model => "model",
            UsageKind::Judge => "judge",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageOutcome {
    Succeeded,
    UpstreamError,
    GatewayError,
    Cancelled,
    Refused,
}

impl UsageOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            UsageOutcome::Succeeded => "succeeded",
            UsageOutcome::UpstreamError => "upstream_error",
            UsageOutcome::GatewayError => "gateway_error",
            UsageOutcome::Cancelled => "cancelled",
            UsageOutcome::Refused => "refused",
        }
    }
}

/// Where the token numbers of a record come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageSource {
    /// The final usage of the vendor.
    Reported,
    /// The request was sent, and the final usage did not arrive.
    Estimated,
    /// No tokens were used.
    None,
}

impl UsageSource {
    pub fn as_str(self) -> &'static str {
        match self {
            UsageSource::Reported => "reported",
            UsageSource::Estimated => "estimated",
            UsageSource::None => "none",
        }
    }
}

/// Four numbers that do not overlap. `None`: the vendor did not report the number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TokenCounts {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cache_read: Option<u64>,
    pub cache_write: Option<u64>,
}

impl TokenCounts {
    /// OpenAI counts the cached tokens inside the prompt: input = prompt - cached, never below 0.
    pub fn from_openai(prompt: Option<u64>, completion: Option<u64>, cached: Option<u64>) -> Self {
        TokenCounts {
            input: prompt.map(|p| p.saturating_sub(cached.unwrap_or(0))),
            output: completion,
            cache_read: cached,
            cache_write: None,
        }
    }
}

/// One model request, as the store and an export get it. The field names agree with `usage.proto`.
#[derive(Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub id: Uuid,
    pub occurred_at: SystemTime,
    pub kind: UsageKind,
    pub parent_id: Option<Uuid>,
    pub org_id: Uuid,
    pub team_id: Option<Uuid>,
    pub project_id: Option<Uuid>,
    pub principal_prn: Option<String>,
    pub api_key_id: Option<Uuid>,
    pub endpoint: &'static str,
    pub stream: bool,
    pub model_name: String,
    pub model_id: Option<Uuid>,
    pub model_credential_id: Option<Uuid>,
    pub credential_generation: Option<i64>,
    pub provider: Option<&'static str>,
    pub vendor_model: Option<String>,
    pub outcome: UsageOutcome,
    pub http_status: Option<u16>,
    pub error_code: Option<&'static str>,
    pub usage_source: UsageSource,
    pub usage_asked: bool,
    pub tokens: TokenCounts,
    pub prices: Prices,
    pub cost_usd: Option<CostUsd>,
    pub cost_status: CostStatus,
    pub duration_ms: u64,
    pub first_byte_ms: Option<u64>,
    pub request_id: Option<Uuid>,
    pub correlation_id: Option<Uuid>,
    pub team_name: Option<String>,
    pub project_name: Option<String>,
    pub principal_name: Option<String>,
    pub key_prefix: Option<String>,
}

/// Shows the id, the kind and the outcome only, so that no log line can hold a part of a record.
impl std::fmt::Debug for UsageRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsageRecord")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("outcome", &self.outcome)
            .finish_non_exhaustive()
    }
}

/// Takes one record. It never blocks, never fails and never panics.
pub trait UsageSink: Send + Sync {
    fn record(&self, record: UsageRecord);
}

/// Why a backend did not write a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageBackendError {
    /// The backend cannot take the batch now. The same batch goes out again.
    Retry,
    /// The data of the batch is refused. The records go out one by one.
    Rejected,
    /// The credentials of the gateway are refused. The same batch goes out again.
    Refused,
}

/// Records that the store did not get, of one organization in one UTC hour (SMA-1148). The backend
/// knows its own sink name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageLoss {
    pub org_id: Uuid,
    /// The start of the UTC hour of `occurred_at`.
    pub hour: SystemTime,
    pub reason: &'static str,
    pub count: u64,
}

/// The write side of one backend.
#[async_trait]
pub trait UsageBackend: Send + Sync {
    /// Writes one batch, in full or not at all.
    async fn write(&self, batch: &[Arc<UsageRecord>]) -> Result<(), UsageBackendError>;

    /// Adds `losses` to the stored numbers, one time for each `batch`. After an error the caller gives
    /// the same `batch` with the same `losses` again, also when the backend stored them and the answer
    /// was lost. So a backend must not add a `batch` two times. There is no default body, so that each
    /// backend decides what it does with losses.
    async fn write_losses(&self, batch: Uuid, losses: &[UsageLoss]) -> Result<(), UsageBackendError>;
}

/// The longest model name of a record and of the read filter `filter.model_name`, in bytes. A name
/// that the writer keeps must pass the filter, so that a model of the facet list can be selected.
pub const MAX_MODEL_NAME: usize = 128;

/// `judge.model` for a record: no control character, and cut at [`MAX_MODEL_NAME`] bytes on a
/// character boundary. The rule of the model registry does not apply: a judge name can start with
/// `@`. The config has no length limit for the name, so that no gateway stops at a start for it.
#[must_use]
pub fn clean_judge_name(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars().filter(|c| !c.is_control()) {
        if out.len() + c.len_utf8() > MAX_MODEL_NAME {
            break;
        }
        out.push(c);
    }
    out
}

/// The model name of a client. A name that the model registry accepts (ASCII letters, digits and
/// `._:/@-`, a letter or digit first, at most 128 bytes) stays, so that the Logs page can show a
/// wrong name. Of any other text nothing stays: no model can have such a name. The error message
/// `model-not-configured` follows the same rule.
pub fn clean_model_name(name: &str) -> String {
    let name = if validate_model_name(name).is_ok() { name } else { INVALID_MODEL_NAME };
    name.to_owned()
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use super::*;

    fn record() -> UsageRecord {
        UsageRecord {
            id: Uuid::from_u128(1),
            occurred_at: UNIX_EPOCH,
            kind: UsageKind::Model,
            parent_id: None,
            org_id: Uuid::from_u128(2),
            team_id: None,
            project_id: None,
            principal_prn: None,
            api_key_id: None,
            endpoint: "chat_completions",
            stream: false,
            model_name: String::new(),
            model_id: None,
            model_credential_id: None,
            credential_generation: None,
            provider: None,
            vendor_model: None,
            outcome: UsageOutcome::Succeeded,
            http_status: None,
            error_code: None,
            usage_source: UsageSource::None,
            usage_asked: false,
            tokens: TokenCounts::default(),
            prices: Prices::default(),
            cost_usd: None,
            cost_status: CostStatus::NoTokens,
            duration_ms: 0,
            first_byte_ms: None,
            request_id: None,
            correlation_id: None,
            team_name: None,
            project_name: None,
            principal_name: None,
            key_prefix: None,
        }
    }

    #[test]
    fn a_cached_number_above_the_prompt_does_not_underflow() {
        let t = TokenCounts::from_openai(Some(5), Some(1), Some(9));
        assert_eq!(
            t,
            TokenCounts {
                input: Some(0),
                output: Some(1),
                cache_read: Some(9),
                cache_write: None
            }
        );
    }

    #[test]
    fn a_model_name_is_cleaned() {
        for name in ["gpt-4o", "team/Fast_1.5:beta@eu", &"a".repeat(128)] {
            assert_eq!(clean_model_name(name), name);
        }
        for name in [
            "",
            "gpt\n-4\u{7}o",
            "gpt\u{202E}-4o",
            "gpt\u{200B}-4o",
            "=HYPERLINK(1)",
            "@SUM(1)",
            "-gpt",
            "gpt 4o",
            "é",
            &"a".repeat(129),
            &"a".repeat(10 * 1024),
        ] {
            assert_eq!(clean_model_name(name), "(invalid name)", "{name:?}");
        }
    }

    #[test]
    fn debug_hides_the_content() {
        let text = format!(
            "{:?}",
            UsageRecord {
                model_name: "canary".into(),
                principal_name: Some("canary".into()),
                vendor_model: Some("canary".into()),
                ..record()
            }
        );
        assert!(!text.contains("canary"), "{text}");
    }
}
