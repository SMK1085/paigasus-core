# Model credentials RUNBOOK — bring your own key (BYOK)

Operator reference for the models and vendor keys of each organization. Each organization brings
its own vendor key. IAM stores the key as a sealed blob. The AI Gateway opens the blob and calls
the vendor with the key of the organization. The gateway has no operator key and no fallback key.

The design is in `docs/superpowers/specs/2026-12-21-sma-986-byok-org-models-design.md`. The
gateway settings are in `rs/crates/services/paigasus-gateway/gateway.toml.example`. The IAM
settings are in `rs/crates/services/paigasus-iam/iam.toml.example`. The Helm value for IAM is in
`charts/paigasus/README.md`, section "The model credential public key".

---

## 1. Overview

- An organization admin makes a vendor key (a model credential) and a model in IAM
  (`ModelService`). A team admin and a project admin can do this for a team or a project.
  They can use the gateway console (section 12) or the `ModelService` API.
- IAM seals the vendor key to the public key of the gateways (HPKE, X25519). IAM keeps only the
  sealed blob. No IAM response contains the clear key.
- The gateway reads the model routes of one caller scope from IAM (`GetScopeModelRoutes`). The
  caller scope is an organization, a team or a project. The gateway opens each blob with its
  private key, and keeps the open key in memory.
- For each call, the gateway finds the model by the `model` name of the request body. It sends the
  call with the base URL and the key of the model credential.

### 1.1 How the gateway loads the routes

Each gateway loads the routes of each **active scope** one time every 30 s. An active scope is a
scope that a request read in the last 3600 s. After 3600 s with no request, the gateway removes the
routes of the scope.

An IAM event on `iam.policy.>` (for example `iam.policy.models.changed`) marks the routes of all
scopes as old, when the gateway has `[iam_events.nats]`. This event is a flush. The next request or
the next refresh then loads each scope again.

**IAM outage.** A scope that is in the cache uses its old entry for at most 300 s. A scope that is
not in the cache gets 503 `model-registry-unavailable`.

**The load limit.** Each gateway runs at most 8 loads at the same time. The refresh uses at most 4
of them. The other loads wait in a queue. A load has 1000 ms after it starts. A request waits at
most 1000 ms in total.

**The IAM database pool.** Each load holds one connection of the IAM database pool for its full
transaction. The pool has the sqlx default of 10 connections, and IAM has no setting for it. After
a flush, one gateway can use 8 of them. Two gateways can use all of them. Other IAM calls then wait
for a connection.

**The capacity.** The target is 300 active scopes for each gateway at the default `[models]` limits.
Above that number, a load after a flush can take more than 1000 ms in total. Then a request uses the
old entry, if that entry is less than 300 s old. With no usable entry, for example after a restart,
the request gets 503. A later request tries again.

All organizations share the 8 loads of a gateway. One organization with many active scopes, or with
scopes at the ceilings, can make the scopes of other organizations wait. Those scopes can then get
503. You control this with the `[models]` limits of IAM.

**Scopes at the ceilings.** Parallel loads of scopes at the `[models]` ceilings can take more than
the 1000 ms. The log line then has the kind `timeout`. Delete unused vendor keys and models.

**Repeated flushes.** Each `iam.policy.>` event flushes all scopes. One round of loads of 300 active
scopes takes about 1 s. When flushes continue for minutes, faster than one round, some scopes can
get 503 after 300 s. A script that changes many items in IAM can cause this. Spread such a change
over time.

**503 with no warning.** You see 503 `model-registry-unavailable`, but no warning
`the model routes could not be loaded` in the same time. This means a full load queue, not an IAM
outage. Look for a high number of active scopes or for repeated flushes.

**The size of one answer.** One answer holds the routes of at most three owner scopes: the
organization, one team and one project. The largest answer, for a project caller at the `[models]`
ceilings, is 41142000 bytes. At the defaults it is about 2 MB. The gateway decodes at most 64 MiB,
so each answer within the limits fits. The number of teams and projects of an organization does not
change the size.

---

## 2. Make the key pair

The gateway key is an X25519 key pair. The private key is for the gateways. The public key is for
IAM. Use OpenSSL 3 or later.

On macOS, `/usr/bin/openssl` is LibreSSL. It has no X25519 and fails with
`Algorithm X25519 not found`. `tail -c 32` then writes an empty file. Use the Homebrew `openssl`
(OpenSSL 3 or later), or run the commands in a container, for example `alpine/openssl`.

```bash
# 0. Make new files readable only by you (mode 0600). Do this before step 1.
umask 077
# 1. Make the key pair in PEM form.
openssl genpkey -algorithm X25519 -out k.pem
# 2. Write the private key: the last 32 bytes of the DER form.
openssl pkey -in k.pem -outform DER | tail -c 32 > model-key-1
# 3. Write the public key: the last 32 bytes of the DER form.
openssl pkey -in k.pem -pubout -outform DER | tail -c 32 > public-key
# 4. Delete the PEM file.
rm k.pem
```

When the two Secrets of section 3 exist, delete the local `model-key-1`. Keep the private key only
in the gateway Secret.

Check the result:

1. Both files are exactly 32 bytes: `wc -c model-key-1 public-key`.
2. Calculate the key id: `shasum -a 256 public-key | cut -c1-16` (or `sha256sum`). The key id is
   the first 8 bytes of the SHA-256 of the public key, in hex.
3. Start a gateway with the private key. Its boot log has the line `model credential keys loaded`
   with the field `key_ids`, for example `[KeyId(4510956db9c5e5be)]`. The value must be the key id
   of step 2.

Do not write a key file into a config file, a ConfigMap, a log or a ticket.

---

## 3. Give the keys to IAM and to the gateways

### 3.1 IAM: the public key

- Make a Secret with the key `public-key`. The value is the 32 bytes of `public-key`. Do not
  write the value into a `stringData` YAML: the bytes are binary. Use `--from-file`:

  ```bash
  kubectl -n <namespace> create secret generic paigasus-model-recipient \
    --from-file=public-key=./public-key
  ```
- Set the Helm value `iam.modelCredentials.recipientPublicKeySecret` to the name of the Secret.
- The chart mounts the Secret at `/run/secrets/paigasus/model-recipient/public-key`. It sets
  `IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE` to this path.
- Outside the chart, set `[model_credentials] recipient_public_key_file` in `iam.toml`, or the
  environment variable `IAM_MODEL_CREDENTIALS__RECIPIENT_PUBLIC_KEY_FILE`.

IAM reads the file again on each seal, so a new key needs no restart. The chart mounts the Secret
with no `subPath`, so the kubelet updates the file after an in-place change of the Secret. This
update can take some time. To use a new public key at once, change
`iam.modelCredentials.secretVersion`. The IAM pod then restarts.

When IAM has no public key setting, IAM does not offer the capability `iam.models`. Each
`ModelService` call then fails with `capability-disabled` (gRPC `UNIMPLEMENTED`, HTTP 501).
The key test (section 11) then gives 503 `model-registry-unavailable`. The gateway log line has the
cause `iam_no_model_registry`. To correct this, set the public key of IAM.

An IAM with no public key also refuses the route loads of the gateway. Each model call then gets
503 when the gateway has no usable entry. The gateway log has the kind `unsupported` (section 8.2).

