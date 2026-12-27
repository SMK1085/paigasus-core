# SMA-994: reseal the model credentials after a gateway key rotation

- **Issue:** SMA-994, "BYOK: reseal command for a gateway key rotation"
- **Date:** 2026-12-28
- **Status:** draft, not approved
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
- N3. No reseal of the credentials of external agents (SMA-1045). That blob has its own seal context.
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

### 5.2 IAM: `ListResealCandidates`

`ModelService.ListResealCandidates` returns the credentials whose blob is not sealed to the current
recipient public key of IAM.

- **Request:** `cursor`, `limit`. A limit of 0 means 50. IAM clamps the limit to 100.
- **Response:** `recipient_public_key` (32 bytes), `candidates`, `next_cursor`.
- **A candidate:** the credential id, the scope PRN, the provider, the base URL, the generation and
  the blob. These are the fields of the AAD. It has no name and no hint.
- It includes disabled credentials and credentials of archived scopes.
- The filter runs in SQL: the first 9 bytes of `sealed_secret` (the version and the key id) differ
  from those of the current key. So a blob with a bad header is also a candidate.
- The order is the credential id. The cursor is the last id. So a credential that the command
  resealed, or could not reseal, does not block the next page.
- IAM reads the public key file for each call, as `FileSealer` does for each seal. A file that IAM
  cannot use gives `internal`, as for a seal.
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
  ones. Otherwise the answer is the new reason `model-credential-changed` (gRPC `ABORTED`, HTTP 409),
  and IAM writes nothing.
- An id that does not exist, or that another scope owns, gives `model-credential-not-found`.
- An archived scope is permitted.
- **The write:** the new blob, and the generation plus 1. The generation is in the AAD, so the command
  seals with the expected generation plus 1. The provider, the base URL, the state, the name and the
  hint do not change.
- [Call] The generation goes up, so one generation always names one blob. An old blob that is copied
  back into the row then does not open.
- **The audit entry:** action `ResealModelCredential`, the scope PRN as the resource, and the detail of
  a credential write plus the old and the new key id. It has no blob.

Both RPCs need the capability `iam.models`, as each other `ModelService` RPC.

[Call] Both RPCs also get an HTTP path, as SMA-1014 did for its RPC:
`GET /v1/model-credentials/reseal-candidates` and `PUT /v1/model-credentials/{id}/sealed-secret`.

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
  key file of each IAM pod at a different time. A pod with the old key would report "nothing to do",
  and that is A2.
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
- The output is one summary: resealed, changed, gone, failed and remaining. It has no name, hint, URL
  or key.

| Exit code | Meaning |
|---|---|
| 0 | No stored blob needs another key than the target key. With `--dry-run`: the same. |
| 1 | Bad arguments, bad configuration, or the ring does not have the target key. |
| 2 | IAM is not reachable, refused the call, is too old, or reports another recipient key. |
| 3 | The run ended and credentials remain. With `--dry-run`: credentials need a reseal. |

### 5.6 The seal library

`paigasus-model-seal` already has `seal`, `open` and `blob_key_id`. It gets two small additions: a
check that a ring has a key id, and the public key bytes for the wire. There is no new `unsafe` code
and no change of the blob format.

### 5.7 The rotation in the runbook

Section 5 of `RUNBOOK-model-credentials.md` gets the full procedure:

1. Make a new key pair. Add the new private key to every gateway. Restart each gateway.
2. Give IAM the new public key. Change `iam.modelCredentials.secretVersion` and wait until all old IAM
   pods are gone. An old pod would seal new vendor keys to the old key.
3. Make a service account with the role `model_credential_resealer` at Root, and an API key.
4. Run the command with `--dry-run`, and then without it.
5. For each credential that does not open: ask the admin to replace the vendor key, or delete it.
6. Run the command with `--dry-run` again. Continue only with exit code 0.
7. Remove the old private key from the gateways. Restart each gateway.
8. Revoke the API key and the role grant.

The runbook also gives the `kubectl exec -i` example, the exit codes, and the warning of N5. A
database backup from before the run needs the old private key, so the operator decides how long to keep
that key in a safe place.

## 6. Compatibility

- The change adds two RPCs, one error reason, one action and one role. It removes nothing and has no
  database migration.
- Deploy IAM before the command is used. With an older IAM, the command gets `UNIMPLEMENTED` and stops
  with exit code 2.
- A running gateway needs no change.

## 7. Tests

- **IAM service:** the action check at Root; a wrong generation; a wrong old key id; a blob for another
  key; a blob that is too large; another scope; a disabled credential; an archived organization, team
  and project; one audit entry with no blob; no outbox event.
- **IAM with Postgres:** the filter and the pages; a reseal and a `ReplaceModelCredentialSecret` at the
  same time, where the new vendor key always stays (A3).
- **Authorization:** `tool_policy_reader` and `org_admin` are refused for both RPCs.
- **Gateway command:** with a fake IAM: a full run; a second run that finds nothing; `--dry-run` with no
  write; a changed and a deleted credential; a blob that does not open; another recipient key on the
  first page and on a later page; a missing target key; an older IAM; each exit code.
- **End to end:** seal with key 1, rotate to key 2, reseal, and open every blob with a ring that has only
  key 2.
- **A1:** a canary vendor key is in no output, no log line and no audit entry.

## 8. Left to the builder

The number of the error reason, the module names, the exact text of the output, and whether the
argument parser shares code with `decisions export`.
