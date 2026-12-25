# Tool policies: tenant guide (SMA-775)

This guide is for an organization admin. It explains how to turn on tool policies and how to
write a policy that works. The operator steps are in
[`docs/ops/RUNBOOK-tool-policies.md`](../ops/RUNBOOK-tool-policies.md).

A tool policy set decides which tool calls the AI Gateway allows for your organization. IAM
stores the set and compiles it. The gateway fetches the compiled set and enforces it.

## 1. Modes and fail modes

Each organization has two settings. Write them with
`PUT /v1/organizations/{id}/tool-policy-settings` (gRPC `PutToolPolicySettings`). The body is
`{"mode": "...", "fail_mode": "..."}`. Read them with `GET` on the same route. You need the
`ManageToolPolicySettings` action for the write and the `ReadToolPolicies` action for the read.
The `org_admin` role has both.

| `mode` | What the gateway does with your set |
|---|---|
| `off` | The gateway does not use your set. This is the default. |
| `log_only` | The gateway evaluates your set and records a block, but it does not block the call. |
| `enforce` | The gateway blocks every call that your set does not permit. |

The fail mode applies only in `enforce` mode. It tells the gateway what to do when it cannot load
your set.

| `fail_mode` | What the gateway does in `enforce` mode when it cannot load your set |
|---|---|
| `closed` | The gateway blocks the call. This is the default. |
| `open` | The gateway allows the call and reports it. |

In `log_only` mode, the gateway does not block a call when it cannot load your set. It only
records the call. In `off` mode, the gateway does not use your set, so your fail mode has no
effect.

The gateway must load your settings from IAM one time before they apply. Until that first good
load, the gateway uses mode `enforce` and the fail mode of the platform operator's global setting.
For example, this occurs when IAM is not available at a cold start of the gateway. After one good
load, the tables above apply. If a later load fails, the gateway keeps the last settings that it
loaded. The gateway removes the cache entry of an organization that sends no request for a long
time. After that, the rule for the first load applies again.

Your fail mode does not apply to the platform floor (section 2). When the gateway cannot load the
floor, the platform operator's global setting decides, in every mode. This includes `off`.

Follow these rules for the first enable.

- The first change away from `off` must go to `log_only`. This rule also applies when your
  organization saved a set while it was in `off`.
- A change to `enforce` before that first change fails with reason 61
  `tool-policy-mode-transition-invalid` (HTTP 409, gRPC `FAILED_PRECONDITION`).
- The first change to `log_only` saves the starter set as version 1, if your organization has no
  set. If it has a set, IAM keeps that set.
- A later change from `off` to `enforce` is allowed when your organization left `off` before and
  has a live set.
- A change from `off` to `log_only` is always allowed.

The starter set is this text, byte for byte (`STARTER_TOOL_POLICY_SOURCE`):

```
@id("starter-allow-all")
permit (principal, action in Pgs::Gateway::Action::"InvokeTool", resource);
```

The starter permits the tools in your catalog only. A tool that is not in the catalog is not
permitted. In `enforce` mode the gateway blocks it. In `log_only` mode the gateway only records it.
An empty set permits nothing, so in `enforce` mode it blocks every call.

If two admins make the first enable at the same time, one of them can get a version conflict
(`tool-policy-version-conflict`, HTTP 409, gRPC `ABORTED`). IAM writes nothing for that request.
The change of the other request is saved. Read the settings. If you still need a change, send
your request again. The second request succeeds.

## 2. The platform floor

The platform floor is a set of `forbid` policies that the platform operator owns. It applies to
every organization in every mode. This includes `off`. You cannot loosen it, and your mode and
fail mode do not change it. A floor block is always enforced.

## 3. Write a policy

You save the whole set with `PUT /v1/organizations/{id}/tool-policy-set`. The body is
`{"source": "...", "expected_version": N}`. Each policy needs a unique `@id`. The `@id` of a tenant
policy must not start with `floor-`. The action of a tool is `Pgs::Gateway::Action::"<name>"` in
lowercase. The group `InvokeTool` holds every catalog tool.

The call arguments are in `context.input`.

### Prefer an allow list

A `forbid` on argument values is a deny list. A deny list is not robust. Argument keys keep their
case, and a model can vary a value to avoid a pattern. Prefer a `permit` that names the values that
you accept. A call that no `permit` matches is blocked in `enforce` mode.

An allow list. The compiler accepts it:

```
@id("shell-allow")
permit (principal, action == Pgs::Gateway::Action::"shell", resource)
when { context.input has command && ["ls", "pwd"].contains(context.input.command) };
```

A second allow list, with a pattern:

```
@id("fetch-docs")
permit (principal, action == Pgs::Gateway::Action::"fetch", resource)
when { context.input has url && context.input.url like "https://docs.example.com/*" };
```

A deny list. The compiler accepts it, but use it only as an addition to an allow list:

```
@id("deny-rm")
forbid (principal, action == Pgs::Gateway::Action::"shell", resource)
when { context.input has command && context.input.command like "*rm -rf*" };
```

### Narrow by team or key

A policy can apply to one team or to one API key. Use these two attributes of `context.request`.

- `context.request.scope` is the exact scope PRN of the API key that made the call. For a caller
  who signs in with OIDC, it is always the PRN of the organization.
- `context.request.key` is the ID of the API key. For a caller who signs in with OIDC, it is the
  empty string `""`. The attribute is always present, so a policy that reads it never skips.

The match is a string match. There is no hierarchy. A key at a project under a team does not
match the PRN of the team. To narrow a team, a policy must name the exact scope of each key.

A policy that denies one tool to the API keys of one team:

```
@id("team-no-delete-repo")
forbid (principal, action == Pgs::Gateway::Action::"github.delete_repo", resource)
when { context.request.scope == "<team PRN>" };
```

A policy that denies one tool to one API key:

```
@id("key-no-delete-repo")
forbid (principal, action == Pgs::Gateway::Action::"github.delete_repo", resource)
when { context.request.key == "<key id>" };
```

Replace `<team PRN>` and `<key id>` with your own values. The action must name a tool that is in
your catalog.

### A value of the wrong type makes a policy inert

The gateway maps the arguments of a call by value, not by your schema.

- An integer in the `i64` range becomes `Long`.
- A decimal number with at most four fraction digits becomes `decimal`.
- Any other number becomes a `String`.

The compiler checks your policy against the schema of your catalog. But the compiler cannot check
what the model sends at run time. If the model sends a value of another type than
your schema, the result depends on the operator:

- `<`, `<=`, `>`, `>=` and `like` cause an error. An errored `permit` is skipped, so it permits
  nothing. An errored `forbid` denies the call. The gateway records the basis `errored_forbid`.