When the setting is present but IAM cannot use the file, IAM still offers the capability. Then each
call that seals a vendor key fails with `internal`. These calls are the creation of a vendor key and
`ReplaceModelCredentialSecret`. A `PutModelCredential` call with no secret does not seal, so this
failure does not occur. When IAM cannot read the file, it logs the line `cannot read the recipient
public key file of the model credentials`.

### 3.2 The gateways: the private key

- Make a Secret that holds `model-key-1`. Only the gateway pods mount this Secret (spec § 8).
  A stolen private key and a copy of the IAM database together disclose all vendor keys.

  ```bash
  kubectl -n <namespace> create secret generic paigasus-gateway-model-key \
    --from-file=model-key-1=./model-key-1
  ```
- Mount the file read-only, for example at `/run/secrets/model-key-1`.
- Set `[model_credentials] private_key_files = ["/run/secrets/model-key-1"]` in `gateway.toml`.
  Or set `GATEWAY_MODEL_CREDENTIALS__PRIVATE_KEY_FILES='["/run/secrets/model-key-1"]'`.
- Each path is absolute. The list must have at least one file. A file that does not load stops
  the boot.

The gateway also needs `iam.service_credential_file` at all times. This file holds the gateway
service credential: an IAM API key with the role `tool_policy_reader`. The gateway sends it on the
`GetScopeModelRoutes` and `GetRouteCredential` calls and on the policy fetches. It reads the file
again on each fetch, so a new credential needs no restart.

---

## 4. The BYOK migration

Do the steps in this order (spec § 6).

1. **Deploy IAM.** The new IAM has the migration, `ModelService` and the new actions. An old
   gateway ignores them.
2. **Make the key pair** (section 2). Give IAM the public key and the gateways the private key
   (section 3). Do not deploy the new gateway yet.
3. **Make the credentials and the models of each organization.** Each organization admin makes
   a vendor key and the models in IAM. They can use the gateway console (section 12) or the
   `ModelService` API. Do this step for each organization that calls models.
4. **Deploy the new gateway.**
5. **Deploy the new agent host.** Remove `[[models]]` from `agent-host.toml` first (section 4.3).

> **WARNING: step 4 is a breaking change for every organization that used the operator key.**
> From step 4, the gateway refuses each call to a model that is not a model of the organization.
> The answer is 404 `model-not-configured`. The gateway has no operator key and no fallback key.
> Do step 3 for each organization before step 4.

**Deploy IAM before the new gateway.** An old IAM does not have the calls that the new gateway
needs. Each load then fails with the kind `unsupported`, and the gateway fails closed for every
organization (section 4.5).

### 4.1 The keys to check before step 4

Before step 4, a team key, a project key or a root key can call each model with the operator key.
After step 4, the rules of spec § 5.1a apply:

- An org key can call the models of the organization.
- A team key can call the models of its team and the models that the team received as a grant.
- A project key can call the models of its project and the models that the project received as a
  grant.
- A root key cannot call a model. The answer is 403 `model-scope-invalid`.

Find the keys that call models. The decision log records the `api_key_id` and the scope of each
call. Tell the admins of each key to make models or to ask for a grant.

### 4.2 The gateway settings that changed

- `upstream.openai.api_key` and `upstream.anthropic.api_key` are removed. The variables
  `GATEWAY_UPSTREAM__OPENAI__API_KEY` and `GATEWAY_UPSTREAM__ANTHROPIC__API_KEY` are removed too.
  When a deployment still sets one of them, the gateway logs a warning and ignores the value. The
  boot does not fail. Remove the variables and the settings.
- The `[upstream.*]` tables keep the base URLs, the extra CA bundle and the timeouts. A model
  credential with no base URL uses `upstream.openai.base_url` or `upstream.anthropic.base_url`.
- `[model_credentials] private_key_files` is required (section 3.2).
- `iam.service_credential_file` is required (section 3.2).
- `[[models.private_target]]` is new (section 6).
- `[iam_events.nats]` replaces `[tool_policy.nats]`. The old table is a deprecated alias, and the
  gateway logs a warning for it. Both tables together stop the boot.
- `GET /v1/models` answers from the models of the caller. It makes no upstream call. A request
  with an `anthropic-version` header gets the Anthropic format. Other requests get the OpenAI
  format.

### 4.3 The agent host

- The agent host does not read `[[models]]` any more. A file that still has `[[models]]` stops the
  boot with this message: `[[models]] is no longer read: make the models in IAM (ModelService) and
  remove [[models]] from agent-host.toml`.
- The agent host needs `[gateway]` and `[iam]`. It reads the models of its gateway key from IAM at
  boot, and then every 30 s.
- An agent can use a model with the provider `anthropic`, `openai` or `openai_compatible`. For a
  model with `api_support` `responses`, the gateway needs `[responses] enabled = true` (section 13).

### 4.4 Boot and DNS

At boot, the gateway always resolves its dependency hosts (IAM, Redis and NATS). The model clients
refuse these addresses (spec § 5.5 step 9). The gateway tries each name 3 times. When a name does
not resolve, the boot fails. A deployment whose DNS is late at start restarts until the names
resolve.

### 4.5 Upgrade to the scope model routes

This upgrade is for a system that already uses the models of the organizations. The new gateway
calls `GetScopeModelRoutes` and `GetRouteCredential`. IAM adds the migration
`m0025_model_grant_grantee_idx`, which makes two indexes.

- **Deploy IAM first, then the gateway.**
- **Roll back the gateway first, then IAM.**
- An old gateway with a new IAM works, because IAM keeps the deprecated `GetModelRoutes`. That
  gateway keeps the old size problem: an answer larger than 64 MiB fails.

In the wrong order, a new gateway calls an old IAM:

| Wrong order | Model calls | Key test (section 11) |
|---|---|---|
| You deploy the new gateway first. It starts with an empty cache. | Each call gets 503 `model-registry-unavailable` at once. | 503, cause `load_unsupported`. |
| You roll back IAM first. | A cached scope works for at most 300 s. A scope that is not in the cache gets 503 at once. After 300 s, each call gets 503. | 503, cause `load_unsupported`. |

The gateway log then has the kind `unsupported`. The gateway does not use `GetModelRoutes` in place
of the new calls.

**The IAM rollback needs one more step.** An older IAM does not start on a database that holds a
migration that it does not know. The error is `Migration file of version
'm0025_model_grant_grantee_idx' is missing`. Do these steps:

1. Roll back the gateway.
2. Stop all IAM pods.
3. Run this SQL on the IAM database:

   ```sql
   BEGIN;
   DROP INDEX IF EXISTS model_grant_team_idx;
   DROP INDEX IF EXISTS model_grant_project_idx;
   DELETE FROM seaql_migrations WHERE version = 'm0025_model_grant_grantee_idx';
   COMMIT;
   ```

4. Start the old IAM.

**The Helm chart.** The chart `charts/paigasus` deploys IAM. It does not deploy the gateway backend
(it refuses `zones.gateway.backend.deploy=true`). So a `helm upgrade` or a `helm rollback` of the
chart does not change the gateway. Change the gateway in the deployment that runs it.

For the upgrade, run `helm upgrade` for IAM first. Wait until the new IAM pod is ready. Then deploy
the new gateway. The gateway readiness check does not protect this order. It checks only the IAM
health service, and an old IAM also answers `SERVING`.

Do not use `helm rollback` to go back to an IAM without this migration. The old IAM does not start.
The chart runs one IAM replica with `maxSurge: 0`, so no IAM pod stays in service. Do these steps:

1. Set the image tag of the gateway back, in the deployment that runs the gateway.
2. Find the IAM Deployment. Its name ends in `-iam-backend`, for example
   `<release>-paigasus-iam-backend`. A long release name makes the first part shorter.

   ```bash
   kubectl -n <namespace> get deployments
   ```

3. Stop IAM, and wait until the pod is gone:

   ```bash
   kubectl -n <namespace> scale deployment/<iam-deployment> --replicas=0
   kubectl -n <namespace> wait --for=delete pod --timeout=120s \
     -l app.kubernetes.io/name=iam-backend,app.kubernetes.io/instance=<release>
   ```

4. Run the SQL above on the IAM database.
5. Deploy the old IAM tag, and set the replica count to 1. `<chart>` is the chart that the release
   uses now. If it comes from a chart repository, add `--version <chart-version>`. Without it, Helm
   takes the latest chart. `helm list -n <namespace>` shows the version. If `<chart>` is a local
   directory, use the revision of the repository that you deployed.

   ```bash
   helm upgrade <release> <chart> -n <namespace> --reuse-values \
     --set zones.iam.backend.image.tag=<old-iam-tag>
   kubectl -n <namespace> scale deployment/<iam-deployment> --replicas=1
   ```

   If `helm upgrade` reports a conflict on `.spec.replicas`, run it again with `--force-conflicts`.

   The old tag stays in the values of the release. A later `helm upgrade --reuse-values` keeps the
   old IAM. At the next upgrade, set `zones.iam.backend.image.tag` to the new version.

**You already ran `helm rollback`.** The old IAM pod does not start. A new IAM pod can still run
and write data. Stop IAM first:

1. Set the gateway back (step 1).
2. Do steps 2 and 3 above. Step 3 stops IAM and waits until the pod is gone.
3. Run the SQL above on the IAM database.
4. Do step 5 of "The Helm chart". It sets the old IAM tag and the replica count. Do not only set
   the replica count: after the rollback, the Deployment can still have the new IAM image.

### 4.6 Roll back IAM over m0026

IAM adds the migration `m0026_model_api_support`. It adds the column `model.api_support`. An older
IAM does not start on a database that holds this migration. The error is `Migration file of version
'm0026_model_api_support' is missing`.

**At the upgrade**, deploy IAM first, then the gateway. An older gateway does not read
`api_support`. So a `chat_completions` or `responses` value is not enforced until every gateway
runs the new version.

**You lose the stored `api_support` values.** After the next upgrade, an administrator must set
them again.

**The rollback removes the route restriction.** The gateway then reads each OpenAI-family model as
`both`. A request to `/v1/responses` for a model that was `chat_completions` can reach the
upstream. A request to `/v1/chat/completions` for a model that was `responses` can also reach the
upstream. The gateway does not answer `model-api-unsupported` for these requests.

The gateway needs no rollback for this migration. A new gateway on an old IAM reads each
OpenAI-family model as `both`. Do these steps:

1. Stop all IAM pods.
2. Record the stored values. Run this query on the IAM database, and keep the result:

   ```sql
   SELECT id, api_support FROM model WHERE api_support IS NOT NULL;
   ```

3. Run this SQL on the IAM database:

   ```sql
   BEGIN;
   ALTER TABLE model DROP COLUMN IF EXISTS api_support;
   DELETE FROM seaql_migrations WHERE version = 'm0026_model_api_support';
   COMMIT;
   ```

4. Start the old IAM.

Do not delete only the `seaql_migrations` row and keep the column. The next upgrade then fails,
because the migration adds a column that exists.

With the Helm chart, do not use `helm rollback`. Do steps 2 to 5 of "The Helm chart" in section
4.5, and use the query and the SQL of this section at step 4.

If you already ran `helm rollback`, a new IAM pod can still run and accept writes. Do steps 2 and 3
of "The Helm chart" in section 4.5 first. Step 3 stops IAM and waits until the pod is gone. Run the
query and then the SQL of this section. Then do step 5 of "The Helm chart" in section 4.5. It sets
the old IAM tag and the replica count. Do not only set the replica count: after the rollback, the
Deployment can still have the new IAM image.

If the old IAM is also older than `m0025_model_grant_grantee_idx`, do section 4.5 too. Roll back
the gateway first. Then run the SQL of this section and the SQL of section 4.5 while IAM is
stopped.

---

## 5. Rotate the gateway key

The steps of spec § 5.4:

1. Make a new key pair (section 2). Add the new private key to the list of every gateway. Keep the
   old key in the list. Restart each gateway.
2. Give IAM the new public key (section 3.1). New seals use the new key.
3. Seal the old blobs again with the new key.
4. Remove the old key from the gateways. Restart each gateway. A running gateway keeps the old
   key in memory until it restarts, and it can open blobs sealed to that key until then.

The gateway opens a blob with the key whose id is in the blob. So during the rotation, a gateway
with both keys opens old and new blobs.

> **Step 3 has no command yet.** The command `paigasus-gateway model-credentials reseal` and the
> RPC `ResealModelCredential` are a follow-up (spec § 11). Until they exist, do one of these:
>
> - Keep the old key in `private_key_files` for an unlimited time.
> - Ask the organization admins to enter their vendor keys again
>   (`ReplaceModelCredentialSecret`, or "Replace key" in the gateway console). IAM then seals them
>   to the new key. The admins of each team and project must do the same for their keys.
>
> Do not remove the old key while a blob still uses it. A blob with an unknown key id does not
> open: the call fails with 503 `model-credential-unavailable`, and the counter
> `gateway_model_credential_open_failures_total{reason="unknown_key_id"}` increases.

---

## 6. Private targets

A model credential can have a `base_url`, for example for an `openai_compatible` server. The
gateway sends the vendor key to this URL, so the URL has strict rules (C20):

- The form of the URL is the origin and an optional path prefix, with **no `/v1` segment**. The
  gateway adds `/v1/chat/completions`, `/v1/responses` or `/v1/messages` itself. Write
  `https://llm.example.com` or `https://llm.example.com/gateway`, not `https://llm.example.com/v1`.
  IAM refuses a path that ends in `/v1` or `/v1/` with `model-base-url-invalid`. This differs from
  the OpenAI SDK, where the base URL includes `/v1`.
- The URL must use `https`.
- Plain `http` is allowed only to an address in a `[[models.private_target]]` of the caller's
  organization.
- The gateway refuses a private address unless a private target of the organization allows it.
- The gateway always refuses the addresses of its own dependencies (IAM, Redis, NATS), also inside
  a private target.

Add a private target in `gateway.toml`:

```toml
[[models.private_target]]
org   = "0190a100-0000-7000-8000-0000000000a1"   # the organization UUID
cidrs = ["10.20.0.0/16"]
```

- Use one entry for each organization. List all its CIDRs in that entry.
- A CIDR that does not parse stops the boot.
- The rules apply to a `base_url` from IAM only. The operator base URLs of `[upstream.*]` do not
  get these rules. The judge `base_url` (`[tool_policy.detectors.judge]`) is a different field: the
  gateway adds only `/chat/completions` there, so it keeps its `/v1`.

A refused URL gives 503 `model-credential-unavailable`. The gateway logs the line `the model
client was refused` with the org, the credential id, the provider and the reason (`scheme` or
`address`).

---

## 7. Error codes

### 7.1 IAM (`ModelService`)

