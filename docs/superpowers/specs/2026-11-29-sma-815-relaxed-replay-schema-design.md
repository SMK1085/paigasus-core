# SMA-815: the relaxed replay schema for the decision trace

Status: revision 2, 2026-11-29. Linear: SMA-815 (parent SMA-747). Related: SMA-755 (the trace
export), SMA-802 (the console export).

## 1. Intent

The SMA-755 decision trace holds no tool arguments. Every `request` line has `input: {}`, and no
line has `input_text`. Dogwood 1.2.0 checks each replayed event against the event signature and the
context type of its action. So a call replays as `DENY`, whatever the policy says, when the
schema has one of these:

- a required `context.input` attribute (a `Function` tool): "nonconforming decision event";
- a required `context.input_text` (a `Custom` tool): "nonconforming request";
- a required temporal slot attribute from the IAM compiler (5.1): "nonconforming request".

Replay still exits 0, so the operator can read a wrong result as a real one.

Today the operator makes a relaxed copy of the tenant schema by hand (runbook
`docs/ops/RUNBOOK-observability.md`, "Replay of the decision trace with Dogwood 1.2"). This change
makes the copy automatically, from the schema that IAM serves.

## 2. Goals, non-goals and anti-goals

### Goals

- G1. A pure function reads a tenant schema and returns a Cedar text copy for replay. In the copy,
  every top-level attribute of `context.input` is optional, `context.input_text` is optional, and
  the hoisted slot attributes are removed.
- G2. `decisions export --policy-schema <file>` writes that copy next to the `--out` trace.
- G3. `decisions relax-schema --policy-schema <file> --out <file>` writes the copy with no NATS
  read, for a trace that already exists.
- G4. The CLI warnings name the written file and the cases that the copy cannot fix.
- G5. A Dogwood test shows the effect for a `Function` tool and for a `Custom` tool: the strict
  schema gives `DENY` with the exact nonconformance reason on every call, and the relaxed schema
  gives the policy verdicts with no error.
- G6. SMA-802 can call the same function.

### Non-goals

- N1. No change to the trace format. The trace still holds no tool arguments (SMA-755 D1).
- N2. No subcommand in `paigasus-policy-compiler`, and no new binary.
- N3. No change to the other context attributes (`findings`, `max_severity`, `call`, `request`,
  `session`). The trace writes all of them. The one exception is the removal of the hoisted
  attributes (D7).
- N4. The SMA-802 console export itself.
- N5. Actions that the schema does not declare. The copy cannot add them (A2). The export counts
  and names them instead (5.5).

### Anti-goals

- A1. The relaxed schema must never be used to deploy or to validate. Its header says so (5.2).
- A2. The function must not change entity types, common types, action groups (`memberOf`),
  principal types or resource types, and it must not add an action.
- A3. A schema that the function cannot relax safely is an error, not a silent partial copy.

The relaxation has two intended effects on a verdict, and one side effect. Intended: a call that
conforms now reaches the policy, and it now enters the temporal history, so the temporal counts
are correct. Side effect: replay supplies `context.input` as `{}`. A policy that reads an attribute of
`context.input` (such as `context.input.q`) or reads `context.input_text` can reach an attribute that
the trace does not have. A `forbid` whose evaluation reaches such an attribute gets an evaluation error
on replay, and Cedar skips that policy. So replay can `ALLOW` a call that the gateway blocked. A
`forbid` that tests the attribute with `has` first, or that Cedar short-circuits before the read,
still evaluates. A `forbid` such as `context.input == {}` also still evaluates. The warning says this
(5.5), and a test pins it (5.6).

## 3. Constraints and facts

- F1. Dogwood cannot join the `rs/` workspace (SMA-748). Only `rs/tools/paigasus-policy-compiler`
  pins `dogwood-language` (git rev `8ffd2106`, `=1.2.0`), in its own workspace with cedar-policy
  `=4.14.0`.
- F2. `paigasus-gateway-core` already depends on cedar-policy through
  `paigasus-kernel/tool-policy`. `rs/Cargo.lock` has one cedar-policy entry, 4.15.0. A direct
  dependency `cedar-policy = { workspace = true }` adds no package to the lock.
