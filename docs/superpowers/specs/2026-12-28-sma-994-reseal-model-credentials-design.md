# SMA-994: reseal the model credentials after a gateway key rotation

- **Issue:** SMA-994, "BYOK: reseal command for a gateway key rotation"
- **Date:** 2026-12-28
- **Status:** approved by Sven (Gate 1, 2026-12-28), adversarial challenge applied
- **Follows:** SMA-986 (`2026-12-21-sma-986-byok-org-models-design.md`, § 5.4 and § 11)

Labels in this document: **[Sven]** is a decision by Sven. **[Call]** is a decision by the author,
open to correction.

## 1. Problem

IAM seals each vendor key to the public key of the gateways. When the operator rotates the gateway
key pair, the stored blobs stay sealed to the old key. IAM cannot open them. So today the operator
must keep the old private key for an unlimited time, or ask every admin to enter their vendor keys
again (`docs/ops/RUNBOOK-model-credentials.md`, section 5, step 3).

## 2. Goals, non-goals and anti-goals

**Goals**

- G1. One operator command seals every stored model credential to the new key.
- G2. The operator can prove that no stored blob needs the old key, before they remove it.
- G3. Model calls continue to work during the run.
- G4. The operator can stop the command and run it again at any time.
- G5. A stolen service credential of a running gateway cannot replace a vendor key.

**Non-goals**

- N1. The command does not make a key pair, does not change a Secret and does not restart a pod.
- N2. No automatic or scheduled rotation.
- N3. No reseal of the credentials of external agents (SMA-1045). SMA-1045 plans to seal them to the
  same gateway key, but they do not exist yet. See the rule in § 5.8.
- N4. No console page.
- N5. This is not a repair for a stolen private key. A person with the old private key and an old
  copy of the database can still read the vendor keys. The admins must then replace the vendor
  keys at the vendor. The runbook says this.

**Anti-goals** (each one is a failure, also when the command works)

- A1. A clear vendor key or a private key in a log, an error, an audit entry, a metric or an output.
- A2. The command reports success while a blob still needs the old key.
- A3. A reseal overwrites a vendor key that an admin replaced at the same time.

## 3. Corrections to the SMA-986 design

SMA-986 § 5.4 says that the command "reads the routes". This is not sufficient:

- `GetScopeModelRoutes` returns only the credentials that a model of the scope uses.
- `GetModelRoutes` and `GetRouteCredential` return no blob for a disabled credential.
- All three leave out archived organizations, teams and projects.
- The gateway role cannot list the organizations.

An admin can enable a disabled credential again, and can restore an archived scope. If the operator
removed the old key, those vendor keys would be lost. So this design adds a separate list call
(§ 5.2).

SMA-986 § 5.2 says that each write of the model registry sends one `iam.policy.models.changed`
event. A reseal does not send it (§ 5.4).

## 4. Approaches

**Who can reseal.** IAM cannot open a blob, so it cannot check that a new blob holds the same vendor
key. A caller with this right can replace a vendor key with a key of their own account, and can then
possibly read the prompts of an organization.

| Option | Trade-off |
|---|---|
| A. A new Root role, only for the reseal | Safe for G5. The operator makes a service account and an API key for the rotation. |
| B. Add the right to `tool_policy_reader` | No setup. Each running gateway always has the write right. |
| C. `platform_admin` only | No new role. The command needs a credential that can do everything. |

**[Sven] Option A** (2026-12-28).

**Where the reseal runs.** The command runs in the gateway binary, as SMA-986 decided. Only the
gateways have the private keys. An endpoint on the running gateway was not chosen, because it would
give each running gateway the write right (G5).

## 5. Design

### 5.1 IAM: the action and the role

- New action `ResealModelCredentials`. It is a write. It is in `REFUSED_FOR_AGENT_EGRESS`.
- New system role `model_credential_resealer`, only at Root, with only this action.
- `platform_admin` also has the action, because it has every action. No other role has it.
- `STARTER_POLICY_REVISION` goes from 16 to 17, with a doc comment.
- Both new RPCs check this action **at Root**. A check at the organization would fail for an archived
  organization, because the policy `forbid-archived-writes` refuses each write there.
