# SMA-954: Deferred approvals — stop self-approval through a vault credential

Status: approved by Sven on 2026-12-17 (after two spec challenges). Date: 2026-12-17. Linear: SMA-954.
Parent risk: SMA-795 spec (`2026-12-15-sma-795-deferred-approvals-design.md`) risk R9 and
coordinator's call C42.

## 1. Intent

SMA-795 lets only the inbox principal decide a deferred tool call, and it refuses API keys (C13).
An agent can still approve its own tool call if the user puts one of their own credentials into
the credential vault (SMA-794). This issue closes the two paths that we know, and records the
paths that stay open (§9).

**Path P1: an IdP token.** The user gets a refresh token from a public IdP client (for example
`paigasus-cli`, which needs no secret). The user stores it as an `OAuthRefresh` credential with
the IdP `token_url`, bound to the public host of the agent host. The egress sidecar refreshes the
token and injects `Authorization: Bearer …` into each request of the agent to that host. The agent
then calls the reply route as the user. The agent never sees the token. A `StaticHeader`
credential with `authorization` and a copied token is the same path.

**Path P2: the console session cookie.** The user copies the gateway-console session cookie
(`__Host-pgs_sid`) from the browser. The user stores it as a `StaticHeader` credential with the
header `cookie`, bound to the console host. The agent sends the approval form POST to the console
and sets the `Origin` header itself. `SameSite=Lax` gives no protection, because the agent is not
a browser. The console BFF then calls the reply route with the user's console token.

Both paths need a deliberate act of the user. The goal is that a deliberate act of this kind does
not turn into an approval that the agent makes.

**Path P3: the agent gets its own console session** (R3 of the first draft). The agent finishes an
IdP login itself (for example with an IdP admin credential from the vault, a one-header login or
an e-mail login link) and gets a real console session cookie in a response. This issue
**narrows** it with a second layer, the **agent marker** (§6.7). The egress sidecar is the one exit
point of all sandbox traffic, so it marks every request of an agent. The approval routes and both
consoles refuse a marked request. The marker does not close P3: a relay that the agent drives
through the sidecar sends its own requests without the marker (R11). The real control for P3 is
the operator setting I5.

**Today these paths are latent.** No shipped code sends sandbox traffic through the sidecar: the
agent host uses the control socket only for `Seal` and never calls `RegisterRun`; the agent host
has no sandbox network tool; and the chart does not deploy the sidecar (SMA-924). The work that
turns the sandbox egress on (SMA-794 "Core PR 3", SMA-924) must prove the marker end to end (§6.8).

Sven asked whether SPIFFE can identify the agent. It cannot here, for three reasons. An SVID of
the sidecar ends at an ingress that terminates TLS, and reaches the target only as a forwarded
header (XFCC), with the same loss risk as the marker (I6). Browsers carry no SVID, so an SVID is
also only a deny signal. And the sidecar would show a workload identity to every outside host.
SPIFFE could authenticate the console as the only caller of the approval routes, which is a
positive, fail-closed signal for P1 next to step 2a. That is a possible later project (N4).

## 2. Goals, non-goals, anti-goals

- G1. The approval routes (read and decide, HTTP and gRPC) accept only an OIDC access token that
  an approver client got from an approver issuer. The agent host reads the client from IAM, not
  from the token.
- G2. The credential vault refuses `cookie` as the header of a static credential, at write time
  and at run time.
- G3. Every refusal is fail closed. A missing value, an older IAM, an unknown token type or a
  missing setting gives a refusal, never an approval. (Exception: the agent marker is a deny
  signal, so its loss on the way fails open. That is why it is the second layer, not the first.)
- G4. Defence in depth: the egress sidecar marks every request that it forwards. The agent host
  approval routes and every console request refuse a marked request. This narrows P3 and is a
  second layer for P1 and P2.
- N1. No egress refusal by host name (option (a) of R9). Sven chose option (b) only.
- N2. No step-up login (`auth_time`, `max_age`) for an approval. P3 is narrowed by the marker and
  relies on I5 (R3, R11).
- N4. No SPIFFE or other workload identity in this issue (§1).
- N3. No check of the client (step 2a) on agent host routes other than the approval routes, and
  none on IAM routes. The agent marker is refused on the policy routes (G5, §6.9).
- G5. The agent host and IAM refuse a marked request on every route that changes what an agent may
  do or whether a tool call defers (§6.9). This closes the sidecar path of R4.
- A1. A design that depends on a complete list of host names. One missing name would leave the
  attack open, and nothing would detect it.
- A2. A check of a claim that IAM did not verify.

## 3. Constraints and facts

- The agent host does not verify JWTs. It calls IAM `Introspect` (gRPC) and trusts the response.
  `IntrospectResponse.issuer` (field 3) already holds the verified issuer.
- IAM accepts a list of issuers (`OidcAuthenticator::new(issuers: Vec<IssuerConfig>, …)`), and one
  principal can have identities from more than one issuer (SMA-712). A client id is unique only
  inside one issuer.
