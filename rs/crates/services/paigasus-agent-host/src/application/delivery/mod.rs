// SPDX-License-Identifier: Apache-2.0

//! The application service of the delivery settings (SMA-792 spec §5.4): the settings, the
//! channels, the webhook secret and the dead deliveries of one principal in one org.
//!
//! Every method first makes the access decision ([`DeliveryAdmin::access`]):
//! 1. **Self path.** The caller's parsed principal is the principal, the caller may act in the
//!    org ([`may_act_in_org`]), and the principal has an inbox in the org. No IAM call.
//! 2. **Admin path.** Otherwise [`authorize_org`] with `ManageAgents` on the org. Then the
//!    principal must have an inbox in the org, or the answer is `NotFound`.
//! 3. Any other caller gets `Forbidden`. The store is not read for that principal, so the answer
//!    does not show whether the principal has settings (A7).
//!
//! Then the field rules, then the store. A response on the admin path shows a webhook target as
//! scheme and host only (pre-flight F5): the path and the query can hold a credential. The
//! webhook secret is shown once, in the create and rotate responses only. No log line holds a
//! secret, an email address or a whole webhook target.

pub mod target;

use std::sync::Arc;

use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::outbox::address::redact_url;
use paigasus_agent_host_core::outbox::{
    ChannelKind, ChannelRecord, ChannelWrite, DeadDelivery, DeliverySettings, DeliveryStore, DeliveryView, PutChannelOutcome, RedriveOutcome, SecretError, WebhookSecrets,
};
use paigasus_agent_host_core::ports::{IdSource, RepositoryError, TzResolver};
use paigasus_agent_host_core::registry::PageRequest;
use uuid::Uuid;

pub use self::target::{TARGET_NOT_ALLOWED, parse_email_target, parse_webhook_target};
use crate::adapters::iam::Iam;
use crate::adapters::outbox::secret_box::display_secret;
use crate::application::agents::{AdminError, page_size_of, page_token};
use crate::application::auth::{Caller, MANAGE_AGENTS_ACTION, authorize_org, authz_error, may_act_in_org};

/// The default of `rate_limit_per_hour`.
const RATE_LIMIT_DEFAULT: u32 = 10;
/// The range of `rate_limit_per_hour`.
const RATE_LIMIT_RANGE: std::ops::RangeInclusive<u32> = 1..=120;

const NO_EMAIL_DELIVERY: &str = "email delivery is not configured";
const NO_WEBHOOK_SECRETS: &str = "webhook secrets are not configured";
const NO_IAM_EMAIL: &str = "no IAM email for this principal";
const CHANNEL_DELETED: &str = "the channel of the delivery was deleted";
const NOT_DEAD: &str = "the delivery is not dead";

/// How the caller reached a principal's settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// The caller is the principal.
    SelfPath,
    /// The caller has `ManageAgents` on the org.
    AdminPath,
}

/// The host settings that the rules need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeliveryAdminSettings {
    /// `outbox.webhook.allow_private_targets`: a development flag that lifts the address rules.
    pub allow_private_targets: bool,
    /// The host has an SMTP relay, so it can send email.
    pub email_enabled: bool,
}

/// A saved channel. `secret` is the display form of the webhook secret, only when the call
/// created the channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelSaved {
    pub channel: ChannelRecord,
    pub secret: Option<String>,
}

/// The delivery settings rules over the store port. The gRPC service and the REST routes call
/// this service.
pub struct DeliveryAdmin {
    store: Arc<dyn DeliveryStore>,
    iam: Arc<dyn Iam>,
    secrets: Option<Arc<dyn WebhookSecrets>>,
    tz: Arc<dyn TzResolver>,
    ids: Arc<dyn IdSource>,
    settings: DeliveryAdminSettings,
}

impl DeliveryAdmin {
    /// `secrets` is `None` when the host has no secret key: a webhook write is then refused.
    #[must_use]
    pub fn new(store: Arc<dyn DeliveryStore>, iam: Arc<dyn Iam>, secrets: Option<Arc<dyn WebhookSecrets>>, tz: Arc<dyn TzResolver>, ids: Arc<dyn IdSource>, settings: DeliveryAdminSettings) -> Self {
        Self {
            store,
            iam,
            secrets,
            tz,
            ids,
            settings,
        }
    }