- F3. cedar-policy 4.x `SchemaFragment` has `from_cedarschema_str`, `from_json_value`,
  `to_json_value` and `to_cedarschema`. `to_json_value` omits `"required"` when it is `true` (the
  default), so the relaxation adds `"required": false`.
- F4. IAM writes the tenant schema as Cedar JSON (`paigasus-iam-core/src/tool_policy/schema.rs:41-58`).
  Each action context is an inline record: `input` (required), `input_text` (optional for a
  `Function` tool, required for a `Custom` tool), `findings`, `max_severity`, and the common types
  `CallInfo`, `RequestInfo`, `SessionInfo`. A `Function` tool's `input` comes from
  `map_input_schema`, which keeps every JSON key, so an attribute name can need quotes. The base
  actions `InvokeTool` and `Unregistered` have the same context shape with `input: {}`.
- F5. **The schema that IAM serves is the lowered schema.** The only read path is
  `GET /v1/organizations/{id}/compiled-tool-policies` (`paigasus-iam/src/adapters/http/tool_policies.rs:248-271`).
  Its `cedar_schema` field is Cedar JSON "with the slot attributes"
  (`contracts/proto/paigasus/iam/v1/iam.proto:916-918`). Dogwood adds each temporal slot to every
  context as a required `Bool`. The IAM compiler names a slot `p_<id>_<n>__temporal_<j>`
  (`paigasus-policy-compiler/src/lower.rs:106-142`).
- F6. Dogwood 1.2.0 checks at replay (`dogwood-language/src/conformance.rs`):
  - `event_nonconformance` (line 769): each field of the event signature. A required field that
    the event does not log fails ("nonconforming decision event").
  - `request_nonconformance` (line 803): the full `request_context` against the closed context
    record. A missing required attribute or an extra attribute fails ("nonconforming request").
  - An action that the schema does not declare fails both checks (lines 772-778, 806-811).
  - `RuntimeChecks::new` (line 686) removes from the context check only the slot names of its own
    lowering. `dogwood replay` lowers with Dogwood's default names, not with the IAM names. So an
    IAM slot stays a required attribute, and the trace cannot supply it: `request_context_pairs`
    refuses every hoisted name (`api.rs:2294-2333`).
  - `is_hoisted_name` (`api.rs:2321-2333`): `providers`, or a name that ends in `__temporal_`
    followed by one or more ASCII digits.
  - A path is required only when every segment is required (`conformance.rs:950-964`). So an
    optional top-level `input` attribute makes its nested attributes optional too.
- F7. `dogwood replay` lowers with `LoweredPolicySet::from_str(source, &service, &policy_schema)`
  (`dogwood-ops/src/ops.rs:374-385`), and it does not validate. `dogwood validate` does validate:
  an unguarded read of an optional attribute fails Cedar strict validation and Dogwood's temporal
  checks (`extension/temporal/validity.rs:204-252, 303-311, 432-440`).
- F8. The export CLI uses a hand-written argument parser (`application/decision_export.rs:101`),
  with no `clap`. The summary is `Summary`'s `Display` (`decision_export.rs:288-350`), and a unit
  test pins its full text. `write_report` refuses at write time a report that is the same existing
  file as the trace (`adapters/decision_log/reader.rs:234-244`), because the parse-time
  `same_destination` check cannot see a dangling symlink or a hard link.
- F9. The trace fixtures live in `rs/tools/paigasus-policy-compiler/tests/fixtures/`. The
  gateway-core test `tests/decision_trace.rs` generates them (`PAIGASUS_WRITE_FIXTURES=1`) and has
  a drift test. The gateway-core test task keys on `decision-trace*`, and the compiler test task
  keys on `tests/fixtures/**/*`. Both match the new file names.
- F10. The current fixture `decision-trace.cedarschema` is already relaxed by hand.

## 4. Approaches

- **A. A pure function in `paigasus-gateway-core` (chosen by Sven).** The export calls it
  directly. The Dogwood proof uses the SMA-755 fixture-and-drift pattern: gateway-core writes the
  strict and the relaxed fixtures, and the compiler workspace replays against both. The cost: the
  Dogwood test reads a committed fixture, not the live function. The drift test closes that gap.
- B. A `relax-schema` subcommand in `paigasus-policy-compiler`, run by the export as a
  subprocess. Rejected: the gateway image would also ship the compiler binary, and the operator
  CLI would depend on a second binary and an environment variable.
