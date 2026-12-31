# Gateway console: Usage and Spend pages (SMA-1149) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Administrators see the requests, tokens and spend of their scope. Each member sees the same for their own calls.

**Architecture:** Two server pages below `/gateway/orgs/[org]` and one tab on the team page and the project page. Each page
makes one report call and one facets call to the gRPC `UsageService` of the gateway. The gateway selects the view, and the
page reads `visibility` from the answer. Pure functions turn the answer into plain data for the charts and the tables.

**Tech Stack:** Next 16 (App Router), React 19, TypeScript, Connect-ES over gRPC, `@paigasus/ui`, `@paigasus/ui/charts`,
`@paigasus/ui/data-table`, `@paigasus/app-shell`, vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-29-sma-988-gateway-usage-record-design.md`, sections 2, 4, 7, 8 and 10, "Tests:
Console", and row 8 of "Delivery". Do not copy that file name into a commit message or a pull request text.
Charts: `docs/superpowers/specs/2026-12-30-ui-chart-layer-design.md`.

**Base:** this plan was written against `main` at `a7274dcfe`. The next commit, `d47c923bf` (SMA-1122), changes only Rust
files and one runbook. The branch starts from the current `main`.

## Size and split

One pull request is too large. The estimate is 3000 to 3500 changed lines, tests included. Make two pull requests:

| Pull request | Tasks | Content | State after the merge |
|---|---|---|---|
| **A** | 1 to 7 | Client, fake server, configuration, filter, numbers, the Usage page, its menu entry and its e2e rows | Complete alone. The page is hidden until a gateway advertises `gateway.usage` |
| **B** | 8 to 11 | The Spend page, the tab "Usage" of a team and a project, their e2e rows, the dev stack | Needs A in `main` |

**The exact boundary:** A adds no file with "spend" in its name, no change in `lib/node-tabs.ts` and no change below
`teams/` or `projects/`. A includes the money fields in `view.ts`, because the view of the totals is one type.
Both pull requests use the key SMA-1149. Linear can close the issue at the merge of A. Then open the issue again by hand.
Task 12 is conditional and is not part of A or B.

## What the pages can show before the read API exists

No gateway advertises `gateway.usage` today, and no gateway serves `UsageService`. Rows 5 and 10 of the design add them.
Until then, a real deployment has no menu entry and no tab. A direct URL shows "Usage is not available on this deployment."
Only the tests, the e2e tier and the dev stack (Task 11) show numbers. This is the intent of the design.

## Global Constraints

- Write only the key SMA-1149 in commit messages, the branch name and pull request texts. Never write the key of a parent
  issue. Two spec file names contain such a key: do not write these names in a commit message or a pull request text.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`.
- Commit messages are `feat(ts): …`, each line 100 characters or less, with the attribution trailer of your session.
- Start each shell command with `export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"`.
- Run unit tests with `pnpm -C <dir> exec vitest run`. The form `pnpm --filter <pkg> test` is a silent no-op.
- Run eslint with `TSESTREE_SINGLE_RUN=false`. `tsc --noEmit` and `prettier --check` are separate checks. Run all three.
- No console version change and no `CHANGELOG.md` change.
- Never edit a lockfile or a generated file by hand. `pnpm -C ts install` writes the lockfile.
- No import of `@tanstack/*` in a console, also not in a test (`paigasus/no-chart-library-import`,
  `paigasus/no-table-library-import`). No import of `@paigasus/proto` in a console.
- A list is a `DataTable` inside a `SectionCard`. Buttons of a list go into `actions` of the card. These lists have no
  button. No column has `sort: true`, because a breakdown can be cut.
- A refusal shows in the dialog or the form that sent it. Here, a refused filter shows at the filter bar.
- No `loading.tsx`, no Suspense boundary, no `generateMetadata`, no Server Action. A 403 must stay a 403.
- No page and no component asks `mayI`. The menu, the tab and the pages need no permission question.
- No link to the Logs page and no menu entry "Logs". They come with row 11 of the design.
- All UI texts are in plain, short English. All times are UTC.
- No `--no-verify`, no amend followed by reset, no install of host software.
- `GC/.env.local.example` is a file that agents must not read. Do not open it. Name it in the pull request text, so that
  the owner can add the two variables.

**Texts from the design. Copy them exactly.**

| Place | Text |
|---|---|
| No capability, or no address | `Usage is not available on this deployment.` |
| Member line, below the page head | `You see your own calls. Calls of API keys are not included.` |
| Usage, below the title | `Requests and tokens.` |
| Spend, below the title | `Calculated from the prices in Models. It is not an invoice.` |
| Calls list | label `Calls`, options `User calls` (default), `System calls`, `All calls` |
| User calls line | `User calls. 340 system calls are not included.` The number is a link to the system calls |
| System calls line, Usage | `Calls of the tool policy judge. No user asked for them.` |
| System calls line, Spend | `The operator pays for these calls.` with the Spend value `No price` |
| All calls line, Usage | `User calls and system calls.` |
| All calls line, Spend | `System calls have no price and are not in the sum.` |
| No records | `No requests in this period.` |
| Loss, with a number | `About 120 requests are missing in this period, because the usage store was not available.` |
| Loss, with no number | `Some requests can be missing.` |
| Estimates | `12% of the requests are estimated` |
| Missing prices | `42 requests have no price`; no priced request: `No price`; below one cent: `< $0.01` |

**The exact list of calls.** This is the control on "no fan-out". "Head" is IAM. "Usage" is the gateway.

| Page | Head | Usage | More |
|---|---|---|---|
| `/orgs/[org]/usage` | `getOrganization` 1 | `GetUsageReport` 1, `ListUsageFacets` 1 | none |
| `/orgs/[org]/spend` | `getOrganization` 1 | the same two | `BatchGetUsers` 0 or 1 |
| `/orgs/[org]/teams/[team]/usage` | `getTeam` 1, `getOrganization` 1 | the same two | none |
| `/orgs/[org]/projects/[project]/usage` | `getProject` 1, `getTeam` 1, `getOrganization` 1 | the same two | none |
| Any of them: head refused, not available, or a bad filter | as above | none | none |

## Rulings

The design leaves these points open. Each one has its cost if it is wrong.

| # | Ruling | Cost if wrong |
|---|---|---|
| D1 | A preset asks for whole buckets. "Last 24 hours" is 24 UTC hours with the current one. "Last 7 days" is 7 UTC days with today. The source is an hourly sum, so a finer bound has no meaning | One function, `rangeOf` |
| D2 | The page fills empty buckets again, although the contract says that the series is complete. It also moves an unaligned `start` to its bucket | Some lines of dead code |
| D3 | A custom range has two included UTC dates, at most 366 days. A bad value gives a message and no usage call | Text and one check |
| D4 | The facets call always uses the organization on an organization page. So a user can go from one team to another one. The report call uses the selected scope | One argument |
| D5 | Both `team` and `project` in the query: the scope is the project, and `team_id` is a filter. A pair that does not match is empty | One line |
| D6 | An unknown `visibility` is the own view. That view shows less | One line |
| D7 | A degraded gateway discovery still makes the calls. The gRPC listener gives the answer. Only "absent" stops the page | One condition |
| D8 | The tab "Usage" shows for each person who can open the team or the project, also for a member. A member then gets the 403 view. See "Open decisions" | One `mayI` question on six pages |
| D9 | The tab has no list "By user". A call of a signed-in person has no team and no project, so the list can hold only service accounts | One entry of a list |
| D10 | "By user" can hold a service account, because the dimension is the principal. Such a row has the mark "service account" | One mark |
| D11 | The Tokens chart has two series: "Input" with the cache tokens, and "Output" | One mapping |
| D12 | The Requests chart has no cancelled requests, as the design says. When there are some, the card says "Cancelled requests are not in this chart." | One text |
| D13 | The mark "est." shows beside Tokens and Spend in a row that has estimated requests and no column "Estimated" | One component |
| D14 | Hidden characters in a name show as a code, for example `[U+202E]` | One function |
| D15 | On the tab, the table titles are "Usage by model" and "Spend by model". Else two regions have the same name | Texts |
| D16 | The card "Requests with no price" has no link, and the tab has no action "Logs", until row 11 | Row 11 adds both |
| D17 | The Helm values for the gRPC address and its CA are not here. No chart gateway serves the port. They go with row 10 | A small chart pull request first |

## Differences between the design and `main`

