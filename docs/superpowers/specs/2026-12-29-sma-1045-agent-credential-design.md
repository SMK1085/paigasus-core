# SMA-1045: a sealed credential for each external agent

- **Date:** 2026-12-29
- **Issue:** SMA-1045
- **Decided by:** ADR-0034, and `2026-12-28-sma-1038-external-agents-design.md` ("part 1"), section 9
- **Pattern:** SMA-986 (sealed model credentials), SMA-994 (reseal)
- **State of the code:** read at `3d17dba57`. PR #768 (SMA-1043) was open at that time.

Marks: **[ADR]** is decided in ADR-0034 or part 1. **[Read]** is a fact read in the source; nobody
ran the code. **[Call]** is a decision of this document, open for correction.

## 1. Problem and intent

The gateway calls a registered external agent with no credential. Only the network protects the
agent. Each person or program that can reach the agent can call it, with no permission check and no
record. An admin must be able to give an agent a bearer credential that only the gateway can read.

## 2. Goals, non-goals, anti-goals

**Goals**

- An admin sets, replaces and removes one bearer credential for each external agent.
- The agent host stores only a sealed blob, and it cannot open the blob.
- The gateway sends the credential to the registered URL of that agent only.
- A rotation of the gateway key covers these blobs, with one proof before the old key goes away.

**Non-goals:** OAuth client credentials, a signed request, mTLS, a credential that the client sends,
the layer in the agent that checks the credential (SMA-1046), the credential vault of the agent host,
the stored credential result (SMA-1047), the OBO token (part 2).

**Anti-goals** (the work is a failure if one of these occurs)

- The gateway calls an agent without the credential, when its route says that a credential is stored.
- A person who can change a URL can make the gateway send the old credential to the new URL.
- An operator removes the old gateway key while an agent blob still needs it, and the command said
  that nothing remains.

## 3. Decisions

| # | Question | Decision | Mark |
|---|---|---|---|
| D1 | Seal type | A second HPKE `INFO` and a type tag as the first field of the context | [ADR] |
| D2 | Context | Type tag, org, agent id, `credential_generation`, full URL | [ADR] |
| D3 | URL change | It removes the credential. The update must say what happens to it. | [ADR] |
| D4 | Archive | It removes the blob | [ADR] |
| D5 | Rights to set and clear | `ManageExternalAgents` on the org | [ADR] |
| D6 | Failure to open | 502, a metric, an alert, and no call to the agent | [ADR] |
| D7 | Header | `Authorization: Bearer`. The OBO token uses `paigasus-delegation`, so the two never meet. | [ADR], part 2, 7.2 |
| D8 | Reseal command | The existing command `model-credentials reseal` also does the agent blobs. Exit 0 needs the two lists to be empty, or the explicit option `--no-agent-host`. | [Call], 8.1 |
| D9 | Right to reseal | A new action `ResealAgentCredentials` at Root, a new role `agent_credential_resealer`, and a token of its own | [Call], 8.2 |
| D10 | Capability | A new `agents.external.credential`, only when the public key file is set | [Call], 5.5 |
| D11 | Open in the gateway | On each call, with no cache of the clear value | [Call], 7.2 |
| D12 | Echo by the agent | The gateway does not search the event stream for the credential | [Call], 7.5 |
| D13 | Delivery | Four PRs | [Call], 12 |
| D14 | Old gateways | The agent host hides an agent with a credential from a gateway that does not know credentials | [Call], 5.2 and 9 |

## 4. The seal library

`paigasus-model-seal` hard-codes `INFO` and the type `CredentialAad` **[Read]**. The change:

- A sealed trait `SealContext` with `const INFO: &'static [u8]` and `fn encode(&self) -> Vec<u8>`.
  The two types of the crate are the only implementations. The functions `seal` and `open` for model
  credentials keep their signatures, because the gateway uses them as function values **[Read]**. The
  shared code is internal, and the agent type gets functions of its own.
- The error texts of the crate say "model credential" today **[Read]**. They become neutral.
- `CredentialAad` keeps its `INFO` (`paigasus/model-credential/v1`) and its exact bytes. Existing
  blobs must open. A test with a fixed blob made before the change proves it.