- Keycloak access tokens carry `azp` and the payload `typ` `Bearer` (or `DPoP` for a DPoP-bound
  token). Keycloak ID tokens carry `typ` `ID`, which IAM refuses (SMA-686). Zitadel access tokens
  carry `client_id` and no `azp`, and no `typ`. The fixtures in
  `paigasus-iam/src/adapters/oidc/validator.rs` show both forms.
- For an issuer whose tokens have no `typ`, IAM refuses an ID token only if the operator sets
  `id_token_marker_claims` or `access_token_required_claims` for that issuer (SMA-703, SMA-731).
  Both lists are empty by default. With empty lists, IAM accepts a Zitadel ID token
  (`empty_marker_list_keeps_the_sma_686_behaviour`). The console puts its ID token in the browser
  URL on each logout (`id_token_hint`).
- `IssuerConfig` and the validator already know, per issuer, whether either list is set.
- The kind realm (`ci/kind/realm/paigasus-realm.json`) has one client, `paigasus-console`,
  confidential (`client-secret`). The public client `paigasus-cli` exists in the IAM and
  `paigasus-auth` test realms (`keycloak_e2e.rs` gets real tokens from it).
- The gateway-console calls `GetApproval` and `DecideApproval` with `session.accessToken`
  (`ts/apps/gateway-console/lib/agents.ts`, `approvalClientForAction`). This is the user's own
  access token from the console login, so its `azp` is the console client. There is no token
  exchange and no service token on this path. The BFF keeps the token on the server.
- `authorize` in `application/approvals.rs` serves both `get` and `decide`, on HTTP and gRPC.
- No chart test fixture and no kind configuration contains `[approvals]`. The chart passes
  `agentHost.configToml` as text and does not parse it.
- Agent host 0.5.0 came out on 2026-12-11, before SMA-795. `[approvals]` is not released. The
  `[Unreleased]` section of the agent host CHANGELOG has no SMA-795 entry yet.
- `ApprovalsConfig` has `deny_unknown_fields`. An older binary does not start with a new key.
- The vault validation is in `paigasus-egress-core`. The agent host calls `validate_draft` at write
  time. The sidecar calls `check_binding` at run time, which calls `Injection::for_static`. Today
  `validate_header` checks a deny list and three prefixes; `for_static` checks only that the name
  parses. The chart does not deploy the sidecar yet (SMA-924), so it can run at another version.
- Rust edition 2024, rust-version 1.95. SPDX headers. `contracts:generate` regenerates the Rust,
  Python and TypeScript bindings (codegen-drift gate).

### 3.1 IdP preconditions of the client binding

Step 2a (§6.3) is only as strong as these IdP settings. The README of the agent host lists them.

| # | Precondition | Checked by the product? |
|---|---|---|
| I1 | Every approver client is confidential. Its secret is only in the console BFF. | No. The kind realm meets it. |
| I2 | No other client can exchange a token into an approver client (token exchange V1, impersonation). | No. The kind realm has no token exchange. |
| I3 | The approver issuer's ID tokens are not access tokens to IAM. | Yes, fail closed: §6.2 fills `authorized_party` only for a token that IAM knows is an access token. |
| I4 | The allow-list names the issuer of each client. | Yes: the config shape (§6.3). |
| I5 | **Required.** No inbox principal has IdP admin or impersonation rights, and no IdP login can be finished by one header or by a link alone without a second factor. | No. This is the real control for P3 (R3, R11). |
| I6 | Every hop between the sidecar and the agent host or a console forwards `paigasus-agent-egress`. | No. Q3 proves it for Traefik 3.7 in kind, for the consoles only. The README has a post-deploy check for the public endpoint path only. The sandbox acceptance check covers the rest (§6.8). |

## 4. Decisions by Sven

- D1. Option (b) only: client binding on the reply route. Option (a), the egress refusal by host,
  is not built.
- D2. The approach: IAM returns the client of the token in a new introspection field, and the
  agent host compares it with a configured list.
- D3. Path P2 is closed in this issue: the vault refuses `cookie` as a credential header.
- D4. The agent marker from the egress sidecar is built in this issue, as a second layer next to
  the client binding (§6.7). SPIFFE is not a fix for this problem.
- D5. The marker refusal on the policy routes is in this PR (§6.9).
- D6. One kind journey in this PR: the marker check through the real ingress (§6.10). The full
  journey with a real console decision needs IAM and the agent host in kind; it is not in this PR.
- D7. The acceptance row for the sandbox egress work is written on SMA-924 now (§6.8).
- D8. R10 is accepted.

## 5. Approaches (considered)

- **Chosen: IAM returns the client, the agent host checks it.** IAM verifies the token and already
  reads its claims. The agent host owns the approval rule. Each part does what it owns.
- Rejected: the agent host reads `azp` from the JWT itself. The agent host does not verify the
  signature, so the claim is not trustworthy (A2).
- Rejected: IAM refuses the token for the reply route. IAM would need to know the agent host's
  routes, and every other caller of `Introspect` would need a different rule.
- Rejected for P2: accept it as a residual risk; or a step-up login at the console. The first
  leaves a known path open. The second is a large change to the console and to IAM.