- [Call] One action guards the list and the write. The list gives sealed blobs of all organizations,
  so it needs the same protection.
- [Call] A list call writes no audit entry, as the other blob reads do. Each reseal does.

### 5.2 IAM: `ListResealCandidates`

`ModelService.ListResealCandidates` returns the credentials whose blob is not sealed to the current
recipient public key of IAM.

- **Request:** `cursor`, `limit`. A limit of 0 means 50. IAM clamps the limit to 100.
- **Response:** `recipient_key_id` (8 bytes), `candidates`, `next_cursor`. The command has the private
  key of the target, so it derives the public key itself.
- **A candidate:** the credential id, the scope PRN, the provider, the base URL, the generation and
  the blob. These are the fields of the AAD. It has no name and no hint.
- It includes disabled credentials and credentials of archived scopes.
- The filter runs in SQL: the first 9 bytes of `sealed_secret` (the version and the key id) differ
  from those of the current key. So a blob with a bad header is also a candidate.
- The filter reads the header only. A damaged blob with the new key id is not a candidate.
- The order is the credential id. The cursor is the last id. So a credential that the command
  resealed, or could not reseal, does not block the next page.
- IAM reads the public key file for each call, as `FileSealer` does for each seal. The sealer port gets
  a method for the current key id. A file that IAM cannot use gives `internal`, as for a seal.
- A page of 100 candidates at the largest secret size is about 1 MB. It fits the default decode limit
  of tonic (4 MiB). A test proves it.

### 5.3 IAM: `ResealModelCredential`

- **Request:** the scope PRN, the credential id, the expected generation, the expected old blob key id
  (8 bytes) and the new blob.
- **Response:** the new generation.
- **The order:** check the action at Root, validate the new blob, begin, `lock_org`, read the row by id
  and organization, compare, write, audit, commit.
- **The validation:** the version is 1, the key id is the id of the current recipient key, and the
  size is within the limits of a sealed secret (`MAX_SECRET_BYTES` plus the header and the tag).
  Otherwise the answer is `model-field-invalid` with the field `sealed_blob`.
- **The compare-and-swap:** the stored generation and the stored blob key id must be the expected
  ones. The key id is a second check, because one generation already names one blob. On a difference
  the answer is the new reason `model-credential-changed` (gRPC `ABORTED`, HTTP 409),
  and IAM writes nothing.
- An id that does not exist, or that another scope owns, gives `model-credential-not-found`.
- An archived scope is permitted.
- **The write:** the new blob, and the generation plus 1. The generation is in the AAD, so the command
  seals with the expected generation plus 1. The provider, the base URL, the state, the name and the
  hint do not change. IAM writes from the row that it read under the lock.
- [Call] `updated_at` and `updated_by` change, as for each other write. The runbook tells the admins why.
- [Call] The generation goes up, so one generation always names one blob. An old blob that is copied
  back into the row then does not open.
- **The audit entry:** action `ResealModelCredential`, the scope PRN of the stored row as the resource, and the detail of
  a credential write plus the old and the new key id. It has no blob.

Both RPCs need the capability `iam.models`, as each other `ModelService` RPC.

Both RPCs also get an HTTP twin (rule C18 of SMA-986). Blobs are base64 and key ids are hex:

- `GET /v1/model-credentials/reseal-candidates?cursor=&limit=`
- `PUT /v1/model-credentials/{credential_id}/sealed-secret`, with the scope PRN, the expected
  generation, the expected key id and the new blob in the JSON body.

### 5.4 No change event

Each `iam.policy.>` event flushes the routes of all scopes in every gateway. One event for each
credential can cause 503 answers (runbook, section 1.1). The reseal does not need the event:

- During the run, each gateway has both private keys. A cached old blob with its old generation
  continues to open.
- A gateway loads the routes again every 30 s, and gets the new blobs then.
- Removal of the old key needs a restart, and a restart empties the cache.

### 5.5 Gateway: the command