- `AgentCredentialAad { org: Uuid, agent_id: Uuid, generation: i64, url: &str }` has the `INFO`
  `paigasus/agent-credential/v1`. Its first encoded field is the tag `agent-credential`. The fields
  use the length prefix of the existing encoding.
- The blob format, the version byte and the key id do not change. `blob_key_id` works for both.
- Tests: each type opens as itself. Neither opens as the other, in the two directions. A change of
  each single context field stops the open.

## 5. The agent host

### 5.1 Storage

Migration `m0017` adds to `agent_external`:

- `credential_blob bytea NULL`, with a check on its length (58 to 4153 bytes)
- `credential_generation bigint NOT NULL DEFAULT 0`

Rules:

- The generation increases with each write of a blob: set, replace and reseal. A removal keeps the
  number. So a normal write never uses a number two times for one agent, and an old blob does not open
  after a later write of a blob.
- This is no protection against a person who can write in the database. That person can put back an old
  blob with its old generation and URL, also after a removal, and the gateway opens it. The generation
  is in the same database, so it cannot stop this. The blob still opens only for the same agent and the
  same URL. A removal is not a revocation: to revoke a credential, revoke it at the agent.
- An archive sets the blob to `NULL` in its transaction. A disable keeps the blob.
- `m0017` changes the lists that name the last migration: `REQUIRED_MIGRATION` in
  `paigasus-egress-core`, the counts in the schema tests, and the rollback text in the README. A
  rollback of `m0017` loses the credentials. The README says it.
- The rollback also deletes the change rows with the three new actions. An older agent host does not
  know these words, and one unknown word makes the complete change list of an agent fail **[Read]**.

### 5.2 The contract

In `agents.proto`. Each change is an addition, so the `buf` breaking check passes.

```proto
// A request carries it. No response returns it.
message AgentCredentialSecret { string bearer = 1; }

message SetExternalAgentCredentialRequest {
  string agent_prn = 1;
  int64 version = 2;                       // necessary
  AgentCredentialSecret credential = 3;
}
message ClearExternalAgentCredentialRequest {
  string agent_prn = 1;
  int64 version = 2;                       // necessary
}
```

| Message | New field |
|---|---|
| `RegisterExternalAgentRequest` | `optional AgentCredentialSecret credential = 11` |
| `UpdateExternalAgentRequest` | `oneof credential_change { AgentCredentialSecret new_credential = 10; bool remove_credential = 11; }` |
| `ExternalAgent` | `bool credential_set = 19` |
| `AgentRoute` | `SealedAgentCredential sealed_credential = 10`, with `bytes blob = 1` and `int64 generation = 2` |
| `ListAgentRoutesRequest` | `bool accepts_sealed_credentials = 2` |
| `AgentChangeAction` | `SET_CREDENTIAL = 6`, `CLEAR_CREDENTIAL = 7`, `RESEAL_CREDENTIAL = 8` |

- **`accepts_sealed_credentials`.** When it is false, the host leaves out each agent that has a blob
  and counts it in the existing metric for skipped routes. So an old gateway answers 404 for this
  agent after its next load of the routes. The gateway sends true from PR 3 on. In PR 2 it sends
  false, because it cannot send a credential yet.
- **A write of a credential reaches the gateway with a delay.** The gateway keeps the routes for 30 s,
  and for at most 300 s when it cannot load them. This is the rule for each change of an agent
  (ADR-0034). So after a set, calls can go out with no credential for this time, as they did before
  the set. After a replacement or a removal, calls can use the old credential for this time, at the
  old URL only. An agent that is registered with its credential has no such time.
- The runbook of PR 3 says what an operator does: keep the old credential valid at the agent until
  the time is over, and let the agent refuse calls with no credential.
- `AgentCredentialSecret`, `SealedAgentCredential` and the reseal messages get a `Debug` that shows no
  value and no blob, as `CredentialSecret` has.
