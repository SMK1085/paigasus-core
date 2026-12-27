<!-- SPDX-License-Identifier: Apache-2.0 -->

# Golden gateway error bodies

These files are the bytes that the gateway renderer makes. Do not edit them by hand.
The test `tests/error_fixtures.rs` keeps each file equal to the renderer.
They let the agent host test against the bodies that the gateway sends.

- `<case>.openai.json`: the body of `GatewayError::into_response()`.
- `<case>.anthropic.json`: `anthropic_error::render(err, None)`.
- `chat_terminal.sse`: `TERMINAL_SSE_ERROR` of the chat completions route.
- `messages_terminal.sse`: `MESSAGES_TERMINAL_SSE_ERROR` of the Messages route.
- `responses_terminal.sse`: `RESPONSES_TERMINAL_SSE_ERROR` of the Responses route.
- `route_off.anthropic.json`: the 404 of `/v1/messages` when `[messages]` is not enabled. It has no
  OpenAI twin, because the chat completions route is always mounted.

The Anthropic files have `"request_id":null`. The live route sends the id of the request.

The files hold only the bodies. The status of each case is in the case table of the test.
The files do not hold response headers, for example `retry-after`.

The `.json` files and the `.sse` files have the exact bytes of the renderer.
Do not add a final newline.

When the renderer changes, run `cargo nextest run -p paigasus-gateway --test error_fixtures`.
The test prints the new bytes of each file that differs.
