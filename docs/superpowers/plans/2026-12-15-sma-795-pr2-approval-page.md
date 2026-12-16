# SMA-795 PR 2: the approval page and the SDK agents client (implementation plan)

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** An inbox principal opens the link of an approval email, signs in, sees the deferred tool call, and approves or denies it in gateway-console.

**Architecture:** `@paigasus/sdk` gets a gRPC entry `./agents` for `ApprovalService`, built like `./iam`. gateway-console gets a route group `app/(approval)` that needs only a session: a server component calls `GetApproval` with the session token, and a server action calls `DecideApproval`. The chart gets an optional `agentHost.grpcPort` that opens the gRPC port of the agent host and gives the consoles `PAIGASUS_AGENTS_GRPC_URL`.

**Tech Stack:** TypeScript, Next.js 16 App Router (React 19 `useActionState`), Connect-ES 2 (`@connectrpc/connect`, `@connectrpc/connect-node`), protobuf-es 2, zod 4, vitest 5, Helm 3 templates and the chart shell tests.

**Spec:** `docs/superpowers/specs/2026-12-15-sma-795-deferred-approvals-design.md` (revision 3). This plan is PR 2 of spec §10: §6.16, the PR 2 half of §6.18 and the PR 2 paragraph of §11. It reads §6.7 (the protos), §6.9 (the token and the log rule) and §6.10 (the reply endpoint) as PR 1 delivers them.

## Plan decisions and spec deviations

| Id | Spec text | Finding | Decision |
|---|---|---|---|
| D1 | §6.16 "A server action calls `DecideApproval` with the user's token from `requireSession()`" | `requireSession` redirects, and a redirect from a server action carries no basePath, so the browser leaves `/gateway` (`ts/packages/paigasus-auth/src/next/get-session.ts`, doc comment of `requireSession`). `tests/unit/actions-structure.test.ts` bans navigation in an action. | The action reads the session with `optionalSession()` and returns a `relogin` state, as `iamClientsForAction()` does. The page (a server component) uses `requireSession` with `returnTo`, as the spec says. |
| D2 | §6.16 "The `(approval)` layout needs only a session" | A layout that calls `requireSession` with no `returnTo` can redirect first, and the user then returns to `/gateway/` (spec §6.16, "The session"). | The layout reads `optionalSession()` and never redirects. Only the page redirects, with `returnTo`. |
| D3 | §6.16, C50 "The proxy middleware logs no path" | `@paigasus/console-core`'s `callIam` logs `path`, which is the `x-paigasus-request-path` header that `proxy.ts` sets. On this route the path holds the token. | No file under `app/(approval)` uses `callIam` or `requestPath`. A new `callAgents` in `lib/agents.ts` logs the event `agents.call_failed` with no path and no token. A structure test holds it. |
| D4 | §6.16 "closed → the recorded decision" | `DecideApproval` answers `approval-closed` with no body (§6.10). | On `approval-closed`, the action calls `GetApproval` once and shows the stored decision. If that call fails, it shows the plain closed text. |
| D5 | §6.18 "the operator sets the same port in `grpc_addr` of `configToml`" | A different port renders a Service that points at nothing, and nothing refuses it. | The chart refuses the render when `agentHost.grpcPort` is set and `configToml` has no `grpc_addr` with the same port (new rows R9 and R10). |
| D6 | §6.16 "The route sends `Referrer-Policy: no-referrer` and `Cache-Control: no-store`" | Next sets its own `Cache-Control` on a dynamic page. | `proxy.ts` sets both headers for every path under `/approvals/`, the login redirect included. Tests assert `referrer-policy` equals `no-referrer` and `cache-control` contains `no-store`. |
| D7 | §6.16 "one e2e test in the existing kind tier when the agent host is in that tier, otherwise an integration test with a fake service" | `ci/kind/values/*.yaml` does not deploy the agent host. | Integration tests against a fake `ApprovalService` (`startFakeAgents` in `@paigasus/console-core/testing`), plus two cases on the built standalone server. No Playwright row. |
| D8 | §6.7, §6.16: the four reasons | The SDK table `PRESENTATION` (`ts/packages/paigasus-sdk/src/errors/presentation.ts`) is a total `Record` over `ErrorReason`. After PR 1 regenerates the TS bindings, `paigasus-sdk-ts:typecheck` fails without four new rows. | PR 1 must add the rows. The values: `APPROVAL_NOT_FOUND`, `APPROVAL_FORBIDDEN` and `APPROVAL_CLOSED` are `'from-transport'`; `APPROVAL_EXPIRED` is `'conflict'`, because HTTP 410 has no row in the transport table and gRPC `FAILED_PRECONDITION` is `conflict`. Task 1 checks them and adds them if the base lacks them. |

## Global Constraints

- Branch: `feature/sma-795-deferred-tool-calls-pause-run-request`, made from the head of PR 1 (`feature/deferred-approvals-host`). This PR closes SMA-795, so commits name the key.
- Commits: conventional, scope `ts` for `ts/**` and `repo` for `charts/**` and `docs/ops/**` (commitlint `scope-enum` has no `charts` scope; SMA-911 used `repo`). The subject ends with `(SMA-795)`. The message ends with `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. No body line starts with `#NNN`.
- Every new source file opens with the SPDX header: `// SPDX-License-Identifier: Apache-2.0`, or `#` for shell, TOML and YAML.
- Relative value imports in `app/`, `lib/`, `proxy.ts` and `packages/*/src` have no file extension (Turbopack). Test files keep `.js`.
- Every file in `gateway-console/lib/` opens with `import 'server-only'`. A client component never imports a guarded `@paigasus/sdk` entry.
- No `NEXT_PUBLIC_` name (`repo:next-public-free`).
- The approval token, the URL path of the approval route, the display args and the prompt never go into a log line, an error message or a thrown error text (spec C50, §6.15). The only places that hold the token are the request to the agent host, the hidden form field, the page URL and the sign-in `returnTo`.
- The page and the action show fixed copy (below). They never show a message from the agent host.
- The proto names come from PR 1 exactly: `ApprovalService` (`GetApproval`, `DecideApproval`), `Approval`, `ApprovalState` (`UNSPECIFIED`, `OPEN`, `DECIDED`, `EXPIRED`, `SUPERSEDED`, `EXECUTING`, `RESOLVED`), `ApprovalDecisionKind` (`UNSPECIFIED`, `APPROVE`, `DENY`), `GetApprovalRequest { token }`, `DecideApprovalRequest { token, decision }`, and the reasons `approval-not-found`, `approval-forbidden`, `approval-expired`, `approval-closed` in the domain `agents.paigasus.io`.
- The token shape is `v1.<43 base64url chars>.<43 base64url chars>` with no padding (§6.9: 32 bytes of id and nonce, a 32-byte MAC).
- Commands need the proto shims: `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`. `pnpm --filter <pkg> test` is a silent no-op: use the Moon target, or `pnpm exec vitest run <file>` inside the package directory for one file.
- An edit under `ts/packages/paigasus-console-core/` selects `paigasus-console-core-ts:test-e2e`, which needs Docker. `gateway-console-ts:test-e2e` needs Docker too.
- Do not install host software.