| Code | gRPC / HTTP | Cause | Action |
|---|---|---|---|
| `model-name-invalid` | InvalidArgument / 400 | The name of a model or a vendor key breaks the name rules, or it is the reserved name `scripted`. | Use a different name. |
| `model-limit-exceeded` | FailedPrecondition / 409 | The owner scope has the maximum number of models (`models.max_models`, default 200). | Delete a model, or increase the limit. |
| `model-credential-limit-exceeded` | FailedPrecondition / 409 | The owner scope has the maximum number of vendor keys (`models.max_model_credentials`, default 50). | Delete a vendor key, or increase the limit. |
| `model-duplicate-name` | AlreadyExists / 409 | A name with the same letters (letter case ignored) exists. | Use a different name. |
| `model-credential-in-use` | FailedPrecondition / 409 | A model uses the vendor key, so IAM refuses the delete. | Delete or change the models that use the key first. |
| `model-credential-not-found` | NotFound / 404 | The vendor key does not exist in the scope. | Check the scope and the name of the key. |
| `model-base-url-invalid` | InvalidArgument / 400 | The base URL breaks the URL rules. An `openai_compatible` key needs a base URL. A change of the provider or the base URL needs a new secret. | Correct the URL. To change the URL or the provider, use `ReplaceModelCredentialSecret`. |
| `model-credential-source-unsupported` | InvalidArgument / 400 | The secret source is not supported. Only a sealed value is supported. | Send the secret as a value. |
| `model-secret-too-large` | InvalidArgument / 400 | The secret is longer than 8192 bytes. | Check the secret. |
| `model-grant-invalid` | InvalidArgument / 400 | The grantee is not valid for the model. For example, a team model to a project of another team, or a grant of a project model. | Grant the model to a valid team or project. |
| `model-grant-limit-exceeded` | FailedPrecondition / 409 | The organization has the maximum number of model grants (`models.max_model_grants`, default 1000). | Delete a grant, or increase the limit. |
| `model-credential-scope-mismatch` | InvalidArgument / 400 | The vendor key is not in the scope of the model. | Use a key of the same scope as the model. |
| `model-field-invalid` | InvalidArgument / 400 | A field is not valid. The metadata `field` names the field. | Correct the field. For example, `max_output_tokens` is 1 to 128000. |

### 7.2 Gateway

| Code | HTTP | Cause | Action |
|---|---|---|---|
| `model-scope-invalid` | 403 | The key scope is root or another service. A root key cannot call a model. | Use an org, team or project key. |
| `model-not-configured` | 404 | The caller has no model with this name, or the model is disabled. The message names the model. | Make the model, enable it, or ask for a grant. Check the name in `GET /v1/models`. |
| `model-protocol-mismatch` | 400 | The provider of the model does not fit the endpoint. `/v1/messages` and `/v1/messages/count_tokens` need `anthropic`. `/v1/chat/completions` and `/v1/responses` need `openai` or `openai_compatible`. | Call the endpoint of the model's provider. |
| `model-api-unsupported` | 400 | The model does not support this endpoint. Its `api_support` setting is `chat_completions` or `responses`. The message names the route that the model supports. A disabled vendor key is reported first (403). | Call the route that the message names, or change `api_support` of the model. |
| `model-credential-disabled` | 403 | The vendor key of the model is disabled. The key test (section 11) also sends this code. | Enable the key in IAM. |
| `model-credential-unavailable` | 503 | The gateway cannot use the vendor key: the blob does not open, IAM sent no blob, or the address rules refuse the base URL. | Read the gateway log (section 8.2). Check the key ids, the AAD and the private targets. |
| `model-registry-unavailable` | 503 | The gateway cannot load the routes, and it has no routes of the caller scope that are younger than 300 s. IAM does not answer, or the load queue is full (section 1.1). Also from the agent host. The key test (section 11) sends it when the test cannot load the key from IAM. | Check IAM, the gateway service credential and the network to IAM. |
| `model-credential-test-not-found` | 404 | The key test did not find the `credential_id` in the scope. | Take the `id` from the key list of that scope. |
| `model-credential-test-caller-unsupported` | 403 or 401 | 403: the caller of the key test used an API key. 401: the caller used the `DPoP` scheme. | Use the `Bearer` sign-in token of a person. |

### 7.3 Agent host

| Code | gRPC / HTTP | Cause | Action |
|---|---|---|---|
| `model-api-unsupported` | InvalidArgument / 400 | Only an agent host before `0.10.0` sends this code. `CreateAgent` or `UpdateAgent` names a model that supports only the Responses API. The metadata names the `model` and its `api_support`. | Upgrade the agent host, and set `[responses] enabled = true` in the gateway (section 13). |
| `model-provider-unsupported` | InvalidArgument / 400 | The host does not support the provider of the model. It supports `anthropic`, `openai` and `openai_compatible`. The code stays for a later provider. | Use a model of a supported provider. |
| `model-registry-unavailable` | Unavailable / 503 | The agent host cannot read its models from IAM. | Check IAM and the `[gateway]` key of the agent host. |

---

## 8. Metrics and logs

No label holds a secret, an organization or a model name.

### 8.1 Metrics

| Metric | Type | Labels | Meaning |
|---|---|---|---|
| `gateway_model_route_lookups_total` | counter | `outcome` | One count for each model route lookup of a gateway call. |
| `gateway_model_credential_open_failures_total` | counter | `reason` | One count for each sealed blob that did not open. |
| `gateway_model_credential_tests_total` | counter | `provider`, `outcome` | One count for each key test that gave an outcome (section 11). |

The values of `outcome`:

- `hit`: the gateway found an active model with an active key.
- `not_configured`: the caller has no model with this name.
- `disabled`: the model is disabled (404 `model-not-configured`), or its vendor key is disabled
  (403 `model-credential-disabled`).
- `protocol_mismatch`: the provider does not fit the endpoint.
- `api_unsupported`: the model does not support this OpenAI route (400 `model-api-unsupported`).
- `registry_unavailable`: the gateway could not read the routes of the caller scope.

The values of `reason`:

- `unknown_key_id`: the blob names a key id that is not in `private_key_files`. Usually a
  rotation removed a key too early (section 5), or a gateway does not have the new key.
- `aad_mismatch`: the blob does not open for this credential. The blob was copied to a different
  row, organization or generation, or the gateway has the wrong private key for this key id.
- `format`: the blob is not a valid blob, or the secret is not UTF-8.
- `internal`: aws-lc could not make a context or a key, for example because of an allocation
  failure. This reason says nothing about the blob.

The values of `provider` are `anthropic`, `openai` and `openai_compatible`. The values of `outcome`
for the key test are the 11 outcomes of section 11.3. A refused request adds nothing to
`gateway_model_credential_tests_total`.

The gateway sets each series to 0 at boot, so a rate query works from the first scrape.

Examples:

```promql
# Lookups that did not find a usable model, by outcome.
sum by (outcome) (rate(gateway_model_route_lookups_total{outcome!="hit"}[5m]))

# Any blob that did not open is an incident.
sum by (reason) (increase(gateway_model_credential_open_failures_total[15m])) > 0
```

### 8.2 Log lines

The log lines name the organization, the credential id and a reason class. They never contain a
vendor key or a blob.