1. `UsageTotals` has `priced_requests`. The average is `cost_usd / priced_requests`.
2. The system calls that are left out are in `excluded_system_requests`. It is absent in the own view.
3. `UsageFilter.model_name` is a name. A facet and a breakdown row have a model `id` **and** a `name`. The filter sends the
   `name`.
4. `cost_usd` and `estimated_cost_usd` are absent for "no price". The four token totals are never absent.
5. The breakdown dimension is `PRINCIPAL`, not "user". A principal PRN does not say if it is a user or a service account.
   Only a service account has a `name` in the answer (the design stores no name of a person).
6. `@paigasus/proto` and `@paigasus/sdk` have no entry for the usage client. Task 1 adds them.
7. The design uses "the pattern of the agent host". That client sends no correlation id. This plan sends it, as the
   decision trace client does.
8. The design says that a team administrator gets 403 at the organization. In IAM, an organization member who is also a
   team administrator holds `ReadOwnUsage`. So that person gets the own view there. The pages need no change for it.
9. `mapError` presents `Unimplemented` as `generic`, not as `disabled`. Task 5 reads the code name.
10. All error texts of this console name IAM. Task 5 adds texts for the usage calls.
11. The gateway console has no axe tests and no `ResizeObserver` stub for charts. Task 6 adds them.
12. The design has a chart layer rule for `StackedBarChart` only. No page of the design needs `LineChart`, `Sparkline` or
    `RankingChart`.

## Review Focus

1. **Empty data and a cut bucket range.** No row, a missing first or last bucket, an unaligned start, a point outside the
   range. Tests: Task 4 (`completePoints`), Task 6 ("No requests in this period.").
2. **UTC bounds.** The day changes in UTC, not in the zone of the server. A leap day, 48 hours, 366 days. Test: Task 3,
   with `TZ=America/New_York`.
3. **A member with an administrator URL.** `?team=…` gives 403. `?key=…` or `?calls=system` gives an empty page with a way
   out, and no name of another person. Tests: Task 6 and Task 7.
4. **No capability, no address, no store.** Three states with three views, and no usage call in the first two. Tests:
   Task 5 and Task 6.
5. **Names and prices.** A model name of 256 characters, hidden characters, HTML text, and rows with a price beside rows with
   no price. A missing price is never `$0.00`. Tests: Task 4 and Task 8.

Path short forms: `GC/` = `ts/apps/gateway-console/`, `U/` = `ts/apps/gateway-console/app/(console)/usage/`,
`CC/` = `ts/packages/paigasus-console-core/`, `SDK/` = `ts/packages/paigasus-sdk/`.

---

## Pull request A

### Task 1: The usage client and its fake server

**Files:**
- Create: `ts/packages/paigasus-proto/src/usage.ts`, `SDK/src/usage.ts`, `SDK/src/usage/types.ts`, `CC/testing/fake-usage.ts`
- Modify: `ts/packages/paigasus-proto/package.json`, `SDK/package.json` (`exports`, `_comment_entries`: nine entry points),
  `SDK/tests/http-surface.test.ts` (`ALLOWED_SPECIFIERS`), `SDK/tests/server-guard.test.ts` (`UNGUARDED_ENTRIES`),
  `CC/testing/index.ts`
- Test: `ts/packages/paigasus-proto/src/usage.test.ts`, `SDK/tests/usage.test.ts`, `CC/tests/integration/fake-usage.test.ts`

**Interfaces:**
- Consumes: the generated `usage_pb.ts`; `bindAuth`, `getTransport`, `Auth`, `TransportOptions` of the SDK; `TlsMaterial`.
- Produces:

```ts
// @paigasus/proto/usage: export * from './generated/paigasus/gateway/v1/usage_pb'
// @paigasus/sdk/usage, first import './server-guard'
export type UsageClient = Client<typeof UsageService>;
export function createUsageClient(options: TransportOptions, auth: Auth): UsageClient;
export { UsageService, UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageVisibility } from '@paigasus/proto/usage';
export type { GetUsageReportResponse, ListUsageFacetsResponse, UsageBreakdown, UsageFacet, UsageLosses, UsagePoint, UsageTotals } from '@paigasus/proto/usage';
export { disposeTransports } from './transport';
export type { Auth, TransportOptions } from './transport';
// @paigasus/sdk/usage/types, no guard, for Playwright support files
export { UsageBucket, UsageCalls, UsageDimension, UsageKind, UsageVisibility } from '@paigasus/proto/usage';

// @paigasus/console-core/testing
export type FakeUsageCall = {
  readonly method: 'GetUsageReport' | 'ListUsageFacets';
  readonly authorization: string | null;
  readonly correlationId: string | null;
  readonly request: GetUsageReportRequest | ListUsageFacetsRequest;
};
export type FakeUsageHandlers = {
  readonly getUsageReport?: (req: GetUsageReportRequest) => Answer<MessageInitShape<typeof GetUsageReportResponseSchema>>;
  readonly listUsageFacets?: (req: ListUsageFacetsRequest) => Answer<MessageInitShape<typeof ListUsageFacetsResponseSchema>>;
};
export type FakeUsage = { readonly grpcUrl: string; readonly calls: FakeUsageCall[]; setHandlers(next: FakeUsageHandlers): void; close(): Promise<void> };
/** ErrorInfo with the gateway domain. */
export function usageError(code: Code, reason: string, message?: string): ConnectError;
export function startFakeUsage(opts?: { handlers?: FakeUsageHandlers; tls?: Pick<TlsMaterial, 'cert' | 'key'> }): Promise<FakeUsage>;
```

- Follow `CC/testing/fake-agents.ts`: h2c, or TLS 1.3 with `tls`. A method with no handler answers
  `usageError(Code.PermissionDenied, 'forbidden')`. `ListUsageRecords` and `GetUsageRecord` have no handler, so they answer
  `Unimplemented`. The fake imports no `server-only` module.

- [ ] **Step 1: Write the failing tests**

```ts
// SDK/tests/usage.test.ts, with an in-process HTTP/2 server as in agents.test.ts
it('sends the bearer, the correlation id and the request', async () => {
  const client = createUsageClient({ baseUrl }, { bearer: 'tok-1' });
  const answer = await client.getUsageReport({ scopePrn: 'prn:x', breakdowns: [UsageDimension.MODEL] }, { headers: { 'paigasus-correlation-id': 'c-1' } });
  expect(answer.visibility).toBe(UsageVisibility.OWN);
  expect(seen).toEqual([{ authorization: 'Bearer tok-1', correlationId: 'c-1', scopePrn: 'prn:x' }]);
});
// CC/tests/integration/fake-usage.test.ts
it('refuses a method with no handler, and records the call', async () => {
  await expect(client.getUsageReport({ scopePrn: 'prn:x' })).rejects.toMatchObject({ code: Code.PermissionDenied });
  expect(usage.calls.map((call) => [call.method, call.authorization])).toEqual([['GetUsageReport', 'Bearer tok']]);
});
it('serves TLS with its own certificate', async () => {
  const tls = testTls();
  const secure = await startFakeUsage({ tls, handlers: { listUsageFacets: () => ({ models: [{ id: 'm', name: 'gpt' }] }) } });
  const answer = await createUsageClient({ baseUrl: secure.grpcUrl, caCertPem: tls.cert }, { bearer: 'tok' }).listUsageFacets({ scopePrn: 'prn:x' });
  expect(answer.models.map((facet) => facet.name)).toEqual(['gpt']);
  await secure.close();
});
```

- [ ] **Step 2: Run them.** `pnpm -C ts/packages/paigasus-sdk exec vitest run tests/usage.test.ts` and
  `pnpm -C ts/packages/paigasus-console-core exec vitest run tests/integration/fake-usage.test.ts`. Expected: fail, the
  module does not exist.
- [ ] **Step 3: Implement.** Add `'@paigasus/proto/usage'` to `ALLOWED_SPECIFIERS` and `'./usage/types'` to
  `UNGUARDED_ENTRIES`. No new dependency, so the lockfile does not change.
