# BYOK: models and vendor keys for each organization (project 1 of 3)

Linear: not yet filed (see § 11). Related: SMA-756 (MCP registry in IAM, the delivery and SSRF
pattern), SMA-794 (egress credential vault, the seal pattern), SMA-851 (the static model provider),
SMA-852 (agent registry), SMA-857 (judge model), SMA-677 (token counts and budgets).

Status: draft, revision 2, 2026-12-21. Brainstorm with Sven on 2026-12-21. Revision 2 adds the
builder-check answers (C13-C20) and the team and project levels with grants (Q10-Q12, C21-C23).

## 1. Intent

Today an operator configures the LLM models and the vendor keys once for each deployment:

- The agent host reads the `[[models]]` list from `agent-host.toml` at boot.
- The gateway reads `GATEWAY_UPSTREAM__OPENAI__API_KEY` and `GATEWAY_UPSTREAM__ANTHROPIC__API_KEY`
  at boot.

A change needs a restart. All organizations use the operator's keys, and the spend of an
organization or of a key is not visible.

Sven gave three requirements:

1. Each organization brings its own vendor keys (BYOK).
2. A change to a model or a key takes effect without a restart.
3. The spend for each key can be traced.

This project delivers 1 and 2, and the data that 3 needs. The spend record itself is project 3.

The work has three projects, in this order (decided 2026-12-21):

| # | Project | Depends on |
|---|---|---|
| 1 | Models and keys for each organization: the store, the API, the gateway that selects the key at runtime. **This document.** | — |
| 2 | Console pages for keys (write-only), models and prices. | 1 |
| 3 | Spend history: a usage event, Parquet files on S3-compatible storage, DuckDB queries, the spend view. | 1 |

## 2. Goals, non-goals, anti-goals

### Goals

- G1. An admin can make, change, disable and delete credentials and models at the level that the
  admin manages, through the IAM API: `org_admin` for the org, `team_admin` for a team,
  `project_admin` for a project (Q11).
- G1a. A team or project key can call only the models of its own level and the models that an admin
  of a level above granted to it (Q11, Q12). Nothing is inherited without a grant.
- G2. The gateway uses the organization's credential for each call. A change takes effect on the next
  call after the cache flush (normally less than 1 s, at most the refresh interval, 30 s). The agent
  host's list of model names follows within 30 s (C14).
- G3. **Pure BYOK.** There is no platform key and no fallback. A call to a model that the
  organization did not configure fails with a clear error (decided 2026-12-21).
- G4. Only the gateway can open a stored key. IAM, the Postgres database, a backup and the console
  cannot open it (approach 1, decided 2026-12-21).
- G5. The credential has a secret source with a kind. Only `sealed` is implemented. The design lets
  us add HashiCorp Vault and AWS Secrets Manager later without a migration of old rows (decided
  2026-12-21).
- G6. Each model holds the prices that project 3 needs.
- G7. Agents select a model from the resolved set of the agent host's key (§ 5.1a). The agent host no longer reads
  `[[models]]`.

### Non-goals

- N1. Providers other than Anthropic, OpenAI and OpenAI-compatible endpoints. Bedrock, Google
  Vertex and Azure with Entra ID each get their own ticket (decided 2026-12-21).
- N2. The console pages (project 2).
- N3. The usage event and the spend record (project 3).
- N4. The Vault and AWS Secrets Manager resolvers. Only the shape for them is in this design (G5).
- N5. A "test this key" action. Only the gateway can open a key, so a test needs a gateway endpoint.
  This is a follow-up for project 2 (§ 11).
- N6. Load balancing or fallback over several keys for one model. One model has one credential.
- N7. The judge model (SMA-857). It keeps its own platform key from `judge.api_key_env`. The judge is
  a platform function, and its cost stays with the operator.
- N8. Helm chart wiring for the gateway backend. The chart does not deploy the gateway
  (`charts/paigasus/values.yaml:105-120`). The IAM part of the chart is in scope (§ 9).
- N9. More than one organization for each agent host. The SMA-851 rule "one gateway key, one org for
  each host" (`check_gateway_agents_org`) stays.

### Anti-goals (a failure even if the code works)

- A1. A vendor key appears in a log line, a metric label, a trace, an audit entry, a domain event, a
  `Debug` output, an error message or an API response.
- A2. A call is sent with the key of a different organization.
- A3. A call falls back to an operator key or to an env var key.
- A4. An organization admin can make the gateway connect to an internal address (SSRF) through a
  base URL.
- A5. A stored credential can only fail at call time, because its source kind has no resolver.
- A6. A change to a credential or a model needs a restart of a service.

## 3. Decisions

### 3.1 Taken in the brainstorm (2026-12-21)

