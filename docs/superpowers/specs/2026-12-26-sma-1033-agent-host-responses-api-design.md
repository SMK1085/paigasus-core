# SMA-1033: agents on the OpenAI Responses API

Status: approved by Sven on 2026-12-26 (gate 1). Linear: SMA-1033. Helikon prerequisites: SMA-983, SMA-980. Follows SMA-996, spec
`2026-12-23-sma-996-agent-host-openai-adapter-design.md` (named "the SMA-996 spec" below).

## 1. Intent

Agents call OpenAI-family models only on Chat Completions (SMA-996 D9). GPT-6 models refuse
function tools there, unless the request has `reasoning_effort: "none"`. Some refuse them always
(`gpt-6.1-sol`, `gpt-6-astra`). So a GPT-6 agent with tools cannot run. The short path with
`reasoning_effort: "none"` is cancelled (SMA-1032), so this change is the only path.

This change lets an agent use a model with `api_support` `RESPONSES`. The agent host calls
`/v1/responses` of the gateway. The vendor stores no conversation state. The agent host keeps the encrypted
reasoning items in its own session history and sends them back.

## 2. Goals, non-goals, anti-goals

Goals:

- G1. An agent on a `RESPONSES` model completes a run with several tool turns. Each request after
  the first contains the reasoning items of the earlier turns, in their original order.
- G2. Each Responses request of the agent host has `store: false`.
- G3. `CreateAgent` and `UpdateAgent` accept a `RESPONSES` model.
- G4. The docs say that the operator must turn on the gateway route.
- G5. An error on this route has the same run class as the same error on Chat Completions.

Non-goals:

- No change for Anthropic models, and none for `BOTH` or `CHAT_COMPLETIONS` models (D2).
- No gateway code change. The gateway already passes `store`, `include` and reasoning items
  without a change (its tool policy can edit tool outputs and tool lists, as on Chat).
- No setting for reasoning effort, reasoning summaries or `reasoning.context`.
- No exact breaker key for 5xx faults (SMA-996 spec, section 13). It needs a Helikon core change,
  and no acceptance criterion needs it.
- No migration of `api_support` values in IAM.

Anti-goals:

- An agent that works today must not fail after the upgrade.
- A history that the translator cannot rebuild must not make a request fail.
- Reasoning content, encrypted or not, must not be in a log line or an error text.

## 3. Decisions

| Id | Decision | By |
|---|---|---|
| D1 | One spec covers the Helikon release and the agent host. The Helikon release comes first. | Sven, 2026-12-26 |
| D2 | A `BOTH` model stays on Chat Completions. Only `RESPONSES` selects the new route. A model with no stored value reads as `BOTH`, so an admin must set `gpt-6-luna` to `RESPONSES`. Rejected: Responses for `openai` `BOTH` models (each such agent stops with 404 while the gateway route is off); a host setting (one more thing to configure). | Sven, 2026-12-26 |
| D3 | Helikon stores the layout of the whole response in one `ProviderData` part (section 5.2). Rejected: one part for each reasoning item (parallel calls can go back in another order, and `phase` is lost). Rejected: state at the vendor with `previous_response_id` (against the intent). | Sven, 2026-12-26 |
| D4 | The agent host sends back all reasoning items of the stored history, not only those of the current run. OpenAI says to replay all items, and it leaves out the ones that it does not use. On GPT-6.2 and later this helps only inside one run, if the agent has memory text (F10). Rejected: only the reasoning of the current run (smaller requests, but it loses the reasoning of earlier runs where it still works). Rejected: a stored history that keeps the memory text (it reverses a rule of the session store). | author |
| D5 | The reasoning items go back only to the model that made them: the same provider name and the same model name. `phase` goes back only with the same provider name. All other parts of the layout still apply. | author |
| D6 | With `store(false)`, Helikon also sends `include: ["reasoning.encrypted_content"]`. OpenAI now returns the content by default and calls the value legacy, but still accepts it. Other vendors can need it. OpenAI accepted it for `gpt-4.1`, which has no reasoning (gateway recording M6). | author |
| D7 | The Helikon release reads an in-band Responses `error` event from the raw JSON and maps the code `upstream-error` to `Unavailable` (section 5.3). | author |
| D8 | The agent host has no more `ApiUnsupported` verdict, because it can serve every known value. The error code `model-api-unsupported` stays in the contract, because the gateway uses it. | author |
| D9 | A live spike against OpenAI comes before the Helikon implementation (section 5.0). The layout is stored in Postgres, so its format must be correct in the first release. | author |
| D10 | If the vendor refuses a reasoning item (400 `invalid_encrypted_content`, or 400, 404 or 422 with a reasoning item without `encrypted_content`), Helikon sends the request one more time with no reasoning items (section 5.4). Without this, each later event of the thread fails until the thread TTL ends. | author |

