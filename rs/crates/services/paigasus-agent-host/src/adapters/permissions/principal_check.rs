// SPDX-License-Identifier: Apache-2.0

//! The principal check at the start of a run (SMA-793 spec §5.10).
//!
//! The check asks IAM `CheckAgentPrincipal` for the INBOX principal: the principal that the run
//! acts for. It is not the service principal of the agent host. An IAM error is an error of the
//! check, never a pass.

use std::sync::Arc;

use async_trait::async_trait;
use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::permission::PrincipalStanding;
use paigasus_agent_host_core::ports::{PrincipalCheck, PrincipalCheckError};
use uuid::Uuid;

use crate::adapters::iam::{CallerCredential, Iam};

/// The principal check over the IAM client of the agent host.
pub struct IamPrincipalCheck {
    iam: Arc<dyn Iam>,
    credential: CallerCredential,
}

impl IamPrincipalCheck {
    /// Make the check. `credential` is the `agent_host` credential.
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, credential: CallerCredential) -> Self {
        Self { iam, credential }
    }
}

#[async_trait]
impl PrincipalCheck for IamPrincipalCheck {
    async fn check(&self, principal: &PrincipalId, org: Uuid) -> Result<PrincipalStanding, PrincipalCheckError> {
        self.iam
            .check_agent_principal(&self.credential, &principal.as_prn().canonical(), &format!("prn:pgs:iam:::organization/{org}"))
            .await
            .map_err(|e| PrincipalCheckError(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapters::iam::{CompiledAgentSet, IamError};
    use paigasus_agent_host_core::permission::PrincipalKind;
    use paigasus_proto::paigasus::iam::v1::{IntrospectApiKeyResponse, IntrospectResponse};
    use std::sync::Mutex;

    struct FakeIam {
        answer: Mutex<Option<Result<PrincipalStanding, IamError>>>,
        seen: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl Iam for FakeIam {
        async fn introspect_api_key(&self, _: &str) -> Result<IntrospectApiKeyResponse, IamError> {
            unimplemented!()
        }
        async fn introspect_token(&self, _: &str) -> Result<IntrospectResponse, IamError> {
            unimplemented!()
        }
        async fn is_authorized_self(&self, _: &CallerCredential, _: &str, _: &str, _: &str) -> Result<bool, IamError> {
            unimplemented!()
        }
        async fn get_compiled_agent_policies(&self, _: &CallerCredential, _: &str) -> Result<CompiledAgentSet, IamError> {
            unimplemented!()
        }
        async fn check_agent_principal(&self, _: &CallerCredential, principal_prn: &str, org_prn: &str) -> Result<PrincipalStanding, IamError> {
            self.seen.lock().unwrap().push((principal_prn.to_owned(), org_prn.to_owned()));
            self.answer.lock().unwrap().take().expect("one scripted answer")
        }
        async fn check_principal_bind(&self, _: &CallerCredential, _: &str, _: &str) -> Result<bool, IamError> {
            unimplemented!()
        }

        async fn caller_email(&self, _caller: &CallerCredential) -> Result<String, IamError> {
            unimplemented!("this fake serves no caller email")
        }

        async fn list_available_models(&self, _caller: &CallerCredential) -> Result<Vec<crate::adapters::iam::AvailableModel>, IamError> {
            Ok(Vec::new())
        }
    }

    fn check(answer: Result<PrincipalStanding, IamError>) -> (IamPrincipalCheck, Arc<FakeIam>) {
        let iam = Arc::new(FakeIam {
            answer: Mutex::new(Some(answer)),
            seen: Mutex::default(),
        });
        (IamPrincipalCheck::new(iam.clone(), CallerCredential::ApiKey("k".into())), iam)
    }

    #[tokio::test]
    async fn it_asks_iam_about_the_principal_and_the_org() {
        let (c, iam) = check(Ok(PrincipalStanding {
            in_org: true,
            active: false,
            kind: PrincipalKind::ServiceAccount,
        }));
        let principal = PrincipalId::from_uuid(Uuid::from_u128(7));
        let org = Uuid::from_u128(9);
        let standing = c.check(&principal, org).await.unwrap();
        assert_eq!(
            standing,
            PrincipalStanding {
                in_org: true,
                active: false,
                kind: PrincipalKind::ServiceAccount
            }
        );
        assert_eq!(*iam.seen.lock().unwrap(), vec![(principal.as_prn().canonical(), format!("prn:pgs:iam:::organization/{org}"))]);
    }

    #[tokio::test]
    async fn an_iam_error_is_an_error_not_a_pass() {
        let (c, _) = check(Err(IamError::Rpc(tonic::Status::unavailable("down"))));
        assert!(c.check(&PrincipalId::from_uuid(Uuid::from_u128(1)), Uuid::from_u128(2)).await.is_err());
    }
}