**Fixed copy** (the page and the action render these strings exactly):

| Key | Text |
|---|---|
| `notConfigured` | `Approvals are not available in this deployment.` |
| `invalidLink` | `This approval link is not valid.` |
| `forbidden` | `Only the owner of this agent inbox can decide.` |
| `expired` | `This request expired. The agent did not run the tool.` |
| `closed` | `This request is closed. The agent did not run the tool.` |
| `approvedAt` | `This request was approved at <decidedAt>.` |
| `deniedAt` | `This request was denied at <decidedAt>.` |
| `recordedApprove` | `You approved this request. The agent continues the run.` |
| `recordedDeny` | `You denied this request. The agent does not run the tool.` |
| `relogin` | `Your session ended. Sign in again to decide.` |
| `unavailable` | `The approval service is not available. Try again later.` |
| `invalidInput` | `Choose Approve or Deny.` |
| `argsLabel` | `Arguments, written by the agent. Secrets are removed. Check them before you approve.` |
| `argsCut` | `The arguments are cut. The hash covers the full arguments.` |

## Review Focus

1. **A second click on Approve, or a retry after a lost response.** The agent host answers 200 with the same approval (C14). Expect the same "You approved" result, no error, and both buttons disabled while the first submit runs. Tests: Task 5 `a repeated approve shows the recorded result again` and `both buttons are disabled while the action runs`.
2. **A link opened after `expires_at`, while the row still says `open`** (the expiry timer has not fired yet). Expect the expired text and no buttons. Tests: Task 3 `phaseOf` table row `open, expiresAt <= now → expired`, and Task 4 `an open row past its expiry shows the expired text and no form`.
3. **A token pasted with an extra character** (a trailing `.` or `>` from the email, `=` padding, a `+` or `/`). Expect `This approval link is not valid.` and zero calls to the agent host. Tests: Task 2 `isApprovalTokenShape` table, Task 4 `a malformed token is refused before any call`.
4. **The session ends between the page load and the click.** Expect `relogin` with a sign-in link whose `returnTo` is `/gateway/approvals/<token>`, never `/gateway/`, and zero calls to the agent host. Tests: Task 5 `an action with no session returns relogin and calls nothing` and `the relogin result links back to the approval path`.
5. **Display args with markup or a URL** (`<script>…</script>`, `https://evil.example/approve`). Expect escaped text in a `<pre>` and no `<a>` element made from it. Test: Task 4 `display args are escaped text, never markup or a link`.

---

### Task 0: The branch, the base and the baseline

**Files:** none.

- [ ] **Step 1: Make the branch.** In the worktree: `git switch -c feature/sma-795-deferred-tool-calls-pause-run-request` from the head of `feature/deferred-approvals-host`. Provision as root `CLAUDE.md` says: `proto install`, `pnpm -C ts install`.
- [ ] **Step 2: Check that PR 1 is in the base.** Run:
  `grep -n 'ApprovalService\|export enum ApprovalState\|export enum ApprovalDecisionKind' ts/packages/paigasus-proto/src/generated/paigasus/agents/v1/agents_pb.ts` and
  `grep -n 'APPROVAL_NOT_FOUND\|APPROVAL_FORBIDDEN\|APPROVAL_EXPIRED\|APPROVAL_CLOSED' ts/packages/paigasus-proto/src/generated/paigasus/common/v1/error_pb.ts`.
  Expected: every name is present, `DecideApprovalRequest` has `decision: ApprovalDecisionKind`, and `Approval` has the fields of §6.7 (`decision`, `decidedAt`). If a name differs, stop and report it to the coordinator.
- [ ] **Step 3: Baseline.** `moon run paigasus-sdk-ts:test paigasus-sdk-ts:typecheck gateway-console-ts:test gateway-console-ts:typecheck paigasus-console-core-ts:test` and `bash charts/paigasus/tests/render.sh`. Expected: PASS. Record the counts.

No commit.

---

### Task 1: The `@paigasus/sdk` entry `./agents`

**Files:**
- Create: `ts/packages/paigasus-sdk/src/agents.ts`
- Modify: `ts/packages/paigasus-sdk/package.json` (`exports`, `_comment_entries`, `description`)
- Modify (only if Task 0 found the rows absent): `ts/packages/paigasus-sdk/src/errors/presentation.ts`
- Test: `ts/packages/paigasus-sdk/tests/agents.test.ts`

**Interfaces:**
- Produces (`@paigasus/sdk/agents`):
  - `export type ApprovalClient = Client<typeof ApprovalService>;`
  - `export function createAgentsClient(options: TransportOptions, auth: Auth): ApprovalClient` — `bindAuth(createClient(ApprovalService, getTransport(options)), auth)`. `bindAuth` comes from `./iam`, `getTransport` from `./transport`.
  - Re-exports: `ApprovalService`, `ApprovalState`, `ApprovalDecisionKind` (values) and `type Approval` from `@paigasus/proto/agents`; `disposeTransports`; `type Auth`, `type TransportOptions`.
- The file opens with `import './server-guard';` (the guarded-entry rule of `tests/server-guard.test.ts`). The root barrel `src/index.ts` does not change: the spec names only the `./agents` entry.

- [ ] **Step 1: Write the failing tests** in `tests/agents.test.ts`. Start an in-process HTTP/2 server with `connectNodeAdapter` that serves `ApprovalService` and records the `authorization` header and the request of each call. `afterEach(disposeTransports)`.
  - `sends the bearer on GetApproval and DecideApproval`: `createAgentsClient({ baseUrl }, { bearer: 'tok-a' })`; both calls; the server saw `Bearer tok-a` twice, and `token` equals the value sent.
  - `two clients over one transport keep their bearers apart`: clients with `tok-a` and `tok-b` call in parallel; the server saw each bearer on its own call.
  - `refuses a client with no auth at compile time`: `expectTypeOf(createAgentsClient).parameter(1).toEqualTypeOf<Auth>()`.
  - `maps each approval reason` (`it.each`): the server throws `ConnectError(msg, code, undefined, [{ desc: ErrorInfoSchema, value: { domain: 'agents.paigasus.io', reason } }])`; `mapError({ kind: 'grpc', error })` gives:

    | reason | code | `error.reason` | `presentation` |
    |---|---|---|---|
    | `approval-not-found` | `NotFound` | `ErrorReason.APPROVAL_NOT_FOUND` | `not-found` |
    | `approval-forbidden` | `PermissionDenied` | `ErrorReason.APPROVAL_FORBIDDEN` | `forbidden` |
    | `approval-expired` | `FailedPrecondition` | `ErrorReason.APPROVAL_EXPIRED` | `conflict` |
    | `approval-closed` | `FailedPrecondition` | `ErrorReason.APPROVAL_CLOSED` | `conflict` |
  - `presents an HTTP 410 approval-expired as conflict`: `mapError({ kind: 'http', status: 410, … body with reason approval-expired })` gives `presentation: 'conflict'`.
