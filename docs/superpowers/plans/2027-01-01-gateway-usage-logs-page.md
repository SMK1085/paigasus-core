# Gateway console "Logs" page Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A person opens "Logs" in the gateway console, finds one model call in a filtered list, and opens a page with each field of that call.

**Architecture:** Next server components read `UsageService.ListUsageRecords` and `UsageService.GetUsageRecord` through the client in `@paigasus/sdk/usage`. The query, the filter lists and the error rules of the Usage page are used again. The gateway selects the view (all calls or own calls). Version 1 needs no change of the contract, of the service or of the database.

**Tech Stack:** Next 16 App Router, React 19, Connect-ES, `@paigasus/ui` (`DataTable`, `Pager`, `SectionCard`), vitest, Playwright, Moon.

**Spec:** the design of the gateway usage record, delivery step 11 ("Logs page and record page"). Find it with `ls docs/superpowers/specs/*-gateway-usage-record-design.md`. Do not copy that file name into a commit or a pull request: it holds the key of the parent issue. Measured read times: `docs/ops/RUNBOOK-gateway-usage.md`. Written against `main` at `76a833a21`.

## Global Constraints

- The list has 50 rows for each page. The pager has "Older" and "Newest". There is no page number and no total.
- Presets: 24 hours, 7 days (default), 30 days, 90 days, custom. All times are UTC. A range is at most 366 days.
- A missing price is never `$0`. The text is `No price`, or `–` when there are no tokens. An estimated value has `est.`.
- A cost above zero and below one cent shows `< $0.01`. The record page shows the exact value.
- No call for each row. No prefetch on a nav entry, a row link or a pager link.
- 403 and 404 are real HTTP statuses. Do not add `loading.tsx` or a Suspense boundary. Each page has one `h1`.
- Member line, exact: `You see your own calls. Calls of API keys are not included.`
- Empty title, exact: `No requests in this period.`
- No prompt text and no answer text. The record does not hold them.
- No PRN, e-mail address, key prefix or access token goes into a URL.
- A module that renders `<Field>` has `'use client'` and gets plain data only. `tests/unit/field-client.test.ts` holds this rule.
- Each source file starts with `// SPDX-License-Identifier: Apache-2.0`. Conventional commits with the scope `ts`.
- Commit messages end with `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`. Pull request bodies end with `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- Each pull request needs its own issue key. This plan names none. Do not write the key of a parent issue in a commit or a pull request.

## Review Focus

Each line has a test in the task that is named.

1. A person opens an "Older" link after midnight UTC. The preset has moved, but the page must still show the older rows (Tasks 3 and 9).
2. A member pastes the record link of another person. The answer is 404, the same as for an id that does not exist (Tasks 6 and 9).
3. A team administrator with no right on the organization opens the logs of the team and a record (Tasks 7 and 9).
4. A record has tokens but no price, or has no tokens at all. Neither shows `$0.00` (Task 4).
5. A model name or an account name has hidden or right-to-left characters, or is very long. The row stays readable (Task 5).

## Owner decisions (2027-01-01)

The owner answered the three questions in "Owner decisions" at the end of this plan.

1. No person filter in version 1.
2. Team and project administrators get own log pages below the team and the project. The header action "Logs" on their Usage tab opens them. This is pull request 2 (SMA-1163).
3. The contract additions come later, as pull request 4 (SMA-1165). Version 1 has no change of the contract, the gateway or the database.

---

# Part A: what gets built

## A1. The list

Route `/gateway/orgs/[org]/logs`, plus one route for a team and one for a project (ruling L3).

| Column | Content |
|---|---|
| Time | Date and time with seconds, UTC. From PR 2 it is the link to the record. |
| Result | `Succeeded`, `Upstream error`, `Gateway error`, `Cancelled`, `Refused`. An error also shows the HTTP status, if there is one. |
| Model | The name that the caller sent. A judge call has the mark `system`. |
| Caller | Service account and key prefix, or the e-mail address of the person. A judge call: `Tool policy judge`. Absent in the own view. |
| Project | The project, or the team when there is no project, or `–`. |
| Input tokens | Input + cache read + cache write. `est.` when the gateway estimated them. |
| Output tokens | `est.` as above. |
| Cost | Cost, `No price` or `–`. `est.` when the tokens are an estimate. |
| Duration | `850 ms`, `12.4 s`. |

The order is fixed: newest first. No header sorts.

**Filters:** Range, From, To, Calls, Team, Project, API key, Model, Result, Request ID, `No price`, `Estimated`. The form is a GET form, as on the Usage page.

**Pager:** "Older" shows when the gateway gives a token. "Newest" shows on each page after the first. The browser's Back button gives the page before.

| State | What the person sees |
|---|---|
| No row | `No requests in this period.` and "Remove all filters" if a filter is set |
| Range starts more than 31 days ago | One line: `The gateway keeps single requests for a limited time. Older ones can be missing here.` |
| Lost records | The existing loss line, `role="status"` |
| Bad filter | Message at the filter bar, no rows |
| Bad page link | `This page link is not valid any more.` with the link "Newest", no rows |
| No right | 403 page |
| Gateway or store down, too slow, rate limit | The existing `UsageSectionError` texts. Head and filters stay. |
| No usage on this deployment | No nav entry. The URL shows `Usage is not available on this deployment.` |
| Loading | The browser's own loading sign. There is no skeleton, because a skeleton needs Suspense and then a 403 becomes a 200. |

## A2. The record page

Route `<list path>/[record]`. One `<dl>` in each card. An empty optional field shows `–`.

| Card | Fields of `UsageRecord` |
|---|---|
| Request | `occurred_at` (exact ISO time), `outcome`, `http_status`, `error_code`, `endpoint`, `stream`, `duration_ms`, `first_byte_ms`, `kind` |
| Model | `model_name`, `provider`, `vendor_model`, `model_id`, `model_credential_id`, `credential_generation` |
| Caller | `principal_name` or e-mail, `principal_prn`, `key_prefix`, `api_key_id`, `team_name`, `team_id`, `project_name`, `project_id`, `org_id` |
| Tokens and cost | the four token counts, the four prices for each 1 million tokens, `cost_usd` (exact), `cost_status`, `usage_source`, `usage_asked` |
| References | `id`, `request_id`, `correlation_id`, `parent_id` (link to the parent call) |

- The cost card has one line for each part, for example `1,000 input tokens × $2.50 per 1 million`. The sum is `cost_usd` from the gateway. The console does not calculate the sum.
- `NO_PRICE` shows `No price. The model had no price when the call ran.`
- `ESTIMATED` shows `The gateway estimated the tokens. The server sent no usage numbers.`
- When `usage_asked` is true and the outcome is `UPSTREAM_ERROR`, the page shows this design text: `The gateway asked for usage numbers. If the server refuses the option, turn it off in Models.`
- There is no loss line: `GetUsageRecordResponse` has no losses.

## A3. Links

- Nav: "Logs" after "Spend" in the group "Organization", `prefetch={false}`, same condition as "Usage".
- Usage tab of a team or a project: the header action "Logs".
- Tables of Usage and Spend: the name in a model, API key, team or project row opens the list with that filter, the same range and the same calls value.
- Spend: the line `Show the requests with no price` when there are such requests.
- No link from the table "By user" (owner decision 1), from a chart bucket (L14), or from the card "Failed" (L6).

## A4. Who sees what

| Person | List | Record |
|---|---|---|
| `org_admin`, `platform_admin` | All calls of the organization | Each record of the organization |
| `org_member` | Own calls of signed-in use. No Calls, Team, Project or API key filter, no Caller column | Own records. Any other id: 404 |
| `team_admin`, `project_admin` with no organization role | 403 on the organization page. All calls on the team or project page | Records of that team or project. Any other id: 404 |
| Member who types `?team=` in the URL | 403 | – |
| Person with only `gateway_user` | 403 | 403 |

Service behaviour on `main`, read in the code:

- The gateway authorizes the scope before it looks at the record id. So 403 depends on the scope only.
- An unknown id, an id of another organization, an id of another person, a removed record and a text that is not a UUID all give `usage-record-not-found`. The console cannot tell them apart, and it must not try.
- In the own view, a team, project, key or principal filter gives an **empty** answer, not an error. So the page hides these filters. A visible filter would show a false "No requests".
- For a person whose grants are all member roles, the gateway asks `ReadOwnUsage` first. So a normal member page load writes no IAM denial record. A URL with `?team=` that a member types does write one. So does a person with an empty grants list.

## A5. Load

| Action | Usage calls | IAM calls |
|---|---|---|
| Open the list, change a filter, "Older", "Newest" | 2 at the same time: list and filter lists | The head, plus at most one `BatchGetUsers` |
| The same, when the page scope gives the own view and a team or project is selected | 3, the third after the first two | the same |
| Open a record | 1 | The head, plus at most one `BatchGetUsers` |

- Limits of the gateway for one person: 4 calls and 2 store reads at a time. One page load uses 2 and 2. Three tabs that load at once can get `rate-limited`. The Usage page has the same limit today.
- Read times in the runbook: first page 6 ms for an organization, 3 to 4 ms for a team or project, 3 ms for own calls. One record: 1 ms. Filter lists: 27 ms for 30 days, 509 ms for 366 days.
- A model filter with no match took 69 ms for one month and 134 ms for three. Filters on model, result, no price and estimated have no index of their own. On a large store they can pass the limit. The page then shows `The usage query took too long. Use a shorter time range.`
- There is no automatic refresh.

## A6. Privacy and security

| Subject | Rule |
|---|---|
| URL | Range, calls, UUIDs of team, project, key, request and record, model name, result, flags, `at`, page token. The Usage page already puts the first group in the URL. |
| Page token | It holds a time, a record id and a digest. It gives no right: the gateway authorizes each call again. |
| Log of the console | No new log line. `callUsage` logs the method, error class and correlation ids. It does not log the request. |
| Access log of a proxy | It can hold the URL, so it can hold a model name and ids. This is the same as for Usage. |
| Export and copy | None. The design removed export from the console. |
| CSP | No inline style, no new source, no new script. The form sends to its own origin. |
| Server and client | The token, the client and PRN building stay in `server-only` modules. The client modules are the filter bar and the table. They get view rows, not the protobuf messages. |
| Client rows | A list row holds no PRN. When the e-mail address is not known, the row text is the PRN, as on the Spend page. |
| Text from tenants | Each name goes through `<Name>` or `visibleName`. |

## A7. Differences between the design, the contract and the code

| # | Difference | Result |
|---|---|---|
| D1 | The design sends a team or project administrator to the organization Logs page with a filter. That page calls `GetOrganization`. `team_admin` and `project_admin` do not hold it, so they get 403. | L3, owner decision 2 |
| D2 | The page token has `since` and `until` in its digest. A preset moves each hour or each day, so the token then fails. The design does not mention this. | L1 |
| D3 | The design shows "340 system calls are not included". `ListUsageRecordsResponse` has no such number. | L2, owner decision 3 |
| D4 | `outcome` in the request is one value. "Failed" on the Usage page is two values. | L6, owner decision 3 |
| D5 | The design lists only the filter "no price". The contract also has `only_estimated`. | L7 |
| D6 | The contract has `principal_prn`. The design has no user filter. | Owner decision 1 |
| D7 | There is no filter for lost records, no text search, no other order and no total. | L8 |
| D8 | The reader can select "unknown model". The service treats an empty model name as "no filter". | L9 |
| D9 | The console accepts a model name of 256 characters. The gateway accepts 128 bytes. | L10 |
| D10 | The retention time is an operator setting. No answer contains it. | L11 |
| D11 | No code on `main` writes a judge record. "System calls" is always empty until design step 6. | L12 |
| D12 | The team and project names are the newest names, not the names at the time of the call. | L13 |
| D13 | The `limits.rs` comment says that the console waits 10 seconds. It waits 15. The runbook says that nothing calls the reader. | Task 10 corrects the runbook. The Rust comment goes in PR 4, so that PR 3 builds no Rust. |

## A8. Rulings

Form: ruling — why — cost if wrong.

| # | Ruling |
|---|---|
| L1 | An "Older" link holds `at`, the end of the range in epoch seconds. The page calculates the preset from `at`. — The token stays valid and the rows stay stable. — A small parser change. |
| L2 | The calls line has no number: `User calls. System calls are not included.` The second sentence links to the system calls. — A number needs a third call for each page. — One text and one field later. |
| L3 | A team and a project get their own `/logs` and `/logs/[record]` pages. — The organization page cannot work for their administrators (D1). — Four thin route files to remove. |
| L4 | A record link uses the scope of the answer, not the scope of the page. — A person can have full rights on a team and only the own view on the organization. — A wrong 404 for that person. |
| L5 | The record opens as a page, and not as a side panel. — The design says so, and a page has a URL and a real 404. — A panel can be added on the same loader. |
| L6 | The result filter has one of five values. The card "Failed" has no link. — D4. — A link that shows part of the count would be wrong. |
| L7 | Add the check box `Estimated`. — The contract has it, and the Usage tables count estimates. — One field to remove. |
| L8 | No "lost" filter, no text search, no sort, no total. — A lost record has no row, and keyset paging has no total. The request id finds one call. — New contract work. |
| L9 | The row "Unknown model" in Usage has no link. The record list shows the name that the caller sent. The result `Refused` is the nearest filter. — D8. — One more click. |
| L10 | Change `MAX_MODEL` to 128 in `usage/query.ts`. — Registry names are ASCII with at most 128 bytes. — None known. |
| L11 | The retention line is general and has no date. — D10. — A person must ask the operator for the date. |
| L12 | Show judge records correctly and link to the parent. Leave the link "judge calls of this request" to design step 6. — It would always be empty today. — About 20 lines in step 6. |
| L13 | Show the names of the answer and add no note. — The Usage page does the same. — A renamed team shows its new name on old calls. |
| L14 | A chart bucket has no link. — `StackedBarChart` has no link or click property, and an hour has no URL form. — A later change of the chart layer. |
| L15 | Filter order and lists are the same as on Usage. Both use one `FilterBar` with one optional group of plain data. — One copy cannot drift. — A larger component. |
| L16 | In the own view the record page shows `You` as the caller and makes no `BatchGetUsers` call. — The record is always of the caller. — None known. |
| L17 | The member sees the same record fields as an administrator, for example `vendor_model` and the credential id. — The design says all fields, and the gateway already sends them. They are ids, not secrets. — Hide three rows in the own view. |
| L18 | In PR 1 the list has no record link. PR 2 adds it. — A link to a missing page must not ship. — None. |

## A9. Pull requests

| PR | Issue | Content | Needs | Lines (estimate) | e2e rows | Screenshots |
|---|---|---|---|---|---|---|
| 1 | SMA-1162 | Client types, fakes, list page of the organization, nav entry | – | 1400 | R61 (fake) | Administrator list, member list, empty, refused filter |
| 2 | SMA-1163 | Record page, team and project pages, header action | 1 | 1300 | R62 (fake) | Priced record, no-price record, team list with the header action, 404 |
| 3 | SMA-1164 | Links from Usage and Spend, rows with the real IAM and the real listener, README, runbook | 2 | 900 | R63 to R67 (real) | Usage table with links, Spend line |
| 4 | SMA-1165 | Wanted contract changes. Not version 1. Owner decision 3. | 3 | 600 | – | – |

Take each screenshot in the light and the dark theme, at 1280 px and 390 px wide.

**Gates.** PRs 1 to 3: `:build :test :lint :fmt :typecheck :next-env-drift :next-public-free :test-e2e` and the affected graph. PR 4 also: `:breaking`, codegen drift, Rust. Before each push, run the full command between the `ci-targets` markers in the root `CLAUDE.md`. Read there which gate needs which local bash.

**PR 4, exact wants:** `repeated UsageOutcome outcomes` (or a `FAILED` group); `optional int64 excluded_system_requests` on `ListUsageRecordsResponse`, for the scope view only; `google.protobuf.Timestamp records_since` (the oldest kept record time); `bool unknown_model` in `UsageFilter`. Each new filter must go into the token digest. Version 1 can do without each of them.

---

# Part B: tasks

**Commands for all tasks**

```bash
export PATH="$HOME/.proto/shims:$HOME/.proto/bin:$PATH"
# one test file of the console
pnpm -C ts/apps/gateway-console exec vitest run <file>
# the console targets
moon run gateway-console-ts:test gateway-console-ts:typecheck gateway-console-ts:fmt ts:lint
```

"Red" means: run the file and see it fail for the named reason. "Green" means: run it again, then the console targets. All pass. In the tables below, `U` is `ts/apps/gateway-console/app/(console)/usage` and `L` is `ts/apps/gateway-console/app/(console)/logs`. `L` is a folder of shared modules with no `page.tsx`, as `U` is.

| Task | PR | Result |
|---|---|---|
| 1 | 1 | The client types and the fake answer the two record calls |
| 2 | 1 | `DateTime` can show seconds |
| 3 | 1 | The URL of the list |
| 4 | 1 | Loader and view rows |
| 5 | 1 | List page, nav entry, R61 |
| 6 | 2 | Record page of the organization, record links |
| 7 | 2 | Team and project pages, header action, R62 |
| 8 | 3 | Links from Usage and Spend |
| 9 | 3 | Rows R63 to R67 with the real services |
| 10 | 3 | README and runbook |

## PR 1: the list

### Task 1: Client types and fakes

**Files:**
- Modify: `ts/packages/paigasus-sdk/src/usage.ts`, `ts/packages/paigasus-sdk/src/usage/types.ts`
- Modify: `ts/packages/paigasus-console-core/testing/fake-usage.ts`, `ts/packages/paigasus-console-core/testing/dev-usage.ts`
- Modify: `ts/apps/gateway-console/lib/usage.ts`, `ts/apps/gateway-console/tests/support/usage-answers.ts`, `ts/apps/gateway-console/tests/support/usage-handlers.ts`
- Test: the existing SDK usage test, the existing fake-usage test, `ts/apps/gateway-console/tests/unit/usage-client.test.ts`

**Interfaces:**
- Produces, from `@paigasus/sdk/usage`: types `UsageRecord`, `ListUsageRecordsResponse`, `GetUsageRecordResponse`. From `@paigasus/sdk/usage/types`: enums `UsageOutcome`, `UsageSource`, `CostStatus`, and `UsageKind` if it is not there.
- Produces: `FakeUsageHandlers.listUsageRecords?(req)`, `FakeUsageHandlers.getUsageRecord?(req)`. `FakeUsageCall.method` also has `'ListUsageRecords' | 'GetUsageRecord'`.
- Produces: `UsageMethod = 'GetUsageReport' | 'ListUsageFacets' | 'ListUsageRecords' | 'GetUsageRecord'`.
- Produces: `usageRecord(partial?: Partial<UsageRecord>): UsageRecord` and `recordsAnswer(records: readonly UsageRecord[], partial?: Partial<ListUsageRecordsResponse>): ListUsageRecordsResponse` in `tests/support/usage-answers.ts`. `usageAnswers()` also answers the two record calls.

- [ ] **Step 1: Write the failing tests**
  - Fake: `answers ListUsageRecords and records the call`: one scripted record comes back, and `calls[0].method` is `'ListUsageRecords'`.
  - Fake: `denies a record call with no handler`: reason `insufficient-permissions`, code `PermissionDenied`, for both methods.
  - `usage-client.test.ts`: `logs the method of a failed record call`: the event `usage.call_failed` has `method: 'GetUsageRecord'` and no key that holds the request.
- [ ] **Step 2: Red.** The fake answers `Unimplemented`.
- [ ] **Step 3: Implement.** Change the header comment of `fake-usage.ts`, which says that the two calls have no handler. `dev-usage.ts` gets 120 records over 7 days, made from the index with no random value. They include each outcome, each cost status, one estimate and one record with no project. Its list handler uses `page_size` and a token that is the index.
- [ ] **Step 4: Green.** Also run `moon run paigasus-sdk-ts:test paigasus-sdk-ts:typecheck paigasus-console-core-ts:test paigasus-console-core-ts:typecheck`.
- [ ] **Step 5: Commit** `feat(ts): usage record types in the sdk and the fake gateway`

### Task 2: Seconds in `DateTime`

**Files:**
- Modify: `ts/packages/paigasus-ui/src/lib/date-time.ts`, `ts/packages/paigasus-ui/src/components/date-time.tsx`
- Test: the existing date-time tests of the package

**Interfaces:**
- Produces: `formatDateTime(value: DateInput, options?: { readonly seconds?: boolean }): string | null` and `DateTimeProps.seconds?: boolean`. The default is false, so no other page changes. `dateOnly` wins over `seconds`.

- [ ] **Step 1: Write the failing test**

```ts
expect(formatDateTime('2026-12-29T15:24:07Z', { seconds: true })).toBe('29 Dec 2026, 15:24:07 UTC');
expect(formatDateTime('2026-12-29T15:24:07Z')).toBe('29 Dec 2026, 15:24 UTC');
```

- [ ] **Step 2: Red. Step 3: Implement. Step 4: Green** with `moon run paigasus-ui-ts:test paigasus-ui-ts:typecheck`.
- [ ] **Step 5: Commit** `feat(ts): seconds in the DateTime component`

### Task 3: The URL of the list

**Files:**
- Create: `L/query.ts`
- Modify: `U/query.ts` (`MAX_MODEL = 128`)
- Test: create `tests/unit/logs-query.test.ts`; modify `tests/unit/usage-query.test.ts` for 128 and 129 characters

**Interfaces:**
- Consumes: `parseUsageQuery`, `usageHref`, `UsageQuery`, `UsageRange`, `RawQuery`.
- Produces:

```ts
export type ResultChoice = 'succeeded' | 'upstream-error' | 'gateway-error' | 'cancelled' | 'refused';
export type LogsFilter = { readonly result: ResultChoice | null; readonly noPrice: boolean; readonly estimated: boolean; readonly request: string | null };
export type LogsQuery = { readonly usage: UsageQuery; readonly filter: LogsFilter; readonly at: number | null; readonly pageToken: string | null };
export type ParsedLogsQuery =
  | { readonly ok: true; readonly query: LogsQuery; readonly range: UsageRange }
  | { readonly ok: false; readonly query: LogsQuery; readonly message: string };
