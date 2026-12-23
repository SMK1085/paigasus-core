# Gateway console: a models page for vendor keys, models and grants

Linear: SMA-1019 (console), SMA-995 (key test endpoint). SMA-987 is a duplicate of SMA-1019.
Builds on SMA-986 (`docs/superpowers/specs/2026-12-21-sma-986-byok-org-models-design.md`), which calls
this work "project 2".

Status: approved by Sven on 2026-12-23, with one change (Q6). Revision 3. Brainstorm with Sven on 2026-12-22. Revision 2 adds the answers of
the builder check and of the adversarial review (§ 9).

## 1. Intent

Since gateway 0.6.0, an organization, a team or a project needs its own vendor keys, models and model
grants. There is no operator key and no fallback. No console has a page for them. An operator must use
gRPC or HTTP calls (`docs/ops/RUNBOOK-model-credentials.md`). People who do not use the API cannot use
gateway 0.6.0 or agent host 0.8.0.

This work adds the page to the gateway console. It also gives the gateway console a team page and the
same tab structure at each level. Sven needs team and project pages there for analytics later, and he
wants this work to be the starting point.

## 2. Goals, non-goals, anti-goals

### Goals

- G1. An admin adds, tests, rotates, disables, enables and deletes a vendor key in the
  gateway console, for an organization, a team or a project.
- G2. An admin adds, edits, disables, enables and deletes a model at the same levels.
- G3. An organization admin grants an organization model to a team or a project, and revokes it. A team
  admin does the same with a team model for a project of that team.
- G4. Each level shows the grants that it received, with the name of each model, and the resolved set
  of models that it can use.
- G5. An admin can test a stored vendor key. The test needs no model and uses no tokens.
- G6. The gateway console has a page for a team. Organization, team and project have the same tabs, and
  a new tab (analytics) can be added without a new structure.
- G7. Without `iam.models`, the page explains that IAM has no gateway public key.
- G8. Each `model-*` error code of IAM has a clear text in the console.

### Non-goals

- N1. Analytics or spend pages, or placeholders for them (SMA-988).
- N2. A test that calls a model. The key test does not prove that a specific model works.
- N3. A rename. IAM has no rename for a model. For a key, IAM has one, but the call also writes the state.
  A rename could then enable a key that another admin disabled a moment before.
- N4. New providers or secret sources (SMA-989 to SMA-993), and the reseal command (SMA-994).
- N5. Service accounts, or tool grants, on the new team page.
- N6. A bound or pages for the model lists (SMA-1014). The IAM limits (50 keys and 200 models for each
  scope, 1000 grants for each organization) keep the lists small.
- N7. The same page in the IAM console or the agents console.
- N8. The version changes and the releases. They follow in their own release PRs.

### Anti-goals (a failure even if the code works)

- A1. A clear vendor key appears in a page, an action result, a log line, a URL, a metric label or an
  error text. The key test must not break this either.
- A2. The key test returns the raw error body of a vendor.
- A3. The key test opens a key for a person who cannot manage models at the level of that key.
- A4. A base URL that an admin typed avoids the address rules of the gateway (https only, no private
  address without an operator entry), or the test shows which internal names exist.
- A5. The page says "the key works" when the vendor did not check the key.
- A6. "Add a model" silently overwrites an existing model.

## 3. Approaches

### 3.1 Decided by Sven (2026-12-22)

| # | Question | Options | Decision |
|---|---|---|---|
| Q1 | Which console? | **Gateway console:** the consumer of the models is there, but it has no team page. **IAM console:** it has all three levels and the tool-grant pages, but it splits the subject over two consoles. | Gateway console. |
| Q2 | The key test (SMA-995) | In this work, or later. | In this work. |
| Q3 | Page layout | **Tabs at each level:** each tab has its own URL, analytics is one more tab. **A section on each settings page:** less work, but those pages are already long. | Tabs. |
| Q4 | What the test calls | **The vendor's model list:** no tokens, no model needed, does not prove a model. **A small prompt:** proves a call, but needs a model and costs tokens. | The model list. |
| Q5 | Team and project pages | — | Permanent parts of the gateway console, also for analytics later. |
| Q6 | Normal organization members (2026-12-23) | They see "not permitted", or they see the models. | They see the models. |