| Message | Fields | Meaning |
|---|---|---|
| `model credential keys loaded` | `key_ids` | Boot: the key ids of `private_key_files`. |
| `the gateway ignores this variable; vendor keys come from IAM` | `var` | Boot: a removed key variable is set. |
| `the gateway ignores this setting of gateway.toml; vendor keys come from IAM` | `setting` | Boot: a removed key setting is in `gateway.toml`. |
| `the model routes could not be loaded` | `org`, `scope` (`org`, `team/<id>` or `project/<id>`), `kind` (`unavailable`, `decode`, `timeout`, `unsupported`) | IAM did not answer, the answer was not valid, the call took too long, or IAM does not have the call. |
| `a model with no usable credential was left out` | `org`, `scope`, `model_id` | IAM sent a model with no credential that the gateway can use. The other models stay. |
| `the model has an unknown api_support value; the gateway does not route it` | `org`, `scope`, `model_id`, `model` (the name), `value` (the wire number) | IAM is newer than the gateway. Only that model gets 404. Deploy the new gateway. |
| `the model credential could not be resolved` | `org`, `credential_id`, `reason` | The blob did not open (`unknown_key_id`, `aad_mismatch`, `format`, `internal`), IAM sent no blob (`missing`), or the gateway has no key resolver (`no_resolver`). |
| `the model client was refused` | `org`, `credential_id`, `provider`, `reason` (`scheme`, `address`, `provider_off`) | The gateway made no client for a model call. For `scheme` and `address`, see section 6. |
| `model credential test finished` | See section 11.5. | The end of one key test. |

An `unsupported` kind means that IAM does not have the call, or does not offer it. IAM is older
than the gateway (section 4.5), or IAM has no public key (section 3.1).

---

## 9. Tool policies see the org model name

A tool policy and the decision log see the model **name** that the client sent (C15). The decision
context also records the `vendor_model`. The gateway changes `model` to the `vendor_model` as the
last change of the body, after the tool policy.

- For each model whose name is the vendor model id, existing policies do not change.
- A policy that names a vendor model id does not match a model with a different name. Tell the
  organization admins to check their policies when they choose such a name.

---

## 10. Read models, keys and grants

A person with `ReadModels` at a scope can read these items of the scope:

- the models and the available models,
- the metadata of the vendor keys (name, provider, base URL and last 4 characters),
- the grants.

No IAM response contains a clear key. The calls `GetScopeModelRoutes`, `GetRouteCredential` and
the deprecated `GetModelRoutes` need the action `ReadModelRoutes` on the organization. These callers
have it:

- each principal with the role `tool_policy_reader`, for example the service account of a gateway,
- a platform administrator (`platform_admin`), because that role permits every action.

A custom Cedar policy can also give the action to a caller. The answers hold a vendor key only as a
sealed blob. Only a holder of the private key of a gateway can open it.

The role `org_member` has `ReadModels`. So an organization member can read the models and the key
metadata of the organization. The member can also read them for each team and each project of the
organization. `ReadModels` gives no right to call a model. That right is `InvokeModel`.

The role `gateway_user` also has `ReadModels`. So an API key with that role can read the model
metadata, the key metadata and the grants in the scope of the role. It can never read a vendor key.

No migration is necessary. The first IAM replica with the new version writes the new role policy to
the database when it starts. The other replicas load that policy from the database. So the rights
change for all replicas, also for replicas with the old version.

A rollback of IAM does not remove `ReadModels` from `org_member`. The stored policy has a higher
revision, and an older version does not replace it.

### 10.1 The grants

`ListModelGrants` takes one of three subjects. Each subject has an HTTP form:

| Subject | HTTP path | The answer holds | Authorization |
|---|---|---|---|
| `model_id` | `GET /v1/models/{model_id}/grants` | The grants of one model. | `ReadModels` at the owner scope of the model. |
| `grantee_prn` | `GET /v1/{teams\|projects}/{id}/model-grants` | The grants that a team or a project received. | `ReadModels` at the grantee. |
| `owner_scope_prn` | `GET /v1/{organizations\|teams\|projects}/{id}/model-grants/given` | The grants of the models that the scope owns. | `ReadModels` at the owner scope. |

A project owns no grants, so its `/model-grants/given` list is empty.

Each answer has `grants` and `models`. An entry of `models` has `id`, `name`, `provider`,
`owner_scope_prn`, `state` and `credential_state`. It has no `vendor_model`, base URL, key name or
key hint. So a member of a grantee can see that a granted model is disabled.

---

## 11. Test a key

The gateway can test a stored vendor key. It opens the key one time and sends one model list request
(`GET /v1/models`) to the server of the key. It reads only the status of the answer.

The gateway reads the key from IAM at the time of the test (`GetRouteCredential`). It does not use
its route cache. The load limit of section 1.1 does not apply to this read. The largest answer is
10457 bytes. A gateway that has this route reports the capability `gateway.credential.test`.

### 11.1 Who can test

- A person with a `Bearer` sign-in token and `ManageModels` at the scope of the key.
- An active API key gets 403 `model-credential-test-caller-unsupported`.
- A revoked or expired API key in the `Bearer` header gets 401 `invalid-api-key`.
- A request with the `x-api-key` header gets 403 `model-credential-test-caller-unsupported`. The
  gateway does not check that key.
- The `DPoP` scheme gets 401 `model-credential-test-caller-unsupported`.

The gateway does not read the `paigasus-org` header for this route.

### 11.2 The request

Take `scope_prn` and the `id` of the key from the key list of IAM. The scope is an organization, a
team or a project. Put the sign-in token in the variable `TOKEN`. Do not write the token into a file
or a ticket.

```bash
curl -sS -X POST "$GATEWAY_URL/v1/model-credentials/test" \
  -H "Authorization: Bearer $TOKEN" \
  -H "Content-Type: application/json" \
  --data "{\"scope_prn\": \"$SCOPE_PRN\", \"credential_id\": \"$CREDENTIAL_ID\"}"
```

An answer of a test that ran is 200 with `cache-control: no-store`:

```json
{ "outcome": "accepted", "vendor_status": 200, "generation": 3 }
```

`vendor_status` is absent when the vendor gave no answer. `generation` is the generation of the key
that the gateway tested. A 4xx or 5xx answer of the gateway means that the test did not run.

### 11.3 The outcomes

| `outcome` | Meaning | What you do |
|---|---|---|
| `accepted` | 2xx from `https://api.anthropic.com` for `anthropic`, or from `https://api.openai.com` for `openai`. | Nothing. |
| `answered` | 2xx from another server. | Read the text below the table. Make one model call to make sure that the key works. |
| `rejected` | The server answered 401. | Enter a correct key (`ReplaceModelCredentialSecret`). |
| `restricted` | The server answered 403. It can refuse only the model list, for example for a key with few rights. | Check the rights of the key at the vendor. Make one model call. |
| `rate_limited` | The server answered 429. | Test again later. Check the limits of the account at the vendor. |
| `unverified` | Another 3xx or 4xx, for example 404 from a server with no model list. | Check the base URL. Make one model call. |
| `vendor_error` | The server answered 5xx. | Test again later. Check the status page of the vendor. |
| `unreachable` | No answer. | Read the `cause` in the log (section 11.5). |
| `address_refused` | The gateway refuses the scheme of the base URL, or the IP address in it. | Correct the base URL, or add a private target (section 6). |
| `provider_off` | The gateway has no client for the provider. The Anthropic client exists only with `[messages] enabled = true`. | Set `[messages] enabled = true`, or use another provider. |
| `key_unreadable` | The gateway cannot open the sealed key, or the key is not a valid header value. | Read the `cause` in the log. For `open_failed`, check the key ids (section 8.2). For `invalid_header_value`, enter the key again. |

