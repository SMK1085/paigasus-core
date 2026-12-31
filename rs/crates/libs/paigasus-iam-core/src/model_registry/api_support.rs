// SPDX-License-Identifier: Apache-2.0

//! Which OpenAI routes a model supports, and if the gateway asks it for stream usage. IAM, the
//! gateway and the agent host use these rules.

use paigasus_proto::paigasus::iam::v1::ModelApiSupport;

use super::ModelProvider;

/// The OpenAI APIs that a model supports.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum ApiSupport {
    ChatCompletions,
    Responses,
    #[default]
    Both,
}

impl ApiSupport {
    /// The REST and audit text.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatCompletions => "chat_completions",
            Self::Responses => "responses",
            Self::Both => "both",
        }
    }

    /// The inverse of [`ApiSupport::as_str`].
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "chat_completions" => Some(Self::ChatCompletions),
            "responses" => Some(Self::Responses),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub fn allows_chat_completions(self) -> bool {
        matches!(self, Self::ChatCompletions | Self::Both)
    }

    pub fn allows_responses(self) -> bool {
        matches!(self, Self::Responses | Self::Both)
    }
}

/// The value that applies to a model. `None` means that the setting does not apply to the
/// provider. A model with no stored value supports [`ApiSupport::default`].
pub fn effective_api_support(provider: ModelProvider, stored: Option<ApiSupport>) -> Option<ApiSupport> {
    match provider {
        ModelProvider::Anthropic => None,
        ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => Some(stored.unwrap_or_default()),
    }
}

/// The value of `ask_stream_usage` that applies to a model (SMA-1124). It is always `false` for
/// `anthropic`, which reports its usage anyway.
pub fn effective_ask_stream_usage(provider: ModelProvider, stored: bool) -> bool {
    match provider {
        ModelProvider::Anthropic => false,
        ModelProvider::OpenAi | ModelProvider::OpenAiCompatible => stored,
    }
}

/// A `ModelApiSupport` wire value, as read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum WireApiSupport {
    /// `UNSPECIFIED`: the message carries no value.
    NotStored,
    Value(ApiSupport),
    /// A number that this build does not know.
    Unknown(i32),
}

pub fn api_support_from_wire(raw: i32) -> WireApiSupport {
    match ModelApiSupport::try_from(raw) {
        Ok(ModelApiSupport::Unspecified) => WireApiSupport::NotStored,
        Ok(ModelApiSupport::ChatCompletions) => WireApiSupport::Value(ApiSupport::ChatCompletions),
        Ok(ModelApiSupport::Responses) => WireApiSupport::Value(ApiSupport::Responses),
        Ok(ModelApiSupport::Both) => WireApiSupport::Value(ApiSupport::Both),
        Err(_) => WireApiSupport::Unknown(raw),
    }
}

/// The inverse of [`api_support_from_wire`] for a known value.
pub fn api_support_to_wire(value: Option<ApiSupport>) -> i32 {
    let wire = match value {
        None => ModelApiSupport::Unspecified,
        Some(ApiSupport::ChatCompletions) => ModelApiSupport::ChatCompletions,
        Some(ApiSupport::Responses) => ModelApiSupport::Responses,
        Some(ApiSupport::Both) => ModelApiSupport::Both,
    };
    wire as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [ApiSupport; 3] = [ApiSupport::ChatCompletions, ApiSupport::Responses, ApiSupport::Both];

    #[test]
    fn effective_api_support_covers_every_provider_and_stored_value() {
        let stored = [None, Some(ApiSupport::ChatCompletions), Some(ApiSupport::Responses), Some(ApiSupport::Both)];
        for value in stored {
            assert_eq!(effective_api_support(ModelProvider::Anthropic, value), None, "{value:?}");
            for provider in [ModelProvider::OpenAi, ModelProvider::OpenAiCompatible] {
                assert_eq!(effective_api_support(provider, value), Some(value.unwrap_or(ApiSupport::Both)), "{provider:?} {value:?}");
            }
        }
    }

    #[test]
    fn ask_stream_usage_is_never_on_for_anthropic() {
        assert!(!effective_ask_stream_usage(ModelProvider::Anthropic, true));
        assert!(!effective_ask_stream_usage(ModelProvider::Anthropic, false));
        for provider in [ModelProvider::OpenAi, ModelProvider::OpenAiCompatible] {
            assert!(effective_ask_stream_usage(provider, true));
            assert!(!effective_ask_stream_usage(provider, false));
        }
    }

    #[test]
    fn as_str_and_parse_round_trip() {
        for (value, text) in ALL.into_iter().zip(["chat_completions", "responses", "both"]) {
            assert_eq!(value.as_str(), text);
            assert_eq!(ApiSupport::parse(text), Some(value));
        }
    }

    #[test]
    fn parse_refuses_other_text() {
        for text in ["", "BOTH", "unspecified"] {
            assert_eq!(ApiSupport::parse(text), None, "{text:?}");
        }
    }

    #[test]
    fn each_value_allows_only_its_routes() {
        let routes = ALL.map(|v| (v.allows_chat_completions(), v.allows_responses()));
        assert_eq!(routes, [(true, false), (false, true), (true, true)]);
    }

    #[test]
    fn the_default_is_both() {
        assert_eq!(ApiSupport::default(), ApiSupport::Both);
    }

    #[test]
    fn the_wire_read_follows_d12() {
        assert_eq!(api_support_from_wire(0), WireApiSupport::NotStored);
        assert_eq!(api_support_from_wire(1), WireApiSupport::Value(ApiSupport::ChatCompletions));
        assert_eq!(api_support_from_wire(2), WireApiSupport::Value(ApiSupport::Responses));
        assert_eq!(api_support_from_wire(3), WireApiSupport::Value(ApiSupport::Both));
        assert_eq!(api_support_from_wire(99), WireApiSupport::Unknown(99));
        assert_eq!(api_support_from_wire(-1), WireApiSupport::Unknown(-1));
    }

    #[test]
    fn the_wire_write_of_none_is_unspecified() {
        assert_eq!(api_support_to_wire(None), 0);
        assert_eq!(ALL.map(|v| api_support_to_wire(Some(v))), [1, 2, 3]);
    }
}