- C. A standalone tool only, with no export integration. Rejected: it does not meet the scope
  item "the export writes the relaxed schema".

Sven also decided that the relaxed schema makes `context.input_text` optional (the issue said
"nothing else changes"; F4 and F6 show that a `Custom` tool needs it).

## 5. Design

### 5.1 The function

Module `paigasus_gateway_core::decision_log::replay_schema`:

```rust
pub fn relax(schema: &str) -> Result<String, RelaxError>;

#[non_exhaustive]
pub enum RelaxError {
    /// The text is not a valid Cedar schema, in text or JSON form. Holds Cedar's message.
    Parse(String),
    /// The context of this action is not an inline record (for example a common-type name).
    ContextNotRecord { action: String },
    /// `context.input` of this action is not an inline record.
    InputNotRecord { action: String },
    /// The relaxed fragment could not be printed or is not a valid schema. Holds Cedar's message.
    Print(String),
}
```

**The input.** The first non-whitespace character selects the form:

- `{`: JSON. The body of `GET .../compiled-tool-policies` is
  `{"set": {…, "cedar_schema": <schema>}, "settings": …, "floor_version": …}`
  (`paigasus-iam/src/adapters/http/tool_policies.rs:337`). If the object has `set.cedar_schema`,
  that value is the schema. Else, if it has a top-level `cedar_schema` (the `set` object alone),
  that value is the schema. Else the object is the schema itself. A `cedar_schema` of `null` (an
  org with no stored version) is a `Parse` error. Use `SchemaFragment::from_json_value`.
- Anything else: Cedar text. Use `SchemaFragment::from_cedarschema_str`. Cedar's warnings are
  ignored.

A leading UTF-8 byte order mark is removed first, as `dogwood validate` does.

**The steps:**

1. Parse (above), then `to_json_value`.
2. For each namespace, for each action that has `appliesTo` with a `context`:
   - The context must be an inline `Record`. Otherwise `ContextNotRecord`.
   - Remove every top-level context attribute whose name is hoisted (F6, `is_hoisted_name`). The
     rule is copied into gateway-core, with a comment that names the Dogwood source line.
   - If `input` is present: it must be an inline `Record`. Otherwise `InputNotRecord`. Set
     `"required": false` on each of its top-level attributes.
   - If `input_text` is present: set `"required": false` on it.
   - Nothing else changes.
3. `SchemaFragment::from_json_value`. Check that the fragment is a valid schema
   (`Schema::try_from` or the equivalent), so that an unresolved name is an error now and not at
   replay. Then `to_cedarschema`. A failure is `Print`.
4. Prepend the header (5.2) and return the text.

Every action is in scope, the base actions `InvokeTool` and `Unregistered` included, and actions
outside `Pgs::Gateway` too.

Only the top-level attributes of `input` change (D3). F6 shows that this is sufficient. A nested
record keeps its own `required` flags.

An action with no `appliesTo` or no `context` is unchanged. A schema with no action is valid and
returns a copy with the header.

`relax` is idempotent: `relax(relax(s)) == relax(s)`. The header is comments only, and the parser
drops comments.