- Rejected for I3: a new per-issuer IAM setting that turns the field on. The rule in §6.2 uses
  facts that IAM already has, so it needs no new setting and is fail closed by default.

## 6. Design

### 6.1 Contract

`contracts/proto/paigasus/iam/v1/iam.proto`, message `IntrospectResponse`:

```proto
  // The OAuth client that the access token was issued to, as IAM verified it (SMA-954). Empty
  // when IAM cannot name the client with confidence: see the IAM README. Compare it together
  // with `issuer`: a client id is unique only inside one issuer.
  string authorized_party = 9;
```

The field is additive. An older IAM sends an empty string. `WhoAmIResponse` does not change.

### 6.2 IAM

- `WireClaims` (`validator.rs`) gets `azp`, `client_id` and `act`, each `Option<serde_json::Value>`
  like `typ` and `cnf`, so that a wrong type never makes a token `Malformed`. The string rule runs
  after the decode. The marker-claims path, which rejects a repeated member, covers them too.
- The validator computes the authorized party. Rules, in order:
  1. **Access token proof (I3).** The token is a proved access token when its payload `typ` is the
     string `Bearer` or `DPoP` (ASCII case-insensitive), OR its issuer has a non-empty
     `id_token_marker_claims` or `access_token_required_claims` list. Otherwise: `None`.
  2. **Delegation.** A token with an `act` member (RFC 8693) gives `None`.
  3. **The claim.** A string is valid when it is 1 to 256 bytes with no control character.
     - `azp` present and valid, `client_id` absent: `azp`.
     - `azp` absent, `client_id` present and valid: `client_id`.
     - Both present, both valid and equal: that value.
     - Any other case (an invalid `azp` or `client_id`, two values that differ, neither present):
       `None`. There is no fallback from an invalid `azp` to `client_id`.
  4. `aud` is never read for this.
- `ValidatedClaims` (`paigasus-iam-core/src/authn.rs`) gets `authorized_party: Option<String>`.
  `resolve_claims` (`application/authenticate_token.rs`) copies it into
  `Credential::Oidc.authorized_party`.
- `to_introspect_response` (`adapters/grpc/convert.rs`) maps `None` to the empty string. The DPoP
  path (`introspect_dpop`) uses the same mapping. The patterns that bind all fields of
  `Credential::Oidc` with no `..` (`convert.rs`, `adapters/http/dto.rs`) are updated.
- The HTTP `IntrospectResponseDto` (`adapters/http/dto.rs`) gets the field as
  `authorized_party: Option<String>` (absent when `None`), so the REST and gRPC answers agree.
- `Credential` derives `Debug`. The value is not a secret, so this is acceptable, but no new IAM
  log line prints it.
- The IAM README states the rule and the supported IdPs: Keycloak (`azp` and `typ`), Zitadel
  (`client_id`, with an ID-token defence list set). Any other IdP gives an empty field (for example
  an IdP that uses `cid`), and the agent host then refuses every approval. That is intended.

### 6.3 Agent host

- `CallerKind::Oidc` (`application/auth.rs`) gets `issuer: String` and
  `authorized_party: Option<String>`. The HTTP `authenticate` (`adapters/http/auth.rs`) maps an
  empty `authorized_party` to `None`.
- `ApprovalsConfig` (`config.rs`) gets a required key:

  ```toml
  [approvals]
  # The OAuth clients whose access tokens can read and decide an approval. Usually the
  # gateway-console client. The issuer must equal the issuer that IAM reports, byte for byte.
  approver_clients = [
    { issuer = "https://idp.example.com/realms/paigasus", client_id = "paigasus-console" },
  ]
  ```

  Validation at boot: 1 to 16 entries; each `issuer` is an `https` URL of at most 2048 bytes;
  each `client_id` is 1 to 256 bytes with no control character and no leading or trailing white
  space; no two entries are equal. A missing or empty list is a boot error that names
  `approvals.approver_clients`. Each entry has `deny_unknown_fields`.
- `main.rs` builds a validated value type, for example `ApproverClients`, and passes it to
  `ApprovalDesk::new`. The application layer does not read `ApprovalsConfig`.
- `authorize` gets step 2a, directly after step 2 (C13). `authorize` serves `get` and `decide`, so
  both are checked:

  > 2a. The token was issued to an approver client. `authorized_party` is `Some(c)`, and the pair
  > (`issuer`, `c`) equals one entry of `approver_clients` (exact, case-sensitive). Otherwise
  > `ReplyError::Forbidden`.

  The step comes before step 3, so a caller from a wrong client learns nothing about the token,
  the row or the MAC. The answer is the existing 403 `approval-forbidden` (gRPC
  `PERMISSION_DENIED`). No new error reason.
- The refusal message to the caller does not change.
- **Log and metric.** A step-2a refusal writes one `warn` line, rate-limited like the existing
  IAM refusal lines: `approval refused: the token is not from an approver client`, with the
  caller's principal PRN, the issuer and the client id (`authorized_party`, or `none`). These
  values are verified by IAM and are not secrets; the operator needs them to fix a wrong
  allow-list entry. The counter `agent_host_approval_refusals_total{reason="client"}` counts it.
  The counter is primed at zero at boot (repository rule for new counters).