    /// The IAM link. The transports authenticate the caller through it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// The settings and the channels of the principal.
    pub async fn get(&self, caller: &Caller, org: Uuid, principal: &PrincipalId) -> Result<DeliveryView, AdminError> {
        let access = self.access(caller, org, principal).await?;
        let mut view = self.store.get(org, principal).await.map_err(store_error)?;
        for channel in &mut view.channels {
            show_target(access, channel);
        }
        Ok(view)
    }

    /// Write the time zone and the quiet hours. Equal start and end are refused (GAP-B).
    pub async fn put_settings(&self, caller: &Caller, org: Uuid, principal: &PrincipalId, s: DeliverySettings) -> Result<DeliveryView, AdminError> {
        let access = self.access(caller, org, principal).await?;
        if self.tz.resolve(&s.time_zone).is_err() {
            return Err(AdminError::InvalidField("time_zone"));
        }
        if s.quiet.is_some_and(|q| q.start == q.end) {
            return Err(AdminError::InvalidField("quiet_hours"));
        }
        self.store.put_settings(org, principal, &s, &by(caller)).await.map_err(store_error)?;
        log_write("PutDeliverySettings", caller, org, principal, None);
        let mut view = self.store.get(org, principal).await.map_err(store_error)?;
        for channel in &mut view.channels {
            show_target(access, channel);
        }
        Ok(view)
    }

    /// Create or update the channel of `kind`. On the self path an email channel takes the
    /// caller's IAM email, and a `target` is refused. A new webhook channel gets a new secret,
    /// which the result shows once.
    ///
    /// An update with no `target` keeps the stored target (final review I1). So an admin, who
    /// sees a webhook target as scheme and host only, can change `enabled` or the limit and
    /// leave the principal's URL as it is. On the self path an empty IAM email (a service
    /// account) also keeps the stored email. A create still needs a target.
    #[allow(clippy::too_many_arguments, reason = "the fields of PutChannel, as the interface of the plan names them")]
    pub async fn put_channel(
        &self,
        caller: &Caller,
        org: Uuid,
        principal: &PrincipalId,
        kind: ChannelKind,
        target: Option<String>,
        enabled: bool,
        rate_limit_per_hour: Option<u32>,
    ) -> Result<ChannelSaved, AdminError> {
        let access = self.access(caller, org, principal).await?;
        let rate_limit_per_hour = rate_limit_per_hour.unwrap_or(RATE_LIMIT_DEFAULT);
        if !RATE_LIMIT_RANGE.contains(&rate_limit_per_hour) {
            return Err(AdminError::InvalidField("rate_limit_per_hour"));
        }
        let new_id = self.ids.new_uuid();
        // `missing` is the answer when the call gives no target and no channel of the kind exists.
        let (target, new_secret, missing) = match kind {
            ChannelKind::Email => {
                let (target, missing) = self.email_target(caller, access, target).await?;
                (target, None, missing)
            }
            ChannelKind::Webhook => {
                // Spec §5.12: every webhook write needs the host key, an update with no target
                // too, because the host cannot sign the deliveries of the channel without it.
                let secrets = self.secrets.as_ref().ok_or(AdminError::FailedPrecondition(NO_WEBHOOK_SECRETS))?;
                match target {
                    // The same answer as an empty target had before: a create needs a public URL.
                    None => (None, None, AdminError::TargetNotAllowed),
                    Some(raw) => {
                        let url = parse_webhook_target(&raw, self.settings.allow_private_targets)?;
                        // The store keeps the secret only when it creates the channel. A webhook row
                        // must have a secret (schema CHECK), so every webhook write with a target
                        // carries one.
                        let secret = secrets.generate().map_err(secret_error)?;
                        let sealed = secrets.seal(new_id, &secret).map_err(secret_error)?;
                        (Some(url.to_string()), Some((secret, sealed)), AdminError::TargetNotAllowed)
                    }
                }
            }
        };
        let write = ChannelWrite {
            new_id,
            kind,
            target,
            enabled,
            rate_limit_per_hour,
            new_secret: new_secret.as_ref().map(|(_, sealed)| sealed.clone()),
        };
        let outcome = match self.store.put_channel(org, principal, &write, &by(caller)).await {
            Ok(outcome) => outcome,
            Err(RepositoryError::NotFound) if write.target.is_none() => return Err(missing),
            Err(err) => return Err(store_error(err)),
        };
        let (mut channel, created) = match outcome {
            PutChannelOutcome::Created(record) => (record, true),
            PutChannelOutcome::Updated(record) => (record, false),
        };
        log_write(if created { "CreateChannel" } else { "UpdateChannel" }, caller, org, principal, Some(kind));
        show_target(access, &mut channel);
        let secret = new_secret.filter(|_| created).map(|(secret, _)| display_secret(&secret));
        Ok(ChannelSaved { channel, secret })
    }