| # | Question | Decision |
|---|---|---|
| Q1 | Why | Each organization brings its own keys, no restarts, spend for each key. |
| Q2 | Unit of spend | Money with a history. One usage row for each call, daily aggregates, a price for each model, "no price" is not $0. (Project 3.) |
| Q3 | Store for the history | DuckDB over S3-compatible storage, by default. No data warehouse that operators must run. (Project 3.) |
| Q4 | Traces | The S3 store is a general event store with one prefix for each data set, so traces can come later. (Project 3.) |
| Q5 | Order | Projects 1, 2, 3. |
| Q6 | No organization key | Pure BYOK, no fallback. |
| Q7 | Providers | Anthropic, OpenAI, OpenAI-compatible with a custom base URL. Others as separate tickets. |
| Q8 | Where the key lives | Approach 1: IAM stores the key sealed to the gateway's public key. Only the gateway can open it. |
| Q9 | External secret managers | Design the source kinds now. Do not implement Vault or AWS Secrets Manager. |
| Q10 | Agents and OpenAI models | Agents use only Anthropic models in project 1. API clients can call all configured models. An OpenAI adapter for the agent host is its own ticket. Superseded by SMA-996 (`docs/superpowers/specs/2026-12-23-sma-996-agent-host-openai-adapter-design.md`). |
| Q11 | Team and project keys | Models and credentials exist at three levels: org, team and project. A team or project key uses the models of its own level. An org admin can grant an org model to a team or to a project (opt-in). A root key cannot call a model. |
| Q12 | Project keys and team models | A team admin grants a team model to a project of that team (opt-in), as an org admin does for org models. |

### 3.2 Calls made by the author (Sven can change them)

| # | Decision | Reason |
|---|---|---|
| C1 | One credential can serve many models. | All the gateways examined do this (LiteLLM, Portkey, Bifrost). One OpenAI key normally serves several models. |
| C2 | The registry is a new `ModelService` in IAM with its own RPC for the gateway. It is not a field of `GetCompiledToolPolicies`. | `tool_policy.enabled` is `false` by default, and the tool-policy response has a 4 MiB bound. BYOK must work without tool policies. |
| C3 | The invalidation event is `iam.policy.models.changed`. | The gateway already subscribes to `iam.policy.>`, and IAM's publish grant `iam.>` covers it. No NATS permission changes. |
| C4 | IAM seals the key when it receives it, and then drops the clear key. | A seal in the browser or the console means that every API client must implement HPKE. The clear key is in IAM memory only for the request. § 5.3 limits this exposure. |
| C5 | HPKE (RFC 9180) through a small safe wrapper over `aws-lc-sys` `EVP_HPKE_*`. | `aws-lc-rs` 1.20 has no HPKE API. `aws-lc-sys` 0.48 has the HPKE functions on all targets. ADR-0029 allows only one crypto provider, so we do not add the `hpke` crate. |
| C6 | The client sends the organization's model **name**. If the name is different from the vendor model id, the gateway replaces the `model` field in the body. | The tool-policy path already returns a changed body (`pipeline.rs:168-170`). This is the only body change. If the name and the vendor id are equal, the bytes go upstream unchanged. |
| C7 | The gateway answers `GET /v1/models` itself from the organization's list. | With BYOK, no single upstream key can list the organization's models. |
| C8 | IAM stores the last 4 characters of a key as a hint. | The console must show which key is in use. OpenAI and others show the same hint. |
| C9 | A base URL obeys the SSRF rules of SMA-756 § 5.8, with an operator list of private targets for each organization. | An organization admin controls the base URL (A4). On-premise vLLM or Ollama needs a private address, so the operator can allow it for named organizations. |
| C10 | The agent host reads `ListAvailableModels` from IAM with its existing gateway API key. The `gateway_user` role gets `ReadModels`. The gateway key of the agent host must be org-scoped (SMA-851). The agent host refuses a team or project key: it logs one error and serves no model. | The agent host already has an IAM client and one key for its one organization (N9). It must see exactly the models that the gateway lets its key call. |
| C11 | The gateway's private keys load at start, as the egress key ring does. | Key rotation is an operator action and is rare. "No restart" (G2) is about organization changes. |
| C12 | Prices are decimal strings in USD for each million tokens. | A float loses cents over many rows. One currency keeps project 3 simple. |
| C13 | The agent host finds its org with an introspect of its gateway API key at boot. Agents of other orgs get the existing `UnknownModel` behaviour (a warning, no run). If IAM is down at boot, the host starts with an empty list and retries. A run then fails with `model-registry-unavailable`. | The key already fixes the org (N9). A boot failure on an IAM outage would make IAM a hard start dependency. |
| C14 | The agent host polls `ListAvailableModels` every 30 s. It does not get the NATS flush. | Its identity `agent-host-consumer` cannot subscribe to `iam.policy.>` (`ops/nats/permissions.md:30`). The agent host only checks names. The key that a call uses comes from the gateway, which flushes at once. So the 30 s delay applies only to a new model name for an agent, not to a key change. |
| C15 | Tool policies and the decision log see the org model **name** that the client sent. The decision context also records `vendor_model`. The vendor rewrite (C6) is the last body change, after the tool-policy rewrite. | A policy is org configuration and uses the org's names. If the rewrite comes last, the policy evaluates the bytes that the client sent, and no later step undoes the rewrite. For each model whose name equals the vendor id, existing policies do not change. § 6 records the break for other names. |
| C16 | `iam.service_credential_file` is required when the gateway runs (BYOK needs IAM). The NATS settings move from `[tool_policy.nats]` to a top-level `[iam_events.nats]`. The old block stays a deprecated alias for one minor release. The subscriber starts when the model registry or the tool policy needs it. | The model cache must not depend on `tool_policy.enabled`. An alias lets operators upgrade without a config break. |
| C17 | `max_output_tokens` and `context_window_tokens` are **required** on an IAM model, with the ranges that `ModelConfig` validates today. | `ModelConfig` has no defaults, and a wrong context window closes threads at the wrong time. The gateway does not use the fields. |
| C18 | `ModelService` gets the hand-written IAM HTTP JSON twin (as `adapters/http/tool_policies.rs`) and a capability flag `iam.models`. | Every IAM service has both. The console discovers the feature through the capability. |
| C19 | `count_tokens` parses only the `model` field of its body to select the key. It still forwards the body bytes unchanged, except the C6 rewrite. `GET /v1/models` answers in the Anthropic format when the request has an `anthropic-version` header, else in the OpenAI format. | One path serves both families. The header is the signal that the SMA-750 pass-through already uses. |
| C21 | A model uses only a credential of its own owner scope. | The spend of a key then belongs to one scope. A team that wants the org key asks for a grant of an org model. |
| C22 | A grant does not pass down. An org model granted to a team is not available to the team's projects. | Q11 says "opt-in" at each level. A grant that passes down would give a project models that no admin chose for it. |
| C23 | On a name clash, the caller's own level wins, then the team, then the org. | The admin nearest to the key decided the own level. A grant from above must not change a model that a team or project already uses. |
| C20 | A model `base_url` must be `https`. Plain `http` is allowed only to an address in a `[[models.private_target]]` of the caller's org. | The request carries the vendor key. The MCP rule accepts `http` because MCP credentials come from the client. Here the gateway adds the key itself. |

