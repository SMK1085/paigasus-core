// SPDX-License-Identifier: Apache-2.0

//! The application service of the credential API (SMA-919 spec §6.1, §6.6).
//!
//! **Access.** Every method chooses one of two paths:
//! - The **owner path**: the caller's principal is the target principal, the caller may act in
//!   the org ([`may_act_in_org`]), the principal has an inbox in the org, the caller is not a
//!   Root-scoped key ([`is_root_scoped`]), and the call does not set `allow_private_cidrs`. It
//!   needs no IAM action and allows every method.
//! - Else the **admin path**: [`authorize_org`] with `ReadCredentials` for a read and
//!   `ManageCredentials` for a write. A create, a replace, a delete and an update to `active` also
//!   need [`check_bind`] for the target principal, so an admin cannot plant a credential on
//!   another user. A rename and an update to `disabled` need `ManageCredentials` only, so an admin
//!   can stop any credential of the org. An owner that sets `allow_private_cidrs` goes this way.
//!
//! **By id.** A method by id reads the row first. No row gives [`deny_unknown`] with the action of
//! the call, so an unknown id and a refused id give the same answer. The store has no org scope
//! on a read by id: the access check on the org of the row is the scope.
//!
//! **Write order** (spec §6.6): access, then validation, then the id and the generation, then
//! the seal on the control socket (no transaction is open), then the vault write. An error names
//! a field only, never a value. No log line holds a secret, a sealed blob or a request value.

use std::sync::Arc;

use paigasus_agent_host_core::ids::PrincipalId;
use paigasus_agent_host_core::registry::{Page, PageRequest};
use paigasus_egress_core::seal::SEALED_CREDENTIAL_VERSION;
use paigasus_egress_core::{
    Binding, CredentialAad, CredentialDraft, CredentialKind, CredentialRecord, CredentialSecret, CredentialState, CredentialVault, DisplayColumns, NewCredentialRow, OperatorLimits,
    ReplaceCredentialRow, SealedBlob, SealedCredential, Sealer, SealerError, StateChange, VaultError, validate_draft, validate_name,
};
use uuid::Uuid;

use crate::adapters::iam::Iam;
use crate::adapters::id::mint_uuid;
use crate::application::agents::AdminError;
use crate::application::auth::{Caller, MANAGE_CREDENTIALS_ACTION, READ_CREDENTIALS_ACTION, authorize_org, check_bind, deny_unknown, is_root_scoped, may_act_in_org};

/// A new secret and binding for a stored credential (`ReplaceCredentialSecret`). The full kind
/// and binding are required; it is validated as a [`CredentialDraft`] with the stored name.
#[derive(Debug)]
pub struct ReplaceDraft {
    pub kind: CredentialKind,
    pub binding: Binding,
    pub secret: CredentialSecret,
}

/// What a call does, for the access rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    /// Get and list: `ReadCredentials`.
    Read,
    /// A rename and an update to `disabled`: `ManageCredentials`.
    Write,
    /// Create, replace, delete and an update to `active`: `ManageCredentials` and the bind check.
    BoundWrite,
}

/// The path that allowed a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Path {
    Owner,
    Admin,
}

impl Path {
    fn as_str(self) -> &'static str {
        match self {
            Path::Owner => "owner",
            Path::Admin => "admin",
        }
    }
}

/// The credential API rules over the vault port and the sealer port.
pub struct CredentialAdmin {
    iam: Arc<dyn Iam>,
    vault: Arc<dyn CredentialVault>,
    sealer: Arc<dyn Sealer>,
    limits: OperatorLimits,
}

impl CredentialAdmin {
    /// `limits` are the operator limits of `[egress]`.
    #[must_use]
    pub fn new(iam: Arc<dyn Iam>, vault: Arc<dyn CredentialVault>, sealer: Arc<dyn Sealer>, limits: OperatorLimits) -> Self {
        Self { iam, vault, sealer, limits }
    }

    /// The IAM link. The transport authenticates the caller through it.
    #[must_use]
    pub fn iam(&self) -> &Arc<dyn Iam> {
        &self.iam
    }

    /// Create a credential of `principal` in `org`, with generation 1.
    pub async fn create(&self, caller: &Caller, org: Uuid, principal: PrincipalId, draft: CredentialDraft) -> Result<CredentialRecord, AdminError> {
        let path = self.access(caller, org, &principal, Op::BoundWrite, sets_private_cidrs(&draft.binding)).await?;
        self.validate(&draft)?;
        let id = mint_uuid();
        let aad = CredentialAad {
            id,
            org,
            principal: principal.uuid(),
            generation: 1,
        };
        let display = display_columns(&draft.kind, &draft.binding);
        let kind = draft.kind.as_str();
        let sealed = self.seal(&aad, draft.kind, draft.binding, draft.secret).await?;
        let row = NewCredentialRow {
            id,
            org,
            principal: principal.uuid(),
            name: draft.name,
            kind,
            display,
            sealed,
            actor: by(caller),
        };
        let record = self.vault.create(row, self.limits.max_credentials_per_principal).await.map_err(vault_error)?;
        log_write("CreateCredential", caller, path, &record);
        Ok(record)
    }