- `==` and `contains` give `false`. They do not cause an error.
- `!=` gives `true`. It does not cause an error.

So a type mismatch can allow a call that your policy would deny:

- A `forbid` with `==` or `contains` does not match. A `permit` that matches then allows the call.
  For example, `forbid ... when { context.input.amount == 1000 }` does not stop the string
  `"1000"`.
- A `permit` with `!=` matches. For example, `permit ... when { context.input.amount != 0 }`
  allows the string `"0"`.

Write rules that fail closed:

- Prefer an allow list. A `permit` with `==`, `contains`, `like` or an ordering operator permits
  nothing when the type is wrong.
- Do not use `!=` or `!` in a `permit`.
- Do not use a `forbid` with `==` or `contains` as your only control. Add an allow list that
  permits only the values that you accept.
- In a `forbid` on a number, prefer an ordering operator. For example, use `>= 1000` instead of
  `== 1000`. A wrong type then causes an error, and the errored `forbid` denies the call.

Guard every argument read with `has`, and use a comparison that fits the type. This example
allows a payment of 100 or less:

```
@id("pay-small")
permit (principal, action == Pgs::Gateway::Action::"pay", resource)
when { context.input has amount && context.input.amount <= 100 };
```

The compiler also accepts the same policy with no `has` guard. Do not write it that way. The
compiler does not check what the model sends at run time.

A `has` guard in a `forbid` has a different effect. If the argument is absent, `has` is false, so
the `forbid` does not apply. A `permit` that matches then allows the call. For example, this
`forbid` does not stop a call with no `amount`:

```
@id("deny-big")
forbid (principal, action == Pgs::Gateway::Action::"pay", resource)
when { context.input has amount && context.input.amount >= 1000 };
```

Do one of these:

- Put the limit in the allow list. Use a `permit` with a `has` guard, as in `pay-small` above. A
  call with no `amount` then matches no `permit`, so the gateway blocks it.
- Add a second `forbid` for a required argument that is absent:

```
@id("deny-no-amount")
forbid (principal, action == Pgs::Gateway::Action::"pay", resource)
unless { context.input has amount };
```

### History rules are not yet available

A history rule is a temporal block: `formerly`, `count_within` or `sum_within`. The gateway cannot
enforce them yet (SMA-753). So IAM refuses a save that holds one, with reason 62
`tool-policy-history-unsupported`. The rejection names each policy that has the block. Remove the
block, or wait for history support.

An organization whose live set already holds a history rule (saved before this change) has a
problem. It cannot write its tool catalog until it removes the rule. The catalog write is refused
with `tool-catalog-breaks-policy`, and the message names the history reason. To fix it, save the
set again without the temporal block. Then write the catalog.

### A catalog change cannot break a live policy

A catalog change that would break your live set is refused with `tool-catalog-breaks-policy`.
Change the policy first, then change the catalog.

## 4. Detector findings

The gateway runs detectors on each tool call and on each tool result. A detector gives a finding.
A finding has a kind and a severity. A finding does not block anything by itself. A finding blocks
a call or a tool result only when one of your policies reads it.

Your policies read the findings in three context attributes:

- `context.findings` is the set of the finding kinds, for example
  `["secret_in_args", "unseen_host"]`. `context.findings.isEmpty()` is the plain test for "no
  findings".
- `context.max_severity` is the highest severity of the findings, as a number: `info` is 0, `low`
  is 1, `medium` is 2 and `high` is 3. It is -1 when there are no findings. So every comparison
  with a real level is false for a call with no findings.
- `context.call.hosts` is the set of the hosts in the call arguments, with no duplicates and in
  sorted order. It holds every host of the arguments, also a host that is in the history. It is
  empty for a call with no host. A comma does not end a URL in text. So
  `https://a.example,https://b.example` gives the host `a.example,https`, and a deny list can miss
  `b.example`.

### The finding kinds

| Kind | Detector | Severity | Meaning |
|---|---|---|---|
| `name_collision` | `kernel` | high | Two tool definitions have the same name. The platform floor blocks this already. |
| `unparsed_arguments` | `kernel` | info or medium | `info`: the call has text input (`custom` or `apply_patch`). `medium`: the arguments are not valid JSON, or they have a duplicate key. |
| `undeclared_tool` | `undeclared_tool` | medium | The model calls a tool that the client did not offer. |
| `invalid_args` | `invalid_args` | low | The arguments do not agree with the JSON Schema of the tool. |
| `unseen_host` | `unseen_host` | medium | A host in the arguments is not in the history of the request. |
| `secret_in_args` | `secret_in_args` | high | The arguments hold a credential, for example a cloud access key. |
| `injection_markers` | `injection_markers` | high or medium | A tool result holds a marker of a prompt injection. Only hidden Unicode tag text is `high`. |
| `detector_error` | the detector that failed: `built_in`, `kernel`, `judge`, or the name of the webhook provider (for example `hook_a`). The name `webhook` is used only for an opt-in name that is not valid or is reserved. | high, or the `failure_severity` of a webhook provider or of the judge. An opt-in that is `not_permitted` or `unknown_provider` is always high. A judge `not_configured` is always high. | A detector failed, or a scan limit stopped it. For a webhook provider that fails, the severity is the `failure_severity` of that provider. A name that you opted in to, but that is not open to your organization or not registered, is always `high`. For the judge, the `version` names the failure (see "The judge model" below). |
| `judge_block` | `judge` | high | The judge model read the call and the task, and it answered "block". Only for a call, and only when you opt in to the judge. The `version` is the prompt version, `p1`. |
| `forged_history` | `kernel` | high | The request has a tool result for a call that the gateway did not forward. This kind needs the session history. |
| `mixed_sessions` | `kernel` | medium | The calls and the tool results of the request belong to more than one session. This kind needs the session history. |
| `history_truncated` | `kernel` | low | The history store removed events of the session at a limit. This kind needs the session history. |

The three history kinds apply to each call of the request. Your policies read them only for a
call. The decision of a tool result does not use them.

`unparsed_arguments` is `info` for every `custom` and `apply_patch` call. So for these calls,
`context.findings.isEmpty()` is always false, and `context.max_severity >= 0` is always true. Do
not use these two tests to find a problem. Use `context.max_severity >= 1` or a test of a kind.

### The starter policy

This policy blocks a call or a tool result that has a `high` finding:

```
@id("detectors-block-high")
forbid (principal, action, resource)
when { context.max_severity >= 3 };
```

Add it to your set. Put your organization in `log_only` mode first. Read the decision log for one
week. Then change the mode to `enforce`.

This policy is a `forbid`, so it never removes a tool definition from a request. It blocks calls,
and it replaces tool results.

What the policy blocks:

- `secret_in_args`, `name_collision` and `forged_history`.
- `injection_markers` only for hidden Unicode tag text (rule `unicode_tags`). The other markers
  are `medium`: chat template tokens, turn markers, close tags and phrases such as "ignore the
  previous instructions". These markers occur in normal source code, tests and documentation, and
  a coding agent reads such files as tool results. So they are signals only. The meaning of a
  call is the job of the judge model (see "The judge model" below).
- `judge_block`, when you opt in to the judge. A judge failure at the default
  `failure_severity = "high"` also blocks. So a judge outage blocks every call that goes to the
  judge.
- `detector_error`. A built-in or kernel error is `high`, so it blocks under this policy. That is fail
  closed. A webhook failure has the `failure_severity` of its provider. Under this policy, a `high`
  failure blocks and a `low` failure does not. There is one exception. An opt-in to a provider
  whose `orgs` scope does not hold your organization (`not_permitted`), or to an unknown provider
  (`unknown_provider`), is always `high`, whatever the `failure_severity` of the provider. The
  starter policy then blocks the call. These are the causes of a detector error:
  - A detector fails.
  - A scan limit stops a scan.
  - The scan of the request fails.
  - A URL has an authority that is too long.
  - A call has more than 256 hosts.

  At the default limits, the gateway scans a request in full. A larger request limit or a smaller
  `max_scan_bytes` of the operator can give a scan limit on old tool results.

### When the detectors run

- The detectors that read tool results run when your mode is `log_only` or `enforce`. In mode
  `off`, the gateway does not scan the tool results, with one exception: a platform floor policy
  that reads a detector result, for example `context.max_severity`. Then the gateway scans the
  tool results also in mode `off`, and only the floor can replace a result. The shipped floor
  does not read a detector result. So with the shipped floor, the findings of a tool result are
  in the decision log only when your set is live and your mode is `log_only` or `enforce`.
- The platform operator can stop all detectors with `[tool_policy.detectors] enabled = false`.
  Then `context.max_severity` is -1 and `context.call.hosts` is `[]`, also when a finding of the
  kernel such as `name_collision` exists. `context.findings` still holds the kernel kinds. Cedar
  still evaluates your policies with these values. So the starter rule
  `context.max_severity >= 3` and a forbid on a host in `context.call.hosts` never match while
  the detectors are off. A rule such as `context.max_severity < 3` matches every call.

### How a tool result is decided

A tool result with findings is decided with the call that the result answers. The gateway
evaluates your set two times: one time with the findings and one time without them. The gateway
replaces the result when the findings make the policy deny the call. A forbid that applies also without the
findings does not replace the result. In `log_only` mode, the gateway records the replacement,
but it does not replace the result.

- A tool result whose earlier call is not in the request is decided with the tool name of the
  result, or with the empty tool name. A policy that names the tool of the result applies to
  it. When the result has no tool name, a policy that names a tool does not apply to it.
- The gateway never replaces a tool result with no call id and no tool name. The gateway records
  it in the decision log with its findings.

### What one aggregated `max_severity` cannot express

`context.max_severity` tells how bad the worst finding is. It does not tell which kind the worst
finding is. So a policy cannot say "block on `high`, but not when the only `high` finding is
`detector_error`" with `max_severity` alone. If you want to allow a call when a detector fails
(fail open), use a policy on the kinds:

```
@id("detectors-block-kinds")
forbid (principal, action, resource)
when { context.findings.containsAny(["secret_in_args", "injection_markers", "name_collision"]) };
```

This policy blocks every `injection_markers` finding, also the `medium` ones, because a kind in
`context.findings` does not carry its severity.

### Host rules

An allow list of hosts for one tool:

```
@id("fetch-hosts")
forbid (principal, action == Pgs::Gateway::Action::"fetch", resource)
unless { ["docs.example.com", "api.example.com"].containsAll(context.call.hosts) };
```

An allow list finds only the hosts that the gateway can extract:

- The gateway reads a host from a URL with the scheme `http`, `https`, `ws`, `wss` or `ftp`.
- The gateway also reads a bare host, with no scheme, from a string value under one of these keys:
  `url`, `uri`, `href`, `link`, `host`, `hostname`, `domain`, `endpoint`, `base_url` and
  `website`. A bare host under a different key is not in `context.call.hosts`.
- A host in a base64 string or in a different encoded string is not in `context.call.hosts`.

A deny list of hosts fails open when a call has more than 256 hosts. Then `context.call.hosts`
holds the first 255 hosts in sorted order and the value `<overflow>`, so a denied host can be
absent from the set. Always pair a deny list with a test for `detector_error`:

```
@id("fetch-deny-hosts")
forbid (principal, action == Pgs::Gateway::Action::"fetch", resource)
when { context.call.hosts.containsAny(["evil.example"]) || context.findings.contains("detector_error") };
```

`unseen_host` has these limits:

- The client writes the history of the request. So `unseen_host` is a hint, not a proof. A
  client can put any host into the history.
- With a Responses `previous_response_id`, the earlier turns are not in the request. Then
  `unseen_host` occurs frequently.
- A host does not count as seen when it is only in a tool result with a finding of `medium` or
  higher. An attacker can split the URL and the instruction into two tool results to get past
  this rule.

### Webhook providers

The platform operator can register webhook providers. A provider is an external service that
reads each tool call and returns findings. Ask your operator for the provider names and the kinds
that each provider returns.

A provider runs for your organization only when you opt in:

- In gRPC, set `webhooks` (a `WebhookOptIn` with `names`) in `PutToolPolicySettings`.
- In REST, set `webhooks` to a list of names.
- When you leave the field out, or send `null`, the list does not change. An empty list `[]`
  clears the list.

A name is `[a-z0-9_]{1,64}`. You can opt in to at most 16 names. The write fails with the reason
`invalid-webhook-opt-in` when a name is not valid. A name that the operator did not register, or
that is not open to your organization, gives a `detector_error` finding with severity `high`.

A provider runs only when your mode is `log_only` or `enforce`. The provider receives the
arguments of the tool call without redaction.

The finding of a provider has the kind that the provider declared. A policy reads it like any
other kind:

```cedar
@id("block-email-pii")
forbid (principal, action, resource)
when { context.findings.contains("pii_email") };
```

A provider that fails gives a `detector_error` finding. Its severity is the failure severity that
the operator set. A rule such as `context.max_severity >= 3` does not match a `low` failure. The
exception is an opt-in name that is `not_permitted` or `unknown_provider`: its finding is always
`high`.

When you opt out, the change applies to requests that start after the gateway refreshes its policy
cache. A request that is already in progress keeps the policy snapshot from when it was screened.
The later tool calls of that request can still go to the provider until the request ends.

During an IAM outage, a changed opt-in list does not reach a gateway. The gateway gets the new list
only when IAM is reachable again and a refresh loads it.