`accepted` proves that the vendor took the key for a model list request at the time of the test. It
does not prove that a model call succeeds. The key can have no right to a model, or the account can
have no credit. The `vendor_model` of a model can also be wrong.

`answered` proves only that a server answered 2xx. It does not prove that the server checked the key,
because such a server can send its list with no key check. An `openai_compatible` key can never get
`accepted`.

A key with no base URL uses the operator default (`upstream.openai.base_url` or
`upstream.anthropic.base_url`). When that default is not the vendor, the outcome of a 2xx is
`answered`.

The outcome `rate_limited` is the answer of the vendor. The code `rate-limited` (429) is a limit of
the gateway (section 11.4).

### 11.4 The limits

- Each gateway process runs at most 2 tests at the same time for each organization.
- Each gateway process runs at most 8 tests at the same time in total.
- Above a limit, the answer is 429 `rate-limited` with `Retry-After: 10`.
- The load of the key from IAM has a limit of 5 s. After that, the answer is 503
  `model-registry-unavailable`.
- The request to the vendor has a limit of 10 s. After that, the outcome is `unreachable`.
- The request body has a limit of 4096 bytes.

### 11.5 The log line

The gateway writes one line `model credential test finished` for each test. A request that fails the
authentication writes no such line.

A request that fails one of these body checks also writes no such line:

- The body is larger than 4096 bytes.
- The body is not valid JSON.
- A field is missing or unknown, or has the wrong type.
- The `credential_id` is not a UUID.

A `scope_prn` text that is not a valid scope does write a line. The line has `scope_prn` `-` and the
outcome `invalid-request-schema`.

| Field | Value |
|---|---|
| `principal_prn` | The person. |
| `scope_prn` | The scope, or `-` when the `scope_prn` text is not a valid scope. |
| `credential_id` | The key. |
| `generation` | The generation of the key, or 0 when the gateway found no key. |
| `outcome` | An outcome of section 11.3, `cancelled`, `panicked`, or the error code of a refused request. |
| `cause` | A fixed word from the table below, or `-`. |
| `correlation_id` | The correlation id of the request, or `-`. |

The line holds no key, no key name, no URL and no text of the vendor.

`cancelled` means that the caller stopped the request before the test ended. `panicked` means that
the test stopped with a panic. These two values are only in the log. They are not an answer and not a
metric value.

A refused request has its error code in `outcome`, for example `insufficient-permissions`,
`model-credential-test-not-found`, `model-credential-disabled`, `rate-limited`,
`model-registry-unavailable`, `iam-unavailable` or `invalid-request-schema`.

The values of `cause`:

| `cause` | With | Meaning |
|---|---|---|
| `list_refused` | `insufficient-permissions` | IAM refused the list of the vendor keys of the scope. |
| `iam_no_model_registry` | `model-registry-unavailable` | IAM has no model registry. Set the public key of IAM (section 3.1). |
| `dns` | `unreachable` | The name of the server does not resolve. |
| `connect` | `unreachable` | The connection failed. |
| `tls` | `unreachable` | The TLS handshake failed, for example for an unknown CA. |
| `timeout` | `unreachable` | No answer in time. |
| `address_refused` | `unreachable` | The name resolves to an address that the gateway refuses (section 6). |
| `transport` | `unreachable` | Another network error. |
| `open_failed` | `key_unreadable` | The sealed key did not open. A second line gives the reason (section 8.2). |
| `invalid_header_value` | `key_unreadable` | The key has a character that an HTTP header cannot hold. |
| `load_unavailable` | `model-registry-unavailable` | IAM did not answer. |
| `load_decode` | `model-registry-unavailable` | The gateway could not read the answer of IAM. |
| `load_timeout` | `model-registry-unavailable` | The load took more than 5 s. |
| `load_unsupported` | `model-registry-unavailable` | IAM does not have `GetRouteCredential`. Upgrade IAM (section 4.5). |
| `key_absent` | `model-registry-unavailable` | The key was not in the loaded data. A person changed it at the same time. |
| `lower_generation` | `model-registry-unavailable` | The loaded key is older than the listed key. Test again. |
| `no_sealed_key` | `model-registry-unavailable` | IAM sent no sealed key for an active key. |

The answer to the caller does not show the `cause`. Otherwise a caller could find internal names.

---

## 12. Use the gateway console

The gateway console shows the vendor keys, the models and the grants. You do not need the API for
these tasks.

**Versions.** Deploy in this order: IAM, the gateway, the gateway console.

| Image | Needed version | With an older version |
|---|---|---|
| `paigasus-gateway-console` | `0.6.0` or later | There is no Models tab. |
| `paigasus-iam` | `0.9.0` or later | A normal member cannot read the models. The console cannot read the grants that a level gave. |
| `paigasus-gateway` | `0.7.0` or later | There is no "Test" button. |

The supported API of a model (`api_support`) needs these versions, in this deploy order: IAM `0.10.0`,
the gateway `0.8.0`, the gateway console `0.7.0`. Agents need the agent host `0.9.0` to use an
OpenAI-family model. For a model with `api_support` `responses`, they need the agent host `0.10.0`.

### 12.1 The pages

Each organization, team and project has a tab with the name "Models".

| Level | Path |
|---|---|
| Organization | `/gateway/orgs/<org>/models` |
| Team | `/gateway/orgs/<org>/teams/<team>/models` |
| Project | `/gateway/orgs/<org>/projects/<project>/models` |

The tab has these sections:

- **Vendor keys.** The keys of this level. A person who cannot manage models does not see it.
- **Models.** The models that this level owns.
- **Granted to this team** or **Granted to this project.** The models that another level gave to
  this one. An organization has no such section.
- **Models that this team can use** (or "organization", or "project"). The active models that a
  call at this level can use.

The page shows no sections when IAM has no public key (section 3.1). It then tells the reader to
ask an operator. When IAM does not answer, the page says "IAM is not available".

### 12.2 The rights of each role

A role at a level also applies to the levels below it.

| Role | See models | Manage keys and models | Give and remove grants |
|---|---|---|---|
| `platform_admin` | Yes, everywhere | Yes, everywhere | Yes, everywhere |
| `org_admin` | Yes | Yes | Yes |
| `team_admin` | Yes, in its team | Yes, in its team | Yes, for the models of the team |
| `project_admin` | Yes, in its project | Yes, in its project | No |
| `org_member`, `team_member`, `project_member` | Yes | No | No |

A team admin cannot grant a model of the organization. Only an organization admin or a platform
admin can do that. A project model cannot have a grant.

A normal member sees the models, their vendor model names, their prices and their limits. The
console does not show the member the vendor keys, and does not read them. This is a rule of the
console only. IAM lets each person with `ReadModels` read the name, the provider, the base URL and
the last 4 characters of a key with the API (section 10). No person can read the clear key.
If IAM does not answer the question about the rights, the page does not show the keys.

On an archived level, or below one, the page shows the lists with no controls. A person with the
restore right of that level still sees the list of keys.

### 12.3 Add a key, a model and a grant

1. Open the Models tab of the level.
2. Click "Add a key". Give a name, the provider and the key. Give a base URL only for another
   server. An `openai_compatible` key needs one.
