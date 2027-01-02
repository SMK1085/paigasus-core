// SPDX-License-Identifier: Apache-2.0

//! The gateway's capability projection — the same shape as IAM's `service_info`, over
//! `GatewayConfig`. `enabled()` is a pure function, so AC 3's descriptor half is a unit test
//! with no `AppState` and no network.

use paigasus_proto::paigasus::common::v1::{Capability, ServiceInfo};

use crate::config::GatewayConfig;

/// The bare service slug, matching the prefix of this service's own capability keys.
pub const SERVICE: &str = "gateway";

/// This build's version — `env!` evaluated in THIS crate, so it is `paigasus-gateway`'s own
/// `Cargo.toml` version (AC 4). A maintainer sets it by hand; release-plz does not process this
/// crate, because its Cargo manifest sets `publish = false` (SMA-658, spec § 3.1).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// `stream_enabled` -> `gateway.chat.stream`.
    pub chat_stream: bool,
    /// `decision_log.export` present -> `gateway.decision.trace`.
    pub decision_trace_export: bool,
    /// SMA-1158: usage on and `grpc_addr` set -> `gateway.usage`. It does not follow the health of
    /// the database: the pages then show an error, and the menu stays.
    pub usage: bool,
}

impl Capabilities {
    #[must_use]
    pub fn from_config(cfg: &GatewayConfig) -> Self {
        Capabilities {
            chat_stream: cfg.stream_enabled,
            decision_trace_export: cfg.decision_log.export.is_some(),
            usage: cfg.usage.enabled && cfg.grpc_addr.is_some(),
        }
    }

    #[must_use]
    pub fn enabled(&self) -> Vec<Capability> {
        let mut out = Vec::new();
        if self.chat_stream {
            out.push(Capability::GatewayChatStream);
        }
        if self.decision_trace_export {
            out.push(Capability::GatewayDecisionTrace);
        }
        if self.usage {
            out.push(Capability::GatewayUsage);
        }
        // SMA-995: the gateway's private key is a required setting, so the test of a stored
        // vendor key is always there.
        out.push(Capability::GatewayCredentialTest);
        out
    }