- [ ] **Step 2: Run.** `cd ts/packages/paigasus-sdk && pnpm exec vitest run tests/agents.test.ts`. Expected: FAIL (`../src/agents.js` missing).
- [ ] **Step 3: Implement** `src/agents.ts` and the `exports` entry `"./agents": "./src/agents.ts"`. Change `_comment_entries` from six to seven entry points, and name `./agents` (the Connect-ES `ApprovalService` client and `createAgentsClient`). Change `description` to name the IAM and agents gRPC services. If Task 0 found the four `PRESENTATION` rows absent, add them with the values of D8 and a comment `// SMA-795. The approval reply endpoint of the agent host.`
- [ ] **Step 4: Run.** `moon run paigasus-sdk-ts:test paigasus-sdk-ts:typecheck`. Expected: PASS. `tests/server-guard.test.ts` covers the new entry with no change; `tests/http-surface.test.ts` stays green.
- [ ] **Step 5: Commit.** `feat(ts): add the agents client for approvals to the SDK (SMA-795)`.

---

### Task 2: The agents composition in gateway-console, the fake service and the log event

**Files:**
- Modify: `ts/apps/gateway-console/lib/config.ts`
- Create: `ts/apps/gateway-console/lib/agents.ts`
- Modify: `ts/packages/paigasus-console-core/src/logger.ts` (`AppEventName`)
- Create: `ts/packages/paigasus-console-core/testing/fake-agents.ts`
- Modify: `ts/packages/paigasus-console-core/testing/index.ts`
- Test: `ts/apps/gateway-console/tests/unit/config.test.ts` (new cases), `ts/apps/gateway-console/tests/unit/agents.test.ts`, `ts/packages/paigasus-console-core/tests/integration/fake-agents.test.ts`

**Interfaces:**
- Consumes: Task 1 `createAgentsClient`, `ApprovalClient`, `ApprovalDecisionKind`.
- Produces (`lib/config.ts`): the key `PAIGASUS_AGENTS_GRPC_URL`, optional. The existing transform `iamGrpcUrl` is renamed `grpcUrl` and used for both keys (`PAIGASUS_AGENTS_GRPC_URL: grpcUrl.optional()`), so the value is canonical (`<origin><path>`, no trailing slash) and the same refusals apply.
- Produces (`lib/agents.ts`):
  - `export function isApprovalTokenShape(value: unknown): value is string` — `/^v1\.[A-Za-z0-9_-]{43}\.[A-Za-z0-9_-]{43}$/`.
  - `export function approvalPath(token: string): string` — `` `${GATEWAY_BASE_PATH}/approvals/${token}` ``.
  - `export function agentsGrpcUrl(): string | null` — from `getRuntimeConfig()`.
  - `export function approvalClientForToken(bearer: string): ApprovalClient | null` — `null` when `agentsGrpcUrl()` is `null`. For a server component only.
  - `export type ApprovalClientForAction = { readonly kind: 'ready'; readonly client: ApprovalClient } | { readonly kind: 'not-configured' } | { readonly kind: 'relogin' };`
  - `export async function approvalClientForAction(): Promise<ApprovalClientForAction>` — config first, then `optionalSession()`; never redirects.
  - `export type AgentsResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: PaigasusError };`
  - `export async function callAgents<T>(method: 'GetApproval' | 'DecideApproval', fn: () => Promise<T>): Promise<AgentsResult<T>>` — a `ConnectError` becomes `mapError({ kind: 'grpc', error })` and ONE log line `logger.appEvent('agents.call_failed', { method, presentation, reason: error.rawReason, code: <codeName or null>, correlation_id: error.correlationId, request_correlation_id: await requestCorrelationId() })`. Any other throw is thrown again.
- Produces (`@paigasus/console-core`): `AppEventName` gets `'agents.call_failed'`, with a comment: the six fields above; never the path, the token, the args or the message.
- Produces (`@paigasus/console-core/testing`):
  - `export type FakeAgentsCall = { readonly method: 'GetApproval' | 'DecideApproval'; readonly authorization: string | null; readonly token: string; readonly decision: ApprovalDecisionKind | null };`
  - `export type FakeAgentsHandlers = { getApproval?: (req: GetApprovalRequest) => MessageInitShape<typeof GetApprovalResponseSchema>; decideApproval?: (req: DecideApprovalRequest) => MessageInitShape<typeof DecideApprovalResponseSchema> };` (a handler throws a `ConnectError` for an error answer)
  - `export type FakeAgents = { readonly grpcUrl: string; readonly calls: FakeAgentsCall[]; setHandlers(handlers: FakeAgentsHandlers): void; close(): Promise<void> };` (`setHandlers` replaces the map, as `FakeIam.setHandlers` does)
  - `export async function startFakeAgents(opts?: { handlers?: FakeAgentsHandlers }): Promise<FakeAgents>` — HTTP/2 cleartext with `connectNodeAdapter`, like the gRPC half of `fake-iam.ts`. A method with no handler throws `agentsError(Code.NotFound, 'approval-not-found')`.
  - `export function agentsError(code: Code, reason: string, message?: string): ConnectError` — `ErrorInfo` with domain `agents.paigasus.io`.