With fail mode `open`, the gateway uses its last known list for at most `max_stale_secs`. After that,
the tenant part is unavailable, and the gateway sends no webhook request for a new request of
that tenant. A request that started before then keeps its policy snapshot, so its later tool calls
can still go to the provider until the request ends.

### The judge model

The platform operator can configure one judge model for the gateway. The judge reads a selected
tool call and the task of the request, and it answers "block" or "allow". A block answer gives
the finding `judge_block` with severity `high`. The judge never reads a tool result.

The judge runs for your organization only when you opt in:

- In gRPC, set `judge = true` in `PutToolPolicySettingsRequest`.
- In REST, set `judge` to `true`.
- When you leave the field out, or send `null`, the flag does not change. `false` opts out.

The default is `false`. Ask your operator if the gateway has a judge.

**What the judge reads.** The judge reads the system and developer text, the first and the
latest user message, the tool name, the call arguments without redaction, and the earlier
findings of the call. The text is cut at a limit that the operator sets. This data goes to the
model endpoint of the operator.

**Which calls go to the judge.** The gateway, not the judge, selects the calls. A call goes to
the judge when the highest severity of its earlier findings is in a band (by default `low` to
`medium`), or when the operator listed its tool in `always_tools`. With the default
`max_severity` (`medium`), a call with a `high` finding already has a reason to block, so it does
not go to the judge. A call with no finding goes to the
judge only through `always_tools`. The band does not see the history findings
(`mixed_sessions`, `forged_history`, `history_truncated`).

**Your policy must read the finding.** The IAM starter policy permits every catalog tool and
reads no finding. Under it, nothing that the judge adds blocks a call. Add a rule such as:

```cedar
@id("block-judge")
forbid (principal, action, resource)
when { context.findings.contains("judge_block") };
```

Without such a rule, the judge costs tokens and blocks nothing. The starter policy
`detectors-block-high` above already blocks `judge_block`, because its severity is `high`.

**Judge failures.** A judge failure gives a `detector_error` finding with detector `judge`. Its
severity is the `failure_severity` that the operator set (default `high`). Its `version` names
the failure:

| `version` | Meaning |
|---|---|
| `timeout` | The model did not answer in the judge budget. |
| `deadline` | The decision deadline stopped the judge stage. |
| `transport` | The gateway could not reach the model endpoint. |
| `overloaded` | Too many judge requests were open in the gateway. |
| `status` | The model endpoint answered with an error status. |
| `shape` | The answer did not match the answer schema. |
| `refused` | The model refused to answer. |
| `no_text` | The request had no screen, so the judge had no message text. |
| `not_configured` | You opted in, but the gateway has no judge. Always `high`. |
| `too_large` | The call arguments were larger than the bound that the operator set (`max_argument_bytes`, by default 65536 bytes). The gateway did not send the call to the model. |
| `panic` | The judge stage failed with a defect. |

Under `detectors-block-high`, a failure at `high` blocks the call. So a judge outage blocks every
call that goes to the judge. If you want a call to go through when the judge fails, ask the
operator for a lower `failure_severity`, or use a rule on the kinds, as in "What one aggregated
`max_severity` cannot express" above. The `detectors-block-kinds` rule there does not list
`judge_block`. If you use it in place of `detectors-block-high`, also keep the `block-judge` rule
above, or add `judge_block` to the list:

```cedar
@id("detectors-block-kinds-judge")
forbid (principal, action, resource)
when { context.findings.containsAny(["secret_in_args", "injection_markers", "name_collision", "judge_block"]) };
```

This rule blocks a judge "block" verdict. It does not list `detector_error`, so a judge failure
alone does not block the call. The rule tests kinds, not severities. So a call goes through only
when it has no finding of a kind in the list, at any severity. For example, a call with a
`medium` `injection_markers` finding and a judge failure is blocked.

**Cost.** With the default billing, the judge tokens count against the token budget of your
organization. A judge call uses about 1,600 to 2,100 tokens, and more with a long system text. A
verdict from the cache costs no tokens. A failed call costs no tokens. The judge also runs and
charges in `log_only` mode, so that the decision log shows what enforcement does.

When you opt out, the change applies to requests that start after the gateway refreshes its
policy cache. A request that is already in progress keeps its policy snapshot.

## 5. Held versions

A new compiler or schema version can change how IAM compiles your set. IAM compiles your live
set again after such a change. If the output is the same, your set gets a new live version with no
action from you. If the output is different, or the compile now rejects the set, IAM keeps your
live version and stores a held version.

A held version is a proposal. The gateway never reads it. Your live set keeps working with no
change. IAM publishes no event for a held version.

1. List the held versions of your organization with
   `GET /v1/organizations/{id}/held-tool-policy-versions` (gRPC `ListHeldToolPolicyVersions`). You
   need the `ReadToolPolicies` action.
2. Read the `report` of each row. It shows the policies, conditions and schema names that differ.
   For a rejected set, it shows the rejections.
3. Accept the row with `POST /v1/organizations/{id}/held-tool-policy-versions/{version}/accept`
   (gRPC `AcceptHeldToolPolicyVersion`). Discard it with the same route and `/discard` (gRPC
   `DiscardHeldToolPolicyVersion`). You need the `ManageToolPolicies` action for both.

An accept makes the held output your next live version. Your own save of the set also replaces the
held version, because it makes a new live version. A rejected set has no output and you cannot
accept it. Change the source and save the set instead.

While a held version waits for your decision, your live set stays at the old compiler. After a
discard, IAM does not propose the same result again for the same live version and the same
compiler. In both cases, a write of your tool catalog is refused with
`tool-policy-recompile-pending`. In the first case, you accept the held version to clear this.
If the compile rejected the set, the held version has no output and an accept returns
`tool-policy-held-not-acceptable`. Correct the source and save the set to clear this. In the
second case, there is no held version, so you save the set again. In the first case, you can also
save the set again.

A save of the set or a discard removes the held version. An accept or a discard of that held
version after the save or the discard returns `tool-policy-version-not-found`. List the held
versions again.

An accept of a held version that still exists but is no longer current returns
`tool-policy-version-conflict`. This occurs when the compiler, the schema or the catalog changed
after IAM made the held version, or when a save of the set commits during the accept. List the
held versions again and use the current row, or save the set.

## 6. Error and rejection codes

A rejection is a successful response with the rejected list. An error uses the status shown.