- `credential_set` is visible to each reader of the agent. It is not a secret.
- REST: `PUT /v1/external-agents/{agent}/credential` with `{version, credential}`, and `DELETE` on
  the same path with the necessary query parameter `version`. The register body gets `credential`. The
  update body gets `credential` (a string sets it, `null` removes it, absent says nothing). The
  answers get `credential_set`. The bodies get a `Debug` that shows no value.
- A body that serde refuses must not echo the value. The JSON extractor of today drops the serde text
  **[Read]**. A test proves it: it sends a canary as a wrong type and in an
  unknown field, and searches the answer and the log.

### 5.3 The rules of a write

**The value.** 1 to 4096 bytes, each byte from `0x21` to `0x7E`. So a space, a line end and the
prefix `Bearer ` are refused with `invalid-agent-field` and the field `credential`. The host does not
trim. The console trims a pasted value.

**Set and replace.** The caller must send `version`. If another admin changed the URL after the page
was loaded, the write is refused with `agent-version-mismatch`. So a credential never goes to a URL
that the admin did not see. This is the reason why `version` is necessary here.

**Clear** also needs `version`: a clear lets calls go out with no credential, and it must not remove
a credential that another admin set a moment ago. With no stored credential, it changes nothing and
writes no change record. Set and clear on an archived agent give `agent-archived`.

**Update with a URL change.** "Change" compares the stored form of the URL, as today **[Read]**.

| Credential stored | URL changes | The request says | Result |
|---|---|---|---|
| yes | yes | nothing | Refused: `agent-credential-decision-required` |
| yes | yes | new credential | New URL, new blob, in one transaction |
| yes | yes | remove | New URL, no blob |
| no | yes | nothing or remove | New URL, no blob |
| no | yes | new credential | New URL, new blob |
| any | no, but the request holds a `url` | new credential or remove | Accepted as set or clear. The console compares the typed text, and the host compares the parsed form. So a different letter case can look like a change. |
| any | the request holds no `url` | new credential or remove | Refused: `invalid-agent-field`, field `credential`. The two RPCs do this. |

`remove_credential = false` is the same as "nothing".

**Effect on the numbers**

| Write | `version` | `route_generation` | `credential_generation` |
|---|---|---|---|
| Set, replace | +1 | +1 | +1 |
| Clear | +1 | +1 | no change |
| Register with a credential | 1 | 1 | 1 |
| URL change with a new credential | +1 | +1 | +1 |
| URL change with no credential after it | +1 | +1 | no change |
| Archive | no change, as today | no change, as today | no change |
| Reseal | no change | no change | +1 |

A new `route_generation` ends the open streams of the agent after SMA-1043 (part 1, 7.3). That is
correct for a new or removed credential. #768 compares only the agent id and `route_generation`, not
the complete route **[Read in the diff]**. A reseal does not change the credential, so it must not end
a stream, and it must not make the open form of an admin stale.

### 5.4 Where the seal runs

- A port `AgentCredentialSealer` in the application layer: `seal(aad, secret)` and
  `recipient_key_id()`. The adapter `FileSealer` reads the file again on each call, as in IAM
  **[Read]**, so a new gateway key needs no restart. With no setting, `UnconfiguredSealer` refuses.
- The repository never gets the clear value. The application service reads the record, seals with
  `credential_generation + 1` and the stored form of the URL, and calls the repository with the blob,
  the expected `version` and the expected `credential_generation`. The repository checks the two
  numbers under its row lock.
- If only `credential_generation` is different, a reseal ran in between. The service reads and seals
  again, at most 3 times. Then it answers `agent-credential-changed`. The check of the key id in the
  next point has its own limit of 3. So one write seals at most 9 times.
- Directly before the write, the service reads the key id of the public key file again. If it is not
  the key of the blob, the service seals again. A very small time window stays. The runbook closes it:
  no old pod of the agent host may run (8.4).
- The application holds the clear value as `Zeroizing<String>`, and its `Debug` shows no value. The
  buffers of the HTTP, JSON and protobuf layers are not cleared. This is the same as for each other
  secret that the agent host receives.