- [ ] **Step 1: Write the failing tests.**
  - `tests/unit/config.test.ts`: `PAIGASUS_AGENTS_GRPC_URL unset parses to undefined`; `'http://agent-host:9096/'` parses to `'http://agent-host:9096'`; `'ftp://agent-host:9096'` and `'http://u:p@agent-host:9096'` are refused, and the thrown text does not contain the value.
  - `tests/unit/agents.test.ts`:
    - `isApprovalTokenShape` table. Accepted: `v1.` + 43 × `A` + `.` + 43 × `_`. Refused: the same with a trailing `.`, a trailing `>`, a 42-char part, a 44-char part, a `=`, a `+`, a `/`, the prefix `v2.`, a third dot segment, `''`, `undefined`.
    - `approvalPath(T)` equals `/gateway/approvals/${T}`.
    - `callAgents logs one line with exactly six fields and no token`: spy on `process.stdout.write`; `setRequestHeaders({ 'x-paigasus-request-path': approvalPath(T) })`; `fn` throws `agentsError(Code.NotFound, 'approval-not-found', 'SERVER-TEXT ' + T)`. Assert the result is `{ ok: false }` with `error.reason === ErrorReason.APPROVAL_NOT_FOUND`; one line with `event: 'agents.call_failed'` and `Object.keys(fields).sort()` equal to `['code', 'correlation_id', 'method', 'presentation', 'reason', 'request_correlation_id']`; the captured text contains neither `T`, nor `/approvals/`, nor `SERVER-TEXT`.
    - `callAgents throws a non-ConnectError again`.
    - `approvalClientForAction returns not-configured with no URL, and relogin with no session` (the second with the URL stubbed and a cookie for an unknown sid).
  - `tests/integration/fake-agents.test.ts` (console-core): a client from `createAgentsClient` reaches a scripted `getApproval`; `calls` records the method, `Bearer tok-x` and the token; the default answer maps to `ErrorReason.APPROVAL_NOT_FOUND`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/config.test.ts tests/unit/agents.test.ts` and `cd ts/packages/paigasus-console-core && pnpm exec vitest run tests/integration/fake-agents.test.ts`. Expected: FAIL (missing modules and key).
- [ ] **Step 3: Implement** the five files per the Interfaces block. Rename `iamGrpcUrl` and update its doc comment to name both keys.
- [ ] **Step 4: Run.** `moon run paigasus-console-core-ts:test paigasus-console-core-ts:typecheck gateway-console-ts:typecheck` and the two vitest commands of Step 2. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the agents client composition to gateway-console (SMA-795)`.

---

### Task 3: The approval view model

**Files:**
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/state.ts` (client-safe: types, `COPY`, `phaseOf`; type imports only)
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/view.ts` (`import 'server-only'`; imports `@paigasus/sdk/agents` and `@paigasus/sdk/errors`)
- Test: `ts/apps/gateway-console/tests/unit/approval-view.test.ts`

**Interfaces:**
- Produces (`state.ts`):
  - `export type ApprovalStateName = 'open' | 'decided' | 'expired' | 'superseded' | 'executing' | 'resolved' | 'unknown';`
  - `export type ApprovalView = { readonly agentName: string; readonly tool: string; readonly prompt: string; readonly displayArgs: string; readonly displayArgsTruncated: boolean; readonly argsHash: string; readonly expiresAt: string; readonly state: ApprovalStateName; readonly decision: 'approve' | 'deny' | null; readonly decidedAt: string | null };` — times are UTC RFC 3339 with whole seconds (`2026-12-18T10:00:00Z`).
  - `export type Phase = 'open' | 'expired' | 'decided' | 'closed';`
  - `export type FailureKind = 'not-configured' | 'invalid-link' | 'forbidden' | 'expired' | 'closed' | 'relogin' | 'unavailable' | 'invalid-input';`
  - `export type ApprovalPageState = { readonly kind: 'approval'; readonly approval: ApprovalView; readonly phase: Phase } | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };`
  - `export type DecideState = null | { readonly kind: 'recorded'; readonly approval: ApprovalView } | { readonly kind: 'closed'; readonly approval: ApprovalView | null } | { readonly kind: 'failure'; readonly failure: FailureKind; readonly correlationId: string | null };`
  - `export const COPY` — the Fixed copy table of the Global Constraints; `approvedAt` and `deniedAt` are functions `(decidedAt: string) => string`.
  - `export function phaseOf(view: ApprovalView, nowMs: number): Phase` — `decision !== null` → `decided`; `state === 'expired'` → `expired`; `state === 'open'` and `Date.parse(expiresAt) <= nowMs` → `expired`; `state === 'open'` → `open`; otherwise `closed`.
- Produces (`view.ts`):
  - `export function toApprovalView(approval: Approval): ApprovalView` — `ApprovalState.X` → lower-case name, `UNSPECIFIED` or an unknown value → `'unknown'`; `ApprovalDecisionKind.APPROVE`/`DENY` → `'approve'`/`'deny'`, else `null`; a missing `decidedAt` → `null`.
  - `export function failureOf(error: PaigasusError): FailureKind` — by `reason` first: `APPROVAL_NOT_FOUND` → `invalid-link`, `APPROVAL_FORBIDDEN` → `forbidden`, `APPROVAL_EXPIRED` → `expired`, `APPROVAL_CLOSED` → `closed`; then `presentation === 'relogin'` → `relogin`; `presentation === 'forbidden'` → `forbidden`; everything else → `unavailable`.

- [ ] **Step 1: Write the failing tests** in `tests/unit/approval-view.test.ts`:
  - `toApprovalView maps every state and decision` (`it.each` over the seven `ApprovalState` values and the three `ApprovalDecisionKind` values), and `expiresAt` from `timestampFromDate(new Date('2026-12-18T10:00:00Z'))` is `'2026-12-18T10:00:00Z'`.
  - `phaseOf` table: `(open, null, expires in the future) → open`; `(open, null, expiresAt <= now) → expired` (Review Focus 2); `(expired, null) → expired`; `(decided, 'approve') → decided`; `(executing, 'approve') → decided`; `(resolved, 'deny') → decided`; `(superseded, null) → closed`; `(resolved, null) → closed`; `(unknown, null) → closed`.
  - `failureOf` table: the four reasons; `INVALID_TOKEN` with `relogin` → `relogin`; `STORE_UNAVAILABLE` → `unavailable`; a transport `timeout` → `unavailable`.
  - `COPY holds the fixed strings`: assert each string of the Fixed copy table exactly, and `COPY.approvedAt('2026-12-18T10:00:00Z')`.
  - `state.ts imports no value`: parse it with `ts.preProcessFile`; every import is `import type`, so a client component can import it.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/approval-view.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** `state.ts` and `view.ts`.
- [ ] **Step 4: Run.** The same command, then `moon run gateway-console-ts:typecheck`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): add the approval view model to gateway-console (SMA-795)`.

---

### Task 4: The `(approval)` route group and the page (GET)

**Files:**
- Create: `ts/apps/gateway-console/app/(approval)/layout.tsx`
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/load.ts`
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/approval-details.tsx` (no `'use client'`, no hooks)
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/page.tsx`
- Test: `ts/apps/gateway-console/tests/integration/approval-page.test.ts`, `ts/apps/gateway-console/tests/integration/approval-page-unconfigured.test.ts`, `ts/apps/gateway-console/tests/unit/approval-structure.test.ts`