## 4. Facts that the design depends on

OpenAI docs, read on 2026-12-26 (guides "Reasoning", "Function calling", "Conversation state",
"Keep the prefix unchanged"):

- F1. In stateless mode, the client sends all output items back in their original order.
- F2. The complete `encrypted_content` is in `response.output_item.done`. The value in the terminal
  event is different (26 of 26 recorded streams), so the two are never compared.
- F3. OpenAI removes reasoning items that do not fit (another model family, another organization).
  From GPT-6.2, it also removes the items that follow a changed history. The docs describe removal,
  not an error. The response field `input_transformations` shows it.
- F4. The client sends back the `phase` of each assistant message.
- F5. Not documented: if other whitespace or key order in `arguments` is a changed history, and if
  a missing item `id` is one.

Helikon and agent host code:

- F6. Core merges all text of a turn into one part and sorts the tool calls of a turn by `call_id`.
  A `ProviderData` part passes through core unchanged. Its position has no meaning.
- F7. The agent host stores `ProviderData` parts as `jsonb` and sends them back. The key order of
  objects changes on that way. Strings do not change, except that U+0000 is replaced.
- F8. The model of a thread can change: `UpdateAgent`, or an IAM change behind the same name. The
  history stays.
- F9. No path splits a tool call from the assistant message before it.
- F10. The agent host changes its own history. A run sends the memory text and the events in one user
  message, but the stored row has no memory text (`runner.rs` `user_message`, `session_store.rs`
  `prepare_rows`). So the next run, and a run that resumes after an approval, send another prefix.
  With F3, GPT-6.2 and later then remove the reasoning from before that point. Inside one run the
  prefix does not change.
- F11. `async-openai` converts all input items in one step. It knows only two `phase` values, so one
  unknown value fails the full request.

## 5. Helikon release (`paigasus-helikon-providers-openai`)

Only this crate changes. Core and the other providers do not change.

### 5.0 The live spike (first task, a gate)

It uses a small script, a GPT-6 model with tools, `store: false` in every call, and a GPT-6.2 or
later model if the account has one. It answers:

1. Does the vendor accept replayed messages and calls with their `id`, and without it?
2. Is `input_transformations` empty in each case? Is it empty if `arguments` has another key order?
3. What is the answer to a damaged `encrypted_content`: status, code and message?

Rules for the result:

- The replay sends the `id` values if the vendor accepts them, because the docs say to replay the
  items as they are. If the vendor refuses them, the replay leaves them out.
- If both forms give removed items inside one tool loop, the work stops and Sven decides.
- If question 3 gives another code than `invalid_encrypted_content`, section 5.4 uses that code. If
  the vendor drops the item with no error, section 5.4 stays for other vendors.

**Results, 2026-12-26.** Live requests with `store: false`, 3 for each case. The first response had a
commentary message, a reasoning item and a call. `gpt-6-luna` ran with the default effort,
`gpt-6.3-astra` with effort `high`, because it did not reason on the first prompt.