- `ReplyError::Forbidden` from step 2a and from step 4 stay one variant for the caller. The log
  and the metric label separate them.

### 6.4 Credential vault (P2)

- `paigasus-egress-core` gets one shared name rule, for example
  `pub fn check_credential_header(name: &str) -> Result<(), FieldError>`. It lower-cases the name
  and refuses: a name that does not parse, the names of `DENIED_HEADERS` (now with `cookie`), and
  the prefixes `proxy-`, `x-forwarded-` and `:`. `validate_header` (write time) and
  `Injection::for_static` (run time, through `check_binding` in the sidecar) both call it, so the
  two rules cannot drift.
- A `StaticHeader` credential with `cookie` that exists already is then `InvalidBinding` at run
  time: it is not injected, and its hosts go into `blocked`, so the agent gets 403
  `credential_unusable` for that host. The row stays `active`. The operator signal is the existing
  `invalid_binding` skip label; the README names it.
- The write-time error is the existing 400 `invalid-credential-field` with the field `header`.

### 6.5 Credential kinds (record of the analysis)

| Kind | Result after this change |
|---|---|
| `StaticHeader` `authorization` | A CLI or other client token fails step 2a. A console access token is not visible to the user. |
| `StaticHeader` `cookie` | Refused (§6.4). |
| `StaticHeader`, another header | The agent host and the console read no other auth header. |
| `Basic` | Injects `Authorization: Basic`. The agent host accepts only `Bearer`; the console ignores it. |
| `OAuthRefresh` | The token's client is the client of the refresh token, so step 2a refuses it unless I1 or I2 fails. |
| `OAuthClientCredentials` | Gives a service account principal, which is never an inbox principal (SMA-795 D8). |

### 6.7 The agent marker

**The sidecar.** `HeaderPolicy::prepare` (`paigasus-egress-core/src/policy.rs`) handles every
request that the sidecar forwards, with or without an injection. As its last step it:

1. removes every header named `paigasus-agent-egress` that the agent sent, and
2. inserts `paigasus-agent-egress: 1`.

The marker has a fixed value. It holds no run id, no agent id and no org, because it goes to every
outside host. The sidecar has no setting that turns it off. A WebSocket upgrade request gets it
like any other request. The name is a constant in `paigasus-egress-core`, shared with the agent
host. The TypeScript side has its own constant, and a test pins that both are equal (see §11).

The sidecar refuses to start when `strip_headers` names `paigasus-agent-egress`, so no setting
seems to turn the marker off.

**Marker semantics.** A request is marked when the header `paigasus-agent-egress` is present,
with any value, the empty value included. This is the same on the agent host and in the consoles.

**The agent host.** The HTTP and gRPC adapters read the header (gRPC: the metadata key
`paigasus-agent-egress`) and pass `marked: bool` to `authorize`. `authorize` checks `marked`
first, before any IAM call. It writes the log line and increments the counter itself, so HTTP and
gRPC have one site. A marked request gets 403 `approval-forbidden`. The warn line names the reason
`agent_marker` and is rate-limited like the step-2a line.
`agent_host_approval_refusals_total{reason="agent_marker"}` counts it (primed at zero).

**The consoles: two layers.** The middleware layer of this codebase is not a control (the header of
`ts/packages/paigasus-auth/src/middleware.ts`: "PRESENCE, NEVER VALIDITY"; CVE-2025-29927;
ADR-0017 decision 7). So the authoritative check is on the server side, and the proxy check is a
fast path.

- **Server side (authoritative).** In `@paigasus/auth/server`, `getSession()` returns `null` for a
  marked request (it reads the header with `headers()`). So a marked request never has a session:
  `requireSession()` refuses it, and `approvalClientForAction()` (`ts/apps/gateway-console/lib/agents.ts`)
  returns `relogin`. `createAuthRouteHandler` refuses a marked request to `/auth/login` and
  `/auth/callback` with 403, an empty body and `Cache-Control: no-store`, before any IdP call.
- **Proxy (fast path).** `createAuthMiddleware` answers a marked request with 403, an empty body and
  `no-store`. Both `proxy.ts` files (`ts/apps/gateway-console/proxy.ts`,
  `ts/apps/iam-console/proxy.ts`) change: today they treat a middleware decision as final only when
  it has a `location` header, so a 403 would pass through. They must return every decision that is
  not a "continue" decision (for example `createAuthMiddleware` returns a discriminated result).
- The proxy has no logger (import boundary), so a console refusal writes no Paigasus log line. The
  signals are the sidecar's request audit line (`log_request`, status 403, path) and the ingress
  access log.
- Next 16.5.0 makes its internal `_next/image` request with `headers: {}`, so the matcher exclusion
  of `_next/image` carries no cookie and no marker. A Next upgrade must check this again.

