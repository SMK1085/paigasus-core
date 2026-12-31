// SPDX-License-Identifier: Apache-2.0

//! The model route source port (SMA-986): the routes that one caller scope needs to route a model
//! name to a vendor key, and the sealed vendor secrets that go with them.
//!
//! A sealed blob is opaque here. It is never logged and never shown in a `Debug` output (A1).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use paigasus_iam_core::model_registry::{CallerScope, OwnerScope, RouteCredential, RouteModel, ScopeNames};
use paigasus_kernel::Prn;
use uuid::Uuid;

const IAM_SERVICE: &str = "iam";

/// The HPKE-sealed secret of one credential, as IAM or the agent host stores it. The bytes are not
/// secret in the clear-text sense, but they are never written to a log or an error message.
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

/// One caller scope: the org, and the level in it that the caller is at. It is the key of the
/// route cache, of the opened vendor keys and of the request to IAM.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ScopeKey {
    pub org: Uuid,
    pub caller: CallerScope,
}

impl ScopeKey {
    /// The scope PRN of the request to IAM.
    #[must_use]
    pub fn prn(&self) -> String {
        let org = self.org.hyphenated();
        match self.caller {
            CallerScope::Org => format!("prn:pgs:iam:::organization/{org}"),
            CallerScope::Team(t) => format!("prn:pgs:iam::{org}:team/{}", t.hyphenated()),
            CallerScope::Project(p) => format!("prn:pgs:iam::{org}:project/{}", p.hyphenated()),
        }
    }

    /// The level of the scope as the owner of a record.
    #[must_use]
    pub fn owner(&self) -> OwnerScope {
        match self.caller {
            CallerScope::Org => OwnerScope::Org,
            CallerScope::Team(t) => OwnerScope::Team(t),
            CallerScope::Project(p) => OwnerScope::Project(p),
        }
    }

    /// The scope inside its org, for a log line: `org`, `team/<id>` or `project/<id>`.
    #[must_use]
    pub fn label(&self) -> String {
        match self.caller {
            CallerScope::Org => "org".to_owned(),
            CallerScope::Team(t) => format!("team/{}", t.hyphenated()),
            CallerScope::Project(p) => format!("project/{}", p.hyphenated()),
        }
    }
}

/// A model with its credential, as IAM resolved them for the scope. A disabled model stays in the
/// set: it shadows a lower level (C23). Many models can share one credential.
#[derive(Clone, Debug)]
pub struct ResolvedRoute {
    pub model: RouteModel,
    pub credential: Arc<RouteCredential>,
}

/// The routes of one caller scope: the models by name, and the sealed blob of each credential that
/// IAM sent one for, keyed by the credential id.
#[derive(Clone, Debug, Default)]
pub struct ScopeRoutes {
    pub models: BTreeMap<String, ResolvedRoute>,
    pub sealed: HashMap<Uuid, SealedSecret>,
    /// The team and the display names of the caller scope (SMA-1122).
    pub names: ScopeNames,
}

/// Why the routes of a scope could not be read.
#[derive(Debug, thiserror::Error)]
pub enum SourceError {
    /// IAM could not be reached, or it refused or failed the call. The text holds no secret.
    #[error("model route source unavailable: {0}")]
    Unavailable(String),
    /// IAM answered, but the answer has a wrong shape.
    #[error("model route source answer is malformed: {0}")]
    Decode(String),
    /// IAM does not know the call (gRPC `UNIMPLEMENTED`): IAM is older than the gateway.
    #[error("model route source does not support the call")]
    Unsupported,
}

/// Supplies the model routes of one caller scope.
#[async_trait]
pub trait ModelRouteSource: Send + Sync {
    /// The models that the scope can use, after the grant and shadowing rules of IAM (disabled
    /// ones too), and the credentials that they use.
    async fn routes(&self, key: ScopeKey) -> Result<ScopeRoutes, SourceError>;
}

/// One stored credential, as a read of its owner scope gives it. The `Debug` output shows only the
/// length of the sealed blob.
#[derive(Clone, Debug)]
pub struct StoredCredential {
    pub credential: RouteCredential,
    /// `None` when IAM sends no blob, for example for a disabled credential.
    pub sealed: Option<SealedSecret>,
}

/// Supplies one stored credential, also one that no model uses, or whose model is shadowed or not
/// granted. [`ModelRouteSource`] cannot give that: its answer holds only the credentials of the
/// resolved models.
#[async_trait]
pub trait CredentialSource: Send + Sync {
    /// The credential with this id that the scope itself owns, or `None`.
    async fn credential(&self, scope: ScopeKey, id: Uuid) -> Result<Option<StoredCredential>, SourceError>;
}

/// The caller scope that a key scope names. `None` for a Root scope, a PRN of another service, a
/// PRN that does not parse, and a team or project PRN with no org.
pub fn caller_scope_of(scope_prn: &str) -> Option<ScopeKey> {
    let prn = Prn::parse(scope_prn).ok()?;
    if prn.service() != IAM_SERVICE {
        return None;
    }
    let (org, caller) = match prn.resource_type() {
        "organization" => (prn.resource_id(), CallerScope::Org),
        "team" => (prn.org()?, CallerScope::Team(prn.resource_id())),
        "project" => (prn.org()?, CallerScope::Project(prn.resource_id())),
        _ => return None,
    };
    Some(ScopeKey { org, caller })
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
        let cases = [
            (format!("prn:pgs:iam:::organization/{ORG}"), CallerScope::Org, "org".to_owned()),
            (format!("prn:pgs:iam::{ORG}:team/{TEAM}"), CallerScope::Team(u(TEAM)), format!("team/{TEAM}")),
            (format!("prn:pgs:iam::{ORG}:project/{PROJECT}"), CallerScope::Project(u(PROJECT)), format!("project/{PROJECT}")),
        ];
        for (prn, caller, label) in cases {
            let key = ScopeKey { org: u(ORG), caller };
            assert_eq!(caller_scope_of(&prn), Some(key), "{prn}");
            assert_eq!(key.prn(), prn);
            assert_eq!(key.label(), label);
        }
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