export function parseLogsQuery(raw: RawQuery, now: Date, options?: { readonly node?: boolean }): ParsedLogsQuery;
/** The URL of the first page of a view. It never has `at` or `pageToken`. */
export function logsHref(path: string, usage: UsageQuery, filter?: Partial<LogsFilter>): string;
export function olderHref(path: string, query: LogsQuery, range: UsageRange, nextToken: string): string;
```

URL names: `result`, `noprice=1`, `estimated=1`, `request`, `at`, `pageToken`. The rest are the names of the Usage page.

The anchor: for a preset with `at`, call `parseUsageQuery` with `new Date(at * 1000 - 1)` as the time. Accept it only when the range that comes back ends exactly at `at`, and `at` is not later than the end of the preset now. A custom range does not read `at`, because its dates are fixed.

- [ ] **Step 1: Write the failing tests**, with `now = 2026-12-31T10:20:00Z`
  - `no query is the last 7 days with no filter`: `until` is `2027-01-01T00:00:00Z`.
  - `an older link keeps its range after midnight`: make the link with `olderHref` at `now`. Parse its query at `2027-01-01T00:05:00Z`. `since` and `until` are the same as before.
  - `an older link of the last 24 hours keeps its range after the hour`: the same check, one hour later.
  - `refuses an anchor`: for each of `abc`, `-1`, `1.5`, one second after a day start, and a day after the current end, `ok` is false.
  - `a custom range does not read the anchor`.
  - `refuses a value that is not in the list`: `result=failed`, `noprice=yes`, `request=abc`, a repeated `result`, and a `pageToken` that does not match `/^[A-Za-z0-9_-]{1,256}$/`.
  - `logsHref leaves out each default`, and `logsHref drops the anchor and the token`.
  - `a node does not read team and project`.
- [ ] **Step 2: Red** (module not found). **Step 3: Implement.** The message for a refused value is the existing text of `parseUsageQuery`; export it from `U/query.ts` as `VALUE_MESSAGE`.
- [ ] **Step 4: Green. Step 5: Commit** `feat(ts): query of the logs page`

### Task 4: Loader and view rows

**Files:**
- Create: `U/lists.ts` (moved code), `L/load.ts`, `L/view.ts`, `L/copy.ts`
- Modify: `U/load.ts`, `U/view.ts` (export `lossText` and a new `visibilityOf`), `U/principals.ts`
- Test: create `tests/unit/logs-view.test.ts`, `tests/integration/logs-load.test.ts`

**Interfaces:**
- Moves from `U/load.ts` to `U/lists.ts` with no change of behaviour: `CALLS`, `scopePrnOf`, `reportScope`, `timestamp`, `pageRefusal`, `listsFor`, `facetsView`, and the types `UsageScope`, `FacetView`, `FacetsView`, `UsageLoadDeps`. `U/load.ts` exports the types again. `pageRefusal` returns `{ kind: 'page-error'; error } | { kind: 'unavailable' } | null`.
- Produces in `U/view.ts`: `visibilityOf(value: UsageVisibility): 'scope' | 'own'`. An unknown value is `own`.
- Produces in `U/principals.ts`: `emailsOf(users, orgPrn: string, prns: readonly string[]): Promise<ReadonlyMap<string, string>>`. A failure gives an empty map. An empty list makes no call. `namePrincipals` uses it.
- Produces in `L/view.ts`:

```ts
export type CostView = { readonly text: string; readonly estimated: boolean };
export type LogRowView = {
  readonly id: string;
  /** ISO time. */
  readonly at: string;
  readonly result: ResultChoice | 'unknown';
  readonly httpStatus: number | null;
  readonly model: string;
  readonly system: boolean;
  /** null in the own view. */
  readonly caller: { readonly name: string; readonly keyPrefix: string | null } | null;
  readonly place: string | null;
  readonly inputTokens: number | null;
  readonly outputTokens: number | null;
  readonly estimated: boolean;
  readonly cost: CostView;
  readonly durationMs: number;
};
export function costView(record: UsageRecord): CostView;
export function inputTokens(record: UsageRecord): number | null;
export function formatDuration(ms: number): string;
export function logRow(record: UsageRecord, visibility: 'scope' | 'own', emails: ReadonlyMap<string, string>): LogRowView;
```

- Produces in `L/load.ts`:

```ts
export type LogsLoad =
  | { readonly kind: 'unavailable' }
  | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'refused'; readonly query: LogsQuery; readonly facets: FacetsView; readonly message: string; readonly badPage: boolean }
  | { readonly kind: 'section-error'; readonly query: LogsQuery; readonly facets: FacetsView; readonly error: PaigasusError }
  | { readonly kind: 'ok'; readonly query: LogsQuery; readonly facets: FacetsView; readonly range: UsageRange; readonly scope: UsageScope;
      readonly visibility: 'scope' | 'own'; readonly rows: readonly LogRowView[]; readonly nextToken: string | null; readonly loss: string | null };
