// SPDX-License-Identifier: Apache-2.0

//! The model route source port (SMA-986): the records of one organization that the gateway needs
//! to route a model name to a vendor key, and the sealed vendor secrets that go with them.
//!
//! A sealed blob is opaque here. It is never logged and never shown in a `Debug` output (A1).

use std::collections::HashMap;
use std::fmt;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::{CallerScope, RouteSet};
use paigasus_kernel::Prn;
use uuid::Uuid;

const IAM_SERVICE: &str = "iam";

/// The HPKE-sealed secret of one credential, as IAM stores it. The bytes are not secret in the
/// clear-text sense, but they are never written to a log or an error message.
#[derive(Clone, PartialEq, Eq)]
pub struct SealedSecret(Vec<u8>);

impl SealedSecret {
    pub fn new(blob: Vec<u8>) -> Self {
        Self(blob)
    }

    /// The blob, for the opener.
    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}

impl fmt::Debug for SealedSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<sealed {} bytes>", self.0.len())
    }
}

/// The routes of one organization. `sealed` holds a blob for each active credential only, keyed by
/// the credential id.
#[derive(Clone, Debug)]
pub struct OrgRoutes {
    pub set: RouteSet,
    pub sealed: HashMap<Uuid, SealedSecret>,
}

/// Why the routes of an organization could not be read.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// IAM could not be reached, or it refused or failed the call. The text holds no secret.
    #[error("model route source unavailable: {0}")]
    Unavailable(String),
    /// IAM answered, but the answer has a wrong shape.
    #[error("model route source answer is malformed: {0}")]
    Decode(String),
}

/// Supplies the model routes of one organization.
#[async_trait]
pub trait ModelRouteSource: Send + Sync {
    /// All models of the org (disabled ones too), its credentials, its grants and the team of each
    /// project.
    async fn routes(&self, org: Uuid) -> Result<OrgRoutes, SourceError>;
}

/// The org and the caller scope that a key scope names. `None` for a Root scope, a PRN of another
/// service, a PRN that does not parse, and a team or project PRN with no org.
pub fn caller_scope_of(scope_prn: &str) -> Option<(Uuid, CallerScope)> {
    let prn = Prn::parse(scope_prn).ok()?;
    if prn.service() != IAM_SERVICE {
        return None;
    }
    match prn.resource_type() {
        "organization" => Some((prn.resource_id(), CallerScope::Org)),
        "team" => Some((prn.org()?, CallerScope::Team(prn.resource_id()))),
        "project" => Some((prn.org()?, CallerScope::Project(prn.resource_id()))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORG: &str = "0190a100-0000-7000-8000-0000000000a1";
    const TEAM: &str = "0190a1b2-0000-7000-8000-0000000000c3";
    const PROJECT: &str = "0190a1c3-0000-7000-8000-0000000000d4";

    fn u(s: &str) -> Uuid {
        Uuid::parse_str(s).unwrap()
    }

    #[test]
    fn caller_scope_of_an_org_team_and_project() {
        assert_eq!(caller_scope_of(&format!("prn:pgs:iam:::organization/{ORG}")), Some((u(ORG), CallerScope::Org)));
        assert_eq!(caller_scope_of(&format!("prn:pgs:iam::{ORG}:team/{TEAM}")), Some((u(ORG), CallerScope::Team(u(TEAM)))));
        assert_eq!(caller_scope_of(&format!("prn:pgs:iam::{ORG}:project/{PROJECT}")), Some((u(ORG), CallerScope::Project(u(PROJECT)))));
    }

    #[test]
    fn caller_scope_of_root_another_service_and_garbage_is_none() {
        assert_eq!(caller_scope_of("prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000"), None);
        assert_eq!(caller_scope_of(&format!("prn:pgs:gateway:::organization/{ORG}")), None);
        assert_eq!(caller_scope_of("not-a-prn"), None);
    }

    #[test]
    fn a_sealed_secret_shows_only_its_length() {
        let s = SealedSecret::new(vec![7, 8, 9]);
        assert_eq!(format!("{s:?}"), "<sealed 3 bytes>");
        assert_eq!(s.as_bytes(), [7, 8, 9]);
    }
}
