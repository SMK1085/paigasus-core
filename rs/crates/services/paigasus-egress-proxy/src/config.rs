// SPDX-License-Identifier: Apache-2.0

//! The sidecar configuration (spec §9.5): the defaults, then `egress-proxy.toml`, then the
//! `EGRESS_PROXY_` environment (`__` separates a nested key). PR 1 holds only the vault keys;
//! PR 2 adds the egress keys.

use std::fmt;
use std::net::SocketAddr;
use std::path::PathBuf;

use figment::Figment;
use figment::providers::{Env, Format as _, Serialized, Toml};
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
}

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
}

/// The defaults. The database URL, the vault and the two paths have none: they are required.
#[derive(Serialize)]
struct Defaults {
    worker_uid: u32,
    http_addr: &'static str,
    log_level: &'static str,
}

const DEFAULTS: Defaults = Defaults {
    worker_uid: 65532,
    http_addr: "0.0.0.0:8087",
    log_level: "info",
};

impl Config {
    fn figment() -> Figment {
        Figment::from(Serialized::defaults(DEFAULTS))
            .merge(Toml::file("egress-proxy.toml"))
            .merge(Env::prefixed("EGRESS_PROXY_").split("__"))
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
        Ok(())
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
}