### 3.2 Calls made by the author (Sven can change them)

| # | Decision | Reason |
|---|---|---|
| C1 | Two PRs. PR 1: IAM and gateway, closes SMA-995. PR 2: the console, closes SMA-1019. PR 1 uses its own branch, `feature/sma-995-credential-test`, and does not name SMA-1019 in its branch, title, body or commits. | The backend can be released first. A PR that names an issue closes it. |
| C2 | The team route is `/orgs/[org]/teams/[team]`. The project route stays flat. | Current project links stay valid. |
| C3 | `ListModelGrants` returns the granted models in a separate list. `ModelGrant` does not change. | `ModelGrant` is also in `GetModelRoutes`, where the extra fields have no use. |
| C4 | `ListModelGrants` gets a third subject: the owner scope. | Without it, the page makes one call for each model, up to 200. |
| C5 | Only a signed-in person (OIDC, Bearer) can run the key test. An API key or a DPoP token is refused. | The console is the only caller. This keeps the endpoint small. |
| C6 | The test runs automatically after a key is added or rotated, and on a "Test" button. A failed test does not undo the save. | SMA-995 asks for a test after the save. |
| C7 | The links to Playground and Decision trace stay as they are on the organization Overview tab. | They are not part of this request. |
| C8 | The Models tab is always visible. A person without `ReadModels` sees one "not permitted" text. | `mayI` only hides controls, and an absent tab gives no explanation. |
| C10 | The page shows the "Vendor keys" section only to a person who can manage models at that level. | Q6 is about models. A normal member does not need the key names, the last 4 characters or the base URLs. |
| C9 | The key test reads the key from IAM each time. It does not use or change the route cache. | A test is rare. The cache can be 30 s old, and a forced load beside a normal load can put old routes back. |

## 4. Backend (PR 1)

### 4.1 IAM: `ListModelGrants`

```proto
message ListModelGrantsRequest {
  oneof subject {
    string model_id = 1;
    string grantee_prn = 2;
    // Every grant of the models that this scope owns.
    string owner_scope_prn = 3;
  }
}

// What a reader of a grant can know about the model.
message GrantedModel {
  string id = 1;
  string name = 2;
  ModelProvider provider = 3;
  string owner_scope_prn = 4;
  ModelState state = 5;
  ModelState credential_state = 6;
}

message ListModelGrantsResponse {
  repeated ModelGrant grants = 1;
  // One entry for each different model in `grants`.
  repeated GrantedModel models = 2;
}
```

- `owner_scope_prn` needs `ReadModels` at that scope. A project owns no grants, so a project PRN gives
  an empty list.
- The other two subjects keep their authorization: the owner scope for `model_id`, the grantee for
  `grantee_prn`.
- The HTTP twin gets the same subject and the same `models` list.
- The read of grants and models is one consistent read. A grant never comes without its model.
- **Exposure.** A member of a team or a project can now see the name, provider, owner and state of a
  model that was granted to it and is disabled. `ListAvailableModels` hides those. The response has no
  `vendor_model`, base URL, key name or hint. Sven saw this effect on 2026-12-22.

### 4.1a IAM: `org_member` reads models (Q6)

- `org_member` gets `ReadModels`. `team_member` and `project_member` have it today.
- The content of the starter policies changes, so `STARTER_POLICY_REVISION` becomes 16, with its pinned hash.
  IAM applies the new policy at its next start. No migration is necessary.
- **Effect.** A role on an organization also covers its teams and projects. So an organization member can read
  the models of each team and project in the organization. The same role can already read the teams and
  projects themselves.
- **Effect.** `ReadModels` also permits `ListModelCredentials`. So an organization member can read the metadata
  of the keys through the API: name, provider, base URL and last 4 characters, but never a key. Team and
  project members can do this today. The console does not show it to them (C10). That is a choice of the
  page and not an access control.
- **Effect.** `ReadModels` also permits `ListModelGrants`. So an organization member can see which teams and
  projects have a grant for a model. The page needs this for its section "Granted to this ...".
- It gives no right to call a model. That is `InvokeModel`.

### 4.2 Gateway: `POST /v1/model-credentials/test`

Request:

```json
{ "scope_prn": "prn:pgs:iam::<org>:team/<id>", "credential_id": "<uuid>" }
```