| Replay | `gpt-6-luna` | `gpt-6.3-astra` |
|---|---|---|
| With ids, in the form that `async-openai` writes | 200, nothing removed | 200, nothing removed |
| No ids on messages and calls | 200, nothing removed | 200, nothing removed |
| Other key order in `arguments` | 200, nothing removed | 200, nothing removed |
| Damaged `encrypted_content` | 400 `invalid_encrypted_content` | 400 `invalid_encrypted_content` |
| One more text part before the prompt (F10) | 200, nothing removed | 200, 1 reasoning item removed, `prefix_mismatch` |
| No reasoning item | 200, nothing removed | 200, nothing removed |

The replay sends no `id` on messages and calls. This changes the first rule above. A second set of
live requests on the same day, two for each case, gave the reason:

| Replay | No `store` in the request | `store: false` |
|---|---|---|
| Ids on messages and calls, reasoning left out | **400**: the item "was provided without its required 'reasoning' item" | 200 |
| No ids on messages and calls, reasoning left out | 200 | 200 |
| No ids on messages and calls, with reasoning | 200, nothing removed | 200, nothing removed |
| Reasoning with an unknown `id` and no `encrypted_content` | **404**: the item is "not found" | not tested |

The 400 has no code. The replay leaves reasoning out after a change of the model and in the second
request of section 5.4, so ids can make a request fail. The form without ids works in each case. The
404 is the expected answer after OpenAI deletes a stored response (not tested), so section 5.4
handles it too. The
`include` value of D6 gives 200 on `gpt-4o`, `gpt-4o-mini`, `gpt-4.1` and `gpt-4.1-mini`.

Section 5.4 uses the code `invalid_encrypted_content`. The memory
case shows that `input_transformations` reports a removal. F5: the tested models accept another key
order and missing ids. The stored `arguments` string stays in the layout, because OpenAI does not
document this.

Two more live results of 2026-12-26:

- `gpt-4o`, `gpt-4o-mini`, `gpt-4.1`, `gpt-4.1-mini`, `gpt-6-astra`, `gpt-6.1-sol` and
  `gpt-6.3-astra` accept the `phase` of a `gpt-6-luna` message. So `phase` does not depend on the
  model name. Other servers are not tested.
- OpenAI accepts a reasoning item with `id: null`. The typed input item writes this for a stored
  item with no `id`.

### 5.1 `store(bool)` (SMA-983)

`OpenAiModelBuilder::store(bool)`:

- Not set: neither backend sends `store`, as today.
- `store(false)` on Responses: `store: false` and the `include` value of D6.
- `store(true)` on Responses: `store: true`, no `include`.
- On Chat Completions, the value goes into the `store` field of that API. No `include`.

The rustdoc says that `previous_response_id` needs a stored response.

### 5.2 The response layout (SMA-980)

The crate exports the key as a `pub const` with the value `"openai_responses"`. One response gives
at most one part, with `call_id: None` and this `data`:

```json
{
  "v": 1,
  "origin": { "provider": "openai", "model": "gpt-6-luna" },
  "items": [
    { "type": "reasoning", "item": { "id": "rs_1", "summary": [], "encrypted_content": "..." } },
    { "type": "message", "id": "msg_1", "phase": "commentary", "chars": 42 },
    { "type": "call", "id": "fc_1", "call_id": "call_9", "arguments": "{\"b\": 1, \"a\": 2}" },
    { "type": "other" }
  ]
}
```

- `origin` is the provider name and the model name of the builder.
- `chars` is the number of Unicode scalar values in the output text and refusal text of the done
  item. The deltas are not counted.
- `other` marks an item of a type that Helikon does not know, a malformed item, or a function call
  that did not complete. It keeps the position only.
- The `id` values are always stored. The replay does not send the `id` of a message or a call.
- `arguments` is the exact string of the vendor (F5, F7).

**Capture.**

1. The translator reads each `response.output_item.done` event as raw JSON, before the pre-pass
   removes unread items. It keeps the items in `output_index` order.
2. For each `output_index` with no `output_item.done` event, it reads the item from
   `response.output` of the terminal event.
