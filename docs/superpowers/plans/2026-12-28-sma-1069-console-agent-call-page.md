# SMA-1069: the "Call" page for an external agent

**Goal:** A person opens an external agent in `agents-console`, sends a text to it through the gateway,
and reads the answer while it arrives.

**Spec:** `docs/superpowers/specs/2026-12-28-sma-1038-external-agents-design.md`, sections 6.3, 8 and 12.
The gateway route is SMA-1040. It is not in this branch: the tests use a fake gateway with the contract
of section 8.

## Tasks

- [x] An AG-UI reader (`app/_components/agui-stream.ts`) with tests on the recorded streams of SMA-1065.
- [x] The conversation as a pure model (`agent-call-model.ts`): the state of a run, and the history of
      the next request.
- [x] The server route `POST /agents/api/agent-run` as a factory, and its client for the gateway.
- [x] The page `/agents/orgs/<org>/agents/external/<agent>/call`, and the link on the agent page.
- [x] Tests: unit, integration and end to end, and the walks of token leak, no-store and layout.
- [x] The chart: a route timeout for the agents zone, because the answer is a stream.
- [x] README and runbook text.

## Rules that the code must keep

- The access token stays on the server. The browser sends an organization, a label, two ids and the
  messages. The server builds the body for the gateway from these fields only.
- The order of the route is: Origin, content type, session, body size, body form, gateway call.
- An error answer holds a code of the console, a presentation and a correlation id. It holds no text
  and no unknown code of the gateway.
- The text of an agent is plain text: no HTML, no Markdown and no link.
- Each tool call in the history has one result after it. A call with no result gets an error text.
- An unknown event type is ignored. An event that the page cannot read ends the run with an error.

## Left out

- An answer to an interrupt, uploads, Markdown and a stored conversation (the issue excludes them).
- The grant of the role `agent_user`. The page names the role only.
- A check before the call that the gateway has its external agents turned on. The contract has no
  capability for it. The page explains the 404 with no code after a call.

## How to drop the base commits

This branch starts at `feature/sma-1041-console-external-agents`. When that branch is on `main`, only the
commits after `9beb586d` belong to this branch:

```bash
git fetch origin
git rebase --onto origin/main 9beb586d feature/sma-1069-console-agent-call-page
git push --force-with-lease
```

Then set the base of the pull request to `main`.
