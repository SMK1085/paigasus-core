# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

A maintainer writes this file by hand. release-plz does not process this crate, because its Cargo
manifest sets `publish = false` (SMA-658, spec § 3.1).

## [0.18.0] - 2027-01-02

The base for a later export of the usage data (SMA-1179, #860). **No function uses it yet.**

### Added

- The actions `ManageUsageExport`, `ReadUsageExportRoutes` and `ResealUsageExportTargets` (#860). `platform_admin`
  holds all three. `org_admin` also holds the first one, and `tool_policy_reader` the second one.
- The role `usage_export_resealer`, only at Root (#860). It holds only `ResealUsageExportTargets`.
- A warning in the log when IAM connects to a NATS stream whose live duplicate window is below 3600 s or above 7200 s
  (SMA-488, #864). The label `beyond_dedup_window` of `iam_outbox_dead_letters_replayed_total` is then not exact. IAM
  starts as before.

### Upgrade notes

- There is no migration and no new setting.
- The starter policy has the revision 22, and IAM loads it at the start. **Before the upgrade, look for a policy of your
  own with the id `usage_export_resealer`.** The new role uses this id, and IAM does not start with such a policy.
- Deploy IAM before the gateway.
- After a rollback to 0.17.0, the policies of revision 22 stay in the database. IAM 0.17.0 reports the changed policies
  with the outcome `stale_binary`, and the new policy `usage_export_resealer` with the outcome `orphaned`. Do not retire
  this policy if you plan to upgrade again. A rollback was not tested.
- Make no API key whose own list of actions holds one of the three new actions, and give nobody the new role, while a
  rollback is possible.

## [0.17.0] - 2027-01-01

### Added

- The model setting `ask_stream_usage` ("Ask for usage"), off by default (SMA-1124, #829). IAM stores it and sends it to
  the gateway with the model routes. `PutModel` with no value keeps the stored value. IAM refuses `true` for a model with
  an `anthropic` credential (`model-field-invalid`). The HTTP model API has the field too.
- Sort for the lists of organizations, teams, projects, service accounts, API keys, users and dead letters, and a text
  filter for the organizations, teams, projects and service accounts, on gRPC (SMA-1134, #836). An unknown sort gives the
  new code `invalid-sort`. The HTTP lists get no sort and no filter, and no console uses the sort yet.
- The audit list reports the time window that IAM applied (`effective_from`, `effective_to`) (#836).

### Changed

- On gRPC, the audit list and the dead-letter list do the authorization before they read the cursor. A caller with no
  right and a bad cursor now gets the denial (#836).

### Upgrade notes

- **This version has the migration `m0028_model_ask_stream_usage`.** It adds one column. IAM 0.16.0 and earlier do not
  start on a database that holds it.
- Deploy IAM first, then the gateway, then the gateway console. There is no new setting. The starter policy stays at
  revision 21.
- **A rollback to 0.16.0 needs SQL while IAM is stopped, and it deletes the stored values of the setting.** Do the steps
  of `docs/ops/RUNBOOK-model-credentials.md`, section 4.7. Do not use `helm rollback`.

## [0.16.0] - 2026-12-31

### Added

- `PutPolicy` refuses a policy that the policy load cannot compile, for example two statements in one policy, an empty
  text, or an id that starts with `grant:` (SMA-1120, #817). The code is `policy-invalid`. Before this version, such a
  policy stopped each later policy load and the next start of IAM.
- `PutPolicy` and `DeletePolicy` refuse a change that takes away the caller's own right to put or delete policies. The
  new code is `policy-self-lockout` (409, `FAILED_PRECONDITION`). The check protects only the caller.
- `RevokeRole` refuses to revoke `platform_admin` at Root when no other active user with a linked identity holds the
  role. The code is `last-admin` (409). **A service account does not count as another holder.**
- The capability `iam.authz.guards` (21). IAM reports it together with `iam.authz.cedar`. The guards have no switch.

### Changed

- The text of a schema error of a policy has one readable line for each error.
- A policy change, or the revoke of `platform_admin` at Root, that waits too long for a database lock gives
  `store-unavailable` (503) with a retry time of 5 seconds.
- Two calls that create one policy id at the same time run one after the other. The second call is an update. Before
  this version it gave `policy-conflict` when the text was different.

### Upgrade notes

- There is no migration and no new setting. The starter policy stays at revision 21.
- The policy load at the start does not change, so the guards refuse no stored policy and stop no start. **This version
  does not repair a stored row that does not compile.** Look for such a row before the upgrade. See
  `docs/ops/RUNBOOK-observability.md`, "Before the upgrade to the version with these guards".
- If only service accounts hold `platform_admin` at Root, IAM starts as before, but it refuses the revoke of an active
  one. First grant the role to a user with a linked identity. See the same runbook, "Replace or contain the last admin
  of a node".
- IAM still permits the unlink of the last identity of the last platform administrator.
- A rollback to 0.15.0 needs no change of the database. The guards are then off. A rollback was not tested.

## [0.15.0] - 2026-12-31

### Added

- The actions `ReadUsage` and `ReadOwnUsage` for the usage records of the gateway (SMA-1121, #792). The roles
  `org_admin`, `team_admin` and `project_admin` have `ReadUsage` in their scope. `org_member` has `ReadOwnUsage` in
  its organization. `platform_admin` has both. **No service records or shows the usage yet.**
- The answer of the API key introspection has `principal_name` (the name of the service account) and `key_prefix` (the
  display prefix, never the token) (#792). IAM reads the name when the key is not in its cache. If IAM cannot read the
  name, the field is empty, and the key stays valid.
- The model routes of a scope have the id and the name of the team, and the name of the project (#792).

### Changed

- The `Debug` text of a resolved API key and of the names of a scope shows no display name (#792).
- Dependency updates, with tokio 1.55.1 and redis 1.8.6 (#812).

### Upgrade notes

- The starter policy has the revision 21, and IAM loads it at the start. This version has no new role, so there is no
  new policy id.
- There is no migration and no new configuration. After a rollback to 0.14.0, the policies of revision 21 stay in the
  database, and IAM 0.14.0 reports them with the outcome `stale_binary`. A rollback was not tested.
- Make no API key whose own list of actions holds `ReadUsage` or `ReadOwnUsage` while a rollback is possible. IAM
  0.14.0 cannot read such a key.

## [0.14.0] - 2026-12-30

### Added

- The action `ResealAgentCredentials` and the role `agent_credential_resealer`, which holds only this action
  (#788). You can grant the role only at Root. `platform_admin` also has the action. IAM refuses the action at an
  archived organization and permits it at Root. **No service asks for this action yet.** See
  `docs/ops/RUNBOOK-external-agents.md` section 1.

### Upgrade notes

- **Before the upgrade, look for a policy of your own with the id `agent_credential_resealer`.** The new role uses
  this id. IAM does not start when it finds such a policy. See `operator_collision` in
  `docs/ops/RUNBOOK-observability.md`.
- The starter policy has the revision 20, and IAM loads it at the start.
- There is no migration and no new configuration. After a rollback to 0.13.0, the policies of revision 20 stay in the
  database, and IAM 0.13.0 reports them with the outcome `stale_binary`. A rollback was not tested.
- Make no API key whose own list of actions holds `ResealAgentCredentials` while a rollback is possible. IAM 0.13.0
  cannot read such a key.

## [0.13.0] - 2026-12-29

### Added

- The actions `ManageExternalAgents`, `ReadAgentRoutes` and `ReportAgentObservations` for external agents
  (SMA-1039, #754). The new role `external_agent_registrar` holds only the first action, at an organization.
  The new role `agent_gateway` holds only the other two, at Root. `agent_admin` also has
  `ManageExternalAgents`.
- The action `InvokeAgent` and the role `agent_user`, which holds only this action (SMA-1073, #757). You can
  grant the role at an organization or at one agent. No route checks `InvokeAgent` yet.
- The setting `authz.agent_grants_enabled`, off by default. While it is off, IAM refuses a grant at one agent
  with the new reason `agent-grants-disabled` (409). See `docs/ops/RUNBOOK-agent-permissions.md`.
- The filter `agent_org_prn` of `ListRoleGrants` and of `GET /v1/authz/role-grants`. It lists the grants at the
  agents of one organization.
- The metric `iam_authz_role_grants_skipped_total`. A policy load skips a grant with an unknown scope kind, but
  only when the policy template of the role is a `permit`.

### Changed

- The end of an organization membership deletes the grants of the principal at the agents of this organization
  (SMA-1073, #757). IAM writes an event and an audit entry for each grant.
- The log lines of the gRPC TLS listener have the target `paigasus_tls::listener`, not `paigasus_iam`
  (SMA-1064, #758). If `RUST_LOG` has no level for other targets, for example `paigasus_iam=info`, add
  `paigasus_tls=info`. Without it, you do not see a failed certificate renewal in the log. The metrics do not change.

### Upgrade notes

- **There is a migration, m0027.** It adds a column to `role_grant` and changes two constraints. **An older IAM
  does not start on a database with this migration.** The rollback needs the SQL block of
  `docs/ops/RUNBOOK-agent-permissions.md` section 3. The block deletes the grants at one agent.
- The starter policy has the revision 19, and IAM loads it at the start. Before the upgrade, look for a policy of
  your own with the id `agent_user`, `external_agent_registrar` or `agent_gateway`. The new roles use these ids.
- Turn on `authz.agent_grants_enabled` only when no older IAM pod runs. An older pod cannot read such a grant, and
  it then keeps its old policies.

## [0.12.0] - 2026-12-28

### Added

- The gRPC calls `ModelService.ListResealCandidates` and `ModelService.ResealModelCredential` (SMA-994,
  #746), and their HTTP forms. The gateway command `model-credentials reseal` uses them to seal the stored
  vendor keys to a new gateway key. A write succeeds only when the credential did not change after the read.
  If it changed, the call gets the new reason `model-credential-changed` (409).
- The action `ResealModelCredentials`, only at Root, and the role `model_credential_resealer`, which holds
  only this action. `platform_admin` also has the action. The starter policy has the revision 17, and IAM
  loads it at the next start. **A holder of this action can replace each vendor key.** Give the role only to
  the account of one rotation, and never to the service account of a gateway. See
  `docs/ops/RUNBOOK-model-credentials.md` section 5.

## [0.11.0] - 2026-12-27

### Added

- TLS for the gRPC port (SMA-972, #731). The new section `[grpc_tls]` has the keys `cert_path` and
  `key_path`. With it, the gRPC port serves only TLS 1.3. Without it, the port stays plain text. IAM reads
  the files again every 60 s, so a renewed certificate needs no restart. A certificate that IAM cannot use
  stops the boot. **All clients must change together with this setting.** See
  `docs/ops/RUNBOOK-chart.md` section 13.
- The metrics `iam_grpc_tls_certificate_expiry_timestamp_seconds`, `iam_grpc_tls_reload_failures_total` and
  `iam_grpc_tls_handshake_failures_total`. They exist only when `[grpc_tls]` is set.
- The field `grpc_tls` in the log line `paigasus-iam listeners bound; migrating`.

## [0.10.0] - 2026-12-25

### Added

- The gRPC call `ModelService.GetScopeModelRoutes` (SMA-1014). It returns the models that one
  organization, team or project can use, after the grant and shadowing rules, with only their
  credentials. It needs `ReadModelRoutes` on the organization. The HTTP form is
  `GET /v1/{level}/{id}/scope-model-routes`.
- The gRPC call `ModelService.GetRouteCredential`. It returns one stored credential that the scope
  itself owns, for the key test of the gateway. The HTTP form is
  `GET /v1/{level}/{id}/route-credentials/{credential_id}`.
- The migration `m0025_model_grant_grantee_idx` adds two partial indexes on `model_grant`, by team
  and by project. An older IAM does not start on a database with this migration. See
  `docs/ops/RUNBOOK-model-credentials.md` section 4.5.
- The field `api_support` of a model (SMA-996, #719): `chat_completions`, `responses` or `both`. It says
  which OpenAI API the vendor of the model supports. An `openai` or `openai_compatible` model with no
  stored value reads `both`. An `anthropic` model has no value, and a write of one gets
  `model-field-invalid`. An update without the field keeps the stored value.
- The migration `m0026_model_api_support` adds one nullable column. An older IAM does not start on a
  database with this migration. See `docs/ops/RUNBOOK-model-credentials.md` section 4.6.

### Changed

- The answer of `GetScopeModelRoutes` has a bound. A project caller reads at most three owner
  scopes. At the `[models]` ceilings, the largest answer is 41142000 bytes. At the defaults, it is
  about 2 MB.
- `ListAvailableModels` reads only the rows of the caller scope, and no sealed key. Its result does
  not change.

### Deprecated

- `ModelService.GetModelRoutes`, because the size of its answer has no bound. Use
  `GetScopeModelRoutes`. The call still works.

### Upgrade

- Deploy this version before gateway 0.8.0. Roll back the gateway first.

## [0.9.0] - 2026-12-23

### Added

- `ListModelGrants` accepts the new subject `owner_scope_prn` (SMA-995, #705). It lists every grant of
  the models that one organization, team or project owns. It needs `ReadModels` at that scope. The
  HTTP form is `GET /v1/{level}/{id}/model-grants/given`.
- Each answer of `ListModelGrants` has the new field `models`: the name, the provider, the owner, the
  state and the key state of each granted model. It holds no base URL, no key name, no key hint and no
  vendor model name.

### Changed

- **Behaviour change.** The role `org_member` holds `ReadModels` (SMA-1019, #705). A normal member can
  read the models, the grants and the metadata of the vendor keys of the organization, its teams and
  its projects. The metadata is the name, the provider, the base URL and the last 4 characters. No call
  returns a clear key. The starter policy has the revision 16, and IAM loads it at the next start.
- **Behaviour change.** `LookupUserForMembership` (gRPC, and `POST /v1/users/lookup-for-membership`)
  answers only for a user in the organization that holds `node_prn` (SMA-974). The organization is the
  node itself, or the organization of the team or the project. A user is in the organization when the
  user has a membership or a role grant on the organization or on a node below it, also on an archived
  node. A role grant that stays after the user left the organization still counts. For any other user,
  the call answers as for an email with no account: `NOT_FOUND`, the same body, and an audit record
  with `found: false` and no `user_prn`. The call reads the user with one query that sees only users
  of that organization, so an account of another organization cannot change the answer. A small
  difference in database time between a refused user and an unknown email remains. A platform admin
  has no global lookup: the limit applies to every caller. Before this change, the call found a user of
  any organization.

## [0.8.0] - 2026-12-22

### Added

- Invite links (SMA-974). Three calls in `InvitationService`: `RenewInvitationLink`,
  `PreviewInvitation` and `AcceptInvitation`. `CreateInvitation` and `RenewInvitationLink` return
  a one-time link token of 43 characters. IAM stores only an HMAC hash of it, made with the
  pepper of the API keys and the prefix `invitation-link:`. A renew sets a new expiry of 14 days
  and makes the old link stop working. A renew records the admin who renews as the inviter. The migration `m0023` adds `link_hash` and
  `link_created_at` to the table `invitation`.
- `PreviewInvitation` and `AcceptInvitation` accept only an authenticated human user. A service
  account or an API key gets `forbidden`. A disabled user is refused in authentication
  (`principal-inactive`).
- The accept rule: IAM compares the invite email with the `email` claim of the token, in ASCII
  lower case. It uses the stored user email only when the claim is absent. A claim
  `email_verified` that is not `true` is refused. An absent claim is accepted. A person who is
  not a member of the organization needs an inviter with `AttachMembership` on the organization.
- The capability `iam.invitation.links`. It is always on.
- The audit actions `RenewInvitationLink` and `AcceptInvitation`. A successful accept writes the
  outcome `allowed`. A refusal writes `denied`, and the detail has `reason`.
- New error reasons for the accept page, such as `invitation-email-mismatch`,
  `invitation-email-not-verified`, `invitation-node-archived`,
  `invitation-inviter-not-permitted` and `invitation-org-membership-required`.
- Bring your own key (SMA-986). The new gRPC service `ModelService` manages the vendor keys
  (model credentials), the models and the model grants of an organization, a team or a project.
  IAM seals each vendor key to the gateway's X25519 public key (HPKE) and stores only the sealed
  blob. No response holds the clear key.
- `[model_credentials] recipient_public_key_file` (the 32-byte public key; IAM reads it again on
  each seal) and `allowed_source_kinds`. The chart value is
  `iam.modelCredentials.recipientPublicKeySecret`. Without the key, IAM does not offer the
  capability `iam.models`, and the gRPC and HTTP model transports answer every call with
  `capability-disabled`. A seal that fails while the capability is on fails with `internal`.
- `[models]` limits: `max_model_credentials` (default 50), `max_models` (default 200) and
  `max_model_grants` (default 1000). The credential and the model limits count for each owner
  scope. At the ceilings (1000, 5000 and 100000), the `GetModelRoutes` answer for one scope
  encodes to about 35 MB, under the 64 MiB decode limit of the gateway. The answer for a whole
  organization has no bound yet (SMA-1014).
- The actions `ManageModels`, `ReadModels`, `ManageModelGrants` and `ReadModelRoutes`, and the
  starter policy revision 15. The gateway service role (`tool_policy_reader`) gets
  `ReadModelRoutes`.
- The event `iam.policy.models.changed`.
- The error codes `model-name-invalid`, `model-limit-exceeded`, `model-credential-limit-exceeded`,
  `model-duplicate-name`, `model-credential-in-use`, `model-credential-not-found`,
  `model-base-url-invalid`, `model-credential-source-unsupported`, `model-secret-too-large`,
  `model-grant-invalid`, `model-grant-limit-exceeded`, `model-credential-scope-mismatch` and
  `model-field-invalid`.

### Changed

- `CreateInvitation` no longer refuses an email that a user already has. A team admin or a
  project admin can invite. IAM checks the organization at accept, not at create.
- The first login no longer applies an invite. JIT provisioning works as it did before SMA-930.
- The capability `iam.invitations` is always on. It no longer depends on an issuer.
- Release note for `0.8.0`: upgrade IAM before the console. During a rolling update, an old
  replica can still apply an invite at a first login, as in `0.7.0`. Send no link before every
  IAM replica runs `0.8.0`. An invite from `0.7.0` has no link until an admin renews it.
- **Rollout order (BREAKING for the gateway):** deploy this IAM before the new gateway. An old
  IAM sends the model state 0 (`MODEL_STATE_UNSPECIFIED`), and the new gateway then fails closed
  for every organization. The organizations must make their vendor keys and models in IAM before
  the new gateway is deployed. See `docs/ops/RUNBOOK-model-credentials.md`.

### Deprecated

- The issuer settings `accept_invitations` and `assume_email_verified`, and the chart value
  `oidc.assumeEmailVerified`. They still parse and have no effect. IAM writes one `warn` line at
  boot for each setting that is set. A later release removes them.

### Removed

- The audit action `ApplyInvitation`. IAM no longer writes it.
- The invitation states `failed` and the failure keys no longer reach a client. IAM writes
  `null` to the `failure` column and never reads it. The proto values stay, so `buf breaking`
  passes.

## [0.7.0] - 2026-12-19

### Added

- Invitations before the first login (SMA-930). A new gRPC service `InvitationService` with the
  HTTP calls `POST /v1/invitations`, `GET /v1/invitations` and `DELETE /v1/invitations/{id}`.
  An admin invites a person by email at an organization, a team or a project, with the admin role
  or the member role of the level. At the first login of a new identity, IAM gives the
  membership and the role of each pending invitation for a verified email. An invitation expires
  14 days after it is made. IAM sends no email and makes no account at the identity provider.
- Two settings for each issuer in `authn.issuers[]`: `accept_invitations` (default `true` with
  exactly one issuer, else `false`) and `assume_email_verified` (default `false`). The chart
  exposes `oidc.assumeEmailVerified`.
- The capability `iam.invitations`. It is on when at least one issuer can accept invitations.
- The audit actions `CreateInvitation`, `CancelInvitation` and `ApplyInvitation`, and a `warn` log
  line that names `assume_email_verified` when the access token has no `email_verified` claim.
- `IntrospectResponse.authorized_party` (REST: `authorized_party`, absent when empty) (SMA-954).
  It holds the OAuth client of a proved access token: `azp`, then `client_id`. A token with `act`
  gives an empty value.
- Tool grants for teams, projects and API keys (SMA-917, #656). Three new gRPC calls in
  `ToolPolicyService`: `GetToolGrant`, `PutToolGrant` and `DeleteToolGrant`. They have no HTTP
  twin. A grant lists the tools that the subject may call. A lower level can only remove tools
  that the level above allows. IAM turns the grants into generated Cedar `forbid` rules, and
  serves them with the live tenant policy set of the organization. An organization with no live
  set gets no grant rules. The calls need the capability `iam.tool.policies`. Without it, they
  answer `capability-disabled`.
- Two IAM actions, `ManageToolGrants` (a write) and `ReadToolGrants` (a read) (SMA-917, #656).
  The roles `org_admin`, `team_admin` and `project_admin` hold both. The starter policy revision
  is now 14. A tenant policy id with the prefix `grant/` is reserved and IAM refuses it.
- New error reasons `tool-grant-unknown-tool`, `tool-grant-exceeds-parent`,
  `tool-grant-subject-invalid`, `tool-grant-subject-archived` and `tool-grant-set-too-large`
  (codes 71 to 75) (SMA-917, #656).
- The setting `tool_policies.max_grant_bytes` (default 524288, env
  `IAM_TOOL_POLICIES__MAX_GRANT_BYTES`). It limits the generated grant rules of one
  organization. IAM refuses to start when `max_result_bytes` plus this value plus 262144 is
  not below 4194304 (SMA-917, #656).
- `CheckAgentPrincipalResponse.principal_kind` (SMA-954, #647). It holds the stored kind of the
  principal. It is `UNSPECIFIED` when `in_org` is false.
- The section `[health]` with four settings: `db_monitor_enabled` (default `true`),
  `db_ping_interval_ms` (5000), `db_ping_timeout_ms` (2000) and `db_failure_threshold` (3)
  (SMA-937, #645). A new metric `iam_grpc_health_serving` shows the gRPC health.

### Changed

- `LookupUserForMembership` finds an exact email first. Without an exact match, it returns the one
  user whose email matches in ASCII lower case. When two or more users match in this way, the call
  answers `not-found` (SMA-930).
- Invite people only after every IAM replica has this version. An old replica can serve a first
  login and ignore the invitation (SMA-930).
- IAM adds a new database index on the `user` table, `ix_user_email_lower`. The migration builds it
  at startup. The build holds a SHARE lock on `user`: first logins, user creates and email changes
  wait during the build. The four foreign keys of the new table `invitation` also take a SHARE ROW
  EXCLUSIVE lock on `organization`, `team`, `project` and `role`, held until the commit. So writes
  to these four tables wait during the build too. With a pre-built index there is no build and no
  such wait. The migration waits at most 5 s for the lock. On a large table, an operator
  builds the index before the upgrade with
  `CREATE INDEX CONCURRENTLY ix_user_email_lower ON "user" (lower(email COLLATE "C"));`. IAM refuses
  to start when the index exists but is INVALID, or when its definition differs (SMA-930).
- A request with the header `paigasus-agent-egress` is refused (403 / `PERMISSION_DENIED`) for
  `PutPolicy`, `DeletePolicy`, `RetireSystemPolicy`, `ManageToolPolicies`,
  `ManageToolPolicyFloor`, `ManageToolPolicySettings`, `ManageToolCatalog`,
  `ManageCredentials` and `ManageMcpServers`. An MCP server registration chooses which server a
  tool call reaches. The deny audit names `agent_egress` (SMA-954).
- The gRPC health of IAM follows the database (SMA-937, #645). After the boot, IAM reports
  `NOT_SERVING` after 3 failed pings in sequence, and `SERVING` again after one good ping. Before,
  it reported `SERVING` for good. Set `health.db_monitor_enabled = false` to get the old
  behavior.
- The calls that revoke a role grant refuse to remove the last active admin of a node. The
  roles are `org_admin`, `team_admin` and `project_admin`. The answer is `last-admin`
  (gRPC `FAILED_PRECONDITION`, HTTP 409). No caller bypasses this, a platform admin included.
  Grant the role to another principal first (SMA-932, #620).
- The request header `paigasus-agent-egress` now also refuses `ManageToolGrants` (SMA-917, #656).
- The migration `m0021_tool_grants` makes five tables, and it refuses to run when the live
  tenant policy set of an organization uses the `@id` prefix `grant/`. IAM does not start then.
  The error names the organization. Rename the policy and save the set first. The four foreign
  keys to `organization` take a SHARE ROW EXCLUSIVE lock on `organization`, with a lock wait of
  5 s. An older IAM ignores the tables, and does not enforce the grants. The down step drops all
  five tables and all grants (SMA-917, #656).
- The served version of a tenant policy set is now `(tenant_version << 32) | grants_version`. So
  each gateway compiles each set again, one time, after the upgrade (SMA-917, #656).

## [0.6.0] - 2026-12-12

### Added

- A gRPC call `UserService.BatchGetUsers` and its HTTP twin `POST /v1/users/batch-get`
  (SMA-933, #618). It returns the users for 1 to 200 principal PRNs. It is authorized like
  `SearchUsers`: an empty scope needs `SearchUsers` at Root, and a scope needs
  `ListMemberships` on the node. IAM leaves out every PRN that is not a user in the scope,
  with no error. The call adds no action and writes no audit row.

### Changed

- The scoped `SearchUsers` now also finds a user who has a role grant, and no membership, on
  the scope node or on a node below it (SMA-933, #618). An example is the creator of an
  organization, who gets `org_admin` and no membership. A grant at Root does not count.

## [0.5.0] - 2026-12-12

### Added

- Two gRPC calls in `UserService`: `SearchUsers` and `LookupUserForMembership` (SMA-928, #608).
  `SearchUsers` finds users by a part of the email or the display name. It takes an optional
  tenancy scope and a keyset cursor. IAM refuses a trimmed query over 200 characters. A caller
  needs the new `SearchUsers` action. The same calls are available over HTTP.
  `LookupUserForMembership` finds one user by exact email and writes an audit row.
- Two IAM actions, `ManageCredentials` (a write) and `ReadCredentials` (a read), for the
  credential vault of the agent host. The `agent_admin` role holds both. The `org_admin` role
  holds `ReadCredentials`. `ManageCredentials` is a non-restore write, so the
  `forbid-archived-writes` policy covers it. `STARTER_POLICY_REVISION` moves from 11 to 12
  (SMA-919, #609).
- The MCP server registry (SMA-926, #610). Migration m0020 adds the table `mcp_server`. The tool
  policy service gets the calls `PutMcpServer`, `DeleteMcpServer` and `ListMcpServers`. The
  new actions are `ManageMcpServers` and `ReadMcpServers`. A new setting,
  `[tool_policies] max_mcp_servers` (`IAM_TOOL_POLICIES__MAX_MCP_SERVERS`), sets the most servers
  for one organization. The default is 50. The range is 1 to 1000. A put of a new label over the
  limit fails with `mcp-server-limit-exceeded`.
- Agent tool-call permissions (SMA-793, #580). Migration m0019 stores the agent policy set. The
  tool policy service serves it. IAM gets the agent principal check and the principal bind
  check. A new `agent_host` role exists. Only a platform admin can grant it, also for the API key
  issue and bind.
- `WhoAmIResponse` has the new field `email`. It holds the email of the caller. It is empty for a
  service account (SMA-792, #597).

### Changed

- rustls uses the aws-lc-rs provider, with post-quantum key exchange (SMA-912, #606).
- The membership listing port has a new name. IAM no longer has the unused `list_by_node`
  (SMA-719, #603).

### Fixed

- A stale policy snapshot no longer lets parallel decisions run on the old snapshot. A stale
  caller now waits for the reload that runs, so a new grant applies and a revoked grant stops
  (SMA-928, #608).
- The wait for a policy reload ends after 2 seconds, and the decision then uses the current
  snapshot. A caller that waited for a failed reload does not repeat it. After one wait times out,
  later decisions do not wait again for the same hung reload. The counter
  `iam_authz_policy_snapshot_reloads_total` gets the outcomes `wait_timed_out` and
  `wait_skipped` (SMA-928, #608).

## [0.4.0] - 2026-12-04

### Added

- The tool policy settings hold the judge opt-in flag of the tenant. Migration m0018 adds the
  column `judge` (boolean, default `false`) to `tool_policy_settings`. `ToolPolicySettings` has
  the new field `judge`. `PutToolPolicySettingsRequest` has the new field `optional bool judge`.
  When the field is absent, the flag does not change. In REST, an absent key and `null` keep the
  flag. The audit detail has `judge_before` and `judge_after` only when the request carries
  `judge`. The `iam.policy.tool_settings.changed` event carries `judge`. Rollback note: the down
  migration drops the column. A tenant that opted in then loses the opt-in, and the gateway
  stops sending its calls to the judge. Re-apply the flag by hand after the next `up` (SMA-857).
- The tool policy settings hold a list of webhook providers that the tenant opts in to. Migration
  m0016 adds the column `webhooks` to `tool_policy_settings`. `ToolPolicySettings` has the new
  field `webhooks`. `PutToolPolicySettingsRequest` has the new field `WebhookOptIn webhooks`. When
  the field is absent, the list does not change. An empty list clears it. In REST, an absent key
  and `null` keep the list. A name must match `[a-z0-9_]{1,64}`, and a list has at most 16 distinct
  names. Else the error reason is `invalid-webhook-opt-in` (reason 64, field `webhooks`). The
  audit detail and the `iam.policy.tool_settings.changed` event carry the list.
- Rollout note: a down migration, or an older IAM, gives every tenant an empty list. An older IAM
  ignores the REST key `webhooks` and answers 200 without it stored (SMA-856).
- A new setting, `[tool_policies] history_conditions` (`IAM_TOOL_POLICIES__HISTORY_CONDITIONS`),
  lets a tool policy set hold a history rule (`count_within`, `sum_within` or `formerly`). It is
  `false` by default. Then IAM refuses such a save with `tool-policy-history-unsupported`. Turn it
  on only when the gateway evaluates history conditions (SMA-753).
- A new read action, `ExportToolDecisions`, lets the `org_admin` role export the tool decision
  trace of its own organization from the gateway. A new gRPC call, `AuthorizeAudited`, lets the
  gateway check the action and write one audit row for each call. The audit log gets the outcome
  `allowed`. Migration `m0017_audit_log_allowed` adds a monthly partition for it. IAM prunes the
  `allowed` partitions with the same `committed_months` value as the other committed partitions
  (SMA-802).

### Fixed

- Boot does not overwrite an operator policy at a starter policy id any more. A release that adds
  a starter policy reserves its id. An older release did not reserve it, so its `PutPolicy` could
  create an operator policy with that id. Boot replaced that policy with the starter policy, and
  the operator policy stopped governing decisions. Now boot checks every starter id before it
  writes a starter row. If an operator policy uses a starter id, boot writes no policy row and
  does not start. (Migrations run before this check.) The reconciliation loop checks each row
  again. A collision that only the loop finds also stops boot, but the other starter rows can
  converge first, also the rows after the colliding row. Boot never changes the colliding row. A
  row whose reconciliation fails is checked again, and boot stops when that check also fails.
  The error names each colliding id and tells the operator to rename the policy. There is no
  automatic rename. The new `operator_collision` outcome of
  `iam_starter_policy_reconciles_total` counts each colliding id. This applies to every starter
  policy, for example `tool_policy_reader` and `agent_event_writer` (SMA-787 follow-up).

## [0.3.0] - 2026-11-20

### Added

- A new table, `[authn.dpop]`, turns on the DPoP proof check of the gateway path (RFC 9449). It is
  off by default. With `enabled = true`, `Introspect` accepts a new `dpop` context with the proof,
  the method and the path. IAM checks the proof against `forwarded_base_urls` before the identity
  lookup. `IsAuthorized` alone accepts one follow-up with `authorization: DPoP` and `dpop`
  metadata, once, as a self-query. The HTTP and gRPC API of IAM keep refusing the DPoP scheme
  (SMA-700).
- Two new error reasons: `invalid-dpop-proof` (gRPC `Unauthenticated`) and `dpop-quota-exceeded`
  (gRPC `ResourceExhausted`, with `RetryInfo`). A full replay store answers `authn-unavailable`
  (SMA-700).
- IAM refuses to boot in these cases (SMA-700):
  - DPoP is on and `forwarded_base_urls` is empty.
  - A URL is not `https` and not loopback `http`.
  - A URL has a query, a fragment or user info.
  - The window is outside 1 to 300 seconds.
  - A quota is 0, or is above the capacity.
- The Helm chart has two new values: `zones.iam.backend.dpop.enabled` and
  `zones.iam.backend.dpop.forwardedBaseUrls`. The default render does not change (SMA-700).
- Each `[[authn.issuers]]` entry has a new setting, `access_token_required_claims`. It is a list
  of claim names that the IdP puts into every access token and into no ID token. For Zitadel, use
  `["jti"]`. The default is an empty list, and then IAM adds no new check. IAM refuses the same
  names as for `id_token_marker_claims`, and a name that is in both lists. IAM does not boot when
  a list breaks one of these rules (SMA-731).
- IAM refuses a verified token that does not carry a configured claim, or carries it with the
  value `null`. The refusal is `NotAnAccessToken`. IAM logs it at `info` with the issuer, the
  marker `missing claim <name>` and its own message, "refused a bearer token: it does not carry a
  claim that the issuer configuration requires". The line does not show a claim value. The check
  fails closed (SMA-731).
- An issuer with only `access_token_required_claims` also uses the strict decode of SMA-703. IAM
  then refuses a token with a repeated top-level member as `Malformed` (SMA-731).
- At boot, IAM writes one `info` line for each issuer that has configured required claims. The
  line names the issuer and the claim names (SMA-731).
- The Helm chart has a new value, `oidc.accessTokenRequiredClaims`. It renders the list into
  `IAM_AUTHN__ISSUERS`. The default is `[]`, and the render does not change. A change of the value
  restarts the IAM pod (SMA-731).

- A new table, `[tool_policies]`, turns on the tool catalog and the tool policy sets of an
  organization. It is off by default (`enabled = false`). With `enabled = true`, IAM runs the
  policy compiler child process `compiler_path` once at boot. If the compiler is missing, IAM
  still boots and the feature reports `capability-disabled`. The table also sets the compiler
  limits: `compile_timeout_ms`, `max_source_bytes`, `max_result_bytes`, `rlimit_as_bytes`,
  `rlimit_cpu_secs`, `compiler_permits` and `max_window_secs`. It sets the catalog limits:
  `max_tools`, `max_input_schema_bytes`, `max_schema_depth` and `max_catalog_response_bytes`
  (SMA-774).
- IAM gets a tool catalog for each organization, and a tool policy set with a version history.
  The routes are `/v1/organizations/{id}/tools`, `/v1/organizations/{id}/tool-imports`,
  `/v1/organizations/{id}/tool-policy-set` and `/v1/tool-policy-floor`. The gRPC API has the same
  calls. IAM compiles a Dogwood policy source to Cedar in a hardened child process (SMA-774).
- Each organization has two tool policy settings: `mode` (`off`, `log_only` or `enforce`) and
  `fail_mode` (`closed` or `open`). Use `PUT` and `GET` on
  `/v1/organizations/{id}/tool-policy-settings`. The new actions are `ManageToolPolicySettings` and
  `ReadToolPolicies`. The `org_admin` role has both (SMA-775).
- IAM serves the compiled tool policies to the gateway on
  `/v1/organizations/{id}/compiled-tool-policies` and `/v1/compiled-tool-policy-floor`. The gateway
  reads them with a service credential, an API key with the new `tool_policy_reader` role
  (SMA-775).
- IAM compiles the live tool policy sets again after a compiler or schema change. When the output
  differs, or the compile rejects the set, IAM keeps the live version and stores a held version. The
  gateway never reads a held version. An admin lists, accepts or discards a held version on
  `/v1/organizations/{id}/held-tool-policy-versions`. Routes for the whole platform are
  `/v1/held-tool-policy-versions`, `/v1/tool-policy-floor/held-versions/{version}/accept` and
  `/v1/tool-policy-recompile`. A write of the tool catalog fails with
  `tool-policy-recompile-pending` while a held version waits. IAM adds the migration
  `m0015_tool_policy_held_versions` (SMA-781).

### Changed

- The policy compiler uses Dogwood 1.2.0 and `cedar-policy` 4.14.0. `COMPILER_GENERATION` is now 2,
  so IAM compiles the live tool policy sets again after the upgrade. Cedar 4.14 prints
  `context.findings.contains` where it printed `(context.findings).contains`. Dogwood 1.2.0 now
  rejects an impossible policy in its own validation step, before the shape and window checks
  (SMA-800).
- The HTTP clients of IAM use `reqwest` 0.13 with the operating-system trust store. The image no
  longer has a compiled-in Mozilla root list. On Linux, an empty system store with no
  `extra_ca_bundle_path` is a client build error. The `jsonwebtoken` and `async-nats` libraries
  moved to 12 and 0.53 (SMA-809).
- IAM refuses to boot when `outbox.publisher.root_ca_bundle` is set and the broker URL is plain
  `nats://`. `async-nats` 0.53 makes a root certificate imply TLS (SMA-809).

### Security

- The policy compiler moves to `cedar-policy` 4.14.0. This closes the Dependabot alert
  GHSA-c33x-vcv4-vg3g, which needs `cedar-policy` 4.11.1 or newer (SMA-800).

## [0.2.1] - 2026-10-03

### Added

- Each `[[authn.issuers]]` entry has a new setting, `id_token_marker_claims`. It is a list of
  claim names that the IdP puts into its ID token and never into its access token. For Zitadel,
  use `["at_hash", "azp"]`. The default is an empty list, and then IAM adds no new check. IAM
  refuses an empty name, a name with leading or trailing whitespace, a repeated name, and the
  names `iss`, `sub`, `aud` and `exp`. IAM does not boot with such a list (SMA-703).
- IAM refuses a verified token that has a configured claim with any value except `null`. The
  refusal is `NotAnAccessToken`, the same as for the SMA-686 `typ` check. IAM logs it at `info`
  with the issuer and the marker `claim <name>`. The line does not show the claim value. IAM
  writes at most one line for each issuer and defect in 10 seconds (SMA-703).
- At boot, IAM writes one `info` line for each issuer that has configured marker claims. The line
  names the issuer and the claim names (SMA-703).
- The Helm chart has a new value, `oidc.idTokenMarkerClaims`. It renders the list into
  `IAM_AUTHN__ISSUERS`. The default is `[]`, and the render does not change. A change of the value
  restarts the IAM pod (SMA-703).

## [0.2.0] - 2026-10-01

### Added

- `ListRoleGrants` accepts new filters: `scope_prn`, `role_key` and `principal_kind`. A request
  needs a `principal_prn` or a `scope_prn`. IAM refuses an unknown `principal_kind` with the
  reason `invalid-principal-kind`. IAM pages a filtered request. `limit` is 1 to 200, with a
  default of 50. `offset` is 0 or more, with a default of 0. IAM orders the page by
  `principal_id`, then `id`. `scope_prn` matches its scope exactly. It does not match a
  descendant scope (SMA-676).
- `ListMemberships` accepts a `principal_kind` filter. IAM refuses an unknown value with the same
  reason, `invalid-principal-kind` (SMA-676).
- `GrantRole` is idempotent. A repeat grant for the same principal, role and scope returns the
  existing grant and writes nothing new. A race between two concurrent grants for the same
  principal, role and scope also returns one grant to both callers. Before, a repeat grant failed
  with `internal` (HTTP 500) (SMA-676).
- IAM adds a new database index. It speeds up a scope-filtered role grant query with no
  principal. The migration builds the index at startup. IAM refuses to start when the index
  already exists but its definition differs. IAM also refuses to start when the index exists but
  is INVALID. The build holds a SHARE lock on `role_grant`, with `lock_timeout = '5s'`: grants
  and revokes wait during the build. On a large table, an operator builds the index
  CONCURRENTLY before the upgrade (SMA-699).
- IAM logs a refused just-in-time provisioning at `warn`. The line starts with
  `just-in-time provisioning failed`. The line names the defect (`missing_email` or
  `email_conflict`). The line also names the issuer. For `missing_email`, the field `email_claim`
  tells if the claim is absent or invalid. The line does not show the email, the subject, the name
  or the token. IAM writes at most one line for each issuer and defect in 10 seconds. Before, IAM
  answered `403 provisioning-failed` and logged nothing (SMA-698).
- The counter `iam_jit_provisioning_failures_total` carries the label `defect`. It counts each
  refused request. The log rate limit does not apply to it. Both series start at zero when
  metrics are on (SMA-698).
- IAM logs a refused request at `info` when the identity is not provisioned and the issuer has
  `jit_provisioning = false`. The line starts with
  `request refused: the identity is not provisioned`. The line names the issuer and has the
  fields `reason="jit_disabled"` and `suppressed`. The line does not show the subject, the email,
  another claim or the token. Each IAM replica writes at most one line for each issuer in
  10 seconds. `Introspect` writes no line. Before, IAM answered `403 identity-not-provisioned`
  (gRPC `PermissionDenied`) and logged nothing (SMA-707).
- `UserService` has four new operator calls: `FindUserByEmail`, `LinkExternalIdentity`,
  `UnlinkExternalIdentity` and `ChangeUserEmail`. They repair a user who cannot sign in because
  of `email_conflict`. Over HTTP they are `POST /v1/users/find-by-email`,
  `POST /v1/users/{id}/external-identities`,
  `POST /v1/users/{id}/external-identities/{identity_id}/unlink` and
  `POST /v1/users/{id}/email`. `{id}` is the user's principal uuid (SMA-712).
- Each of the four calls checks a Cedar action at Root. The three writes have new actions:
  `LinkExternalIdentity`, `UnlinkExternalIdentity` and `ChangeUserEmail`. `FindUserByEmail` uses
  `GetUser`. The `platform_admin` role holds all four. The
  `enforce_tenancy` setting does not switch the check off. The three write actions join the
  `forbid-archived-writes` policy, so the starter policy revision is now 4 (SMA-712).
- `LinkExternalIdentity`, `UnlinkExternalIdentity` and `ChangeUserEmail` need a `reason` of 1 to
  500 characters. Each write and its audit entry commit in one transaction. The audit entry
  names the actor, the user and the reason. A link that the user already holds, and an email that
  does not change, write nothing and return the current state (SMA-712).
- The four calls add these error reasons: `invalid-reason`, `unknown-issuer` and
  `invalid-subject` (HTTP 400), `external-identity-exists` (HTTP 409) and
  `cannot-unlink-own-identity` (HTTP 409). `unknown-issuer` means
  that the issuer is not one of the configured `authn.issuers`. `external-identity-exists` means
  that another user holds the issuer and subject pair. `cannot-unlink-own-identity` means that
  the caller tried to remove the identity of its own OIDC login (SMA-712).

### Changed

- Over HTTP, IAM refuses a non-numeric `limit` or `offset` on the `ListRoleGrants`
  principal-only path with 400 `invalid-query-parameter`. Before, IAM ignored it (SMA-676).
- When the outbox relay is on, IAM sets the counter `iam_outbox_relay_publish_failures_total`
  to zero at startup, before the listener binds. Before, the series did not exist until the
  first publish failure. Prometheus `increase()` now sees that first failure (SMA-713).

### Fixed

- Two first logins of the same identity at the same time both succeed. Before, in Postgres the
  second login failed on the email and got `403 provisioning-failed` (SMA-698).
- IAM confirms the owner PRN of `CreateServiceAccount` and `ListServiceAccounts` against
  storage. IAM also confirms the scope PRN of `IssueApiKey`. Before, IAM did not check the
  organization slot or the region of these PRNs. IAM accepted a forged value. Now IAM refuses
  a PRN that differs from the stored PRN with `prn-mismatch` (HTTP 400), and an unknown node
  with `not-found`. IAM writes and returns the stored PRN. `IssueApiKey` now also authorizes
  `IssueApiKey` at the scope node. A refused PRN mismatch writes one warning line (SMA-646).
- IAM confirms the principal PRN of `ListMemberships` with a principal filter, of `GrantRole`
  and of `ListRoleGrants` with a principal filter against storage. Before, IAM used only the
  uuid. A forged region or organization slot listed the real principal's data. For `GrantRole`,
  IAM wrote the forged PRN into the outbox event and the response. Now IAM refuses a PRN that
  differs from the stored PRN with `prn-mismatch` (HTTP 400). IAM answers `not-found` for an
  unknown principal uuid (SMA-649).
- A bootstrap-admin seed that loses a concurrent race is now a success. IAM no longer
  increments `iam_bootstrap_admin_seed_failures_total{stage="txn"}` for it. IAM no longer logs
  the lockout warning for it either (SMA-676).

### Security

- IAM refuses a bearer token that is an ID token or a back-channel logout token. The markers are
  a `typ` claim of `ID` or `Logout` (Keycloak), a header `typ` of `logout+jwt`, or the
  back-channel logout `events` claim. Before, IAM accepted such a token when its `aud` held the
  accepted audience, which is the client id in the default chart configuration (SMA-686).
- IAM refuses a token with no `aud` as an audience mismatch. It logs a wrong or missing audience
  and a refused non-access token at `info`. The line names the issuer and a static or configured
  detail. IAM writes at most one line per issuer and kind in 10 seconds. Before, nothing logged
  these refusals, although the chart runbook said a wrong audience did (SMA-686).
- IAM refuses a sender-constrained access token: a token with a non-null `cnf` claim, or with a
  Keycloak `typ` of `DPoP`. Before, IAM accepted a DPoP-bound or mTLS-bound token as a plain
  bearer token, so the sender constraint did not protect it. IAM logs the refusal at `info` with
  the issuer and the marker (SMA-690).

## [0.1.0] - 2026-09-20

### Added

- The first released container image: `ghcr.io/smk1085/paigasus-iam` and
  `docker.io/smaschek/paigasus-iam` (SMA-658).
