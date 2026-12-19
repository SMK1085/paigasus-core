# Agents console, PR 1: the zone and the agent pages — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A third console zone at `/agents` that lists the agents of an organization and shows one agent with its inboxes.

**Architecture:** `ts/apps/agents-console` copies the structure of `ts/apps/gateway-console`. It calls the existing gRPC `AgentService` of the agent host on the server, with the bearer of the session. The zone needs a service slug, so the agent host gets its first capability, `agents.registry`. The chart zone ships disabled.

**Tech Stack:** Next.js 16, React 19, Connect-ES, vitest, Playwright, Rust (axum, tonic), buf, Helm, Moon.

**Spec:** `docs/superpowers/specs/2026-12-18-sma-799-agents-console-design.md`. This plan covers PR 1 of §4: §5.6 (the key `agents.registry` only), §6 (agent pages only) and §7. PR 2 (events, replay, runs, approvals) and PR 3 (memory) get their own plans after PR 1 merges.

## Global Constraints

- Names: app `ts/apps/agents-console`, package `@paigasus/agents-console`, Moon id `agents-console-ts`, zone id and slug `agents`, base path `/agents`, release key `agents-console`, images `ghcr.io/smk1085/paigasus-agents-console` and `docker.io/smaschek/paigasus-agents-console`.
- First version of the app: `0.4.0`. It must equal the chart `appVersion`. Do not change `appVersion`. Do not bump iam-console or gateway-console; a release PR does that.
- Every source file opens with `SPDX-License-Identifier: Apache-2.0`.
- Relative TypeScript imports have no extension. `proxy.ts` imports only `@paigasus/auth/middleware`.
- Text in pages, comments, docs and commits uses Simplified Technical English.
- The browser never gets a token or the address of the agent host. Agent text (`name`, `instructions`, `tools`) renders as plain text only.
- No log line holds agent text. Agent host calls log through `callAgents`, with no path.
- Additive proto changes only. Regenerate with `moon run contracts:generate`, and commit the Rust, Python and TypeScript output.
- Commits: conventional, with scope, and the trailer `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Never `--no-verify`. Never `git commit --amend` or `git reset`.
- Shell: `export PROTO_REPORTER=text PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. Install nothing on the host.
- Gates and bash: `repo:affected-smoke` needs `/bin/bash` 3.2. `repo:next-public-free` and `repo:ruff-ci` need `/opt/homebrew/bin/bash`.

## Review Focus

1. A signed-in user with no `ReadAgents` (an inbox owner) opens the organization page: expect the 403 page with the shell, not an error page. Test in Task 5.
2. An agent PRN of another organization is put under this organization's URL: expect not-found for a caller who can read both organizations, with no text of that agent. The real host answers `PermissionDenied` for a caller without rights in the other organization, so that user sees the 403 page. Test in Task 6.
3. An older agent host reports no `agents.registry`, or is down: expect "Agents are not available", and no `ListAgents` call for the first case. Test in Task 5.
4. A stale or edited `pageToken` in the URL: expect an error state with a link to the first page. Test in Task 5.
5. Instructions with HTML, very long lines or many lines: expect literal text that wraps, with line breaks kept. Test in Task 6.

---

### Task 1: The capability `agents.registry` in the contract

**Files:**
- Modify: `contracts/proto/paigasus/common/v1/service_info.proto` (enum `Capability`)
- Modify: `rs/crates/libs/paigasus-proto/src/capability.rs` (`ALL`, the literals test, the unknown-value test)
- Modify: `ts/packages/paigasus-proto/src/capability.test.ts`, `ts/packages/paigasus-discovery/src/types.ts` (`CapabilityKey`), `ts/packages/paigasus-discovery/tests/vocabulary.test.ts`
- Modify: `charts/paigasus/templates/_helpers.tpl` (`paigasus.serviceSlugs` becomes `iam gateway agents`)
- Regenerate: the generated Rust, Python and TypeScript files

**Interfaces:**
- Produces: `Capability::AgentsRegistry = 9` with wire key `agents.registry`; `'agents.registry'` in `CapabilityKey`; `agents` in `SERVICE_SLUGS`.

