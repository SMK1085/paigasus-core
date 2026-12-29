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

- The gateway calls an agent without the credential, when a credential is stored.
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
| D8 | Reseal command | The existing command `model-credentials reseal` also does the agent blobs. Exit 0 needs the two lists to be empty. | [Call], 8.1 |
| D9 | Right to reseal | The existing action `ResealModelCredentials` at Root, and the existing role | [Call], 8.2 |
| D10 | Capability | A new `agents.external-credential`, only when the public key file is set | [Call], 5.5 |
| D11 | Open in the gateway | On each call, with no cache of the clear value | [Call], 7.2 |
| D12 | Echo by the agent | The gateway does not search the event stream for the credential | [Call], 7.5 |
| D13 | Delivery | Three PRs | [Call], 12 |

## 4. The seal library

`paigasus-model-seal` hard-codes `INFO` and the type `CredentialAad` **[Read]**. The change:

- A sealed trait `SealContext` with `const INFO: &'static [u8]` and `fn encode(&self) -> Vec<u8>`.
  `seal` and `open` become generic over it. The two types of the crate are the only implementations.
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
  number. So a number is never used two times for one agent, and an old blob never opens again.
- An archive sets the blob to `NULL` in its transaction. A disable keeps the blob.
- `m0017` changes the lists that name the last migration: `REQUIRED_MIGRATION` in
  `paigasus-egress-core`, the counts in the schema tests, and the rollback text in the README. A
  rollback of `m0017` loses the credentials. The README says it.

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
  optional int64 version = 2;              // absent: no version check, as for "disable"
}
```

| Message | New field |
|---|---|
| `RegisterExternalAgentRequest` | `optional AgentCredentialSecret credential = 11` |
| `UpdateExternalAgentRequest` | `oneof credential_change { AgentCredentialSecret new_credential = 10; bool remove_credential = 11; }` |
| `ExternalAgent` | `bool credential_set = 19` |
| `AgentRoute` | `SealedAgentCredential sealed_credential = 10`, with `bytes blob = 1` and `int64 generation = 2` |
| `AgentChangeAction` | `SET_CREDENTIAL = 6`, `CLEAR_CREDENTIAL = 7`, `RESEAL_CREDENTIAL = 8` |

- `AgentCredentialSecret` gets a `Debug` that shows no value, as `CredentialSecret` has.
- `credential_set` is visible to each reader of the agent. It is not a secret.
- REST: `PUT /v1/external-agents/{agent}/credential` with `{version, credential}`, and `DELETE` on
  the same path with an optional query parameter `version`. The register body gets `credential`. The
  update body gets `credential` (a string sets it, `null` removes it, absent says nothing). The
  answers get `credential_set`. The bodies get a `Debug` that shows no value.
- A body that serde refuses must not echo the value. A test sends a canary as a wrong type and in an
  unknown field, and searches the answer and the log.

### 5.3 The rules of a write

**The value.** 1 to 4096 bytes, each byte from `0x21` to `0x7E`. So a space, a line end and the
prefix `Bearer ` are refused with `invalid-agent-field` and the field `credential`. The host does not
trim. The console trims a pasted value.

**Set and replace.** The caller must send `version`. If another admin changed the URL after the page
was loaded, the write is refused with `agent-version-mismatch`. So a credential never goes to a URL
that the admin did not see. This is the reason why `version` is necessary here.

**Clear** with no stored credential changes nothing and writes no change record.

**Update with a URL change.** "Change" compares the stored form of the URL, as today **[Read]**.

| Credential stored | URL changes | The request says | Result |
|---|---|---|---|
| yes | yes | nothing | Refused: `agent-credential-decision-required` |
| yes | yes | new credential | New URL, new blob, in one transaction |
| yes | yes | remove | New URL, no blob |
| no | yes | nothing or remove | New URL, no blob |
| no | yes | new credential | New URL, new blob |
| any | no | new credential or remove | Refused: `invalid-agent-field`, field `credential`. The two RPCs do this. |

`remove_credential = false` is the same as "nothing".

**Effect on the numbers**

| Write | `version` | `route_generation` | `credential_generation` |
|---|---|---|---|
| Set, replace | +1 | +1 | +1 |
| Clear | +1 | +1 | no change |
| Reseal | no change | no change | +1 |

A new `route_generation` ends the open streams of the agent after SMA-1043 (part 1, 7.3). That is
correct for a new or removed credential. A reseal does not change the credential, so it must not end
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
  again, at most 3 times. Then it answers "unavailable, try again".
- The clear value is `Zeroizing<String>` from the transport to the seal, and its `Debug` shows no
  value.
- The setting: `[external_agents] recipient_public_key_file`, an absolute path **[ADR]**. A file that
  is missing at the start does not stop the start: hosted agents do not need it. The write then
  fails, and the log names the path and the kind of the error.

### 5.5 Capability and errors

- `CAPABILITY_AGENTS_EXTERNAL_CREDENTIAL = 20`, wire name `agents.external-credential`. The host
  reports it when the setting is present. Without it, a new console with an old agent host would send
  a credential in a field that the host ignores, and the agent would be registered with no credential
  and no error.

| Reason | Status | When |
|---|---|---|
| `agent-credential-decision-required` | 400 | The table of 5.3 |
| `agent-credential-not-configured` | 400 (`FAILED_PRECONDITION`) | No public key setting |
| `agent-credential-sealing-failed` | 503 | The key file cannot be used, or the seal failed |
| `agent-credential-changed` | 409 (`ABORTED`) | Reseal only: the generation or the key id is different |

The numbers come after the ones of #768. Clear needs no key, so it works with no setting.

### 5.6 The change record and the logs

- The three actions of 5.2. An update that also changes the credential stays one `update` row, with
  `credential` in `changed_fields`. The same rule applies to a registration with a credential.
- A row holds no value, no blob and no key id **[ADR]**. A reseal row holds the principal of the
  operator, so an admin can see why nothing else changed.
- The log line of a write holds the action and the numbers, as today.

### 5.7 The proof that the host cannot open a blob

- The write tests of the crate hold a public key only.
- A source test fails when `src/` of the agent host names `KeyRing` or calls `open` of the library.
  A cargo feature cannot give this proof: a workspace build unites the features of all crates.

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
- The secret input follows `key-form.tsx` of the gateway console **[Read]**: it exists only after
  hydration, it is uncontrolled, it has no value from the server, `autoComplete="off"`, and the
  submit handler empties it. No result, log line or URL holds the value.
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

## 8. The rotation

### 8.1 One command

`paigasus-gateway model-credentials reseal` first does the model credentials in IAM, then the agent
credentials in the agent host. It has the same arguments.

Alternatives: a second command `agent-credentials reseal` is simpler to build, but an operator who
forgets it gets exit 0 from the first command and then removes the key that the agents still need.
That is the third anti-goal. An option to skip the agents has the same problem, so it does not exist.

- The agent part runs when `[agents.host]` is set, also with `[agents] enabled = false`.
- With no `[agents.host]`, the output says `agent credentials: not checked, [agents.host] is not set`.
  The exit code then speaks for the model credentials only. The runbook tells the operator to run the
  command in a gateway that has the setting, if one exists.
- An agent host that answers `UNIMPLEMENTED` stops the command with exit 2, and the text says to
  update the agent host. The command cannot tell an old agent host from a wrong address.
- The exit codes keep their meaning: 0 the last lists are both empty, 1 bad arguments, 2 stopped, 3
  credentials remain. A stop in one part does not prevent the other part. Exit 2 has priority over 3.
- The summary has one block for each store. `--dry-run` applies to both.
- Structure: the loop, the cursor check, the recipient check and the summary become generic over the
  store. The two stores implement one port, and each brings its own context and row name.

### 8.2 The RPCs and the right

In `ExternalAgentService`:

- `ListExternalAgentCredentialsToReseal(cursor, limit)`: the rows whose blob has a different key id
  than the current public key, over all orgs, with `recipient_key_id`. Each row has the agent PRN, the
  URL, the generation and the blob. Page size 50, maximum 100.
- `ResealExternalAgentCredential(agent_prn, expected_generation, expected_key_id, sealed_blob)`. The
  host checks the length, and that the key id of the new blob is the current one. It writes only when
  the stored generation and key id are the expected ones. Else `agent-credential-changed`.

**The right is `ResealModelCredentials` at Root [Call].** It is the same operator, in the same run,
for the same key. A new action would need a new policy revision and an IAM release, and the operator
would need a second grant that is easy to forget. The cost: the name says "model", and a holder can
also replace the blob of an agent. That holder can already replace each vendor key in the same way.
The description of the role in the runbook changes. The two RPCs do not use the key scope rule, as
`ListAgentRoutes` does not **[Read]**.

They have no REST route: only the command uses them.

### 8.3 The checks

- The recipient key id of the agent host must be equal to `--to-key-id`. Else the command stops: a new
  credential would still be sealed to the old key.
- With no public key setting, the host answers with an empty `recipient_key_id`, and each blob is a
  row. With no rows, the part is complete, because the host refuses each credential write. With rows,
  the command stops and names the setting.
- The gateway opens the blob, seals it with `generation + 1`, opens its own result as a check, and
  then writes it.
- The operator token goes to the agent host too. The agent host gives it to IAM for the decision, as
  it does with each token. The token lives for one run (step 7 of the runbook).

### 8.4 The runbook

`RUNBOOK-model-credentials.md`, section 5:

- "Before you start": the agent host release, and which gateway must run the command.
- Step 2 also gives the new public key to the agent host, with a check.
- Steps 4 to 6 show the two blocks of the output, and what to do with a failed agent credential: an
  admin sets it again.
- **Step 8 needs exit code 0 with the agent block present**, or a clear statement that no agent host
  exists. It also needs a wait of 300 s after the last run, because a gateway can hold an old route
  for that time. If the runbook already has this wait for models, the longer one applies.
- The backup rule covers the database of the agent host too.

`RUNBOOK-external-agents.md`: how to set a credential, the two 502 answers, the alert, the limit of
7.5, and the rollout order.

## 9. Rollout and version skew

Order: agent host, gateway, then the setting for the public key, then the console.

| Case | Result |
|---|---|
| New agent host, old gateway | The old gateway ignores the field and calls the agent with no credential. An agent that checks answers 401. **So the operator sets the public key only after all gateways are new.** Before that, no credential can be stored. |
| Old agent host, new gateway | No field, no credential. As today. |
| Old agent host, new console | No capability, so no field on the page. |
| Rollback of the gateway | The agents with a credential get calls with none. The runbook says so. |
| Rollback of the agent host | Not possible without the manual rollback of `m0017`, as for each migration. |

No released gateway has the agent routes at this time, so the first case needs no code.

## 10. Threats

| Threat | Control | What remains |
|---|---|---|
| A stolen database of the agent host | Blobs only. The private key is in the gateway. | An attacker with the database and an old private key reads the values. |
| An attacker writes to the database | The context binds org, agent, URL and generation. A moved blob does not open. | The attacker knows the public key and can store a value of their own with a matching URL. The gateway then sends that value and not the stored one. |
| An admin changes the URL to steal the credential | The change removes it (5.3). | None through the API. |
| A holder of the reseal role | The write checks key id and generation. | They can replace a credential with a different value. They cannot read one. |
| A caller gets the credential through an error | Fixed texts. The answer body of a failure is not read. | 7.5. |

## 11. Tests for the acceptance criteria

| Criterion | Test |
|---|---|
| 1. The agent gets the bearer | `agent_ag_ui.rs`: a test agent that refuses each call without the value. By hand: a Helikon agent with the layer of SMA-1046. |
| 2. The canary is nowhere | Both services: each RPC and REST answer, stdout and stderr, the change rows, the text of `/metrics`. Console: the needle search of the e2e tests. |
| 3. No cross open | Section 4 |
| 4. No credential works as before | The existing header list test stays unchanged for such an agent. |
| 5. An unknown key id | 502, the counter, and the test agent sees no call. A `promtool` test for the alert. |
| 6. A 401 of the agent | The existing test, with the new text |
| 7. The host cannot open | 5.7 |
| 8. A copied or old blob | Replaced by D3. Tests: each row of the table in 5.3, a path-only change, and a blob copied to a second agent. |

More tests: a reseal during a set (each order), a reseal does not change `version` and
`route_generation`, the command with each store failing alone, and the exit code for each pair.

## 12. Delivery

1. **PR 1:** the library, the contract, the agent host, the chart. It can start now.
2. **PR 2:** the gateway, the command, the alert, the runbooks. It starts from `main` after #768.
3. **PR 3:** the console. It waits for #765 and for the console refactor of the other session.

A credential can be stored after PR 1 when an operator sets the public key, but no gateway sends it
before PR 2. So the chart value and the README say "do not set this before gateway <version>". PR 1
and PR 2 go into the same release train.

## 13. Not verified

- The time of one open operation (7.2) is not measured.
- The wait time in step 8 of the runbook of today is not compared with the 300 s of the agent routes.
- The behaviour of serde errors with a secret in the body (5.2) is not known. The test decides it.

## 14. Left to the builder

The names of private types, the SQL, the layout of the console section, the exact texts, and the
numbers of the error reasons.