| Reason | Form | Status | Meaning |
|---|---|---|---|
| `tool-policy-invalid` | rejection | - | The policy failed Dogwood or Cedar validation. |
| `tool-policy-shape-unsupported` | rejection | - | A block has an unsupported shape. |
| `tool-policy-lowering-failed` | rejection | - | Dogwood could not lower the policy. |
| `tool-policy-floor-permit` | rejection | - | A floor set contains a `permit`. |
| `tool-policy-id-invalid` | rejection | - | An `@id` or `@scope` is missing, duplicate, malformed or unknown. |
| `tool-policy-window-too-long` | rejection | - | A time window is longer than the limit. |
| `tool-catalog-breaks-policy` | rejection | - | A catalog write would break the live set. |
| `tool-catalog-invalid` | rejection | - | A tool name or a write breaks a limit. |
| `tool-catalog-conflict` | error | 409 `ALREADY_EXISTS` | Two tool names have the same match key. |
| `tool-policy-version-conflict` | error | 409 `ABORTED` | The expected version or catalog revision is not current. |
| `tool-policy-recompile-pending` | error | 409 `FAILED_PRECONDITION` | The live set is from an older compiler or schema. |
| `tool-policy-compiler-unavailable` | error | 503 `UNAVAILABLE` | The compiler crashed, timed out or broke the protocol. |
| `tool-policy-compiler-busy` | error | 429 `RESOURCE_EXHAUSTED` | The compiler is busy. Try again. |
| `tool-policy-held-not-acceptable` | error | 409 `FAILED_PRECONDITION` | The held version has no output because its compile failed (reason 63). |
| `tool-policy-version-not-found` | error | 404 `NOT_FOUND` | The version does not exist, or it is not live or superseded. It is also the answer for a held version that is gone. |
| `tool-policy-mode-transition-invalid` | error | 409 `FAILED_PRECONDITION` | The first enable must go to `log_only` (reason 61). |
| `tool-policy-history-unsupported` | rejection | - | The set has a history rule (reason 62). Not yet available. |
| `invalid-webhook-opt-in` | error | 400 `INVALID_ARGUMENT` | A webhook name is not `[a-z0-9_]{1,64}`, or the list has more than 16 distinct names (reason 64). The field is `webhooks`. |
| `tool-grant-unknown-tool` | rejection | - | A name that the save adds is not in the tool catalog (reason 71). |
| `tool-grant-exceeds-parent` | rejection | - | A name that the save adds is not allowed by the grants above the subject (reason 72). |
| `tool-grant-subject-invalid` | rejection | - | The subject does not exist, or is a revoked API key (reason 73). A team, project or key of another organization gets `PermissionDenied`, because the caller has no rights there. |
| `tool-grant-subject-archived` | rejection | - | A team or project is archived, and its parent is live (reason 74). A key whose scope node is archived, or a subject whose parent is archived, gets `PermissionDenied`. |
| `tool-grant-set-too-large` | rejection | - | The generated grant rules are over `max_grant_bytes`, or a grant names more tools than `max_tools` (reason 75). The console refuses a grant of more than 2000 names before IAM sees it, so a `max_tools` above 2000 does not raise that limit for the console. On `CreateProject` and on a catalog write it is an error with 409 `FAILED_PRECONDITION`. |

## 7. MCP servers (SMA-756)

Your MCP clients can connect to your MCP servers through the AI Gateway. The gateway then applies
your tool policies to the tools of each server. It hides a tool that your set does not permit, and
it blocks a call that your set does not permit. It also screens each tool result. The gateway
supports the MCP streamable HTTP transport and the tools of a server only. It does not forward
resources, prompts, sampling, elicitation, roots or tasks.

The platform operator must turn on the MCP routes. The operator steps are in section 14 of the
runbook.

### Register a server

You register each server with a label and a URL. The label is the namespace of the tools of the
server. The `ManageMcpServers` action writes the registry, and the `ReadMcpServers` action reads
it. The `org_admin` role has both.

| Step | HTTP | gRPC |
|---|---|---|
| Add or change a server | `PUT /v1/organizations/{id}/mcp-servers/{label}` with `{"url": "...", "enabled": true}` | `PutMcpServer` |
| Remove a server | `DELETE /v1/organizations/{id}/mcp-servers/{label}` | `DeleteMcpServer` |
| List the servers | `GET /v1/organizations/{id}/mcp-servers` | `ListMcpServers` |

- A label has 1 to 64 characters from `A-Z`, `a-z`, `0-9`, `_` and `-`.
- A `PUT` with the same spelling of a label changes the server. A label that differs from an
  existing label only in letter case gets `mcp-server-duplicate-label`.
- The URL uses `https` or `http`. It has a host. It has no user information, no query and no
  fragment. It has at most 2048 bytes. Do not put a secret in the URL.
- IAM stores the normalised form of the URL and returns that form.
- An organization can have at most 50 servers. The platform operator can change this limit.
- A disabled server is the same as an unknown label for the gateway.

IAM checks the syntax of the URL only. The gateway checks the address of the server when it
connects. The gateway refuses private, loopback and link-local addresses, unless the platform
operator allows a private range for your organization. Plain `http` works only to such a private
range. Ask the platform operator for a private range for an in-cluster server.

**Warning: a URL change moves your permits to a different server.** A `PUT` can change the URL of
an existing label. Each policy that names a tool of the label then applies to the new server. A
`permit` on `github.create_issue` then permits `create_issue` on the new server. Do not change a
URL unless the new server is the same service. The audit event of the change has
`url_changed = true`.

### Give a caller access

The system role `mcp_user` holds the action `InvokeMcpTool`. A caller needs this action to use the
MCP routes of the gateway. Grant the role at the organization, at a team or at a project. The role
`gateway_user` does not hold the action, so a key for the LLM routes does not get MCP access. The
gateway checks the action on each request, with the credential of the caller.

### Connect a client

The MCP endpoint of a server is `https://<gateway host>/mcp/{label}`. A client sends these headers:

- `Authorization` holds the Paigasus credential: an API key, or an OIDC bearer token with the
  `paigasus-org` header. The gateway never sends this credential to the MCP server.
- `paigasus-upstream-authorization` holds the credential for the MCP server, for example
  `Bearer <token>`. The gateway sends its value as `Authorization` to the server of the label. It
  sends it to no other host. The gateway does not log, store, hash or measure the value.

The gateway supports the MCP versions `2025-06-18`, `2025-11-25` and `2026-07-28`. The versions
`2025-06-18` and `2025-11-25` are the legacy era. The version `2026-07-28` is the modern era. The
era rules are different, so read the two parts below.

From a legacy client, the gateway forwards only `Content-Type`, `Accept`, `Mcp-Session-Id` and
`MCP-Protocol-Version`. From a modern client, it forwards `Content-Type`, `Accept` and the
`Mcp-Param-*` headers. It writes `MCP-Protocol-Version`, `Mcp-Method` and `Mcp-Name` itself, from
the values that it checked. Both eras also use `paigasus-upstream-authorization`, as above.