    /// Read a credential. No answer holds a secret.
    pub async fn get(&self, caller: &Caller, id: Uuid) -> Result<CredentialRecord, AdminError> {
        let record = self.load(caller, id, READ_CREDENTIALS_ACTION).await?;
        self.access(caller, record.org, &PrincipalId::from_uuid(record.principal), Op::Read, false).await?;
        Ok(record)
    }

    /// List the credentials of `org`, of one principal when `principal` is set, in order of id.
    /// Only the admin path lists every principal of the org.
    pub async fn list(&self, caller: &Caller, org: Uuid, principal: Option<PrincipalId>, page: PageRequest) -> Result<Page<CredentialRecord>, AdminError> {
        match &principal {
            Some(p) => {
                self.access(caller, org, p, Op::Read, false).await?;
            }
            None => authorize_org(self.iam.as_ref(), caller, org, READ_CREDENTIALS_ACTION).await?,
        }
        // One row more than the page tells whether a next page exists.
        let size = usize::try_from(page.size).unwrap_or(usize::MAX);
        let mut items = self
            .vault
            .list(org, principal.as_ref().map(PrincipalId::uuid), page.after, page.size.saturating_add(1))
            .await
            .map_err(vault_error)?;
        let more = items.len() > size;
        items.truncate(size);
        let next_after = if more { items.last().map(|r| r.id) } else { None };
        Ok(Page { items, next_after })
    }

    /// Rename a credential, change its state, or both. The state moves only `active` ↔
    /// `disabled` (spec §6.1); `needs_reauthorization` and `unreadable` leave only through
    /// [`Self::replace`].
    pub async fn update(&self, caller: &Caller, id: Uuid, name: Option<String>, state: Option<CredentialState>) -> Result<CredentialRecord, AdminError> {
        let record = self.load(caller, id, MANAGE_CREDENTIALS_ACTION).await?;
        let op = if state == Some(CredentialState::Active) { Op::BoundWrite } else { Op::Write };
        let path = self.access(caller, record.org, &PrincipalId::from_uuid(record.principal), op, false).await?;
        if name.is_none() && state.is_none() {
            return Err(AdminError::InvalidCredentialField("state"));
        }
        if let Some(name) = &name {
            validate_name(name).map_err(|e| AdminError::InvalidCredentialField(e.0))?;
        }
        let change = state.map(|to| state_change(record.state, to)).transpose()?;
        let updated = self.vault.update(id, name.as_deref(), change, &by(caller)).await.map_err(vault_error)?;
        log_write("UpdateCredential", caller, path, &updated);
        Ok(updated)
    }

    /// Seal a new secret and binding for a stored credential, with the next generation. The
    /// vault writes it only when the stored generation is still the one read here.
    pub async fn replace(&self, caller: &Caller, id: Uuid, draft: ReplaceDraft) -> Result<CredentialRecord, AdminError> {
        let record = self.load(caller, id, MANAGE_CREDENTIALS_ACTION).await?;
        let principal = PrincipalId::from_uuid(record.principal);
        let path = self.access(caller, record.org, &principal, Op::BoundWrite, sets_private_cidrs(&draft.binding)).await?;
        let draft = CredentialDraft {
            name: record.name.clone(),
            kind: draft.kind,
            binding: draft.binding,
            secret: draft.secret,
        };
        self.validate(&draft)?;
        let aad = CredentialAad {
            id,
            org: record.org,
            principal: record.principal,
            generation: record.generation + 1,
        };
        let display = display_columns(&draft.kind, &draft.binding);
        let kind = draft.kind.as_str();
        let sealed = self.seal(&aad, draft.kind, draft.binding, draft.secret).await?;
        let row = ReplaceCredentialRow {
            id,
            kind,
            display,
            sealed,
            actor: by(caller),
        };
        let updated = self.vault.replace(row, record.generation).await.map_err(vault_error)?;
        log_write("ReplaceCredentialSecret", caller, path, &updated);
        Ok(updated)
    }

    /// Delete a credential and its token row.
    pub async fn delete(&self, caller: &Caller, id: Uuid) -> Result<(), AdminError> {
        let record = self.load(caller, id, MANAGE_CREDENTIALS_ACTION).await?;
        let path = self.access(caller, record.org, &PrincipalId::from_uuid(record.principal), Op::BoundWrite, false).await?;
        // The row can disappear after the access check (a concurrent delete).
        if !self.vault.delete(id).await.map_err(vault_error)? {
            return Err(AdminError::NotFound);
        }
        log_write("DeleteCredential", caller, path, &record);
        Ok(())
    }

    /// The access rule (see the module docs). A refused caller gets `Forbidden`, or the outage
    /// answer of IAM.
    async fn access(&self, caller: &Caller, org: Uuid, principal: &PrincipalId, op: Op, sets_private_cidrs: bool) -> Result<Path, AdminError> {
        if !sets_private_cidrs && !is_root_scoped(caller) && caller.principal == *principal && may_act_in_org(caller, org) && self.vault.has_inbox(org, principal.uuid()).await.map_err(vault_error)? {
            return Ok(Path::Owner);
        }
        let action = if op == Op::Read { READ_CREDENTIALS_ACTION } else { MANAGE_CREDENTIALS_ACTION };
        authorize_org(self.iam.as_ref(), caller, org, action).await?;
        if op == Op::BoundWrite {
            check_bind(self.iam.as_ref(), caller, org, principal).await?;
        }
        Ok(Path::Admin)
    }

