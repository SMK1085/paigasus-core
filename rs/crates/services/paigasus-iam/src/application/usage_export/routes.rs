// SPDX-License-Identifier: Apache-2.0

//! `GetUsageExportRoute` (SMA-1178, spec section 7.6). The gateway reads it to send the usage
//! records of one organization.
//!
//! IAM asks `ReadUsageExportRoutes` at Root before it reads a row. It answers a route only when the
//! target is active and the organization is live. Each other case gives no route: no target, a
//! disabled target, an archived organization or an unknown one.

use paigasus_iam_core::authz::model::root_prn;
use paigasus_iam_core::{Action, Clock, IdGenerator, UsageExportRow};
use paigasus_kernel::Prn;

use super::{UsageExportService, org_uuid};
use crate::application::error::TenancyError;

impl<I: IdGenerator, C: Clock> UsageExportService<I, C> {
    /// The target that the gateway sends to for `org`, or `None`. The row holds the sealed blob.
    pub async fn route(&self, actor: &Prn, org: &Prn) -> Result<Option<UsageExportRow>, TenancyError> {
        self.authorize.check(actor, Action::ReadUsageExportRoutes, &root_prn()).await?;
        Ok(self.repo.live_target(org_uuid(org)?).await?)
    }
}

#[cfg(test)]
mod tests {
    use paigasus_iam_core::model_registry::RecordState;
    use paigasus_iam_core::{NodeStatus, OrganizationId};
    use uuid::Uuid;

    use super::*;
    use crate::application::usage_export::testing::{H, harness, row};

    async fn route(h: &H, org: &Prn) -> Result<Option<UsageExportRow>, TenancyError> {
        h.svc.route(&h.gateway, org).await
    }

    #[tokio::test]
    async fn the_route_asks_at_root_before_it_reads() {
        let h = harness();
        let seeded = row(&h.org, RecordState::Active);
        h.repo.seed(seeded.clone());
        // The rights of an administrator of the organization do not give the route.
        h.authz.allow(Action::ReadUsageExportRoutes, h.org.prn());
        h.authz.allow(Action::ManageUsageExport, &root_prn());
        assert_eq!(route(&h, h.org.prn()).await, Err(TenancyError::Forbidden));
        assert_eq!(h.authz.checks().last(), Some(&(Action::ReadUsageExportRoutes, root_prn().canonical())));
        assert!(h.repo.calls().is_empty());
        h.authz.allow(Action::ReadUsageExportRoutes, &root_prn());
        assert_eq!(route(&h, h.org.prn()).await, Ok(Some(seeded)));
    }

    #[tokio::test]
    async fn each_case_with_nothing_to_send_is_absent() {
        let h = harness();
        h.authz.allow(Action::ReadUsageExportRoutes, &root_prn());
        assert_eq!(route(&h, h.org.prn()).await, Ok(None), "no target");
        h.repo.seed(row(&h.org, RecordState::Disabled));
        assert_eq!(route(&h, h.org.prn()).await, Ok(None), "a disabled target");
        h.repo.seed(row(&h.org, RecordState::Active));
        h.store.orgs.lock().unwrap().get_mut(&h.org.uuid()).unwrap().status = NodeStatus::Archived;
        assert_eq!(route(&h, h.org.prn()).await, Ok(None), "an archived organization");
        let unknown = OrganizationId::from_uuid(Uuid::from_u128(999));
        assert_eq!(route(&h, unknown.prn()).await, Ok(None), "an unknown organization");
        let team = Prn::build("iam", "", Some(h.org.uuid()), "team", Uuid::from_u128(5)).unwrap();
        assert!(matches!(route(&h, &team).await, Err(TenancyError::InvalidPrn(_))));
    }
}