3. Click "Save". The console saves the key, and then it tests the key.
4. Click "Add a model". Give a name, a key of the same level and the vendor model name. Give the
   token limits. The prices are optional.
5. Click "Grants" on the model row. Select a team or a project, and click "Grant".

Obey these rules:

- A call uses the model name. Agents on a model that supports only the Responses API need the
  Responses route of the gateway (section 13).
- **A grant to a team does not include the projects of that team.** Give each project its own
  grant.
- A team or a project gets no organization model without a grant.
- A model of a team or a project takes the place of a granted model with the same name. This
  applies also when the own model is disabled.
- The list of teams and projects in "Grants" can be incomplete. The panel then says so, and you can
  enter a PRN.
- "Replace key" sets a new key. You can also change the provider and the base URL. You must enter
  the key again. A disabled key stays disabled.
- IAM does not delete a key that a model uses. The row of the key shows how many models use it.
  After a refused delete, the console also shows the names of those models.
- A delete of a model also removes its grants.

A gateway refreshes its routes every 30 s. With `[iam_events.nats]`, a change applies at the next
request. When IAM fails, the gateway can use old routes for 300 s (section 1.1).

**Two administrators who change the same model at the same time overwrite each other.** The last
write wins, and IAM does not warn. "Edit", "Disable" and "Enable" send all fields of the model.
Before you edit a model, reload the page.

### 12.4 The key test

The console tests a key after "Add a key" and after "Replace key". The "Test" button tests it
again. A disabled key cannot be tested. The test needs a gateway that reports
`gateway.credential.test`. Without it, the console shows no "Test" button.

The console does not store a result. After you load the page again, the result is not there.

| Text on the page | Outcome (section 11.3) |
|---|---|
| The vendor accepted the key. | `accepted` |
| The server answered. It may not check the key for this test. | `answered` |
| The vendor rejected the key. Check that you copied all of it. | `rejected` |
| The vendor knows the key but refused this test. The key may have too few rights. | `restricted` |
| The vendor has too many requests for this key now. Try again later. | `rate_limited` |
| The key is saved, but this server did not give a usable answer to the test. The key is not checked. | `unverified` |
| The vendor has a problem now. Try again later. | `vendor_error` |
| No answer from the server, or the gateway does not permit its address. Check the base URL. | `unreachable` |
| The gateway does not permit this address. Use https and a public address, or ask an operator to permit it. | `address_refused` |
| This provider is not enabled in the gateway. Ask an operator. | `provider_off` |
| The gateway cannot open this key. Replace the key. If that does not help, ask an operator. | `key_unreadable` |

- "The vendor accepted the key" proves that the vendor took the key for a model list request at
  that time. It does not prove that a model call succeeds.
- "The server answered" proves only that a server answered. It does not prove that the server
  checked the key.
- "The test did not run" says nothing about the key.

A failed test does not remove the key. The key stays saved. Correct it with "Replace key".

### 12.5 The tasks of the operator

The console cannot do these tasks:

- Make the gateway key pair, and give the keys to IAM and to the gateways (sections 2 and 3).
- Rotate the gateway key (section 5).
- Permit a private address or plain `http` for a base URL (section 6).
- Set the operator base URLs and the extra CA bundle of `[upstream.*]`.
- Set `[messages] enabled = true`. The gateway needs it for Anthropic keys and for agents on
  `anthropic` models.
- Set `[responses] enabled = true`. The gateway needs it for agents on models with `api_support`
  `responses`.
- Change the limits of section 7.1, for example `models.max_models`.

An administrator gives the roles of section 12.2 in IAM, not on the Models tab. A person also needs
`gateway_user` to call a model.

---

## 13. Agents on OpenAI-family models

The agent host calls an `anthropic` model on `/v1/messages`. It calls an `openai` or
`openai_compatible` model on one of two routes:

| `api_support` of the model | Route |
|---|---|
| `responses` | `/v1/responses` |
| `chat_completions`, `both` or no stored value | `/v1/chat/completions` |

A model with no stored value reads as `both`. So an administrator must set `RESPONSES` on a model
that needs the Responses API for tool calls, for example `gpt-6-luna`.

Only agents on `anthropic` models need `[messages] enabled = true`. Only agents on `responses`
models need `[responses] enabled = true`. The `prompt_cache` setting of an agent has no effect on
an OpenAI-family model. OpenAI caches a long prefix automatically.

### 13.1 The `api_support` setting

- Set `CHAT_COMPLETIONS` for a vendor with no Responses API. API clients then get a clear 400.
- Set `RESPONSES` for a model that needs Responses for tool calls (for example GPT-6).
- Before you set `RESPONSES` on a model that agents use, set `[responses] enabled = true` in the
  gateway. The default is `false`, and the gateway then answers 404 on `/v1/responses`.
- `RESPONSES` applies to all callers. API clients of this model on `/v1/chat/completions` then get
  400 `model-api-unsupported`. If a model has such clients, use a second model name (section 13.5).
- `RESPONSES` does not stop the agents on a model. To stop them, see section 13.2.
- An `openai_compatible` vendor can refuse the `store` or `include` field. Agents cannot use such a
  model on `/v1/responses`. Set `CHAT_COMPLETIONS` or `BOTH` for it. No setting changes these fields.
- A compatible vendor must return usage on a stream. Without usage, compaction cannot trigger.
- `PutModel` keeps the stored `api_support` when the field is absent.

**The route is off.** The gateway answers 404. The run ends as a host fault of that model. After
`worker.host_fault_pause_after` such faults in a row (default 3), only the runs of that model pause
(`agent_host_worker_models_paused`).

**A change of `api_support`.** The agent host reads the models every 30 s. In this time, a run can
still use the old route. The gateway can then answer 400 `model-api-unsupported`, and the run fails
as `deterministic`.

### 13.2 Stop the agents on one model

There is no kill switch for agents. Do one of these:

- Move the agents to another model (`UpdateAgent`).
- Disable the model. API clients of the model then get 404 `model-not-configured`. The events of
  the agents wait.

> **Warning.** An agent host before `0.10.0` did not serve a model with `api_support` `RESPONSES`.
> The agent host `0.10.0` serves it. If you used `RESPONSES` to stop agents, they start after
> the upgrade. Before the upgrade, stop them with one of the two methods above.

The agent host reads the models every 30 s. In this time, a run can still call a disabled model.
The gateway then answers 404, and the run ends as a host fault of that model. The inbox alerts do
not count the waiting events. See `AgentHostInboxOldestPendingAge` in
`docs/ops/RUNBOOK-agent-host.md`.

A disabled model is not the same as a pause after host faults. A gateway 403 or 404, a quota
refusal (429 `insufficient_quota` or `billing_error`), or a model that is silent for the read timeout
(section 13.5) pauses only the runs of that model (`agent_host_worker_models_paused`).

### 13.3 Change the model of an agent to another provider

The thread continues. A tool-call id of one vendor (for example `toolu_…`) goes unchanged to the
other vendor. A vendor that needs a fixed id format (for example Mistral models on vLLM) can refuse
it.

The reasoning items of a `responses` model (section 13.6) go back only to the same provider name
and model name. A call to another model, to Chat Completions or to Anthropic does not send them.

### 13.4 `strict` tool schemas