- [ ] **Step 1: Change the tests first.** In `capability.rs`: `ALL` has 9 entries with `AgentsRegistry`, the literals test has `(Capability::AgentsRegistry, "agents.registry")`, and the unknown value is 10. In `capability.test.ts`: assert `capabilityWireKey(Capability.AGENTS_REGISTRY) === 'agents.registry'` and length 10. In `vocabulary.test.ts`: slugs are `['agents', 'gateway', 'iam']`, and the declared keys include `'agents.registry'`.
- [ ] **Step 2: Run them.** `moon run paigasus-proto-ts:test paigasus-discovery-ts:test` and `(cd rs && cargo nextest run --locked -p paigasus-proto)`. Expected: FAIL, the variant does not exist.
- [ ] **Step 3: Add the enum value.**

```proto
  // "agents.registry" — the agent host serves AgentService over gRPC: agent definitions and their
  // inboxes can be read and changed. Absent when the host has no gRPC listener.
  CAPABILITY_AGENTS_REGISTRY = 9;
```

Then run `buf format -w` in `contracts/`, `moon run contracts:generate`, and edit `CapabilityKey` and `paigasus.serviceSlugs`.
- [ ] **Step 4: Run the tests of Step 2 again**, and `moon run contracts:fmt contracts:lint :breaking`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(contracts): add the agents.registry capability`.

### Task 2: The agent host reports the capability

**Files:**
- Modify: `rs/crates/services/paigasus-agent-host/src/adapters/http/{service_info.rs,mod.rs}`, `src/main.rs`, `README.md` (service-info section)
- Test: `rs/crates/services/paigasus-agent-host/tests/ingress_http.rs`, and unit tests in `service_info.rs`

**Interfaces:**
- Consumes: `Capability::AgentsRegistry`.
- Produces: `pub fn enabled(grpc_listener: bool) -> Vec<Capability>` in `service_info.rs`; a field `pub capabilities: Vec<Capability>` on `Ingress`; `service_info` reads it from `State<Arc<Ingress>>`.

- [ ] **Step 1: Write the failing tests.**

```rust
#[test]
fn a_host_with_a_grpc_listener_reports_the_registry() {
    assert_eq!(enabled(true), vec![Capability::AgentsRegistry]);
}
#[test]
fn a_host_with_no_grpc_listener_reports_nothing() {
    assert!(enabled(false).is_empty());
}
```

In `ingress_http.rs`, extend the service-info test: with `capabilities: enabled(true)` the body has `"capabilities":["agents.registry"]`, and with `enabled(false)` it has `"capabilities":[]`.
- [ ] **Step 2: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host service_info)`. Expected: FAIL to compile, `enabled` is not defined.
- [ ] **Step 3: Implement.** `main.rs` passes `enabled(config.grpc_addr.is_some())`. `Ingress` exists only with `[iam]`, so no second condition is needed. Update every `Ingress { .. }` literal in the tests.
- [ ] **Step 4: Run** `(cd rs && cargo nextest run --locked -p paigasus-agent-host --test ingress_http)` and `(cd rs && cargo clippy --locked -p paigasus-agent-host --all-targets -- -D warnings)`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(rs): report agents.registry from the agent host`.

### Task 3: The SDK client and the fake

**Files:**
- Modify: `ts/packages/paigasus-sdk/src/agents.ts`
- Modify: `ts/packages/paigasus-console-core/testing/{fake-agents.ts,index.ts}`
- Test: `ts/packages/paigasus-sdk/tests/agents.test.ts`, `ts/packages/paigasus-console-core/tests/integration/fake-agents.test.ts`

**Interfaces:**
- Produces, in `@paigasus/sdk/agents`:
  - `type AgentServiceClient = Client<typeof AgentService>`
  - `createAgentServiceClient(options: TransportOptions, auth: Auth): AgentServiceClient`
  - Re-exports: types `Agent`, `Inbox`, `ContextPolicy`; enums `PromptCache`, `Compaction`.
  - `createAgentsClient` does not change.
- Produces, in `/testing`: `FakeAgentsHandlers` also takes `listAgents?`, `getAgent?` and `listInboxes?`, each `(req) => MessageInitShape<typeof XResponseSchema>`. `FakeAgents` also has `registryCalls: { method: 'ListAgents' | 'GetAgent' | 'ListInboxes'; authorization: string | null; request: unknown }[]`. `calls` keeps its type, so the approval tests do not change.

- [ ] **Step 1: Write the failing tests.** SDK: `createAgentServiceClient({ baseUrl }, { bearer: 't1' }).listAgents({ orgPrn, pageSize: 50 })` sends `authorization: Bearer t1` and returns the agents. Fake: each new handler answers and records one `registryCalls` entry with the bearer. A missing handler gives `agentsError(Code.PermissionDenied, 'forbidden')`: the real host answers an unknown id that way (`deny_unknown` in `application/auth.rs`). An unhandled write RPC gives `Code.Unimplemented`.
- [ ] **Step 2: Run** `moon run paigasus-sdk-ts:test paigasus-console-core-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement both.** Use the pattern of `createAgentsClient` (`bindAuth(createClient(...), auth)`).
- [ ] **Step 4: Run Step 2 again**, then the `:typecheck` target of both packages. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): add the AgentService client and its fake`.

### Task 4: The app skeleton and its gates

The deliverable is an app that builds, signs a user in, shows an overview, and passes every per-app gate.

**Files:**
- Create in `ts/apps/agents-console/`, copied from gateway-console with names changed only: `.prettierignore`, `next-env.d.ts`, `postcss.config.mjs`, `tsconfig.json`, `vitest.config.ts`, `playwright.config.ts`, `tests/tsconfig.json`, `tests/support/*`, `app/{favicon.ico,globals.css,providers.tsx,error.tsx,global-error.tsx}`, `app/{healthz,readyz}/route.ts`, `app/auth/[...auth]/route.ts`, `app/(console)/{error.tsx,forbidden.tsx}`, `app/_components/{error-copy.ts,error-reference.tsx,error-tail.tsx,page-error.tsx,section-error.tsx,use-hydrated.ts,org-switcher.tsx}`, `lib/{auth.ts,console.ts}`, and the unit tests of these files
- Create, adapted: `package.json` (version `0.4.0`, `private: true`), `moon.yml`, `next.config.ts`, `proxy.ts`, `.env.local.example`, `README.md`, `CHANGELOG.md`, `lib/{config.ts,nav.ts,agents.ts}`, `app/layout.tsx`, `app/(public)/{layout,page}.tsx`, `app/(console)/layout.tsx`, `app/(console)/overview/page.tsx`, `app/_components/your-organizations.tsx`, `tests/standalone-{runtime,staging}.test.ts`
- Do not copy: approvals, playground, chat, decision trace, service accounts, people model access, projects
- Modify: `moon.yml` (`repo:next-env-drift` deps: `agents-console-ts:build`), `ci/affected-graph/ci_targets.py` (`TAILWIND_GUARD_INVOCATIONS`, and the next-public floor pin), `ci/affected-graph/cargo_moon_parity.py` (the A13 vitest-config table), `ci/affected-graph/run.sh` (expected sets), `ci/next-public/run.sh` (`APP_CONFIG_FLOOR=3`, the fixture gets `probe3`, the stale comments), `ci/next-public/README.md` (it still says the floor is 1), `ts/pnpm-lock.yaml`

**Interfaces:**
- Consumes: `createAgentServiceClient`, `AgentServiceClient` (Task 3).
- Produces:
  - `lib/nav.ts`: `AGENTS_BASE_PATH = '/agents'`; `buildNavEntries(input: { agents: ServiceState }): NavEntry[]` with one entry, `/agents/overview`, label `Overview`; `buildConsoleEntries(input: { iam: ServiceState; gateway: ServiceState; agents: ServiceState; zones: ZoneMap }): NavEntry[]`.
  - `lib/config.ts`: `PAIGASUS_SERVICES` requires `iam` and `agents`. `PAIGASUS_AGENTS_GRPC_URL` is required.
  - `lib/agents.ts`: `type AgentsMethod = 'ListAgents' | 'GetAgent' | 'ListInboxes'`; `agentClient(): Promise<AgentServiceClient>` (bearer of `currentSession()`); `callAgents<T>(method: AgentsMethod, fn: () => Promise<T>): Promise<AgentsResult<T>>`, with the body and log fields of gateway-console.

- [ ] **Step 1: Write the failing unit tests** `tests/unit/{config,nav,agents}.test.ts`:
  - A config with no `agents` service, or with no `PAIGASUS_AGENTS_GRPC_URL`, throws and names the key.
  - `buildConsoleEntries` gives IAM, AI Gateway, Agents in that order when all three zones are in the map. With only `agents` in the map, it gives one entry.
  - `callAgents` turns a `ConnectError` into `{ ok: false }` with one log line that holds no request text, and throws any other error again.
- [ ] **Step 2: Create the app and run** `pnpm -C ts install`, then `moon run agents-console-ts:test`. Work until it passes. `moon.yml` keeps every input, `deps: ['contracts:generate']`, the wasm and staging checks, and the three `ci/tailwind-source/run.mjs` lines with `--app ts/apps/agents-console`.
- [ ] **Step 3: The pages.** The landing page has the title "Agents" and a sign-in link to `/agents/overview`. The layout reads `iam`, `gateway`, `agents` states and `myScopes()`, with the brand "Agents". The overview shows the discovery state of `agents`, and a link to `/agents/orgs/<orgId>` for each `switcherOrgs(scopes)` row. With no row, it shows "You are not a member of an organization." When `myScopes()` fails, it shows `SectionError`.
- [ ] **Step 4: Register the gates.** Add the rows above. For `ci/affected-graph/run.sh`, run each changed case and compare with `moon query tasks --affected`. Add `agents-console-ts` where the new inputs select it. Do not copy the gateway-only Rust rows: this app starts no Rust binary.
- [ ] **Step 5: Run the gates:**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
moon run agents-console-ts:build agents-console-ts:test agents-console-ts:typecheck ts:lint ts:fmt repo:next-env-drift
/opt/homebrew/bin/bash ci/next-public/run.sh
/bin/bash ci/affected-graph/run.sh
```

Expected: each exits 0.
- [ ] **Step 6: Commit** `feat(ts): add the agents console zone with sign-in and an overview`.

### Task 5: The agent list of an organization

**Files:**
- Create: `ts/apps/agents-console/app/(console)/orgs/[org]/{page.tsx,load.ts}`, `app/_components/agent-table.tsx`, `lib/page-token.ts`
- Test: `tests/unit/page-token.test.ts`, `tests/integration/{support.ts,agent-list-page.test.ts}`

**Interfaces:**
- Consumes: `agentClient`, `callAgents`, `discovery`, `myScopes`; `isUuid`, `organizationPrn`, `switcherOrgs` from `@paigasus/console-core`; `PageError`.
- Produces:
  - `lib/page-token.ts`: `PAGE_SIZE = 50`; `parsePageToken(raw: string | readonly string[] | undefined): string` (the first value, `''` when absent or longer than 512 characters); `nextHref(path: string, token: string, keep?: Record<string, string>): string | null` (null for an empty token).
  - `load.ts`: `type AgentList = { kind: 'ok'; agents: Agent[]; nextPageToken: string } | { kind: 'unavailable' } | { kind: 'bad-token' } | { kind: 'error'; error: PaigasusError }`; `loadAgents(input: { orgId: string; includeArchived: boolean; pageToken: string }): Promise<AgentList>`.

The organization name comes from `myScopes()`, and the UUID is the fallback. Do not call `getOrganization`: the role `agent_admin` may not have that permission.

- [ ] **Step 1: Write the failing tests.** The integration tests use `startFakeAgents`, `startFakeIam` and the page function:
  - Two agents, one archived: the rows show name, model, version and updated time. The archived row shows the badge "Archived". Each name links to `/agents/orgs/<org>/agents/<agent uuid>`.
  - `?archived=1` sends `includeArchived: true`. Without it, the call sends `false`. The Next link keeps `archived`.
  - `nextPageToken: 'abc'` gives a Next link with `pageToken=abc`. With a token in the URL, a "First page" link is present.
  - No agents: the text is "This organization has no agents."
  - `PermissionDenied` calls `forbidden()` (Review Focus 1).
  - The service state has no `agents.registry`: the text is "Agents are not available", and `registryCalls` is empty. `Code.Unavailable` gives the `ErrorState` of `PageError` (Review Focus 3).
  - The reason `invalid-cursor` gives `bad-token`: the text is "This page link is not valid any more." with a link to the first page. Another `InvalidArgument` reason gives `error` (Review Focus 4).
  - A path segment that is not a UUID calls `notFound()`, with no call.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement.** `loadAgents` checks the capability first and returns `unavailable`.
- [ ] **Step 4: Run** `moon run agents-console-ts:test ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): list the agents of an organization in the agents console`.

### Task 6: The agent detail with its inboxes

**Files:**
- Create: `ts/apps/agents-console/app/(console)/orgs/[org]/agents/[agent]/{page.tsx,load.ts}`, `app/_components/{agent-definition.tsx,inbox-table.tsx}`, `lib/agent-prn.ts`
- Test: `tests/unit/{agent-prn,agent-definition}.test.ts(x)`, `tests/integration/agent-detail-page.test.ts`

**Interfaces:**
- Consumes: Task 5 names.
- Produces:
  - `lib/agent-prn.ts` (created in Task 5, because its table needs it): `agentPrn(orgId: string, agentId: string): string`, the canonical form of `AgentId` in `rs/crates/libs/paigasus-agent-host-core/src/ids.rs`, `prn:pgs:agents::<org uuid>:agent/<agent uuid>` (test at line 221 there); `uuidOfPrn(prn: string): string | null`, which Task 5's table also uses for its links.
  - `loadAgent(input: { orgId: string; agentId: string; pageToken: string }): Promise<{ kind: 'ok'; agent: Agent; inboxes: AgentsResult<{ inboxes: Inbox[]; nextPageToken: string }> } | { kind: 'not-found' } | { kind: 'unavailable' } | { kind: 'error'; error: PaigasusError }>`

- [ ] **Step 1: Write the failing tests:**
  - The page shows name, model, version, tools, egress domains, created and updated time, and each field of `ContextPolicy`. An absent `compact_at_tokens` shows "Default". Empty tools show "No tools". Empty egress domains show "No domains".
  - The inbox table shows the principal PRN and the created time. No inbox: "This agent has no inboxes."
  - `ListInboxes` fails: the definition still shows, and the inbox section shows `SectionError`.
  - `agent.orgPrn` is not the organization in the URL: `notFound()`, and the rendered output holds no text of the agent (Review Focus 2). An unknown agent id gets `PermissionDenied` from the host, so that page calls `forbidden()`.
  - Instructions `<img src=x onerror=alert(1)>\nline 2` render as literal text, in an element with the classes `whitespace-pre-wrap` and `break-words` (Review Focus 5).
  - An archived agent shows the badge and the archive time.
- [ ] **Step 2: Run** `moon run agents-console-ts:test`. Expected: the new tests FAIL.
- [ ] **Step 3: Implement.** Call `getAgent` first. Call `listInboxes` only after the organization check. Runs arrive with PR 2, so do not show a placeholder for them.
- [ ] **Step 4: Run** `moon run agents-console-ts:test agents-console-ts:typecheck ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): show an agent and its inboxes in the agents console`.

### Task 7: The switcher in all consoles, and the dev stack

**Files:**
- Modify: `ts/apps/{iam-console,gateway-console}/lib/nav.ts`, their `app/(console)/layout.tsx`, their nav and layout tests, and the `[Unreleased]` part of both `CHANGELOG.md`
- Modify: `ts/packages/paigasus-console-core/testing/{dev-env.ts,dev-world.ts,index.ts}`, `tests/unit/dev-env.test.ts`, `ts/tooling/dev-stack.ts`

**Interfaces:**
- Produces: the signature `buildConsoleEntries({ iam, gateway, agents, zones })` in all three apps, with the same order IAM, AI Gateway, Agents; `DEV_AGENTS_DESCRIPTOR` with `['agents.registry']`; `DevEnvInput.agents: { grpcUrl: string; httpUrl: string }`; `DEV_ZONES` with `agents: '/agents'`.

- [ ] **Step 1: Write the failing tests.** In both existing apps: with the zone `agents` in the map, the entry links to `/agents/overview` with the label `Agents`. With no such zone, the entries equal the entries of today. In `dev-env.test.ts`: the new zone map, service map and `PAIGASUS_AGENTS_GRPC_URL`.
- [ ] **Step 2: Run** `moon run iam-console-ts:test gateway-console-ts:test paigasus-console-core-ts:test`. Expected: FAIL.
- [ ] **Step 3: Implement.** An unconfigured service gives the state `absent`, so a deployment with no agents zone does not change. In `dev-stack.ts`, add the zone on port 3002, the fake agent host with three sample agents, the terminator route and the preflight port. The fake gateway zone maps in the two-zone e2e harness stay two-zone.
- [ ] **Step 4: Run Step 2 again**, then `pnpm --dir ts exec tsc -p tooling/tsconfig.json --noEmit`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ts): show the agents console in the console switcher`.

### Task 8: End-to-end tests

**Files:**
- Create: `ts/apps/agents-console/tests/e2e/{global-setup.ts,login.spec.ts,public.spec.ts,agents.spec.ts,forbidden.spec.ts}`, `tests/e2e/support/{harness,world,paths,login,hydration,correlation,response-scan,staged-build}.ts`, `tests/unit/e2e-read-only.test.ts`
- Modify: `.github/workflows/ci.yml` (the Playwright install loop near line 281, and the step name)

**Interfaces:**
- Consumes: the standalone build (Task 4), `startFakeAgents` (Task 3).

- [ ] **Step 1: Write the specs:**
  - Login: an anonymous visit to an organization page goes to the IdP and returns to the same page.
  - Agents: sign in, open the overview, open an organization, go to the second page, open an agent, and see its inbox principal.
  - Forbidden: `PermissionDenied` gives HTTP status 403 and keeps the shell.
  - The response scan finds no bearer and no agent host address in any response of these flows.
- [ ] **Step 2: Keep the three parts that no gate requires** (`ts/CLAUDE.md`, "Residual"): the bounded hydration wait, the read-only e2e scan and the staged-build test.
- [ ] **Step 3: Run** `moon run agents-console-ts:test-e2e`. Expected: PASS. To prove the 403 spec, replace `forbidden()` in `page-error.tsx` with an `ErrorState`, see the spec fail, and restore the line.
- [ ] **Step 4: Commit** `test(ts): cover the agents console end to end`.

### Task 9: The chart zone

**Files:**
- Modify: `charts/paigasus/values.yaml`, `templates/_helpers.tpl` (`paigasus.validate`, `serviceMapJson`), `templates/console-env-configmap.yaml` (comment only), `README.md`, `tests/{refusals.sh,maps.sh,ingress.sh,render.sh}`
- Create: `charts/paigasus/tests/golden/all-zones.yaml`

**Interfaces:**
- Consumes: `paigasus.agentHostEnabled`, `paigasus.agentHostGrpcPort`, `paigasus.agentHostName`.
- Produces:

```yaml
  agents:
    enabled: false
    basePath: /agents
    console:
      image:
        repository: ghcr.io/smk1085/paigasus-agents-console
        tag: "0.4.0"
      replicas: 2
    backend:
      deploy: false
```

- [ ] **Step 1: Write the failing chart tests.**
  - `refusals.sh`: the agents zone is refused without the iam zone, without `agentHost.enabled`, and without `agentHost.grpcPort`. Each message names the missing value.
  - `maps.sh`: with the zone on, `PAIGASUS_SERVICES.agents` is `http://<release>-paigasus-agent-host:8086`, `PAIGASUS_ZONES.agents` is `/agents`, and `PAIGASUS_AGENTS_GRPC_URL` is set.
  - `ingress.sh`: a rule for `/agents` goes to the agents console Service.
  - `render.sh`: the golden `all-zones.yaml`.
- [ ] **Step 2: Run** `moon run repo:helm-render --force`. Expected: FAIL on the new rows.
- [ ] **Step 3: Implement.** `serviceMapJson` uses the agent-host Service for the id `agents`, and the "backend.url is required" rule does not apply to it. Read the zone with `dig`, because `--reuse-values` from an older release has no `zones.agents`.
- [ ] **Step 4: Run the gate again.** The goldens with the zone off must have no diff. Row 8a fails until Task 10 adds the chain. Every other row passes.
- [ ] **Step 5: README.** State that the zone must stay off until the pinned iam-console and gateway-console images know the slug `agents`, because an older console fails at its first request. State the three required values, and the redirect URI `https://<host>/agents/auth/callback` with the logout URI `https://<host>/agents/*`.
- [ ] **Step 6: Commit** `feat(repo): add the agents zone to the chart, off by default`.

### Task 10: The image and the release chain

**Files:**
- Modify: `ci/images/chains.toml` (`[chain.agents-console]`: `kind = "npm"`, `version_file`, `changelog`, `ghcr`, `hub`)
- Modify: `ci/images/run.sh` (`kind_for_key`, `zone_for_key`, `app_for`, `base_path_for`, `console_probe_path_for` = `/agents/overview`, `CONSOLE_SMOKE_ENV`, `zones_json`, the "other zone" check, `console_services`, usage text), `ci/images/console-selftest.sh`
- Modify: `ci/release-plan/run.sh` and its count pin in `ci/affected-graph/ci_targets.py`; `ci/actionlint/release_guard.py` (`CHAIN_APPROVALS`, `_OK_CONSOLE_MAIN`)
- Modify: `ci/helm-render/helm_render.py` (`UNRELEASED_CHAINS`, the self-test assertion), root `moon.yml` and `SELF_TASK_EXPECTED_GLOBS["helm-render"]` (the app's `package.json`)
- Modify: `.github/workflows/{release.yml,images.yml,chart.yml}`

**Interfaces:**
- Produces: the jobs `images-build-agents-console`, `approve-images-agents-console`, `publish-images-agents-console`, `tag-agents-console`, and the plan outputs `skip_agents-console`, `version_agents-console`. Copy the gateway-console jobs and keep the step aliases.

- [ ] **Step 1: Self-tests first.** Change the expected zone map in `console-selftest.sh`. Add a row that fails when a console answers on the base path of ANY other zone, for all three zones. Add the fixture jobs to `_OK_CONSOLE_MAIN`, and the two keys to the release-plan loops. Run the three self-tests. Expected: FAIL.
- [ ] **Step 2: Implement.** In `run.sh`, replace the binary `other` choice with a loop over every base path of `zones_json` except the own one.
- [ ] **Step 3: The unreleased chain.** Set `UNRELEASED_CHAINS = {"agents-console": "SMA-799 adds the chain; the tag paigasus-agents-console-v0.4.0 comes with its first release. Remove this entry in the PR right after that release."}`. Change the "must ship empty" self-test to the per-entry check of commit `732e6cc2`: the key is in `chains.toml`, and the reason is not empty.
- [ ] **Step 4: Run:**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
/opt/homebrew/bin/bash ci/images/console-selftest.sh
/opt/homebrew/bin/bash ci/release-plan/run.sh --self-test
/opt/homebrew/bin/bash ci/actionlint/run.sh
moon run repo:helm-render --force
/bin/bash ci/affected-graph/run.sh
/opt/homebrew/bin/bash ci/images/run.sh build-console agents
/opt/homebrew/bin/bash ci/images/run.sh smoke agents-console
```

Expected: each exits 0. If `ci/actionlint/run.sh` exits 2 with a "small" pipe message, run it in a Linux container and record that.
- [ ] **Step 5: Commit** `ci(repo): build, smoke and release the agents console image`.

### Task 11: Runbooks and the full graph

**Files:**
- Modify: `docs/ops/RUNBOOK-chart.md` (enable the zone, the IdP step, the version order), `docs/ops/RUNBOOK-containers.md` (the new chain), `docs/ops/RUNBOOK-agent-host.md` (the capability), `.github/CLAUDE.md` (release job list), `ts/CLAUDE.md` (three apps), `charts/CLAUDE.md` (the agents backend)

- [ ] **Step 1: Write the docs.** The order to enable the zone: release the agent host, release iam-console and gateway-console, release agents-console, add the redirect URIs to the identity provider, then set `zones.agents.enabled: true`.
- [ ] **Step 2: Search again.** Run `git grep -n "gateway-console" -- ':!docs' ':!ts/apps/gateway-console' ':!*CHANGELOG*'`. For each hit, the line also covers agents-console, or the PR text gives the reason why not.
- [ ] **Step 3: Run the full command** between the `ci-targets` markers of the root `CLAUDE.md`, with `/bin/bash` 3.2 first on `PATH`. Then run each gate that needs bash 4+ directly. Expected: every target passes under its own bash.
- [ ] **Step 4: Commit** `docs(repo): document how to enable the agents console zone`.

## After the merge (Sven)

1. Before the approval, create the public Docker Hub repository `paigasus-agents-console`.
2. Approve `approve-images-agents-console`. Check that the GHCR package is public.
3. After the tag exists, merge the small PR that empties `UNRELEASED_CHAINS`. Until then, row 8c is red on other chart PRs.