**The same era on both sides.** The gateway does not translate between the eras. A modern client
needs a server that supports `2026-07-28`. A legacy client needs a server that supports the legacy
era. A request selects its own era, and the gateway keeps no era record.

**Legacy clients.** The gateway lowers a newer version in `initialize` to `2025-11-25`. Every
legacy request after `initialize` must have the `MCP-Protocol-Version` header with a legacy
version. A request without it gets 400 `mcp-protocol-unsupported`. A legacy request whose `_meta`
names a modern version, or a version that differs from the header, gets 400 and `-32020`.

The gateway does not support a stream resume. A legacy `GET` with `Last-Event-ID` gets 400
`mcp-protocol-unsupported`.

### MCP `2026-07-28`

A request is modern when it is a `POST` with `MCP-Protocol-Version: 2026-07-28` and it is not
`initialize`. A `GET` or a `DELETE` with that header gets 405 with `Allow: POST`. A `POST` with a
later unknown version gets 400 and `-32022`. The platform operator can turn off the modern era.
Then each `2026-07-28` request gets 400 `mcp-protocol-unsupported`.

The gateway forwards `server/discover`, `tools/list` and `tools/call` only. Every other method gets
404 and `-32601`. The method `subscriptions/listen` is not yet available (SMA-1023). So the gateway
also removes `tools.listChanged` from the `server/discover` result. It removes every other server
capability except `tools`, and it removes `instructions`.

**Headers.** The client must send `Mcp-Method` with the value of `method`. For `tools/call`, the
client must also send `Mcp-Name` with the value of `params.name`. Use the bare tool name of the
server, for example `create_issue`, and not `github.create_issue`. A header value can have the form
`=?base64?{value}?=`, with the standard base64 alphabet and padding. A missing header, a duplicate
header or a value that does not match the body gets 400 and `-32020`. The gateway decides from the
body only.

**`_meta`.** Each request must hold `io.modelcontextprotocol/protocolVersion` and
`io.modelcontextprotocol/clientCapabilities` in `params._meta`. A missing field gets 400 and
`-32602`.

**Client capabilities.** The gateway replaces the client capabilities with `{}`. It also removes
`io.modelcontextprotocol/logLevel`. So the server cannot ask the client for input. A tool that
needs a client capability does not work through the gateway. When the server answers `-32021` for
such a tool, the client gets that error with the reason `mcp-capability-removed`.

**Calls with several round trips.** A server can answer a `tools/call` with `resultType`
`input_required` and a `requestState`. The gateway passes such a result to the client. It refuses a
result that asks for input (`inputRequests`). It also refuses an `input_required` result with other
members, and a result with another `resultType`. A request with a non-empty `inputResponses` gets
400 and `-32602`. The gateway decides each retry again, as a new call, with a new decision record.

**Warning: the gateway cannot read `requestState`.** Some servers take the effective input of a
retry from `requestState`, for example the first arguments. Your policy does not see that input.
Make sure that your server protects `requestState`.

**Warning: the gateway does not check `Mcp-Param-*` headers.** It forwards them as the client sent
them. The server must check them against the body. A proxy between the gateway and the server can
act on a header value that your policy did not decide.

**List caching.** The gateway sets `cacheScope` to `"private"` in each `tools/list` and
`server/discover` result. It also limits `ttlMs` to a maximum that the platform operator sets. The
default maximum is 60000 milliseconds. So a client can show a tool for that time after a new
policy hides it. A missing or invalid `ttlMs` becomes 0. The gateway still decides each call.

**Sessions.** Each modern request has its own random history session. The gateway ignores
`Mcp-Session-Id` on a modern request. So a call and its retry are in two sessions, and a session
rule never sees an earlier call.

This is a known limit. Where history rules are on, a session-scoped history rule does not count
across modern requests. A modern call and its retry fall into two history sessions. SMA-1025 tracks
a fix.

**When the server is legacy.** The gateway sends a modern request to the server without knowing
its era. When the answer shows a legacy server, the client gets 400 with the gateway envelope and
the reason `mcp-protocol-unsupported`. A TypeScript SDK client in the `auto` mode and an rmcp
client in the `Auto` mode then fall back to `initialize`. A client in the `pin` mode (TypeScript)
or the `Discover` mode (rmcp) gets an error. These two modes cannot use a legacy server.

**Era cache of clients.** The two SDKs keep no automatic era cache. A TypeScript host can store
the `prior` verdict and give it to the next connection. Such a host must use the full URL as the
key. All your server labels share one origin, so a key by origin can select the wrong era.

### Put the tools of a server in your catalog

In `enforce` mode, the gateway hides each tool that is not in your catalog. So the MCP endpoint
cannot show you the full list. Use the export route of the gateway, and then import the list into
IAM:

1. Read the tools of the server:
   `GET https://<gateway host>/mcp/{label}/tools`, with your Paigasus credential in
   `Authorization` and the server credential in `paigasus-upstream-authorization`. The answer is
   `{"tools": [...]}`, with every tool of the server. The gateway applies no policy and no
   detector to this list.
2. Import the list:
   `POST /v1/organizations/{id}/tool-imports` with
   `{"format": "mcp_tools_list", "document": <the answer of step 1>, "namespace": "{label}",
   "expected_catalog_revision": N}` (gRPC `ImportTools`).

The export route needs the action `ManageToolCatalog`. It does not need `InvokeMcpTool`. Use an
OIDC user, or an API key with the organization as its scope. A key with a team or a project scope
gets 403 `insufficient-permissions` from the gateway. Reason: IAM does not apply the scope of an
API key to this check, so the gateway refuses a narrower key itself.

When the modern era is on, the gateway first asks for the list with a `2026-07-28` request. A
failure after the first page fails the export. If the first answer is not a valid list, the gateway
opens its own legacy session with the server. It also does this when the modern era is off. It
closes the session at the end. The export has limits: at most 20 pages and at most 4 MiB. Over a
limit, the answer is 502 `mcp-upstream-unavailable`. The export writes no decision record and no
history.

### Tool names

- The name of an MCP tool in your policies is `{label}.{name}`. A call to `create_issue` on the
  server `github` is `Pgs::Gateway::Action::"github.create_issue"`.
- The name part accepts the MCP grammar: `A-Z`, `a-z`, `0-9`, `_`, `-` and `.`, 1 to 128
  characters. A qualified name splits at the first dot only. So `github.repos.list` is the tool
  `repos.list` on the server `github`.
- `ImportTools` puts a name outside the grammar in `skipped` with the type `invalid_name`.
- The gateway always hides a tool with a name outside the grammar. It also refuses a call to such
  a name in every mode. That call gets the notice result. The gateway counts it, but it writes no
  decision record.