    /// Delete the channel of `kind`. Its waiting deliveries become `dead`.
    pub async fn delete_channel(&self, caller: &Caller, org: Uuid, principal: &PrincipalId, kind: ChannelKind) -> Result<(), AdminError> {
        self.access(caller, org, principal).await?;
        if !self.store.delete_channel(org, principal, kind).await.map_err(store_error)? {
            return Err(AdminError::NotFound);
        }
        log_write("DeleteChannel", caller, org, principal, Some(kind));
        Ok(())
    }

    /// Give the webhook channel a new secret, and return its display form once. The previous
    /// secret stays valid for 24 hours.
    pub async fn rotate_webhook_secret(&self, caller: &Caller, org: Uuid, principal: &PrincipalId) -> Result<String, AdminError> {
        self.access(caller, org, principal).await?;
        let secrets = self.secrets.as_ref().ok_or(AdminError::FailedPrecondition(NO_WEBHOOK_SECRETS))?;
        let channel = self.store.channel_id(org, principal, ChannelKind::Webhook).await.map_err(store_error)?.ok_or(AdminError::NotFound)?;
        let secret = secrets.generate().map_err(secret_error)?;
        // The channel ID is the AAD of the sealed bytes.
        let sealed = secrets.seal(channel, &secret).map_err(secret_error)?;
        // The ID guard: a delete and a new create during the rotation leave another channel ID,
        // and the secret sealed for the old ID would not open. Then nothing is written.
        if !self.store.rotate_secret(org, principal, channel, &sealed, &by(caller)).await.map_err(store_error)? {
            return Err(AdminError::NotFound);
        }
        log_write("RotateWebhookSecret", caller, org, principal, Some(ChannelKind::Webhook));
        Ok(display_secret(&secret))
    }

    /// The dead deliveries of the principal, in order of id, and the next page token.
    pub async fn list_dead(&self, caller: &Caller, org: Uuid, principal: &PrincipalId, page_size: u32, page_token: &str) -> Result<(Vec<DeadDelivery>, Option<String>), AdminError> {
        self.access(caller, org, principal).await?;
        let size = page_size_of(page_size)?;
        let scope = dead_list_scope(org, principal);
        let after = page_token::decode(page_token, scope, false)?;
        let page = self.store.list_dead(org, principal, PageRequest { size, after }).await.map_err(store_error)?;
        let next = page.next_after.map(|last| page_token::encode(scope, false, last));
        Ok((page.items, next))
    }

    /// Set a dead delivery of the principal back to `pending`.
    pub async fn redrive(&self, caller: &Caller, org: Uuid, principal: &PrincipalId, delivery: Uuid) -> Result<(), AdminError> {
        self.access(caller, org, principal).await?;
        match self.store.redrive(org, principal, delivery).await.map_err(store_error)? {
            RedriveOutcome::Redriven => {
                tracing::info!(action = "RedriveDelivery", caller = %caller.principal.as_prn().canonical(), %org, %delivery, "a dead delivery was redriven");
                Ok(())
            }
            RedriveOutcome::NotFound => Err(AdminError::NotFound),
            RedriveOutcome::ChannelDeleted => Err(AdminError::FailedPrecondition(CHANNEL_DELETED)),
            RedriveOutcome::NotDead => Err(AdminError::FailedPrecondition(NOT_DEAD)),
        }
    }