**Why a deny signal is acceptable here.** The agent cannot remove the marker, because the sidecar
writes the upstream request: `prepare` removes the hop-by-hop names (including the names in
`Connection`) and the agent's copies first, and inserts the marker last; `HeaderMap` folds letter
case. A caller that adds the marker itself only refuses itself. The marker fails open if a hop
between the sidecar and the target removes it, or if a relay sends the request (R11). The client
binding (§6.3) stays the first layer for P1 and P2.

**Precondition (I6).** Every hop between the sidecar and the agent host or the console forwards the
`paigasus-agent-egress` header unchanged (ingress, load balancer, CDN, WAF). The name uses hyphens
only, because some proxies drop names with underscores.

**Scope.** The marker covers requests that leave the sandbox through the sidecar. Not covered, and
why that is acceptable:

- The sidecar's own requests to a credential's `token_url`: the credential sets the URL and the
  body, not the agent.
- The bytes after a WebSocket `101` (`copy_bidirectional`): no console route and no agent host
  route accepts an upgrade today. Review rule: a WebSocket route on a console or on the agent host
  needs a marker check on its handshake.
- A tool that runs outside the sandbox (R9), and a relay that the agent drives (R11).

**Optional IdP hardening.** The marker also reaches the IdP. An operator can refuse
`paigasus-agent-egress` at the IdP ingress for the login, impersonation and admin endpoints. This
stops the direct P3 chains at their first step. The README has one sentence on it.

### 6.8 Upgrade and rollback

Upgrade order:

1. IAM. Until then, a new agent host gets an empty `authorized_party`, and every approval read and
   decision is 403 (fail closed, G3).
2. The agent host, with `approver_clients` in `configToml` in the same roll.
3. The egress sidecar. P2 is closed for credentials that exist already, and the agent marker is
   sent, only when the sidecar runs the new `paigasus-egress-core`. Today no agent traffic goes
   through the sidecar (§1), so this step matters from SMA-794 "Core PR 3" and SMA-924 on.
4. The consoles, in any order. They need no other component to be new.

**Post-deploy check (README and `docs/ops/RUNBOOK-agent-host.md`).** Send
`curl -H 'paigasus-agent-egress: 1'` to each public console login URL and to the public approval
route, and expect 403. Send the same request without the header and expect no 403. This check puts
the marker on the request from outside the sandbox. So it covers the public endpoint path only. It
does not prove I6 for a hop that only sidecar traffic uses. The acceptance check below is required
before sandbox egress is enabled.

**Acceptance for the sandbox egress work (required before sandbox egress is enabled).** Record in SMA-924 (and the SMA-794 Core PR 3 plan): from
a sandbox, `curl` to a console path and to `/v1/approvals/<x>` gives 403; an unmarked control
request from outside does not.

Rollback of the agent host: remove `approver_clients` from `configToml` before the older binary
starts (`deny_unknown_fields`). A rollback of a console removes the marker refusal at that console. A rollback of the
sidecar stops the marking, so it reopens both the console path and the agent host path. A rollback
of IAM removes the policy write refusal of section 6.9 and `authorized_party`; approvals then fail
closed. No rollback gives a signal. The README has a troubleshooting row: "every approval is 403 after
the upgrade" → check the IAM version, then the warn line's issuer and client id against
`approver_clients`.

### 6.9 The marker on the policy routes (D5)

A marked request gets 403 (HTTP) or `PERMISSION_DENIED` (gRPC) on these routes, before any write.
The check reads only the presence of the header (§6.7 semantics). It needs no token check of its
own. Every refusal comes before any write.

On the agent host, the check runs in the route layer, before the handler. In IAM, the refusal runs
inside `Authorize::check`, after token authentication and the organization lookup. So a bad token
gets 401, with or without the marker. A marked request for an unknown organization gets 404, not
403. Neither case leaks data, and neither case writes.

**IAM.** One shared site refuses a marked caller for these actions, on REST and gRPC: `PutPolicy`,
`DeletePolicy`, `RetireSystemPolicy`, `ManageToolPolicies` (tool policy sets and the agent policy
sets, `PutAgentPolicySet`), `ManageToolPolicyFloor`, `ManageToolPolicySettings`,
`ManageCredentials`, `ManageToolCatalog` and `ManageMcpServers`. `ManageMcpServers` was added in the
sweep for R13. `ManageToolCatalog` was added in the final review. A catalog write (`PutTool`,
`DeleteTool`, `ImportTools`) recompiles the live tenant set and can store a new live version, so it
can change whether a tool call defers. The list is a constant next to `Action` (for example
`Action::REFUSED_FOR_AGENT_EGRESS`) with a doc comment that says why. The bearer enforcement layer
(`auth_middleware.rs` for REST, the gRPC interceptor for gRPC) reads the header and puts a `marked`
flag in the request context; the authorization step refuses an action in the list when the flag is
set. The builder picks the exact site, but there is exactly one, so that a new route with one of
these actions cannot skip it. The refusal is audited like any other authz deny, with the reason
`agent_egress`.

**Agent host (first version, replaced by the sweep below).** The same refusal on `CreateAgent`,
`UpdateAgent` and the credential writes (`CreateCredential`, `UpdateCredential`,
`ReplaceCredentialSecret`, `DeleteCredential`), on HTTP and gRPC. `UpdateAgent` can change
`egress_domains`; the credential writes change what the sidecar injects. Reads stay open.