The context names `input` and `input_text` come from one place. If the kernel's
`RESERVED_CONTEXT_NAMES` (`paigasus-kernel/src/tool_policy/decide.rs:111`) can be made public
with no other change, use it. Otherwise a test checks that these two names plus the names that
the encoder writes equal `RESERVED_CONTEXT_NAMES` (builder's choice).

`RelaxError` implements `Display` with an operator text that names the action. The action name in
that text goes through the same `escape_debug` form as the trace, so a hostile name cannot write a
control character to the terminal.

### 5.2 The header

The returned text starts with these comment lines:

```
// Generated by paigasus-gateway (SMA-815) for `dogwood replay` only.
// Every context.input attribute and context.input_text are optional, and the temporal slot
// attributes are removed, because the trace holds no tool arguments.
// DO NOT DEPLOY OR VALIDATE AGAINST THIS SCHEMA. Validate against your real schema.
```

### 5.3 The CLI: `decisions export`

New flag: `--policy-schema <file>`. The name matches `dogwood replay --policy-schema`.

- `--policy-schema` needs `--out`. Without `--out`, `parse_args` fails with exit 1.
- The relaxed file is `<--out>.replay.cedarschema`: the full file name of `--out` plus the
  suffix, in the same directory. For `--out /tmp/acme.log` it is
  `/tmp/acme.log.replay.cedarschema`. So two traces never share one copy.
- Parse-time checks (exit 1): `--policy-schema`, `--out`, `--report` and the relaxed path are four
  different destinations (the existing `same_destination` helper, pairwise).
- Write-time check: the relaxed file is refused when it is the same existing file as `--out` or
  `--report`, with the `write_report` pattern. The result is exit 1, as for `--report`.
- The input file is read with a size limit of 16 MiB (my call). A larger file is exit 1.
- `run` reads and relaxes the schema **before** the NATS read. A read error or a `RelaxError` is
  exit 1, with the error text. So a bad schema costs no stream read, and no `--out` file is
  written.
- The order of the writes: the trace, then the relaxed file, then the summary to stderr and
  `--report`. A failed write is exit 2, the same as a trace write error today, and the summary is
  not printed.
- `USAGE` lists `[--policy-schema <file>]` and one line: "--policy-schema writes a relaxed copy for
  dogwood replay to <--out>.replay.cedarschema".

### 5.4 The CLI: `decisions relax-schema`

```
paigasus-gateway decisions relax-schema --policy-schema <file> --out <file>
```

- It reads the input (16 MiB limit), calls `relax`, and writes `--out`. No NATS, no network.
- `--out` must not be the same destination as `--policy-schema` (parse time, exit 1).
- Exit codes: 0 = done; 1 = bad arguments or a schema error; 2 = the write failed.
- `main.rs` dispatches it next to `decisions export`.

### 5.5 The warnings

`Summary` gets two fields: `replay_schema: Option<PathBuf>` and `undeclared: usize`.

`undeclared` is the number of trace lines whose action the relaxed schema does not declare in the
`Pgs::Gateway` namespace. The export computes it only when `--policy-schema` is given. These lines
replay as DENY for every policy (F6).

The Dogwood 1.2 warning becomes, with `--policy-schema`:

```
WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool
  arguments, so with your real schema every call to a tool with a required argument replays as DENY.
  Replay against <path>. It is your schema with every context.input attribute and context.input_text
  optional and the temporal slot attributes removed. Do not deploy or validate against that file.
  A forbid whose evaluation reaches a missing attribute (such as context.input.q or
  context.input_text) gets an error on replay. Cedar skips it, so replay can ALLOW a blocked call.
```

and, when `undeclared > 0`:

```
WARNING: <n> lines name an action that <path> does not declare. Dogwood 1.2 denies them
  ("nonconforming decision event"), whatever the policy says.
```

Without `--policy-schema`:

```
WARNING: Dogwood 1.2 checks each replayed call against its action schema. The trace has no tool
  arguments, so a tool with a required argument (context.input) or a Custom tool (context.input_text)
  replays as DENY ("nonconforming decision event" or "nonconforming request").
  Run the export again with --out <file> --policy-schema <file> to write a relaxed copy for replay,
  or run `paigasus-gateway decisions relax-schema`.
```

The existing `Unregistered` warning is corrected. Under Dogwood 1.2, a line whose action the
schema does not declare is always DENY. A declared action that the live gateway put under
`Unregistered` can still decide differently, because replay takes the groups from the schema. The
new text says both.

`<path>` is the path as the operator gave it, with the suffix. The unit test that pins the summary
text gets every form.

### 5.6 The fixtures and the Dogwood proof

- New fixture `decision-trace.strict.cedarschema`. The gateway-core test builds it from IAM's
  `tenant_schema_json` (gateway-core already has `paigasus-iam-core` as a dev-dependency):
  - `search` is a `Function` tool with required `q: String` and `n: Long`;
  - `read_file` is a `Custom` tool (`input: {}` and a required `input_text`).
  Then it adds one slot attribute `p_search_hrate_0__temporal_0: Bool` (required) to every action
  context, in the form that the IAM compiler writes (the builder takes the exact name from
  `lower.rs`). Then it prints the fragment with `to_cedarschema`.
- `decision-trace.cedarschema` becomes generated: `relax(strict)`.
- Both files get an SPDX line and a comment that names the generator, before the 5.2 header.
- The policy fixture `decision-trace.dw` gets a permit for `read_file`:
  `permit (principal, action == Pgs::Gateway::Action::"read_file", resource);`.
  The expected sequence becomes `ALLOW, ALLOW, DENY, DENY, ALLOW, ALLOW, ALLOW`.
- The drift test `the_fixtures_match_the_encoder` covers the new and the changed files.
- The compiler test `tests/decision_trace.rs` lowers with `LoweredPolicySet::from_str`, as
  `dogwood replay` does (F7), and not with the compiler's own `lower_units`. With the compiler's
  lowering, the slot names would match, and the strict test would not show the operator's case.
- Compiler tests:
  - Strict: every event is `DENY`. For each `search` event, a diagnostic error contains
    "nonconforming" and names `input.`. For each `read_file` event, a diagnostic error contains
    "nonconforming request" and names `input_text` or the slot attribute. The test asserts the
    reason for each event, not only "an error".
  - Relaxed: the exact sequence above, with no diagnostic error.
  - The side effect (A-goals): a second inline policy with a `forbid` that reads
    `context.input.q`. On the relaxed schema the call is `ALLOW`, and the diagnostics hold an
    evaluation error. This pins the warning text of 5.5.

### 5.7 The docs

- The runbook section "Replay of the decision trace with Dogwood 1.2":
  - how to get the input: the `cedar_schema` of `GET /v1/organizations/{id}/compiled-tool-policies`
    (or the whole body);
  - `--policy-schema` and `decisions relax-schema`;
  - "validate against your real schema; use the copy only for replay";
  - the residuals: undeclared actions, and a `forbid` that reads an argument;
  - the manual step stays as the fallback, and it now names `context.input_text` and the slots.
- The SMA-755 spec line "SMA-815 plans the generator" gets a pointer to this spec.

## 6. Testing

- Unit tests of `relax`:
  - A `Function`-shaped action: required `input` attributes become optional.
  - A `Custom`-shaped action: a required `input_text` becomes optional.
  - Hoisted attributes are removed: `p_x_0__temporal_0` and `providers`. A name that only looks
    similar stays: `x__temporal_`, `x__temporal_a`, `temporal_0`.
  - Entity types, common types, `memberOf`, principal and resource types, and the other context
    attributes are unchanged. Compare the JSON forms before and after: the only differences are
    the added `"required": false` keys and the removed hoisted attributes.
  - A nested record inside `input` keeps its inner `required` flags.
  - An action with no `appliesTo`, and one with no `context`, are unchanged.
  - A context that is a common-type name gives `ContextNotRecord`. An `input` that is a
    common-type name gives `InputNotRecord`.
  - Invalid text gives `Parse`. An unresolved type name gives `Print`.
  - The three input forms (text, JSON schema, the `compiled-tool-policies` body) give the same
    output. A leading byte order mark is accepted.
  - Attribute names that need quotes: `a-b`, `a b`, `é`, `""`.
  - The output parses again with `SchemaFragment::from_cedarschema_str`.
  - Idempotence (5.1).
  - The real IAM output for one `Function` and one `Custom` tool relaxes as expected. The golden
    file `rs/tools/paigasus-policy-compiler/tests/golden/tenant_schema.json` relaxes with no error.
  - The context names test of 5.1, if the kernel constant stays private.
- CLI unit tests: `--policy-schema` without `--out` is exit 1. Each pairwise alias of the four
  paths is exit 1. The derived file name. The two unix write-time alias tests (a dangling symlink,
  a hard link), copied from the `--report` tests. Every summary form, and the `undeclared` count.
- A test of the binary that needs no Docker: a bad `--policy-schema` file and an unreachable NATS
  URL file. Exit 1, and no `--out` file exists.
- `decisions relax-schema`: a good input writes the file; a bad input is exit 1; `--out` equal to
  the input is exit 1.
- The fixture drift test and the Dogwood tests (5.6).
- The NATS-backed test `tests/decision_export_nats.rs` gets one case with `--policy-schema`: the
  relaxed file exists next to `--out`, and it equals `relax` of the input.

## 7. Decisions

- D1. Approach A (Sven).
- D2. `context.input_text` becomes optional too (Sven).
- D3. Only the top-level attributes of `input` change (my call; F6 shows it is sufficient).
- D4. A context or an `input` that is not an inline record is an error (my call, A3). IAM never
  writes one. A resolved common type could be shared with another action.
- D5. The file name `<--out>.replay.cedarschema`, and `--policy-schema` needs `--out` (my call).
- D6. Schema errors stop the export before the NATS read, with exit 1 (my call).
- D7. The relaxation removes the hoisted attributes (my call, from the challenge). Without it, the
  schema that IAM serves still denies every call to an action that a temporal policy targets.
- D8. The input can be Cedar text, Cedar JSON, or the `compiled-tool-policies` body (my call). IAM
  serves JSON only (F5).
- D9. A separate `decisions relax-schema` subcommand (my call, from the challenge). It costs
  little, and it gives a copy for a trace that already exists, with no new NATS read.
- D10. The flag is `--policy-schema`, as in `dogwood replay` (my call).

## 8. Left to the builder

- The exact Cedar JSON shape checks (`"type": "Record"` against the forms that `to_json_value`
  writes for a common-type name).
- The test names, and how the fixture comment lines are joined to the generated text.
- The exact name of the slot attribute in the strict fixture (5.6), from `lower.rs`.

## 9. Open points for later issues

- SMA-802: where the console export runs. If a TypeScript backend runs it, ADR-0005 puts shared
  behavior in `paigasus-kernel` with bindings, and `relax` must move there. If IAM runs it, IAM
  takes a dependency on `paigasus-gateway-core`. SMA-802's design decides this.
- A schema of revision 1 has no `max_severity`. The trace writes `max_severity`, so the closed
  context rejects every call. `relax` does not fix this (N3). The runbook names it.
- The live gateway also applies the floor policy set. A replay of the tenant set alone omits the
  floor. The runbook names this.

## 10. Review log

### Builder check (revision 1)

- The source of the input schema: answered by F5 and D8.
- Does Dogwood accept an optional field that the event does not log: yes, F6
  (`event_nonconformance` skips an absent optional field).
- Cedar 4.15 prints, 4.14 parses: the drift test and the compiler test show it on every run.
- Are the base actions in scope: yes (5.1).
- `strip_header`: removed. The header is comments only (5.1).

### Adversarial challenge (revision 1, verdict NEEDS REWORK)

Folded in:

- BLOCKER, the input has no source, and the served schema still denies: D7, D8, F5, 5.6 (a slot in
  the strict fixture, and Dogwood's own lowering in the test).
- MAJOR, undeclared actions: the `undeclared` count and warning (5.5), N5, the corrected
  `Unregistered` text.
- MAJOR, alias checks: 5.3, with the write-time check and the two unix tests.
- MAJOR, DENY to ALLOW for a `forbid` that reads an argument: the A-goals paragraph, the warning
  line, and a test (5.6).
- MAJOR, the header reason was wrong: new header (5.2) and the runbook rule.
- MAJOR, the `Custom` tool proof: a permit for `read_file`, and a reason for each strict event.
- MINOR, the error texts: §1 and 5.5 name both texts.
- MINOR, the hint without the flag: 5.5.
- MINOR, the file name and the write order: D5 and 5.3.
- MINOR, idempotence and the `required` wording: 5.1 and §6.
- MINOR, the input bounds and the schema check: the 16 MiB limit and step 3 of 5.1.
- MINOR, quoted attribute names and the golden file: §6.
- MINOR, a test for D6: §6.
- MINOR, the context-name literals: 5.1.
- MINOR, the flag name and a NATS-free subcommand: D9, D10.
- MINOR, two small fact errors: F8 and F9.
- QUESTIONS: Dogwood's own lowering in the test (5.6); revision 1, the floor set and SMA-802 (§9).

Not folded in:

- Escape the printed output path in the summary. The operator gives this path on the command
  line, so it is not hostile data.
- A nesting-depth bound before the Cedar parser. The input is a local file that the operator
  gives, and the 16 MiB limit applies. SMA-802 must add its own bound if a server runs `relax`
  (§9).
- `relax` refuses a revision-1 schema. The revision is not in the schema text, so `relax` cannot
  see it. The runbook names the case instead (§9).
