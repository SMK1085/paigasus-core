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

**The team and the names of the scope.** The answer also holds the team of the scope and the names
of the team and the project. The fields are `team_id`, `team_name` and `project_name`. An
organization scope has none of them. A team scope has no `project_name`. An older gateway ignores
these fields.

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
ceilings, is 41174092 bytes. At the defaults it is about 2 MB. The gateway decodes at most 64 MiB,
so each answer within the limits fits. The number of teams and projects of an organization does not
change the size.

---

## 2. Make the key pair

The gateway key is an X25519 key pair. The private key is for the gateways. The public key is for
IAM. It is also for the agent host, when the agent host stores credentials of external agents
([`RUNBOOK-agent-host.md`](RUNBOOK-agent-host.md#the-credentials-of-external-agents)). Use OpenSSL 3 or
later.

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

### 4.7 Roll back IAM over m0028

IAM adds the migration `m0028_model_ask_stream_usage`. It adds the column `model.ask_stream_usage`.
This is the model setting "ask for usage in chat streams". An older IAM does not start on a database
that holds this migration. The error is `Migration file of version 'm0028_model_ask_stream_usage' is
missing`.

**At the upgrade**, deploy IAM first, then the gateway. A gateway release after 0.14.0 uses the
setting (section 12.3). An older gateway ignores it.

**You lose the stored values.** After the next upgrade, an administrator must set them again.

The gateway needs no rollback for this migration. Do these steps:

1. Stop all IAM pods.
2. Record the models that have the setting. Run this query on the IAM database, and keep the result:

   ```sql
   SELECT id FROM model WHERE ask_stream_usage;
   ```

3. Run this SQL on the IAM database:

   ```sql
   BEGIN;
   ALTER TABLE model DROP COLUMN IF EXISTS ask_stream_usage;
   DELETE FROM seaql_migrations WHERE version = 'm0028_model_ask_stream_usage';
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
the old IAM tag and the replica count.

**An older IAM can need more rollbacks.** Each step runs while IAM is stopped.

- If the old IAM does not have `m0027_role_grant_agent_scope`, do this section first. Then do the
  rollback in `RUNBOOK-agent-permissions.md`.
- If the old IAM does not have `m0026_model_api_support`, do this section first. Then do section
  4.6.
- If the old IAM does not have `m0025_model_grant_grantee_idx`, do section 4.5 too. Roll back the
  gateway first.

---

### 4.8 Upgrade to the usage export role

- Before you upgrade IAM, look for a policy of your own with the id `usage_export_resealer`. IAM does
  not start when it finds one. See `operator_collision` in `RUNBOOK-observability.md`.

### 4.9 Roll back IAM over m0029

IAM adds the migration `m0029_usage_export_target`. It adds the table `usage_export_target`, which
holds the usage export targets of the organizations. An older IAM does not start on a database that
holds this migration. The error is `Migration file of version 'm0029_usage_export_target' is missing`.

**All targets are lost.** After the next upgrade, each administrator types the endpoint, the public
key and the secret again. The secret is not in the query result below, and nobody can recover it.

**Open events, only for an IAM that is older than the usage export role (section 4.8).** That IAM
does not know the event `iam.policy.usage_export.changed`. Its relay counts each try as a failure and
then parks the row. Before step 1, wait until this query gives 0:

```sql
SELECT count(*) FROM event_outbox
WHERE event_type = 'iam.policy.usage_export.changed' AND published_at IS NULL;
```

If it does not become 0, continue. A parked row blocks no other event. The gateway loses only an early
refresh. Discard the parked rows with the dead-letter procedure.

The gateway needs no rollback for this migration. Do these steps:

1. Stop all IAM pods.
2. Record the affected organizations. Run this query on the IAM database, and keep the result:

   ```sql
   SELECT org_id, kind, endpoint, public_ref, state FROM usage_export_target ORDER BY org_id;
   ```

3. Run this SQL on the IAM database:

   ```sql
   BEGIN;
   DROP TABLE IF EXISTS usage_export_target;
   DELETE FROM seaql_migrations WHERE version = 'm0029_usage_export_target';
   COMMIT;
   ```

4. Start the old IAM.

Do not delete only the `seaql_migrations` row and keep the table. The next upgrade then fails, because
the migration adds a table that exists.

With the Helm chart, do not use `helm rollback`. Do steps 2 to 5 of "The Helm chart" in section 4.5,
and use the query and the SQL of this section at step 4. If you already ran `helm rollback`, do the
paragraph for this case in section 4.6, with the query and the SQL of this section.

**An older IAM can need more rollbacks.** Do this section first. Then do section 4.7 for
`m0028_model_ask_stream_usage`, and the sections that section 4.7 names.

---

## 5. Rotate the gateway key

A rotation replaces the gateway key pair. Two databases hold blobs that are sealed to the old key:
the database of IAM (the vendor keys and the secrets of the usage export targets) and the database of
the agent host (the credentials of the external agents). The command `model-credentials reseal` opens
each blob and seals the same value to the new key. The values do not change. Model calls and agent
calls continue to work during the run.

> **WARNING: a lost private key does not come back.** Each vendor key, each usage export secret and
> each agent credential that is still sealed to it is then lost. Do the 8 steps in their order. Do
> not skip a step. Never write over a key file, and never use the name of an existing Secret entry
> again.

> **WARNING: a rotation is not a repair for a stolen private key.** A person with the old private
> key and an old copy of a database can still read the values in it. This applies to the IAM
> database and to the agent host database. In that case, the admins must also replace each vendor
> key at the vendor and each credential at its external agent. They must also revoke each usage
> export secret in Langfuse, and set the target again with a new one.

> **WARNING: an older gateway does not cover each blob.** Gateway 0.10.0, 0.11.0 and 0.12.0 have the
> command, but they cover only the vendor keys. Their exit code 0 is no proof for the agent
> credentials. A gateway up to 0.17.0 does not cover the usage export secrets. Its exit code 0 is no
> proof for them. "Before you start" shows how to find out which one you have.

**To stop.** You can stop before step 8 at any time. If you made an account of step 3, do step 7
before you stop. No account of step 3 must stay. Always delete the token of the administrator with
`rm -f admin-header`. Each gateway must keep all its private keys until step 8.

**To continue later.** Keep the new key id of step 1, and continue with the same new key. First go
into the working directory. If it has no file `admin-header`, make that file again. Then start the
port forward, and set the shell variables again.

- If you did not complete step 2, continue at the first item that you did not complete.
- If step 2 is complete, do the IAM key check of step 2 again. If an agent host exists, also do the
  [agent host pod check](RUNBOOK-agent-host.md#a-change-of-the-gateway-key) again. Then start at
  step 3 with new accounts.
- If you lost `public-key` or the private key file before you used it, start again at step 1.

You can also start again at step 1. That makes a different new key with a different name. Each
earlier key is then an old key, also the new key of the first try. Keep all of them until step 8.

**Backups.** A backup of the IAM database or of the agent host database from before the change needs
the old private key. Step 8 makes a copy of that key. **Keep the copy while one such backup of one
of the two databases exists.** Start to count the retention time on the day when step 6 gives exit
code 0.

Also look for backups and volume snapshots that a person made. A retention rule possibly does not
delete them, so they can exist for much longer. If you restore such a backup of IAM or of the agent
host, add the old key again: do ["Add a missing private key to a
gateway"](#add-a-missing-private-key-to-a-gateway). It also says how to do steps 3 to 8 again.

Tell the admins this:

- A reseal increases the generation of a vendor key and changes its update time. The field
  `updated_by` then has the first service account of step 3. The vendor key does not change.
- A reseal of a usage export target increases its generation and changes its update time, as for a
  vendor key. It adds an audit entry `ResealUsageExportTarget`. The secret does not change.
- A reseal adds a row `reseal_credential` to the change record of an external agent. The row has the
  second service account of step 3. The version of the agent and the credential do not change. The
  open runs of the agent continue.

### Before you start

- Deploy the necessary releases in this order: IAM, the agent host, the gateways. If no agent host
  exists, the row of the agent host does not apply.
- Before you upgrade IAM, look for a policy of your own with the id `usage_export_resealer`. IAM does
  not start when it finds one (`operator_collision`, section 4.8).

  | Service | Release | Why |
  |---|---|---|
  | IAM | later than 0.17.0 | It has the usage export targets and the role `usage_export_resealer`. |
  | Agent host | later than 0.11.1 | It has the two reseal calls. |
  | Gateway | later than 0.17.0 | Its command reseals the vendor keys, the usage export secrets and the agent credentials. |

  This call shows if the gateway has the correct command. It changes nothing:

  ```bash
  kubectl -n <namespace> exec deployment/<gateway deployment> -c <gateway container> -- \
    /usr/local/bin/paigasus-service model-credentials reseal --help
  ```

  The output must start with `usage: paigasus-gateway model-credentials reseal`, and it must contain
  `--agent-host-credential-file`. **If it does not contain this argument, the gateway is too old: do
  not start.** Gateway 0.12.0 shows the usage text without this argument. Gateway 0.10.0 and 0.11.0
  show `error: unknown argument` and an old usage text. An older gateway shows
  `unknown argument "model-credentials"`.

  **This call does not show whether the command reseals the usage export secrets.** The usage text
  did not change. So check the release of the gateway image. In steps 4, 6 and 8, **a missing block
  `usage export targets` means stop, also with exit code 0.**
- **IAM must have a public key setting** (section 3.1), also when no organization has a vendor key.
  Without it, the part of the command for the vendor keys stops with exit code 2. The command can
  then never give exit code 0, and you cannot do step 8. If IAM has no setting, set it in step 2 to
  the new public key.
- **Find out if an agent host exists.** Look for each agent host that your gateways or your consoles
  use, also when its registry of external agents is empty.
  - An agent host exists: run the command in a gateway that has `[agents.host]` with the address of
    this agent host. `[agents] enabled = false` is permitted for the command. If no gateway has
    `[agents.host]`, add it to one gateway (section 1 of `RUNBOOK-external-agents.md`).
  - An agent host with no public key setting is also an agent host. Do all steps for it: the command
    must prove that it stores no credential.
  - Two gateways have different agent hosts: do steps 4 and 6 one time for each agent host, in a
    gateway that has it.
  - No agent host exists: give the option `--no-agent-host` in steps 4 and 6. **Never use this
    option to go around an error.** Nobody then checks the agent credentials, and step 8 can destroy
    them.
- You need a platform administrator sign-in, `kubectl`, `jq`, OpenSSL 3 or later (section 2), and
  `curl` 7.76 or later.
- Get the id of the **old** key from the boot log line `model credential keys loaded` of **each**
  gateway pod (step 1, item 8). All pods of one Deployment must show the same ids. The id is the 16
  hex characters in `KeyId(...)`. After an earlier rotation that did not end, there can be more than
  one old key.
- IAM must have the API key management (`api_keys.management_enabled`) and the role grant routes
  (`authz.admin_enabled`). Both are on by default.

The chart `charts/paigasus` does not deploy the gateway. In the commands of this section,
`<gateway deployment>` is the Deployment that you made for the gateway. The examples also use the
Secret names of section 3. Use your names. `<gateway container>` is the container of the gateway in
the pod. A pod can have more containers, for example the proxy of a service mesh.

**With a GitOps tool** (for example Argo CD), make each change in Git. The tool can remove a change
that you make with `kubectl`. Argo CD makes no Helm release, so `helm get values` and `helm upgrade`
do not work. Find and change the chart values in the place where your tool keeps them.

- **Order.** Put the change of a Secret and the change of a Deployment in two different commits.
  When the two changes come together, a pod can start before the Secret has the new content. A
  gateway does not start without a file of its list. An IAM pod starts with the old public key. So
  first change the Secret, look at the Secret in the cluster, and then change the Deployment. Step 8
  has the opposite order: first the Deployment, then the Secret.
- **Sealed Secrets.** The controller owns the Secret, so `kubectl patch` and `kubectl apply` do not
  stay. Use these changes in place of the `kubectl` commands. `<file>` is the absolute path of the
  SealedSecret in Git. In Git, stage only this file:

  | Step | Change |
  |---|---|
  | Step 1, item 5: add the new private key | The commands below, with the entry `model-key-<new key id>`. |
  | Step 2, item 2: replace the public key | The commands below, with `SECRET="paigasus-model-recipient"` and `ENTRY="public-key"`. |
  | Step 8, item 5: remove the old private key | Delete the line `<old entry>` below `spec.encryptedData`. The Git diff must remove only this line, and the line `model-key-<new key id>` must stay. |

  ```bash
  SECRET="paigasus-gateway-model-key"
  ENTRY="model-key-<new key id>"
  SOURCE="./$ENTRY"
  [ "$(wc -c < "$SOURCE")" -eq 32 ] &&
    kubectl create secret generic "$SECRET" -n <namespace> \
      --from-file="$ENTRY=$SOURCE" --dry-run=client -o yaml |
    kubeseal --format yaml --merge-into <file>
  ```

  Run `kubeseal` with the same controller or certificate options that you usually use. Use the same
  scope, name and namespace as the file. With a different one, `kubeseal` gives no error, but the
  controller cannot open the entry. If the Secret in the cluster does not change, read the status of
  the SealedSecret. The clear value goes through the pipe only. `--merge-into` keeps the other
  entries. **It writes over an entry with the same name and gives no warning.** So for step 1, first
  make sure that the file does not have the name. It also removes the comments of the file. Look at
  the Git diff before you commit: it must change only the entry that you want. Put the comments
  back.

**More than one gateway Deployment.** First make a list of all gateway Deployments and of the Secret
that each one mounts. Two Deployments can use one Secret.

- Make the key pair one time only (step 1, items 1 to 3). All gateways get the same new key.
- Change each Secret one time (step 1, items 4 and 5).
- Change, restart and check each Deployment (step 1, items 6 to 8).
- Step 8 has its own order for this case.

**The working directory.** Make an empty directory that only you can read, and go into it. **Make it
outside each Git repository**, so that no commit can contain a key or a token. Run all commands of
this section there, in one terminal. In a new terminal, go into the same directory and set the
variables again. The directory holds secrets during the rotation.

```bash
mkdir -m 700 "$HOME/reseal-work" && cd "$HOME/reseal-work"
```

**The administrator token.** The commands read the bearer token of a platform administrator from the
file `admin-header`. A platform administrator has the role `platform_admin` at Root. The consoles
keep the token on the server, so a browser does not show it. The IAM console also cannot do the
calls of steps 3 and 7. Get the token before you start step 1:

- Sign in at your identity provider as the platform administrator, with a client that shows you the
  **access token**. IAM must accept the token in the same way as a token of the console: a JWT with
  the issuer, the audience and the claims of `docs/ops/RUNBOOK-chart.md`. Do not use an ID token.
- If you have no such client, the administrator of the identity provider can permit a local redirect
  address for a client that uses PKCE, for example `http://127.0.0.1:<port>/callback`. You then do
  one sign-in from your machine. **This changes who can get a token. Remove the address directly
  after the sign-in, and make sure that it is gone.**
- Do not read a token from the session store of a console.

Never type a token in a command. A command stays in the shell history, and other
users of the machine can see its arguments. Paste the token at the prompt. The terminal does not
show it. Without `stty -icanon`, a terminal on macOS does not accept more than 1024 characters.

```bash
stty -icanon && printf 'Token: ' && IFS= read -rs ADMIN_TOKEN && stty icanon && echo &&
  [ -n "$ADMIN_TOKEN" ] && rm -f admin-header &&
  (umask 077 && printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN" > admin-header) &&
  unset ADMIN_TOKEN
```

A sign-in token expires. When a call answers 401, make the file again with these commands. If you
stop the commands with Ctrl-C, run `stty sane`.

### Step 1. Add the new private key to each gateway

1. Make the new key pair. If a check fails, the commands after it do not run:

   ```bash
   umask 077 &&
     openssl genpkey -algorithm X25519 -out k.pem &&
     openssl pkey -in k.pem -outform DER | tail -c 32 > private-key.new &&
     openssl pkey -in k.pem -pubout -outform DER | tail -c 32 > public-key &&
     [ "$(wc -c < private-key.new)" -eq 32 ] &&
     [ "$(wc -c < public-key)" -eq 32 ] &&
     NEW_KEY_ID="$(openssl dgst -sha256 -r public-key | cut -c1-16)" &&
     mv private-key.new "model-key-$NEW_KEY_ID" &&
     rm k.pem &&
     echo "new key id: $NEW_KEY_ID"
   ```

2. The last line must be `new key id:` and 16 hex characters. If it does not show, the key pair is
   not complete. Correct the problem, and do item 1 again.
3. Write down the **new key id**. This section calls it `<new key id>`. The private key is in the
   file `model-key-<new key id>`. Its name contains the key id, so no two keys have the same name.
4. Show the entries of the gateway Secret. The command shows names and sizes only:

   ```bash
   GATEWAY_SECRET="paigasus-gateway-model-key"
   kubectl -n <namespace> describe secret "$GATEWAY_SECRET"
   ```

   **Stop if the list already has the name `model-key-<new key id>`.** This Secret already has the
   key, for example because a different Deployment uses the same Secret. Do not do item 5. Go to
   item 6.

5. Add the new entry. Do not make the Secret again, because that removes the old key.

   ```bash
   KEY_ENTRY="model-key-<new key id>"
   GATEWAY_SECRET="paigasus-gateway-model-key"
   [ "$(wc -c < "$KEY_ENTRY")" -eq 32 ] &&
     kubectl -n <namespace> get secret "$GATEWAY_SECRET" -o json |
       jq -e --arg entry "$KEY_ENTRY" '.data | has($entry) | not' &&
     (umask 077 && printf '{"data":{"%s":"%s"}}' \
       "$KEY_ENTRY" "$(base64 < "$KEY_ENTRY" | tr -d '\n')" > patch.json) &&
     kubectl -n <namespace> patch secret "$GATEWAY_SECRET" --type=merge --patch-file=patch.json &&
     echo "the entry is in the Secret"
   rm -f patch.json
   ```

   The last line must be `the entry is in the Secret`. If it does not show, do not continue. The
   commands write nothing when the key file is missing or does not have 32 bytes. They also write
   nothing when the name exists. In that case, they show `false`.

   Do item 4 again. The list must show each entry from before and the new entry with `32 bytes`.

   With a GitOps tool, wait until item 4 shows the new entry in the cluster. Then start item 6.

6. Mount the new file in the gateway Deployment. Add its path to the list, and keep each old path.
   The example has one mount for each file:

   ```toml
   [model_credentials]
   private_key_files = ["/run/secrets/model-key-1", "/run/secrets/model-key-<new key id>"]
   ```

   If the Deployment mounts the full Secret as one directory, no new mount is necessary. The path is
   then `<mount path>/model-key-<new key id>`. If a volume has a list of `items`, add the new entry
   to that list. A mount with `subPath` gets the content of the Secret only when the pod starts.

7. Restart the gateway, and wait for the end of the rollout. If item 6 changed the pod template, the
   rollout started without a command. Then do only the second command:

   ```bash
   kubectl -n <namespace> rollout restart deployment/<gateway deployment>
   kubectl -n <namespace> rollout status deployment/<gateway deployment>
   ```

8. Read the boot log of **each** gateway pod. The line `model credential keys loaded` must show the
   new key id and each old key id in the field `key_ids`:

   ```bash
   kubectl -n <namespace> get pods
   kubectl -n <namespace> logs <gateway pod> -c <gateway container> | grep "model credential keys loaded"
   ```

9. Do this item only when **all** pods of **all** gateway Deployments show the ids. Delete the
   local private key. Keep the file `public-key` for step 2.

   ```bash
   rm "model-key-<new key id>"
   ```

**The order is a rule: first each gateway gets the new private key, and then IAM and the agent host
get the new public key.** Do not go to step 2 while one gateway does not show all ids. IAM and the
agent host would then seal new values to a key that this gateway does not have.

### Step 2. Give IAM and the agent host the new public key

Items 1 to 7 are for IAM. Item 8 is for the agent host.

1. Find the name of the Secret that IAM uses. The examples use `paigasus-model-recipient`:

   ```bash
   helm get values <release> -n <namespace> --all -o json |
     jq -r .iam.modelCredentials.recipientPublicKeySecret
   ```

   With a GitOps tool, find this value in the chart values of the tool. If the value is empty, IAM
   has no public key setting. Then make the Secret with the new `public-key` and set the value
   (section 3.1). Continue at item 3.

2. Replace the public key in this Secret. The command changes only this entry:

   ```bash
   [ "$(wc -c < public-key)" -eq 32 ] &&
     kubectl -n <namespace> patch secret paigasus-model-recipient --type=merge \
       -p "{\"data\":{\"public-key\":\"$(base64 < public-key | tr -d '\n')\"}}"
   ```

3. Make sure that the Secret **in the cluster** has the new public key. The command shows the key id
   of that public key:

   ```bash
   kubectl -n <namespace> get secret paigasus-model-recipient -o json |
     jq -er '.data["public-key"] // empty' | base64 -d | openssl dgst -sha256 -r | cut -c1-16
   ```

   The output must be `<new key id>`. If it is different, wait until your tool changes the Secret,
   and look again. The output `e3b0c44298fc1c14` is the hash of empty input: the command did not find
   the Secret or its entry `public-key`. **Do not do item 4 before the output is correct.** Then write
   down the time: `date -u +%Y-%m-%dT%H:%M:%SZ`.
4. Change `iam.modelCredentials.secretVersion` to a value that it did not have before. The IAM pod
   then restarts. See "The Helm chart" in section 4.5 for `<chart>` and `--version`.

   ```bash
   helm upgrade <release> <chart> -n <namespace> --reuse-values \
     --set-string iam.modelCredentials.secretVersion=<new value>
   kubectl -n <namespace> rollout status deployment/<iam-deployment>
   ```

5. **Hard precondition: no IAM pod has the old key.** Look at all IAM pods:

   ```bash
   kubectl -n <namespace> get pods -o json \
     -l app.kubernetes.io/name=iam-backend,app.kubernetes.io/instance=<release> |
     jq -r '.items[].metadata
       | [.name, .creationTimestamp, .deletionTimestamp // "<none>"]
       | @tsv'
   ```

   Each line shows the name, the start time and the delete time of one pod. The list must have at
   least one pod. Each start time must be later than the time of item 3. Each delete time must be
   `<none>`. A pod with a delete time still stops. Wait, and look again.

6. Set `IAM_URL` to the HTTP address of IAM. From your machine, you can use a port forward in a
   second terminal. A port forward ends when its pod stops. Then start it again.

   ```bash
   kubectl -n <namespace> port-forward deployment/<iam-deployment> 8080:8080
   ```

   ```bash
   IAM_URL=http://127.0.0.1:8080
   ```

7. **The IAM key check.** Prove that IAM uses the new public key:

   ```bash
   curl -sS "$IAM_URL/v1/model-credentials/reseal-candidates?limit=1" -H @admin-header |
     jq -r .recipient_key_id
   ```

   **The output must be `<new key id>`.** Compare it with the id that you wrote down in step 1. The
   answer of IAM also has sealed blobs. The `jq` filter keeps them off the terminal, so do not
   remove it. The role `platform_admin` has the action for this call.

   - `null`, or no output: the call failed. Check the token and `IAM_URL`, and do this item again.
   - A different id: **stop**. IAM does not use the Secret that you changed. Compare the Secret name
     of item 2 with the chart value of item 1. Correct the name, and do items 2 to 7 again. Then
     look at the output of item 2 for the wrong name. If it was `created`, delete that Secret. It
     holds a public key only. If it was `configured`, the Secret existed before. **Do not delete
     it**, because it can hold private keys. Remove only its entry `public-key`, if item 2 added it.

An IAM pod with the old key seals each new vendor key to the old key. The IAM key check and the
command cannot find such a pod, because each asks one pod only. An exit code 0 is then true only for
the moment of the run. You can lose a vendor key that the old pod sealed later.

If you run IAM without the chart, use the setting `recipient_public_key_file` in place of the chart
value. Make sure that each IAM process that uses this database reads the new public key file.

8. **Give the agent host the new public key.** If no agent host exists, go to step 3. Else do ["A
   change of the gateway key" in
   `RUNBOOK-agent-host.md`](RUNBOOK-agent-host.md#a-change-of-the-gateway-key). Do this for each
   agent host. Its item 1 finds one of these two states:
   - The agent host has a public key setting. It gets the new public key.
   - The agent host has **no public key setting**. It gets no key, and it refuses each new
     credential. The command of step 4 must then find no stored credential.

   In the two states, do its item 5, the **agent host pod check**. It proves the state for each pod.

An agent host pod with the old key seals each new agent credential to the old key. The command asks
one pod only, so it cannot find such a pod. Go to step 3 only when all of these are correct: the IAM
key check, the hard precondition for the IAM pods and, if an agent host exists, the agent host pod
check. The dry run of step 4 compares the key of the agent host with the new key id. It stops when
they are different.

### Step 3. Make two new service accounts for the run

The command sends one token to IAM and a different token to the agent host. So it needs two
accounts:

| | First account | Second account |
|---|---|---|
| Label | `iam` | `agent-host` |
| Name | `model-reseal-<date>` | `agent-reseal-<date>` |
| Roles at Root | `model_credential_resealer` and `usage_export_resealer` | `agent_credential_resealer` |
| Actions of the roles | `ResealModelCredentials`, `ResealUsageExportTargets` | `ResealAgentCredentials` |
| What a holder can do | Replace each vendor key and each usage export secret with a different one | Replace each agent credential with a different one |

If no agent host exists, make only the first account.

**Never give a role of IAM and the role of the agent host to one account.** The roles of IAM are
`model_credential_resealer` and `usage_export_resealer`. The role of the agent host is
`agent_credential_resealer`. A role belongs to the account and not to the token. The agent host sees
the second token. With a role of IAM on the second account, a person who controls the agent host
could replace vendor keys or usage export secrets. The command refuses two equal tokens, but **it cannot see that two tokens
belong to one account.** You must check it (item 6).

> **Never give one of these roles to the service account of a gateway.** A person who steals the
> credential of a running gateway could then replace vendor keys, usage export secrets or agent
> credentials. Make new
> accounts for each rotation.

The credentials of the command are **not** `iam.service_credential_file` and
`agents.host.service_credential_file`. These files hold the credentials of the gateway, and the
command does not send them. The command sends only the tokens that you give to
`--iam-credential-file` and `--agent-host-credential-file`.

These calls are the same as in [section 1 of the tool policies
runbook](RUNBOOK-tool-policies.md#1-provision-the-gateway-identity). Only the accounts and the roles
are different. The commands use `IAM_URL` of step 2 and `admin-header`.

1. Get the PRN of the operator-owned organization, for example `paigasus-platform`. Before the grant
   of item 5, an admin of the organization can issue an API key for an account. After the grant,
   that key also has the rights of the account at Root. **So only platform administrators can be
   admins of this organization, and no tenant uses it.** The organization that owns the gateway
   account is not always such an organization. If you are not sure, make a new one.

   ```bash
   curl -sS "$IAM_URL/v1/organizations" -H @admin-header
   ORG_PRN="<the PRN of that organization>"
   ```

   If the organization does not exist, do step 1 of that section.

2. Set the variables of the account. **Do items 2 to 6 for the first account, and then again for the
   second account.**

   First account:

   ```bash
   LABEL="iam"
   SA_NAME="model-reseal-<date>"
   ROLES="model_credential_resealer usage_export_resealer"
   ```

   Second account:

   ```bash
   LABEL="agent-host"
   SA_NAME="agent-reseal-<date>"
   ROLES="agent_credential_resealer"
   ```

3. Make the service account with a name that no account had before. Write down the `prn` of the
   response with the label. The last part of the PRN is the UUID of the account.

   ```bash
   curl -sS -X POST "$IAM_URL/v1/service-accounts" \
     -H @admin-header -H "Content-Type: application/json" \
     --data "{\"owner_prn\": \"$ORG_PRN\", \"name\": \"$SA_NAME\"}"
   SA_PRN="<the prn of the response>"
   SA_ID="<the UUID at the end of that prn>"
   ```

4. Issue one API key with a short expiry, for example one day. `<expiry time>` is a UTC time in the
   form `YYYY-MM-DDThh:mm:ssZ`. The commands write the token to the file `token-iam` or
   `token-agent-host` with mode 0600. They print the key id only. Write down this key id for step 7.

   ```bash
   (umask 077 && rm -f issue.json "token-$LABEL" &&
     curl -sS --fail-with-body -X POST "$IAM_URL/v1/service-accounts/$SA_ID/api-keys" \
       -H @admin-header -H "Content-Type: application/json" \
       --data "{\"scope_prn\": \"$ORG_PRN\", \"expires_at\": \"<expiry time>\"}" \
       -o issue.json &&
     jq -er .token issue.json > "token-$LABEL" &&
     jq -er .api_key.id issue.json &&
     rm issue.json)
   ```

   When a command fails, the file `issue.json` can stay. Read the problem before you delete the
   file. This command does not show a token:

   ```bash
   jq 'del(.token)' issue.json
   rm issue.json
   ```

   If the file has an `api_key`, IAM made the key. Revoke that key with the first call of step 7,
   and then do this item again.

5. Grant each role of `ROLES` at Root. The first account gets two grants. Write down the `id` of each
   response for step 7.

   ```bash
   ROOT_PRN="prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000"
   for ROLE in $(echo "$ROLES"); do
     curl -sS -X POST "$IAM_URL/v1/authz/role-grants" \
       -H @admin-header -H "Content-Type: application/json" \
       --data "{\"principal_prn\": \"$SA_PRN\",
                \"role_key\": \"$ROLE\",
                \"scope_prn\": \"$ROOT_PRN\"}"
     echo
   done
   ```

6. Check the account. Do this item **after** the grants: IAM then refuses a new key from a person who
   cannot grant the role at Root.

   ```bash
   curl -sS "$IAM_URL/v1/service-accounts/$SA_ID/api-keys" -H @admin-header
   curl -sS -G "$IAM_URL/v1/authz/role-grants" -H @admin-header \
     --data-urlencode "principal_prn=$SA_PRN" | jq -r '.[].role_key'
   ```

   - The first list must have exactly one entry with the `status` `active`. Its `id` must be the key
     id of item 4. If the list has a different active key, do not start step 4. Do step 7 now, and
     find out who made the key. Then do step 3 again with new accounts.
   - The second output must be the roles of this account in the table, one line for each: two lines
     for the first account and one line for the second account. If it shows a role of the agent host
     and a role of IAM, you used one account two times. Do step 7 now. Then do step 3 again with new
     accounts.

   After the first account, go back to item 2 for the second account. After the second account, do
   item 7.

7. Compare the two PRNs that you wrote down. **They must be different.** Then put the two tokens
   into the file `reseal-tokens`. Each line starts with the label of its token:

   ```bash
   (umask 077 && rm -f reseal-tokens &&
     { printf 'iam ' && cat token-iam && printf 'agent-host ' && cat token-agent-host; } > reseal-tokens &&
     cut -d ' ' -f 1 reseal-tokens)
   ```

   The output must be the two lines `iam` and `agent-host`. The labels prevent that a token goes to
   the wrong service. If no agent host exists, do not do this item: step 4 then uses the file
   `token-iam`.

### Step 4. Run the command

The command runs in a gateway pod, because only the gateway has the private keys. It reads the
configuration and the key files of that pod. It connects to IAM and to the agent host, and it opens
no port. First it does the vendor keys in IAM, then the agent credentials in the agent host, and then
the usage export secrets in IAM. A stop in one part does not prevent the other parts. The usage
export part uses the IAM channel and the token of `--iam-credential-file`.

`kubectl exec` with `deployment/<name>` selects **one** pod of the Deployment. One pod is
sufficient, because each gateway has the old key and the new key after step 1. With more than one
gateway Deployment, one run in one of them is sufficient, if all gateways have the same agent host.
Select a Deployment that has `[agents.host]`. If the gateways do not have the same old keys, the
command can report `unknown_key_id` (step 5).

```
paigasus-gateway model-credentials reseal --to-key-id <16 hex> --iam-credential-file <path|-> (--agent-host-credential-file <path|-> | --no-agent-host) [--dry-run]
```

| Argument | Meaning |
|---|---|
| `--to-key-id` | Required. The **new** key id that you wrote down in step 1. Do not copy an id from an error message. |
| `--iam-credential-file` | Required. The file with the first token of step 3. The value `-` reads the token from stdin. |
| `--agent-host-credential-file` | Required when the gateway has `[agents.host]`. The file with the second token of step 3. The value `-` reads the token from stdin. |
| `--no-agent-host` | You say that **no agent host exists**. The command then does not check the agent credentials. A gateway with `[agents.host]` refuses this option. |
| `--dry-run` | Open each blob and write nothing. It applies to each part. |

When the two files are `-`, stdin must hold the two lines of `reseal-tokens`. When only one file is
`-`, stdin must hold only the token, with no label.

The commands name the container with `-c`. Without `-c`, `kubectl` selects a container, and that can
be a different one.

The image has no shell, and the binary is `/usr/local/bin/paigasus-service`. The tokens go through
stdin and are never an argument. First do a dry run:

```sh
kubectl -n <namespace> exec -i deployment/<gateway deployment> -c <gateway container> -- \
  /usr/local/bin/paigasus-service model-credentials reseal \
  --to-key-id <new key id> --iam-credential-file - --agent-host-credential-file - \
  --dry-run < ./reseal-tokens
echo $?
```

**Only if no agent host exists**, use these arguments and this file in each command of steps 4 and
6:

```sh
  --to-key-id <new key id> --iam-credential-file - --no-agent-host \
  --dry-run < ./token-iam
```

A dry run that finds work looks like this, with exit code 3:

```
model credentials:
dry run: nothing was written
target key: <new key id>
resealed: 0
changed: 0
gone: 0
failed: 0
remaining: 12
candidates at the start, for each old key id:
  <old key id>: 12
external agent credentials:
dry run: nothing was written
target key: <new key id>
resealed: 0
changed: 0
gone: 0
failed: 0
remaining: 3
candidates at the start, for each old key id:
  <old key id>: 3
usage export targets:
dry run: nothing was written
target key: <new key id>
resealed: 0
changed: 0
gone: 0
failed: 0
remaining: 2
candidates at the start, for each old key id:
  <old key id>: 2
```

The output has one block for each part. **A missing block `usage export targets` means stop.** With `--no-agent-host`, the second block is only the line
`external agent credentials: not checked (--no-agent-host)`.

**The stop rule.** Compare the line `target key:` of each block with the `<new key id>` that you
wrote down in step 1. **Stop if they are different.** With the old key id, and with an IAM and an
agent host that still have the old public key, the command also finds nothing and exits with 0.

`target key:` is only the value of `--to-key-id`. It does not show which key IAM or the agent host
has. The proof is that the command does not stop: the exit code is 0 or 3, and `remaining:` has a
number in each block. The command compares the key of each service with the target key, and it stops
with exit code 2 when they are different. There is one exception: an agent host with no public key
setting and no stored credential does not stop the command. It refuses each new credential, so
nothing needs the old key.

**If this first dry run shows `remaining: 0` in a block, and you know that the block must have
credentials, do not continue at once.** This is not usual. Do these checks:

- Compare `target key:` with the id in your notes of step 1 again. A different id: **stop**. The
  result is for the wrong key.
- For the vendor keys, do the IAM key check of step 2 again. A different id: **stop**.
- For the agent credentials, compare `agents.host.grpc_addr` of this gateway with the address of
  your agent host. A different agent host: **stop**. Run the command in the correct gateway.

If the checks are correct, the result is correct. No stored blob names an old key. This occurs after
an earlier write run, or when the admins replaced or deleted all old credentials after step 2. If
the three blocks show `remaining: 0`, continue with step 6.

Then run the same command without `--dry-run`:

```sh
kubectl -n <namespace> exec -i deployment/<gateway deployment> -c <gateway container> -- \
  /usr/local/bin/paigasus-service model-credentials reseal \
  --to-key-id <new key id> --iam-credential-file - --agent-host-credential-file - \
  < ./reseal-tokens
echo $?
```

You can stop the command and run it again at any time. Ctrl-C can stop only the local `kubectl`. The
command in the pod can then continue. This loses no data. Step 7 ends its access to IAM and to the
agent host.

The three blocks go to stdout. The problems go to stderr. This is an example of a write run:

```
model credentials:
target key: <new key id>
resealed: 3
changed: 0
gone: 0
failed: 0
remaining: 0
candidates at the start, for each old key id:
  <old key id>: 3
external agent credentials:
target key: <new key id>
resealed: 0
changed: 0
gone: 0
failed: 0
remaining: 0
usage export targets:
target key: <new key id>
resealed: 2
changed: 0
gone: 0
failed: 0
remaining: 0
candidates at the start, for each old key id:
  <old key id>: 2
```

**A missing block `usage export targets` means stop, also with exit code 0.** The gateway is then too
old, and its command did not look at the usage export secrets. Deploy the gateway of the necessary
release ("Before you start"), and do this step again.

| Line | Meaning |
|---|---|
| `target key` | The value of `--to-key-id`. All other lines are about this key. |
| `resealed` | The blobs that the command replaced. |
| `changed` | The credential or the target changed after the command read it, for example because an admin changed the secret. For an agent, it can also mean that an admin removed the credential or archived the agent. It can also mean that a write of the command succeeded and its answer was lost. |
| `gone` | An admin deleted the vendor key or the usage export target during the run. In the block of the agents, it is always 0. |
| `failed` | The credentials that the command could not reseal. Each one has a line on stderr. |
| `remaining` | The credentials that are not sealed to the target key. In a dry run, this is each credential that needs a reseal. `unknown` means that the command stopped before it knew the number. |
| `candidates at the start, for each old key id` | The credentials of the first list, by the key id of their blob. `unreadable` is a blob with a bad header. After a write run, these numbers do **not** tell what remains: look at `remaining`. |

| Exit code | Meaning | What you do |
|---|---|---|
| 0 | The last lists of the three parts were empty: no stored blob names a key other than the target key. With `--dry-run`: the same. With `--no-agent-host`, it is true only for the two parts of IAM. **Exit 0 does not prove that each blob opens.** It reads the key id of each blob only. It proves the state of that moment. | Compare `target key:` with `<new key id>`. If they are different, the result is for the wrong key: stop. After the first dry run, see the stop rule. After a write run, do step 6. After step 6, continue with step 7. |
| 1 | Bad arguments, a bad configuration, a bad token file, or the private keys of the pod do not include the target key. The command made no call and wrote nothing. | Correct the problem that stderr shows. |
| 2 | One part stopped early, or nobody checked the agent credentials. The command can have resealed some credentials. | See the tables below. Then run the command again. |
| 3 | The run ended and credentials remain in one part or more. With `--dry-run`: credentials need a reseal. | After a dry run, do the write run. After a write run, do step 5. |

Exit code 2 has priority over 3. So with exit code 2, credentials can also remain in the part that
did not stop. Read the three blocks.

A different exit code, or a lost connection, means that you do not know the result. `kubectl` can
also exit 1 when it cannot start the command. Read stderr, and run the command again.

After a write run, `failed: 0` with a `remaining` of more than 0 means that something sealed to an
old key during the run. For the vendor keys and the usage export secrets, do the hard precondition of
step 2 again. For the agent
credentials, do the [agent host pod check](RUNBOOK-agent-host.md#a-change-of-the-gateway-key) again.

**Exit 1.** The command prints one line with `error:` and the cause. It prints no block. For a wrong
argument, it also prints the usage. With a configuration that does not load or is not valid, it
prints a fixed text with no reason. The boot log of the gateway has the reason.

| Message contains | What you do |
|---|---|
| `the key ring does not have the target key <id>` | Compare `<id>` with `<new key id>`. If they are equal, this gateway does not have the new private key: do items 4 to 8 of step 1 for it. |
| `--agent-host-credential-file is required: this gateway has [agents.host]` | Give the second token. |
| `--no-agent-host is wrong: this gateway has [agents.host]` | An agent host exists. Remove the option, and give the second token. |
| `--iam-credential-file and --agent-host-credential-file hold the same token` | Do step 3 for the second account. |
| `with both credential files -, stdin must hold two lines` | Make `reseal-tokens` again (step 3, item 7). Give `-i` to `kubectl exec`. |
| `the token of --iam-credential-file:` or `the token of --agent-host-credential-file:` | The token is empty, too large or not valid. With `it has a space`, the file has a label, but only one of the two files is `-`. Use a file with only the token. |
| `the file of iam.tls ca_cert_path cannot be used (the path is not shown): it must be readable, have a certificate in PEM form, and each certificate in it must be valid` | Correct the CA file of `[iam.tls]` in this gateway, or its mount. If an entry in the file is not valid, remove the entry. Then run the command again. |
| `the file of agents.host.tls ca_cert_path cannot be used (the path is not shown): it must be readable, have a certificate in PEM form, and each certificate in it must be valid` | Correct the CA file of `[agents.host.tls]` in this gateway, or its mount. If an entry in the file is not valid, remove the entry. Then run the command again. |

**Exit 2.** A message that names a call has the form `the IAM call <call> failed with <code>
(<reason>)` or `the agent host call <call> failed with <code> (<reason>)`. This table is for the
vendor keys and the usage export secrets in IAM:

| Message contains | Cause | What you do |
|---|---|---|
| `Unauthenticated` | The token is wrong, expired or revoked. | Revoke the old API key: the first call of step 7. Then set `LABEL`, `SA_PRN` and `SA_ID` of the first account again. Do only items 4, 6 and 7 of step 3, for the **same** account. Do not make a new account. |
| `PermissionDenied`, call `ListResealCandidates` or `ResealModelCredential` | The first account does not have the role `model_credential_resealer` at Root. | Check the grants of step 3. |
| `PermissionDenied`, `the account needs the role usage_export_resealer at Root` | The first account does not have the second role of IAM. The third block shows `remaining: unknown`. The other parts ran. | Grant `usage_export_resealer` to the first account (step 3, item 5). Then run the command again. |
| `Unavailable` or `DeadlineExceeded`, `after 3 tries` | IAM did not answer. | Check IAM and the `[iam]` settings of the gateway. Run again. |
| `Unimplemented`, `the capability iam.models is off in IAM` | IAM has no public key setting. | Set the new public key (section 3.1). Then do items 3 to 7 of step 2, and run the command again. |
| `Unimplemented`, `IAM is too old` | IAM does not have the calls of this part. For `ListUsageExportResealCandidates`, IAM does not have the usage export targets. | Deploy the new IAM. |
| `IAM seals to the key <a>, not to the target key <b>` | IAM uses a different public key, or `--to-key-id` is wrong. | Compare `<b>` with the new key id of step 1. Then do the IAM key check of step 2. |
| `InvalidArgument`, `model-field-invalid` or `usage-export-field-invalid`, `IAM can have another recipient key` | The public key of IAM changed during the run. | Do the IAM key check of step 2. |
| `Internal` | IAM failed. For example, it cannot read its public key file. | Read the IAM log (section 3.1). |
| Any other text | An answer that the command cannot use. | Keep all private keys. Read the IAM log. |

This table is for the agent credentials in the agent host:

| Message contains | Cause | What you do |
|---|---|---|
| `nobody checked the credentials of the external agents` | This gateway has no `[agents.host]`. | Run the command in a gateway that has it. Give `--no-agent-host` only when no agent host exists. |
| `Unauthenticated` | The token is wrong, expired or revoked. | Revoke the old API key: the first call of step 7. Then set `LABEL`, `SA_PRN` and `SA_ID` of the second account again. Do only items 4, 6 and 7 of step 3, for the **same** account. |
| `PermissionDenied` | The second account does not have the role `agent_credential_resealer` at Root. | Check the grant of step 3. |
| `Unavailable`, `(iam-unavailable)` | The agent host cannot ask IAM, or IAM is too old and does not know the action. | Check IAM and its release ("Before you start"). |
| `Unavailable`, `(agent-credential-sealing-failed)` | The agent host cannot read its public key file. | Read the `error` lines of the agent host. Correct the file or the Secret. |
| `Unavailable` or `DeadlineExceeded`, `after 3 tries`, with another reason or no reason | The agent host did not answer. | Check the agent host and the `[agents.host]` settings of the gateway. Run again. |
| `Unimplemented`, `the agent host is too old and does not have this call` | The agent host has no reseal calls, or the address is not an agent host. | Check `agents.host.grpc_addr`. If it is correct, update the agent host. **Do not use `--no-agent-host`.** |
| `the agent host seals to the key <a>, not to the target key <b>` | The agent host uses a different public key, or `--to-key-id` is wrong. This agent host has a public key setting, also when you found none. | Compare `<b>` with the new key id of step 1. If they are equal, follow the paragraph for this message in ["A change of the gateway key"](RUNBOOK-agent-host.md#a-change-of-the-gateway-key). |
| `the agent host has no public key setting (external_agents.recipient_public_key_file) and has stored credentials` | The agent host had a public key before, and somebody removed the setting. | Set the new public key: the paragraph "set the public key" in item 1 of ["A change of the gateway key"](RUNBOOK-agent-host.md#a-change-of-the-gateway-key), and then its items 3 to 6. Then run the command again. |
| `InvalidArgument`, `the agent host can have another recipient key` | The public key of the agent host changed during the run. | Do item 8 of step 2 again. |
| Any other text | An answer that the command cannot use. | Keep all private keys. Read the log of the agent host. |

### Step 5. Handle each credential that failed

If no credential failed, go to step 6. A line on stderr names each credential that failed:

- A vendor key: `cannot reseal the model credential <id> of <scope PRN>: <reason>`.
- A usage export secret: `cannot reseal the usage export target of <organization PRN>: <reason>`.
- An agent credential: `cannot reseal the credential of the external agent <agent PRN>: <reason>`.

"Replace the value" in this table means one of these:

- A vendor key: "To replace a vendor key, or to delete it" below.
- An agent credential: "To set an agent credential again" below.
- A usage export secret: "To set a usage export secret again" below.

| Reason | Meaning | What you do |
|---|---|---|
| `unknown_key_id` | The private key of this blob is not in this gateway. | **Do not replace the value yet.** Find that private key, and add it again (see below). Replace the value only when the private key is lost. |
| `aad_mismatch` | The blob does not open for this credential. It was copied from a different row, or the key is wrong. A call with it does not work either. | Replace the value. |
| `format` | The blob has a bad header, or its content is not text. The command cannot reseal it. | Replace the value. |
| `internal` | The cryptographic library failed. It says nothing about the blob. | Run the command again. |
| `self_check` | The new blob did not pass the check of the command. The command wrote nothing. | Run the command again. If it occurs again, keep all private keys and report the problem. |
| `generation` | The generation of the credential cannot increase. A normal write cannot cause this. | Vendor key: replace it. Agent credential: keep all private keys and report the problem. |

A line `cannot read the model credential <id> of <scope PRN>` has no reason. The gateway does not
understand the row, for example because it is older than IAM and does not know the provider. Deploy
the gateway of the same release as IAM, and run again. Do not replace the vendor key for this.

The line `cannot read the model credential usage-export-targets of <root PRN>` is not a vendor key.
IAM adds it when a usage export secret still needs an old key and the command does not reseal these
secrets. It means: **deploy the gateway of the same release as IAM**, and run again. The exit code is
3.

A line `cannot read the usage export target of <organization PRN>` has no reason. The gateway does
not understand the row, for example a kind of target that it does not know. Deploy the gateway of the
same release as IAM, and run again. If the line stays, keep all private keys and report the problem.

A line `cannot read the credential of the external agent <agent PRN>` also has no reason. The
gateway does not understand the row. Deploy the gateway of the same release as the agent host, and
run again. If the line stays, keep all private keys and report the problem.

**To add an old private key again.** The summary shows the old key ids. Do items 1 to 5 of ["Add a
missing private key to a gateway"](#add-a-missing-private-key-to-a-gateway) for the old key that is
missing. Then run the command of step 4 again. The `--to-key-id` stays the new key id.

**To replace a vendor key, or to delete it.** The last part of the scope PRN is
`organization/<id>`, `team/<id>` or `project/<id>`. In the HTTP paths, `<level>` is
`organizations`, `teams` or `projects`.

1. Find the name of the credential. Look for its `id` in the answer of
   `GET /v1/<level>/<id>/model-credentials` (`ListModelCredentials`).
2. Do one of these:
   - Replace the key. An admin of the scope uses "Replace key" in the gateway console. This is the
     recommended way. IAM seals the vendor key to the new key. For the API, see below.
   - Delete it. First delete each model of the scope that uses it
     (`GET /v1/<level>/<id>/models`, then `DELETE /v1/<level>/<id>/models/<model name>`). Then
     `DELETE /v1/<level>/<id>/model-credentials/<name>`.

**Never type a vendor key in a command.** To replace a key with the API
(`ReplaceModelCredentialSecret`), paste it at the prompt. The commands send it from a file with mode
0600, and then delete the file:

```bash
(umask 077 && rm -f body.json &&
  stty -icanon && printf 'Vendor key: ' && IFS= read -rs VENDOR_KEY && stty icanon && echo &&
  [ -n "$VENDOR_KEY" ] &&
  printf '%s' "$VENDOR_KEY" | jq -Rsc '{secret: .}' > body.json &&
  curl -sS --fail-with-body -X PUT \
    "$IAM_URL/v1/<level>/<id>/model-credentials/<name>/secret" \
    -H @admin-header -H "Content-Type: application/json" --data @body.json
  rm -f body.json)
```

IAM refuses both changes in an archived scope. So first restore that scope with
`POST /v1/<level>/<id>/restore`. If a parent scope is also archived, restore the parent first.

A restored scope is active again, and its API keys and models can work again. Keep this time short.
After the change, archive each scope that you restored (`POST /v1/<level>/<id>/archive`). Start with
the lowest scope.

**To set an agent credential again.** The last part of the agent PRN is the UUID of the agent. The
person who manages the agent has the value. Do one of these:

- Set the credential again with `PUT /v1/external-agents/{agent}/credential`. The steps are in
  [`RUNBOOK-external-agents.md`, "Set or replace a
  credential"](RUNBOOK-external-agents.md#set-or-replace-a-credential). The agent host seals the
  value to the new key. This ends the open runs of the agent. With the same value, do only items 2
  to 5 of these steps: the agent does not change. If the platform administrator of this section also
  has the role, use the `admin-header` of this section. Do not delete it: step 7 needs it. Another
  person uses their own directory and their own file.
- If nobody uses the agent, archive it with `DELETE /v1/external-agents/{agent}`. This removes the
  blob.

The caller needs the role `external_agent_registrar` or `agent_admin` at the organization. The role
`org_admin` is not sufficient.

The agent host refuses these changes in an archived organization, because IAM refuses the right. So
first restore the organization, and archive it again after the change. See the two paragraphs before
this one.

**To set a usage export secret again.** The administrator of the organization saves the target with
its secret again (`RUNBOOK-gateway-usage.md`, "Set an export target"). IAM seals it to the new key. If
nobody uses the target, delete it. This removes the blob.

IAM refuses both changes in an archived organization. So for an archived organization, do this:
restore the organization, then do the Delete or the Put, and then archive the organization again.

After each change, run the command of step 4 again.

### Step 6. Do a dry run again

Do the hard precondition of step 2 (the IAM pods) again. If an agent host exists, also do the
[agent host pod check](RUNBOOK-agent-host.md#a-change-of-the-gateway-key) again. An agent host with
no public key setting must still have none. Then run the `--dry-run` command of step 4.

**Continue only when all of these are true:**

- The exit code is 0.
- The line `target key:` of each block shows the `<new key id>` that you wrote down in step 1.
- The three blocks show `remaining: 0`. If no agent host exists, the second block is the line
  `external agent credentials: not checked (--no-agent-host)`.
- The block `usage export targets` is there. **A missing block means stop, also with exit code 0.**

Write down the time of this result. Step 8 needs it: `date -u +%Y-%m-%dT%H:%M:%SZ`. If you do this
step more than one time, use the time of the last result.

**A result from before the end of step 2 is no proof.** This applies to an empty list and to exit
code 0. At that time, IAM or the agent host could still seal to the old key.

With more than one agent host, all of this must be true for each of them.

The check reads key ids only. It does not prove that each blob opens. To test a key, see
section 11.

### Step 7. Remove the accounts of the run

1. Remove the access. **Do this item for each account of step 3.** `<account id>` is the UUID of the
   account. `<key id>` and `<grant id>` are the ids that you wrote down for this account. If you
   issued more than one API key for the account, do the first call for each of them.

   ```bash
   SA_ID="<account id>"
   curl -sS --fail-with-body -X DELETE \
     "$IAM_URL/v1/service-accounts/$SA_ID/api-keys/<key id>" -H @admin-header
   # The first account has two grants. Do this call for each of them.
   curl -sS --fail-with-body -X DELETE \
     "$IAM_URL/v1/authz/role-grants/<grant id>" -H @admin-header
   curl -sS --fail-with-body -X DELETE \
     "$IAM_URL/v1/service-accounts/$SA_ID" -H @admin-header
   ```

   The calls revoke the API key, revoke each role grant and archive the service account. A
   call that succeeds prints nothing. Do not archive the operator-owned organization.

2. Make sure that no account has one of the three roles. Each of the three outputs must be `[]`:

   ```bash
   for ROLE in model_credential_resealer usage_export_resealer agent_credential_resealer; do
     echo "$ROLE:"
     curl -sS -G "$IAM_URL/v1/authz/role-grants" -H @admin-header \
       --data-urlencode "scope_prn=prn:pgs:iam:::root/00000000-0000-0000-0000-000000000000" \
       --data-urlencode "role_key=$ROLE"
     echo
   done
   ```

   If a list has a grant, it is from this run or from an earlier rotation. Revoke it with the
   second call of item 1, and look again.

3. Delete the files of the run:

   ```bash
   rm -f reseal-tokens token-iam token-agent-host issue.json patch.json body.json
   ```

4. Do one of these:
   - You continue with step 8 now: do the IAM key check of step 2 again. **The output must be `<new
     key id>`.** Also do the hard precondition of step 2 (the IAM pods) again. If an agent host
     exists, do the agent host pod check again. An agent host with no public key setting must still
     have none. If one of these checks is not correct, do not do step 8.
   - You stop here, or step 8 must wait: do no check now.
5. In each case, delete the token of the administrator now. Step 8 does not use it:

   ```bash
   rm -f admin-header
   ```

### Step 8. Remove the old private key from the gateways

**After this step, a blob that still needs the old key does not open.** Do this step only when all
of these are true:

1. **Each pod of each gateway has the new private key now.** Its boot log shows `<new key id>` in
   `key_ids` (step 1, item 8). Look at all pods again.
2. No pod can seal a new value to the old key. You did these checks directly before this step (step
   7, item 4):
   - Each IAM pod reads the new public key.
   - If an agent host exists, each of its pods reads the new public key. **Or** the agent host has
     no public key setting, and the command found no stored credential: step 6 gave `remaining: 0`
     for it.
3. **After the change of the public keys**, step 6 gave exit code 0 for `<new key id>`, with
   `remaining: 0` in the three blocks, and the block `usage export targets` was there. This is true
   **for each agent host**. An empty list or exit
   code 0 from before the change is no proof.
4. No run of step 6 used `--no-agent-host`. The only exception: no agent host exists. Then the
   second block is `external agent credentials: not checked (--no-agent-host)`.
5. The IAM key check directly before this step showed `<new key id>`.
6. 300 s passed after the last time that you wrote down in step 6. **After that**, on **each** gateway
   replica, these three values are true at the same time (SMA-1175):
   - `gateway_agent_routes_behind{kind="reseal"}` is 0. It counts the organizations that wait only
     for the new sealed credentials. This wait has no time limit. An organization whose agent got a
     new credential result of a call (SMA-1047) counts here too, until the gateway loaded it again.
     So an external agent whose credential result changes often can hold the value above 0 at a
     sample. The cause is then an agent of a tenant, and not the reseal run. The condition does not
     change: wait for 0.
   - `gateway_agent_routes_behind{kind="route"}` is 0. An organization that also has a route change
     counts here, and not in `reseal`. After a reset of the change numbers, each organization counts
     here. Until its load is done, the gateway can still use the old sealed credential.
   - `gateway_agent_routes_verified_age_seconds` is below 90. Else the two other values can be old.

   Then no gateway uses an old route from its cache. Two cases are different:
   - The gateway has `[agents]` off, or it is too old to have these gauges. Then only the 300 s apply.
   - The agent host has no change feed: `gateway_agent_route_pulls_total{result="unsupported"}`
     increases. Then the three values do not apply. The 300 s count from the later one of two times:
     the time of step 6, and the last good read of the change feed, for example before a rollback of
     the agent host. `gateway_agent_routes_verified_age_seconds` is the time since that read.

If one of them is not true, or if you are not sure, **stop** and keep the old key. The gateways work
with the two keys. Then do this:

- **Only condition 6 is not true:** wait until all of it is true. With many organizations, this can take
  longer than 300 s. If a `gateway_agent_routes_behind` value does not go to 0, look at the gateway
  log. `the agent routes could not be loaded` has the organization and the cause. When the link to
  the agent host fails, there is one line with the cause and no organization:
  `the agent host refused a reload of agent routes: the reloads pause and try again`. If the verified age is too high, see [`RUNBOOK-external-agents.md`, "The metrics of the route
  cache"](RUNBOOK-external-agents.md#the-metrics-of-the-route-cache).
- **Condition 1 is not true:** give the new private key to this gateway. Do ["Add a missing private
  key to a gateway"](#add-a-missing-private-key-to-a-gateway) for the new key. Do not run the command
  of step 4 now: step 7 removed its accounts. If the boot log is no longer available, restart the
  gateway (step 1, item 7), and read it again. Then do the next point.
- **In each other case:** correct the problem. Then make `admin-header` again, because step 7
  deleted it. Start the port forward, and set `IAM_URL` again. Do the IAM key check and the hard
  precondition of step 2. If an agent host exists, also do the agent host pod check. Then do steps 3
  to 7 again, and look at this list again.

Do step 8 directly after step 7, when condition 6 is true. If you stopped for longer, do the last
point of this list first.

`<old entry>` is the name of an **old** private key in the Secret and in the mount. In the example
of step 1, it is `model-key-1`. After a later rotation, it is `model-key-<old key id>`. In the boot
log, `key_ids` has the same order as `private_key_files`. Use this to find the entry of each key id.
If there is more than one old key, do each item for all of them.

With more than one gateway, complete each item for **all** Secrets or **all** Deployments before you
start the next item.

1. For each Secret, save a copy of the old private key. Do not skip this item until you are sure
   about two things: no blob needs the key, and no backup that you keep needs it. Each copy has the
   old key id in its name.

   ```bash
   OLD_ENTRY="<old entry>"
   OLD_COPY="model-key-<old key id>"
   GATEWAY_SECRET="paigasus-gateway-model-key"
   [ ! -e "$OLD_COPY" ] &&
     (umask 077 && kubectl -n <namespace> get secret "$GATEWAY_SECRET" -o json |
       jq -er --arg entry "$OLD_ENTRY" '.data[$entry] // empty' | base64 -d > "$OLD_COPY") &&
     wc -c "$OLD_COPY"
   ```

   No output means that the file `$OLD_COPY` exists already. The command must not write over a good
   copy. Do the two checks below with that file. If they are correct, use that file as the copy. If
   not, delete the file, and do the command again.

   **`wc -c` must show 32. If it does not, stop.** The copy is not good, and item 5 deletes the
   original. Also calculate the key id of the copy: do item 3 of ["Add a missing private key to a
   gateway"](#add-a-missing-private-key-to-a-gateway). It must be `<old key id>`. If it is different,
   `<old entry>` is the name of another key: stop.

   Put the copy in a safe place, for example a password manager or a secret store that only the
   operators can read. It must not be in the same place as the database backups: the key and a
   backup together disclose the vendor keys or the agent credentials. The key is binary, so a text
   field needs its base64 form. Read the copy back from that place, and do `wc -c` and the key id
   calculation with it. If the safe place already has a copy, do the same check with that copy. Then
   delete the local file. See "Backups" at the start of this section for the time that you must keep
   the copy. If two Secrets have a key with the same key id, make and check a copy from each Secret.
   Then keep one copy.

2. For each Deployment, remove the old path from `private_key_files`, and remove the old file from
   the Deployment. A listed file that does not exist stops the boot.
3. Restart each Deployment. A running gateway keeps the old key in memory until it restarts. If item
   2 changed the pod template, do only the second command.

   ```bash
   kubectl -n <namespace> rollout restart deployment/<gateway deployment>
   kubectl -n <namespace> rollout status deployment/<gateway deployment>
   ```

4. Read the boot log of each pod of **all** Deployments (step 1, item 8). `key_ids` must show the
   new key id and no old key id. **Do not do item 5 before you see this for all pods.** It shows
   that you removed the correct key. If the new key id is missing, you removed the wrong path. Then
   put that path back, and restart.
5. Remove the old key one time from each Secret. `<old entry>` must be the same name as in item 1.
   The command refuses the name of the new key:

   ```bash
   OLD_ENTRY="<old entry>"
   NEW_ENTRY="model-key-<new key id>"
   GATEWAY_SECRET="paigasus-gateway-model-key"
   [ -n "$OLD_ENTRY" ] && [ "$OLD_ENTRY" != "$NEW_ENTRY" ] &&
     kubectl -n <namespace> patch secret "$GATEWAY_SECRET" --type=json \
       -p "[{\"op\":\"remove\",\"path\":\"/data/$OLD_ENTRY\"}]"
   kubectl -n <namespace> describe secret "$GATEWAY_SECRET"
   ```

   The list must not show `<old entry>`. If it does, the change is not in the cluster yet: this item
   is not complete. With Sealed Secrets, the Git history keeps the encrypted old key. A person with
   the private key of the controller can still open it.

   The list must still show `model-key-<new key id>` with `32 bytes`. **If it does not, do not
   restart a gateway.** The running gateways have the new key in memory only, and no other copy
   exists. Model calls work until the next restart. With Sealed Secrets, an earlier Git commit still
   has the encrypted entry: revert the change, and wait until the list shows the entry.

   If you cannot get the entry back, do steps 1 and 2 with another new key. In step 1, item 6,
   **replace** the path of the missing file, and its entry in a volume, with the new one. Do not
   keep that path: a gateway does not start without a file of its list. In step 1, items 8 and 9,
   the boot logs cannot show the id of the lost key. They must show the id of each other key and the
   id of the new key. After step 2, the admins must enter each vendor key again. If the agent host
   seals agent credentials, also give it the new public key (step 2, item 8). Then the admins must
   set each agent credential again ("To set an agent credential again" in step 5).

6. Make sure that the working directory has no private key and no token. Then delete the directory.

**If a blob still names the old key**, it does not open:

| Blob | Answer to the call | Counter that increases |
|---|---|---|
| A vendor key | 503 `model-credential-unavailable` | `gateway_model_credential_open_failures_total{reason="unknown_key_id"}` |
| An agent credential | 502 `agent-credential-unavailable` | `gateway_agent_credential_open_failures_total{reason="unknown_key_id"}` |

Then add the old key again, and do steps 3 to 8 again, as the next section says. **This recovery
needs the copy of item 1.** With no copy, the value is lost, and an admin must enter it
again. This also occurs after a restore of an old backup of one of the two databases.

### Add a missing private key to a gateway

Use this procedure when a gateway does not have a private key that a stored blob needs. The old key
or the new key can be missing. In both cases, add the key that exists. **Do not make a new key while
a copy of the missing key exists.** Items 1 to 5 do not run the reseal.

**Preparation.** First read ["Before you start"](#before-you-start). You need OpenSSL 3 or later,
`kubectl` and `jq`. The rules for a GitOps tool and for more than one gateway Deployment also apply
here. Go into the working directory. Step 8 deletes it, so make it again if it does not exist.

`<missing key id>` is the id of the key that the gateway does not have. For an agent credential, the
field `key_id` of the gateway log line shows it. The summary of step 4 shows the old key ids.

During a rotation, the **new key** is the key of step 1, with the `<new key id>`. When no rotation
runs, it is the key to which IAM and the agent host seal now. Each other key is an old key. If you do
not know the new key id, make `admin-header` ("Before you start"), and do items 6 and 7 of
[step 2](#step-2-give-iam-and-the-agent-host-the-new-public-key). Item 7 shows the key id that IAM
uses now. This is the new key id only when step 2 is complete.

1. Find the private key. If the working directory still has the file `model-key-<missing key id>`, go
   to item 3. If not, look in the Secrets of the other gateways. With Sealed Secrets, an earlier Git
   commit can have the encrypted entry. For an old key, also look in the copies of step 8 of earlier
   rotations. The commands of step 8, item 1 make a copy from a Secret. If you find no copy, go to
   "If no copy of the key exists" below.
2. Put a copy into the working directory with the name `model-key-<missing key id>`. Never use the
   name of an existing Secret entry.
3. Calculate the key id of the file. The 16 bytes of `printf` are the DER header of an X25519 key.

   ```bash
   KEY_ENTRY="model-key-<missing key id>"
   [ "$(wc -c < "$KEY_ENTRY")" -eq 32 ] &&
     (printf '\060\056\002\001\000\060\005\006\003\053\145\156\004\042\004\040' &&
       cat "$KEY_ENTRY") |
     openssl pkey -inform DER -pubout -outform DER | tail -c 32 |
     openssl dgst -sha256 -r | cut -c1-16
   ```

   The output must be `<missing key id>`.

   - `e3b0c44298fc1c14`: **this is no key id, and the key can be good.** It is the hash of empty
     input: `openssl` failed. Look at `openssl version`. On macOS, `/usr/bin/openssl` is LibreSSL and
     does not know X25519 (section 2). Use OpenSSL 3 or later, and do this item again.
   - No output: the file does not exist, or it does not have 32 bytes. A copy in base64 form is
     longer: decode it first.
   - A different id: this is not the correct key. Find the correct file.

4. Do items 4 to 8 of [step 1](#step-1-add-the-new-private-key-to-each-gateway) for each Secret and
   each Deployment that does not have the key. In these items, use `<missing key id>` in place of
   `<new key id>`. Keep all other entries and paths. If the list has a path for this key and its file
   does not exist any more, replace this path in item 6: a gateway does not start without a file of
   its list. Do not do items 1 to 3 of step 1, because they make a new key pair.
5. When each boot log shows `<missing key id>`, delete the copy in the working directory. Keep the
   original.

Then do one of these:

- **The new key was missing.** No reseal is necessary. If a step of this section sent you here, go
  back to it.
- **An old key was missing, and step 5 sent you here.** Go back to step 5.
- **An old key was missing, in each other case.** Now do the reseal, also when the rotation ended
  some time ago:
  1. Do "To continue later" in [section 5](#5-rotate-the-gateway-key). It makes `admin-header`, the
     port forward and the shell variables again. It also completes step 2, or does its checks again.
  2. The checks of the pods need the time that you wrote down in step 2. If you do not have it any
     more, do items 3 to 7 of step 2 again. If an agent host with a public key setting exists, also do
     items 3 to 5 of [its key change](RUNBOOK-agent-host.md#a-change-of-the-gateway-key) again.
  3. Do [step 3](#step-3-make-two-new-service-accounts-for-the-run) to
     [step 8](#step-8-remove-the-old-private-key-from-the-gateways). Do not start with step 4: it
     needs the accounts and the token files of step 3.

**If no copy of the key exists**, each value that is sealed to this key is lost, and an admin must
enter it again ([step 5](#step-5-handle-each-credential-that-failed)). These rules apply:

- **Do not replace a value while IAM or the agent host still seals to the lost key.** The new value
  would also be lost.
- **Do not restart a gateway before the items below tell you.** Read the boot log of each pod that
  runs (step 1, item 8). A pod that shows the lost key id in `key_ids` has the key in memory, and it
  opens the values until it stops. If a boot log is not available, assume that the pod has the key.
- A gateway does not start without a file of its list. So in step 1, item 6, **replace** the path of
  the lost file, and its entry in a volume. In step 1, items 8 and 9, the boot logs cannot show the
  lost key id.

**An old key is lost:**

1. Use one row:

   | State | What you do |
   |---|---|
   | No pod has the lost key in memory. | Do item 2. |
   | A pod has it, and step 2 is complete. | The admins first replace each value that they know. Then do item 2. |
   | A pod has it, step 2 is not complete, and each gateway has the new key. | Complete step 2 first. It restarts no gateway. Then use the row before this one. |
   | A pod has it, and a gateway does not have the new key. | Do item 2. The restart is necessary. The lost values do not work until an admin replaces them after step 2. |

2. Correct each gateway that has the path of the lost file in its list:
   - The list has a different key: remove the path, and its entry in a volume. Then do items 7 and 8
     of step 1.
   - The lost file is the only path: an empty list also stops the boot. If the new key exists, do
     items 1 to 5 of this section for it. If not, do step 1. Replace the path as the rule says.
3. Use one row:

   | State | What you do |
   |---|---|
   | Step 5 sent you here. | Go back to step 5, and replace the lost values. The accounts and the token files of step 3 still exist: do not make new ones. |
   | Each other case | Do items 1 and 2 of the reseal of an old key (see above). Then do steps 3 to 8. The command reports `unknown_key_id` for each lost value that remains. An admin replaces it in step 5. Do step 8 only for the old keys that the gateways still have. If they have none, stop after step 7. |

**The new key is lost.** The lost values are the ones that an admin entered after IAM or the agent
host got its public key, and the ones that step 4 resealed. A value that is still sealed to an old
key is not lost while the gateways have that old private key. So keep all old keys. The restart in
item 1 is necessary, and the lost values do not work from then until an admin replaces them. So first
ask the admins to have the values ready.

1. Do [step 1](#step-1-add-the-new-private-key-to-each-gateway) with another new key. Replace the path
   as the rule says.
2. Do [step 2](#step-2-give-iam-and-the-agent-host-the-new-public-key) with this key, for IAM and for
   the agent host. "Before you start" shows how to make `admin-header`.
3. Use one row. If the accounts and the token files of step 3 still exist, use them and do not do step
   3 again:

   | State | What you do |
   |---|---|
   | The gateways have an old key. | Do steps 3 to 8. The command reports `unknown_key_id` for each lost value. An admin replaces it in step 5. |
   | The gateways have no old key, for example because step 8 is complete. | Each stored value is lost. An admin replaces each vendor key and sets each agent credential again. To find a value that you forgot, do steps 3 to 7: step 6 must give exit code 0. |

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

### 7.1 IAM (`ModelService` and `UsageExportService`)

| Code | gRPC / HTTP | Cause | Action |
|---|---|---|---|
| `model-name-invalid` | InvalidArgument / 400 | The name of a model or a vendor key breaks the name rules, or it is the reserved name `scripted`. | Use a different name. |
| `model-limit-exceeded` | FailedPrecondition / 409 | The owner scope has the maximum number of models (`models.max_models`, default 200). | Delete a model, or increase the limit. |
| `model-credential-limit-exceeded` | FailedPrecondition / 409 | The owner scope has the maximum number of vendor keys (`models.max_model_credentials`, default 50). | Delete a vendor key, or increase the limit. |
| `model-duplicate-name` | AlreadyExists / 409 | A name with the same letters (letter case ignored) exists. | Use a different name. |
| `model-credential-in-use` | FailedPrecondition / 409 | A model uses the vendor key, so IAM refuses the delete. | Delete or change the models that use the key first. |
| `model-credential-changed` | Aborted / 409 | The vendor key changed after the caller read it. Only `ResealModelCredential` sends this code (section 5). | Run the command again. |
| `model-credential-not-found` | NotFound / 404 | The vendor key does not exist in the scope. | Check the scope and the name of the key. |
| `model-base-url-invalid` | InvalidArgument / 400 | The base URL breaks the URL rules. An `openai_compatible` key needs a base URL. A change of the provider or the base URL needs a new secret. | Correct the URL. To change the URL or the provider, use `ReplaceModelCredentialSecret`. |
| `model-credential-source-unsupported` | InvalidArgument / 400 | The secret source is not supported. Only a sealed value is supported. | Send the secret as a value. |
| `model-secret-too-large` | InvalidArgument / 400 | The secret is longer than 8192 bytes. | Check the secret. |
| `model-grant-invalid` | InvalidArgument / 400 | The grantee is not valid for the model. For example, a team model to a project of another team, or a grant of a project model. | Grant the model to a valid team or project. |
| `model-grant-limit-exceeded` | FailedPrecondition / 409 | The organization has the maximum number of model grants (`models.max_model_grants`, default 1000). | Delete a grant, or increase the limit. |
| `model-credential-scope-mismatch` | InvalidArgument / 400 | The vendor key is not in the scope of the model. | Use a key of the same scope as the model. |
| `model-field-invalid` | InvalidArgument / 400 | A field is not valid. The metadata `field` names the field. | Correct the field. For example, `max_output_tokens` is 1 to 128000. |
| `usage-export-endpoint-invalid` | InvalidArgument | The endpoint of a usage export target breaks the URL rules, or it ends in the OTLP path. | Correct the endpoint. Remove `/api/public/otel` or `/v1/traces`: the gateway adds the path. |
| `usage-export-field-invalid` | InvalidArgument | The backend, the public key, the state or the secret is not valid. At a reseal, the blob is not valid (`sealed_blob`). The metadata `field` names the field. | Correct the field. |
| `usage-export-secret-required` | FailedPrecondition | A new target, or another kind, endpoint or public key, with no secret. | Send the secret again. |
| `usage-export-target-changed` | Aborted | The target changed after the caller read it. Only `ResealUsageExportTarget` sends this code (section 5). | Run the command again. |
| `usage-export-target-not-found` | NotFound | The organization has no target. Only `ResealUsageExportTarget` sends this code. | No action. Somebody deleted the target. |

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

The reseal calls `ListResealCandidates` and `ResealModelCredential` need the action
`ResealModelCredentials` at Root. The list gives the sealed blobs of all organizations. The write
replaces a blob. These two roles have the action:

- `model_credential_resealer`, only at Root. Give it only to the account of a rotation (section 5),
- `platform_admin`.

A custom Cedar policy can also give this action to a caller. Each reseal writes one audit entry
with the action `ResealModelCredential`.

The two reseal calls of the usage export targets need the action `ResealUsageExportTargets` at Root.
Only the role `usage_export_resealer` (only at Root) and `platform_admin` have it. The rights of the
target itself are in `RUNBOOK-gateway-usage.md`, "Set an export target".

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
| `paigasus-gateway-console` | `0.6.0` or later | There are no Models pages. |
| `paigasus-iam` | `0.9.0` or later | A normal member cannot read the models. The console cannot read the grants that a level gave. |
| `paigasus-gateway` | `0.7.0` or later | There is no "Test" button. |

The supported API of a model (`api_support`) needs these versions, in this deploy order: IAM `0.10.0`,
the gateway `0.8.0`, the gateway console `0.7.0`. Agents need the agent host `0.9.0` to use an
OpenAI-family model. For a model with `api_support` `responses`, they need the agent host `0.10.0`.

### 12.1 The pages

A team and a project have a tab with the name "Models". An organization has the entry "Models" in
the side menu.

| Level | Path |
|---|---|
| Organization | `/gateway/orgs/<org>/models` |
| Team | `/gateway/orgs/<org>/teams/<team>/models` |
| Project | `/gateway/orgs/<org>/projects/<project>/models` |

Each Models page has these sections:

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

**The usage rights.** IAM has two read actions for the usage records of the gateway.

| Action | Roles | Gives |
|---|---|---|
| `ReadUsage` | `org_admin`, `team_admin`, `project_admin`, in their scope. `platform_admin` everywhere | All records of the scope |
| `ReadOwnUsage` | `org_member`, in its organization. `platform_admin` everywhere | The records of the caller only |

The gateway uses these actions for its usage reads (SMA-1158, see
[`RUNBOOK-gateway-usage.md`](./RUNBOOK-gateway-usage.md), section "Read usage"). A rollback of IAM
does not remove the actions from the stored policies.

On an archived level, or below one, the page shows the lists with no controls. A person with the
restore right of that level still sees the list of keys.

### 12.3 Add a key, a model and a grant

1. Open the Models page of the level.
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

**Ask for usage in chat streams.** The model form has this checkbox for a key of the OpenAI family.
It is off by default. A person who can manage the models of the level can turn it on and off.

A chat stream gives no token numbers when the client does not ask for them. The gateway then
estimates the numbers. With the setting on, the gateway asks the server:

- It adds `stream_options.include_usage: true` to the request to the server. It does this only for a
  chat completions stream, and only when usage capture or `[limits]` is on.
- It removes the usage record from the answer. The usage record has an empty `choices` list and a
  `usage` object. A server can also send `"usage":null` in each other record. The gateway does not
  remove that.
- The setting wins over the client. When the client sends `include_usage: false`, the gateway sets
  it to `true` and removes the usage record. It does the same for each other value that is not
  `true`, and for a `stream_options` that is not an object. It then replaces that value.
- It changes nothing when the client sends `include_usage: true`. The client gets the usage record.
- It answers 400 (`invalid-request-body`) when `stream`, `stream_options` or `include_usage` is
  there twice, or in another letter case. The gateway cannot know which value the server reads.
- It does not remove a record that has choices. If a server puts the numbers into its last record
  with choices, the client gets them.

**When to turn it on.** The server must accept the option, and the estimate must not be good enough
for you.

**Test it first.** Send a message to the model in the playground. The playground always sends the
option. So an answer in the playground shows that the server accepts it.

**What a refusal looks like.** Chat streams of the model fail with the error of the server, usually
status 400. The log line "chat completion proxied" of such a call has `usage_asked=true`. With
`[usage] enabled = true`, the stored record has `usage_asked` too. There is no automatic second
request without the option. Turn the setting off. The change applies after 30 s
at the latest. If IAM does not answer, the gateway can use the old setting for 300 s (section 1.1).

**The token budget** of `[limits]` then charges the total that the server reports. This number can
be higher or lower than the estimate. A client that leaves before the end of a stream gives an
estimate, because the usage record comes last.

**Deploy order:** IAM, then the gateway, then the console. The release pull request of each service
gives its version.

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

An administrator gives the roles of section 12.2 in IAM, not on a Models page. A person also needs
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

