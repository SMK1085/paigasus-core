// SPDX-License-Identifier: Apache-2.0

//! The environment of a sandboxed command (SMA-925, spec §5.5 steps 4 and 5).
//!
//! The placeholder names come first. The fixed variables come last. A consumer of the list
//! keeps the last value of a name, so a fixed variable always wins over a placeholder.

use std::collections::HashSet;

use paigasus_egress_core::{PLACEHOLDER_VALUE, is_valid_placeholder_env};

/// The proxy URL inside the sandbox.
pub const PROXY_URL: &str = "http://127.0.0.1:3128";
/// The CA bundle of the egress proxy inside the sandbox.
pub const BUNDLE_IN_SANDBOX: &str = "/etc/paigasus/ca-bundle.pem";
/// The system CA bundle inside the sandbox.
pub const SYSTEM_BUNDLE_IN_SANDBOX: &str = "/etc/ssl/certs/ca-certificates.crt";

const PATH_VALUE: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// The fixed variables of spec §5.5 step 5, in this order.
#[must_use]
pub fn fixed_env() -> Vec<(String, String)> {
    let mut env = vec![("PATH", PATH_VALUE), ("HOME", "/workspace")];
    for name in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
        env.push((name, PROXY_URL));
    }
    env.push(("NO_PROXY", ""));
    env.push(("no_proxy", ""));
    for name in ["SSL_CERT_FILE", "CURL_CA_BUNDLE", "GIT_SSL_CAINFO", "REQUESTS_CA_BUNDLE", "NODE_EXTRA_CA_CERTS"] {
        env.push((name, BUNDLE_IN_SANDBOX));
    }
    env.push(("NODE_USE_ENV_PROXY", "1"));
    env.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

/// The placeholders first, the fixed variables last. There is no filter. The order alone makes a
/// fixed variable win.
#[must_use]
pub fn compose_env(placeholders: &[String], fixed: &[(String, String)]) -> Vec<(String, String)> {
    placeholders.iter().map(|name| (name.clone(), PLACEHOLDER_VALUE.to_owned())).chain(fixed.iter().cloned()).collect()
}

/// Filter the placeholder names, then compose the env from them and `fixed_env()` plus `extra`.
///
/// A name is left out when it breaks the write rule of the credential store, when it is a name
/// of the fixed list, or when it repeats. Each refusal logs one `warn` line with the name.
/// `extra` is the variable of the test model that leaks the env.
#[must_use]
pub fn sandbox_env(placeholders: &[String], extra: &[(String, String)]) -> Vec<(String, String)> {
    let mut fixed = fixed_env();
    fixed.extend(extra.iter().cloned());
    let mut seen: HashSet<&str> = HashSet::new();
    let mut kept = Vec::with_capacity(placeholders.len());
    for name in placeholders {
        let reason = if !is_valid_placeholder_env(name) {
            Some("the name breaks the placeholder rule")
        } else if fixed.iter().any(|(k, _)| k == name) {
            Some("the name is a fixed variable of the sandbox")
        } else if !seen.insert(name.as_str()) {
            Some("the name repeats")
        } else {
            None
        };
        match reason {
            Some(reason) => tracing::warn!(name = %name, "the sandbox env leaves out a placeholder: {reason}"),
            None => kept.push(name.clone()),
        }
    }
    compose_env(&kept, &fixed)
}

#[cfg(test)]
mod tests {
    use paigasus_logging::test_support::capture_logs;

    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    /// The last value of a name wins.
    fn last(env: &[(String, String)], name: &str) -> Option<String> {
        env.iter().rev().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }

    #[test]
    fn the_fixed_env_is_the_spec_list() {
        let mut want: Vec<(&str, &str)> = vec![("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"), ("HOME", "/workspace")];
        for n in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            want.push((n, PROXY_URL));
        }
        want.push(("NO_PROXY", ""));
        want.push(("no_proxy", ""));
        for n in ["SSL_CERT_FILE", "CURL_CA_BUNDLE", "GIT_SSL_CAINFO", "REQUESTS_CA_BUNDLE", "NODE_EXTRA_CA_CERTS"] {
            want.push((n, BUNDLE_IN_SANDBOX));
        }
        want.push(("NODE_USE_ENV_PROXY", "1"));
        let want: Vec<(String, String)> = want.into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        assert_eq!(fixed_env(), want);
    }

    #[test]
    fn a_placeholder_named_https_proxy_does_not_win() {
        let env = compose_env(&s(&["HTTPS_PROXY"]), &fixed_env());
        assert!(env.iter().any(|(k, v)| k == "HTTPS_PROXY" && v == PLACEHOLDER_VALUE), "the placeholder is in the list");
        assert_eq!(last(&env, "HTTPS_PROXY").as_deref(), Some(PROXY_URL));
    }

    #[test]
    fn placeholders_get_the_placeholder_value() {
        let env = sandbox_env(&s(&["GITHUB_TOKEN"]), &[]);
        assert_eq!(last(&env, "GITHUB_TOKEN").as_deref(), Some("paigasus-egress-placeholder"));
        assert_eq!(env.iter().position(|(k, _)| k == "GITHUB_TOKEN"), Some(0), "placeholders come first");
        assert_eq!(&env[1..], &fixed_env()[..]);
    }

    #[test]
    fn extra_vars_join_the_fixed_part() {
        let env = sandbox_env(&[], &[("LEAK".to_owned(), "1".to_owned())]);
        assert_eq!(env.last(), Some(&("LEAK".to_owned(), "1".to_owned())));
    }

    #[test]
    fn bad_and_duplicate_placeholders_are_left_out() {
        let (logs, _guard) = capture_logs();
        let env = sandbox_env(&s(&["GITHUB_TOKEN", "GITHUB_TOKEN", "lower", "PATH", "HTTPS_PROXY", "MY_CA_FILE"]), &[]);
        let placeholders: Vec<_> = env.iter().filter(|(_, v)| v == PLACEHOLDER_VALUE).collect();
        assert_eq!(placeholders.len(), 1);
        assert_eq!(placeholders[0].0, "GITHUB_TOKEN");
        assert_eq!(env.len(), 1 + fixed_env().len());
        assert_eq!(last(&env, "PATH"), Some(PATH_VALUE.to_owned()));
        assert_eq!(last(&env, "HTTPS_PROXY").as_deref(), Some(PROXY_URL));
        // GITHUB_TOKEN (repeat), lower, PATH, HTTPS_PROXY, and MY_CA_FILE (it holds `_CA_`).
        let text = logs.text();
        assert_eq!(text.lines().filter(|l| l.contains("WARN") && l.contains("leaves out a placeholder")).count(), 5, "{text}");
        for name in ["GITHUB_TOKEN", "lower", "PATH", "HTTPS_PROXY", "MY_CA_FILE"] {
            assert!(text.contains(name), "{name}: {text}");
        }
    }
}