export type LogsLoadDeps = UsageLoadDeps & { readonly users: Pick<IamClients['users'], 'batchGetUsers'> };
export function loadLogs(deps: LogsLoadDeps, page: UsageScope, raw: RawQuery): Promise<LogsLoad>;
```

- [ ] **Step 1: Move the shared code.** Run `tests/integration/usage-load.test.ts`, `usage-page.test.tsx` and `node-usage-page.test.tsx`. They pass with no edit. Commit `refactor(ts): one module for the filter lists of the usage pages`.
- [ ] **Step 2: Write the failing view tests**
  - `a record with no price shows No price`, `a record with no tokens shows –`. For both: the text does not contain `$0`.
  - `a priced record of zero cost shows $0.00`: `cost_usd = "0"`, status `PRICED`.
  - `a cost below one cent shows < $0.01`.
  - `input tokens include the cache`: 100 + 20 + 3 is 123. All absent gives `null`, not 0.
  - `an estimate marks tokens and cost`; an estimate with no price marks the tokens only.
  - `a judge call`: `system` is true and the caller is `Tool policy judge`.
  - `the own view has no caller`.
  - `a person with no e-mail shows the PRN`; `a service account shows its name and prefix`.
  - `the place is the project, then the team, then null`.
  - `formatDuration`: `0 ms`, `850 ms`, `1.0 s` for 1000, `12.4 s` for 12400, `2 min 5 s` for 125000.
  - `an unknown outcome number gives unknown`.
- [ ] **Step 3: Write the failing loader tests** with `startFakeUsage`. Each test checks the exact list of calls.
  - `one list call and one facets call`: the request has `pageSize: 50`, `calls: USER` and the organization PRN.
  - `each filter goes to the field of the request`: one case each for team, project, key, model, result, no price, estimated, request id.
  - `a project in the query becomes the scope`: `scopePrn` is the project PRN, and the `scope` of the result is the project.
  - `names all people with one BatchGetUsers call`: 50 rows of 3 people give one call with 3 PRNs.
  - `no BatchGetUsers call`: for the own view, for only service accounts, and for a team scope.
  - `a failed BatchGetUsers call keeps the rows`.
  - `a refused token is a bad page`: reason `usage-request-invalid`, metadata `field: 'page_token'` gives `refused` with `badPage: true`. Any other field gives `badPage: false`.
  - `a bad query runs the facets call only`.
  - `a denial is a page error`, `Unimplemented is unavailable`, `a slow query is a section error`.
  - `no client makes no call`.
- [ ] **Step 4: Red. Step 5: Implement. Step 6: Green.**
- [ ] **Step 7: Commit** `feat(ts): loader of the logs page`

`usageError` in the fake has no parameter for metadata. Add `metadata: Record<string, string> = {}` as its last parameter.

### Task 5: The page and the nav entry

**Files:**
- Create: `L/logs-table.tsx` (`'use client'`), `L/frame.tsx`, `app/(console)/orgs/[org]/logs/page.tsx`
- Modify: `U/filter-bar.tsx`, `lib/nav.ts`
- Test: create `tests/unit/logs-table.test.tsx`, `tests/integration/logs-page.test.tsx`, `tests/e2e/logs.spec.ts`
- Test: modify `tests/unit/{nav,titles,e2e-rows}.test.ts`, `tests/e2e/capabilities.spec.ts` (R42, menu entries), `tests/e2e/support/usage-world.ts`

**Interfaces:**
- `FilterBarProps` gets `readonly logs?: LogsFilter`. With it, the bar shows Result, Request ID, `No price` and `Estimated`. With no `logs`, the bar does not change. The form key includes `logs`.
- Produces: `LogsTable({ rows, pager, own }: { rows: readonly LogRowView[]; pager: PagerProps | null; own: boolean }): ReactElement`. Table label `Requests`, row test id `log-row`, mode `{ kind: 'server', pager }`.
- Produces: `LogsFrame({ load, path, node, now }: { load: Exclude<LogsLoad, { kind: 'unavailable' | 'page-error' }>; path: string; node: boolean; now: Date }): Promise<ReactElement>`. A page awaits it as a function.
- Page metadata title: `Logs`. Subtitle: `Single requests, newest first.`

- [ ] **Step 1: Write the failing tests**
  - Table: `the columns of an administrator` are, in order, Time, Result, Model, Caller, Project, Input tokens, Output tokens, Cost, Duration. `the own view has no column Caller`.
  - Table: `a hidden character in a model name is visible`: a name with U+202E shows `[U+202E]` and is in a `<bdi>`.
  - Page: `an administrator sees the rows`, status 200, one `h1`, no axe finding.
  - Page: `a member sees the member line and no scope filter`: no field Calls, Team, Project or API key.
  - Page: `Older has the token and the anchor`. `the first page has no Newest link`. `the last page has no Older link`.
  - Page: `a bad page link shows the message and the Newest link`, and no table.
  - Page: `an old range shows the retention line`: `range=90d` has it, `range=7d` does not.
  - Page: `a denied organization makes no usage call` and gives 403. `a bad organization id` gives 404.
  - Page: `the losses are in a status line`. `a store error keeps the head and the filter bar`.
  - Page: `no PRN in a link`: no `href` in the HTML contains `prn:` or `prn%3A`.
  - Nav: the group is API keys, Usage, Spend, Logs. With no gRPC address, Logs is absent.
  - `R61: the logs page shows 50 requests, goes to older ones and back to the newest`: 120 records in the fake. Page 1 has 50 rows, "Older" gives 50 other rows, "Older" gives 20 rows and no "Older" link, and "Newest" gives the first page. A filter on Result changes the URL and the rows. There is no console error (use the check of R46).
- [ ] **Step 2: Red. Step 3: Implement.** The Result cell is a `Badge`: warning tone for the two errors and for `Refused`, neutral for `Succeeded`, muted for `Cancelled`. The text always names the result, so color is not the only sign.
- [ ] **Step 4: Green**, then `moon run gateway-console-ts:test-e2e`. Open the page in `next dev` too: the HTTP 500 of a wrong `Field` module occurs only there.
- [ ] **Step 5: Take the screenshots of PR 1. Commit** `feat(ts): logs page in the gateway console`

## PR 2: the record

### Task 6: Record page of the organization

**Files:**
- Create: `L/record-view.ts`, `L/record-load.ts`, `L/record-body.tsx`, `L/record-not-found.tsx`
- Create: `app/(console)/orgs/[org]/logs/[record]/page.tsx`, `app/(console)/orgs/[org]/logs/[record]/not-found.tsx`
- Modify: `L/view.ts`, `L/load.ts`, `L/logs-table.tsx`, `lib/node-tabs.ts`
- Test: create `tests/unit/record-view.test.ts`, `tests/integration/record-page.test.tsx`; modify `logs-load.test.ts`, `logs-table.test.tsx`, `titles.test.ts`

**Interfaces:**
- Produces in `lib/node-tabs.ts`: `logsPath(scope: UsageScope): string` is `nodePath(scope) + '/logs'`. `recordPath(scope: UsageScope, id: string): string`.
- `LogRowView` gets `readonly href: string`. `logRow` gets the scope as its last parameter.
- Produces:

```ts
export type Fact = { readonly label: string; readonly value: string; readonly kind: 'text' | 'name' | 'time' | 'id'; readonly href?: string };
export type RecordView = {
  readonly visibility: 'scope' | 'own';
  readonly title: string;
  readonly request: readonly Fact[]; readonly model: readonly Fact[]; readonly caller: readonly Fact[];
  readonly cost: readonly Fact[]; readonly references: readonly Fact[];
  readonly parts: readonly string[];
  readonly notes: readonly string[];
};
export function recordView(answer: GetUsageRecordResponse, scope: UsageScope, emails: ReadonlyMap<string, string>): RecordView;
export type RecordLoad =
  | { readonly kind: 'unavailable' } | { readonly kind: 'page-error'; readonly error: PaigasusError }
  | { readonly kind: 'section-error'; readonly error: PaigasusError } | { readonly kind: 'ok'; readonly record: RecordView };
