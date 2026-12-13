// SPDX-License-Identifier: Apache-2.0

//! The outcome of one proxied request. The strings are the metric labels (spec §8.10).

/// How a request ended. It travels in the response extensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    Injected,
    Passed,
    DeniedHost,
    DeniedIp,
    DeniedFronting,
    DeniedMethod,
    AmbiguousBinding,
    CredentialUnusable,
    UpstreamError,
    RefreshFailed,
    Limited,
    Suspended,
}

impl Outcome {
    pub const ALL: [Outcome; 12] = [
        Outcome::Injected,
        Outcome::Passed,
        Outcome::DeniedHost,
        Outcome::DeniedIp,
        Outcome::DeniedFronting,
        Outcome::DeniedMethod,
        Outcome::AmbiguousBinding,
        Outcome::CredentialUnusable,
        Outcome::UpstreamError,
        Outcome::RefreshFailed,
        Outcome::Limited,
        Outcome::Suspended,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Injected => "injected",
            Self::Passed => "passed",
            Self::DeniedHost => "denied_host",
            Self::DeniedIp => "denied_ip",
            Self::DeniedFronting => "denied_fronting",
            Self::DeniedMethod => "denied_method",
            Self::AmbiguousBinding => "ambiguous_binding",
            Self::CredentialUnusable => "credential_unusable",
            Self::UpstreamError => "upstream_error",
            Self::RefreshFailed => "refresh_failed",
            Self::Limited => "limited",
            Self::Suspended => "suspended",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_strings_are_the_metric_labels() {
        let labels: Vec<&str> = Outcome::ALL.iter().map(|o| o.as_str()).collect();
        assert_eq!(
            labels,
            [
                "injected",
                "passed",
                "denied_host",
                "denied_ip",
                "denied_fronting",
                "denied_method",
                "ambiguous_binding",
                "credential_unusable",
                "upstream_error",
                "refresh_failed",
                "limited",
                "suspended",
            ]
        );
    }
}