- [ ] **Step 4: Run.** Run the full suite of the three packages and `tsc --noEmit` in each one. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the usage client and its fake server (SMA-1149)`

---

### Task 2: Configuration, the call wrapper and the menu entry

**Files:**
- Create: `GC/lib/usage.ts`
- Modify: `CC/src/iam-ca.ts`, `CC/src/logger.ts`, `GC/lib/config.ts`, `GC/lib/nav.ts`, `GC/app/(console)/layout.tsx`,
  `GC/README.md`
- Test: `CC/tests/unit/iam-ca.test.ts`, `GC/tests/unit/config.test.ts`, `GC/tests/unit/usage-client.test.ts` (new),
  `GC/tests/unit/nav.test.ts`, `GC/tests/unit/session-cookie.test.ts` (add `lib/usage.ts` to the list)

**Interfaces:**
- Consumes: Task 1; `CORRELATION_HEADER`, `requestCorrelationId`, `logger`; `navStateOf`.
- Produces:

```ts
// CC/src/iam-ca.ts
export const gatewayGrpcCaShape = { PAIGASUS_GATEWAY_GRPC_CA_PATH: caFile.optional() };
// CC/src/logger.ts: AppEventName gets 'usage.call_failed'
// GC/lib/config.ts: PAIGASUS_GATEWAY_GRPC_URL: grpcUrl.optional(), ...gatewayGrpcCaShape
// GC/lib/usage.ts
export const USAGE_CAPABILITY = 'gateway.usage';
export type UsageMethod = 'GetUsageReport' | 'ListUsageFacets';
export type UsageResult<T> = { readonly ok: true; readonly value: T } | { readonly ok: false; readonly error: PaigasusError };
export function usageGrpcUrl(): string | null;
/** FOR A PAGE RENDER ONLY. null: no address. The bearer is the access token of the session. */
export async function usageClient(): Promise<UsageClient | null>;
/** The header with the correlation id of this request, for each call. */
export async function usageCallOptions(): Promise<CallOptions>;
/** As callAgents: a ConnectError is data and one log line with no message text. Another error is thrown again. */
export async function callUsage<T>(method: UsageMethod, fn: () => Promise<T>): Promise<UsageResult<T>>;
/** 'absent' when there is no address, else navStateOf(gateway, USAGE_CAPABILITY).state. */
export function usageState(gateway: ServiceState): NavEntryState['state'];
// GC/lib/nav.ts
export function buildNavEntries(input: { readonly iam: ServiceState; readonly gateway: ServiceState; readonly usageConfigured: boolean }): NavEntry[];
```

- `lib/usage.ts` imports `lib/console.ts`, so `lib/nav.ts` must not import `lib/usage.ts`. `nav.ts` has the capability name
  as a literal of the type `CapabilityKey`.

- [ ] **Step 1: Write the failing tests**

```ts
// nav.test.ts. Each existing call of buildNavEntries gets `usageConfigured: false`, and its expectation does not change.
it('adds Usage after API keys, with the state of gateway.usage (SMA-1149)', () => {
  const entries = buildNavEntries({ iam: iamWith(['iam.models']), gateway: available('gateway', ['gateway.usage']), usageConfigured: true });
  expect(entries.map((entry) => entry.label)).toEqual(['Home', 'Overview', 'Models', 'API keys', 'Usage', 'Playground', 'Decision trace']);
  expect(byLabel(entries)['Usage']).toMatchObject({ href: '/gateway/orgs', orgSuffix: '/usage', group: 'Organization', state: { state: 'available' } });
});
it.each([
  ['a gateway without the capability', available('gateway'), true, 'absent'],
  ['a degraded gateway', degraded('gateway'), true, 'degraded'],
])('gives Usage the correct state for %s', (_name, gateway, usageConfigured, state) => {
  expect(byLabel(buildNavEntries({ iam: iamWith([]), gateway, usageConfigured }))['Usage']?.state.state).toBe(state);
});
it('has no Usage entry with no address', () => {
  expect(byLabel(buildNavEntries({ iam: iamWith([]), gateway: available('gateway', ['gateway.usage']), usageConfigured: false }))['Usage']).toBeUndefined();
});
```

  `config.test.ts` and `iam-ca.test.ts`: copy the `PAIGASUS_AGENTS_GRPC_CA_PATH` cases for the two new keys. A bad value
  throws with the name of the variable and without its value. `usage-client.test.ts`:

  | Case | Expected |
  |---|---|
  | No address | `usageGrpcUrl()` is null, `usageClient()` is null, `usageState(available with the capability)` is `'absent'` |
  | Address and CA | The factory gets `{ baseUrl, caCertPem }` and `{ bearer }` |
  | A `ConnectError` with a secret message | `{ ok: false }`, one line `usage.call_failed` with `method`, `presentation`, `reason`, `code` and both ids. The line does not contain the message |
  | A `TypeError` | It is thrown again |

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/nav.test.ts tests/unit/config.test.ts tests/unit/usage-client.test.ts`.
  Expected: fail.
- [ ] **Step 3: Implement.** The layout passes `usageConfigured: usageGrpcUrl() !== null`. The README gets two rows in
  "Environment" and a section for the CA file that points to the rules of `PAIGASUS_IAM_GRPC_CA_PATH`.
- [ ] **Step 4: Run.** Run all unit tests of `GC` and `CC`. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): configure the usage service of the gateway console (SMA-1149)`

---

### Task 3: The filter values and the range

**Files:**
- Create: `U/query.ts`
- Test: `GC/tests/unit/usage-query.test.ts`

**Interfaces:**
- Consumes: nothing. This is a plain module with no `server-only` and no `@connectrpc` import.
- Produces:

```ts
export type RangePreset = '24h' | '7d' | '30d' | '90d' | 'custom';
export type CallsChoice = 'user' | 'system' | 'all';
export type UsageQuery = {
  readonly range: RangePreset; readonly from: string; readonly to: string; readonly calls: CallsChoice;
  readonly team: string | null; readonly project: string | null; readonly key: string | null; readonly model: string | null;
};
export type Bucket = 'hour' | 'day';
/** until is exclusive. `open` is true when the last bucket is not complete. */
export type UsageRange = { readonly since: Date; readonly until: Date; readonly bucket: Bucket; readonly open: boolean };
export type ParsedUsageQuery =
  | { readonly ok: true; readonly query: UsageQuery; readonly range: UsageRange }
  | { readonly ok: false; readonly query: UsageQuery; readonly message: string };
export type RawQuery = Readonly<Record<string, string | string[] | undefined>>;
/** `node: true` for the tab: `team` and `project` are not read. */
export function parseUsageQuery(raw: RawQuery, now: Date, options?: { readonly node?: boolean }): ParsedUsageQuery;
/** Leaves out each default, so the first page has no query. */
export function usageHref(path: string, query: UsageQuery, change?: Partial<UsageQuery>): string;
```

- Rules: `team`, `project` and `key` are UUIDs. `model` has 1 to 256 characters. An empty value means "no filter". `from` and
  `to` count only with `range=custom`. The bucket is `hour` up to 48 hours, else `day`. All math uses `Date.UTC` and
  milliseconds. No local getter of `Date` is in the file.
- Messages: `Enter a start date and an end date.` · `Enter dates such as 2026-12-31.` · `The start date must not be after the end date.`
  · `Select at most 366 days.` · `A value of the filter is not valid. Select a value from the list.`

- [ ] **Step 1: Write the failing tests**

```ts
const NOW = new Date('2026-12-31T23:30:00Z');
const rangeOf = (raw: RawQuery, now = NOW) => {
  const parsed = parseUsageQuery(raw, now);
  if (!parsed.ok) throw new Error(parsed.message);
  const { since, until, bucket, open } = parsed.range;
  return [since.toISOString(), until.toISOString(), bucket, open];
};
beforeAll(() => vi.stubEnv('TZ', 'America/New_York'));

