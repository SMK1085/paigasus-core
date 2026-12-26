<!-- SPDX-License-Identifier: Apache-2.0 -->

# OpenAI fixtures

A person wrote these files by hand. No program captured them from a vendor or from the gateway.
The tests of the agent host use them as the answers of the fake gateway.

| File | What it is | Shape that it follows |
|---|---|---|
| `chat_text.sse` | A text answer in two content chunks, a `stop` chunk, a usage chunk and `[DONE]`. | The `chat.completion.chunk` stream with `stream_options.include_usage`. |
| `chat_tool_call.sse` | One `memory` tool call: the id and the name, then the arguments, then `finish_reason: tool_calls`. The arguments have the strict shape: every property of the schema, and `null` for each one that the `create` command does not use. | The same stream, with `delta.tool_calls`. |
| `chat_content_filter.sse` | A cut text that ends with `finish_reason: content_filter`. | The same stream. |
| `chat_no_usage.sse` | A text answer with no usage chunk. | A compatible server that ignores `include_usage`. |
| `context_length_exceeded.body.json` | The body of the 400 for a prompt that is too long. | The OpenAI error object with `code: context_length_exceeded`. |

## Responses API

A person wrote these files by hand, in the event shapes of the recorded streams in
`paigasus-gateway-core/tests/fixtures/responses/recorded/`. The `encrypted_content` of the
`output_item.done` event of a reasoning item (`enc-N`) is not the value of the terminal event
(`enc-N-terminal`), as with the real API.

| File | Output items |
|---|---|
| `responses_tool_call_1.sse` | The reasoning item `rs_1` (`enc-1`), with one `summary_text` entry and its summary events, and the call `fc_1` = `call_01`: `memory` `view` of `/memories`. Every other property of the schema is `null`. The keys are in schema order, with a space after each colon, so that a serialized copy has other bytes. |
| `responses_tool_call_2.sse` | `rs_2` (`enc-2`) and `fc_2` = `call_02`: the same call. |
| `responses_text.sse` | `rs_3` (`enc-3`) and the message `msg_1` with `phase: final_answer` and the text `Hello, nice to meet you!`. |

The bodies of the errors that the gateway makes itself are not here. The tests read them from
`paigasus-gateway/tests/fixtures/errors/`.