*Sweep (R13 closed).* The deny-list is replaced by a read allowlist, so a new write is refused by
default on the agent and delivery routers and on every gRPC service that uses `GrpcSlot::call`. A
new router or a service with its own path must add the check. On REST, a marked request is refused
unless its method is `GET` or `HEAD`. The check runs in the authentication middleware of the agent
routes and of the delivery routes, before authentication. On gRPC, a marked call is refused unless
the method is `GetAgent`, `ListAgents`, `GetInbox`, `ListInboxes`, `GetCredential`,
`ListCredentials`, `GetDeliverySettings` or `ListDeadDeliveries`. The inbox event route accepts a
marked request. The approval routes refuse it (§6.7). In IAM, `ManageMcpServers` is added to the
list: a registration chooses which server a tool call reaches. Role grants stay outside the list
(decision K12).

Coordinator's call: `ManageCredentials` and the agent host credential writes are in the list,
because a credential write widens the agent's own egress power in the same way. Role grants are
not in the list: a grant changes who may act, not whether a tool call defers.

### 6.10 The kind journey (D6)

A third journey, J3, in `tests/cluster/journeys/` (run by `bash ci/kind/run.sh specs journeys`):

1. `GET /gateway/auth/login` with `paigasus-agent-egress: 1` through the Traefik ingress: 403, an
   empty body, `Cache-Control: no-store`.
2. The same request without the header: not 403 (the login redirect).
3. `GET /gateway/approvals/<a well-formed token>` with the header and a valid session cookie: 403.
4. The same for an IAM console path.

The `--list` count in `ci/kind/run.sh` changes from 2 to 3, and the new step titles go into
`EXPECTED_STEPS` in `ci/kind/journeys-report.mjs`, in the same commit. The kind job is not a
required check. I6 is proved for Traefik 3.7 and the consoles only.

## 7. Coordinator's calls (not decided by Sven)

| Id | Call | Reason |
|---|---|---|
| K1 | `approver_clients` is required and not empty. | An optional key would leave P1 open by default. `[approvals]` is not released yet. |
| K2 | An empty or absent `authorized_party` gets 403. | Fail closed (G3). |
| K3 | Two different values of `azp` and `client_id`, or an invalid one, give `None`. | No known IdP sends that; a refusal costs nothing and removes an ambiguity. |
| K4 | No new error reason; the answer is `approval-forbidden`. | A specific reason tells an attacker which check failed. |
| K5 | The warn line holds the PRN, the issuer and the client id. | Verified values, not secrets; the operator needs them. Replaces the first draft's "no value" rule. |
| K6 | The run-time sidecar check uses the same header rule. | A sealed credential from before the change must not keep working. |
| K7 | The REST `IntrospectResponseDto` also gets the field. | The REST and gRPC answers of IAM agree. |
| K8 | Step 2a comes before the token and row checks, and covers `get` too. | A wrong client learns nothing about the approval. |
| K9 | The allow-list entries are (issuer, client id) pairs. | A client id is unique only inside one issuer. |
| K10 | `authorized_party` only for a proved access token (§6.2 rule 1). | Closes the ID-token path (I3) with no new setting. |
| K11 | A token with `act` gives `None`. | A delegated token is not a sign-in by the user. |
| K12 | The policy-route list includes the credential writes, not the role grants. | §6.9. |

## 8. What is left to the builder

- The exact names of the shared header function, the `ApproverClients` type and their modules.
- The exact test names and the fixture layout.
- The wording of the README text, within the facts of this spec.
- Test scaffolding: every existing `CallerKind::Oidc { .. }` built in a test gets
  `authorized_party: None` and an issuer string, except the approval tests, which use an approver
  client. The fake IAMs that build `IntrospectResponse` (`tests/support/fake_iam.rs`, the
  `adapters/http/auth.rs` tests, `probe.rs`, `policy_source.rs`, `principal_check.rs`) get the new
  field.

## 9. Risks

- R1. A person who knows an approver client's secret can get a token with that `azp`. That person
  can already act as the console. Out of scope.
- R2. The IdP preconditions I1, I2 and I5 (§3.1) are operator settings that the product does not
  check. One wrong setting opens P1 again. A future delegation design (ADR-0028 (k)) must check
  step 2a again, so that an agent never gets an approver-client token.
- R3. **The agent gets its own console session (narrowed by the marker; I5 is the control).** An agent that
  can finish an IdP login could get a real console session cookie in a response. Known chains: an
  IdP admin credential in the vault (impersonation), a one-header login, an e-mail login link.
  Every chain must reach the console's `/auth/callback` and the approval action from the sandbox,
  so the console refuses it (§6.7). Open if a hop removes the marker (I6) or a relay sends the
  requests (R11). I5 is a required operator setting.
- R9. **Network calls outside the sandbox.** A tool that runs outside the sandbox (for example an
  MCP server behind the gateway that fetches a URL) sends no marker. It also gets no vault
  credential, so P1 and P2 do not apply. A browser-like tool of that kind could follow an e-mail
  login link (P3). Out of scope; recorded.