it('uses 7 UTC days with today by default', () => {
  expect(rangeOf({})).toEqual(['2026-12-25T00:00:00.000Z', '2027-01-01T00:00:00.000Z', 'day', true]);
});
it('uses 24 UTC hours with the current one', () => {
  expect(rangeOf({ range: '24h' })).toEqual(['2026-12-31T00:00:00.000Z', '2027-01-01T00:00:00.000Z', 'hour', true]);
  expect(rangeOf({ range: '24h' }, new Date('2026-12-31T10:00:00Z'))).toEqual(['2026-12-30T11:00:00.000Z', '2026-12-31T11:00:00.000Z', 'hour', true]);
});
it('includes both dates of a custom range, and uses hours up to 48 hours', () => {
  expect(rangeOf({ range: 'custom', from: '2026-12-01', to: '2026-12-02' })).toEqual(['2026-12-01T00:00:00.000Z', '2026-12-03T00:00:00.000Z', 'hour', false]);
  expect(rangeOf({ range: 'custom', from: '2026-12-01', to: '2026-12-03' })[2]).toBe('day');
});
it.each([
  [{ range: 'custom' }, 'Enter a start date and an end date.'],
  [{ range: 'custom', from: '2026-02-30', to: '2026-03-01' }, 'Enter dates such as 2026-12-31.'],
  [{ range: 'custom', from: '2026-03-02', to: '2026-03-01' }, 'The start date must not be after the end date.'],
  [{ range: 'custom', from: '2025-01-01', to: '2026-01-02' }, 'Select at most 366 days.'],
  [{ team: 'acme' }, 'A value of the filter is not valid. Select a value from the list.'],
  [{ calls: ['user', 'all'] }, 'A value of the filter is not valid. Select a value from the list.'],
  [{ model: 'x'.repeat(257) }, 'A value of the filter is not valid. Select a value from the list.'],
])('refuses %o', (raw, message) => {
  expect(parseUsageQuery(raw as RawQuery, NOW)).toMatchObject({ ok: false, message });
});
it('accepts 366 days, the leap day included', () => {
  expect(parseUsageQuery({ range: 'custom', from: '2028-01-01', to: '2028-12-31' }, NOW).ok).toBe(true);
});
it('keeps each filter in a link, and leaves out the defaults', () => {
  const parsed = parseUsageQuery({ model: 'a b&c=d', calls: 'all' }, NOW);
  expect(new URL(usageHref('/u', parsed.query, { calls: 'system' }), 'https://x.test').searchParams.toString()).toBe('calls=system&model=a+b%26c%3Dd');
  expect(usageHref('/u', parseUsageQuery({}, NOW).query)).toBe('/u');
});
it('does not read team and project on a node page', () => {
  expect(parseUsageQuery({ team: 'x' }, NOW, { node: true })).toMatchObject({ ok: true, query: { team: null, project: null } });
});
```

  The builder first makes sure that the `TZ` stub has an effect: `new Date(NOW).getHours()` must be 18. If it is 23, set
  `TZ` for the command instead.

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/usage-query.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** A refused query keeps the typed `from` and `to` (cut to 32 characters), so the form shows them.
  Each other refused value becomes its default.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): read the range and the filters of the usage pages (SMA-1149)`

---

### Task 4: Numbers, names and buckets

**Files:**
- Create: `U/view.ts`, `U/format.ts`, `U/names.ts`
- Test: `GC/tests/unit/usage-view.test.ts`, `GC/tests/unit/usage-format.test.ts`

**Interfaces:**
- Consumes: `UsageRange` (Task 3); types and enums of `@paigasus/sdk/usage/types` and type imports of `@paigasus/sdk/usage`.
- Produces:

```ts
// view.ts: plain data, so it can go to a client component. No bigint in it.
export type TotalsView = {
  readonly requests: number; readonly succeeded: number; readonly failed: number; readonly refused: number; readonly cancelled: number;
  readonly input: number; readonly output: number; readonly cacheRead: number; readonly cacheWrite: number; readonly tokens: number;
  readonly costUsd: string | null; readonly estimatedCostUsd: string | null;
  readonly priced: number; readonly noPrice: number; readonly estimated: number;
};
export type BreakdownKind = 'model' | 'key' | 'team' | 'project' | 'principal';
export type BreakdownRowView = { readonly rowId: string; readonly id: string; readonly name: string; readonly keyPrefix: string; readonly mark: 'service account' | null; readonly other: boolean; readonly totals: TotalsView };
export type PointView = { readonly at: string; readonly totals: TotalsView };
export type ReportView = {
  readonly visibility: 'scope' | 'own'; readonly totals: TotalsView; readonly points: readonly PointView[];
  readonly breakdowns: Readonly<Partial<Record<BreakdownKind, readonly BreakdownRowView[]>>>;
  readonly loss: string | null; readonly excludedSystem: number;
};
export function completePoints(series: readonly UsagePoint[], range: UsageRange): readonly PointView[];
export function reportView(answer: GetUsageReportResponse, range: UsageRange): ReportView;
// format.ts, always en-US
export function formatCount(value: number): string;                    // 12,345
export function formatUsd(value: string | null): string | null;        // '$0.00', '< $0.01', '$1,234.50'
export function averageUsd(totals: TotalsView): string | null;
export function estimatedNote(totals: TotalsView): string | null;      // '12% of the requests are estimated'
export function noPriceNote(totals: TotalsView): string | null;        // '42 requests have no price', '1 request has no price', 'No price'
/** A cell: the spend, 'No price', or '–' when nothing was used. */
export function spendText(totals: TotalsView): string;
// names.ts
export function visibleName(text: string): string;                     // 'a\u202Eb' → 'a[U+202E]b'
export function optionName(text: string): string;                      // visibleName, cut to 80 characters with '…'
```

- `failed` is `upstream_errors + gateway_errors`. `tokens` is the sum of the four numbers.
- `completePoints` makes one point for each bucket from `since` to `until`. It moves each `start` down to its bucket, adds two
  points of one bucket, and drops a point outside the range or with no `start`.
- `rowId` is `${index}:${id}`, so two rows can never have the same key. The "Other" row is last, with the name "Other".
- A row with an empty id has the name `Unknown model`, `No API key`, `No team`, `No project` or `No user`. A row with an id and no
  name shows its id.
- Hidden characters are U+0000 to U+001F, U+007F to U+009F, U+061C, U+200B to U+200F, U+2028 to U+202E, U+2060 to U+2069 and
  U+FEFF.

- [ ] **Step 1: Write the failing tests**

```ts
const point = (at: string, requests: bigint, costUsd?: string) => create(UsagePointSchema, { start: timestampFromDate(new Date(at)), totals: { requests, succeeded: requests, costUsd } });
const DAYS: UsageRange = { since: new Date('2026-12-28T00:00:00Z'), until: new Date('2027-01-01T00:00:00Z'), bucket: 'day', open: true };

it('gives one point for each bucket, also with a cut series', () => {
  const points = completePoints([point('2026-12-29T00:00:00Z', 3n), point('2026-12-31T05:00:00Z', 2n), point('2026-12-31T00:00:00Z', 1n), point('2027-01-01T00:00:00Z', 9n)], DAYS);
  expect(points.map((p) => [p.at, p.totals.requests])).toEqual([
    ['2026-12-28T00:00:00.000Z', 0], ['2026-12-29T00:00:00.000Z', 3], ['2026-12-30T00:00:00.000Z', 0], ['2026-12-31T00:00:00.000Z', 3],
  ]);
});
it('gives empty buckets for an empty series', () => {
  expect(completePoints([], DAYS)).toHaveLength(4);
});
it('keeps a missing price as null, and never as zero', () => {
  const totals = reportView(answer({ totals: { requests: 2n, noPriceRequests: 2n } }), DAYS).totals;
  expect(totals.costUsd).toBeNull();
  expect(spendText(totals)).toBe('No price');
  expect(noPriceNote(totals)).toBe('No price');
});
it('shows the sum beside the number of requests with no price', () => {
  const totals = reportView(answer({ totals: { requests: 44n, pricedRequests: 2n, noPriceRequests: 42n, costUsd: '3.000000000000' } }), DAYS).totals;
  expect([spendText(totals), noPriceNote(totals), averageUsd(totals)]).toEqual(['$3.00', '42 requests have no price', '$1.50']);
});
it.each([['0', '$0.00'], ['0.004', '< $0.01'], ['0.01', '$0.01'], ['1234.5', '$1,234.50'], [null, null], ['x', null]])('formats %s', (value, text) => {
  expect(formatUsd(value)).toBe(text);
});
it('treats an unknown visibility as the own view', () => {
  expect(reportView(answer({ visibility: UsageVisibility.UNSPECIFIED }), DAYS).visibility).toBe('own');
});
it('adds Other last, and keeps two rows with one name', () => {
  const rows = reportView(answer({ breakdowns: [{ dimension: UsageDimension.MODEL, rows: [{ id: 'a', name: 'gpt' }, { id: 'b', name: 'gpt' }, { id: '', name: '' }], other: { requests: 4n } }] }), DAYS).breakdowns.model ?? [];
  expect(rows.map((row) => [row.rowId, row.name, row.other])).toEqual([['0:a', 'gpt', false], ['1:b', 'gpt', false], ['2:', 'Unknown model', false], ['3:other', 'Other', true]]);
});
it.each([
  [{ someMissing: true, records: 120n }, 'About 120 requests are missing in this period, because the usage store was not available.'],
  [{ someMissing: true, records: 1n }, 'About 1 request is missing in this period, because the usage store was not available.'],
  [{ someMissing: true }, 'Some requests can be missing.'],
  [{ someMissing: false }, null],
])('says the loss %o', (losses, text) => {
  expect(reportView(answer({ losses }), DAYS).loss).toBe(text);
});
it('makes hidden characters visible', () => {
  expect(visibleName('a\u202Eb\u200B')).toBe('a[U+202E]b[U+200B]');
  expect(optionName('x'.repeat(300))).toHaveLength(80);
});
```

  `create`, the schemas and `timestampFromDate` come from `@bufbuild/protobuf`, which this app does not have. So the test
  uses plain objects with the same fields and one helper `answer(partial)`, typed as `GetUsageReportResponse`. Do not add a
  dependency for a test.

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/usage-view.test.ts tests/unit/usage-format.test.ts`.
  Expected: fail.
- [ ] **Step 3: Implement.** A `bigint` becomes a `number` with `Number()`. The estimate note is `Math.round`. A value above
  zero that rounds to 0 is "Less than 1% of the requests are estimated". `formatUsd` parses the text only to show it.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): turn a usage report into the numbers of the pages (SMA-1149)`

