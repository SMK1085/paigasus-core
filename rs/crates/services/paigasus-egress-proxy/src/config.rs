// SPDX-License-Identifier: Apache-2.0

//! The sidecar configuration (spec §9.5): the defaults, then `egress-proxy.toml`, then the
//! `EGRESS_PROXY_` environment (`__` separates a nested key). The egress keys are flat, like
//! `worker_uid` (spec delta 3).

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use figment::Figment;
use figment::providers::{Env, Format as _, Serialized, Toml};
use http::HeaderName;
use ipnet::IpNet;
use paigasus_egress_core::{HostPattern, parse_domain_pattern};
use serde::{Deserialize, Serialize};

/// A connection URL that can hold a password. `Debug` prints a fixed placeholder. Read the real
/// value with [`RedactedUrl::as_str`].
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct RedactedUrl(String);

impl RedactedUrl {
    /// The real URL, for a connection constructor. Never log the result.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RedactedUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RedactedUrl(<redacted>)")
    }
}

/// The key-encryption keys.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VaultConfig {
    /// One file per key, 32 raw bytes each.
    pub key_files: Vec<PathBuf>,
    /// The hex id of the key that new seals use.
    pub primary_key_id: String,
}

/// The sidecar configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub database_url: RedactedUrl,
    pub vault: VaultConfig,
    /// The control socket. The directory is shared with the agent host, not with the sandbox.
    pub control_socket: PathBuf,
    /// The directory of the per-run proxy sockets.
    pub runs_dir: PathBuf,
    /// The uid of the agent-host worker: the only peer that the control socket accepts.
    pub worker_uid: u32,
    /// Health and metrics.
    pub http_addr: SocketAddr,
    pub log_level: String,
    /// The egress domains that the operator allows. An agent may use only a domain that one of
    /// these entries covers (`example.com` or `*.example.com`, port 443).
    pub allow_domains: Vec<String>,
    /// The upstream ports that a request may reach.
    pub allowed_ports: Vec<u16>,
    /// The private ranges that a credential may reach.
    pub allow_private_cidrs: Vec<IpNet>,
    /// The ranges that no request may reach, whatever a credential says.
    pub deny_cidrs: Vec<IpNet>,
    /// The header names that the sidecar removes from every request, on top of the fixed list.
    pub strip_headers: Vec<String>,
    /// The runs that the sidecar serves at one time.
    pub max_runs: u32,
    /// The open `CONNECT` tunnels of one run.
    pub max_connections_per_run: u32,
}

/// The validated egress limits, in the types that the proxy uses.
#[derive(Debug, Clone)]
pub struct EgressLimits {
    pub allow_domains: Vec<HostPattern>,
    pub allowed_ports: Vec<u16>,
    pub allow_private_cidrs: Vec<IpNet>,
    pub deny_cidrs: Vec<IpNet>,
    pub strip_headers: Vec<HeaderName>,
    pub max_runs: usize,
    pub max_connections_per_run: usize,
}

/// The longest `runs_dir` in bytes. A Unix socket path holds at most 107 bytes, and
/// `<runs_dir>/<uuid>.sock` adds 42.
pub const MAX_RUNS_DIR_BYTES: usize = 65;