- R10. Every outside host that an agent calls sees the header `paigasus-agent-egress: 1`. It sees
  no id, but it can (a) serve content only to agents, for example a prompt injection that a human
  reviewer never sees, (b) block Paigasus agents with one rule, and (c) correlate the traffic of
  one tenant across sites together with other signals. An operator-set header name is the only
  mitigation that keeps A1, and it fails open on a mismatch, so it is not built. Sven accepts R10
  at the spec gate (Q5).
- R11. **Relays.** A service that the agent reaches through the sidecar and that sends requests
  for the agent sends them without the marker. Examples: a hosted browser (a Browserbase or
  browserless key in the vault), a URL-fetch API in `egress_domains`, a CI runner that the agent
  drives with a GitHub token. Such a relay can do the IdP login, `/auth/callback` and the decision
  action. The client binding still holds for P1 and P2; P3 then relies on I5.
- R12. An agent can never use a console (for example a QA agent that runs Playwright against a
  console through the sidecar). This is intended.
- R4. **The agent removes the approval step (narrowed by §6.9).** An inbox principal who holds the
  policy-writing actions could, through a vault credential, let the agent change the policy so
  that the tool no longer defers. The marker refusal on the policy routes stops this through the
  sidecar. Open through a relay (R11) or a lost marker (I6).
- R5. A cookie credential used for a real API stops working after the upgrade. No such use is
  known.
- R6. Approvals from a second console client need its entry in the list. The list allows up to 16.
- R7. SDK and script callers of the approval routes (SMA-795 C12) need an approver-client token
  after this change. In practice, only the console can decide.
- R8. A change of the console client id or of the Keycloak token format makes every approval 403.
  No kind journey decides an approval through the real console (D6), so CI does not see it first.
  `keycloak_e2e.rs` covers the Keycloak token format. A full journey needs IAM and the agent host
  in kind; it goes into the next follow-up sweep, if Sven wants it.
- R13. **Closed by the follow-up sweep.** History: the first version of §6.9 refused only the agent
  and credential writes. `ArchiveAgent`, `CreateInbox`, the delivery settings and channels,
  `RotateWebhookSecret`, `RedriveDelivery` and the IAM action `ManageMcpServers` were outside it.
  None of them opens self-approval. A marked agent could still archive an agent, change a delivery
  or change an MCP server registration. Now a marked request makes no agent host admin write (read
  allowlist, §6.9). Event ingress stays open. A marked request also does no `ManageMcpServers` in
  IAM. Role grants stay outside the list by decision K12.

## 10. Order of work

One PR, branch `feature/sma-954-deferred-approvals-stop-self-approval`.

1. Contract field and `contracts:generate` (Rust, Python, TypeScript bindings).
2. IAM: `WireClaims`, the authorized-party rule, `ValidatedClaims`, `Credential::Oidc`, the gRPC and
   REST mapping, the IAM README.
3. Agent host: `CallerKind::Oidc`, `ApprovalsConfig.approver_clients`, `ApproverClients`, step 2a,
   the log line and the metric, the README (preconditions, upgrade, rollback, troubleshooting),
   `agent-host.toml.example`, the CHANGELOG (with the missing SMA-795 entry, or coordinated with
   it).
4. Egress core: the shared header rule with `cookie`; the sidecar run-time effect; the agent
   marker in `HeaderPolicy::prepare`; the sidecar README (`invalid_binding` signal, the marker).
5. Agent host: the marker check in the HTTP and gRPC approval adapters, its log and metric label.
6. Policy routes (§6.9): the IAM shared site and the action list; the agent host routes.
6a. TypeScript: the marker constant; `getSession()` and `createAuthRouteHandler` in
   `ts/packages/paigasus-auth` (authoritative); `createAuthMiddleware` (fast path); the change in
   both `proxy.ts` files so that a 403 decision is final; the tests.
6b. The kind journey J3 (§6.10).
6c. The Linear comment on SMA-924 with the acceptance row (D7), at the start of the work.
7. Documentation: the chart README and the `[approvals]` comment in `charts/paigasus/values.yaml`;
   `docs/ops/RUNBOOK-agent-host.md` (the key table and the rollout steps); the comment on the
   decision RPC in `contracts/proto/paigasus/agents/v1/agents.proto`; a note on R9 in the SMA-795
   spec that points to this spec.

## 11. Tests

IAM (unit, validator and convert):
- A Keycloak-form access token (`typ` `Bearer`, `azp`) gives `azp`. The same with `typ` `DPoP`.
- A Zitadel-form access token (`client_id`, no `typ`) on an issuer with a marker list gives
  `client_id`; on an issuer with both lists empty it gives `None`.
- A token whose `aud` names `paigasus-console` and whose `azp` is `paigasus-cli` gives
  `paigasus-cli`.
- `azp` and `client_id` equal: that value. Different: `None`.
- An invalid `azp` (non-string, empty, over 256 bytes, a control character) with a valid
  `client_id`: `None`. A non-string `azp` does not make the token `Malformed`.