---

### Task 5: The loader

**Files:**
- Create: `U/load.ts`, `U/copy.ts`, `U/usage-error.tsx`
- Test: `GC/tests/integration/usage-load.test.ts`

**Interfaces:**
- Consumes: Tasks 1 to 4; `organizationPrn`, `teamPrn`, `projectPrn`; `SectionErrorView`; `errorTail`.
- Produces:

```ts
// load.ts, server-only
export type UsageScope =
  | { readonly kind: 'organization'; readonly orgId: string }
  | { readonly kind: 'team'; readonly orgId: string; readonly teamId: string }
  | { readonly kind: 'project'; readonly orgId: string; readonly projectId: string };
export type FacetView = { readonly value: string; readonly label: string };
export type FacetsView = { readonly models: readonly FacetView[]; readonly keys: readonly FacetView[]; readonly teams: readonly FacetView[]; readonly projects: readonly FacetView[]; readonly failed: boolean };
export type UsageLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'refused'; readonly query: UsageQuery; readonly facets: FacetsView; readonly message: string }
  | { readonly kind: 'section-error'; readonly query: UsageQuery; readonly facets: FacetsView; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly query: UsageQuery; readonly facets: FacetsView; readonly range: UsageRange; readonly scope: UsageScope; readonly report: ReportView };
export type UsageLoadDeps = { readonly state: NavEntryState['state']; readonly client: UsageClient | null; readonly options: CallOptions; readonly now: Date };
/** `principals: true` also asks for the breakdown by principal (Spend). */
export async function loadUsage(deps: UsageLoadDeps, page: UsageScope, raw: RawQuery, options?: { readonly principals?: boolean }): Promise<UsageLoad>;
/** The dimensions for a scope: organization has team and project, team has project, project has none of them. */
export function breakdownsOf(scope: UsageScope, principals: boolean): readonly UsageDimension[];
// usage-error.tsx
export async function UsageSectionError(props: { readonly error: PaigasusError }): Promise<ReactElement>;
```

- The two calls run at the same time. The report uses the scope of D5, `breakdown_limit` 0 and the filter. The facets call uses
  the scope of the page (D4) and the same `calls`.

  | Answer of the report | Result |
  |---|---|
  | `forbidden`, `not-found` or `relogin` | `page-error` |
  | `disabled`, or the code name `Unimplemented` | `unavailable` |
  | `invalid-input` | `refused`, "The gateway refused this filter. Change it and try again." |
  | Any other error | `section-error` |

- A failed facets call never changes the result of the report. `failed` is then true, and each list holds the selected
  value only. A selected value that is not in its list is added to it.
- The model list has each name one time, because the filter sends a name. The key label is
  `<service account> (<prefix>)`. All labels go through `optionName`.
- Texts in `copy.ts`: title "Usage is not available", body "The gateway or its usage store did not answer. Try again in a
  moment." Other presentations use "The usage request failed. Try again." No text names IAM and no text repeats a message of
  the gateway.

- [ ] **Step 1: Write the failing tests** with `startFakeUsage` and a real client.