    /// The access decision, the same for every method (see the module docs). A refused caller
    /// causes no store read for `principal`.
    async fn access(&self, caller: &Caller, org: Uuid, principal: &PrincipalId) -> Result<Access, AdminError> {
        if caller.principal == *principal && may_act_in_org(caller, org) && self.store.has_inbox(org, principal).await.map_err(store_error)? {
            return Ok(Access::SelfPath);
        }
        authorize_org(self.iam.as_ref(), caller, org, MANAGE_AGENTS_ACTION).await?;
        if self.store.has_inbox(org, principal).await.map_err(store_error)? {
            Ok(Access::AdminPath)
        } else {
            Err(AdminError::NotFound)
        }
    }

    /// The target of an email channel, and the error for a call that has no target and no
    /// channel. The self path reads the caller's IAM email and refuses a typed address. An empty
    /// IAM email gives no target, which keeps the stored email of an existing channel. The admin
    /// path checks the typed address; no address keeps the stored one.
    async fn email_target(&self, caller: &Caller, access: Access, target: Option<String>) -> Result<(Option<String>, AdminError), AdminError> {
        if !self.settings.email_enabled {
            return Err(AdminError::FailedPrecondition(NO_EMAIL_DELIVERY));
        }
        match access {
            Access::SelfPath => {
                if target.is_some() {
                    return Err(AdminError::InvalidField("target"));
                }
                let email = self.iam.caller_email(&caller.credential).await.map_err(|e| AdminError::from(authz_error(e)))?;
                Ok(((!email.is_empty()).then_some(email), AdminError::FailedPrecondition(NO_IAM_EMAIL)))
            }
            Access::AdminPath => Ok((target.as_deref().map(parse_email_target).transpose()?, AdminError::InvalidField("target"))),
        }
    }
}

/// The admin path sees a webhook target as scheme and host only (pre-flight F5).
fn show_target(access: Access, channel: &mut ChannelRecord) {
    if access == Access::AdminPath && channel.kind == ChannelKind::Webhook {
        channel.target = redact_url(&channel.target);
    }
}

/// The `updated_by` of a write: the caller's PRN.
fn by(caller: &Caller) -> String {
    caller.principal.as_prn().canonical()
}

/// A store failure. The detail stays in the log.
fn store_error(err: RepositoryError) -> AdminError {
    tracing::error!(error = %err, "the delivery store failed");
    AdminError::StoreUnavailable
}

/// A secret failure. `NoKey` means the host has no key. The other failures are faults.
fn secret_error(err: SecretError) -> AdminError {
    match err {
        SecretError::NoKey => AdminError::FailedPrecondition(NO_WEBHOOK_SECRETS),
        SecretError::Decrypt | SecretError::Random => {
            tracing::error!(error = %err, "a webhook secret operation failed");
            AdminError::Internal
        }
    }
}

/// The info log of a write. It holds no target, no email and no secret.
fn log_write(action: &'static str, caller: &Caller, org: Uuid, principal: &PrincipalId, kind: Option<ChannelKind>) {
    tracing::info!(
        action,
        caller = %caller.principal.as_prn().canonical(),
        %org,
        principal = %principal.as_prn().canonical(),
        kind = kind.map(ChannelKind::as_str),
        "the delivery settings changed"
    );
}

/// The page token scope of a dead-delivery list: the org and the principal together, so a token
/// of one org's list is not valid in another org's list of the same principal. The rotation makes
/// the mix one-to-one for a fixed org and for a fixed principal. The token is opaque, not secret:
/// the list query is bound to the org and the principal whatever the token says.
fn dead_list_scope(org: Uuid, principal: &PrincipalId) -> Uuid {
    Uuid::from_u128(org.as_u128().rotate_left(64) ^ principal.uuid().as_u128())
}

#[cfg(test)]
mod tests;