```
paigasus-gateway model-credentials reseal --to-key-id <16 hex> --iam-credential-file <path|-> [--dry-run]
```

- The command loads the normal gateway configuration: the IAM address, the TLS settings and
  `model_credentials.private_key_files`. It opens no port and connects to IAM only.
- `--to-key-id` is required. It is the id of the new key (runbook, section 2, check 2). The command
  stops when IAM reports another recipient key, on any page. **Why:** the kubelet updates the public
  key file some time after the change of the Secret. An IAM pod that still has the old key would report
  "nothing to do", and that is A2.
- This check covers only the IAM pod that answers. The chart runs one IAM pod. With more pods, a pod
  with the old key can stay unseen. So "no IAM pod has the old key" is a hard precondition (§ 5.7).
- `--iam-credential-file` is required. The command never uses `iam.service_credential_file`, because
  that credential does not have the right. The value `-` reads the token from stdin, so
  `kubectl exec -i` works with an image that has no shell. The token is never an argument.
- The command stops before the first write when its key ring does not have the target key.
- For each candidate, the command:
  1. opens the blob with its key ring,
  2. seals the secret to the target key, with the generation plus 1,
  3. opens the new blob with its own ring and compares the result,
  4. calls `ResealModelCredential`.
- It works on one credential at a time. The clear key is in a `Zeroizing` buffer.
- `model-credential-changed` and `model-credential-not-found` are not errors. An admin replaced or
  deleted the credential.
- A blob that does not open is reported with its scope PRN, its id and its reason class. The command
  continues. Such a credential did not work before the run either, unless its key is only missing in
  this ring.
- After the last page, the command reads the full list again. The run is complete only when this second
  list is empty. This finds a credential that changed during the run.
- `--dry-run` opens each blob and writes nothing. It reports how many credentials need a reseal and
  how many do not open.
- **Output.** The summary goes to stdout: the target key id, resealed, changed, gone, failed and
  remaining, and the number of candidates for each old key id. Errors and the blobs that do not open go to
  stderr. The command does not start the logger, because the logger writes to stdout. The summary prints
  also when the command stops early. No output has a name, a hint, a URL or a key.

**The answers of IAM.** Each call has the time limit `iam.call_timeout_ms`.

| Answer | The command |
|---|---|
| `model-credential-changed`, `model-credential-not-found` | Counts it and continues. |
| `UNAVAILABLE`, `DEADLINE_EXCEEDED` | Tries the call 3 times in total, then stops with 2. |
| `model-field-invalid` for `sealed_blob` | Stops with 2. IAM has another recipient key. |
| `UNAUTHENTICATED`, `PERMISSION_DENIED`, `INTERNAL`, any other | Stops with 2. |
| `UNIMPLEMENTED` | Stops with 2. The text separates an old IAM from an IAM without `iam.models`. |

A lost answer to a write is safe. The second try gives `model-credential-changed`.

| Exit code | Meaning |
|---|---|
| 0 | The last list was empty: no stored blob names another key than the target key. With `--dry-run`: the same. It does not prove that each blob opens. |
| 1 | Bad arguments, bad configuration, or the ring does not have the target key. |
| 2 | The command stopped early because of an answer of IAM (table above). |
| 3 | The run ended and credentials remain. With `--dry-run`: credentials need a reseal. |

### 5.6 The seal library

`paigasus-model-seal` already has `seal`, `open`, `blob_key_id` and `KeyRing::ids`. It gets a public way
to make a `KeyId` from 8 bytes and from 16 hex characters, and the public key of a key in the ring.
There is no new `unsafe` code and no change of the blob format.

### 5.7 The rotation in the runbook

Section 5 of `RUNBOOK-model-credentials.md` gets the full procedure:

1. Make a new key pair. Add the new private key to every gateway. Restart each gateway. Check that the
   boot log line `model credential keys loaded` of each gateway shows both key ids.
2. Give IAM the new public key. Change `iam.modelCredentials.secretVersion`. Check that no IAM pod from
   before the change is left. An old pod would seal new vendor keys to the old key.