Response, 200, `cache-control: no-store`:

```json
{ "outcome": "accepted", "vendor_status": 200, "generation": 3 }
```

`vendor_status` is absent when there was no answer. `generation` is the generation that was tested.

**Order of the steps**

1. Authenticate a Bearer OIDC token. Refuse DPoP (401) and an API key (403).
2. Parse the body. The scope must be an organization, team or project PRN. The `paigasus-org` header is
   not read.
3. Ask IAM for `ManageModels` on `scope_prn` with the caller's own token. A denial is the normal
   `insufficient-permissions` answer.
4. Call `ListModelCredentials` for `scope_prn` with the caller's own token. This step has three purposes:
   - IAM refuses a PRN with the organization of another tenant. The question of step 3 does not check the
     organization part of the PRN, so step 3 alone is not sufficient.
   - It proves that the key belongs to this scope. If the id is not in the list, answer
     `model-credential-test-not-found` (404).
   - It gives the current state. A disabled key gives `model-credential-disabled`.
5. Take a slot: for each gateway process, at most 2 tests at the same time for each organization, and 8 in
   total. With no slot, answer `RateLimited` (429) with a `Retry-After` of 10 s.
6. Load the route set of the organization from IAM, directly from the source and not from the cache. The
   limit is 5 s. If the load fails, answer `model-registry-unavailable` (503).
7. Find the credential by id and by owner scope. If it is absent, has no sealed key, or has a lower
   generation than in step 4, somebody changed it in that moment. Answer 503, so that the person tries
   again.
8. Open the key for this test only. It does not go into the cache of opened keys.
9. Select the client with `ModelClients::client_for` and send `GET /v1/models`.

**No key is opened and no route set is loaded before steps 3 and 4 pass.**

**Outcomes**

| `outcome` | When |
|---|---|
| `accepted` | 2xx, and the effective address is `https://api.anthropic.com` for `anthropic` or `https://api.openai.com` for `openai`. |
| `answered` | 2xx from any other address. This includes an operator default (`upstream.*.base_url`) that is not the vendor. Such a server can send the list without a key check (A5). |
| `rejected` | 401. |
| `restricted` | 403. The vendor can refuse only the list, for example for a key with few rights. |
| `rate_limited` | 429. |
| `unverified` | Any other 3xx or 4xx, for example 404 from a server with no model list. |
| `vendor_error` | 5xx. |
| `unreachable` | No answer: DNS, connect, TLS, or no answer in 10 s. Also a name that resolves to an address that the gateway refuses. |
| `address_refused` | The gateway refuses the scheme, or an IP address that the base URL contains. |
| `provider_off` | The gateway has no client for the provider. |
| `key_unreadable` | The gateway cannot open the sealed key, or the key is not a valid header value. |

- The outcomes are an answer to a correct request, so they are 200. A 4xx or 5xx means that the test
  did not run.
- The gateway reads only the status of the vendor. It drops the body without a read. A model list can be
  very large, and A2 is then true by construction.
- The total time for the vendor call is 10 s.
- The test uses the same clients as the model calls. A key with a base URL uses the guarded client: no
  proxy, no redirect, the address rules. A key without one uses the operator's client, which is trusted.
- `unreachable` does not say that a name resolved to a refused address, because a tenant could then find
  internal names. The gateway log has the exact cause.
- For an organization with a private target, the outcomes show if a host in that range answers. The model
  calls show the same today, and the operator permits that range.
- The probe sends `Accept: application/json` and no body. Anthropic: `x-api-key` and the default
  `anthropic-version`. OpenAI and compatible: `Authorization: Bearer`.

**Structure.** The use case is in the application layer, with ports for IAM, the route source, the secret
opener and the vendor probe. Three changes to current code are necessary:

- The open of a sealed key takes the credential and not the full route, because a new key has no model.
- The gateway's IAM client gets `ListModelCredentials` with the token of the caller.
- The Anthropic and OpenAI clients get a probe call that returns only the status.

**Errors.** Two new gateway codes, with numbers in the gateway range (300-599). The registry is
append-only, and the number tells which service may send a code. So the gateway must not send
`model-credential-not-found`, which is an IAM code.

- `model-credential-test-not-found` (404)
- `model-credential-test-caller-unsupported` (401 for DPoP, 403 for an API key)