3. It emits one `ModelEvent::ProviderData` before `Usage` and `Finish`, on `response.completed`
   and `response.incomplete`.
4. It emits nothing if the response has no reasoning item and no `phase`. So the history of a model
   without reasoning does not change.
5. It does not store a function call whose `status` is not absent or `completed`, as the call
   emission does today.
6. Capture never ends the stream with an error. An item with a wrong shape is not stored, with a
   debug line that holds the item type only. An unknown `phase` value is stored as no `phase`.
7. A malformed item, an item with no string `type`, and a function call that did not complete
   become `other`. So they keep their position, and the terminal event does not replace them.

**Replay.** `to_responses_input` treats an assistant message with a layout part, and the tool calls
that directly follow it, as one group. Tool calls nested in the message (`ToolUse`) are calls of the
group too. It emits the items in layout order:

- **Message.** If the sum of all `chars` is equal to the length of the text of the group, each entry
  gets its slice of the text and its `phase`. If not, the first message entry gets the full text and
  its `phase`, and the other message entries are left out. If the group has text and the layout has
  no message entry, the text goes first. An entry with `chars: 0` is left out. A message has its
  `phase` only if the provider name of `origin` is equal to the provider name of this model. The
  model name does not matter for `phase` (section 5.0).
- **Call.** The entry gives the tool call of the group with that `call_id`. If the stored
  `arguments` string parses to the same JSON value as the arguments of the call, the request has the
  stored string. If not, it has the serialized arguments, as today. An entry with no call in the
  group is left out. Each call is used one time, also if two entries have the same `call_id`. A call
  with no entry goes after all entries.
- **Reasoning.** The request has the item only if all of these are true:
  - `origin` is equal to the provider name and model name of this model (D5).
  - The item has the shape of a reasoning input item.
  - The item has `encrypted_content`, or the builder does not have `store(false)`.
  - The next entry in the layout that is not reasoning is in the request. So a reasoning item is
    left out if nothing follows it, or if an `other` entry or a left-out entry follows it.

The translator converts each group to the typed input items before it uses it. If this fails, or if
`data` has an unknown `v` or a wrong shape, that group goes out as today, and the translator writes
one DEBUG line with a fixed text. A layout never makes a
request fail (F11). If a request
has `previous_response_id`, the translator ignores all layouts, because the vendor has the items.
With more than one layout part in a message, the first one counts.

The Chat backend and the other providers ignore the part, as the core contract says.

A user of the crate who does not set `store` also gets the replay. This is the purpose of SMA-980.

### 5.3 The in-band error frame of the gateway

After a transport fault in the stream, the gateway sends this on `/v1/responses`:
`{"type":"error","code":"upstream-error","message":"upstream stream error","param":null}`. The typed
event needs a `sequence_number`, and this frame has none. So the parse fails, Helikon gives `Other`,
and the agent host makes that a transient fault. On Chat Completions the same fault gives
`Unavailable`, which is a host fault.

The release reads an `error` event from the raw JSON before the typed parse, as the Chat backend
does. It then maps the in-band code `upstream-error` to `Unavailable`. HTTP answers do not change.

### 5.4 A refused reasoning item

The Responses backend sends the request one more time with no reasoning items in these two cases:

- The HTTP answer is 400 with the code `invalid_encrypted_content`, and the request had reasoning
  items.
- The HTTP answer is 400, 404 or 422 with any code, and the request had a reasoning item without
  `encrypted_content`. A server that is not OpenAI can return reasoning without encrypted content
  and refuse it in the next request. Inside a tool loop, the user cannot remove the item. A 404 is
  also the expected answer after OpenAI deletes the stored response. A deletion was not tested. An
  answer with these statuses for another reason also gives one more request.

It logs one
WARN line with no vendor text. If the second request also fails, that error counts. The vendor text
of the first answer is in no error, because it can quote the encrypted content.

### 5.5 Removed reasoning items

The terminal event can have `input_transformations`. The translator counts the entries and logs one
line at info level with the count and the model name. Without it, an operator cannot see that the
vendor removes the reasoning.