The agent host sends `strict: true` for every tool on `/v1/chat/completions` and on
`/v1/responses`. OpenAI applies it. The table applies to both routes. The notes below come from the
documentation of each vendor, read on 2026-12-24. **They are not measured.** Test one tool call on
your server before you give the model to an agent.

| Server | What its documentation says | Measured |
|---|---|---|
| vLLM | It supports `strict` on Chat Completions. With `tool_choice` `auto`, a tool with `strict: true` gets its argument schema enforced when the selected tool parser supports structural tags. The server needs `--enable-auto-tool-choice` and `--tool-call-parser`. `VLLM_ENFORCE_STRICT_TOOL_CALLING=false` turns off this enforcement. The `hf` parser **rejects** a request with strict tools, so an agent cannot use a server with that parser. Source: <https://docs.vllm.ai/en/latest/features/tool_calling/> | not measured |
| Ollama | The OpenAI compatibility page lists `tools` as supported. It says nothing about `strict`. Source: <https://docs.ollama.com/api/openai-compatibility> | not measured |
| llama.cpp | `llama-server` supports OpenAI-style function calling with `--jinja`. Its function calling page and server README say nothing about `strict` on a tool. Sources: <https://github.com/ggml-org/llama.cpp/blob/master/docs/function-calling.md> and <https://github.com/ggml-org/llama.cpp/blob/master/tools/server/README.md> | not measured |

### 13.5 Set up a GPT-6 model for agents

1. Set `[responses] enabled = true` in the gateway, and restart it.
2. If API clients call this model on `/v1/chat/completions`, make a second model name with the same
   vendor model. Give the new name the same grants. Use the new name in steps 3 and 5.
3. Set `api_support` to `RESPONSES` on the name for the agents.
4. Wait 30 seconds.
5. Make the agent, or change the model of an agent that exists (`UpdateAgent`).

**The read timeout.** `gateway.read_timeout_ms` of the agent host limits the time between two pieces
of data of an answer. The default is 60000, and the maximum is 600000. A reasoning model can send no
data while it thinks.

If the limit ends before the first output item, the host tries the call up to 3 times in the run. So
one model call can send up to 3 requests to the vendor, and the vendor can bill each one. If the
limit ends after the first output item, the host does not try again. The run ends as a host fault
only if the last try also fails, or if the host does not try again.

From agent host `0.10.1`, this fault counts only for the model. After
`worker.host_fault_pause_after` such faults in a row (default 3), the runs of that model pause. The
agents on the other models continue. A completed, stopped or deferred run of the model between the
faults starts the count again. In agent host `0.10.0` and earlier, this fault is host-wide, so the
agents on **all** models stop.

If the gateway hangs, the host sees the same fault. Then the models pause one at a time.

One silent case still pauses **all** agents. If `stream_idle_timeout_secs` of the gateway (default
300) is less than the host value, the gateway ends the call first. Its error is a host-wide fault.
Keep the gateway value larger than the host value.

The first pause is
`worker.host_fault_pause_secs` (default 30 s). Each further fault doubles the pause, to a maximum of
600 s. The metric `agent_host_worker_models_paused` is the number of paused models. The alert is
`AgentHostModelRunsPaused` (`docs/ops/RUNBOOK-agent-host.md`).

The event of the run goes back to the inbox, and the host gives back the attempt. So the host tries
the event again after a delay, with no limit on the number of tries. There is one exception. If a
later model call is silent when little time is left, `run.timeout_secs` can end the run first. That
end uses an attempt, so the event can move to `dead`. See "Known limit" in the README of the agent
host.

To find this fault, read the `error` log line
`a host fault ended the run; the attempt is given back`. Its `error` field starts with
`the model gave no output before the read timeout ended: `. The end of the text shows where the call
stopped:

- `error sending request for url (…)`: the gateway sent no response headers.
- `error decoding response body for url (…)`: the headers came, and then the stream was silent.

The `run` record has the same text in `error`, with the `error_class` `host_fault`. Agent host
`0.10.0` and earlier write `the gateway link failed: ` at the start, also for other faults of the
link.

Raise `gateway.read_timeout_ms` before you use a model that thinks for a long time, or use another
model. Obey these rules:

- `run.timeout_secs` must stay larger than all attempts together. The rule is
  `3 x (gateway.connect_timeout_ms + gateway.read_timeout_ms) + 2 x 5000 ms < run.timeout_secs x 1000`.
  If a value breaks it, the host does not start, and the error names the three keys.
- With the default `connect_timeout_ms` (5000) and `run.timeout_secs` (300), the largest
  `read_timeout_ms` is 91666. For a larger value, raise `run.timeout_secs` too (maximum 3600).
- The gateway has its own limit for the time between two chunks of a stream,
  `stream_idle_timeout_secs` (default 300). For a host value above this limit, raise it too.

**The output limits.** The output token limits include the reasoning tokens. There are two limits:

- `max_output_tokens` of the model limits each call of a run and of a flush turn.
- `context.summary_max_tokens` of the agent (default 4096) limits the summary call of the compaction.

If reasoning uses the full summary limit, the summary is empty, and the compaction fails. The log
line `a compaction failed; the thread stays as it was` then has the error `the summary is empty`.
After 3 failures in a row (`MAX_COMPACTION_FAILURES`), the host closes the thread. The thread stays
open if, for example, the flush turn before the close fails its permission check. If reasoning uses
most of the limit, the summary can be cut, and the host uses the cut summary.

For a `responses` model, set a sufficient `max_output_tokens` on the model. Set a larger
`context.summary_max_tokens` on the agent (`UpdateAgent`). These rules apply to the value:

- The minimum is 256.
- With `compaction` `summarize`, it must not be larger than `max_output_tokens` of the model.
- With `compaction` other than `off`, the compaction threshold must be larger than
  `overhead_budget_tokens` plus `summary_max_tokens`.

Nobody measured the default of 4096 with a GPT-6 model.

### 13.6 Reasoning items on the Responses route

The agent host sends `store: false` in each Responses request. So the vendor does not save the
response for a later API call. This is not zero retention: the vendor can keep data as its own data
policy says.
The host keeps the encrypted reasoning items in its session history, and sends them back to the
same model.

**Removed items.** OpenAI removes reasoning items that do not fit, for example items of another
model family. The agent host then writes this line at `info` level:
`the provider removed input items`. It has the fields `removed_items` (the count) and `model`.

**A limit with memory text.** A run sends the memory text with the events, but the stored history
does not keep the memory text. So the next run sends a changed history. A run that resumes after an
approval does the same. From GPT-6.2, OpenAI then removes the reasoning from before that point.
Inside one run, the history does not change.

**A refused item.** The provider can send a request one more time with no reasoning items. It does
this after a 400 `invalid_encrypted_content`. It writes this line at `warn` level:
`possibly refused reasoning item, sending the request again without reasoning`. If the second request
fails, that error counts.

**A new vendor behind a name.** If you change the vendor model behind a model name, use a new model
name. The agent host cannot see this change, so it sends the old reasoning items to the new model.
A vendor that refuses them with another 400 stops that thread until its time to live ends
(`claim.thread_ttl_secs`).

### 13.7 Upgrade and rollback

Deploy in this order:

1. The gateway, with `[responses] enabled = true`.
2. The agent host.
3. The consoles.

Read the warning in section 13.2 before you upgrade the agent host. An agent host before `0.10.0`
can read a history with reasoning items. It does not serve `responses` models, so the events of
those agents wait after a rollback.