### 3.3 Prior art (research on 2026-12-21)

Agents read the official documentation of LiteLLM, Portkey, OpenRouter, Cloudflare AI Gateway,
Kong AI Gateway, Helicone, Bifrost and TrueFoundry. The shared pattern:

- Three objects: a credential (the secret), a model (credential + vendor model + price), and the name
  that clients send.
- A secret is write-only in the UI.
- The configuration is in a database. The gateway polls it or flushes a cache, so no restart is
  necessary.
- The cost of a model without a price is often recorded as $0 with no warning (LiteLLM, Portkey,
  Bifrost, Helicone). G6 and project 3 prevent this.
- LiteLLM encrypts with one salt key, and a change of that key makes all old rows unreadable. § 5.4
  prevents this with a key id in each blob.
- Only LiteLLM Enterprise and Kong support external secret managers. They do it with a reference
  that the gateway resolves (G5 follows this).

## 4. Approaches

| Approach | Summary | Result |
|---|---|---|
| **1. IAM stores the key sealed to the gateway's public key** | Only the gateway can open it. Delivery uses the existing fetch and NATS flush. | **Chosen (Q8).** |
| 2. IAM seals with its own symmetric key and sends the clear key to the gateway | The same pattern as egress. | Refused: IAM can read every key, and the clear key crosses the network in each response. |
| 3. A Postgres store in the gateway | Only the gateway touches the key. | Refused: the gateway has no database, and operators must run one more (against Q3's goal). |
| 4. External vault references only | The store holds a reference. | Refused as the default: every operator must run a vault. Kept as a later source kind (Q9). |

## 5. Design

### 5.1 Data model (IAM, migration `m0024`; planned as `m0023`, which the merge of main took for SMA-974)

Each row has an **owner scope**: the org, one team, or one project (Q11). The hierarchy is
org → team → project.

```text
model_credential
  id                uuid  PRIMARY KEY
  org_id            uuid  REFERENCES organization(id) ON DELETE CASCADE
  team_id           uuid  NULL REFERENCES team(id) ON DELETE CASCADE
  project_id        uuid  NULL REFERENCES project(id) ON DELETE CASCADE
                    -- owner scope: org (both NULL), team (team_id), project (project_id)
                    -- CHECK: at most one of team_id, project_id is set
  name              text  (unique in the owner scope, label rules as for MCP servers)
  provider          text  CHECK IN ('anthropic', 'openai', 'openai_compatible')
  base_url          text  NULL (required for openai_compatible; optional override for the others)
  state             text  CHECK IN ('active', 'disabled')
  source_kind       text  CHECK IN ('sealed')            -- later: 'vault', 'aws_secrets_manager'
  sealed_secret     bytea NULL (required when source_kind = 'sealed')
  source_ref        jsonb NULL (for later kinds: path, ARN, version; never a secret)
  secret_hint       text  NULL (last 4 characters, only for 'sealed')
  generation        bigint NOT NULL (starts at 1, +1 for each secret replace)
  created_at, updated_at, created_by, updated_by

model
  id                     uuid PRIMARY KEY
  org_id, team_id, project_id    -- owner scope, as above
  name                   text (unique in the owner scope; what the client sends as "model")
  credential_id          uuid REFERENCES model_credential(id) ON DELETE RESTRICT
                         -- the credential has the SAME owner scope (C21)
  vendor_model           text (the id the vendor expects, e.g. "claude-sonnet-4-5")
  state                  text CHECK IN ('active', 'disabled')
  max_output_tokens      int  NOT NULL (C17)
  context_window_tokens  int  NOT NULL (C17)
  price_input            numeric NULL  -- USD per 1M tokens, NULL = no price
  price_output           numeric NULL
  price_cache_read       numeric NULL
  price_cache_write      numeric NULL
  created_at, updated_at, created_by, updated_by

model_grant
  org_id                 uuid REFERENCES organization(id) ON DELETE CASCADE
  model_id               uuid REFERENCES model(id) ON DELETE CASCADE
  team_id                uuid NULL REFERENCES team(id) ON DELETE CASCADE
  project_id             uuid NULL REFERENCES project(id) ON DELETE CASCADE
                         -- the grantee: exactly one of team_id, project_id is set
  created_at, created_by
  PRIMARY KEY (model_id, team_id, project_id)   -- the plan picks the exact unique index
```

**Rules for a grant** (Q11, Q12):

- An org model can be granted to a team or to a project of the org. An `org_admin` makes the grant.
- A team model can be granted only to a project of that team. A `team_admin` of that team makes the
  grant.
- A project model cannot be granted.
- A grant does not pass down. An org model granted to a team is **not** available to the team's
  projects. The org admin grants it to each project that needs it (C22).
- A grant of a disabled model is allowed. The model is not callable until it is active.

**Other rules:**

- A credential that a model uses cannot be deleted (`RESTRICT`). The API returns
  `model-credential-in-use` with the names of the models.
- The `provider` is on the credential, because the key belongs to one vendor protocol.
- `scripted` is a reserved model name. IAM refuses it.
- Limits in IAM config, as `max_mcp_servers`, for each owner scope: `max_model_credentials`
  (default 50) and `max_models` (default 200). `max_model_grants` (default 1000) for each org. A key
  is at most 8 KiB.
- The deletion of a team or project deletes its models, credentials and grants (`CASCADE`). The
  IAM service writes the audit entries and the event for these deletions, as it does for the other
  children of a team or project.
- The migration follows `m0020_mcp_server.rs`: raw DDL, `SET LOCAL lock_timeout = '5s'`, CHECK
  constraints.

### 5.1a Which models a key can call (the resolved set)

The gateway derives the caller's scope from the API key's `scope_prn`.

| Key scope | Callable models (the first match by name wins, in this order) |
|---|---|
| Org | 1. The org's own models. |
| Team | 1. The team's own models. 2. Org models granted to the team. |
| Project | 1. The project's own models. 2. Team models granted to the project. 3. Org models granted to the project. |
| Root, or a PRN of another service | None. 403 `model-scope-invalid`. |

- The own level wins on a name clash (C23). For example, a team model `gpt-4o` hides a granted org
  model `gpt-4o` for that team.
- An OIDC caller (a console user) uses the org scope from the `paigasus-org` header, as today. The
  playground therefore calls the org's own models.
- The key that the call uses is always the credential of the model's **owner** scope. Thus, a
  project that calls a granted org model spends on the org's key. Project 3 records both the owner
  scope of the key and the caller's scope.

### 5.2 API (new `ModelService` in `contracts/proto/paigasus/iam/v1/models.proto`)

Every request names the owner scope as a PRN (`scope_prn`: the org, a team or a project). IAM
authorizes each action against that PRN, so Cedar's hierarchy gives `org_admin` access at every level
and `team_admin` access in its team and the team's projects.

| RPC | Action | Notes |
|---|---|---|
| `PutModelCredential` | `ManageModels` | Makes or renames, sets `base_url` and `state`. Does not change the secret. |
| `ReplaceModelCredentialSecret` | `ManageModels` | Takes the secret, seals it, `generation + 1`. |
| `DeleteModelCredential` | `ManageModels` | Refused when a model uses it. |
| `ListModelCredentials` | `ReadModels` | Metadata, `secret_hint`, `generation`. Never a secret or a sealed blob. |
| `PutModel` | `ManageModels` | Makes or changes a model. |
| `DeleteModel` | `ManageModels` | |
| `ListModels` | `ReadModels` | The models of one owner scope. |
| `PutModelGrant` | `ManageModelGrants` | Authorized against the model's owner scope (org or team). IAM checks the § 5.1 rules: the grantee is in that scope, a team model goes only to a project of the team. |
| `DeleteModelGrant` | `ManageModelGrants` | As `PutModelGrant`. |
| `ListModelGrants` | `ReadModels` | The grants of one model, or the grants that one team or project received. |
| `ListAvailableModels` | `ReadModels` on the caller's scope | The resolved set of § 5.1a for the caller's own key scope. No credential data except the provider. The agent host and project 2 use it. |
| `GetModelRoutes` | `ReadModelRoutes` | For the gateway only. Returns, for one org: every active model of every scope with the provider, base URL, vendor model, credential id, generation and sealed blob; every grant; and the parent team of each project that owns a model or receives a grant. |

The secret source in proto:

```proto
message ModelCredentialSecret {
  oneof source {
    string value = 1;   // clear key; only in requests; IAM seals it at once
    // 2: reserved for VaultSecretRef (path, key, version)
    // 3: reserved for AwsSecretsManagerRef (arn, version_stage)
  }
}
message SealedSource { bytes blob = 1; }   // only in GetModelRoutes
```

- No response message has a field for a clear secret. A test asserts this over the descriptor (§ 7).
- IAM config `model_credentials.allowed_source_kinds` (default `["sealed"]`). IAM refuses a write
  with a kind that is not in the list (`model-credential-source-unsupported`). This is A5: a kind is
  allowed only when the gateways have its resolver. Today the only valid value is `sealed`.
- Each write writes an audit entry and publishes `iam.policy.models.changed` (payload: org id
  only), in the same transaction as the outbox, as `record_mcp_write` does. The audit `detail`
  holds the names, provider, state and the base URL reduced to `scheme://host[:port]`. It never holds
  a secret or a blob.
- The writes take the organization's advisory lock and check the limits, as `put_mcp_server` does.

**Actions and roles** (`paigasus-iam-core/src/authz/action.rs`, `schema.rs`, `roles.rs`):

- New: `ManageModels`, `ReadModels`, `ManageModelGrants`, `ReadModelRoutes`.
- `org_admin` holds `ManageModels`, `ReadModels` and `ManageModelGrants`.
- `team_admin` holds `ManageModels`, `ReadModels` and `ManageModelGrants` (in its team and the
  team's projects).
- `project_admin` holds `ManageModels` and `ReadModels` (in its project).
- `team_member` and `project_member` hold `ReadModels`, so they can see what they can call.
- `gateway_user` holds `ReadModels` (C10).
- The gateway service role (`TOOL_POLICY_READER_ACTIONS`) holds `ReadModelRoutes`. If the role name
  no longer fits, the plan can add a new role.
- `ManageModels` and `ManageModelGrants` go into `REFUSED_FOR_AGENT_EGRESS`.
- `STARTER_POLICY_REVISION` goes up by one, with a doc comment.

**Errors** (`error.proto`, the next free numbers in the IAM range):
`model-name-invalid`, `model-limit-exceeded`, `model-credential-limit-exceeded`,
`model-duplicate-name`, `model-credential-in-use`, `model-credential-not-found`,
`model-base-url-invalid`, `model-credential-source-unsupported`, `model-secret-too-large`,
`model-grant-invalid` (the grantee is not below the owner, or the model is a project model),
`model-grant-limit-exceeded`, `model-credential-scope-mismatch` (C21).

### 5.3 The seal

- **Suite.** HPKE base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, AES-256-GCM (RFC 9180 ids
  `0x0020`, `0x0001`, `0x0002`).
- **Info.** `"paigasus/model-credential/v1"`.
- **AAD.** A length-prefixed encoding of org id, owner scope, credential id, generation, provider and base URL
  (empty when null). A blob that is copied to a different row, organization or generation does not
  open.
- **Blob format.** `version (1 byte) ‖ recipient key id (8 bytes) ‖ enc (32 bytes) ‖ ciphertext`. The
  key id is `SHA-256(recipient public key)[..8]`.
- **Plaintext.** The secret only, as UTF-8. The provider and base URL are in the AAD, not in the
  plaintext. This prevents a changed base URL from receiving the key of a different endpoint.
  - A change of `base_url` or `provider` therefore needs a new secret (`ReplaceModelCredentialSecret`).
  - `PutModelCredential` refuses a change of these fields without a new secret.
- **Crate.** A new library crate (name left to the plan) with `seal(public_key, aad, secret)` and
  `open(key_ring, aad, blob)`. It is the only place that calls `aws-lc-sys` HPKE functions with
  `unsafe`. It has RFC 9180 test vectors for this suite. Keys and clear secrets are in `Zeroizing`
  types.
- **IAM.** IAM loads one recipient public key from `model_credentials.recipient_public_key_file`. It
  re-reads the file on each seal (the gateway does this for its IAM credential file), so a change of
  the public key needs no IAM restart. The clear key exists only in the request handler. It is in a
  `Zeroizing` type, it is not logged, and the tonic request is not logged.

### 5.4 Key rotation of the gateway key

- The gateway loads `model_credentials.private_key_files` (a list of 32-byte X25519 keys) at start.
  It opens a blob with the key whose id is in the blob.
- Rotation:
  1. Add the new private key to every gateway and restart them.
  2. Give IAM the new public key. New seals use it.
  3. Re-seal the old blobs.
  4. Remove the old key from the gateways.
- IAM cannot open the old blobs, so step 3 runs in the gateway: a command
  `paigasus-gateway model-credentials reseal`. It reads the routes, opens each blob, seals it to the new
  key, and writes it back with a new RPC `ResealModelCredential`. That RPC is a compare-and-swap on
  `generation` and the old key id, and it has its own action.
- **Step 3 is a follow-up ticket** (§ 11). Until it exists, an operator can keep the old key in the
  list for an unlimited time, or ask the organizations to enter their keys again.

### 5.5 Gateway

**Configuration.**

- Remove `upstream.openai.api_key` and `upstream.anthropic.api_key`, and the boot check for an empty
  key. A deployment that still sets the env vars gets a boot warning that the gateway ignores them.
  The warning is better than a boot failure, because operators upgrade in place.
- The `[upstream.*]` blocks keep the default base URLs, the extra CA bundle and the timeouts.
- New block:

```toml
[model_credentials]
private_key_files = ["/run/secrets/model-key-1"]   # 32 bytes each
# Later: [model_credentials.sources.vault] …, [model_credentials.sources.aws_secrets_manager] …

[[models.private_target]]                          # as [[mcp.private_target]]
org = "<org uuid>"
cidrs = ["10.20.0.0/16"]
```

**Registry source and cache.**

- A `ModelRouteSource` port with an IAM adapter calls `GetModelRoutes`. It uses the IAM service
  credential file that the tool-policy source uses (`iam.service_credential_file`). It re-reads that
  file on each fetch.
- The cache is keyed by organization. It refreshes every 30 s, serves stale data for at most 300 s
  when IAM fails, and evicts idle entries after 3600 s. These are the same defaults as the tool-policy
  cache. The plan decides if the code is shared or copied.
- The cache does not depend on `tool_policy.enabled`.
- The NATS subscriber on `iam.policy.>` also flushes this cache. A message, a connect and a reconnect
  each flush it. This is how G2 works.
- **Fail closed.** IAM is unavailable and no entry is younger than 300 s: 503
  `model-registry-unavailable`. No fallback (A3).

**Secret resolver.**

- `trait SecretResolver { async fn resolve(&self, route: &ModelRoute) -> Result<Zeroizing<String>, ResolveError>; }`
- One implementation now: `SealedResolver` opens the blob with the key ring.
- Opened keys are kept in memory, keyed by `(org, credential id, generation)`. An entry is removed
  when the route disappears or its generation changes. A blob is therefore opened once, not once for
  each call.
- Later kinds add a resolver and a config block. They do not change the cache or the pipeline.

**Each call** (plug-in points: `adapters/http/pipeline.rs:129-134` and `:237-242`):

1. Auth gives the caller and the org, as today (`auth.rs`, `key_scope_of`).
2. Read `model` from the parsed copy of the body (`RequestFacts.model`).
3. Derive the caller's scope from the key's `scope_prn` (org, team or project; root gives 403
   `model-scope-invalid`). Find the model by name in the resolved set of § 5.1a. The gateway builds
   the resolved set for each scope from the `GetModelRoutes` data of the org and caches it with
   the org entry. If there is no model, or it is disabled: 404 `model-not-configured`. The message
   names the model, not the list.
4. The provider must fit the endpoint:
   - `/v1/messages` and `/v1/messages/count_tokens` need `anthropic`.
   - `/v1/chat/completions` and `/v1/responses` need `openai` or `openai_compatible`.
   - Else: 400 `model-protocol-mismatch`.
5. If the credential is disabled: 403 `model-credential-disabled`.
6. Resolve the secret. If this fails: 503 `model-credential-unavailable`. The log line names the
   org, the credential id and the reason class, never the blob or the key.
7. If `vendor_model != name`, set `model` to `vendor_model` in the body (C6). This is the same body
   path as the tool-policy rewrite.
8. Send with the route's base URL and key. The client pool is keyed by `(base_url, provider)`. The
   key goes into the header for each request, so the pool never holds a key. `OpenAiClient` and
   `AnthropicClient` change from "key at construction" to "key for each request".
9. The base URL connection obeys the SSRF rules of SMA-756 § 5.8 (the shared address crate). The
   allow list is `[[models.private_target]]` for the caller's org. `https` only, except to a private
   target (C20).

- `GET /v1/models` returns the active models of the caller's resolved set in the format of the endpoint family (C7). It
  makes no upstream call.
- The decision context and the logs get `model_credential_id` and `credential_generation`. Project 3
  reads them for the usage event. They are ids, not secrets.

**Metrics** (no secret, no org name in a label):

- `gateway_model_route_lookups_total{outcome}` with the outcomes `hit`, `not_configured`,
  `disabled`, `protocol_mismatch` and `registry_unavailable`.
- `gateway_model_credential_open_failures_total{reason}` with the reasons `unknown_key_id`,
  `aad_mismatch`, `format` and `internal`. `internal` counts a failure of aws-lc to make a context
  or a key. It says nothing about the blob, so it is not counted as tampering.

### 5.6 Agent host

> Superseded by SMA-996 (`docs/superpowers/specs/2026-12-23-sma-996-agent-host-openai-adapter-design.md`): agents can also use `openai` and `openai_compatible` models.

- Remove `[[models]]` and `validate_models`. A config that still has `[[models]]` fails at boot with
  a message that tells the operator to make the models in IAM. The agent host owns its config, and a
  silent ignore would hide a lost limit.
- Only models with the provider `anthropic` are valid for an agent (Q10). `CreateAgent` and
  `UpdateAgent` refuse another provider with `model-provider-unsupported`.
- The model registry (`adapters/helikon/model_registry.rs`) becomes a cache of `ListAvailableModels` for the
  host's org. It uses the existing IAM client with the gateway API key (C10), and the same
  refresh/flush rules as § 5.5.
- `CreateAgent` and `UpdateAgent` check `Agent.model` against the list. A run start checks it again.
  An unknown model keeps the existing `UnknownModel` error.
- The agent host sends the org's model **name** as `model`. Today it sends the vendor id. The gateway
  now maps the name.
- `max_output_tokens` and `context_window_tokens` come from the IAM model (required, C17).
- The org comes from an introspect of the gateway API key (C13). The list refreshes by a 30 s poll
  (C14).
- `scripted` stays a local test model behind the `test-model` feature, as today.
- The boot probe `GET /v1/models` stays. It now shows the org's models.

### 5.7 Data for project 3 and project 2

- **Project 3** gets `model_credential_id`, `credential_generation`, the model id and name,
  `vendor_model`, the owner scope of the model, the caller's scope, and the four prices at the time
  of the call. The usage event must copy the prices, because a price
  can change later.
- **Project 2** needs pages at three levels: the org settings, each team and each project. Each
  page shows the own models and keys, the grants that the level received, and (for org and team)
  the grants that the level gave. It uses `ModelService` through `console-core`'s IAM clients, as the tool-grant panel uses
  `toolPolicies`. The console never sees a secret after the write. The secret goes from a server
  action to `ReplaceModelCredentialSecret` as a plain argument, not in a logged form field.

## 6. Rollout and migration

1. IAM with the migration, `ModelService` and the new actions. An old gateway ignores it.
2. The operator makes a gateway key pair. IAM gets the public key, and the gateways get the private
   key.
3. Organization admins make their credentials and models.
4. The new gateway is deployed. From now on, a call without an org model fails (G3). **This is a
   breaking change for every organization that used the operator key.** The release notes and the
   runbook must say this. The operator must do step 3 for each organization first.
5. The new agent host is deployed. Its TOML must no longer have `[[models]]`.

**Team, project and root keys.** Today a team key, a project key or a root key can call any model
with the operator key. After step 4, a team or project key can call only the models of its own
scope and the granted models (§ 5.1a). A root key cannot call a model. Before step 4, the operator
must list the keys that call models (the decision log has `api_key_id` and the scope) and tell their
admins to make models or ask for grants.

**Tool policies.** A policy now sees the org model name (C15). For each org model whose name equals
the vendor id, nothing changes. A policy that names a vendor id while the org uses a different name
no longer matches. The runbook tells admins to check their policies when they choose such names.

The plan can add a gateway setting to refuse calls before step 3 is complete, if the operator wants a
staged start. This setting must not be a fallback to an operator key (A3).

## 7. Tests (the minimum; the plan adds more)

- **Seal:** RFC 9180 vectors; seal then open; a changed AAD field (each field), a wrong key id or a
  short blob fails; the key id selects the key from a ring of two keys.
- **IAM:**
  - Each RPC, with the authz denies.
  - The limits and the duplicate check.
  - A delete of a credential that a model uses fails with `RESTRICT`.
  - The audit detail has no secret and a reduced URL.
  - The event is in the outbox in the same transaction.
  - `allowed_source_kinds` refuses an unknown kind.
  - A `team_admin` can manage models in its team and its projects, and not in another team or
    the org. A `project_admin` cannot make a grant.
  - The grant rules of § 5.1: a team model to a project of another team fails, a project model
    cannot be granted.
  - The deletion of a team removes its models, credentials and the grants that it received.
  - A model with a credential of another scope fails (C21).
- **No secret in a response:** a test walks every response message descriptor of `ModelService` and
  fails on a field that can carry the clear secret.
- **Gateway integration** (mock upstream):
  - Two orgs with different keys: each upstream request has the right key (A2).
  - The § 5.1a table, one test for each row: an org key, a team key, a project key, a root key.
  - A team key cannot call an org model without a grant, and can call it after the grant.
  - A project key cannot call a team model or an org model that was granted only to its team
    (C22).
  - A name clash: the own level wins (C23).
  - A project that calls a granted org model uses the org's credential.
  - An unconfigured model gives 404 and no upstream call (A3).
  - The env var key is set, and the gateway still does not use it (A3).
  - A key change in IAM plus a NATS message: the next call uses the new key (G2).
  - IAM is down for longer than 300 s: 503.
  - A private base URL is refused unless a private target allows it (A4).
  - `vendor_model` rewrite: the body has the vendor id. Name equal to the vendor id: the body is
    unchanged byte for byte.
- **Logs:** capture all logs of an integration run and assert that the key and the blob do not occur
  (A1).
- **Proof that the tests bite:** delete the key selection by org, and the A2 test must fail. Delete
  the grant check, and the team-key test must fail. Delete
  the cache flush, and the G2 test must fail.

## 8. Known limits

- The clear key is in IAM memory for the time of one request (C4).
- Rotation of the gateway key needs a restart of each gateway (C11), and the re-seal command is a
  follow-up (§ 5.4).
- One credential for each model, no fallback key (N6).
- One org for each agent host (N9).
- The gateway trusts its own key ring. A stolen gateway private key and a database dump together
  disclose all keys. The private key must be in a k8s Secret that only the gateway mounts.

## 9. Operations and documentation

- `docs/ops/RUNBOOK-model-credentials.md`: the key pair, the rotation steps, the private targets, the
  errors, the metrics and the BYOK migration of § 6.
- IAM Helm values: `iam.modelCredentials.recipientPublicKeySecret` (existing Secret, key `public-key`),
  mounted as a file, with `secretVersion`, as the Postgres secret pattern.
- `agent-host.toml.example` and the `agentHost.configToml` values lose `[[models]]`.
- CLAUDE.md files of `rs/` and the gateway README: the env var keys are gone.

## 10. Left to the builder

- The crate name and the location of the HPKE wrapper.
- Shared or copied cache code for the model routes.
- The exact error numbers, and the HTTP status of each error if this document does not give it.
- The split into PRs. A sensible order: seal crate, IAM, gateway, agent host.
- How the gateway and agent host share the refresh/flush code.

## 11. Follow-ups to file

- Projects 2 (console pages) and 3 (spend history).
- Providers: Bedrock, Google Vertex, Azure with Entra ID (one ticket each).
- Secret sources: HashiCorp Vault, AWS Secrets Manager (one ticket each).
- `paigasus-gateway model-credentials reseal` and `ResealModelCredential` (§ 5.4).
- A "test this key" endpoint in the gateway for the console (N5).
- An OpenAI adapter for the agent host, so that agents can use `openai` and `openai_compatible` models (Q10).