### 5.6 Docs in Helikon

The crate README, the book pages that say that OpenAI stores the conversations, and the rustdoc
get the new option and the replay rule.

## 6. Agent host

### 6.1 The model (`gateway_model.rs`)

- An OpenAI-family model with `api_support` `Responses` uses `OpenAiModel::responses(name)` with
  `store(false)`. All other values use `OpenAiModel::chat(name)`, as today.
- Base URL, key, empty organization and project, HTTP client, provider name, retry policy and the
  two wrappers are the same as for Chat. `chat_base_url` gets the name `openai_base_url`, because
  the provider now adds one of two paths.
- The capabilities are those of Chat, plus `reasoning`. `server_managed_state` stays off.
- `CanonicalRequest` can sort the keys inside the layout. This does no harm, because the
  `arguments` and the encrypted content are strings.
- The probe text for a 404 also names `/v1/responses`.

### 6.2 Catalog and agent writes

- `model_catalog.rs` serves each model of the list. The filter on `allows_chat_completions`, the
  `ApiUnsupported` verdict, its log line and its mappings in the application, HTTP and gRPC layers
  go away (D8). A value that this host does not know is still not listed (`decode_api_support`).
- When `api_support` changes, the next catalog refresh (30 s) changes the route, for current threads
  too. In this time the gateway can answer 400 `model-api-unsupported`, and the run fails as
  deterministic. The runbook says this today, and the text stays.

### 6.3 Behaviour that does not need code

- **Route off.** The gateway answers 404 with an empty body. Helikon gives `Rejected { status: 404 }`,
  which is a host fault with the model key. Only the runs of that model pause.
- **Model change in a thread.** To Chat or Anthropic: the layout is ignored. To another Responses
  model: the reasoning items stay out (D5).
- **Same name, other vendor model.** `origin` does not change. OpenAI removes items that do not fit
  (F3), and section 5.4 handles the known refusal. A vendor that refuses them with another 400 stops
  that thread until its TTL ends. The
  runbook says to use a new model name when the vendor behind a name changes. The IAM list does not
  give the vendor model to the agent host, so the host cannot see this change.
- **Size.** The layout counts in full in the compaction estimate (characters / 4). So a compaction
  can keep fewer runs than before, or none. The trigger of a compaction uses the token count of the
  provider, which is exact. The size limit of the gateway route is 16 MiB.
- **Compatible vendors.** `RESPONSES` on an `openai_compatible` model uses the same path. A vendor
  that refuses `store` or `include` cannot serve agents on this route. The runbook says to set
  `CHAT_COMPLETIONS` or `BOTH` for it. No setting changes the two fields.
- **In-band request errors.** A `response.failed` event with a request error (for example
  `invalid_prompt`) gives `Other`, which is transient. This is an accepted exception to G5. The Chat
  route also makes an in-band 400 transient.
- **Summary and flush calls** use the same model object. So they also have `store: false`.
- **Rollback.** The old agent host reads rows with a layout, because its core knows
  `ProviderData`. It does not serve `RESPONSES` models, so the events of those agents wait.

## 7. Consoles and docs

- Gateway console `copy.ts`: remove "Agents cannot use a model that supports only Responses." Add
  that agents on such a model need the Responses route of the gateway.
- Agents console: change the text for `model-api-unsupported`, and update its README. The case stays,
  because an agent host before this release still sends the code.
- `RUNBOOK-agent-host.md`, `RUNBOOK-model-credentials.md` and the agent host README:
  - Before an admin sets `RESPONSES` for a model that agents use, the operator sets
    `[responses] enabled = true` in the gateway.
  - `RESPONSES` no longer stops the agents on a model. This replaces SMA-996 D14. To stop them,
    disable the model or move the agents.
  - `RESPONSES` applies to all callers. API clients of this model on `/v1/chat/completions` then get
    400 `model-api-unsupported`. If a model has such clients, the admin adds a second model name with
    the same vendor model, sets `RESPONSES` on it, and uses it for the agents.
  - The steps for a GPT-6 model: turn on the route, set `RESPONSES` (or add the second name), make
    the agent.
  - The table for `strict` tool schemas also applies to the Responses route.
  - The limit of F10, and the log line of section 5.5.
  - The rule for a changed vendor behind a name (section 6.3).