**Capability.** `CAPABILITY_GATEWAY_CREDENTIAL_TEST = 18`, key `gateway.credential.test`. The new gateway
always sends it, because its private key is a required setting.

**Observability.** A counter `gateway_model_credential_tests_total{provider, outcome}`, set to 0 at boot
for each pair. One log line for each test: the PRN of the person, the scope PRN, the credential id, the
generation, the outcome and the exact transport cause. No key name, no URL, no vendor text. A failed open also increments the current open-failure counter.

**TypeScript in PR 1.** The new codes and the new capability also change the total `PRESENTATION` record of
the SDK, the closed `CapabilityKey` union of `@paigasus/discovery`, and the generated bindings. Without
these, PR 1 fails its own gates.

## 5. Console (PR 2)

### 5.1 Pages and tabs

| Path (under `/gateway`) | Content |
|---|---|
| `/orgs/[org]` | The current page, now the Overview tab. |
| `/orgs/[org]/models` | New. |
| `/orgs/[org]/teams/[team]` | New. The team name, slug, status, the "Manage in IAM" link and its projects. |
| `/orgs/[org]/teams/[team]/models` | New. |
| `/orgs/[org]/projects/[project]` | The current page, now the Overview tab. |
| `/orgs/[org]/projects/[project]/models` | New. |

- One function gives the tabs for a level. A new tab is one entry there.
- The tabs are links, so the back button and a shared link work. The current tab has
  `aria-current="page"`.
- The breadcrumbs of a project become Overview › organization › team › project. The team name is a link.
- The team names in the Projects list of the organization, and in "your projects" on the overview, become
  links to the team page.
- `iamManageHref` gets a team target.
- A URL that pairs one organization with a team or a project of another one gives 403 or 404, and never
  shows the node. This is the current rule for projects.

### 5.2 The Models tab

```
Overview > Acme > Search team
[ Overview ] [ Models ]

Vendor keys                                                   [Add a key]
  anthropic-main   Anthropic   ends in x4Qz   Active    Used by 2 models
      [Test] [Replace key] [Disable] [Delete]
      Test: The vendor accepted the key.

Models                                                      [Add a model]
  claude-main   Anthropic · claude-…   key: anthropic-main   Active
      $3 in · $15 out per 1M tokens   max output 64,000   context 200,000
      [Edit] [Grants (2)] [Disable] [Delete]
  gpt-old       OpenAI · gpt-…   Not usable: the key "openai" is disabled

Granted to this team
  gpt-main   OpenAI   from Acme   Usable
  claude-main   Anthropic   from Acme   Not usable: this team has its own model with this name

Models that this team can use
  claude-main   Anthropic   own
  gpt-main      OpenAI      from Acme
```

- An organization has no "Granted" section. A project has no grant controls.
- A person who cannot manage models does not see the "Vendor keys" section (C10), and the page does not load
  the keys for that section. An own model that is active but not in the list of available models then shows
  "not usable now", with no key name.
- Each section loads by itself. A failure or a denial of one section shows in that section, and the page
  stays 200.
- The page loads the keys, the models, the grants of the scope (`owner_scope_prn`), the grants to the
  scope (`grantee_prn`) and the available models in parallel. A project makes no `owner_scope_prn` call.
- A missing price shows as "no price", never as $0.
- A granted model that is not usable shows one reason. The order is: the model is disabled, the key is
  disabled, another model with the same name takes its place, and else "not usable now".
- The page says that agents can use only Anthropic models today.
- An archived node, or a node under an archived node, shows the lists with no controls and one sentence
  that explains it.

**Capability.** If `iam.models` is absent, the page shows no sections. It says that IAM has no gateway
public key, that an operator must set it, and which runbook section explains it. If IAM is degraded, the
page shows the degraded state, not this text. If `gateway.credential.test` is not available, the page
hides "Test" and does not test after a save. All other controls stay.

### 5.3 Actions and their rules

All writes are server actions in the current order: clients, then `zod` over named fields, then a pure
command, then `revalidatePath`. IAM decides each authorization. `ReadModels`, `ManageModels` and
`ManageModelGrants` go into `IAM_ACTIONS`. `ManageModels` controls the key and model controls.
`ManageModelGrants` controls the grant controls.