```ts
it('makes one report call and one facets call', async () => {
  usage.setHandlers(answers());
  const loaded = await loadUsage(deps(), { kind: 'organization', orgId: IDS.orgA }, { team: IDS.teamA1, model: 'gpt', calls: 'all' });
  expect(loaded.kind).toBe('ok');
  expect(usage.calls.map((call) => [call.method, call.request.scopePrn]).sort()).toEqual([
    ['GetUsageReport', teamPrn(IDS.orgA, IDS.teamA1)],
    ['ListUsageFacets', organizationPrn(IDS.orgA)],
  ]);
  expect(usage.calls.find((call) => call.method === 'GetUsageReport')?.request).toMatchObject({
    filter: { calls: UsageCalls.ALL, modelName: 'gpt', teamId: IDS.teamA1 },
    breakdowns: [UsageDimension.MODEL, UsageDimension.API_KEY, UsageDimension.PROJECT],
  });
});
it.each([
  ['no capability', { state: 'absent' as const }, {}, 'unavailable'],
  ['no address', { client: null }, {}, 'unavailable'],
  ['a bad filter', {}, { team: 'x' }, 'refused'],
])('makes no usage call for %s', async (_name, change, raw, kind) => {
  expect((await loadUsage({ ...deps(), ...change }, ORG, raw)).kind).toBe(kind);
  expect(usage.calls).toEqual([]);
});
it.each([
  [Code.PermissionDenied, 'forbidden', 'page-error'],
  [Code.Unauthenticated, 'invalid-token', 'page-error'],
  [Code.Unavailable, 'store-unavailable', 'section-error'],
  [Code.DeadlineExceeded, 'x', 'section-error'],
  [Code.InvalidArgument, 'invalid-query-parameter', 'refused'],
  [Code.Unimplemented, 'x', 'unavailable'],
])('maps the code %s (%s) to %s', async (code, reason, kind) => {
  usage.setHandlers(answers({ getUsageReport: () => { throw usageError(code, reason); } }));
  expect((await loadUsage(deps(), ORG, {})).kind).toBe(kind);
});
it('keeps the report when the facets fail, and keeps the selected model in its list', async () => {
  usage.setHandlers(answers({ listUsageFacets: () => { throw usageError(Code.Unavailable, 'store-unavailable'); } }));
  expect(await loadUsage(deps(), ORG, { model: 'gpt' })).toMatchObject({ kind: 'ok', facets: { failed: true, models: [{ value: 'gpt', label: 'gpt' }], keys: [] } });
});
```

  One more test: a degraded discovery state makes both calls (D7). `usage.calls.length = 0` runs before each test.

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/integration/usage-load.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** The order is: state, client, query, calls, table above. No `Date.now()` is in this file.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): load the usage report and the filter lists (SMA-1149)`

---

### Task 6: The Usage page

**Files:**
- Create: `GC/app/(console)/orgs/[org]/usage/page.tsx`, `U/frame.tsx`, `U/filter-bar.tsx`, `U/usage-body.tsx`,
  `U/usage-tables.tsx` (`'use client'`), `U/cells.tsx`, `GC/tests/support/axe.ts`
- Modify: `GC/package.json` (devDependency `axe-core`, `catalog:`), `ts/pnpm-lock.yaml` (only with `pnpm -C ts install`),
  `GC/tests/support/setup.ts` (the `ResizeObserver` stub), `GC/tests/unit/titles.test.ts`, `GC/README.md`
- Test: `GC/tests/integration/usage-page.test.tsx`, `GC/tests/unit/usage-body.test.tsx`

**Interfaces:**
- Consumes: Task 5; `loadOrganizationHead`; `ConsolePage`, `PageHeader`, `StatGrid`, `StatCard`, `SectionCard`, `EmptyState`,
  `Field`, `Input`, `Button`; `StackedBarChart`; `DataTable`, `defineDataTable`.
- Produces:

```ts
// frame.tsx: the parts that all usage pages have in common, in this order
export type UsageFrameProps = {
  readonly load: Exclude<UsageLoad, { kind: 'unavailable' | 'page-error' }>;
  readonly path: string;                              // full path, for example /gateway/orgs/<id>/usage
  readonly page: 'usage' | 'spend' | 'node';
  readonly children: (report: ReportView, range: UsageRange) => ReactNode;
};
export async function UsageFrame(props: UsageFrameProps): Promise<ReactElement>;
/** The line that names what the numbers include. null in the own view. */
export function callsLine(input: { page: 'usage' | 'spend' | 'node'; calls: CallsChoice; excludedSystem: number; systemHref: string }): ReactNode;
export function UsageUnavailable(): ReactElement;     // role="status", data-testid="usage-unavailable"
// filter-bar.tsx: a GET form with role="search" and the name "Filter usage"
export function FilterBar(props: { path: string; query: UsageQuery; facets: FacetsView; own: boolean; node: boolean; message: string | null }): ReactElement;
// usage-body.tsx
export function UsageBody(props: { report: ReportView; range: UsageRange; titlePrefix?: string }): ReactElement;
// cells.tsx
export function Name(props: { text: string; mark?: string | null }): ReactElement;   // <bdi>, visibleName, class wrap-anywhere
export function Estimated(): ReactElement;                                           // "est.", with the title "A part of this value is an estimate."
```

- The page checks in this order: `isUuid`, the head, `loadUsage`. `metadata.title` is `'Usage'`. Crumbs: Home, the organization,
  Usage.
- The order in the frame: member line, filter bar, message, calls line, loss line, then the cards or the error. The page head
  and the filter bar stay for a section error.
- The form has the full path as `action`, because a path without `/gateway` leaves the zone. Fields: Range, From, To, Calls,
  Team, Project, API key, Model, and the button "Apply". From and To have the description "UTC. Only for a custom range." The
  message is the `error` of the field From for a date problem. For another problem it is a `role="alert"` in the form.
- In the own view the fields Calls, Team, Project and API key are absent. The form has no hidden field for them.
- The empty state in all views has the action "Remove all filters", a link to the path, when a filter is set. So a member
  with `?key=…` or `?calls=system` has a way out.
- The stat cards are Requests, Failed, Refused and Tokens. Tokens has `estimatedNote`.
- Charts: "Requests" with the series `Succeeded` (colour 1) and `Failed or refused` (colour `'danger'`), `valueLabel` "Requests".
  "Tokens" with `Input` and `Output`, `valueLabel` "Tokens". The description of a chart card is "The last day is not
  complete." or "The last hour is not complete." when `range.open` is true.
- The tables have the columns of the design. The own view has only *By model*. A table with no breakdown in the answer is absent.
- Do not put a `ReportView` as one prop into a client component. A table gets its rows only.

- [ ] **Step 1: Write the failing tests**

```ts
// usage-page.test.tsx: fake IAM, fake gateway discovery with ['gateway.usage'], fake usage
it('makes exactly the calls of the list', async () => {
  const start = env.iam.calls.length;
  await render(await page());
  expect(env.iam.calls.slice(start).filter((call) => !call.method.startsWith('http.')).map((call) => call.method)).toEqual(['tenancy.getOrganization']);
  expect(usage.calls.map((call) => call.method).sort()).toEqual(['GetUsageReport', 'ListUsageFacets']);
  expect(usage.calls.every((call) => call.authorization === 'Bearer tok-integration')).toBe(true);
});
it('has one h1', async () => {
  expect((await render(await page())).match(/<h1/g)).toHaveLength(1);
});
it('gives 403 to a caller with no right, and does not show a name', async () => {
  usage.setHandlers(answers({ getUsageReport: () => { throw usageError(Code.PermissionDenied, 'forbidden'); } }));
  const element = await page({ team: IDS.teamA1 });
  expect(element.type).toBe(PageError);
  await expect(PageError(element.props as { error: PaigasusError })).rejects.toThrow('called forbidden()');
});
it('gives 404 for a bad id and for a missing organization, with no usage call', async () => {
  await expect(page({}, 'acme')).rejects.toThrow('called notFound()');
  env.iam.setHandlers(world({ 'tenancy.getOrganization': fail(denial({ code: Code.NotFound, reason: 'not-found' })) }));
  await expect(page()).rejects.toThrow('called notFound()');
  expect(usage.calls).toEqual([]);
});
it('says that usage is not available for a gateway without the capability', async () => {
  env.gateway.setServiceInfo({ service: 'gateway', version: '1', capabilities: ['gateway.chat.stream'] });
  expect(await render(await page())).toContain('Usage is not available on this deployment.');
  expect(usage.calls).toEqual([]);
});
```

  `usage-body.test.tsx` runs in jsdom (`// @vitest-environment jsdom`), with Testing Library:

  | Case | Expected |
  |---|---|
  | Administrator | Regions "Requests", "Tokens", "By model", "By API key", "By team", "By project". The chart is read through its table: `getByRole('table', { name: 'Requests' })` has one row for each bucket |
  | Own view, with all breakdowns in the answer | "You see your own calls. Calls of API keys are not included." Only the table "By model". No label Calls, Team, Project or API key. The text of another key in the answer is not in the document |
  | User calls, 340 excluded | "User calls. 340 system calls are not included." The link "340" has `calls=system` and keeps the other filters |
  | User calls, 0 and 1 excluded | "User calls." and "User calls. 1 system call is not included." |
  | System calls, all calls | The two texts of the table in "Global Constraints" |
  | No requests | The heading "No requests in this period." No card, no chart, no table. With `?model=x`, the link "Remove all filters" |
  | `?key=…` in the own view, empty answer | The same, with the link "Remove all filters" |
  | Section error | The filter bar and the `h1` stay. "Usage is not available". No "IAM" in the text |
  | Bad date | The message is the description of the field From. The typed date stays |
  | Loss | A `role="status"` with the text of Task 4 |
  | A model name `<img src=x onerror=1>`, one with U+202E, one with 256 characters | The text shows, no `img` element, `[U+202E]` shows, the cell has the class `wrap-anywhere` |
  | "Other" row | It is the last row of the table |
  | Cancelled requests | "Cancelled requests are not in this chart." only when the number is above 0 |
  | axe | No violation for the administrator view, the own view and the empty view |

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/integration/usage-page.test.tsx tests/unit/usage-body.test.tsx`.
  Expected: fail.
- [ ] **Step 3: Implement.** Copy `tests/support/axe.ts` from `ts/apps/iam-console`. Add
  `'(console)/orgs/[org]/usage/page.tsx': 'Usage'` to `titles.test.ts`. If the measured IAM calls differ from the list, find
  the reason first. Do not copy the measured number into the test.
- [ ] **Step 4: Run.** Run all unit and integration tests, `tsc --noEmit`, eslint and prettier. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the Usage page to the gateway console (SMA-1149)`

---

### Task 7: The e2e rows of the Usage page, and the check of pull request A

**Files:**
- Create: `GC/tests/e2e/usage.spec.ts`, `GC/tests/e2e/support/usage-world.ts`
- Modify: `GC/tests/e2e/support/harness.ts`, `GC/tests/e2e/support/world.ts`, `GC/tests/unit/e2e-rows.test.ts`

**Interfaces:**
- Consumes: `startFakeUsage`, `testTls`.
- Produces: `harness.usage: FakeUsage`, `WorldOptions.usage?: FakeUsageHandlers`, `WorldOptions.usageCapability?: boolean`,
  `usageHandlers(options?: { own?: boolean; onlyScope?: string }): FakeUsageHandlers`. The handlers build their points from `since` and `until` of the
  request, so the rows do not depend on the date of the run.

- The fake uses TLS with a certificate of its own, as the agents console harness does. So each row proves
  `PAIGASUS_GATEWAY_GRPC_CA_PATH`. `useWorld` empties `usage.calls`. The default descriptor does not get the capability, so no
  existing row changes. The two-zone and the playground projects do not change.
- **Row numbers:** the last row on `main` is R45. The open branch of SMA-1138 has R46. Read `ROWS` again after the merge of `main`,
  and take the next free numbers. This plan writes R47 to R52.

- [ ] **Step 1: Merge `main`** (`chore(repo): merge main into the usage pages branch`).
- [ ] **Step 2: Write the rows** and add their ids to `ROWS`.

```ts
test('R47: an administrator opens Usage from the menu and changes the range (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}`);
  await page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true }).click();
  await page.waitForURL((url) => url.pathname === `/gateway/orgs/${ORG_ID}/usage`);
  await expect(page.locator('h1')).toHaveText('Usage');
  await expect(page.getByRole('region', { name: 'Requests' }).locator('svg')).toBeVisible();
  await page.getByLabel('Range').selectOption('24h');
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.pathname === `/gateway/orgs/${ORG_ID}/usage` && url.searchParams.get('range') === '24h');
  await page.getByRole('region', { name: 'Requests' }).getByText('Show data').click();
  await expect(page.getByRole('table', { name: 'Requests' }).getByRole('row')).toHaveCount(25);
});