- The setting: `[external_agents] recipient_public_key_file`, an absolute path **[ADR]**. A file that
  is missing at the start does not stop the start: hosted agents do not need it. The write then
  fails, and the log names the path and the kind of the error.

### 5.5 Capability and errors

- `CAPABILITY_AGENTS_EXTERNAL_CREDENTIAL = 22` (20 and 21 belong to SMA-1121 and SMA-1120), wire name `agents.external.credential`. The host
  reports it when the setting is present. Without it, a new console with an old agent host would send
  a credential in a field that the host ignores, and the agent would be registered with no credential
  and no error.

| Reason | Status | When |
|---|---|---|
| `agent-credential-decision-required` | 400 | The table of 5.3 |
| `agent-credential-not-configured` | 400 (`FAILED_PRECONDITION`) | No public key setting |
| `agent-credential-sealing-failed` | 503 | The key file cannot be used, or the seal failed |
| `agent-credential-changed` | 409 (`ABORTED`) | Reseal: the generation or the key id is different. Set: 3 tries failed (5.4). |

The numbers come after the ones of #768. Clear needs no key, so it works with no setting.

### 5.6 The change record and the logs

- The three actions of 5.2. An update that also changes the credential stays one `update` row, with
  `credential` in `changed_fields`. The same rule applies to a registration with a credential.
- A row holds no value, no blob and no key id **[ADR]**. A reseal row holds the principal of the
  operator, so an admin can see why nothing else changed.
- The log line of a write holds the action and the numbers, as today.

### 5.7 The proof that the host cannot open a blob

- In the write tests of the crate, the host gets public keys only. A test that opens a stored blob
  holds the private key in a separate object, which the host never gets.
- A source test fails when `src/` of the agent host uses `KeyRing` or an open function of
  `paigasus_model_seal`. The credential vault has a different type with the name `KeyRing`, which is
  permitted.
  A cargo feature cannot give this proof: a workspace build unites the features of all crates. The
  test compares text, so an alias can go around it. The real protection is that the agent host never
  gets a private key.

## 6. The chart and the console

### 6.1 The chart

`agentHost.externalAgents.recipientPublicKeySecret` and `secretVersion`, both empty by default. The
form is that of `iam.modelCredentials`: the key `public-key`, a mount with no `subPath`, a checksum
annotation, and the variable `AGENT_HOST_EXTERNAL_AGENTS__RECIPIENT_PUBLIC_KEY_FILE`.

**It does not follow the value of IAM automatically [Call].** An older agent host image refuses an
unknown setting **[Read]**, so an automatic value could stop its start. The reseal command finds two
different keys (8.3). A default render does not change.

### 6.2 `agents-console`

- **Register page:** an optional password field "Credential".
- **Detail page:** a row "Credential: set" or "not set". With the manage right: "Set" or "Replace",
  and "Remove" with a confirm dialog that says that the agent then gets calls with no credential.
- **Edit page:** when a credential is set and the admin changes the URL, the form shows a necessary
  choice with no default: "Enter a new credential" or "Remove the credential". It says that the
  stored credential does not move to a new URL.
- With an `http://` URL, a hint says that the credential goes over the network with no encryption.
- With no capability of 5.5, the field does not show, and the page says that the operator did not set
  up credentials. "Remove" stays available when a credential is set.
- The secret input follows `key-form.tsx` of the gateway console **[Read]**, except for
  `autoComplete`: it exists only after hydration, it is uncontrolled, it has no value from the server,
  and the submit handler empties it. It has `autoComplete="new-password"` and not the `off` of that
  file, because a browser ignores `off` on a password field and can fill a saved password. No result,
  log line or URL holds the value.
- After a failed save, the credential field is empty and the other fields keep their values. The page
  says that the credential must be entered again.

## 7. The gateway

### 7.1 The route

- `source.rs` maps `sealed_credential` to `Option<SealedAgentCredential { blob, generation }>`. Its
  `Debug` shows no blob.
- **Absent and wrong are different.** A message that is present with an empty or short blob is a
  credential that does not open. It is never "no credential". It affects that agent only and does not
  make the complete answer wrong.