export function loadRecord(deps: LogsLoadDeps, scope: UsageScope, id: string): Promise<RecordLoad>;
```

- [ ] **Step 1: Write the failing tests**
  - View: `each field of the message is on the page`: make a record where each of the 40 fields has its own value. Compare the field names of the generated schema with an explicit map of field to card in the test. A new field in the contract then makes the test fail.
  - View: `the parts of the cost`: `1,000 input tokens × $2.50 per 1 million`. A part with no tokens is absent. A part with tokens and no price says `no price`.
  - View: `the exact cost is the text of the gateway`: `0.000012345` stays `$0.000012345`.
  - View: the three notes of A2, each with a case that has it and a case that does not.
  - View: `a judge call links to its parent` in the same scope.
  - View: `the own view shows You`.
  - Loader: `one GetUsageRecord call` with the scope PRN and the id. At most one `BatchGetUsers` call, and none in the own view.
  - Page: `not found`: `usage-record-not-found` gives status 404. `a record id that is not a UUID` gives 404 and no usage call. A denial gives 403.
  - Page: `the same 404 for each reason`: the HTML for a bad id and for an answer of the gateway has the same text.
  - Page: one `h1`, no axe finding, the crumb "Logs" links to the list.
  - Loader of the list: `a record link uses the scope of the answer`: with `?team=T` the link starts with `/gateway/orgs/O/teams/T/logs/`.
- [ ] **Step 2: Red. Step 3: Implement.** Text of the not-found view, exact: title `Request not found`, body `This request does not exist, or it is not in your view. The gateway also removes single requests after a limited time. The Usage page shows totals for longer.` The same file is the nearest not-found view for a bad organization id, and the text is true there too. The crumb "Logs" goes to the list with no filter. The browser's Back button keeps the filters.
- [ ] **Step 4: Green. Step 5: Commit** `feat(ts): record page in the gateway console`

Until Task 7 is done, a link of a team scope has no page. Tasks 6 and 7 are in one pull request for this reason.

### Task 7: Team and project pages

**Files:**
- Create: `L/node-content.tsx`; `logs/page.tsx`, `logs/[record]/page.tsx` and `logs/[record]/not-found.tsx` below `orgs/[org]/teams/[team]/` and below `orgs/[org]/projects/[project]/`
- Modify: `app/_components/node-header.tsx`, the two `usage/page.tsx` of team and project
- Test: create `tests/integration/node-logs-page.test.tsx`; modify `node-usage-page.test.tsx`, `titles.test.ts`, `e2e-rows.test.ts`, `tests/e2e/logs.spec.ts`

**Interfaces:**
- Consumes: `loadTeamHead`, `loadProjectHead`, `loadLogs`, `LogsFrame`, `loadRecord`, `logsPath`.
- Produces: `nodeLogs(scope: Exclude<UsageScope, { kind: 'organization' }>, searchParams: Promise<RawQuery>): Promise<NodeLogs>` and `nodeRecord(scope: Exclude<UsageScope, { kind: 'organization' }>, id: string): Promise<NodeLogs>`. `NodeLogs = { kind: 'page-error'; view: ReactElement } | { kind: 'content'; content: ReactNode }`.
- The `content` case of `NodeUsage` gets `readonly logs: string | null`, the URL of the list with the query of the tab. It is null when usage is not available.
- `NodeHeaderProps` gets `readonly logs?: string`. With it, the header shows the link "Logs" before "Manage in IAM", with `prefetch={false}`.
- The Logs pages of a node show the tab "Usage" as the current tab, and have the crumbs Usage, Logs. Titles: `Logs · Team`, `Logs · Project`, `Request · Team`, `Request · Project`. The title of the organization record is `Request`.

- [ ] **Step 1: Write the failing tests**
  - `a team administrator with no organization right sees the list`: `GetOrganization` is denied, the page is 200, and the crumb shows the organization id.
  - `the team page sends the team PRN` and has no Team and no Project field. The same for a project.
  - `a team of another organization in the URL is 404` and makes no usage call.
  - `a denial of the gateway is 403`.
  - `the Usage tab has the action Logs`, with the range of the page and no anchor. `no gRPC address: no action`.
  - `a record of a node` is 200, and its parent link stays in the node.
  - `R62: a person opens a request from the list and comes back`: open a row, read the cost and the exact time, use Back, and see the same filter. Then open an unknown record id: status 404 and the title `Request not found`.
- [ ] **Step 2: Red. Step 3: Implement. Step 4: Green** and `gateway-console-ts:test-e2e`.
- [ ] **Step 5: Take the screenshots of PR 2. Commit** `feat(ts): logs of a team and of a project`

## PR 3: links, real services, documents

### Task 8: Links from Usage and Spend

**Files:**
- Create: `L/links.ts`
- Modify: `U/usage-body.tsx`, `U/spend-body.tsx`, `U/usage-tables.tsx`, `U/spend-tables.tsx`, `U/cells.tsx`, `U/node-content.tsx`, the `page.tsx` of Usage and Spend
- Test: create `tests/unit/logs-links.test.ts`; modify `usage-body.test.tsx`, `spend-body.test.tsx`

**Interfaces:**
- Produces:

```ts
/** rowId to URL. A row that the list cannot filter is not in the map. */
export type RowLinks = Readonly<Record<string, string>>;
export type ReportLinks = { readonly rows: Readonly<Partial<Record<BreakdownKind, RowLinks>>>; readonly noPrice: string };
export function reportLinks(report: ReportView, page: UsageScope, query: UsageQuery): ReportLinks;
```

- `UsageBody` and `SpendBody` get `readonly links: ReportLinks`. Each table gets `readonly links: RowLinks`. `<Name>` gets `readonly href?: string`.

- [ ] **Step 1: Write the failing tests**
  - `a model row keeps the range, the calls and the other filters`.
  - `a key row, a team row and a project row` set `key`, `team` and `project`.
  - `no link`: for the row Other, the row Unknown model, a name of 129 characters, and each row of the table By user.
  - `a project row on a team page` links to the Logs page of that project.
  - `the no-price line`: present when `noPrice > 0`, absent for 0, and its URL has `noprice=1`.
  - `a link has no prefetch`.
- [ ] **Step 2: Red. Step 3: Implement. Step 4: Green. Step 5: Commit** `feat(ts): links from usage and spend to the logs`

### Task 9: Rows with the real IAM and the real listener

**Files:**
- Create: `ts/apps/gateway-console/tests/e2e/usage-gateway-logs.spec.ts`
- Modify: `ts/packages/paigasus-console-core/testing/usage-probe.ts` and its export, `tests/e2e/support/usage-gateway-harness.ts`, `tests/e2e/support/iam-setup.ts`, `tests/unit/e2e-rows.test.ts`

**Interfaces:**
- Produces: `probeUsageRecord(probe: UsageProbe & { readonly id: string }): Promise<{ readonly code: string; readonly reason: string | null }>`. It returns no message of the server.
- Seed additions: the person `dana` with only `team_admin` on the team of organization A, and one service account of that team with one call of `service-account-model`.

The seed must keep R54 to R56 true: 4 calls of the cheap model, 4 model rows, `$120.00`, `1 request has no price`, and 2 model rows for bob. So the new call uses `service-account-model`, and no row makes a refused call in organization A. R60 stops the store and stays the last row. The new file sorts before `usage-gateway.spec.ts`. Confirm this order in the Playwright list before you write the rows.

- [ ] **Step 1: Write the rows**
  - `R63: an administrator finds one call and reads its cost`: ada opens Logs, filters the model `expensive`, sees 1 row with `$120.00`, opens it, and sees 1,000 input tokens and 200 output tokens. The caller is an e-mail address.
  - `R64: a member sees only their own calls, and IAM records no denial`: bob sees the member line and 2 rows. Count `denialsOf` for `ReadUsage` and `ReadOwnUsage` before and after the list and one record page: no change.
  - `R65: a foreign record id and an unknown id give the same answer`: bob opens the record of ada, and a new UUID. Both are 404 with the same text. `probeUsageRecord` as bob gives `NotFound` and `usage-record-not-found` for the record of ada, a record of organization B, a new UUID and the text `abc`. With the scope of organization B it gives `PermissionDenied`.
  - `R66: a team administrator with no organization role reads the logs of the team`: dana gets 403 on the organization Logs page. The team Logs page shows 1 row, and the record opens. The record of ada in the team URL is 404.
  - `R67: an older link stays valid`: open the organization list with `pageToken` from `ListUsageRecords` with `page_size` 1 and the matching `at`. The list starts at the second record. Change one character of the token: the page shows `This page link is not valid any more.`
- [ ] **Step 2: Run** `moon run gateway-console-ts:test-e2e` (needs Docker). Expected: R42 to R67 pass.
- [ ] **Step 3: Prove that the rows can fail.** Remove the team scope from the record link in Task 6: R66 or the loader test must fail. Put it back with an edit, not with `git checkout`.
- [ ] **Step 4: Commit** `test(ts): logs page with the real gateway and IAM`

For R67, the probe module also needs `probeRecordPage(probe: UsageProbe & { since: Date; until: Date }): Promise<{ readonly nextPageToken: string; readonly ids: readonly string[] }>`. It asks for one record with the filter `calls: USER`, which is the filter of the page.

### Task 10: README and runbook

**Files:** `ts/apps/gateway-console/README.md`, `docs/ops/RUNBOOK-gateway-usage.md`

- [ ] README: add the Logs pages to the route list, to "Calls of one render" (numbers of A5), to the text about the menu entries that need `PAIGASUS_GATEWAY_GRPC_URL`, and to the e2e row list.
- [ ] Runbook: replace "Nothing calls the reader yet". Say which page makes which call, and what an operator does when people see `The usage query took too long` on the Logs page.
- [ ] Run `moon run ts:fmt ts:lint` and the full gate command. Commit `docs(ts): logs page in the readme and the runbook`

---

# Part C: checks

## Coverage of the design

| Design item | Task |
|---|---|
| Nav entry, condition, no prefetch | 5 |
| List columns, filters, presets, pager | 3, 4, 5 |
| Member view, no column Caller, no scope filters | 4, 5, 9 |
| Team and project scope, header action | 7 |
| Calls line | 5, without the number (L2) |
| Record page, prices, calculation, texts | 6 |
| Judge record links to its parent | 6 |
| User call links to its judge calls | Not here (L12), design step 6 |
| 403, 404, bad filter, bad token, store down, losses, empty | 4, 5, 6, 9 |
| One `BatchGetUsers` call, id on failure | 4, 6 |
| Exact calls for each page, unit and axe tests | 4, 5, 6, 7 |

## What is NOT in this step

- The settings page for the export, and the export to Langfuse.
- Judge records. The pages can show them, but nothing writes them yet.
- A table of the deliveries of one record.
- CSV, copy and download functions, alerts, live refresh, saved filters.
- Prompt and answer text.
- Any change of the contract, the gateway, the chart or the database.

## Owner decisions

**1. Can an administrator filter the list by person?**
- **A. No, in version 1 (recommended).** The caller is visible in the list. No URL names a person. Cost: none.
- **B. Yes, with a list field and a link from "By user" on Spend.** The URL then holds the id of a person, and one click shows all calls of that person. Cost: about 200 lines in PR 3. The contract already has the filter.

**2. How do team and project administrators reach the logs?** The path in the design gives them 403 (D1).
- **A. Own pages below the team and the project, opened with the action "Logs" on the Usage tab (recommended).** Cost: about 450 lines, in PR 2.
- **B. The same pages, with a tab "Logs" beside "Usage".** Easier to find, but one more tab for each node. Cost: about 30 lines more than A.
- **C. Only organization administrators and members get Logs in version 1.** Cost: none now. Team administrators see totals and no single calls.

**3. When do the missing contract fields come?** They are: more than one result, the number of left-out system calls, the start of the kept records, and the filter for unknown models.
- **A. Later, as PR 4, after people used the page (recommended).** Cost now: the card "Failed" has no link, and the calls line has no number.
- **B. Before PR 1.** The page is complete at first release. Cost: about 600 lines in the contract, Rust and tests, and version 1 waits for a gateway release.
- **C. Not at all.** Cost: the limits of A stay.