**The case rule.** The catalog compares names in lower case. MCP says that tool names are case
sensitive. So `Search` and `search` on one server are one Cedar action. When a `tools/list` page
has both, each one gets the finding `name_collision`. The finding goes to the metrics only. A
`forbid` that reads `name_collision` has no effect on MCP tools. The list decision drops each
`forbid` that reads findings, and a `tools/call` has no list. So both tools stay visible. The
gateway decides a call to either one as the same action.

**One namespace with Responses.** The label shares the namespace of the OpenAI Responses
`server_label`. The LLM path decides a hosted MCP approval as `server_label.name`. If you use the
same label on both paths, one set of catalog names applies to both.

### What the gateway decides

- **`tools/list`.** The gateway decides each tool with the optimistic evaluation, as for a tool
  definition on the LLM path. It hides a tool only when no input can make the call allowed. A tool
  that is not in your catalog has the parent `Unregistered`, so the starter policy hides it. Each
  hidden tool gives one decision record with the action "remove definition".
- **`tools/call`.** The gateway decides the call with `context.input` equal to `params.arguments`.
  The gateway refuses a call whose arguments hold two keys that differ only in letter case, for
  example `path` and `Path`. The client gets the JSON-RPC error `-32600`, and the server gets
  nothing. A denied call does not go to the server. The client gets a normal MCP result with
  `isError: true` and one text item:
  `[paigasus] tool call "github.search" was blocked (policy). ref=<decision id>`. The model can read
  the notice and continue.
- **The result.** The built-in detectors screen every text that a model can see. These texts are:
  - each `text` item;
  - the text of an embedded `resource`;
  - the `uri`, `name`, `title` and `description` of a `resource_link`;
  - `structuredContent`, as JSON text;
  - the `message` and `data` of an error from the server.

  The result decision uses the two evaluations of "How a tool result is decided" in section 4. The
  gateway replaces a blocked result as a whole, with this text:
  `[paigasus] tool result for "github.search" was replaced (tool-result-blocked).` The gateway never
  edits the text of a result.
- **Images, audio and other shapes.** The detectors cannot read an `image` item, an `audio` item or
  an item of an unknown type. Such an item gives a `detector_error` finding with the rule
  `unscanned_shape`. The detectors still scan the text items of the same result. These shapes also
  give `unscanned_shape`:
  - a result that is not an object, or a result with no `content`;
  - a result member other than `content`, `structuredContent`, `isError` and `_meta`, for example
    the `toolResult` of the version 2024-11-05. A modern result can also hold `resultType`;
  - an error that is not an object, or an error `message` that is not a string.

  Your policy on `detector_error` decides.
- **Keys that differ only in letter case.** A server answer with two such keys in one object is
  malformed, at every depth. The gateway does not forward it. In `enforce` mode the client gets
  the result notice, and in the other modes `mcp-upstream-unavailable`. This rule has no key list.
  So a `tools/list` page is malformed when the `properties` of an `inputSchema` or `outputSchema`
  hold two keys that differ only in case. The client gets `mcp-upstream-unavailable` for that page.
- **A result over the size cap.** The gateway cannot scan it. The client gets the result notice in
  every mode. The record is `REPLACE_RESULT` with the basis `too_large`.

The modes apply as on the LLM path:

| Mode | `tools/list` | `tools/call` | The result |
|---|---|---|---|
| `off` | Hides nothing for your set. Records nothing. | Forwards. | Not screened for your set. |
| `log_only` | Hides nothing for your set. Records each tool that `enforce` would hide. | Forwards, and records a deny. | Passes. The record of a result that `enforce` would replace is `REPLACE_RESULT` with `enforced = false`. |
| `enforce` | Hides each denied tool. | Sends the notice for a deny. | Replaces a blocked result. The record is `REPLACE_RESULT`. |

A `SCREEN_RESULT` record means that the result had findings, but the findings changed nothing. A
platform floor deny applies in every mode, also in `off`. When the gateway cannot load your set,
your fail mode decides, as on the LLM path.

The webhook providers and the judge model do not run on the MCP path. Detectors that read the
conversation, for example `unseen_host`, have no conversation on the MCP path. They give no
finding.

### The request facts on the MCP path

- `context.request.model` is the empty string `""`.
- `context.session.turn` is `0`. The MCP path has no conversation turns.
- `context.request.scope` and `context.request.key` are the same as on the LLM path. See "Narrow by
  team or key" in section 3. The match is a string match with no hierarchy. For an OIDC caller,
  the scope is the organization PRN and the key is `""`. The two examples in section 3 use the
  action `github.delete_repo`. They apply to the tool `delete_repo` of the server with the label
  `github`.
- The decision records have the ingress `mcp`. The namespace of the tool is the label, and the
  name is the bare tool name.

### Sessions

These rules apply to the legacy era. For the modern era, see "MCP `2026-07-28`" above.

- The server issues `Mcp-Session-Id`. The gateway passes it to the client with no change.
- The history session is a keyed hash of your organization, the principal, the label and the
  session id. So two principals never share a history session, also when the server gives the same
  session id to both.
- **A stateless server.** A server that issues no session id makes each request its own session.
  Then a session rule never sees an earlier call.
- **Two paths.** A session rule sees only the events of its own path. A call on the MCP path is not
  in the session of an LLM conversation, and the opposite is also true. The two paths share the
  principal history and the key history.
- A server can give one session id to two callers. The server must bind its session to the
  credential. The gateway sends the upstream credential with each request.

### Error codes of the MCP routes

| Reason | Status | Meaning |
|---|---|---|
| `mcp-server-not-found` | 404 | The label is unknown, disabled or of a different organization, or the key has the root scope. All give the same answer. |
| `mcp-registry-unavailable` | 503 | The gateway cannot read the registry of your organization now. Try again. |
| `mcp-upstream-unavailable` | 502, or a JSON-RPC error | The gateway cannot reach the server, or the address check refused it. Or the server answered 3xx, 5xx or another status that the gateway does not handle. Or a time limit or a cap stopped the answer. One reason covers all of these. |
| `mcp-upstream-unauthorized` | 502 | The server answered 401 or 403. Check the value of `paigasus-upstream-authorization`. |
| `mcp-protocol-unsupported` | 400, or a JSON-RPC error | The version is missing or not supported, or a legacy `GET` has `Last-Event-ID`. Also: a modern request reached a legacy server, or the platform operator turned off the modern era. With the code `-32022`, the request has a later unknown version. |
| `mcp-capability-removed` | the status of the server, with `-32021` | The server needs a client capability, and the gateway removed all of them. |
| `rate-limited` | 429 | The request rate, or the cap of open streams. The answer has `Retry-After`. |

The modern era also uses these JSON-RPC errors and statuses:

| Code | Status | Meaning |
|---|---|---|
| `-32020` | 400 | A header is missing, duplicate or invalid, or it does not match the body. A legacy request with a contradicting `_meta` version also gets it. |
| `-32022` | 400 | A later unknown version. `data.supported` lists the versions of the gateway. |
| `-32600` | 400 | A batch, a notification, a response or a malformed body. |
| `-32601` | 404 | A method that the gateway does not forward. |
| `-32602` | 400 | A missing `_meta` field, a non-empty `inputResponses`, `params.task` or a related task. |
| none | 405 | A `GET` or a `DELETE` with `MCP-Protocol-Version: 2026-07-28`. |

For a modern request, a server answer of 400, 404 or 405 keeps its status only when it is a modern
error. These are `-32020` and `-32021` on 400, 404 or 405, and `-32601` on 404. A `-32022` on 400
is also one, when its `data.supported` names `2026-07-28`. Every other answer of these statuses
shows a legacy server, and the client gets 400 `mcp-protocol-unsupported`.

For a legacy request, a server answer of 400, 404 or 405 goes to the client with the same status. A 404 means that the
session expired: the client must send `initialize` again. The body goes with the status only when
it is a JSON-RPC error with the id of the request, or with the id `null`. The gateway screens the
error of a `tools/call` as it screens a result. In `enforce` mode a blocked error becomes the result
notice, with the status 200. The gateway does not send any other body, for example a result, a
server request or an error with another id. The client then gets the status with an empty body.
A server answer of 429 goes to the client as 429 with `Retry-After`. A JSON-RPC error of the
gateway has the reason in `error.data.reason`.

The registry calls of IAM can give these rejections:

| Reason | Status | Meaning |
|---|---|---|
| `mcp-server-label-invalid` | 400 `INVALID_ARGUMENT` | The label breaks the label rules (reason 66). |
| `mcp-server-url-invalid` | 400 `INVALID_ARGUMENT` | The URL breaks the URL rules (reason 67). |
| `mcp-server-limit-exceeded` | 409 `FAILED_PRECONDITION` | The organization has the maximum number of servers (reason 68). |
| `mcp-server-duplicate-label` | 409 `ALREADY_EXISTS` | The label differs from an existing label only in letter case (reason 69). |

## 8. Tool grants (SMA-917)

A tool grant limits the tools that an API key can call. You set a grant on a team, on a project
or on a key. IAM turns each grant into a Cedar `forbid` rule. The gateway enforces the rule with
your tenant policies. The gateway code does not change.

### What a grant does

- A grant limits API keys only. It does not limit a person who signs in. A person who signs in
  always has the organization as the scope, so no grant applies.
- A grant lists the tools that stay allowed. A tool that is not on the list is blocked.
- A grant can only remove tools. It cannot permit a tool that your tenant policies forbid.
- A subject with no grant inherits the tools of the level above.
- An empty grant blocks all tools for that subject.
- A new catalog tool is blocked for a subject with a grant until an admin selects it.
- A save that adds a tool which the level above does not allow gets `tool-grant-exceeds-parent`.
- A save that removes a tool always works. A stored name that a level above now blocks does not
  cause a rejection.
- A save that adds a name that is not in the catalog gets `tool-grant-unknown-tool`.

### Who edits which grant

An admin of the level above the subject edits the grant of the subject.

| Subject | Who can edit, with the starter roles |
|---|---|
| team | `org_admin` |
| project | `org_admin`, and `team_admin` of that team |
| key | admins of the org, the team or the project of the key |

The reason is this. A team admin must not delete the restriction that an org admin set on the
team. Only an org admin restricts a team. The actions are `ManageToolGrants` (write) and
`ReadToolGrants` (read). The roles `org_admin`, `team_admin` and `project_admin` have both
actions. The role `org_member` has neither.

A lower admin can edit a grant that a higher admin saved. For example, a `team_admin` can edit
the grant of a project in the team, also when an org admin saved it. The grant of the level above
still binds, so the lower admin cannot exceed it. Each grant shows `set_by` and `set_at_level`.
The value `set_at_level` is the level at which the save was authorized, found from the top down.
An org admin who saves a project grant shows `org`.

When an admin reads a grant, the answer lists the catalog tools that the parent levels allow. For a team, this is the full catalog.

A save of a grant for a team or project that is itself archived gets `tool-grant-subject-archived`.
This holds only when its parent is live. A save for a key whose scope node is archived gets
`PermissionDenied`. A save for any subject whose parent is archived gets `PermissionDenied` too.
The audited check at the parent node runs first, and `forbid-archived-writes` denies there.
Archived status is the effective status. A save for a
revoked key gets `tool-grant-subject-invalid`. A key id that does not exist gets
`PermissionDenied`, not a subject error. So a caller cannot probe key ids.

A delete returns revision 0. Grants have gRPC calls and console screens only. They have no REST
routes.

The console screens are in two places. Teams and projects have them in the IAM console: open the
team or project page, then Tools. API keys have them in the gateway console: open the settings
page, then the service account, then the key, then Tools.

### The generated rules

The rule ids are `grant/team/<uuid>`, `grant/project/<uuid>` and `grant/keys/<hash>`. The
`<hash>` is 16 hex characters of a blake3 hash of the tool name list. Keys with the same list share
one rule. A hash collision adds the suffix `-2`. The decision
trace shows these ids with the origin `tenant`. The id prefix `grant/` is reserved. A tenant
policy with an `@id` that starts with `grant/` gets `tool-policy-id-invalid`. The compiler
already refuses a `/` in an `@id`. So the reservation is a second protection.

An empty list of tool names gives a rule with no `unless` clause. The rule then blocks every tool.

The hand-written examples in section 7 stay valid. They do not use the `grant/` prefix.

### Modes and fail modes

- Grants follow the mode of your tool policy set. In mode `off` the gateway does not enforce a
  grant. In mode `log_only` the gateway records the grant decision and does not block the call.
- Without a live tenant set, IAM serves no grant rules, whatever the stored mode is. The grant
  answer then reports `NO_TENANT_SET`. Turn on your tool policy set first.
- With fail mode `open`, the gateway uses its last known list for at most `max_stale_secs`. After
  that, the gateway stops the grants and the tenant set together.

### When a change takes effect

A grant save publishes the event `iam.policy.tool_set.published`. The gateway drops its cached
sets on this event only when it has the `[iam_events.nats]` subscription (the deprecated name is
`[tool_policy.nats]`). Then the next request
loads the new rules. Without the subscription, the change arrives at the next refresh. The
setting is `tool_policy.refresh_secs` and the default is 30 seconds. So a change takes effect at
the next load, not at the moment of the save.

A grant save does not change the version of your tenant set. A policy editor does not get a
version conflict after a grant edit.