/// A rule that the loaded configuration breaks. Each variant names the field only.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("vault.key_files must not be empty")]
    NoKeyFiles,
    #[error("{0} must be an absolute path")]
    NotAbsolute(&'static str),
    #[error("control_socket must not be inside runs_dir")]
    SocketInRunsDir,
    #[error("{0} must not hold a `..` component")]
    ParentComponent(&'static str),
    #[error("{0} must not hold a NUL byte")]
    NulInPath(&'static str),
    #[error("allow_domains entry {0} is not a valid domain pattern")]
    InvalidAllowDomain(usize),
    #[error("allowed_ports must not be empty")]
    NoAllowedPorts,
    #[error("allowed_ports entry {0} is not a valid port")]
    InvalidPort(usize),
    #[error("allowed_ports entry {0} repeats an earlier entry")]
    RepeatedPort(usize),
    #[error("allow_domains is not empty, so allowed_ports must hold 443: an egress domain always uses port 443")]
    EgressDomainsNeed443,
    #[error("strip_headers entry {0} is not a valid header name")]
    InvalidStripHeader(usize),
    #[error("strip_headers entry {0} names paigasus-agent-egress, which the sidecar always sets")]
    StripHeaderIsMarker(usize),
    #[error("max_runs must be between 1 and 4096")]
    MaxRunsRange,
    #[error("max_connections_per_run must be between 1 and 1024")]
    MaxConnectionsRange,
    #[error("runs_dir must be at most 65 bytes, so that a run socket path fits in a Unix socket address")]
    RunsDirTooLong,
}

/// The defaults. The database URL, the vault and the two paths have none: they are required.
#[derive(Serialize)]
struct Defaults {
    worker_uid: u32,
    http_addr: &'static str,
    log_level: &'static str,
    allow_domains: [&'static str; 0],
    allowed_ports: [u16; 1],
    allow_private_cidrs: [&'static str; 0],
    deny_cidrs: [&'static str; 0],
    strip_headers: [&'static str; 0],
    max_runs: u32,
    max_connections_per_run: u32,
}

const DEFAULTS: Defaults = Defaults {
    worker_uid: 65532,
    http_addr: "0.0.0.0:8087",
    log_level: "info",
    allow_domains: [],
    allowed_ports: [443],
    allow_private_cidrs: [],
    deny_cidrs: [],
    strip_headers: [],
    max_runs: 256,
    max_connections_per_run: 64,
};

impl Config {
    fn figment() -> Figment {
        let figment = Figment::from(Serialized::defaults(DEFAULTS)).merge(Toml::file("egress-proxy.toml")).merge(Self::env());
        // `Env` reads a hex id with only digits, or with the form of a float, as a number. So the
        // plain text of the variable wins. Another text, for example a quoted id, stays with `Env`.
        match Env::var("EGRESS_PROXY_VAULT__PRIMARY_KEY_ID") {
            Some(id) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) => figment.merge(("vault.primary_key_id", id)),
            _ => figment,
        }
    }

    /// The `EGRESS_PROXY_` variables. With the `test-harness` feature, `EGRESS_PROXY_TEST_RESOLVE`
    /// is the map of the test resolver (SMA-925, D4), not a config key: `main` reads it, and the
    /// config ignores it. A build without the feature refuses it as an unknown key.
    fn env() -> Env {
        let env = Env::prefixed("EGRESS_PROXY_");
        #[cfg(feature = "test-harness")]
        let env = env.ignore(&["TEST_RESOLVE"]);
        env.split("__")
    }

    // `figment::Error` is large, and clippy flags it in a `Result`. The signature returns it
    // directly, as the agent host does.
    #[allow(clippy::result_large_err)]
    pub fn load() -> Result<Config, figment::Error> {
        Self::figment().extract()
    }

    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.vault.key_files.is_empty() {
            return Err(ConfigError::NoKeyFiles);
        }
        if !self.control_socket.is_absolute() {
            return Err(ConfigError::NotAbsolute("control_socket"));
        }
        if !self.runs_dir.is_absolute() {
            return Err(ConfigError::NotAbsolute("runs_dir"));
        }
        // A Unix socket path is a C string. A NUL byte would cut it short, or the bind would fail.
        for (name, path) in [("control_socket", &self.control_socket), ("runs_dir", &self.runs_dir)] {
            if path.as_os_str().as_encoded_bytes().contains(&0) {
                return Err(ConfigError::NulInPath(name));
            }
        }
        // `starts_with` is lexical. A `..` component could hide the control socket inside
        // `runs_dir`, so both paths must be free of it.
        for (name, path) in [("control_socket", &self.control_socket), ("runs_dir", &self.runs_dir)] {
            if path.components().any(|c| c == std::path::Component::ParentDir) {
                return Err(ConfigError::ParentComponent(name));
            }
        }
        // `starts_with` compares whole path components. `clear_runs_dir` deletes every `*.sock`
        // in `runs_dir`, so the control socket must not live there.
        if self.control_socket.starts_with(&self.runs_dir) {
            return Err(ConfigError::SocketInRunsDir);
        }
        if self.runs_dir.as_os_str().as_encoded_bytes().len() > MAX_RUNS_DIR_BYTES {
            return Err(ConfigError::RunsDirTooLong);
        }
        for (i, entry) in self.allow_domains.iter().enumerate() {
            if parse_domain_pattern(entry).is_err() {
                return Err(ConfigError::InvalidAllowDomain(i));
            }
        }
        if self.allowed_ports.is_empty() {
            return Err(ConfigError::NoAllowedPorts);
        }
        for (i, port) in self.allowed_ports.iter().enumerate() {
            if *port == 0 {
                return Err(ConfigError::InvalidPort(i));
            }
            if self.allowed_ports[..i].contains(port) {
                return Err(ConfigError::RepeatedPort(i));
            }
        }
        // An egress domain always uses port 443. Without 443 the route drops every egress domain,
        // so a start with that setting would hide a dead setting.
        if !self.allow_domains.is_empty() && !self.allowed_ports.contains(&443) {
            return Err(ConfigError::EgressDomainsNeed443);
        }
        for (i, name) in self.strip_headers.iter().enumerate() {
            if HeaderName::from_bytes(name.as_bytes()).is_err() {
                return Err(ConfigError::InvalidStripHeader(i));
            }
            if name.eq_ignore_ascii_case(paigasus_egress_core::AGENT_EGRESS_HEADER) {
                return Err(ConfigError::StripHeaderIsMarker(i));
            }
        }
        if !(1..=4096).contains(&self.max_runs) {
            return Err(ConfigError::MaxRunsRange);
        }
        if !(1..=1024).contains(&self.max_connections_per_run) {
            return Err(ConfigError::MaxConnectionsRange);
        }
        Ok(())
    }

    /// The egress limits in the proxy types. Call it after [`Config::validate`].
    ///
    /// # Panics
    /// Panics when an entry that `validate` accepts does not parse. That is a defect.
    #[must_use]
    pub fn limits(&self) -> EgressLimits {
        EgressLimits {
            allow_domains: self.allow_domains.iter().map(|d| parse_domain_pattern(d).expect("validate checked allow_domains")).collect(),
            allowed_ports: self.allowed_ports.clone(),
            allow_private_cidrs: self.allow_private_cidrs.clone(),
            deny_cidrs: self.deny_cidrs.clone(),
            strip_headers: self
                .strip_headers
                .iter()
                .map(|h| HeaderName::from_bytes(h.as_bytes()).expect("validate checked strip_headers"))
                .collect(),
            max_runs: self.max_runs as usize,
            max_connections_per_run: self.max_connections_per_run as usize,
        }
    }
}

// `figment::Jail::expect_with` fixes its closure error type to `figment::Error`.
#[cfg(test)]
#[allow(clippy::result_large_err)]
mod tests {
    use super::*;

    fn set_required(jail: &mut figment::Jail) {
        jail.set_env("EGRESS_PROXY_DATABASE_URL", "postgres://u:p@localhost/db");
        jail.set_env("EGRESS_PROXY_VAULT__KEY_FILES", "[\"/keys/k1\"]");
        jail.set_env("EGRESS_PROXY_VAULT__PRIMARY_KEY_ID", "66687aadf862bd77");
        jail.set_env("EGRESS_PROXY_CONTROL_SOCKET", "/run/egress/control.sock");
        jail.set_env("EGRESS_PROXY_RUNS_DIR", "/run/egress/runs");
    }

    #[test]
    fn the_defaults_and_env_load() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            let cfg = Config::load()?;
            assert_eq!(cfg.worker_uid, 65532);
            assert_eq!(cfg.http_addr.to_string(), "0.0.0.0:8087");
            assert_eq!(cfg.log_level, "info");
            assert_eq!(cfg.database_url.as_str(), "postgres://u:p@localhost/db");
            assert_eq!(cfg.vault.key_files, vec![PathBuf::from("/keys/k1")]);
            assert_eq!(cfg.vault.primary_key_id, "66687aadf862bd77");
            assert_eq!(cfg.control_socket, PathBuf::from("/run/egress/control.sock"));
            assert_eq!(cfg.runs_dir, PathBuf::from("/run/egress/runs"));
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    /// figment reads an environment value such as `1160556158200987` as a number. A key id is a part
    /// of a hash, so it can have only digits, or look like a float.
    #[test]
    fn a_key_id_that_looks_like_a_number_stays_text() {
        for id in ["1160556158200987", "0000556158200987", "1160556158200e87", "66687aadf862bd77"] {
            figment::Jail::expect_with(|jail| {
                set_required(jail);
                jail.set_env("EGRESS_PROXY_VAULT__PRIMARY_KEY_ID", id);
                assert_eq!(Config::load()?.vault.primary_key_id, id);
                // The quoted form is the workaround for an older version. It must stay valid.
                jail.set_env("EGRESS_PROXY_VAULT__PRIMARY_KEY_ID", format!("\"{id}\""));
                assert_eq!(Config::load()?.vault.primary_key_id, id);
                Ok(())
            });
        }
    }

    #[test]
    fn the_toml_file_is_read_and_the_env_wins() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.create_file("egress-proxy.toml", "log_level = \"debug\"\nworker_uid = 1000\n")?;
            jail.set_env("EGRESS_PROXY_WORKER_UID", "2000");
            let cfg = Config::load()?;
            assert_eq!(cfg.log_level, "debug");
            assert_eq!(cfg.worker_uid, 2000);
            Ok(())
        });
    }

    #[cfg(feature = "test-harness")]
    #[test]
    fn the_test_resolver_variable_is_not_a_config_key() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_TEST_RESOLVE", "api.test=127.0.0.1:8443");
            let cfg = Config::load()?;
            assert_eq!(cfg.validate(), Ok(()));
            Ok(())
        });
    }

    #[cfg(not(feature = "test-harness"))]
    #[test]
    fn a_release_build_refuses_the_test_resolver_variable() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_TEST_RESOLVE", "api.test=127.0.0.1:8443");
            let err = Config::load().expect_err("the variable is not a config key without test-harness");
            assert!(err.to_string().contains("test_resolve"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn an_unknown_key_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            assert!(Config::load().is_ok(), "positive control");
            jail.create_file("egress-proxy.toml", "allow_domainz = []\n")?;
            let err = Config::load().expect_err("unknown key");
            assert!(err.to_string().contains("allow_domainz"), "{err}");
            jail.create_file("egress-proxy.toml", "[vault]\nextra = 1\n")?;
            let err = Config::load().expect_err("unknown vault key");
            assert!(err.to_string().contains("extra"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn a_missing_database_url_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            assert!(Config::load().is_ok(), "positive control");
            jail.clear_env();
            let err = Config::load().expect_err("nothing set");
            assert!(err.to_string().contains("database_url"), "{err}");
            Ok(())
        });
    }

    #[test]
    fn a_relative_socket_path_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_CONTROL_SOCKET", "run/control.sock");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::NotAbsolute("control_socket")));
            set_required(jail);
            jail.set_env("EGRESS_PROXY_RUNS_DIR", "runs");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::NotAbsolute("runs_dir")));
            Ok(())
        });
    }

    #[test]
    fn a_nul_byte_in_a_path_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            let mut cfg = Config::load()?;
            assert_eq!(cfg.validate(), Ok(()), "positive control");
            cfg.runs_dir = PathBuf::from("/run/egress\0/runs");
            assert_eq!(cfg.validate(), Err(ConfigError::NulInPath("runs_dir")));
            let mut cfg = Config::load()?;
            cfg.control_socket = PathBuf::from("/run/egress/con\0trol.sock");
            assert_eq!(cfg.validate(), Err(ConfigError::NulInPath("control_socket")));
            Ok(())
        });
    }

    #[test]
    fn a_parent_component_in_a_path_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_RUNS_DIR", "/run/egress/runs/..");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::ParentComponent("runs_dir")));
            Ok(())
        });
    }

    #[test]
    fn the_control_socket_inside_runs_dir_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_CONTROL_SOCKET", "/run/egress/runs/control.sock");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::SocketInRunsDir));
            // A sibling with a shared name prefix is not inside.
            jail.set_env("EGRESS_PROXY_CONTROL_SOCKET", "/run/egress/runs2/control.sock");
            assert_eq!(Config::load()?.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn empty_key_files_are_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_VAULT__KEY_FILES", "[]");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::NoKeyFiles));
            Ok(())
        });
    }

    #[test]
    fn the_config_debug_hides_the_database_password() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_DATABASE_URL", "postgres://u:s3cret@localhost/db");
            let cfg = Config::load()?;
            let shown = format!("{cfg:?}");
            assert!(!shown.contains("s3cret"), "{shown}");
            assert!(shown.contains("<redacted>"), "{shown}");
            Ok(())
        });
    }

    #[test]
    fn the_egress_keys_load_with_defaults() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            let cfg = Config::load()?;
            assert!(cfg.allow_domains.is_empty());
            assert_eq!(cfg.allowed_ports, vec![443]);
            assert!(cfg.allow_private_cidrs.is_empty());
            assert!(cfg.deny_cidrs.is_empty());
            assert!(cfg.strip_headers.is_empty());
            assert_eq!(cfg.max_runs, 256);
            assert_eq!(cfg.max_connections_per_run, 64);
            assert_eq!(cfg.validate(), Ok(()));
            // Set values load and convert.
            jail.set_env("EGRESS_PROXY_ALLOW_DOMAINS", r#"["api.test", "*.cdn.test"]"#);
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[443, 8443]");
            jail.set_env("EGRESS_PROXY_ALLOW_PRIVATE_CIDRS", r#"["10.0.0.0/8"]"#);
            jail.set_env("EGRESS_PROXY_DENY_CIDRS", r#"["10.9.0.0/16"]"#);
            jail.set_env("EGRESS_PROXY_STRIP_HEADERS", r#"["x-extra"]"#);
            jail.set_env("EGRESS_PROXY_MAX_RUNS", "4096");
            jail.set_env("EGRESS_PROXY_MAX_CONNECTIONS_PER_RUN", "1024");
            let cfg = Config::load()?;
            assert_eq!(cfg.validate(), Ok(()));
            let limits = cfg.limits();
            assert_eq!(limits.allow_domains.len(), 2);
            assert_eq!(limits.allow_domains[1].host(), "*.cdn.test");
            assert_eq!(limits.allowed_ports, vec![443, 8443]);
            assert_eq!(limits.allow_private_cidrs, vec!["10.0.0.0/8".parse::<IpNet>().unwrap()]);
            assert_eq!(limits.deny_cidrs, vec!["10.9.0.0/16".parse::<IpNet>().unwrap()]);
            assert_eq!(limits.strip_headers, vec![HeaderName::from_static("x-extra")]);
            assert_eq!((limits.max_runs, limits.max_connections_per_run), (4096, 1024));
            Ok(())
        });
    }

    #[test]
    fn a_public_suffix_wildcard_in_allow_domains_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_ALLOW_DOMAINS", r#"["api.test", "*.com"]"#);
            assert_eq!(Config::load()?.validate(), Err(ConfigError::InvalidAllowDomain(1)));
            // A port in the entry is not a domain pattern either.
            jail.set_env("EGRESS_PROXY_ALLOW_DOMAINS", r#"["api.test:8443"]"#);
            assert_eq!(Config::load()?.validate(), Err(ConfigError::InvalidAllowDomain(0)));
            Ok(())
        });
    }

    #[test]
    fn port_0_and_a_repeated_port_are_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[443, 0]");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::InvalidPort(1)));
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[443, 8443, 443]");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::RepeatedPort(2)));
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[]");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::NoAllowedPorts));
            // A port above 65535 does not load at all.
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[65536]");
            assert!(Config::load().is_err());
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[65535]");
            assert_eq!(Config::load()?.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn egress_domains_without_port_443_are_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_ALLOW_DOMAINS", r#"["api.test"]"#);
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[8443]");
            assert_eq!(Config::load()?.validate(), Err(ConfigError::EgressDomainsNeed443));
            // 443 in the list, or no egress domain: accepted.
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[8443, 443]");
            assert_eq!(Config::load()?.validate(), Ok(()));
            jail.set_env("EGRESS_PROXY_ALLOWED_PORTS", "[8443]");
            jail.set_env("EGRESS_PROXY_ALLOW_DOMAINS", "[]");
            assert_eq!(Config::load()?.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_bad_strip_header_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_STRIP_HEADERS", r#"["x-ok", "bad header"]"#);
            assert_eq!(Config::load()?.validate(), Err(ConfigError::InvalidStripHeader(1)));
            jail.set_env("EGRESS_PROXY_STRIP_HEADERS", r#"[""]"#);
            assert_eq!(Config::load()?.validate(), Err(ConfigError::InvalidStripHeader(0)));
            jail.set_env("EGRESS_PROXY_STRIP_HEADERS", r#"["x-ok"]"#);
            assert_eq!(Config::load()?.validate(), Ok(()));
            Ok(())
        });
    }

    #[test]
    fn a_strip_header_that_names_the_marker_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            jail.set_env("EGRESS_PROXY_STRIP_HEADERS", r#"["x-ok", "Paigasus-Agent-Egress"]"#);
            assert_eq!(Config::load()?.validate(), Err(ConfigError::StripHeaderIsMarker(1)));
            Ok(())
        });
    }

    #[test]
    fn max_runs_and_max_connections_ranges() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            for (v, ok) in [("0", false), ("1", true), ("4096", true), ("4097", false)] {
                jail.set_env("EGRESS_PROXY_MAX_RUNS", v);
                let want = if ok { Ok(()) } else { Err(ConfigError::MaxRunsRange) };
                assert_eq!(Config::load()?.validate(), want, "max_runs {v}");
            }
            jail.set_env("EGRESS_PROXY_MAX_RUNS", "256");
            for (v, ok) in [("0", false), ("1", true), ("1024", true), ("1025", false)] {
                jail.set_env("EGRESS_PROXY_MAX_CONNECTIONS_PER_RUN", v);
                let want = if ok { Ok(()) } else { Err(ConfigError::MaxConnectionsRange) };
                assert_eq!(Config::load()?.validate(), want, "max_connections_per_run {v}");
            }
            Ok(())
        });
    }

    #[test]
    fn a_runs_dir_too_long_for_a_socket_path_is_refused() {
        figment::Jail::expect_with(|jail| {
            set_required(jail);
            let dir = |n: usize| format!("/{}", "a".repeat(n - 1));
            jail.set_env("EGRESS_PROXY_RUNS_DIR", dir(65));
            assert_eq!(Config::load()?.validate(), Ok(()));
            jail.set_env("EGRESS_PROXY_RUNS_DIR", dir(66));
            assert_eq!(Config::load()?.validate(), Err(ConfigError::RunsDirTooLong));
            Ok(())
        });
    }
}