    /// Read the row of `id`. No row gives the probe answer of `action`, the same as a refusal.
    async fn load(&self, caller: &Caller, id: Uuid, action: &'static str) -> Result<CredentialRecord, AdminError> {
        match self.vault.get(id).await.map_err(vault_error)? {
            Some(record) => Ok(record),
            None => Err(deny_unknown(self.iam.as_ref(), caller, action).await.into()),
        }
    }

    /// The field rules of a draft (spec §6.1), then the network form of each private range: the
    /// store keeps a range as a Postgres `cidr`, which refuses host bits. The range is never
    /// truncated, because the caller then gets a range that it did not send.
    fn validate(&self, draft: &CredentialDraft) -> Result<(), AdminError> {
        validate_draft(draft, &self.limits).map_err(|e| AdminError::InvalidCredentialField(e.0))?;
        if draft.binding.allow_private_cidrs.iter().any(|net| net.trunc() != *net) {
            return Err(AdminError::InvalidCredentialField("allow_private_cidrs"));
        }
        Ok(())
    }

    /// Seal the secret and the whole binding for the row identity `aad`.
    async fn seal(&self, aad: &CredentialAad, kind: CredentialKind, binding: Binding, secret: CredentialSecret) -> Result<SealedBlob, AdminError> {
        let plaintext = SealedCredential {
            v: SEALED_CREDENTIAL_VERSION,
            kind,
            binding,
            secret,
        }
        .to_plaintext();
        self.sealer.seal(aad, plaintext).await.map_err(sealer_error)
    }
}

/// Does the binding set `allow_private_cidrs`? Only the admin path may.
fn sets_private_cidrs(binding: &Binding) -> bool {
    !binding.allow_private_cidrs.is_empty()
}

/// The state rule of an update: only `active` → `disabled` and `disabled` → `active`.
fn state_change(from: CredentialState, to: CredentialState) -> Result<StateChange, AdminError> {
    match (from, to) {
        (CredentialState::Active, CredentialState::Disabled) | (CredentialState::Disabled, CredentialState::Active) => Ok(StateChange { from, to }),
        _ => Err(AdminError::InvalidCredentialField("state")),
    }
}

/// The display columns of a credential. They hold no secret.
fn display_columns(kind: &CredentialKind, binding: &Binding) -> DisplayColumns {
    let (token_url, scopes) = match kind {
        CredentialKind::OAuthRefresh { token_url, scopes, .. } | CredentialKind::OAuthClientCredentials { token_url, scopes, .. } => (Some(token_url.clone()), scopes.clone()),
        CredentialKind::StaticHeader { .. } | CredentialKind::Basic { .. } => (None, Vec::new()),
    };
    DisplayColumns {
        hosts: binding.hosts.clone(),
        allow_wildcard: binding.allow_wildcard,
        token_url,
        scopes,
        placeholder_env: binding.placeholder_env.clone(),
        allow_private_cidrs: binding.allow_private_cidrs.clone(),
    }
}

/// The answer of a vault error. A store error is logged; its text holds no secret.
fn vault_error(err: VaultError) -> AdminError {
    match err {
        VaultError::NameTaken => AdminError::CredentialConflict("name"),
        VaultError::HostsOverlap => AdminError::CredentialConflict("hosts"),
        VaultError::PlaceholderTaken => AdminError::CredentialConflict("placeholder_env"),
        VaultError::LimitReached => AdminError::CredentialLimit,
        VaultError::Changed => AdminError::CredentialChanged,
        VaultError::NotFound => AdminError::NotFound,
        VaultError::Store(detail) => {
            tracing::error!(error = %detail, "the credential store failed");
            AdminError::StoreUnavailable
        }
    }
}

/// The answer of a sealer error. A refusal is a fault; the log holds its fixed code only.
fn sealer_error(err: SealerError) -> AdminError {
    match err {
        SealerError::Unavailable => {
            tracing::warn!("the sealer is unavailable");
            AdminError::VaultUnavailable
        }
        SealerError::Refused(code) => {
            tracing::error!(code, "the sealer refused a seal");
            AdminError::Internal
        }
    }
}

/// The `created_by` and `updated_by` of a write: the caller's PRN.
fn by(caller: &Caller) -> String {
    caller.principal.as_prn().canonical()
}

/// The info log of a write. It holds ids and the generation only.
fn log_write(action: &'static str, caller: &Caller, path: Path, record: &CredentialRecord) {
    tracing::info!(
        action,
        caller = %caller.principal.as_prn().canonical(),
        path = path.as_str(),
        credential = %record.id,
        generation = record.generation,
        "the credential vault changed"
    );
}

#[cfg(test)]
mod tests;