- The context uses the URL of the route exactly as it was received.

### 7.2 The open

- A port `AgentCredentialOpener` in the application layer. Its adapter shares the `KeyRing` with the
  model resolver through an `Arc`. Today the ring is only in the model resolver (ruling F13)
  **[Read]**. The comment there gets the second user.
- The gateway opens the blob on each call and drops the clear value after the request is built. A
  cache is not necessary: one X25519 operation is small compared with a run of an agent, and the clear
  value then stays in memory for the shortest time.
- The order in a run: decision, parse of the body, **open**, stream slot (#768), call. So a blob that
  does not open takes no slot, and a caller with no right cannot start an open.

### 7.3 The call

- `AgentClients::start` gets `Option<&AgentBearer>` and sets one `Authorization` header, marked
  sensitive. No other place in the gateway reads the value.
- The existing rules stay: no redirect, no proxy, a new connection for each call, no second try, the
  address rule. So the header goes to the registered URL only.
- The credential also goes over plain `http` inside a private target **[ADR]** (part 1, 8.6).
- The header of the caller is never copied. A test sends `Authorization` from the client and asserts
  that the agent sees only its own credential, or none.

### 7.4 Errors, metric and alert

| Case | Answer | `outcome` |
|---|---|---|
| The blob does not open | 502 `agent-credential-unavailable` (new) | `credential_unavailable` (new) |
| The agent answers 401 or 403 | 502 `agent-credential-refused` (exists) | `credential` (exists) |

- The text of the second one must name the authentication at the agent, and be correct for an agent
  with no credential too: "The agent refused the authentication of the gateway."
- `gateway_agent_credential_open_failures_total{reason}` with the reasons `unknown_key_id`,
  `aad_mismatch`, `format`, `internal`, all primed at zero.
- An alert `GatewayAgentCredentialOpenFailure` on each increase, with a runbook section. The log line
  holds the org, the agent id and the reason. For `unknown_key_id` it also holds the key id.

### 7.5 An agent that repeats its credential

An agent knows its own credential, and it can write it into an event. The gateway does not search for
it. Reasons: a search for exact bytes misses each encoded or split form, so it gives a promise that
is not true, and it must hold back bytes of a live stream. The guide says: an agent must not put its
request headers into a prompt or an event. This is a known limit in threat T16 of part 1. The body of
an agent answer that is not 200 is never read **[Read]**.

### 7.6 No credential outside a run

The health probe and the detection probe never send the credential (part 1, 10.1 and 10.3). Only a
real call sends it.

## 8. The rotation

### 8.1 One command

`paigasus-gateway model-credentials reseal` first does the model credentials in IAM, then the agent
credentials in the agent host. It gets two new arguments: `--agent-host-credential-file` and
`--no-agent-host`. Both credential files can be `-` (standard input). Then standard input holds two
lines in any order, `iam <token>` and `agent-host <token>`. With one `-`, it holds only the token.

Alternatives: a second command `agent-credentials reseal` is simpler to build, but an operator who
forgets it gets exit 0 from the first command and then removes the key that the agents still need.
That is the third anti-goal. For the same reason, no option skips an agent host that is
configured.

- The agent part runs when `[agents.host]` is set, also with `[agents] enabled = false`.
- With no `[agents.host]`, the command does the model part and then gives exit 2. The text says that
  nobody checked the agent credentials. **Exit 0 then needs the option `--no-agent-host`**, with which
  the operator says that no agent host exists. The option together with `[agents.host]` is a bad
  argument.
- An agent host that answers `UNIMPLEMENTED` stops the command with exit 2, and the text says to
  update the agent host. The command cannot tell an old agent host from a wrong address.
- The exit codes: 0 the last lists are both empty, 1 bad arguments or settings, 2 stopped or not
  checked, 3 credentials remain. An agent host that does not answer is exit 2. A stop in one part does not prevent the other part. Exit 2 has priority over 3.
- The summary has one block for each store. `--dry-run` applies to both.
- Structure: the loop, the cursor check, the recipient check and the summary become generic over the
  store. The two stores implement one port, and each brings its own context and row name.

### 8.2 The RPCs and the right

In `ExternalAgentService`:

- `ListExternalAgentCredentialsToReseal(cursor, limit)`: the rows whose first 9 bytes (version
  and key id) are not those of the current public key, over all orgs, with the disabled agents, with `recipient_key_id`. Each row has the agent PRN, the
  URL, the generation and the blob. Page size 50, maximum 100.
- `ResealExternalAgentCredential(agent_prn, expected_generation, expected_key_id, sealed_blob)`. The
  host checks the length, and that the key id of the new blob is the current one. It writes only when
  the stored generation and key id are the expected ones. Else `agent-credential-changed`.

**The right is a new action, `ResealAgentCredentials` at Root [Call].** The first draft used
`ResealModelCredentials` again. That was wrong: the operator token goes to the agent host. With the
model right in it, a compromised agent host could replace the vendor keys of all orgs during the run.
Part 1 gives the same reason for the separate credential of the link (6.2).

- A new role `agent_credential_resealer` holds only this action. `platform_admin` gets the action
  too. IAM gets the next policy revision.
- The command reads a second token, from `--agent-host-credential-file`. Two equal tokens are refused.
  The two tokens belong to **two service accounts**, because the roles belong to the account and not to
  the token. The command cannot check that. The runbook does.
- A missing grant gives exit 2, so an operator cannot forget it silently.
- **The check at Root is new code in the agent host.** The functions of today ask about an org, and
  `authorize_org` refuses a key whose scope is a different org **[Read]**. The new function asks IAM
  about the Root node and does not use the key scope rule.

They have no REST route: only the command uses them.

### 8.3 The checks

- The recipient key id of the agent host must be equal to `--to-key-id`. Else the command stops: a new
  credential would still be sealed to the old key.
- With no public key setting, the host answers with an empty `recipient_key_id`, and each blob is a
  row. With no rows, the part is complete, because the host refuses each credential write. With rows,
  the command stops and names the setting.
- The gateway opens the blob, seals it with `generation + 1`, opens its own result as a check, and
  then writes it.
- The second token lives for one run, as the first one does (step 7 of the runbook).

### 8.4 The runbook

`RUNBOOK-model-credentials.md`, section 5:

- "Before you start": the agent host release, and which gateway must run the command.
- Step 2 also gives the new public key to the agent host. The checks: the new id in the output of a
  dry run, and no old pod of the agent host that still runs, as the runbook asks for IAM.
- Step 3 and step 7 make and remove two service accounts.
- Steps 4 to 6 show the two blocks of the output, and what to do with a failed agent credential: an
  admin sets it again.
- **Step 8 needs exit code 0.** Exit code 0 now covers the agent credentials. No extra wait is
  necessary: each gateway restarts in step 8 and loads its routes again.
- The backup rule covers the database of the agent host too.

`RUNBOOK-external-agents.md`: how to set a credential, the two 502 answers, the alert, the limit of
7.5, and the rollout order.

## 9. Rollout and version skew

Order: IAM, agent host, gateway, then the setting for the public key, then the console.

| Case | Result |
|---|---|
| New agent host, old gateway | The host leaves out the agents with a credential (5.2). The old gateway answers 404 for them. |
| Old agent host, new gateway | No field, no credential. As today. |
| Old agent host, new console | No capability, so no field on the page. |
| Rollback of the gateway | The same: 404 for the agents with a credential. The runbook says so. |
| New agent host, old IAM | IAM does not know the new action. Only the reseal fails, with exit 2. |
| Rollback of the agent host | Not possible without the manual rollback of `m0017`, as for each migration. |

## 10. Threats

| Threat | Control | What remains |
|---|---|---|
| A stolen database of the agent host | Blobs only. The private key is in the gateway. | An attacker with the database and an old private key reads the values. |
| An attacker writes to the database | The context binds org, agent, URL and generation. A moved blob does not open. | The attacker knows the public key and can store a value of their own with a matching URL. The gateway then sends that value and not the stored one. |
| An admin changes the URL to steal the credential | The change removes it (5.3). | None through the API. |
| A compromised agent host during a reseal | Its token has only the agent right (8.2). | It can replace agent blobs. It can do that without the token too. |
| A holder of the reseal role | The write checks key id and generation. | They can replace a credential with a different value. They cannot read one. |
| A caller gets the credential through an error | Fixed texts. The answer body of a failure is not read. | 7.5. |

## 11. Tests for the acceptance criteria

| Criterion | Test |
|---|---|
| 1. The agent gets the bearer | `agent_ag_ui.rs`: a test agent that refuses each call without the value. Also `agent_ag_ui_helikon.rs`, a test of a different session with a real Helikon agent: keep its case with no credential, add the case with a sealed credential and a complete run. |
| 2. The canary is nowhere | Both services: each RPC and REST answer, stdout and stderr, the change rows, the text of `/metrics`. Console: the needle search of the e2e tests. |
| 3. No cross open | Section 4 |
| 4. No credential works as before | The existing header list test stays unchanged for such an agent. |
| 5. An unknown key id | 502, the counter, and the test agent sees no call. A `promtool` test for the alert. |
| 6. A 401 of the agent | The existing test, with the new text |
| 7. The host cannot open | 5.7 |
| 8. A copied or old blob | Replaced by D3. Tests: each row of the table in 5.3, a path-only change, a blob copied to a second agent, and a blob of an earlier generation. |

More tests:

- A reseal during a set, in each order. A reseal during an open stream does not end the stream.
- A reseal does not change `version` and `route_generation`.
- A route request with and without `accepts_sealed_credentials`.
- The reseal list holds a disabled agent and a blob with a different version byte.
- The command with each store failing alone, with no `[agents.host]`, and with `--no-agent-host`.
- The Root check with a real IAM: a key with the scope of one org and the new role is permitted, and
  an `org_admin` is refused.

## 12. Delivery

1. **PR 1:** IAM: the action, the role and the policy revision.
2. **PR 2:** the library, the contract, the agent host, the chart.
3. **PR 3:** the gateway, the command, the alert, the runbooks. It starts from `main` after #768 and
   after the Helikon test.
4. **PR 4:** the console. It starts from `main` after #783 and #765.

PR 1 and PR 2 can start now. A release between two of these PRs is safe: an agent with a credential
is then not reachable after the next load of the routes (5.2), and the gateway does not call it without
the credential from then on.

## 13. Not verified

- The time of one open operation (7.2) is not measured.
- #768 and #783 can still change before they are merged.

## 14. Corrections after the approval

The planning found these points. They do not change the design.

- The capability name has no hyphen, because the code of the registry permits none.
- The gateway in PR 2 sends `accepts_sealed_credentials = false`, and PR 3 sets it to true.
- The source test of 5.7 looks only at names of `paigasus_model_seal`.
- **PR 3 must raise the decode limit of the gateway client.** By calculation, 500 routes with the
  longest values and blobs need more than the 4 MiB of the default.
- The Root check with a real IAM is in PR 1. The test "a reseal does not end an open stream" is in
  PR 3, because it needs #768.
- The reseal RPCs ask at the Root node only. IAM refuses the same question at an archived org.
- The review of PR 1 found that "never called without the credential" was wrong for the time in which
  the gateway still has the old route (30 s, or 300 s). The text of 2, 5.2 and 12 now says this. The
  limits are the ones of ADR-0034 for each change of an agent.

- **Both tokens of the reseal command can come from standard input** (Sven, 2026-12-30). The first text
  permitted this for one file only. The gateway image has no shell, so the second token would then need
  a Secret in the cluster. The labels prevent that a token goes to the wrong service.
- **Step 8 of the runbook has a wait of 300 s after the last empty list** (plan of PR 3, item G11).
  Section 8.4 says that no extra wait is necessary, because step 8 restarts each gateway. The runbook
  keeps the wait, because the request for PR 3 asked to keep it. The cost is five minutes in a
  rotation.

## 15. Left to the builder

The names of private types, the SQL, the layout of the console section, the exact texts, and the
numbers of the error reasons.
