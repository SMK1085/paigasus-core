# paigasus-gateway-core

The gateway's tool-call interception core (SMA-749, ADR-0027). It is a synchronous state
machine with no I/O: it reads model response bytes, finds every tool call, holds it until it
is complete, asks a decider, and rewrites blocked calls into a notice.

`paigasus-gateway` drives it. Design: `docs/superpowers/specs/2026-11-09-sma-749-tool-call-assembler-design.md`.

The module `agui` is separate from the interceptor. It holds the rules of an AG-UI run that need no
I/O: the run input, the bound thread id and the events of the answer (SMA-1040). Rules and field
table: `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 8.3 and 8.4.

Not published.
