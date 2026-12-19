# `@paigasus/agents-console`

The agents zone of the Paigasus console. It is a Next.js 16 app, mounted at `/agents`. It runs as a
standalone server, beside the other zones of a multi-zone deployment. People use it to operate the
always-on agents of their organizations. Design:
`docs/superpowers/specs/2026-12-18-sma-799-agents-console-design.md`.

Today it has the sign-in, the console shell, the overview, the agent list of an organization and the
page of one agent with its inboxes. The overview shows the state of the agent host and a link for each of your organizations.

## Rules that the code depends on

- Every file in `lib/` starts with `import 'server-only'`. A client component that imports one fails the build.
- The browser never gets an access token or the address of the agent host.
- Use `callAgents` (`lib/agents.ts`) for every call to the agent host. It logs the event `agents.call_failed`. The log line holds no path and no text of an agent.
- Show the text of an agent as plain text only.
- `lib/console.ts` holds the only `createConsoleRuntime()` call. It exports only the accessors that the app uses.
- `proxy.ts` imports only `@paigasus/auth/middleware` and `next/server`.
- Relative imports have no file extension (Turbopack, see `ts/CLAUDE.md`).
- No `NEXT_PUBLIC_` variable (`repo:next-public-free`). The server reads every deployment value at request time.
- No `loading.tsx` under `app/(console)`. It makes Next send status 200 before a page can answer 403.

## Environment

The server reads these variables at the first request. If one value is not valid, every request fails.

| Group      | Variables                                                                                                                                                             |
| ---------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Zone       | `PAIGASUS_ZONE=agents`, `PAIGASUS_ZONES` (JSON, the same in every zone)                                                                                               |
| Auth       | The `authEnvShape` keys (`ts/packages/paigasus-auth/README.md`). `PAIGASUS_SESSION_STORE=redis` is mandatory when `PAIGASUS_ZONES` names more than one zone.          |
| Discovery  | `PAIGASUS_SERVICES` (JSON, the HTTP addresses). The entries `iam` and `agents` are required. The entry `gateway` is optional. `PAIGASUS_DISCOVERY_*_MS` are optional. |
| IAM        | `PAIGASUS_IAM_GRPC_URL`: the gRPC address of IAM. It is an absolute `http:` or `https:` URL with no credentials, no query and no fragment.                            |
| Agent host | `PAIGASUS_AGENTS_GRPC_URL`: the gRPC address of the agent host. The same rules apply. It is required.                                                                 |

The app needs a real OIDC provider, an IAM and an agent host. For local work, the dev stack
(`pnpm --dir ts dev:stack`, Docker required) starts fakes of all three and serves this zone at
`https://127.0.0.1:8443/agents`. To turn the zone on in a cluster, read `docs/ops/RUNBOOK-chart.md` § 12.

## Commands

Put the proto shims on `PATH` first:

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
```

| Task                                       | Command                                |
| ------------------------------------------ | -------------------------------------- |
| Build (asserts the standalone `server.js`) | `moon run agents-console-ts:build`     |
| Unit and integration tests, Tailwind guard | `moon run agents-console-ts:test`      |
| Type check                                 | `moon run agents-console-ts:typecheck` |
| End-to-end tests (Playwright)              | `moon run agents-console-ts:test-e2e`  |

No task needs Docker or a live service. `test-e2e` needs the Chromium of Playwright: `pnpm --dir ts/apps/agents-console exec playwright install chromium`.

## Test tiers

- **Unit** (`tests/unit`, vitest).
- **Integration** (`tests/integration`, vitest). The tests use real gRPC to a fake IAM and a fake agent host of `@paigasus/console-core/testing`.
- **Built server** (`tests/standalone-runtime.test.ts`, `tests/standalone-staging.test.ts`, vitest). The tests start the standalone server that the `build` task made.
- **End to end** (`tests/e2e`, Playwright). Chromium opens the standalone server through a TLS terminator. The identity provider, IAM and the agent host are fakes in the test process. No test writes into the build tree.

## Known limits

- An organization link on the overview opens `/agents/orgs/<org>`, the agent list. A row links to `/agents/orgs/<org>/agents/<agent>`.
- The agent list pages with an opaque `pageToken`. It has a Next link and a First page link, and no previous link.
- The organization list comes from `myScopes()`, which reads at most 50 scopes. An archived organization is not in the list.
- `lib/auth.ts`, `lib/console.ts`, `proxy.ts` and the error views are per-app copies. Nothing compares them with the copies of the other zones.
- The state `absent` of the agent host does not occur in a deployment: `lib/config.ts` refuses a service map with no `agents` entry.