**Vendor keys**

- *Add:* name, provider, base URL (required for OpenAI-compatible, optional for the others), key. The action
  first reads the list and refuses a name that exists, without regard to case. IAM would answer with an error
  for the key field, and that is misleading. If a second admin adds the name in that moment, the page shows
  the same "name exists" text for that IAM error.
- *Replace key:* a new key, and optionally a new provider or base URL. IAM needs the key again when one of
  them changes, so there is no separate edit. The form can clear the base URL.
- *Disable, enable:* these need no key. The action reads the stored key record first. It sends the id, the
  name, the provider and the base URL again, with the new state. If a second admin changed the base URL in
  that moment, IAM refuses. The action then reads the record again and tries one more time.
- "Replace key" does not change the state. A disabled key stays disabled.
- *Delete:* two steps, with the current confirm button. If models use the key, the page shows their names.
- The base URL field says that the gateway accepts only `https` and public addresses, unless the operator
  permits a private target. IAM saves such a URL without an error, and the key test then reports it.

**The key field**

- It is a password field with `autocomplete="off"`. The console never fills it.
- The key field and the submit control appear only after hydration. Without the field, the Enter key cannot
  send the key in a URL before hydration.
- `logging.serverFunctions` is `false` in the gateway console. Next 16.5 prints the arguments of each server
  action in `next dev`, and the key is one of them. The agents console has this setting already. A test holds
  the setting.
- The action result has no key, also after an error. The person must type the key again after an error.
- The commands and the logs never receive the key as part of a logged object.

**Models**

- *Add:* name, key (from the keys of the same scope), vendor model name, max output tokens, context window
  tokens, four optional prices in USD for 1M tokens. If the scope has no key, the page says to add one
  first. The form gives no default token limits or prices, because a guess can be wrong.
- `PutModel` replaces a model that has the same name. So "add" first reads the list and refuses a name that
  exists (A6). A second admin can still add the same name between the read and the write. If IAM then
  answers `created = false`, the page says that an existing model was changed.
- *Edit:* all fields except the name and the state. The action sends each field, because IAM clears a missing
  price. It reads the current state immediately before the write and sends it unchanged.
- *Disable, enable:* the action reads the stored model and sends all its fields with the new state.
- *Delete:* two steps. The text gives the number of grants that go away with it.
- Two admins who edit one model at the same time: the last write wins. IAM has no version check.

**Grants**

- The "Grants" panel of a model lists its grantees by name and lets the admin add or revoke one.
- An organization model: the choices are the teams and projects of the organization. A team model: the
  projects of that team. Archived nodes are not choices, but a current grant to one can be revoked.
- The panel says that a grant to a team does not give the model to the projects of that team.
- The choices load when the panel opens, not with the page. The loader reads up to 500 nodes
  and at most 100 calls, with 8 calls at the same time. IAM lists projects for one team only, so an
  organization needs one call or more for each team. Above a limit, the panel says that the list is not
  complete, and it also accepts a PRN.
- A grantee with no name in the loaded list shows its PRN.

**Key test**

- A route handler calls the gateway with the person's access token. It takes the scope and the key id, and
  never a key. It is not a server action, because Next runs the server actions of a tab one at a time, so a
  long test would hold back each save.
- An ended session gets a 401 answer as JSON, and the page then offers a new sign-in.
- The time limit of the call to the gateway is 25 s, because the gateway can need 10 s for the vendor and
  5 s for the load. The limit of the browser is 30 s.
- After "add" or "replace", the page first shows "saved". It then starts the test.
- A disabled key has no "Test" button, and no automatic test after "Replace key". The page says that a
  disabled key cannot be tested.
- Each outcome has its own sentence. `answered` says that the server answered but that it may not check the
  key. `unverified` says that the key is saved and that the test could not check it.
  `unreachable` names both possible causes: no answer, or an address that the gateway does not permit.
- If the test did not run (4xx, 5xx or no gateway), the page says so and keeps "Test" available.

### 5.4 Error texts

`FORM_REASON_COPY` of the gateway console gets a text for each of the 13 `model-*` codes of IAM. Where IAM
sends `field`, the text appears at that field.