3. Make a **new** service account in the operator-owned organization. Issue one API key with a short
   expiry. Check that the account has no other key. Then grant `model_credential_resealer` at Root.
   Never give this role to the account of a gateway: that removes G5.
4. Run the command with `--dry-run`, and then without it.
5. For each blob that does not open: find the name with `ListModelCredentials` of the scope. Replace the
   vendor key, or delete its models and then the credential. IAM refuses both in an archived scope. So
   restore that scope first, and archive it again after the change.
6. Run the command with `--dry-run` again. Continue only with exit code 0.
7. Revoke the API key and the role grant. Archive the service account.
8. Remove the old private key from the gateways. Restart each gateway.

The runbook also gives:

- the `kubectl exec -i` example with the path of the image, `/usr/local/bin/paigasus-service`,
- the exit codes and the new error reason (section 7.1),
- the new role in the list of callers that can read sealed blobs (section 10),
- the warning of N5, and one sentence for the admins: a reseal raises the generation and changes the
  update time, but not the vendor key,
- a note on backups: a database backup from before the run needs the old private key. The operator
  decides how long to keep that key in a safe place.

### 5.8 A rule for later blob types

`--dry-run` is the proof before the operator removes the old key. So each later type of blob that is
sealed to the gateway key must join this proof. SMA-1045 is the first one. It stores its blobs in the
agent host, so it must add its own check, and the runbook must require that check before step 8. This
PR writes the rule into the docs of `paigasus-model-seal` and adds a comment to SMA-1045.

### 5.9 Other places that change

- `paigasus-iam/src/application/roles.rs`: the security comment on `authorize_grant_of` says that
  `tool_policy_reader` is the only other Root role. The rule stays correct: `GrantRole` at Root is needed
  for a grant at Root. The comment must name the new role.
- The lists of the responses that hold a sealed blob: `models.proto`, and the module docs of the gRPC and
  HTTP adapters.
- `application/models/mod.rs` and `events.rs` say that each write sends one event. `record_model_write`
  needs a form that writes only the audit entry.
- The reseal does not use `owner_of`, because it checks the action at the scope and not at Root.
- The pinned counts and lists in the tests of `action.rs`, `roles.rs` and `schema.rs`.
- `ts/apps/iam-console/app/(console)/orgs/_members/roles.ts`: a label for the role. It is not in
  `GRANTABLE_ROLES`, because that list has no Root level.

## 6. Compatibility

- The change adds two RPCs, one error reason, one action and one role. It removes nothing and has no
  database migration.
- Deploy IAM before the command is used. With an older IAM, the command gets `UNIMPLEMENTED` and stops
  with exit code 2.
- A running gateway needs no change.
- A rollback of IAM is safe for the data. An older IAM ignores the new role and refuses the two RPCs. The
  resealed blobs have the same format.

## 7. Tests

- **IAM service:** the action check at Root; a wrong generation; a wrong old key id; a blob for another
  key; a blob that is too large; another scope; a disabled credential; an archived organization, team
  and project; one audit entry with no blob; no outbox event.
- **IAM with Postgres:** the filter and the pages; a reseal and a `ReplaceModelCredentialSecret` at the
  same time, where the new vendor key always stays (A3).
- **Authorization:** `tool_policy_reader` and `org_admin` are refused for both RPCs.
- **Gateway command:** with a fake IAM: a full run; a second run that finds nothing; `--dry-run` with no
  write; a changed and a deleted credential; a blob that does not open; another recipient key on the
  first page and on a later page; a missing target key; each row of the answer table; each exit code.
- **End to end:** in the IAM tests, with Postgres and the real gRPC server: seal with key 1, rotate to key
  2, list, reseal with `paigasus-model-seal`, and open every blob with a ring that has only key 2. The
  gateway tests use a fake IAM, so they cannot prove the SQL filter and the AAD together.
- **A1:** a canary vendor key is in no output, no log line and no audit entry.

## 8. Left to the builder

The number of the error reason, the module names, the exact text of the output, and whether the
argument parser shares code with `decisions export`.