- Comments in the `.proto` files that say that agents cannot use `RESPONSES`, with new generated code.

## 8. Rollout

1. Helikon PR, then the Helikon release PR. Sven merges both.
2. The agent host PR takes the new Helikon versions.
3. Deploy the gateway with `[responses] enabled = true`, then the agent host, then the consoles.

**Upgrade note.** Agents whose model is `RESPONSES` wait today. After the upgrade they run. If an
admin used `RESPONSES` to stop agents, the admin must first use another way.

An old gateway works with the new agent host. The route exists since SMA-769.

## 9. Tests (what must be proven)

Helikon, wire tests on the request body and fixture streams:

- `store` not set, `false` and `true`, on both backends.
- The spike of section 5.0, with its results in this spec.
- A two-turn tool run: the second body has the reasoning item directly before its call.
- Order: `reasoning, call_b, reasoning, call_a` goes back in this order, although core sorts the calls.
- Two messages with different `phase` values go back as two messages.
- Each fallback: other text length, missing call, unlisted call, changed arguments, unknown `v`,
  wrong shape, trailing reasoning, other origin, no encrypted content with `store(false)`,
  `previous_response_id`.
- After a JSON round trip with sorted keys, the body has the exact `arguments` string.
- An unknown `phase`, an `other` entry, two entries with one `call_id`, and `chars: 0`.
- A stream with one malformed and one good reasoning item completes, and the part has the good one.
- A response with no reasoning and no `phase` gives no part. The same fixture with a reasoning item
  gives one.
- The exact bytes of the gateway frame give `Unavailable`. The test has no `sequence_number`.
- `invalid_encrypted_content`: the second body has no reasoning item. There are at most two requests.
  The error and the logs do not have the vendor text.
- A run that captures and replays a known marker string shows the marker in the request body, and in
  no log line at any level.
- Live (`--ignored`, needs a key): a tool run with at least two tool turns, `store(false)`, on a
  GPT-6 model. The test checks that the raw response shows no removed item in
  `input_transformations`. This answers F5 for the tested model. If a GPT-6.2 or later model is
  available, the test runs on it too.

Agent host, with a `/v1/responses` route in the fake gateway. The fake refuses a request with a duplicate call, an output with no call, or a reasoning item
with nothing after it, so that a wrong replay fails.

- The real binary runs an agent on a `RESPONSES` model with at least two tool turns. Each request
  has `store: false`. Requests two and three have the earlier reasoning items, in order.
- A second run on the same thread, with rows read back from Postgres, sends the same bytes for the
  shared history. With memory text, the test asserts that only the memory part is different (F10).
- `BOTH` and no stored value still call `/v1/chat/completions`.
- `CreateAgent` and `UpdateAgent` accept a `RESPONSES` model.
- The error classes of the Chat tests, on the new route. This includes a 404 with an empty body
  (model scope) and the mid-stream frame (host scope).
- A thread moves from Responses to Chat, to Anthropic and back. The test asserts each body: no layout
  data on Chat and Anthropic, and the reasoning items again after the return.
- An approval: the call is deferred, and the resumed run sends the reasoning item with the call.
  One case has memory text.
- The summary request has `store: false`.

After the release, Sven or the homelab session runs the case of the issue: an agent on `gpt-6-luna`
with the tool `memory`.

## 10. Delivery

- Helikon: one PR for SMA-983 and SMA-980. The two change the same request code, and `store(false)`
  is not useful for tools without the replay.
- paigasus-core: one PR for SMA-1033 (agent host, consoles, docs).

## 11. Left to the builder

- The names of the internal types, and how the crate divides the capture and the replay into modules.
- The exact text of the runbook and the console help, in Simplified Technical English.