**Interfaces:**
- Consumes: Task 2 `isApprovalTokenShape`, `approvalPath`, `agentsGrpcUrl`, `approvalClientForToken`, `callAgents`; Task 3 types, `COPY`, `phaseOf`, `toApprovalView`, `failureOf`.
- Produces:
  - `export default async function ApprovalLayout({ children }: { children: ReactNode }): Promise<ReactElement>` — `await connection()`; `getPublicConfig()`; `optionalSession()`; `<Providers zone zones session={session === null ? null : toSessionView(session)}>` with a minimal `<main>`. No `discovery()`, no `myScopes()`, no IAM call, no navigation (C31, D2).
  - `export async function loadApproval(deps: { readonly client: ApprovalClient | null; readonly now: () => number }, token: string): Promise<ApprovalPageState>` — `client === null` → failure `not-configured`; else `callAgents('GetApproval', …)`; ok with `approval` → `{ kind: 'approval', approval: view, phase: phaseOf(view, deps.now()) }`; ok with no `approval` → failure `unavailable`; error → failure `failureOf(error)` with `error.correlationId`.
  - `export function ApprovalDetails({ approval }: { readonly approval: ApprovalView }): ReactElement` — agent name, tool, prompt, `COPY.argsLabel`, the args in `<pre data-testid="approval-args">` (plain text; React escapes it; never a link), `COPY.argsCut` when `displayArgsTruncated`, the args hash, the expiry time and the state name.
  - `page.tsx`: `export const metadata: Metadata = { title: 'Approval request', referrer: 'no-referrer', robots: { index: false, follow: false } };` and `export default async function ApprovalPage({ params }: { params: Promise<{ token: string }> }): Promise<ReactElement>`. Order: `await connection()`; `agentsGrpcUrl() === null` → `COPY.notConfigured`; `!isApprovalTokenShape(token)` → `COPY.invalidLink`; `(await optionalSession()) ?? (await requireSession(await authRuntime(), { returnTo: approvalPath(token) }))`; `loadApproval({ client: approvalClientForToken(session.accessToken), now: Date.now }, token)`. Render: a failure → its `COPY` text (`relogin` → `SignInAgain` with `returnTo` `approvalPath(token)`; `unavailable` → `CorrelationReference`); `open` → `ApprovalDetails` and the decision form of Task 5 (this task renders a placeholder `<div data-testid="approval-decision" />` that Task 5 replaces); `decided` → `ApprovalDetails` and `COPY.approvedAt` or `COPY.deniedAt`; `expired` → `ApprovalDetails` and `COPY.expired`; `closed` → `ApprovalDetails` and `COPY.closed`. The page has no navigation entry: `lib/nav.ts` does not change.

- [ ] **Step 1: Write the failing tests.**
  - `tests/integration/approval-page.test.ts` (the `overview-page.test.ts` pattern: `startIntegrationEnv()`, `startFakeAgents()`, `stubConsoleEnv({ …, PAIGASUS_AGENTS_GRPC_URL: agents.grpcUrl })` in `beforeAll`, `installSession()` in `beforeEach`, render with `renderToStaticMarkup` inside `ZoneProvider`; `T` is a valid-shape token):
    - `an open request shows every field and the decision area`: the handler returns an open approval (agent `mailer`, tool `send_email`, prompt, args `{"to":"a@example.test"}`, hash `ab…` 64 chars, `expiresAt` one hour ahead). The HTML holds each value, `COPY.argsLabel`, `data-testid="approval-args"` and `data-testid="approval-decision"`. The fake saw one `GetApproval` with `Bearer tok-integration` and token `T`.
    - `display args are escaped text, never markup or a link` (Review Focus 5): args `<script>alert(1)</script> https://evil.example/approve`; the HTML contains `&lt;script&gt;` and no `href="https://evil.example/approve"`.
    - `cut args show the cut notice`.
    - `a not-found answer shows the invalid-link text`, `a forbidden answer shows the owner text`, `an approval-closed answer shows the closed text` (each: no `approval-args`, no `approval-decision`, and the HTML does not contain the server message `SERVER-TEXT`).
    - `an open row past its expiry shows the expired text and no form` (Review Focus 2), and `an expired row shows the expired text`.
    - `a decided row shows the recorded decision and no form`: decision approve, `decidedAt` `2026-12-15T09:00:00Z` → `COPY.approvedAt('2026-12-15T09:00:00Z')`; the same for deny.
    - `an unreachable agent host shows the unavailable text` (handler throws `agentsError(Code.Unavailable, 'store-unavailable')`).
    - `a malformed token is refused before any call` (Review Focus 3): `T + '.'` → `COPY.invalidLink`; `agents.calls` stays empty.
    - `a stale cookie redirects to sign-in with the approval path`: `setRequestCookies` to an unknown sid; the page throws a Next redirect whose `digest` contains `/auth/login?returnTo=${encodeURIComponent(approvalPath(T))}`; `agents.calls` stays empty.
    - `a user with no gateway role and no scope sees the page` (C31): the fake IAM has no handlers (no grant, no scope); render `ApprovalLayout` around `ApprovalPage`; the page shows the open request, and `env.iam.calls.length` does not change during the render.
    - `no log line holds the token or the path` (C50): spy on `process.stdout.write`, `process.stderr.write` and `console.error`/`warn`/`log`; run the not-found, forbidden and unavailable cases with `setRequestHeaders({ 'x-paigasus-request-path': approvalPath(T) })`; the captured text contains neither `T` nor `/approvals/`.
  - `tests/integration/approval-page-unconfigured.test.ts` (its own file, because `getRuntimeConfig()` memoizes per module registry): no `PAIGASUS_AGENTS_GRPC_URL` → `COPY.notConfigured`, and the page never reads the session (no cookie is set, and no redirect is thrown).
  - `tests/unit/approval-structure.test.ts`: for every file under `app/(approval)/`, the TypeScript AST names none of the identifiers `callIam`, `requestPath`, `iamClients`, `myScopes`, `discovery`, `mayI`, and calls no `console.*` method (D3). A negative control proves each check can fail on an inline source string.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/integration/approval-page.test.ts tests/integration/approval-page-unconfigured.test.ts tests/unit/approval-structure.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** the four files per the Interfaces block.
- [ ] **Step 4: Run.** The same command, then `moon run gateway-console-ts:typecheck gateway-console-ts:build`. Expected: PASS, and `next build` lists the route `/approvals/[token]`.
- [ ] **Step 5: Commit.** `feat(ts): add the approval confirmation page to gateway-console (SMA-795)`.

---

### Task 5: Approve and Deny: the server action and the decision form