The key test has its own texts, because the general texts name IAM, and a gateway failure would then look
like an IAM failure. It needs a text for each new code of § 4.2 and for `model-credential-disabled`,
`model-registry-unavailable`, `rate-limited`, `insufficient-permissions` and `iam-unavailable`.

A unit test fails if one of these codes has no text.

### 5.5 Where the code goes

- `console-core`: the `ModelService` client and the new `IAM_ACTIONS`. The fake IAM and the dev world get
  models, so that a local console shows data.
- `gateway-console`: all pages, loaders, commands and actions. Only this console uses them (N7).

## 6. Rollout

1. IAM with the new `ListModelGrants` fields. An old console is not affected.
2. The gateway with the key test. The console detects it by its capability.
3. The gateway console.

A new console with an old IAM: the "grants given" call fails, and that section shows its error. The other
sections work, and a received grant shows its model id. This state is short, and the order above avoids it.

No migration and no new setting are necessary.

## 7. Tests

**IAM.** An `org_member` can list the models and the available models of the organization, a team and a
project, and cannot write one. The new subject with its authorization at each level, a project owner, a reader at the grantee
with a disabled model and with a disabled key, the HTTP twin, and one real Postgres test for the join.

**Gateway.** One test for each row of the outcome table, against a mock vendor. In addition:

- A key that no model uses can be tested.
- A credential of another team in the same organization gives 404, and nothing is opened.
- A denial causes no route load and no vendor call.
- A team PRN with the organization of another tenant is refused. It causes no load and uses no slot.
- A key that was added, rotated or disabled a moment before gives the correct result with an old cache. The
  test does not change the cache.
- A failed load gives 503 and never 404.
- A custom operator default gives `answered`.
- The key and the vendor body are not in the response, the logs or the metrics. The mock vendor puts the
  key and a marker in its error body.
- A private IP address gives `address_refused`. A name that resolves to one gives `unreachable`. A redirect is
  not followed.

**Console.**

- Unit: the tabs, the reasons for "not usable", the prices, the error texts.
- Integration with the fake IAM: each loader, and each command with its refusals. Include the read before a
  write for "add", "edit" and "disable", and a second admin who writes in between.
- A leak test: the key is not in the action result, the rendered page, a log line or a URL. It covers the
  success and the error path.
- End to end: an admin adds a key, sees the test result, adds a model, grants it to a team, and sees it on
  the team page. The real gateway and the mock vendor run in this tier.
  The current fakes are not sufficient. The fake IAM must keep state and seal the typed key for each level.
  The mock vendor must check the path, the method and the key. This tier sees `answered`, because the mock is
  not the vendor. The `accepted` text has a unit test.
- The state without `iam.models`, and a normal organization member: the models are visible, and
  the keys and all controls are not.

**Documents.** `docs/ops/RUNBOOK-model-credentials.md` gets a console section and a key test section. Its
section 3.1 is wrong today: without a public key, IAM answers `capability-disabled`, not `internal`.

## 8. Left to the builder

- Component structure, exact texts and styles, within the current look of the console.
- The names of the ports and the types.
- How the console and the gateway tests share the mock vendor.
- The place of the edit forms: inline or a dialog, in line with the current pages.

## 9. Review record (2026-12-22)

The builder check and the adversarial review ("approve with changes") are in this revision.

**Changed because of the review**

- The gateway has its own "not found" code. The first draft used an IAM code (BLOCKER).
- `accepted` needs the real vendor address, and the text about the clients is correct now (BLOCKER).
- The test reads IAM directly and not the cache (C9). This removes five findings: an old load over a new one,
  a wrong state after disable or enable, a 404 after a failed load, forced loads that the caller controls, and
  the organization slot of another tenant (with step 4).
- The rename of a key is out (N3), because it could enable a disabled key.
- `unreachable` hides a refused address behind a name.
- "Add a key" checks the name first. The key field appears after hydration. `next dev` does not print the key.
- The separate branch, the TypeScript part of PR 1, the time limits, the log fields, the error texts, the
  probe headers and the end-to-end fakes are now in the text.

**Considered and not changed**

- A lock against two admins who edit one model at the same time. IAM has no version check. The effect is a
  wrong price or limit, which the page shows after the save. It is not a security problem.
- A warning about `provider_off` before the person adds an Anthropic key. The gateway does not publish this
  setting, and the test after the save reports it.