test('R48: a member sees only the own view, and 403 for a team (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers({ own: true }) });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/usage`);
  await expect(page.getByText('You see your own calls. Calls of API keys are not included.')).toBeVisible();
  await expect(page.getByRole('region', { name: 'By API key' })).toHaveCount(0);
  const response = await page.goto(harness.url(`/gateway/orgs/${ORG_ID}/usage?team=${TEAM_ID}`));
  expect(response?.status()).toBe(403);
  await expect(page.getByTestId('forbidden-view')).toBeVisible();
});

test('R49: with no capability there is no menu entry, and one render makes two usage calls with it (SMA-1149)', async ({ page, harness }) => {
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/usage`);
  await expect(page.getByTestId('usage-unavailable')).toHaveText('Usage is not available on this deployment.');
  await expect(page.getByRole('navigation', { name: 'Primary' }).getByRole('link', { name: 'Usage', exact: true })).toHaveCount(0);
  expect(harness.usage.calls).toEqual([]);
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await page.request.get(harness.url(`/gateway/orgs/${ORG_ID}/usage`));
  expect(harness.usage.calls.map((call) => call.method).sort()).toEqual(['GetUsageReport', 'ListUsageFacets']);
  expect(new Set(harness.usage.calls.map((call) => call.correlationId)).size).toBe(1);
});
```

  With `own: true`, the handler answers `PermissionDenied` for a scope that is not an organization, as the gateway does.
  With `onlyScope`, it answers `PermissionDenied` for each other scope.

- [ ] **Step 3: Run the full check**

```bash
pnpm -C ts/apps/gateway-console exec vitest run
pnpm -C ts/apps/gateway-console exec tsc --noEmit
TSESTREE_SINGLE_RUN=false pnpm -C ts/apps/gateway-console exec eslint .
for p in paigasus-proto paigasus-sdk paigasus-console-core; do
  pnpm -C ts/packages/$p exec vitest run && pnpm -C ts/packages/$p exec tsc --noEmit
done
pnpm -C ts exec prettier --check $(git diff --name-only origin/main --relative=ts -- ts)
moon run gateway-console-ts:build gateway-console-ts:test-e2e
```

  The e2e tier needs Docker and a build. On the development Mac it can need a temporary Playwright configuration. Do not commit
  that file. If the tier does not run, write so in the pull request text. CI gives the verdict. Then run the gate graph of the
  root `CLAUDE.md` ("Before you push").
- [ ] **Step 4: Look at the page.** Make screenshots in light and dark, at 1280 and 420 pixels. Open the tooltip of a chart. Put the
  screenshots into the pull request.
- [ ] **Step 5: Commit.** `feat(ts): add the e2e rows of the Usage page (SMA-1149)`. Then open pull request A.

---

## Pull request B

### Task 8: The Spend page

**Files:**
- Create: `GC/app/(console)/orgs/[org]/spend/page.tsx`, `U/spend-body.tsx`, `U/spend-tables.tsx` (`'use client'`), `U/principals.ts`
- Modify: `GC/lib/nav.ts`, `GC/tests/unit/nav.test.ts`, `GC/tests/unit/titles.test.ts`, `GC/README.md`
- Test: `GC/tests/integration/spend-page.test.tsx`, `GC/tests/unit/spend-body.test.tsx`

**Interfaces:**
- Consumes: Tasks 4 to 6; `IamClients['users']`.
- Produces:

```ts
export function SpendBody(props: { report: ReportView; range: UsageRange; calls: CallsChoice; titlePrefix?: string }): ReactElement;
// principals.ts, server-only
export const LABEL_TIMEOUT_MS = 2000;
/** One BatchGetUsers call for the rows with an id and no name. No such row: no call. A failure keeps the PRN. */
export async function namePrincipals(users: Pick<IamClients['users'], 'batchGetUsers'>, orgPrn: string, rows: readonly BreakdownRowView[]): Promise<readonly BreakdownRowView[]>;
```

- The menu entry is "Spend" (`/spend`), directly after "Usage", with the same rules.
- Stat cards: "Spend", "Average for each priced request", "Requests with no price", "Spend from estimates". The card "Spend" has
  `noPriceNote`. With no estimated request, the last card shows `$0.00` if there is a spend, else no value.
- The chart "Spend" has one series, `format="usd"` and `valueLabel` "USD". A bucket with requests and no cost is `null`. A bucket
  with no request is 0. `emptyTitle` is "No price".
- Tables: *By model*, *By API key*, *By team*, *By project*, *By user*, with Name (or Model), Spend, Requests and No price. The key
  table also has Key prefix. The own view has only *By model*. It makes no `BatchGetUsers` call.
- With `calls=system`, each Spend value is "No price", and the calls line is "The operator pays for these calls."

- [ ] **Step 1: Write the failing tests**

```ts
it('names the users with one call', async () => {
  usage.setHandlers(answers({ principals: [{ id: USER_PRN, name: '' }, { id: BOT_PRN, name: 'seeded-bot' }] }));
  env.iam.setHandlers(world({ 'users.batchGetUsers': () => ({ users: [{ prn: USER_PRN, email: 'ada@example.test' }] }) }));
  const calls = callsSince(env.iam);
  const html = await render(await page());
  expect(calls('users.batchGetUsers').map((call) => call.request)).toEqual([expect.objectContaining({ scopePrn: ORG_A, principalPrns: [USER_PRN] })]);
  expect(html).toContain('ada@example.test');
  expect(html).toContain('service account');
});
it('shows the id when IAM does not name the user', async () => {
  env.iam.setHandlers(world({ 'users.batchGetUsers': fail(denial()) }));
  expect(await render(await page())).toContain(USER_PRN);
});
it('does not ask for names in the own view', async () => {
  usage.setHandlers(answers({ own: true }));
  const calls = callsSince(env.iam);
  await render(await page());
  expect(calls('users.batchGetUsers')).toHaveLength(0);
});
```

  `spend-body.test.tsx`:

  | Case | Expected |
  |---|---|
  | Two priced and 42 not priced requests, `$3.00` | Card Spend "$3.00" with "42 requests have no price". Average "$1.50" |
  | No priced request | Card Spend has no value and the note "No price". "$0" is not in the document |
  | A stored price of 0 | "$0.00", and no text "No price" in that row |
  | A model row with a price beside one with none | "$3.00" and "No price" in the two cells |
  | A row with estimated requests | The mark "est." with the title "A part of this value is an estimate." |
  | A cost of 0.004 | "< $0.01" |
  | System calls, all calls | The two Spend texts of "Global Constraints" |
  | Own view | "Calculated from the prices in Models. It is not an invoice." and the member line. Only "By model" |
  | A bucket with no price | "No value" in the chart table, not "$0.00" |
  | axe | No violation |

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/integration/spend-page.test.tsx tests/unit/spend-body.test.tsx tests/unit/nav.test.ts`.
  Expected: fail.
- [ ] **Step 3: Implement.** The 403, 404, section error and "not available" cases of Task 6 run for this page too. Put them into one
  shared table of cases and do not copy them.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the Spend page to the gateway console (SMA-1149)`

---

### Task 9: The tab "Usage" of a team and a project

**Files:**
- Create: `GC/app/(console)/orgs/[org]/teams/[team]/usage/page.tsx`, `GC/app/(console)/orgs/[org]/projects/[project]/usage/page.tsx`
- Modify: `GC/lib/node-tabs.ts`, the four `page.tsx` files of a team and a project that render `TabNav`,
  `GC/tests/unit/node-tabs.test.tsx`, `GC/tests/unit/titles.test.ts`, `GC/README.md`
- Test: `GC/tests/integration/node-usage-page.test.tsx`, the existing team and project page tests

**Interfaces:**
- Consumes: `UsageFrame` with `page: 'node'`, `UsageBody` and `SpendBody` with `titlePrefix`, `loadTeamHead`, `loadProjectHead`,
  `usageState`.
- Produces: `export type NodeTabId = 'overview' | 'models' | 'usage'`;
  `export function nodeTabs(node: TabbedNode, options: { readonly usage: boolean }): readonly NodeTab[]`. The new tab is last.

- `usage` is true when `usageState(gateway)` is not `'absent'`. The Overview page of a team reads the gateway state for this. The
  layout already asks for it, and the descriptor cache answers.
- Titles: `'Usage · Team'` and `'Usage · Project'`. The `h1` is the name of the node, as on the Models tab.
- The page shows the usage cards, charts and tables, then the spend ones. The line of Spend about the prices stands above the
  spend cards. Both parts use one report.
- The own view cannot occur, because the gateway gives it only at the organization. If an answer says it, the page shows it as
  on the Usage page.

- [ ] **Step 1: Write the failing tests**

```ts
it.each(NODES)('adds the Usage tab last when usage is available', (node, path) => {
  expect(nodeTabs(node, { usage: true }).map((tab) => [tab.id, tab.href])).toEqual([['overview', path], ['models', `${path}/models`], ['usage', `${path}/usage`]]);
  expect(nodeTabs(node, { usage: false }).map((tab) => tab.id)).toEqual(['overview', 'models']);
});
it('asks for the scope of the team, and has no team or user table', async () => {
  const html = await render(await teamPage());
  expect(usage.calls.map((call) => call.request.scopePrn)).toEqual([TEAM_A1, TEAM_A1]);
  expect(regionNames(html)).toEqual(['Requests', 'Tokens', 'Usage by model', 'Usage by API key', 'Usage by project', 'Spend', 'Spend by model', 'Spend by API key', 'Spend by project']);
});
```

  Also: a member gets `forbidden()` on both pages; a bad id gives `notFound()` with no usage call; the exact IAM calls of
  the list in "Global Constraints"; `?team=x` is not read; no region name occurs two times. `regionNames` is a helper of this test.

- [ ] **Step 2: Run them.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/node-tabs.test.tsx tests/integration/node-usage-page.test.tsx`.
  Expected: fail.
- [ ] **Step 3: Implement.** `options` is a required argument, so the compiler finds each caller.
- [ ] **Step 4: Run.** Run all tests of the app. Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): add the Usage tab to a team and a project (SMA-1149)`

---

### Task 10: The e2e rows of the Spend page and the tab

**Files:**
- Modify: `GC/tests/e2e/usage.spec.ts`, `GC/tests/e2e/support/usage-world.ts`, `GC/tests/unit/e2e-rows.test.ts`

**Interfaces:**
- Consumes: Task 7.
- Produces: the rows R50 to R52, or the next free numbers.

- [ ] **Step 1: Write the rows**

```ts
test('R50: Spend shows a sum beside the requests with no price, and keeps the filter in the URL (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: usageHandlers() });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/spend`);
  await expect(page.getByText('42 requests have no price')).toBeVisible();
  await expect(page.getByRole('region', { name: 'By model' }).getByRole('cell', { name: 'No price', exact: true })).toBeVisible();
  await page.getByLabel('Calls').selectOption('system');
  await page.getByRole('button', { name: 'Apply' }).click();
  await page.waitForURL((url) => url.pathname === `/gateway/orgs/${ORG_ID}/spend` && url.searchParams.get('calls') === 'system');
  await expect(page.getByText('The operator pays for these calls.')).toBeVisible();
});