**Files:**
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/commands.ts`
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/actions.ts`
- Create: `ts/apps/gateway-console/app/(approval)/approvals/[token]/decision-form.tsx` (`'use client'`)
- Modify: `ts/apps/gateway-console/app/(approval)/approvals/[token]/page.tsx` (the placeholder becomes `<DecisionForm token={token} returnTo={approvalPath(token)} action={decideApprovalAction} />`)
- Modify: `ts/apps/gateway-console/tests/unit/actions-structure.test.ts`
- Test: `ts/apps/gateway-console/tests/integration/approval-action.test.ts`, `ts/apps/gateway-console/tests/unit/decision-form.test.tsx`

**Interfaces:**
- Consumes: Task 2 `approvalClientForAction`, `approvalClientForToken` (never in `actions.ts`), `callAgents`, `isApprovalTokenShape`, `approvalPath`; Task 3 `DecideState`, `COPY`, `toApprovalView`, `failureOf`.
- Produces:
  - `commands.ts`: `export const decideForm = z.object({ token: z.string().refine(isApprovalTokenShape), decision: z.enum(['approve', 'deny']) });` and `export async function decideApproval(deps: { readonly client: ApprovalClient }, input: { readonly token: string; readonly decision: 'approve' | 'deny' }): Promise<DecideState>` — `callAgents('DecideApproval', …)` with `ApprovalDecisionKind.APPROVE` or `DENY`; ok → `{ kind: 'recorded', approval }`; `closed` → one `callAgents('GetApproval', …)`, then `{ kind: 'closed', approval: view or null }` (D4); any other failure → `{ kind: 'failure', failure, correlationId }`.
  - `actions.ts`: `'use server';` and `export async function decideApprovalAction(_previous: DecideState, form: FormData): Promise<DecideState>` — `approvalClientForAction()` first (`not-configured` and `relogin` return a failure); then `formFields(form, ['token', 'decision'])` through `decideForm`; a bad token → failure `invalid-link`; a bad decision → failure `invalid-input`; then `decideApproval`. No `revalidatePath`, no navigation.
  - `decision-form.tsx`: `export function DecisionForm({ token, returnTo, action }: { readonly token: string; readonly returnTo: string; readonly action: (previous: DecideState, form: FormData) => Promise<DecideState> }): ReactElement` — `useActionState(action, null)`. State `null`: one `<form>` with a hidden `token` and two submit buttons `name="decision"` with `value="approve"` (label `Approve`) and `value="deny"` (label `Deny`), both `disabled` while pending. Any other state replaces the form: `recorded` → `COPY.recordedApprove` or `COPY.recordedDeny`; `closed` with an approval that has a decision → `COPY.approvedAt`/`deniedAt`, else `COPY.closed`; a failure → its `COPY` text, `relogin` with `SignInAgain returnTo={returnTo}`, `unavailable` with `CorrelationReference`. It imports only `./state` (types and `COPY`) and `app/_components/error-reference`, never `lib/` (server-only). The page passes `returnTo={approvalPath(token)}`.
  - `actions-structure.test.ts`: `EXPECTED` gets `'(approval)/approvals/[token]/actions.ts': ['decideApprovalAction']`. The client rule becomes "calls `iamClientsForAction()` or `approvalClientForAction()` in its own body". The session-less regex also bans `approvalClientForToken`. The `describe` title and the header comment name both accessors.

- [ ] **Step 1: Write the failing tests.**
  - `tests/integration/approval-action.test.ts` (fake IAM for the session, fake agents; `form(token, decision)` builds the `FormData`):
    - `approve sends APPROVE with the session bearer and shows the result`: the fake saw `DecideApproval`, `Bearer tok-integration`, token `T`, `ApprovalDecisionKind.APPROVE`; the state is `recorded` with `decision: 'approve'`.
    - `deny sends DENY`.
    - `a repeated approve shows the recorded result again` (Review Focus 1): two calls; the fake returns the same decided approval both times; both states are `recorded`.
    - `a closed answer shows the stored decision`: `decideApproval` throws `approval-closed`, `getApproval` returns decision deny → `{ kind: 'closed', approval.decision: 'deny' }`; with `getApproval` failing too → `{ kind: 'closed', approval: null }`.
    - `an expired answer`, `a forbidden answer`, `a not-found answer` → the failures `expired`, `forbidden`, `invalid-link`.
    - `an action with no session returns relogin and calls nothing` (Review Focus 4): cookie for an unknown sid → failure `relogin`; `agents.calls` is empty; nothing throws a redirect.
    - `a bad decision value is refused before any call`: `'maybe'` → `invalid-input`, no call. `a bad token is refused before any call`: `T + '>'` → `invalid-link`, no call.
    - `no log line holds the token`: the capture of Task 4 around the forbidden and unavailable cases.
  - `tests/unit/decision-form.test.tsx` (`// @vitest-environment jsdom`, the `confirm-button.test.tsx` pattern):
    - `shows two buttons and the hidden token`.
    - `both buttons are disabled while the action runs` (Review Focus 1): an `action` that waits on a deferred promise; after the click both buttons have `disabled`.
    - `the result replaces the buttons`: `recorded` approve → `COPY.recordedApprove` and no button.
    - `the relogin result links back to the approval path` (Review Focus 4): the sign-in link `href` holds `returnTo=${encodeURIComponent('/gateway/approvals/' + T)}`.
  - `tests/unit/actions-structure.test.ts`: the new `EXPECTED` row; two new negative controls: `an approval action without approvalClientForAction()` and `a session-less approval client (approvalClientForToken)`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/integration/approval-action.test.ts tests/unit/decision-form.test.tsx tests/unit/actions-structure.test.ts`. Expected: FAIL.
- [ ] **Step 3: Implement** the files per the Interfaces block, and swap the placeholder in `page.tsx`. Update the Task 4 test `an open request shows every field and the decision area` to assert the two buttons instead of the placeholder test id.
- [ ] **Step 4: Run.** The same command, then `moon run gateway-console-ts:test gateway-console-ts:typecheck`. Expected: PASS.
- [ ] **Step 5: Commit.** `feat(ts): approve or deny a deferred tool call from gateway-console (SMA-795)`.

---

### Task 6: The response headers, the sign-in paths on the built server, and the console docs

**Files:**
- Modify: `ts/apps/gateway-console/proxy.ts`
- Modify: `ts/apps/gateway-console/tests/unit/proxy.test.ts`
- Modify: `ts/apps/gateway-console/tests/standalone-runtime.test.ts`
- Modify: `ts/apps/gateway-console/README.md`, `ts/apps/gateway-console/.env.local.example`

**Interfaces:**
- Produces (`proxy.ts`): `const APPROVAL_PREFIX = '/approvals/';` (basePath-relative). When `req.nextUrl.pathname.startsWith(APPROVAL_PREFIX)`, both the login redirect and the `proceed` response get `Referrer-Policy: no-referrer` and `Cache-Control: no-store` (D6). Other paths do not change. `publicPaths` does not change: the route needs a session.

- [ ] **Step 1: Write the failing tests.**
  - `tests/unit/proxy.test.ts`:
    - `redirects a cookieless approval link to login with the full path in returnTo`: `request('/gateway/approvals/' + T)` → `location` is `https://console.example.test/gateway/auth/login?returnTo=%2Fgateway%2Fapprovals%2F${T}`, `referrer-policy` is `no-referrer`, `cache-control` is `no-store`.
    - `marks an approval page response no-referrer and no-store` (with a cookie).
    - `adds neither header to another path` (`/gateway/overview` with a cookie).
  - `tests/standalone-runtime.test.ts`, a new `describe('GET /gateway/approvals/<token> on the built server (SMA-795)')`. Extend `BootOptions` with `requestHeaders?: Record<string, string>` if it has no such field.
    - `a request with no cookie redirects to sign-in with the approval path`: status 307; `location` holds `returnTo=%2Fgateway%2Fapprovals%2F${T}`; `referrer-policy` is `no-referrer`; `result.output` does not contain `T`.
    - `a stale cookie redirects to sign-in with the approval path`: env adds `PAIGASUS_AGENTS_GRPC_URL: 'http://127.0.0.1:1'` (never called) and the request sends `cookie: <SESSION_COOKIE>=unknown`; status 307 to `/gateway/auth/login?returnTo=%2Fgateway%2Fapprovals%2F${T}` (the `requireSession` path, not `/gateway/`); `cache-control` contains `no-store`; `result.output` does not contain `T`.