    #[must_use]
    pub fn descriptor(&self) -> ServiceInfo {
        paigasus_service_info::descriptor(SERVICE, VERSION, &self.enabled())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paigasus_proto::paigasus::common::v1::Capability;

    #[test]
    fn streaming_enabled_advertises_the_capability() {
        assert_eq!(
            Capabilities {
                chat_stream: true,
                decision_trace_export: false,
                usage: false,
            }
            .enabled(),
            vec![Capability::GatewayChatStream, Capability::GatewayCredentialTest]
        );
    }

    /// AC 3 for the gateway: the flag off removes the key. SMA-995: the key of the vendor key
    /// test has no flag.
    #[test]
    fn streaming_disabled_advertises_only_the_credential_test() {
        assert_eq!(
            Capabilities {
                chat_stream: false,
                decision_trace_export: false,
                usage: false,
            }
            .enabled(),
            vec![Capability::GatewayCredentialTest]
        );
        let info = Capabilities {
            chat_stream: false,
            decision_trace_export: false,
            usage: false,
        }
        .descriptor();
        assert_eq!(info.capabilities, ["gateway.credential.test"]);
        assert_eq!(info.service, "gateway");
    }

    #[test]
    fn the_descriptor_names_this_crates_build_version() {
        let info = Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        }
        .descriptor();
        // `env!` expanded HERE, not read back from the module's `VERSION` const — see the
        // identical assertion in paigasus-iam's `service_info` tests for why that distinction
        // is what gives this test content.
        assert_eq!(info.version, env!("CARGO_PKG_VERSION"));
        let core = info.version.split(['-', '+']).next().expect("a version always has a core");
        let parts: Vec<&str> = core.split('.').collect();
        assert_eq!(parts.len(), 3, "version core must be major.minor.patch: {}", info.version);
        assert!(
            parts.iter().all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit())),
            "version core must be numeric: {}",
            info.version
        );
    }

    #[test]
    fn every_advertised_string_is_a_registered_capability_key() {
        for key in &(Capabilities {
            chat_stream: true,
            decision_trace_export: false,
            usage: false,
        })
        .descriptor()
        .capabilities
        {
            assert!(Capability::from_wire_key(key).is_some(), "{key} is not in the registry");
        }
    }

    /// `Capabilities::from_config` has no caller anywhere else in this crate — production
    /// copies `cfg.stream_enabled` onto `AppState.capabilities` in `main.rs` and everything
    /// downstream reads that ONE value, but nothing previously pinned that the projection
    /// itself tracks the config flag. Checked in BOTH directions so a constant-`true` (or
    /// constant-`false`) stub would fail this, not just an inverted one.
    #[test]
    fn from_config_tracks_stream_enabled_in_both_directions() {
        use crate::config::{GatewayConfig, IamClientConfig, MetricsConfig, OpenAiConfig, UpstreamConfig};

        fn cfg(stream_enabled: bool) -> GatewayConfig {
            GatewayConfig {
                http_addr: "127.0.0.1:0".parse().expect("valid addr"),
                grpc_addr: None,
                grpc_tls: None,
                connect_timeout_secs: 10,
                first_byte_timeout_secs: 30,
                stream_idle_timeout_secs: 300,
                max_request_bytes: 1_048_576,
                max_response_bytes: 33_554_432,
                iam: IamClientConfig::default(),
                upstream: UpstreamConfig {
                    openai: OpenAiConfig {
                        base_url: "https://api.openai.com".to_string(),
                        extra_ca_bundle_path: None,
                    },
                    anthropic: None,
                },
                log_level: "info".to_string(),
                metrics: MetricsConfig::default(),
                stream_enabled,
                limits: None,
                dpop: crate::config::GatewayDpopConfig::default(),
                tool_interception: crate::config::ToolInterceptionConfig::default(),
                responses: crate::config::ResponsesConfig::default(),
                messages: crate::config::MessagesConfig::default(),
                tool_policy: crate::config::ToolPolicyConfig::default(),
                decision_log: crate::config::DecisionLogConfig::default(),
                tool_history: None,
                agent_screen: crate::config::AgentScreenConfig::default(),
                mcp: crate::config::McpConfig::default(),
                model_credentials: crate::config::ModelCredentialsConfig::default(),
                models: crate::config::ModelsConfig::default(),
                iam_events: crate::config::IamEventsConfig::default(),
                agents: crate::config::AgentsConfig::default(),
                usage: crate::config::UsageConfig::default(),
            }
        }

        assert!(Capabilities::from_config(&cfg(true)).chat_stream, "true must track true");
        assert!(!Capabilities::from_config(&cfg(false)).chat_stream, "false must track false");

        let mut with_export = cfg(false);
        assert!(!Capabilities::from_config(&with_export).decision_trace_export, "no table, no flag");
        with_export.decision_log.export = Some(crate::config::DecisionExportConfig {
            url: secrecy::SecretString::from("nats://n:4222".to_string()),
            creds_file: "c".to_string(),
            ca_file: None,
            max_events: 1,
            max_range_days: 1,
            max_concurrent: 1,
            timeout_secs: 1,
        });
        assert!(Capabilities::from_config(&with_export).decision_trace_export, "a table sets the flag");
    }

    /// SMA-1158: usage on, and a listener that serves the reads.
    #[test]
    fn usage_is_advertised_only_with_a_listener() {
        let iam = "[iam]\ngrpc_addr = \"http://127.0.0.1:1\"\nservice_credential_file = \"f\"\ntls = { mode = \"loopback_insecure\" }";
        let toml = |usage: &str, top: &str| format!("{top}\n[upstream.openai]\nbase_url = \"https://api.openai.com\"\n{iam}\n{usage}");
        let on = "[usage]\nenabled = true\n[usage.store]\nkind = \"postgres\"\ndatabase_url = \"postgres://u:p@127.0.0.1/usage\"\n";
        let address = "grpc_addr = \"127.0.0.1:8089\"";
        for (usage, top, advertised) in [(on, address, true), (on, "", false), ("", address, false), ("", "", false)] {
            let cfg: GatewayConfig = figment::Figment::from(figment::providers::Serialized::defaults(serde_json::json!({
                "http_addr": "127.0.0.1:0",
                "connect_timeout_secs": 10,
                "first_byte_timeout_secs": 30,
                "stream_idle_timeout_secs": 300,
                "max_request_bytes": 1024,
                "max_response_bytes": 1024,
                "log_level": "info",
                "stream_enabled": true,
                "metrics": { "enabled": false, "addr": null },
            })))
            .merge(<figment::providers::Toml as figment::providers::Format>::string(&toml(usage, top)))
            .extract()
            .expect("a config");
            let capabilities = Capabilities::from_config(&cfg);
            assert_eq!(capabilities.usage, advertised, "{usage} {top}");
            assert_eq!(capabilities.enabled().contains(&Capability::GatewayUsage), advertised);
            // SMA-1179: the two export calls are stubs, so the capability is never there.
            assert!(!capabilities.enabled().contains(&Capability::GatewayUsageExport), "{usage} {top}");
        }
    }

    #[test]
    fn the_export_flag_advertises_gateway_decision_trace() {
        let caps = Capabilities {
            chat_stream: false,
            decision_trace_export: true,
            usage: false,
        };
        assert_eq!(caps.enabled(), vec![Capability::GatewayDecisionTrace, Capability::GatewayCredentialTest]);
        let both = Capabilities {
            chat_stream: true,
            decision_trace_export: true,
            usage: false,
        };
        assert_eq!(both.enabled(), vec![Capability::GatewayChatStream, Capability::GatewayDecisionTrace, Capability::GatewayCredentialTest]);
    }
}