test('R51: a project administrator opens the Usage tab of the project (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, projectAdmin: true, usage: usageHandlers({ onlyScope: PROJECT_PRN }) });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}`);
  await page.getByRole('navigation', { name: 'Sections' }).getByRole('link', { name: 'Usage' }).click();
  await page.waitForURL((url) => url.pathname === `/gateway/orgs/${ORG_ID}/projects/${PROJECT_ID}/usage`);
  await expect(page.locator('h1')).toHaveText(PROJECT_NAME);
  expect(harness.usage.calls.map((call) => call.request.scopePrn)).toEqual([PROJECT_PRN, PROJECT_PRN]);
  const response = await page.goto(harness.url(`/gateway/orgs/${ORG_ID}/usage`));
  expect(response?.status()).toBe(403);
});

test('R52: a store that does not answer keeps the page head and the filter (SMA-1149)', async ({ page, harness }) => {
  harness.useWorld({ usageCapability: true, usage: { getUsageReport: () => { throw usageError(Code.Unavailable, 'store-unavailable'); } } });
  await signIn(page, harness, `/gateway/orgs/${ORG_ID}/spend`);
  await expect(page.locator('h1')).toHaveText('Spend');
  await expect(page.getByRole('search', { name: 'Filter usage' })).toBeVisible();
  await expect(page.getByTestId('section-error')).toBeVisible();
});
```

- [ ] **Step 2: Run the full check of Task 7, step 3.** Expected: pass. Before that, remove one new id from `ROWS`, and make sure that
  `e2e-rows.test.ts` fails. Then add it again.
- [ ] **Step 3: Commit.** `feat(ts): add the e2e rows of the Spend page and the Usage tab (SMA-1149)`

---

### Task 11: The dev stack

**Files:**
- Modify: `CC/testing/dev-env.ts`, `CC/tests/unit/dev-env.test.ts`, `ts/tooling/dev-stack.ts`
- Create: `CC/testing/dev-usage.ts`

**Interfaces:**
- Consumes: `startFakeUsage`.
- Produces: `DevEnvInput.usage: { readonly grpcUrl: string }`; the variable `PAIGASUS_GATEWAY_GRPC_URL` in `buildDevEnv`;
  `devUsageWorld(): FakeUsageHandlers`, with priced rows, rows with no price, estimated rows, an "Other" row, a loss and one long
  model name.

- [ ] **Step 1: Write the failing test.** `buildDevEnv` gives `PAIGASUS_GATEWAY_GRPC_URL` equal to `input.usage.grpcUrl`.
- [ ] **Step 2: Run it.** `pnpm -C ts/packages/paigasus-console-core exec vitest run tests/unit/dev-env.test.ts`. Expected: fail.
- [ ] **Step 3: Implement.** The fake gateway of the dev stack gets `gateway.usage` in its descriptor. The stack closes the new fake
  with the others. Only the gateway console reads the variable. Check that the other two consoles still start.
- [ ] **Step 4: Run.** Expected: pass. Start `pnpm --dir ts dev:stack`, open both pages, make the screenshots of Task 7, step 4, and stop
  the stack.
- [ ] **Step 5: Commit.** `feat(ts): serve usage data in the dev stack (SMA-1149)`. Then open pull request B.

---

## Not in A or B

### Task 12 (conditional): A ranking of the spend by model

Do this task only if the owner asks for it. The design has no ranking, and all other tasks work without it.

**Depends on:** pull request 814 (SMA-1130, branch `feature/sma-1130-ui-ranking-chart`) in `main`. Check it with
`git grep -n RankingChart origin/main -- ts/packages/paigasus-ui/src/charts/index.ts`. No result: stop. Do not copy the component, do not
merge that branch, and do not import the chart library. The table *By model* shows the same numbers.

**Files:**
- Modify: `U/spend-body.tsx`
- Test: `GC/tests/unit/spend-body.test.tsx`

**Interfaces:**
- Consumes: `RankingChart(props: ItemChartProps)` with `title`, `valueLabel`, `itemLabel`, `items` and `format`.
- Produces: `export function spendItems(rows: readonly BreakdownRowView[]): readonly ChartItem[]`.

- [ ] **Step 1: Write the failing test**

```ts
it('gives the rows in their order, a missing price as null, and Other in its colour', () => {
  expect(spendItems([row('gpt\u202E', '3.5'), row('free', null), other('1')])).toEqual([
    { label: 'gpt[U+202E]', value: 3.5 }, { label: 'free', value: null }, { label: 'Other', value: 1, color: 'other' },
  ]);
});
```

- [ ] **Step 2: Run it.** `pnpm -C ts/apps/gateway-console exec vitest run tests/unit/spend-body.test.tsx`. Expected: fail.
- [ ] **Step 3: Implement.** The chart is above the table *By model*, in the same card. The component does not sort, so the order of the gateway stays.
- [ ] **Step 4: Run.** Expected: pass.
- [ ] **Step 5: Commit.** `feat(ts): show the spend by model as a ranking (SMA-1149)`

### Work for the later rows of the design

- Row 10: the gRPC listener, and the two Helm values (D17).
- Row 11: the entry "Logs", the link of the card "Requests with no price", the action "Logs" of the tab.

## Open decisions for the owner

1. **The tab "Usage" for a member of a team.** The design asks no permission question, so a member sees the tab and gets the 403 view.
   Recommendation: keep it for now (D8). The other option is one question `ReadUsage` on each team and project page.
2. **A ranking on the Spend page.** Recommendation: no (Task 12).
3. **The time of the Helm values.** Recommendation: with row 10 (D17).