- [ ] **Step 2: Run.** `cd ts/apps/gateway-console && pnpm exec vitest run tests/unit/proxy.test.ts`. Expected: FAIL on the header rows. `moon run gateway-console-ts:test`. Expected: FAIL on the header assertion of the standalone case.
- [ ] **Step 3: Implement** the proxy change.
- [ ] **Step 4: Docs.** `README.md`: the Environment table gets the row `Agents | PAIGASUS_AGENTS_GRPC_URL (optional; the agent host gRPC address of ApprovalService: absolute http: or https:, no credentials, no query, no fragment. Unset: the approval page says that approvals are not available)`. A new section `## The approval page` before `## Commands`: the route `/gateway/approvals/<token>`, the `(approval)` group that needs only a session (C31), the session and sign-in rules (D1, D2), the states and their fixed texts, the two headers, the rule that no code under `app/(approval)` logs a path or the token and uses `callAgents`, never `callIam` (D3), and that the page has no navigation entry. `## Rules that the code depends on` gets the `callAgents` rule as one bullet. `## Test tiers` names the fake `ApprovalService` (`@paigasus/console-core/testing`'s `startFakeAgents`). `.env.local.example` gets a commented `# PAIGASUS_AGENTS_GRPC_URL=http://127.0.0.1:8087`.
- [ ] **Step 5: Run.** `moon run gateway-console-ts:test ts:lint ts:fmt`. Expected: PASS.
- [ ] **Step 6: Commit.** `feat(ts): keep approval links out of referrers and caches (SMA-795)`.

---

### Task 7: The chart: `agentHost.grpcPort` and `PAIGASUS_AGENTS_GRPC_URL`

**Files:**
- Modify: `charts/paigasus/values.yaml` (`agentHost.grpcPort`)
- Modify: `charts/paigasus/templates/_agent-host.tpl` (helper, R9, R10)
- Modify: `charts/paigasus/templates/agent-host-deployment.yaml` (container port), `charts/paigasus/templates/agent-host-service.yaml` (Service port)
- Modify: `charts/paigasus/templates/console-env-configmap.yaml`
- Modify: `ci/helm-render/fixtures/leaked-value/templates/console-env-configmap.yaml` (re-sync; keep the mutation)
- Create: `charts/paigasus/tests/agent-host/agent-host-grpc.toml`, `charts/paigasus/tests/golden/agent-host-grpc.yaml` (by `render.sh --update`)
- Modify: `charts/paigasus/tests/render.sh`, `charts/paigasus/tests/maps.sh`, `charts/paigasus/tests/refusals.sh`
- Modify: `charts/paigasus/README.md` ("The agent host (`agentHost`)"), `docs/ops/RUNBOOK-agent-host.md` (the approvals section that PR 1 adds)

**Interfaces:**
- Produces (values): `grpcPort: null` under `agentHost`, with the comment: `Optional. The port of the gRPC listener (ApprovalService, for the gateway-console approval page). Set grpc_addr in configToml to the same port, for example "0.0.0.0:9096". The chart then adds the port grpc to the Pod and the Service, and PAIGASUS_AGENTS_GRPC_URL to the console env.`
- Produces (`_agent-host.tpl`): `paigasus.agentHostGrpcPort` — yields the port as decimal text, or `""` when the value is nil or absent. It reads through `paigasus.agentHostInto` and `paigasus.agentHostWalk`, and casts with `int` (a values file gives float64, `--set` gives int64).
- Produces (refusals in `paigasus.validateAgentHost`, only when `agentHost.enabled`):
  - R9: `agentHost.grpcPort must be an integer from 1 to 65535 and not 8086 (the http port), got <kind> <value>` — refuses a string, a non-integral number, 0, 65536 and 8086.
  - R10: `agentHost.grpcPort is <port>, and agentHost.configToml has no grpc_addr with that port; set grpc_addr = "0.0.0.0:<port>" (it needs [iam])` — the parsed `configToml` must hold a string `grpc_addr` that ends in `:<port>`.
- Produces (templates): Deployment container port `{name: grpc, containerPort: <port>}`; Service port `{name: grpc, port: <port>, targetPort: grpc}`; console-env key `PAIGASUS_AGENTS_GRPC_URL: "http://<agentHostName>:<port>"` only when `paigasus.agentHostEnabled` and the port are both set. Every YAML comment of a new block goes INSIDE its `{{- if }}`, so the five existing golden files do not change (`charts/CLAUDE.md`).

- [ ] **Step 1: Write the failing tests.**
  - `tests/agent-host/agent-host-grpc.toml`: the text of `agent-host.toml`, plus `grpc_addr = "0.0.0.0:9096"` and an `[iam]` section with `grpc_addr = "https://iam.example.test:9090"`. Its header comment says that only the render reads it (the crate test `the_chart_golden_config_boots` reads `agent-host.toml` only).
  - `tests/render.sh`: `render_one "agent-host-grpc" -f "$HERE/agent-host/values.yaml" --set agentHost.grpcPort=9096 --set-file "agentHost.configToml=$HERE/agent-host/agent-host-grpc.toml"`, with a comment `# SMA-795. A byte pin of the gRPC port and PAIGASUS_AGENTS_GRPC_URL.`
  - `tests/maps.sh`, a new function `agent_host_grpc_projection` and three rows:
    - `agent host grpc port`: the agent-host Deployment has a container port `grpc` 9096; the agent-host Service has a port `grpc` 9096 with `targetPort: grpc`; the console-env ConfigMap has `PAIGASUS_AGENTS_GRPC_URL` equal to `http://t-agent-host:9096`.
    - `agent host without grpc port`: the golden values with no `grpcPort`: no port named `grpc` anywhere, and no `PAIGASUS_AGENTS_GRPC_URL` key.
    - `grpc port with agent host off`: `--set agentHost.enabled=false --set agentHost.grpcPort=9096`: no `PAIGASUS_AGENTS_GRPC_URL` key and no agent-host object.
    If the script counts its rows, raise the count by three.
  - `tests/refusals.sh` rows (with `AH` and a `configToml` that holds `grpc_addr = "0.0.0.0:9096"` and `[iam]`): `expect_fail` for `grpcPort` `"abc"`, `9096.5`, `0`, `65536` and `8086` (R9); for `grpcPort=9096` with the plain golden `configToml` (R10, no `grpc_addr`); for `grpcPort=9097` with `grpc_addr` port 9096 (R10). `expect_render` for `grpcPort=9096` with the matching `configToml`, and for `--set agentHost.grpcPort=null` (the `--reuse-values` shape). Each `expect_fail` matches the R9 or R10 message prefix.
- [ ] **Step 2: Run.** `bash charts/paigasus/tests/render.sh`, `bash charts/paigasus/tests/maps.sh`, `bash charts/paigasus/tests/refusals.sh`. Expected: FAIL (no golden file, no port, no refusal).
- [ ] **Step 3: Implement** the values key, the helper, R9, R10 and the three template blocks.
- [ ] **Step 4: Re-sync the fixture.** Copy `templates/console-env-configmap.yaml` over `ci/helm-render/fixtures/leaked-value/templates/console-env-configmap.yaml`, then put back the four mutation lines (the `NEGATIVE-CONTROL FIXTURE` comment and `PAIGASUS_UPSTREAM_URL: {{ .Values.zones.gateway.backend.url | quote }}`) at the same place. Check: `diff charts/paigasus/templates/console-env-configmap.yaml ci/helm-render/fixtures/leaked-value/templates/console-env-configmap.yaml` shows only those four lines.
- [ ] **Step 5: Goldens.** `bash charts/paigasus/tests/render.sh --update`. Then `git status --short charts/paigasus/tests/golden`. Expected: only `agent-host-grpc.yaml` is new, and no existing golden file changed. If one changed, a comment is outside its `if` block: fix the template, not the golden.
- [ ] **Step 6: Docs.** `charts/paigasus/README.md`, "The agent host (`agentHost`)": a paragraph on `grpcPort` (what it opens, the `grpc_addr` rule, the console env key, that the value is server-only), and R9 and R10 in the refusal list. `docs/ops/RUNBOOK-agent-host.md`, in the approvals section of PR 1: the gateway-console needs `agentHost.grpcPort` and `grpc_addr` for the confirmation page; an operator with their own NetworkPolicy must allow gateway-console to the agent-host port `grpc` (§6.18); rollout step 3 of §6.18 (the console image and `grpcPort` before `[approvals]`; the page says "Approvals are not available in this deployment." until then).
- [ ] **Step 7: Run.** The three scripts of Step 2, then `moon run repo:helm-render`. Expected: PASS, the `leaked-value` control still fails for its own reason (the gate reports the control as caught), and `CHART_SCRIPT_FLOOR` needs no change (no new script).
- [ ] **Step 8: Commit.** `feat(repo): open the agent host gRPC port for the approval page in the chart (SMA-795)`.

---

### Task 8: The full gate graph

**Files:** none.

- [ ] **Step 1:** Run the command between the `ci-targets` markers of the root `CLAUDE.md` with `--base origin/main` (PR 1 is in the diff until it merges; that is expected). Docker must run (`gateway-console-ts:test-e2e`, `paigasus-console-core-ts:test-e2e`). Expected: PASS.
- [ ] **Step 2:** Re-run the gates that need another bash, per root `CLAUDE.md`: `repo:next-public-free` with `/opt/homebrew/bin/bash ci/next-public/run.sh`, and `repo:affected-smoke` with system `/bin/bash` 3.2. Read the `repo:actionlint` pipe preflight line before you trust its verdict. Expected: PASS.
- [ ] **Step 3:** On a red, follow "Diagnosing an unattributed `moon ci` failure" in root `CLAUDE.md`, Step 0 first.
- [ ] **Step 4:** For the PR body (coordinator): D1 to D8, that PR 2 closes SMA-795, and the rollout step 3 of §6.18.

No commit.

## Self-review

- **Spec coverage.** §6.16 SDK: Task 1 (entry, `_comment_entries` seven, `agents.test.ts` with bearer, client per request and the four reasons). §6.16 page: route group and layout (Task 4, C31), `requireSession` with `returnTo` (Task 4; action: D1), both sign-in paths (Task 6 proxy and standalone, Task 4 stale cookie), `PAIGASUS_AGENTS_GRPC_URL` with no `NEXT_PUBLIC_` (Task 2), the shown fields and the "written by the agent" mark (Task 4), Approve and Deny in one form with the result in place of the buttons (Task 5), the four answers (Tasks 3, 4, 5), the two headers and no navigation entry (Task 6, Task 4), no token in logs (Tasks 2, 4, 5, 6; D3). §6.18 PR 2: Task 7 (port, Service, console env, fixture re-sync, goldens, NetworkPolicy note). §11 PR 2: every listed test maps to Tasks 1, 4, 5, 6 and 7. §6.17 is PR 1.
- **Types.** `ApprovalClient`, `ApprovalView`, `Phase`, `FailureKind`, `ApprovalPageState`, `DecideState`, `COPY`, `phaseOf`, `toApprovalView`, `failureOf`, `callAgents`, `approvalClientForToken`, `approvalClientForAction`, `isApprovalTokenShape`, `approvalPath`, `startFakeAgents`, `agentsError`, `decideApproval`, `decideApprovalAction`, `DecisionForm` (props `token`, `returnTo`, `action`) are used with the same names in every task.
- **Review Focus.** Each of the five lines has its test in Task 2, 3, 4 or 5.