- A repeated `azp` member on the marker-claims path: the token is refused, as for `cnf`.
- A token with `act`: `None`.
- Neither claim: `None`, and the response field is empty.
- `to_introspect_response`, the DPoP path and the REST DTO carry the value.
- `keycloak_e2e.rs`: assert `authorized_party == "paigasus-cli"` for the password-grant token and
  for the refresh-grant token (proves that the pinned Keycloak sends `azp` and `typ`).
- Mutation proofs: "read `aud`", "read `client_id` before `azp`" and "skip rule 1" must each fail
  a test.

Agent host (unit and the existing approval suites `approvals_http.rs`, `approvals_grpc.rs`,
`approvals_reply_pg.rs`):
- The inbox principal with an approver (issuer, client): read and decide succeed (HTTP and gRPC).
- Another client (`paigasus-cli`) on the right issuer: 403 `approval-forbidden` for read and
  decide, HTTP and gRPC, and the row stays `open`.
- The approver client id on another issuer: 403.
- An empty `authorized_party`: 403. A case difference (`Paigasus-Console`): 403.
- A wrong client with a bad token: 403, not 404 (step 2a comes first).
- Config: a missing key, an empty list, a duplicate, an `http` issuer, white space, an unknown
  member and a 17th entry are each a boot error that names `approvals.approver_clients`.
- The refusal writes the warn line with the PRN, issuer and client id, and increments
  `agent_host_approval_refusals_total{reason="client"}`; the counter is present at zero at boot.
- Mutation proof: delete step 2a, and the "other client" and "other issuer" tests must fail.

Egress (unit in `paigasus-egress-core`, and the `paigasus-egress-proxy` bindings tests):
- A `StaticHeader` draft with `cookie`, `Cookie` and `COOKIE`: 400 field `header`.
- Sealed `StaticHeader` credentials with `cookie` and with `Cookie` are each `InvalidBinding` at
  run time, the host is in `blocked`, and the route gives `Unusable`.
- A sealed credential with a `proxy-` or `x-forwarded-` header is also refused at run time (the
  shared rule).
- A `StaticHeader` with another header still works (regression).
- Mutation proof: remove `cookie` from the rule, and both the write-time and the run-time tests
  must fail.

Agent marker:
- `HeaderPolicy::prepare` adds `paigasus-agent-egress: 1` with an injection, without an injection
  (an egress domain), on a WebSocket upgrade, and on HTTP/2 request `Parts`.
- An agent-sent `paigasus-agent-egress: 0`, an empty value, a second copy, a copy in another letter
  case, and `Connection: paigasus-agent-egress` are all replaced by exactly one `1`.
- `strip_headers` that names `paigasus-agent-egress`: the sidecar refuses to start (config test).
- `paigasus-egress-proxy` integration (`proxy_pg.rs`): the upstream test server receives the
  marker on a pass-through request, on an injected request, through an h2 tunnel, and on a
  WebSocket handshake.
- Agent host: a marked request (any value, the empty value included) to the HTTP decide and read
  routes and to the gRPC `DecideApproval` and `GetApproval` gets 403 with no IAM call (the fake
  IAM counts calls), also with a valid approver token. The log line names `agent_marker`, and the
  metric label counts it.
- `@paigasus/auth` (package): `getSession()` returns `null` for a marked request with a valid
  session cookie; `createAuthRouteHandler` gives 403, an empty body and `no-store` for a marked
  `/auth/login` and `/auth/callback`, and makes no IdP call; `createAuthMiddleware` gives 403 for a
  marked request; the empty value counts as marked. Unmarked requests behave as before.
- Each app's `tests/unit/proxy.test.ts`: `proxy()` with the marker on `/auth/login`,
  `/auth/callback`, `/approvals/<T>` with a cookie, and an action POST gives 403 and no
  `x-middleware-next` header.
- gateway-console: the decision server action with a marked request and a valid session gives
  `relogin` and makes no agent host call.
- A test pins that the TypeScript constant equals the Rust constant. It reads the Rust source, so
  that Rust file is in the `inputs` of the `@paigasus/auth` test task (else Moon serves a cached
  pass after a rename).
- Mutation proofs, each must fail a test: remove the insert in `prepare`; remove the agent host
  check; remove the `getSession()` check; remove the middleware check; put back the
  `location`-only rule in a `proxy.ts`.

Full gate graph before the push (root `CLAUDE.md`).

Policy routes (§6.9):
- IAM, REST and gRPC: a marked request with a valid token for each action in the list gets 403 /
  `PERMISSION_DENIED` and writes nothing; the same request without the marker succeeds. A marked
  read (`ReadToolPolicies`) succeeds.
- A test pins the action list, so that a new policy-writing action must be classified.
- Agent host, HTTP and gRPC: every marked admin write (agents, inboxes, credentials, delivery) gets
  403 and writes nothing; marked reads succeed.
- Mutation proof: remove the check at the IAM site and at the agent host; tests must fail.

Kind (§6.10): the four J3 steps, run with `bash ci/kind/run.sh specs journeys`.

## 12. Open questions

None. Sven answered Q2 to Q5 at the spec gate (D5 to D8).
